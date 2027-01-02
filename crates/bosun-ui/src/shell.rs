//! 工作区外壳：左侧栏 / 右侧栏（含常驻图标栏）/ 下栏，以及它们的分隔条。
//!
//! 宽度与可见性的真值在 bosun_core::ShellLayout 里（可被自检覆盖），这里只画。
//! 所有尺寸由 root 在 render 里算好后传进来：外壳与中央分栏区必须用同一份视口尺寸，
//! 否则拖动分隔条时两边的"可用宽度"会互相打架。
//!
//! P3 的侧栏语义（Qt `RightSidebar.qml` + 设计意图 #7「边栏开关就是工具图标本身」）：
//! - **右栏常驻 36 DIP 图标栏**：点已激活的工具图标 = 收起内容区，点别的 = 切换并展开。
//!   不设独立开关按钮——收起之后图标还在，永远有点得回来的地方。
//! - **左栏没有图标栏**：它的开关是三个视图页签本身（点已激活页签 = 收起，
//!   点别的 = 切换并展开），所以左栏收起后是整条消失，不留空条。
//! - **宽度语义**：右栏总宽 = 36 + 内容宽；内容 min 150 / max min(720, 窗宽×60%)。
//! - **收起 = 三宽度一起收 0**（`SidebarWidths::COLLAPSED`）：Qt 的 SplitView 在
//!   `visible: false` 时不会把子项摘掉，只收 preferred 会留一条空条。

use bosun_core::{ShellTarget, SPLITTER_SIZE};
use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, relative, AnyElement, ClickEvent, Context, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
};

use crate::icon_font;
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
pub const BOTTOM_TABS: [(&str, &str); 2] = [("output", "输出"), ("queue", "任务中心")];

/// 右侧工具的标识、标题和图标。
pub const RIGHT_TOOLS: [(&str, &str, &str); 2] = [
    ("preview", "预览", "eye"),
    ("git", "Git 工作区", "git-branch"),
];

pub(crate) fn left_view_label(key: &str) -> &'static str { match key { "tree" => crate::tr_src!("shell", "目录树"), "quickaccess" => crate::tr_src!("shell", "快速访问"), "thispc" => crate::tr_src!("shell", "此电脑"), _ => "" } }
pub(crate) fn left_view_choices() -> Vec<(&'static str, &'static str)> { LEFT_VIEWS.iter().map(|(key, _)| (*key, left_view_label(key))).collect() }
pub(crate) fn bottom_tab_label(key: &str) -> &'static str { match key { "output" => crate::tr_src!("shell", "输出"), "queue" => crate::tr_src!("shell", "任务中心"), _ => "" } }
pub(crate) fn right_tool_label(key: &str) -> &'static str { match key { "preview" => crate::tr_src!("shell", "预览"), "git" => crate::tr_src!("shell", "Git 工作区"), _ => "" } }


#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabStrip {
    Left,
    Right,
    Bottom,
    Status,
}

struct ShellTabDrag {
    strip: TabStrip,
    key: usize,
    label: SharedString,
}

pub(crate) fn move_item<T>(items: &mut [T], from: usize, to: usize) -> bool {
    if from == to || from >= items.len() || to >= items.len() {
        return false;
    }
    if from < to {
        items[from..=to].rotate_left(1);
    } else {
        items[to..=from].rotate_right(1);
    }
    true
}

