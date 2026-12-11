//! 窗口级截屏：Windows.Graphics.Capture（WGC）。
//!
//! 为什么不用屏幕 DC（`BitBlt(GetDC(NULL))` / `gdigrab`）：GPUI 的窗口是 D3D11 +
//! DirectComposition（`WS_EX_NOREDIRECTIONBITMAP`），它的像素不在屏幕 DC 里；
//! 从屏幕 DC 抓回来的是窗口后面的桌面，而且窗口被遮挡或移出屏幕后内容就不对了。
//! WGC 抓的是 DWM 为这个窗口准备的合成表面，与遮挡、屏幕位置无关。
//!
//! 流程：
//! 1. `D3D11CreateDevice`（带 `BGRA_SUPPORT`，WGC 要求能接受 BGRA 纹理）；
//! 2. `CreateDirect3D11DeviceFromDXGIDevice` 把 DXGI 设备包成 WinRT 的 `IDirect3DDevice`；
//! 3. `IGraphicsCaptureItemInterop::CreateForWindow`（HWND 入口；`TryCreateFromWindowId`
//!    要求 `graphicsCaptureProgrammatic` 包清单能力，未打包的桌面应用用不了）；
//! 4. `Direct3D11CaptureFramePool`（`B8G8R8A8UIntNormalized`）→ `StartCapture` → 轮询帧；
//! 5. `CopyResource` 到 staging texture → `Map` 读像素。
//!
//! 帧不是 `StartCapture` 后立刻就有（DWM 要等下一帧），所以最多等 2s；
//! 首帧到达后再多收 120ms 的帧取最后一帧，避免拿到尚未绘制完的首帧。

use std::time::{Duration, Instant};

use windows::core::{Interface, Type, GUID, HSTRING};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::{IDirect3DDevice, IDirect3DSurface};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::RoGetActivationFactory;

/// `IGraphicsCaptureItemInterop` 不在 Windows 元数据里（只存在于 `windows.graphics.capture.interop.h`），
/// `windows` crate 因此没有生成绑定。它是未打包桌面应用拿到 `GraphicsCaptureItem` 的标准入口，
/// 所以这里手写最小的 COM 包装，只用来把 HWND 转成捕获项。
#[repr(transparent)]
#[derive(Clone, PartialEq, Eq)]
struct IGraphicsCaptureItemInterop(windows::core::IUnknown);

unsafe impl Interface for IGraphicsCaptureItemInterop {
    type Vtable = IGraphicsCaptureItemInterop_Vtbl;
    const IID: GUID = GUID::from_u128(0x3628e81b_3cac_4c60_b7f4_23ce0e0c3356);
}

impl std::fmt::Debug for IGraphicsCaptureItemInterop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("IGraphicsCaptureItemInterop")
            .field(&Interface::as_raw(self))
            .finish()
    }
}

impl IGraphicsCaptureItemInterop {
    fn create_for_window(&self, window: HWND) -> Result<GraphicsCaptureItem, String> {
        let mut item = std::ptr::null_mut();
        unsafe {
            (Interface::vtable(self).CreateForWindow)(
                Interface::as_raw(self),
                window,
                &<GraphicsCaptureItem as Interface>::IID,
                &mut item,
            )
            .ok()
            .map_err(|err| format!("CreateForWindow: {err}"))?;
            Type::from_abi(item).map_err(|err| format!("CreateForWindow returned no item: {err}"))
        }
    }
}

#[repr(C)]
#[allow(non_snake_case)]
struct IGraphicsCaptureItemInterop_Vtbl {
    base__: windows::core::IUnknown_Vtbl,
    CreateForWindow: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        HWND,
        *const GUID,
        *mut *mut core::ffi::c_void,
    ) -> windows::core::HRESULT,
    CreateForMonitor: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        HMONITOR,
        *const GUID,
        *mut *mut core::ffi::c_void,
    ) -> windows::core::HRESULT,
}

/// 抓一帧窗口画面，返回 RGBA 像素与尺寸（物理像素）。
///
/// alpha 原样保留：WGC 交出来的是窗口**自身**的透明度（面板 #1b1b1b / 0.835 等）。
/// DWM 在窗口之下合成的 acrylic 不在这张表面里，所以透明处不会自动变出壁纸模糊；
/// 强制补 255 只会把"窗口有多透明"这一信息也抹掉。
pub fn capture_window_rgba(hwnd: isize) -> Result<(Vec<u8>, u32, u32), String> {
    if hwnd == 0 {
        return Err("window has no HWND".to_string());
    }
    unsafe { capture_inner(HWND(hwnd as *mut core::ffi::c_void)) }
}

