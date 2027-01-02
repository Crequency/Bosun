//! 自绘标题栏。
//!
//! 关键点（M0 实测结论，见 docs/notes-rust-m0.md）：
//! - GPUI 0.3.0 在 `titlebar.appears_transparent = true` 时用"隐藏标题栏"方式建窗；
//! - 拖动与 caption 按钮**不自己处理鼠标**，而是用 `window_control_area` 让 WM_NCHITTEST
//!   返回 HTCAPTION / HTMINBUTTON / HTMAXBUTTON / HTCLOSE，交给系统/我们的窗口过程 —— 这样
//!   拖动、双击最大化、系统菜单、Snap Layouts 全部免费；
//! - 因此按钮的点击不会走 GPUI 的 on_click，`shot` 里也看不到按下态，这是预期。
//!
//! P3 补的是**悬停**：NC 区收不到 GPUI 的 enter/leave，元素级 `.hover()` 永远不会触发。
//! 所以高亮状态由外部采样后传进 `render`（见 `bosun_win::window_chrome::caption_hover`，
//! RootView 以 60ms 节奏轮询）。这里只管"亮哪一颗、什么颜色"，不猜光标在哪。
//!
use bosun_win::window_chrome::CaptionPart;
use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, WindowControlArea,
};

use crate::icon_font;
use crate::workspaces::WorkspaceTheme;
use crate::{palette::{PaletteMode, WorkspaceOverflow}, theme, RootView};
use bosun_core::ShellTarget;
use std::sync::{Arc, LazyLock};

static LOGO: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        include_bytes!("../../../assets/logo/bosun-64.png").to_vec(),
    ))
});

/// 一个 caption 按钮（最小化 / 最大化-还原 / 关闭）。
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
        theme::caption_glyph_color()
    };

    div()
        .id(id)
        .w(theme::caption_button_width())
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(background)
        .window_control_area(area)
        .child(icon_font::icon(glyph, icon_font::SIZE_CAPTION, foreground))
        .into_any_element()
}

fn layout_button(
    icon: &'static str,
    target: Option<ShellTarget>,
    selected: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let color = if selected {
        theme::accent()
    } else {
        theme::icon_color()
    };
    div()
        .id(icon)
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover_background()))
        .active(|style| style.bg(theme::view_mode_active_background()))
        .tooltip(crate::file_panel::toolbar_tip(match target {
            Some(ShellTarget::Left) => crate::tr_src!("titlebar", "导航栏  Ctrl+B"),
            Some(ShellTarget::Panel) => crate::tr_src!("titlebar", "下栏  Ctrl+J"),
            Some(ShellTarget::Right) => crate::tr_src!("titlebar", "预览栏  Ctrl+Alt+B"),
            None => crate::tr_src!("titlebar", "设置  Ctrl+,"),
        }))
        .child(if selected {
            icon_font::icon_filled(icon, 17., color)
        } else {
            icon_font::icon(icon, 17., color)
        })
        .on_click(cx.listener(move |root, _, window, cx| {
            if let Some(side) = target {
                root.toggle_shell(side, cx);
            } else {
                root.open_settings(window, cx);
            }
        }))
        .into_any_element()
}

const BRAND_WIDTH: f32 = 100.;
const WORKSPACE_TAB_WIDTH: f32 = 112.;
const WORKSPACE_GAP: f32 = 4.;
const WORKSPACE_MORE_WIDTH: f32 = 30.;

/// 开发版在品牌文字后多出「（开发版）」，需要更宽的定位槽。
fn brand_slot_width() -> f32 {
    if cfg!(debug_assertions) { 176. } else { BRAND_WIDTH }
}

fn drag_space() -> impl IntoElement {
    div().h_full().flex_1().window_control_area(WindowControlArea::Drag)
}

