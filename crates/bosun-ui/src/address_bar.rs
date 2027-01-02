//! 文件窗格的路径栏。导航复用 FilePanel 的历史与异步枚举，输入时不在 UI 线程探测网络路径。

use super::{FilePanel, RootView};
use crate::theme::MaterialSurface;
use crate::{icon_font, theme};
use crate::nav_tree::DirChild;
use bosun_core::settings::{ADDRESS_NAVIGATE, ADDRESS_OPEN, ADDRESS_PREVIEW};
use bosun_win::clipboard;
use gpui::{
    canvas, div, fill, point, prelude::*, px, size, AnyElement, Bounds, ClickEvent, Context,
    CursorStyle, ElementInputHandler, EntityInputHandler, FocusHandle, KeyDownEvent, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ShapedLine, SharedString, TextRun,
    UTF16Selection, Window, anchored, container_query,
};
use std::{cell::RefCell, ops::Range, path::Path, rc::Rc};

/// UNC 的服务器名和共享名合成一个根，避免把不可枚举的 \\server 当成上级目录。
fn crumbs(path: &str) -> Vec<(&str, &str)> {
    let root = if let Some(unc) = path.strip_prefix("\\\\") {
        unc.match_indices('\\')
            .nth(1)
            .map_or(path.len(), |(i, _)| i + 2)
    } else {
        path.find('\\').map_or(path.len(), |i| i + 1)
    };
    let mut result = vec![(&path[..root], &path[..root])];
    let mut offset = root;
    for part in path[root..].split('\\') {
        let end = offset + part.len();
        if !part.is_empty() {
            result.push((part, &path[..end]));
        }
        offset = end + 1;
    }
    result
}

fn target(raw: &str, current: Option<&str>) -> Result<String, &'static str> {
    let text = raw.trim().trim_matches('"').trim();
    if text.is_empty() {
        return Err(crate::tr_src!("addressBar", "请输入文件夹路径"));
    }
    if matches!(text, "thispc:" | "recycle:") {
        return Ok(text.into());
    }
    let path = text.strip_prefix("fs:").unwrap_or(text).replace('/', "\\");
    if let Some(unc) = path.strip_prefix("\\\\") {
        let mut parts = unc.split('\\');
        if parts.next().unwrap_or_default().is_empty()
            || parts.next().unwrap_or_default().is_empty()
        {
            return Err(crate::tr_src!("addressBar", "网络路径需要服务器名和共享名"));
        }
    } else if path.as_bytes().get(1) == Some(&b':') {
        if !path.as_bytes()[0].is_ascii_alphabetic()
            || (path.len() > 2 && path.as_bytes()[2] != b'\\')
        {
            return Err(crate::tr_src!("addressBar", "请在盘符后输入反斜杠"));
        }
    } else {
        if path.is_empty() || path.contains(':') {
            return Err(crate::tr_src!("addressBar", "请输入有效的文件夹路径"));
        }
        let current = current.ok_or(crate::tr_src!("addressBar", "请输入完整路径"))?;
        let base = if path.starts_with('\\') {
            crumbs(current)[0].1
        } else {
            current
        };
        return Ok(bosun_core::normalize_path(&format!("{base}\\{path}")));
    }
    Ok(bosun_core::normalize_path(&path))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileAction {
    Navigate,
    Open,
    Preview,
}

fn enter_binding(modifiers: Modifiers) -> Option<&'static str> {
    if modifiers.platform {
        return None;
    }
    Some(match (modifiers.control, modifiers.shift, modifiers.alt) {
        (false, false, false) => "enter",
        (false, true, false) => "shift+enter",
        (true, false, false) => "ctrl+enter",
        (false, false, true) => "alt+enter",
        (true, true, false) => "ctrl+shift+enter",
        (true, false, true) => "ctrl+alt+enter",
        (false, true, true) => "shift+alt+enter",
        (true, true, true) => "ctrl+shift+alt+enter",
    })
}

impl FilePanel {
    pub(crate) fn edit_address(&mut self, window: &mut Window, cx: &mut Context<RootView>) {
        let text = self
            .path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.location.clone());
        let editor = cx.new(|cx| Editor {
            focus: cx.focus_handle(),
            buffer: Buffer::selected(text),
            layout: Default::default(),
            search: false,
            masked: false,
            search_cancelled: false,
        });
        let focus = editor.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.address = Some(editor);
        self.filter_focused = false;
        cx.notify();
    }

    pub(crate) fn editing_address(&self) -> bool {
        self.address.is_some()
    }

    pub(crate) fn address_text(&self, cx: &Context<RootView>) -> Option<String> {
        self.address
            .as_ref()
            .map(|e| e.read(cx).buffer.text.clone())
    }

    pub(super) fn dismiss_blurred_address(&mut self, window: &Window, cx: &Context<RootView>) {
        if self
            .address
            .as_ref()
            .is_some_and(|e| !e.read(cx).focus.is_focused(window))
        {
            self.address = None;
        }
    }

    fn close_address(&mut self, window: &mut Window, cx: &mut Context<RootView>) {
        self.address = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

}

