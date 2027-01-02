//! 左侧栏"回收站"（M3b 视图 3）：列出 / 还原 / 逐项删除 / 清空。
//!
//! 数据与操作全在 bosun-win：`recycle::list`（回收站命名空间 + `$I` 元数据）、
//! `recycle::remove`（逐项永久删除）、`recycle::empty`（SHEmptyRecycleBinW），
//! 还原复用 M2c 的 `file_ops::submit_restore` —— 那条队列本来就借好了 STA，
//! 还原语义（按 `$I` 放回原路径）只存在于回收站命名空间里（见 notes-rust-m2 `17）。
//!
//! 三条约束：
//! 1. 列表与清空都在后台线程跑：回收站条目可能上千，SHEmptyRecycleBinW 更会真的删文件；
//! 2. 条目用 `uniform_list` 渲染：一万条与十条的首帧成本一样；
//! 3. 清空/删除**必须**经过确认浮层（样式与 M2c 的 Shift+Delete 确认一致）。

use std::sync::mpsc::{channel, Receiver};

use bosun_win::recycle::RecycleItem;
use gpui::{
    div, px, uniform_list, AnyElement, ClickEvent, Context, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle,
};

use crate::root::RootView;
use crate::theme;

/// 条目行高：两行（名字 + 原路径）。
pub const RECYCLE_ROW_HEIGHT: f32 = 36.0;

/// 需要确认的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmKind {
    /// 清空整个回收站。
    Clear,
    /// 永久删除某一条（下标）。
    Remove(usize),
}

/// 确认浮层的状态。`cancel_focused` 决定哪个按钮是默认焦点 ——
/// 与 M2c 的 Shift+Delete 一致：默认停在"取消"，回车不会误删。
#[derive(Debug, Clone)]
pub struct Confirm {
    pub kind: ConfirmKind,
    pub cancel_focused: bool,
}

/// 回收站视图状态。
pub struct RecycleState {
    pub items: Vec<RecycleItem>,
    pub selected: Option<usize>,
    pub confirm: Option<Confirm>,
    pub error: Option<String>,
    pub status: Option<String>,
    /// 列表查询是否至少成功过（区分"空回收站"与"还没查"）。
    pub loaded: bool,
    loading: bool,
    pending: Option<Receiver<Result<Vec<RecycleItem>, String>>>,
    /// 清空/逐项删除的后台结果（状态文案）。
    pending_job: Option<Receiver<String>>,
    /// 提交过还原：等 file-ops 队列空闲后自动刷一次列表。
    awaiting_restore: bool,
}

impl Default for RecycleState {
    fn default() -> Self {
        Self::new()
    }
}

