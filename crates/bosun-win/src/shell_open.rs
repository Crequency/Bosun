//! 用系统默认程序打开文件 / 在资源管理器里定位文件。
use windows::core::PCWSTR;
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// 用系统默认关联程序打开一个路径。
pub fn open(path: &str) -> Result<(), String> {
    if path.trim().is_empty() || path.contains('\0') {
        return Err("路径为空或含无效字符".to_string());
    }
    let path = path.replace('/', "\\");
    std::fs::metadata(&path).map_err(|err| format!("无法访问 {path}：{err}"))?;
    let verb = wide("open");
    let file = wide(&path);
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
        .ok().map_err(|err| format!("无法初始化 Windows Shell：{err}"))?;
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // 打开线程完成后即退出，必须等 Shell 处理完关联和 DDE 请求。
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let result = unsafe { ShellExecuteExW(&mut launch) };
    unsafe { CoUninitialize() };
    result.map_err(|err| format!("无法用默认应用打开 {path}：{err}"))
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
