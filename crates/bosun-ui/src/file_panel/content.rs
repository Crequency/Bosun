use super::*;
use bosun_core::grouping::Grouping;
use bosun_win::folder_size::{self, FolderSizeResult, Subscription};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy)]
pub(crate) struct Column(
    pub &'static str,
    pub &'static str,
    pub f32,
    pub f32,
    pub Option<SortKey>,
);

const COLUMNS: &[Column] = &[
    Column("name", "名称", 160., 120., Some(SortKey::Name)),
    Column("modified", "修改日期", 156., 110., Some(SortKey::Modified)),
    Column("type", "类型", 110., 72., Some(SortKey::Type)),
    Column("size", "大小", 104., 76., Some(SortKey::Size)),
    Column("extension", "扩展名", 82., 64., Some(SortKey::Type)),
    Column("created", "创建日期", 156., 110., Some(SortKey::Created)),
    Column("accessed", "访问日期", 156., 110., Some(SortKey::Accessed)),
    Column("attributes", "属性", 86., 55., Some(SortKey::Attributes)),
    Column("path", "完整路径", 320., 120., Some(SortKey::Path)),
    Column("parent", "所在文件夹", 200., 100., None),
    Column("files", "文件数", 90., 70., None),
    Column("dirs", "子目录数", 100., 78., None),
];

const GROUPS: &[(&str, &str)] = &[
    ("", "无"),
    ("name", "名称"),
    ("modified", "修改日期"),
    ("created", "创建日期"),
    ("type", "类型"),
    ("extension", "扩展名"),
    ("size", "大小"),
    ("attributes", "属性"),
];

