//! 文件列表：详情视图（`uniform_list` 四列）与大图标网格，以及选中/框选/键盘。
//!
//! 关键约束（10 万项目录）：
//! - 行/格子的构建只在可视区间内发生，`uniform_list` 负责虚拟化；
//! - 选中集存在 `bosun-core::DirModel` 里（按 `entries` 下标），本文件只做几何换算；
//! - 框选起手必须落在空白处：落在行上时由行自己的点击处理负责，父容器的命中区
//!   只在"空白区"启动拖框，避免"点一下行顺带清空选中"；
//! - 框选矩形的**宽度不参与详情视图的命中判断**：纯垂直拖动（start.x == current.x）
//!   也必须能选中整行。Qt 版踩过 `selectRect.width == 0` 导致拖不出选中的坑。

use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bosun_core::{
    DirModel, Entry, EntryError, EntrySource, FsSource, Location, PaneState, Rect, SortKey,
    SortSpec, SplitDirection, TabState, SESSION_SELECTION_LIMIT,
};
use bosun_win::clipboard;
use bosun_win::drag_drop::{self, DragOutcome, DropEffect};
use bosun_win::file_ops::{self, OpResult, Progress};
use bosun_win::undo_ops;
use bosun_win::shell_icons::{CacheStats, IconVariant};
use gpui::{
    canvas, div, point, px, relative, uniform_list, AnyElement, Bounds, ClickEvent, Context,
    ExternalPaths,
    FileDropEvent, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollStrategy,
    SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window,
};

use crate::icons::{self, IconSpec, IconState};
use crate::root::RootView;
use crate::theme;

/// 会话恢复/初始化的输入。
#[derive(Debug, Clone)]
pub struct PanelInit {
    pub location: String,
    pub view_mode: String,
    pub scroll_offset: f32,
    pub selected: Vec<String>,
    pub sort: SortSpec,
    pub show_hidden: bool,
    /// 该窗格的全部页签（非活动页签的状态原样保留，切回去时恢复）。
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
}

impl Default for PanelInit {
    fn default() -> Self {
        Self {
            location: String::new(),
            view_mode: "details".to_string(),
            scroll_offset: 0.0,
            selected: Vec::new(),
            sort: SortSpec::default(),
            show_hidden: false,
            tabs: Vec::new(),
            active_tab: 0,
        }
    }
}

impl PanelInit {
    pub fn from_pane(pane: &PaneState) -> Self {
        Self {
            location: pane.location.clone(),
            view_mode: pane.view_mode().to_string(),
            scroll_offset: pane.scroll_offset.max(0.0) as f32,
            selected: pane.selected.clone(),
            sort: pane.sort_spec(),
            show_hidden: false,
            tabs: pane.tabs.clone(),
            active_tab: pane.active_tab,
        }
    }
}

/// `state` 探针读的面板快照。
#[derive(Debug, Clone)]
pub struct PanelMetrics {
    pub location: String,
    pub entry_count: usize,
    pub model_count: usize,
    pub selected_count: usize,
    pub selected_bytes: u64,
    pub view_mode: String,
    pub scroll_offset: f32,
    pub scroll_row: usize,
    pub load_ms: u64,
    pub first_batch_ms: u64,
    pub sort_ms: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub filter: String,
    /// 图标缓存统计（`state.iconCache`）。
    pub icon_cache: CacheStats,
    /// 缩略图是否启用（`state.thumbsEnabled`）。
    pub thumbs_enabled: bool,
    /// 最近一次拖放的结果（复制/移动了多少项、有没有重名改名），状态栏显示。
    pub status_message: Option<String>,
    /// M2c：当前浮层（"rename" / "confirm" / None）。探针据此确认 F2 真的弹出了输入框。
    pub overlay: Option<String>,
    /// 重命名浮层里正在输入的文本（不含光标位置）。
    pub rename_text: Option<String>,
    /// Shift+Delete 待确认的条目数。
    pub confirm_count: usize,
    /// 撤销栈深度（与 state.undoDepth 同源）。
    pub undo_depth: usize,
}

impl Default for PanelMetrics {
    fn default() -> Self {
        Self {
            location: String::new(),
            entry_count: 0,
            model_count: 0,
            selected_count: 0,
            selected_bytes: 0,
            view_mode: "details".to_string(),
            scroll_offset: 0.0,
            scroll_row: 0,
            load_ms: 0,
            first_batch_ms: 0,
            sort_ms: 0,
            loading: false,
            error: None,
            filter: String::new(),
            icon_cache: CacheStats::default(),
            thumbs_enabled: true,
            status_message: None,
            overlay: None,
            rename_text: None,
            confirm_count: 0,
            undo_depth: 0,
        }
    }
}

/// 一次粘贴的结果（探针 paste 与状态栏共用）。
#[derive(Debug, Clone)]
pub struct PasteReport {
    /// "copy" | "move"（来自剪贴板的 Preferred DropEffect）。
    pub effect: String,
    pub count: usize,
    pub target: String,
    pub op_id: u64,
}

enum LoadMsg {
    Batch(Vec<Entry>),
    Done(Result<(), EntryError>),
}

/// 后台枚举线程与主线程之间的通道。
struct Loader {
    rx: Receiver<LoadMsg>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Loader {
    fn drop(&mut self) {
        // 连续导航时旧线程必须尽快停手，否则两个 10 万项目录会互相抢 IO。
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn spawn_loader(path: PathBuf) -> Loader {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("bosun-enum".to_string())
        .spawn(move || {
            let mut first_chunk = true;
            let mut pending: Vec<Entry> = Vec::with_capacity(2048);
            let source = FsSource;
            let result = source.enumerate(
                &path,
                &mut |entry| {
                    pending.push(entry);
                    // 首块 512（首帧更快上屏），之后 2048：10 万项约 50 次投递，
                    // 与旧线 FsSource 的 flush 口径一致。
                    let limit = if first_chunk { 512 } else { 2048 };
                    if pending.len() >= limit {
                        first_chunk = false;
                        let batch = std::mem::replace(&mut pending, Vec::with_capacity(limit));
                        let _ = thread_tx.send(LoadMsg::Batch(batch));
                    }
                },
                &flag,
            );
            if !pending.is_empty() {
                let _ = thread_tx.send(LoadMsg::Batch(pending));
            }
            let _ = thread_tx.send(LoadMsg::Done(result.map(|_| ())));
        })
        .is_ok();
    if !spawned {
        // 线程起不来时让接收端立刻断开，poll 会把它当作失败而不是永远"载入中"。
        drop(tx);
    }
    Loader { rx, cancel }
}

struct BandDrag {
    start: Point<Pixels>,
    current: Point<Pixels>,
    base: HashSet<u32>,
    prev: Option<(usize, usize)>,
    additive: bool,
    moved: bool,
}

/// 一次右键菜单请求的目标。
///
/// 之所以和"什么时候弹"分开：TrackPopupMenuEx 自带模态消息循环，不能就在 GPUI 的
/// mouse_up 监听里调用——那时 AppCell 还处于借用中，模态循环里到达的消息会被丢掉。
#[derive(Debug, Clone)]
pub struct MenuRequest {
    pub target: MenuTarget,
    /// Shift + 右键 = 经典"打开方式/发送到"（Shell 的 CMF_EXTENDEDVERBS）。
    pub shift: bool,
}

#[derive(Debug, Clone)]
pub enum MenuTarget {
    /// 右键落在选中行上：Shell 用多选 PIDL 一次性构造菜单。
    Selection(Vec<String>),
    /// 右键落在空白处：当前目录的背景菜单（新建/属性 + 目录背景扩展项）。
    /// 注意"查看/排序/刷新"属于 Explorer 的 DefView，`CreateViewObject` 拿不到。
    Background(String),
}

struct PendingMenu {
    request: MenuRequest,
    /// 点击那一刻的屏幕物理坐标（弹出比点击晚一帧，那时再问 GetCursorPos 会偏）。
    at: Option<(i32, i32)>,
}

/// 鼠标左键按在文件行上：位移超过阈值才升级成系统拖出（Explorer 的手感）。
struct RowPress {
    row: usize,
    start: Point<Pixels>,
    started: bool,
}

/// 外部文件悬停在列表上：目标行（None = 空白区）与当前修饰键暗示的效果。
#[derive(Debug, Clone, Copy)]
struct DropHover {
    row: Option<usize>,
    /// None = 没有按键强制，落盘时再按盘符决定（界面上只写"拖放到此文件夹"）。
    effect: Option<DropEffect>,
}

/// F2 重命名浮层：一个自绘单行输入框。
///
/// 刻意只有"文本 + 光标在末尾"：完整文本编辑（选区、光标移动、IME 组合）是另一个量级的
/// 工作，而 F2 的日常用法就是"改个名字回车"。中文输入依赖 IME，本期不支持 —— 这是
/// 已知限制（docs/notes-rust-m2.md 里如实写了），不是"顺手漏掉"。
struct RenameBox {
    /// 正在编辑的新名字。
    text: String,
    /// 原名字：Esc 取消、空名字回退、以及"没改就别提交"都要用它。
    original: String,
    /// 目标条目的完整路径（回车时按它提交 rename）。
    path: String,
}

/// Shift+Delete 的确认浮层。
struct ConfirmDelete {
    paths: Vec<String>,
    /// 默认焦点在"取消"：永久删除不可撤销，误触的代价不对称。
    cancel_focused: bool,
}

/// 文件面板状态。
pub struct FilePanel {
    pub model: DirModel,
    pub scroll: UniformListScrollHandle,
    pub list_focus: FocusHandle,
    pub filter_focus: FocusHandle,
    filter_text: String,
    view_mode: &'static str,
    location: String,
    path: Option<PathBuf>,
    loader: Option<Loader>,
    load_started: Instant,
    first_batch_seen: bool,
    first_batch_ms: u64,
    load_ms: u64,
    error: Option<String>,
    /// 载入完成后要恢复的选中路径（会话恢复）。
    restore_selection: Vec<String>,
    /// 载入完成后要恢复的滚动位置（逻辑像素）。
    restore_scroll: Option<f32>,
    /// 已经在 render 里排好队、等列表按全量行数布局后再设置一次的滚动位置。
    pending_scroll_apply: Option<f32>,
    list_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    band: Option<BandDrag>,
    icon_cols: usize,
    icon_cell_width: f32,
    /// 最近一帧的 DPI 缩放比：图标/缩略图按它换算物理像素，行渲染里拿不到 Window。
    icon_scale: f32,
    /// 图标与缩略图（后台线程 + LRU）；行只请求视口内的条目。
    pub(crate) icons: IconState,
    /// 右键菜单请求：真正弹菜单要等这一次事件派发结束（见 request_menu）。
    pending_menu: Option<PendingMenu>,
    /// 左键按在行上，还没到拖出阈值。
    drag_press: Option<RowPress>,
    /// 阈值已过，等 App 借用释放后调 DoDragDrop 的模型行号。
    pending_drag_row: Option<usize>,
    /// DoDragDrop 正在跑：期间重入的鼠标事件全部忽略（模态消息循环会重入 GPUI）。
    dragging: bool,
    /// 外部文件拖入时的悬停状态（高亮层与状态栏提示都用它）。
    drop_hover: Option<DropHover>,
    /// 拖出吞掉一次 click：OLE 的模态循环不保证 mouse-up 走 GPUI，万一走回来了
    /// 不能让它把"拖动"当成"点开"。
    pub(crate) suppress_click_row: Option<usize>,
    /// 最近一次拖出/拖入的结果提示（下一次操作覆盖）。
    status_message: Option<String>,
    /// 拖出时的条目数，只用于状态栏文案。
    drag_item_count: usize,
    /// 当前文件操作的进度（来自 bosun_win::file_ops 的快照）；None = 队列空闲，浮层隐藏。
    io_progress: Option<Progress>,
    /// 上次看到的队列版本号：变了才重建浮层与状态栏文案。
    io_version: u64,
    /// 已经写进状态栏的结果 opId，避免同一条结果被重复播报。
    io_seen_result: u64,
    /// F2 的重命名输入浮层（None = 没有浮层）。
    rename_box: Option<RenameBox>,
    /// Shift+Delete 的确认浮层（默认焦点在"取消"）。
    confirm_delete: Option<ConfirmDelete>,
    /// 刚发起、还没等到队列结果的撤销描述：结果落地时用它播报"已撤销：…"，
    /// 而不是被操作本身的"已删除 3 项"顶掉。
    pending_undo: Option<String>,
    pub dirty: bool,
    /// 页签元数据。活动页签的实时状态以本结构为准（location/view/scroll/selection/sort），
    /// 非活动页签只在这里保存快照，切回去时重新载入。
    pub(crate) tabs: Vec<TabState>,
    active_tab: usize,
}

impl FilePanel {
    pub fn new(init: PanelInit, cx: &mut Context<RootView>) -> Self {
        // begin_load 会清空恢复队列（换目录等于放弃旧恢复）；初始这一次要在它之后把
        // 会话里的选中/滚动补回去。
        let restore_selection = init.selected.clone();
        let restore_scroll = init.scroll_offset;
        // 旧会话（M1a）没有 tabs：按顶层字段补一个，保证"每个窗格至少一个页签"。
        let mut tabs = init.tabs;
        if tabs.is_empty() {
            tabs.push(TabState {
                location: init.location.clone(),
                view_mode: init.view_mode.clone(),
                scroll_offset: init.scroll_offset.max(0.0) as f64,
                selected: init.selected.clone(),
                sort_key: init.sort.key.as_str().to_string(),
                sort_descending: init.sort.descending,
                ..TabState::default()
            });
        }
        let active_tab = init.active_tab.min(tabs.len().saturating_sub(1));
        let mut panel = Self {
            model: DirModel::new(init.show_hidden, init.sort),
            scroll: UniformListScrollHandle::new(),
            list_focus: cx.focus_handle(),
            filter_focus: cx.focus_handle(),
            filter_text: String::new(),
            view_mode: if init.view_mode == "icons" { "icons" } else { "details" },
            location: String::new(),
            path: None,
            loader: None,
            load_started: Instant::now(),
            first_batch_seen: false,
            first_batch_ms: 0,
            load_ms: 0,
            error: None,
            restore_selection: init.selected,
            restore_scroll: if init.scroll_offset > 0.0 {
                Some(init.scroll_offset)
            } else {
                None
            },
            pending_scroll_apply: None,
            list_bounds: Rc::new(Cell::new(None)),
            band: None,
            icon_cols: 1,
            icon_cell_width: theme::ICON_CELL_WIDTH,
            icon_scale: 1.0,
            icons: IconState::new(),
            pending_menu: None,
            drag_press: None,
            pending_drag_row: None,
            dragging: false,
            drop_hover: None,
            suppress_click_row: None,
            status_message: None,
            drag_item_count: 0,
            io_progress: None,
            io_version: 0,
            io_seen_result: 0,
            rename_box: None,
            confirm_delete: None,
            pending_undo: None,
            dirty: false,
            tabs,
            active_tab,
        };

        if !init.location.trim().is_empty() {
            match parse_location(&init.location) {
                Ok(location) => panel.begin_load(&location),
                Err(message) => {
                    panel.error = Some(message);
                    panel.location = init.location;
                }
            }
        }
        panel.restore_selection = restore_selection;
        panel.restore_scroll = if restore_scroll > 0.0 {
            Some(restore_scroll)
        } else {
            None
        };
        // 初始载入不是"用户动作"：不置 dirty，否则首帧会把还没恢复的选中/滚动
        // （都是 0）写回会话，进程被强杀时就把用户的会话冲掉了。
        panel.dirty = false;
        panel
    }

    // ---- 载入 ----

    fn begin_load(&mut self, location: &Location) {
        let Location::Fs(path) = location else {
            // 虚拟位置（thispc: / recycle:）没有目录可枚举：清空列表模型，
            // 由 render_pane 换成对应的页面；它们的后台数据在主线程的 poll 里预热。
            self.location = location.to_uri();
            self.path = None;
            self.error = None;
            self.model.reset();
            self.loader = None;
            self.icons.abandon();
            self.dirty = true;
            return;
        };
        self.location = location.to_uri();
        self.path = Some(path.clone());
        self.model.reset();
        self.filter_text.clear();
        self.error = None;
        self.load_started = Instant::now();
        self.first_batch_seen = false;
        self.first_batch_ms = 0;
        self.load_ms = 0;
        self.restore_selection.clear();
        self.restore_scroll = None;
        self.pending_scroll_apply = None;
        self.band = None;
        // 旧目录的图标还在排队时结果已经没有意义；作废掉，别让它们占住 4 个线程。
        self.icons.abandon();
        self.loader = Some(spawn_loader(path.clone()));
        self.dirty = true;
    }

    /// 主线程收批次。返回是否应该重绘。
    pub fn poll_loader(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(loader) = self.loader.take() else {
            return false;
        };

        let mut changed = false;
        let mut done: Option<Result<(), EntryError>> = None;
        let mut drained = 0usize;
        loop {
            match loader.rx.try_recv() {
                Ok(LoadMsg::Batch(batch)) => {
                    if !batch.is_empty() && !self.first_batch_seen {
                        self.first_batch_seen = true;
                        self.first_batch_ms = self.load_started.elapsed().as_millis() as u64;
                    }
                    self.model.append(batch);
                    changed = true;
                    drained += 1;
                    // 一帧最多搬 8 块（≈1.6 万项），避免单帧被十万项的反序列化/搬移卡住。
                    if drained >= 8 {
                        break;
                    }
                }
                Ok(LoadMsg::Done(result)) => {
                    done = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err(EntryError::Win32(0)));
                    break;
                }
            }
        }

        if let Some(result) = done {
            self.load_ms = self.load_started.elapsed().as_millis() as u64;
            self.model.finish_load();
            match result {
                Ok(()) => self.error = None,
                Err(err) => self.error = Some(err.message()),
            }
            if !self.restore_selection.is_empty() {
                self.model.select_paths(&self.restore_selection);
                self.restore_selection.clear();
            }
            if let Some(offset) = self.restore_scroll.take() {
                // 这里只排队；真正 set_offset 放在下一帧 render 里——那一帧列表已经
                // 按全量行数布局，prepaint 的 max_offset 才是对的，否则会被夹成 0。
                self.pending_scroll_apply = Some(offset);
            }
            changed = true;
        } else {
            self.loader = Some(loader);
        }

        if changed {
            cx.notify();
        }
        changed
    }

    pub fn is_loading(&self) -> bool {
        self.loader.is_some()
    }

    /// 主线程收图标结果。返回是否应该重绘。
    pub fn poll_icons(&mut self, cx: &mut Context<RootView>) -> bool {
        let accepted = self.icons.poll();
        if accepted > 0 {
            cx.notify();
            return true;
        }
        false
    }

    /// 还有图标在加载：轮询间隔据此从 200ms 降到 15ms。
    pub fn icons_busy(&self) -> bool {
        self.icons.is_busy()
    }

    // ---- 查询 ----

    pub fn metrics(&self) -> PanelMetrics {
        let offset = self.scroll_offset();
        let row_height = if self.view_mode == "icons" {
            theme::ICON_CELL_HEIGHT
        } else {
            theme::ROW_HEIGHT
        };
        PanelMetrics {
            location: self.location.clone(),
            entry_count: self.model.entry_count(),
            model_count: self.model.row_count(),
            selected_count: self.model.selected_count(),
            selected_bytes: self.model.selected_bytes(),
            view_mode: self.view_mode.to_string(),
            scroll_offset: offset,
            scroll_row: (offset / row_height).floor().max(0.0) as usize,
            load_ms: self.load_ms,
            first_batch_ms: self.first_batch_ms,
            sort_ms: self.model.sort_ms(),
            loading: self.loader.is_some(),
            error: self.error.clone(),
            filter: self.filter_text.clone(),
            icon_cache: self.icons.stats(),
            thumbs_enabled: self.icons.thumbs_enabled(),
            status_message: self.status_message.clone(),
            overlay: if self.rename_box.is_some() {
                Some("rename".to_string())
            } else if self.confirm_delete.is_some() {
                Some("confirm".to_string())
            } else {
                None
            },
            rename_text: self.rename_box.as_ref().map(|rename| rename.text.clone()),
            confirm_count: self
                .confirm_delete
                .as_ref()
                .map(|confirm| confirm.paths.len())
                .unwrap_or(0),
            undo_depth: bosun_core::undo::depth(),
        }
    }

    pub fn view_mode(&self) -> &'static str {
        self.view_mode
    }

    pub fn location(&self) -> &str {
        &self.location
    }

    pub fn filter_text(&self) -> &str {
        &self.filter_text
    }

    pub fn scroll_offset(&self) -> f32 {
        let state = self.scroll.0.borrow();
        let value = -f32::from(state.base_handle.offset().y);
        // 顶端时 offset 是 -0.0，直接透出去会在 JSON 里变成 -0，断言读起来别扭。
        if value == 0.0 {
            0.0
        } else {
            value
        }
    }

    /// 把模型行号换算成 uniform_list 的条目下标（图标视图一行是多个格子）。
    fn list_item_for_row(&self, row: usize) -> usize {
        if self.view_mode == "icons" {
            row / self.icon_cols.max(1)
        } else {
            row
        }
    }

    fn scroll_to_model_row(&self, row: usize) {
        self.scroll
            .scroll_to_item(self.list_item_for_row(row), ScrollStrategy::Nearest);
    }

    /// 把模型行精确滚到视口顶部（探针定位用）。直接算像素偏移，保证命令返回时
    /// state 读到的就是最终值。
    fn scroll_to_model_row_top(&mut self, row: usize) {
        let offset = if self.view_mode == "icons" {
            ((row / self.icon_cols.max(1)) as f32) * theme::ICON_CELL_HEIGHT
        } else {
            row as f32 * theme::ROW_HEIGHT
        };
        self.set_scroll_offset(offset);
    }

    /// 把活动页签的实时状态写回 `tabs`。保存会话、切页签、关页签之前都要先走它：
    /// 同一份状态只能有一个真值来源（活动页签是实时结构，其余是快照）。
    fn sync_active_tab(&mut self) {
        let spec = self.model.sort_spec();
        let scroll = self.scroll_offset().max(0.0) as f64;
        let selected = self
            .model
            .selection_for_session(SESSION_SELECTION_LIMIT)
            .unwrap_or_default();
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.location = self.location.clone();
            tab.view_mode = self.view_mode.to_string();
            tab.scroll_offset = scroll;
            tab.selected = selected;
            tab.sort_key = spec.key.as_str().to_string();
            tab.sort_descending = spec.descending;
        }
    }

