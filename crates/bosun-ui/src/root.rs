//! 主窗口根视图：标题栏 + VSCode 式外壳（左/右/下三块）+ 中央分栏区 + 状态栏 + 命令面板。
//!
//! 视图持有窗口几何的缓存（每帧从 `Window` 抄一份）：会话保存发生在
//! `on_app_quit` 与探针命令里，那些时机拿不到 `&mut Window`，而几何只有窗口知道。
//! 缓存让"保存"变成纯文件写，不依赖当前帧。
//!
//! 外壳的尺寸真值在 `bosun_core::ShellLayout`，分栏树在 `bosun_core::LayoutNode`：
//! 这里只负责把两者算出的矩形摆上去，探针改宽度与用户拖分隔条走同一条 `set_width`。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bosun_core::settings::{SettingPage, SETTING_DEFS, WORKSPACE_LAYOUT};
use bosun_core::{
    LayoutNode, Location, PaneState, Rect, Session, Settings, ShellLayout, ShellTarget,
    SplitDirection, WindowState, MAX_PANES, SPLITTER_SIZE,
};
use gpui::{
    div, px, AnyElement, AppContext, Context, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Point, Pixels, Render,
    SharedString, Styled, Subscription, Window,
};
use serde_json::{json, Value};

use bosun_win::window_chrome::CaptionPart;

use bosun_preview::webview::{RectPx, WebViewConfig, WebViewHost};

use crate::file_panel::{self, FilePanel, PanelInit, PanelMetrics};
use crate::palette::{self, Entry as PaletteEntry, Palette, PaletteMode};
use crate::shell::{self, SidebarSide};
use crate::window_page::{self, WindowPage};
use crate::workspaces::{self, Workspace, WorkspaceAppearance, WorkspaceTheme, Workspaces};
use crate::{status_bar, theme, titlebar};
use crate::theme::MaterialSurface;

/// 面板可见时"无活动"的销毁阈值（需求：5 分钟）。
const PREVIEW_VISIBLE_IDLE: Duration = Duration::from_secs(300);
/// 面板不可见 / 窗口最小化时的销毁阈值（需求：1 分钟）。
const PREVIEW_HIDDEN_IDLE: Duration = Duration::from_secs(60);
/// selection 消息最多带多少项。页面 info 段只显示 12 行，多出来的意义在"还有 N 项"；
/// 上限是为了避免"全选 10 万项"时把整张表序列化进 PostWebMessage。
const PREVIEW_SELECTION_LIMIT: usize = 200;
/// 选择集签名只看前多少项：签名每帧都要算，不能把整个选中集拼成字符串。
const PREVIEW_SIGNATURE_ITEMS: usize = 32;

#[path = "pane_splitter.rs"]
mod pane_splitter;

/// 分隔条拖动中的状态。起点记的是指针位置而不是"已拖了多少"：越过阈值后窗格
/// 立刻贴住指针，不会出现拖了 40px 才开始动、位置却对不上的错位感。
struct ShellDrag {
    target: ShellTarget,
    start: Point<Pixels>,
    start_size: f64,
}

/// 主视图。
pub(crate) enum ScrollDrag {
    Pane(String),
    Navigation { handle: gpui::ScrollHandle, grab: f32 },
}

struct FileDragSources {
    token: (usize, usize),
    payload: std::sync::Arc<bosun_win::drag_drop::DropSources>,
}

pub struct RootView {
    pub(crate) batch_renames: std::collections::HashMap<u64, gpui::Entity<crate::batch_rename::Page>>,
    pub(crate) compare_pages: std::collections::HashMap<u64, gpui::Entity<crate::compare::Page>>,
    pub(crate) archive_pages: std::collections::HashMap<u64, gpui::Entity<crate::archive::Page>>,
    pub(crate) downloads: gpui::Entity<crate::downloads::Service>,
    pub(crate) download_clipboard: crate::download_clipboard::Controller,
    download_pages: std::collections::HashMap<String, gpui::Entity<crate::downloads::Page>>,
    pub(crate) env_vars: Option<gpui::Entity<crate::env_vars::Page>>,
    pub(crate) context_menu_manager: Option<gpui::Entity<crate::context_menu_manager::Page>>,
    /// 环境变量删除确认的模态弹窗（独立 HWND，亚克力材质位于其后）。
    pub(crate) env_confirm_window: Option<gpui::AnyWindowHandle>,
    pub(crate) env_confirm_owner: Option<isize>,
    pub(crate) env_confirm_acrylic: Option<bool>,
    pub(crate) scroll_drag: Option<ScrollDrag>,
    hovered_file_pane: Option<String>,
    hovered_archive: Option<u64>,
    file_drag_sources: Option<FileDragSources>,
    file_drag_keys_running: bool,
    native_file_drop_installed: bool,
    /// 窗口标题（M0 固定 "Bosun"）。
    title: SharedString,
    /// `--path` 生效后的数据目录，状态栏与探针 state 共用同一份。
    data_dir: SharedString,
    /// Mica 是否真的被 DWM 接受（不是"设置里开着"）。
    pub(crate) backdrop: crate::backdrop::Backdrop,
    glow_inactive: crate::motion::Reveal,
    /// 每个窗格一份文件列表状态。按 pane id 索引，布局树里只存 id。
    pub(crate) panes: BTreeMap<String, FilePanel>,
    pub(crate) workspace_band: Option<file_panel::split_band::WorkspaceBand>,
    /// 中央区的分栏树（ADR 0006），叶子是窗格 id。
    layout: LayoutNode,
    center_area: Option<Rect>,
    active_pane: String,
    workspace_empty: bool,
    closed_tabs: Vec<bosun_core::TabState>,
    workspaces: Workspaces,
    /// 左右侧栏 + 下栏的宽度/可见性/页签。
    pub(crate) shell: ShellLayout,
    /// 下栏"输出"页签的数据源：最近的状态消息，最新在末尾，最多保留 200 行。
    pub(crate) output: Vec<String>,
    /// 命令面板（None = 关闭）。
    pub(crate) palette: Option<Palette>,
    pub(crate) crumb_menu: Option<crate::file_panel::address_bar::CrumbMenu>,
    window_page: Option<WindowPage>,
    language_picker: Option<crate::language_picker::Picker>,
    window_page_focus: gpui::FocusHandle,
    pub(crate) shell_focus: [gpui::FocusHandle; 3],
    pub(crate) file_menu: Option<file_panel::file_menu::FileMenu>,
    /// 已经结束逻辑生命周期、仍在播放退场动画的菜单显示快照。
    pub(crate) closing_file_menu: Option<file_panel::file_menu::FileMenu>,
    pub(crate) prepared_file_menu: Option<file_panel::file_menu::PreparedFileMenu>,
    /// 左侧栏的快捷导航（目录树 / 快速访问 / 此电脑三个视图 + 滚动与固定项）。
    pub(crate) left: crate::left_sidebar::LeftSidebar,
    pub(crate) git_workspace: crate::git_workspace::Workspace,
    /// 回收站页签的数据源。回收站是**中央区页签**（location recycle:），
    /// 状态挂在这里：多个 recycle: 页签共用一份，与资源管理器同一语义。
    pub(crate) recycle: crate::recycle_view::RecycleState,
    /// M5a：各项设置（扁平点号键，与 settings.json 一一对应）。
    pub(crate) settings: Settings,
    /// settings.json 的落盘路径（None = 只读内存，不写盘）。
    settings_file: Option<PathBuf>,
    /// 上一次写进去的内容：内容没变就不重复写（滚动/选中每 150ms 会走一次落盘）。
    settings_saved: Settings,
    pub(crate) updates: crate::updates::Updates,
    /// 独立设置窗口。
    settings_window: Option<gpui::WindowHandle<crate::settings_window::SettingsWindow>>,
    settings_page: SettingPage,
    settings_opening: bool,
    settings_request: u64,
    applied_theme: Option<(Option<bool>, bool)>,
    /// 上一帧看到的各窗格状态栏文案：变了才往 output 追加一行，避免轮询刷屏。
    last_status: BTreeMap<String, Option<String>>,
    /// 完成消息只消费一次，所有窗格共享同一批结果。
    io_results: std::sync::mpsc::Receiver<bosun_win::file_ops::OpResult>,
    pub(crate) pending_undo: Vec<bosun_win::undo_ops::UndoOutcome>,
    /// 已提醒过的“引擎启动 60 秒无信号”的 opId；同一次操作只浮一次错误 toast。
    engine_watch_warned_op: Option<u64>,
    /// 当前文件夹大小计算 jobId（取消命令用；完成/取消后清掉）。
    folder_size_job: Option<u64>,
    shell_drag: Option<ShellDrag>,
    pane_drag: Option<pane_splitter::PaneDrag>,
    /// 布局/外壳/页签变化：下一帧节流落盘。
    dirty: bool,
    /// 首帧把焦点交给活动窗格的列表：没有焦点元素时 GPUI 不会把按键派发到 root，
    /// Ctrl+B / Ctrl+J / Ctrl+Shift+P 这些全局快捷键就永远收不到。
    focus_initialized: bool,
    /// `None` = 不读写会话（`--path` 隔离模式且没有 `--session-dir`）。
    pub(crate) session_file: Option<PathBuf>,
    folder_views: crate::folder_views::SharedFolderViews,
    /// 最近一帧的窗口几何（逻辑像素），会话保存用。
    pub(crate) geometry: WindowState,
    last_saved: Instant,
    /// 空白单击的延迟清除：只清一个窗格，250ms 后才执行。
    /// 双击空白会先作废它（Qt 的 pendingBlankPaneId / blankClickConsumed）。
    pending_blank_clear: Option<(String, u64)>,
    /// 刚刚处理过双击空白：紧随其后的那次 release 不要再排一次单击。
    blank_click_consumed: bool,
    /// 框选自动滚动的节拍器归属（哪个窗格在滚）与代号。
    band_scroll_pane: Option<String>,
    band_scroll_generation: u64,
    /// 平滑滚动 / 滚动条淡出的 16ms 节拍器归属与代号。
    scroll_ticker_pane: Option<String>,
    scroll_ticker_generation: u64,
    /// 状态提示 toast（None = 没有）。footer 旁边浮出，2800ms 自动消失。
    toast: Option<crate::status_bar::Toast>,
    pub(crate) hash: crate::file_hash::HashController,
    pub(crate) stash: crate::stash::Stash,
    toast_generation: u64,
    /// 首帧渲染时刻：侧栏宽度的 700ms 门从这里起算（Qt 的 sidebarWidthReady）。
    ///
    /// 为什么需要它：首帧时的宽度是「布局引擎给的最小值」，那时候写盘会把最窄宽度
    /// 当成用户拖动结果，从此锁死（Qt 踩过，见 audit 踩坑表）。
    first_frame_at: Option<Instant>,
    /// 已确认的外壳尺寸。宽度门未开或正在拖分隔条时，落盘沿用这些尺寸。
    shell_saved: ShellLayout,
    left_reveal: crate::motion::Reveal,
    right_reveal: crate::motion::Reveal,
    bottom_reveal: crate::motion::Reveal,
    pane_motion: crate::motion::PaneMotion,
    departing_last_tab: Option<(String, Instant)>,
    departing_pane_titles: BTreeMap<String, String>,
    pub(crate) workspace_strip: crate::motion::TabStrip,
    /// 当前宽度是否已经写进会话（探针 state.widthWritten）。
    width_written: bool,
    /// 拖动停手 400ms 后落盘的约期。拖动中每帧只改内存，停手才写一次。
    shell_commit_at: Option<Instant>,
    /// 约期代号：新一次拖动让旧约作废（否则旧约会在新拖动中途落盘）。
    shell_commit_generation: u64,
    /// caption 悬停（None/Min/Max/Close）。NC 区收不到 enter/leave，靠 60ms 采样。
    caption_hover: CaptionPart,
    /// 探针强制值：Some 时不再跟随真实光标（截图验收用，不注入鼠标）。
    caption_hover_forced: Option<CaptionPart>,
    /// 关闭过渡：起点。None = 没在关（首次 close 被拦下后置 Some）。
    closing: Option<Instant>,
    /// 关闭淡出进度 0..1（整棵内容树按它调 opacity）。
    close_progress: f32,
    /// M4 spike：右侧栏的 WebView2 预览面。None = 没创建（面板收起 / 还没首帧）。
    /// 它不是 GPUI 元素，而是一个真实子窗口；几何每帧由 sync_preview 推给 WebView 线程。
    pub(crate) preview: Option<WebViewHost>,
    viewers: std::collections::BTreeMap<(String, String), WebViewHost>,
    viewer_spares: Vec<WebViewHost>,
    preview_spare: Option<WebViewHost>,
    editor_warmup_enabled: bool,
    tool_warmup_pending: bool,
    directory_watch: crate::directory_watch::DirectoryWatch,
    /// 探针显式销毁后挂起自动重建：否则下一帧 render 会立刻把预览面重新创建回来，
    /// "销毁"就永远观察不到（第一次实测就是这样：destroy 返回时新实例已经在加载了）。
    preview_suspended: bool,
    preview_ready: bool,
    /// M4：最近一次下发的选择集（重建后原样重放给页面）。
    preview_items: Value,
    preview_paths: Vec<String>,
    pub(crate) archive_preview: Option<crate::archive::ArchivePreview>,
    pub(crate) archive_summary: Option<(u64, usize, usize, u64)>,
    preview_index: usize,
    preview_kind: String,
    /// 选择集 revision：变了才重新下发（每帧比对签名，不是每帧序列化）。
    preview_revision: u64,
    /// 宿主已经拿到的 revision（0 = 新宿主还没拿到，需要重放）。
    preview_pushed_revision: u64,
    /// 选择集签名（活动窗格的真值）。签名不变 = 集合没变。
    preview_signature: u64,
    /// 探针 webSelection 强制下发的选择集：为 true 时不要被活动窗格的选择覆盖。
    /// 值里存着"注入时的活动窗格签名"，真实选中集一变就自动失效。
    preview_forced_selection: Option<u64>,
    /// 最近一次"真的有活动"的时刻（页面消息/按键、选择集变化）。
    preview_last_activity: Instant,
    /// 面板开始不可见（被覆盖层压住 / 窗口最小化）的时刻。None = 当前可见。
    preview_off_since: Option<Instant>,
    /// 最近一次空闲销毁：时刻 + 原因（探针 lastIdleDestroy）。
    preview_idle_destroy: Option<(Instant, String)>,
    /// 空闲销毁之后挂起自动重建，直到出现新的预览需求。
    preview_await_activity: bool,
    /// 上一帧面板是否 active：false → true 是"重新需要预览"的信号。
    preview_was_active: bool,
    /// 左侧固定项 + 快速访问的绝对路径（白名单的静态部分）。构造时查一次，
    /// 不能每帧去问 Shell（每个 SHGetKnownFolderPath 都是注册表访问）。
    preview_static_roots: Vec<String>,
    _quit_subscription: Subscription,
}

