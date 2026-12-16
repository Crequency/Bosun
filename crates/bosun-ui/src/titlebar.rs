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
use gpui::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WindowControlArea,
};

use crate::icon_font;
use crate::{palette::PaletteMode, theme, RootView};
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
            Some(ShellTarget::Left) => "导航栏  Ctrl+B",
            Some(ShellTarget::Panel) => "下栏  Ctrl+J",
            Some(ShellTarget::Right) => "预览栏  Ctrl+Alt+B",
            None => "设置  Ctrl+,",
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

/// 只在留白和应用标识处声明 HTCAPTION，避免系统截获命令入口和布局按钮的点击。
pub fn render(
    root: &RootView,
    title: SharedString,
    hover: CaptionPart,
    width: f32,
    cx: &mut Context<RootView>,
) -> AnyElement {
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
        None => (icon_font::icon_filled("theme-auto", 17., color), "主题：跟随系统"),
        Some(false) => (icon_font::icon("sun", 17., color), "主题：浅色"),
        Some(true) => (icon_font::icon("moon", 17., color), "主题：深色"),
    };
    actions = actions.child(
        div().id("cycle-theme").size(px(32.)).flex().items_center().justify_center()
            .rounded(px(5.)).cursor_pointer().hover(|style| style.bg(theme::hover_background()))
            .tooltip(crate::file_panel::toolbar_tip(description))
            .child(glyph)
            .on_click(cx.listener(|root, _, _, cx| root.cycle_theme(cx)))
    ).child(layout_button("settings", None, root.settings_open(), cx));
    let command_width = (width * 0.34).min(450.);
    // 预留右侧布局开关与窗口按钮的最小宽度，宽窗口中命令入口对齐窗口中心。
    let action_width = if width >= 780. { 332. } else { 218. };
    let brand_width = ((width - command_width) * 0.5)
        .min(width - command_width - action_width)
        .max(100.);
    let mut bar = div()
        .id("bosun-titlebar")
        .h(theme::titlebar_height())
        .flex_shrink_0()
        .flex()
        .items_center()
        .child(
            div()
                .id("titlebar-brand")
                .window_control_area(WindowControlArea::Drag)
                .h_full()
                .w(px(brand_width))
                .flex()
                .items_center()
                .gap(px(10.))
                .pl(px(16.))
                .child(gpui::img(LOGO.clone()).size(px(22.)))
                .text_color(theme::text_primary())
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
    if width >= 590. {
        bar = bar.child(
            div()
                .id("command-launcher")
                .w(px(command_width))
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(9.))
                .rounded(px(6.))
                .bg(gpui::rgba(0xffffff0c))
                .border_1()
                .border_color(theme::divider())
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover_background()))
                .text_color(theme::text_secondary())
                .text_size(px(12.))
                .child(icon_font::icon("search", 15., theme::icon_color()))
                .child(div().flex_1().child("搜索文件 · Everything"))
                .child(div().text_size(px(11.)).child("Ctrl + E"))
                .on_click(cx.listener(|root, _, window, cx| {
                    root.open_palette(PaletteMode::Everything, None, window, cx);
                })),
        );
    }
    bar.child(
        div()
            .id("titlebar-drag")
            .h_full()
            .flex_1()
            .window_control_area(WindowControlArea::Drag),
    )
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
