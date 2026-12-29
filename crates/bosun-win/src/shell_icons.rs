//! Windows Shell 图标与缩略图（M2a）。
//!
//! 两个数据来源都是 Shell 的公共 API，不自己解析任何文件格式：
//! - **普通图标**：`SHGetFileInfoW(SHGFI_SYSICONINDEX)` 拿系统图像列表下标，再从
//!   `SHGetImageList` 里按目标尺寸取 `HICON`（比 `SHGFI_ICON` 固定的 16/32 更清晰，
//!   64 逻辑像素在 150% DPI 下需要 96 物理像素）；类键追加 `SHGFI_USEFILEATTRIBUTES`，
//!   让 Shell 只按扩展名查关联，**不碰磁盘**。
//! - **缩略图**：`IShellItemImageFactory::GetImage(SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)`，
//!   失败（没有缩略图处理器 / 无权限 / 非本地路径）回退大尺寸图标。
//!
//! 三条硬约束：
//! 1. **绝不在 UI 线程同步调用**：10 万项里逐项调 Shell 会冻住界面。`IconWorkers` 起固定
//!    4 个后台线程，线程内 `CoInitializeEx(APARTMENTTHREADED)`，结果经通道回主线程。
//! 2. **缓存键 = 路径 + 修改时间 + 大小**（缩略图、自带 PE 资源的可执行文件），
//!    以及"扩展名类"（普通文件图标、目录）。同扩展名的文件只付一次 Shell 调用的代价，
//!    这是 10 万项能扛住的关键。
//! 3. **任何失败都返回 `None`**：图标不是核心数据，上层画占位方块即可，绝不 panic。
//!
//! 缩略图的内存边界：`IconCache` 同时有"条目数上限（2048）"和"字节上限（64 MiB）"，
//! 因为 96×96 RGBA 一项就有 36 KB，只按条数限制会让最坏情况到 70 MB。

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDIBits, GetObjectW,
    SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW, SHGetImageList,
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON, SHGFI_SYSICONINDEX,
    SHGFI_USEFILEATTRIBUTES, SHIL_EXTRALARGE, SHIL_JUMBO, SHIL_LARGE, SHIL_SMALL, SIIGBF,
    SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, GetIconInfo, DI_NORMAL, HICON, ICONINFO,
};

/// 缓存条目数上限：够覆盖"一屏缩略图 + 一个目录里所有扩展名"，同时内存可控。
pub const DEFAULT_CACHE_CAPACITY: usize = 2048;
/// 缓存字节上限：96×96 RGBA 一项约 36 KB，只按条数限制最坏会到 70 MB。
pub const DEFAULT_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// 后台线程数：Shell 缩略图会拉起视频解码/PDF 渲染，4 个已经能喂满一屏，
/// 再多只是和用户的其他程序抢 CPU（本机是日常使用机，不是 CI）。
pub const WORKER_THREADS: usize = 4;
/// 待处理队列上限：快速滚动时会把经过的每一行都登记一次，队列必须有界。
pub const JOB_QUEUE_CAPACITY: usize = 1024;

/// 一张图标或缩略图（直通 alpha、非预乘的 RGBA8，自上而下）。
#[derive(Debug, Clone)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub kind: IconKind,
}

impl IconBitmap {
    pub fn bytes(&self) -> usize {
        self.rgba.len()
    }
}

/// 这张图是真缩略图还是普通图标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Icon,
    Thumbnail,
}

impl IconKind {
    /// 探针里的 `kind` 字段。
    pub fn as_str(self) -> &'static str {
        match self {
            IconKind::Icon => "icon",
            IconKind::Thumbnail => "thumb",
        }
    }
}

/// 两种绘制位：详情视图 16 逻辑像素、大图标视图 64 逻辑像素。
///
/// 放进缓存键里，是因为同一个文件在两种视图下要不同尺寸的位图；
/// 不区分的话先加载的一方会把另一方的尺寸也钉住。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconVariant {
    Small,
    Thumb,
}

impl IconVariant {
    /// 逻辑尺寸（GPUI 的 px 是逻辑像素，物理尺寸 = 逻辑 × dpiScale）。
    pub fn logical_size(self) -> f32 {
        match self {
            IconVariant::Small => 16.0,
            IconVariant::Thumb => 64.0,
        }
    }

    /// 目标物理像素：按 DPI 缩放后取整，下限 1。
    pub fn pixels(self, scale: f32) -> u32 {
        let pixels = (self.logical_size() * scale).round();
        if pixels.is_finite() && pixels >= 1.0 {
            pixels as u32
        } else {
            1
        }
    }
}

/// 缓存键。
///
/// 拆成两类是有意的：
/// - `Class`：普通文件的图标只由扩展名决定（10 万个 `.txt` 是同一张图），目录也只有一张；
/// - `File`：缩略图与自带 PE 图标的可执行文件必须逐文件，`modified + size` 参与键，
///   文件被覆盖后旧图标自动失效，不需要额外的失效通知。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    Class {
        variant: IconVariant,
        /// 目录用 `dir`，无扩展名用 `noext`，其余是小写扩展名。
        class: String,
        pixels: u32,
    },
    File {
        variant: IconVariant,
        path: String,
        modified: u64,
        size: u64,
        pixels: u32,
    },
}