    pub fn to_pane_state(&self, id: &str) -> PaneState {
        let mut pane = PaneState {
            id: id.to_string(),
            location: self.location.clone(),
            view_mode: self.view_mode.to_string(),
            scroll_offset: self.scroll_offset().max(0.0) as f64,
            selected: self
                .model
                .selection_for_session(SESSION_SELECTION_LIMIT)
                .unwrap_or_default(),
            sort_key: self.model.sort_spec().key.as_str().to_string(),
            sort_descending: self.model.sort_spec().descending,
            tabs: self.tabs.clone(),
            active_tab: self.active_tab,
        };
        // 顶层的实时值覆盖 tabs 里的活动页签，再按活动页签回写顶层字段（两者必须一致）。
        if let Some(tab) = pane.tabs.get_mut(pane.active_tab) {
            tab.location = pane.location.clone();
            tab.view_mode = pane.view_mode.clone();
            tab.scroll_offset = pane.scroll_offset;
            tab.selected = pane.selected.clone();
            tab.sort_key = pane.sort_key.clone();
            tab.sort_descending = pane.sort_descending;
        }
        pane.sync_active_tab();
        pane
    }

    pub fn active_tab_state(&self) -> &TabState {
        &self.tabs[self.active_tab.min(self.tabs.len().saturating_sub(1))]
    }

