//! Single-connection HTTP with durable checkpoints and a journaled publication.

use crate::{store::atomic_json, Source};
use reqwest::{blocking::Client, header, StatusCode};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};
use tempfile::TempDir;

pub struct Partial {
    parent: PathBuf,
    _temporary: Option<TempDir>,
    journal: Option<PathBuf>,
    recoverable_identity: bool,
    committed: u64,
    ready: bool,
    intent: Option<String>,
    validator: Option<header::HeaderValue>,
    expected: Option<u64>,
    final_url: Option<url::Url>,
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    parent: PathBuf,
    validator: Option<String>,
    expected: Option<u64>,
    final_url: Option<String>,
    committed: u64,
    ready: bool,
    intent: Option<String>,
}

impl Partial {
    fn checkpoint(&self) -> Result<(), &'static str> {
        let Some(journal) = self.journal.as_ref() else {
            return Ok(());
        };
        let final_url = self
            .final_url
            .as_ref()
            .filter(|url| self.recoverable_identity && url.query().is_none());
        let validator = final_url
            .and(self.validator.as_ref())
            .and_then(|tag| tag.to_str().ok());
        atomic_json(
            journal,
            &Checkpoint {
                parent: self.parent.clone(),
                validator: validator.map(str::to_owned),
                expected: self.expected,
                final_url: final_url.map(|url| url.as_str().to_owned()),
                committed: self.committed,
                ready: self.ready,
                intent: self.intent.clone(),
            },
        )
        .map_err(|_| "无法保存下载恢复记录")
    }

    fn save_bytes(&mut self, file: &File, bytes: u64) -> Result<(), &'static str> {
        file.sync_all().map_err(|_| "无法保存下载进度")?;
        let previous = self.committed;
        self.committed = bytes;
        if let Err(reason) = self.checkpoint() {
            self.committed = previous;
            return Err(reason);
        }
        Ok(())
    }

    pub fn progress(&self) -> f32 {
        self.expected
            .filter(|&total| total != 0)
            .map_or(0., |total| {
                (self.committed as f64 / total as f64).clamp(0., 1.) as f32
            })
    }
}

pub enum Recovery {
    Partial(Partial),
    Published(PathBuf),
    Empty,
}

fn load_checkpoint(journal: &Path, dest: &Path) -> io::Result<Option<Checkpoint>> {
    let record: Checkpoint = match fs::read(journal) {
        Ok(data) => serde_json::from_slice(&data).map_err(io::Error::other)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let dest = dest.canonicalize()?;
    let area = record.parent.canonicalize()?;
    let safe_area = area == record.parent
        && area.parent() == Some(&dest)
        && area
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(".bosun-part-"));
    let safe_name = record.intent.as_ref().is_none_or(|name| {
        let path = Path::new(name);
        path.file_name().is_some_and(|part| part == name.as_str())
            && !name.contains([':', '/', '\\'])
    });
    if !safe_area || !safe_name {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid download checkpoint",
        ));
    }
    Ok(Some(record))
}

pub fn recover(journal: &Path, dest: &Path) -> io::Result<Recovery> {
    let Some(record) = load_checkpoint(journal, dest)? else {
        return Ok(Recovery::Empty);
    };
    let staging = record.parent.join("data");
    let length = match fs::symlink_metadata(&staging) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid download part",
            ))
        }
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && record.committed == 0
                && !record.ready =>
        {
            0
        }
        Err(error) => return Err(error),
    };
    let synchronized = length >= record.committed;
    if record.ready && length == record.committed {
        if let Some(name) = &record.intent {
            let destination = record.parent.parent().unwrap().join(name);
            if same_file::is_same_file(&staging, &destination).unwrap_or(false) {
                return Ok(Recovery::Published(destination));
            }
        }
    }
    Ok(Recovery::Partial(Partial {
        parent: record.parent,
        _temporary: None,
        journal: Some(journal.to_owned()),
        recoverable_identity: record.final_url.is_some(),
        committed: if synchronized { record.committed } else { 0 },
        validator: record
            .validator
            .as_deref()
            .filter(|_| synchronized)
            .and_then(|tag| header::HeaderValue::from_str(tag).ok()),
        final_url: record
            .final_url
            .as_deref()
            .and_then(|url| url::Url::parse(url).ok()),
        expected: record.expected,
        ready: record.ready && length == record.committed,
        intent: None,
    }))
}

pub fn cleanup(journal: &Path, dest: &Path) -> io::Result<()> {
    let Some(record) = load_checkpoint(journal, dest)? else {
        return Ok(());
    };
    match fs::remove_file(record.parent.join("data")) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    fs::remove_file(journal)?;
    let _ = fs::remove_dir(record.parent);
    Ok(())
}

#[derive(Default)]
pub struct Progress {
    pub paused: AtomicBool,
    pub bytes: AtomicU64,
    /// u64::MAX means the server did not provide a total.
    pub total: AtomicU64,
}

const LINK_UNAVAILABLE: &str = "链接已失效或需要授权";