impl RecycleState {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            selected: None,
            confirm: None,
            error: None,
            status: None,
            loaded: false,
            loading: false,
            pending: None,
            pending_job: None,
            awaiting_restore: false,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// 有没有后台活在跑（决定轮询间隔）。
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.pending_job.is_some() || self.awaiting_restore
    }

    /// 发起一次列表查询（后台线程）。重复调用会忽略：正在查就不重复起线程。
    pub fn refresh(&mut self) {
        if self.pending.is_some() {
            return;
        }
        self.loading = true;
        let (sender, receiver) = channel();
        let spawned = std::thread::Builder::new()
            .name("bosun-recycle".to_string())
            .spawn(move || {
                let _ = sender.send(bosun_win::recycle::list());
            });
        if spawned.is_err() {
            self.loading = false;
            self.error = Some(crate::tr_src!("recycleView", "无法创建回收站查询线程").to_string());
            return;
        }
        self.pending = Some(receiver);
    }

    /// 收后台结果。返回是否发生变化。
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(receiver) = self.pending.as_ref() {
            match receiver.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    self.loading = false;
                    self.loaded = true;
                    match result {
                        Ok(items) => {
                            self.items = items;
                            self.error = None;
                            // 选中项按旧下标保住：刷新后条目数可能变少，越界就清掉。
                            if self.selected.is_some_and(|index| index >= self.items.len()) {
                                self.selected = None;
                            }
                        }
                        Err(err) => {
                            self.items.clear();
                            self.error = Some(err);
                        }
                    }
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.loading = false;
                    self.error = Some(crate::tr_src!("recycleView", "回收站查询线程异常退出").to_string());
                    changed = true;
                }
            }
        }
        if let Some(receiver) = self.pending_job.as_ref() {
            match receiver.try_recv() {
                Ok(message) => {
                    self.pending_job = None;
                    self.status = Some(message);
                    self.refresh();
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pending_job = None;
                    self.status = Some(crate::tr_src!("recycleView", "回收站操作线程异常退出").to_string());
                    changed = true;
                }
            }
        }
        if self.awaiting_restore && !bosun_win::file_ops::is_busy() {
            // 还原走 file-ops 队列；队列空了才刷新，否则会读到"还没搬回去"的中间态。
            self.awaiting_restore = false;
            self.refresh();
            changed = true;
        }
        changed
    }

    pub fn select(&mut self, index: usize) {
        self.selected = (index < self.items.len()).then_some(index);
        self.confirm = None;
    }

    /// 还原选中项（走 M2c 的 file-ops 队列）。
    ///
    /// 只有回收站解析名是必需的：restore 按 `$R` 文件名匹配条目，原路径只用于日志。
    pub fn restore_selected(&mut self) -> Result<String, String> {
        let index = self.selected.ok_or_else(|| crate::tr_src!("recycleView", "先选择一个条目").to_string())?;
        let item = self.items.get(index).ok_or_else(|| crate::tr_src!("recycleView", "条目已不存在").to_string())?;
        let op_id = bosun_win::file_ops::submit_restore(vec![(
            item.parsing.clone(),
            item.original_path.clone(),
        )])?;
        self.awaiting_restore = true;
        self.status = Some(crate::tr_src_args!("recycleView", "正在还原「{}」…", "正在还原「{arg0}」…", &[("arg0", &(item.name))]));
        Ok(format!("{op_id}"))
    }

    /// 请求清空：只打开确认浮层，真正执行在 `accept_confirm`。
    pub fn request_clear(&mut self) {
        if self.items.is_empty() {
            self.status = Some(crate::tr_src!("recycleView", "回收站已经是空的").to_string());
            return;
        }
        self.confirm = Some(Confirm {
            kind: ConfirmKind::Clear,
            cancel_focused: true,
        });
    }

    /// 请求删除选中项：同样先确认。
    pub fn request_remove(&mut self) {
        match self.selected {
            Some(index) if index < self.items.len() => {
                self.confirm = Some(Confirm {
                    kind: ConfirmKind::Remove(index),
                    cancel_focused: true,
                })
            }
            _ => self.status = Some(crate::tr_src!("recycleView", "先选择一个条目").to_string()),
        }
    }

    pub fn cancel_confirm(&mut self) {
        self.confirm = None;
    }

    /// 执行确认的动作。
    ///
    /// 清空与逐项删除都在后台线程里做：它们会真的删磁盘上的东西，
    /// 上千条目时 SHEmptyRecycleBinW 要几百毫秒，主线程等不起。
    pub fn accept_confirm(&mut self) {
        let Some(confirm) = self.confirm.take() else {
            return;
        };
        let (sender, receiver) = channel();
        match confirm.kind {
            ConfirmKind::Clear => {
                let count = self.items.len();
                let spawned = std::thread::Builder::new()
                    .name("bosun-recycle-empty".to_string())
                    .spawn(move || {
                        let outcome = bosun_win::recycle::empty();
                        let _ = sender.send(match outcome {
                            Ok(()) => crate::tr_src_args!("recycleView", "已清空回收站（{count} 项）", "已清空回收站（{count} 项）", &[("count", &(count))]),
                            Err(err) => err,
                        });
                    });
                if spawned.is_err() {
                    self.status = Some(crate::tr_src!("recycleView", "无法创建清空线程").to_string());
                    return;
                }
                self.items.clear();
                self.selected = None;
                self.pending_job = Some(receiver);
            }
            ConfirmKind::Remove(index) => {
                let Some(item) = self.items.get(index).cloned() else {
                    return;
                };
                let spawned = std::thread::Builder::new()
                    .name("bosun-recycle-remove".to_string())
                    .spawn(move || {
                        let outcome = bosun_win::recycle::remove(&[item.parsing.clone()]);
                        let _ = sender.send(match outcome {
                            Ok(_) => crate::tr_src_args!("recycleView", "已永久删除「{}」", "已永久删除「{arg0}」", &[("arg0", &(item.name))]),
                            Err(err) => err,
                        });
                    });
                if spawned.is_err() {
                    self.status = Some(crate::tr_src!("recycleView", "无法创建删除线程").to_string());
                    return;
                }
                self.items.remove(index);
                self.selected = None;
                self.pending_job = Some(receiver);
            }
        }
    }

    /// 键盘：Esc 关确认、Enter 接受、Delete 走确认、Ctrl+A 不用（左栏没有多选）。
    pub fn handle_key(&mut self, key: &str) -> bool {
        if self.confirm.is_some() {
            match key {
                "escape" => self.cancel_confirm(),
                "enter" | "return" => self.accept_confirm(),
                _ => {}
            }
            return true;
        }
        match key {
            "delete" => {
                self.request_remove();
                true
            }
            _ => false,
        }
    }
}

// ---- 渲染 ----