/// 图标来自文件自身（PE 资源或快捷方式目标）的扩展名。
///
/// 这些不能按扩展名共享，否则所有 `.exe` 会显示成同一个程序的图标。
const SELF_ICON_EXTS: &[&str] = &[
    "exe", "lnk", "ico", "scr", "msi", "cpl", "dll", "url", "appx", "msix",
];

/// 系统**可能**提供缩略图的扩展名。
///
/// 为什么要有白名单：大图标视图如果对所有文件都试一次 `GetImage`，10 万个 `.txt` 就是
/// 10 万次 Shell 调用（实测：滚一屏 96 个格子立刻把队列塞满、缓存涨到 205 项 7 MB）。
/// 白名单之外的类型退回"按扩展名共享的图标"，一次调用覆盖整屏。
/// 代价：将来出现了新的缩略图处理器（比如某个第三方格式），这里要手动补一条。
const THUMBNAIL_EXTS: &[&str] = &[
    // 图片
    "png", "jpg", "jpeg", "jfif", "gif", "bmp", "webp", "tif", "tiff", "heic", "heif", "avif",
    "svg", "dds", "qoi", // 视频
    "mp4", "m4v", "mkv", "mov", "avi", "wmv", "webm", "mpg", "mpeg", "flv", "ts", "3gp",
    // 文档
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "epub",
];

/// 为一条目录项算缓存键。
pub fn key_for(
    variant: IconVariant,
    path: &str,
    is_dir: bool,
    extension: &str,
    modified: u64,
    size: u64,
    pixels: u32,
) -> IconKey {
    let extension = extension.to_ascii_lowercase();
    // 逐文件键只有两种来源：自带图标的可执行文件，以及"可能有缩略图"的类型。
    // 其余（.txt/.log/.json…）在大图标视图里也按扩展名共享，避免一万次无意义的 Shell 调用。
    let per_file = !is_dir
        && (SELF_ICON_EXTS.contains(&extension.as_str())
            || (variant == IconVariant::Thumb && THUMBNAIL_EXTS.contains(&extension.as_str())));
    if per_file {
        IconKey::File {
            variant,
            path: path.to_string(),
            modified,
            size,
            pixels,
        }
    } else {
        let class = if is_dir {
            "dir".to_string()
        } else if extension.is_empty() {
            "noext".to_string()
        } else {
            extension
        };
        IconKey::Class {
            variant,
            class,
            pixels,
        }
    }
}

/// 一次后台加载任务。
///
/// `path` 对类键来说是**合成名字**（`bosun.txt` / `bosun-folder`），配合
/// `attributes_only` 让 Shell 只查扩展名关联；对文件键是真实路径。
#[derive(Debug, Clone)]
pub struct IconJob {
    pub key: IconKey,
    pub path: String,
    pub is_dir: bool,
    pub attributes_only: bool,
    pub custom_folder_only: bool,
    pub pixels: u32,
    /// true = 先试缩略图，失败回退大尺寸图标。
    pub thumbnails: bool,
}

impl IconJob {
    /// 类键 → 合成名字。`noext` 不能拼成 `bosun.noext`，否则 Shell 会按 `noext`
    /// 扩展名解析，显示成"未知文件"而不是"无扩展名文件"。
    pub fn class_name(class: &str) -> (String, bool) {
        match class {
            "dir" => ("bosun-folder".to_string(), true),
            "noext" => ("bosun".to_string(), false),
            other => (format!("bosun.{other}"), false),
        }
    }

    /// 类键 → 完整任务（合成名字 + 只查属性）。
    pub fn for_class(key: IconKey, class: &str, pixels: u32) -> Self {
        let (path, is_dir) = Self::class_name(class);
        Self {
            key,
            path,
            is_dir,
            attributes_only: true,
            custom_folder_only: false,
            pixels,
            thumbnails: false,
        }
    }

    /// 文件键 → 完整任务（真实路径，`attributes_only = false`）。
    pub fn for_file(key: IconKey, path: &str, is_dir: bool, pixels: u32, thumbnails: bool) -> Self {
        Self {
            key,
            path: path.to_string(),
            is_dir,
            attributes_only: false,
            custom_folder_only: false,
            pixels,
            thumbnails: thumbnails && !is_dir,
        }
    }
}

/// 后台线程加载一张图。**调用线程必须已经初始化 COM**（见 `IconWorkers`）。
pub fn load(job: &IconJob) -> Option<IconBitmap> {
    if job.thumbnails && !job.is_dir {
        if let Some(bitmap) = thumbnail(&job.path, job.pixels) {
            return Some(bitmap);
        }
    }
    icon(job)
}