    fn active_tab_state_mut(&mut self) -> &mut TabState {
        let index = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[index]
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    /// 页签栏的标题与活动标记。活动页签取实时位置：它才是用户眼前那一个。
    pub fn tab_entries(&self) -> Vec<(usize, String, bool)> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let location = if index == self.active_tab {
                    self.location.as_str()
                } else {
                    tab.location.as_str()
                };
                (index, tab_title(location), index == self.active_tab)
            })
            .collect()
    }

    pub fn can_go_back(&self) -> bool {
        self.active_tab_state().can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.active_tab_state().can_go_forward()
    }

    fn record_history(&mut self, uri: &str) {
        self.active_tab_state_mut().push_history(uri);
    }

    /// 切到某个页签：先把当前页签的实时状态存回快照，再按目标页签的位置/视图/选中/滚动重新载入。
    pub fn switch_tab(&mut self, index: usize, cx: &mut Context<RootView>) -> bool {
        if index >= self.tabs.len() || index == self.active_tab {
            return false;
        }
        self.sync_active_tab();
        self.active_tab = index;
        self.apply_active_tab(cx);
        true
    }

    /// 新页签沿用当前页签的位置/视图/排序，但**不继承**历史与选中：那是上一个页签的事。
    pub fn new_tab(&mut self, cx: &mut Context<RootView>) -> bool {
        self.sync_active_tab();
        let current = self.tabs[self.active_tab].clone();
        self.tabs.push(TabState {
            location: current.location,
            view_mode: current.view_mode,
            sort_key: current.sort_key,
            sort_descending: current.sort_descending,
            ..TabState::default()
        });
        self.active_tab = self.tabs.len() - 1;
        self.apply_active_tab(cx);
        true
    }

    /// 在**新页签**里打开一个位置（左栏点击的默认行为）。
    ///
    /// 复用 new_tab + navigate 而不自己拼 TabState：新页签要继承视图/排序、要写历史、
    /// 要经过 begin_load 的清理 —— 这些语义只应该有一份实现。
    pub fn new_tab_at(&mut self, target: &str, cx: &mut Context<RootView>) -> Result<String, String> {
        self.sync_active_tab();
        self.new_tab(cx);
        self.navigate(target, cx)
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<RootView>) -> bool {
        // 最后一个页签不关：窗格恒有内容，没有页签的窗格只会在布局里留下一个空洞。
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.sync_active_tab();
        self.tabs.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
        } else if index == self.active_tab {
            self.active_tab = self.active_tab.min(self.tabs.len() - 1);
            self.apply_active_tab(cx);
        }
        self.dirty = true;
        cx.notify();
        true
    }

    pub fn next_tab(&mut self, cx: &mut Context<RootView>) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        let next = (self.active_tab + 1) % self.tabs.len();
        self.switch_tab(next, cx)
    }

    fn apply_active_tab(&mut self, cx: &mut Context<RootView>) {
        let tab = self.active_tab_state().clone();
        match parse_location(&tab.location) {
            Ok(location) => {
                self.begin_load(&location);
                self.view_mode = tab.view_mode();
                let spec = tab.sort_spec();
                self.model.set_sort(spec.key, spec.descending);
                // begin_load 清空了恢复队列，目标页签的选中/滚动要在它之后补回去。
                self.restore_selection = tab.selected.clone();
                self.restore_scroll = if tab.scroll_offset > 0.0 {
                    Some(tab.scroll_offset as f32)
                } else {
                    None
                };
            }
            Err(message) => {
                self.location = tab.location.clone();
                self.path = None;
                self.error = Some(message);
                self.model.reset();
                self.loader = None;
            }
        }
        self.dirty = true;
        cx.notify();
    }

    pub fn go_back(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(target) = self.active_tab_state().back_target().map(str::to_string) else {
            return false;
        };
        let Ok(location) = parse_location(&target) else {
            return false;
        };
        self.begin_load(&location);
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.history_index -= 1;
        }
        self.dirty = true;
        cx.notify();
        true
    }

    pub fn go_forward(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(target) = self.active_tab_state().forward_target().map(str::to_string) else {
            return false;
        };
        let Ok(location) = parse_location(&target) else {
            return false;
        };
        self.begin_load(&location);
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.history_index += 1;
        }
        self.dirty = true;
        cx.notify();
        true
    }

    fn list_height(&self) -> f32 {
        self.list_bounds
            .get()
            .map(|bounds| f32::from(bounds.size.height))
            .unwrap_or(0.0)
    }

    fn visible_rows(&self) -> usize {
        let rows = (self.list_height() / theme::ROW_HEIGHT).floor() as usize;
        rows.max(1)
    }

    fn icon_rows(&self) -> usize {
        let count = self.model.row_count();
        if count == 0 {
            return 0;
        }
        count.div_ceil(self.icon_cols.max(1))
    }

    // ---- 导航 ----

    /// 探针/键盘共用的导航入口。
    pub fn navigate(&mut self, target: &str, cx: &mut Context<RootView>) -> Result<String, String> {
        let parsed = parse_location(target)?;
        let uri = parsed.to_uri();
        if uri == self.location && self.error.is_none() {
            // 同一位置不重新枚举：与旧线 `applyLocation` 的提前返回一致。
            return Ok(uri);
        }
        self.record_history(&uri);
        self.begin_load(&parsed);
        cx.notify();
        Ok(uri)
    }

    pub fn can_go_up(&self) -> bool {
        self.path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(false)
    }

    pub fn go_up(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        let Some(parent) = path.parent() else {
            return false;
        };
        let parent = parent.to_path_buf();
        if parent.as_os_str().is_empty() {
            return false;
        }
        let location = Location::Fs(parent);
        let uri = location.to_uri();
        self.record_history(&uri);
        self.begin_load(&location);
        cx.notify();
        true
    }

    pub fn open_row(&mut self, row: usize, cx: &mut Context<RootView>) -> bool {
        let Some(entry) = self.model.entry_at(row) else {
            return false;
        };
        if !entry.is_dir() {
            return false;
        }
        let location = Location::Fs(PathBuf::from(entry.path.as_ref()));
        let uri = location.to_uri();
        self.record_history(&uri);
        self.begin_load(&location);
        cx.notify();
        true
    }

    pub fn enter_current(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some((path, is_dir)) = self.model.enter_target() else {
            return false;
        };
        if !is_dir {
            return false;
        }
        let location = Location::Fs(PathBuf::from(path));
        let uri = location.to_uri();
        self.record_history(&uri);
        self.begin_load(&location);
        cx.notify();
        true
    }

    // ---- 视图 / 排序 / 过滤 ----

    pub fn set_view_mode(&mut self, mode: &str, cx: &mut Context<RootView>) -> Result<(), String> {
        let mode = match mode {
            "details" => "details",
            "icons" => "icons",
            other => return Err(format!("unknown viewMode: {other}")),
        };
        if self.view_mode == mode {
            return Ok(());
        }
        // 切换视图时把"当前行"保留在可视区顶部：像素偏移在两个视图之间没有可比性。
        let top_row = self.model.current_row().unwrap_or_else(|| {
            if self.view_mode == "icons" {
                ((self.scroll_offset() / theme::ICON_CELL_HEIGHT).floor() as usize)
                    * self.icon_cols.max(1)
            } else {
                (self.scroll_offset() / theme::ROW_HEIGHT).floor() as usize
            }
        });
        self.view_mode = mode;
        // 直接算像素偏移而不是用 deferred 的 scroll_to_item：切视图与随后的滚轮
        // 命令可能落在同一帧里，deferred 会晚一帧生效，把滚轮的结果又顶回顶部。
        let offset = if self.view_mode == "icons" {
            ((top_row / self.icon_cols.max(1)) as f32) * theme::ICON_CELL_HEIGHT
        } else {
            top_row as f32 * theme::ROW_HEIGHT
        };
        self.set_scroll_offset(offset);
        self.dirty = true;
        cx.notify();
        Ok(())
    }

    pub fn header_sort(&mut self, key: SortKey, cx: &mut Context<RootView>) {
        let current = self.model.sort_spec();
        let descending = if current.key == key {
            !current.descending
        } else {
            key.default_descending()
        };
        self.model.set_sort(key, descending);
        self.dirty = true;
        cx.notify();
    }

    pub fn set_sort(&mut self, key: &str, descending: Option<bool>, cx: &mut Context<RootView>) -> Result<SortSpec, String> {
        let Some(key) = SortKey::parse(key) else {
            return Err(format!("unknown sort key: {key}"));
        };
        let current = self.model.sort_spec();
        let descending = descending.unwrap_or(if current.key == key {
            current.descending
        } else {
            key.default_descending()
        });
        self.model.set_sort(key, descending);
        self.set_scroll_offset(0.0);
        self.dirty = true;
        cx.notify();
        Ok(self.model.sort_spec())
    }

    pub fn set_filter(&mut self, text: &str, cx: &mut Context<RootView>) {
        self.filter_text = text.to_string();
        self.model.set_filter(text);
        self.set_scroll_offset(0.0);
        cx.notify();
    }

    // ---- 选中 ----

    pub fn select_row(&mut self, row: usize, cx: &mut Context<RootView>) -> Result<(), String> {
        if row >= self.model.row_count() {
            return Err(format!(
                "index out of range: {row} (modelCount={})",
                self.model.row_count()
            ));
        }
        self.model.select_only(row);
        self.scroll_to_model_row(row);
        self.dirty = true;
        cx.notify();
        Ok(())
    }

    pub fn select_by_ext(&mut self, ext: &str, cx: &mut Context<RootView>) -> usize {
        let count = self.model.select_by_ext(ext);
        if let Some(row) = self.model.current_row() {
            self.scroll_to_model_row(row);
        }
        self.dirty = true;
        cx.notify();
        count
    }

    pub fn clear_selection(&mut self, cx: &mut Context<RootView>) {
        self.model.clear_selection();
        self.dirty = true;
        cx.notify();
    }

    pub(crate) fn toggle_row(&mut self, row: usize, cx: &mut Context<RootView>) {
        self.model.toggle_row(row);
        self.dirty = true;
        cx.notify();
    }

    pub(crate) fn select_range(&mut self, row: usize, additive: bool, cx: &mut Context<RootView>) {
        self.model.select_range_to(row, additive);
        self.dirty = true;
        cx.notify();
    }

    pub(crate) fn select_only(&mut self, row: usize, cx: &mut Context<RootView>) {
        self.model.select_only(row);
        self.dirty = true;
        cx.notify();
    }

    // ---- 滚动 ----

    /// 滚轮：`angle` 是 Windows 的 wheel delta（一格 120，向上为正）。
    pub fn scroll_by_angle(&mut self, angle: i32, cx: &mut Context<RootView>) -> f32 {
        const ROWS_PER_NOTCH: f32 = 3.0;
        let delta_rows = -(angle as f32 / 120.0) * ROWS_PER_NOTCH;
        let delta = delta_rows * theme::ROW_HEIGHT;
        let current = self.scroll_offset();
        let target = (current + delta).max(0.0);
        self.set_scroll_offset(target);
        self.dirty = true;
        cx.notify();
        self.scroll_offset()
    }

    pub fn scroll_to_row(&mut self, row: usize, cx: &mut Context<RootView>) {
        self.scroll_to_model_row_top(row);
        self.dirty = true;
        cx.notify();
    }

    fn set_scroll_offset(&mut self, offset: f32) {
        let mut state = self.scroll.0.borrow_mut();
        // 取消还没落到下一帧的 scroll_to_item：否则它会在滚轮之后才生效，把结果顶回去。
        state.deferred_scroll_to_item = None;
        state
            .base_handle
            .set_offset(point(px(0.0), px(-offset)));
    }

    // ---- 几何 ----

    fn local_point(&self, window_point: Point<Pixels>) -> Option<Point<f32>> {
        let bounds = self.list_bounds.get()?;
        Some(Point {
            x: f32::from(window_point.x - bounds.origin.x),
            y: f32::from(window_point.y - bounds.origin.y),
        })
    }

    /// 命中测试：返回模型行号；`None` 表示空白（框选起手区）。
    fn hit_test(&self, local: Point<f32>) -> Option<usize> {
        let scroll = self.scroll_offset();
        let count = self.model.row_count();
        if count == 0 {
            return None;
        }
        if self.view_mode == "icons" {
            if local.y < 0.0 || local.x < 0.0 {
                return None;
            }
            let row = ((local.y + scroll) / theme::ICON_CELL_HEIGHT).floor();
            let col = (local.x / self.icon_cell_width.max(1.0)).floor();
            if row < 0.0 || col < 0.0 {
                return None;
            }
            let index = row as usize * self.icon_cols.max(1) + col as usize;
            if index < count {
                Some(index)
            } else {
                None
            }
        } else {
            let content_y = local.y + scroll;
            if content_y < 0.0 {
                return None;
            }
            let row = (content_y / theme::ROW_HEIGHT).floor() as usize;
            if row < count {
                Some(row)
            } else {
                None
            }
        }
    }

    fn band_row_range(&self, rect: (f32, f32, f32, f32)) -> (usize, usize) {
        let count = self.model.row_count();
        if count == 0 {
            return (0, 0);
        }
        let scroll = self.scroll_offset();
        let (top, height) = if self.view_mode == "icons" {
            (rect.1 + scroll, rect.3)
        } else {
            (rect.1 + scroll, rect.3)
        };
        let row_height = if self.view_mode == "icons" {
            theme::ICON_CELL_HEIGHT
        } else {
            theme::ROW_HEIGHT
        };
        let first = (top / row_height).floor().max(0.0) as usize;
        let last_raw: isize = if height <= 0.0 {
            first as isize
        } else {
            ((top + height) / row_height).ceil() as isize - 1
        };
        let first = first.min(count - 1);
        let last = (last_raw.max(first as isize) as usize).min(count - 1);
        (first, last)
    }

    /// 图标视图的框选把矩形覆盖的格子逐个落成下标；详情视图按行区间（宽度无关）。
    fn band_cells(&self, rect: (f32, f32, f32, f32)) -> Vec<u32> {
        let count = self.model.row_count();
        if count == 0 {
            return Vec::new();
        }
        if self.view_mode != "icons" {
            return Vec::new();
        }
        let scroll = self.scroll_offset();
        let cols = self.icon_cols.max(1);
        let row_height = theme::ICON_CELL_HEIGHT;
        let cell_width = self.icon_cell_width.max(1.0);
        let width = self
            .list_bounds
            .get()
            .map(|bounds| f32::from(bounds.size.width))
            .unwrap_or(0.0);
        // 纯垂直拖动（width == 0）在网格里按"整行宽"处理：这正是 Qt 版踩过的坑。
        let (x0, x1) = if rect.2 <= 0.0 {
            (0.0, width.max(cell_width))
        } else {
            (rect.0, rect.0 + rect.2)
        };
        let row0 = ((rect.1 + scroll) / row_height).floor().max(0.0) as usize;
        let row1 = (((rect.1 + rect.3 + scroll) / row_height).ceil() as isize - 1).max(0) as usize;
        let col0 = (x0 / cell_width).floor().max(0.0) as usize;
        let col1 = (x1 / cell_width).ceil() as usize;
        let mut cells = Vec::new();
        for row in row0..=row1.min(self.icon_rows().saturating_sub(1)) {
            for col in col0..=col1.min(cols - 1) {
                let index = row * cols + col;
                if index < count {
                    cells.push(index as u32);
                }
            }
        }
        cells
    }

    fn apply_band(&mut self, rect: (f32, f32, f32, f32), prev: Option<(usize, usize)>, base: &HashSet<u32>) {
        // 空白区起手往下拖时，矩形可能整个落在最后一行之下；按行号钳制会把
        // "什么都没框到"变成"选中最后一行"。先判断与内容有无交集。
        if self.view_mode != "icons" {
            let count = self.model.row_count();
            let content_top = rect.1 + self.scroll_offset();
            let content_height = count as f32 * theme::ROW_HEIGHT;
            let no_overlap = count == 0
                || rect.3 <= 0.0
                || content_top >= content_height
                || content_top + rect.3 <= 0.0;
            if no_overlap {
                self.model.set_selection_base(base);
                return;
            }
        }

        if self.view_mode == "icons" {
            let mut indices = self.band_cells(rect);
            let mut model_indices = Vec::with_capacity(indices.len());
            for index in indices.drain(..) {
                if let Some(model_index) = self.model.entry_index_at(index as usize) {
                    model_indices.push(model_index);
                }
            }
            self.model.select_band_indices(&model_indices, base);
        } else {
            let (first, last) = self.band_row_range(rect);
            self.model.apply_band_range(first, last, base, prev);
        }
    }

    // ---- 鼠标 / 键盘事件 ----

    fn list_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<RootView>) {
        window.focus(&self.list_focus, cx);
        // 新手势开始：上一次拖出留下的"吞一次 click"标记到这里就过期。
        // 不这样做的话，拖出被取消、OLE 又没把 mouse-up 还给 GPUI 时，
        // 这个标记会一直挂着，把用户下一次正常点击吞掉。
        self.suppress_click_row = None;
        if event.button != MouseButton::Left {
            return;
        }
        let Some(local) = self.local_point(event.position) else {
            return;
        };
        // 落在行/格子上：交给行自己的 on_click，不在这里启动框选；
        // 但要把按下点记下来，位移超过阈值就是拖出（见 list_mouse_move）。
        if let Some(row) = self.hit_test(local) {
            self.drag_press = Some(RowPress {
                row,
                start: event.position,
                started: false,
            });
            return;
        }
        self.band = Some(BandDrag {
            start: point(px(local.x), px(local.y)),
            current: point(px(local.x), px(local.y)),
            base: self.model.selection_snapshot(),
            prev: None,
            additive: event.modifiers.control,
            moved: false,
        });
        cx.notify();
    }

    fn list_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<RootView>) {
        if self.dragging {
            return;
        }

        // 外部文件拖入：GPUI 把 FileDropEvent::Entered/Pending 翻译成 MouseMove 才派发，
        // 真正的 FileDropEvent 不会到达这里，所以"悬停高亮"只能沿着这条线索识别：
        // 有平台拖拽在途（has_active_drag）+ 左键按着，且不是我们自己发起的拖出。
        if cx.has_active_drag() && event.pressed_button == Some(MouseButton::Left) {
            let row = self
                .local_point(event.position)
                .and_then(|local| self.hit_test(local));
            let effect = self.drop_effect_hint();
            let changed = match self.drop_hover {
                Some(hover) => hover.row != row || hover.effect != effect,
                None => true,
            };
            self.drop_hover = Some(DropHover { row, effect });
            if changed {
                cx.notify();
            }
            return;
        }
        if self.drop_hover.take().is_some() {
            cx.notify();
        }

        // 行上按下 + 位移过阈值 = 拖出。
        if let Some(press) = self.drag_press.as_mut() {
            if event.pressed_button == Some(MouseButton::Left) && !press.started {
                let dx = f32::from(event.position.x - press.start.x);
                let dy = f32::from(event.position.y - press.start.y);
                if dx * dx + dy * dy >= drag_drop::DRAG_THRESHOLD_PX * drag_drop::DRAG_THRESHOLD_PX
                {
                    press.started = true;
                    let row = press.row;
                    self.pending_drag_row = Some(row);
                    // 先立起"拖拽中"：DoDragDrop 的模态循环会把鼠标消息重入回 GPUI，
                    // 不清这个闸门就会在拖动过程中又启动一次。
                    self.dragging = true;
                    self.suppress_click_row = Some(row);
                    self.spawn_drag_out(cx);
                    return;
                }
            }
        }

        if self.band.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // 在容器外松手时收不到 mouse_up；这里兜底结束拖框。
            self.finish_band(false, cx);
            return;
        }
        let Some(local) = self.local_point(event.position) else {
            return;
        };
        let (rect, base, prev) = {
            let Some(band) = self.band.as_mut() else {
                return;
            };
            band.current = point(px(local.x), px(local.y));
            band.moved = true;
            (band_rect(band), band.base.clone(), band.prev)
        };
        self.apply_band(rect, prev, &base);
        let (first, last) = self.band_row_range(rect);
        if let Some(band) = self.band.as_mut() {
            band.prev = Some((first, last));
        }
        cx.notify();
    }

    /// 悬停时能确定的效果：Ctrl 强制复制、Shift 强制移动；都不按则留空，
    /// 等 drop 时按源/目标盘符判断（此时还没拿到外部路径，不能瞎猜）。
    fn drop_effect_hint(&self) -> Option<DropEffect> {
        let modifiers = drag_drop::current_modifiers();
        if modifiers.control {
            Some(DropEffect::Copy)
        } else if modifiers.shift {
            Some(DropEffect::Move)
        } else {
            None
        }
    }

    fn list_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<RootView>) {
        // 没触发拖出就是一次普通点击，行自己的 on_click 会处理；
        // 这里只清掉"待拖出"状态（触发过的由 finish_drag_out 清）。
        if !self.dragging {
            self.drag_press = None;
        }
        if self.band.is_none() {
            return;
        }
        if let Some(local) = self.local_point(event.position) {
            if let Some(band) = self.band.as_mut() {
                band.current = point(px(local.x), px(local.y));
            }
        }
        let moved = self.band.as_ref().map(|band| band.moved).unwrap_or(false);
        if moved {
            let (rect, base, prev) = {
                let Some(band) = self.band.as_ref() else {
                    return;
                };
                (band_rect(band), band.base.clone(), band.prev)
            };
            self.apply_band(rect, prev, &base);
        }
        // 没拖动 = 在空白处单击：清空选中（Ctrl 按下时保留）。
        self.finish_band(!moved, cx);
    }

    fn finish_band(&mut self, blank_click: bool, cx: &mut Context<RootView>) {
        let additive = self.band.as_ref().map(|band| band.additive).unwrap_or(false);
        self.band = None;
        if blank_click && !additive {
            self.model.clear_selection();
            self.dirty = true;
        }
        cx.notify();
    }

    // ---- 拖出 / 拖入（M2b2） ----

    /// 排队开始系统拖拽：等这一轮事件派发与 App 借用结束再进 DoDragDrop 的模态循环。
    /// 与右键菜单同一条规矩——借用期间到达的 GPUI 窗口消息会被 try_borrow_mut 丢掉。
    fn spawn_drag_out(&mut self, cx: &mut Context<RootView>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let paths = this
                .update(cx, |root, _cx| root.active_panel_mut().take_drag_paths())
                .ok()
                .flatten();
            let Some(paths) = paths else {
                let _ = this.update(cx, |root, cx| {
                    root.active_panel_mut()
                        .finish_drag_out(Err("没有可拖出的条目".to_string()), cx)
                });
                return;
            };
            let outcome = drag_drop::start_file_drag(&paths);
            let _ = this.update(cx, |root, cx| root.active_panel_mut().finish_drag_out(outcome, cx));
        })
        .detach();
    }

    /// 真正要拖的路径：按在未选中的行上时先选它（Explorer 行为），再取整个选中集。
    fn take_drag_paths(&mut self) -> Option<Vec<String>> {
        let row = self.pending_drag_row.take()?;
        if !self.model.is_selected_row(row) {
            self.model.select_only(row);
            self.dirty = true;
        }
        self.drag_item_count = self.model.selected_count();
        let paths = self.model.selected_paths(usize::MAX);
        if paths.is_empty() {
            None
        } else {
            Some(paths)
        }
    }

    fn finish_drag_out(
        &mut self,
        outcome: Result<DragOutcome, String>,
        cx: &mut Context<RootView>,
    ) {
        self.dragging = false;
        self.drag_press = None;
        self.pending_drag_row = None;
        match outcome {
            // Move 由目标的 Shell 处理器完成（Explorer 自己移动文件）；这里只刷新，
            // 绝不再执行一次移动/删除 —— 那会把已经搬走的源再删一遍。
            Ok(outcome) if outcome.effect == Some(DropEffect::Move) => {
                self.status_message = Some(format!(
                    "已移动 {} 项（由 Explorer 完成）",
                    self.drag_item_count
                ));
                self.refresh_from_shell(cx);
            }
            Ok(outcome) if outcome.cancelled => {}
            Ok(_) => {}
            Err(err) => self.status_message = Some(format!("拖出失败：{err}")),
        }
        cx.notify();
    }

    /// 外部文件落在列表上（GPUI 的 on_drop 入口）。
    ///
    /// M2b2b1 起**不再在 UI 线程同步落盘**：交给 bosun_win 的 IFileOperation 队列
    /// （专用 STA 线程），大文件复制不会冻界面，还能取消。进度与结果由
    /// `poll_file_ops` 回到浮层/状态栏；同步的 `drag_drop::apply_drop` 只留给探针做兜底。
    pub(crate) fn external_drop(&mut self, paths: &ExternalPaths, cx: &mut Context<RootView>) {
        self.drop_hover = None;
        self.drag_press = None;
        let Some(target) = self.path_text() else {
            self.status_message = Some("拖入失败：当前面板不是文件系统目录".to_string());
            cx.notify();
            return;
        };
        let sources: Vec<String> = paths
            .paths()
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let modifiers = drag_drop::current_modifiers();
        let effect = drag_drop::resolve_effect(&sources, &target, modifiers);
        let count = sources.len();
        let verb = match effect {
            DropEffect::Copy => "复制",
            DropEffect::Move => "移动",
        };
        let op = match effect {
            DropEffect::Copy => file_ops::Op::copy(sources, target),
            DropEffect::Move => file_ops::Op::move_to(sources, target),
        };
        self.status_message = Some(match file_ops::submit(op) {
            Ok(_) => format!("{verb} {count} 项已加入队列"),
            Err(err) => format!("拖入失败：{err}"),
        });
        cx.notify();
    }

    /// 轮询 IFileOperation 队列：更新浮层进度，并在结果落地时写一句状态栏。
    /// 返回"队列还忙不忙"，主循环据此把刷新间隔从 200ms 提到 15ms。
    pub fn poll_file_ops(&mut self, cx: &mut Context<RootView>) -> bool {
        let snapshot = file_ops::snapshot();
        if snapshot.version != self.io_version {
            self.io_version = snapshot.version;
            self.io_progress = snapshot.running.clone();
            if let Some(result) = snapshot.recent.last() {
                if result.op_id > self.io_seen_result {
                    self.io_seen_result = result.op_id;
                    // 撤销的播报优先：用户刚按了 Ctrl+Z，看到的却是"已删除 3 项"，
                    // 只会以为撤销没生效。等队列真闲下来再播报，多目标撤销才不会半句话。
                    let undo_note = if snapshot.idle() {
                        self.pending_undo.take()
                    } else {
                        None
                    };
                    self.status_message = Some(match undo_note {
                        Some(description) if result.ok => {
                            bosun_core::undo::undo_status(&description)
                        }
                        Some(description) => format!(
                            "撤销失败：{description}（{}）",
                            result
                                .error
                                .clone()
                                .unwrap_or_else(|| format!("{} 项未完成", result.failed))
                        ),
                        None => file_op_status(result),
                    });
                    // 只有真的动了当前目录才重新枚举：10 万项目录的枚举不该被无关操作触发。
                    if self.target_is_current(&result.folder)
                        && (result.completed > 0 || result.cancelled)
                    {
                        self.refresh_from_shell(cx);
                    }
                }
            }
            cx.notify();
        }
        !snapshot.idle()
    }

    /// 队列里还有活（含排队未开始的），主循环用它决定轮询频率。
    pub fn file_ops_busy(&self) -> bool {
        file_ops::is_busy()
    }

    pub(crate) fn path_text(&self) -> Option<String> {
        self.path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
    }

    /// 探针用：直接设置悬停高亮（截图验收不注入真实拖拽，只能这样进入高亮态）。
    pub(crate) fn set_drop_hover(
        &mut self,
        row: Option<usize>,
        effect: Option<&str>,
        cx: &mut Context<RootView>,
    ) -> Result<(), String> {
        if let Some(row) = row {
            if row >= self.model.row_count() {
                return Err(format!(
                    "row out of range: {row} (modelCount={})",
                    self.model.row_count()
                ));
            }
        }
        let effect = match effect {
            Some(text) => Some(DropEffect::parse(text)?),
            None => None,
        };
        self.drop_hover = Some(DropHover { row, effect });
        cx.notify();
        Ok(())
    }

    pub(crate) fn clear_drop_hover(&mut self, cx: &mut Context<RootView>) {
        if self.drop_hover.take().is_some() {
            cx.notify();
        }
    }

    /// 探针 dragSourceProbe 的路径来源：与拖出用的是同一份"选中集 → 路径"换算。
    pub(crate) fn source_paths(&self, rows: &[usize]) -> Result<Vec<String>, String> {
        let mut paths = Vec::with_capacity(rows.len());
        for row in rows {
            let entry = self
                .model
                .entry_at(*row)
                .ok_or_else(|| format!("index out of range: {row}"))?;
            paths.push(entry.path.to_string());
        }
        if paths.is_empty() {
            return Err("dragSourceProbe 需要至少一行 selected".to_string());
        }
        Ok(paths)
    }

    /// 刷新后当前目录是否就是 target（探针落到当前目录时列表要更新）。
    pub(crate) fn target_is_current(&self, target: &str) -> bool {
        fn normalize(value: &str) -> String {
            value
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        }
        self.path_text()
            .map(|current| normalize(&current) == normalize(target))
            .unwrap_or(false)
    }

    // ---- 右键菜单（原生 IContextMenu，ADR 0003） ----

    /// 组装菜单目标。探针与鼠标共用：selection 取当前选中集，background 取当前目录。
    pub fn menu_request(&self, target: &str, shift: bool) -> Result<MenuRequest, String> {
        match target {
            "selection" => {
                let paths = self.model.selected_paths(usize::MAX);
                if paths.is_empty() {
                    return Err("contextMenu: 没有选中的项目（先用 select 选中一行）".to_string());
                }
                Ok(MenuRequest {
                    target: MenuTarget::Selection(paths),
                    shift,
                })
            }
            "background" => {
                let Some(path) = self.path.as_ref() else {
                    return Err("contextMenu: 当前面板不是文件系统目录".to_string());
                };
                Ok(MenuRequest {
                    target: MenuTarget::Background(path.to_string_lossy().into_owned()),
                    shift,
                })
            }
            other => Err(format!(
                "contextMenu: target must be selection|background, got {other}"
            )),
        }
    }

    /// 右键按下：只定选中集（与 Explorer 一致），菜单等松开再弹。
    fn list_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<RootView>,
    ) {
        window.focus(&self.list_focus, cx);
        let Some(local) = self.local_point(event.position) else {
            return;
        };
        match self.hit_test(local) {
            Some(row) => {
                // 落在已选中的行上时保留多选：菜单要作用于整个选中集。
                if !self.model.is_selected_row(row) {
                    self.model.select_only(row);
                    self.dirty = true;
                }
            }
            None => {
                self.model.clear_selection();
                self.dirty = true;
            }
        }
        cx.notify();
    }

    /// 右键松开：弹原生菜单。
    ///
    /// 用 mouse_up 而不是 mouse_down：菜单的模态循环会先吃掉紧随的按键松开事件，
    /// 那一下会被当成"在菜单第一项上松开"从而误执行默认项（Qt 线踩过这个坑）。
    fn list_right_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<RootView>) {
        let target = if self.model.selected_count() > 0 {
            "selection"
        } else {
            "background"
        };
        let request = match self.menu_request(target, event.modifiers.shift) {
            Ok(request) => request,
            Err(err) => {
                eprintln!("[bosun] {err}");
                return;
            }
        };
        let at = bosun_win::context_menu::cursor_screen_position();
        self.request_menu(request, at, cx);
    }

    /// 排队弹菜单，并在"App 没被借用"的时刻真正调用 TrackPopupMenuEx。
    fn request_menu(
        &mut self,
        request: MenuRequest,
        at: Option<(i32, i32)>,
        cx: &mut Context<RootView>,
    ) {
        self.pending_menu = Some(PendingMenu { request, at });
        // 等一帧再弹：让 mouse_up 的派发彻底结束。Task 由 GPUI 在前台执行器上跑，
        // 那时 AppCell 的借用已经释放，模态循环里给自己的窗口发消息才不会被丢掉。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let Some(pending) = this
                .update(cx, |root, _| root.active_panel_mut().pending_menu.take())
                .ok()
                .flatten()
            else {
                return;
            };
            let outcome = match &pending.request.target {
                MenuTarget::Selection(paths) => bosun_win::context_menu::show_selection(
                    paths,
                    pending.request.shift,
                    pending.at,
                ),
                MenuTarget::Background(dir) => bosun_win::context_menu::show_background(
                    dir,
                    pending.request.shift,
                    pending.at,
                ),
            };
            match outcome {
                // 只有真的执行了命令才重新枚举：取消菜单时文件系统没动，
                // 十万项目录不该为一次"点开又关掉"付 270ms 的枚举。
                Ok(Some(_)) => {
                    let _ = this.update(cx, |root, cx| root.active_panel_mut().refresh_from_shell(cx));
                }
                Ok(None) => {}
                Err(err) => eprintln!("[bosun] context menu failed: {err}"),
            }
        })
        .detach();
    }

    /// 重新枚举当前目录。
    ///
    /// 为什么整个重来而不是增量：Shell 的菜单命令（新建/重命名/删除/解压）不会通知我们，
    /// 没有 ReadDirectoryChangesW，而菜单关闭后这一帧本来就要重绘。选中集按路径恢复，
    /// 被改名的条目自然落空，不会留下错位的选中。
    pub fn refresh_from_shell(&mut self, cx: &mut Context<RootView>) {
        let Ok(location) = parse_location(&self.location) else {
            return;
        };
        let selected = self.model.selected_paths(SESSION_SELECTION_LIMIT);
        let scroll = self.scroll_offset();
        let filter = self.filter_text.clone();
        self.begin_load(&location);
        // begin_load 会清空过滤并重置模型；批次到达时 append 只认模型自己的 filter。
        self.filter_text = filter.clone();
        self.model.set_filter(&filter);
        self.restore_selection = selected;
        self.restore_scroll = (scroll > 0.0).then_some(scroll);
        cx.notify();
    }

    /// 探针 `band`：走与鼠标完全相同的 `apply_band` 路径，只是矩形由参数生成。
    pub fn probe_band(&mut self, region: &str, cx: &mut Context<RootView>) -> Result<(usize, usize, (f32, f32, f32, f32)), String> {
        if region != "top" && region != "bottom" {
            return Err("region must be top|bottom".to_string());
        }
        let height = self.list_height().max(theme::ROW_HEIGHT * 8.0);
        let span = (height * 0.55).min(theme::ROW_HEIGHT * 12.0).max(theme::ROW_HEIGHT);
        let y = if region == "top" { 0.0 } else { (height - span).max(0.0) };
        // 宽度刻意给 0：验收要求"纯垂直拖动也能选中整行"，这就是那个场景。
        let rect = (0.0, y, 0.0, span);
        let base = self.model.selection_snapshot();
        self.apply_band(rect, None, &base);
        let (first, last) = self.band_row_range(rect);
        self.dirty = true;
        cx.notify();
        Ok((first, last, rect))
    }

    fn filter_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<RootView>) {
        let mut handled = true;
        match event.keystroke.key.as_str() {
            "backspace" => {
                self.filter_text.pop();
                self.apply_filter_now(cx);
            }
            "escape" => {
                self.filter_text.clear();
                self.apply_filter_now(cx);
                window.focus(&self.list_focus, cx);
            }
            "enter" => {
                window.focus(&self.list_focus, cx);
            }
            _ => {
                let modifiers = event.keystroke.modifiers;
                match event.keystroke.key_char.as_ref() {
                    Some(text) if !modifiers.control && !modifiers.alt && text != "\u{7f}" => {
                        self.filter_text.push_str(text);
                        self.apply_filter_now(cx);
                    }
                    _ => handled = false,
                }
            }
        }
        if handled {
            cx.stop_propagation();
        }
    }

    fn apply_filter_now(&mut self, cx: &mut Context<RootView>) {
        let text = self.filter_text.clone();
        self.model.set_filter(&text);
        self.set_scroll_offset(0.0);
        cx.notify();
    }

    /// 列表上的键盘。返回是否消费了按键。
    pub fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<RootView>) -> bool {
        let key = event.keystroke.key.to_ascii_lowercase();
        let modifiers = event.keystroke.modifiers;
        // key_char 是"用户实际打出来的字符"（已考虑 Shift 与键盘布局）。探针没有它，
        // 所以浮层输入同时接受键名兜底（见 rename_key）。
        let text = event.keystroke.key_char.clone();
        let handled = self.handle_key_text(&key, modifiers, text.as_deref(), cx);
        if handled {
            cx.stop_propagation();
        }
        handled
    }

    /// 探针 `key` 与真实按键共用的实现。`key` 可以是 GPUI 键名（"enter"）或
    /// Qt 风格的 "Key_Return"。
    pub fn handle_key(
        &mut self,
        raw_key: &str,
        modifiers: Modifiers,
        cx: &mut Context<RootView>,
    ) -> bool {
        self.handle_key_text(raw_key, modifiers, None, cx)
    }

    /// text = 真实按键的 key_char（探针路径为 None）。
    pub fn handle_key_text(
        &mut self,
        raw_key: &str,
        modifiers: Modifiers,
        text: Option<&str>,
        cx: &mut Context<RootView>,
    ) -> bool {
        let key = normalize_key(raw_key);
        // 浮层优先：浮层开着的时候字母属于输入框，漏到列表就变成"首字母跳转"了。
        if self.confirm_delete.is_some() {
            return self.confirm_key(&key, cx);
        }
        if self.rename_box.is_some() {
            return self.rename_key(&key, modifiers, text, cx);
        }
        let extend = modifiers.shift;
        let count = self.model.row_count();
        match key.as_str() {
            "up" => self.model.move_current(-1, extend),
            "down" => self.model.move_current(1, extend),
            "home" => self.model.move_to(0, extend),
            "end" => self.model.move_to(count.saturating_sub(1), extend),
            "pageup" => {
                let step = self.visible_rows() as isize;
                self.model.move_current(-step, extend);
            }
            "pagedown" => {
                let step = self.visible_rows() as isize;
                self.model.move_current(step, extend);
            }
            // Alt+Enter 必须在 Enter 之前：否则会先被"打开"吃掉。
            "enter" if modifiers.alt => self.open_properties(cx),
            "enter" => return self.enter_current(cx),
            "backspace" => return self.go_up(cx),
            // Esc 只关浮层（浮层在上面已经拦掉了）。列表上没有浮层时**不清空选中**：
            // M2c 的约定是"Esc 是取消，不是取消选择"，清空选中是点空白的事。
            "escape" => self.dirty = true,
            "a" if modifiers.control => self.model.select_all(),
            "space" if modifiers.control => self.model.toggle_row(
                self.model.current_row().unwrap_or(0),
            ),
            // ---- M2c：日常快捷键 ----
            "delete" if modifiers.shift => self.ask_permanent_delete(cx),
            "delete" => self.trash_selection(cx),
            "f2" => self.open_rename_box(cx),
            "f5" => {
                // 不报条目数：begin_load 已经把模型清空了，此刻读出来一定是 0
                // （第一版就是这么写出"已刷新 · 0 项"的）。条目数在状态栏本来就有。
                self.refresh_from_shell(cx);
                self.status_message = Some("已刷新".to_string());
            }
            "z" if modifiers.control => self.undo_step(cx),
            "c" if modifiers.control => {
                self.copy_selection_to_clipboard(clipboard::ClipEffect::Copy, cx)
            }
            "x" if modifiers.control => {
                self.copy_selection_to_clipboard(clipboard::ClipEffect::Move, cx)
            }
            "v" if modifiers.control => {
                if let Err(err) = self.paste_here(cx) {
                    self.status_message = Some(err);
                    cx.notify();
                }
            }
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    // 带 Ctrl/Alt 的单字母是窗口级快捷键（Ctrl+T/W/B/J/P），
                    // 列表不能把它当成"首字母跳转"吃掉，否则 root 永远收不到。
                    (Some(ch), None)
                        if ch.is_alphabetic() && !modifiers.control && !modifiers.alt =>
                    {
                        self.model.jump_to_letter(ch);
                    }
                    _ => return false,
                }
            }
        }
        if let Some(row) = self.model.current_row() {
            self.scroll_to_model_row(row);
        }
        self.dirty = true;
        cx.notify();
        true
    }

    // ---- M2c：撤销栈 / 剪贴板 / 日常快捷键 ----

    /// 快捷键作用于谁：选中集优先，没有选中时退到光标所在行（Explorer 的 Delete 同理）。
    fn action_paths(&self) -> Vec<String> {
        let selected = self.model.selected_paths(usize::MAX);
        if !selected.is_empty() {
            return selected;
        }
        self.model
            .current_row()
            .and_then(|row| self.model.entry_at(row))
            .map(|entry| vec![entry.path.to_string()])
            .unwrap_or_default()
    }

    /// Delete（本期不确认）：进回收站，退路是 Ctrl+Z。
    fn trash_selection(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some("删除：没有选中项".to_string());
            cx.notify();
            return;
        }
        let count = paths.len();
        self.status_message = Some(match file_ops::submit(file_ops::Op::delete(paths, false)) {
            Ok(_) => format!("已删除 {count} 项到回收站 · Ctrl+Z 可还原"),
            Err(err) => format!("删除失败：{err}"),
        });
        cx.notify();
    }

    /// Shift+Delete：永久删除不可撤销，先弹确认（默认焦点在"取消"）。
    fn ask_permanent_delete(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some("永久删除：没有选中项".to_string());
            cx.notify();
            return;
        }
        self.status_message = None;
        self.confirm_delete = Some(ConfirmDelete {
            paths,
            cancel_focused: true,
        });
        self.dirty = true;
        cx.notify();
    }

    /// 确认浮层按键：Tab/方向键换焦点，回车执行当前焦点，Esc 取消。
    fn confirm_key(&mut self, key: &str, cx: &mut Context<RootView>) -> bool {
        match key {
            "escape" => self.cancel_confirm(cx),
            "tab" | "left" | "right" | "up" | "down" => {
                if let Some(confirm) = self.confirm_delete.as_mut() {
                    confirm.cancel_focused = !confirm.cancel_focused;
                }
                self.dirty = true;
                cx.notify();
            }
            "enter" => self.accept_confirm(cx),
            // 浮层吃掉其余按键：确认框开着的时候按 F2/Delete 不该穿透到列表。
            _ => {}
        }
        true
    }

    pub(crate) fn cancel_confirm(&mut self, cx: &mut Context<RootView>) {
        if self.confirm_delete.take().is_some() {
            self.status_message = Some("已取消永久删除".to_string());
            self.dirty = true;
            cx.notify();
        }
    }

    pub(crate) fn accept_confirm(&mut self, cx: &mut Context<RootView>) {
        let Some(confirm) = self.confirm_delete.take() else {
            return;
        };
        if confirm.cancel_focused {
            self.status_message = Some("已取消永久删除".to_string());
        } else {
            let count = confirm.paths.len();
            self.status_message =
                Some(
                    match file_ops::submit(file_ops::Op::delete(confirm.paths, true)) {
                        Ok(_) => format!("正在永久删除 {count} 项（不可撤销）"),
                        Err(err) => format!("永久删除失败：{err}"),
                    },
                );
        }
        self.dirty = true;
        cx.notify();
    }

    /// F2：打开重命名浮层，预填当前名字（光标在末尾）。
    fn open_rename_box(&mut self, cx: &mut Context<RootView>) {
        let Some(path) = self.action_paths().into_iter().next() else {
            self.status_message = Some("重命名：没有选中项".to_string());
            cx.notify();
            return;
        };
        let Some(name) = PathBuf::from(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            self.status_message = Some(format!("重命名：{path} 没有名字"));
            cx.notify();
            return;
        };
        self.status_message = None;
        self.rename_box = Some(RenameBox {
            text: name.clone(),
            original: name,
            path,
        });
        self.dirty = true;
        cx.notify();
    }

    /// 重命名浮层的按键。不做光标移动/选区/IME —— 见 RenameBox 的注释。
    fn rename_key(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        text: Option<&str>,
        cx: &mut Context<RootView>,
    ) -> bool {
        let Some(mut rename) = self.rename_box.take() else {
            return true;
        };
        match key {
            "escape" => {
                self.status_message = Some("已取消重命名".to_string());
            }
            "enter" => {
                let message = self.commit_rename(&rename);
                self.status_message = Some(message);
            }
            "backspace" => {
                rename.text.pop();
                self.rename_box = Some(rename);
            }
            _ => {
                if !modifiers.control && !modifiers.alt {
                    match text {
                        Some(chars) => rename.text.push_str(chars),
                        None => {
                            // 探针没有 key_char：单字符键名（"a"、"1"）就是字符本身。
                            // 中文/IME 走不了这条路，这是本期已知限制。
                            let mut chars = key.chars();
                            if let (Some(ch), None) = (chars.next(), chars.next()) {
                                rename.text.push(ch);
                            }
                        }
                    }
                }
                self.rename_box = Some(rename);
            }
        }
        self.dirty = true;
        cx.notify();
        true
    }

    /// 回车提交：先做本地校验，能被 Shell 直接拒绝的形状不要变成一条失败记录。
    fn commit_rename(&mut self, rename: &RenameBox) -> String {
        let name = rename.text.trim().to_string();
        if name.is_empty() {
            return "重命名失败：名字不能为空".to_string();
        }
        if name == rename.original {
            return "名字没有变化".to_string();
        }
        if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            return format!("重命名失败：名字里有非法字符（{name}）");
        }
        match file_ops::submit(file_ops::Op::rename(rename.path.clone(), name.clone())) {
            Ok(_) => format!("正在重命名为 {name}"),
            Err(err) => format!("重命名失败：{err}"),
        }
    }

    pub(crate) fn accept_rename(&mut self, cx: &mut Context<RootView>) {
        let Some(rename) = self.rename_box.take() else {
            return;
        };
        let message = self.commit_rename(&rename);
        self.status_message = Some(message);
        self.dirty = true;
        cx.notify();
    }

    pub(crate) fn cancel_rename(&mut self, cx: &mut Context<RootView>) {
        if self.rename_box.take().is_some() {
            self.status_message = Some("已取消重命名".to_string());
            self.dirty = true;
            cx.notify();
        }
    }

    /// Ctrl+Z。UI 侧**不等**队列（主线程一秒都不能停）：先出栈提交，
    /// 结果落地时由 poll_file_ops 把 pending_undo 播报成"已撤销：…"。
    fn undo_step(&mut self, cx: &mut Context<RootView>) {
        let outcome = undo_ops::undo_submit();
        if outcome.pending {
            self.pending_undo = Some(outcome.description.clone());
            self.status_message = Some(format!("正在撤销：{}", outcome.description));
        } else {
            self.pending_undo = None;
            self.status_message = Some(outcome.status());
        }
        self.dirty = true;
        cx.notify();
    }

    /// Ctrl+C / Ctrl+X：写 CF_HDROP + Preferred DropEffect，Explorer 能直接粘贴。
    fn copy_selection_to_clipboard(
        &mut self,
        effect: clipboard::ClipEffect,
        cx: &mut Context<RootView>,
    ) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some("剪贴板：没有选中项".to_string());
            cx.notify();
            return;
        }
        let verb = if effect == clipboard::ClipEffect::Move {
            "剪切"
        } else {
            "复制"
        };
        self.status_message = Some(match clipboard::set_files(&paths, effect) {
            Ok(count) => format!("已{verb} {count} 项到剪贴板 · Ctrl+V 粘贴"),
            Err(err) => format!("{verb}到剪贴板失败：{err}"),
        });
        self.dirty = true;
        cx.notify();
    }

    /// Ctrl+V / 探针 paste：读剪贴板，按 DropEffect 走队列。
    pub fn paste_here(&mut self, cx: &mut Context<RootView>) -> Result<PasteReport, String> {
        let Some(target) = self.path_text() else {
            return Err("粘贴：当前不是文件系统目录".to_string());
        };
        let payload = clipboard::read_files()?;
        if payload.paths.is_empty() {
            return Err("剪贴板里没有文件".to_string());
        }
        let count = payload.paths.len();
        let op = match payload.effect {
            clipboard::ClipEffect::Copy => {
                file_ops::Op::copy(payload.paths.clone(), target.clone())
            }
            clipboard::ClipEffect::Move => {
                file_ops::Op::move_to(payload.paths.clone(), target.clone())
            }
        };
        let op_id = file_ops::submit(op)?;
        let verb = if payload.effect == clipboard::ClipEffect::Move {
            "剪切"
        } else {
            "复制"
        };
        self.status_message = Some(format!("已粘贴 {count} 项（{verb}自剪贴板）"));
        self.dirty = true;
        cx.notify();
        Ok(PasteReport {
            effect: payload.effect.as_str().to_string(),
            count,
            target,
            op_id,
        })
    }

    /// Alt+Enter：属性对话框。复用 context_menu 的 properties verb（不另造一套 Shell 调用）。
    ///
    /// 为什么用 Task 延后一帧：属性对话框自带模态消息循环，不能在 GPUI 的事件派发里
    /// 直接进（那时 AppCell 还被借用），与右键菜单同一个理由（见 request_menu）。
    fn open_properties(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some("属性：没有选中项".to_string());
            cx.notify();
            return;
        }
        self.status_message = Some(format!("正在打开属性（{} 项）", paths.len()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let outcome = show_properties(&paths);
            let _ = this.update(cx, |root, cx| {
                let panel = root.active_panel_mut();
                panel.status_message = Some(match outcome {
                    Ok(()) => "属性对话框已关闭".to_string(),
                    Err(err) => format!("打开属性失败：{err}"),
                });
                // 属性里能改只读/隐藏：回来重新枚举一次，列表才对得上。
                panel.refresh_from_shell(cx);
            });
        })
        .detach();
    }
}