impl RootView {
    pub(crate) fn address_key(
        &mut self,
        pid: &str,
        key: &str,
        modifiers: Modifiers,
        probe: Option<&str>,
        window: &mut Window,
        cx: &mut Context<RootView>,
    ) -> bool {
        let Some(editor) = self.panel_for(pid).address.clone() else {
            return false;
        };
        if editor.read(cx).buffer.marked.is_some() {
            // 组合输入期间方向键和回车属于输入法。
            return false;
        }
        match key {
            "escape" => self.panel_mut_for(pid).close_address(window, cx),
            "enter" => {
                let Some(binding) = enter_binding(modifiers) else { return true };
                let action = [(ADDRESS_NAVIGATE, FileAction::Navigate), (ADDRESS_OPEN, FileAction::Open),
                    (ADDRESS_PREVIEW, FileAction::Preview)]
                    .into_iter().find_map(|(setting, action)| (self.settings().text_value(setting) == binding).then_some(action));
                let Some(action) = action else { return true };
                let panel = self.panel_for(pid);
                let raw = editor.read(cx).buffer.text.clone();
                let path = panel.path.as_ref().and_then(|p| p.to_str());
                match target(&raw, path) {
                    Ok(path) if matches!(path.as_str(), "thispc:" | "recycle:") => {
                        self.navigate_address(pid, &path, window, cx);
                    }
                    Ok(path) => self.submit_path(pid, editor, raw, path, action, window, cx),
                    Err(message) => {
                        self.panel_mut_for(pid).status_message = Some(message.into());
                        cx.notify();
                    }
                }
            }
            _ => {
                let handled = editor.update(cx, |edit, cx| {
                    let result = edit.buffer.key(key, modifiers, probe);
                    window.notify_text_input_changed(&edit.focus);
                    cx.notify();
                    result
                });
                match handled {
                    Ok(value) => return value,
                    Err(message) => {
                        self.panel_mut_for(pid).status_message = Some(message);
                        cx.notify();
                    }
                }
            }
        }
        true
    }

    fn navigate_address(&mut self, pid: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.panel_mut_for(pid);
        match panel.navigate(path, cx) {
            Ok(_) => panel.close_address(window, cx),
            Err(message) => {
                panel.status_message = Some(message);
                cx.notify();
            }
        }
    }

    fn submit_path(
        &mut self, pid: &str, editor: gpui::Entity<Editor>, raw: String, path: String,
        action: FileAction, window: &Window, cx: &mut Context<Self>,
    ) {
        let panel = self.panel_mut_for(pid);
        panel.address_request = panel.address_request.wrapping_add(1);
        let request = panel.address_request;
        let pid = pid.to_owned();
        let editor = editor.downgrade();
        let lookup = path.clone();
        let metadata = cx.background_executor().spawn(async move { std::fs::metadata(lookup) });
        cx.spawn_in(window, async move |root, cx| {
            let result = metadata.await;
            let _ = root.update_in(cx, |root, window, cx| {
                let Some(panel) = root.panes.get(&pid) else { return };
                if !root.is_active_pane(&pid)
                    || panel.address_request != request
                    || !panel.address.as_ref().is_some_and(|current| *current == editor
                        && current.read(cx).focus.is_focused(window)
                        && current.read(cx).buffer.text == raw)
                {
                    return;
                }
                match result {
                    Ok(metadata) if metadata.is_dir() => root.navigate_address(&pid, &path, window, cx),
                    Ok(_) if action == FileAction::Navigate => {
                        if let Some(parent) = Path::new(&path).parent().and_then(Path::to_str) {
                            root.navigate_address(&pid, parent, window, cx);
                        }
                    }
                    Ok(_) if action == FileAction::Preview => {
                        root.panel_mut_for(&pid).close_address(window, cx);
                        root.view_item(&path, cx);
                    }
                    Ok(_) => match bosun_win::shell_open::open(&path) {
                        Ok(()) => root.panel_mut_for(&pid).close_address(window, cx),
                        Err(error) => {
                            root.panel_mut_for(&pid).status_message = Some(error);
                            cx.notify();
                        }
                    },
                    Err(error) => {
                        root.panel_mut_for(&pid).status_message = Some(crate::tr_src_args!("addressBar", "无法访问路径：{error}", "无法访问路径：{error}", &[("error", &(error))]));
                        cx.notify();
                    }
                }
            });
        }).detach();
    }
}