impl RootView {
    pub fn new(
        title: SharedString,
        data_dir: SharedString,
        session: Session,
        session_file: Option<PathBuf>,
        settings: Settings,
        settings_file: Option<PathBuf>,
        session_restored: bool,
        updates_allowed: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        bosun_win::shell_icons::init_thumbnail_disk_cache(std::path::Path::new(data_dir.as_ref()));
        bosun_win::folder_size::init(std::path::Path::new(data_dir.as_ref()));
        let safe_copy_recovery = bosun_win::file_ops::init_safe_copy_journal(std::path::Path::new(data_dir.as_ref()));
        let stash = crate::stash::Stash::open(PathBuf::from(data_dir.as_ref()).join("stash.json"));
        let mut session = session.normalized();
        if let Some(dir) = session_file.as_deref().and_then(|file| file.parent()) {
            let dir = dir.join("interrupted-transfers");
            cx.spawn(async move |root, cx| {
                cx.background_spawn(async move { bosun_win::file_ops::recovery::init(dir) }).await;
                if !bosun_win::file_ops::recovery::interrupted().is_empty() {
                    let _ = root.update(cx, |root, cx| root.show_toast(
                        crate::tr_src!("root", "上次传输中断，请在任务中心核对目标文件"), crate::status_bar::ToastKind::Error, cx));
                }
            }).detach();
        }
        // 旧会话的精确右栏宽度保存在 shell.json，迁移时一并读入。
        if let Some(width) = session_file.as_deref().and_then(read_shell_sidecar) {
            session.shell.right.width = width;
        }
        let (workspaces, has_workspaces) = Workspaces::load(session_file.as_deref(), &session);
        if has_workspaces {
            session = workspaces::restored_session(&workspaces.current().session);
        }
        let settings = settings.normalized();
        workspaces.apply_locale(&settings);
        let folder_views = crate::folder_views::FolderViews::open(session_file.as_deref());
        let panes = Self::panels_from_session(
            &session, &settings, &folder_views, session_restored || has_workspaces, cx,
        );
        let active_pane = if panes.contains_key(&session.active_pane) {
            session.active_pane.clone()
        } else {
            panes.keys().next().cloned().unwrap_or_else(|| "p1".to_string())
        };

        // 后台枚举的批次与图标结果都要在主线程落地：GPUI 空闲帧约 33ms，这里在有活干时
        // 15ms 轮询一次，拿到就 notify；枚举和图标都闲下来时降到 200ms，避免空转。
        // 所有窗格共用一条轮询循环：每只窗格各自有枚举与图标线程，但唤醒节奏一致。
        cx.spawn(async move |this, cx| loop {
            let busy = match this.update(cx, |root, _| root.any_busy()) {
                Ok(busy) => busy,
                Err(_) => break,
            };
            let delay = if busy { 15 } else { 200 };
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            if this
                .update(cx, |root, cx| root.poll_all(cx))
                .is_err()
            {
                break;
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(750)).await;
            let _ = this.update(cx, |root, cx| {
                root.tool_warmup_pending = true;
                cx.notify();
            });
        }).detach();

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            let _ = this.update(cx, |root, cx| {
                root.editor_warmup_enabled = true;
                cx.notify();
            });
        }).detach();

        cx.background_spawn(async { bosun_archive::clean_stale_scratch() }).detach();
        let (directory_watch, mut file_events) = crate::directory_watch::DirectoryWatch::new();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while file_events.next().await.is_some() {
                cx.background_executor().timer(Duration::from_millis(90)).await;
                while file_events.try_recv().is_ok() {}
                if this.update(cx, |root, cx| root.apply_disk_changes(cx)).is_err() {
                    break;
                }
            }
        }).detach();

        let quit_subscription = cx.on_app_quit(|root, _cx| {
            root.save_session();
            async {}
        });

        // 左栏要在 session 被读走之前构造：它的视图来自 session.shell.left.view，
        // 侧车路径来自 session_file。驱动器查询在这里就开始后台跑，首帧就有数据。
        let mut left = crate::left_sidebar::LeftSidebar::new(
            &session.shell.left.view,
            session_file.as_deref(),
            std::path::Path::new(data_dir.as_ref()),
        );
        if let Some(panel) = panes.get(&active_pane) {
            if left.link_tree && left.tree.set_current(panel.location()) && !left.tree.current().is_empty() {
                left.mark_reveal();
            }
        }

        // 外壳的「已落盘真值」要在 move 进结构体之前抄一份：宽度门未开时写盘用的就是它。
        let session_shell_saved = session.shell.clone();

        // 预览白名单的静态部分：快速访问六个标准目录 + 左栏固定项。
        // 放在构造期查一次：SHGetKnownFolderPath 是注册表访问，每帧调 6 次太贵；
        // 固定项只在用户 pin/unpin 时变，那之后由 preview_allowed_roots 现取 tree.pinned()。
        let places = bosun_win::places::quick_access_map();
        let download_destination = if session_file.is_none() {
            Some(PathBuf::from(data_dir.as_ref()))
        } else {
            places.iter().find(|(key, _)| *key == "downloads").map(|(_, path)| PathBuf::from(path))
        };
        let download_store = PathBuf::from(data_dir.as_ref()).join("downloads");
        let mut forbidden = vec![PathBuf::from(data_dir.as_ref()).join("updates"), download_store.clone()];
        if let Some(install) = std::env::current_exe().ok().and_then(|path| path.parent().map(PathBuf::from)) {
            forbidden.push(install);
        }
        let mut preview_static_roots: Vec<String> = places
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        for path in left.tree.pinned() {
            if !preview_static_roots.contains(path) {
                preview_static_roots.push(path.clone());
            }
        }
        Self {
            title,
            data_dir,
            backdrop: Default::default(),
            glow_inactive: Default::default(),
            scroll_drag: None,
            hovered_file_pane: None,
            hovered_archive: None,
            file_drag_sources: None,
            file_drag_keys_running: false,
            native_file_drop_installed: false,
            panes,
            layout: session.layout,
            center_area: None,
            active_pane,
            workspace_empty: session.workspace_empty,
            closed_tabs: Vec::new(),
            workspaces,
            shell: session.shell,
            output: safe_copy_recovery,
            palette: None,
            crumb_menu: None,
            window_page: None,
            language_picker: None,
            window_page_focus: cx.focus_handle(),
            shell_focus: std::array::from_fn(|_| cx.focus_handle()),
            file_menu: None,
            closing_file_menu: None,
            prepared_file_menu: None,
            left,
            git_workspace: crate::git_workspace::Workspace::new(cx),
            recycle: crate::recycle_view::RecycleState::new(),
            settings_saved: settings.clone(),
            updates: crate::updates::Updates::new(updates_allowed),
            settings,
            settings_file,
            settings_window: None,
            settings_page: SettingPage::Appearance,
            settings_opening: false,
            settings_request: 0,
            applied_theme: None,
            last_status: BTreeMap::new(),
            io_results: bosun_win::file_ops::subscribe_results(),
            batch_renames: Default::default(),
            compare_pages: Default::default(),
            archive_pages: Default::default(),
            downloads: cx.new(|_| crate::downloads::Service::new(download_destination, forbidden, download_store)),
            download_clipboard: Default::default(),
            download_pages: Default::default(),
            env_vars: None,
            context_menu_manager: None,
            hash: crate::file_hash::HashController::default(),
            stash,
            env_confirm_window: None,
            env_confirm_owner: None,
            env_confirm_acrylic: None,
            pending_undo: Vec::new(),
            engine_watch_warned_op: None,
            folder_size_job: None,
            shell_drag: None,
            pane_drag: None,
            dirty: false,
            focus_initialized: false,
            session_file,
            folder_views,
            geometry: WindowState::default(),
            last_saved: Instant::now() - Duration::from_secs(1),
            pending_blank_clear: None,
            blank_click_consumed: false,
            band_scroll_pane: None,
            workspace_band: None,
            band_scroll_generation: 0,
            scroll_ticker_pane: None,
            scroll_ticker_generation: 0,
            toast: None,
            toast_generation: 0,
            first_frame_at: None,
            shell_saved: session_shell_saved,
            left_reveal: Default::default(),
            right_reveal: Default::default(),
            bottom_reveal: Default::default(),
            pane_motion: Default::default(),
            departing_last_tab: None,
            departing_pane_titles: BTreeMap::new(),
            workspace_strip: Default::default(),
            width_written: false,
            shell_commit_at: None,
            shell_commit_generation: 0,
            caption_hover: CaptionPart::None,
            caption_hover_forced: None,
            closing: None,
            close_progress: 0.0,
            preview: None,
            viewers: Default::default(),
            viewer_spares: Vec::new(),
            preview_spare: None,
            editor_warmup_enabled: false,
            tool_warmup_pending: false,
            directory_watch,
            preview_suspended: false,
            preview_ready: false,
            preview_items: json!([]),
            preview_paths: Vec::new(),
            archive_preview: None,
            archive_summary: None,
            preview_index: 0,
            preview_kind: String::new(),
            preview_revision: 0,
            preview_pushed_revision: 0,
            preview_signature: u64::MAX,
            preview_forced_selection: None,
            preview_last_activity: Instant::now(),
            preview_off_since: None,
            preview_idle_destroy: None,
            preview_await_activity: false,
            preview_was_active: false,
            preview_static_roots,
            _quit_subscription: quit_subscription,
        }
    }

    pub fn set_material(&mut self, backdrop: crate::backdrop::Backdrop, cx: &mut Context<Self>) {
        self.backdrop = backdrop;
        self.refresh_settings_window(cx);
        cx.notify();
    }

    pub fn mica(&self) -> bool {
        self.backdrop != crate::backdrop::Backdrop::Solid
    }

    pub fn data_dir(&self) -> SharedString {
        self.data_dir.clone()
    }

    // ---- M4 spike：右侧栏的 WebView2 预览面 ------------------------------------
    //
    // 预览面是 SubWindow（真实 HWND），不是 GPUI 元素：GPUI 只负责给出「它该占哪块
    // 矩形」。矩形与 render 里的布局用同一份宽度真值算，避免侧栏拖动时两边各说各话。
    // 坐标系是 GPUI 顶层窗口的客户区，单位物理像素（WebView2 的 BoundsMode 已设为
    // RAW_PIXELS，见 bosun-preview::webview 的注释）。

    /// 预览面的目标矩形 + 是否需要挂载 + 是否被覆盖层压住。
    ///
    /// 「被覆盖层压住」必须单独区分：命令面板/设置窗口是 GPUI 的 DComp 内容，
    /// 而 WebView2 是**子窗口**，DComp 内容永远盖不住子窗口。所以覆盖层打开时
    /// 只能把预览面隐藏，否则会看到设置窗口被预览面咬掉一块。
    fn preview_geometry(
        &self,
        window: &Window,
        total_width: f32,
        content_height: f32,
    ) -> (RectPx, f32, bool, bool) {
        let scale = window.scale_factor();
        let widths = shell::sidebar_widths(
            SidebarSide::Right,
            true,
            self.shell.right.width as f32,
            total_width,
        );
        let header = f32::from(theme::shell_header_height());
        // 原生子窗口始终按最终尺寸排版，展开动画由 GPUI 绘制。
        let width = widths.preferred;
        let height = (content_height - header).max(0.0);
        let x = total_width - theme::SHELL_RAIL_WIDTH - width;
        let y = theme::TITLEBAR_HEIGHT + header;
        let height = window_page::preview_height(self, window, x + width, y, height);
        let rect = RectPx::new(x, y, width, height, scale);
        let active = self.right_reveal.value > 0.
            && self.shell.right.view.as_str() == "preview"
            && width > 1.0
            && height > 1.0
            && !rect.is_empty();
        let covered = self.palette.is_some()
            || self.window_page.is_some() || bosun_win::file_ops::conflict().is_some()
            || self.closing.is_some()
            || self.close_progress > 0.0;
        (rect, scale, active, covered)
    }

    /// 每帧把几何、可见性、白名单、选择集推给 WebView 线程，并执行空闲销毁。
    ///
    /// 保留最近打开的宿主，以便切回预览时直接复用。隐藏超过一分钟或
    /// 可见且五分钟没有活动时释放，直到选择变化或工具窗格再次打开。
    fn sync_preview(
        &mut self,
        window: &mut Window,
        total_width: f32,
        content_height: f32,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let modal = self.window_page.is_some() || bosun_win::file_ops::conflict().is_some();
        let (rect, scale, active, covered) =
            self.preview_geometry(window, total_width, content_height);
        // 最小化必须单独判：GPUI 的 is_visible 在最小化时仍可能为 true（WS_VISIBLE 还在），
        // 只有 IsIconic 才是真值。
        let minimized = bosun_win::host_window::hwnd_of(window)
            .map(bosun_win::host_window::is_minimized)
            .unwrap_or(false);
        let visible = active && !covered && !minimized;

        // 1) 选择集变化 = 新的预览需求。
        self.sync_archive_preview(cx);
        let panel_signature = self.preview_panel_signature();
        let forced_active = self.preview_forced_selection == Some(panel_signature);
        let selection_changed = if forced_active {
            false
        } else {
            if self.preview_forced_selection.is_some() {
                // 探针强制下发的那份已经过期：真实选中集变了。
                self.preview_forced_selection = None;
            }
            panel_signature != self.preview_signature
        };
        if selection_changed {
            self.refresh_preview_selection(panel_signature);
            self.preview_last_activity = now;
            self.preview_await_activity = false;
        }

        // 2) 页面活动（收发的消息、页面里的按键）也算活动。
        let page_active = self
            .preview
            .as_mut()
            .map(|host| host.take_activity())
            .unwrap_or(false);
        if page_active {
            self.preview_last_activity = now;
        }

        // 3) 页面发回的 webCommand：剪贴板 / Shell 只能在 UI 线程做。
        let commands = self
            .preview
            .as_ref()
            .map(|host| host.take_page_commands())
            .unwrap_or_default();
        for command in commands {
            let name = command
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let paths: Vec<String> = command
                .get("paths")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            // 临时解包文件只用于展示，不交给 Shell 或可写的中央编辑器。
            if self.archive_preview.is_some() || paths.is_empty() || paths.iter().any(|path| !self.preview_paths.contains(path)) {
                continue;
            }
            if name == "view" {
                self.view_item(&paths[0], cx);
                continue;
            }
            match self.web_command(&name, &paths) {
                Ok(result) => {
                    let summary = result
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    self.output.push(crate::tr_src_args!("root", "预览命令 {name}：{summary}", "预览命令 {name}：{summary}", &[("name", &(name)), ("summary", &(summary))]));
                    self.show_toast(summary, crate::status_bar::ToastKind::Success, cx);
                }
                Err(err) => {
                    self.output.push(crate::tr_src_args!("root", "预览命令失败 {name}：{err}", "预览命令失败 {name}：{err}", &[("name", &(name)), ("err", &(err))]));
                    self.show_toast(err, crate::status_bar::ToastKind::Error, cx);
                }
            }
        }

        // 3b) 页面拦下的主窗快捷键：焦点先回列表，再用主窗同一条快捷键逻辑重放。
        // 为什么必须回焦：GPUI 的快捷键处理挂在窗口/焦点树上，焦点还在 WebView2 的
        // 子窗口上时按键根本到不了 root（spike 的"焦点归属"结论）。
        let forwarded = self
            .preview
            .as_ref()
            .map(|host| host.take_forwarded_keys())
            .unwrap_or_default();
        for forward in forwarded.into_iter().filter(|_| !modal) {
            if let Some(host) = self.preview.as_ref() {
                bosun_win::host_window::focus_window(host.host_hwnd());
            }
            self.focus_active_list(window, cx);
            let modifiers = Modifiers {
                control: forward.control,
                shift: forward.shift,
                alt: forward.alt,
                ..Modifiers::default()
            };
            if crate::file_panel::is_file_shortcut(&forward.key, modifiers) {
                let event = KeyDownEvent {
                    keystroke: gpui::Keystroke { key: forward.key, modifiers, key_char: None },
                    is_held: false,
                    prefer_character_input: false,
                };
                self.active_panel_mut().list_key_down(&event, false, window, cx);
            } else if self.handle_shortcut_keys(&forward.key, modifiers, window, cx) {
                cx.notify();
            }
        }

        let warmup = std::mem::take(&mut self.tool_warmup_pending);
        if visible {
            self.preview_off_since = None;
        } else {
            self.preview_off_since.get_or_insert(now);
            if let Some(host) = self.preview.as_mut() {
                host.sync(rect, scale, false);
            }
        }
        if active && !self.preview_was_active {
            self.preview_await_activity = false;
            self.preview_last_activity = now;
        }
        self.preview_was_active = active;

        // 5) 空闲销毁。可见看"无活动 5 分钟"，不可见看"不可见 1 分钟"。
        let (idle_for, limit, reason) = match (visible, self.preview_off_since) {
            (true, _) => (
                now.saturating_duration_since(self.preview_last_activity),
                PREVIEW_VISIBLE_IDLE,
                "visible-idle",
            ),
            (false, Some(since)) => (
                now.saturating_duration_since(since),
                PREVIEW_HIDDEN_IDLE,
                if minimized { "minimized" } else { "hidden" },
            ),
            (false, None) => (Duration::ZERO, PREVIEW_HIDDEN_IDLE, "hidden"),
        };
        if idle_for >= limit && self.preview.is_some() {
            self.destroy_preview_idle(reason, idle_for);
        }

        // 6) 挂起中不重建（探针 destroy / 空闲销毁之后都停在这里）。
        if self.preview_suspended || self.preview_await_activity
            || (!visible && !(warmup && !minimized && !covered))
        {
            return;
        }

        // 7) 重建 / 几何 / 白名单 / 选择集。
        if self.preview.as_ref().is_some_and(|host| !host.is_alive()) {
            self.preview = None;
        }
        if self.preview.is_none() {
            let Some(hwnd) = bosun_win::host_window::hwnd_of(window) else {
                return;
            };
            let config = WebViewConfig {
                // 用户数据放测试/数据目录下：绝不写用户真实的 Edge profile。
                user_data_dir: PathBuf::from(self.data_dir.as_ref()).join("webview2"),
                url: bosun_preview::webview::DEFAULT_URL.to_string(),
                viewer_path: None,
                warm_editor: false,
                dark_mode: self.theme_override(),
                diff: None,
            };
            let initial_rect = if visible { rect.parked() } else { RectPx::default() };
            self.preview = Some(WebViewHost::spawn(hwnd, initial_rect, scale, config));
            // 新宿主手里没有任何选择集：下一次必然重放。
            self.preview_pushed_revision = 0;
        }
        let roots = self.preview_allowed_roots();
        let motion_ms = if cx.reduce_motion() { 0 } else { self.motion_pace().duration(120.).as_millis() as u32 };
        let escape = match self.preview.as_mut() {
            Some(host) => {
                // 初始化和展开期间在父窗口裁剪区外合成，避免暴露窄条或空白首帧。
                let present = self.shell.right.visible && self.right_reveal.value >= 1.
                    && host.preview_painted();
                host.sync(if visible && !present { rect.parked() } else { rect }, scale, visible);
                host.set_motion_duration(motion_ms);
                host.set_allowed_roots(roots);
                if self.preview_pushed_revision != self.preview_revision {
                    host.set_selection(
                        &self.preview_items,
                        &self.preview_paths,
                        self.preview_index,
                        &self.preview_kind,
                    );
                    self.preview_pushed_revision = self.preview_revision;
                }
                host.take_escape()
            }
            None => false,
        };
        if escape && !modal {
            // Esc 离开页面：先把系统焦点还给 GPUI 的顶层窗口，再把 GPUI 内部焦点
            // 交给活动窗格的列表。只做后者的话键盘仍然落在 WebView2 的子窗口上。
            if let Some(host) = self.preview.as_ref() {
                bosun_win::host_window::focus_window(host.host_hwnd());
            }
            self.focus_active_list(window, cx);
            cx.notify();
        }
    }

    /// 活动窗格选中集的**签名**：每帧都要算，所以不能把整个选中集拼成字符串。
    /// 取项数 + 当前行 + 选中字节数 + 前 32 条路径与大小。
    fn preview_panel_signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let model = &self.active_panel().model;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        if self.active_panel().location().starts_with("archive:") {
            self.active_panel().location().hash(&mut hasher);
            self.archive_preview.as_ref().and_then(|p| p.path()).hash(&mut hasher);
            self.archive_summary.hash(&mut hasher);
            return hasher.finish();
        }
        model.selected_count().hash(&mut hasher);
        model.current_row().hash(&mut hasher);
        model.selected_bytes().hash(&mut hasher);
        for row in model.selected_rows(PREVIEW_SIGNATURE_ITEMS) {
            if let Some(entry) = model.entry_at(row) {
                entry.path.hash(&mut hasher);
                entry.size.hash(&mut hasher);
                entry.modified.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// 从活动窗格取一份完整的 selection 快照（只在签名变化时调用）。
    fn refresh_preview_selection(&mut self, signature: u64) {
        let (items, paths, index, kind) = if self.active_panel().location().starts_with("archive:") {
            if let Some((_, total, folders, bytes)) = self.archive_summary {
                (json!([{"archiveSummary":true,"selectionTotal":total,"selectionBytes":bytes,"folders":folders}]),
                    Vec::new(), 0, String::new())
            } else if let Some((preview, path)) = self.archive_preview.as_ref().and_then(|p| p.path().map(|path| (p, path))) {
                let name = std::path::Path::new(path).file_name().unwrap_or_default().to_string_lossy();
                let kind = bosun_preview::route::kind_for(&name);
                let entry = preview.entry();
                (json!([{"path":path,"name":name,"size":entry.size,"kind":kind,"archiveMember":entry.name}]),
                    vec![path.to_owned()], 0, kind.to_owned())
            } else {
                (json!([]), Vec::new(), 0, String::new())
            }
        } else {
            let model = &self.active_panel().model;
            let mut rows = model.selected_rows(PREVIEW_SELECTION_LIMIT);
            if rows.len() == PREVIEW_SELECTION_LIMIT {
                if let Some(row) = model.current_row().filter(|&row| model.is_selected_row(row) && !rows.contains(&row)) {
                    rows[PREVIEW_SELECTION_LIMIT - 1] = row;
                }
            }
            let mut items = Vec::with_capacity(rows.len());
            let mut paths = Vec::with_capacity(rows.len());
            for row in &rows {
                let Some(entry) = model.entry_at(*row) else {
                    continue;
                };
                let path = entry.path.to_string();
                // kind 由宿主算一份（页面也会自己算），"文件夹"必须靠目录标记而不是扩展名。
                let kind = if entry.is_dir() {
                    "folder"
                } else {
                    bosun_preview::route::kind_for(&entry.name)
                };
                items.push(json!({
                    "path": path,
                    "name": entry.name.to_string(),
                    "size": entry.size,
                    "kind": kind,
                    "modified": entry.modified_text(),
                }));
                paths.push(path);
            }
            if model.selected_count() > rows.len() && rows.len() == PREVIEW_SELECTION_LIMIT {
                let count = model.visible_selected_count();
                if count > rows.len() {
                    items[0]["selectionTotal"] = json!(count);
                    if count == model.selected_count() {
                        items[0]["selectionBytes"] = json!(model.selected_bytes());
                    }
                }
            }
            let index = model
                .current_row()
                .and_then(|current| rows.iter().position(|row| *row == current))
                .unwrap_or(0);
            let kind = items
                .first()
                .and_then(|item| item.get("kind"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            (Value::Array(items), paths, index, kind)
        };
        self.preview_items = items;
        self.preview_paths = paths;
        self.preview_index = index;
        self.preview_kind = kind;
        self.preview_signature = signature;
        self.preview_revision = self.preview_revision.wrapping_add(1);
    }

    /// 路径白名单：当前活动窗格的位置 + 左侧固定项（快速访问 + 用户 pin 的目录）。
    ///
    /// 这是预览唯一允许读磁盘的范围。**不要**在这里加"按需放宽"的兜底
    /// （比如"同盘符都允许"）：那等于把 ADR 0013 的安全边界拆掉。
    fn preview_allowed_roots(&self) -> Vec<String> {
        if self.archive_summary.is_some() { return Vec::new(); }
        // 包内条目仅授权当前解出的单个文件，不授权临时目录。
        if let Some(preview) = &self.archive_preview {
            return preview.path().map(str::to_owned).into_iter().collect();
        }
        let mut roots = self.preview_static_roots.clone();
        for path in self.left.tree.pinned() {
            if !roots.iter().any(|root| root.eq_ignore_ascii_case(path)) {
                roots.push(path.clone());
            }
        }
        if let Ok(Location::Fs(path)) = Location::parse(self.active_panel().location()) {
            let text = path.to_string_lossy().to_string();
            if !roots.iter().any(|root| root.eq_ignore_ascii_case(&text)) {
                roots.push(text);
            }
        }
        roots
    }

    /// 空闲销毁。用快速 destroy（不 join 等 6s）：这是 render 里同步做的，
    /// 线程拆干净与否交给 join_bounded 的上限。
    fn destroy_preview_idle(&mut self, reason: &str, idle_for: Duration) {
        let Some(mut host) = self.preview.take() else {
            return;
        };
        let started = Instant::now();
        host.destroy();
        let elapsed = started.elapsed();
        self.preview_idle_destroy = Some((Instant::now(), reason.to_string()));
        self.preview_await_activity = true;
        self.preview_pushed_revision = 0;
        self.output.push(crate::tr_src_args!("root", "预览面空闲销毁：{reason}（空闲 {}s，{}ms）", "预览面空闲销毁：{reason}（空闲 {arg0}s，{arg1}ms）", &[("reason", &(reason)), ("arg0", &(idle_for.as_secs())), ("arg1", &(elapsed.as_millis()))]));
    }

    pub(crate) fn view_item(&mut self, path: &str, cx: &mut Context<Self>) {
        let path = PathBuf::from(bosun_core::normalize_path(path));
        if !path.is_absolute() {
            self.show_toast(crate::tr_src!("root", "此项目没有可预览的文件路径"), crate::status_bar::ToastKind::Error, cx);
            return;
        }
        if crate::archive::recognized(&path) && !path.is_dir() {
            self.archive_tab(vec![path.to_string_lossy().into_owned()], false, cx);
        } else {
            self.open_viewer(Location::Preview(path), cx);
        }
    }

    pub(crate) fn open_external_files(paths: Vec<String>, cx: &mut Context<Self>) {
        let (send, receive) = futures::channel::oneshot::channel();
        // Shell association and DDE callbacks can pump messages. Keep them out of
        // GPUI's event dispatch and entity updates.
        let worker = std::thread::Builder::new().name("bosun-open-file".into()).spawn(move || {
            let result = paths.iter().try_for_each(|path| bosun_win::shell_open::open(path));
            let _ = send.send(result);
        });
        cx.spawn(async move |root, cx| {
            let result = match worker {
                Ok(_) => receive.await.unwrap_or_else(|_| Err(crate::tr_src!("root", "打开文件的线程意外退出").into())),
                Err(err) => Err(crate::tr_src_args!("root", "无法启动打开文件的线程：{err}", "无法启动打开文件的线程：{err}", &[("err", &(err))])),
            };
            if let Err(err) = result {
                let _ = root.update(cx, |root, cx| root.show_toast(err, crate::status_bar::ToastKind::Error, cx));
            }
        }).detach();
    }

    pub(crate) fn open_viewer(&mut self, location: Location, cx: &mut Context<Self>) {
        let reload = matches!(location, Location::GitDiff(_));
        let location = location.to_uri();
        let pid = self.active_pane.clone();
        let panel = self.panel_for(&pid);
        let existing = (0..panel.tab_count()).find(|&index| panel.tab_location(index) == Some(&location));
        if let Some(index) = existing {
            self.panel_mut_for(&pid).switch_tab(index, cx);
            if reload {
                if let Some(host) = self.viewers.get(&(pid, location)) {
                    host.navigate(bosun_preview::webview::VIEWER_URL);
                }
            }
            self.dirty = true;
        } else if let Err(error) = self.open_location_tab(&location, false, cx) {
            self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
        }
    }

    pub(crate) fn download_page(&mut self, pane: &str, cx: &mut Context<Self>) -> gpui::Entity<crate::downloads::Page> {
        let service = self.downloads.clone();
        let root = cx.weak_entity();
        self.download_pages.entry(pane.to_owned())
            .or_insert_with(|| cx.new(|cx| crate::downloads::Page::new(service, root, cx))).clone()
    }

    pub(crate) fn open_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = Location::Downloads.to_uri();
        if !self.workspace_empty {
            let existing = std::iter::once(self.active_pane.as_str())
                .chain(self.panes.keys().map(String::as_str).filter(|pane| *pane != self.active_pane))
                .find(|pane| (0..self.panel_for(pane).tab_count())
                    .any(|i| self.panel_for(pane).tab_location(i) == Some(&target)))
                .map(str::to_owned);
            if let Some(pane) = existing {
                self.activate_pane(&pane, cx);
            }
        }
        self.open_viewer(Location::Downloads, cx);
        let pane = self.active_pane.clone();
        if self.active_panel().location() == target {
            let page = self.download_page(&pane, cx);
            window.focus(&page.read(cx).focus(), cx);
        }
    }

    /// 确保环境变量页存在；首次打开时创建并按需读取注册表。
    pub(crate) fn env_vars_page(
        &mut self,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<crate::env_vars::Page> {
        if let Some(page) = &self.env_vars {
            return page.clone();
        }
        let root = cx.entity().downgrade();
        let page = cx.new(|cx| crate::env_vars::Page::new(bosun_win::env_vars::Scope::User, root, cx));
        self.env_vars = Some(page.clone());
        page
    }

    /// 左栏「工具 → 环境变量编辑器」入口：打开/切到 env: 页签并保留当前作用域。
    pub(crate) fn open_env_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.env_vars_page(cx);
        self.open_viewer(Location::Environment, cx);
        let handle = page.read(cx).focus_handle();
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(crate) fn context_menu_manager_page(
        &mut self,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<crate::context_menu_manager::Page> {
        self.context_menu_manager
            .get_or_insert_with(|| cx.new(crate::context_menu_manager::Page::new))
            .clone()
    }

    pub(crate) fn open_context_menu_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.context_menu_manager_page(cx);
        self.open_viewer(Location::ContextMenuManager, cx);
        window.focus(&page.read(cx).focus_handle(), cx);
        cx.notify();
    }

    /// 打开/切到 env: 页签并切到指定作用域（调试与 scope 入口）。
    pub fn open_env_vars(
        &mut self,
        scope: bosun_win::env_vars::Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = self.env_vars_page(cx);
        page.update(cx, |page, cx| page.set_scope(scope, cx));
        self.open_viewer(Location::Environment, cx);
        let handle = page.read(cx).focus_handle();
        window.focus(&handle, cx);
        cx.notify();
    }

    /// 环境变量删除确认：独立模态弹窗（亚克力/纯色回退），不画页面内遮罩。
    pub(crate) fn open_env_confirm(
        &mut self,
        name: String,
        scope_label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.env_confirm_window.is_some() {
            self.close_env_confirm(false, cx);
        }
        let Some(owner_hwnd) = bosun_win::host_window::hwnd_of(window) else {
            if let Some(page) = self.env_vars.clone() {
                page.update(cx, |page, cx| {
                    page.confirm = None;
                    cx.notify();
                });
            }
            return;
        };
        let size = gpui::size(px(360.), px(194.));
        let display = window.display(cx);
        let mut bounds = gpui::Bounds::centered_at(window.bounds().center(), size);
        if let Some(display) = display.as_ref() {
            let work = display.visible_bounds();
            bounds.origin.x = bounds
                .origin
                .x
                .clamp(work.left(), (work.right() - bounds.size.width).max(work.left()));
            bounds.origin.y = bounds
                .origin
                .y
                .clamp(work.top(), (work.bottom() - bounds.size.height).max(work.top()));
        }
        let root = cx.weak_entity();
        let view_name = name.clone();
        let material_enabled = self.settings().bool_value("appearance.mica");
        let task = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                display_id: display.map(|display| display.id()),
                titlebar: None,
                kind: gpui::WindowKind::PopUp,
                focus: true,
                show: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            move |window, cx| {
                window.set_background_appearance(gpui::WindowBackgroundAppearance::Opaque);
                cx.new(|cx| crate::env_vars::ConfirmView::new(root, view_name, scope_label, cx))
            },
        );
        cx.spawn(async move |this, cx| match task.await {
            Ok(handle) => {
                let dark = crate::theme::is_dark();
                let acrylic = handle.update(cx, |view, window, cx| {
                    let hwnd = bosun_win::host_window::hwnd_of(window).unwrap_or(0);
                    let mut acrylic = false;
                    if hwnd != 0 {
                        bosun_win::mica::set_dark(hwnd, dark);
                        crate::backdrop::Backdrop::Solid.apply_popup(window, hwnd);
                        acrylic = material_enabled && bosun_win::mica::materials_enabled()
                            && bosun_win::mica::supports_transparent_content(hwnd)
                            && bosun_win::mica::enable_popup_blur(hwnd);
                    }
                    view.set_acrylic(acrylic);
                    if hwnd != 0 {
                        bosun_win::host_window::attach_popup(hwnd, owner_hwnd, true);
                    }
                    bosun_win::host_window::set_enabled(owner_hwnd, false);
                    window.activate_window();
                    window.focus(&view.focus_handle(), cx);
                    acrylic
                }).unwrap_or(false);
                let _ = this.update(cx, |root, cx| {
                    root.env_confirm_window = Some(handle.into());
                    root.env_confirm_owner = Some(owner_hwnd);
                    root.env_confirm_acrylic = Some(acrylic);
                    cx.notify();
                });
            }
            Err(error) => {
                let _ = this.update(cx, |root, cx| {
                    if let Some(page) = root.env_vars.clone() {
                        page.update(cx, |page, cx| {
                            page.confirm = None;
                            cx.notify();
                        });
                    }
                    root.show_toast(
                        error.to_string(),
                        crate::status_bar::ToastKind::Error,
                        cx,
                    );
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub fn env_confirm_hwnd(&self, cx: &mut Context<Self>) -> Option<isize> {
        self.env_confirm_window?
            .update(cx, |_, window, _| bosun_win::host_window::hwnd_of(window))
            .ok()
            .flatten()
    }

    pub fn env_confirm_probe(&self) -> serde_json::Value {
        serde_json::json!({
            "open": self.env_confirm_window.is_some(),
            "acrylic": self.env_confirm_acrylic,
        })
    }

    pub fn probe_env_confirm_finish(
        &mut self,
        confirmed: bool,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        if confirmed && !bosun_win::env_vars::is_test_scope() {
            return Err(crate::tr_src!("root", "仅沙盒测试键允许调试确认删除").into());
        }
        let Some(handle) = self.env_confirm_window else {
            return Err(crate::tr_src!("root", "环境变量确认弹窗未打开").into());
        };
        let Some(view) = handle.downcast::<crate::env_vars::ConfirmView>() else {
            return Err(crate::tr_src!("root", "环境变量确认弹窗类型不匹配").into());
        };
        view.update(cx, |view, window, cx| view.finish(confirmed, window, cx))
            .map_err(|error| error.to_string())?;
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_confirm_cancel(&mut self, cx: &mut Context<Self>) -> Result<serde_json::Value, String> {
        self.close_env_confirm(false, cx);
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_confirm_accept(&mut self, cx: &mut Context<Self>) -> Result<serde_json::Value, String> {
        if !bosun_win::env_vars::is_test_scope() {
            return Err(crate::tr_src!("root", "仅沙盒测试键允许调试确认删除").into());
        }
        self.close_env_confirm(true, cx);
        Ok(serde_json::json!({ "ok": true }))
    }

    pub(crate) fn close_env_confirm(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        self.env_confirm_acrylic = None;
        if let Some(handle) = self.env_confirm_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        if let Some(owner) = self.env_confirm_owner.take() {
            bosun_win::host_window::set_enabled(owner, true);
            bosun_win::host_window::focus_window(owner);
        }
        if let Some(page) = self.env_vars.clone() {
            page.update(cx, |page, cx| {
                if confirmed {
                    page.confirm_delete(cx);
                } else {
                    page.confirm = None;
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    /// 自动验收用的写入草稿入口（不保存到注册表）。
    pub fn probe_env_select(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.env_vars.clone() else {
            return Err(crate::tr_src!("root", "环境变量页尚未打开").into());
        };
        page.update(cx, |page, cx| page.probe_select(name, cx));
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        if !bosun_win::env_vars::is_test_scope() {
            return Err(crate::tr_src!("root", "仅沙盒测试键允许调试保存").into());
        }
        let Some(page) = self.env_vars.clone() else {
            return Err(crate::tr_src!("root", "环境变量页尚未打开").into());
        };
        page.update(cx, |page, cx| page.save(window, cx));
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_confirm_delete(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        if !bosun_win::env_vars::is_test_scope() {
            return Err(crate::tr_src!("root", "仅沙盒测试键允许调试删除").into());
        }
        let Some(page) = self.env_vars.clone() else {
            return Err(crate::tr_src!("root", "环境变量页尚未打开").into());
        };
        page.update(cx, |page, cx| page.probe_confirm_delete(name, cx));
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_sandbox(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        bosun_win::env_vars::set_test_scope(enabled);
        if let Some(page) = self.env_vars.clone() {
            page.update(cx, |page, cx| page.probe_reload(cx));
        }
        Ok(serde_json::json!({ "sandbox": enabled }))
    }

    pub fn probe_env_list(
        &mut self,
        action: &str,
        name: Option<&str>,
        index: Option<usize>,
        value: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        if action == "save" && !bosun_win::env_vars::is_test_scope() {
            return Err(crate::tr_src!("root", "仅沙盒测试键允许调试保存").into());
        }
        let Some(page) = self.env_vars.clone() else {
            return Err(crate::tr_src!("root", "环境变量页尚未打开").into());
        };
        let mut result = Ok(());
        page.update(cx, |page, cx| {
            result = page.probe_list(action, name, index, value, window, cx);
        });
        result?;
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_ask_delete(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.env_vars.clone() else {
            return Err(crate::tr_src!("root", "环境变量页尚未打开").into());
        };
        page.update(cx, |page, cx| page.probe_ask_delete(name, window, cx));
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_confirm(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.env_vars.clone() else {
            return Err(crate::tr_src!("root", "环境变量页尚未打开").into());
        };
        let scope_label = page.read(cx).scope_label();
        page.update(cx, |page, cx| {
            page.confirm = Some(name.to_owned());
            cx.notify();
        });
        self.open_env_confirm(name.to_owned(), scope_label, window, cx);
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_env_draft(
        &mut self,
        new: Option<bool>,
        name: Option<&str>,
        value: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.env_vars.clone() else {
            return Err(crate::tr_src!("root", "环境变量页尚未打开").into());
        };
        page.update(cx, |page, cx| page.probe_draft(new, name, value, cx));
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn env_vars_probe(&self, cx: &gpui::App) -> serde_json::Value {
        self.env_vars
            .as_ref()
            .map(|page| page.read(cx).probe(cx))
            .unwrap_or(serde_json::Value::Null)
    }

    pub(crate) fn viewer_ready(&self, pid: &str, location: &str) -> bool {
        self.viewers.get(&(pid.to_owned(), location.to_owned())).is_some_and(WebViewHost::viewer_content_ready)
    }

    pub(crate) fn viewer_initial_text(&self, pid: &str, location: &str) -> Option<std::sync::Arc<str>> {
        self.viewers.get(&(pid.to_owned(), location.to_owned()))?.initial_text()
    }

    fn viewer_dirty(&self, pid: &str, location: &str) -> bool {
        location.starts_with("preview:") && self.viewers
            .get(&(pid.to_owned(), location.to_owned()))
            .is_some_and(WebViewHost::editor_dirty)
    }

    fn warn_unsaved_preview(&mut self, cx: &mut Context<Self>) {
        self.show_toast(crate::tr_src!("root", "请先保存，或在预览页放弃修改"), crate::status_bar::ToastKind::Error, cx);
    }

    fn sync_viewers(
        &mut self,
        panes: &[bosun_core::layout::PaneRect],
        left: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hwnd) = bosun_win::host_window::hwnd_of(window) else { return };
        let minimized = bosun_win::host_window::is_minimized(hwnd);
        let modal = self.window_page.is_some() || bosun_win::file_ops::conflict().is_some();
        let covered = self.workspace_empty || self.palette.is_some() || modal
            || self.closing.is_some() || minimized;
        let scale = window.scale_factor();
        let mut forwarded = Vec::new();
        let mut commands = Vec::new();
        self.viewers.retain(|(pid, uri), host| {
            let keep = !self.workspace_empty && self.panes.get(pid).is_some_and(|panel| {
                (0..panel.tab_count()).any(|index| panel.tab_location(index) == Some(uri.as_str()))
            });
            if keep {
                let visible = !covered && self.panes.get(pid).is_some_and(|panel| panel.location() == uri);
                if !visible {
                    host.sync(RectPx::new(0., 0., 0., 0., scale), scale, false);
                }
                if host.take_activity() {
                    let keys = host.take_forwarded_keys();
                    if !modal {
                        forwarded.extend(keys.into_iter().map(|key| (pid.clone(), key)));
                    }
                    commands.extend(host.take_page_commands().into_iter().map(|command| (pid.clone(), uri.clone(), command)));
                }
            }
            keep
        });
        self.viewer_spares.retain(WebViewHost::is_alive);
        if self.preview_spare.as_ref().is_some_and(|host| !host.is_alive()) {
            self.preview_spare = None;
        }
        let dark_mode = self.theme_override();
        if !covered {
            for pane in panes {
                let uri = self.panel_for(&pane.pane).location();
                let (path, diff) = match Location::parse(uri) {
                    Ok(Location::Preview(path)) => (path, None),
                    Ok(Location::GitDiff(diff)) => (diff.root.join(&diff.path), Some(diff)),
                    _ => continue,
                };
                let bounds = pane.rect;
                let tab_bar = theme::TAB_BAR_HEIGHT;
                let y = theme::TITLEBAR_HEIGHT + bounds.y + tab_bar;
                let height = window_page::preview_height(self, window, left + bounds.x + bounds.width,
                    y, (bounds.height - tab_bar).max(0.));
                let rect = RectPx::new(left + bounds.x, y, bounds.width, height, scale);
                if rect.is_empty() {
                    if let Some(host) = self.viewers.get_mut(&(pane.pane.clone(), uri.to_owned())) {
                        host.sync(rect, scale, false);
                    }
                    continue;
                }
                let key = (pane.pane.clone(), uri.to_owned());
                let show_initial_text = diff.is_none() && bosun_preview::warms_editor(&path);
                let host = self.viewers.entry(key).or_insert_with(|| {
                    let spare = if show_initial_text || diff.is_some() {
                        self.viewer_spares.iter().position(WebViewHost::monaco_ready)
                            .or_else(|| (!self.viewer_spares.is_empty()).then_some(0))
                            .map(|index| self.viewer_spares.remove(index))
                    } else {
                        self.preview_spare.take()
                    };
                    let host = if let Some(host) = spare {
                        host.bind_warm_viewer(path.clone(), diff);
                        host
                    } else {
                        WebViewHost::spawn(hwnd, rect.parked(), scale, WebViewConfig {
                            user_data_dir: PathBuf::from(self.data_dir.as_ref()).join("webview2"),
                            url: bosun_preview::webview::VIEWER_URL.to_owned(),
                            viewer_path: Some(path.clone()),
                            warm_editor: false,
                            dark_mode,
                            diff,
                        })
                    };
                    if show_initial_text {
                        let read = host.initial_text_task(path);
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().spawn(async move { read() }).await;
                            let _ = this.update(cx, |_, cx| cx.notify());
                        }).detach();
                    }
                    host
                });
                // 所有类型共用首帧保护；启动时只显示 GPUI 占位或首屏文字。
                let display_rect = if host.viewer_content_ready() { rect } else { rect.parked() };
                host.sync(display_rect, scale, true);
            }
        }
        // Keep up to two standby pages, and start the next only once the
        // previous one has actually loaded Monaco.
        const EDITOR_STANDBY: usize = 2;
        if minimized || self.closing.is_some() {
            self.viewer_spares.clear();
            self.preview_spare = None;
        } else if self.editor_warmup_enabled && self.viewer_spares.iter().all(WebViewHost::monaco_ready) {
            let spawn = |warm_editor| WebViewHost::spawn(hwnd, RectPx::default(), scale, WebViewConfig {
                user_data_dir: PathBuf::from(self.data_dir.as_ref()).join("webview2"),
                url: bosun_preview::webview::VIEWER_URL.to_owned(),
                viewer_path: None,
                warm_editor,
                dark_mode,
                diff: None,
            });
            if self.preview_spare.is_none() {
                self.preview_spare = Some(spawn(false));
            } else if self.viewer_spares.len() < EDITOR_STANDBY
                && self.preview_spare.as_ref().is_some_and(WebViewHost::page_ready)
            {
                self.viewer_spares.push(spawn(true));
            }
        }
        for (pid, command) in forwarded {
            if !self.panes.contains_key(&pid) { continue; }
            self.activate_pane(&pid, cx);
            bosun_win::host_window::focus_window(hwnd);
            self.focus_active_list(window, cx);
            self.handle_shortcut_keys(&command.key, Modifiers {
                control: command.control, shift: command.shift, alt: command.alt, ..Modifiers::default()
            }, window, cx);
        }
        for (pid, uri, command) in commands {
            if !self.panes.contains_key(&pid) { continue; }
            if command["command"].as_str() == Some("viewerFocus") {
                if !modal {
                    self.activate_pane(&pid, cx);
                }
                continue;
            }
            let Ok(Location::Preview(path)) = Location::parse(&uri) else { continue };
            let path = path.to_string_lossy().into_owned();
            match command["command"].as_str() {
                Some("browse") if !modal => {
                    self.activate_pane(&pid, cx);
                    self.nav_activate(&path, false, cx);
                    bosun_win::host_window::focus_window(hwnd);
                    self.focus_active_list(window, cx);
                }
                Some(action @ ("open" | "reveal" | "copyPath")) => {
                    if let Err(error) = self.web_command(action, &[path]) {
                        self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
                    }
                }
                _ => {}
            }
        }
    }

    /// 预览页命令（页面 webCommand 与探针 webCommand 走同一条路径）。
    pub fn web_command(&mut self, command: &str, paths: &[String]) -> Result<Value, String> {
        match command {
            "copyPath" => {
                if paths.is_empty() {
                    return Err(crate::tr_src!("root", "copyPath: 没有路径").to_string());
                }
                let text = paths.join("\r\n");
                let chars = bosun_win::clipboard::set_text(&text)?;
                // 回读：写完顺手验证字节真的进了系统剪贴板（探针的断言依据）。
                let readback = bosun_win::clipboard::read_text().unwrap_or_default();
                Ok(json!({
                    "command": "copyPath",
                    "count": paths.len(),
                    "chars": chars,
                    "readback": readback,
                    "summary": crate::tr_src_args!("root", "已复制 {} 条路径到剪贴板", "已复制 {arg0} 条路径到剪贴板", &[("arg0", &(paths.len()))]),
                }))
            }
            "open" => {
                for path in paths {
                    bosun_win::shell_open::open(path)?;
                }
                Ok(json!({
                    "command": "open",
                    "count": paths.len(),
                    "summary": crate::tr_src_args!("root", "已用默认程序打开 {} 项", "已用默认程序打开 {arg0} 项", &[("arg0", &(paths.len()))]),
                }))
            }
            "reveal" => {
                for path in paths {
                    bosun_win::shell_open::reveal(path)?;
                }
                Ok(json!({
                    "command": "reveal",
                    "count": paths.len(),
                    "summary": crate::tr_src_args!("root", "已在资源管理器中定位 {} 项", "已在资源管理器中定位 {arg0} 项", &[("arg0", &(paths.len()))]),
                }))
            }
            other => Err(crate::tr_src_args!("root", "未知的预览命令 {other}（支持 copyPath / open / reveal）", "未知的预览命令 {other}（支持 copyPath / open / reveal）", &[("other", &(other))])),
        }
    }

    /// {"cmd":"webProbe"} 的主线程侧：先同步几何，再读 WebView 线程的实时快照。
    pub fn probe_web(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Value {
        let bounds = window.bounds();
        let total_width = f32::from(bounds.size.width);
        let content_height = (f32::from(bounds.size.height)
            - theme::TITLEBAR_HEIGHT
            - theme::STATUS_BAR_HEIGHT)
            .max(0.0);
        self.sync_preview(window, total_width, content_height, cx);
        let (rect, scale, active, covered) = self.preview_geometry(window, total_width, content_height);
        let mut value = match self.preview.as_ref() {
            Some(host) => host.probe(),
            None => json!({
                "threadAlive": false,
                "ready": false,
                "reason": "preview surface is not mounted",
            }),
        };
        value["panelActive"] = json!(active);
        value["coveredByOverlay"] = json!(covered);
        value["expectedRect"] = json!({"x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height});
        value["expectedScale"] = json!(scale);
        // 需求 M4-D：ready / url / requests / allowedRoots / deniedCount / selection /
        // idleMs / lastIdleDestroy。前七项在 WebView 线程侧（probe 里已经合好），
        // 后两项只有 UI 线程知道（销毁决策在 UI 侧）。
        value["idleMs"] = json!(self.preview_last_activity.elapsed().as_millis() as u64);
        value["visibleIdleLimitMs"] = json!(PREVIEW_VISIBLE_IDLE.as_millis() as u64);
        value["hiddenIdleLimitMs"] = json!(PREVIEW_HIDDEN_IDLE.as_millis() as u64);
        value["offForMs"] = match self.preview_off_since {
            Some(since) => json!(since.elapsed().as_millis() as u64),
            None => json!(null),
        };
        value["lastIdleDestroy"] = match self.preview_idle_destroy.as_ref() {
            Some((at, reason)) => json!({
                "reason": reason,
                "agoMs": at.elapsed().as_millis() as u64,
            }),
            None => json!(null),
        };
        value["awaitActivity"] = json!(self.preview_await_activity);
        value["suspended"] = json!(self.preview_suspended);
        value["selectionRevision"] = json!(self.preview_revision);
        value["pushedRevision"] = json!(self.preview_pushed_revision);
        value["allowedRootsFromUi"] = json!(self.preview_allowed_roots());
        value
    }

    /// {"cmd":"webSelection","paths":[…],"index":0,"kind":"image"}：直接下发选择集。
    ///
    /// 为什么需要它：验收要证明"页面渲染分组堆叠"，但不能为了截图去真实点选列表
    /// （全局规则禁止合成键鼠）。这条探针走的是和真实选中完全同一条下发路径，
    /// 只是数据来源换成了参数；`kind` 可强制（用来触发一次越权 /file 请求）。
    pub fn web_selection(
        &mut self,
        paths: &[String],
        index: usize,
        kind: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            let meta = std::fs::metadata(path).ok();
            let name = std::path::Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());
            let resolved = match kind {
                Some(kind) => kind.to_string(),
                None => {
                    if meta.as_ref().map(|meta| meta.is_dir()).unwrap_or(false) {
                        "folder".to_string()
                    } else {
                        bosun_preview::route::kind_for(&name).to_string()
                    }
                }
            };
            items.push(json!({
                "path": path,
                "name": name,
                "size": meta.as_ref().map(|meta| meta.len()).unwrap_or(0),
                "kind": resolved,
            }));
        }
        self.preview_items = Value::Array(items);
        self.preview_paths = paths.to_vec();
        self.preview_index = index.min(self.preview_paths.len().saturating_sub(1));
        self.preview_kind = kind.map(str::to_string).or_else(|| {
            self.preview_items
                .get(0)
                .and_then(|item| item.get("kind"))
                .and_then(Value::as_str)
                .map(str::to_string)
        }).unwrap_or_default();
        self.preview_revision = self.preview_revision.wrapping_add(1);
        // 记住注入时的面板签名：真实选中集一变，这份强制值自动失效。
        let panel_signature = self.preview_panel_signature();
        self.preview_forced_selection = Some(panel_signature);
        self.preview_signature = panel_signature;
        self.preview_await_activity = false;
        self.preview_suspended = false;
        let bounds = window.bounds();
        let total_width = f32::from(bounds.size.width);
        let content_height = (f32::from(bounds.size.height)
            - theme::TITLEBAR_HEIGHT
            - theme::STATUS_BAR_HEIGHT)
            .max(0.0);
        self.sync_preview(window, total_width, content_height, cx);
        cx.notify();
        let selection = self
            .preview
            .as_ref()
            .map(|host| host.selection())
            .unwrap_or(Value::Null);
        Ok(json!({
            "items": self.preview_items,
            "index": self.preview_index,
            "kind": self.preview_kind,
            "mounted": self.preview.is_some(),
            "revision": self.preview_revision,
            "selection": selection,
        }))
    }

    /// {"cmd":"webEval","script":"…"}：在预览页里执行脚本，回读 JSON 字符串。
    ///
    /// 这是**探针**不是输入注入：走的 WebView2 ExecuteScript，与在 devtools 里敲一行等价。
    /// 页面自己的 window.__bosunTest API（getState / getRequestCount / openPdfFullscreen）
    /// 因此可以被断言，而不需要合成鼠标点击。
    pub fn web_eval(
        &mut self,
        script: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if let Some(script) = script.strip_prefix("/* viewer */") {
            let key = (self.active_pane.clone(), self.active_panel().location().to_owned());
            let host = self.viewers.get(&key).ok_or("central viewer is not mounted")?;
            let raw = host.execute(script)?;
            let result = serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!(raw));
            return Ok(json!({ "result": result, "editorDirty": host.editor_dirty(), "surface": "viewer" }));
        }
        let bounds = window.bounds();
        let total_width = f32::from(bounds.size.width);
        let content_height = (f32::from(bounds.size.height)
            - theme::TITLEBAR_HEIGHT
            - theme::STATUS_BAR_HEIGHT)
            .max(0.0);
        self.sync_preview(window, total_width, content_height, cx);
        let host = self
            .preview
            .as_ref()
            .ok_or_else(|| "preview surface is not mounted".to_string())?;
        let result = host.execute(script)?;
        Ok(json!({"result": result}))
    }

    /// {"cmd":"pdfThumbProbe","path":"…"}：直接渲染封面并报尺寸/耗时。
    /// 不依赖预览面是否挂载：它验证的是 WinRT 那条路本身。
    pub fn pdf_thumb_probe(&mut self, path: &str) -> Result<Value, String> {
        let started = Instant::now();
        let thumb = bosun_preview::pdf::render_thumb(path, 0, 360)?;
        Ok(json!({
            "path": path,
            "width": thumb.width,
            "height": thumb.height,
            "bytes": thumb.png.len(),
            "pages": thumb.info.pages,
            "pageWidth": thumb.info.page_width,
            "pageHeight": thumb.info.page_height,
            "elapsedMs": started.elapsed().as_millis() as u64,
        }))
    }

    /// {"cmd":"webCapture","path":"..."}：用 WebView2 自己的 CapturePreview 抓页面。
    /// 为什么不用 WGC 抓主窗口：WGC 抓的是窗口项，子窗口/合成内容是否包含在内本身
    /// 就是要验证的东西；两条路各抓一张，正好能区分「页面没渲染」与「子窗口没叠上」。
    pub fn web_capture(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let bounds = window.bounds();
        let total_width = f32::from(bounds.size.width);
        let content_height = (f32::from(bounds.size.height)
            - theme::TITLEBAR_HEIGHT
            - theme::STATUS_BAR_HEIGHT)
            .max(0.0);
        self.sync_preview(window, total_width, content_height, cx);
        let host = self
            .preview
            .as_ref()
            .ok_or_else(|| "preview surface is not mounted".to_string())?;
        host.capture(path)
    }

    /// {"cmd":"webIdle","action":"destroy|rebuild"}：控制器生命周期探针。
    ///
    /// destroy 会等 WebView 线程真的 Close + DestroyWindow 完再返回，
    /// 这样进程/句柄快照的「销毁后」时间点才是确定的。
    pub fn web_idle(
        &mut self,
        action: &str,
        key: Option<&str>,
        modifier: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        match action {
            "destroy" => {
                self.preview_suspended = true;
                let Some(mut host) = self.preview.take() else {
                    return Err("no preview host to destroy".to_string());
                };
                let started = Instant::now();
                host.destroy_blocking();
                let teardown = host.teardown_state();
                Ok(json!({
                    "action": "destroy",
                    "elapsedMs": started.elapsed().as_millis() as u64,
                    "alive": false,
                    "teardown": teardown,
                }))
            }
            "rebuild" => {
                self.preview_suspended = false;
                self.preview_await_activity = false;
                // 新宿主必须重放最近一次选择集：把"已下发"的 revision 归零即可。
                self.preview_pushed_revision = 0;
                self.preview_last_activity = Instant::now();
                let bounds = window.bounds();
                let total_width = f32::from(bounds.size.width);
                let content_height = (f32::from(bounds.size.height)
                    - theme::TITLEBAR_HEIGHT
                    - theme::STATUS_BAR_HEIGHT)
                    .max(0.0);
                self.sync_preview(window, total_width, content_height, cx);
                let alive = self.preview.as_ref().map(|h| h.is_alive()).unwrap_or(false);
                let selection = self
                    .preview
                    .as_ref()
                    .map(|h| h.selection())
                    .unwrap_or(Value::Null);
                Ok(json!({
                    "action": "rebuild",
                    "mounted": self.preview.is_some(),
                    "alive": alive,
                    "selection": selection,
                    "pushedRevision": self.preview_pushed_revision,
                    "revision": self.preview_revision,
                }))
            }
            // 【测试钩子，不是键鼠注入】模拟"页面里按下了一个主窗快捷键"：
            // 走 AcceleratorKeyPressed 拦下之后同一条共享队列，由 sync_preview 消费重放。
            "forward" | "forwardkey" => {
                let key = key.unwrap_or("f").to_ascii_lowercase();
                let modifiers = parse_modifiers(modifier.unwrap_or("ctrl"));
                let host = self
                    .preview
                    .as_ref()
                    .ok_or_else(|| "preview surface is not mounted".to_string())?;
                host.inject_forward_for_test(&key, modifiers.control, modifiers.shift, modifiers.alt);
                let bounds = window.bounds();
                let total_width = f32::from(bounds.size.width);
                let content_height = (f32::from(bounds.size.height)
                    - theme::TITLEBAR_HEIGHT
                    - theme::STATUS_BAR_HEIGHT)
                    .max(0.0);
                self.sync_preview(window, total_width, content_height, cx);
                cx.notify();
                let mut result = self.selection_result();
                result["action"] = json!("forward");
                result["key"] = json!(key);
                result["modifier"] = json!(modifier.unwrap_or("ctrl"));
                result["filterFocused"] = json!(self.active_panel().filter_focused);
                result["focusIsWebview"] = self
                    .preview
                    .as_ref()
                    .map(|host| host.probe()["focusIsWebview"].clone())
                    .unwrap_or(Value::Null);
                Ok(result)
            }
            // 【测试钩子】把空闲计时往前拨，让**真实的空闲判定**立刻成立。
            // 不等待 5 分钟：判定逻辑本身才是要验证的东西，计时器不是。
            "idle" => {
                let before = self.preview.is_some();
                self.preview_last_activity =
                    Instant::now() - PREVIEW_VISIBLE_IDLE - Duration::from_secs(1);
                if self.preview_off_since.is_some() {
                    self.preview_off_since =
                        Some(Instant::now() - PREVIEW_HIDDEN_IDLE - Duration::from_secs(1));
                }
                let bounds = window.bounds();
                let total_width = f32::from(bounds.size.width);
                let content_height = (f32::from(bounds.size.height)
                    - theme::TITLEBAR_HEIGHT
                    - theme::STATUS_BAR_HEIGHT)
                    .max(0.0);
                self.sync_preview(window, total_width, content_height, cx);
                let destroyed = before && self.preview.is_none();
                let last = match self.preview_idle_destroy.as_ref() {
                    Some((at, reason)) => json!({
                        "reason": reason,
                        "agoMs": at.elapsed().as_millis() as u64,
                    }),
                    None => json!(null),
                };
                Ok(json!({
                    "action": "idle",
                    "destroyed": destroyed,
                    "mounted": self.preview.is_some(),
                    "awaitActivity": self.preview_await_activity,
                    "lastIdleDestroy": last,
                }))
            }
            "hide" => {
                let (rect, scale, _, _) = {
                    let bounds = window.bounds();
                    let total_width = f32::from(bounds.size.width);
                    let content_height = (f32::from(bounds.size.height)
                        - theme::TITLEBAR_HEIGHT
                        - theme::STATUS_BAR_HEIGHT)
                        .max(0.0);
                    self.preview_geometry(window, total_width, content_height)
                };
                if let Some(host) = self.preview.as_mut() {
                    host.sync(rect, scale, false);
                }
                Ok(json!({"action": "hide", "visible": false}))
            }
            "show" => {
                let (rect, scale, _, _) = {
                    let bounds = window.bounds();
                    let total_width = f32::from(bounds.size.width);
                    let content_height = (f32::from(bounds.size.height)
                        - theme::TITLEBAR_HEIGHT
                        - theme::STATUS_BAR_HEIGHT)
                        .max(0.0);
                    self.preview_geometry(window, total_width, content_height)
                };
                if let Some(host) = self.preview.as_mut() {
                    host.sync(rect, scale, true);
                }
                Ok(json!({"action": "show", "visible": true}))
            }
            // 【测试钩子，不是键鼠注入】把 WebView2 线程侧的 Esc 计数加一，
            // 走的是 AcceleratorKeyPressed 处理器同一条共享状态路径。
            // 真实按键由人工点一下页面再按 Esc 验证（全局规则禁止合成输入）。
            "esc" => {
                if let Some(host) = self.preview.as_ref() {
                    host.inject_escape_for_test();
                }
                let bounds = window.bounds();
                let total_width = f32::from(bounds.size.width);
                let content_height = (f32::from(bounds.size.height)
                    - theme::TITLEBAR_HEIGHT
                    - theme::STATUS_BAR_HEIGHT)
                    .max(0.0);
                self.sync_preview(window, total_width, content_height, cx);
                // sync_preview 里的焦点回给 GPUI 是同步的；再让出一帧做重绘。
                cx.notify();
                Ok(json!({"action": "esc", "focusAfter": "gpui-list"}))
            }
            other => Err(format!("unknown webIdle action: {other}")),
        }
    }

    /// webProbe 的焦点子探针：把焦点移进页面，再读 document.activeElement。
    pub fn web_focus_probe(&self) -> Result<Value, String> {
        let host = self
            .preview
            .as_ref()
            .ok_or_else(|| "preview surface is not mounted".to_string())?;
        host.focus_webview();
        let script = r#"(function(){
            var el = document.querySelector('[data-bosun-probe]') || document.querySelector('input,textarea,[contenteditable]');
            var created = false;
            if (!el) {
                el = document.createElement('input');
                el.id = '__bosunProbeInput';
                el.setAttribute('data-bosun-probe', '1');
                document.body.appendChild(el);
                created = true;
            }
            el.focus();
            if (el.value !== undefined) { el.value = 'bosun-typed'; }
            return JSON.stringify({active: (document.activeElement && (document.activeElement.id || document.activeElement.tagName)) || '', created: created, value: (el.value === undefined ? '' : el.value), title: document.title, htmlLen: document.documentElement.outerHTML.length, bodyChildren: document.body ? document.body.children.length : 0, stackChildren: (document.getElementById('stack') ? document.getElementById('stack').children.length : -1)});
        })()"#;
        let result = host.execute(script)?;
        // MoveFocus 之后焦点是异步落地的：脚本里读到的 activeElement 已经能说明问题，
        // 但 HWND 级的 GetFocus 要等 WebView2 处理完消息，所以这里再采一次。
        std::thread::sleep(std::time::Duration::from_millis(120));
        let mut value = json!({"focusScript": result});
        if let Some(host) = self.preview.as_ref() {
            let probe = host.probe();
            value["focusIsWebviewAfterMove"] = probe["focusIsWebview"].clone();
            value["focusClassAfterMove"] = probe["focusClass"].clone();
        }
        Ok(value)
    }

    /// 每个窗格一条轮询：返回是否有任何一个还在忙（决定下一次轮询间隔）。
    pub(crate) fn git_source(&self) -> Option<crate::git_workspace::Source> {
        self.git_tool_visible().then(|| self.git_candidate()).flatten()
    }

    fn git_tool_visible(&self) -> bool {
        self.shell.right.visible && self.shell.right.view == "git"
    }

    fn git_candidate(&self) -> Option<crate::git_workspace::Source> {
        if self.workspace_empty {
            return None;
        }
        crate::git_workspace::Source::for_location(self.active_panel().location())
    }

    fn sync_directory_watches(&mut self) {
        let mut paths = std::collections::BTreeSet::new();
        let mut watch_path = |path: &std::path::Path, watch_children: bool| {
            if watch_children {
                paths.insert(path.to_path_buf());
            }
            if let Some(parent) = path.parent() {
                paths.insert(parent.to_path_buf());
            }
        };
        if !self.workspace_empty {
            for panel in self.panes.values() {
                if let Some(path) = panel.directory_path() {
                    watch_path(path, true);
                }
                for index in 0..panel.tab_count() {
                    match panel.tab_location(index).and_then(|uri| Location::parse(uri).ok()) {
                        Some(Location::Preview(path)) => watch_path(&path, true),
                        Some(Location::GitDiff(diff)) => {
                            watch_path(&diff.root.join(&diff.path), false);
                            watch_path(&diff.root.join(".git").join("refs").join("heads"), true);
                            watch_path(&diff.root.join(".git"), true);
                        }
                        _ => {}
                    }
                }
            }
        }
        if self.archive_preview.is_none() && self.shell.right.visible && self.shell.right.view == "preview" {
            for path in &self.preview_paths {
                watch_path(std::path::Path::new(path), true);
            }
        }
        self.directory_watch.update(paths);
    }

    fn apply_disk_changes(&mut self, cx: &mut Context<Self>) {
        let changes = self.directory_watch.take();
        let mut redraw = false;
        if !self.workspace_empty {
            for panel in self.panes.values_mut() {
                if panel.directory_path().is_some_and(|path| changes.directory(path)) {
                    if !panel.apply_watch_changes(&changes) {
                        panel.refresh_watched_directory();
                    }
                    redraw = true;
                }
            }
        }
        for ((_, uri), host) in &self.viewers {
            let affected = match Location::parse(uri) {
                Ok(Location::Preview(path)) => changes.directory(&path),
                Ok(Location::GitDiff(diff)) => {
                    changes.file(&diff.root.join(&diff.path))
                        || changes.directory(&diff.root.join(".git"))
                        || changes.directory(&diff.root.join(".git").join("refs").join("heads"))
                }
                _ => false,
            };
            if affected {
                host.files_changed(&[]);
            }
        }
        if self.shell.right.visible && self.shell.right.view == "preview" {
            let affected: Vec<_> = self.preview_paths.iter()
                .filter(|path| changes.directory(std::path::Path::new(path.as_str())))
                .cloned().collect();
            if !affected.is_empty() {
                if let Some(host) = &self.preview {
                    host.files_changed(&affected);
                }
                self.preview_suspended = false;
                self.preview_await_activity = false;
                self.preview_last_activity = Instant::now();
                redraw = true;
            }
        }
        if redraw {
            cx.notify();
        }
    }

    fn any_busy(&self) -> bool {
        crate::tasks::busy() || bosun_win::file_ops::is_busy() || self.left.busy()
            || self.git_workspace.busy()
            || self.viewers.values().any(|host| host.is_alive() && !host.viewer_content_ready())
            || self.palette.as_ref().is_some_and(|palette| palette.search_pending)
            || self.recycle.busy()
            || self.panes.values().any(|panel| {
                panel.is_loading() || panel.icons_busy() || panel.file_ops_busy() || panel.everything.pending
            })
    }

    fn poll_all(&mut self, cx: &mut Context<Self>) {
        let size_mode=self.settings.text_value("view.folderSizes");
        if crate::tasks::busy() || bosun_win::file_ops::conflict().is_some() { cx.notify(); }
        // 状态变化既要进下栏 output，也要浮一条 footer toast：
        // 状态栏右侧那一长行里「已删除 3 项」根本看不见，而文件操作最需要即时反馈。
        use crate::status_bar::ToastKind;
        let mut toast: Option<(String, ToastKind)> = None;
        let (version, progress) = bosun_win::file_ops::progress();
        let mut results: Vec<_> = self.io_results.try_iter().collect();
        results.sort_unstable_by_key(|result| result.op_id);
        for page in self.batch_renames.values() {
            if page.read(cx).pending.is_some_and(|id| results.iter().any(|result| result.op_id == id)) {
                page.update(cx, |page, cx| page.complete(&results, cx));
            }
        }
        for (id, panel) in self.panes.iter_mut() {
            if self.hovered_file_pane.as_ref() == Some(id) {
                panel.enter_hovered_folder(cx);
            }
            panel.poll_loader(self.workspace_band.is_some(), cx);
            panel.poll_content(&size_mode,cx);
            panel.poll_icons(cx);
            if panel.poll_everything() { cx.notify(); }
            panel.poll_file_ops(version, &progress, &results, cx);
            let status = panel.metrics().status_message;
            if status.is_some() && self.last_status.get(id) != Some(&status) {
                let text = status.clone().unwrap_or_default();
                self.output.push(text.clone());
                toast = Some((text.clone(), crate::status_bar::ToastKind::classify(&text)));
            }
            self.last_status.insert(id.clone(), status);
        }
        // 同一批次全部写入输出，优先提示失败或取消，避免被后续的成功提示覆盖。
        let mut queue_toast = None;
        for result in &results {
            if let Some((text, ok)) = file_panel::queue_status(&mut self.pending_undo, result) {
                self.output.push(format!("#{} · {text}", result.op_id));
                if !ok || !matches!(queue_toast, Some((_, ToastKind::Error))) {
                    queue_toast = Some((text, if ok { ToastKind::Success } else { ToastKind::Error }));
                }
            }
        }
        if let Some((text, kind)) = queue_toast {
            self.active_panel_mut().set_queue_status(text.clone());
            self.last_status.insert(self.active_pane.clone(), Some(text.clone()));
            toast = Some((text, kind));
        }
        if let Some(progress) = progress.as_ref() {
            if progress.engine_stalled && self.engine_watch_warned_op != Some(progress.op_id) {
                self.engine_watch_warned_op = Some(progress.op_id);
                let text = crate::tr_src!("root", "Shell 文件操作引擎 60 秒内未开始响应；可能被系统对话框或 Shell 扩展阻塞。请等待或重启 Bosun。").to_string();
                self.output.push(text.clone());
                toast = Some((text, ToastKind::Error));
            }
        }
        if let Some((text, kind)) = toast {
            self.show_toast(text, kind, cx);
        }
        let drives_visible = self.shell.left.visible
            || self.panes.values().any(|panel| panel.location() == "thispc:" || matches!(panel.view_mode(),"columns"|"combined"));
        bosun_win::drives::refresh_if_needed(drives_visible);
        // 左栏与中央页都从这里消费同一份快照。
        if self.left.poll(cx) {
            for panel in self.panes.values_mut() {
                if panel.selected_drive.is_some_and(|letter| !self.left.drives.iter().any(|drive| drive.letter == letter)) {
                    panel.selected_drive = None;
                }
            }
        }
        let git_source = self.git_candidate();
        let git_visible = self.git_tool_visible();
        if self.git_workspace.poll(git_source, git_visible, cx) {
            cx.notify();
        }
        if self.palette.as_mut().is_some_and(Palette::poll_search) {
            cx.notify();
        }
        if self.recycle.poll() {
            cx.notify();
        }
        let preview_ready = self.preview.as_ref().is_some_and(|host| host.preview_painted());
        if self.preview.as_ref().is_some_and(|host| host.has_unhandled_activity()) {
            cx.notify();
        }
        if self.viewers.values().any(WebViewHost::has_unhandled_activity)
            || (self.editor_warmup_enabled && self.viewer_spares.len() < 2
                && self.preview_spare.as_ref().is_some_and(WebViewHost::page_ready)
                && self.viewer_spares.iter().all(WebViewHost::monaco_ready))
        {
            cx.notify();
        }
        if self.preview.is_some()
            && self.preview_off_since.map_or_else(
                || self.preview_last_activity.elapsed() >= PREVIEW_VISIBLE_IDLE,
                |since| since.elapsed() >= PREVIEW_HIDDEN_IDLE,
            )
        {
            cx.notify();
        }
        if preview_ready != self.preview_ready {
            self.preview_ready = preview_ready;
            cx.notify();
        }
        // 回收站只有在打开时才枚举。
        for panel in self.panes.values() {
            if panel.location().starts_with("recycle:") && !self.recycle.loaded && !self.recycle.is_loading() {
                self.recycle.refresh();
            }
        }
        // 活动窗格的位置变了（导航/后退/切页签）就同步树里的高亮与展开链。
        let location = self.active_panel().location().to_string();
        if self.left.link_tree && !location.starts_with("preview:") && !location.starts_with("git-diff:") && self.left.tree.set_current(&location) {
            // 虚拟位置和空工作区清除高亮，不预约滚动。
            if self.left.tree.current().is_empty() {
                self.left.cancel_scroll_restore("tree");
            } else {
                self.left.mark_reveal();
            }
            cx.notify();
        }
        // 700ms 门到期：只靠 render 里的 tick 不行——空闲时 GPUI 不出帧，
        // 宽度会永远停在内存里（实测 widthWritten 一直 false）。轮询循环是常驻的，
        // 这里推一把 notify，让下一次 render 走正常的节流落盘。
        if self.shell_gate_tick() {
            cx.notify();
        }
        if self.output.len() > 200 {
            self.output.drain(..self.output.len() - 200);
        }
    }

    pub fn panel_metrics(&self) -> PanelMetrics {
        if self.workspace_empty { return PanelMetrics::default(); }
        self.panel_for(&self.active_pane).metrics()
    }

    /// 会话里的活动窗格状态（供 app 组装 `Session` 与测试断言）。
    pub fn pane_state(&self) -> PaneState {
        self.panel_for(&self.active_pane)
            .to_pane_state(&self.active_pane)
    }

    /// 立即落盘。写失败只报错，不 panic：会话不是核心数据，丢一次也不能让进程崩。
    ///
    /// 宽度**不是**无条件写：首帧 700ms 内与拖动分隔条中途都只改内存，
    /// 落盘用的是 `shell_saved`（上一次真正确认过的宽度）。见 `shell_for_disk`。
    pub fn save_session(&mut self) {
        self.remember_workspace_folder_views();
        if let Err(error) = self.folder_views.borrow_mut().save() {
            eprintln!("[bosun] folder views save failed: {error}");
        }
        let Some(path) = self.session_file.clone() else {
            return;
        };
        let shell = self.shell_for_disk();
        // 宽度解冻的那一次才算「写进去了」：state.widthWritten 与磁盘内容同源。
        if self.width_writable() {
            self.shell_saved = shell.clone();
            self.width_written = true;
        }
        let session = self.workspace_snapshot(shell);
        if self.workspaces.current().session != session {
            let active = self.workspaces.active;
            let previous = std::mem::replace(&mut self.workspaces.entries[active].session, session.clone());
            if let Err(error) = self.workspaces.save(Some(&path)) {
                self.workspaces.entries[active].session = previous;
                eprintln!("[bosun] workspaces save failed: {error}");
            }
        }
        if let Err(err) = session.save(&path) {
            eprintln!("[bosun] session save failed ({}): {err}", path.display());
        }
        self.save_shell_sidecar();
        // 左栏的滚动位置与固定项不在 session schema 里（见 left_sidebar 模块头），
        // 与会话同一次落盘，重启才能接着看。
        self.left.save();
        // settings.json 跟着会话的节流一起写：视图/缩放是窗格改的，只有这里能把
        // `view.*` 的真值带回设置文件（内容没变时 persist_settings 直接返回）。
        self.persist_settings();
    }

    fn remember_workspace_folder_views(&mut self) {
        if !self.workspace_empty {
            for (id, panel) in &mut self.panes {
                if id != &self.active_pane {
                    panel.remember_folder_view();
                }
            }
            self.active_panel_mut().remember_folder_view();
        }
    }

    fn workspace_snapshot(&self, shell: ShellLayout) -> Session {
        // 按布局树的叶子顺序写窗格：reconcile 按"集合相等"校验，顺序不是硬性的，
        // 但保持与树一致能让手读 session.json 更容易对照界面。
        let leaves = self.layout.leaves();
        let mut panes = Vec::with_capacity(leaves.len());
        for id in &leaves {
            if let Some(panel) = self.panes.get(id) {
                panes.push(panel.to_pane_state(id));
            }
        }
        if panes.is_empty() {
            panes.push(self.pane_state());
        }
        Session {
            window: self.geometry.clone(),
            layout: self.layout.clone(),
            panes,
            active_pane: self.active_pane.clone(),
            workspace_empty: self.workspace_empty,
            shell,
        }
    }

    fn panels_from_session(
        session: &Session,
        settings: &Settings,
        folder_views: &crate::folder_views::SharedFolderViews,
        session_restored: bool,
        cx: &mut Context<Self>,
    ) -> BTreeMap<String, FilePanel> {
        let show_hidden = settings.show_hidden();
        let folders_first = settings.bool_value("view.foldersFirst");
        let tuning = crate::file_panel::ScrollTuning::from_settings(settings);
        let remember_folder_zoom = settings.bool_value("view.rememberZoomPerFolder");
        let initial_zoom = if settings.view_mode() == "icons" {
            let zoom = settings.int_value("view.zoomLevel") as i32;
            if zoom < 0 { theme::ZOOM_DEFAULT } else { zoom }
        } else {
            -1
        };
        let mut panes = BTreeMap::new();
        for pane in &session.panes {
            let mut init = PanelInit::from_pane(pane);
            init.folder_views = folder_views.clone();
            init.remember_folder_zoom = remember_folder_zoom;
            init.restore_folder_view = !session_restored;
            if !session_restored {
                init.zoom_level = initial_zoom;
                init.view_mode = settings.view_mode().to_owned();
            }
            init.show_hidden = show_hidden;
            init.sort.folders_first = folders_first;
            init.tuning = tuning;
            init.search_limit = settings.int_value("search.resultLimit") as u32;
            panes.insert(pane.id.clone(), FilePanel::new(init, cx));
        }
        // 删除确认策略不来自会话，直接按设置推给所有窗格。
        let confirm_trash = settings.bool_value("files.confirmTrash");
        let permanent_confirm = settings.bool_value("files.permanentDeleteConfirm");
        for panel in panes.values_mut() {
            panel.set_delete_policy(confirm_trash, permanent_confirm);
        }
        panes
    }

    /// 落盘用的外壳快照。
    ///
    /// 两个窗口期内宽度不许写：
    /// 1. 首帧后 700ms 内（首帧布局给的是最小值，写了就锁死最窄）；
    /// 2. 拖分隔条期间与停手 400ms 内（每帧写盘没有意义，而且会把中间值当成终值）。
    /// 这两段一律回退到 `shell_saved`——「不落盘」必须是磁盘上的事实，不能只是说法。
    fn shell_for_disk(&self) -> ShellLayout {
        if self.width_writable() {
            self.shell.clone()
        } else {
            let mut shell = self.shell.clone();
            shell.left.width = self.shell_saved.left.width;
            shell.right.width = self.shell_saved.right.width;
            shell.panel.height = self.shell_saved.panel.height;
            shell
        }
    }

    /// 宽度当前是否允许写盘。
    pub fn width_writable(&self) -> bool {
        self.width_ready() && self.shell_drag.is_none() && self.shell_commit_at.is_none()
    }

    /// 首帧布局完成 700ms 之后才允许写宽度。
    pub fn width_ready(&self) -> bool {
        match self.first_frame_at {
            Some(start) => start.elapsed() >= Duration::from_millis(theme::SHELL_WIDTH_GATE_MS),
            None => false,
        }
    }

    /// 右栏内容宽不在 core 的 `clamp_right`（240..600）区间里：150..min(720, 60%)。
    ///
    /// core 的 ShellLayout 还是旧的 240..600，本轮边界不允许改 core，所以右栏宽度在
    /// UI 侧夹取，并通过 `shell.json` 侧车持久化精确值（session 里的 right.width 会被
    /// core 在加载时夹掉，那只是兼容字段，不是真值）。
    fn save_shell_sidecar(&self) {
        let Some(session_file) = self.session_file.as_deref() else {
            return;
        };
        let Some(dir) = session_file.parent() else {
            return;
        };
        let path = dir.join("shell.json");
        let payload = json!({ "rightContentWidth": self.shell_for_disk().right.width });
        let text = match serde_json::to_string_pretty(&payload) {
            Ok(text) => text,
            Err(err) => {
                eprintln!("[bosun] shell sidecar encode failed: {err}");
                return;
            }
        };
        if let Err(err) = std::fs::write(&path, text) {
            eprintln!("[bosun] shell sidecar write failed ({}): {err}", path.display());
        }
    }

    fn persist_after_action(&mut self) {
        self.dirty = false;
        self.last_saved = Instant::now();
        self.save_session();
    }

    // ---- 窗格访问 ----

    pub(crate) fn panel_for(&self, pid: &str) -> &FilePanel {
        if let Some(panel) = self.panes.get(pid) {
            return panel;
        }
        self.panes
            .values()
            .next()
            .expect(crate::tr_src!("root", "RootView 至少有一个窗格"))
    }

    pub(crate) fn panel_mut_for(&mut self, pid: &str) -> &mut FilePanel {
        if self.panes.contains_key(pid) {
            return self.panes.get_mut(pid).expect(crate::tr_src!("root", "窗格刚检查过"));
        }
        self.panes
            .values_mut()
            .next()
            .expect(crate::tr_src!("root", "RootView 至少有一个窗格"))
    }

    pub(crate) fn active_panel(&self) -> &FilePanel {
        self.panel_for(&self.active_pane)
    }

    pub(crate) fn active_panel_mut(&mut self) -> &mut FilePanel {
        let pid = self.active_pane.clone();
        self.panel_mut_for(&pid)
    }

    pub(crate) fn pane_count(&self) -> usize {
        if self.workspace_empty { 0 } else { self.layout.pane_count() }
    }

    /// 点中某个窗格：它成为"导航/命令/页签快捷键"的作用对象。
    pub(crate) fn activate_pane(&mut self, pid: &str, cx: &mut Context<Self>) {
        if !self.panes.contains_key(pid) || self.active_pane == pid {
            return;
        }
        self.active_pane = pid.to_string();
        self.dirty = true;
        cx.notify();
    }

    pub(crate) fn focus_pane_list(&mut self, pid: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_content_pane(pid, window, cx);
    }

    pub(crate) fn move_tab(&mut self, source: &str, index: usize, destination: &str, window: &mut Window, cx: &mut Context<Self>) {
        if source == destination || !self.panes.contains_key(destination) { return; }
        let Some(panel) = self.panes.get(source) else { return };
        let viewer = panel.tab_location(index).filter(|uri| uri.starts_with("preview:") || uri.starts_with("git-diff:")).map(str::to_owned);
        if let Some(uri) = &viewer {
            let target = self.panel_for(destination);
            if (0..target.tab_count()).any(|index| target.tab_location(index) == Some(uri.as_str())) {
                self.show_toast(crate::tr_src!("root", "目标窗格已打开此预览"), crate::status_bar::ToastKind::Error, cx);
                return;
            }
        }
        let panel = self.panel_mut_for(source);
        let close_source = panel.tab_count() == 1;
        let Some(tab) = panel.remove_tab_for_move(index, cx) else { return };
        self.panel_mut_for(destination).receive_tab(tab, cx);
        if let Some(uri) = viewer {
            if let Some(host) = self.viewers.remove(&(source.to_owned(), uri.clone())) {
                self.viewers.insert((destination.to_owned(), uri), host);
            }
        }
        self.activate_pane(destination, cx);
        if close_source { self.close_pane(source, cx).ok(); }
        self.focus_pane_list(destination, window, cx);
        self.dirty = true;
        self.save_session();
        cx.notify();
    }

    fn finish_scroll_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(ScrollDrag::Pane(pid)) = self.scroll_drag.take() {
            if let Some(panel) = self.panes.get_mut(&pid) { panel.scrollbar_release(); }
        }
        cx.notify();
    }

    fn scroll_drag_layer(cx: &mut Context<Self>) -> AnyElement {
        let on_move = cx.listener(|root, event: &MouseMoveEvent, _, cx| {
            if let Some(panel) = root.panes.values_mut().find(|p| p.browser_resize_active()) {
                if event.pressed_button == Some(MouseButton::Left) {
                    panel.move_browser_resize(event, cx);
                } else if panel.finish_browser_resize() {
                    root.save_session();
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            if root.scroll_drag.is_none() { return; }
            if event.pressed_button != Some(MouseButton::Left) {
                root.finish_scroll_drag(cx);
                return;
            }
            match root.scroll_drag.as_ref().unwrap() {
                ScrollDrag::Pane(pid) => {
                    if let Some(panel) = root.panes.get_mut(pid) {
                        panel.drag_scrollbar_pointer(event.position);
                    }
                }
                ScrollDrag::Navigation { handle, grab } => {
                    let height = f32::from(handle.bounds().size.height);
                    let max = f32::from(handle.max_offset().y);
                    let metrics = file_panel::scroll_metrics(height, height + max, 0.);
                    let y = f32::from(event.position.y - handle.bounds().origin.y) - grab;
                    handle.set_offset(gpui::point(px(0.), px(-file_panel::offset_for_thumb_y(&metrics, y))));
                }
            }
            cx.stop_propagation();
            cx.notify();
        });
        let on_up = cx.listener(|root, event: &MouseUpEvent, _, cx| {
            if event.button != MouseButton::Left {
                return;
            }
            if let Some(panel) = root.panes.values_mut().find(|p| p.browser_resize_active()) {
                if panel.finish_browser_resize() {
                    root.save_session();
                }
                cx.notify();
                cx.stop_propagation();
            } else if root.scroll_drag.is_some() {
                root.finish_scroll_drag(cx);
                cx.stop_propagation();
            }
        });
        let on_down = cx.listener(|root, _: &MouseDownEvent, _, cx| root.dismiss_file_menu(cx));
        gpui::canvas(|_,_,_| (), move |_,_,window,_| {
            window.on_mouse_event(move |e, phase, w, cx| {
                if phase == gpui::DispatchPhase::Capture { on_down(e, w, cx); }
            });
            window.on_mouse_event(move |e,phase,w,cx| {
                if phase == gpui::DispatchPhase::Capture { on_move(e,w,cx); }
            });
            window.on_mouse_event(move |e,phase,w,cx| {
                if phase == gpui::DispatchPhase::Capture { on_up(e,w,cx); }
            });
        }).absolute().size_full().into_any_element()
    }

    pub(crate) fn file_drag_sources(&mut self, paths: &gpui::ExternalPaths) -> std::sync::Arc<bosun_win::drag_drop::DropSources> {
        let paths_buffer = paths.paths();
        let token = (paths_buffer.as_ptr() as usize, paths_buffer.len());
        if let Some(cached) = &self.file_drag_sources {
            if cached.token == token {
                return cached.payload.clone();
            }
        }
        let payload = std::sync::Arc::new(file_panel::collect_drop_paths(paths));
        self.file_drag_sources = Some(FileDragSources { token, payload: payload.clone() });
        payload
    }

    pub(crate) fn end_file_drag(&mut self) {
        self.file_drag_sources = None;
    }

    pub(crate) fn accepts_file_drop(&self) -> bool {
        self.file_menu.is_none() && self.palette.is_none() && self.window_page.is_none()
            && bosun_win::file_ops::conflict().is_none()
    }

    fn file_drop_pane_at(&self, position: Point<Pixels>) -> Option<&str> {
        if !self.accepts_file_drop() {
            return None;
        }
        if let Some(id) = &self.hovered_file_pane {
            if self.panes.get(id).is_some_and(|panel| panel.accepts_file_drop(position)) {
                return Some(id);
            }
        }
        self.panes.iter().find(|(_, panel)| panel.accepts_file_drop(position)).map(|(id, _)| id.as_str())
    }

    fn hover_file_at(
        &mut self, sources: &std::sync::Arc<bosun_win::drag_drop::DropSources>, position: Point<Pixels>,
        modifiers: bosun_win::drag_drop::DropModifiers, native: bool, cx: &mut Context<Self>,
    ) -> bool {
        let next = self.file_drop_pane_at(position);
        if self.hovered_file_pane.as_deref() != next {
            let next = next.map(str::to_owned);
            self.clear_file_drag_hover(cx);
            self.hovered_file_pane = next;
        }
        let Some(id) = self.hovered_file_pane.as_ref() else { return false; };
        let preference = file_panel::drop_preference(&self.settings);
        self.panes.get_mut(id).is_some_and(|panel| panel.update_drop_hover(sources, position, preference, modifiers, native, cx))
    }

    pub fn set_native_file_drop_installed(&mut self, installed: bool) {
        self.native_file_drop_installed = installed;
    }

    fn archive_drop_at(&self, position: Point<Pixels>, cx: &gpui::App) -> Option<u64> {
        if self.file_menu.is_some() || self.palette.is_some() || self.window_page.is_some()
            || bosun_win::file_ops::conflict().is_some() { return None; }
        self.panes.values().find_map(|panel| {
            let Location::Archive(id) = Location::parse(panel.location()).ok()? else { return None; };
            let page = self.archive_pages.get(&id)?.read(cx);
            (page.drop_bounds.get()?.contains(&position) && page.accepts_paths(cx)).then_some(id)
        })
    }

    pub fn native_file_drop(
        &mut self, event: bosun_win::drag_drop::NativeFileDrop, window: &mut Window, cx: &mut Context<Self>,
    ) -> bool {
        use bosun_win::drag_drop::NativeFileDrop;
        let scale = window.scale_factor();
        let logical = |[x, y]: [i32; 2]| gpui::point(px(x as f32 / scale), px(y as f32 / scale));
        match event {
            NativeFileDrop::Hover { sources, client, modifiers } => {
                let position = logical(client);
                if self.stash_hover(Some(position), cx) {
                    self.clear_file_drag_hover(cx);
                    return true;
                }
                let next = self.archive_drop_at(position, cx);
                if self.hovered_archive != next {
                    self.clear_file_drag_hover(cx);
                    self.hovered_archive = next;
                    if let Some(page) = next.and_then(|id| self.archive_pages.get(&id)) {
                        page.update(cx, |p,cx| { p.drop_hover = true; cx.notify(); });
                    }
                }
                if next.is_some() { return true; }
                self.hover_file_at(&sources, position, modifiers, true, cx)
            }
            NativeFileDrop::Submit { sources, client, modifiers } => {
                let position = logical(client);
                self.stash_hover(None, cx);
                if self.stash_drop_hit(position) {
                    self.clear_file_drag_hover(cx);
                    return self.stash_add(sources.paths_for("", bosun_win::drag_drop::DropEffect::Copy), cx);
                }
                if let Some(id) = self.archive_drop_at(position, cx) {
                    self.clear_file_drag_hover(cx);
                    // 归档操作只读源文件，忽略普通目录的同卷移动偏好。
                    let paths = sources.paths_for("", bosun_win::drag_drop::DropEffect::Copy)
                        .into_iter().map(PathBuf::from).collect();
                    return self.archive_pages[&id].update(cx, |page,cx| page.drop_paths(paths,cx));
                }
                let target = self.file_drop_pane_at(position).map(str::to_owned);
                self.clear_file_drag_hover(cx);
                let Some(id) = target else { return false; };
                let preference = file_panel::drop_preference(&self.settings);
                let submitted = self.panes.get_mut(&id)
                    .is_some_and(|panel| panel.external_drop(&sources, position, preference, modifiers, cx));
                if submitted {
                    self.activate_pane(&id, cx);
                    self.focus_active_list(window, cx);
                }
                submitted
            }
            NativeFileDrop::Exit => {
                self.stash_hover(None, cx);
                self.clear_file_drag_hover(cx);
                false
            }
        }
    }

    pub fn native_drop_feedback(&self, scale: f32) -> Option<bosun_win::drop_feedback::DropFeedback> {
        self.hovered_file_pane.as_ref().and_then(|id| self.panes.get(id))?.native_drop_feedback(scale)
    }

    fn file_drop_scroll_pane(&self) -> Option<&str> {
        let id = self.hovered_file_pane.as_deref()?;
        let panel = self.panes.get(id)?;
        let position = panel.drop_pointer()?;
        (self.file_drop_pane_at(position) == Some(id) && panel.drop_autoscroll_speed() != 0.0).then_some(id)
    }

    pub fn file_drop_can_scroll(&self) -> bool {
        self.file_drop_scroll_pane().is_some()
    }

    pub fn file_drop_scroll_tick(&mut self, elapsed: Duration, cx: &mut Context<Self>) {
        if let Some(id) = self.file_drop_scroll_pane().map(str::to_owned) {
            if let Some(panel) = self.panes.get_mut(&id) {
                panel.drop_autoscroll_tick(elapsed, cx);
            }
            self.ensure_scroll_ticker(&id, cx);
        }
    }

    fn move_file_drag(&mut self, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, cx: &mut Context<Self>) {
        let Some(paths) = event.dragged_item().downcast_ref::<gpui::ExternalPaths>() else { return; };
        if self.stash_hover(Some(event.event.position), cx) {
            self.clear_file_drag_hover(cx);
            return;
        }
        let sources = self.file_drag_sources(paths);
        self.hover_file_at(&sources, event.event.position, bosun_win::drag_drop::current_modifiers(), false, cx);
        if self.hovered_file_pane.is_none() { return; }
        if self.file_drag_keys_running { return; }
        self.file_drag_keys_running = true;
        cx.spawn(async |this, cx| {
            let mut previous = Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_millis(file_panel::AUTO_SCROLL_FRAME_MS)).await;
                let now = Instant::now();
                let elapsed = now - previous;
                previous = now;
                let keep = this.update(cx, |root, cx| {
                    let keep = root.hovered_file_pane.as_ref().and_then(|id| root.panes.get_mut(id))
                        .is_some_and(|panel| panel.refresh_drop_modifiers(cx));
                    if keep {
                        root.file_drop_scroll_tick(elapsed, cx);
                    } else {
                        root.file_drag_keys_running = false;
                        if !cx.has_active_drag() {
                            root.clear_file_drag_hover(cx);
                            root.end_file_drag();
                        }
                    }
                    keep
                }).unwrap_or(false);
                if !keep { break; }
            }
        }).detach();
    }

    pub(crate) fn clear_file_drag_hover(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.hovered_archive.take().and_then(|id| self.archive_pages.get(&id)) {
            page.update(cx, |p,cx| { p.drop_hover = false; cx.notify(); });
        }
        if let Some(id) = self.hovered_file_pane.take() {
            if let Some(panel) = self.panes.get_mut(&id) {
                panel.clear_drop_hover(cx);
            }
        }
    }

    pub(crate) fn activate_tab(&mut self, pid: &str, index: usize, cx: &mut Context<Self>) {
        self.activate_pane(pid, cx);
        if self.panel_mut_for(pid).switch_tab(index, cx) {
            self.dirty = true;
            cx.notify();
        }
    }

    fn tab_action(&mut self, action: &str, cx: &mut Context<Self>) {
        let tab = match action {
            "tab.reopen" => self.closed_tabs.pop(),
            "tab.duplicate" if !self.workspace_empty && self.active_panel().directory_path().is_some() => {
                let panel = self.active_panel_mut();
                panel.sync_active_tab();
                let mut tab = panel.active_tab_state().clone();
                tab.pinned = false;
                Some(tab)
            }
            "tab.pin" if !self.workspace_empty => {
                let panel = self.active_panel_mut();
                let index = panel.active_tab_index();
                panel.tabs[index].pinned = !panel.tabs[index].pinned;
                self.persist_after_action();
                cx.notify();
                return;
            }
            _ => None,
        };
        let Some(tab) = tab else {
            self.show_toast(if action == "tab.reopen" { crate::tr_src!("root", "没有可恢复的文件夹页签") } else { crate::tr_src!("root", "请先打开文件夹") },
                crate::status_bar::ToastKind::Error, cx);
            return;
        };
        if self.workspace_empty {
            self.workspace_empty = false;
            self.departing_last_tab = None;
            let panel = self.active_panel_mut();
            panel.tabs[0] = tab;
            panel.apply_active_tab(cx);
        } else {
            self.active_panel_mut().receive_tab(tab, cx);
        }
        self.persist_after_action();
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, pid: &str, index: usize, cx: &mut Context<Self>) -> bool {
        if self.workspace_empty { return false; }
        let Some(panel) = self.panes.get(pid) else { return false };
        if index >= panel.tab_count() {
            return false;
        }
        if panel.tabs[index].pinned {
            self.show_toast(crate::tr_src!("root", "请先取消固定页签（Ctrl+Alt+P）"), crate::status_bar::ToastKind::Error, cx);
            return false;
        }
        if let Some(location) = panel.tab_location(index) {
            if self.viewer_dirty(pid, location) {
                self.warn_unsaved_preview(cx);
                return false;
            }
        }
        let last = panel.tab_count() == 1;
        // 工具页依赖运行中的实体，不能只凭 URI 重建。
        if panel.tab_location(index).is_some_and(|uri| uri.starts_with("fs:")) {
            let panel = self.panel_mut_for(pid);
            panel.sync_active_tab();
            let tab = panel.tabs[index].clone();
            if self.closed_tabs.len() == 20 { self.closed_tabs.remove(0); }
            self.closed_tabs.push(tab);
        }
        if last {
            if self.pane_count() > 1 {
                return self.close_pane(pid, cx).is_ok();
            }
            let title = self.panel_for(pid).tab_entries().into_iter().next().map(|(_, title, _)| title);
            self.begin_pointer_gesture();
            self.departing_last_tab = title.map(|title| (title, Instant::now()));
            self.active_panel_mut().reset_for_empty_workspace(cx);
            self.workspace_empty = true;
            self.prune_batch_rename_pages();
            self.left.cancel_scroll_restore("tree");
            self.persist_after_action();
            cx.notify();
            return true;
        }
        let closed = self.panel_mut_for(pid).close_tab(index, cx);
        if closed {
            self.prune_batch_rename_pages();
            self.dirty = true;
            cx.notify();
        }
        closed
    }

    fn prune_batch_rename_pages(&mut self) {
        self.download_pages.retain(|pane, _| self.panes.get(pane).is_some_and(|panel| {
            (0..panel.tab_count()).any(|index| panel.tab_location(index).is_some_and(|location| location == "downloads:"))
        }));
        if self.batch_renames.is_empty() && self.compare_pages.is_empty() && self.archive_pages.is_empty() { return; }
        let mut open = std::collections::HashSet::new();
        let mut open_compare = std::collections::HashSet::new();
        let mut open_archives = std::collections::HashSet::new();
        let mut keep = |location: &str| {
            match Location::parse(location) {
                Ok(Location::BatchRename(id)) => { open.insert(id); }
                Ok(Location::Compare(id)) => { open_compare.insert(id); }
                Ok(Location::Archive(id)) => { open_archives.insert(id); }
                _ => {}
            }
        };
        for panel in self.panes.values() {
            for index in 0..panel.tab_count() {
                if let Some(location) = panel.tab_location(index) { keep(location); }
            }
        }
        for (index, workspace) in self.workspaces.entries.iter().enumerate() {
            if index == self.workspaces.active { continue; }
            for tab in workspace.session.panes.iter().flat_map(|pane| &pane.tabs) { keep(&tab.location); }
        }
        self.batch_renames.retain(|id, _| open.contains(id));
        self.compare_pages.retain(|id, _| open_compare.contains(id));
        self.archive_pages.retain(|id, _| open_archives.contains(id));
    }

    pub(crate) fn new_tab(&mut self, pid: &str, cx: &mut Context<Self>) {
        if self.workspace_empty {
            self.workspace_empty = false;
            self.dirty = true;
            cx.notify();
            return;
        }
        self.activate_pane(pid, cx);
        if self.panel_mut_for(pid).new_tab(cx) {
            self.dirty = true;
            cx.notify();
        }
    }

    pub(crate) fn go_back(&mut self, pid: &str, cx: &mut Context<Self>) {
        if self.viewer_dirty(pid, self.panel_for(pid).location()) {
            self.warn_unsaved_preview(cx);
            return;
        }
        self.activate_pane(pid, cx);
        if self.panel_mut_for(pid).go_back(cx) {
            self.dirty = true;
            cx.notify();
        }
    }

    pub(crate) fn go_forward(&mut self, pid: &str, cx: &mut Context<Self>) {
        if self.viewer_dirty(pid, self.panel_for(pid).location()) {
            self.warn_unsaved_preview(cx);
            return;
        }
        self.activate_pane(pid, cx);
        if self.panel_mut_for(pid).go_forward(cx) {
            self.dirty = true;
            cx.notify();
        }
    }

    pub(crate) fn go_up(&mut self, pid: &str, cx: &mut Context<Self>) {
        self.activate_pane(pid, cx);
        if self.panel_mut_for(pid).go_up(cx) {
            self.dirty = true;
            cx.notify();
        }
    }

    /// 下一个可用窗格 id：取最小的 pN，避免关掉 p2 再切分时 id 一路膨胀。
    fn next_pane_id(&self) -> String {
        for index in 1..=MAX_PANES + 1 {
            let candidate = format!("p{index}");
            if !self.panes.contains_key(&candidate) && !self.layout.contains(&candidate) {
                return candidate;
            }
        }
        format!("p{}", self.panes.len() + 1)
    }

    pub(crate) fn split_block_reason(&self, rect: Rect, direction: SplitDirection) -> Option<&'static str> {
        if self.workspace_empty {
            return Some(crate::tr_src!("root", "先打开一个标签页"));
        }
        if self.pane_count() >= MAX_PANES {
            return Some(crate::tr_src!("root", "已达到窗格数量上限"));
        }
        // 留下能放下导航按钮和地址栏的宽度，与至少数行文件的高度。
        if direction.is_horizontal() && rect.width < 2. * 200. + SPLITTER_SIZE {
            Some(crate::tr_src!("root", "窗格宽度不足，无法左右分栏"))
        } else if !direction.is_horizontal() && rect.height < 2. * 124. + SPLITTER_SIZE {
            Some(crate::tr_src!("root", "窗格高度不足，无法上下分栏"))
        } else {
            None
        }
    }

    /// 切分：新窗格沿用被切分窗格的位置与视图，成为活动窗格（与 VSCode 的 split 一致）。
    pub fn split_pane(
        &mut self,
        pid: &str,
        direction: SplitDirection,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(rect) = self.center_area
            .and_then(|area| self.layout.geometry(area).panes.into_iter().find(|pane| pane.pane == pid))
            .map(|pane| pane.rect)
        {
            if let Some(reason) = self.split_block_reason(rect, direction) {
                return Err(reason.to_string());
            }
        }
        let source = self
            .panes
            .get(pid)
            .ok_or_else(|| crate::tr_src_args!("root", "窗格不存在：{pid}", "窗格不存在：{pid}", &[("pid", &(pid))]))?
            .to_pane_state(pid);
        let new_id = self.next_pane_id();
        self.layout.split(pid, direction, &new_id)?;
        self.pane_drag = None;
        let mut init = PanelInit::from_pane(&source);
        if source.location.starts_with("batch-rename:") {
            init.location = self.panel_for(pid).batch_rename_source_location();
        }
        init.folder_views = self.folder_views.clone();
        init.remember_folder_zoom = self.settings.bool_value("view.rememberZoomPerFolder");
        init.tabs = Vec::new();
        init.active_tab = 0;
        init.selected = Vec::new();
        init.scroll_offset = 0.0;
        // 新窗格继承全局设置（隐藏项/目录优先/滚动手感/删除确认）：否则切分出来的窗格
        // 会回到默认设置，看起来像"设置只对老窗格生效"。
        init.show_hidden = self.settings.bool_value("view.showHidden");
        init.sort.folders_first = self.settings.bool_value("view.foldersFirst");
        init.tuning = self.scroll_tuning();
        init.search_limit = self.settings.int_value("search.resultLimit") as u32;
        self.panes.insert(new_id.clone(), FilePanel::new(init, cx));
        if let Some(panel) = self.panes.get_mut(&new_id) {
            panel.set_delete_policy(
                self.settings.bool_value("files.confirmTrash"),
                self.settings.bool_value("files.permanentDeleteConfirm"),
            );
        }
        self.active_pane = new_id;
        self.dirty = true;
        self.save_session();
        cx.notify();
        Ok(())
    }

    pub fn close_pane(&mut self, pid: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if self.pane_count() <= 1 {
            return Err(crate::tr_src!("root", "至少要保留一个窗格").to_string());
        }
        if self.viewers.iter().any(|((pane, _), host)| pane == pid && host.editor_dirty()) {
            self.warn_unsaved_preview(cx);
            return Err(crate::tr_src!("root", "预览有未保存的修改").to_owned());
        }
        let neighbor = self.layout.close(pid)?;
        self.pane_drag = None;
        self.begin_pointer_gesture();
        if matches!(&self.scroll_drag, Some(ScrollDrag::Pane(pane)) if pane == pid) {
            self.finish_scroll_drag(cx);
        }
        if let Some(mut panel) = self.panes.remove(pid) {
            panel.remember_folder_view();
            if let Some((_, title, _)) = panel.tab_entries().into_iter().find(|(_, _, active)| *active) {
                self.departing_pane_titles.insert(pid.to_owned(), title);
            }
        }
        self.prune_batch_rename_pages();
        if self.active_pane == pid {
            self.active_pane = neighbor;
        }
        self.dirty = true;
        self.save_session();
        cx.notify();
        Ok(())
    }

    // ---- 外壳 ----

    /// 当前窗口宽（逻辑像素）。右栏内容宽的 60% 上限要用它；
    /// 用上一帧的窗口几何就够：GPUI 在 resize 后会重绘一帧。
    fn window_width(&self) -> f32 {
        self.geometry.width as f32
    }

    pub(crate) fn toggle_shell(&mut self, target: ShellTarget, cx: &mut Context<Self>) {
        self.shell.toggle(target);
        let target_label = shell_target_label(target);
        let action = if self.shell.visible_of(target) { crate::tr_src!("root", "展开") } else { crate::tr_src!("root", "收起") };
        self.output.push(crate::tr_src_args!("root", "{}：{}", "{label}：{action}", &[("label", &target_label), ("action", &action)]));
        self.dirty = true;
        cx.notify();
    }

    /// 点左侧栏的视图页签。
    ///
    /// Qt 的语义（设计意图 #7「边栏开关就是工具图标本身」）：点**已激活**的那个页签
    /// 收起整条左栏，点别的页签切换并展开。所以左栏没有独立的折叠按钮，
    /// 页签同时承担「切换视图」和「开关侧栏」两件事。
    pub(crate) fn click_left_tab(&mut self, view: &str, cx: &mut Context<Self>) {
        let view = normalize_left_view(view);
        let same = self.shell.left.visible && view_of_session(&self.shell.left.view) == view;
        if same {
            self.shell.left.visible = false;
            self.output.push(crate::tr_src!("root", "左侧栏：收起").to_string());
        } else {
            self.set_left_view(view, cx);
            if !self.shell.left.visible {
                self.shell.left.visible = true;
                self.output.push(crate::tr_src!("root", "左侧栏：展开").to_string());
            }
        }
        self.dirty = true;
        cx.notify();
    }

    /// 点右侧图标栏的工具图标。
    ///
    /// 与左栏同一条规则，但作用对象是**内容区**：图标栏常驻，收起只收内容区，
    /// 图标本身就是那个开关（所以没有独立开关按钮）。
    pub(crate) fn click_right_tool(&mut self, tool: &str, cx: &mut Context<Self>) {
        if self.shell.right.view == tool {
            self.shell.right.visible = !self.shell.right.visible;
            self.output.push(crate::tr_src_args!("root", "右侧栏：{}", "右侧栏：{arg0}", &[("arg0", &(if self.shell.right.visible { "展开" } else { "收起" }))]));
        } else {
            self.shell.right.view = tool.to_string();
            self.shell.right.visible = true;
            self.output.push(crate::tr_src!("root", "右侧栏：展开").to_string());
        }
        if self.git_tool_visible() {
            let source = self.git_candidate();
            self.git_workspace.poll(source, true, cx);
        }
        self.dirty = true;
        cx.notify();
    }

    /// 切换左栏视图。左栏有三个视图：目录树(tree) / 快速访问(quickaccess) / 此电脑(thispc)。
    ///
    /// 会话 schema（M3a，core 里的 SidebarLayout::sanitized）只认 nav/thispc/recycle，
    /// 所以落盘时把三个视图映射到这三个值（tree→nav / thispc→thispc /
    /// quickaccess→recycle），对外（探针 state.leftView）一律用新的名字。
    /// 真实值另外写进 left-sidebar.json，读取时以会话值为准、缺失才回落侧车。
    pub(crate) fn set_left_view(&mut self, view: &str, cx: &mut Context<Self>) {
        let view = normalize_left_view(view);
        let stored = session_view_of(view);
        if self.shell.left.view != stored {
            self.shell.left.view = stored.to_string();
            self.dirty = true;
            cx.notify();
        }
        // 左栏自己的视图状态（决定渲染哪份正文）与 shell.left.view 是同一件事的两面：
        // 前者是 UI 的规范名，后者是会话槽位值。
        self.left.set_view(view, cx);
    }

    pub(crate) fn set_bottom_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.shell.panel.active_tab = index.min(shell::BOTTOM_TABS.len() - 1);
        self.shell.panel.visible = true;
        self.dirty = true;
        cx.notify();
    }

    /// 写入外壳尺寸。右栏走 UI 侧的夹取（150..min(720, 60%)），
    /// 左栏/下栏仍交给 core 的 clamp（本轮不改 core）。
    pub(crate) fn set_shell_size(
        &mut self,
        target: ShellTarget,
        value: f64,
        cx: &mut Context<Self>,
    ) {
        self.apply_shell_size(target, value);
        self.dirty = true;
        cx.notify();
    }

    fn apply_shell_size(&mut self, target: ShellTarget, value: f64) {
        match target {
            ShellTarget::Right => {
                let width = shell::clamp_right_content(value as f32, self.window_width());
                self.shell.right.width = width as f64;
            }
            _ => self.shell.set_width(target, value),
        }
    }

    /// 双击分隔条：回到该区域的默认宽度/高度（与 VSCode 的 double-click reset 一致）。
    pub(crate) fn reset_shell_size(&mut self, target: ShellTarget, cx: &mut Context<Self>) {
        let default = ShellLayout::default().width_of(target);
        self.apply_shell_size(target, default);
        self.dirty = true;
        self.save_session();
        cx.notify();
    }

    pub(crate) fn shell_dragging(&self, target: ShellTarget) -> bool {
        self.shell_drag.as_ref().is_some_and(|drag| drag.target == target)
    }

    pub(crate) fn begin_shell_drag(
        &mut self,
        target: ShellTarget,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.pane_drag = None;
        self.shell_drag = Some(ShellDrag {
            target,
            start: event.position,
            start_size: self.shell.width_of(target),
        });
        // 新一次拖动让上一次的「停手落盘」约作废：否则旧约会在这次拖动中途写盘。
        self.shell_commit_at = None;
        self.shell_commit_generation = self.shell_commit_generation.wrapping_add(1);
        cx.notify();
    }

    fn update_shell_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            // 在窗口外松开鼠标后，下一次移入仍要结束上一次拖动。
            self.end_shell_drag(cx);
            return;
        }
        if let Some(drag) = &self.pane_drag {
            let ratio = drag.ratio(event.position);
            if self.layout.ratio_at(drag.split.index) != Some(ratio) {
                self.layout.set_ratio(drag.split.index, ratio);
                cx.notify();
            }
            return;
        }
        let Some(drag) = self.shell_drag.as_ref() else {
            return;
        };
        let target = drag.target;
        let dx = f32::from(event.position.x - drag.start.x) as f64;
        let dy = f32::from(event.position.y - drag.start.y) as f64;
        let value = match target {
            // 左栏向右拖变宽；右栏向左拖变宽（分隔条在它左边）；下栏向上拖变高。
            ShellTarget::Left => drag.start_size + dx,
            ShellTarget::Right => drag.start_size - dx,
            ShellTarget::Panel => drag.start_size - dy,
        };
        // 拖动中每帧**只改内存**：写盘延到停手 400ms（见 end_shell_drag）。
        // Qt 的分隔条也是这个节奏：每帧写会话既没意义也磨盘。
        self.apply_shell_size(target, value);
        self.dirty = true;
        cx.notify();
    }

    /// 松手：不同步落盘，而是约 400ms 后写一次（拖动期间的每一帧都不该写盘）。
    fn end_shell_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.pane_drag.take() {
            if self.layout.ratio_at(drag.split.index) != Some(drag.initial) {
                self.save_session();
            }
            cx.notify();
            return;
        }
        if self.shell_drag.take().is_none() {
            return;
        }
        self.dirty = true;
        self.shell_commit_generation = self.shell_commit_generation.wrapping_add(1);
        let generation = self.shell_commit_generation;
        self.shell_commit_at = Some(Instant::now());
        // 为什么需要一个定时器而不是「下一帧再写」：停手后可能再也没有帧
        // （用户不动鼠标、画面也没有别的变化），那一笔宽度就永远停在内存里，重启即丢。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(theme::SHELL_WIDTH_COMMIT_MS))
                .await;
            let _ = this.update(cx, |root, cx| root.commit_shell_width(generation, cx));
        })
        .detach();
        cx.notify();
    }

    /// 门到期检查：返回 true 表示「刚刚解冻，需要一次落盘」。
    ///
    /// 为什么放在轮询循环里而不是只放在 render：GPUI 空闲时不出帧（只有 notify 才重绘），
    /// 「首帧后 700ms」这个时刻没有别的东西会唤醒它，于是 widthWritten 会永远是 false。
    fn shell_gate_tick(&mut self) -> bool {
        if self.shell_drag.is_some() || self.shell_commit_at.is_some() {
            return false;
        }
        if self.width_ready() && !self.width_written {
            self.dirty = true;
            return true;
        }
        false
    }

    /// 停手 400ms 到点：解冻宽度并落盘一次。代号不符说明用户又拖了，这一笔作废。
    fn commit_shell_width(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation != self.shell_commit_generation || self.shell_drag.is_some() {
            return;
        }
        self.shell_commit_at = None;
        self.dirty = true;
        if self.width_ready() {
            self.save_session();
            cx.notify();
        }
    }

    // ---- P3：窗口观感（caption 悬停 / 关闭过渡 / surfaceAlpha 透传） ----

    /// 真实光标采样落地（app 以 60ms 节奏调用）。
    ///
    /// 探针设了强制值时忽略真实光标：验收不允许注入鼠标，所以必须有一个
    /// 「假装停在关闭按钮上」的入口，而它走的还是同一条渲染路径。
    pub fn set_caption_hover(&mut self, hover: Option<CaptionPart>, cx: &mut Context<Self>) {
        if self.caption_hover_forced.is_some() {
            return;
        }
        let next = hover.unwrap_or(CaptionPart::None);
        if next != self.caption_hover {
            self.caption_hover = next;
            cx.notify();
        }
    }

    /// 探针强制 caption 悬停。None = 恢复跟随真实光标。
    pub fn force_caption_hover(&mut self, hover: Option<CaptionPart>, cx: &mut Context<Self>) {
        self.caption_hover_forced = hover;
        self.caption_hover = hover.unwrap_or(CaptionPart::None);
        cx.notify();
    }

    pub fn caption_hover(&self) -> CaptionPart {
        self.caption_hover
    }

    /// 关闭过渡的第一步。
    ///
    /// 返回 true = 已经在淡出（这次 close 放行，让窗口真的关掉）；
    /// false = 第一次（调用方拦下这次 close 并启动淡出）。
    pub fn begin_close(&mut self, cx: &mut Context<Self>) -> Option<bool> {
        if crate::tasks::busy() || bosun_win::file_ops::is_busy() {
            self.set_bottom_tab(1, cx);
            self.show_toast(crate::tr_src!("root", "仍有任务未完成，请等待完成或在任务中心取消后退出"), crate::status_bar::ToastKind::Error, cx);
            return None;
        }
        if self.viewers.values().any(WebViewHost::editor_dirty) {
            self.warn_unsaved_preview(cx);
            return None;
        }
        if self.closing.is_some() {
            return Some(true);
        }
        self.close_settings_window(cx);
        self.closing = Some(Instant::now());
        self.close_progress = 0.0;
        // 拦截关闭的这一刻就落一次会话：淡出期间进程可能被强杀，别只等 quit 回调。
        self.save_session();
        cx.notify();
        Some(false)
    }

    pub fn close_animation_duration(&self) -> Duration {
        self.motion_pace().duration(theme::CLOSE_FADE_MS)
    }

    pub(crate) fn motion_pace(&self) -> crate::motion::Pace {
        crate::motion::Pace::from_settings(&self.settings)
    }

    pub fn set_close_progress(&mut self, progress: f32, cx: &mut Context<Self>) {
        self.close_progress = crate::motion::ease_in_out(progress);
        cx.notify();
    }

    /// `state.sidebar` / `widthReady` / `captionHover` / `surfaceAlpha` 的唯一来源。
    ///
    /// 三宽度直接来自 `shell::sidebar_widths`（渲染同一条公式），所以「收起时宽度 0」
    /// 不可能只在 state 里成立、界面上却留着空条。
    pub fn download_state(&self, cx: &gpui::App) -> Value {
        self.downloads.read(cx).probe()
    }

    pub fn shell_state(&self) -> Value {
        let window_width = self.window_width();
        let left = shell::sidebar_widths(
            SidebarSide::Left,
            self.shell.left.visible,
            self.shell.left.width as f32,
            window_width,
        );
        let right = shell::sidebar_widths(
            SidebarSide::Right,
            self.shell.right.visible,
            self.shell.right.width as f32,
            window_width,
        );
        let caption_hover = match self.caption_hover {
            CaptionPart::None => Value::Null,
            part => json!(part.as_str()),
        };
        let forced = match self.caption_hover_forced {
            None => Value::Null,
            Some(part) => json!(part.as_str()),
        };
        json!({
            "windowPage": self.window_page.map(|page| match page {
                WindowPage::About => json!({ "kind": "about" }),
                WindowPage::WorkspaceAppearance { index, draft, locale } => {
                    json!({ "kind": "workspaceAppearance", "index": index, "draft": draft, "locale": locale })
                }
            }),
            "workspaces": {
                "active": self.workspaces.active,
                "locale": crate::i18n::current(),
                "globalLocale": crate::i18n::global(&self.settings),
                "languagePicker": self.language_picker.is_some(),
                "locales": self.workspaces.entries.iter().map(|workspace| workspace.locale).collect::<Vec<_>>(),
                "appearance": self.workspaces.current().appearance,
                "effectiveDark": self.applied_theme.map(|(_, dark)| dark),
                "recent": self.workspaces.recent,
                "closed": self.workspaces.closed,
                "titlebarLayout": self.settings.text_value(WORKSPACE_LAYOUT),
                "names": self.workspaces.entries.iter().map(|workspace| &workspace.name).collect::<Vec<_>>(),
            },
            "fileMenu": self.file_menu.as_ref().map(file_panel::file_menu::FileMenu::probe),
            "fileMenuClosing": self.closing_file_menu.is_some(),
            "contentSearch": self.active_panel().everything.probe(),
            "searchSuggestions": self.active_panel().search_suggestions(),
            "previewStandbyReady": self.preview_spare.as_ref().is_some_and(WebViewHost::page_ready),
            "viewerStartup": self.viewers.get(&(self.active_pane.clone(), self.active_panel().location().to_owned())).map(|host| json!({
                "nativeText": host.initial_text().is_some(),
                "monacoReady": host.monaco_ready(),
                "pageContent": host.viewer_content_ready(),
                "standbyReady": self.viewer_spares.iter().filter(|host| host.monaco_ready()).count(),
            })),
            "sidebar": {
                "left": {
                    "width": left.preferred,
                    "visible": self.shell.left.visible,
                    "railWidth": SidebarSide::Left.rail_width(),
                    "total": shell::sidebar_total_width(
                        SidebarSide::Left,
                        self.shell.left.visible,
                        self.shell.left.width as f32,
                        window_width,
                    ),
                    "preferred": left.preferred,
                    "min": left.min,
                    "max": left.max,
                    "view": view_of_session(&self.shell.left.view),
                },
                "right": {
                    "width": right.preferred,
                    "visible": self.shell.right.visible,
                    "railWidth": SidebarSide::Right.rail_width(),
                    "total": shell::sidebar_total_width(
                        SidebarSide::Right,
                        self.shell.right.visible,
                        self.shell.right.width as f32,
                        window_width,
                    ),
                    "preferred": right.preferred,
                    "min": right.min,
                    "max": right.max,
                    "tool": self.shell.right.view,
                    "gitWorkspace": if self.shell.right.visible && self.shell.right.view == "git" {
                        self.git_workspace.probe(self.git_source())
                    } else {
                        Value::Null
                    },
                },
            },
            "widthReady": self.width_ready(),
            "widthWritten": self.width_written,
            "widthGateMs": theme::SHELL_WIDTH_GATE_MS,
            "widthCommitMs": theme::SHELL_WIDTH_COMMIT_MS,
            "dragging": self.shell_drag.is_some() || self.pane_drag.is_some(),
            "captionHover": caption_hover,
            "captionHoverForced": forced,
            "captionPollMs": theme::CAPTION_POLL_MS,
            "surfaceAlpha": theme::surface_alpha(),
            "resizeBorder": theme::RESIZE_BORDER_DIP,
            "titlebarHeight": theme::TITLEBAR_HEIGHT,
            "captionButton": [theme::CAPTION_BUTTON_WIDTH, theme::TITLEBAR_HEIGHT],
            "closing": self.closing.is_some(),
            "closeProgress": self.close_progress,
            "closeFadeMs": self.close_animation_duration().as_millis(),
            "motionPace": self.settings.text_value(bosun_core::settings::MOTION_PACE),
            "nativeFileDropInstalled": self.native_file_drop_installed,
            "stash": self.stash.state(),
            "fileDrop": self.panes.iter().filter_map(|(id, panel)| {
                panel.drop_visual_state().map(|state| (id, state))
            }).collect::<BTreeMap<_, _>>(),
            "interactionMotion": {
                "split": self.pane_motion.animating(),
                "tabStrip": self.active_panel().motion_state(),
                "workspaceTabs": self.workspace_strip.fractions(),
                "tree": self.left.branch_motion.is_some(),
            },
            "shellReveal": [self.left_reveal.value, self.right_reveal.value, self.bottom_reveal.value],
        })
    }

    /// `shell` 探针：P3 的侧栏语义与窗口观感。
    ///
    /// 与界面共用同一批函数：`clickTab` / `clickTool` 走的就是真实点击处理器，
    /// 不是「探针专用分支」——否则测过的和用户点到的会是两套代码。
    pub fn probe_shell(
        &mut self,
        action: &str,
        target: &str,
        value: Option<f64>,
        view: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let action = action.trim().to_ascii_lowercase();
        match action.as_str() {
            "togglesidebar" | "toggle" => {
                let side = parse_sidebar_side(target)?;
                match side {
                    SidebarSide::Left => self.toggle_shell(ShellTarget::Left, cx),
                    SidebarSide::Right => self.toggle_shell(ShellTarget::Right, cx),
                }
            }
            "setwidth" => {
                let side = parse_sidebar_side(target)?;
                let value = value.ok_or_else(|| "shell setWidth needs value".to_string())?;
                match side {
                    SidebarSide::Left => self.set_shell_size(ShellTarget::Left, value, cx),
                    SidebarSide::Right => self.set_shell_size(ShellTarget::Right, value, cx),
                }
            }
            "clicktab" => {
                let view = view.ok_or_else(|| "shell clickTab needs view".to_string())?;
                self.click_left_tab(view, cx);
            }
            "clicktool" => {
                let tool = view.unwrap_or(target);
                let tool = tool.trim();
                if !shell::RIGHT_TOOLS.iter().any(|(key, _, _)| *key == tool) {
                    return Err(crate::tr_src_args!("root", "未知的右侧工具：{tool}", "未知的右侧工具：{tool}", &[("tool", &(tool))]));
                }
                self.click_right_tool(tool, cx);
            }
            "captionhover" => {
                if target.eq_ignore_ascii_case("auto") {
                    self.force_caption_hover(None, cx);
                } else {
                    let part = CaptionPart::parse(target).ok_or_else(|| {
                        format!("captionHover must be auto|none|min|max|close, got {target}")
                    })?;
                    self.force_caption_hover(Some(part), cx);
                }
            }
            other => {
                return Err(format!(
                    "shell action must be toggleSidebar|setWidth|clickTab|clickTool|captionHover, got {other}"
                ))
            }
        }
        // 探针写宽度也走同一条 700ms 门：门内只改内存（state.widthWritten 会说实话）。
        // 回包同时带上 layoutSummary：脚本可以在**一次回包**里比较
        // `result.sidebar.left.view` 与 `result.layoutSummary.left.view`（两者同源）。
        let mut value = self.shell_state();
        if let Value::Object(map) = &mut value {
            map.insert("layoutSummary".to_string(), self.layout_summary());
        }
        Ok(value)
    }

    pub(crate) fn workspace_name(&self) -> &str {
        &self.workspaces.current().name
    }

    pub(crate) fn uses_workspace_tabs(&self) -> bool {
        self.settings.text_value(WORKSPACE_LAYOUT) == "tabs"
    }

    pub(crate) fn workspace_count(&self) -> usize {
        self.workspaces.entries.len()
    }

    pub(crate) fn workspace_tabs(&self, capacity: usize) -> Vec<(usize, &str, WorkspaceAppearance, bool)> {
        let mut visible: Vec<_> = self.workspaces.recent.iter().copied().take(capacity).collect();
        // 最近使用决定哪些标签可见。已经可见的标签保持原有相对顺序。
        visible.sort_unstable();
        visible.into_iter().map(|index| {
            let workspace = &self.workspaces.entries[index];
            (index, workspace.name.as_str(), workspace.appearance, index == self.workspaces.active)
        }).collect()
    }

    pub(crate) fn open_workspace_overflow(
        &mut self,
        overflow: palette::WorkspaceOverflow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette(PaletteMode::Workspaces, None, window, cx);
        if let Some(palette) = &mut self.palette {
            palette.workspace_overflow = Some(overflow);
            palette.selected = 0;
        }
    }

    pub(crate) fn activate_workspace_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index == self.workspaces.active {
            return;
        }
        if let Err(error) = self.switch_workspace(index, window, cx) {
            self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
            return;
        }
        self.persist_after_action();
        self.focus_active_list(window, cx);
        cx.notify();
    }

    pub(crate) fn close_workspace_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.workspaces.clone();
        if !next.close(index) {
            return;
        }
        if let Err(error) = self.apply_workspace_change(next, false, window, cx) {
            self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
            return;
        }
        self.persist_after_action();
        self.focus_active_list(window, cx);
        cx.notify();
    }

    pub(crate) fn workspace_entries(&self, mode: PaletteMode, query: &str, visible_tabs: &[usize]) -> Vec<PaletteEntry> {
        let entry = |id: &str, label: &str| PaletteEntry {
            id: id.into(),
            label: label.into(),
            shortcut: String::new(),
        };
        match mode {
            PaletteMode::WorkspaceCreate => {
                vec![entry("workspace.create", crate::i18n::tr("workspace.commandCreate", "新建并打开工作区"))]
            }
            PaletteMode::WorkspaceRename => {
                vec![entry("workspace.rename", crate::i18n::tr("workspace.commandRename", "保存工作区名称"))]
            }
            _ => {
                let query = query.trim();
                let mut matches: Vec<_> = self.workspaces.entries.iter().enumerate()
                    .filter(|(index, _)| !visible_tabs.contains(index))
                    .filter_map(|(index, workspace)| {
                        let score = palette::fuzzy_score(query, &workspace.name)?;
                        Some((score, PaletteEntry {
                            id: format!("workspace:{index}"),
                            label: workspace.name.clone(),
                            shortcut: if index == self.workspaces.active { crate::i18n::tr("workspace.current", "当前").into() }
                                else if self.workspaces.closed.contains(&index) { crate::i18n::tr("workspace.closed", "已关闭").into() }
                                else { String::new() },
                        }))
                    }).collect();
                matches.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                let mut entries: Vec<_> = matches.into_iter().map(|(_, entry)| entry).collect();
                entries.push(entry("workspace.create.open", crate::i18n::tr("workspace.commandCreateOpen", "新建工作区…")));
                if query.is_empty() {
                    entries.push(entry("workspace.rename.open", crate::i18n::tr("workspace.commandRenameOpen", "重命名当前工作区…")));
                    entries.push(entry("workspace.appearance", crate::i18n::tr("workspace.commandAppearance", "自定义当前工作区…")));
                    if self.workspaces.recent.len() > 1 {
                        entries.push(entry("workspace.close", crate::i18n::tr("workspace.commandClose", "关闭当前工作区")));
                    }
                }
                entries
            }
        }
    }

    fn run_workspace_action(
        &mut self,
        action: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if let Some(index) = action.strip_prefix("workspace:").and_then(|index| index.parse().ok()) {
            self.switch_workspace(index, window, cx)?;
            return Ok(json!({ "workspace": self.workspace_name() }));
        }
        let mut next = self.workspaces.clone();
        let query = self.palette.as_ref().map_or("", |palette| palette.text.as_str());
        let creating = action == "workspace.create";
        match action {
            "workspace.create" => {
                let name = next.validate_name(query, None)?;
                next.entries.push(Workspace {
                    name,
                    locale: None,
                    session: Session { window: self.geometry.clone(), ..Session::default() },
                    appearance: WorkspaceAppearance::default(),
                });
                next.activate(next.entries.len() - 1);
            }
            "workspace.rename" => {
                next.entries[next.active].name = next.validate_name(query, Some(next.active))?;
            }
            "workspace.close" => {
                if !next.close(next.active) {
                    return Err(crate::i18n::tr("workspace.keepOneOpen", "至少保留一个打开的工作区").to_owned());
                }
            }
            _ => return Err(crate::i18n::tr("workspace.notFound", "找不到该工作区").to_owned()),
        }
        self.apply_workspace_change(next, creating, window, cx)?;
        Ok(json!({ "workspace": self.workspace_name() }))
    }

    fn switch_workspace(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) -> Result<(), String> {
        if index >= self.workspace_count() {
            return Err(crate::i18n::tr("workspace.notFound", "找不到该工作区").to_owned());
        }
        if index == self.workspaces.active {
            return Ok(());
        }
        let mut next = self.workspaces.clone();
        next.activate(index);
        self.apply_workspace_change(next, false, window, cx)
    }

    fn apply_workspace_change(
        &mut self,
        mut next: Workspaces,
        creating: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let active = self.workspaces.active;
        let switching = next.active != active;
        if switching && self.viewers.values().any(WebViewHost::editor_dirty) {
            return Err(crate::i18n::tr("workspace.switchDirty", "请先保存，或在预览页放弃修改，再切换工作区").to_owned());
        }
        next.entries[active].session = self.workspace_snapshot(self.shell_for_disk());
        next.save(self.session_file.as_deref())
            .map_err(|error| crate::i18n::tr_args("workspace.saveFailed", "无法保存工作区：{error}", &[("error", &error)]))?;
        self.workspaces = next;
        if switching {
            self.sync_workspace_locale(cx);
            self.remember_workspace_folder_views();
            self.download_pages.clear();
            self.restore_workspace(creating, window.scale_factor(), cx);
            self.sync_theme(window, cx);
        }
        Ok(())
    }

    fn restore_workspace(&mut self, creating: bool, scale: f32, cx: &mut Context<Self>) {
        self.closed_tabs.clear();
        let session = workspaces::restored_session(&self.workspaces.current().session);
        self.begin_pointer_gesture();
        self.dismiss_file_menu(cx);
        self.pane_drag = None;
        self.shell_drag = None;
        self.scroll_drag = None;
        self.scroll_ticker_pane = None;
        self.scroll_ticker_generation = self.scroll_ticker_generation.wrapping_add(1);
        self.shell_commit_at = None;
        self.shell_commit_generation = self.shell_commit_generation.wrapping_add(1);
        self.last_status.clear();
        let mut viewers = std::mem::take(&mut self.viewers);
        if !viewers.is_empty() {
            // 原生 WebView 是子窗口，先隐藏，再在后台等待线程退出。
            for host in viewers.values_mut() {
                host.sync(RectPx::new(0., 0., 0., 0., scale), scale, false);
            }
            cx.background_executor().spawn(async move { drop(viewers) }).detach();
        }
        self.pane_motion = Default::default();
        self.panes = Self::panels_from_session(
            &session, &self.settings, &self.folder_views, !creating, cx,
        );
        self.layout = session.layout;
        self.active_pane = session.active_pane;
        self.workspace_empty = session.workspace_empty;
        self.shell = session.shell;
        self.shell_saved = self.shell.clone();
        self.width_written = false;
        let view = view_of_session(&self.shell.left.view);
        self.left.set_view(view, cx);
        self.sync_directory_watches();
    }

    pub(crate) fn workspace_label(&self, index: usize) -> &str {
        &self.workspaces.entries[index].name
    }

    pub(crate) fn workspace_locale(&self, index: usize) -> Option<crate::i18n::Locale> {
        self.workspaces.entries.get(index).and_then(|workspace| workspace.locale)
    }

    pub(crate) fn workspace_appearance(&self, index: usize) -> WorkspaceAppearance {
        self.workspaces.entries[index].appearance
    }

    pub(crate) fn active_workspace_appearance(&self) -> WorkspaceAppearance {
        self.workspaces.current().appearance
    }

    pub(crate) fn show_active_workspace_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_workspace_menu(self.workspaces.active, at, window, cx);
    }

    pub(crate) fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(policy) = &self.updates.managed {
            self.updates.managed_status = Some(policy.status());
        }
        self.open_window_page(WindowPage::About, window, cx);
    }

    pub(crate) fn customize_workspace(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspaces.entries.get(index) else { return; };
        self.open_window_page(WindowPage::WorkspaceAppearance {
            index, draft: workspace.appearance, locale: workspace.locale,
        }, window, cx);
    }

    fn open_window_page(&mut self, page: WindowPage, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_crumb_menu(cx);
        self.begin_pointer_gesture();
        self.dismiss_file_menu(cx);
        self.close_palette(cx);
        self.window_page = Some(page);
        window.focus(&self.window_page_focus, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn close_window_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_page = None;
        self.focus_active_list(window, cx);
        cx.notify();
    }

    pub(crate) fn handle_window_page_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if key == "escape" {
            self.close_window_page(window, cx);
        }
        cx.stop_propagation();
    }

    pub(crate) fn edit_workspace_appearance(&mut self, edit: impl FnOnce(&mut WorkspaceAppearance), cx: &mut Context<Self>) {
        if let Some(WindowPage::WorkspaceAppearance { draft, .. }) = &mut self.window_page {
            edit(draft);
            cx.notify();
        }
    }

    fn sync_workspace_locale(&self, cx: &mut Context<Self>) {
        if self.workspaces.apply_locale(&self.settings) {
            cx.refresh_windows();
        }
    }

    pub(crate) fn edit_workspace_locale(&mut self, choice: Option<crate::i18n::Locale>, cx: &mut Context<Self>) {
        if let Some(WindowPage::WorkspaceAppearance { locale, .. }) = &mut self.window_page {
            *locale = choice;
            cx.notify();
        }
    }

    pub(crate) fn commit_workspace_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(WindowPage::WorkspaceAppearance { index, draft, locale }) = self.window_page else { return; };
        if self.persist_workspace_preferences(index, draft, locale, cx) {
            self.close_window_page(window, cx);
        }
    }

    pub(crate) fn persist_workspace_appearance(&mut self, index: usize, appearance: WorkspaceAppearance, cx: &mut Context<Self>) -> bool {
        let Some(workspace) = self.workspaces.entries.get(index) else { return false; };
        self.persist_workspace_preferences(index, appearance, workspace.locale, cx)
    }

    fn persist_workspace_preferences(&mut self, index: usize, appearance: WorkspaceAppearance, locale: Option<crate::i18n::Locale>, cx: &mut Context<Self>) -> bool {
        let Some(workspace) = self.workspaces.entries.get_mut(index) else { return false; };
        let previous = std::mem::replace(&mut workspace.appearance, appearance);
        let previous_locale = std::mem::replace(&mut workspace.locale, locale);
        if previous != appearance || previous_locale != locale {
            if let Err(error) = self.workspaces.save(self.session_file.as_deref()) {
                self.workspaces.entries[index].appearance = previous;
                self.workspaces.entries[index].locale = previous_locale;
                self.show_toast(crate::i18n::tr_args("workspace.saveError", "无法保存工作区设置：{error}", &[("error", &error)]), crate::status_bar::ToastKind::Error, cx);
                return false;
            }
            self.sync_workspace_locale(cx);
            cx.notify();
        }
        true
    }

    // ---- 命令面板 ----

    pub fn open_palette(
        &mut self,
        mode: PaletteMode,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_crumb_menu(cx);
        let mut palette = Palette::new(mode, self.settings.int_value("search.resultLimit") as u32, cx);
        if let Some(text) = text {
            palette.text = text.to_string();
        }
        if mode == PaletteMode::Workspaces && palette.text.trim().is_empty() {
            palette.selected = self.workspaces.active;
        }
        palette.init_input(cx);
        self.palette = Some(palette);
        // 面板输入必须拿到焦点：列表的 key_down 会把字母当成"首字母跳转"吃掉。
        if let Some(palette) = &self.palette {
            window.focus(&palette.focus, cx);
        }
        cx.notify();
    }

    pub fn close_palette(&mut self, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn focus_content_pane(&mut self, pid: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_pane(pid, cx);
        Self::focus_host(window);
        self.focus_active_list(window, cx);
    }

    pub(crate) fn focus_host(window: &Window) {
        if let Some(hwnd) = bosun_win::host_window::hwnd_of(window) {
            if bosun_win::host_window::is_active(hwnd) && !bosun_win::host_window::has_keyboard_focus(hwnd) {
                bosun_win::host_window::focus_window(hwnd);
            }
        }
    }

    /// 把焦点还给活动窗格的列表：命令面板关闭后键盘必须能继续操作文件列表。
    pub(crate) fn focus_active_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = if self.window_page.is_some() {
            &self.window_page_focus
        } else {
            &self.active_panel().list_focus
        };
        window.focus(focus, cx);
    }

    /// Ctrl+F：把焦点交给活动窗格的过滤框（Qt 的 StandardKey.Find → searchField.forceActiveFocus）。
    ///
    /// 这里先落一次 filter_focused 再 notify：state 探针在下一帧之前就可能被读，
    /// 不能只等 render_pane 那一帧把标记补上。
    fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace_empty { return; }
        let pid = self.active_pane.clone();
        let focus = self.panel_for(&pid).list_focus.clone();
        window.focus(&focus, cx);
        self.panel_mut_for(&pid).mark_filter_focused();
        cx.notify();
    }

    // ---- M5a：独立设置窗口与即时设置 ----

    pub(crate) fn theme_override(&self) -> Option<bool> {
        let inherited = match self.settings.get("appearance.theme").and_then(Value::as_str) {
            Some("light") => Some(false),
            Some("dark") => Some(true),
            _ => None,
        };
        self.active_workspace_appearance().theme.resolve(inherited)
    }

    pub fn requested_backdrop(&self) -> crate::backdrop::Backdrop {
        self.active_workspace_appearance().material.resolve(&self.settings)
    }

    pub(crate) fn cycle_theme(&mut self, cx: &mut Context<Self>) {
        let mut appearance = self.active_workspace_appearance();
        if appearance.theme != WorkspaceTheme::Inherit {
            appearance.theme = appearance.theme.cycle();
            self.persist_workspace_appearance(self.workspaces.active, appearance, cx);
            return;
        }
        let next = match self.theme_override() {
            None => "light",
            Some(false) => "dark",
            Some(true) => "system",
        };
        let _ = self.set_setting("appearance.theme", json!(next), cx);
    }

    fn sync_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        let choice = self.theme_override();
        let dark = theme::resolve_dark(choice, window.appearance());
        if self.applied_theme == Some((choice, dark)) { return; }
        if self.applied_theme.is_none() {
            let root = cx.weak_entity();
            window.observe_window_appearance(move |_, cx| {
                let _ = root.update(cx, |_, cx| cx.notify());
                cx.refresh_windows();
            }).detach();
        }
        theme::set_dark(dark);
        if let Some(hwnd) = bosun_win::host_window::hwnd_of(window) {
            bosun_win::mica::set_dark(hwnd, dark);
        }
        if self.applied_theme.is_none_or(|(previous, _)| previous != choice) {
            for host in self.preview.iter().chain(self.viewers.values()).chain(&self.viewer_spares).chain(&self.preview_spare) {
                host.set_color_scheme(choice);
            }
        }
        self.applied_theme = Some((choice, dark));
        cx.refresh_windows();
    }

    pub fn dark_for_window(&self, window: &Window) -> bool {
        theme::resolve_dark(self.theme_override(), window.appearance())
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn settings_file(&self) -> Option<&PathBuf> {
        self.settings_file.as_ref()
    }

    pub fn settings_open(&self) -> bool {
        self.settings_window.is_some() || self.settings_opening
    }

    pub fn settings_window_handle(&self) -> Option<gpui::AnyWindowHandle> {
        self.settings_window.map(Into::into)
    }

    /// 设置快照：`view.mode` / `view.zoomLevel` 用**活动窗格的真值**覆盖。
    ///
    /// 为什么要有这层覆盖：Ctrl+滚轮、Ctrl+=、工具栏按钮换视图走的是 FilePanel，
    /// 不经过设置窗口，但它们改的是同一件事。设置窗口/探针/settings.json 必须看到
    /// 窗格的真值，否则会出现"设置里写着 列表/-1，界面上是网格档 3"这种自相矛盾。
    pub fn settings_snapshot(&self) -> Settings {
        let mut snapshot = self.settings.clone();
        let panel = self.active_panel();
        snapshot.set("view.zoomLevel", json!(panel.zoom_level()));
        snapshot.set("view.mode", json!(panel.view_mode()));
        snapshot.set("sidebar.width", json!(self.shell.left.width));
        snapshot.set("sidebar.followActiveFolder", json!(self.left.link_tree));
        snapshot.set("sidebar.pinDrives", json!(self.left.tree.pin_drives()));
        snapshot
    }

    pub fn scroll_tuning(&self) -> crate::file_panel::ScrollTuning {
        crate::file_panel::ScrollTuning::from_settings(&self.settings)
    }

    /// 把"对所有窗格生效"的设置推下去（视图类的两项只作用于活动窗格，不在这里）。
    fn apply_panel_settings(&mut self, cx: &mut Context<Self>) {
        let tuning = self.scroll_tuning();
        let show_hidden = self.settings.bool_value("view.showHidden");
        let folders_first = self.settings.bool_value("view.foldersFirst");
        let confirm_trash = self.settings.bool_value("files.confirmTrash");
        let permanent_confirm = self.settings.bool_value("files.permanentDeleteConfirm");
        let remember_folder_zoom = self.settings.bool_value("view.rememberZoomPerFolder");
        for panel in self.panes.values_mut() {
            panel.set_remember_folder_zoom(remember_folder_zoom);
            panel.set_tuning(tuning);
            panel.set_show_hidden(show_hidden, cx);
            panel.set_folders_first(folders_first, cx);
            panel.set_delete_policy(confirm_trash, permanent_confirm);
        }
    }

    fn apply_search_limit(&mut self) {
        let limit = self.settings.int_value("search.resultLimit") as u32;
        for panel in self.panes.values_mut() {
            panel.set_search_limit(limit);
        }
        if let Some(palette) = self.palette.as_mut() {
            palette.set_search_limit(limit);
        }
    }

    pub(crate) fn refresh_settings_window(&self, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window {
            // 设置窗口自身也可能是本次更新的来源，等它结束当前实体更新再刷新。
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, _, cx| cx.notify());
            });
        }
    }

    /// 写一项设置：夹紧 → 作用到界面 → 落盘。返回**实际生效的值**（钳制之后）。
    pub fn set_setting(
        &mut self,
        key: &str,
        value: Value,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let previous_channel = self.update_channel();
        let value = if key == bosun_core::settings::LANGUAGE {
            let raw = value.as_str().map(str::trim).unwrap_or("");
            if raw.eq_ignore_ascii_case(bosun_core::settings::LANGUAGE_SYSTEM) {
                json!(bosun_core::settings::LANGUAGE_SYSTEM)
            } else {
                let tag = crate::i18n::Locale::parse(raw)
                    .ok_or_else(|| crate::tr_src!("root", "未安装该语言").to_owned())?;
                json!(tag)
            }
        } else { value };
        let applied = self.settings.set_clamped(key, value)?;
        if matches!(key, "appearance.mica" | "appearance.backdrop" | bosun_core::settings::MICA_MENU_FOCUS) {
            self.dismiss_file_menu(cx);
            if self.hash.panel_open {
                self.close_hash_panel(cx);
            }
        }
        match key {
            bosun_core::settings::LANGUAGE => self.sync_workspace_locale(cx),
            "appearance.theme" => {
                theme::set_dark(theme::resolve_dark(self.theme_override(), cx.window_appearance()));
                cx.refresh_windows();
            }
            "view.mode" => {
                let mode = self.settings.text_value("view.mode");
                self.active_panel_mut().set_view_mode(&mode, cx)?;
            }
            "view.zoomLevel" => {
                let level = self.settings.int_value("view.zoomLevel") as i32;
                self.active_panel_mut().set_zoom_level(level, cx);
            }
            "sidebar.width" => {
                // 侧栏宽度与拖分隔条写的是同一个字段（shell.left.width），
                // 所以"改设置"和"拖分隔条"不会各存一份宽度。
                let width = self.settings.number_value("sidebar.width");
                self.set_shell_size(ShellTarget::Left, width, cx);
            }
            "sidebar.followActiveFolder" => {
                self.set_tree_option(false, self.settings.bool_value(key), cx);
            }
            "sidebar.pinDrives" => {
                self.set_tree_option(true, self.settings.bool_value(key), cx);
            }
            "search.resultLimit" => self.apply_search_limit(),
            bosun_core::settings::UPDATE_CHANNEL => {
                if previous_channel != self.update_channel() { self.updates.reset_channel(); }
                self.schedule_update_check(cx);
            }
            bosun_core::settings::UPDATE_AUTO => self.schedule_update_check(cx),
            bosun_core::settings::MOTION_PACE => self.apply_panel_settings(cx),
            key if key.starts_with("appearance.") || matches!(key,
                bosun_core::settings::ITEM_MENU_PINS | bosun_core::settings::BACKGROUND_MENU_PINS
                | bosun_core::settings::DRIVE_MENU_PINS | bosun_core::settings::THIS_PC_MENU_PINS) => {}
            bosun_core::settings::DOWNLOAD_CLIPBOARD_MODE => {
                if applied.as_str() == Some("off") {
                    self.stop_download_clipboard(cx);
                }
            }
            bosun_core::settings::LEFT_TOOL_PANES => {}
            "view.thisPcMode" => {} // 中央此电脑页直接读此值，与文件列表缩放无关。
            // 其余项要么对所有窗格生效，要么只是存值（占位项）。
            _ => self.apply_panel_settings(cx),
        }
        self.persist_settings();
        self.refresh_settings_window(cx);
        self.dirty = true;
        cx.notify();
        Ok(applied)
    }

    /// 恢复默认：各项回默认值，所有生效点重新套一遍，并立刻落盘。
    pub fn reset_settings(&mut self, cx: &mut Context<Self>) {
        let previous_channel = self.update_channel();
        self.settings.reset_to_defaults();
        self.sync_workspace_locale(cx);
        self.stop_download_clipboard(cx);
        if previous_channel != self.update_channel() { self.updates.reset_channel(); }
        self.schedule_update_check(cx);
        theme::set_dark(theme::resolve_dark(self.theme_override(), cx.window_appearance()));
        cx.refresh_windows();
        self.apply_panel_settings(cx);
        self.apply_search_limit();
        self.set_tree_option(false, self.settings.bool_value("sidebar.followActiveFolder"), cx);
        self.set_tree_option(true, self.settings.bool_value("sidebar.pinDrives"), cx);
        let mode = self.settings.text_value("view.mode");
        if let Err(err) = self.active_panel_mut().set_view_mode(&mode, cx) {
            eprintln!("[bosun] 恢复默认时设置视图失败：{err}");
        }
        let level = self.settings.int_value("view.zoomLevel") as i32;
        self.active_panel_mut().set_zoom_level(level, cx);
        let width = self.settings.number_value("sidebar.width");
        self.set_shell_size(ShellTarget::Left, width, cx);
        self.persist_settings();
        self.refresh_settings_window(cx);
        self.dirty = true;
        cx.notify();
    }

    /// 落盘 settings.json（内容没变就不写）。
    ///
    /// 放在 save_session 里也调一次：视图/缩放是**窗格**改的，只有在这里同步之后
    /// settings.json 里的 `view.*` 才不会停留在上一次设置窗口操作时的旧值。
    fn persist_settings(&mut self) {
        let snapshot = self.settings_snapshot();
        if snapshot == self.settings_saved {
            return;
        }
        self.settings = snapshot.clone();
        if let Some(path) = self.settings_file.clone() {
            if let Err(err) = snapshot.save(&path) {
                eprintln!("[bosun] settings save failed ({}): {err}", path.display());
            }
        }
        self.settings_saved = snapshot;
    }

    pub fn open_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window {
            if handle.update(cx, |_, window, _| window.activate_window()).is_ok() { return; }
        }
        if self.settings_opening { return; }
        self.settings_opening = true;
        self.settings_request = self.settings_request.wrapping_add(1);
        let request = self.settings_request;
        self.settings_page = SettingPage::Appearance;
        let main = cx.weak_entity();
        let size = gpui::size(px(980.), px(660.));
        let display = window.display(cx);
        let center = window.bounds().center();
        let mut bounds = gpui::Bounds::centered_at(center, size);
        if let Some(display) = &display {
            // 保持设置窗口在主窗口所在屏的工作区内，跨屏或贴边时尽量居中。
            let work = display.visible_bounds();
            bounds.size.width = size.width.min(work.size.width);
            bounds.size.height = size.height.min(work.size.height);
            bounds = gpui::Bounds::centered_at(center, bounds.size);
            bounds.origin.x = bounds.origin.x.clamp(work.left(), work.right() - bounds.size.width);
            bounds.origin.y = bounds.origin.y.clamp(work.top(), work.bottom() - bounds.size.height);
        }
        let options = gpui::WindowOptions {
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(if cfg!(debug_assertions) {
                    crate::tr_src!("root", "Bosun 设置（开发版）").into()
                } else {
                    crate::tr_src!("root", "Bosun 设置").into()
                }), ..Default::default()
            }),
            display_id: display.map(|display| display.id()),
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            window_min_size: Some(gpui::size(px(640.), px(400.))),
            ..Default::default()
        };
        let task = cx.open_window(options, |window, cx| {
            use gpui::AppContext;
            let closing = main.clone();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = closing.update(cx, |root, cx| root.settings_window_closed(cx));
                true
            });
            cx.new(|cx| crate::settings_window::SettingsWindow::new(main, window, cx))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |root, cx| {
                let still_opening = root.settings_request == request && root.settings_opening;
                if still_opening { root.settings_opening = false; }
                match result {
                    Ok(handle) if still_opening => {
                        root.settings_window = Some(handle);
                        let page = root.settings_page;
                        let _ = handle.update(cx, |ui, _, cx| ui.show_page(page, cx));
                    }
                    Ok(handle) => { let _ = handle.update(cx, |_, window, _| window.remove_window()); }
                    Err(error) if still_opening => root.show_toast(error.to_string(), crate::status_bar::ToastKind::Error, cx),
                    Err(_) => {}
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn close_settings_window(&mut self, cx: &mut Context<Self>) {
        self.settings_opening = false;
        if let Some(handle) = self.settings_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            cx.notify();
        }
    }

    pub(crate) fn settings_window_closed(&mut self, cx: &mut Context<Self>) {
        self.settings_opening = false;
        self.settings_window = None;
        cx.notify();
    }

    pub(crate) fn settings_window_page_changed(&mut self, page: SettingPage, cx: &mut Context<Self>) {
        self.settings_page = page;
        cx.notify();
    }

    /// `state.settingsOpen` / `settingsPage` / `settings`（各项快照）的唯一数据源。
    pub fn settings_state(&self) -> Value {
        let snapshot = self.settings_snapshot();
        json!({
            "settingsOpen": self.settings_open(),
            "effectiveTheme": if theme::is_dark() { "dark" } else { "light" },
            "settingsPage": self.settings_page.key(),
            "updates": {
                "available": self.updates.available(),
                "checking": self.updates.checking,
                "managed": self.updates.managed.is_some(),
                "downloading": self.updates.downloading,
                "received": self.updates.progress.received,
                "total": self.updates.progress.total,
                "reminder": self.updates.reminder,
                "ready": self.updates.ready(),
                "transaction": self.updates.managed_status.as_ref().and_then(|result| result.as_ref().ok()).and_then(Option::as_ref),
                "error": self.updates.managed_status.as_ref().and_then(|result| result.as_ref().err()),
            },
            "settingsPages": SettingPage::ALL
                .iter()
                .map(|page| json!({
                    "key": page.key(),
                    "label": page.label(),
                    "subtitle": page.subtitle(),
                }))
                .collect::<Vec<_>>(),
            // 各项快照：脚本按 state.settings["scroll.wheelStep"] 直接断言。
            "settings": serde_json::to_value(&snapshot).unwrap_or(Value::Null),
            // 哪几项只是占位（只存值不生效）也一并给出，汇报与断言都不靠猜。
            "settingsApplied": SETTING_DEFS
                .iter()
                .map(|def| json!({ "key": def.key, "applied": def.applied }))
                .collect::<Vec<_>>(),
            "settingsFile": self
                .settings_file
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
        })
    }

    pub(crate) fn install_github_update(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(downloaded)) = self.updates.downloaded.as_ref() else {
            return;
        };
        if self.updates.downloading || self.updates.installing {
            return;
        }
        let installer = downloaded.installer.clone();
        if self
            .viewers
            .values()
            .any(bosun_preview::webview::WebViewHost::editor_dirty)
        {
            self.warn_unsaved_preview(cx);
            return;
        }
        if self.any_busy() {
            self.show_toast(
                crate::tr_src!("root", "请等待文件操作结束后再安装更新"),
                crate::status_bar::ToastKind::Error,
                cx,
            );
            return;
        }
        self.save_session();
        match std::process::Command::new(&installer).spawn() {
            Ok(_) => {
                self.updates.installing = true;
                self.close_settings_window(cx);
                bosun_win::context_menu::close();
                // 看门狗：更新退出是 expected exit —— 立刻预告并随后的 clean_exit 一起
                // 表明原因，绝不弹崩溃提示、绝不抢着重启。
                bosun_watchdog::client::notify_expected_exit("update");
                cx.quit();
            }
            Err(error) => {
                self.show_toast(
                    crate::tr_src_args!("root", "无法启动更新安装包：{error}", "无法启动更新安装包：{error}", &[("error", &(error))]),
                    crate::status_bar::ToastKind::Error,
                    cx,
                );
                cx.notify();
            }
        }
    }

    pub(crate) fn install_managed_update(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = self.updates.managed.clone() else { return };
        if self.updates.downloading || self.updates.installing {
            return;
        }
        if self.viewers.values().any(WebViewHost::editor_dirty) {
            self.warn_unsaved_preview(cx);
            return;
        }
        if self.any_busy() {
            self.show_toast(crate::tr_src!("root", "请等待文件操作结束后再安装更新"), crate::status_bar::ToastKind::Error, cx);
            return;
        }
        self.save_session();
        match policy.arm() {
            Ok(()) => {
                self.updates.installing = true;
                self.close_settings_window(cx);
                bosun_win::context_menu::close();
                bosun_watchdog::client::notify_expected_exit("update");
                cx.quit();
            }
            Err(error) => {
                self.show_toast(crate::tr_src_args!("root", "无法启动更新：{error}", "无法启动更新：{error}", &[("error", &(error))]), crate::status_bar::ToastKind::Error, cx);
                cx.notify();
            }
        }
    }

    /// 探针 `settings`：open / close / page / set / get / defaults。
    pub fn probe_settings(
        &mut self,
        action: &str,
        page: Option<&str>,
        key: Option<&str>,
        value: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let action = action.trim().to_ascii_lowercase();
        let mut changed: Option<String> = None;
        match action.as_str() {
            "open" => self.open_settings(window, cx),
            "close" => self.close_settings_window(cx),
            "page" => {
                let raw = page.ok_or_else(|| crate::tr_src!("root", "settings page 需要 page").to_string())?;
                let parsed = SettingPage::parse(raw)
                    .ok_or_else(|| crate::tr_src_args!("root", "未知设置分类：{raw}", "未知设置分类：{raw}", &[("raw", &(raw))]))?;
                // 分类只能在打开的窗口里切；没打开就先打开，省掉一步协议往返。
                if !self.settings_open() { self.open_settings(window, cx); }
                self.settings_page = parsed;
                if let Some(handle) = self.settings_window {
                    let _ = handle.update(cx, |ui, _, cx| {
                        ui.show_page(parsed, cx);
                    });
                }
                cx.notify();
            }
            "set" => {
                let key = key.ok_or_else(|| crate::tr_src!("root", "settings set 需要 key").to_string())?;
                let value = value.ok_or_else(|| crate::tr_src!("root", "settings set 需要 value").to_string())?;
                self.set_setting(key, value, cx)?;
                changed = Some(key.to_string());
            }
            "get" => {}
            "defaults" => {
                self.reset_settings(cx);
                changed = Some("*".to_string());
            }
            other => {
                return Err(crate::tr_src_args!("root", "settings action 必须是 open|close|page|set|get|defaults，收到 {other}", "settings action 必须是 open|close|page|set|get|defaults，收到 {other}", &[("other", &(other))]))
            }
        }
        let mut result = self.settings_state();
        if let Some(changed) = changed {
            result["changed"] = json!(changed);
        }
        Ok(result)
    }

    /// 该窗格是不是活动窗格：行的选中底色/竖条要按它分 #2f4d76 / #3a3a3a。
    pub fn probe_popup(&mut self, target: &str, cx: &mut Context<Self>) -> Result<Value,String> {
        let start = Instant::now();
        let pid = self.active_pane.clone();
        self.show_file_menu(&pid, target, gpui::point(px(380.), px(155.)), false, cx)?;
        Ok(json!({"open":true, "prepareUs":start.elapsed().as_micros()}))
    }

    pub(crate) fn is_active_pane(&self, pid: &str) -> bool {
        self.active_pane == pid
    }

    // ---- 空白单击：延迟清本窗格 / 双击清所有窗格 ----

    /// 空白处单击（松手那一下）：排一个 250ms 后只清本窗格的清除。
    ///
    /// 为什么必须延迟：双击的第一下也是单击，直接清会先闪一次再被双击的清空覆盖。
    pub(crate) fn blank_click_single(&mut self, pid: &str, cx: &mut Context<Self>) {
        if self.blank_click_consumed {
            // 这一次 release 属于刚刚处理过的双击，别再排一次单击。
            self.blank_click_consumed = false;
            return;
        }
        let generation = self.pending_blank_generation();
        self.pending_blank_clear = Some((pid.to_string(), generation));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(crate::file_panel::BLANK_CLEAR_DELAY_MS))
                .await;
            let _ = this.update(cx, |root, cx| root.apply_pending_blank_clear(generation, cx));
        })
        .detach();
    }

    fn pending_blank_generation(&mut self) -> u64 {
        // 与框选共用一个单调计数器：任何一次手势都让旧的定时器作废。
        self.band_scroll_generation += 1;
        self.band_scroll_generation
    }

    /// 定时器到点：仍然是最新那一次、且期间没有开始新的框选，才真的清。
    fn apply_pending_blank_clear(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some((pid, pending_generation)) = self.pending_blank_clear.clone() else {
            return;
        };
        if pending_generation != generation {
            return;
        }
        self.pending_blank_clear = None;
        // 延迟期间又开始拖框了：这一下已经不是「单击空白」，不要再补一刀。
        if self.panel_for(&pid).is_band_active() {
            return;
        }
        if let Some(panel) = self.panes.get_mut(&pid) {
            panel.clear_selection(cx);
        }
    }

    /// 任何一次新的按下都要做的两件事（Qt 的 bandPress 开头）：
    /// - 作废待办的空白单击：否则「点空白 → 250ms 内点一行」会把刚选中的行清掉；
    /// - 复位「双击已消费」标记：它只能保护双击之后的那一次 release，
    ///   留到下一次普通单击会把那次单击的延迟清除吞掉（Qt 同样在按下时复位）。
    pub(crate) fn begin_pointer_gesture(&mut self) {
        self.prepared_file_menu = None;
        self.cancel_workspace_band();
        self.pending_blank_clear = None;
        self.blank_click_consumed = false;
    }

    /// 双击空白：清**所有**窗格。这是唯一的跨窗格清除入口——
    /// 单击刻意不这么做：多选做到一半手滑点了空白，不该把别的窗格一起带走。
    pub(crate) fn clear_all_pane_selections(&mut self, cx: &mut Context<Self>) {
        self.pending_blank_clear = None;
        self.blank_click_consumed = true;
        for panel in self.panes.values_mut() {
            panel.clear_selection(cx);
        }
    }

    // ---- 框选自动滚动 ----

    /// 框选进入拖动后调用：起一个 16ms 的节拍器。
    ///
    /// 指针移出窗格后用户可能手停在那儿，不再产生 move 事件；只有这个定时器能让内容继续滚。
    /// tick 自己判断该不该停（指针回到窗格内/到顶到底）。
    pub(crate) fn ensure_band_autoscroll(&mut self, pid: &str, cx: &mut Context<Self>) {
        if self.band_scroll_pane.as_deref() == Some(pid) {
            return;
        }
        self.band_scroll_pane = Some(pid.to_string());
        self.band_scroll_generation += 1;
        let generation = self.band_scroll_generation;
        let owned = pid.to_string();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(
                    crate::file_panel::AUTO_SCROLL_FRAME_MS,
                ))
                .await;
            let keep = this
                .update(cx, |root, cx| {
                    root.band_autoscroll_tick(&owned, generation, cx)
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        })
        .detach();
    }

    fn band_autoscroll_tick(
        &mut self,
        pid: &str,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        if generation != self.band_scroll_generation {
            return false;
        }
        let keep = !self.band_over_peer() && self
            .panes
            .get_mut(pid)
            .map(|panel| panel.band_autoscroll_tick())
            .unwrap_or(false);
        if keep {
            cx.notify();
        } else if self.band_scroll_pane.as_deref() == Some(pid) {
            self.band_scroll_pane = None;
        }
        keep
    }

    // ---- 平滑滚动 / 滚动条淡出 ----

    /// 起一个 16ms 的节拍器：推平滑滚动动画、推进滚动条透明度、到 1200ms 让它淡回 0.35。
    ///
    /// 与框选自动滚动同一个套路（单归属 + 代号），但两者互不干扰：它们各自持有一份
    /// 归属字段，同一个窗格可以同时框选自动滚动 + 滚动条淡化。
    pub(crate) fn ensure_scroll_ticker(&mut self, pid: &str, cx: &mut Context<Self>) {
        if self.scroll_ticker_pane.as_deref() == Some(pid) {
            return;
        }
        self.scroll_ticker_pane = Some(pid.to_string());
        self.scroll_ticker_generation += 1;
        let generation = self.scroll_ticker_generation;
        let owned = pid.to_string();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(
                    crate::file_panel::AUTO_SCROLL_FRAME_MS,
                ))
                .await;
            let keep = this
                .update(cx, |root, cx| {
                    root.scroll_tick(&owned, generation, cx)
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        })
        .detach();
    }

    fn scroll_tick(&mut self, pid: &str, generation: u64, cx: &mut Context<Self>) -> bool {
        if generation != self.scroll_ticker_generation {
            return false;
        }
        let now = Instant::now();
        let keep = self
            .panes
            .get_mut(pid)
            .map(|panel| panel.scroll_frame_tick(now))
            .unwrap_or(false);
        if keep {
            cx.notify();
        } else if self.scroll_ticker_pane.as_deref() == Some(pid) {
            self.scroll_ticker_pane = None;
        }
        keep
    }

    // ---- footer toast ----

    /// 显示一条 toast。同一时刻只有一条（新的顶掉旧的），2800ms 后自动清。
    pub fn show_toast(
        &mut self,
        text: impl Into<String>,
        kind: crate::status_bar::ToastKind,
        cx: &mut Context<Self>,
    ) {
        self.toast_generation += 1;
        let generation = self.toast_generation;
        self.toast = Some(crate::status_bar::Toast::new(text, kind, Instant::now()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(
                    crate::status_bar::TOAST_DURATION_MS,
                ))
                .await;
            let _ = this.update(cx, |root, cx| {
                // 只有还是同一条才摘：期间来的新 toast 有自己的定时器。
                if root.toast_generation == generation {
                    if root.toast.take().is_some() {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn toast_layer(&self) -> AnyElement {
        let Some(toast) = &self.toast else {
            return div().into_any_element();
        };
        let max_chars = crate::status_bar::Toast::max_chars(self.geometry.width as f32);
        div()
            .absolute()
            .left(px(12.0))
            .bottom(px(theme::STATUS_BAR_HEIGHT + 8.0))
            .child(crate::motion::enter(
                div().child(crate::status_bar::render_toast(toast, max_chars)),
                ("toast-reveal", self.toast_generation as usize), self.motion_pace(), 140., 0.65,
            ))
            .into_any_element()
    }

    /// 跳转模式的候选：所有窗格里出现过的位置（页签 + 历史），按模糊分排序。
    pub fn goto_entries(&self, query: &str) -> Vec<PaletteEntry> {
        let mut seen = Vec::new();
        for id in self.layout.leaves() {
            let Some(panel) = self.panes.get(&id) else {
                continue;
            };
            for tab in &panel.tabs {
                for location in tab.history.iter().chain(std::iter::once(&tab.location)) {
                    if !seen.contains(location) {
                        seen.push(location.clone());
                    }
                }
            }
        }
        let mut scored: Vec<(i32, usize, PaletteEntry)> = seen
            .into_iter()
            .enumerate()
            .filter_map(|(index, location)| {
                palette::fuzzy_score(query, &location).map(|score| {
                    (
                        score,
                        index,
                        PaletteEntry {
                            id: format!("goto:{location}"),
                            label: location.clone(),
                            shortcut: String::new(),
                        },
                    )
                })
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, entry)| entry).collect()
    }

    fn palette_entries(&self) -> Vec<PaletteEntry> {
        match &self.palette {
            Some(palette) => palette::entries(self, palette),
            None => Vec::new(),
        }
    }

    pub fn palette_run_at(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let entries = self.palette_entries();
        let Some(entry) = entries.get(index).cloned() else {
            return Err(crate::tr_src_args!("root", "命令面板没有第 {} 项（共 {} 项）", "命令面板没有第 {arg0} 项（共 {arg1} 项）", &[("arg0", &(index + 1)), ("arg1", &(entries.len()))]));
        };
        if entry.id == "workspace.appearance" {
            self.customize_workspace(self.workspaces.active, window, cx);
            return Ok(json!({ "command": entry.id }));
        }
        let mut result = if matches!(entry.id.as_str(), "workspace.create.open" | "workspace.rename.open") {
            let (mode, text) = if entry.id == "workspace.create.open" {
                let query = self.palette.as_ref().map_or("", |palette| palette.text.as_str());
                (PaletteMode::WorkspaceCreate, query)
            } else {
                (PaletteMode::WorkspaceRename, self.workspace_name())
            };
            let text = text.to_owned();
            if let Some(palette) = &mut self.palette {
                palette.change_input_mode(mode, text, cx);
            }
            cx.notify();
            return Ok(json!({ "mode": mode.as_str() }));
        } else if entry.id.starts_with("workspace:") || entry.id.starts_with("workspace.") {
            self.run_workspace_action(&entry.id, window, cx)?
        } else if let Some(location) = entry.id.strip_prefix("goto:") {
            let location = location.to_string();
            let opened = self.open_location_tab(&location, true, cx)?;
            let location_value = &opened["location"];
            json!({ "command": "goto", "location": location_value })
        } else if let Some(index) = entry.id.strip_prefix("everything:").and_then(|index| index.parse::<usize>().ok()) {
            let (path, folder) = self.palette.as_ref()
                .and_then(|palette| palette.search_results.as_ref()?.as_ref().ok()?.hits.get(index))
                .map(|hit| (hit.path.clone(), hit.folder))
                .ok_or_else(|| crate::tr_src!("root", "Everything 搜索结果已更新").to_string())?;
            if folder {
                self.open_location_tab(&path, false, cx)?;
            } else {
                Self::open_external_files(vec![path.clone()], cx);
            }
            json!({ "command": "everything.open", "path": path, "folder": folder })
        } else {
            self.run_command(&entry.id, window, cx)?
        };
        result["label"] = json!(entry.label);
        result["index"] = json!(index);
        result["entryCount"] = json!(entries.len());
        // 面板执行完就收起；"打开命令面板"和"导航到路径"两条例外：前者切到跳转模式，后者把查询框清空。
        if entry.id != "nav.goto" {
            self.palette = None;
        }
        self.persist_after_action();
        cx.notify();
        Ok(result)
    }

    pub(crate) fn activate_search_result(&mut self, path: &str, folder: bool, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
        if folder && !preview {
            if let Err(error) = self.open_location_tab(path, false, cx) {
                self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
                return;
            }
        } else if preview {
            self.view_item(path, cx);
        } else {
            Self::open_external_files(vec![path.to_owned()], cx);
        }
        self.close_palette(cx);
        self.focus_active_list(window, cx);
    }

    pub(crate) fn locate_search_result(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = std::path::Path::new(path).parent().and_then(std::path::Path::to_str) else { return; };
        if let Err(error) = self.open_location_tab(parent, false, cx) {
            self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
            return;
        }
        self.active_panel_mut().select_path_after_load(path.to_owned());
        self.close_palette(cx);
        self.focus_active_list(window, cx);
    }

    fn run_command(&mut self, id: &str, window: &Window, cx: &mut Context<Self>) -> Result<Value, String> {
        if id=="view.fit" {
            self.active_panel_mut().fit(None,window);
            cx.notify();
            return Ok(json!({"command":id}));
        }
        if id.starts_with("view.") && self.active_panel_mut().content_command(id,cx) {
            return Ok(json!({"command":id}));
        }
        let active = self.active_pane.clone();
        match id {
            "view.columns" | "view.combined" => {
                let mode=&id[5..];
                self.active_panel_mut().set_view_mode(mode,cx)?;
                Ok(json!({"command":id,"viewMode":mode}))
            }
            "view.details" => {
                self.active_panel_mut().set_view_mode("details", cx)?;
                Ok(json!({ "command": id, "viewMode": "details" }))
            }
            "view.icons" => {
                self.active_panel_mut().set_view_mode("icons", cx)?;
                Ok(json!({ "command": id, "viewMode": "icons" }))
            }
            "split.horizontal" => {
                self.split_pane(&active, SplitDirection::Horizontal, cx)?;
                Ok(json!({ "command": id, "paneCount": self.pane_count() }))
            }
            "split.vertical" => {
                self.split_pane(&active, SplitDirection::Vertical, cx)?;
                Ok(json!({ "command": id, "paneCount": self.pane_count() }))
            }
            "pane.close" => {
                self.close_pane(&active, cx)?;
                Ok(json!({ "command": id, "paneCount": self.pane_count() }))
            }
            "tab.reopen" | "tab.duplicate" | "tab.pin" => {
                self.tab_action(id, cx);
                Ok(json!({"command":id,"tabCount":self.active_panel().tab_count()}))
            }
            "tab.new" => {
                self.new_tab(&active, cx);
                Ok(json!({ "command": id, "tabCount": self.active_panel().tab_count() }))
            }
            "tab.close" => {
                let index = self.active_panel().active_tab_index();
                if !self.close_tab(&active, index, cx) {
                    return Err(crate::tr_src!("root", "没有打开的标签页").to_string());
                }
                Ok(json!({ "command": id, "tabCount": if self.workspace_empty { 0 } else { self.active_panel().tab_count() }, "paneCount": self.pane_count() }))
            }
            "tab.next" => {
                self.active_panel_mut().next_tab(cx);
                Ok(json!({ "command": id, "tabCount": self.active_panel().tab_count() }))
            }
            "sidebar.left" => {
                self.toggle_shell(ShellTarget::Left, cx);
                Ok(json!({ "command": id, "visible": self.shell.left.visible }))
            }
            "sidebar.right" => {
                self.toggle_shell(ShellTarget::Right, cx);
                Ok(json!({ "command": id, "visible": self.shell.right.visible }))
            }
            "panel.bottom" => {
                self.toggle_shell(ShellTarget::Panel, cx);
                Ok(json!({ "command": id, "visible": self.shell.panel.visible }))
            }
            "panel.output" => {
                self.set_bottom_tab(0, cx);
                Ok(json!({ "command": id, "activeTab": 0 }))
            }
            "panel.queue" => {
                self.set_bottom_tab(1, cx);
                Ok(json!({ "command": id, "activeTab": 1 }))
            }
            "nav.goto" => {
                // 不执行导航：把同一个面板切到"输入路径"模式，下一次回车才导航。
                if let Some(palette) = self.palette.as_mut() {
                    palette.mode = PaletteMode::Goto;
                    palette.text.clear();
                    palette.selected = 0;
                }
                Ok(json!({ "command": id, "mode": "goto" }))
            }
            "file.refresh" => {
                self.active_panel_mut().refresh_from_shell(cx);
                Ok(json!({ "command": id }))
            }
            "file.lockers" => {
                let selected = if self.active_panel().everything.active() {
                    self.active_panel().everything.selected_paths()
                } else {
                    self.active_panel().model.selected_paths(2)
                };
                if selected.len() != 1 {
                    return Err(crate::tr_src!("root", "查看占用者：请先只选中一个文件").to_string());
                }
                let path = selected[0].clone();
                let response_path = path.clone();
                let probe = path.clone();
                cx.spawn(async move |root, cx| {
                    let report = cx.background_spawn(async move {
                        bosun_win::restart_manager::who_locks_with_timeout(
                            &probe, bosun_win::restart_manager::QUERY_TIMEOUT)
                    }).await;
                    let text = report.describe();
                    let summary = crate::tr_src_args!("root", "占用者诊断 {path}：{text}（{} ms）", "占用者诊断 {path}：{text}（{arg0} ms）", &[("path", &(path)), ("text", &(text)), ("arg0", &(report.ms))]);
                    let kind = if report.unavailable.is_none() {
                        crate::status_bar::ToastKind::Success
                    } else {
                        crate::status_bar::ToastKind::Error
                    };
                    let _ = root.update(cx, |root, cx| {
                        root.output.push(summary);
                        root.show_toast(text, kind, cx);
                    });
                }).detach();
                Ok(json!({ "command": id, "path": response_path, "pending": true }))
            }
            "file.folderSize" => {
                let selected = if self.active_panel().everything.active() {
                    self.active_panel().everything.selected_paths()
                } else {
                    self.active_panel().model.selected_paths(2)
                };
                if selected.len() != 1 {
                    return Err(crate::tr_src!("root", "文件夹大小：请先只选中一个文件夹").to_string());
                }
                let path = selected[0].clone();
                if !std::path::Path::new(&path).is_dir() {
                    return Err(crate::tr_src!("root", "文件夹大小：请选择一个文件夹").to_string());
                }
                let cached = bosun_win::folder_size::estimated_size(&path);
                let response_path = path.clone();
                let probe = path.clone();
                let display = path.clone();
                let job_id = bosun_win::folder_size::request(&probe);
                self.folder_size_job = Some(job_id);
                cx.spawn(async move |root, cx| {
                    let outcome = cx.background_spawn(async move {
                        bosun_win::folder_size::wait(job_id, Duration::from_secs(60))
                    }).await;
                    let measured=outcome.clone();
                    let (text, detail, kind) = match outcome {
                        Some(result) if result.cancelled => (
                            crate::tr_src!("root", "文件夹大小：已取消").to_string(),
                            crate::tr_src_args!("root", "文件夹大小 {display}: 已取消（{} ms）", "文件夹大小 {display}: 已取消（{arg0} ms）", &[("display", &(display)), ("arg0", &(result.ms))]),
                            crate::status_bar::ToastKind::Success,
                        ),
                        Some(result) if result.error.is_some() => (
                            crate::tr_src!("root", "文件夹大小：计算未完成").to_string(),
                            crate::tr_src_args!("root", "文件夹大小 {display}: {:?}", "文件夹大小 {display}: {error}", &[("display", &(display)), ("error", &(format!("{:?}", result.error)))]),
                            crate::status_bar::ToastKind::Error,
                        ),
                        Some(result) => {
                            let size = bosun_core::entry::format_size(result.bytes);
                            let suffix = if result.partial { crate::tr_src!("root", "（含跳过/不可访问项）") } else { "" };
                            let cached_text = cached.map(|bytes| crate::tr_src_args!("root", "，上次缓存约 {}", "，上次缓存约 {arg0}", &[("arg0", &(bosun_core::entry::format_size(bytes)))])).unwrap_or_default();
                            (crate::tr_src_args!("root", "文件夹大小：{size}{suffix}{cached_text}", "文件夹大小：{size}{suffix}{cached_text}", &[("size", &(size)), ("suffix", &(suffix)), ("cached_text", &(cached_text))]),
                             crate::tr_src_args!("root", "文件夹大小 {display}: {size} · {} 个文件 / {} 个目录 · {} ms{suffix}", "文件夹大小 {display}: {size} · {arg0} 个文件 / {arg1} 个目录 · {arg2} ms{suffix}", &[("display", &(display)), ("size", &(size)), ("arg0", &(result.files)), ("arg1", &(result.dirs)), ("arg2", &(result.ms)), ("suffix", &(suffix))]),
                             crate::status_bar::ToastKind::Success)
                        }
                        None => (crate::tr_src!("root", "文件夹大小：计算超时").to_string(), crate::tr_src_args!("root", "文件夹大小 {display}: 超时（未修改缓存）", "文件夹大小 {display}: 超时（未修改缓存）", &[("display", &(display))]), crate::status_bar::ToastKind::Error),
                    };
                    let _ = root.update(cx, |root, cx| {
                        if root.folder_size_job == Some(job_id) { root.folder_size_job = None; }
                        if let Some(v)=measured {for panel in root.panes.values_mut(){panel.measured_size(&v);}}
                        root.output.push(detail);
                        root.show_toast(text, kind, cx);
                    });
                }).detach();
                Ok(json!({ "command": id, "path": response_path, "jobId": job_id, "pending": true }))
            }
            "file.folderSizeCancel" => {
                let Some(job_id) = self.folder_size_job else {
                    return Err(crate::tr_src!("root", "文件夹大小：没有正在计算的任务").to_string());
                };
                if !bosun_win::folder_size::cancel(job_id) {
                    self.folder_size_job = None;
                    return Err(crate::tr_src!("root", "文件夹大小：任务已经结束").to_string());
                }
                Ok(json!({ "command": id, "jobId": job_id, "cancelled": true }))
            }
            "file.safeCopyRecovery" => {
                let lines = bosun_win::file_ops::safe_copy_recovery_lines();
                let count = lines.len();
                if count == 0 {
                    self.show_toast(crate::tr_src!("root", "安全复制恢复清单为空").to_string(), crate::status_bar::ToastKind::Success, cx);
                } else {
                    for line in &lines { self.output.push(line.clone()); }
                    self.show_toast(crate::tr_src_args!("root", "安全复制恢复清单：{count} 项，已在输出中列出", "安全复制恢复清单：{count} 项，已在输出中列出", &[("count", &(count))]), crate::status_bar::ToastKind::Success, cx);
                }
                Ok(json!({ "command": id, "count": count, "lines": lines }))
            }
            "file.safeCopyRecoveryDismiss" => {
                if !bosun_win::file_ops::dismiss_safe_copy_recovery() {
                    return Err(crate::tr_src!("root", "忽略安全复制恢复清单：没有可忽略的恢复日志").to_string());
                }
                self.output.push(crate::tr_src!("root", "已忽略安全复制恢复清单（仅将本地日志改名为 .ack，不修改源或目的文件）。").to_string());
                self.show_toast(crate::tr_src!("root", "已忽略安全复制恢复清单，未改动任何文件").to_string(), crate::status_bar::ToastKind::Success, cx);
                Ok(json!({ "command": id, "dismissed": true }))
            }
            "edit.undo" => {
                let modifiers = Modifiers {
                    control: true,
                    ..Modifiers::default()
                };
                let handled = self.active_panel_mut().handle_key("z", modifiers, cx);
                Ok(json!({ "command": id, "handled": handled }))
            }
            "edit.redo" => {
                let modifiers = Modifiers {
                    control: true,
                    ..Modifiers::default()
                };
                let handled = self.active_panel_mut().handle_key("y", modifiers, cx);
                Ok(json!({ "command": id, "handled": handled }))
            }
            "settings.open" => {
                self.open_settings(window, cx);
                Ok(json!({ "command": id, "settingsOpen": true }))
            }
            "help.about" => {
                self.output.push("Bosun · Rust + GPUI（M3a）".to_string());
                Ok(json!({ "command": id, "placeholder": true }))
            }
            other => Err(crate::tr_src_args!("root", "未知命令：{other}", "未知命令：{other}", &[("other", &(other))])),
        }
    }

    fn palette_summary(&self) -> Value {
        let Some(palette) = &self.palette else {
            return json!({ "open": false });
        };
        let entries = self.palette_entries();
        json!({
            "open": true,
            "mode": palette.mode.as_str(),
            "text": palette.text,
            "searchTotal": palette.search_results.as_ref().and_then(|result| result.as_ref().ok()).map(|result| result.total),
            "searchError": palette.search_results.as_ref().and_then(|result| result.as_ref().err()),
            "selected": palette.selected,
            "count": entries.len(),
            "entries": entries
                .iter()
                .take(10)
                .map(|entry| json!({ "id": entry.id, "label": entry.label, "shortcut": entry.shortcut }))
                .collect::<Vec<_>>(),
        })
    }

    // ---- 探针入口（命令名与 Qt 版一致；返回 `result` 对象） ----

    pub fn probe_navigate(&mut self, target: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        let started = Instant::now();
        let location = self.open_location_tab(target, true, cx)?["location"].clone();
        self.persist_after_action();
        let panel = self.active_panel();
        Ok(json!({
            "location": location,
            "entryCount": panel.model.entry_count(),
            "modelCount": panel.model.row_count(),
            "navigateMs": started.elapsed().as_millis() as u64,
        }))
    }

    pub fn probe_select(&mut self, index: i64, cx: &mut Context<Self>) -> Result<Value, String> {
        if index < 0 {
            return Err("index must be >= 0".to_string());
        }
        self.active_panel_mut().select_row(index as usize, cx)?;
        self.persist_after_action();
        Ok(self.selection_result())
    }

    pub fn probe_select_by_ext(&mut self, ext: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        if ext.split(',').all(|part| part.trim().is_empty()) {
            return Err("ext is empty".to_string());
        }
        self.active_panel_mut().select_by_ext(ext, cx);
        self.persist_after_action();
        Ok(self.selection_result())
    }

    pub fn probe_view_mode(&mut self, mode: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        self.active_panel_mut().set_view_mode(mode, cx)?;
        self.persist_after_action();
        Ok(json!({ "viewMode": self.active_panel().view_mode() }))
    }

    pub fn probe_band(&mut self, region: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        // 只量"几何区间 → 选中集"的时间，不含管道/帧等待；与 Qt 的 band 20ms 同口径。
        let started = Instant::now();
        let (first, last, rect) = self.active_panel_mut().probe_band(region, cx)?;
        let band_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.persist_after_action();
        let mut result = self.selection_result();
        let rows = self.active_panel().model.row_count();
        let hits = if rows == 0 {
            0
        } else {
            last.saturating_sub(first) + 1
        };
        result["region"] = json!(region);
        result["bandRect"] = json!([rect.0, rect.1, rect.2, rect.3]);
        result["firstRow"] = json!(first);
        result["lastRow"] = json!(last);
        result["hits"] = json!(hits);
        result["bandMs"] = json!(band_ms);
        Ok(result)
    }

    pub fn probe_clear_region(&mut self, region: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        if region != "top" && region != "bottom" {
            return Err("region must be top|bottom".to_string());
        }
        self.active_panel_mut().clear_selection(cx);
        self.persist_after_action();
        Ok(self.selection_result())
    }

    /// 探针 scroll：与真实滚轮**同一条**代码路径（速度 EMA + 平滑动画）。
    ///
    /// 返回值里 `offset` 是当前 offset（动画刚起步时可能还没走完），`target` 是这一拍的
    /// 目标值。断言"一格 = 84px"要看单一刻度的 `stepPx` / `target`：
    /// 平滑滚动是从当前 offset 重启的，连滚时落位总位移会小于各拍 stepPx 之和。
    pub fn probe_scroll(
        &mut self,
        angle: i32,
        rows: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        // 计时口径：从进入面板的滚动处理到 scroll handle 与模型同步完成，不含管道往返。
        let started = Instant::now();
        let count = self.active_panel().model.row_count();
        let report = match rows {
            Some(row) => {
                if row >= count {
                    return Err(format!("row out of range: {row} (modelCount={count})"));
                }
                self.active_panel_mut().scroll_to_row(row, cx);
                None
            }
            None => Some(self.active_panel_mut().wheel(angle as f32, 0.0)),
        };
        let scroll_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.persist_after_action();
        cx.notify();
        let metrics = self.panel_metrics();
        let mut result = json!({
            "scrollOffset": metrics.scroll_offset,
            "offset": metrics.scroll_offset,
            "scrollRow": metrics.scroll_row,
            "scrollMs": scroll_ms,
            "wheelStepPx": metrics.wheel_step_px,
            "iconCache": {
                "hits": metrics.icon_cache.hits,
                "misses": metrics.icon_cache.misses,
                "size": metrics.icon_cache.size,
                "inflight": metrics.icon_cache.inflight,
                "diskHits": metrics.icon_cache.disk_hits,
                "diskMisses": metrics.icon_cache.disk_misses,
                "diskWrites": metrics.icon_cache.disk_writes,
                "diskWriteFailures": metrics.icon_cache.disk_write_failures,
                "diskBytes": metrics.icon_cache.disk_bytes,
                "diskFiles": metrics.icon_cache.disk_files,
            },
        });
        if let Some(report) = report {
            result["offsetBefore"] = json!(report.before);
            result["offset"] = json!(report.offset);
            result["target"] = json!(report.target);
            result["basePx"] = json!(report.base_px);
            result["stepPx"] = json!(report.step_px);
            result["gain"] = json!(report.gain);
            result["speed"] = json!(report.speed);
            result["durationMs"] = json!(report.duration_ms);
            result["reset"] = json!(report.reset);
            result["animated"] = json!(true);
        }
        Ok(result)
    }

    /// 探针 scrollbar：state（几何/透明度）/ page（翻一页）/ drag（按下与拖动）。
    ///
    /// drag 的第一次给 `y`（轨道局部坐标，等价按下），之后可以给 `dy` 继续拖，
    /// 也可以给绝对 `y`。这一条走的是**真实**状态机（press → drag_to → release），
    /// 所以 grabOffset、跟手、松手后淡化都能断言。
    pub fn probe_scrollbar(
        &mut self,
        action: &str,
        y: Option<f32>,
        dy: Option<f32>,
        direction: Option<i32>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let mut dragging: Option<String> = None;
        match action {
            "state" => {}
            "page" => self
                .active_panel_mut()
                .scrollbar_page(direction.unwrap_or(1)),
            "drag" => {
                let pid = self.active_pane.clone();
                let panel = self.panel_mut_for(&pid);
                let target_y = match (y, dy) {
                    (Some(value), _) => Some(value),
                    (None, Some(delta)) => Some(panel.scrollbar.last_pointer_y + delta),
                    (None, None) => None,
                };
                let Some(target_y) = target_y else {
                    return Err("scrollbar drag needs y or dy".to_string());
                };
                if panel.scrollbar.dragging {
                    panel.scrollbar_drag_to(target_y);
                } else {
                    panel.scrollbar_press(target_y);
                }
                dragging = Some(if panel.scrollbar.dragging {
                    "true".to_string()
                } else {
                    "false".to_string()
                });
            }
            "release" => self.active_panel_mut().scrollbar_release(),
            other => return Err(format!("unknown scrollbar action: {other}")),
        }
        self.dirty = true;
        cx.notify();
        let panel = self.active_panel();
        let metrics = panel.scrollbar_metrics();
        let sb_alpha = panel.scrollbar.alpha;
        let thumb_top = metrics.thumb_top;
        let thumb_height = metrics.thumb_height;
        Ok(json!({
            "offset": panel.scroll_offset(),
            "offsetBefore": null,
            "scrollbar": {
                "visible": metrics.visible,
                "thumb": thumb_height,
                "thumbTop": thumb_top,
                "alpha": sb_alpha,
                "dragging": panel.scrollbar.dragging,
                "hovered": panel.scrollbar.hovered,
                "span": metrics.span,
            },
            "scrollRow": panel.metrics().scroll_row,
            "dragging": dragging,
        }))
    }

    /// 探针 zoom：`delta` 换 ±1 档，`level` 直接落档（都走 set_zoom_level 同一条路）。
    pub fn probe_zoom(
        &mut self,
        delta: Option<i32>,
        level: Option<i32>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let panel = self.active_panel_mut();
        let applied = match (delta, level) {
            (_, Some(level)) => {
                panel.set_zoom_level(level, cx);
                panel.zoom_level()
            }
            (Some(delta), None) => panel.zoom_step(delta, cx),
            (None, None) => return Err("zoom needs delta or level".to_string()),
        };
        self.persist_after_action();
        cx.notify();
        let metrics = self.panel_metrics();
        Ok(json!({
            "zoomLevel": applied,
            "viewMode": metrics.view_mode,
            "gridCell": metrics.grid_cell,
            "scrollOffset": metrics.scroll_offset,
            "anchorRow": metrics.zoom_anchor_row,
            "viewportHeight": metrics.viewport_height,
        }))
    }

    pub fn language_picker_open(&self) -> bool {
        self.language_picker.is_some()
    }

    pub fn probe_key(
        &mut self,
        key: &str,
        modifier: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if crate::conflict::handle_key(&normalize_probe_key(key)) {
            cx.notify();
            return Ok(json!({"handled":true,"conflict":true}));
        }
        if self.window_page.is_some() {
            self.handle_window_page_key(&normalize_probe_key(key), window, cx);
            return Ok(json!({ "handled": true, "windowPageOpen": self.window_page.is_some() }));
        }
        let modifiers = parse_modifiers(modifier);
        if self.file_menu.is_some() {
            self.menu_key(&normalize_probe_key(key), window, cx);
            return Ok(json!({"handled":true, "menuOpen":self.file_menu.is_some()}));
        }
        if self.crumb_menu_key(&normalize_probe_key(key), window, cx) {
            return Ok(json!({"handled":true, "crumbMenuOpen":self.crumb_menu.is_some()}));
        }
        if self.palette.is_some() {
            let key = normalize_probe_key(key);
            let event = KeyDownEvent {
                keystroke: gpui::Keystroke { modifiers, key_char: None, key },
                is_held: false,
                prefer_character_input: false,
            };
            let handled = palette::key_down(self, &event, window, cx);
            return Ok(json!({ "handled": handled, "palette": self.palette_summary() }));
        }
        let git_source = self.git_source();
        let normalized = normalize_probe_key(key);
        let text = if normalized == "space" { " " } else { key };
        let typed = (text.chars().count() == 1).then_some(text);
        if let Ok(Location::Archive(id)) = Location::parse(self.active_panel().location()) {
            if let Some(page) = self.archive_pages.get(&id) {
                if page.update(cx, |page, cx| page.probe_key(&normalized, modifiers, typed, window, cx)) {
                    return Ok(json!({ "handled": true, "archive":page.read(cx).probe_state() }));
                }
            }
        }
        if self.active_panel().location() == "downloads:" {
            if let Some(page) = self.download_pages.get(&self.active_pane) {
                if page.update(cx, |page, cx| page.key(&normalized, modifiers, typed, window, cx)) {
                    return Ok(json!({"handled": true}));
                }
            }
        }
        if self.active_panel().location() == "context-menu-manager:" {
            if let Some(page) = self.context_menu_manager.as_ref()
                .filter(|page| page.read(cx).focus_handle().is_focused(window))
            {
                let handled = page.update(cx, |page, cx| page.search_key(&normalized, modifiers, typed, cx));
                return Ok(json!({ "handled": handled }));
            }
        }
        if self.probe_batch_key(&normalized, modifiers, typed, window, cx) {
            return Ok(json!({"handled": true}));
        }
        if self.git_workspace.message_key(git_source, &normalized, modifiers, typed, window, cx) {
            return Ok(json!({"handled": true}));
        }
        // 编辑路径时 Delete、剪切和粘贴只作用于文本，探针也不得落到文件操作上。
        if self.active_panel().editing_address() && self.palette.is_none() {
            let normalized = normalize_probe_key(key);
            let text = if normalized == "space" { " " } else { key };
            let typed = (text.chars().count() == 1).then_some(text);
            let pane = self.active_pane.clone();
            if self.address_key(&pane, &normalized, modifiers, typed, window, cx) {
                let mut result = self.selection_result();
                result["key"] = json!(key);
                result["handled"] = json!(true);
                result["addressText"] = json!(self.active_panel().address_text(cx));
                return Ok(result);
            }
        }
        // Ctrl/Alt bindings and Everything's Enter action use the root handler.
        if (modifiers.control || modifiers.alt || (normalized == "enter" && self.active_panel().everything.active()))
            && self.palette.is_none()
        {
            if self.handle_shortcut_keys(&normalized, modifiers, window, cx) {
                let mut result = self.selection_result();
                result["key"] = json!(key);
                result["handled"] = json!(true);
                result["shortcut"] = json!(true);
                result["layoutSummary"] = self.layout_summary();
                result["addressText"] = json!(self.active_panel().address_text(cx));
                return Ok(result);
            }
        }
        if self.active_panel().editing_address() {
            let mut result = self.selection_result();
            result["key"] = json!(key);
            result["handled"] = json!(false);
            result["addressText"] = json!(self.active_panel().address_text(cx));
            return Ok(result);
        }
        if self.shell_focus.iter().any(|focus| focus.is_focused(window)) {
            return Ok(json!({"handled":false}));
        }
        // 焦点决定这个键归谁：过滤框有焦点时，按键必须先落到过滤框。
        // 这正是 Qt 的 textInputFocused() 守卫；探针照这条真路走，
        // 否则"窗口级快捷键把输入框里的按键吞了"这个回归根本测不出来。
        let handled = {
            let normalized = normalize_probe_key(key);
            let key_char = if normalized.chars().count() == 1 {
                Some(normalized.clone())
            } else {
                None
            };
            let event = KeyDownEvent {
                keystroke: gpui::Keystroke {
                    modifiers,
                    key: normalized,
                    key_char,
                },
                is_held: false,
                prefer_character_input: false,
            };
            self.content_key_down(&event, true, window, cx)
        };
        self.persist_after_action();
        let mut result = self.selection_result();
        result["key"] = json!(key);
        result["handled"] = json!(handled);
        result["filter"] = json!(self.panel_metrics().filter);
        result["filterFocused"] = json!(self.panel_metrics().filter_focused);
        // M2c：浮层与状态栏文案也要能被断言，F2 弹输入框不能只靠截图。
        let metrics = self.panel_metrics();
        result["overlay"] = json!(metrics.overlay);
        result["renameText"] = json!(metrics.rename_text);
        result["confirmCount"] = json!(metrics.confirm_count);
        result["status"] = json!(metrics.status_message);
        result["undoDepth"] = json!(metrics.undo_depth);
        Ok(result)
    }

    pub fn probe_sort(
        &mut self,
        key: &str,
        descending: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let spec = self.active_panel_mut().set_sort(key, descending, cx)?;
        self.persist_after_action();
        let panel = self.active_panel();
        Ok(json!({
            "sortKey": spec.key.as_str(),
            "descending": spec.descending,
            "modelCount": panel.model.row_count(),
            "sortMs": panel.model.sort_ms(),
        }))
    }

    /// 探针 bandDragProbe：等价一次真实框选（共用阈值/内容坐标锚点/自动滚动那批函数）。
    ///
    /// from 是列表局部坐标；每步指针下移 stepPx，每步后跑一帧自动滚动，
    /// 所以「拖到视口外 → 内容继续滚 → 选中数继续涨、起点不漂」可以无人值守复现。
    pub fn probe_band_drag(
        &mut self,
        from: (f32, f32),
        steps: usize,
        step_px: f32,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if steps == 0 {
            return Err("bandDragProbe needs steps >= 1".to_string());
        }
        if !step_px.is_finite() || step_px == 0.0 {
            return Err("bandDragProbe needs a non-zero stepPx".to_string());
        }
        let started = Instant::now();
        let report = self
            .active_panel_mut()
            .probe_band_drag(from, steps, step_px);
        self.persist_after_action();
        cx.notify();
        let mut result = self.selection_result();
        result["thresholdCrossed"] = json!(report.threshold_crossed);
        result["startContentY"] = json!(report.start_content_y);
        result["startRow"] = json!(report.start_row);
        result["startRowAfter"] = json!(report.start_row_after);
        result["startScreenYBefore"] = json!(report.start_screen_y_before);
        result["startScreenYAfter"] = json!(report.start_screen_y_after);
        result["firstRow"] = json!(report.first_row);
        result["lastRow"] = json!(report.last_row);
        result["selectedSamples"] = json!(report.selected_samples);
        result["autoScrollFrames"] = json!(report.auto_scroll_frames);
        result["scrollOffset"] = json!(report.scroll_offset);
        result["bandDragMs"] = json!(started.elapsed().as_millis() as u64);
        Ok(result)
    }

    /// 探针 focusPane：把某个窗格设为活动窗格。
    ///
    /// 多窗格断言必须先切过去：state 的文件列表面板字段读的是**活动窗格**，
    /// 而切窗格只有真实点击或这个探针两条路（不能为了断言去动用户的鼠标）。
    pub fn probe_focus_pane(&mut self, pane: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        if !self.panes.contains_key(pane) {
            return Err(format!("pane not found: {pane}"));
        }
        self.activate_pane(pane, cx);
        Ok(json!({
            "activePane": self.active_pane,
            "paneCount": self.pane_count(),
            "selectedCount": self.active_panel().model.selected_count(),
        }))
    }

    /// 探针 clickProbe：走**真实的按下/松开**路径（含 4 DIP 阈值、按下即选中、
    /// 空白单击延迟、双击清所有窗格），只是指针位置与修饰键由参数给出。
    ///
    /// 为什么要有它：空白单击的 250ms 延迟与双击作废只有把 down/up 真跑一遍才验证得到；
    /// 直接调 clear_selection 等于把要测的逻辑短路了。
    pub fn probe_click(
        &mut self,
        x: f32,
        y: f32,
        double: bool,
        ctrl: bool,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if self.file_menu.is_some() || self.palette.is_some() || self.window_page.is_some() {
            return Err(crate::tr_src!("root", "浮层已打开，不能直接点击列表").into());
        }
        let pid = self.active_pane.clone();
        let origin = self
            .panel_for(&pid)
            .list_origin()
            .ok_or_else(|| crate::tr_src!("root", "列表还没布局（listBounds 为空）").to_string())?;
        let focus = self.panel_for(&pid).list_focus.clone();
        window.focus(&focus, cx);
        let mut modifiers = Modifiers::default();
        modifiers.control = ctrl;
        modifiers.shift = shift;
        let position = gpui::point(origin.x + px(x), origin.y + px(y));
        let event_for = |click_count: usize| {
            (
                MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                },
                MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count,
                },
            )
        };
        // 双击是「两次完整的按下/松开」：第一下会排一次延迟清空，第二下要把它作废。
        let clicks = if double { vec![1usize, 2] } else { vec![1usize] };
        // 真实点击还有第三段：GPUI 在 down+up 之后补一个 click 事件（行的 on_click）。
        // 探针必须把它也跑一遍，否则"on_click 里又改了一次选中集"这种 bug 测不出来。
        let hit_row = self.panel_for(&pid).row_at_local(x, y);
        let mut cleared_all = false;
        let mut scheduled = false;
        for click_count in clicks {
            let (down, up) = event_for(click_count);
            // 与真实监听器同一步：按下先作废旧手势排着的空白单击 + 复位双击消费标记。
            self.begin_pointer_gesture();
            let outcome = self.panel_mut_for(&pid).list_mouse_down(&down, cx);
            if outcome == crate::file_panel::MouseDownOutcome::ClearAllPanes {
                self.clear_all_pane_selections(cx);
                cleared_all = true;
                // 双击已经把整轮处理掉了：第一下排的延迟清除同时被 cancel，探针不要报"已排队"。
                scheduled = false;
                continue;
            }
            let outcome = self.panel_mut_for(&pid).list_mouse_up(&up, cx);
            if outcome == crate::file_panel::MouseUpOutcome::BlankClick {
                self.blank_click_single(&pid, cx);
                scheduled = true;
            }
            if let Some(row) = hit_row {
                // 与真实 on_click 同一条路（只负责双击打开，不碰选中集）。
                self.row_click(&pid, row, click_count, cx);
            }
        }
        self.dirty = true;
        cx.notify();
        let metrics = self.panel_metrics();
        Ok(json!({
            "selectedCount": metrics.selected_count,
            "selectedRows": metrics.selected_rows,
            "clearedAll": cleared_all,
            "blankClearScheduled": scheduled,
            "bandActive": metrics.band_active,
            "blankClearDelayMs": metrics.blank_clear_delay_ms,
        }))
    }

    /// 探针 hover：直接设悬停行（截图验收要能复现 hover 色，不能靠真实鼠标）。
    pub fn probe_hover(&mut self, row: Option<usize>, cx: &mut Context<Self>) -> Result<Value, String> {
        self.active_panel_mut().probe_hover(row, cx)?;
        Ok(json!({ "hoverRow": self.panel_metrics().hover_row }))
    }

    /// 探针 toast：验收 footer toast 的配色/超时（state.toast 由 root 的定时器摘掉）。
    pub fn probe_toast(&mut self, text: &str, kind: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        let kind = match kind.trim().to_ascii_lowercase().as_str() {
            "" | "success" | "ok" => crate::status_bar::ToastKind::Success,
            "error" | "danger" => crate::status_bar::ToastKind::Error,
            other => return Err(format!("toast kind must be success|error, got {other}")),
        };
        self.show_toast(text.to_string(), kind, cx);
        Ok(self.toast_json())
    }

    /// state.toast：没有 toast 时是 null（脚本据此断言「2800ms 后已经消失」）。
    pub fn toast_json(&self) -> Value {
        match &self.toast {
            Some(toast) => json!({
                "text": toast.text,
                "kind": toast.kind.as_str(),
                "ageMs": Instant::now().saturating_duration_since(toast.shown_at).as_millis() as u64,
            }),
            None => Value::Null,
        }
    }

    pub fn probe_filter(&mut self, text: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        self.active_panel_mut().set_filter(text, cx);
        let panel = self.active_panel();
        Ok(json!({
            "filter": panel.filter_text(),
            "modelCount": panel.model.row_count(),
            "entryCount": panel.model.entry_count(),
        }))
    }

    // ---- M3a 外壳 / 布局 / 命令面板探针 ----

    /// `layout` 命令：toggle / size / reset。改完立刻回一份 layoutSummary，
    /// 脚本不必再发一条 state 就能断言结果。
    pub fn probe_layout(
        &mut self,
        action: &str,
        target: &str,
        value: Option<f64>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if let Some(raw) = target.strip_prefix("split:") {
            let index = raw.parse::<usize>().map_err(|_| "invalid split index")?;
            let ratio = match action {
                "size" => value.ok_or("layout size needs value")? as f32,
                "reset" => 0.5,
                _ => return Err("split supports size or reset".into()),
            };
            self.set_pane_ratio(index, ratio, cx)?;
            return Ok(self.layout_summary());
        }
        let target = ShellTarget::parse(target)
            .ok_or_else(|| format!("layout target must be left|right|panel|split:N, got {target}"))?;
        match action {
            "toggle" => self.toggle_shell(target, cx),
            "size" => {
                let value = value.ok_or_else(|| "layout size needs value".to_string())?;
                self.set_shell_size(target, value, cx);
            }
            "reset" => self.reset_shell_size(target, cx),
            other => {
                return Err(format!(
                    "layout action must be toggle|size|reset, got {other}"
                ))
            }
        }
        self.persist_after_action();
        Ok(self.layout_summary())
    }

    /// `palette` 命令：open / close / run。open 时可以带 text（截图验收要"输入视图后过滤"）。
    pub fn probe_palette(
        &mut self,
        action: &str,
        mode: Option<&str>,
        text: Option<&str>,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        match action {
            "get" => Ok(self.palette_summary()),
            "type" => {
                let palette = self.palette.as_ref().ok_or_else(|| crate::tr_src!("root", "搜索面板未打开").to_string())?;
                palette.probe_insert_text(text.unwrap_or_default(), window, cx)?;
                Ok(json!({ "typed": true }))
            }
            "open" => {
                let mode = mode
                    .map(|mode| {
                        PaletteMode::parse(mode)
                            .ok_or_else(|| format!("unknown palette mode: {mode}"))
                    })
                    .transpose()?
                    .unwrap_or(PaletteMode::Commands);
                self.open_palette(mode, text, window, cx);
                Ok(self.palette_summary())
            }
            "close" => {
                self.close_palette(cx);
                Ok(json!({ "open": false }))
            }
            "run" => {
                if self.palette.is_none() {
                    return Err(crate::tr_src!("root", "命令面板没有打开：先 palette open").to_string());
                }
                if let Some(mode) = mode {
                    let mode = PaletteMode::parse(mode).ok_or_else(|| {
                        format!("unknown palette mode: {mode}")
                    })?;
                    if let Some(palette) = self.palette.as_mut() {
                        palette.mode = mode;
                        palette.selected = 0;
                    }
                }
                if let Some(text) = text {
                    if let Some(palette) = self.palette.as_mut() {
                        palette.text = text.to_string();
                        palette.selected = 0;
                    }
                }
                let index = index.unwrap_or(0);
                if let Some(palette) = self.palette.as_mut() {
                    palette.selected = index;
                }
                let result = self.palette_run_at(index, window, cx);
                if self.palette.is_none() {
                    self.focus_active_list(window, cx);
                }
                result
            }
            other => Err(format!(
                "palette action must be open|close|run|get|type, got {other}"
            )),
        }
    }

    /// 状态栏中段的路径：fs 页签去掉 scheme 前缀，虚拟位置给页面名。
    fn status_path(&self) -> SharedString {
        if self.workspace_empty { return "".into(); }
        let location = self.active_panel().location();
        let text = match location_kind(location) {
            "fs" => location.strip_prefix("fs:").unwrap_or(location).to_string(),
            "thispc" => crate::tr_src!("root", "此电脑").to_string(),
            "recycle" => crate::tr_src!("root", "回收站").to_string(),
            "batch-rename" => crate::tr_src!("root", "批量重命名").to_string(),
            "compare" => crate::tr_src!("root", "比较工具").to_string(),
            "archive" => crate::tr_src!("root", "压缩工具").to_string(),
            "downloads" => crate::tr_src!("root", "下载管理器").to_string(),
            "env" => crate::tr_src!("root", "环境变量").to_string(),
            "context-menu-manager" => crate::tr_src!("root", "右键菜单管理").to_string(),
            "preview" => location.strip_prefix("preview:").unwrap_or(location).to_string(),
            "git-diff" => match Location::parse(location) {
                Ok(Location::GitDiff(diff)) => diff.root.join(diff.path).display().to_string(),
                _ => String::new(),
            },
            _ => location.to_string(),
        };
        SharedString::from(text)
    }

    fn status_summary(&self) -> SharedString {
        if self.workspace_empty { return "".into(); }
        let panel = self.active_panel();
        if panel.location().starts_with("preview:") {
            return if self.viewer_dirty(&self.active_pane, panel.location()) {
                crate::tr_src!("root", "预览 · 未保存").into()
            } else {
                crate::tr_src!("root", "预览").into()
            };
        }
        if panel.location().starts_with("git-diff:") {
            return crate::tr_src!("root", "Git 差异").into();
        }
        if !panel.location().starts_with("fs:") {
            return crate::tr_src_args!("root", "{} 个窗格", "{arg0} 个窗格", &[("arg0", &(self.panes.len()))]).into();
        }
        let model = &panel.model;
        let count = model.row_count();
        let visible = model.visible_selected_count();
        let hidden = model.selected_count() - visible;
        let mut summary = if model.filter().is_empty() {
            crate::tr_src_args!("root", "{count} 项", "{count} 项", &[("count", &(count))])
        } else {
            crate::tr_src_args!("root", "筛选 {count} / {} 项", "筛选 {count} / {arg0} 项", &[("count", &(count)), ("arg0", &(model.entry_count()))])
        };
        if hidden > 0 {
            summary.push_str(&crate::tr_src_args!("root", "　可见已选 {visible}　隐藏已选 {hidden}", "　可见已选 {visible}　隐藏已选 {hidden}", &[("visible", &(visible)), ("hidden", &(hidden))]));
        } else if visible > 0 {
            summary.push_str(&crate::tr_src_args!("root", "　已选 {visible} 项", "　已选 {visible} 项", &[("visible", &(visible))]));
            let (bytes,unknown) = model.selection_total();
            if unknown>0 {summary.push_str(&crate::tr_src_args!("root", " · {unknown} 个文件夹待统计", " · {unknown} 个文件夹待统计", &[("unknown", &(unknown))]));}
            if bytes > 0 {
                summary.push_str(&format!("　{}", bosun_core::entry::format_size(bytes)));
            }
        }
        summary.into()
    }

    fn status_view(&self) -> Option<SharedString> {
        if self.workspace_empty {
            return None;
        }
        let panel = self.active_panel();
        match location_kind(panel.location()) {
            "thispc" => Some(crate::this_pc_view::view_label(self).into()),
            "fs" if panel.view_mode()=="combined" => Some(crate::tr_src!("root", "综合视图").into()),
            "fs" if panel.view_mode()=="columns" => Some(crate::tr_src!("root", "手风琴分栏").into()),
            "fs" if !panel.everything.active() => Some(match panel.zoom_level() {
                -2 => crate::tr_src!("root", "双栏").into(),
                -1 => crate::tr_src!("root", "详细信息").into(),
                level => crate::tr_src_args!("root", "图标 · {:.0} px", "图标 · {px} px", &[("px", &(format!("{:.0}", theme::zoom_geometry(level).1)))]).into(),
            }),
            _ => None,
        }
    }

    /// `state.layoutSummary`：左右宽度/可见性、下栏高度/可见/活动页签、窗格与页签数。
    ///
    /// **对外只有三个视图名**：tree / quickaccess / thispc。
    /// `shell.left.view` 存的是会话槽位（nav/thispc/recycle，见 `session_view_of`），
    /// 那是**只用于落盘**的内部表示；把它漏进 state 会让脚本按 `nav`/`recycle` 断言，
    /// 而 `sidebar.left.view` 又是 tree/quickaccess，两处字段各说各话（P3 修过一次）。
    pub fn layout_summary(&self) -> Value {
        json!({
            "left": {
                "width": self.shell.left.width,
                "visible": self.shell.left.visible,
                "view": view_of_session(&self.shell.left.view),
            },
            "right": {
                "width": self.shell.right.width,
                "visible": self.shell.right.visible,
            },
            "panel": {
                "height": self.shell.panel.height,
                "visible": self.shell.panel.visible,
                "activeTab": self.shell.panel.active_tab,
                "tab": shell::BOTTOM_TABS
                    .get(self.shell.panel.active_tab.min(shell::BOTTOM_TABS.len() - 1))
                    .map(|(key, _)| shell::bottom_tab_label(key))
                    .unwrap_or_else(|| shell::bottom_tab_label("output")),
            },
            "paneCount": self.pane_count(),
            "tabCount": if self.workspace_empty { 0 } else { self.active_panel().tab_count() },
            "activeTab": if self.workspace_empty { None } else { Some(self.active_panel().active_tab_index()) },
            "totalTabCount": if self.workspace_empty { 0 } else { self.panes.values().map(|panel| panel.tab_count()).sum::<usize>() },
            "activePane": if self.workspace_empty { None } else { Some(&self.active_pane) },
            "layout": if self.workspace_empty { Value::Null } else { serde_json::to_value(&self.layout).unwrap_or(Value::Null) },
        })
    }

    // ---- 中央区页签：按 location 打开 ----

    /// 在活动窗格里打开一个位置。
    ///
    /// reuse = false（左栏点击的默认）：**新开一条页签**，当前页签原样留着 ——
    /// 这是「导航不打断手上这摊事」的关键。reuse = true（Ctrl+点击）才复用当前页签。
    pub(crate) fn open_location_tab(
        &mut self,
        target: &str,
        reuse: bool,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let started = Instant::now();
        let pid = self.active_pane.clone();
        let reuse = reuse || self.workspace_empty;
        if reuse && self.viewer_dirty(&pid, self.panel_for(&pid).location()) {
            return Err(crate::tr_src!("root", "预览有未保存的修改").to_string());
        }
        let panel = self.panel_mut_for(&pid);
        let uri = if reuse {
            panel.navigate(target, cx)?
        } else {
            panel.new_tab_at(target, cx)?
        };
        self.workspace_empty = false;
        self.dirty = true;
        cx.notify();
        Ok(json!({
            "target": target,
            "location": uri,
            "kind": location_kind(&uri),
            "reused": reuse,
            "tabCount": self.panel_for(&pid).tab_count(),
            "openMs": started.elapsed().as_millis() as u64,
        }))
    }
    // ---- M3b 左栏与中央页签探针 ----

    /// 左栏的对外快照：`state.leftView` / `navTree` / `drives` / `leftScroll` / `recycle`。
    ///
    /// 驱动器只给前 10 个：这是「此电脑」一屏能看全的量，也避免 state 被 26 个盘撑长。
    pub fn left_state(&self) -> Value {
        let drives: Vec<Value> = self
            .left
            .drives
            .iter()
            .take(10)
            .map(|drive| {
                json!({
                    "letter": drive.letter.to_string(),
                    "label": drive.label,
                    "fs": drive.file_system,
                    "used": drive.used(),
                    "total": drive.total,
                    "free": drive.free,
                    "usedPercent": drive.used_ratio().map(|ratio| (ratio * 1000.0).round() / 10.0),
                    "kind": drive.kind.as_str(),
                    "state": drive.state.as_str(),
                    "root": drive.root,
                    "networkPath": drive.network_path,
                })
            })
            .collect();
        let mut scroll = serde_json::Map::new();
        for (view, offset) in self.left.scroll_offsets() {
            scroll.insert(view, json!(offset));
        }
        let panel = self.active_panel();
        let tab_kinds: Vec<&'static str> = panel
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let location = if index == panel.active_tab_index() {
                    panel.location()
                } else {
                    tab.location.as_str()
                };
                location_kind(location)
            })
            .collect();
        json!({
            // 左栏视图：tree / quickaccess / thispc（会话里存的是 nav/thispc/recycle）。
            "leftView": view_of_session(&self.shell.left.view),
            "leftToolsVisible": self.shell.left.visible && crate::shell::left_tools_visible(self),
            "tabKinds": tab_kinds,
            "activeTabKind": location_kind(panel.location()),
            "navTree": {
                "visibleRows": self.left.nav_visible_rows(),
                "expanded": self.left.tree.expanded_paths(),
                "compareExpanded": self.left.compare_expanded,
                "current": self.left.tree.current(),
                "linkTree": self.left.link_tree,
                "pinDrives": self.left.tree.pin_drives(),
            },
            "drives": drives,
            "drivesQueried": self.left.drives_queried(),
            "selectedDrive": (panel.location() == "thispc:").then_some(panel.selected_drive).flatten(),
            "shellTabOrder": self.shell.tab_order,
            "leftScroll": Value::Object(scroll),
            "recycle": {
                "count": self.recycle.items.len(),
                "selected": self.recycle.selected,
                "confirm": self.recycle.confirm.is_some(),
                "loading": self.recycle.is_loading(),
                "loaded": self.recycle.loaded,
                "error": self.recycle.error,
                "status": self.recycle.status,
            },
        })
    }

    /// 左栏探针：切换视图 / 新开页签 / 展开折叠 / 固定。
    pub fn probe_nav(
        &mut self,
        action: &str,
        view: Option<&str>,
        path: Option<&str>,
        target: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let action = action.trim().to_ascii_lowercase();
        let detail: Value;
        match action.as_str() {
            "activateview" | "view" => {
                let view = view.ok_or_else(|| crate::tr_src!("root", "nav activateView 需要 view").to_string())?;
                let normalized = normalize_left_view(view);
                self.set_left_view(normalized, cx);
                self.shell.left.visible = true;
                detail = json!({ "view": normalized });
            }
            "opentab" => {
                let target = target
                    .or(path)
                    .ok_or_else(|| crate::tr_src!("root", "nav openTab 需要 target").to_string())?;
                detail = self.open_location_tab(&target, false, cx)?;
            }
            "togglelink" | "togglemagnet" => {
                self.toggle_tree_option(action == "togglemagnet", cx);
                detail = json!({ "linkTree": self.left.link_tree, "pinDrives": self.left.tree.pin_drives() });
            }
            "togglecompare" => {
                self.left.compare_expanded = !self.left.compare_expanded;
                detail = json!({ "compareExpanded": self.left.compare_expanded });
            }
            "expand" => {
                let path = path.ok_or_else(|| crate::tr_src!("root", "nav expand 需要 path").to_string())?;
                let normalized = bosun_core::normalize_path(path);
                if !self.left.tree.is_expanded(&normalized) {
                    self.nav_toggle(&normalized, cx);
                }
                detail = json!({
                    "path": normalized,
                    "expanded": self.left.tree.is_expanded(&normalized),
                });
            }
            "collapse" => {
                let path = path.ok_or_else(|| crate::tr_src!("root", "nav collapse 需要 path").to_string())?;
                let normalized = bosun_core::normalize_path(path);
                if self.left.tree.is_expanded(&normalized) {
                    self.nav_toggle(&normalized, cx);
                }
                detail = json!({
                    "path": normalized,
                    "expanded": self.left.tree.is_expanded(&normalized),
                });
            }
            "navigate" => {
                // 兼容老脚本：导航**当前**页签（不新开）。
                let target = target
                    .or(path)
                    .ok_or_else(|| crate::tr_src!("root", "nav navigate 需要 target").to_string())?;
                detail = self.probe_navigate(target, cx)?;
            }
            "pin" => {
                let path = path.ok_or_else(|| crate::tr_src!("root", "nav pin 需要 path").to_string())?;
                let normalized = bosun_core::normalize_path(path);
                let pinned = self.left.toggle_pin(&normalized);
                detail = json!({
                    "pinned": pinned,
                    "pinnedCount": self.left.tree.pinned().len(),
                });
            }
            other => {
                return Err(crate::tr_src_args!("root", "nav action 必须是 activateView|openTab|expand|collapse|navigate|pin|toggleCompare，收到 {other}", "nav action 必须是 activateView|openTab|expand|collapse|navigate|pin|toggleCompare，收到 {other}", &[("other", &(other))]))
            }
        }
        self.dirty = true;
        cx.notify();
        Ok(json!({
            "action": action,
            "leftView": view_of_session(&self.shell.left.view),
            "visibleRows": self.left.nav_visible_rows(),
            "expanded": self.left.tree.expanded_paths(),
            "tabKind": location_kind(self.active_panel().location()),
            "detail": detail,
        }))
    }

    /// 回收站探针：list / restore / remove / clear / confirm / cancel。
    ///
    /// clear 只打开确认浮层（与真实点击同一条路径），真正执行要再发 confirm：
    /// 验收要求「清空前有确认」，探针必须能证明这一步真的存在，而不是绕过它。
    pub fn probe_recycle(
        &mut self,
        action: &str,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let action = action.trim().to_ascii_lowercase();
        let started = Instant::now();
        match action.as_str() {
            "list" => {
                // 探针走同步调用：它要的是「此刻回收站里到底有什么」，
                // 后台线程的结果会晚一帧，断言就没法成立。
                match bosun_win::recycle::list() {
                    Ok(items) => {
                        self.recycle.items = items;
                        self.recycle.loaded = true;
                        self.recycle.error = None;
                        self.recycle.selected = None;
                    }
                    Err(err) => {
                        self.recycle.error = Some(err.clone());
                        return Err(err);
                    }
                }
            }
            "restore" => {
                let index = index.ok_or_else(|| crate::tr_src!("root", "recycle restore 需要 index").to_string())?;
                self.recycle.select(index);
                let op_id = self.recycle.restore_selected()?;
                cx.notify();
                return Ok(json!({
                    "action": action,
                    "opId": op_id,
                    "awaitingFileOps": self.recycle.busy(),
                    "ms": started.elapsed().as_millis() as u64,
                }));
            }
            "remove" => {
                let index = index.ok_or_else(|| crate::tr_src!("root", "recycle remove 需要 index").to_string())?;
                self.recycle.select(index);
                self.recycle.request_remove();
            }
            "clear" => {
                self.recycle.request_clear();
            }
            "confirm" => {
                self.recycle.accept_confirm();
            }
            "cancel" => {
                self.recycle.cancel_confirm();
            }
            other => {
                return Err(crate::tr_src_args!("root", "recycle action 必须是 list|restore|remove|clear|confirm|cancel，收到 {other}", "recycle action 必须是 list|restore|remove|clear|confirm|cancel，收到 {other}", &[("other", &(other))]))
            }
        }
        self.dirty = true;
        cx.notify();
        // 条目可能很多：只回前 20 条，count 才是验收要的数字（与资源管理器一致）。
        let items: Vec<Value> = self
            .recycle
            .items
            .iter()
            .take(20)
            .map(|item| {
                json!({
                    "name": item.name,
                    "originalPath": item.original_path,
                    "deletedText": item.deleted_text,
                    "deletedMs": item.deleted_ms,
                    "size": item.size,
                    "parsing": item.parsing,
                })
            })
            .collect();
        Ok(json!({
            "action": action,
            "count": self.recycle.items.len(),
            "items": items,
            "truncated": self.recycle.items.len() > 20,
            "selected": self.recycle.selected,
            "confirm": self.recycle.confirm.is_some(),
            "error": self.recycle.error,
            "status": self.recycle.status,
            "ms": started.elapsed().as_millis() as u64,
        }))
    }
    // ---- 行点击 ----

    pub(crate) fn row_clicked_for(
        &mut self,
        pid: &str,
        row: usize,
        event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_pane(pid, cx);
        // 拖出时 DoDragDrop 的模态循环不保证把 mouse-up 还给 GPUI；万一还回来了，
        // 这一下是"拖"不是"点"，不能让双击打开顺势执行。
        let suppress = self.panel_mut_for(pid).suppress_click_row.take() == Some(row);
        if suppress {
            return;
        }
        let focus = self.panel_for(pid).list_focus.clone();
        window.focus(&focus, cx);
        if event.modifiers().shift { return; }
        self.row_click(pid, row, event.click_count(), cx);
    }

    /// 一次点击的后半段（GPUI 的 click 事件 ≈ Qt 的 onDoubleClicked）。
    ///
    /// **选择语义不在这里**：它只发生在 mouse_down / mouse_up 这一对事件里
    /// （Qt 的 onPressed / onReleased）。两处都改选中集的后果是 Ctrl+单击被 toggle
    /// 两次、等于什么都没发生——一次点击只能有一条设置选中的路径。
    pub(crate) fn row_click(
        &mut self,
        pid: &str,
        row: usize,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        // 双击才打开（目录进入 / 文件 shell 打开）。
        if click_count >= 2 && self.panel_mut_for(pid).open_row(row, cx) {
            self.dirty = true;
        }
    }

    // ---- M2b2 拖放探针 ----

    /// 构造 CF_HDROP 数据对象再读回来，证明编解码与 "Preferred DropEffect" 正确。
    /// **不调用 DoDragDrop**：探针不能真的开始一次系统拖拽。
    pub fn probe_drag_source(&mut self, rows: &[usize]) -> Result<Value, String> {
        let paths = self.active_panel().source_paths(rows)?;
        let data = bosun_win::drag_drop::make_file_data_object(&paths)?;
        let probe = bosun_win::drag_drop::read_file_data_object(&data)?;
        // 影像初始化走 SetData("DragImageBits")，是数据对象唯一的写路径；
        // 探针顺带验证它，失败不影响拖出（只是退回 OLE 默认影像）。
        let drag_image = match probe.paths.first() {
            Some(path) => bosun_win::drag_drop::probe_drag_image(&data, path),
            None => Err(crate::tr_src!("root", "没有路径").to_string()),
        };
        let (drag_image_ok, drag_image_error) = match drag_image {
            Ok(()) => (true, Value::Null),
            Err(reason) => (false, json!(reason)),
        };
        Ok(json!({
            "paths": probe.paths,
            "preferredDropEffect": bosun_win::drag_drop::dropeffect_text(probe.preferred),
            "count": probe.paths.len(),
            "dragThreshold": bosun_win::drag_drop::DRAG_THRESHOLD_PX,
            "dragImage": drag_image_ok,
            "dragImageError": drag_image_error,
        }))
    }

    /// 走与真实 drop 完全相同的 apply_drop：复制/移动、重名改名、失败收集都在那边。
    /// 返回 (探针结果, 落盘耗时)。
    pub fn probe_drop_target(
        &mut self,
        sources: &[String],
        target: &str,
        effect: &str,
        cx: &mut Context<Self>,
    ) -> Result<(Value, u64), String> {
        let effect = bosun_win::drag_drop::DropEffect::parse(effect)?;
        let report = bosun_win::drag_drop::apply_drop(sources, target, effect)?;
        let renamed: Vec<Value> = report
            .renamed
            .iter()
            .map(|item| json!({ "from": item.from, "to": item.to }))
            .collect();
        let failed: Vec<Value> = report
            .failed
            .iter()
            .map(|item| json!({ "path": item.path, "error": item.error }))
            .collect();
        let value = json!({
            "target": report.target_dir,
            "effect": report.effect.as_str(),
            "copied": report.copied,
            "moved": report.moved,
            "renamed": renamed,
            "failed": failed,
            "completed": report.completed(),
            "conflictRenamed": report.renamed.len(),
            "ms": report.ms,
        });
        // 目标就是当前目录时把列表刷新到最新（探针落盘后 state 立刻能读到新文件）。
        let active = self.active_panel();
        if active.target_is_current(&report.target_dir) {
            self.active_panel_mut().refresh_from_shell(cx);
        }
        Ok((value, report.ms))
    }

    /// 探针直接设置/清除拖入高亮（截图验收用；不注入真实拖拽）。
    pub fn probe_drop_hover(
        &mut self,
        row: Option<usize>,
        effect: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if row.is_none() && effect.is_none() {
            self.active_panel_mut().clear_drop_hover(cx);
            return Ok(json!({ "cleared": true }));
        }
        self.active_panel_mut().set_drop_hover(row, effect, cx)?;
        Ok(json!({ "cleared": false, "row": row, "effect": effect }))
    }

    // ---- M2c 剪贴板粘贴 ----

    /// 探针 paste：把剪贴板里的文件放到当前目录（目标目录只有 UI 知道，所以走主线程）。
    pub fn probe_paste(&mut self, cx: &mut Context<Self>) -> Result<Value, String> {
        let started = Instant::now();
        let report = self.active_panel_mut().paste_here(cx)?;
        self.persist_after_action();
        Ok(json!({
            "effect": report.effect,
            "count": report.count,
            "target": report.target,
            "opId": report.op_id,
            "pasteMs": started.elapsed().as_millis() as u64,
        }))
    }

    fn selection_result(&self) -> Value {
        let model = &self.active_panel().model;
        json!({
            "selectedCount": model.selected_count(),
            "visibleSelectedCount": model.visible_selected_count(),
            "selectedBytes": model.selected_bytes(),
            "selected": model.selected_paths(16),
            "selectedRows": model.selected_rows(16),
            "currentIndex": model.current_row(),
        })
    }

    /// 全局快捷键。只在没有浮层/面板消费时走到这里（子元素的 key_down 会先 stop_propagation）。
    fn handle_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.palette.is_some() {
            // 面板打开时键盘归它；它内部会 stop_propagation，避免同一键被处理两次。
            return palette::key_down(self, event, window, cx);
        }
        self.handle_shortcut_keys(
            &event.keystroke.key,
            event.keystroke.modifiers,
            window,
            cx,
        )
    }

    /// 快捷键的实际匹配逻辑。与 KeyDownEvent 解耦，探针 `key` 才能直接验证
    /// "Ctrl+B 真的切左栏"而不依赖窗口焦点（真实按键仍走 handle_shortcut）。
    fn handle_shortcut_keys(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = key.to_ascii_lowercase();
        let toggle = |root: &mut Self, target: ShellTarget, cx: &mut Context<Self>| {
            root.toggle_shell(target, cx);
        };
        match (key.as_str(), modifiers.control, modifiers.shift, modifiers.alt) {
            ("z", true, false, false) if self.active_panel().location().starts_with("batch-rename:")
                && self.active_panel().list_focus.is_focused(window) => {
                self.active_panel_mut().handle_key("z", modifiers, cx);
            }
            ("enter", false, shift, false) if self.active_panel().everything.active()
                && self.active_panel().list_focus.is_focused(window) => {
                if let Some((path, folder)) = self.active_panel().everything.selected() {
                    self.activate_search_result(&path, folder, shift, window, cx);
                }
            }
            // Ctrl+, 打开/关闭设置（Qt 的 StandardKey.Preferences）。键名两种都认：
            // 真实按键是 ","，探针/脚本习惯写 "comma"。
            (",", true, false, _) | ("comma", true, false, _) => {
                self.open_settings(window, cx);
            }
            ("h" | "v", false, true, true) => {
                let pid = self.active_pane.clone();
                let direction = if key == "h" { SplitDirection::Horizontal } else { SplitDirection::Vertical };
                match self.split_pane(&pid, direction, cx) {
                    Ok(()) => self.focus_active_list(window, cx),
                    Err(err) => self.show_toast(err, crate::status_bar::ToastKind::Error, cx),
                }
            }
            ("b", true, false, true) => toggle(self, ShellTarget::Right, cx),
            ("b", true, false, false) => toggle(self, ShellTarget::Left, cx),
            ("j", true, false, _) => toggle(self, ShellTarget::Panel, cx),
            ("p", true, true, _) => {
                self.open_palette(PaletteMode::Commands, None, window, cx)
            }
            ("p", true, false, true) => self.tab_action("tab.pin", cx),
            ("p", true, false, false) => self.open_palette(PaletteMode::Goto, None, window, cx),
            ("e", true, false, false) => self.open_palette(PaletteMode::Everything, None, window, cx),
            ("t", true, true, false) | ("t", true, false, true) => {
                self.tab_action(if modifiers.shift { "tab.reopen" } else { "tab.duplicate" }, cx);
                self.focus_active_list(window, cx);
            }
            ("t", true, false, false) => {
                let pid = self.active_pane.clone();
                self.new_tab(&pid, cx);
            }
            ("w", true, true, _) => {
                let pid = self.active_pane.clone();
                if self.close_pane(&pid, cx).is_ok() { self.focus_active_list(window, cx); }
            }
            ("w", true, false, _) => {
                let pid = self.active_pane.clone();
                let index = self.panel_for(&pid).active_tab_index();
                if self.close_tab(&pid, index, cx) { self.focus_active_list(window, cx); }
            }
            // Ctrl+Shift+Tab = 反向切页签（Ctrl+Tab 走下一个）。
            ("tab", true, true, _) => {
                self.active_panel_mut().prev_tab(cx);
                self.dirty = true;
            }
            ("tab", true, false, _) => {
                self.active_panel_mut().next_tab(cx);
                self.dirty = true;
            }
            // Ctrl+F：Qt 的 StandardKey.Find 把焦点交给过滤框。
            ("f", true, false, false) => self.focus_filter(window, cx),
            ("l", true, false, false) if self.workspace_empty => {
                self.open_palette(PaletteMode::Goto, None, window, cx);
            }
            ("l", true, false, false) => self.active_panel_mut().edit_address(window, cx),
            // Ctrl+Shift+N：新建文件夹（走 file_ops 队列，与右键菜单同一个引擎）。
            ("n", true, true, false) => {
                let pid = self.active_pane.clone();
                // 成败文案已经写进 panel.status_message（toast 会显示），这里只吞掉 Result。
                let _ = self.panel_mut_for(&pid).create_folder_here(cx);
                self.dirty = true;
            }
            // 缩放快捷键与 Ctrl+滚轮同一个入口：= / + 放大、- 缩小、0 复位到档 3。
            // 键名同时认平台名（"=" / "-" / "0"）与探针的规范化名（equal / minus / numpad0）：
            // 两套名字都出现在真实按键与脚本里，只认一套就会有一边静默失效。
            ("=", true, _, _)
            | ("+", true, _, _)
            | ("equal", true, _, _)
            | ("add", true, _, _) => {
                self.active_panel_mut().zoom_step(1, cx);
                self.dirty = true;
            }
            ("-", true, _, _) | ("minus", true, _, _) | ("subtract", true, _, _) => {
                self.active_panel_mut().zoom_step(-1, cx);
                self.dirty = true;
            }
            ("0", true, _, _) | ("numpad0", true, _, _) => {
                self.active_panel_mut().zoom_reset(cx);
                self.dirty = true;
            }
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    /// 渲染一帧中央区：按布局树算矩形，把每个窗格的绝对定位块画出来。
    fn render_center(
        &mut self,
        area: Rect,
        left_reserve: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.center_area = Some(area);
        let mut geometry = self.layout.geometry(area);
        let pace = if cx.reduce_motion() { crate::motion::Pace::Off } else { self.motion_pace() };
        self.pane_motion.update(&mut geometry, pace, window);
        self.sync_viewers(&geometry.panes, left_reserve, window, cx);
        if self.workspace_empty {
            let mut empty = div().id("empty-workspace").size_full()
                .track_focus(&self.active_panel().list_focus)
                .capture_any_mouse_down(cx.listener(|root, _, window, cx| {
                    let pane = root.active_pane.clone();
                    root.focus_content_pane(&pane, window, cx);
                }))
                .bg(theme::panel_background(self.mica()));
            let duration = pace.duration(175.);
            if let Some((title, started)) = &self.departing_last_tab {
                let elapsed = started.elapsed();
                if elapsed < duration {
                    let fraction = 1. - crate::motion::ease_in_out(elapsed.as_secs_f32() / duration.as_secs_f32());
                    empty = empty.child(div().pl(px(7.)).pt(px(4.)).child(crate::motion::tab_ghost(
                        &crate::motion::PaintedTab { key: 0, title: title.clone(), fraction, live: false },
                        172., theme::TAB_BAR_HEIGHT - 8.,
                    )));
                    window.request_animation_frame();
                } else {
                    self.departing_last_tab = None;
                }
            }
            return empty.into_any_element();
        }
        self.departing_last_tab = None;
        let mut layer = div()
            .id("pane-layer")
            // Mica 只合成一次。各叶子和分隔条重复涂半透明背景会产生深浅接缝。
            .bg(theme::panel_background(self.mica()))
            .relative()
            .w_full()
            .h_full()
            .overflow_hidden();
        self.departing_pane_titles.retain(|id, _| self.pane_motion.leaving.iter().any(|(pane, ..)| pane == id));
        for (pane, rect, alpha) in &self.pane_motion.leaving {
            if let Some(title) = self.departing_pane_titles.get(pane) {
                layer = layer.child(div().absolute().left(px(rect.x)).top(px(rect.y))
                    .w(px(rect.width)).h(px(rect.height)).overflow_hidden().opacity(*alpha)
                    .child(div().pt(px(4.)).pl(px(7.)).child(crate::motion::tab_ghost(
                        &crate::motion::PaintedTab { key: 0, title: title.clone(), fraction: 1., live: false },
                        172., theme::TAB_BAR_HEIGHT - 8.,
                    ))));
            }
        }
        for pane in &geometry.panes {
            if pane.rect.width < 1. || pane.rect.height < 1. {
                continue;
            }
            let pid = pane.pane.clone();
            let active = pid == self.active_pane;
            let panel = self.panel_for(&pid);
            let location = panel.location();
            let native_view = location.starts_with("preview:") || location.starts_with("git-diff:");
            let reveal = SharedString::from(format!("pane-{pid}-{}-{location}", panel.active_tab_index()));
            let body = file_panel::render_pane(self, &pid, pane.rect, active, window, cx);
            layer = if native_view {
                layer.child(body)
            } else {
                layer.child(crate::motion::enter(
                    div().absolute().inset_0().child(body), reveal, pace, 135., 0.84,
                ))
            };
        }
        for split in geometry.splitters {
            layer = layer.child(self.render_pane_splitter(split, window.is_window_hovered(), cx));
        }
        layer.child(self.workspace_band_layer(cx)).into_any_element()
    }
}

/// 三个左栏视图 key。会话 schema 只有三个槽位，所以这里同时给出双向映射。
pub const LEFT_TABS: [(&str, &str); 3] = [
    ("tree", "目录树"),
    ("quickaccess", "快速访问"),
    ("thispc", "此电脑"),
];

/// 探针/界面的视图名 → 规范名。
///
/// 对外只有 tree / quickaccess / thispc 三个值。旧名字作为**输入别名**保留
/// （`nav`→tree、`recycle`/`quicknav`→quickaccess），但回显永远是规范名——
/// 否则脚本传 `recycle` 会拿到仓库里那套会话槽位词汇。
pub fn normalize_left_view(view: &str) -> &'static str {
    match view.trim().to_ascii_lowercase().as_str() {
        "quickaccess" | "recycle" | "quicknav" => "quickaccess",
        "thispc" => "thispc",
        _ => "tree",
    }
}

/// 视图名 → 会话里存的槽位值。**只用于写盘**，任何对外字段都要先过 `view_of_session`。
fn session_view_of(view: &str) -> &'static str {
    match view {
        "thispc" => "thispc",
        "quickaccess" => "recycle",
        _ => "nav",
    }
}