fn search_launcher(width: f32, cx: &mut Context<RootView>) -> AnyElement {
    div()
        .id("command-launcher")
        .w(px(width))
        .h(px(30.))
        .px(px(10.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(9.))
        .rounded(px(6.))
        .bg(theme::header_control_background())
        .border_1()
        .border_color(theme::divider())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover_background()))
        .tooltip(crate::file_panel::toolbar_tip(crate::tr_src!("titlebar", "搜索文件 · Everything  Ctrl + E")))
        .text_color(theme::text_secondary())
        .text_size(px(12.))
        .child(div().flex_shrink_0().child(icon_font::icon("search", 15., theme::icon_color())))
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis()
            .child(crate::tr_src!("titlebar", "搜索文件 · Everything")))
        .children((width >= 230.).then(|| div().flex_shrink_0().text_size(px(11.)).child("Ctrl + E")))
        .on_click(cx.listener(|root, _, window, cx| {
            root.open_palette(PaletteMode::Everything, None, window, cx);
        }))
        .into_any_element()
}

fn workspace_tab_strip(root: &mut RootView, capacity: usize, window: &Window, cx: &mut Context<RootView>) -> AnyElement {
    let pace = if cx.reduce_motion() { crate::motion::Pace::Off } else { root.motion_pace() };
    let tabs: Vec<_> = root.workspace_tabs(capacity).into_iter()
        .map(|(index, name, appearance, active)| (index, name.to_owned(), appearance, active)).collect();
    let labels: Vec<_> = tabs.iter().map(|(index, name, ..)| (*index, name.clone())).collect();
    let painted = root.workspace_strip.update(&labels, pace, window);
    let visible_tabs: Vec<_> = tabs.iter().map(|(index, ..)| *index).collect();
    let hidden = root.workspace_count() - visible_tabs.len();
    let painted_width: f32 = painted.iter().filter(|tab| tab.fraction > 0.)
        .map(|tab| tab.fraction * WORKSPACE_TAB_WIDTH + WORKSPACE_GAP).sum();
    let right_edge = brand_slot_width()
        + painted_width.min(capacity as f32 * (WORKSPACE_TAB_WIDTH + WORKSPACE_GAP))
        + WORKSPACE_MORE_WIDTH;
    let more_tip = if hidden == 0 {
        crate::tr_src!("titlebar", "管理工作区").to_string()
    } else {
        crate::tr_src_args!("titlebar", "另外 {hidden} 个工作区", "另外 {hidden} 个工作区", &[("hidden", &(hidden))])
    };
    div()
        .id("titlebar-workspaces")
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(WORKSPACE_GAP))
        .child(div().flex().items_center().gap(px(WORKSPACE_GAP)).overflow_hidden()
            .max_w(px(capacity as f32 * (WORKSPACE_TAB_WIDTH + WORKSPACE_GAP)))
            .children(painted.into_iter().filter_map(|slot| {
            if slot.fraction <= 0. { return None; }
            if !slot.live { return Some(crate::motion::tab_ghost(&slot, WORKSPACE_TAB_WIDTH, 29.)); }
            let (index, name, appearance, active) = tabs.iter().find(|tab| tab.0 == slot.key)?.clone();
            let name = SharedString::from(name);
            Some(
            div()
                .id(("workspace-tab", index))
                .w(px(WORKSPACE_TAB_WIDTH * slot.fraction))
                .min_w(px(0.))
                .opacity(0.65 + 0.35 * slot.fraction)
                .overflow_hidden()
                .h(px(29.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(if active { theme::text_primary() } else { theme::text_secondary() })
                .when(active, |tab| {
                    tab.bg(theme::view_mode_active_background())
                        .border_b_2().border_color(theme::accent()).pt(px(2.))
                })
                .hover(move |tab| tab.bg(if active { theme::row_selected_background() } else { theme::hover_background() }))
                .active(|tab| tab.bg(theme::pressed()))
                .tooltip(crate::file_panel::toolbar_tip(crate::tr_src_args!("titlebar", "{name} · 右键菜单", "{name} · 右键菜单", &[("name", &(name))])))
                .child(div().flex_shrink_0().child(icon_font::icon(
                    appearance.icon.glyph(), 14., appearance.icon_color(theme::icon_color()),
                )))
                .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(name))
                .on_mouse_up(MouseButton::Right, cx.listener(move |root, event: &gpui::MouseUpEvent, window, cx| {
                    root.show_workspace_menu(index, event.position, window, cx);
                }))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |root, _, window, cx| {
                    root.close_workspace_tab(index, window, cx);
                }))
                .on_click(cx.listener(move |root, _, window, cx| {
                    root.activate_workspace_tab(index, window, cx);
                })).into_any_element())
        })))
        .child(
            div().id("workspace-overflow")
                .w(px(WORKSPACE_MORE_WIDTH)).h(px(28.))
                .flex().items_center().justify_center()
                .rounded(px(5.)).cursor_pointer()
                .hover(|style| style.bg(theme::hover_background()))
                .tooltip(crate::file_panel::toolbar_tip(more_tip))
                .child(icon_font::icon("more", 16., theme::icon_color()))
                .on_click(cx.listener(move |root, _, window, cx| {
                    root.open_workspace_overflow(WorkspaceOverflow {
                        visible_tabs: visible_tabs.clone(),
                        right_edge,
                    }, window, cx);
                })),
        )
        .into_any_element()
}

