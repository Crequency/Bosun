//! 状态栏：数据目录（`--path` 隔离的可见证据）+ 项目数/选中数/选中总大小。
//!
//! 数字与 C0 的探针同源：都来自 `FilePanel::metrics()`，所以"界面上看到的"和
//! `{"cmd":"state"}` 的字段不会各说各话。

use gpui::{div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, SharedString, Styled};

use crate::file_panel::PanelMetrics;
use crate::theme;

pub fn render(
    mica: bool,
    data_dir: SharedString,
    metrics: &PanelMetrics,
    session_enabled: bool,
) -> AnyElement {
    let mut summary = format!("{} 个项目", metrics.entry_count);
    if metrics.model_count != metrics.entry_count {
        summary.push_str(&format!(" · 显示 {}", metrics.model_count));
    }
    if metrics.selected_count > 0 {
        summary.push_str(&format!(
            " · {} 项已选 · {}",
            metrics.selected_count,
            bosun_core::entry::format_size(metrics.selected_bytes)
        ));
    }
    if metrics.loading {
        summary.push_str(" · 载入中…");
    }
    if let Some(error) = &metrics.error {
        summary.push_str(&format!(" · {error}"));
    }

    let mode = if metrics.view_mode == "icons" {
        "大图标"
    } else {
        "详情"
    };
    // 拖放结果（复制/移动 + 重名改名）在这里露出来；它是最近一次操作的状态，
    // 下一次拖放覆盖，不参与会话持久化。
    if let Some(message) = &metrics.status_message {
        summary.push_str(&format!(" · {message}"));
    }
    let right = format!(
        "{summary} · {mode}{}",
        if session_enabled { "" } else { " · 会话隔离" }
    );

    div()
        .id("status-bar")
        .h(theme::status_bar_height())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(12.0))
        .bg(theme::status_bar_background(mica))
        .text_size(px(12.0))
        .text_color(theme::text_secondary())
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(data_dir),
        )
        .child(div().whitespace_nowrap().child(right))
        .into_any_element()
}
