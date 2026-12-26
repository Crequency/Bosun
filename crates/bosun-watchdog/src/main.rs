//! `bosun-watchdog.exe`：独立崩溃看门狗进程（纯 Win32，无 GPUI）。
//!
//! 流程：单实例互斥量 → 等被观察进程退出 → 读退出码 → 排空命名管道里的最后消息 →
//! 判定：退出码 0 或收到 expected_exit/clean_exit 就静默退出；否则写崩溃 JSON、
//! 按滑动窗口限制重启，并弹原生 TaskDialog（打开日志/重启/退出）。
//!
//! 所有路径都来自看门狗自己的参数（`--data-dir`）与自身所在目录（`bosun.exe`），
//! **崩溃报告只写不读**，不用于决定执行任何程序。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use bosun_watchdog::logging::{self, Logger};
use bosun_watchdog::protocol::{self, Message};
use bosun_watchdog::report::{self, CrashReport, MAX_LOG_TAIL_LINES, MAX_LOG_TAIL_LINE_BYTES};
use bosun_watchdog::state::{RestartLimiter, Verdict, WatchState, DEFAULT_RESTART_LIMIT, DEFAULT_RESTART_WINDOW_SECS};
use bosun_watchdog::util::{format_utc, hex_u32, unix_ms};
use bosun_watchdog::win;
use windows::Win32::Foundation::{GetLastError, HANDLE};
use windows::Win32::Storage::FileSystem::ReadFile;

const ERROR_NO_DATA: u32 = 232;
const ERROR_PIPE_NOT_CONNECTED: u32 = 233;

#[derive(Debug, Clone)]
struct Options {
    parent_pid: u32,
    pipe: String,
    data_dir: Option<PathBuf>,
    exe: Option<PathBuf>,
    version: String,
    retention_days: u32,
    restart_limit: usize,
    restart_window_secs: u64,
    auto_restart: bool,
    no_dialog: bool,
    test_mode: bool,
    help: bool,
    self_check: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            parent_pid: 0,
            pipe: String::new(),
            data_dir: None,
            exe: None,
            version: "unknown".to_string(),
            retention_days: 7,
            restart_limit: DEFAULT_RESTART_LIMIT,
            restart_window_secs: DEFAULT_RESTART_WINDOW_SECS,
            auto_restart: false,
            no_dialog: false,
            test_mode: false,
            help: false,
            self_check: false,
        }
    }
}