/// 会话槽位值 → 视图名。**所有对外字段（state / 探针回包 / 界面高亮）都过它**。
pub fn view_of_session(value: &str) -> &'static str {
    match value {
        "thispc" => "thispc",
        "recycle" => "quickaccess",
        _ => "tree",
    }
}

/// 页签类型：fs / thispc / recycle。state.tabKinds 与断言都用它。
pub fn location_kind(location: &str) -> &'static str {
    match Location::parse(location) {
        Ok(Location::Fs(_)) => "fs",
        Ok(Location::ThisPc) => "thispc",
        Ok(Location::RecycleBin) => "recycle",
        Ok(Location::Search(_)) => "search",
        Ok(Location::Preview(_)) => "preview",
        Ok(Location::GitDiff(_)) => "git-diff",
        Ok(Location::BatchRename(_)) => "batch-rename",
        Ok(Location::Compare(_)) => "compare",
        Ok(Location::Archive(_)) => "archive",
        Ok(Location::Environment) => "env",
        Ok(Location::Downloads) => "downloads",
        Ok(Location::ContextMenuManager) => "context-menu-manager",
        Err(_) => "unknown",
    }
}

/// 探针里的 left|right → 侧栏侧。中文/别名一并认，免得脚本里两种写法都能过。
fn parse_sidebar_side(raw: &str) -> Result<SidebarSide, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "left" | "leftsidebar" | "nav" => Ok(SidebarSide::Left),
        "right" | "rightsidebar" | "preview" => Ok(SidebarSide::Right),
        other => Err(format!("shell target must be left|right, got {other}")),
    }
}