pub(crate) fn draggable_tab(
    tab: gpui::Stateful<gpui::Div>,
    strip: TabStrip,
    key: usize,
    label: impl Into<SharedString>,
    cx: &mut Context<RootView>,
) -> gpui::Stateful<gpui::Div> {
    tab.on_drag(ShellTabDrag { strip, key, label: label.into() }, |drag, _, _, cx| {
        use gpui::AppContext;
        cx.new(|_| crate::file_panel::ToolbarTip::plain(drag.label.clone()))
    })
    .drag_over::<ShellTabDrag>(move |style, drag, _, _| {
        if drag.strip == strip && drag.key != key {
            style.bg(theme::palette_selected())
        } else {
            style
        }
    })
    .on_drop(cx.listener(move |root, drag: &ShellTabDrag, _, cx| {
        if drag.strip != strip { return; }
        let order = &mut root.shell.tab_order;
        let slots: &mut [usize] = match strip {
            TabStrip::Left => &mut order.left,
            TabStrip::Right => &mut order.right,
            TabStrip::Bottom => &mut order.bottom,
            TabStrip::Status => &mut order.status,
        };
        let from = slots.iter().position(|&slot| slot == drag.key);
        let to = slots.iter().position(|&slot| slot == key);
        if let (Some(from), Some(to)) = (from, to) {
            if move_item(slots, from, to) {
                root.save_session();
                cx.notify();
            }
        }
    }))
}

/// 侧栏两侧：左栏只有内容，右栏多一条常驻图标栏。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarSide {
    Left,
    Right,
}

impl SidebarSide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    /// 这一侧的常驻图标栏宽度：右栏 36，左栏没有。
    pub fn rail_width(self) -> f32 {
        match self {
            Self::Left => 0.0,
            Self::Right => theme::SHELL_RAIL_WIDTH,
        }
    }
}

/// 侧栏内容列的"三宽度"（preferred / min / max）。
///
/// 为什么保留这个概念：Qt 的 SplitView 必须同时写三个宽度才能真的收掉，
/// 只写 preferred 会留一条空条。GPUI 里宽度是我们自己给的，但这三个数仍是
/// "这一侧能占多宽"的唯一口径——渲染读 preferred，state 拿 min/max 断言，
/// 收起时三个必须同时为 0（自检就是钉这个）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidebarWidths {
    pub preferred: f32,
    pub min: f32,
    pub max: f32,
}

impl SidebarWidths {
    /// 收起态：三个宽度一起归零。
    pub const COLLAPSED: Self = Self {
        preferred: 0.0,
        min: 0.0,
        max: 0.0,
    };

    pub fn is_collapsed(&self) -> bool {
        self.preferred == 0.0 && self.min == 0.0 && self.max == 0.0
    }
}

/// 右栏内容宽的范围：min 150 / max min(720, 窗宽×60%)。
///
/// 窄窗时 `窗宽×60%` 可能小于 150（720 宽的小窗给 150 就是 20%），
/// 那就以下限为准——否则 clamp 的 min > max 会 panic，内容区也会窄到不可用。
pub fn right_content_range(window_width: f32) -> (f32, f32) {
    let max = (window_width * theme::RIGHT_CONTENT_MAX_RATIO).min(theme::RIGHT_CONTENT_MAX);
    (theme::RIGHT_CONTENT_MIN, max.max(theme::RIGHT_CONTENT_MIN))
}

/// 右栏内容宽夹取。探针、拖分隔条、渲染前都走它，不存在绕过的口子。
pub fn clamp_right_content(value: f32, window_width: f32) -> f32 {
    let (min, max) = right_content_range(window_width);
    if !value.is_finite() {
        return min;
    }
    value.clamp(min, max)
}

/// 一侧的宽度真值。`content` 是**内容列**宽度：左栏就是整条，右栏不含 rail。
pub fn sidebar_widths(
    side: SidebarSide,
    visible: bool,
    content: f32,
    window_width: f32,
) -> SidebarWidths {
    if !visible {
        return SidebarWidths::COLLAPSED;
    }
    match side {
        SidebarSide::Left => {
            let min = bosun_core::layout::LEFT_WIDTH_MIN as f32;
            let max = bosun_core::layout::LEFT_WIDTH_MAX as f32;
            let preferred = if content.is_finite() {
                content.clamp(min, max)
            } else {
                min
            };
            SidebarWidths {
                preferred,
                min,
                max,
            }
        }
        SidebarSide::Right => {
            let (min, max) = right_content_range(window_width);
            SidebarWidths {
                preferred: clamp_right_content(content, window_width),
                min,
                max,
            }
        }
    }
}

