//! 目录项与文件系统枚举。
//!
//! 为什么不用 `std::fs::read_dir`：它在 10 万项目录上要逐项调用
//! `FindNextFileW` 并且每项都做一次 UTF-16→UTF-8 转换 + `DirEntry` 分配，
//! 本机实测比 `FindFirstFileExW(FIND_FIRST_EX_LARGE_FETCH)` 慢一个量级。
//! 这里直接用 Win32：一次内核调用拿回一批 `WIN32_FIND_DATAW`，
//! 属性/时间/大小全部免费，不需要额外 `metadata()`（后者每项一次 syscall）。
//!
//! 长路径：所有枚举路径都先转成 `\\?\` 扩展形式。Windows 的 260 限制只作用于
//! 普通 Win32 路径，扩展前缀绕过它，且不要求注册表 `LongPathsEnabled`。
//!
//! 本模块不持有窗口/COM，只做"把目录读成 `Entry` 列表"，因此能直接被
//! `--self-test` 与单元测试覆盖。

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_BAD_NETPATH, ERROR_FILE_NOT_FOUND,
    ERROR_FILENAME_EXCED_RANGE, ERROR_INVALID_DRIVE, ERROR_INVALID_FUNCTION, ERROR_INVALID_NAME,
    ERROR_NETNAME_DELETED, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND,
    FILETIME, SYSTEMTIME,
};
use windows::Win32::Storage::FileSystem::{
    FileTimeToLocalFileTime, FindClose, FindFirstFileExW, FindNextFileW, GetFileAttributesW,
    FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SYSTEM, FIND_FIRST_EX_LARGE_FETCH, FindExInfoBasic, FindExSearchNameMatch,
    INVALID_FILE_ATTRIBUTES, WIN32_FIND_DATAW,
};
use windows::Win32::System::Time::FileTimeToSystemTime;

/// 一项是目录还是文件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    File,
}

/// 列表里需要灰显/角标的属性位。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileAttrs {
    pub hidden: bool,
    pub system: bool,
    pub readonly: bool,
}

/// 一个目录项。
///
/// `path` 是**显示形态**的完整路径（不带 `\\?\` 前缀）：它要写进会话、要经管道回给探针，
/// 带前缀的路径对人不可读；真正打开/枚举时再由 [`extended_path`] 转成扩展形式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: Box<str>,
    pub path: Box<str>,
    pub kind: EntryKind,
    /// 文件大小；目录固定 0（目录总大小需要递归，M1 不做）。
    pub size: u64,
    /// 最后写入时间，FILETIME 的 100ns 计数。0 表示未知。
    pub modified: u64,
    pub created: u64,
    pub accessed: u64,
    pub attrs: FileAttrs,
    /// 重解析点（符号链接 / junction / 云文件占位）。
    pub is_reparse: bool,
    /// 小写扩展名，不含点；目录为空串。
    pub extension: Box<str>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Directory
    }

    /// 与旧线 `Entry::sizeText` 同口径：目录不显示大小。
    pub fn size_text(&self) -> String {
        if self.is_dir() {
            String::new()
        } else {
            format_size(self.size)
        }
    }

    /// 与旧线 `Entry::typeText` 同口径。
    pub fn type_text(&self) -> String {
        type_text(self.is_dir(), &self.extension)
    }

    pub fn modified_text(&self) -> String {
        format_filetime(self.modified)
    }
}

/// 枚举失败的原因。
///
/// 必须区分"拒绝访问 / 不存在 / 不支持"，因为 UI 对三者的提示与重试策略不同；
/// 只回一个 Win32 错误码会让上层只能弹同一句"打开失败"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryError {
    AccessDenied,
    NotFound,
    NotDirectory,
    Unsupported,
    TooLong,
    Cancelled,
    Win32(u32),
}

