//! WebView2 宿主（M4 完整实现）。
//!
//! 在 spike 结论之上补三件事（合成/几何/销毁那三条路走的是 spike 已验证实现，不要推翻）：
//! - **数据通道**：`https://bosun.local` 虚拟主机的 `/app/*`（嵌入前端）、`/file/<编码路径>`
//!   （字节 + Range/206）、`/pdfthumb/<编码路径>?page&w`、`/pdfinfo/<编码路径>`；
//!   磁盘访问受**路径白名单**约束（`set_allowed_roots`），越权一律 403。
//! - **选择集**：宿主 → 页面 `{"type":"selection","items":[…]}`（页面协议是 items，
//!   路径/序号同时附带）；页面 → 宿主的 `webCommand` 排队给 UI 线程执行。
//! - **空闲销毁**：销毁决策在 UI 线程（它才知道面板可见性/最小化/活动），这里只负责
//!   被杀干净与重建后重放选择集。
//!
//! 承载方式仍是**最朴素**的那一种：
//!
//! ``text
//! GPUI 顶层 HWND（WS_POPUP + WS_EX_NOREDIRECTIONBITMAP，内容走 DirectComposition）
//!   └─ 容器子窗口 HWND（本模块用 CreateWindowExW 建的普通 WS_CHILD）
//!        └─ WebView2 自己建的 Chrome_WidgetWin_* 子窗口
//! ``
//!
//! 为什么不走 CoreWebView2CompositionController（官方推荐的 DComp 合成路径）：
//! 它要求把 WebView2 的 IDCompositionVisual 挂进 **GPUI 内部的** DComp visual 树，
//! 而 gpui 0.3.0 不暴露那棵树（gpui_platform_windows 把 device/visual 全藏在窗口里）。
//! 拿不到父 visual，就只剩「子窗口叠加」这一条路 —— 这正是要验证的假设。
//!
//! 线程模型：WebView2 的 controller 不是 agile 的，所有调用都必须发生在创建它的 STA
//! 线程、并且那个线程要跑消息循环。这里给它一条独立线程，**不借用 GPUI 的消息循环**：
//! 原因是等待回调要靠 GetMessage/DispatchMessage，在 GPUI 的 render 回调里泵消息会
//! 重入 GPUI 的 RefCell（真实会 panic）。独立线程也顺便把 COM 单元与 UI 线程隔开，
//! 销毁/重建时不会把 GPUI 的消息队列搅乱。
//!
//! 跨线程只走两条通道：
//! - UI → WebView 线程：Cmd（SetRect / Navigate / Capture / Destroy …）；
//! - 双方共享：Stats（是否就绪、页面 URL、消息计数、Esc 请求 …）。
//! 子窗口的 SetWindowPos 允许跨线程调用，几何跟随因此仍然由 UI 侧驱动。

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
// WebView2 0.39.1 的 COM 类型和回调接口仍由 windows 0.62 定义；
// 本模块经 windows-legacy 别名使用 0.62，不能与 0.101 的 HWND/IStream 混用。
use windows_legacy::core::{w, Interface, PCWSTR, PWSTR};
use windows_legacy::Win32::Foundation::{
    GetLastError, ERROR_CLASS_ALREADY_EXISTS, E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows_legacy::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IStream, COINIT_APARTMENTTHREADED, STREAM_SEEK_SET,
};
use windows_legacy::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_legacy::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
use windows_legacy::Win32::UI::HiDpi::GetDpiForWindow;
use windows_legacy::Win32::UI::Shell::SHCreateMemStream;
use windows_legacy::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowExW, GetClassNameW,
    GetClientRect, GetWindowRect, IsChild, IsWindow, MsgWaitForMultipleObjectsEx, PeekMessageW,
    RegisterClassW, SetWindowPos, ShowWindow, TranslateMessage, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW,
    MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_HIDE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
};

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    CapturePreviewCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    ExecuteScriptCompletedHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler,
};

use windows_legacy::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows_legacy::core::BOOL;

use crate::pdf;
use crate::{route, viewer};

/// 虚拟主机名（ADR 0013 §2：https 虚拟主机 + WebResourceRequested 拦截）。
pub const VIRTUAL_HOST: &str = route::VIRTUAL_HOST;
/// 首次加载的地址：与旧线 bosun.local/app/index.html 同一路径形状。
pub const VIEWER_URL: &str = "https://bosun.local/app/viewer.html";
pub const DEFAULT_URL: &str = "https://bosun.local/app/index.html";
/// 探针里保留的请求条数（需求：最近 20 条 path+status+bytes）。
const REQUEST_LOG_LIMIT: usize = 20;
/// /pdfthumb 的缓存容量。缩略图是本模块唯一"贵"的产物，缓存住才有意义。
const PDF_CACHE_LIMIT: usize = 24;

/// 前端页面字节直接来自仓库的 web/preview/（include_str! 相对本文件，路径回到仓库根）。
/// 这样「前端原样保留」不是口号：spike 与完整实现读的是同一份文件。
const INDEX_HTML: &str = include_str!("../../../web/preview/index.html");
const APP_JS: &str = include_str!("../../../web/preview/app.js");
const STYLE_CSS: &str = include_str!("../../../web/preview/style.css");
const MOCK_JS: &str = include_str!("../../../web/preview/mock.js");

/// 页面加载时注入的最小引导脚本。
///
/// 它只做两件事：把 pageReady 发回宿主（宿主据此**重放选择集**），以及把宿主消息回显一条
/// （证明 PostWebMessage 是双向的）。spike 里那个"造一个输入框验证焦点"的探针已经删掉：
/// 它会在真实预览页左上角留一个黑输入框，而焦点验证现在由 `webProbe focus=true` 的
/// 临时脚本按需完成。这里不注入任何系统键鼠（全局规则禁止）。
const BOOT_SCRIPT: &str = r#"(function () {
  function send(kind, extra) {
    try {
      var msg = { type: kind, href: location.href, title: document.title, t: Date.now() };
      if (extra) { for (var k in extra) { msg[k] = extra[k]; } }
      if (window.chrome && window.chrome.webview) { window.chrome.webview.postMessage(msg); }
    } catch (e) { /* 宿主通道不可用时静默 */ }
  }
  send('scriptStart');
  window.addEventListener('pointerdown', function (event) {
    if (event.isTrusted) send('previewFocus', { value: true });
  }, true);
  window.addEventListener('blur', function (event) {
    if (event.target === window) send('previewFocus', { value: false });
  });
  window.addEventListener('DOMContentLoaded', function () { send('domReady'); });
  window.addEventListener('load', function () { send('pageReady'); });
  window.addEventListener('error', function (ev) {
    send('pageError', { message: String((ev && ev.message) || ''), source: String((ev && ev.filename) || '') });
  });
  window.chrome && window.chrome.webview && window.chrome.webview.addEventListener('message', function (ev) {
    send('hostMessageReceived', { data: ev.data });
  });
})();"#;

/// 物理像素矩形，坐标相对 GPUI 顶层窗口的客户区左上角。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RectPx {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl RectPx {
    pub fn new(x: f32, y: f32, width: f32, height: f32, scale: f32) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        Self {
            x: (x * scale).round() as i32,
            y: (y * scale).round() as i32,
            width: (width * scale).round() as i32,
            height: (height * scale).round() as i32,
        }
    }

    /// Keep the controller active and laid out while its window is clipped by the parent.
    pub fn parked(self) -> Self {
        Self { x: -self.width, y: -self.height, ..self }
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    fn to_json(self) -> Value {
        json!({"x": self.x, "y": self.y, "width": self.width, "height": self.height})
    }
}

/// 宿主配置。user_data_dir 放测试数据目录下，避免污染用户真实的 Edge 配置。
#[derive(Clone, Debug)]
pub struct WebViewConfig {
    pub user_data_dir: PathBuf,
    pub url: String,
    pub viewer_path: Option<PathBuf>,
    pub warm_editor: bool,
    pub dark_mode: Option<bool>,
    pub diff: Option<bosun_core::location::GitDiff>,
}

impl Default for WebViewConfig {
    fn default() -> Self {
        Self {
            user_data_dir: std::env::temp_dir().join("bosun-webview2"),
            url: DEFAULT_URL.to_string(),
            viewer_path: None,
            warm_editor: false,
            dark_mode: None,
            diff: None,
        }
    }
}

/// 探针与生命周期共用的状态。UI 线程读它做快速判断，WebView 线程写它。
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub alive: bool,
    pub ready: bool,
    pub controller: bool,
    pub create_ms: u64,
    pub nav_completed: bool,
    pub nav_success: bool,
    pub nav_error: String,
    pub msg_count: u64,
    pub page_ready: bool,
    pub preview_painted: bool,
    pub monaco_ready: bool,
    pub viewer_content_ready: bool,
    pub focus_probe: String,
    pub last_msg: String,
    pub host_post_count: u64,
    pub resource_hits: u64,
    pub resource_404: u64,
    pub denied: u64,
    /// 最近 20 条虚拟主机请求（path + status + bytes）。探针 webProbe.requests 就是它。
    pub requests: Vec<RequestRecord>,
    /// 最近一次下发的选择集（探针 webProbe.selection 就是它）。
    pub selection_paths: Vec<String>,
    pub selection_index: i64,
    pub selection_kind: String,
    pub nav_status: i32,
    pub accelerator_count: u64,
    pub esc_count: u64,
    /// 被拦下并转交给主窗口的快捷键次数（Ctrl+F 这类）。
    pub forwarded_count: u64,
    pub focus_is_webview: bool,
    pub focus_class: String,
    pub last_error: String,
    /// 销毁路径的阶段（closing/closed/windowDestroyed/comDropped/coUninitialized）。
    /// 用来定位「进程已经没了但线程还不结束」到底卡在哪一步。
    pub teardown_stage: String,
    pub teardown_ms: u64,
}