/// 这一侧在横向布局里实际占的宽度（含常驻 rail；收起时右栏仍占 rail）。
pub fn sidebar_total_width(
    side: SidebarSide,
    visible: bool,
    content: f32,
    window_width: f32,
) -> f32 {
    let widths = sidebar_widths(side, visible, content, window_width);
    side.rail_width() + widths.preferred
}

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

/// WebView2 加载完成后只保留背景，让子窗口的透明像素露出系统材质。
fn preview_surface(mica: bool, ready: bool) -> AnyElement {
    let mut body = div()
        .id("preview-surface")
        .flex_1().min_h(px(0.0)).overflow_hidden()
        .flex().flex_col().items_center().justify_center().gap_1()
        .bg(theme::sidebar_background(mica));
    if !ready {
        body = body.child(icon_font::icon("eye", 24.0, theme::icon_color())).child(
            div().text_size(px(12.0)).text_color(theme::text_secondary()).child(crate::tr_src!("shell", "正在载入预览…")),
        );
    }
    body.into_any_element()
}

/// 左侧栏：三个视图按钮（页签本身就是开关）+ 正文。
///
/// 与 Qt 一致的点击语义：点**已激活**的页签收起整条左栏，点别的页签切换并展开。
/// 所以这里没有独立的折叠按钮——那个按钮会让"图标/页签就是开关"这条设计出现两个入口。
pub(crate) fn left_tools_visible(root: &RootView) -> bool {
    let current = crate::root::view_of_session(&root.shell.left.view);
    root.settings().choices_value(bosun_core::settings::LEFT_TOOL_PANES).iter().any(|pane| pane == current)
}

pub fn left_sidebar(root: &mut RootView, width: f32, window: &gpui::Window, cx: &mut Context<RootView>) -> AnyElement {
    let mica = root.mica();

    // 当前视图的高亮来自 shell.left.view（会话里的槽位值），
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
    for index in root.shell.tab_order.left {
        let (key, _) = LEFT_VIEWS[index];
        let label = left_view_label(key);
        let active = current == key;
        // 窄栏仅为当前视图保留文字，避免挤掉最后一个入口。
        let icon_name = match key {
            "tree" => "folder",
            "quickaccess" => "clock",
            _ => "desktop",
        };
        let icon_color = if active {
            theme::accent()
        } else {
            theme::icon_color()
        };
        header = header.child(draggable_tab(
            div()
                .id(SharedString::from(format!("left-view-{key}")))
                .h(px(26.0))
                .px(px(6.0))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .rounded(px(5.0))
                .bg(if active {
                    theme::shell_active_background()
                } else {
                    gpui::rgba(0x00000000)
                })
                .text_size(px(12.0))
                .text_color(if active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
                    // 页签即开关：已激活的那一个再点一次就收起整条左栏。
                    root.click_left_tab(key, cx);
                }))
                .child(icon_font::icon(
                    icon_name,
                    icon_font::SIZE_NAV,
                    icon_color,
                ))
            .children((width >= 248.0 || active).then(|| SharedString::from(label))),
            TabStrip::Left, index, label, cx,
        ));
    }
    header = header.child(div().flex_1());

    // 正文交给左栏模块按当前视图渲染；三个视图各自的滚动位置由它持有。
    let body = crate::left_sidebar::render(root, window, cx);
    let tools = left_tools_visible(root).then(|| crate::nav_tree::tools_footer(root, cx));

    div()
        .id("left-sidebar")
        .track_focus(&root.shell_focus[0])
        .capture_any_mouse_down(cx.listener(|root, _, window, cx| {
            RootView::focus_host(window);
            window.focus(&root.shell_focus[0], cx);
        }))
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme::sidebar_background(mica))
        .child(header)
        .child(crate::motion::rise(
            div().flex_1().min_h(px(0.)).flex().flex_col().child(body),
            SharedString::from(format!("left-tool-{current}")), root.motion_pace(), 135.,
        ))
        .children(tools)
        .into_any_element()
}

