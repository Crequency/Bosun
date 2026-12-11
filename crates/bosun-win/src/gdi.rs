//! 窗口几何与 PrintWindow 降级抓图。
//!
//! 主路径是 `wgc`（Windows.Graphics.Capture）；本模块只保留两块：
//! - `window_rect`：`shot` 的像素基准，`state.windowRect` 也用它；
//! - `capture_printwindow_rgba`：WGC 无法创建捕获项时的降级（例如 Win10 1903 之前）。
//!
//! **降级图不含 DWM 材质，不是 WGC 的等价物**：acrylic/Mica/圆角是 DWM 在合成阶段
//! 画出来的，不在窗口自己的像素里，`PrintWindow` 只能拿到窗口内容。
//! 屏幕 `BitBlt` 路径已删除：GPUI 的 D3D11/DirectComposition 表面本来就不进屏幕 DC，
//! 抓回来的是窗口后面的桌面（见 docs/notes-rust-m0.md §3.2），且窗口被遮挡后结果不可信。

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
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

/// 读窗口几何。`GetWindowRect` 已含边框，正好是窗口截屏需要的区域。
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

/// `PW_RENDERFULLCONTENT`：Win8.1+ 才支持；不设它时 PrintWindow 对 DComp 窗口返回黑图。
/// `windows` crate 只导出了 `PW_CLIENTONLY`，这个值要自己写（0x2）。
const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

/// 降级路径：用 `PrintWindow(PW_RENDERFULLCONTENT)` 抓窗口内容，返回 RGBA 像素。
///
/// 不使用屏幕 DC：位图用 `CreateDIBSection` 建在内存 DC 上，既不需要
/// `GetDC(NULL)`，也不会碰桌面像素。DIB 是自下而上的 BGRA，这里顺手翻成
/// 自上而下并交换成 RGBA（DIB 的 alpha 恒为 0，统一补 255）。
pub fn capture_printwindow_rgba(hwnd: isize) -> Result<(Vec<u8>, u32, u32), String> {
    let rect = window_rect(hwnd).ok_or_else(|| "window has no on-screen rect".to_string())?;
    let width = rect.width as usize;
    let height = rect.height as usize;
    let stride = width * 4;

    let mem = unsafe { CreateCompatibleDC(None) };
    if mem.0.is_null() {
        return Err("CreateCompatibleDC failed".to_string());
    }

    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width as i32;
    // 正高度 = 自下而上；读取时自行按行翻转，避免依赖 CreateDIBSection 对负高度的处理。
    info.bmiHeader.biHeight = height as i32;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB.0;

    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bitmap = unsafe { CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) }
        .map_err(|err| format!("CreateDIBSection failed: {err}"))?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
        }
        return Err("CreateDIBSection returned no bits".to_string());
    }

    let previous = unsafe { SelectObject(mem, HGDIOBJ(bitmap.0)) };
    let copied = unsafe {
        PrintWindow(
            HWND(hwnd as *mut core::ffi::c_void),
            mem,
            PW_RENDERFULLCONTENT,
        )
    }
    .as_bool();
    // PrintWindow 走 GDI 批处理；不解码前必须 flush，否则位图里可能是旧内容。
    unsafe {
        let _ = GdiFlush();
        SelectObject(mem, previous);
    }

    if !copied {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
        }
        return Err("PrintWindow(PW_RENDERFULLCONTENT) failed".to_string());
    }

    // 位内存归 HBITMAP 所有：必须**先**拷贝再 DeleteObject。
    // DIB 自下而上，PNG 自上而下；一次拷贝顺便翻转。
    let mut pixels = vec![0u8; stride * height];
    let source = bits as *const u8;
    for row in 0..height {
        let source_row = unsafe { source.add((height - 1 - row) * stride) };
        let target = &mut pixels[row * stride..(row + 1) * stride];
        unsafe { std::ptr::copy_nonoverlapping(source_row, target.as_mut_ptr(), stride) };
    }

    unsafe {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
    }

    // DIB 是 BGRA 且 alpha 常为 0；PNG 需要 RGBA，alpha 统一补 255 才能看到内容。
    let mut any_nonzero = false;
    for chunk in pixels.chunks_exact_mut(4) {
        if chunk[0] | chunk[1] | chunk[2] != 0 {
            any_nonzero = true;
        }
        chunk.swap(0, 2);
        chunk[3] = 255;
    }
    if !any_nonzero {
        return Err("PrintWindow captured a fully black frame".to_string());
    }

    Ok((pixels, width as u32, height as u32))
}
