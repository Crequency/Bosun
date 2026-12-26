//! 宿主窗口句柄。
//!
//! WebView2 的 controller 必须挂在一个父 HWND 下，而父窗口是 GPUI 的顶层窗口。
//! GPUI 不直接暴露 HWND，只实现 raw-window-handle；这里做唯一的转换点，
//! 让 bosun-ui / bosun-preview 都不出现裸 HWND 类型（crate 约定见 lib.rs）。
//!
//! 为什么不做成 trait 扩展：调用方只有一处（root 的预览同步），
//! 一个自由函数比给所有类型加 impl 更容易在 code review 时看清边界。

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CombineRgn, CreateRectRgn, DeleteObject, GetWindowRgnBox, MONITOR_DEFAULTTONEAREST, MonitorFromPoint,
    RGN_ERROR, RGN_OR, SetRectRgn, SetWindowRgn,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetActiveWindow, GetFocus, SetActiveWindow, SetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GWL_EXSTYLE, GWL_STYLE, GWLP_HWNDPARENT,
    GetClientRect, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsIconic,
    MA_NOACTIVATE, SetWindowLongPtrW, SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER,
    SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, HTTRANSPARENT, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_NCHITTEST,
    SPI_GETCLIENTAREAANIMATION, SWP_NOCOPYBITS, SWP_SHOWWINDOW, SystemParametersInfoW,
    WS_CAPTION, WS_EX_NOACTIVATE, WS_POPUP, WS_THICKFRAME, WS_VISIBLE,
};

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

/// 模态弹窗期间临时禁用宿主窗口（EnableWindow）；关闭时恢复。
pub fn set_enabled(raw: isize, enabled: bool) {
    if raw == 0 {
        return;
    }
    unsafe {
        let _ = EnableWindow(HWND(raw as *mut _), enabled);
    }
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

pub fn attach_popup(popup: isize, owner: isize, activate: bool) {
    let hwnd = HWND(popup as *mut _);
    crate::mica::disable_popup_transitions(hwnd);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner);
        if activate {
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
        let _ = SetWindowSubclass(hwnd, Some(nonactivating_popup_proc), 0, 0);
    }
}

pub fn put_popup_on_top(raw: isize) -> windows::core::Result<()> {
    unsafe {
        SetWindowPos(HWND(raw as *mut _), Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
            0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER)
    }
}

pub fn is_foreground(raw: isize) -> bool {
    raw != 0 && unsafe { GetForegroundWindow() == HWND(raw as *mut _) }
}

pub fn is_active(raw: isize) -> bool {
    raw != 0 && unsafe { GetActiveWindow() == HWND(raw as *mut _) }
}

pub fn has_keyboard_focus(raw: isize) -> bool {
    raw != 0 && unsafe { GetFocus() == HWND(raw as *mut _) }
}

pub fn transfer_focus(from: isize, to: isize) {
    // A menu must never bring Bosun back in front after the user switches apps.
    if is_foreground(from) {
        let target = HWND(to as *mut _);
        unsafe {
            let _ = SetActiveWindow(target);
            if is_active(to) {
                let _ = SetFocus(Some(target));
            }
        }
    }
}

