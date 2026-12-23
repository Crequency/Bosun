//! 主进程侧的看门狗接入：当前用户 ACL 的命名管道服务端、拉起看门狗、心跳与退出信号。
//!
//! 谁做什么：
//! - 主进程先 `CreateNamedPipeW`（PIPE_ACCESS_OUTBOUND，只允许当前用户 SID），再把管道名与
//!   自己的 PID 交给同目录的 `bosun-watchdog.exe`；
//! - 看门狗连上后是读取方：主进程写 `hello`、周期性 `heartbeat`，正常/更新退出前写
//!   `expected_exit` / `clean_exit`；
//! - 管道使用 PIPE_NOWAIT + 64 KiB 缓冲：写端永不阻塞主进程退出（看门狗卡死也不会把应用
//!   拖住）；少量消息丢失由“退出码为 0 视为正常退出”的兜底规则吸收。

use std::fs::File;
use std::io::Write;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_OUTBOUND;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW,
};

use crate::{crash, logging, protocol, util};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
const ERROR_PIPE_CONNECTED: u32 = 535;
const ERROR_PIPE_LISTENING: u32 = 536;
const ERROR_NO_DATA: u32 = 232;

#[derive(Default)]
struct PipeShared {
    file: Option<File>,
    queue: Vec<String>,
    seq: u64,
}

static ACTIVE: OnceLock<Arc<Mutex<PipeShared>>> = OnceLock::new();
static EXPECTED_REASON: Mutex<Option<String>> = Mutex::new(None);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error_code() -> u32 {
    unsafe { GetLastError().0 }
}

/// 当前用户 SID → `D:P(A;;GA;;;<sid>)`：唯一一条 ACE 只给当前用户，保护 DACL、不继承。
fn current_user_sddl() -> Result<String, String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|error| format!("OpenProcessToken: {error}"))?;
        let mut needed = 0u32;
        // 第一次调用只取长度，预期返回 ERROR_INSUFFICIENT_BUFFER。
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return Err("GetTokenInformation 没有返回所需长度".to_string());
        }
        let mut buffer = vec![0u8; needed as usize];
        let queried = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        );
        if let Err(error) = queried {
            let _ = CloseHandle(token);
            return Err(format!("GetTokenInformation: {error}"));
        }
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut sid_wide = windows::core::PWSTR::null();
        if let Err(error) = ConvertSidToStringSidW(user.User.Sid, &mut sid_wide) {
            let _ = CloseHandle(token);
            return Err(format!("ConvertSidToStringSidW: {error}"));
        }
        let sid = sid_wide.to_string().map_err(|_| "SID 字符串解码失败".to_string());
        if !sid_wide.is_null() {
            let _ = LocalFree(Some(HLOCAL(sid_wide.0 as *mut core::ffi::c_void)));
        }
        let _ = CloseHandle(token);
        let sid = sid?;
        Ok(format!("D:P(A;;GA;;;{sid})"))
    }
}

fn pipe_name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// 创建只允许当前用户连接的管道服务端。返回裸 HANDLE（等待 ConnectNamedPipe 用）。
fn create_pipe_server(name: &str) -> Result<HANDLE, String> {
    if !pipe_name_is_valid(name) {
        return Err("管道名不合法".to_string());
    }
    let sddl = current_user_sddl()?;
    let sddl_wide = wide(&sddl);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_wide.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .map_err(|error| format!("构建管道 ACL 失败：{error}"))?;
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    let full_name = wide(&format!(r"\\.\pipe\{name}"));
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(full_name.as_ptr()),
            PIPE_ACCESS_OUTBOUND,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            0,
            0,
            Some(&attributes),
        )
    };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    if handle.0.is_null() || handle.0 as isize == -1 {
        return Err(format!("CreateNamedPipeW 失败：错误码 {}", last_error_code()));
    }
    Ok(handle)
}

fn pipe_connected(handle: HANDLE) -> bool {
    // PIPE_NOWAIT：没有客户端时 ConnectNamedPipe 立刻返回 ERROR_PIPE_LISTENING/NO_DATA。
    // 用一个短循环等到客户端（看门狗启动 + 连管通常 <100ms）或写端失效。
    for _ in 0..300 {
        let result = unsafe { ConnectNamedPipe(handle, None) };
        if result.is_ok() {
            return true;
        }
        let code = last_error_code();
        if code == ERROR_PIPE_CONNECTED {
            return true;
        }
        if code == ERROR_PIPE_LISTENING || code == ERROR_NO_DATA {
            thread::sleep(Duration::from_millis(20));
            continue;
        }
        return false;
    }
    false
}

fn write_line(shared: &mut PipeShared, line: &str) {
    let Some(file) = shared.file.as_mut() else {
        shared.queue.push(line.to_string());
        return;
    };
    if file.write_all(line.as_bytes()).and_then(|_| file.flush()).is_err() {
        // 管道另端已死/满：丢掉这条，但不阻塞主进程。
        shared.file = None;
    }
}

fn send_line(line: &str) {
    let Some(shared) = ACTIVE.get() else { return };
    let Ok(mut guard) = shared.lock() else { return };
    write_line(&mut guard, line);
}