fn usage() -> &'static str {
    "bosun-watchdog — Bosun 崩溃看门狗\n\
     \n\
     --parent <pid>          被观察的 Bosun 进程 PID\n\
     --pipe <name>           主进程创建的命名管道名（当前用户 ACL）\n\
     --data-dir <dir>        数据目录（日志与崩溃报告写入其下的 logs/、crashes/）\n\
     --exe <path>            重启目标（生产模式必须是同目录 bosun.exe）\n\
     --version <ver>         写进崩溃报告的应用版本\n\
     --retention-days <1-30> 日志与报告保留天数\n\
     --restart-limit <n>     重启滑动窗口内最多重启次数（默认 3）\n\
     --restart-window <secs> 重启滑动窗口秒数（默认 600）\n\
     --auto-restart          不弹框，直接按限流自动重启（主要给测试）\n\
     --no-dialog             不弹 TaskDialog，写完报告直接退出\n\
     --test-mode             集成测试专用：允许任意 --exe；默认不弹框\n\
     --self-check            只跑纯逻辑自检后退出\n\
     --help                 显示本帮助\n"
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Options, String> {
    let mut options = Options::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let mut value = |name: &str| -> Result<String, String> {
            iter.next().ok_or_else(|| format!("{name} 缺少参数值"))
        };
        match arg.as_str() {
            "--help" | "-h" => options.help = true,
            "--self-check" => options.self_check = true,
            "--parent" | "--watch" => {
                let raw = value(&arg)?;
                options.parent_pid = raw.parse().map_err(|_| format!("--parent 不是 PID：{raw}"))?;
            }
            "--pipe" => options.pipe = value(&arg)?,
            "--data-dir" | "--log-dir" => options.data_dir = Some(PathBuf::from(value(&arg)?)),
            "--exe" => options.exe = Some(PathBuf::from(value(&arg)?)),
            "--version" => options.version = value(&arg)?,
            "--retention-days" => {
                options.retention_days = value(&arg)?.parse().map_err(|_| "--retention-days 不是数字".to_string())?;
                options.retention_days = options.retention_days.clamp(1, 30);
            }
            "--restart-limit" => {
                let parsed: usize = value(&arg)?.parse().map_err(|_| "--restart-limit 不是数字".to_string())?;
                options.restart_limit = parsed.max(1);
            }
            "--restart-window" => {
                let parsed: u64 = value(&arg)?.parse().map_err(|_| "--restart-window 不是数字".to_string())?;
                options.restart_window_secs = parsed.max(1);
            }
            "--auto-restart" => options.auto_restart = true,
            "--no-dialog" => options.no_dialog = true,
            "--test-mode" => options.test_mode = true,
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(options)
}

fn wlog(log: &mut Option<Logger>, level: &str, message: &str) {
    if let Some(logger) = log.as_mut() {
        logger.log(level, message);
    }
}

fn pipe_name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn self_check() -> bool {
    let line = protocol::clean_exit("update");
    if Message::parse(&line) != Some(Message::CleanExit { reason: "update".into() }) {
        return false;
    }
    let state = WatchState::default();
    if state.verdict(0) != Verdict::Normal || state.verdict(7) != Verdict::Crash {
        return false;
    }
    let mut limiter = RestartLimiter::new(1, 10);
    if !limiter.try_record(1_000) || limiter.try_record(2_000) {
        return false;
    }
    true
}

fn connect_pipe(name: &str, timeout: Duration) -> Option<File> {
    let path = format!(r"\\.\pipe\{name}");
    let deadline = Instant::now() + timeout;
    loop {
        match OpenOptions::new().read(true).open(&path) {
            Ok(file) => return Some(file),
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
            Err(_) => return None,
        }
    }
}

/// 读端：PIPE_NOWAIT 会以 ERROR_NO_DATA 表示“暂时没有数据”，必须自己重试；
/// 收到 ERROR_BROKEN_PIPE 说明主进程已退出（或我们已经读完最后一条）。
fn read_loop(file: File, state: Arc<Mutex<WatchState>>, done: mpsc::Sender<()>) {
    let handle = HANDLE(file.as_raw_handle() as *mut core::ffi::c_void);
    let mut pending: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let mut read = 0u32;
        let result = unsafe { ReadFile(handle, Some(&mut buffer), Some(&mut read), None) };
        match result {
            Ok(()) => {
                if read == 0 {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                pending.extend_from_slice(&buffer[..read as usize]);
                while let Some(position) = pending.iter().position(|&byte| byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=position).collect();
                    let text = String::from_utf8_lossy(&line[..line.len().saturating_sub(1)]);
                    let text = text.trim_end_matches('\r');
                    if let Some(message) = Message::parse(text) {
                        if let Ok(mut guard) = state.lock() {
                            guard.record(message);
                        }
                    }
                }
                if pending.len() > 4096 {
                    pending.clear();
                }
            }
            Err(_) => {
                let code = unsafe { GetLastError().0 };
                if code == ERROR_NO_DATA || code == ERROR_PIPE_NOT_CONNECTED {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                break;
            }
        }
    }
    let _ = done.send(());
}

fn restart_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("crashes").join("watchdog-restarts.json")
}