/// 普通图标：优先从系统图像列表按目标尺寸取，失败再用 `SHGFI_ICON` 的固定尺寸。
fn icon(job: &IconJob) -> Option<IconBitmap> {
    let path_wide = wide(&job.path);
    let attributes = if job.is_dir {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };

    let mut flags = SHGFI_SYSICONINDEX;
    if job.attributes_only {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    let mut info = SHFILEINFOW::default();
    let indexed = unsafe {
        SHGetFileInfoW(
            PCWSTR(path_wide.as_ptr()),
            attributes,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    } != 0;
    if job.custom_folder_only && !indexed {
        return None;
    }
    if indexed {
        if job.custom_folder_only {
            let ordinary = wide("bosun-folder");
            let mut default = SHFILEINFOW::default();
            let loaded = unsafe { SHGetFileInfoW(PCWSTR(ordinary.as_ptr()), FILE_ATTRIBUTE_DIRECTORY,
                Some(&mut default), std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES) } != 0;
            if !loaded || default.iIcon == info.iIcon { return None; }
        }
        if let Some(hicon) = image_list_icon(info.iIcon, job.pixels) {
            let bitmap = hicon_bitmap(hicon, job.pixels);
            unsafe {
                let _ = DestroyIcon(hicon);
            }
            if bitmap.is_some() {
                return bitmap;
            }
        }
    }

    // 图像列表不可用（精简 Shell、iIcon 越界、没有 JUMBO 列表）时的降级：
    // 仍然走 SHGetFileInfoW，只是尺寸由系统固定（16/32）。
    let mut flags = SHGFI_ICON
        | if job.pixels <= 16 {
            SHGFI_SMALLICON
        } else {
            SHGFI_LARGEICON
        };
    if job.attributes_only {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    let mut info = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(path_wide.as_ptr()),
            attributes,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    } != 0;
    if !ok || info.hIcon.0.is_null() {
        return None;
    }
    let bitmap = hicon_bitmap(info.hIcon, job.pixels);
    unsafe {
        let _ = DestroyIcon(info.hIcon);
    }
    bitmap
}

/// 从系统图像列表按目标尺寸取 `HICON`。返回的句柄归调用方，必须 `DestroyIcon`。
fn image_list_icon(index: i32, pixels: u32) -> Option<HICON> {
    // 下标 < 0 表示 SHGetFileInfoW 没给出图标，GetIcon 会直接报错，提前挡掉。
    if index < 0 {
        return None;
    }
    let level = if pixels <= 16 {
        SHIL_SMALL
    } else if pixels <= 32 {
        SHIL_LARGE
    } else if pixels <= 64 {
        SHIL_EXTRALARGE
    } else {
        SHIL_JUMBO
    };
    let list: IImageList = unsafe { SHGetImageList(level as i32) }.ok()?;
    unsafe { list.GetIcon(index, ILD_TRANSPARENT.0) }.ok()
}

/// `HICON` → RGBA。
///
/// 做法：把图标按自身尺寸画进一张 32bpp 自上而下的 DIB，再读回来。
/// 不走 `GetIconInfo` 的位图直读，是因为单色图标的掩码要自己合成，而 `DrawIconEx`
/// 的 `DI_NORMAL` 已经帮我们做了掩码/alpha 混合。
fn hicon_bitmap(hicon: HICON, target_pixels: u32) -> Option<IconBitmap> {
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(hicon, &mut info) }.ok()?;
    let (width, height) = icon_size(&info);
    free_icon_info(&info);
    let (width, height) = (width?, height?);

    let mem = unsafe { CreateCompatibleDC(None) };
    if mem.0.is_null() {
        return None;
    }
    let dib = BitmapInfo::rgb(width as i32, height as i32);
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bitmap = match unsafe {
        CreateDIBSection(
            Some(mem),
            &dib.info as *const _,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )
    } {
        Ok(bitmap) => bitmap,
        Err(_) => {
            unsafe {
                let _ = DeleteDC(mem);
            }
            return None;
        }
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
        }
        return None;
    }

    let previous = unsafe { SelectObject(mem, HGDIOBJ(bitmap.0)) };
    let drawn = unsafe {
        DrawIconEx(
            mem,
            0,
            0,
            hicon,
            width as i32,
            height as i32,
            0,
            None,
            DI_NORMAL,
        )
    }
    .is_ok();
    // GDI 是批量提交的，读位内存前必须 flush，否则可能读到未落地的像素。
    unsafe {
        let _ = GdiFlush();
        SelectObject(mem, previous);
    }

    // 位内存归 HBITMAP 所有：必须先拷贝再 DeleteObject（M0 踩过先删再读直接崩进程）。
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    if drawn {
        let source = bits as *const u8;
        unsafe {
            std::ptr::copy_nonoverlapping(source, pixels.as_mut_ptr(), pixels.len());
        }
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
    }
    if !drawn {
        return None;
    }

    bgra_to_rgba_in_place(&mut pixels);
    normalize_alpha(&mut pixels);
    let (rgba, width, height) = resize_to_fit(&pixels, width, height, target_pixels);
    Some(IconBitmap {
        width,
        height,
        rgba,
        kind: IconKind::Icon,
    })
}

