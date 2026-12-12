//! 状态栏：**三段式**（toast / 当前路径 / 版本），照 Qt 的 footer 重排。
//!
//! 为什么不用原来那条"项目数 · 详情 · 窗格 1 · 页签 2 · 队列 0 · 侧栏 左开…"长文本：
//! 它把三种不同寿命的信息塞在同一行——操作反馈（几秒就没）、当前位置（随时变）、
//! 版本（永远不变）——结果是反馈被挤在行尾看不见。Qt 的结论是拆成三段，
//! 并且把"项目数/选中数"这类统计留给下栏输出，不占状态栏。
//!
//! 数据与探针同源：toast 来自 root 的 `toast`（与 `state.toast` 同一对象），
//! 路径来自活动页签 location，版本来自 `runtime::VERSION`。

use std::time::{Duration, Instant};

use gpui::{
    div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString, Styled,
};

use crate::theme;

// ---- footer toast ----
//
// Qt 版的 toast 长在 footer 里：高 30 DIP、2800ms 自动清、绿 #6fcf97 / 红 #e06c75、
// 最大宽 60% 且**中间省略**。原来的状态栏只会把最新一句状态拼进右侧长文本，
// 结果是"已删除 3 项"这种反馈被挤在 200 多字的行尾，用户根本看不见。

/// toast 高度（DIP）。比状态栏 26 高一档，浮在它上方才像个"提示"而不是状态栏文本。
pub const TOAST_HEIGHT: f32 = 30.0;
/// 自动消失时间（毫秒）。与 Qt 的 toastTimer 一致。
pub const TOAST_DURATION_MS: u64 = 2800;
/// 最大宽度 = 窗口宽 × 60%（Qt 的 `Math.min(主题宽, footer.width * 0.6)`）。
pub const TOAST_MAX_WIDTH_RATIO: f32 = 0.6;
/// 估算字符宽（DIP）：用于把"最大像素宽"换算成可截断的字符数。
/// 中文字形在 12.5px 下约 12 DIP 宽，这里取 7 是偏宽松的均值——宁可少截几个字，
/// 也不要把"已删除 3 项"截成"已删…项"。
const TOAST_CHAR_WIDTH: f32 = 7.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Error,
}

impl ToastKind {
    pub fn color(self) -> Rgba {
        match self {
            ToastKind::Success => gpui::rgb(0x6fcf97),
            ToastKind::Error => gpui::rgb(0xe06c75),
        }
    }

    /// toast 底色：把语气色压到很暗的一档，做成不透明的药丸。
    /// 不能直接用半透明语气色：toast 浮在 Mica 半透明面板上，0.09 alpha 会看不清边界。
    fn background(self) -> Rgba {
        match self {
            ToastKind::Success => gpui::rgb(0x1f2b22),
            ToastKind::Error => gpui::rgb(0x2b1f20),
        }
    }

    /// 探针/状态里用的机器名。
    pub fn as_str(self) -> &'static str {
        match self {
            ToastKind::Success => "success",
            ToastKind::Error => "error",
        }
    }

    /// 文案 → 语气。文件操作的结果在 UI 侧只剩一句人话（file_op_status），
    /// 没有独立的错误码通道；按失败词表判定，判错方向刻意偏向"红"
    /// —— 把成功说成失败只是难看，把失败说成成功会让人以为文件还在。
    pub fn classify(text: &str) -> Self {
        const ERROR_WORDS: [&str; 7] = [
            "失败", "错误", "无法", "不存在", "拒绝", "失败：", "未能",
        ];
        if ERROR_WORDS.iter().any(|word| text.contains(word)) {
            ToastKind::Error
        } else {
            ToastKind::Success
        }
    }
}

/// 一条待显示的 toast。只活到 `TOAST_DURATION_MS`，过期由 root 的定时器摘掉。
#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub shown_at: Instant,
}

impl Toast {
    pub fn new(text: impl Into<String>, kind: ToastKind, now: Instant) -> Self {
        Self {
            text: text.into(),
            kind,
            shown_at: now,
        }
    }

    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.shown_at) >= Duration::from_millis(TOAST_DURATION_MS)
    }

    /// 最大字符数：窗口宽 × 60% / 单字宽。至少留 8 个字，不然 720 宽的小窗什么都看不见。
    pub fn max_chars(window_width: f32) -> usize {
        let budget = (window_width * TOAST_MAX_WIDTH_RATIO / TOAST_CHAR_WIDTH).floor();
        (budget as usize).max(8)
    }
}

