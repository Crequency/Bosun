//! Windows 在 DirectComposition 内容下面合成材质。窗口保留 GPUI 建立的呈现模式。

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_NOREDIRECTIONBITMAP};

fn attribute(hwnd: HWND, key: DWMWINDOWATTRIBUTE, value: i32) -> windows::core::Result<()> {
    unsafe {
        DwmSetWindowAttribute(hwnd, key, (&value as *const i32).cast(), std::mem::size_of::<i32>() as u32)
    }
}

pub fn backdrop_type(raw: isize) -> Option<i32> {
    let mut value = 0i32;
    unsafe {
        DwmGetWindowAttribute(HWND(raw as *mut _), DWMWA_SYSTEMBACKDROP_TYPE,
            (&mut value as *mut i32).cast(), std::mem::size_of::<i32>() as u32)
    }.ok()?;
    Some(value)
}

pub fn set_dark(raw: isize, dark: bool) {
    let _ = attribute(HWND(raw as *mut _), DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark));
}

pub fn reset(raw: isize) {
    let hwnd = HWND(raw as *mut _);
    let _ = attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE.0);

    let _ = attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
}

pub fn enable_mica(raw: isize) -> bool {
    let hwnd = HWND(raw as *mut _);
    // GPUI 的 DirectComposition 交换链保留预乘 alpha。关掉 DirectComposition 后，
    // HWND 交换链会忽略 alpha，即使 DWM 接受属性，客户区也会盖住材质。
    let direct = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0 };
    if !direct { return false; }

    // 无重定向位图时，DWM backdrop 直接位于 GPUI 的视觉树下。不扩展玻璃框架，
    // 也不在交换链创建后尝试修改 WS_EX_NOREDIRECTIONBITMAP。
    attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW.0)
        .inspect_err(|err| eprintln!("[mica] DWM backdrop: {err}"))
        .is_ok()
        && backdrop_type(raw) == Some(DWMSBT_MAINWINDOW.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_window_cannot_enable_mica() {
        assert!(!enable_mica(0));
    }
}
