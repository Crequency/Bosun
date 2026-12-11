//! `--debug-pipe` 调试接口：命名管道 + 一行一个 JSON 的请求/响应。
//!
//! 协议与旧线 `src/dev/debug_bridge.h` 同构（只做 M0 的 5 条命令，其余命令按里程碑加）：
//!   {"cmd":"ping"}                                -> {"ok":true}
//!   {"cmd":"state"}                               -> {"ok":true,"state":{...}}
//!   {"cmd":"resize","width":1400,"height":900}    -> {"ok":true,...}（逻辑像素）
//!   {"cmd":"shot","path":"D:/Temp/x.png","alpha":false}
//!                                                 -> {"ok":true,"source":"wgc"|"printwindow",...}
//!                                                    （alpha 省略 = 合成到不透明深色底；true 保留原始透明）
//!   {"cmd":"quit"}                                -> {"ok":true} 然后退出
//!
//! 三条实现约束：
//! 1. **非法命令不能让管道断开**：任何反序列化失败都回 `{"ok":false,"error":...}` 后继续读下一行；
//! 2. **事件不在读线程处理**：窗口几何、DPI、GPUI 的 resize 都只能在主线程碰，
//!    读线程只负责 IO，通过 futures mpsc 把命令投给主线程；
//! 3. **一个连接内可连续多条命令**（`ui.ps1 -Command @(...)` 就是这么用的），
//!    客户端断开后重新 `CreateNamedPipe` 等下一个连接。

use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use futures::StreamExt;
use gpui::{px, size, AnyWindowHandle, AppContext, AsyncApp, WindowHandle};
use serde::Deserialize;
use serde_json::{json, Value};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

use bosun_ui::RootView;

use crate::runtime::{RectLogical, RectPx, RuntimeState};

/// 主线程回写的通道类型。`sync_channel(1)` 足够：一个命令一个响应。
pub type Responder = SyncSender<String>;

/// 需要主线程执行的命令。
pub enum UiCommand {
    State { respond: Responder },
    Resize { width: f32, height: f32, respond: Responder },
    Shot { path: PathBuf, alpha: bool, respond: Responder },
    Quit { respond: Responder },
}

/// 协议请求。未知 `cmd` 或字段缺失都会在反序列化阶段被拒。
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Request {
    Ping,
    State,
    Resize { width: f32, height: f32 },
    Shot {
        path: String,
        /// 省略时为 false：输出不透明合成图；true 保留 WGC 原始 alpha。
        #[serde(default)]
        alpha: bool,
    },
    Quit,
}

fn ok_json() -> String {
    json!({ "ok": true }).to_string()
}

fn error_json(message: impl Into<String>) -> String {
    json!({ "ok": false, "error": message.into() }).to_string()
}

/// 启动管道服务线程，返回 JoinHandle（调用方自己决定是否等待；进程退出会带走它）。
pub fn start(
    pipe_name: &str,
    commands: UnboundedSender<UiCommand>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let full_name = format!("\\\\.\\pipe\\{pipe_name}");
    std::thread::Builder::new()
        .name("bosun-debug-bridge".to_string())
        .spawn(move || serve(&full_name, &commands))
}

// 为什么没有"唤醒主线程"的回调：`AsyncApp` 与 `ForegroundExecutor` 都含 `Weak<AppCell>` / `Rc`，
// 是 `!Send + !Sync` 的，不能从管道线程持有一份。GPUI 的窗口在空闲时仍按
// `inactive_frame_interval`（约 33ms）出帧，主线程 task 因此会被周期性 poll，
// 命令延迟上限就是一帧，不需要额外唤醒。

