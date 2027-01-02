//! 中央驱动器网格与侧栏紧凑列表共用后台卷信息快照，不枚举当前目录。

use bosun_win::drives::{DriveInfo, DriveKind, DriveState};
use gpui::{
    div, px, relative, uniform_list, AnyElement, ClickEvent, Context, InteractiveElement,
    IntoElement, MouseButton, MouseUpEvent, ParentElement, ScrollDelta, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, UniformListScrollHandle,
};
use serde_json::json;

use crate::root::RootView;
use crate::{icon_font, theme};

const GRID_PADDING: f32 = 16.0;
const GRID_GAP: f32 = 10.0;
const VIEW_SETTING: &str = "view.thisPcMode";
/// 占用到 85% 换琥珀色，95% 换红色 —— 与资源管理器的"红色进度条"直觉对齐。
const WARN_RATIO: f32 = 0.85;
const DANGER_RATIO: f32 = 0.95;

fn warn_color() -> gpui::Rgba {
    gpui::rgb(0xffb74d)
}

/// 占用比的档位。单独抽出来是为了能被自检直接断言 —— 颜色本身截图才看得出来，
/// 而"85% 进琥珀、95% 进红"这两条阈值必须可验证。
pub fn usage_level(ratio: f32) -> &'static str {
    if ratio >= DANGER_RATIO {
        "danger"
    } else if ratio >= WARN_RATIO {
        "warn"
    } else {
        "normal"
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DriveView {
    Details,
    Tiles,
    Icons,
}

impl DriveView {
    fn current(root: &RootView) -> Self {
        match root.settings().get(VIEW_SETTING).and_then(serde_json::Value::as_str) {
            Some("details") => Self::Details,
            Some("icons") => Self::Icons,
            _ => Self::Tiles,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Details => "details",
            Self::Tiles => "tiles",
            Self::Icons => "icons",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Details => crate::tr_src!("thisPcView", "详细信息"),
            Self::Tiles => crate::tr_src!("thisPcView", "平铺网格"),
            Self::Icons => crate::tr_src!("thisPcView", "大图标"),
        }
    }

    fn step(self, larger: bool) -> Self {
        match (self, larger) {
            (Self::Details, true) | (Self::Icons, false) => Self::Tiles,
            (Self::Tiles, true) => Self::Icons,
            (Self::Tiles, false) => Self::Details,
            _ => self,
        }
    }

    fn geometry(self, available: f32) -> (usize, f32, f32, f32) {
        let (min_width, max_width, height, icon) = match self {
            Self::Details => return (1, available, 54.0, 22.0),
            Self::Tiles => (236.0, 300.0, 84.0, 36.0),
            Self::Icons => (156.0, 204.0, 124.0, 56.0),
        };
        let columns = ((available + GRID_GAP) / (min_width + GRID_GAP)).floor().max(1.0) as usize;
        let width = (available - (columns - 1) as f32 * GRID_GAP) / columns as f32;
        (columns, width.min(max_width), height, icon)
    }
}

pub(crate) fn view_label(root: &RootView) -> &'static str {
    DriveView::current(root).label()
}

pub fn render(
    root: &mut RootView,
    pid: &str,
    width: f32,
    scale: f32,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let drives = root.left.drives.clone();
    let view = DriveView::current(root);
    let available = (width - GRID_PADDING * 2.0).max(1.0);
    let (columns, tile_width, tile_height, icon_size) = view.geometry(available);
    let pane = pid.to_owned();
    let menu_pane = pane.clone();
    let viewport = div()
        .id(SharedString::from(format!("thispc-{pid}")))
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .on_mouse_up(MouseButton::Right, cx.listener(move |root, event: &MouseUpEvent, _, cx| {
            root.show_this_pc_background_menu(&menu_pane, event.position, cx);
            cx.stop_propagation();
        }))
        .on_click(cx.listener(move |root, event: &ClickEvent, _, cx| {
            if event.standard_click() && root.panel_mut_for(&pane).selected_drive.take().is_some() {
                cx.notify();
            }
        }));
    // 监听放在滚动容器的子层，Ctrl+滚轮先切换布局，普通滚轮再交给容器。
    let mut body = div()
        .min_h(relative(1.0))
        .p(px(GRID_PADDING))
        .on_scroll(cx.listener(|root, event: &ScrollEvent, _, cx| {
            if !event.modifiers.control {
                return;
            }
            let delta = match event.delta {
                ScrollDelta::Lines(delta) => delta.y,
                ScrollDelta::Pixels(delta) => -f32::from(delta.y),
            };
            cx.stop_propagation();
            if delta != 0.0 {
                let current = DriveView::current(root);
                let next = current.step(delta > 0.0);
                if next != current {
                    let _ = root.set_setting(VIEW_SETTING, json!(next.key()), cx);
                }
            }
        }))
        .child(
            div().text_size(px(20.0)).font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::text_primary()).child(crate::tr_src!("thisPcView", "此电脑")),
        );
    if drives.is_empty() {
        return viewport.child(body.child(
            div()
                .pt(px(14.0))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .child(if root.left.drives_queried() { crate::tr_src!("thisPcView", "没有可用的驱动器") } else { crate::tr_src!("thisPcView", "正在查询驱动器…") }),
        )).into_any_element();
    }
    for (network, title) in [(false, crate::tr_src!("thisPcView", "设备和驱动器")), (true, crate::tr_src!("thisPcView", "网络位置"))] {
        let group: Vec<_> = drives.iter()
            .filter(|drive| (drive.kind == DriveKind::Remote) == network)
            .collect();
        if group.is_empty() {
            continue;
        }
        body = body.child(
            div().mt(px(18.0)).mb(px(8.0)).pb(px(5.0))
                .border_b_1().border_color(theme::divider())
                .text_size(px(13.0)).text_color(theme::text_secondary()).child(title),
        );
        for chunk in group.chunks(columns) {
            body = body.child(
                div().flex().gap(px(GRID_GAP)).mb(px(GRID_GAP)).children(
                    chunk.iter().map(|drive| {
                        let icon = (drive.state == DriveState::Ready)
                            .then(|| root.left.drive_icon(drive, (icon_size * scale).round().max(1.0) as u32))
                            .flatten()
                            .map(|image| crate::icons::icon_element(image, icon_size))
                            .unwrap_or_else(|| icon_font::icon("hard-drive", icon_size, theme::accent()));
                        let selected = root.panel_for(pid).selected_drive == Some(drive.letter);
                        render_drive_tile(pid, drive, view, gpui::size(px(tile_width), px(tile_height)), icon, selected, cx)
                    }),
                ),
            );
        }
    }
    viewport.child(body).into_any_element()
}

