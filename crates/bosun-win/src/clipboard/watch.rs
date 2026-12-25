//! An opt-in Win32 clipboard listener for the download prompt.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    time::Instant,
};
use windows::{
    core::w,
    Win32::{
        Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, WPARAM},
        System::{
            DataExchange::*,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
            RemoteDesktop::{
                WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
                NOTIFY_FOR_THIS_SESSION,
            },
            StationsAndDesktops::{
                CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
                DESKTOP_READOBJECTS, HDESK, UOI_NAME,
            },
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::*,
    },
};

pub enum Event {
    Ready,
    Text(String, Instant),
    Suspended,
    Unavailable,
}

const STOP: u32 = WM_APP + 1;

#[derive(Default)]
struct Lease {
    closed: AtomicBool,
    hwnd: AtomicIsize,
}

pub struct Watch {
    lease: Arc<Lease>,
    events: Receiver<Event>,
}

impl Watch {
    pub fn start() -> std::io::Result<Self> {
        let (tx, events) = mpsc::sync_channel(8);
        let lease = Arc::new(Lease::default());
        let worker = lease.clone();
        std::thread::Builder::new()
            .name("bosun-clipboard-watch".into())
            .spawn(move || {
                if run(&worker, &tx).is_err() {
                    let _ = tx.try_send(Event::Unavailable);
                }
            })?;
        Ok(Self { lease, events })
    }

    pub fn receive(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.lease.closed.store(true, Ordering::SeqCst);
        let hwnd = self.lease.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), STOP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn run(lease: &Lease, tx: &SyncSender<Event>) -> windows::core::Result<()> {
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )?
    };
    let owner = super::Owner(hwnd);
    let listeners = unsafe {
        WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).and_then(|()| {
            if let Err(error) = AddClipboardFormatListener(hwnd) {
                let _ = WTSUnRegisterSessionNotification(hwnd);
                Err(error)
            } else {
                Ok(())
            }
        })
    };
    listeners?;
    lease.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
    let mut sequence = unsafe { GetClipboardSequenceNumber() };
    let formats = unsafe {
        [
            RegisterClipboardFormatW(w!("HTML Format")),
            RegisterClipboardFormatW(w!("Rich Text Format")),
        ]
    };
    if sequence != 0 && !lease.closed.load(Ordering::SeqCst) {
        let _ = tx.try_send(Event::Ready);
        watch_messages(lease, tx, &mut sequence, formats);
    }
    lease.hwnd.store(0, Ordering::SeqCst);
    unsafe {
        let _ = RemoveClipboardFormatListener(hwnd);
        let _ = WTSUnRegisterSessionNotification(hwnd);
    }
    drop(owner);
    if sequence == 0 {
        Err(windows::core::Error::from_thread())
    } else {
        Ok(())
    }
}

fn watch_messages(lease: &Lease, tx: &SyncSender<Event>, previous: &mut u32, formats: [u32; 2]) {
    let mut locked = !is_input_desktop();
    let mut msg = MSG::default();
    while !lease.closed.load(Ordering::SeqCst) && unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0
    {
        if lease.closed.load(Ordering::SeqCst) || msg.message == STOP {
            break;
        }
        match msg.message {
            WM_WTSSESSION_CHANGE => {
                match msg.wParam.0 as u32 {
                    WTS_SESSION_LOCK
                    | WTS_SESSION_LOGOFF
                    | WTS_CONSOLE_DISCONNECT
                    | WTS_REMOTE_DISCONNECT => {
                        locked = true;
                        let _ = tx.try_send(Event::Suspended);
                    }
                    WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => {
                        locked = false;
                    }
                    _ => continue,
                }
                *previous = unsafe { GetClipboardSequenceNumber() };
            }
            WM_CLIPBOARDUPDATE => {
                let sequence = unsafe { GetClipboardSequenceNumber() };
                if sequence == 0 {
                    *previous = 0;
                    break;
                }
                if std::mem::replace(previous, sequence) == sequence
                    || locked
                    || !is_input_desktop()
                {
                    continue;
                }
                if let Some(text) = read_candidate(lease, sequence, formats) {
                    let _ = tx.try_send(Event::Text(text, Instant::now()));
                }
            }
            _ => unsafe {
                DispatchMessageW(&msg);
            },
        }
    }
}

fn is_input_desktop() -> bool {
    unsafe {
        let Ok(current) = GetThreadDesktop(GetCurrentThreadId()) else {
            return false;
        };
        let Ok(input) = OpenInputDesktop(Default::default(), false, DESKTOP_READOBJECTS) else {
            return false;
        };
        let a = desktop_name(current);
        let b = desktop_name(input);
        let _ = CloseDesktop(input);
        a.is_some() && a == b
    }
}

fn desktop_name(desktop: HDESK) -> Option<[u16; 128]> {
    let mut name = [0u16; 128];
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            None,
        )
        .ok()?;
    }
    Some(name)
}

fn read_candidate(lease: &Lease, sequence: u32, formats: [u32; 2]) -> Option<String> {
    let _open = super::open_clipboard().ok()?;
    unsafe {
        if lease.closed.load(Ordering::SeqCst)
            || GetClipboardSequenceNumber() != sequence
            || !is_input_desktop()
        {
            return None;
        }
        if let Ok(owner) = GetClipboardOwner() {
            let mut pid = 0;
            GetWindowThreadProcessId(owner, Some(&mut pid));
            if pid == std::process::id() {
                return None;
            }
        }
        let rich = [
            CF_HDROP.0 as u32,
            CF_BITMAP.0 as u32,
            CF_DIB.0 as u32,
            CF_DIBV5.0 as u32,
        ]
        .into_iter()
        .chain(formats);
        if rich
            .filter(|&id| id != 0)
            .any(|id| IsClipboardFormatAvailable(id).is_ok())
        {
            return None;
        }
        let format = CF_UNICODETEXT.0 as u32;
        if IsClipboardFormatAvailable(format).is_err() {
            return None;
        }
        let block = HGLOBAL(GetClipboardData(format).ok()?.0);
        let capacity = (GlobalSize(block) / 2).min(8193);
        let ptr = GlobalLock(block).cast::<u16>();
        if ptr.is_null() {
            return None;
        }
        let units = std::slice::from_raw_parts(ptr, capacity);
        let text = units
            .iter()
            .position(|&unit| unit == 0)
            .and_then(|length| String::from_utf16(&units[..length]).ok());
        let _ = GlobalUnlock(block);
        text
    }
}
