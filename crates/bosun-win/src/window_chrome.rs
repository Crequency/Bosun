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
//!
//! 本轮（M6）补两条：
//! 4. **最大化状态上报**：GPUI 的 `window.is_maximized()` 只在 UI 线程、只在它自己的
//!    渲染路径里可读；标题栏要按状态换字形，命中判定又跑在窗口过程里，两边都需要一个
//!    **同一时刻、同一份**的值。所以由窗口过程盯 `WM_SIZE` 维护一个原子量，
//!    渲染与 `state.maximized` 都读它（见 `is_maximized()`）。
//! 5. **caption 按钮由我们自己执行**：点击（`WM_NCLBUTTONDOWN` + HTMINBUTTON/HTMAXBUTTON/
//!    HTCLOSE）→ `WM_SYSCOMMAND`。GPUI 自己那套走的是"记住按下的是哪颗、松开时
//!    ShowWindowAsync"，依赖它从**悬停命中**推出来的 `nc_button_pressed`；两者一旦不一致
//!    （最大化后布局变了、光标没动），点击就落空。交给系统命令后只有一个执行者，
//!    副作用是 DWM 的最小化/最大化过渡也仍然走标准窗口路径。

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
// ScreenToClient / ClientToScreen 在 GDI 命名空间（不是 WindowsAndMessaging），
// 与 GetCursorPos / WindowFromPoint 分属两个模块——windows crate 就是这样切分的。
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetClientRect, GetCursorPos, GetWindowLongPtrW, IsIconic,
    IsWindowVisible, IsZoomed, SendMessageW, SetWindowLongPtrW, SetWindowPos, WindowFromPoint,
    DBT_CONFIGCHANGED, DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVNODES_CHANGED,
    GWL_EXSTYLE, GWL_STYLE, GWLP_WNDPROC, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION,
    HTCLIENT, HTCLOSE, HTLEFT, HTMAXBUTTON, HTMINBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT,
    SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, WM_DEVICECHANGE, WM_NCHITTEST, WM_NCLBUTTONDOWN,
    WM_NCLBUTTONUP, WM_SIZE, WM_SYSCOMMAND, WNDPROC, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_NOREDIRECTIONBITMAP, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};

/// caption 按钮宽度（DIP）：48 高的顶栏配 46 宽，与 Win11 原生比例一致（Qt 同值）。
pub const CAPTION_BUTTON_WIDTH_DIP: f32 = 46.0;
/// 标题栏高度（DIP）：caption 按钮高度 = 整条顶栏，按不到下半截等于少一半目标。
pub const TITLEBAR_HEIGHT_DIP: f32 = 48.0;
/// 缩放热区（DIP）。8 是 Windows 常见值，也是 Qt 线实测的手感值。
pub const RESIZE_BORDER_DIP: f32 = 8.0;
/// caption 悬停采样间隔（毫秒）。60ms ≈ 一帧，人手移动不会漏掉，也不至于持续占 CPU。
pub const CAPTION_POLL_MS: u64 = 60;

// ---- 窗口状态的单一来源（窗口过程写、渲染与 state 读）----

/// 当前窗口是否最大化。
///
/// 为什么要一个原子量而不是问 GPUI：命中判定与 `WM_SIZE` 都在窗口过程里（消息线程），
/// `App`/窗口实体在那里拿不到；而标题栏的标题字形在渲染路径里（UI 线程）需要同一个值。
/// 由窗口过程在 `WM_SIZE` 里用 `IsZoomed` 现读现写，两边的口径就只可能一致。
static MAXIMIZED: AtomicBool = AtomicBool::new(false);

/// 最近一次由**我们**下发的 `WM_SYSCOMMAND`（SC_* 码）。探针据此证明
/// "点 caption 按钮真的走到了系统命令"，而不是只在界面上画了一次。
static LAST_SYSCOMMAND: AtomicI64 = AtomicI64::new(0);

/// 当前最大化状态（窗口过程维护，见 `MAXIMIZED`）。
pub fn is_maximized() -> bool {
    MAXIMIZED.load(Ordering::Relaxed)
}

