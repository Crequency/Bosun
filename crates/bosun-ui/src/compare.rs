use std::sync::{Arc, atomic::{AtomicU64, Ordering}};

use bosun_compare::{Kind, Mode, Report};
use bosun_core::Location;
use gpui::{
    Context, Entity, FocusHandle, IntoElement, MouseButton, ParentElement, Render, SharedString,
    Styled, Window, div, prelude::*, px,
};

use crate::{file_panel::{address_bar::Editor, MenuTarget}, icon_font::icon, theme, RootView};

mod sync;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Page {
    mode: Mode,
    left: Entity<Editor>,
    right: Entity<Editor>,
    base: Entity<Editor>,
    left_focus: FocusHandle,
    right_focus: FocusHandle,
    base_focus: FocusHandle,
    result: Option<Result<Report, String>>,
    running: bool,
    copied: bool,
    inputs: [String; 3],
    sync: sync::State,
    _inputs: Vec<gpui::Subscription>,
}

impl Page {
    pub(crate) fn resize(_page: &Entity<Self>, _width: f32, _height: f32, _cx: &mut gpui::App) {}

    fn new(
        mode: Mode,
        left: String,
        right: String,
        base: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let left_focus = cx.focus_handle();
        let right_focus = cx.focus_handle();
        let base_focus = cx.focus_handle();
        let left_editor = cx.new(|_| Editor::search(left_focus.clone(), &left));
        let right_editor = cx.new(|_| Editor::search(right_focus.clone(), &right));
        let base_editor = cx.new(|_| Editor::search(base_focus.clone(), &base));
        let inputs = vec![
            cx.observe(&left_editor, |page, _, cx| page.inputs_changed(cx)),
            cx.observe(&right_editor, |page, _, cx| page.inputs_changed(cx)),
            cx.observe(&base_editor, |page, _, cx| page.inputs_changed(cx)),
        ];
        let mut page = Self {
            mode,
            left: left_editor,
            right: right_editor,
            base: base_editor,
            left_focus,
            right_focus,
            base_focus,
            result: None,
            running: false,
            copied: false,
            inputs: [left, right, base],
            sync: sync::State::default(),
            _inputs: inputs,
        };
        if !page.text(&page.left, cx).trim().is_empty()
            && !page.text(&page.right, cx).trim().is_empty()
            && (!mode.needs_three() || !page.text(&page.base, cx).trim().is_empty())
        {
            page.compare(cx);
        }
        page
    }

    fn inputs_changed(&mut self, cx: &mut Context<Self>) {
        let next = [self.text(&self.left, cx), self.text(&self.right, cx), self.text(&self.base, cx)];
        if next != self.inputs {
            self.inputs = next;
            self.result = None;
            self.copied = false;
            self.sync.invalidate();
            cx.notify();
        }
    }

