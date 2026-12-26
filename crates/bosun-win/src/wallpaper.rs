//! 壁纸亮度 → 面板透明度（Qt `wallpaper_tone.cpp` 的移植）。
//!
//! 为什么要这一步：Mica/acrylic 之下，面板色如果永远写死 80% 不透明，亮壁纸会让深色
//! 文字糊在灰雾上、暗壁纸又几乎看不见材质。Qt 线的结论是**按壁纸平均亮度连续调透明度**：
//! `surfaceAlpha = 0.35 + 0.30 × L`（L 未知时 0.50），暗壁纸透出六成、亮壁纸收到 0.65。
//! 这样同一份深色 UI 在任何壁纸下都保持同一档可读性，而且不需要用户去设置里调。
//!
//! 采样口径与 Qt 一致：先把整张图缩到 16×16，再按 `0.299r + 0.587g + 0.114b` 求均值。
//! 用 NTSC 权重而不是线性 sRGB 亮度是刻意的——Qt 的观感基线就是这套权重，换成
//! 线性亮度会让同一张壁纸算出偏亮的值，透明度整体漂移。
//!
//! 解码口径按后端分叉：
//! - `composition`（26H2 进程内材质）：先用 `image` crate 直接解（workspace 显式开了
//!   png + jpeg；本机壁纸就是 JPEG），并且受尺寸/像素上限约束；解不了（bmp、超大图、
//!   坏文件）再走 Shell 缩略图（`IShellItemImageFactory`，32px 采样）；
//! - `dwm`（25H2 及更早）：保持原有 Shell 缩略图路径，不改变亮度采样和启动开销。
//! 都失败（纯色壁纸、权限、SPI 返回空）时回落 0.50，绝不 panic。

use std::sync::atomic::{AtomicU32, Ordering};

/// 亮度未知时的透明度：Qt 的 `surfaceAlphaForLuminance(-1)` 返回 0.50。
pub const ALPHA_UNKNOWN: f32 = 0.50;
/// 暗壁纸端：透出最多，Mica 的磨砂层次最明显。
pub const ALPHA_MIN: f32 = 0.35;
/// 亮度满档时相对暗端的增量（0.65 上限 = 0.35 + 0.30）。
pub const ALPHA_SPAN: f32 = 0.30;
/// 采样边长：Qt 也是缩到 16×16 再求均值。
pub const SAMPLE_EDGE: u32 = 16;
/// 直接解码的文件体积上限：4K PNG 解出来约 33 MB，超过这个体积的图不可能是壁纸常态，
/// 宁可回落 Shell 缩略图也不要在启动路径上解一张 100 MP 的图。
const DIRECT_DECODE_LIMIT_BYTES: u64 = 48 * 1024 * 1024;
/// 解码前的单边像素上限，挡住极端长条/超大壁纸把解码缓冲撑爆。
const MAX_DECODE_EDGE: u32 = 16_384;
/// 解码前的总像素预算（64 MP）：覆盖 8K 壁纸，超过就安全回退。
const MAX_DECODE_PIXELS: u64 = 64 * 1024 * 1024;
/// 解码器的总分配预算：输出 RGBA 缓冲 + 解码器临时缓冲。
const DECODE_ALLOC_LIMIT_BYTES: u64 = MAX_DECODE_PIXELS * 4 + 8 * 1024 * 1024;

/// 全进程一份的 surfaceAlpha，由启动时的壁纸采样和当前设置共同决定。
static SURFACE_ALPHA_BITS: AtomicU32 = AtomicU32::new(ALPHA_UNKNOWN.to_bits());

/// 当前生效的基准不透明度（含设置偏移）。
pub fn surface_alpha() -> f32 {
    f32::from_bits(SURFACE_ALPHA_BITS.load(Ordering::Relaxed))
}

/// 偏移加在壁纸基准值上，超出可绘制范围时饱和。
pub fn set_surface_alpha(value: f32) {
    let clamped = value.clamp(0.0, 1.0);
    SURFACE_ALPHA_BITS.store(clamped.to_bits(), Ordering::Relaxed);
}

