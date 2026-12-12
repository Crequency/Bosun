//! 无边框窗口的非客户区语义（Qt `window_chrome.cpp` 的 Rust 版）。
//!
//! GPUI 只做两件事：把 `window_control_area` 的矩形翻译成
//! HTCAPTION / HTMINBUTTON / HTMAXBUTTON / HTCLOSE，以及自己算**上边**那一小条缩放热区。
//! 还剩三块没人管，都在这里补：
//!
//! 1. **caption 悬停**：NC 区收不到 GPUI 的 enter/leave（元素级 hover 也不会触发），
//!    所以高亮要靠外部采样。这里给 `caption_hover()`：读真实光标位置，
//!    换算成客户区坐标，问"落在哪个 caption 按钮上"。调用方以 60ms 节奏轮询即可
//!    （Qt 走的是 WM_NCMOUSEMOVE，GPUI 没有等价回调）。
//! 2. **8 DIP 缩放边框**：frameless 窗口客户区覆盖整窗后，系统的边框命中被抹掉，
//!    真是 1px；Qt 实测 8 DIP 才抓得住。这里替换窗口过程，只接管 WM_NCHITTEST 的
//!    "最外 8 DIP" 与"caption 按钮"两段，其余原样交回 GPUI。
//! 3. **命中可测**：`hittest(code)` 把 return 值翻成名字，
//!    探针据此断言"边框真的 8 DIP / 按钮真的优先于边框"，不需要人去点。
//!
//! 顺序照 Qt：**caption 按钮优先于边框**。按钮贴住客户区右上角，如果先判边框，
//! 顶部 8 DIP 的关闭按钮会变成 HTTOPRIGHT，那一条就点不动了。

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
// ScreenToClient / ClientToScreen 在 GDI 命名空间（不是 WindowsAndMessaging），
// 与 GetCursorPos / WindowFromPoint 分属两个模块——windows crate 就是这样切分的。
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetClientRect, GetCursorPos, IsIconic, IsWindowVisible,
    IsZoomed, SendMessageW, SetWindowLongPtrW, WindowFromPoint, GWLP_WNDPROC,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTCLOSE, HTLEFT, HTMAXBUTTON,
    HTMINBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, WM_NCHITTEST, WNDPROC,
};

/// caption 按钮宽度（DIP）：48 高的顶栏配 46 宽，与 Win11 原生比例一致（Qt 同值）。
pub const CAPTION_BUTTON_WIDTH_DIP: f32 = 46.0;
/// 标题栏高度（DIP）：caption 按钮高度 = 整条顶栏，按不到下半截等于少一半目标。
pub const TITLEBAR_HEIGHT_DIP: f32 = 48.0;
/// 缩放热区（DIP）。8 是 Windows 常见值，也是 Qt 线实测的手感值。
pub const RESIZE_BORDER_DIP: f32 = 8.0;
/// caption 悬停采样间隔（毫秒）。60ms ≈ 一帧，人手移动不会漏掉，也不至于持续占 CPU。
pub const CAPTION_POLL_MS: u64 = 60;

/// 客户区坐标（物理像素）→ caption 按钮几何。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptionMetrics {
    pub button_width: i32,
    pub button_height: i32,
    pub right: i32,
}

/// 三个 caption 按钮的机器名（与探针 state.captionHover 的取值一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptionPart {
    #[default]
    None,
    Min,
    Max,
    Close,
}

impl CaptionPart {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Min => "min",
            Self::Max => "max",
            Self::Close => "close",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "" => Some(Self::None),
            "min" | "minimize" => Some(Self::Min),
            "max" | "maximize" => Some(Self::Max),
            "close" => Some(Self::Close),
            _ => None,
        }
    }
}

/// 客户区尺寸 + DPI → 三个按钮的矩形（物理像素）。
pub fn metrics_for(hwnd: isize) -> Option<CaptionMetrics> {
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    if hwnd.0.is_null() {
        return None;
    }
    let mut client = RECT::default();
    unsafe { GetClientRect(hwnd, &mut client) }.ok()?;
    let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    let scale = if scale > 0.0 { scale } else { 1.0 };
    Some(CaptionMetrics {
        button_width: (CAPTION_BUTTON_WIDTH_DIP * scale).round() as i32,
        button_height: (TITLEBAR_HEIGHT_DIP * scale).round() as i32,
        right: client.right,
    })
}

