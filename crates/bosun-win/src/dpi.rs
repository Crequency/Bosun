//! DPI 相关：进程感知级别与窗口缩放比。
//!
//! 为什么必须由我们显式设置：GPUI 0.3.0 的 Windows 后端不调用
//! `SetProcessDpiAwarenessContext`（实测 grep 无命中），不设的话进程按 DPI-unaware 运行，
//! 150% 屏幕上界面会被系统位图拉伸，既是糊的，`dpiScale` 也永远报 1.0。

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};

/// 在创建任何窗口之前调用；失败通常意味着 manifest 已经指定过感知级别，可以继续运行。
pub fn enable_per_monitor_dpi_awareness() -> bool {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() }
}

/// 窗口所在显示器的有效缩放比（96 DPI = 1.0）。
pub fn scale_for_window(hwnd: isize) -> f32 {
    let dpi = unsafe { GetDpiForWindow(HWND(hwnd as *mut core::ffi::c_void)) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// 系统（主显示器）缩放比，窗口尚未创建时用。
pub fn system_scale() -> f32 {
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}
