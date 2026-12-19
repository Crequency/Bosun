use std::{cell::RefCell, ffi::c_void, sync::OnceLock};
use windows::core::{s, w, Error, IInspectable_Vtbl, Interface, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Foundation::IClosable;
use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Storage::Packaging::Appx::{
    AddPackageDependencyOptions, CreatePackageDependencyOptions, PackageDependencyLifetimeKind,
    PackageDependencyProcessorArchitectures, PACKAGEDEPENDENCY_CONTEXT, PACKAGE_VERSION,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{GetProcessHeap, HeapFree, HEAP_FLAGS};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, RoActivateInstance, DQTAT_COM_NONE,
    DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetWindowRect, SetWindowPos, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOZORDER, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::UI::Composition::{
    CompositionBrush, CompositionClip, Compositor, Desktop::DesktopWindowTarget,
    ICompositionSupportsSystemBackdrop, ICompositionTarget, RectangleClip, SpriteVisual,
};

// Windows App SDK SystemBackdrops ABI from Microsoft.UI.winmd. The Windows SDK
// bindings do not include these interfaces. Only the methods used here are called.
windows::core::imp::define_interface!(
    ISystemBackdropController,
    ISystemBackdropControllerVtbl,
    0x5632d76c_0b74_5b52_aa33_80262068aeb2
);
#[repr(C)]
pub struct ISystemBackdropControllerVtbl {
    base: IInspectable_Vtbl,
    set_target_with_window_id:
        unsafe extern "system" fn(*mut c_void, u64, *mut c_void, *mut bool) -> HRESULT,
}

windows::core::imp::define_interface!(
    ISystemBackdropControllerWithTargets,
    ISystemBackdropControllerWithTargetsVtbl,
    0x9c56fe7c_98eb_5f89_ad97_dad57fc30c8c
);
#[repr(C)]
pub struct ISystemBackdropControllerWithTargetsVtbl {
    base: IInspectable_Vtbl,
    state: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    _add_target: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut bool) -> HRESULT,
    _remove_all_targets: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    _remove_target: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut bool) -> HRESULT,
    set_configuration: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

windows::core::imp::define_interface!(
    ISystemBackdropConfiguration,
    ISystemBackdropConfigurationVtbl,
    0xebcce1b9_0e0c_5431_ab0e_00f3f0669962
);
#[repr(C)]
pub struct ISystemBackdropConfigurationVtbl {
    base: IInspectable_Vtbl,
    _high_contrast_color: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    _set_high_contrast_color: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    _is_high_contrast: unsafe extern "system" fn(*mut c_void, *mut bool) -> HRESULT,
    _set_is_high_contrast: unsafe extern "system" fn(*mut c_void, bool) -> HRESULT,
    _is_input_active: unsafe extern "system" fn(*mut c_void, *mut bool) -> HRESULT,
    set_is_input_active: unsafe extern "system" fn(*mut c_void, bool) -> HRESULT,
    _theme: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    set_theme: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
}

type CreateDependency = unsafe extern "system" fn(
    *mut c_void,
    PCWSTR,
    PACKAGE_VERSION,
    PackageDependencyProcessorArchitectures,
    PackageDependencyLifetimeKind,
    PCWSTR,
    CreatePackageDependencyOptions,
    *mut PWSTR,
) -> HRESULT;
type AddDependency = unsafe extern "system" fn(
    PCWSTR,
    i32,
    AddPackageDependencyOptions,
    *mut PACKAGEDEPENDENCY_CONTEXT,
    *mut PWSTR,
) -> HRESULT;

fn ensure_runtime() -> windows::core::Result<()> {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    let available = AVAILABLE.get_or_init(|| unsafe {
        // Resolve the Windows 11 package APIs at runtime so Windows 10 can still
        // launch Bosun. This dependency lasts only for the current process.
        let Ok(kernel) = GetModuleHandleW(w!("kernelbase.dll")) else {
            return false;
        };
        let Some(create) = GetProcAddress(kernel, s!("TryCreatePackageDependency")) else {
            return false;
        };
        let Some(add) = GetProcAddress(kernel, s!("AddPackageDependency")) else {
            return false;
        };
        let create: CreateDependency = std::mem::transmute(create);
        let add: AddDependency = std::mem::transmute(add);
        let Ok(heap) = GetProcessHeap() else {
            return false;
        };
        for family in [
            w!("Microsoft.WindowsAppRuntime.1.8_8wekyb3d8bbwe"),
            w!("Microsoft.WindowsAppRuntime.1.7_8wekyb3d8bbwe"),
            w!("Microsoft.WindowsAppRuntime.1.6_8wekyb3d8bbwe"),
        ] {
            let mut id = PWSTR::null();
            if create(
                std::ptr::null_mut(),
                family,
                PACKAGE_VERSION::default(),
                PackageDependencyProcessorArchitectures(0),
                PackageDependencyLifetimeKind(0),
                PCWSTR::null(),
                CreatePackageDependencyOptions(0),
                &mut id,
            )
            .is_err()
            {
                continue;
            }
            let mut context = PACKAGEDEPENDENCY_CONTEXT::default();
            let result = add(
                PCWSTR(id.0),
                0,
                AddPackageDependencyOptions(0),
                &mut context,
                std::ptr::null_mut(),
            );
            let _ = HeapFree(heap, HEAP_FLAGS(0), Some(id.0.cast()));
            if result.is_ok() {
                return true;
            }
        }
        false
    });
    if *available {
        Ok(())
    } else {
        Err(Error::from_hresult(windows::Win32::Foundation::E_NOTIMPL))
    }
}

thread_local! {
    static DISPATCHER: RefCell<Option<DispatcherQueueController>> = const { RefCell::new(None) };
}

fn ensure_dispatcher() -> windows::core::Result<()> {
    if DispatcherQueue::GetForCurrentThread().is_ok() {
        return Ok(());
    }
    let queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        })?
    };
    DISPATCHER.with(|dispatcher| *dispatcher.borrow_mut() = Some(queue));
    Ok(())
}