/// 客户区坐标（物理像素）落在哪个按钮上。右起依次 close / max / min。
pub fn caption_button_at(metrics: &CaptionMetrics, x: i32, y: i32) -> CaptionPart {
    if y < 0 || y >= metrics.button_height || metrics.button_width <= 0 {
        return CaptionPart::None;
    }
    let close_left = metrics.right - metrics.button_width;
    let max_left = close_left - metrics.button_width;
    let min_left = max_left - metrics.button_width;
    if x >= close_left && x < metrics.right {
        CaptionPart::Close
    } else if x >= max_left && x < close_left {
        CaptionPart::Max
    } else if x >= min_left && x < max_left {
        CaptionPart::Min
    } else {
        CaptionPart::None
    }
}

/// 真实光标下的 caption 按钮。光标不在本窗口上（或窗口最小化）时返回 None。
///
/// 为什么要 `WindowFromPoint`：只看坐标会把"别的窗口盖住我们"也算成悬停，
/// 用户拖动别的窗口从我们标题栏上方经过时就会莫名其妙亮一下。
pub fn caption_hover(hwnd: isize) -> Option<CaptionPart> {
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if window.0.is_null() {
        return None;
    }
    unsafe {
        // 最小化/隐藏时 DWM 不播 caption hover，我们也不该亮。
        if IsIconic(window).as_bool() || !IsWindowVisible(window).as_bool() {
            return None;
        }
        let mut point = POINT::default();
        GetCursorPos(&mut point).ok()?;
        if WindowFromPoint(point) != window {
            return None;
        }
        if !ScreenToClient(window, &mut point).as_bool() {
            return None;
        }
        let metrics = metrics_for(hwnd)?;
        match caption_button_at(&metrics, point.x, point.y) {
            CaptionPart::None => None,
            part => Some(part),
        }
    }
}

// ---- WM_NCHITTEST 接管 ----

/// 原窗口过程。GPUI 用 `SetWindowLongPtrW(GWLP_WNDPROC)` 装过一次，
/// 我们再套一层，所以必须记下它才能把不处理的消息链回去。
static PREVIOUS_PROC: AtomicIsize = AtomicIsize::new(0);
/// 我们只接管自己那个窗口；其它 HWND 一律走原过程（防御：进程里将来若有多窗口）。
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);

/// 装 8 DIP 缩放边框。必须在窗口所属线程调用（SetWindowLongPtrW 的限制）。
///
/// 返回 false 表示没装上：原过程取不到或者替换失败。上层把结果写进 state，
/// 不能让"代码里写了 8 DIP"和"实际没生效"混为一谈。
pub fn install_hittest(hwnd: isize) -> bool {
    if hwnd == 0 || TARGET_HWND.load(Ordering::Relaxed) == hwnd {
        return true;
    }
    let window = HWND(hwnd as *mut core::ffi::c_void);
    let previous = unsafe {
        SetWindowLongPtrW(
            window,
            GWLP_WNDPROC,
            chrome_window_proc as *const () as usize as isize,
        )
    };
    if previous == 0 {
        return false;
    }
    PREVIOUS_PROC.store(previous, Ordering::Relaxed);
    TARGET_HWND.store(hwnd, Ordering::Relaxed);
    true
}

