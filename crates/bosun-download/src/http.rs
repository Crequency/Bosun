//! A single-connection HTTP transfer. Partial files are private to the current process.

use crate::Source;
use reqwest::{blocking::Client, header, StatusCode};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::Duration,
};
use tempfile::TempDir;

pub struct Partial {
    parent: TempDir,
    validator: Option<header::HeaderValue>,
    expected: Option<u64>,
    final_url: Option<url::Url>,
}

#[derive(Default)]
pub struct Progress {
    pub paused: AtomicBool,
    pub bytes: AtomicU64,
    /// u64::MAX means the server did not provide a total.
    pub total: AtomicU64,
}

pub enum Outcome {
    Paused(Partial),
    Failed(Option<Partial>, &'static str),
    Complete(PathBuf),
}

pub fn transfer(
    source: &Source,
    dest: &Path,
    partial: Option<Partial>,
    progress: &Progress,
) -> Outcome {
    let mut partial = match partial {
        Some(partial) => partial,
        None => match TempDir::with_prefix_in(".bosun-part-", dest) {
            Ok(parent) => Partial {
                parent,
                validator: None,
                expected: None,
                final_url: None,
            },
            Err(_) => return Outcome::Failed(None, "无法在目标目录创建暂存文件"),
        },
    };
    match receive(source, &mut partial, progress) {
        Ok(false) => Outcome::Paused(partial),
        Err(message) => Outcome::Failed(Some(partial), message),
        Ok(true) => match publish(&partial.parent.path().join("data"), dest, &source.name()) {
            Ok(path) => Outcome::Complete(path),
            Err(message) => Outcome::Failed(None, message),
        },
    }
}

fn receive(
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
) -> Result<bool, &'static str> {
    if progress.paused.load(Relaxed) {
        return Ok(false);
    }
    let staging = partial.parent.path().join("data");
    let length = fs::metadata(&staging).map_or(0, |m| m.len());
    let request_range = length != 0 && partial.validator.is_some();
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10
                || !matches!(attempt.url().scheme(), "http" | "https")
                || !attempt.url().username().is_empty()
                || attempt.url().password().is_some()
                || (attempt
                    .previous()
                    .last()
                    .is_some_and(|url| url.scheme() == "https")
                    && attempt.url().scheme() != "https")
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| "无法初始化 HTTP 客户端")?;
    let mut request = client
        .get(source.0.clone())
        .header(header::ACCEPT_ENCODING, "identity");
    if request_range {
        request = request
            .header(header::RANGE, format!("bytes={length}-"))
            .header(header::IF_RANGE, partial.validator.clone().unwrap());
    }
    let mut response = request.send().map_err(|_| "无法连接下载服务器")?;
    if response
        .headers()
        .get(header::CONTENT_ENCODING)
        .is_some_and(|value| value != "identity")
    {
        partial.validator = None;
        return Err("服务器使用了不支持的传输编码");
    }
    let final_url = response.url().clone();
    let etag = response
        .headers()
        .get(header::ETAG)
        .filter(|value| {
            value
                .to_str()
                .is_ok_and(|tag| tag.len() >= 2 && tag.starts_with('"') && tag.ends_with('"'))
        })
        .cloned();
    let (offset, total) = match response.status() {
        StatusCode::OK => (0, response.content_length()),
        StatusCode::PARTIAL_CONTENT if request_range => {
            let interval = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_range);
            let Some((start, end, total)) = interval else {
                partial.validator = None;
                return Err("服务器返回了无效的续传区间，请重试");
            };
            if etag != partial.validator
                || partial.final_url.as_ref() != Some(&final_url)
                || start != length
                || end != total.saturating_sub(1)
                || partial.expected.is_some_and(|previous| previous != total)
                || response
                    .content_length()
                    .is_some_and(|bytes| bytes != total.saturating_sub(start))
            {
                partial.validator = None;
                return Err("远程文件或续传区间已变化，请重试");
            }
            (start, Some(total))
        }
        StatusCode::RANGE_NOT_SATISFIABLE if request_range => {
            partial.validator = None;
            return Err("服务器拒绝续传，请重试以重新下载");
        }
        _ => return Err("服务器拒绝下载请求"),
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .append(offset != 0)
        .truncate(offset == 0)
        .open(staging)
        .map_err(|_| "无法打开暂存文件")?;
    partial.validator = etag;
    partial.expected = total;
    partial.final_url = Some(final_url);
    let mut bytes = offset;
    progress.total.store(total.unwrap_or(u64::MAX), Relaxed);
    progress.bytes.store(bytes, Relaxed);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if total == Some(bytes) {
            break;
        }
        if progress.paused.load(Relaxed) {
            file.sync_all().map_err(|_| "无法保存下载进度")?;
            return Ok(false);
        }
        let count = response.read(&mut buffer).map_err(|_| "下载中断，可重试")?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if total.is_some_and(|total| bytes > total) {
            partial.validator = None;
            return Err("服务器返回的数据超过预期大小");
        }
        file.write_all(&buffer[..count])
            .map_err(|_| "写入失败，请检查磁盘空间")?;
        progress.bytes.store(bytes, Relaxed);
    }
    if total.is_some_and(|expected| expected != bytes) {
        return Err("文件大小与服务器声明不符");
    }
    file.sync_all().map_err(|_| "无法保存下载文件")?;
    Ok(true)
}

