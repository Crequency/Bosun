//! 看门狗进程侧的 Win32 封装：单实例互斥量、等待被观察进程、原生 TaskDialog、
//! 打开日志目录、校验并启动安全的重启目标。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, HANDLE, HWND, WIN32_ERROR, ERROR_ALREADY_EXISTS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateMutexW, GetExitCodeProcess, OpenProcess, WaitForSingleObject, INFINITE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Controls::{
    TaskDialogIndirect, TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION,
    TDF_SIZE_TO_CONTENT, TD_ERROR_ICON,
};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 同一个被观察 PID 只允许一个看门狗：`Local\BosunWatchdog-<pid>`。
/// `Ok(None)` 表示另一个实例已经持有该名字（当前进程应立刻退出）。
pub fn acquire_single_instance(parent_pid: u32) -> Result<Option<HANDLE>, String> {
    let name = wide(&format!("Local\\BosunWatchdog-{parent_pid}"));
    unsafe {
        SetLastError(WIN32_ERROR(0));
        match CreateMutexW(None, true, PCWSTR(name.as_ptr())) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    Ok(None)
                } else {
                    Ok(Some(handle))
                }
            }
            Err(error) => Err(format!("CreateMutexW: {error}")),
        }
    }
}

/// 打开的进程句柄；Drop 时关闭。
pub struct WatchedProcess(HANDLE);

impl WatchedProcess {
    pub fn open(pid: u32) -> Result<Self, String> {
        let handle = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }
        .map_err(|error| format!("OpenProcess({pid}): {error}"))?;
        Ok(Self(handle))
    }

    /// 阻塞等目标进程退出并取退出码。等待失败返回 None。
    pub fn wait_and_exit_code(&self) -> Option<u32> {
        unsafe {
            let wait = WaitForSingleObject(self.0, INFINITE);
            if wait.0 != 0 {
                return None;
            }
            let mut code = 0u32;
            if GetExitCodeProcess(self.0, &mut code).is_ok() {
                Some(code)
            } else {
                None
            }
        }
    }
}

impl Drop for WatchedProcess {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// 重启目标必须由看门狗从自身位置确认：发布版是同目录的 `bosun.exe`，debug 版是
/// `bosun-dev.exe`，并 `canonicalize` 后逐项比对；**绝不**从崩溃报告或日志内容里读取任何路径。
/// `--test-mode` 只允许测试传入任意可执行文件（需要显式命令行开关，生产启动不传）。
fn restart_exe_name() -> &'static str {
    if cfg!(debug_assertions) { "bosun-dev.exe" } else { "bosun.exe" }
}

pub fn validate_restart_exe(candidate: Option<&Path>, test_mode: bool) -> Option<PathBuf> {
    let current = fs::canonicalize(std::env::current_exe().ok()?).ok()?;
    let own_dir = current.parent()?;
    let wanted = match candidate {
        Some(path) => fs::canonicalize(path).ok()?,
        None => fs::canonicalize(own_dir.join(restart_exe_name())).ok()?,
    };
    if !wanted.is_file() {
        return None;
    }
    if test_mode {
        return Some(wanted);
    }
    let same_dir = wanted.parent() == Some(own_dir);
    let name_ok = wanted
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(restart_exe_name()));
    (same_dir && name_ok).then_some(wanted)
}

