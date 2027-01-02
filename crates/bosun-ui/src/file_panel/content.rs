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
    pub reveal: crate::motion::Reveal,
    pub trigger: Rc<Cell<Bounds<Pixels>>>,
    pub edit_at: Point<Pixels>,
    groups_page: bool,
    pub drag: Option<Drag>,
    pub moved: bool,
    pub editing: Option<(Column, String)>,
    original: Option<Details>,
}

#[derive(Clone)]
pub(super) enum Drag {
    Current {
        origin: f32,
        width: f32,
        viewport: f32,
        original: Option<f32>,
        expanded: Option<PathBuf>,
    },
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
                return crate::tr_src!("filePanel", "无法统计").into();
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
            crate::tr_src!("filePanel", "计算中…")
        } else {
            "—"
        }
        .into()
    }
    pub fn tooltip(&self, path: &str) -> Option<String> {
        let (v, at) = self.done.get(path)?;
        Some(v.error.clone().unwrap_or_else(|| {
            crate::tr_src_args!("filePanel", "{} 字节 · {} 个文件 · {} 个子目录 · {} 秒前{}", "{arg0} 字节 · {arg1} 个文件 · {arg2} 个子目录 · {arg3} 秒前{arg4}", &[("arg0", &(v.bytes)), ("arg1", &(v.files)), ("arg2", &(v.dirs)), ("arg3", &(at.elapsed().as_secs())), ("arg4", &(if v.partial {
                    " · 已跳过链接或不可访问项"
                } else {
                    ""
                }))])
        }))
    }
}

