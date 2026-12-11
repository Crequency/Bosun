//! `shot` 的窗口截屏入口：WGC 优先，`PrintWindow` 降级。
//!
//! 两条路径都把像素转成 RGBA 后由这里统一写 PNG；`source` 字段随响应返回，
//! 验收时据此判断像素来自哪里：
//! - `wgc`：Windows.Graphics.Capture，窗口的 DComp 合成表面，源数据带 alpha。
//!   实测它同样**不含** DWM 的 acrylic 背景（原因见 docs/notes-rust-m0.md §3.10）；
//! - `printwindow`：降级路径，只有窗口内容、没有 alpha 通道，更不是屏幕截图。
//!
//! 默认输出是**不透明** PNG：WGC 的窗口 alpha 很低（标题栏约 0.2、面板约 0.8），
//! 保留 alpha 时 PNG 查看器会用白底合成，深色窗口被提亮成浅灰、白字直接消失。
//! 所以默认先把直通颜色合成到与主题接近的深色底上；`alpha:true` 才输出原始透明图。

use std::path::Path;

use crate::gdi;
use crate::wgc;

/// 默认合成底色。选深灰是为了让白色标题/文字在任意 PNG 查看器里都清晰；
/// 它是**人为选择**，不是窗口的真实背景材质（真实 acrylic 不在这张图里）。
pub const FLATTEN_BACKGROUND: [u8; 3] = [0x1f, 0x1f, 0x1f];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSource {
    Wgc,
    PrintWindow,
}

impl CaptureSource {
    /// 写进 `shot` 响应的 `"source"` 字段。
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureSource::Wgc => "wgc",
            CaptureSource::PrintWindow => "printwindow",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub source: CaptureSource,
}

/// 抓窗口并存成 PNG。WGC 失败（系统太老、捕获项拒绝等）时才走 PrintWindow。
///
/// `keep_alpha` 对应调试协议的 `alpha` 字段：false（默认）合成到
/// `FLATTEN_BACKGROUND` 并写满 alpha；true 保留 WGC 的原始透明。
pub fn capture_window_png(
    hwnd: isize,
    path: &Path,
    keep_alpha: bool,
) -> Result<Capture, String> {
    let (mut pixels, width, height, source) = match wgc::capture_window_rgba(hwnd) {
        Ok((pixels, width, height)) => (pixels, width, height, CaptureSource::Wgc),
        Err(wgc_error) => match gdi::capture_printwindow_rgba(hwnd) {
            Ok((pixels, width, height)) => (pixels, width, height, CaptureSource::PrintWindow),
            Err(printwindow_error) => {
                return Err(format!(
                    "WGC failed ({wgc_error}); PrintWindow fallback also failed ({printwindow_error})"
                ));
            }
        },
    };

    if !keep_alpha {
        flatten_over(&mut pixels, FLATTEN_BACKGROUND);
    }

    image::save_buffer(path, &pixels, width, height, image::ColorType::Rgba8)
        .map_err(|err| format!("write png failed: {err}"))?;

    Ok(Capture {
        width,
        height,
        source,
    })
}

/// 把直通 alpha 的 RGBA 合成到不透明底色上（输入来自 WGC 的反预乘结果）。
fn flatten_over(pixels: &mut [u8], background: [u8; 3]) {
    for chunk in pixels.chunks_exact_mut(4) {
        let alpha = chunk[3] as u32;
        if alpha == 255 {
            continue;
        }
        let inverse = 255 - alpha;
        for (index, value) in chunk[..3].iter_mut().enumerate() {
            // 四舍五入：全 0 的分量在 alpha=0 时也要精确落到背景色。
            let blended =
                (*value as u32 * alpha + background[index] as u32 * inverse + 127) / 255;
            *value = blended as u8;
        }
        chunk[3] = 255;
    }
}