/// 亮度 → 透明度。唯一公式入口：自检、界面、探针都读它，不存在第二份口径。
pub fn alpha_for_luminance(luminance: f32) -> f32 {
    if !luminance.is_finite() || luminance < 0.0 {
        return ALPHA_UNKNOWN;
    }
    ALPHA_MIN + ALPHA_SPAN * luminance.clamp(0.0, 1.0)
}

/// 一次采样的完整结果（启动时打日志与 state 都用它）。
#[derive(Debug, Clone)]
pub struct Sample {
    /// 壁纸文件路径（SPI 给的原样字符串）。
    pub path: String,
    /// 平均亮度 0..1。
    pub luminance: f32,
    /// 由亮度算出的 surfaceAlpha。
    pub surface_alpha: f32,
    /// 解码路径："direct"（image crate 直解）/ "thumb"（Shell 缩略图）。
    pub source: &'static str,
}

/// 采样当前壁纸。返回 None 表示拿不到壁纸（纯色背景 / 无权限 / 解码失败），
/// 调用方把 surfaceAlpha 保持 0.50。
pub fn sample() -> Option<Sample> {
    let path = wallpaper_path()?;
    if !std::path::Path::new(&path).is_file() {
        return None;
    }
    // 原图直解只给 26H2 进程内材质路径用；25H2 及以下的 DWM 路径继续只看
    // Shell 缩略图，保持原有亮度口径与启动开销。
    let (luminance, source) = if crate::mica::backend() == crate::mica::Backend::Composition {
        if let Some(luminance) = luminance_direct(&path) {
            (luminance, "direct")
        } else {
            // Shell 缩略图内部自己起线程 + 初始化 COM，主线程直接调没问题。
            let bitmap = crate::shell_icons::probe_path(&path, 32).ok()?;
            (
                luminance_of_rgba(bitmap.width, bitmap.height, &bitmap.rgba),
                "thumb",
            )
        }
    } else {
        let bitmap = crate::shell_icons::probe_path(&path, 32).ok()?;
        (
            luminance_of_rgba(bitmap.width, bitmap.height, &bitmap.rgba),
            "thumb",
        )
    };
    Some(Sample {
        path,
        luminance,
        surface_alpha: alpha_for_luminance(luminance),
        source,
    })
}

/// `SPI_GETDESKWALLPAPER`：拿到当前壁纸文件路径。
///
/// 返回的是"Windows 设置里那一张图"，填充方式（居中/平铺/适应）不在这里体现——
/// Qt 线也同样只看这张图，所以两边口径一致。纯色背景时返回空串。
pub fn wallpaper_path() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    // MAX_PATH 的壁纸路径在长路径下会被截断：给 1024 个 wchar 足够覆盖 %USERPROFILE%
    // 下的 Spotlight/主题缓存目录，再长就按失败处理（回落到 0.50 也好过猜）。
    let mut buffer = [0u16; 1024];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buffer.len() as u32,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() {
        return None;
    }
    let end = buffer.iter().position(|value| *value == 0).unwrap_or(0);
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..end]))
}

/// 直解：按文件头判格式（不看扩展名），解不了时返回 None，让调用方回落 Shell 缩略图。
///
/// 不能用 `image::open`：它只按**扩展名**选解码器，而 Windows 的壁纸文件名是
/// `TranscodedWallpaper`（没有扩展名），于是永远报 Unsupported——本机实测亮度采样
/// 一直是 `source: "thumb"`（走 32px 缩略图），进程内材质也因此拿不到壁纸。
fn dimensions_within_budget(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_DECODE_EDGE
        && height <= MAX_DECODE_EDGE
        && u64::from(width) * u64::from(height) <= MAX_DECODE_PIXELS
}

fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(DECODE_ALLOC_LIMIT_BYTES);
    limits
}