/// 状态栏文案：IFileOperation 一条操作的结果（成功/取消/失败 + 耗时 + 真实落成的名字）。
fn file_op_status(result: &OpResult) -> String {
    let verb = file_ops::OpKind::parse(&result.kind)
        .map(|kind| kind.verb_cn())
        .unwrap_or("操作");
    if result.cancelled {
        return format!("{verb}已取消（完成 {} 项）", result.completed);
    }
    if result.ok {
        let mut text = format!("已{verb} {} 项 · {} ms", result.completed, result.elapsed_ms);
        // 删除的 created 是回收站里的内部名（$RZxxxx.txt），播报出来只会让人困惑。
        if !result.created.is_empty() && result.kind != "delete" {
            let shown = result.created.iter().take(3).cloned().collect::<Vec<_>>();
            text.push_str("：");
            text.push_str(&shown.join("、"));
        }
        return text;
    }
    match &result.error {
        Some(error) => format!("{verb}失败：{error}"),
        None => format!("{verb}失败（{} 项未完成）", result.failed),
    }
}

/// 查一次文件行菜单并执行其中的"属性"项。
///
/// 复用 context_menu 的 query_selection + item_verb + invoke_queried：属性对话框是
/// Shell 自己的实现，任何"自己画属性页"的做法都会和系统脱节（大小/权限/自定义页签）。
fn show_properties(paths: &[String]) -> Result<(), String> {
    let summary = bosun_win::context_menu::query_selection(paths, false)?;
    // 先按显示文本找：中文系统上是"属性(&R)"，滤掉加速键标记后含"属性"即可。
    let by_text = summary.items.iter().find(|item| {
        let text: String = item.text.chars().filter(|ch| *ch != '&').collect();
        text.contains("属性")
    });
    let id = match by_text {
        Some(item) => item.id,
        None => {
            // 兜底走规范动词：第三方/localized 菜单的显示文本不可靠，verb 是稳定的。
            let mut found = None;
            for item in &summary.items {
                if let Ok(verb) = bosun_win::context_menu::item_verb(item.id) {
                    if verb.eq_ignore_ascii_case("properties") {
                        found = Some(item.id);
                        break;
                    }
                }
            }
            found.ok_or_else(|| "菜单里没有属性项".to_string())?
        }
    };
    bosun_win::context_menu::invoke_queried(id)
}