/// `ICONINFO` 里那张位图的实际尺寸。单色图标只有掩码，高度是"图像 + 透明掩码"两倍。
fn icon_size(info: &ICONINFO) -> (Option<u32>, Option<u32>) {
    let mut bitmap = BITMAP::default();
    let handle = if !info.hbmColor.0.is_null() {
        info.hbmColor
    } else {
        info.hbmMask
    };
    if handle.0.is_null() {
        return (None, None);
    }
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(handle.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut BITMAP as *mut core::ffi::c_void),
        )
    };
    if got == 0 {
        return (None, None);
    }
    let width = bitmap.bmWidth.max(0) as u32;
    let height = if info.hbmColor.0.is_null() {
        (bitmap.bmHeight.max(0) as u32) / 2
    } else {
        bitmap.bmHeight.max(0) as u32
    };
    (
        Some(width).filter(|value| *value > 0),
        Some(height).filter(|value| *value > 0),
    )
}

/// `GetIconInfo` 给出的 hbmMask/hbmColor 归调用方所有，必须删掉，否则每张图标漏两个 GDI 对象。
fn free_icon_info(info: &ICONINFO) {
    unsafe {
        if !info.hbmMask.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        }
        if !info.hbmColor.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        }
    }
}

/// 缩略图：`IShellItemImageFactory::GetImage`。失败返回 `None`，由调用方回退图标。
fn thumbnail(path: &str, pixels: u32) -> Option<IconBitmap> {
    let wide = wide(path);
    // SHCreateItemFromParsingName 只认显示形态的路径；`\\?\` 前缀会让它返回 E_INVALIDARG。
    let factory: IShellItemImageFactory = unsafe {
        SHCreateItemFromParsingName(
            PCWSTR(wide.as_ptr()),
            None::<&windows::Win32::System::Com::IBindCtx>,
        )
    }
    .ok()?;
    let pixels = pixels.clamp(1, 1024);
    let size = SIZE {
        cx: pixels as i32,
        cy: pixels as i32,
    };
    let flags = SIIGBF(SIIGBF_THUMBNAILONLY.0 | SIIGBF_BIGGERSIZEOK.0);
    let bitmap = unsafe { factory.GetImage(size, flags) }.ok()?;
    let result = hbitmap_bitmap(bitmap, pixels);
    unsafe {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    result
}

/// `HBITMAP` → RGBA。Shell 的缩略图是 32bpp **预乘** alpha，这里反预乘成直通 alpha，
/// 因为 GPUI 的渲染器要直通。
fn hbitmap_bitmap(handle: HBITMAP, target_pixels: u32) -> Option<IconBitmap> {
    let (mut pixels, width, height, _) = read_hbitmap(handle, None)?;
    bgra_to_rgba_in_place(&mut pixels);
    // 反预乘要在 normalize_alpha 之前：后者只在"整张图 alpha 全 0"时补不透明度。
    unpremultiply(&mut pixels);
    normalize_alpha(&mut pixels);
    let (rgba, width, height) = resize_to_fit(&pixels, width, height, target_pixels);
    Some(IconBitmap {
        width,
        height,
        rgba,
        kind: IconKind::Thumbnail,
    })
}

/// Copy the Shell-owned bitmap while its menu is still alive. Legacy
/// bitmaps have no alpha channel and should keep their original colors.
pub(crate) fn menu_bitmap(handle: HBITMAP) -> Option<IconBitmap> {
    let (mut rgba, width, height, bits) = read_hbitmap(handle, Some(128))?;
    bgra_to_rgba_in_place(&mut rgba);
    if bits == 32 && rgba.chunks_exact(4).any(|pixel| pixel[3] != 0) {
        unpremultiply(&mut rgba);
    } else {
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    Some(IconBitmap { width, height, rgba, kind: IconKind::Icon })
}

fn read_hbitmap(handle: HBITMAP, max_size: Option<u32>) -> Option<(Vec<u8>, u32, u32, u16)> {
    let mut bitmap = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(handle.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut BITMAP as *mut core::ffi::c_void),
        )
    };
    if got == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        return None;
    }
    let width = bitmap.bmWidth as u32;
    let height = bitmap.bmHeight as u32;

    if max_size.is_some_and(|limit| width > limit || height > limit) {
        return None;
    }
    let bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    let mem = unsafe { CreateCompatibleDC(None) };
    if mem.0.is_null() {
        return None;
    }
    let mut info = BitmapInfo::rgb(width as i32, height as i32);
    let mut pixels = vec![0u8; bytes];
    // 位图没有选进这块 DC —— GetDIBits 明确要求 hbm 不能是"选进 hdc 的那张"。
    let lines = unsafe {
        GetDIBits(
            mem,
            handle,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
            &mut info.info,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        let _ = DeleteDC(mem);
    }
    if lines != height as i32 {
        return None;
    }

    Some((pixels, width, height, bitmap.bmBitsPixel))
}

/// 32bpp DIB 是 BGRA，GPUI 要 RGBA。
fn bgra_to_rgba_in_place(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
}