/// 由 UI 线程兜底写一次：`refresh_metrics` 每轮 state 都从 GPUI 侧现读 `IsZoomed`，
/// 窗口过程若因任何原因没收到 `WM_SIZE`（例如我们用 SetWindowPos 改了样式），这里也能纠回来。
pub fn set_maximized(value: bool) {
    MAXIMIZED.store(value, Ordering::Relaxed);
}

/// 最近一次下发的系统命令码（0 = 还没有）。
pub fn last_syscommand() -> i64 {
    LAST_SYSCOMMAND.load(Ordering::Relaxed)
}

/// 系统命令码 → 机器名（探针断言用）。
fn syscommand_name(code: i64) -> &'static str {
    match code as u32 {
        value if value == SC_MINIMIZE => "minimize",
        value if value == SC_MAXIMIZE => "maximize",
        value if value == SC_RESTORE => "restore",
        value if value == SC_CLOSE => "close",
        _ => "none",
    }
}

/// 客户区坐标（物理像素）下这颗按钮该发的系统命令。
///
/// 最大化/还原的判定用 `IsZoomed`（现读），不用缓存：这条路径就是要"点下去那一刻窗口是什么样"。
fn syscommand_for_part(hwnd: HWND, part: CaptionPart) -> Option<(u32, &'static str)> {
    match part {
        CaptionPart::Min => Some((SC_MINIMIZE, "minimize")),
        CaptionPart::Max => {
            let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
            Some(if zoomed {
                (SC_RESTORE, "restore")
            } else {
                (SC_MAXIMIZE, "maximize")
            })
        }
        CaptionPart::Close => Some((SC_CLOSE, "close")),
        CaptionPart::None => None,
    }
}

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
    // 装上窗口过程的那一刻先同步一次窗口状态：会话恢复成最大化启动时，
    // 首帧标题栏就要画 restore 字形，不能等第一次 WM_SIZE。
    MAXIMIZED.store(unsafe { IsZoomed(window).as_bool() }, Ordering::Relaxed);
    true
}

unsafe extern "system" fn chrome_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ours = hwnd.0 as isize == TARGET_HWND.load(Ordering::Relaxed);
    if ours {
        match message {
            WM_DEVICECHANGE => {
                if matches!(wparam.0 as u32, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE | DBT_DEVNODES_CHANGED | DBT_CONFIGCHANGED) {
                    crate::drives::device_changed();
                }
            }
            WM_NCHITTEST => {
                if let Some(code) = unsafe { hit_test(hwnd, lparam) } {
                    return LRESULT(code);
                }
            }
            WM_NCLBUTTONDOWN => {
                // 命中码就是"哪颗按钮被按下"：HTMINBUTTON/HTMAXBUTTON/HTCLOSE 由**我们**执行，
                // 这样点击不依赖 GPUI 的悬停记忆（最大化后布局变了、光标没动时它会对不上）。
                let part = match wparam.0 as u32 {
                    value if value == HTCLOSE => CaptionPart::Close,
                    value if value == HTMAXBUTTON => CaptionPart::Max,
                    value if value == HTMINBUTTON => CaptionPart::Min,
                    _ => CaptionPart::None,
                };
                if let Some((code, _)) = syscommand_for_part(hwnd, part) {
                    LAST_SYSCOMMAND.store(code as i64, Ordering::Relaxed);
                    // 同步 SendMessage：SC_* 由 DefWindowProc 派发 WM_SYSCOMMAND → 状态切换，
                    // 返回前就已经完成（Qt 线同一写法）。吞掉这次 NCLBUTTONDOWN，
                    // 也就不会再有"GPUI 和系统各执行一次"的双击。
                    unsafe {
                        let _ = SendMessageW(hwnd, WM_SYSCOMMAND, Some(WPARAM(code as usize)), Some(LPARAM(0)));
                    }
                    return LRESULT(0);
                }
            }
            WM_SIZE => {
                // 先让 GPUI 处理尺寸，再读状态：最大化/还原都走这一条。
                let result = unsafe { chain(previous_proc(), hwnd, message, wparam, lparam) };
                MAXIMIZED.store(unsafe { IsZoomed(hwnd).as_bool() }, Ordering::Relaxed);
                return result;
            }
            _ => {}
        }
    }
    unsafe { chain(previous_proc(), hwnd, message, wparam, lparam) }
}

