//! 卷枚举：中央「此电脑」与侧栏共用的驱动器快照。
//!
//! 两条硬约束来自 Qt 线（归档缺陷第 0 条）：**枚举 10 个驱动器必须 < 50 ms，
//! 且任何一次磁盘查询都不能阻塞 UI**。所以这里刻意拆成两层：
//!
//! 1. 快速层（`list_fast`）：`GetLogicalDrives` + `GetDriveTypeW`，不碰设备，
//!    实测 < 1 ms，UI 首帧就能把盘符列出来；
//! 2. 卷层（`enumerate`）：`GetVolumeInformationW` + `GetDiskFreeSpaceExW`，
//!    这一步**真的会碰设备** —— 空光驱、掉线的网络映射、未格式化的 U 盘都可能
//!    卡上几秒。因此它只在后台线程跑（`spawn_refresh`），UI 读缓存（`cached`），
//!    失败项标"不可用"而不是让界面等着。
//!
//! 这里不做任何显示名模板：标题、占用比、配色阈值都由 bosun-ui 决定，
//! 本模块只回答"这块卷是什么、多大、还剩多少"。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_CONNECTION_UNAVAIL, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_READY,
    ERROR_NO_MEDIA_IN_DRIVE, NO_ERROR,
};
use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};

/// 卷类型。取值来自 winbase.h 的 DRIVE_* 宏。
///
/// windows crate 把这几条放在了 `Win32_System_WindowsProgramming` 特性下；为了一个
/// 六值枚举多编译一整块特性不划算（整份 windows crate 要重编数分钟），这里按头文件
/// 的字面值复述，并在 `DriveKind::of` 里做唯一一次映射。
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

/// 补查不一定会发设备通知的变化，例如网络映射、盘符别名与容量变化。
const CACHE_TTL: Duration = Duration::from_secs(4);
static DEVICE_REVISION: AtomicU64 = AtomicU64::new(0);
static LOCAL_REFRESHING: AtomicBool = AtomicBool::new(false);
static REMOTE_REFRESHING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Remote,
    CdRom,
    RamDisk,
    Unknown,
}

impl DriveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Removable => "removable",
            Self::Remote => "remote",
            Self::CdRom => "cdrom",
            Self::RamDisk => "ram",
            Self::Unknown => "unknown",
        }
    }

    /// 中文类型名：界面上"网络驱动器 (Z:)"比"remote (Z:)"有用。
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed => "本地磁盘",
            Self::Removable => "可移动磁盘",
            Self::Remote => "网络驱动器",
            Self::CdRom => "光盘驱动器",
            Self::RamDisk => "内存盘",
            Self::Unknown => "未知设备",
        }
    }

    fn of(raw: u32) -> Self {
        match raw {
            DRIVE_FIXED => Self::Fixed,
            DRIVE_REMOVABLE => Self::Removable,
            DRIVE_REMOTE => Self::Remote,
            DRIVE_CDROM => Self::CdRom,
            DRIVE_RAMDISK => Self::RamDisk,
            // DRIVE_UNKNOWN(0) / DRIVE_NO_ROOT_DIR(1)：路径都不成立，后面不会有卷信息。
            _ => Self::Unknown,
        }
    }
}

/// 一块卷的可用状态。为什么不用 Option<u64>：界面上三种状态要显示三种文案
/// （正常 / 请插入磁盘 / 不可用），挤进一个 Option 就把"没有介质"和"查询失败"混成一样了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveState {
    Loading,
    /// 卷信息读到了。
    Ready,
    /// 设备在，但没介质（空光驱 / 读卡器空槽）。
    NoMedia,
    /// 有盘符但查询失败（掉线的网络映射、权限不足、未格式化）。
    Unavailable,
}

impl DriveState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::NoMedia => "nomedia",
            Self::Unavailable => "unavailable",
        }
    }
}

/// 一块驱动器。`total == 0` 表示容量未知，不是"容量为 0"。
#[derive(Debug, Clone, PartialEq)]
pub struct DriveInfo {
    /// 盘符，如 `C`。
    pub letter: char,
    /// 根路径，如 `C:\`。导航到驱动器就用它。
    pub root: String,
    pub kind: DriveKind,
    pub network_path: Option<String>,
    /// 卷标（可能为空：未命名卷）。
    pub label: String,
    /// 文件系统名（NTFS / exFAT / …；查询失败为空）。
    pub file_system: String,
    /// 同一盘符重新插入另一卷时，用来区分旧图标与旧目录树。
    pub volume_serial: Option<u32>,
    /// 总字节数；0 = 未知。
    pub total: u64,
    /// 剩余可用字节；0 = 未知。
    pub free: u64,
    pub state: DriveState,
    /// 失败原因（Win32 错误码），成功时为空。
    pub note: String,
}