fn band_rect(band: &BandDrag) -> (f32, f32, f32, f32) {
    let x0 = f32::from(band.start.x);
    let y0 = f32::from(band.start.y);
    let x1 = f32::from(band.current.x);
    let y1 = f32::from(band.current.y);
    (x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
}

fn normalize_key(raw: &str) -> String {
    let text = raw.trim();
    let stripped = text
        .strip_prefix("Key_")
        .or_else(|| text.strip_prefix("key_"))
        .unwrap_or(text);
    let lower = stripped.to_ascii_lowercase();
    match lower.as_str() {
        "return" | "enter" => "enter".to_string(),
        "backspace" | "back" => "backspace".to_string(),
        "up" | "down" | "home" | "end" | "pageup" | "pagedown" | "escape" | "space" => lower,
        other => other.to_string(),
    }
}

/// 解析导航目标：fs:<path>（默认）/ thispc: / recycle:。
///
/// 为什么要接受虚拟位置：M3b 起「此电脑」与「回收站」是中央区的**页签**，
/// 它们的 location 就是这两个 URI（与 Qt 线的 locationUri 同名），
/// 页签切换、前进后退、会话恢复因此只走同一个解析入口。
fn parse_location(target: &str) -> Result<Location, String> {
    let text = target.trim();
    if text.is_empty() {
        return Err("target is empty".to_string());
    }
    let raw = if text.contains(':') && !text.starts_with("\\\\") && text.as_bytes().get(1) != Some(&b':') {
        text.to_string()
    } else {
        format!("fs:{text}")
    };
    match Location::parse(&raw) {
        // 文件系统与两个虚拟位置都放行；搜索等还没实现的 scheme 继续报错。
        Ok(location @ Location::Fs(_)) | Ok(location @ Location::ThisPc) | Ok(location @ Location::RecycleBin) => {
            Ok(location)
        }
        Ok(other) => Err(format!("不支持的位置：{}", other.scheme())),
        Err(err) => Err(err.to_string()),
    }
}

// ---- 渲染 ----

/// 一条详情/图标视图行的快照。
///
/// 抄出来而不是持借用：行渲染既要读 model，又要可变借用同一格的图标状态去发请求，
/// 而 Entry 还借在 model 上（与 icons.rs 里 IconSpec 的存在理由相同）。
pub(crate) struct RowData {
    pub name: SharedString,
    pub modified: SharedString,
    pub type_text: SharedString,
    pub size_text: SharedString,
    pub hidden: bool,
    pub is_dir: bool,
    pub selected: bool,
    pub spec: IconSpec,
}

impl RootView {
    pub(crate) fn row_data(&self, pid: &str, row: usize) -> Option<RowData> {
        let panel = self.panel_for(pid);
        let entry = panel.model.entry_at(row)?;
        Some(RowData {
            name: SharedString::from(entry.name.to_string()),
            modified: SharedString::from(entry.modified_text()),
            type_text: SharedString::from(entry.type_text()),
            size_text: SharedString::from(entry.size_text()),
            hidden: entry.attrs.hidden,
            is_dir: entry.is_dir(),
            selected: panel.model.is_selected_row(row),
            spec: IconSpec::from_entry(entry),
        })
    }

    /// 详情视图行首图标：16 逻辑像素，与占位方块共用同一套外边距，换图时行不跳。
    pub(crate) fn small_icon(&mut self, pid: &str, spec: &IconSpec, is_dir: bool) -> AnyElement {
        let panel = self.panel_mut_for(pid);
        let scale = panel.icon_scale;
        match panel.icons.request(IconVariant::Small, spec, scale) {
            Some(image) => div()
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink_0()
                .ml(px(4.0))
                .mr(px(4.0))
                .child(icons::icon_element(image, 16.0))
                .into_any_element(),
            None => icon_block(is_dir, 16.0),
        }
    }

    /// 大图标视图的格子图标：64 逻辑像素；加载期间仍是 40 像素占位方块。
    pub(crate) fn thumb_icon(&mut self, pid: &str, spec: &IconSpec, is_dir: bool) -> AnyElement {
        let panel = self.panel_mut_for(pid);
        let scale = panel.icon_scale;
        match panel.icons.request(IconVariant::Thumb, spec, scale) {
            Some(image) => div()
                .w(px(64.0))
                .h(px(64.0))
                .flex_shrink_0()
                .child(icons::icon_element(image, 64.0))
                .into_any_element(),
            None => icon_block(is_dir, 40.0),
        }
    }
}

/// 页签标题：目录名（过长在渲染时省略），盘符根本身就用 "D:"。
pub fn tab_title(location: &str) -> String {
    // 虚拟位置有固定名字：页签上"此电脑"比"thispc:"可读。
    if location.starts_with("thispc:") {
        return "此电脑".to_string();
    }
    if location.starts_with("recycle:") {
        return "回收站".to_string();
    }
    let rest = location.strip_prefix("fs:").unwrap_or(location);
    let trimmed = rest.trim_end_matches(['/', '\\']);
    if let Some(name) = trimmed.rsplit(['/', '\\']).next() {
        if !name.is_empty() {
            return name.to_string();
        }
    }
    trimmed.to_string()
}

/// 虚拟位置窗格：页签栏 + 此电脑/回收站页面。
///
/// 与文件列表窗格共用同一个外层容器语义（绝对定位 + 点击激活），但**不画工具条**：
/// 对着一个没有列表的页面摆出「详情/大图标/左右上下/过滤」只会让人乱点。
fn render_virtual_pane(
    root: &mut RootView,
    pid: &str,
    rect: Rect,
    location: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let mica = root.mica();
    let pid_key = SharedString::from(pid);
    let tab_bar = render_tab_bar(root, pid, cx);
    let body = if location.starts_with("thispc:") {
        crate::this_pc_view::render(root, cx)
    } else {
        crate::recycle_view::render(root, cx)
    };
    div()
        .id(SharedString::from(format!("file-pane-{pid}")))
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width.max(1.0)))
        .h(px(rect.height.max(1.0)))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme::panel_background(mica))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, _event: &MouseDownEvent, _window, cx| {
                root.activate_pane(pid_key.as_ref(), cx);
            }),
        )
        .child(tab_bar)
        .child(body)
        .into_any_element()
}

