//! Win11 系统背景（Mica）。
//!
//! ADR 0005 的结论照旧：无边框 + 自绘标题栏 + 系统 backdrop。旧线在 Qt 里手写
//! DwmSetWindowAttribute；GPUI 的 `WindowBackgroundAppearance::MicaBackdrop` 也会设
//! `DWMWA_SYSTEMBACKDROP_TYPE`，但它**不设暗色模式**、也不做 `DwmExtendFrameIntoClientArea`。
//! 所以在窗口创建完成后由这里补齐：客户区整块算作系统框架，Mica 才能在面板之间的空隙透出来。
//!
//! 返回 false 表示 DWM 拒绝（Win10 或 DWM 未开合成）——上层把生效值写进 state，
//! 不能让"设置里开着 Mica"和"实际画出来是黑底"混为一谈。

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE,
};

/// `DWMSBT_MAINWINDOW`：Mica 基础材质（旧线用的就是这个）。
const DWMSBT_MAINWINDOW: u32 = 2;
/// `DWMWCP_ROUND`：Win11 默认圆角，无边框窗口要自己声明，否则四角是直角。
const DWMWCP_ROUND: u32 = 2;

/// 给窗口应用 Mica。调用必须是窗口所属线程，但 DWM 属性本身不掉帧，主线程调用即可。
pub fn apply_system_backdrop(hwnd: isize, dark: bool) -> bool {
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    if hwnd.0.is_null() {
        return false;
    }

    let immersive_dark: i32 = if dark { 1 } else { 0 };
    let backdrop = DWMSBT_MAINWINDOW;
    let corner = DWMWCP_ROUND;

    unsafe {
        // 暗色优先：Mica 的材质是半透明的，标题栏/边框颜色不进暗色会显得脏。
        if DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &immersive_dark as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&immersive_dark) as u32,
        )
        .is_err()
        {
            return false;
        }

        // 不要调用 `DwmExtendFrameIntoClientArea`。
        //
        // 微软的 Mica 示例都会带上 `(-1,-1,-1,-1)`，但那假设窗口有 DWM 重定向表面。
        // GPUI 的窗口是 D3D11 + DirectComposition（`WS_EX_NOREDIRECTIONBITMAP`），
        // 实测这个调用会把整个客户区标成 DWM 框架区并填成黑色：窗口内部变成均匀深灰，
        // 既看不到 Mica，也看不到下层内容（M0 第一次验收失败就是这个）。
        // 去掉之后，backdrop（DWM 或 GPUI 的 acrylic）才能透出来。

        if DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&backdrop) as u32,
        )
        .is_err()
        {
            return false;
        }

        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&corner) as u32,
        );
    }

    true
}

/// DWMSBT_NONE：不画系统材质（Win11 的"背景效果 = 无"）。
const DWMSBT_NONE: u32 = 1;

/// 撤掉背景材质（appearance.mica = false）。
///
/// 只把 backdrop 设成 NONE，不碰圆角与暗色模式：撤材质不该顺手改窗口的其它观感。
/// 返回 false 表示 DWM 拒绝（Win10 / 未开合成）——上层照旧把"实际生效值"写进 state。
pub fn clear_system_backdrop(hwnd: isize) -> bool {
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    if hwnd.0.is_null() {
        return false;
    }
    let backdrop = DWMSBT_NONE;
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&backdrop) as u32,
        )
        .is_ok()
    }
}