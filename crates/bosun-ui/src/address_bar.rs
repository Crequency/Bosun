//! 文件窗格的路径栏。导航复用 FilePanel 的历史与异步枚举，输入时不在 UI 线程探测网络路径。

use super::{FilePanel, RootView};
use crate::{icon_font, theme};
use bosun_win::clipboard;
use gpui::{
    canvas, div, fill, point, prelude::*, px, size, AnyElement, Bounds, ClickEvent, Context,
    CursorStyle, ElementInputHandler, EntityInputHandler, FocusHandle, KeyDownEvent, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ShapedLine, SharedString, TextRun,
    UTF16Selection, Window, container_query,
};
use std::{cell::RefCell, ops::Range, rc::Rc};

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
        return Err("请输入文件夹路径");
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
            return Err("网络路径需要服务器名和共享名");
        }
    } else if path.as_bytes().get(1) == Some(&b':') {
        if !path.as_bytes()[0].is_ascii_alphabetic()
            || (path.len() > 2 && path.as_bytes()[2] != b'\\')
        {
            return Err("请在盘符后输入反斜杠");
        }
    } else {
        if path.is_empty() || path.contains(':') {
            return Err("请输入有效的文件夹路径");
        }
        let current = current.ok_or("请输入完整路径")?;
        let base = if path.starts_with('\\') {
            crumbs(current)[0].1
        } else {
            current
        };
        return Ok(bosun_core::normalize_path(&format!("{base}\\{path}")));
    }
    Ok(bosun_core::normalize_path(&path))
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

    pub(crate) fn address_key(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        probe: Option<&str>,
        window: &mut Window,
        cx: &mut Context<RootView>,
    ) -> bool {
        let Some(editor) = self.address.clone() else {
            return false;
        };
        if editor.read(cx).buffer.marked.is_some() {
            // 组合输入期间方向键和回车属于输入法。
            return false;
        }
        match key {
            "escape" => self.close_address(window, cx),
            "enter" => {
                let path = self.path.as_ref().and_then(|p| p.to_str());
                let location = target(&editor.read(cx).buffer.text, path).map_err(str::to_string);
                match location.and_then(|path| self.navigate(&path, cx)) {
                    Ok(_) => self.close_address(window, cx),
                    Err(message) => {
                        self.status_message = Some(message);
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
                        self.status_message = Some(message);
                        cx.notify();
                    }
                }
            }
        }
        true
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
        .bg(gpui::rgb(0x303030))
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
                if root.settings_open() || root.file_menu.is_some() { return; }
                if let Some(panel) = root.panes.get_mut(outside.as_ref()) {
                    if panel.address.is_some() {
                        panel.close_address(window, cx);
                    }
                }
            }))
            .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                if root.panel_mut_for(id.as_ref()).address_key(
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
        let budget = f32::from(space.width).max(0.);
        let selected = visible_crumbs(&widths, ellipsis, budget);
        let mut row = div().size_full().flex().items_center().gap(px(CRUMB_GAP)).overflow_hidden();
        for (position, (index, collapsed)) in selected.into_iter().enumerate() {
            let (label, destination) = parts[index];
            let width = if collapsed { ellipsis } else { widths[index] }.min(budget);
            if position > 0 {
                row = row.child(icon_font::icon("chevron-right", CHEVRON_WIDTH, theme::text_secondary()));
            }
            let root = root.clone();
            let pane = pane.clone();
            let dest = destination.to_owned();
            row = row.child(
                div().id(SharedString::from(format!("crumb-{pane}-{index}-{collapsed}")))
                    .w(px(width)).flex_shrink_0().px(px(CRUMB_PADDING / 2.)).h(px(22.))
                    .flex().items_center().rounded(px(3.)).cursor_pointer()
                    .hover(|s| s.bg(theme::row_hover_background()))
                    .on_click(move |_: &ClickEvent, window, app| {
                        app.stop_propagation();
                        let _ = root.update(app, |root, cx| {
                            root.activate_pane(pane.as_ref(), cx);
                            let panel = root.panel_mut_for(pane.as_ref());
                            if let Err(err) = panel.navigate(&dest, cx) {
                                panel.status_message = Some(err);
                            }
                            window.focus(&panel.list_focus, cx);
                            cx.notify();
                        });
                    })
                    .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis()
                        .child(SharedString::from(if collapsed { "…" } else { label }.to_owned()))),
            );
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
    search_cancelled: bool,
}

impl Editor {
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
            search_cancelled: false,
        };
        editor.set_search_text(text);
        editor
    }

    pub(crate) fn set_search_text(&mut self, text: &str) {
        self.buffer = Buffer { text: text.to_string(), anchor: text.len(), cursor: text.len(), marked: None };
        self.search_cancelled = false;
    }

    pub(super) fn take_search_cancelled(&mut self) -> bool {
        std::mem::take(&mut self.search_cancelled)
    }

    pub(crate) fn has_composition(&self) -> bool {
        self.buffer.marked.is_some()
    }

    pub(crate) fn committed_search_text(&self) -> Option<&str> {
        (!self.has_composition()).then_some(self.buffer.text.as_str())
    }

    pub(crate) fn search_key(&mut self, key: &str, modifiers: Modifiers, probe: Option<&str>) -> Result<bool, String> {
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
        (line.text.as_ref() == self.buffer.text.as_str())
            .then(|| line.closest_index_for_x(x - origin.x))
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = cx.entity();
        let focus = self.focus.clone();
        let text = SharedString::from(self.buffer.text.clone());
        let cursor = self.buffer.cursor;
        let selected = self.buffer.range();
        let marked = self.buffer.marked.clone();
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
        if line.text.as_ref() != self.buffer.text.as_str() {
            return None;
        }
        let r = self.buffer.bytes(range);
        Some(Bounds::from_corners(
            point(origin.x + line.x_for_index(r.start), bounds.top()),
            point(origin.x + line.x_for_index(r.end), bounds.bottom()),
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