unsafe extern "system" fn chrome_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCHITTEST && hwnd.0 as isize == TARGET_HWND.load(Ordering::Relaxed) {
        if let Some(code) = hit_test(hwnd, lparam) {
            return LRESULT(code);
        }
    }
    let previous: isize = PREVIOUS_PROC.load(Ordering::Relaxed);
    let previous: WNDPROC = std::mem::transmute(previous);
    match previous {
        Some(proc_fn) => unsafe { CallWindowProcW(Some(proc_fn), hwnd, message, wparam, lparam) },
        None => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// 命中判定：caption 按钮 → 8 DIP 边框 → 交回 GPUI。
unsafe fn hit_test(hwnd: HWND, lparam: LPARAM) -> Option<isize> {
    // 最大化时贴屏幕边缘：没有边框可拖，也不该返回 HTTOP 让用户把窗口拽下来。
    if unsafe { IsZoomed(hwnd).as_bool() } {
        return None;
    }
    let metrics = metrics_for(hwnd.0 as isize)?;
    let mut point = POINT {
        x: (lparam.0 & 0xffff) as u16 as i16 as i32,
        y: ((lparam.0 >> 16) & 0xffff) as u16 as i16 as i32,
    };
    if !unsafe { ScreenToClient(hwnd, &mut point) }.as_bool() {
        return None;
    }

    // 1) caption 按钮优先：按钮贴住右上角，不能被顶部/右侧的边框热区吞掉。
    match caption_button_at(&metrics, point.x, point.y) {
        CaptionPart::Close => return Some(HTCLOSE as isize),
        CaptionPart::Max => return Some(HTMAXBUTTON as isize),
        CaptionPart::Min => return Some(HTMINBUTTON as isize),
        CaptionPart::None => {}
    }

    // 2) 最外 8 DIP 的缩放边框。
    let mut client = RECT::default();
    unsafe { GetClientRect(hwnd, &mut client) }.ok()?;
    let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let border = (RESIZE_BORDER_DIP * scale).round() as i32;
    let on_left = point.x >= 0 && point.x < border;
    let on_right = point.x < client.right && point.x >= client.right - border;
    let on_top = point.y >= 0 && point.y < border;
    let on_bottom = point.y < client.bottom && point.y >= client.bottom - border;
    if !on_left && !on_right && !on_top && !on_bottom {
        return None;
    }
    let code = if on_top && on_left {
        HTTOPLEFT
    } else if on_top && on_right {
        HTTOPRIGHT
    } else if on_bottom && on_left {
        HTBOTTOMLEFT
    } else if on_bottom && on_right {
        HTBOTTOMRIGHT
    } else if on_left {
        HTLEFT
    } else if on_right {
        HTRIGHT
    } else if on_top {
        HTTOP
    } else {
        HTBOTTOM
    };
    Some(code as isize)
}

/// 读一次真实的 WM_NCHITTEST 返回值（探针用）。
///
/// 走 `SendMessageW` 而不是复制一份判定逻辑：探针要证明的是"窗口过程真的这么答"，
/// 自己再算一遍只能证明"公式一样"。坐标是客户区坐标（逻辑 DIP 按调用方给的 DPI 换算由调用方负责，
/// 这里收物理像素）。
pub fn hittest_probe(hwnd: isize, client_x: i32, client_y: i32) -> Option<isize> {
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if window.0.is_null() {
        return None;
    }
    let mut point = POINT {
        x: client_x,
        y: client_y,
    };
    unsafe {
        if !ClientToScreen(window, &mut point).as_bool() {
            return None;
        }
        let lparam = (((point.y as u16 as u32) << 16) | (point.x as u16 as u32)) as isize;
        let result = SendMessageW(window, WM_NCHITTEST, Some(WPARAM(0)), Some(LPARAM(lparam)));
        Some(result.0)
    }
}

/// WM_NCHITTEST 返回值 → 名字（探针断言用的机器名）。
pub fn hittest_name(code: isize) -> &'static str {
    match code as u32 {
        value if value == HTCLOSE => "close",
        value if value == HTMAXBUTTON => "maxbutton",
        value if value == HTMINBUTTON => "minbutton",
        value if value == HTLEFT => "left",
        value if value == HTRIGHT => "right",
        value if value == HTTOP => "top",
        value if value == HTTOPLEFT => "topleft",
        value if value == HTTOPRIGHT => "topright",
        value if value == HTBOTTOM => "bottom",
        value if value == HTBOTTOMLEFT => "bottomleft",
        value if value == HTBOTTOMRIGHT => "bottomright",
        value if value == HTCLIENT => "client",
        value if value == HTCAPTION => "caption",
        _ => "other",
    }
}