impl DriveInfo {
    fn pending(letter: char, kind: DriveKind) -> Self {
        Self {
            letter,
            root: format!("{letter}:\\"),
            kind,
            network_path: None,
            label: String::new(),
            file_system: String::new(),
            volume_serial: None,
            total: 0,
            free: 0,
            state: DriveState::Loading,
            note: String::new(),
        }
    }

    pub fn is_visible(&self) -> bool {
        self.state != DriveState::NoMedia
            && !(self.state == DriveState::Loading && matches!(self.kind, DriveKind::Removable | DriveKind::CdRom))
    }

    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// 占用比（0.0–1.0）。容量未知时 None —— 调用方必须显示 "—" 而不是画一条满格红条。
    pub fn used_ratio(&self) -> Option<f32> {
        if self.total == 0 {
            return None;
        }
        Some((self.used() as f64 / self.total as f64).clamp(0.0, 1.0) as f32)
    }

    /// 界面标题：有卷标用卷标，没有用类型名。与资源管理器的"本地磁盘 (C:)"一致。
    pub fn title(&self) -> String {
        let base = if self.label.trim().is_empty() {
            self.kind.label().to_string()
        } else {
            self.label.trim().to_string()
        };
        format!("{base} ({}:)", self.letter)
    }
}

/// 一次枚举的结果。两个耗时分开记：`list_ms` 是"盘符列出来"的耗时（< 50 ms 的判据），
/// `volume_ms` 是"卷信息补齐"的耗时（碰设备，可能上百毫秒甚至更久）。
#[derive(Debug, Clone)]
pub struct DriveSnapshot {
    pub drives: Vec<DriveInfo>,
    pub list_ms: u64,
    pub volume_ms: u64,
    /// 生成时刻（Unix ms），探针据此判断新旧。
    pub generated_ms: u64,
}

/// 快速层：只要盘符与类型，不碰卷信息。
///
/// 返回 `(盘符, 类型)`，按盘符升序 —— 顺序必须稳定，否则界面会因为 GetLogicalDrives
/// 的位序变化而跳动。
pub fn list_fast() -> Vec<(char, DriveKind)> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::with_capacity(26);
    for index in 0..26u32 {
        if mask & (1 << index) == 0 {
            continue;
        }
        let letter = (b'A' + index as u8) as char;
        let root = format!("{letter}:\\");
        let wide = wide(&root);
        let kind = DriveKind::of(unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) });
        out.push((letter, kind));
    }
    out
}

/// 完整枚举：快速层 + 卷层。**会碰设备**，不要在主线程调用（见模块头）。
pub fn enumerate() -> DriveSnapshot {
    let started = Instant::now();
    let stubs = list_fast();
    let list_ms = started.elapsed().as_millis() as u64;

    let volume_started = Instant::now();
    let drives = stubs
        .into_iter()
        .map(|(letter, kind)| query_volume(letter, kind))
        .collect();
    let volume_ms = volume_started.elapsed().as_millis() as u64;

    DriveSnapshot {
        drives,
        list_ms,
        volume_ms,
        generated_ms: now_ms(),
    }
}

struct Cache {
    snapshot: DriveSnapshot,
    at: Instant,
    device_revision: u64,
    drive_mask: u32,
}

fn cache() -> &'static Mutex<Option<Cache>> {
    static CACHE: OnceLock<Mutex<Option<Cache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// 缓存代次：UI 只比一个 u64 就知道"后台刷新有没有新结果"，不必每帧 clone 整份快照。
fn generation() -> &'static AtomicU64 {
    static GENERATION: AtomicU64 = AtomicU64::new(0);
    &GENERATION
}

/// 窗口消息只标记变化，不在窗口过程内查询盘符或等待设备。
pub(crate) fn device_changed() {
    DEVICE_REVISION.fetch_add(1, Ordering::Relaxed);
}

/// 读缓存（**不看有效期**）。UI 用这个：宁可显示 5 秒前的容量，也不在主线程碰设备。
pub fn cached() -> Option<DriveSnapshot> {
    cache()
        .lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|entry| entry.snapshot.clone())
}