/// 管道主循环：创建实例 → 等连接 → 循环读行 → 断开 → 再看下一个。
fn serve(full_name: &str, commands: &UnboundedSender<UiCommand>) {
    let name = wide(full_name);
    loop {
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                None,
            )
        };
        if handle.0.is_null() {
            eprintln!("[bridge] CreateNamedPipeW failed for {full_name}");
            return;
        }

        // ConnectNamedPipe 阻塞到有客户端连上。ERROR_PIPE_CONNECTED 表示客户端已经连上，不算错误。
        let _ = unsafe { ConnectNamedPipe(handle, None) };
        read_connection(handle, commands);

        let _ = unsafe { FlushFileBuffers(handle) };
        let _ = unsafe { DisconnectNamedPipe(handle) };
        let _ = unsafe { CloseHandle(handle) };
    }
}

fn read_connection(handle: HANDLE, commands: &UnboundedSender<UiCommand>) {
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        match unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut read), None) } {
            Ok(()) => {}
            Err(_) => break,
        }
        if read == 0 {
            break;
        }
        pending.extend_from_slice(&chunk[..read as usize]);
        while let Some(index) = pending.iter().position(|byte| *byte == b'\n') {
            let line = pending[..index].to_vec();
            pending.drain(..=index);
            let text = String::from_utf8_lossy(&line).trim().to_string();
            if text.is_empty() {
                continue;
            }
            let reply = handle_line(&text, commands);
            write_reply(handle, &reply);
        }
    }
}

fn write_reply(handle: HANDLE, reply: &str) {
    let mut payload = reply.as_bytes().to_vec();
    payload.push(b'\n');
    let mut written = 0u32;
    let _ = unsafe { WriteFile(handle, Some(&payload), Some(&mut written), None) };
}

/// 处理一行请求。**任何分支都不能返回 `Err` 逃出去**，否则管道就断了。
fn handle_line(line: &str, commands: &UnboundedSender<UiCommand>) -> String {
    let request: Request = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(err) => return error_json(format!("invalid request: {err}")),
    };

    match request {
        Request::Ping => ok_json(),
        Request::State => dispatch(|respond| UiCommand::State { respond }, commands),
        Request::Resize { width, height } => {
            if width <= 0.0 || height <= 0.0 {
                return error_json("resize needs positive width/height");
            }
            dispatch(
                |respond| UiCommand::Resize {
                    width,
                    height,
                    respond,
                },
                commands,
            )
        }
        Request::Shot { path, alpha } => {
            let path = PathBuf::from(path);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            dispatch(
                |respond| UiCommand::Shot {
                    path,
                    alpha,
                    respond,
                },
                commands,
            )
        }
        Request::Quit => dispatch(|respond| UiCommand::Quit { respond }, commands),
    }
}

/// 把命令投给主线程并等响应。超时只影响本条命令，不影响连接。
fn dispatch(
    build: impl FnOnce(Responder) -> UiCommand,
    commands: &UnboundedSender<UiCommand>,
) -> String {
    let (respond, reply) = sync_channel::<String>(1);
    if commands.unbounded_send(build(respond)).is_err() {
        return error_json("ui thread is gone");
    }
    match reply.recv_timeout(Duration::from_secs(10)) {
        Ok(text) => text,
        Err(_) => error_json("ui thread did not answer in time"),
    }
}

/// 主线程侧：处理来自管道的命令，直到 quit 或窗口关闭。
///
/// 必须作为 GPUI task 跑（`cx.spawn`），因为 `Window::resize` / DWM 调用都要求主线程。
pub async fn pump(
    cx: &mut AsyncApp,
    window: WindowHandle<RootView>,
    runtime: std::sync::Arc<RuntimeState>,
    mut commands: futures::channel::mpsc::UnboundedReceiver<UiCommand>,
) {
    let window: AnyWindowHandle = window.into();

    apply_background(cx, window, &runtime);
    refresh_metrics(cx, window, &runtime);

    while let Some(command) = commands.next().await {
        match command {
            UiCommand::State { respond } => {
                refresh_metrics(cx, window, &runtime);
                let _ = respond.send(
                    json!({ "ok": true, "state": runtime.snapshot() }).to_string(),
                );
            }
            UiCommand::Resize {
                width,
                height,
                respond,
            } => {
                let _ = cx.update_window(window, |_, window, _| {
                    window.resize(size(px(width), px(height)));
                });
                // SetWindowPos 由 GPUI 在 executor 上异步执行；这里只回报请求值，
                // 真实几何由随后的 state 命令读（脚本本来也是 resize 后立刻 state）。
                let _ = respond.send(
                    json!({ "ok": true, "width": width, "height": height }).to_string(),
                );
            }
            UiCommand::Shot {
                path,
                alpha,
                respond,
            } => {
                let reply = capture(cx, window, &path, alpha);
                let _ = respond.send(reply);
            }
            UiCommand::Quit { respond } => {
                let _ = respond.send(ok_json());
                cx.update(|app| app.quit());
                break;
            }
        }
    }
}