impl EntryError {
    pub fn message(&self) -> String {
        match self {
            EntryError::AccessDenied => "拒绝访问".to_string(),
            EntryError::NotFound => "目录不存在".to_string(),
            EntryError::NotDirectory => "不是目录".to_string(),
            EntryError::Unsupported => "不支持的位置".to_string(),
            EntryError::TooLong => "路径过长".to_string(),
            EntryError::Cancelled => "已取消".to_string(),
            EntryError::Win32(code) => format!("枚举失败，错误码 {code}"),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            EntryError::AccessDenied => "access-denied",
            EntryError::NotFound => "not-found",
            EntryError::NotDirectory => "not-directory",
            EntryError::Unsupported => "unsupported",
            EntryError::TooLong => "too-long",
            EntryError::Cancelled => "cancelled",
            EntryError::Win32(_) => "win32",
        }
    }

    fn from_win32(code: u32) -> Self {
        match code {
            0 => EntryError::Win32(0),
            x if x == ERROR_ACCESS_DENIED.0 => EntryError::AccessDenied,
            x if x == ERROR_FILE_NOT_FOUND.0
                || x == ERROR_PATH_NOT_FOUND.0
                || x == ERROR_INVALID_DRIVE.0
                || x == ERROR_BAD_NETPATH.0
                || x == ERROR_NETNAME_DELETED.0 =>
            {
                EntryError::NotFound
            }
            x if x == ERROR_NOT_SUPPORTED.0 || x == ERROR_INVALID_FUNCTION.0 => {
                EntryError::Unsupported
            }
            x if x == ERROR_INVALID_NAME.0 => EntryError::Unsupported,
            x if x == ERROR_FILENAME_EXCED_RANGE.0 => EntryError::TooLong,
            other => EntryError::Win32(other),
        }
    }
}

impl std::fmt::Display for EntryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

/// 一次枚举的收尾状态。取消不是错误：用户连点两个目录时，上一轮被取消是正常路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Enumeration {
    pub entries: usize,
    pub cancelled: bool,
}

/// 目录枚举源。
///
/// 做成 trait 是为了让 `thispc:` / 回收站 / 搜索结果以后用同一套模型代码；
/// M1a 只实现 [`FsSource`]。
pub trait EntrySource: Send + Sync {
    /// 把 `directory` 的目录项逐个交给 `sink`。
    ///
    /// 约束：`sink` 在工作线程里被调用，不得抛 panic；`cancel` 为 true 时必须尽快返回。
    fn enumerate(
        &self,
        directory: &Path,
        sink: &mut dyn FnMut(Entry),
        cancel: &AtomicBool,
    ) -> Result<Enumeration, EntryError>;
}

/// Win32 文件系统枚举。
#[derive(Debug, Default, Clone, Copy)]
pub struct FsSource;

impl EntrySource for FsSource {
    fn enumerate(
        &self,
        directory: &Path,
        sink: &mut dyn FnMut(Entry),
        cancel: &AtomicBool,
    ) -> Result<Enumeration, EntryError> {
        enumerate_fs(directory, sink, cancel)
    }
}

/// 把显示路径转成 Win32 扩展长度路径。
///
/// - `C:\a` → `\\?\C:\a`
/// - `\\server\share\a` → `\\?\UNC\server\share\a`
/// - 已经是扩展形式 → 原样返回（重复前缀会让 API 报 ERROR_INVALID_NAME）
/// - 相对路径 → 相对当前目录绝对化后再加前缀
pub fn extended_path(path: &str) -> String {
    let normalized = crate::path::normalize(path);
    if normalized.starts_with("\\\\?\\") {
        return normalized;
    }
    if let Some(unc) = normalized.strip_prefix("\\\\") {
        return format!("\\\\?\\UNC\\{unc}");
    }
    // 盘符路径（规范化的绝对路径）；相对路径先拼当前目录。
    if normalized.len() >= 2 && normalized.as_bytes()[1] == b':' {
        return format!("\\\\?\\{normalized}");
    }
    let base = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let combined = if base.is_empty() {
        normalized
    } else {
        format!("{base}\\{normalized}")
    };
    format!("\\\\?\\{combined}")
}