/// 回收站视图：操作条 + 条目列表 +（可选）确认浮层。
pub fn render(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    let body = render_body(root, cx);
    let confirm = root.recycle.confirm.clone();
    let overlay = confirm.map(|confirm| render_confirm(&confirm, root.mica(), cx));
    let count = root.recycle.confirm.is_some() as usize;
    let mut stack = div()
        .id("left-recycle")
        .relative()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(body);
    if count > 0 {
        if let Some(overlay) = overlay {
            stack = stack.child(overlay);
        }
    }
    stack.into_any_element()
}

fn render_body(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    let recycle = &root.recycle;
    let count = recycle.items.len();
    let has_selection = recycle.selected.is_some();
    let status = recycle.status.clone();
    let error = recycle.error.clone();
    let loading = recycle.is_loading();
    let loaded = recycle.loaded;

    let strip = div()
        .id("recycle-strip")
        .h(px(36.0))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px(px(6.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(10.5))
                .text_color(if error.is_some() {
                    theme::danger()
                } else {
                    theme::text_tertiary()
                })
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(match (&error, &status) {
                    (Some(err), _) => crate::tr_src_args!("recycleView", "查询失败：{err}", "查询失败：{err}", &[("err", &(err))]),
                    (None, Some(status)) => status.clone(),
                    (None, None) if loading => crate::tr_src!("recycleView", "正在读取回收站…").to_string(),
                    (None, None) if !loaded => crate::tr_src!("recycleView", "尚未读取").to_string(),
                    (None, None) => crate::tr_src_args!("recycleView", "{count} 项", "{count} 项", &[("count", &(count))]),
                })),
        );

    let mut strip = strip;
    strip = strip.child(action_chip("recycle-restore", crate::tr_src!("recycleView", "还原"), has_selection, cx, |root, cx| {
        if let Err(err) = root.recycle.restore_selected() {
            root.recycle.status = Some(err);
        }
        cx.notify();
    }));
    strip = strip.child(action_chip("recycle-remove", crate::tr_src!("recycleView", "删除"), has_selection, cx, |root, cx| {
        root.recycle.request_remove();
        cx.notify();
    }));
    strip = strip.child(action_chip("recycle-clear", crate::tr_src!("recycleView", "清空"), !recycle.items.is_empty(), cx, |root, cx| {
        root.recycle.request_clear();
        cx.notify();
    }));
    strip = strip.child(action_chip("recycle-refresh", crate::tr_src!("recycleView", "刷新"), true, cx, |root, cx| {
        root.recycle.refresh();
        cx.notify();
    }));

    let list: AnyElement = if count == 0 {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .px(px(12.0))
            .text_size(px(12.0))
            .text_color(theme::text_tertiary())
            .child(SharedString::from(if loading {
                crate::tr_src!("recycleView", "正在读取回收站…")
            } else if loaded {
                crate::tr_src!("recycleView", "回收站是空的")
            } else {
                crate::tr_src!("recycleView", "正在读取回收站…")
            }))
            .into_any_element()
    } else {
        let scroll: UniformListScrollHandle = root.left.scroll_for("recycle");
        uniform_list(
            "left-recycle-rows",
            count,
            cx.processor(
                move |root, range: std::ops::Range<usize>, _window, cx| {
                    let items = root.recycle.items.clone();
                    let selected = root.recycle.selected;
                    let mut rows = Vec::with_capacity(range.len());
                    for index in range {
                        let Some(item) = items.get(index).cloned() else {
                            continue;
                        };
                        rows.push(render_item(index, &item, selected == Some(index), cx));
                    }
                    rows
                },
            ),
        )
        .track_scroll(&scroll)
        .h_full()
        .into_any_element()
    };

    div()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(strip)
        .child(list)
        .into_any_element()
}

fn action_chip(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    cx: &mut Context<RootView>,
    on_click: impl Fn(&mut RootView, &mut Context<RootView>) + 'static,
) -> AnyElement {
    let mut chip = div()
        .id(SharedString::from(id))
        .h(px(26.0))
        .px(px(7.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(if enabled { theme::settings_card() } else { gpui::rgba(0) })
        .text_size(px(12.0))
        .text_color(if enabled {
            theme::text_secondary()
        } else {
            theme::text_tertiary()
        });
    if enabled {
        chip = chip
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
                on_click(root, cx);
            }));
    }
    chip.child(SharedString::from(label)).into_any_element()
}