fn parse_range(value: &str) -> Option<(u64, u64, u64)> {
    let (interval, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = interval.split_once('-')?;
    let (first, last, total) = (first.parse().ok()?, last.parse().ok()?, total.parse().ok()?);
    (first <= last && last < total).then_some((first, last, total))
}

fn publish(staging: &Path, dest: &Path, name: &str) -> Result<PathBuf, &'static str> {
    // New content is marked before becoming visible at the final filename.
    let mut stream = OsString::from(staging);
    stream.push(":Zone.Identifier");
    File::create(PathBuf::from(stream))
        .and_then(|mut file| {
            file.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
            file.sync_all()
        })
        .map_err(|_| "无法写入下载来源标记，文件未发布")?;

    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .scan(0, |used, c| {
            *used += c.len_utf16();
            (*used <= 140).then_some(c)
        })
        .collect();
    let safe = safe.trim_matches([' ', '.']);
    let stem = safe
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|suffix| suffix.chars().count() == 1 && "123456789¹²³".contains(suffix))
    });
    let name = if safe.is_empty() || reserved {
        "download"
    } else {
        safe
    };
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|part| part.to_str())
        .unwrap_or("download");
    let ext = path
        .extension()
        .and_then(|part| part.to_str())
        .map_or(String::new(), |ext| format!(".{ext}"));
    for index in 0..=9999 {
        let item = match index {
            0 => name.to_owned(),
            1 => format!("{stem} - 副本{ext}"),
            _ => format!("{stem} - 副本 ({index}){ext}"),
        };
        let output = dest.join(item);
        match fs::hard_link(staging, &output) {
            Ok(()) => return Ok(output),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err("无法提交文件，请检查目标目录及文件系统"),
        }
    }
    Err("目标目录有过多同名文件")
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::{TcpListener, TcpStream},
        thread,
    };

    fn request(stream: &mut TcpStream) -> String {
        let mut reader = BufReader::new(stream);
        let mut request = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                return request.to_ascii_lowercase();
            }
            request.push_str(&line);
        }
    }

    fn exercise(changed: bool) {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = server.local_addr().unwrap();
        let thread = thread::spawn(move || {
            let (mut initial, _) = server.accept().unwrap();
            assert!(!request(&mut initial).contains("range:"));
            initial.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nETag: \"first\"\r\nConnection: close\r\n\r\nAAAA").unwrap();
            drop(initial);
            let (mut retry, _) = server.accept().unwrap();
            let headers = request(&mut retry);
            assert!(headers.contains("range: bytes=4-\r\n"));
            assert!(headers.contains("if-range: \"first\"\r\n"));
            let reply: &[u8] = if changed {
                b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nETag: \"second\"\r\nConnection: close\r\n\r\nBBBBBBBB"
            } else {
                b"HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes 4-7/8\r\nETag: \"first\"\r\nConnection: close\r\n\r\nAAAA"
            };
            retry.write_all(reply).unwrap();
        });
        let source = Source(url::Url::parse(&format!("http://{address}/item.txt")).unwrap());
        let dest = tempfile::tempdir().unwrap();
        let original = dest.path().join("item.txt");
        fs::write(&original, b"existing").unwrap();
        let Outcome::Failed(Some(partial), _) =
            transfer(&source, dest.path(), None, &Progress::default())
        else {
            panic!("the interrupted response must preserve the partial transfer");
        };
        let Outcome::Complete(output) =
            transfer(&source, dest.path(), Some(partial), &Progress::default())
        else {
            panic!("the transfer should complete on retry");
        };
        let expected: &[u8] = if changed { b"BBBBBBBB" } else { b"AAAAAAAA" };
        assert_eq!(fs::read(output).unwrap(), expected);
        assert_eq!(fs::read(original).unwrap(), b"existing");
        thread.join().unwrap();
    }

    #[test]
    fn resumes_matching_resource_without_overwrite() {
        exercise(false);
    }

    #[test]
    fn replaces_partial_when_server_returns_a_new_representation() {
        exercise(true);
    }
}
