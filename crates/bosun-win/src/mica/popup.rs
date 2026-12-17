//! 菜单材质。
//!
//! 菜单的 GPUI 窗口是 `WS_EX_NOREDIRECTIONBITMAP` 的弹出窗口，它下面没有可画的表面，
//! 所以给菜单配一个同尺寸的承载窗口（所有者是主窗口），由系统控制器在承载窗口里画
//! 云母/亚克力；菜单窗口自己保持透明，圆角由承载窗口的 `RectangleClip` 裁出来。
//!
//! 两种材质只在控制器类名上不同（`runtime.rs`），所以云母和亚克力共用这一套代码：
//! 26H2 上亚克力菜单不再走 accent 模糊（那条路径只画得出暗灰块），改为与云母对称的
//! 控制器路径。

use windows::UI::Composition::{
    CompositionBrush, CompositionClip, Compositor, Desktop::DesktopWindowTarget,
    ICompositionSupportsSystemBackdrop, ICompositionTarget, RectangleClip, SpriteVisual,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Interface, w};

use super::runtime::SystemBackdrop;
use super::{BackdropWindow, Material};

/// 菜单的材质窗口。
///
/// `for_theme` 会整个重建而不是原地改配置：已绑定的控制器换主题时会异步在裁切层下方
/// 换刷，先建一个隐藏的新目标、等画刷和裁切就绪再和菜单一起显示，才不会闪一帧旧主题。
pub struct PopupMaterial {
    // 先声明：控制器必须早于它绑定的合成目标与窗口释放。
    backdrop: SystemBackdrop,
    target: DesktopWindowTarget,
    root: SpriteVisual,
    compositor: Compositor,
    window: BackdropWindow,
}

impl PopupMaterial {
    pub fn new(owner: isize, material: Material, dark: bool) -> windows::core::Result<Self> {
        // Compositor::new() 比控制器更早，需要先备好 DispatcherQueue（见 runtime::prepare）。
        super::runtime::prepare()?;
        unsafe {
            let window = BackdropWindow(CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                w!(""),
                WS_POPUP | WS_DISABLED,
                0,
                0,
                0,
                0,
                Some(HWND(owner as *mut _)),
                None,
                None,
                None,
            )?);
            super::disable_popup_transitions(window.0);
            // GPUI hides the border on its popup. Match that frame on the
            // backing HWND so DWM cannot draw an extra outline around the menu.
            let _ = super::attribute(window.0, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE as i32);
            let _ = super::attribute(window.0, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
            let compositor = Compositor::new()?;
            let target = compositor
                .cast::<windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(window.0, false)?;
            let root = compositor.CreateSpriteVisual()?;
            let mut relative_size = root.RelativeSizeAdjustment()?;
            relative_size.X = 1.0;
            relative_size.Y = 1.0;
            root.SetRelativeSizeAdjustment(relative_size)?;
            target.SetRoot(&root)?;
            let composition_target = target.cast::<ICompositionTarget>()?;
            let backdrop = SystemBackdrop::new(window.0, &composition_target, material, dark, true)?;
            Ok(Self { backdrop, target, root, compositor, window })
        }
    }

    pub fn state(&self) -> Option<&'static str> {
        self.backdrop.state()
    }

    pub fn raw_window(&self) -> isize {
        self.window.0 .0 as isize
    }

    /// 在系统材质的视觉树上裁切，保留圆弧边缘像素的部分覆盖率。
    pub(crate) fn clip(
        &self,
        width: i32,
        height: i32,
        radius: Option<f32>,
        hidden: i32,
    ) -> windows::core::Result<()> {
        let root = &self.root;
        let Some(radius) = radius else {
            if let Ok(brush) = root.Brush() {
                let support = self.target.cast::<ICompositionSupportsSystemBackdrop>()?;
                if support.SystemBackdrop().is_err() {
                    support.SetSystemBackdrop(&brush)?;
                }
                root.SetBrush(None::<&CompositionBrush>)?;
            }
            return root.SetClip(None::<&CompositionClip>);
        };
        let mut r = root.RelativeSizeAdjustment()?;
        r.X = radius;
        r.Y = radius;
        let clip = self.compositor.CreateRectangleClipWithSidesAndRadius(
            0.,
            hidden.max(0) as f32,
            width as f32,
            (height + hidden.min(0)) as f32,
            r,
            r,
            r,
            r,
        )?;
        root.SetClip(&clip)?;
        // SystemBackdrop 位于 Root 下方。让根视觉对象直接使用控制器的原生
        // 画刷，再撤掉未经裁切的底层副本。主题更换时控制器会重新赋值。
        let support = self.target.cast::<ICompositionSupportsSystemBackdrop>()?;
        if let Ok(brush) = support.SystemBackdrop() {
            self.root.SetBrush(&brush)?;
            support.SetSystemBackdrop(None::<&CompositionBrush>)?;
        }
        self.root.Brush().map(|_| ())
    }

    pub(crate) fn reveal(&self, hidden: i32, height: i32) -> windows::core::Result<()> {
        let clip = self.root.Clip()?.cast::<RectangleClip>()?;
        clip.SetTop(hidden.max(0) as f32)?;
        clip.SetBottom((height + hidden.min(0)) as f32)
    }
}