impl FilePanel {
    pub(super) fn content_metrics(&self) -> serde_json::Value {
        serde_json::json!({
            "order":self.details.order,"widths":self.details.widths,"offset":self.details.offset,
            "group":self.model.grouping.key,"headers":self.model.headers.len(),"rows":self.model.display_count(),
            "collapsed":self.model.grouping.collapsed.len(),"configure":self.controls.open,
            "configureGroups":self.controls.groups_page,
            "configureReveal":self.controls.reveal.value,
            "ratio":self.browser.ratio,"navigationFocus":self.browser.focus,
            "columnWidthRatio":self.browser.stack.ratio,
            "combinedTopZoom":self.active_tab_state().combined_top_zoom,
            "combinedBottomZoom":self.active_tab_state().combined_bottom_zoom,
            "upperCols":self.browser.upper_cols,
            "columnWidths":self.browser.stack.painted.iter().map(|l|l.width.round()).collect::<Vec<_>>(),
            "expandedLayer":self.browser.stack.expanded,
            "laneOffsets":self.lane_offsets(),
            "resizingColumn":matches!(self.controls.drag,Some(Drag::Current{..})),
            "columnPaths":self.browser.stack.painted.iter().map(|l| &l.path).collect::<Vec<_>>(),
            "outgoingLayer":self.browser.stack.outgoing.as_ref().map(|l| &l.path),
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
            "escape" => {
                self.controls.editing = None;
                self.controls.open = false;
            }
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
                self.controls.open = false;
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
        match &self.controls.drag {
            Some(Drag::Current {
                original, expanded, ..
            }) => {
                self.browser.stack.ratio = *original;
                self.browser.stack.expanded.clone_from(expanded);
            }
            Some(Drag::Split(_, original, _)) => self.browser.ratio = *original,
            _ => {}
        }
        if self.controls.drag.is_some() {
            if let Some(original) = self.controls.original.take() {
                self.details = original;
            }
        }
        // Esc 收起时保留锚点和当前页，直到淡出结束。
        self.controls.open = false;
        self.controls.drag = None;
        self.controls.editing = None;
        self.controls.moved = false;
        self.controls.original = None;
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
        let spec = if !self.is_grid() {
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
        let enabled = !self.is_grid()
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
            if self.is_grid() {
                self.set_zoom_level(-1, cx);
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
                    if self.is_grid() {
                        self.set_zoom_level(-1, cx);
                    }
                    self.controls.open = !self.controls.open;
                    self.controls.groups_page = false;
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
                    self.status_message = Some(crate::tr_src!("filePanel", "已设为默认列布局与分组").into());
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
            let label = crate::i18n::lookup_dynamic("filePanel", c.1).unwrap_or(c.1);
            candidates.insert(label.to_owned());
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

    pub(crate) fn browser_resize_active(&self) -> bool {
        matches!(
            self.controls.drag,
            Some(Drag::Current { .. } | Drag::Split(..))
        )
    }

    pub(crate) fn move_browser_resize(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<RootView>,
    ) {
        self.drag_content(event, cx);
    }

    pub(crate) fn finish_browser_resize(&mut self) -> bool {
        self.controls.drag = None;
        self.controls.original = None;
        std::mem::take(&mut self.controls.moved)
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
            Drag::Current {
                origin,
                width,
                viewport,
                ..
            } => {
                self.browser.stack.ratio =
                    Some(accordion::clamp_current(viewport, width + origin - x) / viewport);
                self.browser.stack.expanded = None;
            }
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
        if !matches!(
            self.controls.drag,
            Some(Drag::Current { .. } | Drag::Split(..))
        ) {
            self.details.custom = true;
        }
        self.dirty = true;
        cx.notify();
    }
}

pub(super) fn configure(
    panel: &FilePanel,
    pid: &str,
    viewport: gpui::Size<Pixels>,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let id = pid.to_owned();
    let editing = panel.controls.editing.is_some();
    let trigger = panel.controls.trigger.get();
    // 按较高的“显示列”页预留空间，切换到分组时标签和关闭按钮保持原位。
    let height = px(338.);
    let width = px(324.);
    let gap = px(5.);
    let margin = px(8.);
    let anchor = if editing {
        panel.controls.edit_at + point(px(0.), gap)
    } else if trigger.bottom() + gap + height + margin <= viewport.height {
        point(trigger.left(), trigger.bottom() + gap)
    } else if trigger.top() >= height + gap + margin {
        point(trigger.left(), trigger.top() - height - gap)
    } else {
        let x = if trigger.right() + gap + width + margin <= viewport.width {
            trigger.right() + gap
        } else {
            trigger.left() - width - gap
        };
        point(
            x,
            (trigger.top() - px(18.))
                .min(viewport.height - height - margin)
                .max(margin),
        )
    };
    let progress = if editing {
        1.
    } else {
        panel.controls.reveal.value
    };
    let travel = px(10. * (1. - progress));
    let offset = if anchor.y >= trigger.bottom() {
        point(px(0.), -travel)
    } else if anchor.y + height <= trigger.top() {
        point(px(0.), travel)
    } else {
        point(
            if anchor.x > trigger.left() {
                -travel
            } else {
                travel
            },
            px(0.),
        )
    };
    let popup = |body: AnyElement| {
        gpui::deferred(
            gpui::anchored()
                .position(anchor + offset)
                .snap_to_window_with_margin(margin)
                .child(body),
        )
        .with_priority(2)
        .into_any_element()
    };
    let frame = div()
        .id(SharedString::from(format!("configure-{pid}")))
        .opacity(progress)
        .w(px(if editing { 260. } else { 324. }).min(viewport.width - px(16.)))
        .max_h(viewport.height - px(16.))
        .overflow_y_scroll()
        .rounded(px(11.))
        .border_1()
        .border_color(theme::input_border())
        .floating_surface(11.)
        .bg(gpui::Rgba {
            a: 1.,
            ..theme::palette_card()
        })
        .shadow_lg()
        .occlude()
        .p(px(12.))
        .text_size(px(12.))
        .text_color(theme::text_primary())
        .when(!panel.controls.open, |s| {
            s.capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
        })
        .on_mouse_down_out(cx.listener(move |root, e: &MouseDownEvent, _, cx| {
            if !editing && trigger.contains(&e.position) {
                return;
            }
            let p = root.panel_mut_for(&id);
            p.controls.open = false;
            p.controls.editing = None;
            cx.notify();
        }));
    if let Some((c, value)) = &panel.controls.editing {
        return popup(
            frame
                .child(crate::tr_src_args!("filePanel", "{} · 列宽", "{arg0} · 列宽", &[("arg0", &(crate::i18n::lookup_dynamic("filePanel", c.1).unwrap_or(c.1)))]))
                .child(
                    div()
                        .my(px(9.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::accent())
                        .p(px(8.))
                        .flex()
                        .justify_between()
                        .child(format!("{value}▏"))
                        .child("px"),
                )
                .child(
                    div()
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src!("filePanel", "输入数字，Enter 确认，Esc 取消")),
                )
                .into_any_element(),
        );
    }
    let groups = panel.controls.groups_page;
    let action = |label: &'static str, cmd: String, cx: &mut Context<RootView>| {
        let id = pid.to_owned();
        div()
            .id(SharedString::from(format!("{pid}-{cmd}")))
            .flex_1()
            .justify_center()
            .h(px(29.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(px(12.))
            .whitespace_nowrap()
            .bg(theme::header_control_background())
            .hover(|s| s.bg(theme::row_selected_background()))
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
    let mut tabs = div()
        .flex()
        .flex_1()
        .gap(px(6.))
        .rounded(px(7.))
        .bg(theme::header_control_background())
        .p(px(3.));
    for (page, label) in [
        (false, crate::tr_src_args!("filePanel", "显示列  {}", "显示列  {arg0}", &[("arg0", &(panel.details.order.len()))])),
        (true, crate::tr_src!("filePanel", "分组").into()),
    ] {
        let id = pid.to_owned();
        tabs = tabs.child(
            div()
                .id(SharedString::from(format!("view-tab-{pid}-{page}")))
                .flex_1()
                .h(px(27.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(page == groups, |s| {
                    s.bg(theme::view_mode_active_background())
                        .text_color(theme::accent())
                })
                .when(page != groups, |s| {
                    s.hover(|s| s.bg(theme::row_hover_background()))
                })
                .child(label)
                .on_click(cx.listener(move |root, _, _, cx| {
                    root.panel_mut_for(&id).controls.groups_page = page;
                    cx.notify();
                })),
        );
    }
    let id = pid.to_owned();
    let mut body = frame.child(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .mb(px(9.))
            .child(tabs)
            .child(
                div()
                    .id("close-column-settings")
                    .size(px(25.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .hover(|s| s.bg(theme::row_hover_background()))
                    .cursor_pointer()
                    .child(icon_font::icon("close", 14., theme::text_secondary()))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.panel_mut_for(&id).controls.open = false;
                        cx.notify();
                    })),
            ),
    );
    let options: Vec<_> = if groups {
        GROUPS.to_vec()
    } else {
        COLUMNS.iter().map(|c| (c.0, c.1)).collect()
    };
    for pair in options.chunks(2) {
        let mut row = div().flex().gap(px(4.));
        for &(key, label) in pair {
            let label = crate::i18n::lookup_dynamic("filePanel", label).unwrap_or(label);
            let locked = !groups && key == "name";
            let selected = if groups {
                panel.details.group.key == key
            } else {
                panel.details.order.iter().any(|k| k == key)
            };
            let cmd = if groups {
                format!("view.group.{key}")
            } else {
                format!("view.column.{key}")
            };
            let id = pid.to_owned();
            let mark = div()
                .size(px(15.))
                .rounded(px(if groups { 8. } else { 4. }))
                .border_1()
                .border_color(if selected {
                    theme::accent()
                } else {
                    theme::text_hidden()
                })
                .flex()
                .items_center()
                .justify_center()
                .when(selected && groups, |s| {
                    s.child(div().size(px(7.)).rounded_full().bg(theme::accent()))
                })
                .when(selected && !groups, |s| {
                    s.bg(theme::view_mode_active_background())
                        .child(icon_font::icon("check", 12., theme::accent()))
                });
            row = row.child(
                div()
                    .id(SharedString::from(format!("{pid}-{cmd}")))
                    .flex_1()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .child(mark)
                    .child(if groups && key.is_empty() {
                        crate::tr_src!("filePanel", "不分组")
                    } else {
                        label
                    })
                    .when(locked, |s| {
                        s.child(icon_font::icon("pin", 12., theme::text_hidden()))
                            .tooltip(toolbar_tip(crate::tr_src!("filePanel", "名称列固定在最左侧")))
                    })
                    .when(!locked, |s| {
                        s.cursor_pointer()
                            .hover(|s| s.bg(theme::row_hover_background()))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                root.panel_mut_for(&id).content_command(&cmd, cx);
                                root.save_session();
                            }))
                    }),
            );
        }
        body = body.child(row);
    }
    let line = || div().flex().gap(px(6.)).mt(px(6.));
    body = body.child(div().h(px(1.)).mt(px(9.)).mb(px(4.)).bg(theme::divider()));
    if !groups {
        body = body.child(
            line()
                .child(action(crate::tr_src!("filePanel", "自动调整所有列"), "fit".into(), cx))
                .child(action(crate::tr_src!("filePanel", "名称填充"), "view.fill".into(), cx)),
        );
    } else if !panel.details.group.key.is_empty() {
        body = body.child(
            line()
                .child(action(
                    if panel.details.group.reverse {
                        crate::tr_src!("filePanel", "改为正序")
                    } else {
                        crate::tr_src!("filePanel", "改为倒序")
                    },
                    "view.reverseGroups".into(),
                    cx,
                ))
                .child(action(crate::tr_src!("filePanel", "全部展开"), "view.expand".into(), cx))
                .child(action(crate::tr_src!("filePanel", "全部折叠"), "view.collapse".into(), cx)),
        );
    }
    popup(
        body.child(
            line()
                .child(action(crate::tr_src!("filePanel", "设为默认"), "view.defaults".into(), cx))
                .child(action(crate::tr_src!("filePanel", "重置布局"), "view.resetColumns".into(), cx)),
        )
        .into_any_element(),
    )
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
            crate::tr_src!("filePanel", "单击展开或折叠 · Ctrl+单击选择整组 · 右键设置分组"),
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
                    let panel = root.panel_mut_for(&id);
                    panel.controls.open = true;
                    panel.controls.groups_page = true;
                    panel.controls.editing = None;
                    cx.notify();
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

/// 放在固定视口上。若跟着内容一起平移，横向滚到末端后右侧就收不到 Shift 了。
pub(super) fn capture_wheel(
    scroll: impl Fn(&ScrollEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
        move |_, hit, window, _| {
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture || !hit.should_handle_scroll(window) {
                    return;
                }
                let delta = event.delta.pixel_delta(theme::row_height());
                if !event.modifiers.shift && delta.y == px(0.) && delta.x != px(0.) {
                    cx.stop_propagation();
                    return;
                }
                scroll(event, window, cx);
            });
        },
    )
    .absolute()
    .inset_0()
}

pub(super) fn shift_delta(event: &ScrollEvent) -> Option<Pixels> {
    if !event.modifiers.shift || event.modifiers.control {
        return None;
    }
    let delta = event.delta.pixel_delta(theme::row_height());
    Some(if delta.y != px(0.) { delta.y } else { delta.x })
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
