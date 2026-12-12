//! 已知文件夹（M3b）：左侧栏"快速访问"里的桌面/下载/文档/图片/音乐/视频。
//!
//! 为什么必须问 Shell 而不是拼 %USERPROFILE%：这些目录会被 OneDrive 重定向、
//! 会被组策略改到别的盘、中文系统上还会本地化成"桌面"这种显示名。
//! `SHGetKnownFolderPath` 是唯一可靠的答案来源（与资源管理器同一份注册表状态）。
//!
//! 缺失的目录直接跳过：精简过系统的机器上没有"音乐"是常态，不该因此空掉整段。

use windows::core::PWSTR;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
};

/// 快速访问里的一项。`key` 用于持久化与探针断言（与界面语言无关）。
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub key: &'static str,
    pub label: &'static str,
    /// 规范化以后的完整路径。
    pub path: String,
}

/// 六个标准目录，顺序即界面顺序。
const KNOWN: [(&str, &str, &windows::core::GUID); 6] = [
    ("desktop", "桌面", &FOLDERID_Desktop),
    ("downloads", "下载", &FOLDERID_Downloads),
    ("documents", "文档", &FOLDERID_Documents),
    ("pictures", "图片", &FOLDERID_Pictures),
    ("music", "音乐", &FOLDERID_Music),
    ("videos", "视频", &FOLDERID_Videos),
];

/// 解析六个标准目录（不存在的跳过）。
pub fn quick_access() -> Vec<Place> {
    ensure_com();
    KNOWN
        .iter()
        .filter_map(|(key, label, guid)| {
            known_folder(**guid).map(|path| Place {
                key,
                label,
                path,
            })
        })
        .collect()
}

/// 单个已知文件夹 → 规范化路径。
pub fn known_folder(guid: windows::core::GUID) -> Option<String> {
    // KF_FLAG_DEFAULT：不要求创建、不要求物理存在性校验。
    let raw: PWSTR = unsafe { SHGetKnownFolderPath(&guid, KF_FLAG_DEFAULT, None) }.ok()?;
    if raw.is_null() {
        return None;
    }
    let text = unsafe { raw.to_string() }.ok()?;
    unsafe { CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void)) };
    if text.trim().is_empty() {
        return None;
    }
    Some(bosun_core::normalize_path(&text))
}

/// 本进程里只初始化一次 COM。
///
/// 失败一律忽略：SHGetKnownFolderPath 在 MTA 下也能工作，RPC_E_CHANGED_MODE
/// 说明线程已被初始化成别的 apartment（GPUI 主线程是 STA），那正是我们想要的。
fn ensure_com() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    });
}

/// 给探针与状态栏用的窄接口：只要"键 → 路径"，不含显示名。
pub fn quick_access_map() -> Vec<(&'static str, String)> {
    quick_access()
        .into_iter()
        .map(|place| (place.key, place.path))
        .collect()
}