/// DIB 的 alpha 可能整张都是 0（老式图标 / 没有 alpha 通道的 DDB）。
///
/// 全 0 时按"纯黑 = 透明"处理：`DrawIconEx` 已经把掩码合成了，透明区域就是黑色。
/// 这是有损的启发式（深色图标像素会一起变透明），只在没有 alpha 通道时启用；
/// Win11 的 Shell 图标都是 32bpp 带 alpha，这条路径正常不会走到。
fn normalize_alpha(pixels: &mut [u8]) {
    let any_alpha = pixels.chunks_exact(4).any(|pixel| pixel[3] != 0);
    if any_alpha {
        return;
    }
    for pixel in pixels.chunks_exact_mut(4) {
        let opaque = pixel[0] | pixel[1] | pixel[2] != 0;
        pixel[3] = if opaque { 255 } else { 0 };
    }
}

/// 预乘 → 直通。alpha 为 0 的像素保持全透明，不做除法。
fn unpremultiply(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = pixel[3] as u32;
        if alpha == 0 || alpha == 255 {
            continue;
        }
        for channel in 0..3 {
            let value = (pixel[channel] as u32 * 255 + alpha / 2) / alpha;
            pixel[channel] = value.min(255) as u8;
        }
    }
}

/// 缩到目标尺寸内（保持比例、不放大）。图标/缩略图都从更大的图降采样，
/// 用面积平均而不是最近邻，64 像素的图标边缘才不会有锯齿。
fn resize_to_fit(pixels: &[u8], width: u32, height: u32, target_pixels: u32) -> (Vec<u8>, u32, u32) {
    let target_pixels = target_pixels.max(1);
    let longest = width.max(height);
    if longest <= target_pixels || width == 0 || height == 0 {
        return (pixels.to_vec(), width, height);
    }
    let (dest_width, dest_height) = if width >= height {
        let scale = target_pixels as f64 / width as f64;
        (target_pixels, ((height as f64 * scale).round() as u32).max(1))
    } else {
        let scale = target_pixels as f64 / height as f64;
        (((width as f64 * scale).round() as u32).max(1), target_pixels)
    };
    (
        resize_box(pixels, width, height, dest_width, dest_height),
        dest_width,
        dest_height,
    )
}

/// 面积平均缩放（预乘后平均再反预乘，避免透明边缘发黑）。
fn resize_box(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut dest = vec![0u8; dw as usize * dh as usize * 4];
    for dy in 0..dh {
        let sy0 = (dy as u64 * sh as u64 / dh as u64) as u32;
        let mut sy1 = ((dy as u64 + 1) * sh as u64 + dh as u64 - 1) / dh as u64;
        if sy1 > sh as u64 {
            sy1 = sh as u64;
        }
        let sy1 = (sy1 as u32).max(sy0 + 1).min(sh);
        for dx in 0..dw {
            let sx0 = (dx as u64 * sw as u64 / dw as u64) as u32;
            let mut sx1 = ((dx as u64 + 1) * sw as u64 + dw as u64 - 1) / dw as u64;
            if sx1 > sw as u64 {
                sx1 = sw as u64;
            }
            let sx1 = (sx1 as u32).max(sx0 + 1).min(sw);
            let mut sum = [0u64; 3];
            let mut alpha_sum = 0u64;
            let mut count = 0u64;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let index = (sy as usize * sw as usize + sx as usize) * 4;
                    if index + 3 < src.len() {
                        let alpha = src[index + 3] as u64;
                        // 预乘后求和：透明像素的 RGB 是 0，直接平均会把边缘拉黑。
                        sum[0] += src[index] as u64 * alpha;
                        sum[1] += src[index + 1] as u64 * alpha;
                        sum[2] += src[index + 2] as u64 * alpha;
                        alpha_sum += alpha;
                        count += 1;
                    }
                }
            }
            let out = (dy as usize * dw as usize + dx as usize) * 4;
            if count == 0 || alpha_sum == 0 {
                continue;
            }
            dest[out] = ((sum[0] + alpha_sum / 2) / alpha_sum).min(255) as u8;
            dest[out + 1] = ((sum[1] + alpha_sum / 2) / alpha_sum).min(255) as u8;
            dest[out + 2] = ((sum[2] + alpha_sum / 2) / alpha_sum).min(255) as u8;
            dest[out + 3] = (alpha_sum / count).min(255) as u8;
        }
    }
    dest
}

/// 自顶向下 32bpp 的 `BITMAPINFO`。负高度 = 自上而下，读回来的行序与 RGBA 缓冲一致。
struct BitmapInfo {
    info: BITMAPINFO,
}