/// 一个图标栏按钮：30×30 的命中区，选中态画在按钮底板上。
fn rail_button(
    index: usize,
    tool: &'static str,
    title: &'static str,
    icon: &'static str,
    active: bool,
    expanded: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    // 选中态只在内容区展开时亮：收起后图标是"我还能点回来"的入口，亮着会让人以为内容还在。
    let highlighted = active && expanded;
    draggable_tab(div()
        .id(SharedString::from(format!("rail-tool-{tool}")))
        .w(px(30.0))
        .h(px(30.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(if highlighted {
            theme::rail_active_background()
        } else {
            gpui::rgba(0x00000000)
        })
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .tooltip(crate::file_panel::toolbar_tip(title))
        .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
            root.click_right_tool(tool, cx);
        }))
        .child(icon_font::icon(
            icon,
            icon_font::SIZE_RAIL,
            if highlighted {
                theme::accent()
            } else {
                theme::icon_color()
            },
        )), TabStrip::Right, index, title, cx)
        .into_any_element()
}

/// 右侧栏：内容区（可收起）+ 常驻的 36 DIP 图标栏。
///
/// rail 放在**窗口最右侧**（RowLayout 的内容在前、rail 在后），与 Qt 一致：
/// 收起后接近窗口边缘的那一条永远在，点一下就能把内容区拉回来。
pub fn right_sidebar(
    root: &mut RootView,
    content_width: f32,
    expanded: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let mica = root.mica();
    let (active_tool, _, _) = RIGHT_TOOLS.into_iter()
        .find(|(key, _, _)| *key == root.shell.right.view)
        .unwrap_or(RIGHT_TOOLS[0]);
    let active_title = right_tool_label(active_tool);

    let mut rail = div()
        .id("right-rail")
        .w(px(theme::SHELL_RAIL_WIDTH))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(8.0))
        .gap(px(2.0))
        .bg(theme::sidebar_background(mica));
    for index in root.shell.tab_order.right {
        let (key, _, icon) = RIGHT_TOOLS[index];
        let title = right_tool_label(key);
        rail = rail.child(rail_button(index, key, title, icon, active_tool == key, root.shell.right.visible, cx));
    }

    let content = if expanded {
        let header = div()
            .id("right-sidebar-header")
            .h(theme::shell_header_height())
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .px(px(8.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme::text_primary())
                    .child(SharedString::from(active_title)),
            );
        let body = if active_tool == "git" {
            let body = crate::git_workspace::render(root, cx);
            crate::motion::enter(div().flex_1().min_h(px(0.)).flex().flex_col().child(body),
                "right-git-reveal", root.motion_pace(), 120., 0.78)
        } else {
            preview_surface(mica, root.preview.as_ref().is_some_and(|preview| preview.preview_painted()))
        };
        div()
            .id("right-sidebar-content")
            .w(px(content_width))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme::sidebar_background(mica))
            .child(header)
            .child(body)
            .into_any_element()
    } else {
        // 收起时**什么都不画**：宽度一起收 0，绝不留一条空条（Qt 的坑）。
        div().w(px(0.0)).h_full().into_any_element()
    };

    div()
        .id("right-sidebar")
        .track_focus(&root.shell_focus[1])
        .capture_any_mouse_down(cx.listener(|root, _, window, cx| {
            RootView::focus_host(window);
            window.focus(&root.shell_focus[1], cx);
        }))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .overflow_hidden()
        .child(content)
        .child(rail)
        .into_any_element()
}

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
    for index in root.shell.tab_order.bottom {
        let (key, _) = BOTTOM_TABS[index];
        let label = bottom_tab_label(key);
        let is_active = index == active;
        tabs = tabs.child(draggable_tab(
            div()
                .id(SharedString::from(format!("bottom-tab-{index}")))
                .h(px(26.0))
                .px(px(9.0))
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(5.0))
                .bg(if is_active {
                    theme::shell_active_background()
                } else {
                    gpui::rgba(0x00000000)
                })
                .text_size(px(12.0))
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
                .child(icon_font::icon(
                    if index == 0 { "document" } else { "history" },
                    14.0,
                    if is_active { theme::accent() } else { theme::icon_color() },
                ))
                .child(SharedString::from(label)),
            TabStrip::Bottom, index, label, cx,
        ));
    }
    tabs = tabs.child(div().flex_1()).child(
        div()
            .id("bottom-panel-close")
            .w(px(26.0))
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener(|root, _event: &ClickEvent, _window, cx| {
                root.toggle_shell(ShellTarget::Panel, cx);
            }))
            .child(icon_font::icon(
                "close",
                icon_font::SIZE_TAB_CLOSE,
                theme::icon_color(),
            )),
    );

    let body = if active == 0 {
        output_view(root)
    } else {
        queue_view(cx)
    };

    div()
        .id("bottom-panel")
        .track_focus(&root.shell_focus[2])
        .capture_any_mouse_down(cx.listener(|root, _, window, cx| {
            RootView::focus_host(window);
            window.focus(&root.shell_focus[2], cx);
        }))
        .h(px(height))
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme::sidebar_background(mica))
        .child(tabs)
        .child(crate::motion::enter(
            div().flex_1().min_h(px(0.)).flex().flex_col().child(body),
            ("bottom-tool-reveal", active), root.motion_pace(), 120., 0.78,
        ))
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
        .overflow_y_scroll()
        .px(px(12.0))
        .py(px(6.0));
    if root.output.is_empty() {
        return placeholder(crate::tr_src!("shell", "还没有输出"), crate::tr_src!("shell", "导航、复制、删除等操作会在这里留一行记录"));
    }
    for text in root.output.iter().rev().take(32) {
        column = column.child(line(text.clone(), theme::text_secondary()));
    }
    column.into_any_element()
}