impl Column {
    pub fn right(self) -> bool {
        matches!(self.0, "size" | "files" | "dirs")
    }
    pub(super) fn value(self, e: &Entry, sizes: &Sizes) -> String {
        match self.0 {
            "name" => e.name.to_string(),
            "modified" => e.modified_text(),
            "type" => e.type_text(),
            "extension" => e.extension.to_string(),
            "created" => bosun_core::entry::format_filetime(e.created),
            "accessed" => bosun_core::entry::format_filetime(e.accessed),
            "attributes" => bosun_core::grouping::attributes(e).into(),
            "path" => e.path.to_string(),
            "parent" => Path::new(e.path.as_ref())
                .parent()
                .unwrap_or(Path::new(""))
                .to_string_lossy()
                .into_owned(),
            "size" if !e.is_dir() => e.size_text(),
            _ if !e.is_dir() || sizes.mode == "off" => String::new(),
            _ => sizes.value(&e.path, self.0),
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Details {
    order: Vec<String>,
    widths: BTreeMap<String, f32>,
    pub(super) group: Grouping,
    pub(super) offset: f32,
    custom: bool,
}

impl Default for Details {
    fn default() -> Self {
        Self {
            order: COLUMNS[..4].iter().map(|c| c.0.to_owned()).collect(),
            widths: Default::default(),
            group: Default::default(),
            offset: 0.,
            custom: false,
        }
    }
}

impl Details {
    fn sanitize(&mut self) {
        let mut seen = HashSet::new();
        self.order
            .retain(|k| k != "name" && COLUMNS.iter().any(|c| c.0 == k) && seen.insert(k.clone()));
        self.order.insert(0, "name".into());
        if !GROUPS.iter().any(|g| g.0 == self.group.key) {
            self.group = Grouping::default();
        }
        self.widths
            .retain(|k, w| w.is_finite() && COLUMNS.iter().any(|c| c.0 == k));
    }

    pub(super) fn layout(&mut self, width: f32, compact: bool) -> DetailColumns {
        let width = (width - theme::GUTTER_WIDTH - DETAIL_RIGHT - FILE_SCROLL_GUTTER).max(60.);
        let mut cells = Vec::new();
        let mut total = 0.;
        if !compact {
            for id in &self.order {
                let Some(&c) = COLUMNS.iter().find(|c| c.0 == id && id != "name") else {
                    continue;
                };
                let w = self
                    .widths
                    .get(id)
                    .copied()
                    .unwrap_or(c.2)
                    .clamp(c.3, 1800.);
                total += w;
                cells.push((c, w));
            }
        }
        let name = if compact {
            width
        } else {
            self.widths
                .get("name")
                .copied()
                .unwrap_or(width - total)
                .clamp(120., 1800.)
                .min((width - 60.).max(80.))
        };
        let viewport = (width - name).max(0.);
        self.offset = self.offset.clamp(0., (total - viewport).max(0.));
        DetailColumns {
            name,
            cells,
            offset: self.offset,
            total,
            viewport,
        }
    }
}

#[derive(Clone)]
pub(super) struct DetailColumns {
    pub name: f32,
    pub cells: Vec<(Column, f32)>,
    pub offset: f32,
    pub total: f32,
    pub viewport: f32,
}

#[derive(Default)]
pub(super) struct Controls {
    pub open: bool,
    pub drag: Option<Drag>,
    pub moved: bool,
    pub editing: Option<(Column, String)>,
    original: Option<Details>,
}

#[derive(Clone)]
pub(super) enum Drag {
    Width(Column, f32, f32),
    Reorder(&'static str, f32, Vec<(Column, f32)>),
    Scroll(f32, f32, f32),
    Split(f32, f32, f32),
}

#[derive(Default)]
pub(super) struct Sizes {
    pub mode: String,
    jobs: HashMap<String, Subscription>,
    done: HashMap<String, (FolderSizeResult, Instant)>,
    cursor: usize,
    viewport: Option<(usize, Instant)>,
    last_poll: Option<Instant>,
    fixed: Option<bool>,
    resort: Option<Instant>,
}

impl Sizes {
    pub fn invalidate(&mut self, path: &str) {
        self.done.remove(path);
        self.jobs.remove(path);
        self.cursor = 0;
    }
    fn value(&self, path: &str, key: &str) -> String {
        if let Some((v, _)) = self.done.get(path) {
            if v.error.is_some() {
                return "无法统计".into();
            }
            let value = match key {
                "files" => v.files.to_string(),
                "dirs" => v.dirs.to_string(),
                _ => bosun_core::entry::format_size(v.bytes),
            };
            return if v.partial {
                format!("≥ {value}")
            } else {
                value
            };
        }
        if key == "size" {
            if let Some(bytes) = folder_size::estimated_size(path) {
                return format!("≈ {}", bosun_core::entry::format_size(bytes));
            }
        }
        if self.jobs.contains_key(path) {
            "计算中…"
        } else {
            "—"
        }
        .into()
    }
    pub fn tooltip(&self, path: &str) -> Option<String> {
        let (v, at) = self.done.get(path)?;
        Some(v.error.clone().unwrap_or_else(|| {
            format!(
                "{} 字节 · {} 个文件 · {} 个子目录 · {} 秒前{}",
                v.bytes,
                v.files,
                v.dirs,
                at.elapsed().as_secs(),
                if v.partial {
                    " · 已跳过链接或不可访问项"
                } else {
                    ""
                }
            )
        }))
    }
}

impl FilePanel {
    pub(super) fn content_metrics(&self) -> serde_json::Value {
        serde_json::json!({
            "order":self.details.order,"widths":self.details.widths,"offset":self.details.offset,
            "group":self.model.grouping.key,"headers":self.model.headers.len(),"rows":self.model.display_count(),
            "collapsed":self.model.grouping.collapsed.len(),"configure":self.controls.open,
            "ratio":self.browser.ratio,"navigationFocus":self.browser.focus,
            "sizeJobs":self.sizes.jobs.len(),"measured":self.model.folder_bytes.len()
        })
    }

    pub(super) fn begin_column_drag(&mut self, drag: Option<Drag>) {
        self.controls.original = drag.as_ref().map(|_| self.details.clone());
        self.controls.drag = drag;
        self.controls.moved = false;
    }
    pub(super) fn edit_width(&mut self, key: &str, cx: &mut Context<RootView>) -> bool {
        let Some((c, value)) = self.controls.editing.as_mut() else {
            return false;
        };
        match key {
            "escape" => self.controls.editing = None,
            "backspace" => {
                value.pop();
            }
            "enter" => {
                if let Ok(width) = value.parse::<u16>() {
                    self.details
                        .widths
                        .insert(c.0.into(), (width as f32).clamp(c.3, 1800.));
                    self.changed();
                }
                self.controls.editing = None;
            }
            digit
                if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() && value.len() < 4 =>
            {
                value.push_str(digit)
            }
            _ => {}
        }
        cx.notify();
        true
    }
    pub(super) fn cancel_column_drag(&mut self) {
        if self.controls.drag.is_some() {
            if let Some(original) = self.controls.original.take() {
                self.details = original;
            }
        }
        self.controls = Default::default();
    }
    pub(crate) fn measured_size(&mut self, v: &FolderSizeResult) {
        if v.cancelled
            || self.sizes.mode == "off"
            || Path::new(&v.path).parent() != self.path.as_deref()
        {
            return;
        }
        self.sizes.jobs.remove(&v.path);
        self.model.folder_bytes.remove(&v.path);
        if v.error.is_none() && !v.partial {
            self.model.folder_bytes.insert(v.path.clone(), v.bytes);
        }
        self.sizes
            .done
            .insert(v.path.clone(), (v.clone(), Instant::now()));
        if self.model.sort_spec().key == SortKey::Size || self.model.grouping.key == "size" {
            self.model.rebuild();
        }
    }
    pub(super) fn is_browser(&self) -> bool {
        matches!(self.view_mode, "columns" | "combined")
    }
    pub(super) fn restore_details(&mut self) {
        let mut details = {
            let store = self.folder_views.borrow();
            self.path
                .as_deref()
                .and_then(|p| store.get(p))
                .filter(|v| v.details.custom)
                .or_else(|| store.defaults())
                .map(|v| v.details.clone())
                .unwrap_or_default()
        };
        details.sanitize();
        self.details = details;
        self.sync_groups();
    }
    pub(super) fn sync_groups(&mut self) {
        let spec = if matches!(self.view_mode, "details" | "combined") {
            self.details.group.clone()
        } else {
            Grouping::default()
        };
        if spec != self.model.grouping {
            self.model.grouping = spec;
            if !self.model.loading() {
                self.model.rebuild();
            }
            self.hover_row = None;
        }
    }
    pub(super) fn changed(&mut self) {
        self.details.custom = true;
        self.sync_groups();
        self.dirty = true;
        self.remember_folder_view();
    }
    pub(crate) fn poll_content(&mut self, mode: &str, cx: &mut Context<RootView>) {
        self.poll_browser(cx);
        if self.sizes.mode != mode {
            self.sizes = Sizes {
                mode: mode.into(),
                ..Default::default()
            };
            self.model.folder_bytes.clear();
            if self.model.loaded()
                && (self.model.sort_spec().key == SortKey::Size
                    || self.model.grouping.key == "size")
            {
                self.model.rebuild();
            }
            cx.notify();
        }
        let enabled = matches!(self.view_mode, "details" | "combined")
            && !self.everything.active()
            && self
                .details
                .order
                .iter()
                .any(|k| matches!(k.as_str(), "size" | "files" | "dirs"));
        if !enabled
            || !matches!(mode, "visible" | "all")
            || self.path.is_none()
            || !self.model.loaded()
        {
            self.sizes.jobs.clear();
            return;
        }
        let first = (self.scroll_offset() / theme::ROW_HEIGHT).floor().max(0.) as usize;
        let last = first + self.visible_rows() + 2;
        let sizes = &mut self.sizes;
        if sizes.viewport.is_none_or(|(row, _)| row != first) {
            sizes.viewport = Some((first, Instant::now()));
        }
        if sizes
            .last_poll
            .is_some_and(|t| t.elapsed() < Duration::from_millis(125))
        {
            return;
        }
        sizes.last_poll = Some(Instant::now());
        let fixed = sizes.fixed.get_or_insert_with(|| {
            let path = self.path.as_ref().unwrap().to_string_lossy();
            path.as_bytes().get(1) == Some(&b':')
                && bosun_win::drives::list_fast().iter().any(|(c, kind)| {
                    path.as_bytes()[0].eq_ignore_ascii_case(&(*c as u8))
                        && *kind == bosun_win::drives::DriveKind::Fixed
                })
        });
        if !*fixed {
            return;
        }
        let mut changed = false;
        sizes.jobs.retain(|path, job| {
            let Some(v) = job.result() else { return true };
            if !v.cancelled {
                if !v.partial && v.error.is_none() {
                    self.model.folder_bytes.insert(path.clone(), v.bytes);
                } else {
                    self.model.folder_bytes.remove(path);
                }
                sizes.done.insert(path.clone(), (v.clone(), Instant::now()));
            }
            changed = true;
            false
        });
        if changed {
            if self.model.sort_spec().key == SortKey::Size || self.model.grouping.key == "size" {
                sizes.resort.get_or_insert_with(Instant::now);
            }
            cx.notify();
        }
        if sizes.viewport.unwrap().1.elapsed() < Duration::from_millis(225)
            || self.band.is_some()
            || self.drag_press.is_some()
            || self.rename_box.is_some()
            || self.drop_hover.is_some()
            || self.controls.drag.is_some()
            || self.scrollbar.dragging
        {
            return;
        }
        if sizes
            .resort
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(500))
        {
            sizes.resort = None;
            let anchor = self
                .model
                .file_row(first)
                .and_then(|r| self.model.entry_index_at(r));
            self.model.rebuild();
            if let Some(row) = anchor.and_then(|id| self.model.row_for_entry(id)) {
                self.scroll_to_model_row_top(row);
            }
            self.hover_row = None;
            cx.notify();
            return;
        }
        let mut paths = Vec::new();
        for row in self
            .model
            .current_row()
            .into_iter()
            .chain((first..last).filter_map(|d| self.model.file_row(d)))
        {
            if let Some(e) = self
                .model
                .entry_at(row)
                .filter(|e| e.is_dir() && !e.is_reparse)
            {
                paths.push(e.path.as_ref());
            }
        }
        if mode == "visible" {
            sizes.jobs.retain(|p, _| paths.contains(&p.as_str()));
        }
        for path in paths {
            if sizes.jobs.len() >= 12 {
                break;
            }
            if sizes
                .done
                .get(path)
                .is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(300))
                || sizes.jobs.contains_key(path)
            {
                continue;
            }
            sizes.done.remove(path);
            sizes.jobs.insert(path.into(), folder_size::subscribe(path));
            cx.notify();
        }
        if mode == "all" {
            let end = (sizes.cursor + 1024).min(self.model.entry_count());
            while sizes.cursor < end && sizes.jobs.len() < 12 {
                let index = sizes.cursor;
                sizes.cursor += 1;
                let Some(e) = self.model.entry_by_index(index).filter(|e| {
                    e.is_dir() && !e.is_reparse && (self.model.show_hidden() || !e.attrs.hidden)
                }) else {
                    continue;
                };
                let path = e.path.as_ref();
                if sizes.done.contains_key(path) || sizes.jobs.contains_key(path) {
                    continue;
                }
                sizes.jobs.insert(path.into(), folder_size::subscribe(path));
                cx.notify();
            }
        }
    }

    pub(crate) fn content_command(&mut self, cmd: &str, cx: &mut Context<RootView>) -> bool {
        if let Some(key) = cmd.strip_prefix("view.group.") {
            if !matches!(self.view_mode, "details" | "combined") {
                let _ = self.set_view_mode("details", cx);
            }
            if !GROUPS.iter().any(|g| g.0 == key) && key != "none" {
                return false;
            }
            self.details.group = Grouping {
                key: if key == "none" {
                    String::new()
                } else {
                    key.into()
                },
                ..Default::default()
            };
            self.set_scroll_offset(0.);
        } else if let Some(key) = cmd.strip_prefix("view.column.") {
            if !COLUMNS.iter().any(|c| c.0 == key) || key == "name" {
                return false;
            }
            if self.details.order.iter().any(|k| k == key) {
                self.details.order.retain(|k| k != key);
            } else {
                self.details.order.push(key.into());
            }
        } else {
            match cmd {
                "view.configure" => {
                    self.controls.editing = None;
                    if !matches!(self.view_mode, "details" | "combined") {
                        let _ = self.set_view_mode("details", cx);
                    }
                    self.controls.open = !self.controls.open;
                }
                "view.reverseGroups" => self.details.group.reverse = !self.details.group.reverse,
                "view.expand" => self.details.group.collapsed.clear(),
                "view.collapse" => {
                    self.details.group.collapsed =
                        self.model.headers.iter().map(|h| h.title.clone()).collect()
                }
                "view.resetColumns" => self.details = Default::default(),
                "view.fill" => {
                    self.details.widths.remove("name");
                }
                "view.defaults" => {
                    let mut defaults = self.folder_view();
                    defaults.details.offset = 0.;
                    defaults.details.group.collapsed.clear();
                    self.folder_views.borrow_mut().set_defaults(defaults);
                    self.status_message = Some("已设为默认列布局与分组".into());
                }
                _ => return false,
            }
        }
        if cmd != "view.configure" {
            self.changed();
        }
        cx.notify();
        true
    }

    pub(crate) fn fit(&mut self, only: Option<Column>, window: &Window) {
        let count = self.model.row_count();
        let first = (self.scroll_offset() / theme::ROW_HEIGHT) as usize;
        for &c in COLUMNS {
            if only.is_some_and(|one| one.0 != c.0) || !self.details.order.iter().any(|s| s == c.0)
            {
                continue;
            }
            let mut candidates = HashSet::new();
            candidates.insert(c.1.to_owned());
            for row in (0..count).step_by(count.div_ceil(768).max(1)).chain(
                (first..first + self.visible_rows() + 1).filter_map(|d| self.model.file_row(d)),
            ) {
                if let Some(e) = self.model.entry_at(row) {
                    candidates.insert(c.value(e, &self.sizes));
                }
            }
            let mut candidates: Vec<_> = candidates.into_iter().collect();
            candidates.sort_by_cached_key(|s| {
                std::cmp::Reverse(
                    s.chars()
                        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
                        .sum::<usize>(),
                )
            });
            let mut width = c.3;
            for s in candidates.into_iter().take(32) {
                let run = gpui::TextRun {
                    len: s.len(),
                    font: window.text_style().font(),
                    color: theme::text_primary().into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(
                    s.into(),
                    px(if c.0 == "name" { 13. } else { 12. }),
                    &[run],
                    None,
                );
                width = width
                    .max(f32::from(line.width()).ceil() + if c.0 == "name" { 58. } else { 32. });
            }
            self.details.widths.insert(c.0.into(), width.min(1200.));
        }
        self.changed();
    }

    pub(super) fn drag_content(&mut self, event: &MouseMoveEvent, cx: &mut Context<RootView>) {
        let Some(drag) = self.controls.drag.clone() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.controls.drag = None;
            return;
        }
        let x = f32::from(event.position.x);
        match drag {
            Drag::Width(c, origin, w) => {
                self.details
                    .widths
                    .insert(c.0.into(), (w + x - origin).clamp(c.3, 1800.));
            }
            Drag::Scroll(origin, offset, scale) => {
                self.details.offset = (offset + (x - origin) * scale).max(0.)
            }
            Drag::Split(origin, ratio, height) => {
                self.browser.ratio =
                    (ratio + (f32::from(event.position.y) - origin) / height).clamp(0.16, 0.75)
            }
            Drag::Reorder(id, origin, cells) => {
                if (x - origin).abs() < 5. {
                    return;
                }
                let Some(from) = cells.iter().position(|(c, _)| c.0 == id) else {
                    return;
                };
                let middle =
                    cells[..from].iter().map(|(_, w)| w).sum::<f32>() + cells[from].1 / 2. + x
                        - origin;
                let mut edge = 0.;
                let mut order = vec!["name".to_owned()];
                let mut inserted = false;
                for (c, w) in cells {
                    if !inserted && middle < edge + w / 2. {
                        order.push(id.into());
                        inserted = true;
                    }
                    if c.0 != id {
                        order.push(c.0.into());
                    }
                    edge += w;
                }
                if !inserted {
                    order.push(id.into());
                }
                self.details.order = order;
            }
        }
        self.controls.moved = true;
        self.details.custom = true;
        self.dirty = true;
        cx.notify();
    }
}

pub(super) fn configure(panel: &FilePanel, pid: &str, cx: &mut Context<RootView>) -> AnyElement {
    let button = |label: &'static str, cmd: String, on: bool, cx: &mut Context<RootView>| {
        let id = pid.to_owned();
        div()
            .id(SharedString::from(format!("{pid}-{cmd}")))
            .px(px(8.))
            .h(px(25.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(px(12.))
            .whitespace_nowrap()
            .text_color(if on {
                theme::accent()
            } else {
                theme::text_secondary()
            })
            .when(on, |b| b.bg(theme::view_mode_active_background()))
            .hover(|s| s.bg(theme::row_hover_background()))
            .child(label)
            .on_click(cx.listener(move |root, _, window, cx| {
                let panel = root.panel_mut_for(&id);
                if cmd == "fit" {
                    panel.fit(None, window);
                    cx.notify();
                } else {
                    panel.content_command(&cmd, cx);
                }
                root.save_session();
            }))
    };
    let strip = |label| {
        div().flex().flex_wrap().items_center().gap(px(3.)).child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_primary())
                .w(px(48.))
                .child(label),
        )
    };
    let mut columns = strip("显示列");
    for c in &COLUMNS[1..] {
        columns = columns.child(button(
            c.1,
            format!("view.column.{}", c.0),
            panel.details.order.iter().any(|k| k == c.0),
            cx,
        ));
    }
    let mut groups = strip("分组");
    for &(key, label) in GROUPS {
        groups = groups.child(button(
            label,
            format!("view.group.{key}"),
            panel.details.group.key == key,
            cx,
        ));
    }
    if !panel.details.group.key.is_empty() {
        groups = groups
            .child(button(
                if panel.details.group.reverse {
                    "倒序"
                } else {
                    "正序"
                },
                "view.reverseGroups".into(),
                false,
                cx,
            ))
            .child(button("全部展开", "view.expand".into(), false, cx))
            .child(button("全部折叠", "view.collapse".into(), false, cx));
    }
    div()
        .id(SharedString::from(format!("configure-{pid}")))
        .max_h(px(178.))
        .overflow_y_scroll()
        .flex_shrink_0()
        .px(px(14.))
        .py(px(5.))
        .border_b_1()
        .border_color(theme::divider())
        .child(columns)
        .child(groups)
        .children(panel.controls.editing.as_ref().map(|(c, value)| {
            div()
                .text_color(theme::accent())
                .text_size(px(12.))
                .child(format!(
                    "{}列宽：{}▏px    输入数字，Enter 确认，Esc 取消",
                    c.1, value
                ))
        }))
        .child(
            strip("布局")
                .child(button("自动调整所有列", "fit".into(), false, cx))
                .child(button("名称填充", "view.fill".into(), false, cx))
                .child(button("设为默认", "view.defaults".into(), false, cx))
                .child(button("重置布局", "view.resetColumns".into(), false, cx))
                .child(button("完成", "view.configure".into(), true, cx)),
        )
        .into_any_element()
}

pub(super) fn group_header(
    panel: &FilePanel,
    pid: &str,
    display: usize,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Ok(i) = panel
        .model
        .headers
        .binary_search_by_key(&display, |h| h.display)
    else {
        return div().into_any_element();
    };
    let h = &panel.model.headers[i];
    let title = h.title.clone();
    let id = pid.to_string();
    div()
        .id(SharedString::from(format!("group-{pid}-{display}")))
        .h(theme::row_height())
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(theme::gutter_width())
        .pr(px(22.))
        .cursor_pointer()
        .tooltip(toolbar_tip(
            "单击展开或折叠 · Ctrl+单击选择整组 · 右键设置分组",
        ))
        .text_size(px(13.))
        .text_color(theme::accent())
        .child(icon_font::icon(
            if h.collapsed {
                "chevron-right"
            } else {
                "chevron-down"
            },
            14.,
            theme::accent(),
        ))
        .child(format!("{}  ({})", h.title, h.count))
        .child(div().flex_1().h(px(1.)).bg(theme::divider()))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener({
                let id = id.clone();
                move |root, _, _, cx| {
                    root.panel_mut_for(&id)
                        .content_command("view.configure", cx);
                    cx.stop_propagation();
                }
            }),
        )
        .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                let p = root.panel_mut_for(&id);
                if e.modifiers.control {
                    p.details.group.collapsed.remove(&title);
                    p.sync_groups();
                    p.model.select_group(&title, true);
                } else if !p.details.group.collapsed.remove(&title) {
                    p.details.group.collapsed.insert(title.clone());
                }
                p.changed();
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .into_any_element()
}

