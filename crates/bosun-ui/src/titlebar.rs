//! 自绘标题栏。
//!
//! 关键点（M0 实测结论，见 docs/notes-rust-m0.md）：
//! - GPUI 0.3.0 在 `titlebar.appears_transparent = true` 时用 WS_POPUP 建窗，即"无边框"；
//! - 拖动与 caption 按钮**不自己处理鼠标**，而是用 `window_control_area` 让 WM_NCHITTEST
//!   返回 HTCAPTION / HTMINBUTTON / HTMAXBUTTON / HTCLOSE，交给 DefWindowProc —— 这样
//!   拖动、双击最大化、系统菜单、Snap Layouts 全部免费；
//! - 因此按钮的点击不会走 GPUI 的 on_click，`shot` 里也看不到按下态，这是预期。

use gpui::{
    div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    WindowControlArea,
};

use crate::theme;

/// 一个 caption 按钮（最小化 / 最大化 / 关闭）。
///
/// `area` 决定系统把它当哪个非客户区按钮处理；`glyph` 只是视觉，不参与命中。
fn caption_button(
    id: &'static str,
    glyph: &'static str,
    area: WindowControlArea,
    close: bool,
) -> AnyElement {
    let hover = if close {
        theme::close_hover_background()
    } else {
        theme::hover_background()
    };

    div()
        .id(id)
        .w(theme::caption_button_width())
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme::text_primary())
        .text_size(px(12.0))
        .window_control_area(area)
        .hover(|style| style.bg(hover))
        .child(glyph)
        .into_any_element()
}

/// 标题栏整体。左 "Bosun"，右三个系统按钮，中间留空。
pub fn render(mica: bool, title: SharedString) -> AnyElement {
    div()
        .id("bosun-titlebar")
        // 整条标题栏都是拖动区；子元素（按钮）的 hitbox 优先，因为窗口控制命中在窗口层做迭代。
        .window_control_area(WindowControlArea::Drag)
        .h(theme::titlebar_height())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .bg(theme::titlebar_background(mica))
        .child(
            div()
                .pl(px(14.0))
                .text_color(theme::text_primary())
                .text_size(px(17.0))
                .child(title),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .h_full()
                .child(caption_button("caption-min", "—", WindowControlArea::Min, false))
                .child(caption_button("caption-max", "□", WindowControlArea::Max, false))
                .child(caption_button("caption-close", "✕", WindowControlArea::Close, true)),
        )
        .into_any_element()
}