impl BitmapInfo {
    fn rgb(width: i32, height: i32) -> Self {
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        Self { info }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// COM 公寓守卫：初始化成功自己负责反初始化；`RPC_E_CHANGED_MODE` 说明线程已在别的
/// apartment 里（例如被宿主初始化过），这时**不能**再 `CoUninitialize`。
struct ComApartment {
    owns: bool,
}

impl ComApartment {
    fn enter() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self { owns: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { owns: false })
        } else {
            Err(format!("CoInitializeEx failed: 0x{:08x}", hr.0 as u32))
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.owns {
            unsafe { CoUninitialize() };
        }
    }
}

/// 一次加载的结果。
#[derive(Debug, Clone)]
pub struct IconResult {
    pub key: IconKey,
    pub bitmap: Option<IconBitmap>,
    pub ms: u64,
}

/// 固定大小的后台加载线程池。
///
/// 线程在 `Drop` 时**不 join**：一张视频缩略图可能要几秒，退出时等它会把关窗口
/// 拖成"未响应"。通道断开后线程跑完当前任务自然结束，进程退出会带走它们。
pub struct IconWorkers {
    jobs: SyncSender<IconJob>,
    results: Receiver<IconResult>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl IconWorkers {
    pub fn new(threads: usize) -> std::io::Result<Self> {
        let (jobs, job_rx) = sync_channel::<IconJob>(JOB_QUEUE_CAPACITY);
        let (result_tx, results) = channel::<IconResult>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let mut handles = Vec::with_capacity(threads);
        for index in 0..threads.max(1) {
            let job_rx = job_rx.clone();
            let result_tx = result_tx.clone();
            let handle = std::thread::Builder::new()
                .name(format!("bosun-icon-{index}"))
                .spawn(move || {
                    // 图标加载不能和用户正在用的程序抢 CPU：合成缩略图（视频/PDF）很吃 CPU。
                    unsafe {
                        let _ =
                            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    }
                    // COM 必须在**本线程**初始化：Shell 的缩略图接口是 apartment 绑定的。
                    // 初始化失败时普通图标仍可用（SHGetFileInfoW 不强制 COM），缩略图走回退。
                    let _apartment = ComApartment::enter().ok();
                    loop {
                        let job = match job_rx.lock() {
                            Ok(guard) => guard.recv(),
                            Err(_) => break,
                        };
                        let Ok(job) = job else {
                            break;
                        };
                        let started = Instant::now();
                        let bitmap = if job.thumbnails {
                            if let Some(hit) = crate::thumb_disk_cache::lookup(&job.key) {
                                Some(hit)
                            } else {
                                let loaded = load(&job);
                                if let Some(bitmap) = &loaded {
                                    // 只缓存真正由 Shell 生成的缩略图；太快的小图/大图不写。
                                    if bitmap.kind == IconKind::Thumbnail
                                        && started.elapsed().as_millis() >= 2
                                        && bitmap.width.max(bitmap.height) <= 512
                                    {
                                        crate::thumb_disk_cache::store(&job.key, bitmap);
                                    }
                                }
                                loaded
                            }
                        } else {
                            load(&job)
                        };
                        let result = IconResult {
                            key: job.key,
                            bitmap,
                            ms: started.elapsed().as_millis() as u64,
                        };
                        if result_tx.send(result).is_err() {
                            break;
                        }
                    }
                })?;
            handles.push(handle);
        }
        Ok(Self {
            jobs,
            results,
            threads: handles,
        })
    }

    /// 投一个任务。队列满（快速滚动时）返回 false，调用方必须撤销 inflight 登记。
    pub fn enqueue(&self, job: IconJob) -> bool {
        self.jobs.try_send(job).is_ok()
    }

    pub fn results(&self) -> &Receiver<IconResult> {
        &self.results
    }

    /// 线程数，诊断用。
    pub fn threads(&self) -> usize {
        self.threads.len()
    }
}

/// 缓存统计，`state.iconCache` 就是它。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub size: usize,
    pub bytes: usize,
    pub inflight: usize,
    /// 缩略图磁盘层的计数（H5）。只表示缓存层成功命中/写入，不代表图片内容正确性。
    pub disk_hits: u64,
    pub disk_misses: u64,
    pub disk_writes: u64,
    pub disk_write_failures: u64,
    pub disk_bytes: u64,
    pub disk_files: u64,
}

/// 极简 LRU：`HashMap` + 单调递增的访问序号，淘汰时线性找最小序号。
///
/// 为什么不用现成的 LRU crate：容量是 2048 级的小表，线性扫描淘汰只在插入时发生，
/// 微秒级；多一个依赖不划算。
pub struct LruCache<K, V> {
    capacity: usize,
    tick: u64,
    entries: HashMap<K, (V, u64)>,
}

impl<K: Eq + Hash + Clone, V> LruCache<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            tick: 0,
            entries: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// 命中会把这一项挪到"最近使用"。
    pub fn get(&mut self, key: &K) -> Option<&V> {
        self.tick += 1;
        let tick = self.tick;
        match self.entries.get_mut(key) {
            Some((value, used)) => {
                *used = tick;
                Some(&*value)
            }
            None => None,
        }
    }

    /// 插入并返回被替换的旧值（同键替换时）。
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.tick += 1;
        let tick = self.tick;
        if self.capacity == 0 {
            return None;
        }
        if !self.entries.contains_key(&key) {
            while self.entries.len() >= self.capacity {
                if self.pop_lru().is_none() {
                    break;
                }
            }
        }
        self.entries.insert(key, (value, tick)).map(|(old, _)| old)
    }

    pub fn pop_lru(&mut self) -> Option<(K, V)> {
        let key = self
            .entries
            .iter()
            .min_by_key(|(_, (_, used))| *used)
            .map(|(key, _)| key.clone())?;
        self.entries.remove(&key).map(|(value, _)| (key, value))
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.tick = 0;
    }
}

