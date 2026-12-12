//! WebView2 宿主（M4 spike 的验证实现）。
//!
//! 目标不是完整预览，而是把「WebView2 能不能稳定叠在 GPUI 的 D3D11/DComp 表面上」
//! 这件事钉死。所以这里刻意选**最朴素**的承载方式：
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

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::core::{w, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_CLASS_ALREADY_EXISTS, E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IStream, COINIT_APARTMENTTHREADED, STREAM_SEEK_SET,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{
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
    ExecuteScriptCompletedHandler, NavigationCompletedEventHandler, WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler,
};

use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::core::BOOL;

/// 虚拟主机名（ADR 0013 §2：https 虚拟主机 + WebResourceRequested 拦截）。
pub const VIRTUAL_HOST: &str = "https://bosun.local";
/// 首次加载的地址：与旧线 bosun.local/app/index.html 同一路径形状。
pub const DEFAULT_URL: &str = "https://bosun.local/app/index.html";

/// 前端页面字节直接来自仓库的 web/preview/（include_str! 相对本文件，路径回到仓库根）。
/// 这样「前端原样保留」不是口号：spike 与完整实现读的是同一份文件。
const INDEX_HTML: &str = include_str!("../../../web/preview/index.html");
const APP_JS: &str = include_str!("../../../web/preview/app.js");
const STYLE_CSS: &str = include_str!("../../../web/preview/style.css");
const MOCK_JS: &str = include_str!("../../../web/preview/mock.js");

/// 页面加载后做的两件事：
/// 1. 最小握手：把 pageReady 发回宿主（msgCount 证明 PostWebMessage 双向通道活着）；
/// 2. 焦点探针：页面上没有可编辑元素就造一个，供 controller.MoveFocus 之后
///    用 document.activeElement 验证「焦点确实进了页面」。
/// 注意：这里不注入任何系统键鼠（全局规则禁止），只做页面内的焦点/文本状态验证。
const BOOT_SCRIPT: &str = r#"(function () {
  function send(kind, extra) {
    try {
      var msg = { type: kind, href: location.href, title: document.title, t: Date.now() };
      if (extra) { for (var k in extra) { msg[k] = extra[k]; } }
      if (window.chrome && window.chrome.webview) { window.chrome.webview.postMessage(msg); }
    } catch (e) { /* 宿主通道不可用时静默 */ }
  }
  send('scriptStart');
  window.addEventListener('DOMContentLoaded', function () {
    send('domReady');
    var el = document.querySelector('input,textarea,[contenteditable]');
    if (!el) {
      el = document.createElement('input');
      el.id = '__bosunProbeInput';
      el.setAttribute('data-bosun-probe', '1');
      el.style.cssText = 'position:fixed;left:8px;top:8px;z-index:2147483647;width:160px;' +
        'height:22px;font:12px sans-serif;background:#202020;color:#eee;border:1px solid #555;';
      document.body.appendChild(el);
    }
    el.focus();
    send('focusProbe', { active: (document.activeElement && (document.activeElement.id || document.activeElement.tagName)) || '' });
  });
  window.addEventListener('load', function () { send('pageReady'); });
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
}