fn try_restart(
    options: &Options,
    limiter: &mut RestartLimiter,
    now_ms: u64,
    log: &mut Option<Logger>,
    interactive: bool,
) -> bool {
    let Some(exe) = win::validate_restart_exe(options.exe.as_deref(), options.test_mode) else {
        wlog(log, "ERROR", "restart target rejected: not the watchdog's sibling Bosun executable");
        if interactive {
            win::show_error_dialog("重新启动失败：未通过安全路径校验（不会执行崩溃报告里的任何路径）。");
        }
        return false;
    };
    if !limiter.try_record(now_ms) {
        wlog(log, "WARN", "restart blocked by sliding window");
        return false;
    }
    let path = match options.data_dir.as_ref() {
        Some(dir) => restart_state_path(dir),
        None => {
            wlog(log, "ERROR", "no data dir, stubbornly refusing restart to avoid loops");
            return false;
        }
    };
    if let Err(error) = limiter.save(&path) {
        wlog(log, "ERROR", &format!("cannot persist restart limiter: {error}"));
        if interactive {
            win::show_error_dialog("无法保存重启限流状态，为避免无限重启已取消本次重启。");
        }
        return false;
    }
    match win::spawn_restart(&exe) {
        Ok(()) => {
            wlog(log, "INFO", "restart spawned");
            true
        }
        Err(error) => {
            wlog(log, "ERROR", &format!("restart failed: {error}"));
            if interactive {
                win::show_error_dialog(&format!("重新启动失败：{error}"));
            }
            false
        }
    }
}

