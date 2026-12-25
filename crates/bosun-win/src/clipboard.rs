//! 剪贴板互操作（M2c）：把选中项写成 CF_HDROP + "Preferred DropEffect"。
//!
//! 为什么必须是这两个格式、而不是自己造一套：Explorer 的复制/剪切/粘贴**只认**这两个
//! 注册格式。CF_HDROP 给"有哪些文件"，Preferred DropEffect（一个 DWORD，
//! DROPEFFECT_COPY / DROPEFFECT_MOVE）给"这是复制还是剪切"。少写后者，Explorer 会把
//! 剪切当复制处理；只写后者不写前者，粘贴什么都没得放。所以探针的两条断言
//! （Explorer 复制 -> Bosun 粘贴、Bosun 复制 -> Explorer 粘贴）才是"真的互通"的证据。
//!
//! 与 drag_drop 的分工：那边构造的是**进程内 COM 数据对象**（IDataObject，拖放期间
//! 由 OLE 回调取数据），这边直接往**系统剪贴板**写 HGLOBAL。编码规则一样
//! （DROPFILES 头 + UTF-16 双 NUL 结尾），但生命周期完全不同，故各自实现一份。
//!
//! 剪贴板是**独占**资源：OpenClipboard 失败说明别的进程正开着它（Office 保存时很常见），
//! 这里重试约 300ms 再放弃 —— 不重试会让一次 Ctrl+C 莫名其妙地什么都没复制。

pub mod watch;

use std::time::Instant;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_MOVE};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};

/// Explorer 用这个名字协商复制/剪切；RegisterClipboardFormatW 进程内幂等。
pub const DROP_EFFECT_FORMAT: &str = "Preferred DropEffect";
/// OpenClipboard 的退避预算：首次 + 3 次退避（50 / 100 / 150ms，总计约 300ms）。
///
/// 剪贴板是独占资源，别的程序（Office 保存、剪贴板管理器、我们自己的拖放模态循环）
/// 短暂占用是常态；不重试会让一次 Ctrl+C 莫名其妙地什么都没复制。
/// 重试仍失败时把**最后一次 Win32 错误码**带出去，否则线上只能看到"被占用"三个字。
const OPEN_RETRY_DELAYS_MS: [u64; 3] = [50, 100, 150];

/// 剪贴板里这次是"复制"还是"剪切"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipEffect {
    Copy,
    Move,
}

impl ClipEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "copy" => Ok(Self::Copy),
            "move" | "cut" => Ok(Self::Move),
            other => Err(format!("effect 必须是 copy|move，收到 {other}")),
        }
    }

    /// 写进剪贴板 DWORD 的值。
    pub fn dropeffect(self) -> u32 {
        match self {
            Self::Copy => DROPEFFECT_COPY.0,
            Self::Move => DROPEFFECT_MOVE.0,
        }
    }

    /// 从剪贴板 DWORD 反解。缺格式或写成 0 时按复制处理 —— 这也是 Explorer 的默认，
    /// 把"没写"当剪切会让一次普通复制偷偷搬走文件。
    pub fn from_mask(mask: u32) -> Self {
        if mask & DROPEFFECT_MOVE.0 != 0 {
            Self::Move
        } else {
            Self::Copy
        }
    }
}

/// 读剪贴板的结果。paths 为空 = 剪贴板里没有文件（不是错误）。
#[derive(Debug, Clone, Default)]
pub struct ClipPayload {
    pub paths: Vec<String>,
    pub effect: ClipEffect,
    /// 剪贴板里真的带 Preferred DropEffect 吗（Explorer 总会带，第三方程序经常不带）。
    pub effect_reported: bool,
    pub raw_effect: u32,
    pub ms: u64,
}

impl Default for ClipEffect {
    fn default() -> Self {
        Self::Copy
    }
}

// EmptyClipboard 会把所有权交给 OpenClipboard 的窗口。传 NULL 会留下
// 无主剪贴板，尤其在没有主窗口的自检和 Shell 同步软件同时运行时不可靠。
struct Owner(windows::Win32::Foundation::HWND);
impl Drop for Owner {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0);
        }
    }
}

thread_local! {
    static OWNER: Result<Owner, u32> = {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            CreateWindowExW(WINDOW_EX_STYLE::default(), windows::core::w!("STATIC"), None,
                WINDOW_STYLE::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)
                .map(Owner).map_err(|err| err.code().0 as u32)
        }
    };
}

struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct Block(HGLOBAL);
impl Drop for Block {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalFree(Some(self.0));
        }
    }
}
impl Block {
    fn publish(self, format: u32) -> Result<(), String> {
        unsafe { SetClipboardData(format, Some(HANDLE(self.0 .0))) }
            .map_err(|err| format!("写入剪贴板格式 {format} 失败: {err}"))?;
        std::mem::forget(self);
        Ok(())
    }
}

/// 打开剪贴板（带退避）。失败返回**最后一次 Win32 错误码**，供上层区分语义。
fn open_clipboard_code() -> Result<Clipboard, u32> {
    let owner = OWNER.with(|owner| owner.as_ref().map(|o| o.0).map_err(|e| *e))?;
    let mut last = 0u32;
    for delay in std::iter::once(0u64).chain(OPEN_RETRY_DELAYS_MS.iter().copied()) {
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        match unsafe { OpenClipboard(Some(owner)) } {
            Ok(()) => return Ok(Clipboard),
            Err(err) => last = err.code().0 as u32,
        }
    }
    Err(last)
}

fn open_clipboard() -> Result<Clipboard, String> {
    open_clipboard_code().map_err(|code| {
        format!(
            "剪贴板被其他程序占用（OpenClipboard {} 次尝试均失败，最后一次 Win32 错误 0x{code:08X}）",
            OPEN_RETRY_DELAYS_MS.len() + 1
        )
    })
}

/// 自检用：判断"能不能打开剪贴板"，用来区分"环境占用"与"我们写坏了"。
///
/// 打开成功立刻关掉，**不清空**——不能为了探测把用户的剪贴板洗掉。
/// 返回 Err(错误码) 表示当前环境里剪贴板被别的进程长期持有（远控软件做剪贴板同步时很常见）。
pub fn can_open() -> Result<(), u32> {
    open_clipboard_code().map(drop)
}

/// CF_HDROP 的 HGLOBAL 内容：DROPFILES 头 + UTF-16 路径列表（双 NUL 结尾）。
///
/// 与 drag_drop::dropfiles_bytes 同一编码（两处都必须跟 Explorer 一致，否则互相粘贴
/// 会少条目或截断在第一个路径）。
fn dropfiles_bytes(paths: &[String]) -> Vec<u8> {
    let mut units: Vec<u16> = Vec::new();
    for path in paths {
        units.extend(path.encode_utf16());
        units.push(0);
    }
    units.push(0);

    let header_size = std::mem::size_of::<DROPFILES>();
    let mut bytes = vec![0u8; header_size + units.len() * 2];
    let header = DROPFILES {
        pFiles: header_size as u32,
        pt: POINT::default(),
        fNC: BOOL(0),
        // fWide = 1：宽字符。写成 0 就是 ANSI，中文路径会变乱码。
        fWide: BOOL(1),
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            &header as *const DROPFILES as *const u8,
            bytes.as_mut_ptr(),
            header_size,
        );
    }
    for (index, unit) in units.iter().enumerate() {
        let offset = header_size + index * 2;
        bytes[offset..offset + 2].copy_from_slice(&unit.to_ne_bytes());
    }
    bytes
}

/// 把一个字节缓冲塞进新的 HGLOBAL。所有权交给调用方（SetClipboardData 成功后由系统接管）。
fn hglobal_from(bytes: &[u8]) -> Result<HGLOBAL, String> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1))
            .map_err(|err| format!("GlobalAlloc({} 字节) 失败: {err}", bytes.len()))?;
        let target = GlobalLock(memory);
        if target.is_null() {
            return Err("GlobalLock 失败".to_string());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target as *mut u8, bytes.len());
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}

fn preferred_drop_effect_format() -> u32 {
    let wide: Vec<u16> = DROP_EFFECT_FORMAT
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
}

/// 把路径列表写进剪贴板（CF_HDROP + Preferred DropEffect）。返回写进去的条目数。
///
/// 空列表直接拒绝：EmptyClipboard 之后再什么都不写，会把用户剪贴板里的东西洗掉。
pub fn set_files(paths: &[String], effect: ClipEffect) -> Result<usize, String> {
    if paths.is_empty() {
        return Err("剪贴板：没有要复制的项目".to_string());
    }
    let hdrop = Block(hglobal_from(&dropfiles_bytes(paths))?);
    let effect_bytes = effect.dropeffect().to_ne_bytes();
    let hdrop_effect = Block(hglobal_from(&effect_bytes)?);
    let format = preferred_drop_effect_format();
    if format == 0 {
        return Err("无法注册 Preferred DropEffect".into());
    }
    let _guard = open_clipboard()?;
    unsafe { EmptyClipboard() }.map_err(|err| format!("EmptyClipboard 失败: {err}"))?;
    hdrop.publish(CF_HDROP.0 as u32)?;
    if let Err(err) = hdrop_effect.publish(format) {
        unsafe {
            let _ = EmptyClipboard();
        }
        return Err(err);
    }
    Ok(paths.len())
}