/// 读 `shell.json` 侧车里的右栏内容宽。缺失/坏值一律 None（回落会话值）。
fn read_shell_sidecar(session_file: &std::path::Path) -> Option<f64> {
    let dir = session_file.parent()?;
    let text = std::fs::read_to_string(dir.join("shell.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let width = value.get("rightContentWidth")?.as_f64()?;
    if width.is_finite() && width > 0.0 {
        Some(width)
    } else {
        None
    }
}

fn shell_target_label(target: ShellTarget) -> &'static str {
    match target {
        ShellTarget::Left => crate::tr_src!("root", "左侧栏"),
        ShellTarget::Right => crate::tr_src!("root", "右侧栏"),
        ShellTarget::Panel => crate::tr_src!("root", "下栏"),
    }
}

fn normalize_probe_key(raw: &str) -> String {
    let text = raw.trim();
    let stripped = text
        .strip_prefix("Key_")
        .or_else(|| text.strip_prefix("key_"))
        .unwrap_or(text);
    match stripped.to_ascii_lowercase().as_str() {
        "return" => "enter".to_string(),
        other => other.to_string(),
    }
}

fn parse_modifiers(text: &str) -> gpui::Modifiers {
    let mut modifiers = gpui::Modifiers::default();
    for part in text.split(['+', ' ', ',']) {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers.control = true,
            "shift" => modifiers.shift = true,
            "alt" => modifiers.alt = true,
            _ => {}
        }
    }
    modifiers
}

