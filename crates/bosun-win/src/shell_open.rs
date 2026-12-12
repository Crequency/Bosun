//! 用系统默认程序打开文件 / 在资源管理器里定位文件。
//!
//! 只给预览页的 `webCommand` 用：页面发回 `open` / `reveal` 时，
//! 宿主替它做这两件事。为什么不让页面直接 `window.open`：WebView2 的导航策略
//! 会把 `file://` 拦下，而且"用哪个程序打开"本来就该由 Shell 决定。

use windows::core::PCWSTR;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// 用系统默认关联程序打开一个路径。
pub fn open(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("open: 路径为空".to_string());
    }
    if !std::path::Path::new(path).exists() {
        return Err(format!("open: 路径不存在 {path}"));
    }
    let path = native(path);
    let verb = wide("open");
    let file = wide(&path);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 的约定：返回值 <= 32 表示失败（不是 HRESULT）。
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!("ShellExecuteW(open) 失败，返回值 {code}"));
    }
    Ok(())
}

/// 在资源管理器里定位（选中）一个文件。
pub fn reveal(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("reveal: 路径为空".to_string());
    }
    if !std::path::Path::new(path).exists() {
        return Err(format!("reveal: 路径不存在 {path}"));
    }
    let path = native(path);
    // explorer 的 /select, 只认一条参数，路径带空格时不能靠 Command 的自动加引号
    // （它会把 "/select,C:\a b\x.txt" 拆成两个参数），整条自己拼好。
    std::process::Command::new("explorer.exe")
        .arg(format!("/select,{path}"))
        .spawn()
        .map_err(|err| format!("explorer /select 启动失败: {err}"))?;
    Ok(())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 统一成 Win32 路径（正斜杠 → 反斜杠）。
///
/// 探针/页面传进来的路径可能是正斜杠（D:/Temp/x）：ShellExecuteW 大多能忍，
/// explorer /select, 不行，会把它当两个参数或定位失败。
fn native(path: &str) -> String {
    path.trim().replace('/', "\\")
}
