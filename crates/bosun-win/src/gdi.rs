//! 窗口几何与 GDI 抓屏。
//!
//! 两条路径都保留（实测差异见 docs/notes-rust-m0.md §3.2）：
//! - `PrintWindow` + `PW_RENDERFULLCONTENT`：**GPUI 这种 DComp 窗口只有它能抓到**；
//! - 屏幕 `BitBlt`：普通 GDI 窗口的兜底，代价是窗口必须在屏幕上且未被遮挡。

use std::path::Path;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

/// 窗口在**物理像素**坐标系里的矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 读窗口几何。`GetWindowRect` 已含边框，正好是屏幕抓取需要的区域。
pub fn window_rect(hwnd: isize) -> Option<WindowRect> {
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    if hwnd.0.is_null() {
        return None;
    }
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(WindowRect {
        x: rect.left,
        y: rect.top,
        width,
        height,
    })
}

/// 从窗口抓像素并存成 PNG，返回像素尺寸。
///
/// **实测结论（与 plan 的假设不同，见 docs/notes-rust-m0.md §3.2）**：
/// GPUI 0.3.0 的 Windows 后端走 D3D11 + DirectComposition（`WS_EX_NOREDIRECTIONBITMAP`），
/// 屏幕 DC 的 `BitBlt` **抓不到**该窗口（实测连官方 hello world 都抓不到，
/// 抓回来的是窗口后面的桌面内容）。可行的是 `PrintWindow` + `PW_RENDERFULLCONTENT`：
/// flag=0 是纯黑，flag=2 能拿到完整内容（标题栏、文字、面板都在）。
/// 所以这里先试 PrintWindow，失败或全黑再回退屏幕 BitBlt（普通 GDI 窗口仍然走那条路）。
pub fn capture_window_png(hwnd: isize, path: &Path) -> Result<(u32, u32), String> {
    let rect = window_rect(hwnd).ok_or_else(|| "window has no on-screen rect".to_string())?;
    let width = rect.width as u32;
    let height = rect.height as u32;

    let pixels = grab(hwnd, rect, GrabMethod::PrintWindow)
        .or_else(|_| grab(hwnd, rect, GrabMethod::ScreenBitBlt))
        .map_err(|err| format!("capture failed: {err}"))?;

    image::save_buffer(path, &pixels, width, height, image::ColorType::Rgba8)
        .map_err(|err| format!("write png failed: {err}"))?;

    Ok((width, height))
}

/// `PW_RENDERFULLCONTENT`：Win8.1+ 才支持；不设它时 PrintWindow 对 DComp 窗口返回黑图。
/// `windows` crate 只导出了 `PW_CLIENTONLY`，这个值要自己写（0x2）。
const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

enum GrabMethod {
    PrintWindow,
    ScreenBitBlt,
}

/// 抓一块 BGRA，转成 PNG 需要的 RGBA（alpha 补 255）。
fn grab(hwnd: isize, rect: WindowRect, method: GrabMethod) -> Result<Vec<u8>, String> {
    let width = rect.width;
    let height = rect.height;
    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];

    unsafe {
        let screen = GetDC(None);
        if screen.0.is_null() {
            return Err("GetDC(screen) failed".to_string());
        }
        let mem = CreateCompatibleDC(Some(screen));
        if mem.0.is_null() {
            ReleaseDC(None, screen);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        if bitmap.0.is_null() {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return Err("CreateCompatibleBitmap failed".to_string());
        }

        let previous = SelectObject(mem, HGDIOBJ(bitmap.0));
        let copied = match method {
            GrabMethod::PrintWindow => PrintWindow(
                HWND(hwnd as *mut core::ffi::c_void),
                mem,
                PW_RENDERFULLCONTENT,
            )
            .as_bool(),
            GrabMethod::ScreenBitBlt => BitBlt(
                mem,
                0,
                0,
                width,
                height,
                Some(screen),
                rect.x,
                rect.y,
                SRCCOPY,
            )
            .is_ok(),
        };

        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        // 负高度 = top-down，和 PNG 行序一致，省一次翻转。
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;

        let lines = if copied {
            GetDIBits(
                mem,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
                &mut info,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        SelectObject(mem, previous);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);

        if !copied {
            return Err(format!("{} failed", match method {
                GrabMethod::PrintWindow => "PrintWindow",
                GrabMethod::ScreenBitBlt => "BitBlt",
            }));
        }
        if lines == 0 {
            return Err("GetDIBits returned no lines".to_string());
        }
    }

    // DIB 是 BGRA，且 alpha 常为 0；PNG 需要 RGBA，alpha 统一补 255 才能看到内容。
    let mut any_nonzero = false;
    for chunk in pixels.chunks_exact_mut(4) {
        if chunk[0] | chunk[1] | chunk[2] != 0 {
            any_nonzero = true;
        }
        chunk.swap(0, 2);
        chunk[3] = 255;
    }
    if !any_nonzero {
        return Err("captured frame is fully black".to_string());
    }

    Ok(pixels)
}