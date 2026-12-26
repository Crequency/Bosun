//! Windows 在 DirectComposition 内容下面合成材质。窗口保留 GPUI 建立的呈现模式。
//!
//! 两条后端，按 Windows build 选（见 `docs/adr/0016-backdrop-composition-fallback.md`）：
//!
//! - `dwm`：`DWMWA_SYSTEMBACKDROP_TYPE`（云母 / Transient 亚克力）与 accent 模糊。
//!   25H2 及更早的默认路径，**行为必须保持原样**。
//! - `composition`：26H2 起 DWM 不再为 DirectComposition 客户区画材质，主窗口、设置窗口
//!   与右键菜单统一改由界面进程内自绘模糊壁纸（`bosun-ui/src/frost.rs`）。材质画在自己的
//!   窗口里，没有额外顶层窗口，拖动时不存在"材质窗口追赶宿主"的问题。
//!   只有 DWM 后端（25H2 及更早）的非激活浮窗仍使用 Windows App Runtime 的
//!   `MicaController` / `DesktopAcrylicController` 承载窗口（`popup.rs`）。
//!
//! 为什么分叉：26H2（build 26300+）上 DWM 对 `WS_EX_NOREDIRECTIONBITMAP` 的客户区
//! 只画平底色（浅色 #F2F2F2、深色 #202020），`SetWindowCompositionAttribute` 的
//! `ACCENT_ENABLE_ACRYLICBLURBEHIND` 也只剩一层黑色 tint——API 全部返回成功，画面却是
//! 死的。早先的版本给主窗口也套了一个承载窗口，用户实测拖拽不跟手、亚克力也没有
//! 半透明感（跨窗口模糊拿不到"窗口背后的内容"），所以主窗口退回到进程内绘制。
//!
//! build 号用 `RtlGetVersion` 读：`GetVersionEx` 在没声明 Win10/11 清单的进程里会
//! 谎报 6.2。取不到（非 Windows 或接口被裁剪）按 0 处理，走 `dwm` 这条老路径。

mod popup;
mod runtime;

pub use popup::{PopupMaterial, PopupMica};

use std::sync::OnceLock;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_NOREDIRECTIONBITMAP};
use windows::core::{BOOL, s, w};

/// `DWMWA_SYSTEMBACKDROP_TYPE` 从 22H2 起由 DWM 绘制；更早的系统没有材质可画。
pub const DWM_BACKDROP_BUILD: u32 = 22621;

/// 26H2：DWM 不再为 DirectComposition 客户区绘制系统 backdrop，accent 亚克力也不再模糊。
/// 从这一版起默认改用合成控制器。
pub const COMPOSITION_BACKDROP_BUILD: u32 = 26300;

/// 后端的环境变量覆盖：`BOSUN_BACKDROP_BACKEND=dwm|composition|auto`。
///
/// 存在的理由是 A/B：25H2 的开发者无法触发 26H2 的 build 判断，需要能手动把
/// 新后端打开去复现/回归；反过来 26H2 上也能强制回到 DWM 路径做对照。
pub const BACKEND_ENV: &str = "BOSUN_BACKDROP_BACKEND";

/// 材质后端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// DWM 属性（`DWMWA_SYSTEMBACKDROP_TYPE` + accent）。
    Dwm,
    /// 26H2 起的进程内材质后端（自绘模糊壁纸）。
    Composition,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dwm => "dwm",
            Self::Composition => "composition",
        }
    }
}

/// 应用请求的材质种类。`Solid` 不在这里：没有材质就不需要控制器。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    Mica,
    Acrylic,
}

impl Material {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mica => "mica",
            Self::Acrylic => "acrylic",
        }
    }

    /// 控制器的 WinRT 类名。云母与亚克力只在类名上不同，非激活菜单浮窗的承载
    /// 窗口共用一套挂接代码。
    fn class_name(self) -> &'static str {
        match self {
            Self::Mica => "Microsoft.UI.Composition.SystemBackdrops.MicaController",
            Self::Acrylic => "Microsoft.UI.Composition.SystemBackdrops.DesktopAcrylicController",
        }
    }
}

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