/// 图标/缩略图缓存 + 在途请求登记。
///
/// `inflight` 既做去重（同一键在一帧里被多行请求时只投一次任务），也是
/// `state.iconCache.inflight` 的来源："排队里还有没有图标没回来"。
pub struct IconCache {
    capacity: usize,
    byte_budget: usize,
    inner: Mutex<CacheInner>,
    hits: AtomicU64,
    misses: AtomicU64,
}

struct CacheInner {
    entries: LruCache<IconKey, Arc<IconBitmap>>,
    bytes: usize,
    inflight: HashSet<IconKey>,
}

impl IconCache {
    pub fn new(capacity: usize, byte_budget: usize) -> Self {
        Self {
            capacity,
            byte_budget,
            inner: Mutex::new(CacheInner {
                entries: LruCache::new(capacity),
                bytes: 0,
                inflight: HashSet::new(),
            }),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// 默认上限（2048 项 / 64 MiB）。
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_CACHE_CAPACITY, DEFAULT_CACHE_BYTES)
    }

    pub fn get(&self, key: &IconKey) -> Option<Arc<IconBitmap>> {
        let hit = match self.inner.lock() {
            Ok(mut inner) => inner.entries.get(key).cloned(),
            Err(_) => None,
        };
        if hit.is_some() {
            self.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    /// 记一次命中。上层有自己的解码缓存（RenderImage）时，命中它同样算命中：
    /// 否则 10 万项滚过一屏全是命中，统计却停在个位数。
    pub fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    /// 登记一次在途请求；返回 false 表示这个键已经在排队，不要重复投。
    pub fn begin(&self, key: &IconKey) -> bool {
        match self.inner.lock() {
            Ok(mut inner) => inner.inflight.insert(key.clone()),
            Err(_) => false,
        }
    }

    /// 撤销登记（投递失败、导航切走）。
    pub fn cancel(&self, key: &IconKey) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.inflight.remove(key);
        }
    }

    /// 后台线程回结果。返回 false 表示这个键已经不在途（导航切走了），结果直接丢弃。
    pub fn complete(&self, key: &IconKey, bitmap: Option<IconBitmap>) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        if !inner.inflight.remove(key) {
            return false;
        }
        if let Some(bitmap) = bitmap {
            let capacity = self.capacity;
            let budget = self.byte_budget;
            let bytes = bitmap.bytes();
            if let Some(previous) = inner.entries.insert(key.clone(), Arc::new(bitmap)) {
                inner.bytes = inner.bytes.saturating_sub(previous.bytes());
            }
            inner.bytes = inner.bytes.saturating_add(bytes);
            while (inner.entries.len() > capacity || inner.bytes > budget)
                && inner.entries.len() > 1
            {
                let Some((_, evicted)) = inner.entries.pop_lru() else {
                    break;
                };
                inner.bytes = inner.bytes.saturating_sub(evicted.bytes());
            }
            // 单张图就超过字节预算时仍保留一张：否则界面上永远是占位方块。
        }
        true
    }

    /// 导航到别的目录：在途请求全部作废（它们的键属于旧视图，回来也没人要）。
    /// **不清条目**：键里带路径与 mtime，跨目录复用是安全的。
    pub fn abandon_inflight(&self) -> usize {
        match self.inner.lock() {
            Ok(mut inner) => {
                let count = inner.inflight.len();
                inner.inflight.clear();
                count
            }
            Err(_) => 0,
        }
    }

    pub fn stats(&self) -> CacheStats {
        let (size, bytes, inflight) = match self.inner.lock() {
            Ok(inner) => (inner.entries.len(), inner.bytes, inner.inflight.len()),
            Err(_) => (0, 0, 0),
        };
        let disk = crate::thumb_disk_cache::stats();
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            size,
            bytes,
            inflight,
            disk_hits: disk.hits,
            disk_misses: disk.misses,
            disk_writes: disk.writes,
            disk_write_failures: disk.write_failures,
            disk_bytes: disk.bytes,
            disk_files: disk.files,
        }
    }
}

/// 探针 `iconProbe` 的实现：同步加载单个路径。
///
/// 用一次性线程而不是在当前线程直接做：`CoInitializeEx` 会改变调用线程的 apartment，
/// 主线程是 GPUI/D3D11/WGC 的地盘，不该被图标探测动到。
pub fn probe_path(path: &str, pixels: u32) -> Result<IconBitmap, String> {
    // Shell 的解析名与缩略图接口对 '/' 很挑：同一个文件用 "D:/a/b.txt" 会一路失败，
    // 换成 "D:\\a\\b.txt" 就正常（实测，见 docs/notes-rust-m2.md）。列表里的路径
    // 来自 FindFirstFileExW，本来就是反斜杠；这里只兜住探针这类外部输入。
    let path = path.replace('/', "\\");
    let handle = std::thread::Builder::new()
        .name("bosun-icon-probe".to_string())
        .spawn(move || {
            let apartment = ComApartment::enter()?;
            let loaded = probe_on_thread(&path, pixels);
            drop(apartment);
            loaded
        })
        .map_err(|err| format!("spawn icon probe failed: {err}"))?;
    match handle.join() {
        Ok(result) => result,
        Err(_) => Err("icon probe thread panicked".to_string()),
    }
}