/// 启动看门狗并安装崩溃捕获。仅由 bosun-app 在主进程启动时调用一次；
/// 不满足 `advanced.crashHelper` 或处于自检/隔离模式时调用方不要调用本函数。
pub fn start(data_dir: &str, version: &str, retention_days: u32) -> Result<(), String> {
    if ACTIVE.get().is_some() {
        return Ok(());
    }
    let current_exe = std::env::current_exe().map_err(|error| format!("取当前 exe 失败：{error}"))?;
    let current_exe = std::fs::canonicalize(&current_exe).unwrap_or(current_exe);
    let app_dir = current_exe.parent().ok_or("当前 exe 没有父目录")?;
    let watchdog = app_dir.join("bosun-watchdog.exe");
    if !watchdog.is_file() {
        return Err("同目录缺少 bosun-watchdog.exe，跳过崩溃看门狗".to_string());
    }
    let pid = std::process::id();
    let pipe_name = format!("bosun-watchdog-{pid}-{}", util::unix_ms());
    let server = create_pipe_server(&pipe_name)?;
    let shared = Arc::new(Mutex::new(PipeShared::default()));
    shared.lock().expect("pipe state poisoned").queue.push(protocol::hello(pid, version));

    let mut command = Command::new(&watchdog);
    command
        .args([
            "--parent", &pid.to_string(),
            "--pipe", &pipe_name,
            "--data-dir", data_dir,
            "--exe", &current_exe.to_string_lossy(),
            "--version", version,
            "--retention-days", &retention_days.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags((CREATE_NO_WINDOW.0 | BELOW_NORMAL_PRIORITY_CLASS.0) as u32);
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            unsafe { let _ = CloseHandle(server); }
            return Err(format!("启动 bosun-watchdog.exe 失败：{error}"));
        }
    };
    drop(child);
    let _ = ACTIVE.set(shared.clone());

    let connect_shared = shared.clone();
    // windows 0.101 的 HANDLE 包 *mut c_void，不是 Send；跨线程只传裸句柄数值，
    // 由线程闭包重新组装成 HANDLE（句柄所有权随线程走）。
    let server_raw = server.0 as isize;
    thread::Builder::new()
        .name("bosun-watchdog-pipe".to_string())
        .spawn(move || {
            let server = HANDLE(server_raw as *mut core::ffi::c_void);
            if !pipe_connected(server) {
                unsafe { let _ = CloseHandle(server); }
                return;
            }
            let file = unsafe { File::from_raw_handle(server_raw as RawHandle) };
            {
                let Ok(mut guard) = connect_shared.lock() else { return };
                guard.file = Some(file);
                let queued = std::mem::take(&mut guard.queue);
                for line in queued {
                    write_line(&mut guard, &line);
                }
            }
            loop {
                thread::sleep(HEARTBEAT_INTERVAL);
                let Ok(mut guard) = connect_shared.lock() else { return };
                guard.seq = guard.seq.saturating_add(1);
                let line = protocol::heartbeat(guard.seq);
                write_line(&mut guard, &line);
                if guard.file.is_none() {
                    return;
                }
            }
        })
        .map_err(|error| format!("无法启动管道线程：{error}"))?;

    crash::install(Path::new(data_dir), version, retention_days);
    Ok(())
}

/// 更新安装等“预告退出”：立刻发给看门狗，之后即使进程被强杀也不算崩溃、不重启。
pub fn notify_expected_exit(reason: &str) {
    let token = protocol::safe_token(reason, 24, "other");
    if let Ok(mut guard) = EXPECTED_REASON.lock() {
        *guard = Some(token.clone());
    }
    send_line(&protocol::expected_exit(&token));
}

/// GPUI 事件循环返回后调用：正常退出、窗口关闭、更新退出都会走到这里。
/// 发 `clean_exit`（带此前预告的原因），让看门狗明确把它当作 expected exit。
pub fn finish_clean_exit() {
    let reason = EXPECTED_REASON
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or_else(|| "normal".to_string());
    send_line(&protocol::clean_exit(&reason));
    if let Some(shared) = ACTIVE.get() {
        if let Ok(mut guard) = shared.lock() {
            guard.file = None;
        }
    }
}

/// 仅给集成测试用的管道服务端工厂：用与生产相同的 ACL 建管，供测试扮演主进程发消息。
#[doc(hidden)]
pub fn test_pipe_server(pipe_name: &str) -> Result<TestPipe, String> {
    let handle = create_pipe_server(pipe_name)?;
    Ok(TestPipe { handle, file: None })
}

#[doc(hidden)]
pub struct TestPipe {
    pub handle: HANDLE,
    file: Option<File>,
}

impl TestPipe {
    /// 等看门狗连上（最多 ~6s，PIPE_NOWAIT 短循环）。
    pub fn accept(&mut self) -> Result<(), String> {
        if !pipe_connected(self.handle) {
            return Err("watchdog did not connect to test pipe".into());
        }
        let file = unsafe { File::from_raw_handle(self.handle.0 as RawHandle) };
        self.file = Some(file);
        Ok(())
    }

    pub fn send(&mut self, line: &str) {
        let Some(file) = self.file.as_mut() else { return };
        // PIPE_NOWAIT 满缓冲会失败；测试消息很小且接收方在持续读，正常不会满。
        let mut remaining = line.as_bytes();
        for _ in 0..50 {
            match file.write(remaining) {
                Ok(0) => thread::sleep(Duration::from_millis(10)),
                Ok(written) => {
                    remaining = &remaining[written..];
                    if remaining.is_empty() { break; }
                }
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
        let _ = file.flush();
    }
}

impl Drop for TestPipe {
    fn drop(&mut self) {
        self.file.take();
        unsafe { let _ = CloseHandle(self.handle); }
    }
}

// 让 logging 的导入在真实调用点（main.rs 的日志）之外也保持链接：这里用不到但别删掉。
#[allow(dead_code)]
fn _log_unavailable(error: &str) {
    logging::warn(error);
}