/// 把纯文本写进剪贴板（CF_UNICODETEXT）。
///
/// M4 的预览页 `webCommand copyPath` 用的就是它：页面把选中路径发回宿主，
/// 宿主写系统剪贴板——"复制路径"从来不是让页面自己调 clipboard API
/// （WebView2 的页面剪贴板权限是另一套，宿主不该依赖它）。
pub fn set_text(text: &str) -> Result<usize, String> {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes: Vec<u8> = units.iter().flat_map(|unit| unit.to_ne_bytes()).collect();
    let memory = Block(hglobal_from(&bytes)?);
    let _guard = open_clipboard()?;
    unsafe { EmptyClipboard() }.map_err(|err| format!("EmptyClipboard 失败: {err}"))?;
    memory.publish(CF_UNICODETEXT.0 as u32)?;
    Ok(text.encode_utf16().count())
}

/// 读剪贴板里的纯文本（copyPath 的验收用：写完回读，证明字节真的进了系统剪贴板）。
pub fn read_text() -> Result<String, String> {
    let _guard = open_clipboard()?;
    let outcome = (|| -> Result<String, String> {
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32) }.is_err() {
            return Ok(String::new());
        }
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }
            .map_err(|err| format!("GetClipboardData(CF_UNICODETEXT) 失败: {err}"))?;
        let pointer = unsafe { GlobalLock(HGLOBAL(handle.0)) } as *const u16;
        if pointer.is_null() {
            return Err("GlobalLock(CF_UNICODETEXT) 失败".to_string());
        }
        let capacity = unsafe { windows::Win32::System::Memory::GlobalSize(HGLOBAL(handle.0)) } / 2;
        let length = unsafe { std::slice::from_raw_parts(pointer, capacity) }
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(capacity);
        let slice = unsafe { std::slice::from_raw_parts(pointer, length) };
        let text = String::from_utf16_lossy(slice);
        unsafe {
            let _ = GlobalUnlock(HGLOBAL(handle.0));
        }
        Ok(text)
    })();
    outcome
}

/// 读剪贴板里的文件列表与效果。
pub fn read_files() -> Result<ClipPayload, String> {
    let started = Instant::now();
    let _guard = open_clipboard()?;
    let outcome = (|| -> Result<ClipPayload, String> {
        let mut payload = ClipPayload::default();
        // 没有 CF_HDROP：不是错误，是"剪贴板里没有文件"（Ctrl+V 应当静默无动作）。
        if unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_err() {
            return Ok(payload);
        }
        let handle = unsafe { GetClipboardData(CF_HDROP.0 as u32) }
            .map_err(|err| format!("GetClipboardData(CF_HDROP) 失败: {err}"))?;
        let hdrop = HDROP(handle.0);
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        for index in 0..count {
            // 先问长度再取：DragQueryFileW 返回的是"不含结尾 NUL 的字符数"。
            let length = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
            let mut buffer = vec![0u16; length + 1];
            let written = unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) } as usize;
            if written == 0 {
                continue;
            }
            payload
                .paths
                .push(String::from_utf16_lossy(&buffer[..written]));
        }

        let format = preferred_drop_effect_format();
        if format != 0 && unsafe { IsClipboardFormatAvailable(format) }.is_ok() {
            if let Ok(effect_handle) = unsafe { GetClipboardData(format) } {
                if unsafe { windows::Win32::System::Memory::GlobalSize(HGLOBAL(effect_handle.0)) }
                    < 4
                {
                    return Err("剪贴板文件操作标记不完整".into());
                }
                let target = unsafe { GlobalLock(HGLOBAL(effect_handle.0)) };
                if !target.is_null() {
                    let mut value = [0u8; 4];
                    unsafe {
                        std::ptr::copy_nonoverlapping(target as *const u8, value.as_mut_ptr(), 4);
                        let _ = GlobalUnlock(HGLOBAL(effect_handle.0));
                    }
                    payload.raw_effect = u32::from_ne_bytes(value);
                    payload.effect = ClipEffect::from_mask(payload.raw_effect);
                    payload.effect_reported = true;
                }
            }
        }
        Ok(payload)
    })();
    let mut payload = outcome?;
    payload.ms = started.elapsed().as_millis() as u64;
    Ok(payload)
}

/// 剪贴板里当前有没有文件（Ctrl+V 用它决定要不要"空按一下"）。
pub fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_ok()
}