struct BackdropWindow(HWND);

impl Drop for BackdropWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// The popup's bottom composition target belongs to GPUI. Give the system
/// controller its own transparent, noninteractive HWND immediately below it.
pub struct PopupMica {
    owner: isize,
    controller: IClosable,
    policy: ISystemBackdropControllerWithTargets,
    // Keep the target and compositor alive until after Close().
    target: DesktopWindowTarget,
    root: SpriteVisual,
    compositor: Compositor,
    configuration: ISystemBackdropConfiguration,
    window: BackdropWindow,
}

impl PopupMica {
    pub fn new(owner: isize, dark: bool) -> windows::core::Result<Self> {
        ensure_runtime()?;
        ensure_dispatcher()?;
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
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(window.0, false)?;
            let root = compositor.CreateSpriteVisual()?;
            let mut relative_size = root.RelativeSizeAdjustment()?;
            relative_size.X = 1.0;
            relative_size.Y = 1.0;
            root.SetRelativeSizeAdjustment(relative_size)?;
            target.SetRoot(&root)?;
            let composition_target = target.cast::<ICompositionTarget>()?;

            let instance = RoActivateInstance(&HSTRING::from(
                "Microsoft.UI.Composition.SystemBackdrops.MicaController",
            ))?;
            let controller = instance.cast::<ISystemBackdropController>()?;
            let with_targets = instance.cast::<ISystemBackdropControllerWithTargets>()?;
            let configuration = RoActivateInstance(&HSTRING::from(
                "Microsoft.UI.Composition.SystemBackdrops.SystemBackdropConfiguration",
            ))?
            .cast::<ISystemBackdropConfiguration>()?;
            let mut accepted = false;
            (controller.vtable().set_target_with_window_id)(
                controller.as_raw(),
                window.0 .0 as u64,
                composition_target.as_raw(),
                &mut accepted,
            )
            .ok()?;
            if !accepted {
                return Err(Error::from_hresult(windows::Win32::Foundation::E_NOTIMPL));
            }
            let mica = Self {
                owner,
                controller: instance.cast()?,
                policy: with_targets,
                target,
                root,
                compositor,
                configuration,
                window,
            };
            let config = &mica.configuration;
            (config.vtable().set_theme)(config.as_raw(), if dark { 2 } else { 1 }).ok()?;
            (config.vtable().set_is_input_active)(config.as_raw(), true).ok()?;
            (mica.policy.vtable().set_configuration)(mica.policy.as_raw(), config.as_raw()).ok()?;
            Ok(mica)
        }
    }

    pub fn for_theme(&self, dark: bool) -> windows::core::Result<Self> {
        // 已绑定的控制器切主题时会异步在裁切层下方换刷。直接创建新主题的
        // 隐藏目标，待画刷和裁切就绪后再与菜单一起显示。
        Self::new(self.owner, dark)
    }

    pub fn state(&self) -> Option<&'static str> {
        let mut state = 0;
        unsafe { (self.policy.vtable().state)(self.policy.as_raw(), &mut state) }
            .ok()
            .ok()?;
        match state {
            0 => Some("active"),
            1 => Some("fallback"),
            2 => Some("highContrast"),
            _ => None,
        }
    }

    pub fn raw_window(&self) -> isize {
        self.window.0 .0 as isize
    }

    /// 把材质层顶边向下收 physical 物理像素，底边保持不变。
    ///
    /// 弹窗客户区在 DPI 小数缩放下和 DWM 可见外框有亚像素差；不收这 1px
    /// 时，顶边会露出一条材质高光。
    pub fn inset_top(&self, physical: i32) -> windows::core::Result<()> {
        if physical <= 0 {
            return Ok(());
        }
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(self.window.0, &mut rect)?;
            let height = (rect.bottom - rect.top - physical).max(0);
            SetWindowPos(
                self.window.0,
                None,
                rect.left,
                rect.top + physical,
                rect.right - rect.left,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
            )?;
        }
        Ok(())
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

impl Drop for PopupMica {
    fn drop(&mut self) {
        let _ = self.controller.Close();
    }
}