/// 一条虚拟主机请求的留痕。
#[derive(Clone, Debug, Default)]
pub struct RequestRecord {
    pub path: String,
    pub status: i32,
    pub bytes: u64,
    /// Range 请求的原始头（空串 = 没带）。验收要证明 206 确实是被 Range 触发的。
    pub range: String,
}

impl RequestRecord {
    fn to_json(&self) -> Value {
        json!({
            "path": self.path,
            "status": self.status,
            "bytes": self.bytes,
            "range": self.range,
        })
    }
}

/// 资源通道的共享状态：白名单、PDF 缓存、页面发回的命令。
///
/// 为什么要和 Stats 分开：probe 会 clone 一份 Stats（每帧都可能发生），
/// 把几十张封面图塞进 Stats 等于每帧搬一遍位图。
/// 一条要转交给主窗口的快捷键。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardKey {
    pub key: String,
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Default)]
struct Resources {
    preview_focused_by_pointer: bool,
    central: bool,
    warm: bool,
    warm_editor: bool,
    viewer_path: Option<PathBuf>,
    diff: Option<bosun_core::location::GitDiff>,
    document: Option<viewer::Document>,
    initial_text: Option<Arc<str>>,
    editor_dirty: bool,
    editor_reply: Option<String>,
    roots: Vec<String>,
    /// (路径, 页, 宽) → 封面 PNG。
    thumbs: HashMap<String, pdf::PdfThumb>,
    infos: HashMap<String, pdf::PdfInfo>,
    /// 页面发回的 webCommand，等 UI 线程在下一帧取走执行。
    commands: Vec<Value>,
    /// 被 AcceleratorKeyPressed 拦下的主窗快捷键，等 UI 线程取走重放。
    forward_keys: Vec<ForwardKey>,
    /// 最近一次下发的选择集消息（重建后原样重放）。
    selection_json: Option<String>,
    motion_duration: Option<u32>,
    /// 页面报过 pageReady / 导航完成：下一轮消息泵里重放选择集。
    replay_pending: bool,
    local_escape: bool,
}

impl Resources {
    fn record_command(&mut self, value: Value) {
        while self.commands.len() >= 16 {
            self.commands.remove(0);
        }
        self.commands.push(value);
    }

    fn cache_info(&mut self, key: String, info: pdf::PdfInfo) {
        if self.infos.len() >= PDF_CACHE_LIMIT && !self.infos.contains_key(&key) {
            if let Some(old) = self.infos.keys().next().cloned() {
                self.infos.remove(&old);
            }
        }
        self.infos.insert(key, info);
    }

    fn cache_thumb(&mut self, key: String, thumb: pdf::PdfThumb) -> pdf::PdfThumb {
        if self.thumbs.len() >= PDF_CACHE_LIMIT {
            if let Some(old) = self.thumbs.keys().next().cloned() {
                self.thumbs.remove(&old);
            }
        }
        self.thumbs.insert(key, thumb.clone());
        thumb
    }
}

/// UI 线程 → WebView 线程的命令。
enum Cmd {
    SetRect {
        rect: RectPx,
        scale: f32,
        visible: bool,
    },
    Navigate(String),
    ColorScheme(Option<bool>),
    FilesChanged(Vec<String>),
    Probe {
        reply: mpsc::Sender<Value>,
    },
    Capture {
        path: String,
        reply: mpsc::Sender<Result<Value, String>>,
    },
    Focus,
    Execute {
        script: String,
        reply: mpsc::Sender<Result<String, String>>,
    },
    /// 路径白名单：只有这些根之内的磁盘路径允许读（越权 403）。
    SetRoots(Vec<String>),
    /// 选择集：整条 `{"type":"selection",…}` 消息（JSON 文本原样 Post）。
    Selection(String),
    MotionDuration(u32),
    Destroy {
        reply: mpsc::Sender<()>,
    },
}

/// 预览面句柄。持有线程句柄与共享状态；所有方法都在 GPUI 主线程调用。
pub struct WebViewHost {
    cmd: mpsc::Sender<Cmd>,
    stats: Arc<Mutex<Stats>>,
    resources: Arc<Mutex<Resources>>,
    host_hwnd: isize,
    rect: RectPx,
    scale: f32,
    want_visible: bool,
    thread: Option<JoinHandle<()>>,
    started_at: Instant,
    config: WebViewConfig,
    last_esc_seen: u64,
    /// 最近一次"读到的"活动计数：消息数 / 快捷键数。UI 线程拿差值判空闲。
    last_activity_seen: (u64, u64),
}

impl WebViewHost {
    /// 起一条 WebView 线程并返回句柄。创建是异步的：probe() 里的 ready 才是真值。
    pub fn spawn(host_hwnd: isize, rect: RectPx, scale: f32, config: WebViewConfig) -> Self {
        let stats = Arc::new(Mutex::new(Stats {
            alive: true,
            ..Stats::default()
        }));
        let (tx, rx) = mpsc::channel();
        let central = config.url == VIEWER_URL;
        let resources = Arc::new(Mutex::new(Resources {
            central,
            warm: central && config.viewer_path.is_none(),
            warm_editor: config.warm_editor,
            viewer_path: config.viewer_path.clone(),
            diff: config.diff.clone(),
            local_escape: central,
            ..Resources::default()
        }));
        let thread_stats = stats.clone();
        let thread_resources = resources.clone();
        let thread_config = config.clone();
        let thread = thread::Builder::new()
            .name("bosun-webview2".into())
            .spawn(move || {
                thread_main(
                    host_hwnd,
                    rect,
                    scale,
                    thread_config,
                    thread_stats,
                    thread_resources,
                    rx,
                )
            })
            .ok();
        Self {
            cmd: tx,
            stats,
            resources,
            host_hwnd,
            rect,
            scale,
            want_visible: !rect.is_empty(),
            thread,
            started_at: Instant::now(),
            config,
            last_esc_seen: 0,
            last_activity_seen: (0, 0),
        }
    }

    pub fn editor_dirty(&self) -> bool {
        self.resources.lock().is_ok_and(|state| state.editor_dirty)
    }

    pub fn bind_warm_viewer(&self, path: PathBuf, diff: Option<bosun_core::location::GitDiff>) {
        if let Ok(mut state) = self.resources.lock() {
            state.viewer_path = Some(path);
            state.diff = diff;
        }
        let _ = self.cmd.send(Cmd::Selection(json!({ "type": "viewerTarget" }).to_string()));
    }

    pub fn host_hwnd(&self) -> isize {
        self.host_hwnd
    }

    pub fn set_color_scheme(&self, dark: Option<bool>) {
        let _ = self.cmd.send(Cmd::ColorScheme(dark));
    }

    pub fn page_ready(&self) -> bool {
        self.stats.lock().is_ok_and(|stats| stats.page_ready)
    }

    pub fn preview_painted(&self) -> bool {
        self.stats.lock().is_ok_and(|stats| stats.preview_painted)
    }

    pub fn monaco_ready(&self) -> bool {
        self.stats.lock().is_ok_and(|stats| stats.monaco_ready)
    }

    pub fn viewer_content_ready(&self) -> bool {
        self.stats.lock().is_ok_and(|stats| stats.viewer_content_ready)
    }

    pub fn initial_text(&self) -> Option<Arc<str>> {
        self.resources.lock().ok()?.initial_text.clone()
    }