/// 队列页签：直接读 IFileOperation 队列的快照（与 fileOpState 探针同源）。
fn queue_view(cx: &Context<RootView>) -> AnyElement {
    use gpui::AppContext;
    use bosun_win::file_ops as ops;
    use crate::tasks;
    use bosun_core::entry::format_size;
    let controls = ops::controls();
    let button = |id: String, text: String| div().id(SharedString::from(id))
        .px(px(9.)).py(px(4.)).rounded(px(5.)).border_1().border_color(theme::input_border())
        .text_color(theme::text_primary()).cursor_pointer().whitespace_nowrap().flex_shrink_0()
        .hover(|s|s.bg(theme::row_hover_background())).child(text);
    let row = || div().flex().items_center().flex_shrink_0().gap(px(7.)).py(px(3.)).w_full();
    let locate = |id: String, path: String| button(id, crate::tr_src!("shell", "定位").into()).on_click(cx.listener(move |root,_,_,cx| {
        if let Err(e) = root.open_location_tab(&format!("fs:{}",path.replace('\\',"/")),false,cx) {
            root.show_toast(e,crate::status_bar::ToastKind::Error,cx);
        }
    }));
    let snapshot = bosun_win::file_ops::snapshot();
    let (active,done,failed,cancelled)=tasks::counts();
    let mut column = div()
        .id("queue-list")
        .text_size(px(12.))
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .gap_1()
        .overflow_y_scroll()
        .px(px(12.0))
        .py(px(6.0))
        .child(row().child(line(
            crate::tr_src_args!("shell", "未完成 {} · 完成 {} · 失败 {} · 取消 {}", "未完成 {arg0} · 完成 {arg1} · 失败 {arg2} · 取消 {arg3}", &[("arg0", &(snapshot.pending as usize+usize::from(snapshot.running.is_some())+active)), ("arg1", &(snapshot.done as usize+done)), ("arg2", &(snapshot.failed.saturating_sub(snapshot.cancelled) as usize+failed)), ("arg3", &(snapshot.cancelled as usize+cancelled))]),
            theme::text_secondary(),
        )).child(div().flex_1())
        .child(button("task-conflict".into(), if ops::ask_on_conflict(){crate::tr_src!("shell", "同名：询问")}else{crate::tr_src!("shell", "同名：自动改名")}.into())
            .on_click(cx.listener(|_,_,_,cx| { ops::toggle_conflict();cx.notify(); })))
        .child(button("task-limit".into(), crate::tr_src_args!("shell", "归档并发 {}", "归档并发 {arg0}", &[("arg0", &(tasks::limit()))]))
            .on_click(cx.listener(|_,_,_,cx| { tasks::cycle_limit(); cx.notify(); })))
        .child(button("task-suspend".into(), if controls.suspended { crate::tr_src!("shell", "恢复队列") } else { crate::tr_src!("shell", "暂停排队") }.into())
            .on_click(cx.listener(move |_,_,_,cx| { ops::suspend_queue(!controls.suspended);cx.notify(); })))
        .child(button("task-clear".into(),crate::tr_src!("shell", "清空记录").into())
            .on_click(cx.listener(|_,_,_,cx| { ops::clear_history();tasks::clear();cx.notify(); }))));
    for (i, (key, kind, target, count)) in ops::recovery::interrupted().into_iter().enumerate() {
        let retry_key = key.clone();
        column = column.child(row()
            .child(line(crate::tr_src_args!("shell", "{kind}中断 · {count} 个文件 · {target}", "{kind}中断 · {count} 个文件 · {target}", &[("kind", &(kind)), ("count", &(count)), ("target", &(target))]), theme::danger()))
            .child(locate(format!("interrupted-{i}"), target))
            .child(button(format!("resume-{i}"), crate::tr_src!("shell", "仅补复制缺失文件").into())
                .on_click(cx.listener(move |_,_,_,cx| {
                    let key = retry_key.clone();
                    cx.spawn(async move |root,cx| {
                        let result = cx.background_spawn(async move { ops::recovery::resume(&key) }).await;
                        let _ = root.update(cx, |root,cx| match result {
                            Ok(n) => root.show_toast(crate::tr_src_args!("shell", "已加入 {n} 个文件，保留源文件", "已加入 {n} 个文件，保留源文件", &[("n", &(n))]), crate::status_bar::ToastKind::Success,cx),
                            Err(e) => root.show_toast(e,crate::status_bar::ToastKind::Error,cx),
                        });
                    }).detach();
                })))
            .child(button(format!("dismiss-{i}"), crate::tr_src!("shell", "移除记录").into())
                .on_click(cx.listener(move |_,_,_,cx| { ops::recovery::dismiss(&key); cx.notify(); }))));
    }
    if let Some(progress) = snapshot.running.as_ref() {
        let total = progress.total_items.max(1);
        let index = progress.current_index.min(total);
        let ratio = if progress.bytes_total > 0 {
            (progress.bytes_done as f32 / progress.bytes_total as f32).clamp(0.0, 1.0)
        } else {
            index as f32 / total as f32
        };
        let id = progress.op_id;
        let speed = tasks::file_rate(progress.op_id, progress.bytes_done, controls.paused);
        let eta = progress.bytes_total.saturating_sub(progress.bytes_done).div_ceil(speed.max(1));
        let detail = if progress.engine_stalled {
            crate::tr_src!("shell", "Shell 文件操作引擎 60 秒内未开始响应（等待启动／可能被系统对话框阻塞）").into()
        } else if controls.paused { crate::tr_src!("shell", "暂停中").into() } else if speed > 0 {
            crate::tr_src_args!("shell", "{} / {} · {}/s · 剩余约 {} 秒", "{arg0} / {arg1} · {arg2}/s · 剩余约 {arg3} 秒", &[("arg0", &(format_size(progress.bytes_done))), ("arg1", &(format_size(progress.bytes_total))), ("arg2", &(format_size(speed))), ("arg3", &(eta))])
        } else { crate::tr_src!("shell", "正在处理").into() };
        column = column.child(row().child(line(detail,theme::text_secondary())).child(div().flex_1())
            .when(matches!(progress.kind.as_str(),"copy"|"move"),|r| r.child(
                button("task-pause".into(),if controls.paused {crate::tr_src!("shell", "继续")}else{crate::tr_src!("shell", "暂停")}.into())
                    .on_click(cx.listener(move |_,_,_,cx| { ops::pause_current(id,!controls.paused);cx.notify(); }))))
            .child(button("task-cancel".into(),crate::tr_src!("shell", "取消").into()).on_click(cx.listener(move |_,_,_,_|ops::cancel_current(id)))))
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
    for (id,title,changeable) in controls.waiting {
        column = column.child(row().child(line(crate::tr_src_args!("shell", "#{id} · 等待中 · {title}", "#{id} · 等待中 · {title}", &[("id", &(id)), ("title", &(title))]),theme::text_secondary()))
            .child(div().flex_1()).when(changeable,|r|r
                .child(button(format!("top-{id}"),crate::tr_src!("shell", "置顶").into()).on_click(cx.listener(move |_,_,_,cx|{ops::change_pending(id,false);cx.notify();})))
                .child(button(format!("cancel-{id}"),crate::tr_src!("shell", "取消").into()).on_click(cx.listener(move |_,_,_,cx|{ops::change_pending(id,true);cx.notify();})))));
    }
    for (id,title,folder,action,error,retryable) in tasks::rows() {
        column = column.child(row().child(div().flex_1().min_w(px(0.)).truncate()
            .text_color(if error {theme::danger()} else {theme::text_primary()}).child(title))
            .when_some(action,|r,a|r
                .child(button(format!("arch-state-{id}"),crate::i18n::lookup_dynamic("tasks", a).unwrap_or(a).into()).on_click(cx.listener(move |_,_,_,cx|{tasks::control(id,a);cx.notify();})))
                .child(button(format!("arch-cancel-{id}"),crate::tr_src!("shell", "取消").into()).on_click(cx.listener(move |_,_,_,cx|{tasks::control(id,"取消");cx.notify();}))))
            .when(retryable,|r|r.child(button(format!("arch-retry-{id}"),crate::tr_src!("shell", "重试").into())
                .on_click(cx.listener(move|root,_,window,cx|{
                    if let Some((action,paths))=tasks::take_retry(id){root.quick_archive(action,paths,window,cx);}
                }))))
            .when(!folder.is_empty(),|r|r.child(locate(format!("arch-locate-{id}"),folder))));
    }
    for result in snapshot.recent.iter().rev() {
        let id = result.op_id;
        let status = crate::file_panel::file_op_status(result);
        column = column.child(row().child(line(
            crate::tr_src_args!("shell", "#{} · {status} · {} · {:.1} 秒", "#{id} · {status} · {target} · {secs} 秒", &[("id", &(result.op_id)), ("status", &(status)), ("target", &(result.target)), ("secs", &(format!("{:.1}", result.elapsed_ms as f64 / 1000.)))]),
            if result.ok || result.cancelled {
                theme::text_secondary()
            } else {
                theme::danger()
            },
        )).child(div().flex_1()).when(!result.folder.is_empty(),|r|r.child(locate(format!("file-locate-{id}"),result.folder.clone()))));
        if let Some((count,failed)) = controls.retryable.get(&id) {
            let retry = |i: Option<usize>| {
                let path=i.map(|n|failed[n].clone());
                button(format!("retry-{id}-{i:?}"),if i.is_some(){crate::tr_src!("shell", "重试")}else{crate::tr_src!("shell", "重试全部失败项")}.into())
                .on_click(cx.listener(move |root,_,_,cx| {
                    if let Err(e) = ops::retry_failed(id,path.as_deref()) { root.show_toast(e,crate::status_bar::ToastKind::Error,cx); }
                    cx.notify();
                }))};
            column = column.child(row().child(retry(None)).child(crate::tr_src_args!("shell", "{count} 项失败 · 重试时保留同名文件", "{count} 项失败 · 重试时保留同名文件", &[("count", &(count))])));
            for (i,path) in failed.iter().enumerate().take(50) {
                column = column.child(row().child(retry(Some(i))).child(line(path.clone(),theme::danger())));
            }
        }
    }
    column.into_any_element()
}

// ---- 分隔条的探针钩子：强制悬停 ----
//
// 为什么需要它：hover 色只有真鼠标压上去才出现，而本会话禁止合成键鼠事件（AGENTS.md §2），
// WGC 截图又拿不到指针状态。所以留一个**只为验收**的强制悬停开关，渲染路径与真实 hover 完全一致
// （同一个 splitter_hover 颜色），由 bridge 的 splitterHover 命令写入、取色完成后清回 none。
// 与 caption 的 hoverForced 是同一套做法。

static FORCED_HOVER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn hover_code(target: ShellTarget) -> u8 {
    match target {
        ShellTarget::Left => 1,
        ShellTarget::Right => 2,
        ShellTarget::Panel => 3,
    }
}

/// 写入强制悬停目标（"none" 清除）。返回最终生效的名字，供探针回显。
pub fn set_forced_hover(name: &str) -> Result<&'static str, String> {
    let code = match name.trim().to_ascii_lowercase().as_str() {
        "" | "none" => 0,
        "left" => 1,
        "right" => 2,
        "panel" | "bottom" => 3,
        "split:0" => 4,
        "split:1" => 5,
        "split:2" => 6,
        other => {
            return Err(format!(
                "splitterHover target must be left|right|panel|split:0..2|none, got {other}"
            ))
        }
    };
    FORCED_HOVER.store(code, std::sync::atomic::Ordering::Relaxed);
    Ok(forced_hover_name())
}