/// 取记录下来的原窗口过程（没有就是 `None` = 交回 `DefWindowProcW`）。
fn previous_proc() -> WNDPROC {
    let previous: isize = PREVIOUS_PROC.load(Ordering::Relaxed);
    unsafe { std::mem::transmute(previous) }
}

/// 把消息链回原过程。
unsafe fn chain(previous: WNDPROC, hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match previous {
        Some(proc_fn) => unsafe { CallWindowProcW(Some(proc_fn), hwnd, message, wparam, lparam) },
        None => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// 命中判定：caption 按钮 → （未最大化时）8 DIP 边框 → 交回 GPUI。
///
/// **caption 按钮必须在最大化判定之前**。P3 的实现是先 `if IsZoomed { return None }`，
/// 于是最大化窗口的三颗按钮完全不按坐标回答，而落到 GPUI 的"按当前悬停元素"那条路上——
/// 那条路读的是上一帧的 `mouse_hit_test`，最大化刚把布局换掉、光标又没动，
/// 输出来就是 HTCLIENT：点最大化按钮什么都不会发生（本轮用户报的"最大化后无法还原"）。
unsafe fn hit_test(hwnd: HWND, lparam: LPARAM) -> Option<isize> {
    let metrics = metrics_for(hwnd.0 as isize)?;
    let mut point = POINT {
        x: (lparam.0 & 0xffff) as u16 as i16 as i32,
        y: ((lparam.0 >> 16) & 0xffff) as u16 as i16 as i32,
    };
    if !unsafe { ScreenToClient(hwnd, &mut point) }.as_bool() {
        return None;
    }

    // 1) caption 按钮优先：按钮贴住右上角，不能被顶部/右侧的边框热区吞掉。
    //    最大化时同样回答——否则上面注释里那条"落到 GPUI 悬停记忆"的坑就回来了。
    match caption_button_at(&metrics, point.x, point.y) {
        CaptionPart::Close => return Some(HTCLOSE as isize),
        CaptionPart::Max => return Some(HTMAXBUTTON as isize),
        CaptionPart::Min => return Some(HTMINBUTTON as isize),
        CaptionPart::None => {}
    }

    // 2) 最大化时贴屏幕边缘：没有边框可拖，也不该返回 HTTOP 让用户把窗口拽下来。
    //    其余区域交回 GPUI（标题栏拖动、双击最大化、内容区点击都是它的地盘）。
    if unsafe { IsZoomed(hwnd).as_bool() } {
        return None;
    }

    // 3) 最外 8 DIP 的缩放边框。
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
        value if value == HTTRANSPARENT as u32 => "transparent",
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
// ---- 系统窗口样式（最小化/最大化过渡与 Snap Layouts 的前提）----

/// 一次样式调整的结果：**每一位都从窗口现读**，不按"我们设过"来报。
///
/// 存在的理由：`state.windowStyle` 是"当前窗口到底是不是标准窗口"的唯一证据。
/// 探针与人工排查都靠它，而不是靠读源码猜。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleReport {
    pub style: u32,
    pub ex_style: u32,
    /// 样式是否真的被改写过（false = 本来就有这些位，无需 SetWindowPos）。
    pub changed: bool,
}

impl StyleReport {
    pub fn has(style: u32, bit: u32) -> bool {
        style & bit != 0
    }

    /// 已置位的样式名。**只报真的置位的那些**：探针断言"有没有 WS_CAPTION"就看名单里在不在，
    /// 不用解析十六进制。序列化留在 bosun-app（本 crate 不做 JSON）。
    pub fn style_flags(&self) -> Vec<&'static str> {
        let table: [(u32, &'static str); 6] = [
            (WS_CAPTION.0, "caption"),
            (WS_SYSMENU.0, "sysmenu"),
            (WS_THICKFRAME.0, "thickFrame"),
            (WS_MAXIMIZEBOX.0, "maximizeBox"),
            (WS_MINIMIZEBOX.0, "minimizeBox"),
            (WS_POPUP.0, "popup"),
        ];
        table
            .iter()
            .filter(|(bit, _)| Self::has(self.style, *bit))
            .map(|(_, name)| *name)
            .collect()
    }

    /// 已置位的扩展样式名。`noRedirectionBitmap` 值得单独看：
    /// DComp 窗口靠它把画面直接交给合成器，DWM 因此拿不到窗口快照——
    /// 这是"最小化/最大化过渡不播"的根因候选（人工验证项，见 docs/notes-rust-chrome.md）。
    pub fn ex_style_flags(&self) -> Vec<&'static str> {
        let table: [(u32, &'static str); 2] = [
            (WS_EX_NOREDIRECTIONBITMAP.0, "noRedirectionBitmap"),
            (WS_EX_APPWINDOW.0, "appWindow"),
        ];
        table
            .iter()
            .filter(|(bit, _)| Self::has(self.ex_style, *bit))
            .map(|(_, name)| *name)
            .collect()
    }
}

/// 一次窗口/命中几何的快照（诊断"最大化后命中/点击不生效"这种两侧口径问题用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowProbe {
    /// `IsZoomed` 现值（系统的真话）。
    pub is_zoomed: bool,
    /// 窗口过程缓存的原子量（标题栏/state 读的那个）。
    pub cached_maximized: bool,
    pub client_x: i32,
    pub client_y: i32,
    pub client_width: i32,
    pub client_height: i32,
    pub dpi: u32,
}

/// 读窗口侧事实：系统状态、缓存状态、客户区、DPI。
///
/// 三个"最大化"口径（系统 IsZoomed / 我们的原子量 / GPUI 的 window.is_maximized()）必须一致，
/// 不一致就是本轮要排查的那类 bug。GPUI 那一侧由调用方补进来（本 crate 不依赖 gpui）。
pub fn window_probe(hwnd: isize) -> Option<WindowProbe> {
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if window.0.is_null() {
        return None;
    }
    let mut client = RECT::default();
    unsafe { GetClientRect(window, &mut client) }.ok()?;
    let mut origin = POINT::default();
    if !unsafe { ClientToScreen(window, &mut origin) }.as_bool() {
        return None;
    }
    Some(WindowProbe {
        is_zoomed: unsafe { IsZoomed(window).as_bool() },
        cached_maximized: is_maximized(),
        client_x: origin.x,
        client_y: origin.y,
        client_width: client.right,
        client_height: client.bottom,
        dpi: unsafe { GetDpiForWindow(window) },
    })
}

/// 读当前窗口样式（不改）。探针只读时用它。
pub fn style_snapshot(hwnd: isize) -> Option<StyleReport> {
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if window.0.is_null() {
        return None;
    }
    unsafe {
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        (style != 0).then_some(StyleReport {
            style,
            ex_style,
            changed: false,
        })
    }
}

/// 把窗口补成"标准可缩放窗口"：`WS_CAPTION` + 三个缩放/最小化/最大化位，去掉 `WS_POPUP`。
///
/// 为什么非要有 `WS_CAPTION`（Qt 线 dev-notes §14 的实测结论，这里沿用）：
/// Windows 只给**标准窗口**播最小化/最大化/还原的 DWM 过渡。frameless 窗口一旦没有这两个位，
/// 系统把它当"没有标题栏的裸窗口"，三种状态切换一律瞬切——调 ShowWindow 也没用。
/// 客户区**不会**因此多出一条系统标题栏：GPUI 自己的 `WM_NCCALCSIZE` 处理会把客户区顶边
/// 还原成窗口顶边（见 gpui_platform_windows 的 `handle_calc_client_size`），
/// 与 Qt 线"客户区覆盖整窗"的做法等价。
///
/// 为什么保留 `WS_SYSMENU`：GPUI 建窗时就带着它（不是我们加的），它让 caption 区的
/// 右键/Alt+Space 能出系统菜单；真正决定 DWM 画不画 caption 字形的是"有没有非客户区可画"，
/// 我们的客户区覆盖整窗，没有那一条。
pub fn install_system_style(hwnd: isize) -> Option<StyleReport> {
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if window.0.is_null() {
        return None;
    }
    unsafe {
        let before = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let wanted = (before & !(WS_POPUP.0))
            | WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_MAXIMIZEBOX.0
            | WS_MINIMIZEBOX.0;
        let changed = wanted != before;
        if changed {
            SetWindowLongPtrW(window, GWL_STYLE, wanted as isize);
            // SWP_FRAMECHANGED 才会让系统重算非客户区并通知 DWM：不调用的话样式位改了也不生效。
            let _ = SetWindowPos(
                window,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED
                    | SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | SWP_NOOWNERZORDER,
            );
        }
        style_snapshot(hwnd).map(|mut report| {
            report.changed = changed;
            report
        })
    }
}

// ---- 探针：用真实窗口消息点一颗 caption 按钮 ----

/// 一次探针点击的结果。
#[derive(Debug, Clone, Copy)]
pub struct CaptionClick {
    pub part: CaptionPart,
    /// 实际记录到的系统命令码（0 = 窗口过程没处理这次点击）。
    pub code: i64,
    pub maximized_before: bool,
    pub maximized_after: bool,
}

impl CaptionClick {
    /// 实际下发的系统命令名（none = 窗口过程没处理这次点击，说明命中码没落到我们手里）。
    pub fn syscommand(&self) -> &'static str {
        syscommand_name(self.code)
    }
}

