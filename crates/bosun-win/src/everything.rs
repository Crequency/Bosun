//! 使用旧 Qt 版相同的 Everything Unicode 窗口 IPC。调用方在后台执行。
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, MSG,
            MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
            RegisterClassW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_COPYDATA,
            WNDCLASSW, WS_POPUP,
        },
    },
    core::w,
};

const FULL_PATH: u32 = 4;
const QUERY2W: usize = 18;
static NEXT_REPLY: AtomicU32 = AtomicU32::new(1);

#[derive(Debug)]
pub struct Hit {
    pub path: String,
    pub folder: bool,
}

#[derive(Debug)]
pub struct Results {
    pub total: u32,
    pub hits: Vec<Hit>,
}

thread_local! {
    static REPLY_ID: Cell<usize> = const { Cell::new(0) };
    static REPLY: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn reply_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA && lp.0 != 0 {
        let packet = unsafe { &*(lp.0 as *const COPYDATASTRUCT) };
        if packet.dwData == REPLY_ID.get()
            && (20..=16 * 1024 * 1024).contains(&packet.cbData)
            && !packet.lpData.is_null()
        {
            let data = unsafe {
                std::slice::from_raw_parts(packet.lpData.cast::<u8>(), packet.cbData as usize)
            };
            REPLY.set(Some(data.to_vec()));
            return LRESULT(1);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

struct ReplyWindow(HWND);

impl Drop for ReplyWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
        REPLY.take();
    }
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn parse(data: &[u8], limit: u32) -> Option<Results> {
    let total = u32_at(data, 0)?;
    let count = u32_at(data, 4)? as usize;
    let flags = u32_at(data, 12)?;
    let first_string = 20 + count.checked_mul(8)?;
    if flags != FULL_PATH || count > limit as usize || first_string > data.len() {
        return None;
    }
    let mut hits = Vec::with_capacity(count);
    for index in 0..count {
        let offset = 20 + index * 8;
        let folder = u32_at(data, offset)? & 1 != 0;
        let field = u32_at(data, offset + 4)? as usize;
        if field < first_string {
            return None;
        }
        let words = u32_at(data, field)? as usize;
        let start = field.checked_add(4)?;
        let end = start.checked_add(words.checked_mul(2)?)?;
        if data.get(end..end.checked_add(2)?)? != [0, 0] {
            return None;
        }
        let path_units: Vec<_> = data
            .get(start..end)?
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
            .collect();
        let path = String::from_utf16_lossy(&path_units);
        if !path.is_empty() {
            hits.push(Hit { path, folder });
        }
    }
    Some(Results { total, hits })
}

fn ipc_window() -> Option<HWND> {
    unsafe { FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), None) }
        .or_else(|_| unsafe { FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)"), None) })
        .ok()
}

fn connect() -> Result<HWND, String> {
    use std::{process::Command, sync::Mutex};
    static START: Mutex<Option<Instant>> = Mutex::new(None);
    let mut started = START
        .lock()
        .map_err(|_| "Everything 启动状态不可用".to_string())?;
    if let Some(window) = ipc_window() {
        return Ok(window);
    }

    if started.is_none_or(|last| last.elapsed() > Duration::from_secs(10)) {
        // 服务位于会话 0。用户会话中的现有客户端负责接收查询并使用该服务。
        let exe = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(|root| {
                std::path::PathBuf::from(root)
                    .join("Everything")
                    .join("Everything.exe")
            })
            .find(|path| path.is_file())
            .ok_or_else(|| {
                "未找到 Everything。请启动已安装的 Everything 客户端并启用 IPC。".to_string()
            })?;
        Command::new(exe)
            .arg("-startup")
            .spawn()
            .map_err(|err| format!("无法启动已安装的 Everything：{err}"))?;
        *started = Some(Instant::now());
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Some(window) = ipc_window() {
            return Ok(window);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Err("Everything 尚未就绪，请稍后再搜索".into())
}

pub fn search(query: &str, limit: u32) -> Result<Results, String> {
    let limit = limit.clamp(1, bosun_core::settings::MAX_SEARCH_LIMIT);
    static QUERY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _query = QUERY
        .lock()
        .map_err(|_| "Everything 查询状态不可用".to_string())?;
    if query.encode_utf16().count() > 8192 || query.contains('\0') {
        return Err("Everything 查询过长或含无效字符".into());
    }
    let everything = connect()?;
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    let class = w!("BosunEverythingReply");
    let window_class = WNDCLASSW {
        hInstance: HINSTANCE(instance.0),
        lpszClassName: class,
        lpfnWndProc: Some(reply_proc),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&window_class);
    }
    REPLY.take();
    let reply_id = NEXT_REPLY.fetch_add(1, Ordering::Relaxed);
    REPLY_ID.set(reply_id as usize);
    let reply = ReplyWindow(
        unsafe {
            CreateWindowExW(
                Default::default(),
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(HINSTANCE(instance.0)),
                None,
            )
        }
        .map_err(|e| format!("无法创建 Everything 回复窗口：{e}"))?,
    );

    // QUERY2W 按 32 位小端字段编码，reply_hwnd 的协议宽度为 32 位。
    let mut payload = Vec::new();
    for field in [
        reply.0.0 as usize as u32,
        reply_id,
        0,
        0,
        limit,
        FULL_PATH,
        1,
    ] {
        payload.extend_from_slice(&field.to_le_bytes());
    }
    for unit in query.encode_utf16().chain(std::iter::once(0)) {
        payload.extend_from_slice(&unit.to_le_bytes());
    }
    let packet = COPYDATASTRUCT {
        dwData: QUERY2W,
        cbData: payload.len() as u32,
        lpData: payload.as_mut_ptr().cast::<c_void>(),
    };
    let mut accepted = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            everything,
            WM_COPYDATA,
            WPARAM(reply.0.0 as usize),
            LPARAM(&packet as *const _ as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            250,
            Some(&mut accepted),
        )
    };
    if sent.0 == 0 || accepted == 0 {
        return Err("Everything 没有接受查询。请确认使用 1.4.1 或更新版本。".into());
    }
    let deadline = Instant::now() + Duration::from_millis(900);
    loop {
        let mut msg = MSG::default();
        unsafe {
            // PeekMessage 也会先派发跨线程发送的 WM_COPYDATA。
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        if let Some(data) = REPLY.take() {
            return parse(&data, limit).ok_or_else(|| "Everything 返回了无法读取的查询结果".into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("等待 Everything 响应超时".into());
        }
        unsafe {
            MsgWaitForMultipleObjectsEx(
                None,
                remaining.as_millis().clamp(1, 20) as u32,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query2_reads_unicode_paths_and_rejects_truncation() {
        let path = r"D:\Temp\资料";
        let mut payload = [
            1u32,
            1,
            0,
            FULL_PATH,
            1,
            1,
            28,
            path.encode_utf16().count() as u32,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
        payload.extend(
            path.encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_le_bytes),
        );
        let parsed = parse(&payload, 1).unwrap();
        assert_eq!(parsed.hits[0].path, path);
        assert!(parsed.hits[0].folder);
        payload.pop();
        assert!(parse(&payload, 1).is_none());
    }
}