    fn text(&self, editor: &Entity<Editor>, cx: &Context<Self>) -> String {
        editor
            .read(cx)
            .committed_search_text()
            .unwrap_or_default()
            .to_string()
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let mode = self.mode;
        let left = self.text(&self.left, cx);
        let right = self.text(&self.right, cx);
        let base = self.text(&self.base, cx);
        if left.trim().is_empty() || right.trim().is_empty() {
            self.result = Some(Err(crate::tr_src!("compare", "请填写左右两侧的路径").into()));
            cx.notify();
            return;
        }
        if mode.needs_three() && base.trim().is_empty() {
            self.result = Some(Err(crate::tr_src!("compare", "文本合并还需要填写基准路径").into()));
            cx.notify();
            return;
        }
        self.running = true;
        self.copied = false;
        self.result = None;
        if mode.writes_folders() {
            self.sync.invalidate();
            let (source, target) = if self.sync.reverse { (right, left) } else { (left, right) };
            let inputs = self.inputs.clone();
            let delete = self.sync.delete_extras;
            let pending = cx.background_spawn(async move { bosun_compare::folder_sync::plan(&source, &target, delete) });
            cx.spawn(async move |page, cx| {
                let result = pending.await;
                let _ = page.update(cx, |page, cx| {
                    page.running = false;
                    if page.inputs == inputs {
                        match result {
                            Ok(plan) => page.sync.plan = Some(Arc::new(plan)),
                            Err(error) => page.result = Some(Err(error)),
                        }
                    }
                    cx.notify();
                });
            }).detach();
            cx.notify();
            return;
        }
        let inputs = self.inputs.clone();
        let task = cx.background_spawn(async move { bosun_compare::run(mode, &left, &right, &base) });
        cx.spawn(async move |page, cx| {
            let result = task.await;
            let _ = page.update(cx, |page, cx| {
                page.running = false;
                if page.inputs == inputs {
                    page.result = Some(result);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode == mode || self.running {
            return;
        }
        self.mode = mode;
        self.result = None;
        self.copied = false;
        self.sync.invalidate();
        self.sync.delete_extras = false;
        self.compare(cx);
    }

    fn copy_merged(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(report)) = &self.result else { return };
        let Some(merged) = &report.merged else { return };
        if bosun_win::clipboard::set_text(merged).is_ok() {
            self.copied = true;
            cx.notify();
        }
    }
}

impl RootView {
    pub fn open_compare(
        &mut self,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if paths.len() > 3 {
            return Err(crate::tr_src!("compare", "比较一次最多选择三个项目（合并用：左、基准、右）").into());
        }
        let (mode, left, base, right) = initial_for_paths(&paths);
        self.open_compare_with(mode, left, base, right, window, cx)
    }

    /// 左侧栏「比较工具」树的详细入口：优先使用当前选中项，文件夹模式回退到当前目录。
    pub(crate) fn open_compare_mode(
        &mut self,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut paths = match self.probe_menu_request("selection", false) {
            Ok(request) => match request.target {
                MenuTarget::Selection(paths) => paths,
                _ => Vec::new(),
            },
            Err(_) => Vec::new(),
        };
        if mode.is_folder() && paths.is_empty() {
            if let Some(folder) = self.active_panel().location().strip_prefix("fs:") {
                paths.push(folder.replace('/', "\\"));
            }
        }
        let (left, base, right) = if mode.needs_three() {
            (
                paths.first().cloned().unwrap_or_default(),
                paths.get(1).cloned().unwrap_or_default(),
                paths.get(2).cloned().unwrap_or_default(),
            )
        } else {
            (
                paths.first().cloned().unwrap_or_default(),
                String::new(),
                paths.get(1).cloned().unwrap_or_default(),
            )
        };
        self.open_compare_with(mode, left, base, right, window, cx)
    }

    fn open_compare_with(
        &mut self,
        mode: Mode,
        left: String,
        base: String,
        right: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        self.open_location_tab(&Location::Compare(id).to_uri(), false, cx)?;
        let page = cx.new(|cx| Page::new(mode, left, right, base, cx));
        let focus = page.read(cx).left_focus.clone();
        self.compare_pages.insert(id, page);
        window.focus(&focus, cx);
        cx.notify();
        Ok(())
    }
}

fn initial_for_paths(paths: &[String]) -> (Mode, String, String, String) {
    let mut paths = paths.to_vec();
    paths.resize(3, String::new());
    let first_dir = std::path::Path::new(&paths[0]).is_dir();
    let second_dir = std::path::Path::new(&paths[1]).is_dir();
    if !paths[2].is_empty() {
        // 三选约定：左侧、基准、右侧。文件夹三选仍使用文件夹比较。
        if first_dir && second_dir && std::path::Path::new(&paths[2]).is_dir() {
            return (Mode::FolderCompare, paths[0].clone(), String::new(), paths[1].clone());
        }
        return (Mode::TextMerge, paths[0].clone(), paths[1].clone(), paths[2].clone());
    }
    if first_dir {
        return (Mode::FolderCompare, paths[0].clone(), String::new(), paths[1].clone());
    }
    let ext = |path: &str| {
        std::path::Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let a = ext(&paths[0]);
    let b = ext(&paths[1]);
    let mode = if (a == "mp3" || a == "flac") && (b == "mp3" || b == "flac") {
        Mode::Mp3Compare
    } else if matches!(a.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp")
        && matches!(b.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp")
    {
        Mode::ImageCompare
    } else if (a == "csv" || a == "tsv") && (b == "csv" || b == "tsv") {
        Mode::TableCompare
    } else if a == "reg" && b == "reg" {
        Mode::RegistryCompare
    } else if matches!(a.as_str(), "bin" | "dat" | "exe" | "dll")
        && matches!(b.as_str(), "bin" | "dat" | "exe" | "dll")
    {
        Mode::HexCompare
    } else {
        Mode::TextCompare
    };
    (mode, paths[0].clone(), String::new(), paths[1].clone())
}

fn field(
    id: &'static str,
    label: &'static str,
    editor: &Entity<Editor>,
    focus: &FocusHandle,
    placeholder: &'static str,
    window: &Window,
    cx: &mut Context<Page>,
) -> impl IntoElement {
    let focused = focus.is_focused(window);
    let focus = focus.clone();
    let empty = editor
        .read(cx)
        .committed_search_text()
        .is_some_and(str::is_empty);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().w(px(92.)).flex_shrink_0().text_size(px(12.)).text_color(theme::text_secondary()).child(label))
        .child(
            div()
                .id(id)
                .relative()
                .flex_1()
                .h(px(32.))
                .px(px(9.))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded(px(5.))
                .border_1()
                .border_color(if focused { theme::accent() } else { theme::input_border() })
                .bg(theme::field(focused))
                .cursor(gpui::CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| window.focus(&focus, cx))
                .child(icon("edit", 13., if focused { theme::accent() } else { theme::icon_color() }))
                .child(editor.clone())
                .children(empty.then(|| {
                    div()
                        .absolute()
                        .left(px(29.))
                        .right(px(8.))
                        .top(px(0.))
                        .bottom(px(0.))
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .text_color(theme::text_hidden())
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(placeholder)
                })),
        )
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = div()
            .w(px(210.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::divider())
            .child(
                div()
                    .px(px(16.))
                    .pt(px(16.))
                    .pb(px(10.))
                    .child(div().text_size(px(18.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(theme::text_primary()).child(crate::tr_src!("compare", "比较工具")))
                    .child(div().mt(px(3.)).text_size(px(11.)).text_color(theme::text_tertiary()).child(crate::tr_src!("compare", "本地比较与合并"))),
            )
            .children(Mode::ALL.iter().map(|mode| {
                let selected = *mode == self.mode;
                let mode = *mode;
                div()
                    .id(SharedString::from(format!("compare-mode-{}", mode.key())))
                    .h(px(32.))
                    .mx(px(8.))
                    .px(px(9.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .when(selected, |style| style.bg(theme::accent().opacity(0.14)))
                    .hover(|style| style.bg(theme::hover_background()))
                    .on_click(cx.listener(move |page, _, _, cx| page.choose_mode(mode, cx)))
                    .child(div().w(px(5.)).h(px(5.)).rounded_full().bg(if selected { theme::accent() } else { theme::text_hidden() }))
                    .child(div().text_size(px(12.5)).text_color(if selected { theme::text_primary() } else { theme::text_secondary() }).child(mode.label()))
            }));

        let mode = self.mode;
        let is_folder = mode.is_folder();
        let left_label = if is_folder { crate::tr_src!("compare", "左侧文件夹") } else { crate::tr_src!("compare", "左侧路径") };
        let right_label = if is_folder { crate::tr_src!("compare", "右侧文件夹") } else { crate::tr_src!("compare", "右侧路径") };

        let mut controls = div().flex().flex_col().gap(px(8.))
            .child(field("compare-left", left_label, &self.left, &self.left_focus, crate::tr_src!("compare", "输入或粘贴路径"), window, cx));
        if mode.needs_three() {
            controls = controls.child(field("compare-base", crate::tr_src!("compare", "基准路径"), &self.base, &self.base_focus, crate::tr_src!("compare", "共同基准文件"), window, cx));
        }
        controls = controls.child(field("compare-right", right_label, &self.right, &self.right_focus, crate::tr_src!("compare", "输入或粘贴路径"), window, cx));
        let actions = div().flex().items_center().gap(px(8.)).pt(px(2.))
            .child(
                div().id("compare-run").h(px(30.)).px(px(14.)).rounded(px(5.)).flex().items_center().gap(px(6.))
                    .cursor_pointer().bg(theme::accent()).text_color(theme::on_accent()).text_size(px(12.5))
                    .opacity(if self.running { 0.55 } else { 1.0 })
                    .on_click(cx.listener(|page, _, _, cx| page.compare(cx)))
                    .child(icon("search", 13., theme::on_accent()))
                    .child(if self.running { crate::tr_src!("compare", "正在处理…") } else if mode.writes_folders() { crate::tr_src!("compare", "生成计划") } else { crate::tr_src!("compare", "比较") }),
            )
            .child(div().text_size(px(11.)).text_color(theme::text_tertiary()).child(mode.hint()));

        let mut result_view = div().flex_1().min_h(px(0.)).flex().flex_col();
        match &self.result {
            _ if mode.writes_folders() => {
                if let Some(Err(error)) = &self.result {
                    result_view = result_view.child(div().px(px(14.)).pt(px(9.))
                        .text_color(theme::danger()).text_size(px(12.5)).child(error.clone()));
                }
                result_view = result_view.child(self.sync_result(cx));
            }
            None if self.running => {
                result_view = result_view.items_center().justify_center().text_color(theme::text_tertiary()).child(crate::tr_src!("compare", "正在读取并比较…"));
            }
            None => {
                result_view = result_view.items_center().justify_center().text_color(theme::text_tertiary()).child(crate::tr_src!("compare", "在上方输入两侧路径，然后点击「比较」。"));
            }
            Some(Err(error)) => {
                result_view = result_view.p(px(16.)).child(div().text_color(theme::danger()).text_size(px(12.5)).child(error.clone()));
            }
            Some(Ok(report)) => {
                let color = |kind: Kind| match kind {
                    Kind::Equal => theme::text_tertiary(),
                    Kind::Modified => theme::danger(),
                    Kind::LeftOnly => theme::danger(),
                    Kind::RightOnly => theme::accent(),
                    Kind::Note => theme::text_secondary(),
                };
                let mut list = div().id("compare-rows").flex_1().min_h(px(0.)).overflow_y_scroll().pb(px(16.));
                for (index, row) in report.rows.iter().take(1500).enumerate() {
                    list = list.child(
                        div().id(SharedString::from(format!("compare-row-{index}")))
                            .flex().items_start().gap(px(8.)).px(px(14.)).py(px(3.))
                            .border_b_1().border_color(theme::divider().opacity(0.45))
                            .child(div().w(px(20.)).flex_shrink_0().text_size(px(11.)).text_color(color(row.kind)).child(row.kind.mark()))
                            .child(div().flex_1().min_w(px(0.)).whitespace_nowrap().overflow_hidden().text_ellipsis().font_family(if mode.is_monospace() { "Consolas" } else { "Segoe UI" }).text_size(px(12.)).text_color(color(row.kind)).child(if row.left.is_empty() { " ".to_string() } else { row.left.clone() }))
                            .child(div().flex_1().min_w(px(0.)).whitespace_nowrap().overflow_hidden().text_ellipsis().font_family(if mode.is_monospace() { "Consolas" } else { "Segoe UI" }).text_size(px(12.)).text_color(color(row.kind)).child(if row.right.is_empty() { " ".to_string() } else { row.right.clone() })),
                    );
                }
                if report.rows.len() > 1500 {
                    list = list.child(div().px(px(14.)).py(px(8.)).text_size(px(11.)).text_color(theme::text_tertiary()).child(crate::tr_src_args!("compare", "仅显示前 1500 行，共 {} 行。", "仅显示前 1500 行，共 {arg0} 行。", &[("arg0", &(report.rows.len()))])));
                }
                let header = div().px(px(14.)).py(px(9.)).flex().items_center().gap(px(10.))
                    .border_b_1().border_color(theme::divider())
                    .child(div().flex_1().min_w(px(0.)).text_size(px(12.5)).text_color(theme::text_primary()).child(report.summary.clone()))
                    .children(report.merged.is_some().then(|| {
                        div().id("compare-copy-merged").px(px(9.)).h(px(26.)).rounded(px(4.)).flex().items_center().cursor_pointer().bg(theme::settings_card()).text_size(px(11.5)).text_color(theme::text_secondary())
                            .on_click(cx.listener(|page, _, _, cx| page.copy_merged(cx)))
                            .child(if self.copied { crate::tr_src!("compare", "已复制合并结果") } else { crate::tr_src!("compare", "复制合并结果") })
                    }));
                let mut columns = div().px(px(14.)).py(px(5.)).flex().gap(px(8.)).text_size(px(10.5)).text_color(theme::text_tertiary());
                columns = columns.child(div().w(px(20.)).child(""))
                    .child(div().flex_1().child(report.left_header.clone()))
                    .child(div().flex_1().child(report.right_header.clone()));
                let notes = report.notes.iter().map(|note| div().text_size(px(11.)).text_color(theme::text_tertiary()).child(format!("· {note}")));
                result_view = result_view.child(header).child(columns).child(list).child(div().flex().flex_col().gap(px(3.)).px(px(14.)).py(px(6.)).children(notes));
            }
        }

        div()
            .id("compare-page")
            .size_full()
            .flex()
            .bg(theme::settings_column(true))
            .text_color(theme::text_primary())
            .child(sidebar)
            .child(
                div().flex_1().min_w(px(0.)).min_h(px(0.)).flex().flex_col()
                    .child(
                        div().px(px(18.)).pt(px(16.)).pb(px(12.)).flex().flex_col().gap(px(8.))
                            .border_b_1().border_color(theme::divider())
                            .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).child(mode.label()))
                            .child(controls)
                            .child(actions)
                            .children(mode.writes_folders().then(|| self.sync_controls(cx))),
                    )
                    .child(result_view),
            )
    }
}