pub(super) fn standalone(root: &RootView, pid: &str, cx: &mut Context<RootView>) -> AnyElement {
    div()
        .h(theme::toolbar_height())
        .px(px(4.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .child(render(root, pid, cx))
        .into_any_element()
}

pub(super) fn render(
    root: &RootView,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let panel = root.panel_for(pid);
    let id = SharedString::from(pid);
    let bar = div()
        .id(SharedString::from(format!("address-{pid}")))
        .flex_1()
        .min_w(px(0.))
        .h(px(30.))
        .mx(px(5.))
        .px(px(7.))
        .flex()
        .items_center()
        .gap(px(3.))
        .rounded(px(5.))
        .bg(theme::field(panel.address.is_some()))
        .hover(|style| style.border_color(theme::selection_border()))
        .border_1()
        .border_color(if panel.address.is_some() {
            theme::accent()
        } else {
            theme::input_border()
        })
        .overflow_hidden()
        .text_size(px(12.5))
        .text_color(theme::text_primary())
        .cursor(CursorStyle::IBeam)
        .child(icon_font::icon("folder", 15., theme::icon_color()));

    if let Some(editor) = panel.address.clone() {
        let outside = id.clone();
        return bar
            .on_mouse_down_out(cx.listener(move |root, _: &MouseDownEvent, window, cx| {
                if root.file_menu.is_some() { return; }
                if let Some(panel) = root.panes.get_mut(outside.as_ref()) {
                    if let Some(editor) = panel.address.take() {
                        if editor.read(cx).focus.is_focused(window) {
                            window.focus(&panel.list_focus, cx);
                        }
                        cx.notify();
                    }
                }
            }))
            .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                if root.address_key(
                    id.as_ref(),
                    &stroke.key.to_ascii_lowercase(),
                    stroke.modifiers,
                    None,
                    window,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            }))
            .child(editor)
            .into_any_element();
    }

    let path = panel
        .path
        .as_ref()
        .and_then(|p| p.to_str())
        .unwrap_or(&panel.location);
    bar.child(render_crumbs(path.to_string(), id.clone(), cx))
        .on_click(cx.listener(move |root, _: &ClickEvent, window, cx| {
            root.activate_pane(id.as_ref(), cx);
            root.panel_mut_for(id.as_ref()).edit_address(window, cx);
        }))
        .into_any_element()
}

const CRUMB_PADDING: f32 = 8.;
const CRUMB_GAP: f32 = 3.;
const CHEVRON_WIDTH: f32 = 11.;
const CRUMB_SEPARATOR: f32 = CHEVRON_WIDTH + 2. * CRUMB_GAP;

pub(crate) struct CrumbMenu {
    pane: SharedString,
    at: Point<Pixels>,
    ancestors: bool,
    entries: Option<Result<Vec<DirChild>, String>>,
    cursor: Option<usize>,
    scroll: gpui::ScrollHandle,
    _load: Option<gpui::Task<()>>,
}

impl RootView {
    fn show_crumb_menu(
        &mut self, pane: SharedString, at: Point<Pixels>, path: String, ancestors: Vec<DirChild>,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.focus_content_pane(&pane, window, cx);
        let show_ancestors = !ancestors.is_empty();
        let load = (!show_ancestors).then(|| {
            let task = cx.background_executor().spawn(async move { crate::nav_tree::children_for(&path) });
            cx.spawn(async move |root, cx| {
                let entries = task.await;
                let _ = root.update(cx, |root, cx| {
                    if let Some(menu) = &mut root.crumb_menu {
                        menu.entries = Some(entries);
                        cx.notify();
                    }
                });
            })
        });
        self.crumb_menu = Some(CrumbMenu {
            pane, at, ancestors: show_ancestors, entries: show_ancestors.then_some(Ok(ancestors)),
            cursor: None, scroll: gpui::ScrollHandle::new(), _load: load,
        });
        cx.notify();
    }

    pub(crate) fn dismiss_crumb_menu(&mut self, cx: &mut Context<Self>) {
        if self.crumb_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn crumb_menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &mut self.crumb_menu else { return false };
        if key == "escape" {
            self.dismiss_crumb_menu(cx);
            return true;
        }
        if !matches!(key, "up" | "down" | "enter" | "right") {
            return false;
        }
        let Some(Ok(entries)) = &menu.entries else { return true };
        if entries.is_empty() {
            return true;
        }
        match key {
            "up" | "down" => {
                let count = entries.len();
                let index = match menu.cursor {
                    Some(index) if key == "up" => (index + count - 1) % count,
                    Some(index) => (index + 1) % count,
                    None if key == "up" => count - 1,
                    None => 0,
                };
                menu.cursor = Some(index);
                menu.scroll.scroll_to_item(index);
                cx.notify();
            }
            _ => {
                if let Some(index) = menu.cursor {
                    let (pane, at, path) = (menu.pane.clone(), menu.at, entries[index].path.clone());
                    if key == "enter" {
                        self.dismiss_crumb_menu(cx);
                        self.navigate_address(&pane, &path, window, cx);
                    } else if menu.ancestors {
                        self.show_crumb_menu(pane, at, path, Vec::new(), window, cx);
                    }
                }
            }
        }
        true
    }
}

