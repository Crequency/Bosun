//! 状态栏常驻当前目录与选择信息，操作反馈只在上方显示一次。

use std::time::{Duration, Instant};

use gpui::{
    div, px, AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString, Styled,
    StatefulInteractiveElement,
};

use crate::theme;
use crate::{root::RootView, shell::{draggable_tab, TabStrip}};

// ---- footer toast ----
//
// Qt 版的 toast 长在 footer 里：高 30 DIP、2800ms 自动清、绿 #6fcf97 / 红 #e06c75、
// 最大宽 60% 且**中间省略**。原来的状态栏只会把最新一句状态拼进右侧长文本，
// 结果是"已删除 3 项"这种反馈被挤在 200 多字的行尾，用户根本看不见。

/// toast 高度（DIP）。比状态栏 26 高一档，浮在它上方才像个"提示"而不是状态栏文本。
pub const TOAST_HEIGHT: f32 = 36.0;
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
            ToastKind::Success => gpui::rgb(if theme::is_dark() { 0x6fcf97 } else { 0x236641 }),
            ToastKind::Error => gpui::rgb(if theme::is_dark() { 0xe06c75 } else { 0xaa291f }),
        }
    }

    /// toast 底色：配合深浅主题的语气色，做成不透明的药丸。
    /// 不能直接用半透明语气色：toast 浮在 Mica 半透明面板上，0.09 alpha 会看不清边界。
    fn background(self) -> Rgba {
        match self {
            ToastKind::Success => gpui::rgb(if theme::is_dark() { 0x1f2b22 } else { 0xe3f2e8 }),
            ToastKind::Error => gpui::rgb(if theme::is_dark() { 0x2b1f20 } else { 0xfbeae9 }),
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
        const ERROR_WORDS: [&str; 7] = ["失败", "错误", "无法", "不存在", "拒绝", "失败：", "未能"];
        let localized = [
            crate::tr_src!("statusBar", "失败"), crate::tr_src!("statusBar", "错误"),
            crate::tr_src!("statusBar", "无法"), crate::tr_src!("statusBar", "不存在"),
            crate::tr_src!("statusBar", "拒绝"), crate::tr_src!("statusBar", "失败："),
            crate::tr_src!("statusBar", "未能"),
        ];
        if ERROR_WORDS.iter().chain(localized.iter()).any(|word| text.contains(word)) {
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
        .border_color(theme::divider())
        .text_size(px(12.5))
        .text_color(toast.kind.color())
        .child(crate::icon_font::icon(
            if toast.kind == ToastKind::Error {
                "warning"
            } else {
                "check"
            },
            16.0,
            toast.kind.color(),
        ))
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(SharedString::from(elide_middle(&toast.text, max_chars))),
        )
        .into_any_element()
}

pub struct ShellStatus {
    pub path: SharedString,
    pub summary: SharedString,
    pub view: Option<SharedString>,
    pub path_chars: usize,
}

pub fn render(
    mica: bool,
    shell: &ShellStatus,
    hash_part: Option<AnyElement>,
    stash_part: AnyElement,
    order: [usize; 3],
    cx: &mut Context<RootView>,
) -> AnyElement {
    let mut bar = div()
        .id("status-bar")
        .h(theme::status_bar_height())
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(15.))
        .border_t_1()
        .border_color(theme::divider())
        .bg(theme::status_bar_background(mica))
        .text_size(px(12.))
        .text_color(theme::text_secondary());
    let mut hash_part = hash_part;
    let mut stash_part = Some(stash_part);
    for index in order {
        if index == 1 {
            bar = bar.children(hash_part.take()).children(stash_part.take());
        }
        let item = div().id(("status-item", index)).h_full().flex().items_center().whitespace_nowrap();
        let (item, label) = match index {
            0 => (
                item.flex_1().min_w(px(0.)).gap(px(8.)).overflow_hidden()
                    .child(crate::icon_font::icon("folder-open", 15., theme::icon_color()))
                    .child(SharedString::from(elide_middle(&shell.path, shell.path_chars.max(8)))),
                crate::tr_src!("statusBar", "路径"),
            ),
            1 if !shell.summary.is_empty() => (
                item.flex_shrink_0().child(shell.summary.clone()), crate::tr_src!("statusBar", "摘要"),
            ),
            2 if shell.view.is_some() => (
                item.flex_shrink_0().px(px(6.))
                    .hover(|style| style.bg(theme::row_hover_background()))
                    .tooltip(crate::file_panel::toolbar_tip(crate::tr_src!("statusBar", "Ctrl + 滚轮切换视图")))
                    .children(shell.view.clone()),
                crate::tr_src!("statusBar", "视图"),
            ),
            _ => continue,
        };
        bar = bar.child(draggable_tab(item, TabStrip::Status, index, label, cx));
    }
    let (count,percent,paused)=crate::tasks::aggregate();
    let label=if count==0 {crate::tr_src!("statusBar", "任务中心").into()} else if paused {crate::tr_src_args!("statusBar", "已暂停 · {count} 项", "已暂停 · {count} 项", &[("count", &(count))])}
        else if percent==0 {crate::tr_src_args!("statusBar", "任务中心 · {count} 项", "任务中心 · {count} 项", &[("count", &(count))])} else {crate::tr_src_args!("statusBar", "任务中心 · {count} 项 · {percent}%", "任务中心 · {count} 项 · {percent}%", &[("count", &(count)), ("percent", &(percent))])};
    bar.children(hash_part).children(stash_part).child(div().id("status-tasks").cursor_pointer().flex_shrink_0()
        .px(px(6.)).hover(|s|s.bg(theme::row_hover_background())).child(label)
        .on_click(cx.listener(|root,_,_,cx|root.set_bottom_tab(1,cx)))).into_any_element()
}