fn probe_on_thread(path: &str, pixels: u32) -> Result<IconBitmap, String> {
    let metadata = std::fs::metadata(path).map_err(|err| format!("stat failed: {err}"))?;
    let is_dir = metadata.is_dir();
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let size = metadata.len();
    let extension = std::path::Path::new(path)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let pixels = pixels.max(1);
    let key = key_for(
        IconVariant::Thumb,
        path,
        is_dir,
        &extension,
        modified,
        size,
        pixels,
    );
    let job = match &key {
        IconKey::File { path, .. } => {
            IconJob::for_file(key.clone(), path, is_dir, pixels, true)
        }
        IconKey::Class { class, .. } => IconJob::for_class(key.clone(), class, pixels),
    };
    load(&job).ok_or_else(|| "shell returned no bitmap".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap() -> IconBitmap {
        IconBitmap {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 0],
            kind: IconKind::Icon,
        }
    }

    #[test]
    fn class_key_shared_by_extension_and_split_by_size() {
        let a = key_for(IconVariant::Small, "C:\\a\\x.txt", false, "txt", 1, 2, 24);
        let b = key_for(IconVariant::Small, "C:\\a\\y.TXT", false, "txt", 9, 8, 24);
        assert_eq!(a, b, "同扩展名的普通文件必须共用一张图标");
        let other = key_for(IconVariant::Small, "C:\\a\\x.txt", false, "txt", 1, 2, 32);
        assert_ne!(a, other, "不同物理尺寸不能共用");
        let dir = key_for(IconVariant::Small, "C:\\a\\d", true, "", 1, 0, 24);
        assert!(matches!(dir, IconKey::Class { ref class, .. } if class == "dir"));
    }

    #[test]
    fn file_key_embeds_mtime_and_size() {
        let thumb = key_for(IconVariant::Thumb, "C:\\a\\x.png", false, "png", 10, 20, 96);
        let touched = key_for(IconVariant::Thumb, "C:\\a\\x.png", false, "png", 11, 20, 96);
        assert!(matches!(thumb, IconKey::File { .. }));
        assert_ne!(thumb, touched, "文件改动后缩略图必须重新生成");
        let exe = key_for(IconVariant::Small, "C:\\a\\x.exe", false, "exe", 1, 2, 24);
        assert!(matches!(exe, IconKey::File { .. }), "exe 的图标由文件自身决定");
    }

    #[test]
    fn thumbnail_key_is_shared_for_types_without_thumbnail_handlers() {
        let txt = key_for(IconVariant::Thumb, "C:\\a\\x.txt", false, "txt", 1, 2, 96);
        assert!(
            matches!(txt, IconKey::Class { .. }),
            "没有缩略图处理器的类型必须按扩展名共享，否则大目录会逐项调 Shell"
        );
        let jpg = key_for(IconVariant::Thumb, "C:\\a\\x.jpg", false, "jpg", 1, 2, 96);
        assert!(matches!(jpg, IconKey::File { .. }));
    }

    #[test]
    fn lru_evicts_least_recently_used() {
        let mut cache: LruCache<&str, u32> = LruCache::new(2);
        cache.insert("a", 1);
        cache.insert("b", 2);
        assert_eq!(cache.get(&"a"), Some(&1));
        cache.insert("c", 3);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&"b"), None, "b 最久未用，应被淘汰");
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"c"), Some(&3));
    }

    #[test]
    fn cache_reports_hits_and_drops_stale_results() {
        let cache = IconCache::new(4, 1024);
        let key = key_for(IconVariant::Small, "C:\\a\\x.txt", false, "txt", 1, 2, 24);
        assert!(cache.begin(&key));
        assert!(!cache.begin(&key), "同一个键只允许一个在途请求");
        assert_eq!(cache.stats().inflight, 1);
        assert!(cache.get(&key).is_none());
        assert!(cache.complete(&key, Some(bitmap())));
        assert_eq!(cache.stats().size, 1);
        assert!(cache.get(&key).is_some());
        // 已完成的键不再"在途"，重复回来的结果必须丢弃（导航切走的场景）。
        assert!(!cache.complete(&key, Some(bitmap())));
        let stats = cache.stats();
        assert_eq!(stats.misses, 1);
        assert_eq!(stats.hits, 1);
    }

    #[test]
    fn cache_respects_byte_budget() {
        let cache = IconCache::new(16, 4);
        let first = key_for(IconVariant::Small, "C:\\a\\1.txt", false, "txt", 1, 1, 24);
        let second = key_for(IconVariant::Small, "C:\\a\\2.txt", false, "txt2", 1, 1, 24);
        cache.begin(&first);
        cache.complete(&first, Some(bitmap()));
        cache.begin(&second);
        cache.complete(&second, Some(bitmap()));
        assert!(cache.stats().size <= 1, "字节上限必须能淘汰旧条目");
    }
}

/// 由 app 在 dataDir 可用后调用一次：启用缩略图磁盘层（root = dataDir/thumb-cache-v1）。
pub fn init_thumbnail_disk_cache(data_dir: &std::path::Path) -> bool {
    crate::thumb_disk_cache::init(data_dir)
}