pub(crate) fn render_crumb_menu(root: &RootView, cx: &mut Context<RootView>) -> Option<AnyElement> {
    let menu = root.crumb_menu.as_ref()?;
    // 柔光纹理按窗口坐标采样，必须留在滚动视口之外。
    let frame = div().id("crumb-menu").w(px(260.)).p(px(4.))
        .rounded(px(8.)).border_1().border_color(theme::input_border())
        .floating_surface(7.).shadow_lg().text_size(px(13.))
        .occlude()
        .on_mouse_down_out(cx.listener(|root, _, _, cx| root.dismiss_crumb_menu(cx)));
    let overflow = matches!(&menu.entries, Some(Ok(entries)) if entries.len() > 10);
    let mut body = div().id("crumb-rows").max_h(px(290.)).overflow_y_scroll()
        .track_scroll(&menu.scroll).when(overflow, |list| list.pr(px(8.)));
    let status = match &menu.entries {
        None => Some(crate::tr_src!("addressBar", "正在读取子目录…").to_owned()),
        Some(Err(error)) => Some(error.clone()),
        Some(Ok(entries)) if entries.is_empty() => Some(crate::tr_src!("addressBar", "没有子目录").to_owned()),
        Some(Ok(entries)) => {
            body = body.children(entries.iter().enumerate().map(|(index, entry)| {
                let pane = menu.pane.clone();
                let path = entry.path.clone();
                let mut row = div().id(index).h(px(28.)).flex().items_center().px(px(8.)).gap_2()
                    .rounded(px(4.)).cursor_pointer()
                    .when(menu.cursor == Some(index), |row| row.bg(theme::palette_selected()))
                    .hover(|style| style.bg(theme::row_hover_background()))
                    .child(icon_font::icon("folder", 15., theme::icon_color()))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap()
                        .text_ellipsis().child(entry.name.clone()))
                    .on_click(cx.listener(move |root, _, window, cx| {
                        root.dismiss_crumb_menu(cx);
                        root.navigate_address(&pane, &path, window, cx);
                    }));
                if menu.ancestors {
                    let (pane, at, path) = (menu.pane.clone(), menu.at, entry.path.clone());
                    row = row.child(div().id("children").size(px(23.)).flex().items_center()
                        .justify_center().rounded(px(4.)).hover(|style| style.bg(theme::hover_background()))
                        .child(icon_font::icon("chevron-right", 12., theme::icon_color()))
                        .on_click(cx.listener(move |root, _, window, cx| {
                            cx.stop_propagation();
                            root.show_crumb_menu(pane.clone(), at, path.clone(), Vec::new(), window, cx);
                        })));
                }
                row
            }));
            None
        }
    };
    body = body.children(status.map(|text| div().px(px(8.)).py(px(6.))
        .text_color(theme::text_secondary()).child(text)));
    let viewport = div().relative().child(body).when(overflow, |view| {
        view.child(crate::nav_tree::navigation_scrollbar("crumb", menu.scroll.clone(), None, cx))
    });
    Some(div().absolute().top(px(0.)).left(px(0.))
        .child(anchored().position(menu.at).snap_to_window().child(frame.child(viewport))).into_any_element())
}

/// 先尝试完整路径。需要折叠时，保留当前目录和尽可能多的上级。
fn visible_crumbs(widths: &[f32], ellipsis: f32, budget: f32) -> Vec<(usize, bool)> {
    let Some(last) = widths.len().checked_sub(1) else { return Vec::new() };
    let complete = widths.iter().sum::<f32>() + last as f32 * CRUMB_SEPARATOR;
    if complete <= budget {
        return (0..=last).map(|index| (index, false)).collect();
    }

    let mut suffix_width = 0.;
    let mut suffix = None;
    for start in (1..=last).rev() {
        suffix_width += widths[start] + CRUMB_SEPARATOR;
        if suffix_width + ellipsis > budget {
            break;
        }
        let root_width = widths[0] + CRUMB_SEPARATOR;
        let show_root = start > 1 && root_width + ellipsis + suffix_width <= budget;
        suffix = Some((start, show_root));
    }

    let Some((start, show_root)) = suffix else { return vec![(last, false)] };
    let mut shown = Vec::new();
    if show_root {
        shown.push((0, false));
    }
    shown.push((start - 1, true));
    shown.extend((start..=last).map(|index| (index, false)));
    shown
}

