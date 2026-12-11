//! 文件面板占位。
//!
//! M1 会把它换成 `uniform_list` + `bosun-core` 的目录模型；现在放一块能看出布局的可视占位，
//! 这样 M0 截图能证明"标题栏 / 内容 / 状态栏"三段式真的落地了。

use gpui::{div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, Styled};

use crate::theme;

pub fn render(mica: bool) -> AnyElement {
    div()
        .id("file-panel-placeholder")
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .bg(theme::panel_background(mica))
        .child(
            div()
                .text_color(theme::text_secondary())
                .text_size(px(14.0))
                .child("File list lands in M1 / 文件列表在 M1 落地"),
        )
        .into_any_element()
}