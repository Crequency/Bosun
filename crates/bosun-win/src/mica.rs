//! Windows 在 DirectComposition 内容下面合成材质。窗口保留 GPUI 建立的呈现模式。

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_NOREDIRECTIONBITMAP};
use windows::core::{BOOL, s, w};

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

pub fn supports_transparent_content(raw: isize) -> bool {
    // GPUI 的 DirectComposition 交换链保留预乘 alpha。关掉 DirectComposition 后，
    // HWND 交换链会忽略 alpha，即使 DWM 接受属性，客户区也会盖住材质。
    unsafe { GetWindowLongPtrW(HWND(raw as *mut _), GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0 }
}

fn enable_system_backdrop(raw: isize, kind: i32) -> bool {
    // 无重定向位图时，DWM backdrop 直接位于 GPUI 的视觉树下。不扩展玻璃框架，
    // 也不在交换链创建后尝试修改 WS_EX_NOREDIRECTIONBITMAP。
    attribute(HWND(raw as *mut _), DWMWA_SYSTEMBACKDROP_TYPE, kind).is_ok()
        && backdrop_type(raw) == Some(kind)
}

pub fn enable_mica(raw: isize) -> bool {
    supports_transparent_content(raw) && enable_system_backdrop(raw, DWMSBT_MAINWINDOW.0)
}

pub fn enable_acrylic(raw: isize) -> Option<&'static str> {
    if !supports_transparent_content(raw) {
        return None;
    }
    // GPUI 的 Transparent 也会写 Accent Policy，必须清除后才能试 DWM。
    if set_accent(raw, ACCENT_DISABLED, 0) && enable_system_backdrop(raw, DWMSBT_TRANSIENTWINDOW.0) {
        return Some("dwm");
    }
    reset(raw);
    // Windows 10 等不支持 Desktop Acrylic 的系统保留旧路径，检查原始 API 返回值。
    set_accent(raw, ACCENT_ENABLE_ACRYLICBLURBEHIND, 0x0100_0000).then_some("accent")
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct CompositionAttributeData {
    attribute: u32,
    data: *const AccentPolicy,
    size: usize,
}

fn set_accent(raw: isize, state: u32, gradient_color: u32) -> bool {
    let policy = AccentPolicy { state, flags: 0, gradient_color, animation_id: 0 };
    let mut data = CompositionAttributeData {
        attribute: WCA_ACCENT_POLICY,
        data: &policy,
        size: std::mem::size_of::<AccentPolicy>(),
    };
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return false };
        let Some(proc) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return false };
        let set: unsafe extern "system" fn(HWND, *mut CompositionAttributeData) -> BOOL =
            std::mem::transmute(proc);
        set(HWND(raw as *mut _), &mut data).as_bool()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_window_cannot_enable_mica() {
        assert!(!enable_mica(0));
    }
}