unsafe extern "system" fn nonactivating_popup_proc(
    hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, id: usize, data: usize,
) -> LRESULT {
    // GPUI 的默认过程会在 WM_MOUSEACTIVATE 里显式激活窗口。
    if message == WM_MOUSEACTIVATE { return LRESULT(MA_NOACTIVATE as isize); }
    if message == WM_NCHITTEST && data > 0 {
        if let Ok(client) = client_screen_rect(hwnd) {
            let shape = PopupShape { dpi: data & 0xffff };
            let hidden = ((data as isize) >> 16) as i32;
            let inset = shape.shadow_inset();
            let x = lparam.0 as i16 as i32 - client.left - inset;
            let y = (lparam.0 >> 16) as i16 as i32 - client.top - inset - hidden.max(0);
            let width = client.right - client.left - 2 * inset;
            let height = client.bottom - client.top - 2 * inset - hidden.abs();
            if !shape.contains(width, height, x, y) {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
    }
    unsafe {
        if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(nonactivating_popup_proc), id);
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

/// 菜单落点可能在宿主窗口横跨的另一块屏幕上；以该屏幕的 DPI 定位。
pub fn popup_monitor(raw: isize, x: i32, y: i32) -> windows::core::Result<(u64, i32, i32, f32)> {
    let mut point = POINT { x, y };
    let mut dpi_x = 0;
    let mut dpi_y = 0;
    unsafe {
        ClientToScreen(HWND(raw as *mut _), &mut point).ok()?;
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)?;
        Ok((monitor.0 as u64, point.x, point.y, dpi_x as f32 / 96.))
    }
}

fn client_screen_rect(hwnd: HWND) -> windows::core::Result<RECT> {
    let mut client = RECT::default();
    let mut origin = POINT::default();
    unsafe {
        GetClientRect(hwnd, &mut client)?;
        ClientToScreen(hwnd, &mut origin).ok()?;
    }
    Ok(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x + client.right,
        bottom: origin.y + client.bottom,
    })
}

/// 两个客户区都用屏幕物理像素，避免跨屏时混用不同 DPI 的逻辑坐标。
pub fn popup_horizontal_span(owner: isize, popup: isize) -> Option<(f32, f32)> {
    let main = client_screen_rect(HWND(owner as *mut _)).ok()?;
    let menu = client_screen_rect(HWND(popup as *mut _)).ok()?;
    let width = (main.right - main.left) as f32;
    if width <= 0. || menu.right <= menu.left {
        return None;
    }
    Some(((menu.left - main.left) as f32 / width, (menu.right - main.left) as f32 / width))
}

/// show=false 时 GPUI 延迟到激活才应用初始位置。菜单不激活，在隐藏时
/// 先移到目标屏幕，再按该屏的非客户区尺寸校正落点。
pub fn prepare_popup(raw: isize, x: i32, y: i32, width: i32, height: i32) -> windows::core::Result<()> {
    let hwnd = HWND(raw as *mut _);
    let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;
    unsafe {
        SetWindowPos(hwnd, None, x, y, width, height, flags)?;
        let mut outer = RECT::default();
        GetWindowRect(hwnd, &mut outer)?;
        let client = client_screen_rect(hwnd)?;
        SetWindowPos(
            hwnd, None, x + outer.left - client.left, y + outer.top - client.top,
            width + (outer.right - outer.left) - (client.right - client.left),
            height + (outer.bottom - outer.top) - (client.bottom - client.top), flags,
        )
    }
}

/// 材质、阴影和鼠标命中共用物理半径。仅命中测试和 GDI 回退取整。
#[derive(Clone, Copy)]
pub struct PopupShape {
    dpi: usize,
}

impl PopupShape {
    pub const RADIUS_DIP: f32 = 9.;

    // 低 16 位是 DPI，高位保存未展开的物理高度。正数从顶边裁，负数从底边裁。
    fn hit_clip(self, hwnd: HWND, hidden: i32) {
        let data = self.dpi | ((hidden as usize) << 16);
        unsafe { let _ = SetWindowSubclass(hwnd, Some(nonactivating_popup_proc), 0, data); }
    }

    pub fn reveal(self, raw: isize, mica: &crate::mica::PopupMaterial, hidden: i32, height: i32) -> bool {
        if mica.reveal(hidden, height).is_err() { return false; }
        self.hit_clip(HWND(raw as *mut _), hidden);
        true
    }

    /// 没有原生材质层（26H2 进程内 frost）时只更新命中裁切；画面裁切由 GPUI 布局完成。
    pub fn clip_hit(self, raw: isize, hidden: i32) {
        self.hit_clip(HWND(raw as *mut _), hidden);
    }

    pub fn shadow_inset(self) -> i32 {
        // 3 倍模糊半径 + 纵向偏移，再留 1 DIP 透明余量。
        (18. * self.dpi as f32 / 96.).round() as i32
    }

    pub fn radius(self, width: i32, height: i32) -> f32 {
        (Self::RADIUS_DIP * self.dpi as f32 / 96.).min(width.min(height) as f32 * 0.5)
    }

    fn cut(radius: f32, row: i32) -> i32 {
        // 按像素中心采样四分之一圆，边界采用左闭右开区间。
        let dy = (radius - row as f32 - 0.5).max(0.);
        (radius - (radius * radius - dy * dy).sqrt()).round() as i32
    }

    fn contains(self, width: i32, height: i32, x: i32, y: i32) -> bool {
        if y < 0 || y >= height || x < 0 || x >= width {
            return false;
        }
        let cut = Self::cut(self.radius(width, height), y.min(height - 1 - y));
        x >= cut && x < width - cut
    }

    /// 从上往下合并宽度相同的行，返回 (起始行, 结束行, 两侧各缩进的像素数)。
    fn bands(self, width: i32, height: i32) -> impl Iterator<Item = (i32, i32, i32)> {
        let radius = self.radius(width, height);
        let rows = (radius.ceil() as i32).min(height / 2);
        let mut top = 0;
        std::iter::from_fn(move || {
            if top >= height { return None; }
            let start = top;
            let cut = Self::cut(radius, top.min(height - 1 - top));
            loop {
                top = if top == rows { (height - rows).max(top + 1) } else { top + 1 };
                if top >= height || Self::cut(radius, top.min(height - 1 - top)) != cut {
                    break;
                }
            }
            Some((start, top, cut))
        })
    }
}

fn set_popup_region(raw: isize, shape: Option<PopupShape>) -> windows::core::Result<()> {
    let hwnd = HWND(raw as *mut _);
    unsafe {
        let Some(shape) = shape else {
            if GetWindowRgnBox(hwnd, &mut RECT::default()) != RGN_ERROR {
                SetWindowRgn(hwnd, None, true);
            }
            return Ok(());
        };
        let client = client_screen_rect(hwnd)?;
        let mut outer = RECT::default();
        GetWindowRect(hwnd, &mut outer)?;
        let left = client.left - outer.left;
        let top = client.top - outer.top;
        let width = client.right - client.left;
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_invalid() {
            return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        }
        let band = CreateRectRgn(0, 0, 0, 0);
        let complete = !band.is_invalid() && shape.bands(width, client.bottom - client.top).all(|(y, end, cut)| {
            SetRectRgn(band, left + cut, top + y, left + width - cut, top + end).as_bool()
                && CombineRgn(Some(region), Some(region), Some(band), RGN_OR) != RGN_ERROR
        });
        if !band.is_invalid() {
            let _ = DeleteObject(band.into());
        }
        if !complete || SetWindowRgn(hwnd, Some(region), true) == 0 {
            // Windows takes ownership of the region only on success.
            let error = windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL);
            let _ = DeleteObject(region.into());
            return Err(error);
        }
    }
    Ok(())
}

