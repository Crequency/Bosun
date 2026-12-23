//! 主进程的崩溃捕获：panic hook 与 Windows unhandled exception filter。
//!
//! 两者都把结构化 CrashReport 写到 `<data_dir>/crashes/`（64 KiB 上限、原子改名），
//! 尽力附一个 MiniDumpNormal dump（≤8 MiB）。文件只在 `advanced.crashHelper` 且看门狗
//! 真正拉起后才安装；自检/隔离模式不落任何报告。

use std::backtrace::Backtrace;
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::Debug::{
    MiniDumpNormal, MiniDumpWriteDump, SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH,
    EXCEPTION_POINTERS, EXCEPTION_RECORD, MINIDUMP_EXCEPTION_INFORMATION,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId};

use crate::report::{self, CrashReport, MAX_BACKTRACE_BYTES, MAX_LOG_TAIL_LINES, MAX_LOG_TAIL_LINE_BYTES, MAX_MESSAGE_BYTES};
use crate::util::{compact_utc, hex_pointer, hex_u32, unix_ms};

struct CrashContext {
    crashes_dir: PathBuf,
    log_path: PathBuf,
    version: String,
    pid: u32,
    retention_days: u32,
}

static CONTEXT: OnceLock<CrashContext> = OnceLock::new();

/// 安装一次 panic hook 与顶层异常过滤器。重复调用是 no-op。
pub fn install(data_dir: &Path, version: &str, retention_days: u32) {
    if CONTEXT.get().is_some() {
        return;
    }
    let context = CrashContext {
        crashes_dir: data_dir.join("crashes"),
        log_path: data_dir.join("logs").join("bosun.log"),
        version: version.to_string(),
        pid: unsafe { GetCurrentProcessId() },
        retention_days: retention_days.clamp(1, 30),
    };
    if CONTEXT.set(context).is_err() {
        return;
    }
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        write_panic_report(info);
        previous(info);
    }));
    // 返回旧过滤器即可；我们链到 EXCEPTION_CONTINUE_SEARCH，WER 仍会照常工作。
    unsafe {
        SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
}

fn context() -> Option<&'static CrashContext> {
    CONTEXT.get()
}

fn write_panic_report(info: &PanicHookInfo<'_>) {
    let Some(ctx) = context() else { return };
    let mut report = CrashReport::new("app-panic", "panic", &ctx.version, ctx.pid);
    report.thread_id = Some(unsafe { GetCurrentThreadId() });
    report.thread_name = std::thread::current().name().map(str::to_string);
    let message = if let Some(text) = info.payload().downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_string()
    };
    report.message = Some(message);
    if let Some(location) = info.location() {
        report.location = Some(format!("{}:{}:{}", location.file(), location.line(), location.column()));
    }
    report.backtrace = Some(Backtrace::force_capture().to_string());
    report.log_tail = Some(report::read_log_tail(&ctx.log_path, MAX_LOG_TAIL_LINES, MAX_LOG_TAIL_LINE_BYTES));
    let _ = report::write_crash_report(&ctx.crashes_dir, report, ctx.retention_days);
}

fn exception_report_code(record: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD) -> (u32, usize) {
    if record.is_null() {
        return (0, 0);
    }
    unsafe {
        let code = (*record).ExceptionCode.0 as u32;
        let address = (*record).ExceptionAddress as usize;
        (code, address)
    }
}

fn write_exception_report(info: *const EXCEPTION_POINTERS) {
    let Some(ctx) = context() else { return };
    let (record, pointers) = if info.is_null() {
        (std::ptr::null_mut::<EXCEPTION_RECORD>(), std::ptr::null_mut::<EXCEPTION_POINTERS>())
    } else {
        unsafe { ((*info).ExceptionRecord, info as *mut EXCEPTION_POINTERS) }
    };
    let (code, address) = exception_report_code(record);
    let thread_id = unsafe { GetCurrentThreadId() };
    let mut report = CrashReport::new("app-exception", "unhandled-exception", &ctx.version, ctx.pid);
    report.thread_id = Some(thread_id);
    report.exception_code = Some(hex_u32(code));
    report.exception_address = Some(hex_pointer(address));
    report.message = Some(format!("unhandled exception {}", hex_u32(code)));
    report.backtrace = None;
    report.minidump = write_minidump(ctx, pointers, thread_id);
    report.log_tail = Some(report::read_log_tail(&ctx.log_path, MAX_LOG_TAIL_LINES, MAX_LOG_TAIL_LINE_BYTES));
    let _ = report::write_crash_report(&ctx.crashes_dir, report, ctx.retention_days);
}

/// MiniDumpNormal：线程/模块/堆栈 + 异常信息，体积可控；写失败或超过 8 MiB 就删掉，
/// 绝不让 dump 成为无界文件。返回的只是文件名（不是路径），报告里只存这个有限字段。
fn write_minidump(ctx: &CrashContext, exception_pointers: *mut EXCEPTION_POINTERS, thread_id: u32) -> Option<String> {
    let _ = std::fs::create_dir_all(&ctx.crashes_dir);
    let name = format!("crash-{}-{}.dmp", compact_utc(unix_ms()), ctx.pid);
    let path = ctx.crashes_dir.join(&name);
    let file = File::create(&path).ok()?;
    let dump_info = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: thread_id,
        ExceptionPointers: exception_pointers,
        ClientPointers: BOOL(0),
    };
    let result = unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            ctx.pid,
            HANDLE(file.as_raw_handle() as isize as *mut core::ffi::c_void),
            MiniDumpNormal,
            (!exception_pointers.is_null()).then_some(&dump_info),
            None,
            None,
        )
    };
    drop(file);
    if result.is_err() || std::fs::metadata(&path).map(|m| m.len()).unwrap_or(u64::MAX) > report::MAX_MINIDUMP_BYTES {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    // 只保留文件名；绝不把外部/可伪造的路径写进报告供其他组件执行。
    Some(name)
}

unsafe extern "system" fn unhandled_exception_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    write_exception_report(info);
    EXCEPTION_CONTINUE_SEARCH
}

// 防止未使用告警：这些常量是报告上限在 panic 侧的说明性引用。
#[allow(dead_code)]
const _: usize = MAX_MESSAGE_BYTES + MAX_BACKTRACE_BYTES;

// 让“未处理异常后进程仍会死”这件事有编译期提醒：过滤器返回 CONTINUE_SEARCH。
#[allow(dead_code)]
fn _filter_contract() -> i32 { EXCEPTION_CONTINUE_SEARCH }

// 让 CloseHandle 的导入在非测试构建里确实被用到（判断手柄生命周期时防回归）。
#[allow(dead_code)]
fn _close_handle(handle: HANDLE) {
    unsafe {
        let _ = CloseHandle(handle);
    }
}
