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
//! 解码分两条路：
//! - 先用 `image` crate 直接解。本 workspace 的 image 只声明了 png feature，但 gpui 自己
//!   依赖的那份打开了 jpeg，cargo 的 feature 合并让 jpg 也能解（实测本机壁纸就是 JPEG）。
//!   这里不假设格式，能解就用；
//! - 解不了（bmp、超大图、坏文件）走 Shell 缩略图（`IShellItemImageFactory`，32px 采样）。
//!   不为一次启动采样把整个解码栈编进 exe。
//! 两条都失败（纯色壁纸、权限、SPI 返回空）时回落 0.50，绝不 panic。

use std::sync::atomic::{AtomicU32, Ordering};

/// 亮度未知时的透明度：Qt 的 `surfaceAlphaForLuminance(-1)` 返回 0.50。
pub const ALPHA_UNKNOWN: f32 = 0.50;
/// 暗壁纸端：透出最多，Mica 的磨砂层次最明显。
pub const ALPHA_MIN: f32 = 0.35;
/// 亮度满档时相对暗端的增量（0.65 上限 = 0.35 + 0.30）。
pub const ALPHA_SPAN: f32 = 0.30;
/// 采样边长：Qt 也是缩到 16×16 再求均值。
pub const SAMPLE_EDGE: u32 = 16;
/// 直接解码的体积上限：4K PNG 解出来约 33 MB，超过这个体积的图不可能是壁纸常态，
/// 宁可回落 Shell 缩略图也不要在启动路径上解一张 100 MP 的图。
const DIRECT_DECODE_LIMIT_BYTES: u64 = 48 * 1024 * 1024;

/// 全进程一份的 surfaceAlpha。写入方只有 app 启动时那一次采样，
/// 读取方是每帧的 theme 调用——所以用原子而不是锁。
static SURFACE_ALPHA_BITS: AtomicU32 = AtomicU32::new(ALPHA_UNKNOWN.to_bits());

/// 当前生效的透明度（0.35–0.65，未知时 0.50）。
pub fn surface_alpha() -> f32 {
    f32::from_bits(SURFACE_ALPHA_BITS.load(Ordering::Relaxed))
}

/// 写入采样结果。夹到 `[ALPHA_MIN, ALPHA_MIN + ALPHA_SPAN]`，
/// 免得手改状态或公式漂移让面板变成全透明/全不透明。
pub fn set_surface_alpha(value: f32) {
    let clamped = value.clamp(ALPHA_MIN, ALPHA_MIN + ALPHA_SPAN);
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
    let (luminance, source) = if let Some(luminance) = luminance_direct(&path) {
        (luminance, "direct")
    } else {
        // Shell 缩略图内部自己起线程 + 初始化 COM，主线程直接调没问题。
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

/// 直解：`image::open` 自己按文件头判格式；解不了时返回 None，让调用方回落 Shell 缩略图。
fn luminance_direct(path: &str) -> Option<f32> {
    let metadata = std::fs::metadata(path).ok()?;
    if metadata.len() > DIRECT_DECODE_LIMIT_BYTES {
        return None;
    }
    let image = image::open(path).ok()?;
    let rgba = image.to_rgba8();
    Some(luminance_of_rgba(
        rgba.width(),
        rgba.height(),
        rgba.as_raw(),
    ))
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