fn render_item(
    index: usize,
    item: &RecycleItem,
    selected: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let mut row = div()
        .id(SharedString::from(format!("recycle-row-{index}")))
        .h(px(RECYCLE_ROW_HEIGHT))
        .rounded(px(5.0))
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(1.0))
        .px(px(8.0))
        .cursor_pointer()
        .on_click(cx.listener(move |root, _: &ClickEvent, _window, cx| {
            root.recycle.select(index);
            cx.notify();
        }));
    row = if selected {
        row.bg(theme::shell_active_background())
    } else {
        row.hover(|style| style.bg(theme::row_hover_background()))
    };

    let origin = if item.original_path.is_empty() {
        crate::tr_src!("recycleView", "原路径未知").to_string()
    } else {
        item.original_path.clone()
    };
    let size = if item.size == 0 {
        String::new()
    } else {
        format_size(item.size)
    };

    row.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(12.0))
                    .text_color(theme::text_primary())
                    .child(SharedString::from(item.name.clone())),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(theme::text_tertiary())
                    .child(SharedString::from(item.deleted_text.clone())),
            ),
    )
    .child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(10.0))
                    .text_color(theme::text_tertiary())
                    .child(SharedString::from(origin)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(theme::text_tertiary())
                    .child(SharedString::from(size)),
            ),
    )
    .into_any_element()
}

/// 确认浮层：沿用 M2c 的"永久删除"确认样式（红框卡片、默认焦点在取消、Esc 提示）。
///
/// 与中央区那份的差别只有一处：左栏只有 180–480 宽，按钮上的"（默认 · Enter）"
/// 这种长标签会溢出卡片，所以窄栏里改成两行提示文字 + 短标签。
fn render_confirm(confirm: &Confirm, _mica: bool, cx: &mut Context<RootView>) -> AnyElement {
    use crate::theme::MaterialSurface;
    let (title, body, action) = match confirm.kind {
        ConfirmKind::Clear => (
            crate::tr_src!("recycleView", "清空回收站？").to_string(),
            crate::tr_src!("recycleView", "回收站里的所有项目都会被永久删除，无法通过 Ctrl+Z 还原。").to_string(),
            crate::tr_src!("recycleView", "清空"),
        ),
        ConfirmKind::Remove(_) => (
            crate::tr_src!("recycleView", "永久删除这一项？").to_string(),
            crate::tr_src!("recycleView", "这项不会回到原来的位置，删除后无法通过 Ctrl+Z 还原。").to_string(),
            crate::tr_src!("recycleView", "永久删除"),
        ),
    };
    let cancel_border = if confirm.cancel_focused {
        theme::accent()
    } else {
        theme::divider()
    };
    let accept_border = if confirm.cancel_focused {
        theme::divider()
    } else {
        theme::danger()
    };
    let focus_hint = if confirm.cancel_focused {
        crate::tr_src!("recycleView", "Enter 取消 · Tab 换到清空")
    } else {
        crate::tr_src!("recycleView", "Enter 执行 · Tab 换到取消")
    };
    div()
        .id("recycle-confirm-overlay")
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x00000088))
        .child(
            div()
                .w_full()
                // 左栏只有 180–480 宽，中央区却有一千多：卡片要"填满但不超过 340"，
                // 否则两个按钮会被拉到屏幕两端。
                .max_w(px(340.0))
                .mx(px(8.0))
                .flex()
                .flex_col()
                .gap_1()
                .px(px(12.0))
                .py(px(12.0))
                .rounded_lg()
                // 卡片必须不透明：左栏底下的行会透上来，文字就糊成一片了。
                .floating_surface(8.)
                .border_1()
                .border_color(theme::danger())
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme::text_primary())
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme::text_secondary())
                        .child(SharedString::from(body)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_1()
                        .pt(px(2.0))
                        .child(
                            div()
                                .id("recycle-confirm-cancel")
                                .w(px(64.0))
                                .h(px(22.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .border_1()
                                .border_color(cancel_border)
                                .text_size(px(11.0))
                                .text_color(theme::text_primary())
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::row_hover_background()))
                                .on_click(cx.listener(|root, _event: &ClickEvent, _window, cx| {
                                    root.recycle.cancel_confirm();
                                    cx.notify();
                                }))
                                .child(SharedString::from(crate::tr_src!("recycleView", "取消"))),
                        )
                        .child(
                            div()
                                .id("recycle-confirm-accept")
                                .w(px(76.0))
                                .h(px(22.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .border_1()
                                .border_color(accept_border)
                                .text_size(px(11.0))
                                .text_color(theme::danger())
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::row_hover_background()))
                                .on_click(cx.listener(|root, _event: &ClickEvent, _window, cx| {
                                    root.recycle.accept_confirm();
                                    cx.notify();
                                }))
                                .child(SharedString::from(action.to_string())),
                        ),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(theme::text_tertiary())
                        .child(SharedString::from(focus_hint)),
                ),
        )
        .into_any_element()
}

/// 字节数 → 人读字符串（1024 进制，资源管理器同口径）。
pub(crate) fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}