/// 渲染一个窗格：页签栏 + 工具条 + 列标题 + 列表 + 浮层。
///
/// 几何由 bosun_core::LayoutNode::geometry 算好后以绝对定位摆进来（ADR 0006），
/// 这里只认 rect，不参与分隔条换算。
pub fn render_pane(
    root: &mut RootView,
    pid: &str,
    rect: Rect,
    active: bool,
    window: &mut Window,
    cx: &mut Context<RootView>,
) -> AnyElement {
    // 非文件系统的位置（此电脑 / 回收站）走另一条渲染路径：没有工具条/列标题/列表，
    // 也没有枚举器 —— 它们的页面本身就是内容。
    let location = root.panel_for(pid).location.clone();
    if let Ok(Location::ThisPc) | Ok(Location::RecycleBin) = Location::parse(&location) {
        let _ = active;
        let _ = window;
        return render_virtual_pane(root, pid, rect, &location, cx);
    }

    let mica = root.mica();
    let scale = window.scale_factor();
    let filter_focused;
    {
        let panel = root.panel_mut_for(pid);
        // 会话恢复的滚动位置必须等到列表按全量行数布局后的第一帧才设置。
        if let Some(offset) = panel.pending_scroll_apply.take() {
            let state = panel.scroll.0.borrow();
            state.base_handle.set_offset(point(px(0.0), px(-offset)));
        }
        // 行/格子的渲染函数拿不到 Window：DPI 缩放比在这里抄一份。
        panel.icon_scale = scale;
        // 图标列数按**窗格宽度**算：四栏时每格只有 600 宽，不能再用整窗宽。
        let usable = (rect.width - 16.0).max(theme::ICON_CELL_WIDTH);
        panel.icon_cols = (usable / theme::ICON_CELL_WIDTH).floor().max(1.0) as usize;
        panel.icon_cell_width = usable / panel.icon_cols as f32;
        filter_focused = panel.filter_focus.is_focused(window);
    }

    let pid_key = SharedString::from(pid);
    let scroll = root.panel_for(pid).scroll.clone();
    let list_focus = root.panel_for(pid).list_focus.clone();
    let filter_focus = root.panel_for(pid).filter_focus.clone();
    let bounds_handle = root.panel_for(pid).list_bounds.clone();

    let view_mode = root.panel_for(pid).view_mode;
    let error = root.panel_for(pid).error.clone();
    let sort_spec = root.panel_for(pid).model.sort_spec();
    let row_count = root.panel_for(pid).model.row_count();
    let loading = root.panel_for(pid).is_loading();
    let narrow = rect.width < 520.0;

    let tab_bar = render_tab_bar(root, pid, cx);
    let toolbar = render_toolbar(root, pid, narrow, &filter_focus, filter_focused, cx);

    let header = if view_mode == "details" {
        render_header(sort_spec, mica, pid, cx)
    } else {
        div().h(px(0.0)).into_any_element()
    };

    let error_banner = match &error {
        Some(message) => div()
            .id(SharedString::from(format!("pane-error-{pid}")))
            .h(px(24.0))
            .flex()
            .items_center()
            .px(px(12.0))
            .text_size(px(12.0))
            .text_color(theme::danger())
            .bg(theme::danger_background())
            .child(SharedString::from(format!("打开失败：{message}")))
            .into_any_element(),
        None => div().h(px(0.0)).into_any_element(),
    };

    let list = if row_count == 0 {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::text_secondary())
            .text_size(px(13.0))
            .child(if loading {
                SharedString::from("正在载入…")
            } else {
                SharedString::from("此目录没有项目")
            })
            .into_any_element()
    } else if view_mode == "icons" {
        let cols = root.panel_for(pid).icon_cols;
        let rows = root.panel_for(pid).icon_rows();
        uniform_list(
            SharedString::from(format!("file-icons-{pid}")),
            rows,
            cx.processor({
                let pid = pid_key.clone();
                move |root, range: std::ops::Range<usize>, _window, cx| {
                    let mut items = Vec::with_capacity(range.len());
                    for grid_row in range {
                        items.push(render_icon_row(root, pid.as_ref(), grid_row, cols, cx));
                    }
                    items
                }
            }),
        )
        .track_scroll(&scroll)
        .h_full()
        .into_any_element()
    } else {
        uniform_list(
            SharedString::from(format!("file-rows-{pid}")),
            row_count,
            cx.processor({
                let pid = pid_key.clone();
                move |root, range: std::ops::Range<usize>, _window, cx| {
                    let mut items = Vec::with_capacity(range.len());
                    for row in range {
                        items.push(render_details_row(root, pid.as_ref(), row, cx));
                    }
                    items
                }
            }),
        )
        .track_scroll(&scroll)
        .h_full()
        .into_any_element()
    };

    let band_overlay = root.panel_for(pid).band.as_ref().map(|band| {
        let (x, y, width, height) = band_rect(band);
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width.max(1.0)))
            .h(px(height.max(1.0)))
            .bg(theme::band_fill())
            .border_1()
            .border_color(theme::accent())
    });

    // 拖入高亮：整块列表加边框 + 半透明覆盖，悬停到某一行/格子时再叠一条更亮的条带。
    // 只读 drop_hover（真实拖动时由 MouseMove 更新，探针 dropHover 直接写入），不在
    // 渲染里改任何状态；覆盖层没有 id/hitbox，不会挡鼠标。
    let drop_hover = root.panel_for(pid).drop_hover;
    let icon_cols = root.panel_for(pid).icon_cols.max(1);
    let scroll_offset = root.panel_for(pid).scroll_offset();
    let list_height = root.panel_for(pid).list_height();
    let drop_overlay = drop_hover.map(|hover| {
        let label = match hover.effect {
            Some(DropEffect::Copy) => "复制到此文件夹",
            Some(DropEffect::Move) => "移动到此文件夹",
            None => "释放以放入此文件夹",
        };
        let mut overlay = div()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .size_full()
            .bg(theme::band_fill())
            .border_2()
            .border_color(theme::accent());
        if let Some(row) = hover.row {
            let (top, height) = if view_mode == "icons" {
                let grid_row = row / icon_cols;
                (
                    grid_row as f32 * theme::ICON_CELL_HEIGHT - scroll_offset,
                    theme::ICON_CELL_HEIGHT,
                )
            } else {
                (row as f32 * theme::ROW_HEIGHT - scroll_offset, theme::ROW_HEIGHT)
            };
            if top + height > 0.0 && top < list_height {
                overlay = overlay.child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(top))
                        .w_full()
                        .h(px(height))
                        .bg(gpui::rgba(0x4c9aff44))
                        .border_1()
                        .border_color(theme::accent()),
                );
            }
        }
        overlay.child(
            div()
                .absolute()
                .left(px(12.0))
                .bottom(px(10.0))
                .h(px(24.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded_md()
                .bg(theme::chrome_background(mica))
                .border_1()
                .border_color(theme::accent())
                .text_size(px(12.0))
                .text_color(theme::accent())
                .child(SharedString::from(label)),
        )
    });

    // 进度浮层：只在 IFileOperation 队列有活时出现，绝对定位在列表底部，不占布局高度。
    let io_progress = root.panel_for(pid).io_progress.clone();
    let io_overlay = io_progress.map(|progress| file_op_overlay(&progress, mica, pid, cx));

    // M2c 浮层：与进度浮层同一种做法 —— 绝对定位、不占布局高度，
    // 按键由 handle_key 的"浮层优先"分支接管（见 handle_key_text）。
    let rename_layer = root
        .panel_for(pid)
        .rename_box
        .as_ref()
        .map(|rename| rename_overlay(rename, mica, pid, cx));
    let confirm_layer = root
        .panel_for(pid)
        .confirm_delete
        .as_ref()
        .map(|confirm| confirm_overlay(confirm, mica, pid, cx));

    let bounds_canvas = canvas(
        move |bounds, _window, _cx| {
            bounds_handle.set(Some(bounds));
        },
        |_bounds, _state, _window, _cx| {},
    )
    .absolute()
    .top(px(0.0))
    .left(px(0.0))
    .size_full();

    // 用户要求：中央内容区不要高亮边框。活动窗格仍由点击激活（导航只作用于活动窗格），
    // 但不再用描边表达；多窗格之间靠分隔条本身的颜色区分。
    let _ = active;

    div()
        .id(SharedString::from(format!("file-pane-{pid}")))
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width.max(1.0)))
        .h(px(rect.height.max(1.0)))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(theme::panel_background(mica))
        // 点格子里的任何地方先成为活动窗格：导航只作用于活动窗格。
        .on_mouse_down(
            MouseButton::Left,
            cx.listener({
                let pid = pid_key.clone();
                move |root, _event: &MouseDownEvent, _window, cx| {
                    root.activate_pane(pid.as_ref(), cx);
                }
            }),
        )
        .child(tab_bar)
        .child(toolbar)
        .child(header)
        .child(error_banner)
        .child(
            div()
                .id(SharedString::from(format!("file-list-area-{pid}")))
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .track_focus(&list_focus)
                .on_key_down(cx.listener({
                    let pid = pid_key.clone();
                    move |root, event: &KeyDownEvent, _window, cx| {
                        root.activate_pane(pid.as_ref(), cx);
                        root.panel_mut_for(pid.as_ref()).key_down(event, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseDownEvent, window, cx| {
                            root.activate_pane(pid.as_ref(), cx);
                            window.focus(&root.panel_for(pid.as_ref()).list_focus.clone(), cx);
                            root.panel_mut_for(pid.as_ref()).list_mouse_down(event, window, cx);
                        }
                    }),
                )
                .on_mouse_move(cx.listener({
                    let pid = pid_key.clone();
                    move |root, event: &MouseMoveEvent, _window, cx| {
                        root.panel_mut_for(pid.as_ref()).list_mouse_move(event, cx);
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseUpEvent, _window, cx| {
                            root.panel_mut_for(pid.as_ref()).list_mouse_up(event, cx);
                        }
                    }),
                )
                // 右键分两段：按下只改选中集，松开才弹原生菜单（见 list_right_mouse_up）。
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseDownEvent, window, cx| {
                            root.activate_pane(pid.as_ref(), cx);
                            root.panel_mut_for(pid.as_ref()).list_right_mouse_down(event, window, cx);
                        }
                    }),
                )
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseUpEvent, _window, cx| {
                            root.panel_mut_for(pid.as_ref()).list_right_mouse_up(event, cx);
                        }
                    }),
                )
                // 外部文件落下：GPUI 已经注册了 IDropTarget，这里拿到的就是它解析出的路径。
                // 修饰键要自己读（GPUI 把 drop 转成 MouseUp 时把 modifiers 清空了）。
                .on_drop(cx.listener({
                    let pid = pid_key.clone();
                    move |root, paths: &ExternalPaths, _window, cx| {
                        root.activate_pane(pid.as_ref(), cx);
                        root.panel_mut_for(pid.as_ref()).external_drop(paths, cx);
                    }
                }))
                // 拖到窗口外松手/取消：Entered/Pending 不进这里，只能用 Exited 收尾高亮。
                .on_file_drop_exit(cx.listener({
                    let pid = pid_key.clone();
                    move |root, _event: &FileDropEvent, _window, cx| {
                        root.panel_mut_for(pid.as_ref()).clear_drop_hover(cx);
                    }
                }))
                .child(list)
                .children(band_overlay)
                .children(drop_overlay)
                .children(io_overlay)
                .children(rename_layer)
                .children(confirm_layer)
                .child(bounds_canvas),
        )
        .into_any_element()
}