/// 缓存代次（每次写入缓存 +1）。
pub fn cache_generation() -> u64 {
    generation().load(Ordering::Relaxed)
}

/// 取快照：缓存有效就复用，过期就现枚举（会碰设备 —— 只有探针与后台线程该用它）。
pub fn snapshot() -> DriveSnapshot {
    {
        let guard = cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = guard.as_ref() {
            if entry.device_revision == DEVICE_REVISION.load(Ordering::Relaxed)
                && entry.at.elapsed() < CACHE_TTL
            {
                return entry.snapshot.clone();
            }
        }
    }
    refresh()
}

/// 强制重算一次并写缓存。
pub fn refresh() -> DriveSnapshot {
    let started = Instant::now();
    let revision = DEVICE_REVISION.load(Ordering::Relaxed);
    let snapshot = enumerate();
    store(snapshot.clone(), revision, started);
    snapshot
}

/// 系统通知总是刷新。显示驱动器时也检查盘符位图：GetLogicalDrives 不访问卷，
/// 能发现 SUBST 等不广播的增删，容量等需要访问卷的数据仍按有效期补查。
pub fn refresh_if_needed(visible: bool) {
    let mask = if visible { unsafe { GetLogicalDrives() } } else { 0 };
    let needs_refresh = match cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref() {
        Some(entry) => entry.device_revision != DEVICE_REVISION.load(Ordering::Relaxed)
            || (mask != 0 && mask != entry.drive_mask)
            || (visible && entry.at.elapsed() >= CACHE_TTL),
        None => true,
    };
    if needs_refresh {
        spawn_refresh();
    }
}

fn store(snapshot: DriveSnapshot, revision: u64, started: Instant) {
    let mut guard = cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if revision != DEVICE_REVISION.load(Ordering::Relaxed)
        || guard.as_ref().is_some_and(|entry| entry.at > started)
    {
        return;
    }
    let drive_mask = snapshot.drives.iter().fold(0, |mask, drive| {
        // 盘符理论上只来自 A–Z；校验后再移位，避免异常字母在持锁时 panic。
        let bit = (drive.letter as u32)
            .checked_sub('A' as u32)
            .and_then(|index| 1u32.checked_shl(index))
            .unwrap_or(0);
        mask | bit
    });
    *guard = Some(Cache {
        snapshot,
        at: started,
        device_revision: revision,
        drive_mask,
    });
    generation().fetch_add(1, Ordering::Relaxed);
}

fn publish_volume(drive: DriveInfo, revision: u64, started: Instant) {
    let mut guard = cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(entry) = guard.as_mut().filter(|entry| {
        entry.device_revision == revision && revision == DEVICE_REVISION.load(Ordering::Relaxed)
    }) else {
        return;
    };
    let Some(current) = entry.snapshot.drives.iter_mut().find(|current| {
        current.letter == drive.letter && current.kind == drive.kind
    }) else {
        return;
    };
    if *current != drive {
        *current = drive;
        entry.snapshot.volume_ms = started.elapsed().as_millis() as u64;
        entry.snapshot.generated_ms = now_ms();
        generation().fetch_add(1, Ordering::Relaxed);
    }
}