pub(super) fn horizontal(
    cols: &DetailColumns,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let id = pid.to_owned();
    let w = cols.viewport;
    let thumb = (w * w / cols.total).max(24.).min(w);
    let scale = (cols.total - w) / (w - thumb).max(1.);
    let offset = cols.offset;
    div()
        .h(px(12.))
        .flex_shrink_0()
        .ml(px(cols.name + theme::GUTTER_WIDTH))
        .w(px(w))
        .child(
            div()
                .relative()
                .w_full()
                .h(px(8.))
                .rounded_full()
                .bg(theme::row_hover_background())
                .child(
                    div()
                        .absolute()
                        .left(px(offset / scale))
                        .w(px(thumb))
                        .h(px(8.))
                        .rounded_full()
                        .bg(theme::text_hidden())
                        .cursor_ew_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                                root.panel_mut_for(&id).controls.drag =
                                    Some(Drag::Scroll(f32::from(e.position.x), offset, scale));
                                cx.stop_propagation();
                            }),
                        ),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_columns_fall_back_locally_and_scroll_is_bounded() {
        let mut d = Details::default();
        d.order = vec![
            "size".into(),
            "missing".into(),
            "name".into(),
            "size".into(),
            "created".into(),
        ];
        d.widths.insert("size".into(), -8.);
        d.offset = 3200.;
        d.group.key = "bad".into();
        d.sanitize();
        assert_eq!(d.order, ["name", "size", "created"]);
        assert!(d.group.key.is_empty());
        let narrow = d.layout(310., false);
        assert_eq!(narrow.cells[0].1, 76.);
        assert_eq!(narrow.offset, narrow.total - narrow.viewport);
        let wide = d.layout(1050., false);
        assert_eq!(wide.offset, 0.);
        assert!(wide.name > narrow.name);
    }
}