fn render_crumbs(path: String, pane: SharedString, cx: &Context<RootView>) -> AnyElement {
    let root = cx.weak_entity();
    // 这个回调在布局后运行，使用路径栏的实际内宽。
    container_query(move |space, window, _| {
        let parts = crumbs(&path);
        let style = window.text_style();
        let measure = |label: &str| {
            let run = TextRun {
                len: label.len(),
                font: style.font(),
                color: theme::text_primary().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let text = window.text_system().shape_line(SharedString::from(label.to_owned()), px(12.5), &[run], None);
            f32::from(text.width()).ceil() + CRUMB_PADDING
        };
        let widths: Vec<_> = parts.iter().map(|(label, _)| measure(label)).collect();
        let ellipsis = measure("…");
        let directory = Path::new(&path).is_absolute();
        let budget = (f32::from(space.width) - if directory { CRUMB_SEPARATOR } else { 0. }).max(0.);
        let mut selected = visible_crumbs(&widths, ellipsis, budget);
        let narrow = directory && parts.len() > 1 && selected.len() == 1
            && budget > ellipsis + CRUMB_SEPARATOR;
        if narrow {
            selected.insert(0, (parts.len() - 2, true));
        }
        let mut row = div().size_full().flex().items_center().gap(px(CRUMB_GAP)).overflow_hidden();
        for (position, &(index, collapsed)) in selected.iter().enumerate() {
            let (label, destination) = parts[index];
            let label_budget = if narrow && !collapsed { budget - ellipsis - CRUMB_SEPARATOR } else { budget };
            let width = if collapsed { ellipsis } else { widths[index] }.min(label_budget);
            let weak = root.clone();
            let pid = pane.clone();
            let dest = destination.to_owned();
            let ancestors: Vec<_> = if collapsed {
                let start = if position == 0 { 0 } else { selected[position - 1].0 + 1 };
                parts[start..=index].iter().map(|&(name, path)| DirChild {
                    name: name.to_owned(), path: path.to_owned(),
                }).collect()
            } else {
                Vec::new()
            };
            row = row.child(
                div().id(SharedString::from(format!("crumb-{pane}-{index}-{collapsed}")))
                    .w(px(width)).flex_shrink_0().px(px(CRUMB_PADDING / 2.)).h(px(22.))
                    .flex().items_center().rounded(px(3.)).cursor_pointer()
                    .hover(|s| s.bg(theme::row_hover_background()))
                    .on_click(move |event: &ClickEvent, window, app| {
                        app.stop_propagation();
                        let _ = weak.update(app, |root, cx| {
                            if collapsed {
                                root.show_crumb_menu(pid.clone(), event.position() + point(px(0.), px(13.)),
                                    dest.clone(), ancestors.clone(), window, cx);
                            } else {
                                root.dismiss_crumb_menu(cx);
                                root.focus_content_pane(&pid, window, cx);
                                root.navigate_address(&pid, &dest, window, cx);
                            }
                        });
                    })
                    .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis()
                        .child(SharedString::from(if collapsed { "…" } else { label }.to_owned()))),
            );
            if directory && !collapsed {
                let (weak, pid, dest) = (root.clone(), pane.clone(), destination.to_owned());
                row = row.child(div().id(("crumb-children", index)).w(px(CHEVRON_WIDTH)).h(px(22.))
                    .flex_shrink_0().flex().items_center().justify_center().rounded(px(3.))
                    .cursor_pointer().hover(|style| style.bg(theme::row_hover_background()))
                    .tooltip(crate::file_panel::toolbar_tip(crate::tr_src!("addressBar", "查看子目录")))
                    .child(icon_font::icon("chevron-down", CHEVRON_WIDTH, theme::text_secondary()))
                    .on_click(move |event: &ClickEvent, window, app| {
                        app.stop_propagation();
                        let _ = weak.update(app, |root, cx| root.show_crumb_menu(pid.clone(),
                            event.position() + point(px(0.), px(13.)), dest.clone(), Vec::new(), window, cx));
                    }));
            }
        }
        row
    })
    .flex_1()
    .min_w(px(0.))
    .h(px(22.))
    .into_any_element()
}

/// 内部索引使用 UTF-8 字节，只有输入法协议需要转换为 UTF-16。
#[derive(Default)]
struct Buffer {
    text: String,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
}

impl Buffer {
    fn selected(text: String) -> Self {
        Self {
            cursor: text.len(),
            text,
            ..Default::default()
        }
    }

