//! 左侧栏"此电脑"（M3b 视图 2）：每个驱动器一行。
//!
//! 这一页是 Qt 线卡死事故的正面教材（归档缺陷第 0 条）：旧线的 ThisPcView 把
//! **当前目录的整个文件模型**塞进三个 Repeater（文件夹/设备/网络各一个，靠 visible
//! 过滤），进入 10 万项目录就建了 30 万个 QML 委托，界面直接冻住。
//!
//! 这里的数据源根本不含目录内容：
//! 1. 行数 = 盘符数量（一般 2–10，最多 26）；
//! 2. 每行的字段全部来自 GetLogicalDrives / GetDriveTypeW / GetVolumeInformationW /
//!    GetDiskFreeSpaceExW 四类"问一句就回来"的调用，不递归、不遍历；
//! 3. 卷信息由 bosun-win::drives 在后台线程补齐，本视图只读快照，渲染期零系统调用。
//!
//! 所以从 1000 项的盘根进到 10 万项目录，这一页的渲染成本**不变**。

use bosun_win::drives::{DriveInfo, DriveState};
use gpui::{
    div, px, relative, uniform_list, AnyElement, ClickEvent, Context, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    UniformListScrollHandle,
};

use crate::root::RootView;
use crate::theme;

/// 一行的高度：标题行 + 占用条 + 说明行。
pub const DRIVE_ROW_HEIGHT: f32 = 64.0;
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

/// 此电脑视图。
pub fn render(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    let drives: Vec<DriveInfo> = root.left.drives.to_vec();
    if drives.is_empty() {
        // 首帧（或卷查询还没回来）给一句话而不是空白：空白会被当成"没有驱动器"。
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .px(px(12.0))
            .text_size(px(12.0))
            .text_color(theme::text_tertiary())
            .child(SharedString::from(if root.left.drives_queried() {
                "没有可用的驱动器"
            } else {
                "正在查询驱动器…"
            }))
            .into_any_element();
    }
    let count = drives.len();
    let scroll: UniformListScrollHandle = root.left.scroll_for("thispc");
    uniform_list(
        "left-thispc-rows",
        count,
        cx.processor(move |root, range: std::ops::Range<usize>, _window, cx| {
            let drives = root.left.drives.clone();
            let mut items = Vec::with_capacity(range.len());
            for index in range {
                let Some(drive) = drives.get(index).cloned() else {
                    continue;
                };
                items.push(render_drive_row(index, &drive, cx));
            }
            items
        }),
    )
    .track_scroll(&scroll)
    .h_full()
    .into_any_element()
}

/// 左栏紧凑版：一行装下"盘符 + 占用条 + 剩余"，给 180–480 宽的左栏用。
///
/// 为什么单独一份而不复用中央区那份：中央区一行 64 高，塞进 180 宽左栏只剩两行文字；
/// 紧凑版把标题与"剩余"并排、占用条缩到 3px，同样的数据在小宽度里仍然可读。
pub fn render_compact(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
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
                "没有可用的驱动器"
            } else {
                "正在查询驱动器…"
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
    .h_full()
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
        DriveState::Ready => format!(
            "{} · 剩 {}",
            drive.file_system,
            crate::recycle_view::format_size(drive.free)
        ),
        DriveState::NoMedia => "无光盘".to_string(),
        DriveState::Unavailable => "不可用".to_string(),
    };
    let mut card = div()
        .id(SharedString::from(format!("compact-drive-{index}")))
        .h(px(40.0))
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .px(px(8.0))
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
            root.nav_activate(&target, false, cx);
        }))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(9.0))
                        .text_color(theme::accent())
                        .child(SharedString::from("▤")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(11.5))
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
    card.child(
        div()
            .w_full()
            .text_size(px(9.5))
            .text_color(theme::text_tertiary())
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(SharedString::from(detail)),
    )
    .into_any_element()
}

fn render_drive_row(index: usize, drive: &DriveInfo, cx: &mut Context<RootView>) -> AnyElement {
    let ratio = drive.used_ratio();
    let bar_color = match ratio.map(usage_level) {
        Some("danger") => theme::danger(),
        Some("warn") => warn_color(),
        _ => theme::accent(),
    };
    let target = format!("fs:{}", drive.root.replace('\\', "/"));

    let used_text = match (drive.state, ratio) {
        (DriveState::Ready, Some(_)) => format!(
            "{} / {}",
            crate::recycle_view::format_size(drive.used()),
            crate::recycle_view::format_size(drive.total)
        ),
        (DriveState::NoMedia, _) => "—".to_string(),
        _ => "—".to_string(),
    };
    let detail = match drive.state {
        DriveState::Ready => {
            let system = if drive.file_system.is_empty() {
                drive.kind.label().to_string()
            } else {
                drive.file_system.clone()
            };
            format!("剩余 {} · {system}", crate::recycle_view::format_size(drive.free))
        }
        DriveState::NoMedia => "无光盘 · 请插入磁盘".to_string(),
        // 不可用只说"不可用"：Win32 错误码在探针里（drives.note）查，
        // 左栏里塞一行 0x00000057 对人没有意义。
        DriveState::Unavailable => "不可用 · 设备未就绪".to_string(),
    };

    let mut card = div()
        .id(SharedString::from(format!("thispc-row-{index}")))
        .h(px(DRIVE_ROW_HEIGHT))
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .gap_1()
        .px(px(8.0))
        .py(px(4.0))
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
            // 单击就导航：驱动器行没有"选中"这个中间态。
            // 点驱动器：在中央区新开一个页签打开它的根目录（不替换当前页签）。
            root.nav_activate(&target, false, cx);
        }))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(10.0))
                        .text_color(theme::accent())
                        .child(SharedString::from("▤")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(12.0))
                        .text_color(theme::text_primary())
                        .child(SharedString::from(drive.title())),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(10.0))
                        .text_color(theme::text_secondary())
                        .child(SharedString::from(used_text)),
                ),
        );

    if let Some(value) = ratio {
        card = card.child(
            div()
                .h(px(4.0))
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
    } else {
        // 容量未知（空光驱/掉线网络盘）不画进度条：满格的红条比一句"不可用"更误导。
        card = card.child(div().h(px(4.0)).w_full());
    }

    card.child(
        div()
            .w_full()
            .text_size(px(10.0))
            .text_color(theme::text_tertiary())
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(SharedString::from(detail)),
    )
    .into_any_element()
}