/// 当前强制悬停的目标名（"none" / "left" / "right" / "panel"）。
pub fn forced_hover_name() -> &'static str {
    match FORCED_HOVER.load(std::sync::atomic::Ordering::Relaxed) {
        1 => "left",
        2 => "right",
        3 => "panel",
        4 => "split:0",
        5 => "split:1",
        6 => "split:2",
        _ => "none",
    }
}

pub(crate) fn pane_hover_forced(index: usize) -> bool {
    usize::from(FORCED_HOVER.load(std::sync::atomic::Ordering::Relaxed)) == 4 + index
}

fn hover_forced(target: ShellTarget) -> bool {
    FORCED_HOVER.load(std::sync::atomic::Ordering::Relaxed) == hover_code(target)
}

/// 侧栏分隔条（竖直，拖宽度）。悬停变 ew-resize，与 Windows 的习惯一致。
pub fn sidebar_splitter(
    root: &mut RootView,
    target: ShellTarget,
    host_hovered: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let idle = theme::splitter_idle(root.mica());
    let hover = theme::splitter_hover();
    let forced = hover_forced(target) || root.shell_dragging(target);
    div()
        .id(SharedString::from(format!("splitter-{}", target.as_str())))
        .w(px(SPLITTER_SIZE))
        .h_full()
        .flex_shrink_0()
        .bg(if forced { hover } else { idle })
        .when(host_hovered, |bar| bar.hover(move |style| style.bg(hover)))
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
pub fn bottom_splitter(
    root: &mut RootView,
    host_hovered: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let idle = theme::splitter_idle(root.mica());
    let hover = theme::splitter_hover();
    let forced = hover_forced(ShellTarget::Panel) || root.shell_dragging(ShellTarget::Panel);
    div()
        .id("splitter-panel")
        .h(px(SPLITTER_SIZE))
        .w_full()
        .flex_shrink_0()
        .bg(if forced { hover } else { idle })
        .when(host_hovered, |bar| bar.hover(move |style| style.bg(hover)))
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