fn handle_crash(
    options: &Options,
    state: &WatchState,
    exit_code: u32,
    log: &mut Option<Logger>,
) -> ExitCode {
    let Some(data_dir) = options.data_dir.as_ref() else {
        return ExitCode::from(2);
    };
    let crash_dir = data_dir.join("crashes");
    let logs_dir = data_dir.join("logs");
    let now_ms = unix_ms();
    let mut limiter = RestartLimiter::load(&restart_state_path(data_dir), options.restart_limit, options.restart_window_secs);
    let recent = limiter.recent_count(now_ms);
    let allowed = limiter.can_restart(now_ms);

    let mut report = CrashReport::new("watchdog", "unexpected-exit", &options.version, options.parent_pid);
    report.exit_code = Some(exit_code);
    report.exit_code_hex = Some(hex_u32(exit_code));
    report.hello_received = Some(state.hello_pid.is_some());
    report.hello_version = state.hello_version.clone();
    report.heartbeats = Some(state.heartbeats);
    report.expected_reason = state.expected_reason().map(str::to_string);
    report.restart_attempts_in_window = Some(recent);
    report.restart_limit = Some(options.restart_limit);
    report.restart_window_secs = Some(options.restart_window_secs);
    report.restart_blocked = Some(!allowed);
    report.log_tail = Some(report::read_log_tail(&logs_dir.join("bosun.log"), MAX_LOG_TAIL_LINES, MAX_LOG_TAIL_LINE_BYTES));

    let report_path = match report::write_crash_report(&crash_dir, report, options.retention_days) {
        Ok(path) => path,
        Err(error) => {
            wlog(log, "ERROR", &format!("cannot write crash report: {error}"));
            data_dir.join("crashes").join("unavailable")
        }
    };
    wlog(log, "ERROR", &format!("Bosun 意外退出 pid={} exit={} report={}", options.parent_pid, hex_u32(exit_code), report_path.display()));

    let interactive = !options.no_dialog && !options.test_mode;
    if options.auto_restart {
        if allowed {
            let _ = try_restart(options, &mut limiter, now_ms, log, false);
        } else {
            wlog(log, "WARN", "auto-restart blocked by sliding window");
        }
        return ExitCode::SUCCESS;
    }
    if !interactive {
        return ExitCode::SUCCESS;
    }

    loop {
        let now = unix_ms();
        let can_restart = limiter.can_restart(now);
        let action = win::show_crash_dialog(
            exit_code,
            &report_path,
            &logs_dir,
            &options.version,
            can_restart,
            options.restart_limit,
            options.restart_window_secs,
        );
        match action {
            win::DialogAction::OpenLogs => {
                win::open_logs_folder(&logs_dir);
                continue;
            }
            win::DialogAction::Restart => {
                if can_restart && try_restart(options, &mut limiter, now, log, true) {
                    return ExitCode::SUCCESS;
                }
                // 额度不足或启动失败：回到对话框（如果用户仍想要，可以打开日志）。
                continue;
            }
            win::DialogAction::Exit => return ExitCode::SUCCESS,
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = parse_args(args)?;
    if options.help {
        print!("{}", usage());
        return Ok(ExitCode::SUCCESS);
    }
    if options.self_check {
        if self_check() {
            println!("bosun-watchdog self-check: OK");
            return Ok(ExitCode::SUCCESS);
        }
        return Ok(ExitCode::from(1));
    }
    if options.parent_pid == 0 || !pipe_name_is_valid(&options.pipe) {
        return Err("--parent 与 --pipe 是必填且须合法".to_string());
    }
    let Some(data_dir) = options.data_dir.clone() else {
        return Err("缺少 --data-dir".to_string());
    };
    let logs_dir = data_dir.join("logs");
    let mut log = logging::open_watchdog_log(&logs_dir, options.retention_days);
    wlog(&mut log, "INFO", &format!("watchdog started parent={} version={}", options.parent_pid, options.version));

    let _mutex = match win::acquire_single_instance(options.parent_pid) {
        Ok(Some(handle)) => handle,
        Ok(None) => {
            wlog(&mut log, "INFO", "another watchdog already watches this pid; exiting");
            return Ok(ExitCode::SUCCESS);
        }
        Err(error) => {
            wlog(&mut log, "ERROR", &error);
            return Ok(ExitCode::from(3));
        }
    };
    let process = match win::WatchedProcess::open(options.parent_pid) {
        Ok(process) => process,
        Err(error) => {
            wlog(&mut log, "INFO", &format!("parent unavailable at attach time: {error}"));
            return Ok(ExitCode::SUCCESS);
        }
    };

    let state = Arc::new(Mutex::new(WatchState::default()));
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let reader_state = state.clone();
    let pipe = options.pipe.clone();
    let _reader = thread::Builder::new()
        .name("bosun-watchdog-reader".to_string())
        .spawn(move || match connect_pipe(&pipe, Duration::from_millis(3000)) {
            Some(file) => read_loop(file, reader_state, done_tx),
            None => { let _ = done_tx.send(()); }
        })
        .map_err(|error| format!("无法启动读管道线程：{error}"))?;

    let Some(exit_code) = process.wait_and_exit_code() else {
        wlog(&mut log, "ERROR", "WaitForSingleObject/GetExitCodeProcess failed");
        return Ok(ExitCode::SUCCESS);
    };
    // 进程已经退出：管道写端已关闭，读线程会把缓冲里的最后一条（clean_exit）读完后 EOF。
    let _ = done_rx.recv_timeout(Duration::from_millis(2000));
    let snapshot = state.lock().map(|guard| guard.clone()).unwrap_or_default();
    match snapshot.verdict(exit_code) {
        Verdict::Normal => {
            wlog(&mut log, "INFO", &format!("clean exit code=0 duration observed without signals; exiting silently"));
            Ok(ExitCode::SUCCESS)
        }
        Verdict::Expected => {
            wlog(&mut log, "INFO", &format!("expected exit code={} reason={}; no dialog, no restart", hex_u32(exit_code), snapshot.expected_reason().unwrap_or("unknown")));
            Ok(ExitCode::SUCCESS)
        }
        Verdict::Crash => {
            wlog(&mut log, "ERROR", &format!("unexpected exit code={} at {}", hex_u32(exit_code), format_utc(unix_ms())));
            Ok(handle_crash(&options, &snapshot, exit_code, &mut log))
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "[bosun-watchdog] {error}");
            ExitCode::from(2)
        }
    }
}
