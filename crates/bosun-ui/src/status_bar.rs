//! 状态栏。
//!
//! M0 只报"当前数据目录 + 后端"。它是 `--path` 参数可见性的直接证据：
//! 自动化测试用 `state.dataDir` 断言，人看图时看这一行。

use gpui::{div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, SharedString, Styled};

use crate::theme;

pub fn render(mica: bool, data_dir: SharedString) -> AnyElement {
    div()
        .id("status-bar")
        .h(theme::status_bar_height())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(12.0))
        .bg(theme::status_bar_background(mica))
        .text_size(px(12.0))
        .text_color(theme::text_secondary())
        .child(data_dir)
        .child("gpui 0.3.0 · M0 skeleton")
        .into_any_element()
}