/// 枚举实现。返回的错误已经把 Win32 错误码归类。
pub fn enumerate_fs(
    directory: &Path,
    sink: &mut dyn FnMut(Entry),
    cancel: &AtomicBool,
) -> Result<Enumeration, EntryError> {
    let display = directory.to_string_lossy().into_owned();
    if display.trim().is_empty() {
        return Err(EntryError::NotFound);
    }

    // 先用属性查询把"不存在 / 是文件 / 拒绝访问"与"空目录"分开：
    // FindFirstFileW 对不存在的目录和空目录都回 ERROR_FILE_NOT_FOUND。
    let extended = extended_path(&display);
    let extended_wide = wide(&extended);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(extended_wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(EntryError::from_win32(unsafe { GetLastError() }.0));
    }
    if attrs & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(EntryError::NotDirectory);
    }

    let pattern = if extended.ends_with('\\') {
        format!("{extended}*")
    } else {
        format!("{extended}\\*")
    };
    let pattern_wide = wide(&pattern);

    let mut data = WIN32_FIND_DATAW::default();
    // FindExInfoBasic：不取 8.3 短名（NTFS 上每项都要构造，纯浪费）；
    // LARGE_FETCH：内核一次返回更多条目，10 万项时是数量级的差别。
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(pattern_wide.as_ptr()),
            FindExInfoBasic,
            &mut data as *mut _ as *mut c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    let handle = match handle {
        Ok(handle) => handle,
        Err(_) => {
            let code = unsafe { GetLastError() }.0;
            // 空目录：属性查询已确认它是目录，这里只是没有匹配项。
            if code == ERROR_FILE_NOT_FOUND.0 {
                return Ok(Enumeration {
                    entries: 0,
                    cancelled: false,
                });
            }
            return Err(EntryError::from_win32(code));
        }
    };

    let base = display.trim_end_matches('\\').to_string();
    let base = if base.is_empty() { display.clone() } else { base };
    let mut count = 0usize;

    loop {
        if cancel.load(Ordering::Relaxed) {
            unsafe {
                let _ = FindClose(handle);
            }
            return Ok(Enumeration {
                entries: count,
                cancelled: true,
            });
        }

        let name = utf16_name(&data.cFileName);
        // FindFirstFileExW 永远返回 "." / ".."，它们不是目录项。
        if name != "." && name != ".." {
            let is_dir = data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            let extension: Box<str> = if is_dir {
                Box::from("")
            } else {
                extension_of(&name).into_boxed_str()
            };
            let full = if base.ends_with('\\') {
                format!("{base}{name}")
            } else {
                format!("{base}\\{name}")
            };
            let raw_attrs = data.dwFileAttributes;
            sink(Entry {
                name: name.into_boxed_str(),
                path: full.into_boxed_str(),
                kind: if is_dir {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                },
                size: if is_dir {
                    0
                } else {
                    (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow)
                },
                modified: filetime_ticks(&data.ftLastWriteTime),
                created: filetime_ticks(&data.ftCreationTime),
                accessed: filetime_ticks(&data.ftLastAccessTime),
                attrs: FileAttrs {
                    hidden: raw_attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0,
                    system: raw_attrs & FILE_ATTRIBUTE_SYSTEM.0 != 0,
                    readonly: raw_attrs & FILE_ATTRIBUTE_READONLY.0 != 0,
                },
                is_reparse: raw_attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
                extension,
            });
            count += 1;
        }

        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            let code = unsafe { GetLastError() }.0;
            unsafe {
                let _ = FindClose(handle);
            }
            // ERROR_NO_MORE_FILES 是正常结束；其余是中途读失败，把已拿到的项算数并如实报错。
            if code == ERROR_NO_MORE_FILES.0 {
                return Ok(Enumeration {
                    entries: count,
                    cancelled: false,
                });
            }
            return Err(EntryError::from_win32(code));
        }
    }
}