pub struct PopupFrame {
    style: isize,
    pub shape: PopupShape,
}

impl PopupFrame {
    pub fn remove(raw: isize, scale: f32) -> windows::core::Result<Self> {
        let shape = PopupShape { dpi: (scale * 96.).round() as usize };
        let hwnd = HWND(raw as *mut _);
        let original = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        let frameless = (original & !((WS_CAPTION | WS_THICKFRAME).0 as isize)) | WS_POPUP.0 as isize;
        Self::apply(hwnd, frameless, shape.shadow_inset())?;
        shape.hit_clip(hwnd, 0);
        Ok(Self { style: original, shape })
    }

    pub fn restore(self, raw: isize) -> windows::core::Result<()> {
        let hwnd = HWND(raw as *mut _);
        Self::apply(hwnd, self.style, -self.shape.shadow_inset())?;
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(nonactivating_popup_proc), 0, 0);
        }
        Ok(())
    }

    fn apply(hwnd: HWND, style: isize, outset: i32) -> windows::core::Result<()> {
        let before = client_screen_rect(hwnd)?;
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;
        unsafe {
            // 原始样式可能在弹窗尚未显示时保存，恢复窗框不改变可见性。
            let visible = WS_VISIBLE.0 as isize;
            let style = (style & !visible) | (GetWindowLongPtrW(hwnd, GWL_STYLE) & visible);
            SetWindowLongPtrW(hwnd, GWL_STYLE, style);
            SetWindowPos(hwnd, None, 0, 0, 0, 0, flags | SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE)?;

            // Preserve the menu surface and add or remove transparent room for
            // its shadow around it, so the anchor stays at the pointer.
            let after = client_screen_rect(hwnd)?;
            let mut outer = RECT::default();
            GetWindowRect(hwnd, &mut outer)?;
            SetWindowPos(
                hwnd, None,
                before.left - (after.left - outer.left) - outset,
                before.top - (after.top - outer.top) - outset,
                (before.right - before.left) + (after.left - outer.left) + (outer.right - after.right) + outset * 2,
                (before.bottom - before.top) + (after.top - outer.top) + (outer.bottom - after.bottom) + outset * 2,
                flags,
            )
        }
    }
}