impl Default for WebViewConfig {
    fn default() -> Self {
        Self {
            user_data_dir: std::env::temp_dir().join("bosun-webview2"),
            url: DEFAULT_URL.to_string(),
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
    pub focus_probe: String,
    pub last_msg: String,
    pub host_post_count: u64,
    pub resource_hits: u64,
    pub resource_404: u64,
    /// 最近 12 条虚拟主机请求（status + path）。排查「哪个资源没命中」只看这一行。
    pub resource_log: Vec<String>,
    pub nav_status: i32,
    pub accelerator_count: u64,
    pub esc_count: u64,
    pub focus_is_webview: bool,
    pub focus_class: String,
    pub last_error: String,
    /// 销毁路径的阶段（closing/closed/windowDestroyed/comDropped/coUninitialized）。
    /// 用来定位「进程已经没了但线程还不结束」到底卡在哪一步。
    pub teardown_stage: String,
    pub teardown_ms: u64,
}

/// UI 线程 → WebView 线程的命令。
enum Cmd {
    SetRect {
        rect: RectPx,
        scale: f32,
        visible: bool,
    },
    Navigate(String),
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
    Destroy {
        reply: mpsc::Sender<()>,
    },
}

/// 预览面句柄。持有线程句柄与共享状态；所有方法都在 GPUI 主线程调用。
pub struct WebViewHost {
    cmd: mpsc::Sender<Cmd>,
    stats: Arc<Mutex<Stats>>,
    host_hwnd: isize,
    rect: RectPx,
    scale: f32,
    want_visible: bool,
    thread: Option<JoinHandle<()>>,
    started_at: Instant,
    config: WebViewConfig,
    last_esc_seen: u64,
}

impl WebViewHost {
    /// 起一条 WebView 线程并返回句柄。创建是异步的：probe() 里的 ready 才是真值。
    pub fn spawn(host_hwnd: isize, rect: RectPx, scale: f32, config: WebViewConfig) -> Self {
        let stats = Arc::new(Mutex::new(Stats {
            alive: true,
            ..Stats::default()
        }));
        let (tx, rx) = mpsc::channel();
        let thread_stats = stats.clone();
        let thread_config = config.clone();
        let thread = thread::Builder::new()
            .name("bosun-webview2".into())
            .spawn(move || thread_main(host_hwnd, rect, scale, thread_config, thread_stats, rx))
            .ok();
        Self {
            cmd: tx,
            stats,
            host_hwnd,
            rect,
            scale,
            want_visible: !rect.is_empty(),
            thread,
            started_at: Instant::now(),
            config,
            last_esc_seen: 0,
        }
    }

    pub fn host_hwnd(&self) -> isize {
        self.host_hwnd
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
    rx: mpsc::Receiver<Cmd>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let started = Instant::now();
    let built = build(host_hwnd, rect, scale, &config, &stats);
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
    run_loop(&mut inner, &stats, &rx);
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

fn run_loop(inner: &mut Inner, stats: &Arc<Mutex<Stats>>, rx: &mpsc::Receiver<Cmd>) {
    loop {
        // 先把线程消息清空（WebView2 的回调靠 PostMessage 进来）。
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let mut destroyed = false;
        loop {
            match rx.try_recv() {
                Ok(Cmd::SetRect {
                    rect,
                    scale,
                    visible,
                }) => inner.apply_rect(rect, scale, visible),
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
            "focusProbe": snapshot.focus_probe,
            "lastMsg": snapshot.last_msg,
            "hostPostCount": snapshot.host_post_count,
            "resourceHits": snapshot.resource_hits,
            "resource404": snapshot.resource_404,
            "resourceLog": snapshot.resource_log,
            "navStatus": snapshot.nav_status,
            "acceleratorCount": snapshot.accelerator_count,
            "escCount": snapshot.esc_count,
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

    // 深色底：WebView2 默认白底，在暗色外壳里首帧会闪一块白。
    if let Some(controller2) = controller2.as_ref() {
        let background = COREWEBVIEW2_COLOR {
            A: 255,
            R: 0x1e,
            G: 0x1e,
            B: 0x1e,
        };
        unsafe {
            let _ = controller2.SetDefaultBackgroundColor(background);
        }
    }

    register_handlers(&env, &webview, &controller, stats)?;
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
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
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
) -> Result<(), String> {
    unsafe {
        webview
            .AddWebResourceRequestedFilter(
                w!("https://bosun.local/*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            )
            .map_err(|e| format!("AddWebResourceRequestedFilter: {}", e.message()))?;
    }

    // 虚拟主机：路径白名单 -> 嵌入资源。没有命中就是 404，不做目录穿越兜底
    // （ADR 0013 的安全边界：路径必须由宿主枚举，不能把 URL 直接映射到磁盘）。
    let env_for_res = Some(env.clone());
    let stats_for_res = stats.clone();
    let res_handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else { return Ok(()) };
        let request = match unsafe { args.Request() } {
            Ok(request) => request,
            Err(_) => return Ok(()),
        };
        let mut uri = PWSTR::null();
        let _ = unsafe { request.Uri(&mut uri) };
        let uri = unsafe { take_pwstr(uri) };
        let path = request_path(&uri);
        let (body, mime, status, reason) = serve_path(path);
        let body = body.to_vec();
        let stream = match unsafe { SHCreateMemStream(Some(&body)) } {
            Some(stream) => stream,
            None => return Err(windows::core::Error::from(E_FAIL)),
        };
        let headers = wide(&format!(
            "Content-Type: {mime}\r\nCache-Control: no-store\r\n"
        ));
        let reason = wide(reason);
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
            if status == 404 {
                s.resource_404 += 1;
            }
            while s.resource_log.len() >= 12 {
                s.resource_log.remove(0);
            }
            s.resource_log.push(format!("{status} {path}"));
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
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
        if let Some(args) = args {
            let mut raw = PWSTR::null();
            unsafe {
                let _ = args.WebMessageAsJson(&mut raw);
            }
            let text = unsafe { take_pwstr(raw) };
            if let Ok(mut s) = stats_for_msg.lock() {
                s.msg_count += 1;
                s.last_msg = text.clone();
                if text.contains("pageReady") {
                    s.page_ready = true;
                }
                if text.contains("focusProbe") {
                    if let Some(index) = text.find("\"active\":\"") {
                        let rest = &text[index + 10..];
                        let value = rest.split('"').next().unwrap_or("");
                        s.focus_probe = value.to_string();
                    }
                }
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
    let key_handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
        if let Some(args) = args {
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
            let mut key = 0u32;
            unsafe {
                let _ = args.KeyEventKind(&mut kind);
                let _ = args.VirtualKey(&mut key);
            }
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                if let Ok(mut s) = stats_for_key.lock() {
                    s.accelerator_count += 1;
                    // VK_ESCAPE：把「回列表」的请求记在共享状态里，由 GPUI 下一帧取走。
                    if key == 0x1B {
                        s.esc_count += 1;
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
        |_hr: windows::core::Result<()>, _id: String| Ok(()),
    ));
    unsafe {
        webview
            .AddScriptToExecuteOnDocumentCreated(PCWSTR::from_raw(boot.as_ptr()), &boot_handler)
            .map_err(|e| format!("AddScriptToExecuteOnDocumentCreated: {}", e.message()))?;
    }
    Ok(())
}

/// 从完整 URL 里取 path：WebView2 的 Request.Uri 给的是绝对地址，
/// 不能直接拿整条去 match（第一版就因此把 index.html 判成 404）。
fn request_path(uri: &str) -> &str {
    let rest = uri.strip_prefix(VIRTUAL_HOST).unwrap_or(uri);
    let path = rest.split(['?', '#']).next().unwrap_or("");
    if path.is_empty() {
        "/"
    } else {
        path
    }
}

/// 虚拟主机的路由表：只有这几个路径，其余 404。
fn serve_path(path: &str) -> (&'static [u8], &'static str, i32, &'static str) {
    match path {
        "/app/index.html" | "/app/" | "/" => {
            (INDEX_HTML.as_bytes(), "text/html; charset=utf-8", 200, "OK")
        }
        "/app/app.js" => (
            APP_JS.as_bytes(),
            "text/javascript; charset=utf-8",
            200,
            "OK",
        ),
        "/app/style.css" => (STYLE_CSS.as_bytes(), "text/css; charset=utf-8", 200, "OK"),
        "/app/mock.js" => (
            MOCK_JS.as_bytes(),
            "text/javascript; charset=utf-8",
            200,
            "OK",
        ),
        _ => (&b"not found"[..], "text/plain; charset=utf-8", 404, "Not Found"),
    }
}

// ---------------------------------------------------------------------------
// 线程内的小工具
// ---------------------------------------------------------------------------

fn capture(inner: &Inner, path: &str) -> Result<Value, String> {
    let started = Instant::now();
    let stream = unsafe { SHCreateMemStream(None) }.ok_or("SHCreateMemStream failed".to_string())?;
    let (tx, rx) = mpsc::channel();
    let handler =
        CapturePreviewCompletedHandler::create(Box::new(move |hr: windows::core::Result<()>| {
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