/// 页签栏：每个窗格一条 [目录名 ×] … [+]。中键关、× 关，点击切换。
fn render_tab_bar(root: &mut RootView, pid: &str, cx: &mut Context<RootView>) -> AnyElement {
    let mica = root.mica();
    let entries = root.panel_for(pid).tab_entries();
    let pid_key = SharedString::from(pid);

    let mut bar = div()
        .id(SharedString::from(format!("tab-bar-{pid}")))
        .flex()
        .flex_row()
        .items_end()
        .gap_1()
        .px(px(4.0))
        .h(theme::tab_bar_height())
        .flex_shrink_0()
        .overflow_hidden()
        // 活动窗格的高亮由窗格自身的边框表达（见 render_pane），页签栏不再叠一条线，
        // 否则同一条边会被描两次，深浅对不上。
        .bg(theme::chrome_background(mica));

    for (index, title, active_tab) in entries {
        bar = bar.child(
            div()
                .id(SharedString::from(format!("tab-{pid}-{index}")))
                .h(px(theme::TAB_BAR_HEIGHT - 4.0))
                .max_w(px(200.0))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px(px(8.0))
                .rounded_sm()
                .overflow_hidden()
                .bg(if active_tab {
                    theme::panel_background(mica)
                } else {
                    gpui::rgba(0x00000000)
                })
                .text_size(px(11.5))
                .text_color(if active_tab {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .on_click(cx.listener({
                    let pid = pid_key.clone();
                    move |root, _event: &ClickEvent, _window, cx| {
                        root.activate_tab(pid.as_ref(), index, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, _event: &MouseDownEvent, _window, cx| {
                            root.close_tab(pid.as_ref(), index, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .w(px(10.0))
                        .h(px(10.0))
                        .flex_shrink_0()
                        .rounded_sm()
                        .bg(theme::folder_icon()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("tab-close-{pid}-{index}")))
                        .w(px(15.0))
                        .h(px(15.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .text_size(px(12.0))
                        .text_color(theme::text_secondary())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover_background()))
                        .on_click(cx.listener({
                            let pid = pid_key.clone();
                            move |root, _event: &ClickEvent, _window, cx| {
                                // × 在页签里面：不掐断冒泡会连带触发外层页签的切换。
                                cx.stop_propagation();
                                root.close_tab(pid.as_ref(), index, cx);
                            }
                        }))
                        .child(SharedString::from("×")),
                ),
        );
    }

    bar.child(
        div()
            .id(SharedString::from(format!("tab-new-{pid}")))
            .h(px(theme::TAB_BAR_HEIGHT - 6.0))
            .w(px(26.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_size(px(14.0))
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener({
                let pid = pid_key.clone();
                move |root, _event: &ClickEvent, _window, cx| {
                    root.new_tab(pid.as_ref(), cx);
                }
            }))
            .child(SharedString::from("+")),
    )
    .into_any_element()
}

/// 窗格工具条：后退/前进/上一级 + 位置 + 分栏 + 视图切换 + 过滤框。
fn render_toolbar(
    root: &mut RootView,
    pid: &str,
    narrow: bool,
    filter_focus: &FocusHandle,
    filter_focused: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let mica = root.mica();
    let pid_key = SharedString::from(pid);
    let panel = root.panel_for(pid);
    let view_mode = panel.view_mode;
    let location_text = panel.location.clone();
    let filter_text = SharedString::from(panel.filter_text.clone());
    let can_back = panel.can_go_back();
    let can_forward = panel.can_go_forward();
    let can_up = panel.can_go_up();
    let can_split = root.pane_count() < bosun_core::MAX_PANES;

    let nav_button = |label: &'static str, id: &'static str, enabled: bool| {
        let mut button = div()
            .id(SharedString::from(format!("{id}-{pid}")))
            .w(px(22.0))
            .h(px(22.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_size(px(12.0))
            .text_color(if enabled {
                theme::text_secondary()
            } else {
                theme::text_tertiary()
            });
        if enabled {
            button = button
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()));
        }
        button.child(SharedString::from(label))
    };

    let mut back = nav_button("←", "nav-back", can_back);
    if can_back {
        back = back.on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.go_back(pid.as_ref(), cx);
            }
        }));
    }
    let mut forward = nav_button("→", "nav-forward", can_forward);
    if can_forward {
        forward = forward.on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.go_forward(pid.as_ref(), cx);
            }
        }));
    }
    let mut up = nav_button("↑", "nav-up", can_up);
    if can_up {
        up = up.on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.go_up(pid.as_ref(), cx);
            }
        }));
    }

    let split_button = |label: &'static str,
                        id: &'static str,
                        direction: SplitDirection,
                        cx: &mut Context<RootView>| {
        let mut button = div()
            .id(SharedString::from(format!("{id}-{pid}")))
            .h(px(22.0))
            .px(px(7.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .rounded_sm()
            .text_size(px(11.5))
            .text_color(if can_split {
                theme::text_secondary()
            } else {
                theme::text_tertiary()
            });
        if can_split {
            button = button
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .on_click(cx.listener({
                    let pid = pid_key.clone();
                    move |root, _event: &ClickEvent, _window, cx| {
                        // 上限（4 格）由 core 的 split 再拦一道，这里只是不给按钮可点的样子。
                        root.split_pane(pid.as_ref(), direction, cx).ok();
                    }
                }));
        }
        button.child(SharedString::from(label))
    };

    let mut toolbar = div()
        .id(SharedString::from(format!("file-toolbar-{pid}")))
        .h(theme::toolbar_height())
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px(px(8.0))
        .bg(theme::chrome_background(mica))
        .child(back)
        .child(forward)
        .child(up)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.0))
                .text_color(theme::text_secondary())
                .child(display_location(&location_text)),
        )
        .child(split_button("左右", "split-horizontal", SplitDirection::Horizontal, cx))
        .child(split_button("上下", "split-vertical", SplitDirection::Vertical, cx));

    if !narrow {
        toolbar = toolbar
            .child(view_mode_button("详情", "details", view_mode, pid, cx))
            .child(view_mode_button(
                "大图标",
                "icons",
                view_mode,
                pid,
                cx,
            ))
            .child(
                div()
                    .id(SharedString::from(format!("filter-box-{pid}")))
                    .w(px(150.0))
                    .h(px(24.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .rounded_md()
                    .border_1()
                    .border_color(if filter_focused {
                        theme::accent()
                    } else {
                        theme::input_border()
                    })
                    .text_size(px(11.5))
                    .text_color(if filter_text.is_empty() {
                        theme::text_tertiary()
                    } else {
                        theme::text_primary()
                    })
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .track_focus(&filter_focus)
                    .on_key_down(cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &KeyDownEvent, window, cx| {
                            root.panel_mut_for(pid.as_ref()).filter_key_down(event, window, cx);
                        }
                    }))
                    .on_click(cx.listener({
                        let pid = pid_key.clone();
                        move |root, _event: &ClickEvent, window, cx| {
                            let focus = root.panel_for(pid.as_ref()).filter_focus.clone();
                            window.focus(&focus, cx);
                            cx.notify();
                        }
                    }))
                    .child(if filter_text.is_empty() {
                        SharedString::from("过滤")
                    } else {
                        filter_text
                    }),
            );
    }

    toolbar.into_any_element()
}