fn decode_wallpaper(path: &str) -> Option<image::RgbaImage> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > DIRECT_DECODE_LIMIT_BYTES {
        return None;
    }
    // 先只读文件头拿尺寸，超预算的图不进入解码器，避免分配几百 MB 再丢弃。
    let (width, height) = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()?;
    if !dimensions_within_budget(width, height) {
        return None;
    }
    let mut reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    reader.limits(decode_limits());
    let rgba = reader.decode().ok()?.into_rgba8();
    dimensions_within_budget(rgba.width(), rgba.height()).then_some(rgba)
}

fn luminance_direct(path: &str) -> Option<f32> {
    let rgba = decode_wallpaper(path)?;
    Some(luminance_of_rgba(rgba.width(), rgba.height(), rgba.as_raw()))
}

/// 位图的平均亮度（0..1）：在 16×16 的均匀网格上取最近邻采样，按 NTSC 权重求均值。
///
/// 为什么不遍历全部像素：4K 壁纸有 800 万像素，逐像素求和在启动路径上白费 30ms 以上，
/// 而 16×16 网格对"平均亮度"这种低频量已经足够（Qt 也是先缩小再求均值）。
pub fn luminance_of_rgba(width: u32, height: u32, rgba: &[u8]) -> f32 {
    if width == 0 || height == 0 || rgba.len() < 4 {
        return ALPHA_UNKNOWN_LUMINANCE;
    }
    let edge = SAMPLE_EDGE.max(1);
    let mut sum = 0.0f64;
    let mut count = 0u32;
    for row in 0..edge {
        let y = (row as u64 * height as u64 / edge as u64) as u32;
        for column in 0..edge {
            let x = (column as u64 * width as u64 / edge as u64) as u32;
            let index = ((y.min(height - 1) * width + x.min(width - 1)) * 4) as usize;
            if index + 2 >= rgba.len() {
                continue;
            }
            // 壁纸缩略图是 opaque 的；万一拿到带 alpha 的位图，就按"压在黑色上"折算，
            // 免得透明区域把均值无端拉高。
            let alpha = rgba[index + 3] as f64 / 255.0;
            let r = rgba[index] as f64 * alpha;
            let g = rgba[index + 1] as f64 * alpha;
            let b = rgba[index + 2] as f64 * alpha;
            sum += 0.299 * r + 0.587 * g + 0.114 * b;
            count += 1;
        }
    }
    if count == 0 {
        return ALPHA_UNKNOWN_LUMINANCE;
    }
    (sum / count as f64 / 255.0) as f32
}

/// 位图读不出来时的亮度：用 0.5 反推回"未知 α"同一条路径（0.5 亮度 = α 0.50）。
/// 单独给常量是为了不把"0.5 是亮度还是 α"混在一个字面量里。
const ALPHA_UNKNOWN_LUMINANCE: f32 = 0.5;

/// 26H2 进程内材质用的壁纸底图：按**窗口所在显示器**做 cover 映射并模糊一次。
///
/// 为什么是"整张模糊一次"而不是"每帧按窗口裁一块再糊"：窗口拖动/缩放时如果每次
/// 几何变化都在 CPU 上重糊一块图，模糊耗时会直接变成掉帧，材质就"不跟手"——这正是
/// 26H2 之前那版承载窗口方案被否掉的原因。这里只在显示器拓扑变化或首次用到该
/// 显示器时生成一次，之后每帧只改图片偏移量（GPU 裁切），拖动期间是零重算。
///
/// 坐标是**屏幕物理像素**：`screen` 给出这张位图覆盖的显示器矩形，调用方按
/// `(窗口客户区原点 - screen 原点)` 换算偏移。位图分辨率低于屏幕是刻意的——模糊之后
/// 高频信息已经没了，按 1280 宽保存既能保证内存/上传开销可控，放大绘制也看不出差别。
#[derive(Debug)]
pub struct Frosted {
    pub width: u32,
    pub height: u32,
    /// RGBA8，不透明（alpha 统一写 255，见 `frost_from_source`）。
    pub rgba: Vec<u8>,
    /// 位图覆盖的显示器物理像素矩形 `(x, y, width, height)`。
    pub screen: (i32, i32, i32, i32),
}