/// 当前系统的 build 号（`RtlGetVersion`，只读一次）。
///
/// 用 ntdll 而不是 `GetVersionEx`：后者在没有兼容性清单的进程里返回 6.2，
/// 26H2 会被读成 Windows 8。取不到时返回 0，调用方按老路径处理。
pub fn build_number() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| unsafe {
        // RTL_OSVERSIONINFOW 的布局是稳定 ABI（大小 276 = 4 + 4×4 + 128×2）。
        #[repr(C)]
        struct OsVersionInfoW {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform: u32,
            csd_version: [u16; 128],
        }
        type RtlGetVersionFn = unsafe extern "system" fn(*mut OsVersionInfoW) -> i32;
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else { return 0 };
        let Some(proc) = GetProcAddress(ntdll, s!("RtlGetVersion")) else { return 0 };
        let rtl: RtlGetVersionFn = std::mem::transmute(proc);
        let mut info = OsVersionInfoW {
            size: std::mem::size_of::<OsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd_version: [0; 128],
        };
        if rtl(&mut info) < 0 { 0 } else { info.build }
    })
}

/// build + 环境变量 → 后端。纯函数，单测覆盖分支选择。
pub fn backend_for(build: u32, choice: Option<&str>) -> Backend {
    match choice.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("dwm") => Backend::Dwm,
        Some("composition") | Some("winrt") => Backend::Composition,
        // auto / 未设置 / 拼错：按系统版本走，拼错不能把用户推到实验分支上。
        _ if build >= COMPOSITION_BACKDROP_BUILD => Backend::Composition,
        _ => Backend::Dwm,
    }
}

/// 本机应当使用的后端。
pub fn backend() -> Backend {
    backend_for(build_number(), std::env::var(BACKEND_ENV).ok().as_deref())
}

/// 能不能用 accent 亚克力兜底。
///
/// 25H2 及更早（build < 26300）在 DWM 公共亚克力失败时保留原 accent 兜底行为；
/// accent 的 `ACCENT_ENABLE_ACRYLICBLURBEHIND` 是未文档化接口，26H2 上返回成功但只画
/// 黑底，所以在 `COMPOSITION_BACKDROP_BUILD`（26300）起禁用它，失败就退回纯色。
pub fn accent_acrylic_allowed(build: u32) -> bool {
    build < COMPOSITION_BACKDROP_BUILD
}

pub fn set_dark(raw: isize, dark: bool) {
    let hwnd = HWND(raw as *mut _);
    let _ = attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark));
}

/// DWM 的材质属性作用于整个 HWND。实色和辉光由不透明客户区覆盖，
/// 此时可单独露出原生标题栏的 Mica；透明客户区则沿用已选的系统材质。
pub fn apply_native_caption(raw: isize, opaque_client: bool) {
    if !materials_enabled() || backdrop_type(raw).is_none() {
        return;
    }
    let _ = attribute(HWND(raw as *mut _), DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT as i32);
    if opaque_client {
        enable_system_backdrop(raw, DWMSBT_MAINWINDOW.0);
    }
}

/// 去掉 DWM 默认的 1px 窗口描边；浮层顶部那条亮线来自它。
pub fn set_border_none(raw: isize) {
    let _ = attribute(HWND(raw as *mut _), DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE as i32);
}

pub fn reset(raw: isize) {
    let hwnd = HWND(raw as *mut _);
    let _ = attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE.0);

    let _ = attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
}

