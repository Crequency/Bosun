//! 自绘标题栏。
//!
//! 关键点（M0 实测结论，见 docs/notes-rust-m0.md）：
//! - GPUI 0.3.0 在 `titlebar.appears_transparent = true` 时用 WS_POPUP 建窗，即"无边框"；
//! - 拖动与 caption 按钮**不自己处理鼠标**，而是用 `window_control_area` 让 WM_NCHITTEST
//!   返回 HTCAPTION / HTMINBUTTON / HTMAXBUTTON / HTCLOSE，交给 DefWindowProc —— 这样
//!   拖动、双击最大化、系统菜单、Snap Layouts 全部免费；
//! - 因此按钮的点击不会走 GPUI 的 on_click，`shot` 里也看不到按下态，这是预期。
//!
//! P3 补的是**悬停**：NC 区收不到 GPUI 的 enter/leave，元素级 `.hover()` 永远不会触发。
//! 所以高亮状态由外部采样后传进 `render`（见 `bosun_win::window_chrome::caption_hover`，
//! RootView 以 60ms 节奏轮询）。这里只管"亮哪一颗、什么颜色"，不猜光标在哪。

use bosun_win::window_chrome::CaptionPart;
use gpui::{
    div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    WindowControlArea,
};

use crate::theme;

/// 一个 caption 按钮（最小化 / 最大化 / 关闭）。
///
/// `area` 决定系统把它当哪个非客户区按钮处理；`glyph` 只是视觉，不参与命中。
/// `part` 是它与采样结果的对应关系（None = 这个位置不该有 hover）。
fn caption_button(
    id: &'static str,
    glyph: &'static str,
    area: WindowControlArea,
    part: CaptionPart,
    hovered: bool,
) -> AnyElement {
    let close = part == CaptionPart::Close;
    let background = if hovered {
        if close {
            theme::close_hover_background()
        } else {
            theme::hover_background()
        }
    } else {
        gpui::rgba(0x00000000)
    };
    // 关闭按钮 hover 时是 #c42b1c 红底：深灰字压在红上会糊，必须换白字。
    let foreground = if close && hovered {
        gpui::rgb(0xffffff)
    } else {
        theme::text_primary()
    };

    div()
        .id(id)
        .w(theme::caption_button_width())
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(background)
        .text_color(foreground)
        .text_size(px(12.0))
        .window_control_area(area)
        .child(glyph)
        .into_any_element()
}

/// 标题栏整体。左 "Bosun"，右三个系统按钮，中间留空。
pub fn render(mica: bool, title: SharedString, hover: CaptionPart) -> AnyElement {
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
                .child(caption_button(
                    "caption-min",
                    "—",
                    WindowControlArea::Min,
                    CaptionPart::Min,
                    hover == CaptionPart::Min,
                ))
                .child(caption_button(
                    "caption-max",
                    "□",
                    WindowControlArea::Max,
                    CaptionPart::Max,
                    hover == CaptionPart::Max,
                ))
                .child(caption_button(
                    "caption-close",
                    "✕",
                    WindowControlArea::Close,
                    CaptionPart::Close,
                    hover == CaptionPart::Close,
                )),
        )
        .into_any_element()
}
