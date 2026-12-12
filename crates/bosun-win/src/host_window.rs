//! 宿主窗口句柄。
//!
//! WebView2 的 controller 必须挂在一个父 HWND 下，而父窗口是 GPUI 的顶层窗口。
//! GPUI 不直接暴露 HWND，只实现 raw-window-handle；这里做唯一的转换点，
//! 让 bosun-ui / bosun-preview 都不出现裸 HWND 类型（crate 约定见 lib.rs）。
//!
//! 为什么不做成 trait 扩展：调用方只有一处（root 的预览同步），
//! 一个自由函数比给所有类型加 impl 更容易在 code review 时看清边界。

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

/// 取窗口的 Win32 HWND（以 isize 传，见 lib.rs 的约定）。非 Win32 或未建窗时是 None。
pub fn hwnd_of<T: HasWindowHandle>(window: &T) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as isize),
        _ => None,
    }
}

/// 窗口当前是不是最小化（`IsIconic`）。
///
/// 为什么不用 GPUI 的 `Window::is_visible()`：它在最小化时**仍然是 true**（Windows 上
/// `WS_VISIBLE` 不会因为最小化而清掉，gpui 的 visibility 只看合成器是否在出帧）。
/// 预览面的空闲销毁要求"最小化 1 分钟就销毁"，判据必须是真实的窗口状态。
pub fn is_minimized(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { IsIconic(HWND(hwnd as *mut core::ffi::c_void)).as_bool() }
}

/// 把系统键盘焦点还给宿主窗口（Esc 从 WebView2 回列表时用）。
///
/// 只设 GPUI 的内部 focus 不够：键盘事件是按 HWND 分发的，焦点还在 WebView2 的
/// 子窗口上时，页面照样吞掉按键。所以这里先 SetFocus 顶层窗口，再由 GPUI 决定
/// 具体控件。SetFocus 返回上一个焦点窗口，失败时是空句柄，这里不关心。
pub fn focus_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = SetFocus(Some(HWND(hwnd as *mut core::ffi::c_void)));
    }
}