pub fn set_popup_system_corners(raw: isize, enabled: bool) {
    let preference = if enabled { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    let _ = attribute(HWND(raw as *mut _), DWMWA_WINDOW_CORNER_PREFERENCE, preference.0);
}

pub(crate) fn disable_popup_transitions(hwnd: HWND) {
    // DWM 的窗口动画分别作用于两个 HWND，无法保证两层同时到达落点。
    let _ = attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 1);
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
    // Windows 10 等不支持 Desktop Acrylic 的系统保留旧路径；26H2 起不再回退，
    // 因为 accent 亚克力在这些系统上只画黑底（26H2 实测，见模块头）。
    if accent_acrylic_allowed(build_number()) && set_accent(raw, ACCENT_ENABLE_ACRYLICBLURBEHIND, 0x0100_0000) {
        return Some("accent");
    }
    None
}

/// Desktop Acrylic 可以在非激活窗口上收起材质；较早的磨砂模糊不依赖激活状态。
pub fn enable_popup_blur(raw: isize) -> bool {
    supports_transparent_content(raw) && set_accent(raw, ACCENT_ENABLE_BLURBEHIND, 0)
}

/// 系统是否允许绘制透明材质：高对比度开启或「透明效果」关闭时都退回纯色。
pub fn materials_enabled() -> bool {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};

    let mut contrast = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    let queried = unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    };
    if queried.is_ok() && contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
        return false;
    }
    let transparency = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_value::<u32, _>("EnableTransparency"));
    transparency.unwrap_or(1) != 0
}

pub fn clear_accent(raw: isize) {
    let _ = set_accent(raw, ACCENT_DISABLED, 0);
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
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

/// 材质承载窗口的 RAII 句柄：先于控制器创建，晚于控制器销毁。
///
/// 只有菜单（`popup.rs`）还在用它——菜单是静态弹出，承载窗口对齐一次即可，不需要
/// 跟着宿主逐帧移动；主窗口与设置窗口的材质改由 `bosun-ui/src/frost.rs` 进程内绘制。
pub(super) struct BackdropWindow(pub HWND);

impl Drop for BackdropWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_window_cannot_enable_mica() {
        assert!(!enable_mica(0));
    }

    #[test]
    fn backend_follows_the_build_unless_overridden() {
        // 25H2 以及更早：默认路径不变。
        assert_eq!(backend_for(26200, None), Backend::Dwm);
        assert_eq!(backend_for(22621, None), Backend::Dwm);
        assert_eq!(backend_for(0, None), Backend::Dwm);
        // 26H2 起 DWM 不再给 DComp 客户区画材质。
        assert_eq!(backend_for(26300, None), Backend::Composition);
        assert_eq!(backend_for(26410, None), Backend::Composition);
    }

    #[test]
    fn backend_override_wins_on_either_build() {
        assert_eq!(backend_for(26200, Some("composition")), Backend::Composition);
        assert_eq!(backend_for(26300, Some("dwm")), Backend::Dwm);
        assert_eq!(backend_for(26300, Some(" Dwm ")), Backend::Dwm);
        assert_eq!(backend_for(26200, Some("winrt")), Backend::Composition);
        // auto 与拼错都按 build 判断，不能悄悄推到实验后端上。
        assert_eq!(backend_for(26300, Some("auto")), Backend::Composition);
        assert_eq!(backend_for(26200, Some("nonsense")), Backend::Dwm);
        assert_eq!(backend_for(26300, Some("")), Backend::Composition);
    }

    #[test]
    fn accent_acrylic_fallback_survives_through_25h2_only() {
        assert!(accent_acrylic_allowed(19045));
        assert!(accent_acrylic_allowed(22620));
        assert!(accent_acrylic_allowed(22621));
        assert!(accent_acrylic_allowed(26200));
        assert!(accent_acrylic_allowed(26299));
        assert!(!accent_acrylic_allowed(26300));
        assert!(!accent_acrylic_allowed(26410));
    }

    #[test]
    fn materials_map_to_their_system_controller_classes() {
        assert!(Material::Mica.class_name().ends_with("MicaController"));
        assert!(Material::Acrylic.class_name().ends_with("DesktopAcrylicController"));
        assert_eq!(Material::Mica.name(), "mica");
        assert_eq!(Material::Acrylic.name(), "acrylic");
    }
}