fn spawn_remote_refresh(letters: Vec<char>, revision: u64) {
    if letters.is_empty() || REMOTE_REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new().name("bosun-network-drives".into()).spawn(move || {
        lower_priority();
        let started = Instant::now();
        for letter in letters {
            if revision != DEVICE_REVISION.load(Ordering::Relaxed) {
                break;
            }
            publish_volume(query_volume(letter, DriveKind::Remote), revision, started);
        }
        REMOTE_REFRESHING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        REMOTE_REFRESHING.store(false, Ordering::SeqCst);
    }
}

/// 同步发布盘符，再分别查本地卷与网络卷。掉线的映射不能挡住下一次插拔。
pub fn spawn_refresh() {
    if LOCAL_REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new().name("bosun-drives".into()).spawn(|| {
        lower_priority();
        let revision = DEVICE_REVISION.load(Ordering::Relaxed);
        let started = Instant::now();
        let previous = cached();
        let stubs = list_fast();
        let drives = stubs.iter().map(|&(letter, kind)| {
            previous.as_ref()
                .and_then(|snapshot| snapshot.drives.iter().find(|d| d.letter == letter && d.kind == kind))
                .cloned()
                .unwrap_or_else(|| DriveInfo::pending(letter, kind))
        }).collect();
        store(DriveSnapshot {
            drives,
            list_ms: started.elapsed().as_millis() as u64,
            volume_ms: 0,
            generated_ms: now_ms(),
        }, revision, started);

        spawn_remote_refresh(stubs.iter().filter_map(|&(letter, kind)| {
            (kind == DriveKind::Remote).then_some(letter)
        }).collect(), revision);
        let started = Instant::now();
        for (letter, kind) in stubs {
            if revision != DEVICE_REVISION.load(Ordering::Relaxed) {
                break;
            }
            if kind != DriveKind::Remote {
                publish_volume(query_volume(letter, kind), revision, started);
            }
        }
        LOCAL_REFRESHING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        LOCAL_REFRESHING.store(false, Ordering::SeqCst);
    }
}

fn missing_media(kind: DriveKind, code: u32) -> bool {
    // 部分空读卡槽会返回 INVALID_PARAMETER；同样的错误在固定盘上仍算查询失败。
    matches!(kind, DriveKind::Removable | DriveKind::CdRom)
        && [ERROR_NOT_READY, ERROR_NO_MEDIA_IN_DRIVE, ERROR_INVALID_PARAMETER]
            .iter().any(|error| error.0 == code)
}

fn query_volume(letter: char, kind: DriveKind) -> DriveInfo {
    let mut drive = DriveInfo::pending(letter, kind);
    drive.state = DriveState::Unavailable;
    if kind == DriveKind::Remote {
        drive.network_path = mapped_path(letter);
    }
    if matches!(kind, DriveKind::Unknown) {
        drive.note = "盘符无根目录".to_string();
        return drive;
    }

    let wide = wide(&drive.root);
    let mut label = [0u16; 128];
    let mut file_system = [0u16; 64];
    let mut serial = 0u32;
    let mut max_component = 0u32;
    let mut flags = 0u32;
    let volume = unsafe {
        GetVolumeInformationW(
            PCWSTR(wide.as_ptr()),
            Some(&mut label[..]),
            Some(&mut serial),
            Some(&mut max_component),
            Some(&mut flags),
            Some(&mut file_system[..]),
        )
    };
    match volume {
        Ok(()) => {
            drive.label = trim_nul(&label);
            if kind == DriveKind::Remote {
                if let Some(label) = network_display_label(&drive.root, letter) {
                    drive.label = label;
                }
            }
            drive.file_system = trim_nul(&file_system);
            drive.volume_serial = Some(serial);
            drive.state = DriveState::Ready;
        }
        Err(err) => {
            let code = win32_code(err.code().0);
            drive.note = format!("GetVolumeInformationW 0x{code:08X}");
            drive.state = if missing_media(kind, code) {
                DriveState::NoMedia
            } else {
                DriveState::Unavailable
            };
            return drive;
        }
    }

    let mut free_to_caller = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    let free = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_to_caller),
            Some(&mut total),
            Some(&mut total_free),
        )
    };
    match free {
        Ok(()) => {
            drive.total = total;
            // 剩余空间用"给调用者的可用量"：有配额时它与资源管理器显示的数字一致。
            drive.free = free_to_caller.min(total);
        }
        Err(err) => {
            let code = win32_code(err.code().0);
            drive.state = if missing_media(kind, code) {
                drive.volume_serial = None;
                DriveState::NoMedia
            } else {
                DriveState::Unavailable
            };
            drive.note = format!("GetDiskFreeSpaceExW 0x{code:08X}");
        }
    }
    drive
}

fn network_display_label(root: &str, letter: char) -> Option<String> {
    use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_DISPLAYNAME, SHGetFileInfoW};
    let path = wide(root);
    let mut info = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(PCWSTR(path.as_ptr()), Default::default(), Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_DISPLAYNAME)
    };
    if result == 0 {
        return None;
    }
    let name = trim_nul(&info.szDisplayName);
    let suffix = format!(" ({letter}:)");
    let prefix = format!("({letter}:) ");
    name.strip_suffix(&suffix).or_else(|| name.strip_prefix(&prefix))
        .filter(|label| !label.is_empty()).map(str::to_owned)
}