/// 进度浮层：动词 + 当前文件名 + 条目序号 + 进度条 + 取消按钮 + 错误计数。
///
/// 只读 io_progress（由 poll_file_ops 从队列快照写入），渲染里不改任何状态；
/// 取消按钮只置队列的取消请求，真正的取消发生在下一次 sink 回调（见 bosun_win::file_ops）。
fn file_op_overlay(
    progress: &Progress,
    mica: bool,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    let verb = file_ops::OpKind::parse(&progress.kind)
        .map(|kind| kind.verb_cn())
        .unwrap_or("操作");
    let total = progress.total_items.max(1);
    let index = progress.current_index.min(total);
    // 字节进度优先（复制/移动有字节，删除/重命名没有）；没有字节时退回条目比例。
    let ratio = if progress.bytes_total > 0 {
        (progress.bytes_done as f32 / progress.bytes_total as f32).clamp(0.0, 1.0)
    } else {
        index as f32 / total as f32
    };
    let percent = (ratio * 100.0).round() as u32;
    let name = if progress.current_name.is_empty() {
        "准备中…".to_string()
    } else {
        progress.current_name.clone()
    };
    let mut detail = format!("{index}/{total} · {percent}%");
    if progress.bytes_total > 0 {
        detail.push_str(&format!(
            " · {} / {}",
            bosun_core::entry::format_size(progress.bytes_done),
            bosun_core::entry::format_size(progress.bytes_total)
        ));
    }
    if progress.failed > 0 {
        detail.push_str(&format!(" · {} 项失败", progress.failed));
    }

    div()
        .id("file-op-progress")
        .absolute()
        .left(px(0.0))
        .bottom(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .bg(theme::chrome_background(mica))
        // 顶部 1px 分隔线就是"浮层与列表的分界"，比整圈边框更贴近系统进度条观感。
        .child(div().h(px(1.0)).w_full().bg(theme::divider()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px(px(12.0))
                .py(px(7.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.0))
                                .text_color(theme::text_primary())
                                .child(SharedString::from(format!("{verb}中 · {name}"))),
                        )
                        .child(
                            div()
                                .id("file-op-cancel")
                                .h(px(22.0))
                                .px(px(10.0))
                                .flex()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(theme::accent())
                                .text_size(px(12.0))
                                .text_color(theme::accent())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        file_ops::request_abort();
                                        root.panel_mut_for(pid.as_ref()).status_message =
                                            Some("正在取消…".to_string());
                                        cx.notify();
                                    }
                                }))
                                .child(SharedString::from("取消")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .h(px(4.0))
                                .rounded_md()
                                .bg(theme::divider())
                                .child(
                                    div()
                                        .h(px(4.0))
                                        .w(relative(ratio))
                                        .rounded_md()
                                        .bg(theme::accent()),
                                ),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_size(px(11.0))
                                .text_color(theme::text_secondary())
                                .child(SharedString::from(detail)),
                        ),
                ),
        )
        .into_any_element()
}

/// 视图切换按钮（详情 / 大图标）。没有它就只能靠探针切视图。
/// F2 的重命名浮层：半透明遮罩 + 居中卡片 + 自绘单行输入框。
///
/// 光标用竖线自绘（拼在文本后面）：真实文本光标需要自己维护光标位置/选区/IME 组合，
/// 那是下一期的事。本期只保证"看到当前名字、能改、回车生效、Esc 退出"。
fn rename_overlay(
    rename: &RenameBox,
    mica: bool,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    div()
        .id("rename-overlay")
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x00000055))
        .child(
            div()
                .w(px(460.0))
                .flex()
                .flex_col()
                .gap_2()
                .px(px(16.0))
                .py(px(14.0))
                .rounded_lg()
                .bg(theme::chrome_background(mica))
                .border_1()
                .border_color(theme::accent())
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme::text_secondary())
                        .child(SharedString::from(format!("重命名 · {}", rename.original))),
                )
                .child(
                    div()
                        .id("rename-input")
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .px(px(8.0))
                        .rounded_md()
                        .border_1()
                        .border_color(theme::accent())
                        .text_size(px(13.0))
                        .text_color(theme::text_primary())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(SharedString::from(format!("{}▏", rename.text))),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("rename-cancel")
                                .h(px(24.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(theme::divider())
                                .text_size(px(12.0))
                                .text_color(theme::text_secondary())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).cancel_rename(cx);
                                    }
                                }))
                                .child(SharedString::from("取消（Esc）")),
                        )
                        .child(
                            div()
                                .id("rename-ok")
                                .h(px(24.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .rounded_md()
                                .bg(theme::accent())
                                .text_size(px(12.0))
                                .text_color(theme::text_primary())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).accept_rename(cx);
                                    }
                                }))
                                .child(SharedString::from("确定（Enter）")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::text_tertiary())
                        .child(SharedString::from(
                            "回车确认 · Esc 取消 · 本期不支持光标移动/选区/IME",
                        )),
                ),
        )
        .into_any_element()
}

/// Shift+Delete 的确认浮层。默认焦点在"取消"：永久删除不可撤销，误触代价不对称。
fn confirm_overlay(
    confirm: &ConfirmDelete,
    mica: bool,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    let cancel_border = if confirm.cancel_focused {
        theme::accent()
    } else {
        theme::divider()
    };
    let delete_border = if confirm.cancel_focused {
        theme::divider()
    } else {
        theme::danger()
    };
    div()
        .id("confirm-overlay")
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x00000055))
        .child(
            div()
                .w(px(460.0))
                .flex()
                .flex_col()
                .gap_2()
                .px(px(16.0))
                .py(px(14.0))
                .rounded_lg()
                .bg(theme::chrome_background(mica))
                .border_1()
                .border_color(theme::danger())
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::text_primary())
                        .child(SharedString::from(format!(
                            "永久删除 {} 项？",
                            confirm.paths.len()
                        ))),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme::text_secondary())
                        .child(SharedString::from(
                            "这些项目不进回收站，删除后无法通过 Ctrl+Z 还原。",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("confirm-cancel")
                                .h(px(24.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(cancel_border)
                                .text_size(px(12.0))
                                .text_color(theme::text_primary())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).cancel_confirm(cx);
                                    }
                                }))
                                .child(SharedString::from(if confirm.cancel_focused {
                                    "取消（默认 · Enter）"
                                } else {
                                    "取消"
                                })),
                        )
                        .child(
                            div()
                                .id("confirm-delete")
                                .h(px(24.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(delete_border)
                                .text_size(px(12.0))
                                .text_color(theme::danger())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).accept_confirm(cx);
                                    }
                                }))
                                .child(SharedString::from(if confirm.cancel_focused {
                                    "永久删除"
                                } else {
                                    "永久删除（Enter）"
                                })),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::text_tertiary())
                        .child(SharedString::from("Tab 切换焦点 · Esc 取消")),
                ),
        )
        .into_any_element()
}

fn view_mode_button(
    label: &'static str,
    mode: &'static str,
    current: &'static str,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let active = current == mode;
    let pid_key = SharedString::from(pid);
    div()
        .id(match mode {
            "icons" => "view-mode-icons",
            _ => "view-mode-details",
        })
        .h(px(24.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .rounded_md()
        .bg(if active {
            theme::view_mode_active_background()
        } else {
            gpui::rgba(0x00000000)
        })
        .text_size(px(11.5))
        .text_color(if active {
            theme::accent()
        } else {
            theme::text_secondary()
        })
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.panel_mut_for(pid.as_ref()).set_view_mode(mode, cx).ok();
                root.save_session();
            }
        }))
        .child(label)
        .into_any_element()
}

fn render_header(
    sort_spec: SortSpec,
    mica: bool,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    let column = |label: &'static str,
                  key: SortKey,
                  width: Option<f32>,
                  right: bool,
                  cx: &mut Context<RootView>| {
        let active = sort_spec.key == key;
        let arrow = if active {
            if sort_spec.descending {
                " ↓"
            } else {
                " ↑"
            }
        } else {
            ""
        };
        let mut cell = div()
            .id(SharedString::from(format!("sort-{}", key.as_str())))
            .flex()
            .items_center()
            .h_full()
            .text_size(px(11.5))
            .text_color(if active {
                theme::text_primary()
            } else {
                theme::text_secondary()
            })
            .whitespace_nowrap()
            .on_click(cx.listener({
                let pid = pid_key.clone();
                move |root, _event: &ClickEvent, _window, cx| {
                    root.panel_mut_for(pid.as_ref()).header_sort(key, cx);
                    root.save_session();
                }
            }))
            .child(SharedString::from(format!("{label}{arrow}")));
        if right {
            cell = cell.justify_end();
        }
        if let Some(width) = width {
            cell = cell.w(px(width)).flex_shrink_0();
        } else {
            cell = cell.flex_1().min_w(px(0.0));
        }
        cell
    };

    div()
        .id("file-header")
        .h(theme::header_height())
        .flex()
        .flex_row()
        .items_center()
        .pl(px(15.0))
        .pr(px(12.0))
        .bg(theme::chrome_background(mica))
        .child(
            div()
                .h_full()
                .w(px(19.0))
                .flex_shrink_0(),
        )
        .child(column("名称", SortKey::Name, None, false, cx))
        .child(column("修改日期", SortKey::Modified, Some(150.0), false, cx))
        .child(column("类型", SortKey::Type, Some(100.0), false, cx))
        .child(column("大小", SortKey::Size, Some(90.0), true, cx))
        .into_any_element()
}

fn render_details_row(
    root: &mut RootView,
    pid: &str,
    row: usize,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Some(data) = root.row_data(pid, row) else {
        return div().into_any_element();
    };
    let selected = data.selected;
    let hidden = data.hidden;
    let name_color = if hidden {
        theme::text_hidden()
    } else {
        theme::text_primary()
    };
    // 图标：命中缓存就画真图，没有则先画占位方块（后台线程回来后的那一帧替换）。
    // 只在这一行真的要画的时候才请求 —— uniform_list 只调可见行，这就是「只请求视口」。
    let icon = root.small_icon(pid, &data.spec, data.is_dir);
    let name = data.name.clone();
    let modified = data.modified.clone();
    let type_text = data.type_text.clone();
    let size_text = data.size_text.clone();
    let pid_key = SharedString::from(pid);

    let mut element = div()
        .id(SharedString::from(format!("file-row-{pid}-{row}")))
        .h(theme::row_height())
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .pl(px(12.0))
        .bg(if selected {
            theme::row_selected_background()
        } else {
            gpui::rgba(0x00000000)
        })
        .cursor_pointer()
        .on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, event: &ClickEvent, window, cx| {
                root.row_clicked_for(pid.as_ref(), row, event, window, cx);
            }
        }))
        .child(
            div()
                .w(theme::accent_bar_width())
                .h_full()
                .flex_shrink_0()
                .bg(if selected {
                    theme::accent()
                } else {
                    gpui::rgba(0x00000000)
                }),
        )
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .pl(px(6.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.5))
                .text_color(name_color)
                .child(name),
        )
        .child(
            div()
                .w(px(150.0))
                .flex_shrink_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.0))
                .text_color(if hidden {
                    theme::text_hidden()
                } else {
                    theme::text_secondary()
                })
                .child(modified),
        )
        .child(
            div()
                .w(px(100.0))
                .flex_shrink_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.0))
                .text_color(if hidden {
                    theme::text_hidden()
                } else {
                    theme::text_tertiary()
                })
                .child(type_text),
        )
        .child(
            div()
                .w(px(90.0))
                .pr(px(12.0))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.0))
                .text_color(if hidden {
                    theme::text_hidden()
                } else {
                    theme::text_secondary()
                })
                .child(size_text),
        );

    if !selected {
        element = element.hover(|style| style.bg(theme::row_hover_background()));
    }
    element.into_any_element()
}

fn render_icon_row(
    root: &mut RootView,
    pid: &str,
    grid_row: usize,
    cols: usize,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let panel = root.panel_for(pid);
    let cell_width = panel.icon_cell_width;
    let count = panel.model.row_count();
    let first = grid_row * cols;
    let mut row = div()
        .h(theme::icon_cell_height())
        .w_full()
        .flex()
        .flex_row()
        .items_center();
    for col in 0..cols {
        let index = first + col;
        if index >= count {
            break;
        }
        row = row.child(render_icon_cell(root, pid, index, cell_width, cx));
    }
    row.into_any_element()
}

fn render_icon_cell(
    root: &mut RootView,
    pid: &str,
    index: usize,
    width: f32,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Some(data) = root.row_data(pid, index) else {
        return div().into_any_element();
    };
    let selected = data.selected;
    let hidden = data.hidden;
    let name = data.name.clone();
    let name_color = if hidden {
        theme::text_hidden()
    } else {
        theme::text_primary()
    };
    let icon = root.thumb_icon(pid, &data.spec, data.is_dir);
    let pid_key = SharedString::from(pid);
    let mut cell = div()
        .id(SharedString::from(format!("file-cell-{pid}-{index}")))
        // 用户要求：大图标格是直角、格子之间要留间距。
        // 宽度里扣掉左右 4px 的 margin，网格列宽计算不用改。
        .w(px(width - 8.0))
        .mx(px(4.0))
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(if selected {
            theme::row_selected_background()
        } else {
            gpui::rgba(0x00000000)
        })
        .on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, event: &ClickEvent, window, cx| {
                root.row_clicked_for(pid.as_ref(), index, event, window, cx);
            }
        }))
        .child(icon)
        .child(
            div()
                .mt(px(6.0))
                .w(px(width - 12.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.5))
                .text_color(name_color)
                .text_center()
                .child(name),
        );
    if !selected {
        cell = cell.hover(|style| style.bg(theme::row_hover_background()));
    }
    cell.into_any_element()
}

fn icon_block(is_dir: bool, size: f32) -> AnyElement {
    let color = if is_dir {
        theme::folder_icon()
    } else {
        theme::file_icon()
    };
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .ml(px(4.0))
        .mr(px(4.0))
        .bg(color)
        .into_any_element()
}

fn display_location(location: &str) -> String {
    if let Some(rest) = location.strip_prefix("fs:") {
        rest.to_string()
    } else {
        location.to_string()
    }
}

// ---- 探针入口 ----
//
// 探针的 COM 调用由 bosun-app 在 App 借用之外执行：这里只做"取数据"和"改完刷新"，
// 因为 TrackPopupMenuEx / InvokeCommand 会跑消息循环，借用期间 GPUI 收不到自己的消息。
impl RootView {
    /// contextMenu 的目标数据（选中集路径 / 当前目录）。
    pub fn probe_menu_request(&mut self, target: &str, shift: bool) -> Result<MenuRequest, String> {
        self.active_panel().menu_request(target, shift)
    }

    /// 菜单关闭或命令执行后刷新当前目录（Shell 可能已经改了文件系统）。
    pub fn after_menu(&mut self, cx: &mut Context<Self>) {
        self.active_panel_mut().refresh_from_shell(cx);
    }
}
