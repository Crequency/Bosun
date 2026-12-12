//! 状态栏：数据目录（`--path` 隔离的可见证据）+ 项目数/选中数/选中总大小
//! + 外壳状态（窗格/页签/队列/左右下三块的开合）。
//!
//! 数字与探针同源：文件面板数字来自 `FilePanel::metrics()`，队列数字来自
//! `bosun_win::file_ops::snapshot()`（与 `state.fileOps` 同一个快照），所以
//! "界面上看到的"和 `{"cmd":"state"}` 的字段不会各说各话。

use std::time::{Duration, Instant};

use gpui::{
    div, px, AnyElement, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString, Styled,
};

use crate::file_panel::PanelMetrics;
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

/// 外壳状态：由 root 每帧填好再交给状态栏，避免状态栏自己反查视图。
pub struct ShellStatus {
    pub pane_count: usize,
    pub tab_count: usize,
    pub left_visible: bool,
    pub right_visible: bool,
    pub panel_visible: bool,
    pub left_view: String,
    /// 活动页签类型的 fs / thispc / recycle：状态栏据此换文案（虚拟页签没有"项目"）。
    pub tab_kind: &'static str,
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
    // 上面这段只在 fs 页签有意义；虚拟页签在下面清空。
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

    // 虚拟页签（此电脑/回收站）没有"项目/视图"这些概念：文案换成页面名，
    // 否则状态栏会对着一个驱动器列表说"0 个项目 · 详情"。
    let virtual_page = match shell.tab_kind {
        "thispc" => Some("此电脑"),
        "recycle" => Some("回收站"),
        _ => None,
    };
    // 虚拟页签没有「项目」可言：正文不写摘要，页面名由 mode 那一段承担。
    if virtual_page.is_some() {
        summary.clear();
    }
    let mode = match virtual_page {
        Some(page) => page,
        None => {
            if metrics.view_mode == "icons" {
                "大图标"
            } else {
                "详情"
            }
        }
    };
    // 拖放结果（复制/移动 + 重名改名）在这里露出来；它是最近一次操作的状态，
    // 下一次拖放覆盖，不参与会话持久化。
    if let Some(message) = &metrics.status_message {
        summary.push_str(&format!(" · {message}"));
    }
    let queue = bosun_win::file_ops::snapshot();
    let queued = queue.pending + usize::from(queue.running.is_some());
    // 左栏三个视图（会话里存 nav/thispc/recycle 三个槽位，见 root.rs 的映射）。
    let left_view = match shell.left_view.as_str() {
        "thispc" => "此电脑",
        "recycle" => "快速访问",
        _ => "目录树",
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