    fn range(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn replace(&mut self, range: Range<usize>, raw: &str) {
        let text = raw.lines().next().unwrap_or("").replace(['\r', '\0'], "");
        self.cursor = range.start + text.len();
        self.anchor = self.cursor;
        self.text.replace_range(range, &text);
        self.marked = None;
    }

    fn select(&mut self, to: usize, extend: bool) {
        self.cursor = to;
        if !extend {
            self.anchor = to;
        }
    }

    fn key(&mut self, key: &str, mods: Modifiers, probe: Option<&str>) -> Result<bool, String> {
        let range = self.range();
        let previous = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |p| p.0);
        let next = self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8());
        match key {
            "a" | "l" if mods.control => {
                self.anchor = 0;
                self.cursor = self.text.len();
            }
            "c" | "x" if mods.control => {
                if !range.is_empty() {
                    clipboard::set_text(&self.text[range.clone()])?;
                    if key == "x" {
                        self.replace(range, "");
                    }
                }
            }
            "v" if mods.control => {
                let text = clipboard::read_text()?;
                if !text.is_empty() {
                    self.replace(range, &text);
                }
            }
            "home" => self.select(0, mods.shift),
            "end" => self.select(self.text.len(), mods.shift),
            "left" | "right" => {
                let left = key == "left";
                let to = if !range.is_empty() && !mods.shift {
                    if left {
                        range.start
                    } else {
                        range.end
                    }
                } else if mods.control && left {
                    self.text[..previous]
                        .rfind(['\\', '/'])
                        .map_or(0, |i| i + 1)
                } else if mods.control {
                    self.text[next..]
                        .find(['\\', '/'])
                        .map_or(self.text.len(), |i| next + i + 1)
                } else if left {
                    previous
                } else {
                    next
                };
                self.select(to, mods.shift);
            }
            "backspace" | "delete" => {
                let remove = if !range.is_empty() {
                    range
                } else if key == "backspace" {
                    previous..self.cursor
                } else {
                    self.cursor..next
                };
                self.replace(remove, "");
            }
            _ if !mods.control && !mods.alt && probe.is_some() => {
                self.replace(range, probe.unwrap())
            }
            // 普通文字由 GPUI 的输入法通道插入。这里再读 key_char 会输入两次。
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn utf16(&self, i: usize) -> usize {
        self.text[..i].encode_utf16().count()
    }
    fn bytes(&self, units: Range<usize>) -> Range<usize> {
        let offset = |n| {
            let mut count = 0;
            for (i, c) in self.text.char_indices() {
                if count >= n {
                    return i;
                }
                count += c.len_utf16();
            }
            self.text.len()
        };
        offset(units.start)..offset(units.end.max(units.start))
    }
}

pub(crate) struct Editor {
    focus: FocusHandle,
    buffer: Buffer,
    layout: Rc<RefCell<Option<(ShapedLine, Point<Pixels>)>>>,
    search: bool,
    masked: bool,
    search_cancelled: bool,
}

impl Editor {
    pub(super) fn rename(focus: FocusHandle, name: &str, directory: bool) -> Self {
        let mut editor = Self::text_field(focus);
        editor.buffer = Buffer::selected(name.to_owned());
        if !directory {
            if let Some(stem) = std::path::Path::new(name).file_stem().and_then(|s| s.to_str()) {
                editor.buffer.anchor = 0;
                editor.buffer.cursor = stem.len();
            }
        }
        editor
    }
    pub(crate) fn text_field(focus: FocusHandle) -> Self {
        let mut editor = Self::search(focus, "");
        editor.search = false;
        editor
    }

    pub(crate) fn search(focus: FocusHandle, text: &str) -> Self {
        let mut editor = Self {
            focus,
            buffer: Buffer::default(),
            layout: Default::default(),
            search: true,
            masked: false,
            search_cancelled: false,
        };
        editor.set_search_text(text);
        editor
    }

    pub(crate) fn password(focus: FocusHandle) -> Self {
        let mut editor = Self::search(focus, "");
        editor.masked = true;
        editor
    }

    pub(crate) fn set_search_text(&mut self, text: &str) {
        self.buffer = Buffer { text: text.to_string(), anchor: text.len(), cursor: text.len(), marked: None };
        self.search_cancelled = false;
    }

    /// 填充但把光标放在开头：长值（PATH 等）默认显示前缀而不是尾巴。
    pub(crate) fn set_search_text_start(&mut self, text: &str) {
        self.buffer = Buffer { text: text.to_string(), anchor: 0, cursor: 0, marked: None };
        self.search_cancelled = false;
    }

    pub(super) fn take_search_cancelled(&mut self) -> bool {
        std::mem::take(&mut self.search_cancelled)
    }

    pub(crate) fn has_composition(&self) -> bool {
        self.buffer.marked.is_some()
    }

