//! 工作区外壳：左侧栏 / 右侧栏 / 下栏，以及它们的分隔条。
//!
//! 宽度与可见性的真值在 bosun_core::ShellLayout 里（可被自检覆盖），这里只画。
//! 所有尺寸由 root 在 render 里算好后传进来：外壳与中央分栏区必须用同一份视口尺寸，
//! 否则拖动分隔条时两边的"可用宽度"会互相打架。

use bosun_core::{ShellTarget, SPLITTER_SIZE};
use gpui::{
    div, px, relative, AnyElement, ClickEvent, Context, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
};

use crate::root::RootView;
use crate::theme;

/// 左侧栏的三个视图：目录树 / 快速访问 / 此电脑。
/// 此电脑与回收站页面本体在中央区（thispc: / recycle: 页签），左栏只放入口。
pub const LEFT_VIEWS: [(&str, &str); 3] = [
    ("tree", "目录树"),
    ("quickaccess", "快速访问"),
    ("thispc", "此电脑"),
];
/// 下栏的两个页签。
pub const BOTTOM_TABS: [(&str, &str); 2] = [("output", "输出"), ("queue", "队列")];

fn placeholder(title: &str, hint: &str) -> AnyElement {
    div()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .px(px(12.0))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(theme::text_secondary())
                .child(SharedString::from(title.to_string())),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme::text_tertiary())
                .text_center()
                .child(SharedString::from(hint.to_string())),
        )
        .into_any_element()
}

/// 左侧栏：三个视图按钮 + 折叠按钮 + 占位内容。
pub fn left_sidebar(root: &mut RootView, width: f32, cx: &mut Context<RootView>) -> AnyElement {
    let mica = root.mica();

    // 三个视图按钮 + 折叠按钮。当前视图的高亮来自 shell.left.view（会话里的槽位值），
    // 与探针 state.leftView 同源（映射在 root.rs 的 view_of_session）。
    let current = crate::root::view_of_session(&root.shell.left.view);
    let mut header = div()
        .id("left-sidebar-header")
        .h(theme::shell_header_height())
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px(px(6.0));
    for (key, label) in LEFT_VIEWS {
        let active = current == key;
        header = header.child(
            div()
                .id(SharedString::from(format!("left-view-{key}")))
                .h(px(20.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .flex_shrink_0()
                .rounded_sm()
                .bg(if active {
                    theme::shell_active_background()
                } else {
                    gpui::rgba(0x00000000)
                })
                .text_size(px(11.0))
                .text_color(if active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
                    root.set_left_view(key, cx);
                }))
                .child(SharedString::from(label)),
        );
    }
    header = header.child(div().flex_1()).child(
        div()
            .id("left-sidebar-collapse")
            .w(px(20.0))
            .h(px(20.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_size(px(12.0))
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener(|root, _event: &ClickEvent, _window, cx| {
                root.toggle_shell(ShellTarget::Left, cx);
            }))
            .child(SharedString::from("«")),
    );

    // 正文交给左栏模块按当前视图渲染；三个视图各自的滚动位置由它持有。
    let body = crate::left_sidebar::render(root, cx);

    div()
        .id("left-sidebar")
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme::sidebar_background(mica))
        .child(header)
        .child(body)
        .into_any_element()
}

/// 右侧栏：预览占位（M4 换成 WebView2 面）。
pub fn right_sidebar(root: &mut RootView, width: f32, cx: &mut Context<RootView>) -> AnyElement {
    let mica = root.mica();
    let header = div()
        .id("right-sidebar-header")
        .h(theme::shell_header_height())
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme::text_secondary())
                .child(SharedString::from("预览")),
        )
        .child(
            div()
                .id("right-sidebar-collapse")
                .w(px(20.0))
                .h(px(20.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .text_size(px(12.0))
                .text_color(theme::text_secondary())
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .on_click(cx.listener(|root, _event: &ClickEvent, _window, cx| {
                    root.toggle_shell(ShellTarget::Right, cx);
                }))
                .child(SharedString::from("»")),
        );

    div()
        .id("right-sidebar")
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme::sidebar_background(mica))
        .child(header)
        .child(placeholder("预览面板", "M4 接入 WebView2：文档 / 图片 / 媒体预览"))
        .into_any_element()
}

/// 下栏：输出 / 队列两个页签。
pub fn bottom_panel(root: &mut RootView, height: f32, cx: &mut Context<RootView>) -> AnyElement {
    let mica = root.mica();
    let active = root.shell.panel.active_tab.min(BOTTOM_TABS.len() - 1);

    let mut tabs = div()
        .id("bottom-panel-tabs")
        .h(theme::shell_header_height())
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px(px(6.0));
    for (index, (_key, label)) in BOTTOM_TABS.iter().enumerate() {
        let is_active = index == active;
        tabs = tabs.child(
            div()
                .id(SharedString::from(format!("bottom-tab-{index}")))
                .h(px(20.0))
                .px(px(9.0))
                .flex()
                .items_center()
                .rounded_sm()
                .bg(if is_active {
                    theme::shell_active_background()
                } else {
                    gpui::rgba(0x00000000)
                })
                .text_size(px(11.0))
                .text_color(if is_active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
                    root.set_bottom_tab(index, cx);
                }))
                .child(SharedString::from(*label)),
        );
    }
    tabs = tabs.child(div().flex_1()).child(
        div()
            .id("bottom-panel-close")
            .w(px(20.0))
            .h(px(20.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_size(px(12.0))
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener(|root, _event: &ClickEvent, _window, cx| {
                root.toggle_shell(ShellTarget::Panel, cx);
            }))
            .child(SharedString::from("×")),
    );

    let body = if active == 0 {
        output_view(root)
    } else {
        queue_view()
    };

    div()
        .id("bottom-panel")
        .h(px(height))
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme::sidebar_background(mica))
        .child(tabs)
        .child(body)
        .into_any_element()
}