/// 按**真实窗口消息**点一次 caption 按钮：`WM_NCLBUTTONDOWN` + `WM_NCLBUTTONUP`，
/// wParam 是命中码（HTMINBUTTON / HTMAXBUTTON / HTCLOSE）。
///
/// 为什么不用键鼠注入（本项目禁止）：这条路径与用户点击共用同一个窗口过程——
/// 命中码由坐标算出来（`caption_button_at`），动作由 `syscommand_for_part` 决定，
/// 差别只在"消息是 SendMessage 送来还是系统送来"。探针能证明的正是我们关心的部分。
///
/// 关闭按钮不开放：SC_CLOSE 会真的走关闭过渡并退出进程，那属于 `shell close` 的地盘。
pub fn caption_click(hwnd: isize, part: CaptionPart) -> Option<CaptionClick> {
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if window.0.is_null() || part == CaptionPart::None || part == CaptionPart::Close {
        return None;
    }
    let hit = match part {
        CaptionPart::Min => HTMINBUTTON,
        CaptionPart::Max => HTMAXBUTTON,
        _ => return None,
    };
    let metrics = metrics_for(hwnd)?;
    // 按钮中心（客户区物理像素）：坐标本身不参与执行，但窗口过程要能在日志/断言里对上位置。
    let right = metrics.right;
    let width = metrics.button_width;
    let x = match part {
        CaptionPart::Max => right - width - width / 2,
        CaptionPart::Min => right - width - width - width / 2,
        _ => right - width / 2,
    };
    let y = metrics.button_height / 2;
    let maximized_before = is_maximized();
    let lparam = (((y as u16 as u32) << 16) | (x as u16 as u32)) as isize;
    unsafe {
        let _ = SendMessageW(
            window,
            WM_NCLBUTTONDOWN,
            Some(WPARAM(hit as usize)),
            Some(LPARAM(lparam)),
        );
        let _ = SendMessageW(
            window,
            WM_NCLBUTTONUP,
            Some(WPARAM(hit as usize)),
            Some(LPARAM(lparam)),
        );
    }
    Some(CaptionClick {
        part,
        code: LAST_SYSCOMMAND.load(Ordering::Relaxed),
        maximized_before,
        maximized_after: is_maximized(),
    })
}