/// 底图最大宽度：1280 宽的模糊壁纸放大到 4K 也看不出损失，但显存只占约 3.7 MB。
const FROST_MAX_WIDTH: u32 = 1280;

/// 为指定显示器矩形生成 cover 映射的模糊底图。解不开壁纸或尺寸超限时返回 `None`，
/// 调用方退回纯色。
pub fn frosted_for_monitor(monitor: (i32, i32, i32, i32)) -> Option<Frosted> {
    let path = wallpaper_path()?;
    if monitor.2 <= 0 || monitor.3 <= 0 {
        return None;
    }
    let source = decode_wallpaper(&path)?;
    frost_from_source(&source, monitor)
}

/// 按目标宽高比先裁源图，再缩放到输出尺寸：极端长条壁纸不会在中间缓冲里被放大成
/// 几十 GiB（例如 1×8192 在 16:9 下的 cover 放大）。
fn cover_crop(source_w: u32, source_h: u32, target_w: u32, target_h: u32) -> (u32, u32, u32, u32) {
    if source_w == 0 || source_h == 0 || target_w == 0 || target_h == 0 {
        return (0, 0, source_w.max(1), source_h.max(1));
    }
    let source_ratio = u64::from(source_w) * u64::from(target_h);
    let target_ratio = u64::from(target_w) * u64::from(source_h);
    if source_ratio > target_ratio {
        let crop_w = ((u64::from(source_h) * u64::from(target_w) + u64::from(target_h) / 2) / u64::from(target_h))
            .clamp(1, u64::from(source_w)) as u32;
        ((source_w - crop_w) / 2, 0, crop_w, source_h)
    } else if source_ratio < target_ratio {
        let crop_h = ((u64::from(source_w) * u64::from(target_h) + u64::from(target_w) / 2) / u64::from(target_w))
            .clamp(1, u64::from(source_h)) as u32;
        (0, (source_h - crop_h) / 2, source_w, crop_h)
    } else {
        (0, 0, source_w, source_h)
    }
}

fn frost_from_source(source: &image::RgbaImage, monitor: (i32, i32, i32, i32)) -> Option<Frosted> {
    use image::imageops::FilterType;
    let (_, _, vw, vh) = monitor;
    if source.width() == 0 || source.height() == 0 || vw <= 0 || vh <= 0 {
        return None;
    }
    let shrink = (FROST_MAX_WIDTH as f32 / vw as f32).min(1.0);
    let out_w = ((vw as f32 * shrink).round() as u32).max(1).min(FROST_MAX_WIDTH);
    let out_h = ((vh as f32 * shrink).round() as u32).max(1);
    let (cx, cy, cw, ch) = cover_crop(source.width(), source.height(), out_w, out_h);
    // 先裁出源图的目标宽高比区域，再缩放：极端长条图不会在中间缓冲里被放大。
    let crop = image::imageops::crop_imm(source, cx, cy, cw, ch).to_image();
    let resized = image::imageops::resize(&crop, out_w, out_h, FilterType::Triangle);

    // 模糊半径跟底图边长走：同一份代码在 1080p/4K 上都得到相近的"糊开程度"。
    // 0.022 是按 WinUI acrylic 的 30 物理像素观感反推的（1280 宽底图上约 16px，
    // 屏幕上约 48 物理像素）。
    let sigma = (out_h.min(out_w) as f32 * 0.022).clamp(4.0, 20.0);
    let blurred = image::imageops::blur(&resized, sigma);
    let mut rgba = blurred.into_raw();
    // 壁纸本身是 opaque 的，但 PNG 可能带 alpha；模糊会把 alpha 也糊开，这里统一不透明，
    // 免得绘制端出现"半透明白雾"。
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    Some(Frosted { width: out_w, height: out_h, rgba, screen: monitor })
}

/// 显示器矩形 `(x, y, width, height)`，屏幕物理像素。
pub type ScreenRect = (i32, i32, i32, i32);