pub fn probe_keystroke(key: &str, modifier: &str) -> gpui::Keystroke {
    gpui::Keystroke {
        key: normalize_probe_key(key),
        modifiers: parse_modifiers(modifier),
        key_char: None,
    }
}

impl crate::language_picker::Host for RootView {
    fn picker(&mut self) -> &mut Option<crate::language_picker::Picker> {
        &mut self.language_picker
    }

    fn pick(&mut self, target: crate::language_picker::Target, choice: Option<crate::i18n::Locale>, cx: &mut Context<Self>) {
        use crate::language_picker::Target;
        match target {
            Target::Draft => self.edit_workspace_locale(choice, cx),
            Target::Workspace(index) if index < self.workspace_count() => {
                self.persist_workspace_preferences(index, self.workspace_appearance(index), choice, cx);
            }
            _ => {}
        }
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_download_clipboard(window, cx);
        if let Some(hwnd)=bosun_win::host_window::hwnd_of(window){
            bosun_win::file_ops::update_taskbar(hwnd,crate::tasks::aggregate());
        }
        self.sync_theme(window, cx);
        theme::sync_controls(self.backdrop, &self.settings, window.is_window_active());
        let bounds = window.bounds();
        self.geometry = WindowState {
            x: f64::from(bounds.origin.x),
            y: f64::from(bounds.origin.y),
            width: f64::from(bounds.size.width),
            height: f64::from(bounds.size.height),
            maximized: window.is_maximized(),
        };

        let mica = self.mica();

        // 首帧给列表焦点：否则全局快捷键没有派发起点（见 RootView::focus_initialized）。
        if !self.focus_initialized {
            self.focus_initialized = true;
            if let Some(health) = self.updates.health.take() {
                window.on_next_frame(move |_, _| {
                    if let Err(error) = health.ready() {
                        eprintln!("[update] {error}");
                    }
                });
            }
            self.schedule_update_check(cx);
            cx.observe_window_activation(window, |root, window, cx| {
                if root.updates.reminder || root.mica() {
                    cx.notify();
                }
                if !window.is_window_active() {
                    if !root.file_menu_is_active() {
                        root.dismiss_file_menu(cx);
                        root.dismiss_crumb_menu(cx);
                    }
                    if root.hash.panel_open && !root.hash_panel_is_active() {
                        root.close_hash_panel(cx);
                    }
                    if root.stash.popup_open && !root.stash.panel_is_active() && root.stash.panel_window.is_some() {
                        root.close_stash_panel(cx);
                    }
                }
            }).detach();
            // GPUI 激活状态改变也会调用 bounds_changed。焦点交给菜单时，
            // 只有宿主实际移动、调整大小或切换 DPI 才需要撤掉菜单。
            let mut geometry = (window.bounds(), window.scale_factor());
            cx.observe_window_bounds(window, move |root, window, cx| {
                let next = (window.bounds(), window.scale_factor());
                if geometry != next {
                    geometry = next;
                    root.close_stash_panel(cx);
                    root.dismiss_file_menu(cx);
                    root.dismiss_crumb_menu(cx);
                    if root.palette.as_ref().is_some_and(|palette| palette.workspace_overflow.is_some()) {
                        root.close_palette(cx);
                        root.focus_active_list(window, cx);
                    }
                }
            }).detach();
            let pane = self.active_pane.clone();
            self.focus_content_pane(&pane, window, cx);
        }

        // 700ms 门：首帧时刻从这里起算；门开了才允许把侧栏宽度写回会话。
        // 门刚开的那一刻补一次 dirty：否则「宽度改了但之后再也没有操作」时，
        // 新宽度要等到下一次无关的落盘才被带上（甚至永远不带）。
        if self.first_frame_at.is_none() {
            self.first_frame_at = Some(Instant::now());
        }
        if self.width_ready()
            && !self.width_written
            && self.shell_drag.is_none()
            && self.shell_commit_at.is_none()
        {
            self.dirty = true;
        }

        // 真实交互（点选/滚轮/键盘/拖分隔条）只置 dirty，落盘在这里节流：
        // 连续滚动或拖动时每秒几十次写盘没有意义，150ms 合并一次足够。
        let panels_dirty = self.panes.values().any(|panel| panel.dirty);
        if self.pane_drag.is_none()
            && (self.dirty || panels_dirty)
            && self.last_saved.elapsed() >= Duration::from_millis(150)
        {
            self.dirty = false;
            for panel in self.panes.values_mut() {
                panel.dirty = false;
            }
            self.last_saved = Instant::now();
            self.save_session();
        }

        let total_width = f32::from(bounds.size.width);
        let total_height = f32::from(bounds.size.height);
        let content_height = (total_height - theme::TITLEBAR_HEIGHT - theme::STATUS_BAR_HEIGHT).max(0.0);
        let pace = if cx.reduce_motion() { crate::motion::Pace::Off } else { self.motion_pace() };
        let now = Instant::now();
        self.left_reveal.update(self.shell.left.visible, pace, now, window);
        self.right_reveal.update(self.shell.right.visible, pace, now, window);
        self.bottom_reveal.update(self.shell.panel.visible, pace, now, window);
        // 26H2：材质由界面自己画（`frost`）；柔光由 GPUI 绘制；25H2 及以下走 DWM。
        let frost_layer = if self.backdrop.in_process() { crate::frost::layer(window, 0.0) } else { None };
        let frost_tint = frost_layer.is_some().then(|| {
            div()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size_full()
                .bg(theme::frost_window_background(self.backdrop, &self.settings))
        });
        let base_bg = if frost_tint.is_some() {
            gpui::rgba(0)
        } else {
            theme::window_background(self.backdrop, &self.settings)
        };
        let surface = div().relative().size_full()
            .window_material(self.backdrop, base_bg, &self.settings, &mut self.glow_inactive, window, cx)
            .children(frost_layer)
            .children(frost_tint);
        if let Some(page) = self.window_page {
            // WebView 不属于 GPUI 元素树；全窗页面显示时也必须隐藏原生子窗口。
            self.sync_preview(window, total_width, content_height, cx);
            self.sync_viewers(&[], 0., window, cx);
            self.sync_directory_watches();
            return surface.id("window-page-layer")
                .capture_key_down(cx.listener(|_,event:&KeyDownEvent,_,cx|{
                    if crate::conflict::handle_key(&event.keystroke.key){cx.stop_propagation();cx.notify();}
                }))
                .opacity(1.0 - self.close_progress)
                .child(crate::motion::enter(
                    div().size_full().child(window_page::render(page, &self.window_page_focus, self, cx)),
                    "window-page-reveal", pace, 165., 0.72,
                ))
                .child(self.toast_layer())
                .children(window_page::update_popup(self, window, cx))
                .children(self.language_picker.as_ref().map(|p| p.render(window, cx)))
                .children(crate::conflict::overlay(cx))
                .into_any_element();
        }

        let left_width = shell::sidebar_widths(
            SidebarSide::Left, true, self.shell.left.width as f32, total_width,
        ).preferred;
        let right_width = shell::sidebar_widths(
            SidebarSide::Right, true, self.shell.right.width as f32, total_width,
        ).preferred;
        let bottom_height = self.shell.panel.height as f32;
        let left_gap = SPLITTER_SIZE * self.left_reveal.value;
        let right_gap = SPLITTER_SIZE * self.right_reveal.value;
        let bottom_gap = SPLITTER_SIZE * self.bottom_reveal.value;
        let shown_left = left_width * self.left_reveal.value;
        let shown_right = right_width * self.right_reveal.value;
        let shown_bottom = bottom_height * self.bottom_reveal.value;
        let left_reserve = shown_left + left_gap;
        let right_reserve = theme::SHELL_RAIL_WIDTH + shown_right + right_gap;
        let center_width = (total_width - left_reserve - right_reserve).max(1.0);
        let pane_height = (content_height - shown_bottom - bottom_gap).max(1.0);

        // M4 spike：把右侧栏预览面的几何推给 WebView2 子窗口。放在 render 里做，
        // 是因为侧栏宽度/窗口 resize/覆盖层开关都必然走一次 render，天然同帧。
        self.sync_preview(window, total_width, content_height, cx);

        let center = self.render_center(
            Rect::new(0.0, 0.0, center_width, pane_height),
            left_reserve,
            window,
            cx,
        );

        self.sync_directory_watches();
        self.sync_file_hash(cx);
        let hash_part = self.hash_status_part(cx);
        let stash_part = self.stash_status_part(cx);

        let shell_status = status_bar::ShellStatus {
            path: self.status_path(),
            summary: self.status_summary(),
            view: self.status_view(),
            path_chars: ((total_width * 0.55) / 7.0).max(8.0) as usize,
        };

        // WebView2 owns the pointer over a preview. GPUI refreshes on native window leave,
        // but the last client position can still hit a splitter until another mouse move.
        let host_hovered = window.is_window_hovered();
        let mut content = div()
            .id("bosun-content")
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_row()
            .overflow_hidden();

        if shown_left > 0. {
            content = content
                .child(div().w(px(shown_left)).h_full().flex_shrink_0().overflow_hidden()
                    .child(shell::left_sidebar(self, left_width, window, cx)))
                .child(div().w(px(left_gap)).h_full().flex_shrink_0().overflow_hidden()
                    .children((self.left_reveal.value == 1.).then(|| {
                        shell::sidebar_splitter(self, ShellTarget::Left, host_hovered, cx)
                    })));
        }

        let mut center_column = div()
            .id("center-column")
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden();
        center_column = center_column.child(
            div()
                .id("pane-area")
                .rounded(px(8.))
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(center),
        );
        if shown_bottom > 0. {
            center_column = center_column
                .child(div().h(px(bottom_gap)).flex_shrink_0().overflow_hidden()
                    .children((self.bottom_reveal.value == 1.).then(|| shell::bottom_splitter(self, host_hovered, cx))))
                .child(div().h(px(shown_bottom)).flex_shrink_0().overflow_hidden()
                    .child(shell::bottom_panel(self, bottom_height, cx)));
        }
        content = content.child(center_column);
        if shown_right > 0. {
            content = content.child(div().w(px(right_gap)).h_full().flex_shrink_0().overflow_hidden()
                .children((self.right_reveal.value == 1.).then(|| {
                    shell::sidebar_splitter(self, ShellTarget::Right, host_hovered, cx)
                })));
        }
        content = content.child(shell::right_sidebar(self, shown_right, shown_right > 0., cx));

        let palette_open = self.palette.is_some();
        let palette_layer = if palette_open {
            palette::render(self, total_width, cx)
        } else {
            div().into_any_element()
        };

        let root = surface
            .id("bosun-root")
            .font_family("Consolas")
            .text_color(theme::text_primary())
            .flex()
            .flex_col()
            .on_drag_move::<gpui::ExternalPaths>(cx.listener(|root, event, _, cx| root.move_file_drag(event, cx)))
            .on_file_drop_exit(cx.listener(|root, _, _, cx| {
                root.stash_hover(None, cx);
                root.clear_file_drag_hover(cx);
                root.end_file_drag();
            }))
            .on_modifiers_changed(cx.listener(|root, event: &gpui::ModifiersChangedEvent, _, cx| {
                root.update_band_alt(event.modifiers.alt, cx);
                if root.hash.panel_open {
                    root.update_hash_shift(event.modifiers.shift, cx);
                }
            }))
            .capture_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                if crate::conflict::handle_key(&event.keystroke.key){cx.stop_propagation();cx.notify();return;}
                if root.language_picker.is_some() { return; }
                if root.file_menu.is_some() {
                    root.menu_key(&event.keystroke.key, window, cx);
                    cx.stop_propagation();
                    return;
                }
                if root.crumb_menu_key(&event.keystroke.key, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" && root.stash.popup_open {
                    root.close_stash_panel(cx);
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" && root.workspace_band.is_some() {
                    root.cancel_workspace_band();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|root, event: &MouseMoveEvent, _window, cx| {
                root.update_shell_drag(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|root, _event: &MouseUpEvent, _window, cx| {
                    root.stash_hover(None, cx);
                    root.end_shell_drag(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|root, _event: &gpui::MouseDownEvent, _window, cx| {
                    root.close_stash_panel(cx);
                    if root.hash.panel_open {
                        root.close_hash_panel(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|root, _event: &gpui::MouseDownEvent, _window, cx| {
                    root.close_stash_panel(cx);
                    if root.hash.panel_open {
                        root.close_hash_panel(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|root, _event: &gpui::MouseDownEvent, _window, cx| {
                    root.close_stash_panel(cx);
                    if root.hash.panel_open {
                        root.close_hash_panel(cx);
                    }
                }),
            )
            .on_key_down(cx.listener(
                |root, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>| {
                    if root.language_picker.is_some() { return; }
                    root.handle_shortcut(event, window, cx);
                },
            ))
            .child(titlebar::render(self, self.title.clone(), self.caption_hover, total_width, window, cx))
            .child(content)
            .child(status_bar::render(
                mica,
                &shell_status,
                hash_part,
                stash_part,
                self.shell.tab_order.status,
                cx,
            ))
            .child(Self::scroll_drag_layer(cx));
        // toast 浮在状态栏上方：绝对定位，不占布局高度（状态栏 therefore 不会被顶上去）。
        let toast_layer = self.toast_layer();
        let root = root.child(toast_layer)
            .children(self.language_picker.as_ref().map(|p| p.render(window, cx)))
            .children(window_page::update_popup(self, window, cx))
            .children(crate::file_panel::address_bar::render_crumb_menu(self, cx));
        self.sync_file_menu_popup(window, cx);
        let root = if palette_open {
            root.child(palette_layer)
        } else {
            root
        };
        // 关闭过渡：整棵内容树按进度淡出。窗口底本来就是半透明的，淡到 0 就只剩系统材质，
        // 然后再真正销毁窗口（130ms，Qt 同值）。不关闭时 opacity 恒为 1，不影响像素。
        let opacity = 1.0 - self.close_progress;
        div()
            .id("bosun-fade-layer")
            .size_full()
            .opacity(opacity)
            .child(crate::motion::enter(
                div().size_full().child(root).children(crate::conflict::overlay(cx)), ("main-window-reveal", self.workspaces.active), pace, 155., 0.78,
            ))
            .into_any_element()
    }
}