    pub(crate) fn insert_text(&mut self, text: &str) -> bool {
        if self.has_composition() {
            return false;
        }
        self.buffer.replace(self.buffer.range(), text);
        true
    }

    pub(crate) fn completion_input(&self) -> Option<(&str, Range<usize>)> {
        Some((self.committed_search_text()?, self.buffer.range()))
    }

    pub(crate) fn replace_completion(&mut self, range: Range<usize>, text: &str) {
        self.buffer.replace(range, text);
    }

    pub(crate) fn committed_search_text(&self) -> Option<&str> {
        (!self.has_composition()).then_some(self.buffer.text.as_str())
    }

    pub(crate) fn search_key(&mut self, key: &str, modifiers: Modifiers, probe: Option<&str>) -> Result<bool, String> {
        if self.masked && modifiers.control && matches!(key, "c" | "x") { return Ok(true); }
        if key == "l" && modifiers.control { return Ok(false); }
        self.buffer.key(key, modifiers, probe)
    }

    fn discard_search_composition(&mut self, text: &str) -> bool {
        // Windows IME 可以先消费 Esc，再以空组合串通知应用。
        if self.search && text.is_empty() && self.has_composition() {
            self.set_search_text("");
            self.search_cancelled = true;
            return true;
        }
        false
    }


    fn hit(&self, x: Pixels) -> Option<usize> {
        let layout = self.layout.borrow();
        let (line, origin) = layout.as_ref()?;
        let index = line.closest_index_for_x(x - origin.x);
        if self.masked {
            return Some(self.buffer.text.char_indices().nth(index / '•'.len_utf8())
                .map_or(self.buffer.text.len(), |(i, _)| i));
        }
        (line.text.as_ref() == self.buffer.text.as_str()).then_some(index)
    }