fn monitor_rect(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<ScreenRect> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool().then(|| {
        let rect = info.rcMonitor;
        (rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top)
    })
}

/// 窗口所在显示器的物理像素矩形；拿不到时返回 None，调用方回落到主显示器。
pub fn monitor_rect_for_window(raw: isize) -> Option<ScreenRect> {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    use windows::Win32::Foundation::HWND;
    let monitor = unsafe { MonitorFromWindow(HWND(raw as *mut _), MONITOR_DEFAULTTONEAREST) };
    if monitor.is_invalid() { return None; }
    monitor_rect(monitor)
}

/// 当前所有显示器矩形的排序快照（拓扑签名）；变化时调用方需要重建缓存纹理。
pub fn monitor_rects() -> Vec<ScreenRect> {
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
    use windows::core::BOOL;
    unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let rects = &mut *(data.0 as *mut Vec<ScreenRect>);
        if let Some(rect) = monitor_rect(monitor) {
            rects.push(rect);
        }
        BOOL(1)
    }
    let mut rects = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM((&mut rects as *mut Vec<ScreenRect>) as isize),
        );
    }
    rects.sort_unstable();
    rects.dedup();
    if rects.is_empty() {
        let rect = virtual_screen_rect();
        if rect.2 > 0 && rect.3 > 0 {
            rects.push(rect);
        }
    }
    rects
}

/// 主显示器矩形（`(0,0)` 所在显示器），用于没有窗口可查时的可用性判断。
pub fn primary_monitor_rect() -> ScreenRect {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    monitor_rect(monitor).unwrap_or_else(virtual_screen_rect)
}

/// 虚拟桌面（所有显示器并集）的物理像素矩形 `(x, y, width, height)`。
///
/// 26H2 的进程内模糊背景按窗口在屏幕上的位置从壁纸裁切，需要这块尺寸来把
/// "屏幕物理像素"换算成"壁纸上的像素"。进程是 per-monitor-v2 感知的（manifest 声明），
/// 所以这里拿到的是物理像素，不需要再除 DPI。
pub fn virtual_screen_rect() -> (i32, i32, i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extreme_aspect_is_cropped_before_scaling() {
        let source = image::RgbaImage::from_pixel(1, 8192, image::Rgba([200, 100, 50, 255]));
        let monitor = (0, 0, 1920, 1080);
        let (cx, cy, cw, ch) = cover_crop(1, 8192, 1280, 720);
        assert_eq!((cx, cy, cw, ch), (0, 4095, 1, 1));
        let frosted = frost_from_source(&source, monitor).expect("extreme aspect must still produce a layer");
        assert_eq!((frosted.width, frosted.height), (1280, 720));
        assert_eq!(frosted.rgba.len(), 1280 * 720 * 4);
        assert_eq!(frosted.screen, monitor);
        assert!(frosted.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn wide_panorama_is_cropped_to_the_monitor_aspect() {
        let source = image::RgbaImage::from_pixel(12_000, 10, image::Rgba([20, 40, 80, 255]));
        let (cx, cy, cw, ch) = cover_crop(12_000, 10, 1280, 720);
        assert_eq!((cy, ch), (0, 10));
        assert_eq!(cw, 18);
        assert_eq!(cx, (12_000 - 18) / 2);
        let frosted = frost_from_source(&source, (0, 0, 2560, 1440)).expect("panorama should still build");
        assert_eq!((frosted.width, frosted.height), (1280, 720));
    }

    #[test]
    fn decode_budget_rejects_oversized_wallpapers() {
        assert!(dimensions_within_budget(3840, 2160));
        assert!(dimensions_within_budget(7680, 4320));
        assert!(!dimensions_within_budget(0, 10));
        assert!(!dimensions_within_budget(1, MAX_DECODE_EDGE + 1));
        assert!(!dimensions_within_budget(MAX_DECODE_EDGE + 1, 1));
        assert!(!dimensions_within_budget(100_000, 100_000));
        assert!(!dimensions_within_budget(16_384, 16_384));
    }
}
