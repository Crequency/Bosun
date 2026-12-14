//! 卷枚举（M3b）：左侧栏"此电脑"视图的数据源。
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
use windows::Win32::Foundation::{ERROR_CONNECTION_UNAVAIL, ERROR_MORE_DATA, NO_ERROR};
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

/// ERROR_NOT_READY，来自 winerror.h：设备在但没有介质（空光驱 / 空读卡器）。
const ERROR_NOT_READY: u32 = 21;
/// ERROR_INVALID_PARAMETER（87）：部分读卡器/光驱在无介质时返回它而不是 21。
/// 资源管理器把这两种都显示成"设备在、没有介质"，我们也一样。
const ERROR_INVALID_PARAMETER: u32 = 87;

/// 缓存有效期：插拔 U 盘、右键"弹出"都会改变卷状态。
/// 4 秒足够让"点开此电脑"看到新数据，又不会每帧去碰设备。
const CACHE_TTL: Duration = Duration::from_secs(4);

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
            total: 0,
            free: 0,
            state: DriveState::Loading,
            note: String::new(),
        }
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

/// 后台刷新是否在跑。没有它，UI 每次重绘都可能再起一个线程去碰同一批设备。
fn refreshing() -> &'static AtomicBool {
    static REFRESHING: AtomicBool = AtomicBool::new(false);
    &REFRESHING
}

/// 读缓存（**不看有效期**）。UI 用这个：宁可显示 5 秒前的容量，也不在主线程碰设备。
pub fn cached() -> Option<DriveSnapshot> {
    cache()
        .lock()
        .expect("drives cache poisoned")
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
        let guard = cache().lock().expect("drives cache poisoned");
        if let Some(entry) = guard.as_ref() {
            if entry.at.elapsed() < CACHE_TTL {
                return entry.snapshot.clone();
            }
        }
    }
    refresh()
}

/// 强制重算一次并写缓存。
pub fn refresh() -> DriveSnapshot {
    let snapshot = enumerate();
    store(snapshot.clone());
    snapshot
}

/// 卷信息过期了没有（UI 据此决定要不要再叫一次后台刷新）。
pub fn stale() -> bool {
    match cache().lock().expect("drives cache poisoned").as_ref() {
        Some(entry) => entry.at.elapsed() >= CACHE_TTL,
        None => true,
    }
}

fn store(snapshot: DriveSnapshot) {
    *cache().lock().expect("drives cache poisoned") = Some(Cache {
        snapshot,
        at: Instant::now(),
    });
    generation().fetch_add(1, Ordering::Relaxed);
}

/// 起一个后台线程补卷信息（已有线程在跑就直接返回）。
///
/// 线程优先级降到 BelowNormal，与 M2a 的图标线程同一取舍：枚举卷是"顺手干的活"，
/// 不该和用户正在用的程序抢 CPU。
pub fn spawn_refresh() {
    if refreshing().swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("bosun-drives".to_string())
        .spawn(|| {
            lower_priority();
            let started = Instant::now();
            let previous = cached();
            let mut snapshot = DriveSnapshot {
                drives: list_fast().into_iter().map(|(letter, kind)| {
                    previous.as_ref()
                        .and_then(|snapshot| snapshot.drives.iter().find(|d| d.letter == letter && d.kind == kind))
                        .cloned()
                        .unwrap_or_else(|| DriveInfo::pending(letter, kind))
                }).collect(),
                list_ms: started.elapsed().as_millis() as u64,
                volume_ms: 0,
                generated_ms: now_ms(),
            };
            store(snapshot.clone());

            // A disconnected mapping can take seconds. Publish local volume results first.
            let mut order: Vec<_> = (0..snapshot.drives.len()).collect();
            order.sort_by_key(|&index| snapshot.drives[index].kind == DriveKind::Remote);
            let started = Instant::now();
            for index in order {
                let drive = &snapshot.drives[index];
                snapshot.drives[index] = query_volume(drive.letter, drive.kind);
                snapshot.volume_ms = started.elapsed().as_millis() as u64;
                snapshot.generated_ms = now_ms();
                store(snapshot.clone());
            }
            refreshing().store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        refreshing().store(false, Ordering::SeqCst);
    }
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
            drive.file_system = trim_nul(&file_system);
            drive.state = DriveState::Ready;
        }
        Err(err) => {
            let code = win32_code(err.code().0);
            drive.note = format!("GetVolumeInformationW 0x{code:08X}");
            // 空光驱/空读卡器在这里失败是正常的，不是故障：单独标出来，
            // 界面显示"请插入磁盘"。只对可移动设备做这个宽容 —— 固定盘返回 87
            // 更可能是真的坏了，那种该显示"不可用"。
            drive.state = if matches!(
                kind,
                DriveKind::Removable | DriveKind::CdRom
            ) && (code == ERROR_NOT_READY || code == ERROR_INVALID_PARAMETER)
            {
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
            drive.state = DriveState::Unavailable;
            drive.note = format!("GetDiskFreeSpaceExW 0x{code:08X}");
        }
    }
    drive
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