    pub fn initial_text_task(&self, path: PathBuf) -> impl FnOnce() + Send + 'static {
        let resources = self.resources.clone();
        let stats = self.stats.clone();
        move || {
            let Some(text) = viewer::initial_text(&path).filter(|text| !text.is_empty()) else { return };
            if let Ok(mut resources) = resources.lock() {
                if stats.lock().is_ok_and(|stats| !stats.viewer_content_ready) {
                    resources.initial_text = Some(Arc::from(text));
                }
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        self.stats.lock().map(|stats| stats.ready).unwrap_or(false)
    }

    /// 线程是否还在（创建失败也会置 false，避免 UI 一直等）。
    pub fn is_alive(&self) -> bool {
        self.stats.lock().map(|s| s.alive).unwrap_or(false)
    }

    /// 几何 + 可见性同步。每帧调用；只在真的变了才发命令（拖动分隔条时每帧都会来）。
    pub fn sync(&mut self, rect: RectPx, scale: f32, visible: bool) {
        if self.rect == rect
            && (self.scale - scale).abs() < f32::EPSILON
            && self.want_visible == visible
        {
            return;
        }
        self.rect = rect;
        self.scale = scale;
        self.want_visible = visible;
        let _ = self.cmd.send(Cmd::SetRect {
            rect,
            scale,
            visible,
        });
    }

    /// 上一帧之后页面有没有请求把焦点抢回列表（Esc）。取走即清零。
    pub fn take_escape(&mut self) -> bool {
        let count = self.stats.lock().map(|s| s.esc_count).unwrap_or(0);
        if count > self.last_esc_seen {
            self.last_esc_seen = count;
            true
        } else {
            false
        }
    }

    /// 页面/键盘有没有产生新活动（消息数或快捷键数涨了）。
    ///
    /// 空闲销毁的"活动"定义必须窄：**只看页面真的收发过东西**，不看 render 帧数，
    /// 否则面板一直重绘就永远不会空闲销毁。
    pub fn has_unhandled_activity(&self) -> bool {
        self.stats.lock().map(|stats| {
            self.last_activity_seen != (stats.msg_count, stats.accelerator_count)
        }).unwrap_or(false)
    }

    pub fn take_activity(&mut self) -> bool {
        let current = match self.stats.lock() {
            Ok(stats) => (stats.msg_count, stats.accelerator_count),
            Err(_) => return false,
        };
        let changed = current != self.last_activity_seen;
        self.last_activity_seen = current;
        changed
    }

    /// 路径白名单：只有这些根之内的磁盘路径允许读。
    ///
    /// 比较在本地做一次（相等就不发命令）：UI 每帧都会算白名单来源，
    /// 但绝大多数帧的根集合是不变的。
    pub fn set_allowed_roots(&self, roots: Vec<String>) {
        let changed = match self.resources.lock() {
            Ok(mut resources) => {
                if resources.roots == roots {
                    false
                } else {
                    resources.roots = roots.clone();
                    true
                }
            }
            Err(_) => false,
        };
        if changed {
            let _ = self.cmd.send(Cmd::SetRoots(roots));
        }
    }

    pub fn allowed_roots(&self) -> Vec<String> {
        self.resources
            .lock()
            .map(|resources| resources.roots.clone())
            .unwrap_or_default()
    }

    pub fn set_motion_duration(&self, milliseconds: u32) {
        if let Ok(mut resources) = self.resources.lock() {
            if resources.motion_duration != Some(milliseconds) {
                resources.motion_duration = Some(milliseconds);
                let _ = self.cmd.send(Cmd::MotionDuration(milliseconds));
            }
        }
    }

    /// 下发选择集。
    ///
    /// 消息里同时给 `items`（页面 `web/preview/app.js` 唯一认的字段）与 `paths/index/kind`
    /// （探针与宿主日志用）。前端**不能改**，所以协议以页面为准。
    pub fn set_selection(&self, items: &Value, paths: &[String], index: usize, kind: &str) {
        let message = json!({
            "type": "selection",
            "items": items,
            "paths": paths,
            "index": index,
            "kind": kind,
        })
        .to_string();
        if let Ok(mut resources) = self.resources.lock() {
            resources.selection_json = Some(message.clone());
        }
        if let Ok(mut stats) = self.stats.lock() {
            stats.selection_paths = paths.to_vec();
            stats.selection_index = index as i64;
            stats.selection_kind = kind.to_string();
        }
        let _ = self.cmd.send(Cmd::Selection(message));
    }

    /// 页面发回的 webCommand（copyPath / open / reveal）。UI 线程每帧取走执行。
    pub fn take_page_commands(&self) -> Vec<Value> {
        match self.resources.lock() {
            Ok(mut resources) => std::mem::take(&mut resources.commands),
            Err(_) => Vec::new(),
        }
    }

    /// 探针用：选择集的当前真值（重建后重放的就是它）。
    pub fn selection(&self) -> Value {
        let (paths, index, kind) = self
            .stats
            .lock()
            .map(|stats| {
                (
                    stats.selection_paths.clone(),
                    stats.selection_index,
                    stats.selection_kind.clone(),
                )
            })
            .unwrap_or_default();
        json!({"paths": paths, "index": index, "kind": kind, "count": paths.len()})
    }

    pub fn probe(&self) -> Value {
        let (tx, rx) = mpsc::channel();
        let mut value = if self.cmd.send(Cmd::Probe { reply: tx }).is_ok() {
            match rx.recv_timeout(Duration::from_millis(2500)) {
                Ok(value) => value,
                Err(_) => json!({"threadAlive": true, "busy": true}),
            }
        } else {
            json!({"threadAlive": false})
        };
        value["hostHwnd"] = json!(self.host_hwnd);
        value["uiRect"] = self.rect.to_json();
        value["uiScale"] = json!(self.scale);
        value["uiWantVisible"] = json!(self.want_visible);
        value["ageMs"] = json!(self.started_at.elapsed().as_millis() as u64);
        value["userDataDir"] = json!(self.config.user_data_dir.display().to_string());
        let (roots, denied) = match self.stats.lock() {
            Ok(stats) => (self.allowed_roots(), stats.denied),
            Err(_) => (Vec::new(), 0),
        };
        // 需求里的首字段：ready / url / requests / allowedRoots / deniedCount / selection。
        // url 用页面自己的 Source（导航失败时是空串），其余直接读共享状态。
        value["allowedRoots"] = json!(roots);
        value["deniedCount"] = json!(denied);
        value["selection"] = self.selection();
        value
    }

    pub fn capture(&self, path: &str) -> Result<Value, String> {
        let (tx, rx) = mpsc::channel();
        self.cmd
            .send(Cmd::Capture {
                path: path.to_string(),
                reply: tx,
            })
            .map_err(|_| "webview thread is gone".to_string())?;
        rx.recv_timeout(Duration::from_secs(8))
            .map_err(|_| "capture timed out".to_string())?
    }

    pub fn files_changed(&self, paths: &[String]) {
        let _ = self.cmd.send(Cmd::FilesChanged(paths.to_vec()));
    }

    pub fn navigate(&self, url: &str) {
        let _ = self.cmd.send(Cmd::Navigate(url.to_string()));
    }

    pub fn focus_webview(&self) {
        let _ = self.cmd.send(Cmd::Focus);
    }

    pub fn execute(&self, script: &str) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        self.cmd
            .send(Cmd::Execute {
                script: script.to_string(),
                reply: tx,
            })
            .map_err(|_| "webview thread is gone".to_string())?;
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "script timed out".to_string())?
    }

    /// 快速销毁（面板收起时用）：只保证 Destroy 命令送达，不等 Chromium 拆完。
    /// 面板是用户随时会再打开的，不能让收起动作卡住 UI。
    pub fn destroy(&mut self) {
        self.destroy_with(Duration::from_millis(300));
    }

    /// 显式销毁（webIdle destroy 用）：最多等 6s，让 Close/DestroyWindow 真的做完。
    /// 「销毁后进程/句柄有没有回落」这条验收靠它给出确定的时间点。
    pub fn destroy_blocking(&mut self) {
        self.destroy_with(Duration::from_secs(6));
    }

    fn destroy_with(&mut self, join_timeout: Duration) {
        let (tx, rx) = mpsc::channel();
        if self.cmd.send(Cmd::Destroy { reply: tx }).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(8));
        }
        if let Some(thread) = self.thread.take() {
            join_bounded(thread, join_timeout);
        }
        if let Ok(mut stats) = self.stats.lock() {
            stats.alive = false;
        }
    }

    /// 销毁之后读一次 teardown 阶段：定位线程卡住的位置（见 thread_main 末尾）。
    pub fn teardown_state(&self) -> Value {
        let stats = self.stats.lock().map(|s| s.clone()).unwrap_or_default();
        json!({"stage": stats.teardown_stage, "teardownMs": stats.teardown_ms})
    }

    /// 【测试钩子，不注入键鼠】模拟一次 Esc：只加共享状态里的 esc_count，
    /// 走的是 AcceleratorKeyPressed 处理器同一段逻辑（见 web_idle 的 esc 分支）。
    pub fn inject_escape_for_test(&self) {
        if let Ok(mut stats) = self.stats.lock() {
            stats.esc_count += 1;
        }
    }

    /// 【测试钩子，不注入键鼠】模拟一次"页面里按了主窗快捷键"：
    /// 走 AcceleratorKeyPressed 拦下之后同一条共享队列，UI 线程消费时才真正执行快捷键。
    pub fn inject_forward_for_test(&self, key: &str, control: bool, shift: bool, alt: bool) {
        if let Ok(mut resources) = self.resources.lock() {
            resources.forward_keys.push(ForwardKey {
                key: key.to_string(),
                control,
                shift,
                alt,
            });
        }
        if let Ok(mut stats) = self.stats.lock() {
            stats.forwarded_count += 1;
        }
    }

    /// 被页面拦下的主窗快捷键（UI 线程取走后重放）。
    pub fn take_forwarded_keys(&self) -> Vec<ForwardKey> {
        match self.resources.lock() {
            Ok(mut resources) => std::mem::take(&mut resources.forward_keys),
            Err(_) => Vec::new(),
        }
    }
}