/// 左栏紧凑版：一行装下"盘符 + 占用条 + 剩余"，给 180–480 宽的左栏用。
///
/// 侧栏保留单列，给窄窗格留出足够的文字空间。
pub fn render_compact(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    div().flex_1().min_h(px(0.)).flex().flex_col()
        .child(
            div().id("left-open-thispc-tab")
                .flex_shrink_0().mx(px(8.)).my(px(4.)).px(px(8.)).py(px(5.))
                .rounded(px(5.)).cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .text_size(px(12.)).text_color(theme::text_primary())
                .on_click(cx.listener(|root, _, _, cx| root.nav_activate("thispc:", false, cx)))
                .child(crate::tr_src!("thisPcView", "在标签页中打开此电脑")),
        )
        .child(render_compact_drives(root, cx))
        .into_any_element()
}

fn render_compact_drives(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    let drives: Vec<DriveInfo> = root.left.drives.to_vec();
    if drives.is_empty() {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .px(px(10.0))
            .text_size(px(11.0))
            .text_color(theme::text_tertiary())
            .child(SharedString::from(if root.left.drives_queried() {
                crate::tr_src!("thisPcView", "没有可用的驱动器")
            } else {
                crate::tr_src!("thisPcView", "正在查询驱动器…")
            }))
            .into_any_element();
    }
    let count = drives.len();
    let scroll: UniformListScrollHandle = root.left.scroll_for("thispc");
    uniform_list(
        "left-compact-drives",
        count,
        cx.processor(move |root, range: std::ops::Range<usize>, _window, cx| {
            let drives = root.left.drives.clone();
            let mut items = Vec::with_capacity(range.len());
            for index in range {
                let Some(drive) = drives.get(index).cloned() else {
                    continue;
                };
                items.push(render_compact_row(index, &drive, cx));
            }
            items
        }),
    )
    .track_scroll(&scroll)
    .flex_1()
    .min_h(px(0.))
    .into_any_element()
}

fn render_compact_row(index: usize, drive: &DriveInfo, cx: &mut Context<RootView>) -> AnyElement {
    let ratio = drive.used_ratio();
    let bar_color = match ratio.map(usage_level) {
        Some("danger") => theme::danger(),
        Some("warn") => warn_color(),
        _ => theme::accent(),
    };
    let target = format!("fs:{}", drive.root.replace('\\', "/"));
    let detail = match drive.state {
        DriveState::Ready => crate::tr_src_args!("thisPcView", "{} · 剩 {}", "{arg0} · 剩 {arg1}", &[("arg0", &(drive.file_system)), ("arg1", &(crate::recycle_view::format_size(drive.free)))]),
        DriveState::Loading => crate::tr_src!("thisPcView", "正在查询…").to_string(),
        DriveState::NoMedia => crate::tr_src!("thisPcView", "无光盘").to_string(),
        DriveState::Unavailable => crate::tr_src!("thisPcView", "不可用").to_string(),
    };
    let mut card = div()
        .id(SharedString::from(format!("compact-drive-{index}")))
        .h(px(48.0))
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .px(px(10.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(move |root, _: &ClickEvent, _window, cx| {
            root.nav_activate(&target, false, cx);
        }))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(icon_font::icon("hard-drive", 14.0, theme::accent()))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.5))
                        .text_color(theme::text_primary())
                        .child(SharedString::from(drive.title())),
                ),
        );
    if let Some(value) = ratio {
        card = card.child(
            div()
                .h(px(3.0))
                .w_full()
                .rounded_sm()
                .bg(theme::divider())
                .child(
                    div()
                        .h_full()
                        .rounded_sm()
                        .w(relative(value.max(0.01)))
                        .bg(bar_color),
                ),
        );
    }
    let card = card.child(
        div()
            .w_full()
            .text_size(px(11.0))
            .text_color(theme::text_tertiary())
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(SharedString::from(detail)),
    );
    div().pl(px(5.)).pr(px(10.)).child(card).into_any_element()
}

