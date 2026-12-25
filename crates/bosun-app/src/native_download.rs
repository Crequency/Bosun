//! Single-offer Native Messaging transport. Only the main window owns download state.
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{
            LocalFree, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL,
            INVALID_HANDLE_VALUE,
        },
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        },
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PeekNamedPipe,
                PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            RemoteDesktop::ProcessIdToSessionId,
        },
    },
};

pub const ORIGIN: &str = "chrome-extension://dadpdjfklbhbijehhibcbbmfbmcelmod/";
const VERSION: u8 = 1;
const FRAME_LIMIT: usize = 16 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "action", rename_all = "camelCase")]
pub enum Request {
    OfferLink { version: u8, url: String },
}

impl Request {
    fn validate(&self) -> bool {
        matches!(self, Self::OfferLink { version: VERSION, url }
            if url.len() <= 8192 && !url.is_empty())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Offered,
    AlreadyQueued,
    Busy,
    Disabled,
    Invalid,
    Unavailable,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    nonce: [u8; 16],
    request: Request,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    version: u8,
    nonce: [u8; 16],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    version: u8,
    status: Status,
}

impl Reply {
    pub fn new(status: Status) -> Self {
        Self {
            version: VERSION,
            status,
        }
    }
}

pub fn read_frame<T: DeserializeOwned>(mut input: impl Read) -> io::Result<T> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let length = u32::from_ne_bytes(header) as usize;
    if !(1..=FRAME_LIMIT).contains(&length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid frame length",
        ));
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

pub fn write_frame(mut output: impl Write, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() > FRAME_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut frame = (bytes.len() as u32).to_ne_bytes().to_vec();
    frame.extend(bytes);
    // Do not flush a named pipe: Win32 would wait on the receiving process.
    output.write_all(&frame)
}

fn pipe_address(sid: &str, debug_name: Option<&str>) -> io::Result<String> {
    let suffix = match debug_name {
        None => String::new(),
        Some(name)
            if cfg!(debug_assertions)
                && !name.is_empty()
                && name.len() <= 80
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
        {
            format!(".debug.{name}")
        }
        Some(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid debug pipe",
            ))
        }
    };
    let mut session = 0;
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }.map_err(io::Error::other)?;
    Ok(format!(
        r"\\.\pipe\Bosun.Downloads.v1.{sid}.{session}{suffix}"
    ))
}

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn available(file: &File) -> io::Result<u32> {
    let mut count = 0;
    unsafe { PeekNamedPipe(handle(file), None, 0, None, Some(&mut count), None) }
        .map_err(io::Error::other)?;
    Ok(count)
}

struct TimedReader<'a> {
    file: &'a File,
    deadline: Instant,
}

impl Read for TimedReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let size = buffer.len().min(available(self.file)? as usize);
            if size != 0 || buffer.is_empty() {
                return self.file.read(&mut buffer[..size]);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn current_sid() -> io::Result<String> {
    bosun_watchdog::client::current_user_sid().map_err(io::Error::other)
}

fn create_server(debug_name: Option<&str>) -> io::Result<File> {
    let sid = current_sid()?;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let address = wide(&pipe_address(&sid, debug_name)?);
    let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .map_err(io::Error::other)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let raw = CreateNamedPipeW(
            PCWSTR(address.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            (FRAME_LIMIT * 2) as u32,
            (FRAME_LIMIT * 2) as u32,
            0,
            Some(&attributes),
        );
        let result = if raw == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(File::from_raw_handle(raw.0))
        };
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

pub fn start(
    debug_name: Option<&str>,
    dispatch: impl Fn(String, Instant, mpsc::SyncSender<Status>) -> bool + Send + 'static,
) -> io::Result<()> {
    let pipe = create_server(debug_name)?;
    thread::Builder::new()
        .name("bosun-native-download".into())
        .spawn(move || loop {
            match unsafe { ConnectNamedPipe(handle(&pipe), None) } {
                Ok(()) => serve(&pipe, &dispatch),
                Err(error) if error.code() == ERROR_PIPE_CONNECTED.to_hresult() => {
                    serve(&pipe, &dispatch);
                }
                Err(error) if error.code() == ERROR_NO_DATA.to_hresult() => {}
                Err(_) => break,
            }
            let _ = unsafe { DisconnectNamedPipe(handle(&pipe)) };
        })?;
    Ok(())
}

fn serve(pipe: &File, dispatch: &impl Fn(String, Instant, mpsc::SyncSender<Status>) -> bool) {
    let deadline = Instant::now() + IPC_TIMEOUT;
    let mut nonce = [0; 16];
    if getrandom::fill(&mut nonce).is_err()
        || write_frame(
            pipe,
            &Hello {
                version: VERSION,
                nonce,
            },
        )
        .is_err()
    {
        return;
    }
    let offer = read_frame::<Offer>(TimedReader {
        file: pipe,
        deadline,
    });
    let status = match offer {
        Ok(Offer {
            nonce: echoed,
            request,
        }) if echoed == nonce && request.validate() => {
            let Request::OfferLink { url, .. } = request;
            let (reply, receive) = mpsc::sync_channel(1);
            if dispatch(url, deadline, reply) {
                receive
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or(Status::Unavailable)
            } else {
                Status::Unavailable
            }
        }
        _ => Status::Invalid,
    };
    if write_frame(pipe, &Reply::new(status)).is_ok() {
        // DisconnectNamedPipe discards unread bytes. The client closes immediately after its read.
        let close_deadline = Instant::now() + IPC_TIMEOUT;
        while Instant::now() < close_deadline && available(pipe).is_ok() {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn forward(request: Request, debug_name: Option<&str>) -> io::Result<Reply> {
    if !request.validate() {
        return Ok(Reply::new(Status::Invalid));
    }
    let address = pipe_address(&current_sid()?, debug_name)?;
    let pipe = match OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(address)
    {
        Ok(pipe) => pipe,
        Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
            return Ok(Reply::new(Status::Busy))
        }
        Err(error) => return Err(error),
    };
    let deadline = Instant::now() + IPC_TIMEOUT + Duration::from_millis(250);
    let input = || TimedReader {
        file: &pipe,
        deadline,
    };
    let hello: Hello = read_frame(input())?;
    if hello.version != VERSION {
        return Ok(Reply::new(Status::Unavailable));
    }
    write_frame(
        &pipe,
        &Offer {
            nonce: hello.nonce,
            request,
        },
    )?;
    let reply: Reply = read_frame(input())?;
    if reply.version != VERSION {
        return Ok(Reply::new(Status::Unavailable));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_oversize_frames_and_unknown_operations() {
        assert!(read_frame::<Request>(&u32::MAX.to_ne_bytes()[..]).is_err());
        assert!(serde_json::from_str::<Request>(
            r#"{"action":"enqueue","version":1,"url":"https://example.org/a"}"#
        )
        .is_err());
        assert!(serde_json::from_str::<Request>(
            r#"{"action":"offerLink","version":1,"url":"https://example.org/a","cookies":"secret"}"#
        )
        .is_err());
    }

    #[test]
    fn reads_only_the_supported_protocol_version() {
        let request = Request::OfferLink {
            version: VERSION,
            url: "https://example.org/a".into(),
        };
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &request).unwrap();
        assert!(read_frame::<Request>(bytes.as_slice()).unwrap().validate());
        let unsupported = Request::OfferLink {
            version: 0,
            url: "https://example.org/a".into(),
        };
        assert!(!unsupported.validate());
    }
}