/// 有上限的 join。
///
/// 为什么不用 JoinHandle::join：WebView2 的 Close() 在 Chromium 侧是异步拆除，
/// 某些时机（父窗口正在销毁 / 消息循环已退出）会让线程迟迟不返回。join 没有超时，
/// 一次异常就会把关窗卡成「无响应」—— M4 spike 第一次 quit 就踩到了。超时后 detach，
/// 线程随进程退出一起回收；这比把整个应用挂死便宜得多。
fn join_bounded(thread: JoinHandle<()>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !thread.is_finished() {
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
    let _ = thread.join();
}

impl Drop for WebViewHost {
    fn drop(&mut self) {
        // 进程退出路径：给线程一个体面的收尾机会。destroy() 已经在同步路径里 join 过，
        // 这里只处理「没显式销毁就被丢弃」的情况。
        if self.thread.is_some() {
            let (tx, rx) = mpsc::channel();
            if self.cmd.send(Cmd::Destroy { reply: tx }).is_ok() {
                let _ = rx.recv_timeout(Duration::from_secs(2));
            }
            if let Some(thread) = self.thread.take() {
                join_bounded(thread, Duration::from_millis(300));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// WebView 线程
// ---------------------------------------------------------------------------

struct Inner {
    controller: ICoreWebView2Controller,
    /// BoundsMode 与 RasterizationScale 在 Controller3 上（0.38 的绑定按接口分层）。
    controller3: Option<ICoreWebView2Controller3>,
    webview: ICoreWebView2,
    container: HWND,
    visible: bool,
}

fn thread_main(
    host_hwnd: isize,
    rect: RectPx,
    scale: f32,
    config: WebViewConfig,
    stats: Arc<Mutex<Stats>>,
    resources: Arc<Mutex<Resources>>,
    rx: mpsc::Receiver<Cmd>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let started = Instant::now();
    let built = build(host_hwnd, rect, scale, &config, &stats, &resources);
    let mut inner = match built {
        Ok(inner) => inner,
        Err(err) => {
            if let Ok(mut s) = stats.lock() {
                s.last_error = err;
                s.alive = false;
            }
            unsafe { CoUninitialize() };
            return;
        }
    };
    if let Ok(mut s) = stats.lock() {
        s.ready = true;
        s.create_ms = started.elapsed().as_millis() as u64;
    }
    inner.apply_rect(rect, scale, !rect.is_empty());
    run_loop(&mut inner, &stats, &resources, &rx);
    // Close() 是异步的（Chromium 在自己的线程上拆），但 DestroyWindow 会立刻把容器摘掉；
    // 进程句柄 / 子进程的回落由随后的 webProbe 读。
    let inner_container_hwnd = inner.container;
    let teardown_started = Instant::now();
    // 不调用 ICoreWebView2Controller::Close()：实测它会在这个线程上**同步阻塞**超过 6s
    // （Chromium 子进程 500ms 内就退干净了，但 Close 不返回；它内部要等自己的消息循环，
    // 而我们正准备退出消息循环）。直接销毁父窗口 + 释放 COM，效果一致且不卡。
    mark_stage(&stats, "closing");
    // 先释放 COM（controller 会连带销毁它自己建的那个子窗口），再销毁我们建的空容器。
    // 反过来做时 DestroyWindow 会同步等 WebView2 拆完，实测阻塞超过 6s。
    drop(inner);
    mark_stage(&stats, "comDropped");
    // 不再显式 DestroyWindow：这个容器窗口属于本线程，线程退出时系统会统一销毁它；
    // 而「显式销毁」在这里会同步等 WebView2 的异步拆除完成，实测阻塞超过 6s。
    // 代价是销毁瞬间容器窗口还挂着（已随 controller 释放而空），直到线程退出被回收。
    let _ = inner_container_hwnd;
    unsafe { CoUninitialize() };
    mark_stage(&stats, "coUninitialized");
    if let Ok(mut s) = stats.lock() {
        s.alive = false;
        s.ready = false;
        s.controller = false;
        s.teardown_ms = teardown_started.elapsed().as_millis() as u64;
    }
}

fn mark_stage(stats: &Arc<Mutex<Stats>>, stage: &str) {
    if let Ok(mut s) = stats.lock() {
        // 具体毫秒由 thread_main 末尾统一写；阶段名按顺序覆盖，最后停在卡住的那一步。
        s.teardown_stage = stage.to_string();
    }
}

fn run_loop(
    inner: &mut Inner,
    stats: &Arc<Mutex<Stats>>,
    resources: &Arc<Mutex<Resources>>,
    rx: &mpsc::Receiver<Cmd>,
) {
    loop {
        // 先把线程消息清空（WebView2 的回调靠 PostMessage 进来）。
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // 页面刚 ready / 刚导航完：把最近一次选择集重放给它。
        //
        // 为什么不在事件回调里直接 Post：回调里重入 WebView2 的 PostWebMessage 在
        // spike 阶段偶发卡住；放到消息泵的这一轮里做，时序稳定且只有一处写 host_post_count。
        let replay = resources
            .lock()
            .map(|mut resources| {
                if resources.replay_pending {
                    resources.replay_pending = false;
                    (resources.selection_json.clone(), resources.motion_duration)
                } else {
                    (None, None)
                }
            })
            .unwrap_or_default();
        if let Some(ms) = replay.1 {
            inner.post_json(&json!({ "type": "motion", "durationMs": ms }).to_string());
        }
        if let Some(message) = replay.0 {
            if inner.post_json(&message) {
                if let Ok(mut s) = stats.lock() {
                    s.host_post_count += 1;
                }
            }
        }
        let reply = resources.lock().ok().and_then(|mut state| state.editor_reply.take());
        if let Some(reply) = reply {
            inner.post_json(&reply);
        }
        let mut destroyed = false;
        loop {
            match rx.try_recv() {
                Ok(Cmd::SetRect {
                    rect,
                    scale,
                    visible,
                }) => inner.apply_rect(rect, scale, visible),
                Ok(Cmd::FilesChanged(paths)) => {
                    if let Ok(mut state) = resources.lock() {
                        state.thumbs.clear();
                        state.infos.clear();
                    }
                    inner.post_json(&json!({ "type": "filesChanged", "paths": paths }).to_string());
                }
                Ok(Cmd::ColorScheme(dark)) => apply_color_scheme(&inner.webview, dark),
                Ok(Cmd::Navigate(url)) => {
                    let wide = wide(&url);
                    unsafe {
                        if let Err(err) = inner.webview.Navigate(PCWSTR::from_raw(wide.as_ptr())) {
                            set_error(stats, format!("navigate: {}", err.message()));
                        }
                    }
                }
                Ok(Cmd::Probe { reply }) => {
                    let _ = reply.send(inner.probe(stats));
                }
                Ok(Cmd::Capture { path, reply }) => {
                    let _ = reply.send(capture(inner, &path));
                }
                Ok(Cmd::Focus) => {
                    unsafe {
                        let _ = inner
                            .controller
                            .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                    }
                    refresh_focus(inner, stats);
                }
                Ok(Cmd::Execute { script, reply }) => {
                    let _ = reply.send(execute(inner, &script));
                }
                Ok(Cmd::SetRoots(roots)) => {
                    if let Ok(mut resources) = resources.lock() {
                        resources.roots = roots;
                    }
                }
                Ok(Cmd::MotionDuration(ms)) => {
                    inner.post_json(&json!({ "type": "motion", "durationMs": ms }).to_string());
                }
                Ok(Cmd::Selection(message)) => {
                    if let Ok(mut resources) = resources.lock() {
                        resources.selection_json = Some(message.clone());
                    }
                    // 页面还没 ready 时 PostWebMessage 会被丢弃：那一刻的兜底是
                    // 'pageReady' 消息把 replay_pending 置位，下一轮重放。
                    if inner.post_json(&message) {
                        if let Ok(mut s) = stats.lock() {
                            s.host_post_count += 1;
                        }
                    }
                }
                Ok(Cmd::Destroy { reply }) => {
                    let _ = reply.send(());
                    destroyed = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    destroyed = true;
                    break;
                }
            }
        }
        if destroyed {
            break;
        }
        // 8ms 的等待上限：既让命令（SetRect/Probe）有及时响应，
        // 又不让空闲的预览面把 CPU 转起来（125 次/秒的 PeekMessage 是零成本量级）。
        unsafe {
            MsgWaitForMultipleObjectsEx(None, 8, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

impl Inner {
    /// 往页面发一条 JSON 消息。返回是否真的发出去了。
    fn post_json(&self, message: &str) -> bool {
        let wide_message = wide(message);
        unsafe {
            self.webview
                .PostWebMessageAsJson(PCWSTR::from_raw(wide_message.as_ptr()))
                .is_ok()
        }
    }

    fn apply_rect(&mut self, rect: RectPx, scale: f32, visible: bool) {
        self.visible = visible;
        unsafe {
            if visible && !rect.is_empty() {
                SetWindowPos(
                    self.container,
                    None,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
                .ok();
                let _ = self.controller.SetIsVisible(true);
                // BoundsMode 必须显式设成 RAW_PIXELS：默认是 USE_RASTERIZATION_SCALE，
                // 传物理像素会被再乘一次 DPI（旧 Qt 实现踩过，见 notes-preview）。
                if let Some(controller3) = self.controller3.as_ref() {
                    let _ = controller3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS);
                }
                let _ = self.controller.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: rect.width,
                    bottom: rect.height,
                });
                // 缩放与宿主一致：页面 CSS 像素 = DIP，控件内部再按 DPI 光栅化。
                let _ = self.controller.SetZoomFactor(1.0);
                if let Some(controller3) = self.controller3.as_ref() {
                    let _ = controller3.SetRasterizationScale(scale.max(0.5) as f64);
                }
            } else {
                let _ = self.controller.SetIsVisible(false);
                let _ = ShowWindow(self.container, SW_HIDE);
            }
        }
    }

    fn probe(&self, stats: &Arc<Mutex<Stats>>) -> Value {
        let mut bounds = RECT::default();
        let mut mode = COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS;
        let mut source = PWSTR::null();
        let mut raster = 0f64;
        if let Some(controller3) = self.controller3.as_ref() {
            unsafe {
                let _ = controller3.BoundsMode(&mut mode);
                let _ = controller3.RasterizationScale(&mut raster);
            }
        }
        unsafe {
            let _ = self.controller.Bounds(&mut bounds);
            let _ = self.webview.Source(&mut source);
        }
        let page_url = unsafe { take_pwstr(source) };
        let mut container_rect = RECT::default();
        let mut client = RECT::default();
        let mut host_client = RECT::default();
        let mut focus_class = String::new();
        let mut focus_is_webview = false;
        let mut child_class = String::new();
        let dpi_value: u32;
        unsafe {
            let _ = GetWindowRect(self.container, &mut container_rect);
            let _ = GetClientRect(self.container, &mut client);
            let _ = GetClientRect(self.container, &mut host_client);
            dpi_value = GetDpiForWindow(self.container);
            let focus = GetFocus();
            if !focus.is_invalid() {
                focus_is_webview = IsChild(self.container, focus).as_bool();
                focus_class = class_name(focus);
            }
            if let Ok(child) = FindWindowExW(Some(self.container), None, PCWSTR::null(), PCWSTR::null()) {
                if !child.is_invalid() {
                    child_class = class_name(child);
                }
            }
        }
        let handle_count = unsafe {
            let mut count = 0u32;
            let _ = GetProcessHandleCount(GetCurrentProcess(), &mut count);
            count
        };
        let snapshot = stats.lock().map(|s| s.clone()).unwrap_or_default();
        json!({
            "threadAlive": snapshot.alive,
            "ready": snapshot.ready,
            "controller": snapshot.controller,
            "createMs": snapshot.create_ms,
            "pageUrl": page_url,
            "navCompleted": snapshot.nav_completed,
            "navSuccess": snapshot.nav_success,
            "navError": snapshot.nav_error,
            "msgCount": snapshot.msg_count,
            "pageReady": snapshot.page_ready,
            "previewPainted": snapshot.preview_painted,
            "focusProbe": snapshot.focus_probe,
            "lastMsg": snapshot.last_msg,
            "hostPostCount": snapshot.host_post_count,
            "resourceHits": snapshot.resource_hits,
            "resource404": snapshot.resource_404,
            "deniedCount": snapshot.denied,
            "requests": snapshot.requests.iter().map(RequestRecord::to_json).collect::<Vec<_>>(),
            "selectionPaths": snapshot.selection_paths,
            "selectionIndex": snapshot.selection_index,
            "selectionKind": snapshot.selection_kind,
            "navStatus": snapshot.nav_status,
            "acceleratorCount": snapshot.accelerator_count,
            "escCount": snapshot.esc_count,
            "forwardedCount": snapshot.forwarded_count,
            "focusIsWebview": focus_is_webview,
            "focusClass": focus_class,
            "childClass": child_class,
            "visible": self.visible,
            "boundsMode": mode.0,
            "boundsModeName": if mode.0 == COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS.0 { "useRawPixels" } else { "useRasterizationScale" },
            "controllerBounds": rect_json(bounds),
            "containerRect": rect_json(container_rect),
            "containerClient": rect_json(client),
            "hostClient": rect_json(host_client),
            "dpi": dpi_value,
            "rasterizationScale": raster,
            "handleCount": handle_count,
            "lastError": snapshot.last_error,
        })
    }
}

fn build(
    host_hwnd: isize,
    rect: RectPx,
    scale: f32,
    config: &WebViewConfig,
    stats: &Arc<Mutex<Stats>>,
    resources: &Arc<Mutex<Resources>>,
) -> Result<Inner, String> {
    if host_hwnd == 0 {
        return Err("GPUI window has no HWND".to_string());
    }
    let container = create_container(host_hwnd, rect)?;
    let env = create_environment(config)?;
    let controller = create_controller(&env, container)?;
    let controller2 = controller.cast::<ICoreWebView2Controller2>().ok();
    let controller3 = controller.cast::<ICoreWebView2Controller3>().ok();
    unsafe {
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: rect.width.max(1),
            bottom: rect.height.max(1),
        });
        let _ = controller.SetZoomFactor(1.0);
        if let Some(controller3) = controller3.as_ref() {
            let _ = controller3.SetBoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS);
            let _ = controller3.SetRasterizationScale(scale.max(0.5) as f64);
        }
    }
    let webview =
        unsafe { controller.CoreWebView2() }.map_err(|e| format!("CoreWebView2: {}", e.message()))?;

    // 透明浏览器底色让 Bosun 窗口自己的 DWM 材质透过预览外壳。
    if let Some(controller2) = controller2.as_ref() {
        let background = COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 };
        unsafe {
            let _ = controller2.SetDefaultBackgroundColor(background);
        }
    }

    apply_color_scheme(&webview, config.dark_mode);
    register_handlers(&env, &webview, &controller, stats, resources)?;
    if let Ok(mut s) = stats.lock() {
        s.controller = true;
        s.alive = true;
    }

    let url = wide(&config.url);
    unsafe {
        webview
            .Navigate(PCWSTR::from_raw(url.as_ptr()))
            .map_err(|e| format!("Navigate: {}", e.message()))?;
    }
    Ok(Inner {
        controller,
        controller3,
        webview,
        container,
        visible: true,
    })
}

fn apply_color_scheme(webview: &ICoreWebView2, dark: Option<bool>) {
    let Ok(webview) = webview.cast::<ICoreWebView2_13>() else { return };
    let scheme = match dark {
        Some(true) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
        Some(false) => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT,
        None => COREWEBVIEW2_PREFERRED_COLOR_SCHEME_AUTO,
    };
    unsafe {
        if let Ok(profile) = webview.Profile() {
            let _ = profile.SetPreferredColorScheme(scheme);
        }
    }
}

fn create_container(host_hwnd: isize, rect: RectPx) -> Result<HWND, String> {
    unsafe {
        let hinstance = GetModuleHandleW(None)
            .map_err(|e| format!("GetModuleHandleW: {}", e.message()))?;
        let hinstance = HINSTANCE(hinstance.0);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance,
            lpszClassName: w!("BosunWebView2Host"),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            let err = GetLastError();
            if err != ERROR_CLASS_ALREADY_EXISTS {
                return Err(format!("RegisterClassW failed: {err:?}"));
            }
        }
        let parent = HWND(host_hwnd as *mut c_void);
        if !IsWindow(Some(parent)).as_bool() {
            return Err("parent HWND is not a window".to_string());
        }
        let hwnd = CreateWindowExW(
            Default::default(),
            w!("BosunWebView2Host"),
            w!("Bosun WebView2 Host"),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS
                | if rect.is_empty() { Default::default() } else { WS_VISIBLE },
            rect.x,
            rect.y,
            rect.width.max(1),
            rect.height.max(1),
            Some(parent),
            None,
            Some(hinstance),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {}", e.message()))?;
        Ok(hwnd)
    }
}

fn create_environment(config: &WebViewConfig) -> Result<ICoreWebView2Environment, String> {
    let user_data = wide(&config.user_data_dir.display().to_string());
    let (tx, rx) = mpsc::channel();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
        let result = match (hr, env) {
            (Ok(()), Some(env)) => Ok(env),
            (Err(err), _) => Err(format!("create environment: {}", err.message())),
            (Ok(()), None) => Err("create environment: null result".to_string()),
        };
        let _ = tx.send(result);
        Ok(())
    }));
    let options: ICoreWebView2EnvironmentOptions = CoreWebView2EnvironmentOptions::default().into();
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR::from_raw(user_data.as_ptr()),
            Some(&options),
            Some(&handler),
        )
        .map_err(|e| format!("CreateCoreWebView2EnvironmentWithOptions: {}", e.message()))?;
    }
    wait_pump(&rx, Duration::from_secs(15))?
}