fn render_drive_tile(
    pid: &str,
    drive: &DriveInfo,
    view: DriveView,
    size: gpui::Size<gpui::Pixels>,
    icon: AnyElement,
    selected: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let ratio = drive.used_ratio();
    let bar_color = match ratio.map(usage_level) {
        Some("danger") => theme::danger(),
        Some("warn") => warn_color(),
        _ => theme::accent(),
    };
    let target = format!("fs:{}", drive.root.replace('\\', "/"));

    let status = match (drive.state, ratio) {
        (DriveState::Ready, Some(_)) => crate::tr_src_args!("thisPcView", "剩余 {}，共 {}", "剩余 {arg0}，共 {arg1}", &[("arg0", &(crate::recycle_view::format_size(drive.free))), ("arg1", &(crate::recycle_view::format_size(drive.total)))]),
        (DriveState::Ready, None) => crate::tr_src!("thisPcView", "容量未知").into(),
        (DriveState::Loading, _) => crate::tr_src!("thisPcView", "正在查询…").into(),
        (DriveState::NoMedia, _) => crate::tr_src!("thisPcView", "请插入磁盘").into(),
        (DriveState::Unavailable, _) => crate::tr_src!("thisPcView", "设备未就绪").into(),
    };

    let detail = drive.network_path.as_deref()
        .or_else(|| (!drive.file_system.is_empty()).then_some(drive.file_system.as_str()));
    let title = div().overflow_hidden().whitespace_nowrap().text_ellipsis()
        .text_size(px(13.0)).text_color(theme::text_primary()).child(drive.title());
    let detail = detail.map(|text| {
        div().overflow_hidden().whitespace_nowrap().text_ellipsis()
            .text_size(px(10.5)).text_color(theme::text_tertiary()).child(text.to_owned())
    });
    let capacity = div().min_w(px(0.)).flex().flex_col().gap(px(3.0))
        .children(ratio.map(|value| {
            div()
                .h(px(5.0))
                .w_full()
                .rounded_sm()
                .bg(theme::divider())
                .child(
                    div()
                        .h_full()
                        .rounded_sm()
                        .w(relative(value))
                        .bg(bar_color),
                )
        }))
        .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis()
            .text_size(px(11.5)).text_color(theme::text_secondary()).child(status));
    let pid = pid.to_owned();
    let middle_pane = pid.clone();
    let middle_target = target.clone();
    let menu_pane = pid.clone();
    let letter = drive.letter;
    let tile = div()
        .id(SharedString::from(format!("thispc-drive-{}", drive.letter)))
        .w(size.width)
        .h(size.height)
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(if selected { theme::accent() } else { theme::divider() })
        .bg(if selected { theme::palette_selected() } else { gpui::rgba(0) })
        .cursor_pointer()
        .hover(move |style| style.bg(if selected { theme::palette_selected() } else { theme::row_hover_background() }))
        .on_click(cx.listener(move |root, event: &ClickEvent, _window, cx| {
            if !event.standard_click() { return; }
            cx.stop_propagation();
            root.activate_pane(&pid, cx);
            if event.click_count() == 2 {
                root.nav_activate(&target, true, cx);
            } else {
                root.panel_mut_for(&pid).selected_drive = Some(letter);
                cx.notify();
            }
        }))
        .on_mouse_up(MouseButton::Middle, cx.listener(move |root, _: &MouseUpEvent, _, cx| {
            root.activate_pane(&middle_pane, cx);
            root.nav_activate(&middle_target, false, cx);
            cx.stop_propagation();
        }))
        .on_mouse_up(MouseButton::Right, cx.listener(move |root, event: &MouseUpEvent, _, cx| {
            root.show_drive_menu(&menu_pane, letter, event.position, event.modifiers.shift, cx);
            cx.stop_propagation();
        }))
        .child(div().flex_shrink_0().child(icon));
    match view {
        DriveView::Details => tile
            .child(div().flex_1().min_w(px(0.)).child(title).children(detail))
            .child(capacity.w(relative(0.42))),
        DriveView::Tiles => tile.child(
            div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(3.0))
                .child(title).child(capacity).children(detail),
        ),
        DriveView::Icons => tile.flex_col().justify_center().gap(px(4.0))
            .child(title.w_full().text_center())
            .child(capacity.w_full().text_center()),
    }.into_any_element()
}
