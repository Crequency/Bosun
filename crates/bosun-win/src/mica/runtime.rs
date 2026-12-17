//! Windows App Runtime（Windows App SDK）的 SystemBackdrops 控制器。
//!
//! 为什么需要这一层：`DWMWA_SYSTEMBACKDROP_TYPE` 只在 DWM 愿意为窗口重定向表面
//! 绘制材质时才有画面。26H2（build 26300+）对 GPUI 这种无重定向位图的
//! DirectComposition 窗口只画平底色（浅色 #F2F2F2 / 深色 #202020），accent 亚克力
//! 也不再出模糊（见 `docs/adr/0016-backdrop-composition-fallback.md`）。系统自己的
//! 「设置」走的是 WinUI 的 `MicaController`，在同一台机器上正常，所以这里复用同一条
//! 系统能力：控制器把材质画进 `Windows.UI.Composition` 的视觉树，不再依赖 DWM 的
//! backdrop 属性。
//!
//! 两个约束决定了下面的写法：
//!
//! 1. 控制器只存在于 Windows App Runtime 包里。进程不是 MSIX 打包的，所以先用
//!    `TryCreatePackageDependency` + `AddPackageDependency` 给**当前进程**临时挂上
//!    运行时包（`popup.rs` 原先的内联实现，这里提出来给窗口与菜单共用）。这组 API
//!    是 24H2 才进 kernelbase 的，运行时解析：解析不到就返回错误，Windows 10 上
//!    仍然能启动。
//! 2. `SetTarget` 需要一个 `Windows.UI.Composition` 的 `ICompositionTarget`。GPUI 用的
//!    是老的 DComp 视觉树，拿不到这个接口，所以承载材质的是**另一个**窗口（菜单见
//!    `popup.rs`，主窗口/设置窗口见 `window.rs`）。
//!
//! `Microsoft.UI.winmd` 里的这几个接口不在 Windows SDK 的绑定里，vtable 只声明用到的
//! 那几个方法；顺序必须与 winmd 一致，注释标了每个槽位的来源。

use std::{ffi::c_void, sync::OnceLock};

use windows::Foundation::IClosable;
use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::Win32::Foundation::{E_NOTIMPL, HWND};
use windows::Win32::Storage::Packaging::Appx::{
    AddPackageDependencyOptions, CreatePackageDependencyOptions, PackageDependencyLifetimeKind,
    PackageDependencyProcessorArchitectures, PACKAGEDEPENDENCY_CONTEXT, PACKAGE_VERSION,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{GetProcessHeap, HeapFree, HEAP_FLAGS};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, RoActivateInstance, DQTAT_COM_NONE,
    DQTYPE_THREAD_CURRENT,
};
use windows::core::{HRESULT, HSTRING, IInspectable_Vtbl, Interface, PCWSTR, PWSTR, Error, s, w};
use windows::UI::Composition::ICompositionTarget;

use super::Material;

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
    // SystemBackdropState 枚举值：0 active / 1 fallback / 2 highContrast。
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
        // 运行时解析包装 API，Windows 10 上没有也不会启动失败。依赖只在当前进程内有效
        // （PACKAGEDEPENDENCY_LIFETIME 的默认值），进程退出即释放。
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
    if *available { Ok(()) } else { Err(Error::from_hresult(E_NOTIMPL)) }
}

thread_local! {
    // DispatcherQueue 是线程级的：控制器的事件回调要投递到创建它的线程，
    // 没有队列时控制器会在 SetTarget 之后静默不出图。
    static DISPATCHER: std::cell::RefCell<Option<DispatcherQueueController>> = const { std::cell::RefCell::new(None) };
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

/// 当前进程能否创建系统材质控制器（Windows App Runtime 是否可用）。
///
/// 只做包依赖解析，不建窗口；调用方据此决定"走合成后端"还是"退回纯色"。
pub fn available() -> bool {
    ensure_runtime().is_ok()
}

/// 建材质之前必须在这条线程上做完的两件事：解析运行时包、备好 DispatcherQueue。
///
/// 为什么调用方要显式做：`Compositor::new()` 自己就要求当前线程已有 DispatcherQueue，
/// 而它比控制器先创建——只在控制器里补会太晚（26H2 实测报
/// `The caller must initialize DispatcherQueue on this thread`）。
pub(super) fn prepare() -> windows::core::Result<()> {
    ensure_runtime()?;
    ensure_dispatcher()
}

/// 一个绑定了目标的材质控制器。
///
/// `close()` 必须在承载它的合成目标之前调用：控制器被释放时会去撤销画刷，
/// 目标先销毁会让 DWM 合成器引用已释放的视觉对象。这里由 `Drop` 保证顺序。
pub(super) struct SystemBackdrop {
    // 控制器的 IClosable 就是控制器实例本身：Close 之后再放掉它。
    closable: IClosable,
    policy: ISystemBackdropControllerWithTargets,
    configuration: ISystemBackdropConfiguration,
}

impl SystemBackdrop {
    pub(super) fn new(
        hwnd: HWND,
        target: &ICompositionTarget,
        material: Material,
        dark: bool,
        active: bool,
    ) -> windows::core::Result<Self> {
        prepare()?;
        unsafe {
            let instance = RoActivateInstance(&HSTRING::from(material.class_name()))?;
            let controller = instance.cast::<ISystemBackdropController>()?;
            let policy = instance.cast::<ISystemBackdropControllerWithTargets>()?;
            let configuration = RoActivateInstance(&HSTRING::from(
                "Microsoft.UI.Composition.SystemBackdrops.SystemBackdropConfiguration",
            ))?
            .cast::<ISystemBackdropConfiguration>()?;
            let mut accepted = false;
            (controller.vtable().set_target_with_window_id)(
                controller.as_raw(),
                hwnd.0 as u64,
                target.as_raw(),
                &mut accepted,
            )
            .ok()?;
            if !accepted {
                // 系统拒绝接管这个窗口（通常是运行时版本太旧）：交给调用方退回纯色，
                // 不要留一个"已创建但不出图"的控制器。
                return Err(Error::from_hresult(E_NOTIMPL));
            }
            let backdrop = Self {
                closable: instance.cast()?,
                policy,
                configuration,
            };
            // 首次必须**无条件**写进去：WinRT 侧的默认值是 Light + IsInputActive=true，
            // 如果把它当成"已经下发过"，Bosun 明明不在前台，控制器仍会按激活态绘制，
            // 材质永远不收/放（26H2 实测：看起来就是"切出去才闪一下透明"）。
            // 菜单始终是刚打开就聚焦的小弹窗，所以这里固定按"输入激活"下发。
            (backdrop.configuration.vtable().set_theme)(
                backdrop.configuration.as_raw(),
                if dark { 2 } else { 1 },
            )
            .ok()?;
            (backdrop.configuration.vtable().set_is_input_active)(
                backdrop.configuration.as_raw(),
                active,
            )
            .ok()?;
            (backdrop.policy.vtable().set_configuration)(
                backdrop.policy.as_raw(),
                backdrop.configuration.as_raw(),
            )
            .ok()?;
            Ok(backdrop)
        }
    }

    pub(super) fn state(&self) -> Option<&'static str> {
        let mut state = 0;
        unsafe { (self.policy.vtable().state)(self.policy.as_raw(), &mut state) }.ok().ok()?;
        match state {
            0 => Some("active"),
            1 => Some("fallback"),
            2 => Some("highContrast"),
            _ => None,
        }
    }
}

impl Drop for SystemBackdrop {
    fn drop(&mut self) {
        let _ = self.closable.Close();
    }
}