fn create_controller(
    env: &ICoreWebView2Environment,
    container: HWND,
) -> Result<ICoreWebView2Controller, String> {
    let (tx, rx) = mpsc::channel();
    let handler =
        CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, controller| {
            let result = match (hr, controller) {
                (Ok(()), Some(controller)) => Ok(controller),
                (Err(err), _) => Err(format!("create controller: {}", err.message())),
                (Ok(()), None) => Err("create controller: null result".to_string()),
            };
            let _ = tx.send(result);
            Ok(())
        }));
    unsafe {
        env.CreateCoreWebView2Controller(container, &handler)
            .map_err(|e| format!("CreateCoreWebView2Controller: {}", e.message()))?;
    }
    wait_pump(&rx, Duration::from_secs(15))?
}

/// 事件注册。所有回调都跑在 WebView 线程，只碰 Stats，不碰 GPUI。
fn register_handlers(
    env: &ICoreWebView2Environment,
    webview: &ICoreWebView2,
    controller: &ICoreWebView2Controller,
    stats: &Arc<Mutex<Stats>>,
    resources: &Arc<Mutex<Resources>>,
) -> Result<(), String> {
    let central = resources.lock().is_ok_and(|state| state.central);
    unsafe {
        let filter = w!("https://bosun.local/*");
        let context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
        let result = if central {
            if let Ok(worker_aware) = webview.cast::<ICoreWebView2_22>() {
                worker_aware.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    filter, context, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )
            } else {
                webview.AddWebResourceRequestedFilter(filter, context)
            }
        } else {
            webview.AddWebResourceRequestedFilter(filter, context)
        };
        result.map_err(|e| format!("AddWebResourceRequestedFilter: {}", e.message()))?;
        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetIsZoomControlEnabled(false);
            if central {
                if let Ok(settings) = settings.cast::<ICoreWebView2Settings3>() {
                    let _ = settings.SetAreBrowserAcceleratorKeysEnabled(false);
                }
            }
        }
        if central {
            let navigation = NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut raw = PWSTR::null();
                    let _ = args.Uri(&mut raw);
                    if take_pwstr(raw) != VIEWER_URL {
                        let _ = args.SetCancel(true);
                    }
                }
                Ok(())
            }));
            let mut token = 0;
            webview.add_NavigationStarting(&navigation, &mut token)
                .map_err(|e| format!("add_NavigationStarting: {}", e.message()))?;
        }
    }

    // 虚拟主机：显式路由表 + 磁盘路径白名单。没有命中就是 404，不做目录穿越兜底
    // （ADR 0013 的安全边界：路径必须由宿主枚举，不能把 URL 直接映射到磁盘）。
    let env_for_res = Some(env.clone());
    let stats_for_res = stats.clone();
    let resources_for_res = resources.clone();
    let res_handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else { return Ok(()) };
        let request = match unsafe { args.Request() } {
            Ok(request) => request,
            Err(_) => return Ok(()),
        };
        let mut uri = PWSTR::null();
        let _ = unsafe { request.Uri(&mut uri) };
        let uri = unsafe { take_pwstr(uri) };
        let mut method = PWSTR::null();
        let _ = unsafe { request.Method(&mut method) };
        let method = unsafe { take_pwstr(method) };
        // Range 头在这里取：/file 的 206 完全由它决定，探针里也要能证明"是 Range 触发的"。
        let mut range = PWSTR::null();
        let range = match unsafe { request.Headers() } {
            Ok(headers) => {
                if unsafe { headers.GetHeader(w!("Range"), &mut range) }.is_ok() {
                    unsafe { take_pwstr(range) }
                } else {
                    String::new()
                }
            }
            Err(_) => String::new(),
        };
        let mut reply = serve(&resources_for_res, &uri, &method, &range, &stats_for_res);
        let body_len = reply.file.as_ref().map_or(reply.body.len() as u64, |(_, _, length)| *length);
        let (status, path) = (reply.status, reply.path.clone());
        let stream = match reply.file.take() {
            Some((file, start, length)) => crate::file_response::file_response(file, start, length),
            None => unsafe { SHCreateMemStream(Some(&reply.body)) }.ok_or(E_FAIL)?,
        };
        let headers = wide(&reply.headers());
        let reason = wide(&reply.reason);
        let Some(env) = env_for_res.as_ref() else {
            return Ok(());
        };
        let response = unsafe {
            env.CreateWebResourceResponse(
                &stream,
                status,
                PCWSTR::from_raw(reason.as_ptr()),
                PCWSTR::from_raw(headers.as_ptr()),
            )
        }?;
        let _ = unsafe { args.SetResponse(&response) };
        if let Ok(mut s) = stats_for_res.lock() {
            s.resource_hits += 1;
            match status {
                404 => s.resource_404 += 1,
                403 => s.denied += 1,
                _ => {}
            }
            while s.requests.len() >= REQUEST_LOG_LIMIT {
                s.requests.remove(0);
            }
            s.requests.push(RequestRecord {
                path,
                status,
                bytes: body_len,
                range: reply.range.clone(),
            });
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        webview
            .add_WebResourceRequested(&res_handler, &mut token)
            .map_err(|e| format!("add_WebResourceRequested: {}", e.message()))?;
    }

    let stats_for_nav = stats.clone();
    let resources_for_nav = resources.clone();
    // 宿主 → 页面 的最小握手：导航成功后发一条 hostReady，页面脚本收到后会回一条
    // hostMessageReceived。双向都通，才说明 PostWebMessage 这条通道不是单向的。
    let webview_for_post = webview.clone();
    let nav_handler = NavigationCompletedEventHandler::create(Box::new(move |_sender, args| {
        let mut success = false;
        let mut error = String::new();
        if let Some(args) = args {
            let mut ok = BOOL::default();
            unsafe {
                let _ = args.IsSuccess(&mut ok);
            }
            success = ok.as_bool();
            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
            unsafe {
                let _ = args.WebErrorStatus(&mut status);
            }
            if !success {
                error = format!("{status:?}");
            }
            if let Ok(mut s) = stats_for_nav.lock() {
                s.nav_status = status.0;
            }
        }
        if success {
            let message = wide(r#"{"type":"hostReady","from":"gpui"}"#);
            let posted = unsafe {
                webview_for_post.PostWebMessageAsJson(PCWSTR::from_raw(message.as_ptr()))
            }
            .is_ok();
            if let Ok(mut s) = stats_for_nav.lock() {
                if posted {
                    s.host_post_count += 1;
                }
            }
            // 导航成功等于"页面换了一份 DOM"：选择集必须重放（重建/重载都走这里）。
            if let Ok(mut resources) = resources_for_nav.lock() {
                resources.replay_pending = true;
            }
        }
        if let Ok(mut s) = stats_for_nav.lock() {
            s.nav_completed = true;
            s.nav_success = success;
            s.nav_error = error;
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        webview
            .add_NavigationCompleted(&nav_handler, &mut token)
            .map_err(|e| format!("add_NavigationCompleted: {}", e.message()))?;
    }

    let stats_for_msg = stats.clone();
    let resources_for_msg = resources.clone();
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
        if let Some(args) = args {
            let mut raw = PWSTR::null();
            unsafe {
                let _ = args.WebMessageAsJson(&mut raw);
            }
            let text = unsafe { take_pwstr(raw) };
            let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let kind = value["type"].as_str().unwrap_or("");
            let mut raw_source = PWSTR::null();
            unsafe { let _ = args.Source(&mut raw_source); }
            let source = unsafe { take_pwstr(raw_source) };
            let central = resources_for_msg.lock().is_ok_and(|state| state.central);
            if (central && source != VIEWER_URL)
                || (!central && matches!(kind, "saveText" | "editorDirty"))
            {
                return Ok(());
            }
            if let Ok(mut s) = stats_for_msg.lock() {
                s.msg_count += 1;
                if !central {
                    s.last_msg = text;
                }
            }
            match kind {
                "monacoReady" if central => {
                    if let Ok(mut stats) = stats_for_msg.lock() {
                        stats.monaco_ready = true;
                    }
                }
                "viewerContentReady" if central => {
                    if let Ok(mut stats) = stats_for_msg.lock() {
                        stats.viewer_content_ready = true;
                    }
                    if let Ok(mut state) = resources_for_msg.lock() {
                        state.initial_text = None;
                    }
                }
                "editorDirty" => {
                    if let Ok(mut state) = resources_for_msg.lock() {
                        state.editor_dirty = value["dirty"].as_bool().unwrap_or(false);
                    }
                }
                "saveText" => {
                    let Some(text) = value["text"].as_str() else { return Ok(()); };
                    let Some((path, mut document)) = resources_for_msg.lock().ok().and_then(|mut state| {
                        let path = state.viewer_path.clone()?;
                        state.document.take().map(|document| (path, document))
                    }) else { return Ok(()); };
                    let result = document.save(&path, text);
                    if let Ok(mut state) = resources_for_msg.lock() {
                        state.document = Some(document);
                        state.editor_reply = Some(json!({
                            "type": "saved",
                            "version": value["version"],
                            "ok": result.is_ok(),
                            "error": result.err(),
                        }).to_string());
                    }
                }
                // 页面 boot() 结束：可以收选择集了。
                "pageReady" => {
                    if let Ok(mut s) = stats_for_msg.lock() {
                        s.page_ready = true;
                    }
                    if let Ok(mut resources) = resources_for_msg.lock() {
                        resources.replay_pending = true;
                    }
                }
                // 页面 → 宿主的命令（copyPath / open / reveal）。剪贴板与 Shell 调用只能在
                // UI 线程做（要和用户的其它线程共用 STA 语义），这里只排队。
                "previewPainted" if !central => {
                    if let Ok(mut stats) = stats_for_msg.lock() {
                        stats.preview_painted = true;
                    }
                }
                "previewFocus" if !central => {
                    if let Ok(mut state) = resources_for_msg.lock() {
                        state.preview_focused_by_pointer = value["value"].as_bool().unwrap_or(false);
                    }
                }
                "previewEsc" => {
                    if let Ok(mut resources) = resources_for_msg.lock() {
                        resources.local_escape = value["local"].as_bool().unwrap_or(false);
                    }
                }
                "viewerFocus" if central => {
                    if let Ok(mut state) = resources_for_msg.lock() {
                        state.record_command(json!({ "command": "viewerFocus" }));
                    }
                }
                "webCommand" => {
                    let command = value
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let paths = value
                        .get("paths")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.as_str().map(|text| text.to_string()))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if !command.is_empty() {
                        if let Ok(mut resources) = resources_for_msg.lock() {
                            resources.record_command(json!({
                                "command": command,
                                "paths": paths,
                                "from": "page",
                            }));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        webview
            .add_WebMessageReceived(&msg_handler, &mut token)
            .map_err(|e| format!("add_WebMessageReceived: {}", e.message()))?;
    }

    let stats_for_key = stats.clone();
    let resources_for_key = resources.clone();
    let key_handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
        if let Some(args) = args {
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
            let mut key = 0u32;
            unsafe {
                let _ = args.KeyEventKind(&mut kind);
                let _ = args.VirtualKey(&mut key);
            }
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                let local_escape = key == 0x1B
                    && resources_for_key.lock().map(|resources| resources.local_escape).unwrap_or(false);
                if let Ok(mut s) = stats_for_key.lock() {
                    s.accelerator_count += 1;
                    // VK_ESCAPE：把「回列表」的请求记在共享状态里，由 GPUI 下一帧取走。
                    if key == 0x1B && !local_escape {
                        s.esc_count += 1;
                    }
                }
                // 主窗快捷键（Ctrl+F 等）在页面有焦点时也必须生效：拦下来交给 UI 线程重放，
                // 并告诉页面"这个键已处理"，否则 Ctrl+F 会同时触发 Chromium 的页内查找。
                let (central, incidental_preview_focus) = resources_for_key.lock().map(|state| {
                    (state.central, !state.central && !state.preview_focused_by_pointer)
                }).unwrap_or_default();
                if let Some(forward) = accelerator_forward(key, incidental_preview_focus).filter(|forward| {
                    !central || matches!(forward.key.as_str(), "w" | "t" | "tab" | ",")
                        || (forward.shift && forward.key == "p")
                }) {
                    if let Ok(mut resources) = resources_for_key.lock() {
                        while resources.forward_keys.len() >= 8 {
                            resources.forward_keys.remove(0);
                        }
                        resources.forward_keys.push(forward);
                    }
                    let _ = unsafe { args.SetHandled(true) };
                    if let Ok(mut s) = stats_for_key.lock() {
                        s.forwarded_count += 1;
                    }
                }
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        controller
            .add_AcceleratorKeyPressed(&key_handler, &mut token)
            .map_err(|e| format!("add_AcceleratorKeyPressed: {}", e.message()))?;
    }

    let boot = wide(BOOT_SCRIPT);
    let boot_handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        |_hr: windows_legacy::core::Result<()>, _id: String| Ok(()),
    ));
    unsafe {
        webview
            .AddScriptToExecuteOnDocumentCreated(PCWSTR::from_raw(boot.as_ptr()), &boot_handler)
            .map_err(|e| format!("AddScriptToExecuteOnDocumentCreated: {}", e.message()))?;
    }
    Ok(())
}

/// 一条虚拟主机请求的响应。`headers()` 只拼一次，正文单独持有。
struct Reply {
    body: Vec<u8>,
    file: Option<(std::fs::File, u64, u64)>,
    mime: String,
    status: i32,
    reason: String,
    extra_headers: String,
    /// 留痕用的路径（解码后的磁盘路径 / 目标 path）。
    path: String,
    /// 原始 Range 头（空串 = 没带）。
    range: String,
}

impl Reply {
    fn text(status: i32, reason: &str, path: String, mime: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            body: body.into(),
            file: None,
            mime: mime.to_string(),
            status,
            reason: reason.to_string(),
            extra_headers: String::new(),
            path,
            range: String::new(),
        }
    }

    fn not_found(path: String) -> Self {
        Self::text(404, "Not Found", path, "text/plain; charset=utf-8", "not found")
    }

    fn forbidden(path: String) -> Self {
        Self::text(
            403,
            "Forbidden",
            path,
            "text/plain; charset=utf-8",
            "path is outside the allowed roots",
        )
    }

    fn headers(&self) -> String {
        format!(
            "Content-Type: {}\r\nCache-Control: no-store\r\nAccept-Ranges: bytes\r\n{}",
            self.mime, self.extra_headers
        )
    }
}

/// 虚拟主机的路由表。
///
/// 四条路径三类：嵌入前端、磁盘文件（带 Range）、PDF 封面/页数。
/// **磁盘路径一律先过白名单**，越权 403 并计入 deniedCount——这是 ADR 0013 的安全边界。
fn serve(
    resources: &Arc<Mutex<Resources>>,
    uri: &str,
    method: &str,
    range: &str,
    _stats: &Arc<Mutex<Stats>>,
) -> Reply {
    let target = route::parse_target(uri);
    let path = target.path.clone();

    if path == "/app/viewer.html" {
        let shell = include_str!("../../../web/preview/viewer.html");
        let attributes = resources.lock().ok().map_or("", |state| {
            if state.warm {
                if state.warm_editor { " data-warm-monaco data-await-source" } else { " data-await-source" }
            } else if state.diff.is_some() || state.viewer_path.as_deref().is_some_and(viewer::warms_editor) {
                " data-warm-monaco"
            } else {
                ""
            }
        });
        let body = shell.replacen("<body>", &format!("<body{attributes}>"), 1);
        return Reply::text(200, "OK", path, "text/html; charset=utf-8", body);
    }

    // Embedded assets only. The virtual host does not fall back to disk.
    let embedded: Option<(&[u8], &str)> = match path.as_str() {
        "/app/index.html" | "/app/" | "/" | "/index.html" => {
            Some((INDEX_HTML.as_bytes(), "text/html; charset=utf-8"))
        }
        "/app/app.js" => Some((APP_JS.as_bytes(), "text/javascript; charset=utf-8")),
        "/app/style.css" => Some((STYLE_CSS.as_bytes(), "text/css; charset=utf-8")),
        "/app/mock.js" => Some((MOCK_JS.as_bytes(), "text/javascript; charset=utf-8")),
        "/app/media.js" => Some((include_bytes!("../../../web/preview/media.js"), "text/javascript; charset=utf-8")),
        "/app/mpegts/mpegts.js" => Some((include_bytes!("../../../web/preview/mpegts/mpegts.js"), "text/javascript; charset=utf-8")),
        "/app/viewer.js" => Some((include_bytes!("../../../web/preview/viewer.js"), "text/javascript; charset=utf-8")),
        "/app/viewer.css" => Some((include_bytes!("../../../web/preview/viewer.css"), "text/css; charset=utf-8")),
        _ => path.strip_prefix("/app/monaco/").and_then(viewer::monaco_asset),
    };
    if let Some((body, mime)) = embedded {
        let mut reply = Reply::text(200, "OK", path, mime, body.to_vec());
        reply.extra_headers = format!("Content-Length: {}\r\n", body.len());
        return reply;
    }

    let (roots, viewer_path, diff) = resources.lock()
        .map(|state| (state.roots.clone(), state.viewer_path.clone(), state.diff.clone()))
        .unwrap_or_default();
    if path == "/app/viewer-data" && method.eq_ignore_ascii_case("GET") {
        if let Some(diff) = diff.as_ref() {
            return Reply::text(200, "OK", path, "application/json; charset=utf-8", viewer::diff_data(diff).to_string());
        }
        let Some(viewer_path) = viewer_path.as_deref() else { return Reply::forbidden(path); };
        let (data, document) = viewer::load(viewer_path, target.get("encoding"));
        if let Ok(mut state) = resources.lock() {
            state.document = document;
        }
        return Reply::text(200, "OK", path, "application/json; charset=utf-8", data.to_string());
    }
    if path == "/app/viewer-member" && diff.is_none() && method.eq_ignore_ascii_case("GET") {
        let Some(viewer_path) = viewer_path.as_deref() else { return Reply::forbidden(path); };
        let Some(name) = target.get("name") else { return Reply::not_found(path); };
        return match viewer::container_member(viewer_path, name) {
            Ok(body) => Reply::text(200, "OK", path, "application/octet-stream", body),
            Err(error) => Reply::text(404, "Not Found", path, "text/plain; charset=utf-8", error),
        };
    }
    let allowed = |path: &str| diff.is_none() && match viewer_path.as_deref() {
        Some(viewer_path) => viewer_path.as_os_str() == path,
        None => route::path_allowed(path, &roots),
    };

    // 2) /file/<percent-encoded 绝对路径>：文件字节 + Range。
    if let Some(rest) = path.strip_prefix("/file/") {
        let Some(file_path) = route::percent_decode(rest) else {
            return Reply::not_found(path);
        };
        if !allowed(&file_path) {
            let mut reply = Reply::forbidden(file_path);
            reply.range = range.to_string();
            return reply;
        }
        if viewer_path.is_some()
            && !matches!(route::kind_for(&file_path), "image" | "video" | "audio")
            && !file_path.to_ascii_lowercase().ends_with(".ts") {
            return Reply::forbidden(file_path);
        }
        let mut reply = serve_file(&file_path, method, range);
        if viewer_path.is_some() {
            reply.extra_headers.push_str("Content-Security-Policy: default-src 'none'; sandbox\r\nX-Content-Type-Options: nosniff\r\n");
        }
        reply.range = range.to_string();
        return reply;
    }

    // 3) /pdfthumb/<percent-encoded 绝对路径>?page=0&w=360
    if let Some(rest) = path.strip_prefix("/pdfthumb/") {
        let Some(file_path) = route::percent_decode(rest) else {
            return Reply::not_found(path);
        };
        if !allowed(&file_path) {
            return Reply::forbidden(file_path);
        }
        let page = target.number("page").unwrap_or(0) as u32;
        let width = target.number("w").unwrap_or(360).clamp(64, 2048) as u32;
        let key = format!("{}|{page}|{width}", file_path.to_ascii_lowercase());
        let cached = resources
            .lock()
            .ok()
            .and_then(|resources| resources.thumbs.get(&key).cloned());
        let thumb = match cached {
            Some(thumb) => thumb,
            None => match pdf::render_thumb(&file_path, page, width) {
                Ok(thumb) => {
                    if let Ok(mut resources) = resources.lock() {
                        resources.cache_info(file_path.to_ascii_lowercase(), thumb.info.clone());
                        resources.cache_thumb(key, thumb.clone());
                    }
                    thumb
                }
                Err(err) => {
                    // 页面侧对封面失败有兜底（占位卡片 + "封面不可用"提示），
                    // 这里只把原因留在响应体里，方便 webProbe 里追。
                    return Reply::text(
                        404,
                        "Not Found",
                        file_path,
                        "text/plain; charset=utf-8",
                        format!("pdf thumb unavailable: {err}"),
                    );
                }
            },
        };
        let mut reply = Reply::text(200, "OK", file_path, "image/png", thumb.png.clone());
        reply.extra_headers = format!(
            "Content-Length: {}\r\nX-Bosun-Pdf-Pages: {}\r\n",
            thumb.png.len(), thumb.info.pages,
        );
        return reply;
    }

    // 4) /pdfinfo/<percent-encoded 绝对路径>：页数与首页尺寸。
    if let Some(rest) = path.strip_prefix("/pdfinfo/") {
        let Some(file_path) = route::percent_decode(rest) else {
            return Reply::not_found(path);
        };
        if !allowed(&file_path) {
            return Reply::forbidden(file_path);
        }
        let key = file_path.to_ascii_lowercase();
        let cached = resources
            .lock()
            .ok()
            .and_then(|resources| resources.infos.get(&key).cloned());
        let info = match cached {
            Some(info) => info,
            None => match pdf::info(&file_path) {
                Ok(info) => {
                    if let Ok(mut resources) = resources.lock() {
                        resources.cache_info(key, info.clone());
                    }
                    info
                }
                Err(err) => {
                    return Reply::text(
                        404,
                        "Not Found",
                        file_path,
                        "application/json; charset=utf-8",
                        json!({"ok": false, "error": err}).to_string(),
                    );
                }
            },
        };
        let body = json!({
            "ok": true,
            "pages": info.pages,
            "pageWidth": info.page_width,
            "pageHeight": info.page_height,
        })
        .to_string();
        let mut reply = Reply::text(200, "OK", file_path, "application/json; charset=utf-8", body);
        reply.extra_headers = format!("Content-Length: {}\r\n", reply.body.len());
        return reply;
    }

    Reply::not_found(path)
}

/// /file/ 的真实读取：整份 200 或按 Range 206，越界 416。
fn serve_file(path: &str, method: &str, range: &str) -> Reply {
    let Ok(file) = std::fs::File::open(path) else { return Reply::not_found(path.to_owned()); };
    let Ok(meta) = file.metadata() else { return Reply::not_found(path.to_owned()); };
    if !meta.is_file() {
        return Reply::not_found(path.to_owned());
    }
    let size = meta.len();
    let mime = route::mime_for(path);
    // HEAD：只回应头部（Chromium 对媒体元素会先发 HEAD 探长度）。
    if method.eq_ignore_ascii_case("HEAD") {
        let mut reply = Reply::text(200, "OK", path.to_string(), mime, Vec::new());
        reply.extra_headers = format!("Content-Length: {size}\r\n");
        return reply;
    }
    let outcome = route::parse_range(
        if range.trim().is_empty() {
            None
        } else {
            Some(range)
        },
        size,
    );
    match outcome {
        route::RangeOutcome::Unsatisfiable => {
            let mut reply = Reply::text(
                416,
                "Range Not Satisfiable",
                path.to_string(),
                "text/plain; charset=utf-8",
                "range not satisfiable",
            );
            reply.extra_headers = format!("Content-Range: bytes */{size}\r\n");
            reply
        }
        route::RangeOutcome::Partial { start, end } => {
            let length = end - start + 1;
            let mut reply = Reply::text(206, "Partial Content", path.to_owned(), mime, Vec::new());
            reply.extra_headers = format!(
                "Content-Range: {}\r\nContent-Length: {length}\r\n",
                route::content_range(start, end, size),
            );
            reply.file = Some((file, start, length));
            reply
        }
        route::RangeOutcome::Full => {
            let mut reply = Reply::text(200, "OK", path.to_owned(), mime, Vec::new());
            reply.extra_headers = format!("Content-Length: {size}\r\n");
            reply.file = Some((file, 0, size));
            reply
        }
    }
}

// ---------------------------------------------------------------------------
// 线程内的小工具
// ---------------------------------------------------------------------------

/// 主窗快捷键的 VK 白名单 → GPUI 键名。
///
/// 只承认主窗口**真的绑定过**的组合（root.rs 的 handle_shortcut_keys）：其余组合仍然
/// 归页面（例如 Ctrl+C 在页面里选中文本时应该由 Chromium 处理）。
fn accelerator_forward(vk: u32, incidental_preview_focus: bool) -> Option<ForwardKey> {
    let control = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
    let alt = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0;
    if !control {
        return None;
    }
    let key = vk_key_name(vk)?;
    let file_key = incidental_preview_focus && !alt
        && (matches!(key, "a" | "c" | "v" | "x") && (!shift || key == "c"));
    if !file_key && !is_main_window_shortcut(key) {
        return None;
    }
    Some(ForwardKey {
        key: key.to_string(),
        control,
        shift,
        alt,
    })
}

fn vk_key_name(vk: u32) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
        "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    match vk {
        0x41..=0x5A => Some(LETTERS[(vk - 0x41) as usize]),
        0x30..=0x39 => Some(DIGITS[(vk - 0x30) as usize]),
        0x09 => Some("tab"),
        0xBC => Some(","),
        0xBB => Some("="),
        0xBD => Some("-"),
        0x6B => Some("add"),
        0x6D => Some("subtract"),
        0x60 => Some("numpad0"),
        _ => None,
    }
}

fn is_main_window_shortcut(key: &str) -> bool {
    matches!(
        key,
        "b" | "e" | "j" | "l" | "p" | "t" | "w" | "f" | "n" | "=" | "-" | "0" | "tab" | "," | "add"
            | "subtract" | "numpad0"
    )
}

fn capture(inner: &Inner, path: &str) -> Result<Value, String> {
    let started = Instant::now();
    let stream = unsafe { SHCreateMemStream(None) }.ok_or("SHCreateMemStream failed".to_string())?;
    let (tx, rx) = mpsc::channel();
    let handler =
        CapturePreviewCompletedHandler::create(Box::new(move |hr: windows_legacy::core::Result<()>| {
            let _ = tx.send(hr.map_err(|e| e.message()));
            Ok(())
        }));
    unsafe {
        inner
            .webview
            .CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
            .map_err(|e| format!("CapturePreview: {}", e.message()))?;
    }
    wait_pump(&rx, Duration::from_secs(8))??;
    let bytes = unsafe { stream_bytes(&stream) }?;
    if let Some(parent) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, &bytes).map_err(|e| format!("write {path}: {e}"))?;
    Ok(json!({
        "path": path,
        "bytes": bytes.len(),
        "elapsedMs": started.elapsed().as_millis() as u64,
        "source": "webview2.capturePreview",
    }))
}