/// 启动新的 Bosun 实例，不等待它退出；stdout/stderr 不继承终端。
pub fn spawn_restart(exe: &Path) -> Result<(), String> {
    let mut command = Command::new(exe);
    if let Some(parent) = exe.parent() {
        command.current_dir(parent);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
        .map(|child| { drop(child); })
        .map_err(|error| format!("无法启动 {}：{error}", exe.file_name().unwrap_or_default().to_string_lossy()))
}

/// 用资源管理器打开日志目录（路径由看门狗自己按 dataDir/logs 构造）。
pub fn open_logs_folder(logs_dir: &Path) -> bool {
    let _ = fs::create_dir_all(logs_dir);
    Command::new("explorer.exe")
        .arg(logs_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogAction {
    Restart,
    OpenLogs,
    Exit,
}

/// 原生 TaskDialogIndirect（comctl32 v6 由 build.rs 的 manifest 保证）。
/// 按钮：重新启动（额度不足时不出现）/ 打开日志 / 退出；关闭窗口或 Esc = 退出。
pub fn show_crash_dialog(
    exit_code: u32,
    report_path: &Path,
    logs_dir: &Path,
    version: &str,
    can_restart: bool,
    restart_limit: usize,
    restart_window_secs: u64,
) -> DialogAction {
    let title = wide("Bosun 意外退出");
    let instruction = if can_restart {
        wide("Bosun 意外退出")
    } else {
        wide("Bosun 连续崩溃，已暂停自动重启")
    };
    let mut content = format!(
        "退出码：{}（{}）\n版本：{}\n崩溃报告：{}\n日志目录：{}",
        crate::util::hex_u32(exit_code),
        exit_code,
        version,
        report_path.display(),
        logs_dir.display()
    );
    if !can_restart {
        content.push_str(&format!(
            "\n\n最近 {} 秒内已重启 {} 次，达到上限。请先查看日志/报告，稍后再从开始菜单启动 Bosun。",
            restart_window_secs, restart_limit
        ));
    }
    let content = wide(&content);
    let restart_text = wide("重新启动 Bosun");
    let logs_text = wide("打开日志");
    let exit_text = wide("退出");

    let mut buttons: Vec<TASKDIALOG_BUTTON> = Vec::new();
    if can_restart {
        buttons.push(TASKDIALOG_BUTTON { nButtonID: 101, pszButtonText: PCWSTR(restart_text.as_ptr()) });
    }
    buttons.push(TASKDIALOG_BUTTON { nButtonID: 102, pszButtonText: PCWSTR(logs_text.as_ptr()) });
    buttons.push(TASKDIALOG_BUTTON { nButtonID: 103, pszButtonText: PCWSTR(exit_text.as_ptr()) });

    let mut config = TASKDIALOGCONFIG::default();
    config.cbSize = std::mem::size_of::<TASKDIALOGCONFIG>() as u32;
    config.hwndParent = HWND::default();
    if let Ok(module) = unsafe { GetModuleHandleW(None) } {
        config.hInstance = windows::Win32::Foundation::HINSTANCE(module.0);
    }
    config.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    config.pszWindowTitle = PCWSTR(title.as_ptr());
    config.Anonymous1.pszMainIcon = TD_ERROR_ICON;
    config.pszMainInstruction = PCWSTR(instruction.as_ptr());
    config.pszContent = PCWSTR(content.as_ptr());
    config.cButtons = buttons.len() as u32;
    config.pButtons = buttons.as_ptr();
    config.nDefaultButton = if can_restart { 101 } else { 102 };
    config.pfCallback = None;

    let mut pressed = 0i32;
    let result = unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) };
    match result {
        Ok(()) => match pressed {
            101 if can_restart => DialogAction::Restart,
            102 => DialogAction::OpenLogs,
            _ => DialogAction::Exit,
        },
        Err(_) => {
            // comctl32 v6 不可用时的兜底：至少不能静默吞掉崩溃。
            let fallback = wide(&format!(
                "Bosun 意外退出（退出码 {}）\n\n报告：{}\n日志目录：{}",
                crate::util::hex_u32(exit_code),
                report_path.display(),
                logs_dir.display()
            ));
            unsafe {
                MessageBoxW(None, PCWSTR(fallback.as_ptr()), PCWSTR(title.as_ptr()), MB_ICONERROR | MB_OK);
            }
            DialogAction::Exit
        }
    }
}

/// 重启失败、或 TaskDialog 不可用时的简单错误框。
pub fn show_error_dialog(message: &str) {
    let text = wide(message);
    let title = wide("Bosun 意外退出");
    unsafe {
        MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_ICONERROR | MB_OK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_target_rejects_non_sibling_in_production() {
        // 生产模式：即便显式传入别的 exe 也不允许（只有 --test-mode 放开）。
        let candidate = if cfg!(windows) { Some(Path::new(r"C:\Windows\System32\cmd.exe")) } else { None };
        let got = validate_restart_exe(candidate, false);
        // 当前测试可执行文件不叫重启目标名且不在同目录，因此必然拒绝。
        assert!(got.is_none(), "unexpected safe target: {got:?}");
        // 不存在的候选/默认目标也不返回路径。
        assert!(validate_restart_exe(Some(Path::new(r"C:\definitely-missing\evil.exe")), false).is_none());
    }

    #[test]
    fn test_mode_only_accepts_existing_files() {
        let exe = std::env::current_exe().unwrap();
        let got = validate_restart_exe(Some(&exe), true);
        assert!(got.is_some());
        assert!(validate_restart_exe(Some(Path::new(r"C:\definitely-missing\x.exe")), true).is_none());
    }

    #[test]
    fn single_instance_mutex_is_exclusive_for_same_pid() {
        let pid = std::process::id();
        let first = acquire_single_instance(pid).unwrap();
        assert!(first.is_some());
        let second = acquire_single_instance(pid).unwrap();
        assert!(second.is_none());
        if let Some(handle) = first { unsafe { let _ = CloseHandle(handle); } }
    }
}