pub enum Outcome {
    Paused(Partial),
    NeedsLink(Partial),
    Failed(Option<Partial>, &'static str),
    Complete(PathBuf),
}

pub fn transfer(
    source: &Source,
    dest: &Path,
    partial: Option<Partial>,
    progress: &Progress,
    journal: Option<PathBuf>,
) -> Outcome {
    let mut partial = match partial {
        Some(partial) => partial,
        None => {
            let Ok(temp) = TempDir::with_prefix_in(".bosun-part-", dest) else {
                return Outcome::Failed(None, "无法在目标目录创建暂存文件");
            };
            let mut part = Partial {
                parent: temp.path().to_owned(),
                _temporary: Some(temp),
                journal,
                recoverable_identity: source.recoverable_url().is_some(),
                committed: 0,
                validator: None,
                expected: None,
                final_url: None,
                ready: false,
                intent: None,
            };
            if let Err(reason) = part.checkpoint() {
                return Outcome::Failed(None, reason);
            }
            if part.journal.is_some() {
                part.parent = part._temporary.take().unwrap().keep();
            }
            part
        }
    };
    partial.recoverable_identity = source.recoverable_url().is_some();
    let received = if progress.paused.load(Relaxed) {
        Ok(false)
    } else if partial.ready {
        Ok(true)
    } else {
        receive(source, &mut partial, progress)
    };
    match received {
        Ok(false) => Outcome::Paused(partial),
        Err(LINK_UNAVAILABLE) => Outcome::NeedsLink(partial),
        Err(message) => Outcome::Failed(Some(partial), message),
        Ok(true) => match publish(&mut partial, dest, &source.name()) {
            Ok(path) => Outcome::Complete(path),
            Err(message) => Outcome::Failed(Some(partial), message),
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
    let staging = partial.parent.join("data");
    let actual = fs::metadata(&staging).map_or(0, |meta| meta.len());
    let length = actual.min(partial.committed);
    if length != actual && partial.validator.is_some() && length != 0 {
        OpenOptions::new()
            .write(true)
            .open(&staging)
            .and_then(|file| file.set_len(length))
            .map_err(|_| "无法回到上次保存的下载进度")?;
    }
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
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE => {
            return Err(LINK_UNAVAILABLE);
        }
        _ => return Err("服务器拒绝下载请求"),
    };
    if offset == 0 {
        partial.committed = 0;
        partial.validator = None;
        partial.checkpoint()?;
    }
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
    partial.checkpoint()?;
    let mut bytes = offset;
    let mut last_checkpoint = Instant::now();
    progress.total.store(total.unwrap_or(u64::MAX), Relaxed);
    progress.bytes.store(bytes, Relaxed);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if total == Some(bytes) {
            break;
        }
        if progress.paused.load(Relaxed) {
            partial.save_bytes(&file, bytes)?;
            return Ok(false);
        }
        let count = match response.read(&mut buffer) {
            Ok(count) => count,
            Err(_) => {
                partial.save_bytes(&file, bytes)?;
                return Err("下载中断，可重试");
            }
        };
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
        if partial.journal.is_some() && last_checkpoint.elapsed() >= Duration::from_secs(2) {
            partial.save_bytes(&file, bytes)?;
            last_checkpoint = Instant::now();
        }
    }
    partial.save_bytes(&file, bytes)?;
    if total.is_some_and(|expected| expected != bytes) {
        return Err("文件大小与服务器声明不符");
    }
    partial.ready = true;
    partial.checkpoint()?;
    Ok(true)
}

fn parse_range(value: &str) -> Option<(u64, u64, u64)> {
    let (interval, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = interval.split_once('-')?;
    let (first, last, total) = (first.parse().ok()?, last.parse().ok()?, total.parse().ok()?);
    (first <= last && last < total).then_some((first, last, total))
}

fn publish(partial: &mut Partial, dest: &Path, name: &str) -> Result<PathBuf, &'static str> {
    let staging = partial.parent.join("data");
    // New content is marked before becoming visible at the final filename.
    let mut stream = OsString::from(&staging);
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
        let output = dest.join(&item);
        partial.intent = Some(item);
        partial.checkpoint()?;
        match fs::hard_link(&staging, &output) {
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
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let original = dest.join("item.txt");
        let journal = dest.join("transfer.json");
        fs::write(&original, b"existing").unwrap();
        assert!(matches!(
            transfer(
                &source,
                &dest,
                None,
                &Progress::default(),
                Some(journal.clone())
            ),
            Outcome::Failed(Some(_), _)
        ));
        let Recovery::Partial(partial) = recover(&journal, &dest).unwrap() else {
            panic!("must recover the checkpoint with no in-memory transfer");
        };
        assert_eq!(partial.committed, 4);
        let Outcome::Complete(output) = transfer(
            &source,
            &dest,
            Some(partial),
            &Progress::default(),
            Some(journal.clone()),
        ) else {
            panic!("the transfer should complete on retry");
        };
        let expected: &[u8] = if changed { b"BBBBBBBB" } else { b"AAAAAAAA" };
        assert_eq!(fs::read(&output).unwrap(), expected);
        assert_eq!(fs::read(&original).unwrap(), b"existing");
        // The queue never wrote Completed. Recover the existing hard link without re-downloading.
        assert!(
            matches!(recover(&journal, &dest).unwrap(), Recovery::Published(path) if path == output)
        );
        // An unrelated file at the target with the same size must not count as our publication.
        fs::remove_file(&output).unwrap();
        fs::write(&output, expected).unwrap();
        assert!(
            matches!(recover(&journal, &dest).unwrap(), Recovery::Partial(partial) if partial.ready)
        );
        cleanup(&journal, &dest).unwrap();
        assert!(!journal.exists());
        assert_eq!(fs::read(output).unwrap(), expected);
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