fn execute(inner: &Inner, script: &str) -> Result<String, String> {
    let script = wide(script);
    let (tx, rx) = mpsc::channel();
    let handler =
        ExecuteScriptCompletedHandler::create(Box::new(move |hr, result| {
            let payload = match hr {
                Ok(()) => Ok(result),
                Err(err) => Err(err.message()),
            };
            let _ = tx.send(payload);
            Ok(())
        }));
    unsafe {
        inner
            .webview
            .ExecuteScript(PCWSTR::from_raw(script.as_ptr()), &handler)
            .map_err(|e| format!("ExecuteScript: {}", e.message()))?;
    }
    wait_pump(&rx, Duration::from_secs(5))?
}

fn wait_pump<T>(rx: &mpsc::Receiver<T>, timeout: Duration) -> Result<T, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(value) = rx.try_recv() {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err("webview2 callback timed out".to_string());
        }
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
}

unsafe fn stream_bytes(stream: &IStream) -> Result<Vec<u8>, String> {
    unsafe {
        stream
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|e| format!("stream seek: {}", e.message()))?;
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0u32;
            stream
                .Read(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, Some(&mut read))
                .ok()
                .map_err(|e| format!("stream read: {}", e.message()))?;
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
        Ok(out)
    }
}

fn refresh_focus(inner: &Inner, stats: &Arc<Mutex<Stats>>) {
    unsafe {
        let focus = GetFocus();
        if !focus.is_invalid() {
            if let Ok(mut s) = stats.lock() {
                s.focus_is_webview = IsChild(inner.container, focus).as_bool();
                s.focus_class = class_name(focus);
            }
        }
    }
}

unsafe fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

unsafe fn take_pwstr(value: PWSTR) -> String {
    if value.is_null() {
        return String::new();
    }
    let text = unsafe { value.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(value.0 as *const c_void)) };
    text
}

fn rect_json(rect: RECT) -> Value {
    json!({
        "left": rect.left,
        "top": rect.top,
        "right": rect.right,
        "bottom": rect.bottom,
        "width": rect.right - rect.left,
        "height": rect.bottom - rect.top,
    })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_error(stats: &Arc<Mutex<Stats>>, message: String) {
    if let Ok(mut s) = stats.lock() {
        s.last_error = message;
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