/// 中间省略：头 55% + 尾 45%，中间一个省略号。
///
/// GPUI 只有尾部省略（`text_ellipsis`），而 Qt 这里是 `ElideMiddle`——路径/文件名
/// 的区分度往往在尾部（扩展名、计数），尾部省略等于把最有用的信息先丢掉。
pub fn elide_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".to_string();
    }
    let keep = max_chars - 1;
    let head = keep * 55 / 100;
    let tail = keep - head;
    let mut out = String::with_capacity(max_chars);
    out.extend(&chars[..head]);
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// 画出 toast 本体（绝对定位由 root 负责，这里只管尺寸/配色/省略）。
pub fn render_toast(toast: &Toast, max_chars: usize) -> AnyElement {
    div()
        .id("toast")
        .h(px(TOAST_HEIGHT))
        .max_w(px((max_chars as f32 * TOAST_CHAR_WIDTH).max(160.0)))
        .flex()
        .items_center()
        .gap_2()
        .px(px(12.0))
        .rounded_md()
        .bg(toast.kind.background())
        .border_1()
        .border_color(toast.kind.color())
        .text_size(px(12.5))
        .text_color(toast.kind.color())
        .child(
            div()
                .w(px(6.0))
                .h(px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(toast.kind.color()),
        )
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(SharedString::from(elide_middle(&toast.text, max_chars))),
        )
        .into_any_element()
}

/// 状态栏三段。Qt 的 footer 也是这三段（toast / 路径 / 版本）：
///
/// - 左段 toast：最近一次操作反馈，绿成功 / 红失败；没有 toast 时留空（不写"就绪"占位，
///   否则每次操作完都会闪一下没意义的字）；
/// - 中段当前路径：中间省略 + 0.55 透明。路径的区分度常在尾部（盘符/末级目录），
///   尾部省略等于先丢掉最有用的信息，所以这里用 `elide_middle`；
/// - 右段版本："Bosun 版本 · GPUI x"。GPUI 版本是产物的一部分，写死在二进制里
///   而不是运行时探测——探针要能用它断言"跑的是新线"。
pub struct ShellStatus {
    /// 活动窗格的位置，可读形式（fs: 去掉前缀；thispc:/recycle: 保留成页面名）。
    pub path: SharedString,
    /// 版本行（右段）。
    pub version: SharedString,
    /// 当前 toast（左段）：文案 + 是否失败。
    pub toast: Option<(String, bool)>,
    /// 路径段最多显示多少个字符（由窗口宽换算，root 每帧算好）。
    pub path_chars: usize,
}

/// 版本行里固定写死的后端部分。改 GPUI 版本必须同步这里（Cargo.toml 锁 `=0.3.0`）。
pub const BACKEND_LABEL: &str = "GPUI 0.3.0";

/// 三段式状态栏。
pub fn render(mica: bool, shell: &ShellStatus) -> AnyElement {
    let toast_segment = match &shell.toast {
        Some((text, failed)) => {
            let color = if *failed {
                ToastKind::Error.color()
            } else {
                ToastKind::Success.color()
            };
            div()
                .flex_shrink_0()
                .max_w(px(320.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(
                    div()
                        .text_color(color)
                        .child(SharedString::from(elide_middle(text, 24))),
                )
                .into_any_element()
        }
        None => div().flex_shrink_0().into_any_element(),
    };

    div()
        .id("status-bar")
        .h(theme::status_bar_height())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px(px(12.0))
        .bg(theme::status_bar_background(mica))
        .text_size(px(12.0))
        .text_color(theme::text_secondary())
        // 三段按"左固定 / 中弹性 / 右固定"排。中段必须 min_w(0)：否则长路径会把
        // 右段的版本挤出窗口（flex 的默认 min-width 是内容宽）。
        .child(toast_segment)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                // 0.55 透明：路径是"我在哪"的旁证，不该和选中数一样抢视线（Qt 同值）。
                .opacity(0.55)
                .child(SharedString::from(elide_middle(
                    &shell.path,
                    shell.path_chars.max(8),
                ))),
        )
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(theme::text_secondary())
                .child(shell.version.clone()),
        )
        .into_any_element()
}