fn capture(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    path: &std::path::Path,
    alpha: bool,
) -> String {
    let result = cx.update_window(window, |_, window, _| {
        let Some(hwnd) = hwnd_of(window) else {
            return Err("window has no HWND".to_string());
        };
        bosun_win::capture::capture_window_png(hwnd, path, alpha)
    });

    match result {
        Ok(Ok(capture)) => json!({
            "ok": true,
            "path": path.display().to_string(),
            "width": capture.width,
            "height": capture.height,
            // 验收时据此判断像素来自 WGC 窗口合成表面还是 PrintWindow 降级。
            "source": capture.source.as_str(),
        })
        .to_string(),
        Ok(Err(err)) => error_json(format!("capture failed: {err}")),
        Err(err) => error_json(format!("window is gone: {err}")),
    }
}

/// DWM Mica + 让 GPUI 的标题栏/面板切成透明底色。
///
/// 顺序不能反：先让 DWM 接受（`micaEnabled` 报生效值），再切 UI 底色；
/// 失败时保持不透明深色，至少不会出现"黑字配黑底"。
fn apply_background(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    runtime: &RuntimeState,
) {
    let hwnd = cx
        .update_window(window, |_, window, _| hwnd_of(window))
        .ok()
        .flatten();

    let mica = match hwnd {
        Some(hwnd) => bosun_win::mica::apply_system_backdrop(hwnd, true),
        None => false,
    };
    runtime.set_mica_enabled(mica);

    let _ = cx.update_window(window, |view, _, app| {
        if let Ok(root) = view.downcast::<RootView>() {
            root.update(app, |root, cx| root.set_mica(mica, cx));
        }
    });
}

/// 刷新 `state` 依赖的几何：逻辑像素来自 GPUI，物理像素来自 GetWindowRect。
fn refresh_metrics(cx: &mut AsyncApp, window: AnyWindowHandle, runtime: &RuntimeState) {
    let _ = cx.update_window(window, |_, window, _| {
        runtime.set_dpi_scale(window.scale_factor());

        let bounds = window.bounds();
        runtime.set_logical_rect(Some(RectLogical {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
            maximized: window.is_maximized(),
        }));

        let rect = hwnd_of(window).and_then(bosun_win::gdi::window_rect).map(|rect| RectPx {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        });
        runtime.set_window_rect(rect);
    });
}

/// 从 GPUI 的 raw window handle 里拿出 HWND。
///
/// `Window::window_handle()` 的名字被 GPUI 自己的 `AnyWindowHandle` 占用了，
/// 所以这里必须用 trait 的 UFCS 形式调用。
fn hwnd_of(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as isize),
        _ => None,
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// self-test 用：请求解析与响应编码都在这里，往返断言必须走同一套代码。
pub fn decode_request(line: &str) -> Result<Request, String> {
    serde_json::from_str(line).map_err(|err| err.to_string())
}

/// self-test 用：构造错误响应，断言 `ok:false` 与 `error` 字段存在。
pub fn decode_response(line: &str) -> Result<Value, String> {
    serde_json::from_str(line).map_err(|err| err.to_string())
}