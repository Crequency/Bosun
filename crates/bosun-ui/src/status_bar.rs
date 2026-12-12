//! 状态栏：数据目录（`--path` 隔离的可见证据）+ 项目数/选中数/选中总大小
//! + 外壳状态（窗格/页签/队列/左右下三块的开合）。
//!
//! 数字与探针同源：文件面板数字来自 `FilePanel::metrics()`，队列数字来自
//! `bosun_win::file_ops::snapshot()`（与 `state.fileOps` 同一个快照），所以
//! "界面上看到的"和 `{"cmd":"state"}` 的字段不会各说各话。

use gpui::{div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, SharedString, Styled};

use crate::file_panel::PanelMetrics;
use crate::theme;

/// 外壳状态：由 root 每帧填好再交给状态栏，避免状态栏自己反查视图。
pub struct ShellStatus {
    pub pane_count: usize,
    pub tab_count: usize,
    pub left_visible: bool,
    pub right_visible: bool,
    pub panel_visible: bool,
    pub left_view: String,
}

fn open_mark(visible: bool) -> &'static str {
    if visible {
        "开"
    } else {
        "关"
    }
}

pub fn render(
    mica: bool,
    data_dir: SharedString,
    metrics: &PanelMetrics,
    session_enabled: bool,
    shell: &ShellStatus,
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
    let queue = bosun_win::file_ops::snapshot();
    let queued = queue.pending + usize::from(queue.running.is_some());
    let left_view = match shell.left_view.as_str() {
        "thispc" => "此电脑",
        "recycle" => "回收站",
        _ => "导航树",
    };
    let right = format!(
        "{summary} · {mode} · 窗格 {} · 页签 {} · 队列 {queued} · 侧栏 左{}({left_view}) 右{} 下{}{}",
        shell.pane_count,
        shell.tab_count,
        open_mark(shell.left_visible),
        open_mark(shell.right_visible),
        open_mark(shell.panel_visible),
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