fn mapped_path(letter: char) -> Option<String> {
    let local = wide(&format!("{letter}:"));
    let mut remote = vec![0u16; 260];
    loop {
        let mut length = remote.len() as u32;
        let result = unsafe {
            WNetGetConnectionW(PCWSTR(local.as_ptr()), Some(PWSTR(remote.as_mut_ptr())), &mut length)
        };
        if result == ERROR_MORE_DATA && length as usize > remote.len() {
            remote.resize(length as usize, 0);
            continue;
        }
        if result == NO_ERROR || result == ERROR_CONNECTION_UNAVAIL {
            let path = trim_nul(&remote);
            return (!path.is_empty()).then_some(path);
        }
        return None;
    }
}

/// Windows owns the dialog and its data-loss confirmation.
pub fn show_format_dialog(owner: isize, letter: char) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{SHFMT_ERROR, SHFMT_ID_DEFAULT, SHFMT_NOFORMAT, SHFMT_OPT, SHFormatDrive};
    let Some(index) = (letter as u32).checked_sub('A' as u32).filter(|index| *index < 26) else {
        return Err("无效的盘符".into());
    };
    let result = unsafe { SHFormatDrive(HWND(owner as *mut _), index, SHFMT_ID_DEFAULT, SHFMT_OPT(0)) };
    if result == SHFMT_ERROR.0 || result == SHFMT_NOFORMAT.0 {
        Err(format!("Windows 无法格式化 {letter}:"))
    } else {
        Ok(())
    }
}

pub fn disconnect_network_drive(owner: isize, letter: char) -> Result<(), String> {
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::NetworkManagement::WNet::{
        DISC_NO_FORCE, DISC_UPDATE_PROFILE, DISCDLGSTRUCTW, WNetDisconnectDialog1W,
    };
    let mut local = wide(&format!("{letter}:"));
    let params = DISCDLGSTRUCTW {
        cbStructure: std::mem::size_of::<DISCDLGSTRUCTW>() as u32,
        hwndOwner: HWND(owner as *mut _),
        lpLocalName: PWSTR(local.as_mut_ptr()),
        dwFlags: DISC_UPDATE_PROFILE | DISC_NO_FORCE,
        ..Default::default()
    };
    let result = unsafe { WNetDisconnectDialog1W(&params) };
    if result == NO_ERROR || result == ERROR_CANCELLED || result.0 == u32::MAX {
        Ok(())
    } else {
        Err(format!("无法断开 {letter}:（Windows 错误 {}）", result.0))
    }
}

pub fn map_network_drive(owner: isize) -> Result<bool, String> {
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::NetworkManagement::WNet::{RESOURCETYPE_DISK, WNetConnectionDialog};

    let result = unsafe { WNetConnectionDialog(HWND(owner as *mut _), RESOURCETYPE_DISK.0) };
    if result == NO_ERROR {
        device_changed();
        Ok(true)
    } else if result == ERROR_CANCELLED || result.0 == u32::MAX {
        Ok(false)
    } else {
        Err(format!("无法映射网络驱动器（Windows 错误 {}）", result.0))
    }
}

/// HRESULT → Win32 错误码。
///
/// windows crate 把 Win32 错误包成 HRESULT_FROM_WIN32(x)，低 16 位就是原始代码；
/// 高位不是 `0x8007` 时原样返回（少量 API 会返回别处的 HRESULT）。
fn win32_code(code: i32) -> u32 {
    let raw = code as u32;
    if raw & 0xFFFF_0000 == 0x8007_0000 {
        raw & 0xFFFF
    } else {
        raw
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|diff| diff.as_millis() as u64)
        .unwrap_or(0)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn trim_nul(buffer: &[u16]) -> String {
    let len = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len]).trim().to_string()
}

/// 后台线程降优先级（BelowNormal）。失败不致命：优先级只是"别抢用户 CPU"的礼貌。
fn lower_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_media_slots_stay_hidden_until_their_state_is_known() {
        let mut drive = DriveInfo::pending('F', DriveKind::Removable);
        assert!(!drive.is_visible());
        assert!(missing_media(drive.kind, ERROR_NO_MEDIA_IN_DRIVE.0));
        assert!(!missing_media(DriveKind::Fixed, ERROR_NOT_READY.0));

        drive.state = DriveState::NoMedia;
        assert!(!drive.is_visible());
        drive.state = DriveState::Ready;
        assert!(drive.is_visible());
        drive.state = DriveState::Unavailable;
        assert!(drive.is_visible(), "格式化失败等异常不能当成空槽");
    }
}