/// 只在留白处声明 HTCAPTION，按钮使用客户区点击。
pub fn render(
    root: &mut RootView,
    title: SharedString,
    hover: CaptionPart,
    width: f32,
    window: &Window,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let title = crate::i18n::lookup_dynamic("titlebar", title.as_ref())
        .map(SharedString::from)
        .unwrap_or(title);
    let maximized = bosun_win::window_chrome::is_maximized();
    let mut actions = div().flex().items_center().gap(px(2.)).pr(px(10.));
    if width >= 780. {
        actions = actions
            .child(layout_button(
                "panel-left",
                Some(ShellTarget::Left),
                root.shell.left.visible,
                cx,
            ))
            .child(layout_button(
                "panel-bottom",
                Some(ShellTarget::Panel),
                root.shell.panel.visible,
                cx,
            ))
            .child(layout_button(
                "panel-right",
                Some(ShellTarget::Right),
                root.shell.right.visible,
                cx,
            ))
            .child(div().mx(px(5.)).w(px(1.)).h(px(16.)).bg(theme::divider()));
    }
    let color = theme::icon_color();
    let (glyph, description) = match root.theme_override() {
        None => (icon_font::icon_filled("theme-auto", 17., color), crate::tr_src!("titlebar", "主题：跟随系统")),
        Some(false) => (icon_font::icon("sun", 17., color), crate::tr_src!("titlebar", "主题：浅色")),
        Some(true) => (icon_font::icon("moon", 17., color), crate::tr_src!("titlebar", "主题：深色")),
    };
    let description = if root.active_workspace_appearance().theme == WorkspaceTheme::Inherit {
        description.to_owned()
    } else {
        crate::tr_src_args!("titlebar", "工作区{description}", "工作区{description}", &[("description", &(description))])
    };
    actions = actions.child(
        div().id("cycle-theme").size(px(32.)).flex().items_center().justify_center()
            .rounded(px(5.)).cursor_pointer().hover(|style| style.bg(theme::hover_background()))
            .tooltip(crate::file_panel::toolbar_tip(description))
            .child(glyph)
            .on_click(cx.listener(|root, _, _, cx| root.cycle_theme(cx)))
    ).child(layout_button("settings", None, root.settings_open(), cx));
    let action_width = if width >= 780. { 332. } else { 218. };
    let brand_button = div()
        .id("titlebar-brand")
        .h(px(34.))
        .w_full()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover_background()))
        .active(|style| style.bg(theme::view_mode_active_background()))
        .tooltip(crate::file_panel::toolbar_tip(crate::tr_src!("titlebar", "关于 Bosun")))
        .on_click(cx.listener(|root, _, window, cx| root.open_about(window, cx)))
        .flex()
        .items_center()
        .gap(px(10.))
        .pl(px(10.))
        .child(gpui::img(LOGO.clone()).size(px(22.)))
        .text_color(theme::text_primary())
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title);
    let brand = div().w(px(brand_slot_width())).flex_shrink_0().px(px(6.)).child(brand_button);
    let bar = div()
        .id("bosun-titlebar")
        .h(theme::titlebar_height())
        .flex_shrink_0()
        .flex()
        .items_center();
    let bar = if root.uses_workspace_tabs() {
        let search_width = (width * 0.24).clamp(184., 320.);
        // 保留省略按钮与一段拖动留白；整个标签放不下时由菜单接管。
        let tabs_width = width - brand_slot_width() - action_width - search_width - WORKSPACE_MORE_WIDTH - 22.;
        let capacity = (tabs_width / (WORKSPACE_TAB_WIDTH + WORKSPACE_GAP)).floor().max(0.) as usize;
        bar.child(brand)
            .child(workspace_tab_strip(root, capacity, window, cx))
            .child(drag_space())
            .child(div().mr(px(8.)).child(search_launcher(search_width, cx)))
    } else {
        let command_width = (width * 0.34).min(450.);
        // 预留右侧布局开关与窗口按钮的最小宽度，宽窗口中命令入口对齐窗口中心。
        let brand_width = ((width - command_width) * 0.5)
            .min(width - command_width - action_width)
            .max(brand_slot_width());
        let full_selector = brand_width >= 180.;
        let selector_width = if full_selector { (brand_width - 108.).min(190.) } else { 38. };
        let workspace_name = SharedString::from(root.workspace_name().to_owned());
        let appearance = root.active_workspace_appearance();
        let selector = div()
            .id("workspace-selector")
            .max_w(px(selector_width))
            .h(px(28.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .px(px(6.))
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover_background()))
            .tooltip(crate::file_panel::toolbar_tip(crate::tr_src_args!("titlebar", "切换工作区 · {workspace_name}", "切换工作区 · {workspace_name}", &[("workspace_name", &(workspace_name))])))
            .child(div().flex_shrink_0().child(icon_font::icon(
                appearance.icon.glyph(), 14., appearance.icon_color(theme::icon_color()),
            )))
            .children(full_selector.then(|| {
                div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis()
                    .text_size(px(12.)).text_color(theme::text_secondary()).child(workspace_name)
            }))
            .child(div().flex_shrink_0().child(icon_font::icon("chevron-down", 12., theme::icon_color())))
            .on_mouse_up(MouseButton::Right, cx.listener(|root, event: &gpui::MouseUpEvent, window, cx| {
                root.show_active_workspace_menu(event.position, window, cx);
            }))
            .on_click(cx.listener(|root, _, window, cx| {
                root.open_palette(PaletteMode::Workspaces, None, window, cx);
            }));
        bar.child(
            div()
                .w(px(brand_width.max(brand_slot_width() + selector_width)))
                .h_full()
                .flex()
                .items_center()
                .child(brand)
                .child(selector)
                .child(drag_space()),
        )
        .children((width >= 590.).then(|| search_launcher(command_width, cx)))
        .child(drag_space())
    };
    bar
    .child(actions)
    .child(
        div()
            .flex()
            .flex_row()
            .h_full()
            .child(caption_button(
                "caption-min",
                icon_font::caption_glyph("min", maximized),
                WindowControlArea::Min,
                CaptionPart::Min,
                hover == CaptionPart::Min,
            ))
            .child(caption_button(
                "caption-max",
                icon_font::caption_glyph("max", maximized),
                WindowControlArea::Max,
                CaptionPart::Max,
                hover == CaptionPart::Max,
            ))
            .child(caption_button(
                "caption-close",
                icon_font::caption_glyph("close", maximized),
                WindowControlArea::Close,
                CaptionPart::Close,
                hover == CaptionPart::Close,
            )),
    )
    .into_any_element()
}