/// Move popup content and its native backdrop in the same compositor update.
pub fn translate_popup(raw: isize, material: Option<&crate::mica::PopupMica>, dy: i32) -> windows::core::Result<()> {
    let hwnd = HWND(raw as *mut _);
    let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER | SWP_NOSIZE;
    let mut outer = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut outer)?;
        let Some(material) = material else {
            return SetWindowPos(hwnd, None, outer.left, outer.top + dy, 0, 0, flags);
        };
        let layer = HWND(material.raw_window() as *mut _);
        let mut backdrop = RECT::default();
        GetWindowRect(layer, &mut backdrop)?;
        let batch = DeferWindowPos(BeginDeferWindowPos(2)?, hwnd, None, outer.left, outer.top + dy, 0, 0, flags)?;
        let batch = DeferWindowPos(batch, layer, None, backdrop.left, backdrop.top + dy, 0, 0, flags)?;
        EndDeferWindowPos(batch)
    }
}

pub fn menu_animation_enabled() -> bool {
    let mut enabled = 0i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION, 0, Some((&mut enabled as *mut i32).cast()), Default::default(),
        ).is_ok() && enabled != 0
    }
}

/// 一次提交菜单与材质窗口的位置和可见性。禁止系统在扩展时搬运旧客户区，
/// 否则向上展开时旧内容会跟着顶边跳动一帧。
pub fn position_popup(
    raw: isize, material: Option<&crate::mica::PopupMaterial>, shape: Option<PopupShape>,
    menu_height: i32, pin_bottom: bool, hidden: i32,
) -> windows::core::Result<()> {
    let hwnd = HWND(raw as *mut _);
    let mut outer = RECT::default();
    let inner = client_screen_rect(hwnd)?;
    let inset = shape.map_or(0, PopupShape::shadow_inset);
    let width = inner.right - inner.left - 2 * inset;
    let delta = menu_height + 2 * inset - (inner.bottom - inner.top);
    let shift = if pin_bottom { -delta } else { 0 };
    let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
    if delta != 0 { flags |= SWP_NOCOPYBITS; }
    crate::mica::set_popup_system_corners(raw, shape.is_none());
    let mut fallback = None;
    if let Some(mica) = material {
        crate::mica::set_popup_system_corners(mica.raw_window(), shape.is_none());
        let radius = shape.map(|s| s.radius(width, menu_height));
        if mica.clip(width, menu_height, radius, hidden).is_err() {
            fallback = shape;
        }
        if let Some(shape) = shape {
            shape.hit_clip(hwnd, if fallback.is_none() { hidden } else { 0 });
        }
    }
    unsafe {
        GetWindowRect(hwnd, &mut outer)?;
        let mut batch = DeferWindowPos(
            BeginDeferWindowPos(2)?, hwnd, None, outer.left, outer.top + shift,
            outer.right - outer.left, outer.bottom - outer.top + delta, flags | SWP_NOZORDER,
        )?;
        if let Some(mica) = material {
            batch = DeferWindowPos(
                batch, HWND(mica.raw_window() as *mut _), Some(hwnd),
                inner.left + inset, inner.top + shift + inset, width, menu_height, flags,
            )?;
        }
        EndDeferWindowPos(batch)?;
    }
    if let Some(mica) = material {
        set_popup_region(mica.raw_window(), fallback)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::PopupShape;

    #[test]
    fn popup_bands_match_hit_test_at_fractional_scales() {
        for dpi in [96, 120, 144, 168, 192, 240] {
            let shape = PopupShape { dpi };
            for (width, height) in [(510, 326), (510, 737), (425, 613), (21, 17), (24, 1)] {
                let mut next = 0;
                for (start, end, cut) in shape.bands(width, height) {
                    assert_eq!(start, next);
                    assert!(start < end && end <= height);
                    for y in start..end {
                        assert!(!shape.contains(width, height, cut - 1, y));
                        assert!(shape.contains(width, height, cut, y));
                        assert!(shape.contains(width, height, width - 1 - cut, y));
                        assert!(!shape.contains(width, height, width - cut, y));
                    }
                    next = end;
                }
                assert_eq!(next, height);
                assert!(!shape.contains(width, height, width / 2, -1));
                assert!(!shape.contains(width, height, width / 2, height));
            }
        }
    }

    #[test]
    fn popup_corners_leave_the_shadow_click_through() {
        let shape = PopupShape { dpi: 144 };
        assert_eq!(shape.shadow_inset(), 27);
        assert_eq!(shape.bands(510, 326).next(), Some((0, 1, 10)));
        for (x, y) in [(0, 0), (509, 0), (0, 325), (509, 325), (3, 3)] {
            assert!(!shape.contains(510, 326, x, y));
        }
        assert!(shape.contains(510, 326, 4, 4));
        assert!(shape.contains(510, 326, 0, 13));
    }
}