/// 只对单个已知路径做 lstat（symlink 本身，不跟随），字段口径与 `enumerate_fs` 相同。
/// 按名 watcher patch 用它替代重扫整个目录；路径不存在/无权限按 EntryError 返回。
pub fn stat_entry(path: &Path) -> Result<Entry, EntryError> {
    use std::os::windows::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).map_err(|error| {
        EntryError::from_win32(error.raw_os_error().unwrap_or(0) as u32)
    })?;
    let name = path
        .file_name()
        .ok_or(EntryError::Win32(123))?
        .to_string_lossy()
        .into_owned();
    let raw_attrs = meta.file_attributes();
    let is_dir = raw_attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    let extension: Box<str> = if is_dir {
        Box::from("")
    } else {
        extension_of(&name).into_boxed_str()
    };
    Ok(Entry {
        path: path.to_string_lossy().into_owned().into_boxed_str(),
        name: name.into_boxed_str(),
        kind: if is_dir { EntryKind::Directory } else { EntryKind::File },
        size: if is_dir { 0 } else { meta.file_size() },
        modified: meta.last_write_time(),
        created: meta.creation_time(),
        accessed: meta.last_access_time(),
        attrs: FileAttrs {
            hidden: raw_attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0,
            system: raw_attrs & FILE_ATTRIBUTE_SYSTEM.0 != 0,
            readonly: raw_attrs & FILE_ATTRIBUTE_READONLY.0 != 0,
        },
        is_reparse: raw_attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
        extension,
    })
}

/// 与旧线一致的字节数格式化：<1024 用 B，之后按 2/1/0 位小数。
pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if value < 10.0 {
        2
    } else if value < 100.0 {
        1
    } else {
        0
    };
    format!("{value:.decimals$} {}", UNITS[unit])
}

/// 与旧线一致的"类型"文案。
pub fn type_text(is_dir: bool, extension: &str) -> String {
    if is_dir {
        return "文件夹".to_string();
    }
    if extension.is_empty() {
        return "文件".to_string();
    }
    format!("{} 文件", extension.to_uppercase())
}

/// FILETIME → 本地时间 `yyyy-MM-dd HH:mm`。
///
/// 用 Win32 做本地时间换算而不是自己算时区：DST、UTC+08:00 这类规则只有系统知道，
/// 自己实现时区表是 M5 的事，不是文件列表的。
pub fn format_filetime(ticks: u64) -> String {
    if ticks == 0 {
        return "—".to_string();
    }
    let source = FILETIME {
        dwLowDateTime: (ticks & 0xffff_ffff) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local = FILETIME::default();
    if unsafe { FileTimeToLocalFileTime(&source, &mut local) }.is_err() {
        return "—".to_string();
    }
    let mut parts = SYSTEMTIME::default();
    if unsafe { FileTimeToSystemTime(&local, &mut parts) }.is_err() {
        return "—".to_string();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        parts.wYear, parts.wMonth, parts.wDay, parts.wHour, parts.wMinute
    )
}

fn filetime_ticks(time: &FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

fn extension_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

fn utf16_name(raw: &[u16]) -> String {
    let end = raw.iter().position(|ch| *ch == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..end])
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_prefixes_drive_unc_and_keeps_existing() {
        assert_eq!(extended_path("C:/Temp/a"), "\\\\?\\C:\\Temp\\a");
        assert_eq!(
            extended_path("//server/share/a"),
            "\\\\?\\UNC\\server\\share\\a"
        );
        assert_eq!(
            extended_path("\\\\?\\C:\\Temp\\a"),
            "\\\\?\\C:\\Temp\\a"
        );
    }

    #[test]
    fn size_and_type_text_match_legacy() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.00 KB");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(10 * 1024 * 1024), "10.0 MB");
        assert_eq!(format_size(200 * 1024 * 1024), "200 MB");
        assert_eq!(type_text(true, ""), "文件夹");
        assert_eq!(type_text(false, ""), "文件");
        assert_eq!(type_text(false, "png"), "PNG 文件");
    }
}