unsafe fn capture_inner(hwnd: HWND) -> Result<(Vec<u8>, u32, u32), String> {
    // WGC 只接受支持 BGRA 的 D3D11 设备；HDR 暂不在 M0 范围内。
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        Default::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        Some(&[D3D_FEATURE_LEVEL_11_0]),
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut context),
    )
    .map_err(|err| format!("D3D11CreateDevice: {err}"))?;
    let device = device.ok_or_else(|| "D3D11CreateDevice returned no device".to_string())?;
    let context = context.ok_or_else(|| "D3D11CreateDevice returned no context".to_string())?;

    let dxgi_device: IDXGIDevice = device.cast().map_err(|err| format!("IDXGIDevice: {err}"))?;
    let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)
        .map_err(|err| format!("CreateDirect3D11DeviceFromDXGIDevice: {err}"))?;
    let direct3d_device: IDirect3DDevice = inspectable
        .cast()
        .map_err(|err| format!("IDirect3DDevice: {err}"))?;

    let class = HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureItem");
    let interop: IGraphicsCaptureItemInterop = RoGetActivationFactory(&class)
        .map_err(|err| format!("GraphicsCaptureItem factory: {err}"))?;
    let item = interop.create_for_window(hwnd)?;
    let size = item
        .Size()
        .map_err(|err| format!("GraphicsCaptureItem::Size: {err}"))?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(format!(
            "GraphicsCaptureItem has empty size {}x{}",
            size.Width, size.Height
        ));
    }

    // 两帧缓冲足够：轮询时会立刻 Close 旧帧，不会把队列撑满。
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &direct3d_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        2,
        size,
    )
    .map_err(|err| format!("CreateFreeThreaded: {err}"))?;
    let session: GraphicsCaptureSession = pool
        .CreateCaptureSession(&item)
        .map_err(|err| format!("CreateCaptureSession: {err}"))?;

    // Cursor 不属于窗口内容，验收图里出现鼠标会误导布局判断。
    let _ = session.SetIsCursorCaptureEnabled(false);
    // Win11 会给被捕获窗口画一圈黄框。关掉它需要先
    // `RequestAccessAsync(Borderless)`，但那一步在本机未打包进程里会阻塞 UI 线程
    // （实测：10s 内不返回），因此只做 best-effort。黄框由系统叠在窗口外，
    // 不属于窗口内容，不影响 shot 的像素。
    let _ = session.SetIsBorderRequired(false);

    // 所有失败分支都要走到下面的 Close：StartCapture 成功后 session 已开始工作，
    // 不 Close 会把捕获流留在 DWM 那边。
    let result = session
        .StartCapture()
        .map_err(|err| format!("StartCapture: {err}"))
        .and_then(|_| wait_for_frame(&pool))
        .and_then(|frame| {
            let pixels = read_frame(&device, &context, &frame);
            let _ = frame.Close();
            pixels
        });

    let _ = session.Close();
    let _ = pool.Close();
    result
}

/// 等第一帧（最多 2s），再收 120ms 内的后续帧，返回最后一帧。
fn wait_for_frame(pool: &Direct3D11CaptureFramePool) -> Result<Direct3D11CaptureFrame, String> {
    let timeout = Instant::now() + Duration::from_secs(2);
    while Instant::now() < timeout {
        if let Ok(frame) = pool.TryGetNextFrame() {
            return settle_latest(pool, frame);
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    Err("no frame arrived within 2s".to_string())
}

fn settle_latest(
    pool: &Direct3D11CaptureFramePool,
    mut frame: Direct3D11CaptureFrame,
) -> Result<Direct3D11CaptureFrame, String> {
    let deadline = Instant::now() + Duration::from_millis(120);
    while Instant::now() < deadline {
        match pool.TryGetNextFrame() {
            Ok(next) => {
                let _ = frame.Close();
                frame = next;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(8)),
        }
    }
    Ok(frame)
}

unsafe fn read_frame(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    frame: &Direct3D11CaptureFrame,
) -> Result<(Vec<u8>, u32, u32), String> {
    let surface: IDirect3DSurface = frame
        .Surface()
        .map_err(|err| format!("Direct3D11CaptureFrame::Surface: {err}"))?;
    let access: IDirect3DDxgiInterfaceAccess = surface
        .cast()
        .map_err(|err| format!("IDirect3DDxgiInterfaceAccess: {err}"))?;
    let texture: ID3D11Texture2D = access
        .GetInterface()
        .map_err(|err| format!("ID3D11Texture2D: {err}"))?;

    let mut desc = D3D11_TEXTURE2D_DESC::default();
    texture.GetDesc(&mut desc);
    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
        return Err(format!("unexpected frame format {:?}", desc.Format));
    }

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: desc.Width,
        Height: desc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    device
        .CreateTexture2D(&staging_desc, None, Some(&mut staging))
        .map_err(|err| format!("CreateTexture2D(staging): {err}"))?;
    let staging = staging.ok_or_else(|| "CreateTexture2D returned no texture".to_string())?;

    // GPU 表面不能直接 Map；staging 是 CPU 可读的副本。
    context.CopyResource(&staging, &texture);

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    context
        .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        .map_err(|err| format!("Map(staging): {err}"))?;

    let width = desc.Width as usize;
    let height = desc.Height as usize;
    let row_pitch = mapped.RowPitch as usize;
    let mut pixels = vec![0u8; width * height * 4];
    let source = mapped.pData as *const u8;
    for row in 0..height {
        let line = std::slice::from_raw_parts(source.add(row * row_pitch), width * 4);
        pixels[row * width * 4..(row + 1) * width * 4].copy_from_slice(line);
    }

    context.Unmap(&staging, 0);

    // WGC 的 BGRA 表面是**预乘 alpha**的（实测：面板 rgb 23 / a 213 还原成 0x1b / 0.835），
    // 而 PNG 要求直通 alpha。这里先换通道再反预乘，否则半透明区域在查看器里会偏暗。
    for chunk in pixels.chunks_exact_mut(4) {
        chunk.swap(0, 2);
        let alpha = chunk[3] as u32;
        if alpha > 0 && alpha < 255 {
            for channel in &mut chunk[..3] {
                *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }

    Ok((pixels, desc.Width, desc.Height))
}