fn line(text: String, color: gpui::Rgba) -> AnyElement {
    div()
        .text_size(px(11.0))
        .text_color(color)
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(SharedString::from(text))
        .into_any_element()
}

/// 输出页签：最近的状态消息（与状态栏同一个来源），最新的在最上面。
fn output_view(root: &RootView) -> AnyElement {
    let mut column = div()
        .id("output-list")
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .gap_1()
        .overflow_hidden()
        .px(px(8.0))
        .py(px(4.0));
    if root.output.is_empty() {
        return placeholder("还没有输出", "导航、复制、删除等操作会在这里留一行记录");
    }
    for text in root.output.iter().rev().take(32) {
        column = column.child(line(text.clone(), theme::text_secondary()));
    }
    column.into_any_element()
}

/// 队列页签：直接读 IFileOperation 队列的快照（与 fileOpState 探针同源）。
fn queue_view() -> AnyElement {
    let snapshot = bosun_win::file_ops::snapshot();
    let mut column = div()
        .id("queue-list")
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .gap_1()
        .overflow_hidden()
        .px(px(8.0))
        .py(px(4.0))
        .child(line(
            format!(
                "待处理 {} · 完成 {} · 失败 {}",
                snapshot.pending, snapshot.done, snapshot.failed
            ),
            theme::text_secondary(),
        ));
    if let Some(progress) = snapshot.running.as_ref() {
        let total = progress.total_items.max(1);
        let index = progress.current_index.min(total);
        let ratio = if progress.bytes_total > 0 {
            (progress.bytes_done as f32 / progress.bytes_total as f32).clamp(0.0, 1.0)
        } else {
            index as f32 / total as f32
        };
        column = column
            .child(line(
                format!(
                    "{} {}/{} · {}",
                    progress.kind, index, total, progress.current_name
                ),
                theme::text_primary(),
            ))
            .child(
                div()
                    .h(px(4.0))
                    .w_full()
                    .flex_shrink_0()
                    .rounded_sm()
                    .bg(theme::divider())
                    .child(
                        div()
                            .h_full()
                            .w(relative(ratio.max(0.01)))
                            .rounded_sm()
                            .bg(theme::accent()),
                    ),
            );
    }
    for result in snapshot.recent.iter().rev().take(10) {
        let mark = if result.ok { "完成" } else { "失败" };
        column = column.child(line(
            format!(
                "{mark} · {} · {} 项 · {} ms · {}",
                result.kind, result.completed, result.elapsed_ms, result.target
            ),
            if result.ok {
                theme::text_secondary()
            } else {
                theme::danger()
            },
        ));
    }
    column.into_any_element()
}

/// 侧栏分隔条（竖直，拖宽度）。悬停变 ew-resize，与 Windows 的习惯一致。
pub fn sidebar_splitter(
    _root: &mut RootView,
    target: ShellTarget,
    cx: &mut Context<RootView>,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("splitter-{}", target.as_str())))
        .w(px(SPLITTER_SIZE))
        .h_full()
        .flex_shrink_0()
        .bg(theme::splitter_idle())
        .hover(|style| style.bg(theme::splitter_hover()))
        .cursor_ew_resize()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, event: &MouseDownEvent, _window, cx| {
                root.begin_shell_drag(target, event, cx);
            }),
        )
        // 双击复位到默认宽度：和 VSCode 一致，且省掉"拖回去"的反复微调。
        .on_click(cx.listener(move |root, event: &ClickEvent, _window, cx| {
            if event.click_count() >= 2 {
                root.reset_shell_size(target, cx);
            }
        }))
        .into_any_element()
}

/// 下栏上方的分隔条（水平，拖高度）。
pub fn bottom_splitter(_root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    div()
        .id("splitter-panel")
        .h(px(SPLITTER_SIZE))
        .w_full()
        .flex_shrink_0()
        .bg(theme::splitter_idle())
        .hover(|style| style.bg(theme::splitter_hover()))
        .cursor_ns_resize()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|root, event: &MouseDownEvent, _window, cx| {
                root.begin_shell_drag(ShellTarget::Panel, event, cx);
            }),
        )
        .on_click(cx.listener(|root, event: &ClickEvent, _window, cx| {
            if event.click_count() >= 2 {
                root.reset_shell_size(ShellTarget::Panel, cx);
            }
        }))
        .into_any_element()
}