    fn display_offset(&self, byte: usize) -> usize {
        if self.masked { self.buffer.text[..byte].chars().count() * '•'.len_utf8() } else { byte }
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = cx.entity();
        let focus = self.focus.clone();
        let text = SharedString::from(if self.masked {
            "•".repeat(self.buffer.text.chars().count())
        } else { self.buffer.text.clone() });
        let cursor = self.display_offset(self.buffer.cursor);
        let display = |r: Range<usize>| self.display_offset(r.start)..self.display_offset(r.end);
        let selected = display(self.buffer.range());
        let marked = self.buffer.marked.clone().map(display);
        let layout = self.layout.clone();
        div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .h(px(21.))
            .when(!self.search, |element| element.track_focus(&self.focus))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if let Some(offset) = this.hit(event.position.x) {
                        if event.click_count > 1 {
                            this.buffer.anchor = 0;
                            this.buffer.cursor = this.buffer.text.len();
                        } else {
                            this.buffer.select(offset, event.modifiers.shift);
                        }
                        window.notify_text_selection_changed(&this.focus);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    if let Some(offset) = this.hit(event.position.x) {
                        this.buffer.select(offset, true);
                        window.notify_text_selection_changed(&this.focus);
                        cx.notify();
                    }
                }
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        window.handle_input(&focus, ElementInputHandler::new(bounds, editor), cx);
                        let focused = focus.is_focused(window);
                        let style = window.text_style();
                        let run = TextRun {
                            len: text.len(),
                            font: style.font(),
                            color: theme::text_primary().into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window
                            .text_system()
                            .shape_line(text, px(12.5), &[run], None);
                        let shift =
                            (line.x_for_index(cursor) - bounds.size.width + px(2.)).max(px(0.));
                        let origin = point(bounds.left() - shift, bounds.top());
                        let x = |i| origin.x + line.x_for_index(i);
                        let start = x(selected.start);
                        let width = (x(selected.end) - start).max(px(1.));
                        let color = if selected.is_empty() {
                            theme::text_primary()
                        } else {
                            gpui::rgba(0x328aca99)
                        };
                        if focused {
                            window.paint_quad(fill(
                                Bounds::new(point(start, origin.y + px(2.)), size(width, px(17.))),
                                color,
                            ));
                        }
                        if let Some(r) = marked {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(x(r.start), origin.y + px(19.)),
                                    size(x(r.end) - x(r.start), px(1.)),
                                ),
                                theme::accent(),
                            ));
                        }
                        let _ = line.paint(
                            origin,
                            bounds.size.height,
                            gpui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        *layout.borrow_mut() = Some((line, origin));
                    },
                )
                .size_full(),
            )
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        requested: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.buffer.bytes(requested);
        *actual = Some(self.buffer.utf16(r.start)..self.buffer.utf16(r.end));
        if self.masked { return Some("*".repeat(self.buffer.text[r].encode_utf16().count())); }
        Some(self.buffer.text[r].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let r = self.buffer.range();
        Some(UTF16Selection {
            range: self.buffer.utf16(r.start)..self.buffer.utf16(r.end),
            reversed: self.buffer.cursor < self.buffer.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer
            .marked
            .clone()
            .map(|r| self.buffer.utf16(r.start)..self.buffer.utf16(r.end))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.marked = None;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discard_search_composition(text) {
            self.unmark_text(window, cx);
            return;
        }
        let r = range
            .map(|r| self.buffer.bytes(r))
            .or_else(|| self.buffer.marked.clone())
            .unwrap_or_else(|| self.buffer.range());
        self.buffer.replace(r, text);
        self.unmark_text(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.discard_search_composition(text) {
            self.unmark_text(window, cx);
            return;
        }
        let r = range
            .map(|r| self.buffer.bytes(r))
            .or_else(|| self.buffer.marked.clone())
            .unwrap_or_else(|| self.buffer.range());
        let start = r.start;
        self.buffer.replace(r, text);
        let end = self.buffer.cursor;
        if start != end {
            self.buffer.marked = Some(start..end);
            if let Some(selection) = selection {
                let offset = self.buffer.utf16(start);
                let max = self.buffer.utf16(end) - offset;
                let selected = self
                    .buffer
                    .bytes(offset + selection.start.min(max)..offset + selection.end.min(max));
                self.buffer.anchor = selected.start;
                self.buffer.cursor = selected.end;
            }
        }
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.borrow();
        let Some((line, origin)) = layout.as_ref() else {
            return self.search.then_some(bounds);
        };
        if !self.masked && line.text.as_ref() != self.buffer.text.as_str() {
            return None;
        }
        let r = self.buffer.bytes(range);
        Some(Bounds::from_corners(
            point(origin.x + line.x_for_index(self.display_offset(r.start)), bounds.top()),
            point(origin.x + line.x_for_index(self.display_offset(r.end)), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.hit(p.x).map(|i| self.buffer.utf16(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn breadcrumbs_fit_the_measured_width() {
        let widths = [24., 90., 50., 35., 40.];
        let complete = widths.iter().sum::<f32>() + 4. * CRUMB_SEPARATOR;
        assert_eq!(visible_crumbs(&widths, 16., complete), vec![(0, false), (1, false), (2, false), (3, false), (4, false)]);
        assert_eq!(visible_crumbs(&widths, 16., 240.), vec![(0, false), (1, true), (2, false), (3, false), (4, false)]);
        assert_eq!(visible_crumbs(&widths, 16., 128.), vec![(2, true), (3, false), (4, false)]);
        assert_eq!(visible_crumbs(&widths, 16., 60.), vec![(4, false)]);
        assert_eq!(visible_crumbs(&[30., 40., 30., 40., 30.], 16., 240.).len(), 5);
    }

    #[test]
    fn crumbs_preserve_drive_and_unc_prefixes() {
        assert_eq!(
            crumbs(r"C:\中文\A B"),
            [
                (r"C:\", r"C:\"),
                ("中文", r"C:\中文"),
                ("A B", r"C:\中文\A B")
            ]
        );
        assert_eq!(
            crumbs(r"\\server\shared\a"),
            [
                (r"\\server\shared", r"\\server\shared"),
                ("a", r"\\server\shared\a")
            ]
        );
        assert_eq!(crumbs(r"D:\"), [(r"D:\", r"D:\")]);
    }

    #[test]
    fn address_targets_are_lexical_and_relative_to_the_current_pane() {
        assert_eq!(target("D:", None), Ok(r"D:\".to_string()));
        assert_eq!(
            target(r#""D:/My Files/区""#, None),
            Ok(r"D:\My Files\区".into())
        );
        assert_eq!(
            target(r"../beta", Some(r"\\server\shared\a")),
            Ok(r"\\server\shared\beta".into())
        );
        assert_eq!(target(r"\beta", Some(r"D:\a")), Ok(r"D:\beta".into()));
        assert!(target(r"\\server", None).is_err());
        assert!(target("D:folder", None).is_err());
        assert!(target("http://invalid", None).is_err());
    }

    #[test]
    fn edit_selection_never_splits_utf8_or_surrogate_pairs() {
        let mut b = Buffer::selected("old".into());
        b.replace(b.range(), "中🦀a\r\nignored");
        assert_eq!(b.text, "中🦀a");
        assert_eq!(&b.text[b.bytes(1..3)], "🦀");
        assert_eq!(b.bytes(2..2), 7..7);
        let mut mods = Modifiers::default();
        b.key("left", mods, None).unwrap();
        mods.shift = true;
        b.key("left", mods, None).unwrap();
        assert_eq!(&b.text[b.range()], "🦀");
        b.key("backspace", mods, None).unwrap();
        assert_eq!(b.text, "中a");
    }
}
