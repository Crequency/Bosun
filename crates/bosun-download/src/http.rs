//! HTTP(S) downloads with a single-connection fallback, ranged parallel segments,
//! durable per-segment checkpoints and a journaled publication.
//!
//! A fresh multi-connection transfer probes with `Range: bytes=0-0` first. When the
//! server answers 206 with a total length and a validator (strong ETag or
//! Last-Modified), the body is split into byte ranges downloaded by a bounded worker
//! pool into `part-N` files. Without Range/validator support (or for small bodies) a
//! 200 response is consumed directly by the existing single-connection path, so the
//! fallback never downloads the whole body twice.

use crate::{store::atomic_json, Source};
use reqwest::{
    blocking::{Client, Response},
    header, StatusCode,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

/// Parallel range connections used by default for one download task.
pub const DEFAULT_CONNECTIONS: usize = 4;
/// Upper bound for one task; both settings and transfers clamp to this.
pub const MAX_CONNECTIONS: usize = 8;
/// Bodies below two chunks stay on the single-connection path.
const MIN_SEGMENT_BYTES: u64 = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(120);
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(2);

/// Automatic retries after the first attempt: per segment in ranged mode and per
/// transfer (shared by the probe and resume attempts) in single-connection mode.
const MAX_RETRIES: u32 = 3;
const RETRY_BASE_DELAY_MS: u64 = 250;
const RETRY_MAX_DELAY_MS: u64 = 4_000;
/// Numeric Retry-After is honoured, but never sleeps past this cap.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(5);
const RETRY_POLL: Duration = Duration::from_millis(15);
static RETRY_JITTER: AtomicU64 = AtomicU64::new(0);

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
    /// Present only for a ranged transfer. `committed` is then the sum of the parts.
    segments: Option<Vec<SegmentRecord>>,
}

/// Half-open byte interval [start, end) and durable byte count for its `part-N` file.
#[derive(Clone, Serialize, Deserialize)]
struct SegmentRecord {
    start: u64,
    end: u64,
    committed: u64,
}

impl SegmentRecord {
    fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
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
    /// Empty for a legacy single-connection checkpoint (stored as `data`).
    #[serde(default)]
    segments: Vec<SegmentRecord>,
}

impl Partial {
    fn checkpoint(&self) -> Result<(), &'static str> {
        self.write_checkpoint(
            self.committed,
            self.ready,
            self.segments.as_deref().unwrap_or(&[]),
        )
    }

    fn write_checkpoint(
        &self,
        committed: u64,
        ready: bool,
        segments: &[SegmentRecord],
    ) -> Result<(), &'static str> {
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
                committed,
                ready,
                intent: self.intent.clone(),
                segments: segments.to_vec(),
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

    /// Planned connection count for this partial: one for legacy, one per part otherwise.
    pub fn connections(&self) -> usize {
        self.segments.as_ref().map_or(1, Vec::len)
    }
}

fn part_path(parent: &Path, index: usize) -> PathBuf {
    parent.join(format!("part-{index}"))
}

fn data_path(parent: &Path) -> PathBuf {
    parent.join("data")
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
    if !record.segments.is_empty() {
        return recover_segments(journal, record);
    }
    // Legacy single-connection journal (or a fresh one before the probe picked a mode).
    let staging = data_path(&record.parent);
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
            let destination = dest.join(name);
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
        segments: None,
    }))
}

fn recover_segments(journal: &Path, record: Checkpoint) -> io::Result<Recovery> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid download checkpoint");
    let Some(total) = record.expected.filter(|&total| total > 0) else {
        return Err(invalid());
    };
    if record.segments.len() > MAX_CONNECTIONS {
        return Err(invalid());
    }
    let mut cursor = 0u64;
    for segment in &record.segments {
        if segment.start != cursor
            || segment.end <= segment.start
            || segment.end > total
            || segment.committed > segment.len()
        {
            return Err(invalid());
        }
        cursor = segment.end;
    }
    if cursor != total {
        return Err(invalid());
    }
    let mut states = record.segments.clone();
    for (index, segment) in states.iter_mut().enumerate() {
        let path = part_path(&record.parent, index);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {
                if meta.len() < segment.committed {
                    // The journal reached disk before the part bytes did: restart this part.
                    segment.committed = 0;
                }
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid download part",
                ))
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && segment.committed == 0 => {}
            Err(error) => return Err(error),
        }
    }
    let data = data_path(&record.parent);
    let data_len = match fs::symlink_metadata(&data) {
        Ok(meta) if meta.is_file() => Some(meta.len()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid download part",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let all_complete = states.iter().all(|segment| segment.committed == segment.len());
    let ready = record.ready && all_complete && data_len == Some(total);
    if ready {
        if let Some(name) = &record.intent {
            let Some(parent) = record.parent.parent() else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid download checkpoint"));
            };
            let destination = parent.join(name);
            if same_file::is_same_file(&data, &destination).unwrap_or(false) {
                return Ok(Recovery::Published(destination));
            }
        }
    }
    let committed = states.iter().map(|segment| segment.committed).sum();
    Ok(Recovery::Partial(Partial {
        parent: record.parent,
        _temporary: None,
        journal: Some(journal.to_owned()),
        recoverable_identity: record.final_url.is_some(),
        committed,
        // A ranged resume still verifies every 206 against this validator; without
        // one the caller discards the parts and starts fresh.
        validator: record
            .validator
            .as_deref()
            .and_then(|tag| header::HeaderValue::from_str(tag).ok()),
        final_url: record
            .final_url
            .as_deref()
            .and_then(|url| url::Url::parse(url).ok()),
        expected: Some(total),
        ready,
        intent: None,
        segments: Some(states),
    }))
}

pub fn cleanup(journal: &Path, dest: &Path) -> io::Result<()> {
    let Some(record) = load_checkpoint(journal, dest)? else {
        return Ok(());
    };
    // Remove data and every part file. Stray parts from an earlier connection count
    // are swept too, otherwise the staging directory could never be removed.
    match fs::read_dir(&record.parent) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name();
                let text = name.to_string_lossy();
                if text == "data" || (text.starts_with("part-") && text[5..].chars().all(|c| c.is_ascii_digit())) {
                    match fs::remove_file(entry.path()) {
                        Ok(()) => (),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    fs::remove_file(journal)?;
    let _ = fs::remove_dir(&record.parent);
    Ok(())
}

#[derive(Default)]
pub struct Progress {
    pub paused: AtomicBool,
    pub bytes: AtomicU64,
    /// u64::MAX means the server did not provide a total.
    pub total: AtomicU64,
    /// Connections currently used: 0 before work starts, 1 for the single fallback.
    pub connections: AtomicU64,
}

const LINK_UNAVAILABLE: &str = "链接已失效或需要授权";
const IDENTITY_CHANGED: &str = "远程文件或续传区间已变化，请重试";

pub enum Outcome {
    Paused(Partial),
    NeedsLink(Partial),
    Failed(Option<Partial>, &'static str),
    Complete(PathBuf),
}

/// Backwards-compatible entry point: one connection, exactly the legacy path.
pub fn transfer(
    source: &Source,
    dest: &Path,
    partial: Option<Partial>,
    progress: &Progress,
    journal: Option<PathBuf>,
) -> Outcome {
    transfer_with_connections(source, dest, partial, progress, journal, 1)
}

/// Transfer with at most `connections` parallel ranged requests (1–8). A fresh
/// multi-connection attempt falls back to single connection when unsupported.
pub fn transfer_with_connections(
    source: &Source,
    dest: &Path,
    partial: Option<Partial>,
    progress: &Progress,
    journal: Option<PathBuf>,
    connections: usize,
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
                segments: None,
            };
            if let Err(reason) = part.checkpoint() {
                return Outcome::Failed(None, reason);
            }
            if part.journal.is_some() {
                if let Some(temporary) = part._temporary.take() {
                    part.parent = temporary.keep();
                }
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
        receive_configured(source, &mut partial, progress, connections)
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

fn client(timeout: Duration) -> Result<Client, &'static str> {
    Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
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
        .map_err(|_| "无法初始化 HTTP 客户端")
}

/// A strong ETag is preferred for If-Range; Last-Modified is the fallback validator.
/// Weak ETags are deliberately not used as If-Range validators.
fn response_validator(response: &Response) -> Option<header::HeaderValue> {
    let headers = response.headers();
    let etag = headers
        .get(header::ETAG)
        .filter(|value| {
            value
                .to_str()
                .is_ok_and(|tag| tag.len() >= 2 && tag.starts_with('"') && tag.ends_with('"'))
        })
        .cloned();
    etag.or_else(|| {
        headers
            .get(header::LAST_MODIFIED)
            .filter(|value| value.to_str().is_ok())
            .cloned()
    })
}

fn unsupported_encoding(response: &Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_ENCODING)
        .is_some_and(|value| value != "identity")
}

fn retryable_status(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
}

fn retry_after_header(response: &Response) -> Option<Duration> {
    let value = response.headers().get(header::RETRY_AFTER)?.to_str().ok()?;
    let seconds = value.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(seconds).min(RETRY_AFTER_CAP))
}

fn retry_jitter(bound: u64) -> u64 {
    if bound == 0 {
        return 0;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.subsec_nanos() as u64);
    let count = RETRY_JITTER.fetch_add(1, Relaxed);
    let mut x = now
        ^ count.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17)
        ^ 0xA24B_AED4_963E_E407;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D) % (bound + 1)
}

/// Exponential backoff with up to 50% jitter; a numeric Retry-After replaces it
/// (clamped to RETRY_AFTER_CAP).
fn retry_delay(retry_index: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(delay) = retry_after {
        return delay.min(RETRY_AFTER_CAP);
    }
    let base = RETRY_BASE_DELAY_MS
        .saturating_mul(1u64 << retry_index.min(8))
        .min(RETRY_MAX_DELAY_MS);
    Duration::from_millis(base + retry_jitter(base / 2))
}

/// Sleep in short slices so Progress.paused (or another worker's abort flag) ends a
/// backoff almost immediately.
fn wait_while_active(progress: &Progress, delay: Duration, abort: Option<&AtomicBool>) -> bool {
    let stopped = || {
        progress.paused.load(Relaxed) || abort.is_some_and(|flag| flag.load(Relaxed))
    };
    if delay.is_zero() {
        return !stopped();
    }
    let deadline = Instant::now() + delay;
    loop {
        if stopped() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(remaining.min(RETRY_POLL));
    }
}

#[derive(Clone, Copy)]
struct RetryBudget {
    remaining: u32,
    attempt: u32,
}

impl RetryBudget {
    fn new() -> Self {
        Self {
            remaining: MAX_RETRIES,
            attempt: 0,
        }
    }

    /// Consume one retry and wait. None = budget exhausted; Some(false) = stopped.
    fn wait_with(
        &mut self,
        progress: &Progress,
        retry_after: Option<Duration>,
        abort: Option<&AtomicBool>,
    ) -> Option<bool> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let delay = retry_delay(self.attempt, retry_after);
        self.attempt += 1;
        Some(wait_while_active(progress, delay, abort))
    }

    fn wait(&mut self, progress: &Progress, retry_after: Option<Duration>) -> Option<bool> {
        self.wait_with(progress, retry_after, None)
    }
}

/// Classification of one single-connection attempt.
#[derive(Clone, Copy)]
enum SingleError {
    Link,
    Permanent(&'static str),
    Retryable {
        message: &'static str,
        retry_after: Option<Duration>,
    },
}

impl SingleError {
    fn permanent(message: &'static str) -> Self {
        Self::Permanent(message)
    }

    fn retryable(message: &'static str, retry_after: Option<Duration>) -> Self {
        Self::Retryable {
            message,
            retry_after,
        }
    }
}

impl From<&'static str> for SingleError {
    fn from(message: &'static str) -> Self {
        Self::Permanent(message)
    }
}

/// A retry-scheduled single attempt resumes through the normal request path (Range +
/// If-Range when bytes are already durable). A permanent/link error surfaces at once.
fn resume_after_single_error(
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
    mut budget: RetryBudget,
    failure: SingleError,
) -> Result<bool, &'static str> {
    match failure {
        SingleError::Link => Err(LINK_UNAVAILABLE),
        SingleError::Permanent(message) => Err(message),
        SingleError::Retryable {
            message,
            retry_after,
        } => match budget.wait(progress, retry_after) {
            Some(true) => single_with_budget(source, partial, progress, budget),
            Some(false) => Ok(false),
            None => Err(message),
        },
    }
}

/// Bounded automatic retries around the single-connection path.
fn single_with_budget(
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
    budget: RetryBudget,
) -> Result<bool, &'static str> {
    if progress.paused.load(Relaxed) {
        return Ok(false);
    }
    match single_once(source, partial, progress) {
        Ok(done) => Ok(done),
        Err(failure) => resume_after_single_error(source, partial, progress, budget, failure),
    }
}

/// Decide between ranged segments and the single-connection path. A legacy checkpoint
/// (or one resumed mid-flight) always stays on the single path.
fn receive_configured(
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
    connections: usize,
) -> Result<bool, &'static str> {
    let connections = connections.clamp(1, MAX_CONNECTIONS).max(1);
    if partial.segments.is_some() {
        if partial.validator.is_some() && partial.expected.is_some() {
            return resume_segments(source, partial, progress, connections);
        }
        // A journal without a recoverable validator cannot be verified; start over.
        reset_partial(partial)?;
    }
    if connections <= 1
        || partial.committed != 0
        || partial.validator.is_some()
        || partial.expected.is_some()
    {
        return single_with_budget(source, partial, progress, RetryBudget::new());
    }
    // Fresh multi-connection attempt: one minimal ranged probe, retried on transient
    // failures. A 200 response body is consumed directly by the single path.
    let client = client(SEGMENT_TIMEOUT)?;
    let mut budget = RetryBudget::new();
    loop {
        if progress.paused.load(Relaxed) {
            return Ok(false);
        }
        let response = match client
            .get(source.0.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::RANGE, "bytes=0-0")
            .send()
        {
            Ok(response) => response,
            Err(_) => match budget.wait(progress, None) {
                Some(true) => continue,
                Some(false) => return Ok(false),
                None => return Err("无法连接下载服务器"),
            },
        };
        if unsupported_encoding(&response) {
            partial.validator = None;
            return Err("服务器使用了不支持的传输编码");
        }
        match response.status() {
            StatusCode::PARTIAL_CONTENT => {
                let interval = response
                    .headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|value| value.to_str().ok())
                    .and_then(parse_range);
                let validator = response_validator(&response);
                let final_url = response.url().clone();
                let total = interval
                    .filter(|&(first, last, total)| {
                        first == 0
                            && last == 0
                            && total >= MIN_SEGMENT_BYTES * 2
                            && response.content_length().is_none_or(|length| length == 1)
                    })
                    .map(|(_, _, total)| total);
                match (total, validator) {
                    (Some(total), Some(validator)) => {
                        let count = ((total / MIN_SEGMENT_BYTES) as usize).clamp(2, connections);
                        drop(response);
                        return start_segments(
                            &client, source, partial, progress, total, validator, final_url, count,
                        );
                    }
                    _ => {
                        drop(response);
                        return single_with_budget(source, partial, progress, budget);
                    }
                }
            }
            StatusCode::OK => {
                return match consume_ok_response(partial, progress, response) {
                    Ok(done) => Ok(done),
                    Err(failure) => {
                        resume_after_single_error(source, partial, progress, budget, failure)
                    }
                };
            }
            // The server rejects a 1-byte probe: treat it as "no ranged support" and
            // let the legacy plain GET decide.
            StatusCode::RANGE_NOT_SATISFIABLE => {
                drop(response);
                return single_with_budget(source, partial, progress, budget);
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE => {
                return Err(LINK_UNAVAILABLE)
            }
            status if retryable_status(status) => {
                let retry_after = retry_after_header(&response);
                drop(response);
                match budget.wait(progress, retry_after) {
                    Some(true) => continue,
                    Some(false) => return Ok(false),
                    None => return Err("服务器暂时不可用，请重试"),
                }
            }
            _ => return Err("服务器拒绝下载请求"),
        }
    }
}

/// The probe received a 200 (Range ignored). Stream that same response into `data`
/// instead of issuing a second GET for the whole body.
fn consume_ok_response(
    partial: &mut Partial,
    progress: &Progress,
    mut response: Response,
) -> Result<bool, SingleError> {
    let final_url = response.url().clone();
    let validator = response_validator(&response);
    let total = response.content_length();
    partial.committed = 0;
    partial.validator = None;
    partial.ready = false;
    partial.segments = None;
    partial.checkpoint()?;
    let staging = data_path(&partial.parent);
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .append(false)
        .truncate(true)
        .open(&staging)
        .map_err(|_| SingleError::permanent("无法打开暂存文件"))?;
    partial.validator = validator;
    partial.expected = total;
    partial.final_url = Some(final_url);
    partial.checkpoint()?;
    progress.total.store(total.unwrap_or(u64::MAX), Relaxed);
    progress.bytes.store(0, Relaxed);
    progress.connections.store(1, Relaxed);
    stream_single(&mut response, file, partial, progress, 0, total)
}

/// One single-connection attempt. Errors are classified so the caller can decide
/// whether a bounded backoff retry is safe.
fn single_once(
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
) -> Result<bool, SingleError> {
    if progress.paused.load(Relaxed) {
        return Ok(false);
    }
    progress.connections.store(1, Relaxed);
    let staging = data_path(&partial.parent);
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
    let client = client(REQUEST_TIMEOUT)?;
    let mut request = client
        .get(source.0.clone())
        .header(header::ACCEPT_ENCODING, "identity");
    if request_range {
        request = request.header(header::RANGE, format!("bytes={length}-"));
        if let Some(validator) = partial.validator.clone() {
            request = request.header(header::IF_RANGE, validator);
        }
    }
    let mut response = request
        .send()
        .map_err(|_| SingleError::retryable("无法连接下载服务器", None))?;
    if unsupported_encoding(&response) {
        partial.validator = None;
        return Err(SingleError::permanent("服务器使用了不支持的传输编码"));
    }
    let final_url = response.url().clone();
    let validator = response_validator(&response);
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
                return Err(SingleError::permanent("服务器返回了无效的续传区间，请重试"));
            };
            if validator != partial.validator
                || partial.final_url.as_ref() != Some(&final_url)
                || start != length
                || end != total.saturating_sub(1)
                || partial.expected.is_some_and(|previous| previous != total)
                || response
                    .content_length()
                    .is_some_and(|bytes| bytes != total.saturating_sub(start))
            {
                partial.validator = None;
                return Err(SingleError::permanent(IDENTITY_CHANGED));
            }
            (start, Some(total))
        }
        StatusCode::RANGE_NOT_SATISFIABLE if request_range => {
            partial.validator = None;
            return Err(SingleError::permanent("服务器拒绝续传，请重试以重新下载"));
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE => {
            return Err(SingleError::Link);
        }
        status if retryable_status(status) => {
            return Err(SingleError::retryable(
                "服务器暂时不可用，请重试",
                retry_after_header(&response),
            ));
        }
        _ => return Err(SingleError::permanent("服务器拒绝下载请求")),
    };
    if offset == 0 {
        partial.committed = 0;
        partial.validator = None;
        partial.ready = false;
        partial.segments = None;
        partial.checkpoint()?;
    }
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .append(offset != 0)
        .truncate(offset == 0)
        .open(staging)
        .map_err(|_| "无法打开暂存文件")?;
    partial.validator = validator;
    partial.expected = total;
    partial.final_url = Some(final_url);
    partial.checkpoint()?;
    let bytes = offset;
    progress.total.store(total.unwrap_or(u64::MAX), Relaxed);
    progress.bytes.store(bytes, Relaxed);
    stream_single(&mut response, file, partial, progress, bytes, total)
}

/// Shared single-connection body pump used by the legacy path and by a probe-200
/// fallback. `file` is positioned at `bytes`.
fn stream_single(
    response: &mut Response,
    mut file: File,
    partial: &mut Partial,
    progress: &Progress,
    mut bytes: u64,
    total: Option<u64>,
) -> Result<bool, SingleError> {
    let mut last_checkpoint = Instant::now();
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
                return Err(SingleError::retryable("下载中断，可重试", None));
            }
        };
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if total.is_some_and(|total| bytes > total) {
            partial.validator = None;
            return Err(SingleError::permanent("服务器返回的数据超过预期大小"));
        }
        file.write_all(&buffer[..count])
            .map_err(|_| SingleError::permanent("写入失败，请检查磁盘空间"))?;
        progress.bytes.store(bytes, Relaxed);
        if partial.journal.is_some() && last_checkpoint.elapsed() >= CHECKPOINT_INTERVAL {
            partial.save_bytes(&file, bytes)?;
            last_checkpoint = Instant::now();
        }
    }
    partial.save_bytes(&file, bytes)?;
    if total.is_some_and(|expected| expected != bytes) {
        return Err(SingleError::retryable("文件大小与服务器声明不符", None));
    }
    partial.ready = true;
    partial.checkpoint()?;
    Ok(true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FailureKind {
    /// Network/disk/server hiccup: keep durable part progress for a retry.
    Transient,
    /// The resource or range changed: discard parts so the next attempt starts fresh.
    Changed,
    /// Authentication/availability failure: the UI asks for a new link.
    Link,
}

#[derive(Clone, Copy)]
struct SegmentFailure {
    kind: FailureKind,
    message: &'static str,
    retryable: bool,
    retry_after: Option<Duration>,
}

/// Retryable network-class failure: the worker retries its own missing range.
fn transient(message: &'static str) -> SegmentFailure {
    SegmentFailure {
        kind: FailureKind::Transient,
        message,
        retryable: true,
        retry_after: None,
    }
}

/// Local/permanent failure (disk, unsupported encoding, non-retryable 4xx): keep
/// the partial for a later manual retry but do not burn automatic attempts on it.
fn permanent(message: &'static str) -> SegmentFailure {
    SegmentFailure {
        kind: FailureKind::Transient,
        message,
        retryable: false,
        retry_after: None,
    }
}

fn changed(message: &'static str) -> SegmentFailure {
    SegmentFailure {
        kind: FailureKind::Changed,
        message,
        retryable: false,
        retry_after: None,
    }
}

fn link_unavailable() -> SegmentFailure {
    SegmentFailure {
        kind: FailureKind::Link,
        message: LINK_UNAVAILABLE,
        retryable: false,
        retry_after: None,
    }
}

struct RunShared<'a> {
    /// Immutable journal metadata: workers only mutate the committed counters below.
    partial: &'a Partial,
    states: Mutex<Vec<SegmentRecord>>,
    checkpoint: Mutex<()>,
    failure: Mutex<Option<SegmentFailure>>,
    abort: AtomicBool,
    next: AtomicUsize,
    progress: &'a Progress,
}

impl RunShared<'_> {
    fn record_failure(&self, failure: SegmentFailure) {
        if let Ok(mut slot) = self.failure.lock() {
            if slot.is_none() {
                *slot = Some(failure);
            }
        }
        self.abort.store(true, Relaxed);
    }

    /// Make `part-index` durable before publishing its committed count and (when a
    /// journal exists) rewriting the checkpoint. The journal is never ahead of disk.
    fn save(&self, file: &File, index: usize, committed: u64) -> Result<(), SegmentFailure> {
        file.sync_all().map_err(|_| permanent("无法保存下载进度"))?;
        {
            let mut states = self
                .states
                .lock()
                .map_err(|_| permanent("无法保存下载进度"))?;
            if let Some(segment) = states.get_mut(index) {
                segment.committed = committed;
            }
        }
        if self.partial.journal.is_some() {
            let _guard = self
                .checkpoint
                .lock()
                .map_err(|_| permanent("无法保存下载进度"))?;
            let (snapshot, total) = {
                let states = self
                    .states
                    .lock()
                    .map_err(|_| permanent("无法保存下载进度"))?;
                (
                    states.clone(),
                    states.iter().map(|segment| segment.committed).sum::<u64>(),
                )
            };
            self.partial
                .write_checkpoint(total, false, &snapshot)
                .map_err(permanent)?;
        }
        Ok(())
    }
}

/// Drop every part and legacy data file, clear the journal record, and let the next
/// attempt probe and choose a mode again.
fn reset_partial(partial: &mut Partial) -> Result<(), &'static str> {
    let parent = partial.parent.clone();
    if let Some(segments) = partial.segments.as_ref() {
        for index in 0..segments.len() {
            let _ = fs::remove_file(part_path(&parent, index));
        }
    }
    let _ = fs::remove_file(data_path(&parent));
    partial.segments = None;
    partial.committed = 0;
    partial.validator = None;
    partial.expected = None;
    partial.final_url = None;
    partial.ready = false;
    partial.intent = None;
    partial.checkpoint()
}

fn split_segments(total: u64, count: usize) -> Vec<SegmentRecord> {
    let count = count.max(1) as u64;
    let base = total / count;
    let extra = total % count;
    let mut start = 0u64;
    let mut segments = Vec::with_capacity(count as usize);
    for index in 0..count {
        let length = base + u64::from(index < extra);
        segments.push(SegmentRecord {
            start,
            end: start + length,
            committed: 0,
        });
        start += length;
    }
    segments
}

/// Verify each part file against its durable count, align it down to the trustworthy
/// prefix (truncating anything written without a checkpoint), and rebuild the record.
fn prepare_segments(partial: &mut Partial) -> Result<Vec<SegmentRecord>, &'static str> {
    let Some(total) = partial.expected else {
        return Err("无法读取下载续传区间，请重试");
    };
    let Some(current) = partial.segments.clone() else {
        return Err("无法读取下载续传区间，请重试");
    };
    let mut cursor = 0u64;
    for segment in &current {
        if segment.start != cursor
            || segment.end <= segment.start
            || segment.end > total
            || segment.committed > segment.len()
        {
            return Err("无法读取下载续传区间，请重试");
        }
        cursor = segment.end;
    }
    if cursor != total {
        return Err("无法读取下载续传区间，请重试");
    }
    let mut states = current;
    for (index, segment) in states.iter_mut().enumerate() {
        let path = part_path(&partial.parent, index);
        let actual = match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return Err("无法读取续传分片"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(_) => return Err("无法读取续传分片"),
        };
        let committed = segment.committed.min(actual).min(segment.len());
        segment.committed = committed;
        if actual > committed {
            OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|file| file.set_len(committed))
                .map_err(|_| "无法回到上次保存的下载进度")?;
        }
    }
    partial.segments = Some(states.clone());
    partial.committed = states.iter().map(|segment| segment.committed).sum();
    partial.checkpoint()?;
    Ok(states)
}

fn start_segments(
    client: &Client,
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
    total: u64,
    validator: header::HeaderValue,
    final_url: url::Url,
    count: usize,
) -> Result<bool, &'static str> {
    let segments = split_segments(total, count);
    let _ = fs::remove_file(data_path(&partial.parent));
    partial.committed = 0;
    partial.validator = Some(validator.clone());
    partial.expected = Some(total);
    partial.final_url = Some(final_url);
    partial.ready = false;
    partial.segments = Some(segments);
    partial.checkpoint()?;
    run_segments(client, source, partial, progress, validator, total, count)
}

fn resume_segments(
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
    connections: usize,
) -> Result<bool, &'static str> {
    let Some(total) = partial.expected else {
        return Err("无法读取下载续传区间，请重试");
    };
    let Some(validator) = partial.validator.clone() else {
        return Err("无法读取下载续传区间，请重试");
    };
    let client = client(SEGMENT_TIMEOUT)?;
    run_segments(&client, source, partial, progress, validator, total, connections)
}

fn run_segments(
    client: &Client,
    source: &Source,
    partial: &mut Partial,
    progress: &Progress,
    validator: header::HeaderValue,
    expected: u64,
    worker_limit: usize,
) -> Result<bool, &'static str> {
    partial.ready = false;
    let states = prepare_segments(partial)?;
    let committed: u64 = states.iter().map(|segment| segment.committed).sum();
    progress.total.store(expected, Relaxed);
    progress.bytes.store(committed, Relaxed);
    let worker_count = worker_limit.clamp(1, MAX_CONNECTIONS).min(states.len()).max(1);
    progress.connections.store(worker_count as u64, Relaxed);
    let shared = RunShared {
        partial: &*partial,
        states: Mutex::new(states),
        checkpoint: Mutex::new(()),
        failure: Mutex::new(None),
        abort: AtomicBool::new(false),
        next: AtomicUsize::new(0),
        progress,
    };
    thread::scope(|scope| {
        for _ in 0..worker_count {
            let validator = validator.clone();
            let shared = &shared;
            scope.spawn(move || segment_worker(client, source, shared, &validator, expected));
        }
    });
    let failure = shared.failure.lock().ok().and_then(|slot| *slot);
    let final_states = shared
        .states
        .lock()
        .map(|states| states.clone())
        .unwrap_or_default();
    let committed: u64 = final_states.iter().map(|segment| segment.committed).sum();
    drop(shared);
    partial.segments = Some(final_states);
    partial.committed = committed;
    progress.bytes.store(committed, Relaxed);
    if progress.paused.load(Relaxed) {
        partial.checkpoint()?;
        return Ok(false);
    }
    if let Some(failure) = failure {
        match failure.kind {
            FailureKind::Changed => reset_partial(partial)?,
            FailureKind::Transient | FailureKind::Link => partial.checkpoint()?,
        }
        return Err(failure.message);
    }
    let complete = partial
        .segments
        .as_ref()
        .is_some_and(|segments| segments.iter().all(|segment| segment.committed == segment.len()));
    if !complete || committed != expected {
        partial.checkpoint()?;
        return Err("下载中断，可重试");
    }
    assemble_segments(partial)?;
    partial.ready = true;
    partial.committed = expected;
    partial.checkpoint()?;
    Ok(true)
}

fn segment_worker(
    client: &Client,
    source: &Source,
    shared: &RunShared,
    validator: &header::HeaderValue,
    expected: u64,
) {
    'segments: loop {
        if shared.abort.load(Relaxed) || shared.progress.paused.load(Relaxed) {
            break;
        }
        let index = shared.next.fetch_add(1, Relaxed);
        let segment = shared
            .states
            .lock()
            .ok()
            .and_then(|states| states.get(index).cloned());
        let Some(segment) = segment else {
            break;
        };
        let mut budget = RetryBudget::new();
        loop {
            if shared.abort.load(Relaxed) || shared.progress.paused.load(Relaxed) {
                break 'segments;
            }
            // Refresh from the shared state after a failed attempt so the retry only
            // requests the still-missing Range (never rewinds completed part bytes).
            let current = shared
                .states
                .lock()
                .ok()
                .and_then(|states| states.get(index).cloned())
                .unwrap_or_else(|| segment.clone());
            match download_segment(client, source, shared, index, current, validator, expected) {
                Ok(()) => break,
                Err(failure) if failure.retryable => {
                    match budget.wait_with(shared.progress, failure.retry_after, Some(&shared.abort))
                    {
                        Some(true) => continue,
                        Some(false) => break 'segments,
                        None => {
                            shared.record_failure(failure);
                            break 'segments;
                        }
                    }
                }
                Err(failure) => {
                    shared.record_failure(failure);
                    break 'segments;
                }
            }
        }
    }
}

fn download_segment(
    client: &Client,
    source: &Source,
    shared: &RunShared,
    index: usize,
    segment: SegmentRecord,
    validator: &header::HeaderValue,
    expected: u64,
) -> Result<(), SegmentFailure> {
    let len = segment.len();
    let mut committed = segment.committed;
    if committed > len {
        return Err(changed("无法读取下载续传区间，请重试"));
    }
    let path = part_path(&shared.partial.parent, index);
    if shared.abort.load(Relaxed) || shared.progress.paused.load(Relaxed) {
        return Ok(());
    }
    if committed == len {
        return match fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() == len => Ok(()),
            _ => Err(permanent("无法读取下载续传分片")),
        };
    }
    let offset = segment.start + committed;
    let mut response = client
        .get(source.0.clone())
        .header(header::ACCEPT_ENCODING, "identity")
        .header(header::RANGE, format!("bytes={offset}-{}", segment.end - 1))
        .header(header::IF_RANGE, validator.clone())
        .send()
        .map_err(|_| transient("无法连接下载服务器"))?;
    if unsupported_encoding(&response) {
        return Err(permanent("服务器使用了不支持的传输编码"));
    }
    let final_url = response.url().clone();
    let actual_validator = response_validator(&response);
    match response.status() {
        StatusCode::PARTIAL_CONTENT => {
            let interval = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_range);
            let Some((start, end, total)) = interval else {
                return Err(changed("服务器返回了无效的续传区间，请重试"));
            };
            if start != offset
                || end != segment.end - 1
                || total != expected
                || actual_validator.as_ref() != Some(validator)
                || shared.partial.final_url.as_ref() != Some(&final_url)
                || response
                    .content_length()
                    .is_some_and(|length| length != segment.end - offset)
            {
                return Err(changed(IDENTITY_CHANGED));
            }
        }
        StatusCode::RANGE_NOT_SATISFIABLE => {
            return Err(changed("服务器拒绝续传，请重试以重新下载"))
        }
        // A 200 to a conditional ranged request means Range was ignored or If-Range
        // matched a different representation. Either way this resume is not trustworthy.
        StatusCode::OK => return Err(changed(IDENTITY_CHANGED)),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE => {
            return Err(link_unavailable())
        }
        status if retryable_status(status) => {
            return Err(SegmentFailure {
                kind: FailureKind::Transient,
                message: "服务器暂时不可用，请重试",
                retryable: true,
                retry_after: retry_after_header(&response),
            })
        }
        _ => return Err(permanent("服务器拒绝下载请求")),
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .open(&path)
        .map_err(|_| permanent("无法打开暂存文件"))?;
    file.set_len(committed)
        .map_err(|_| permanent("无法回到上次保存的下载进度"))?;
    // Part files hold only their own bytes: local position equals local committed.
    file.seek(SeekFrom::Start(committed))
        .map_err(|_| permanent("无法回到上次保存的下载进度"))?;
    let mut last_checkpoint = Instant::now();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if committed == len {
            break;
        }
        if shared.abort.load(Relaxed) || shared.progress.paused.load(Relaxed) {
            shared.save(&file, index, committed)?;
            return Ok(());
        }
        let count = match response.read(&mut buffer) {
            Ok(count) => count,
            Err(_) => {
                shared.save(&file, index, committed)?;
                return Err(transient("下载中断，可重试"));
            }
        };
        if count == 0 {
            break;
        }
        let next = committed + count as u64;
        if next > len {
            return Err(changed("服务器返回的数据超过预期大小"));
        }
        file.write_all(&buffer[..count])
            .map_err(|_| permanent("写入失败，请检查磁盘空间"))?;
        committed = next;
        shared.progress.bytes.fetch_add(count as u64, Relaxed);
        if shared.partial.journal.is_some() && last_checkpoint.elapsed() >= CHECKPOINT_INTERVAL {
            shared.save(&file, index, committed)?;
            last_checkpoint = Instant::now();
        }
    }
    shared.save(&file, index, committed)?;
    if committed != len {
        return Err(transient("文件大小与服务器声明不符"));
    }
    Ok(())
}

/// Join the finished parts in order into `data`, verify the total length, fsync it and
/// only then let `publish` hard-link it under the final name.
fn assemble_segments(partial: &mut Partial) -> Result<(), &'static str> {
    let Some(states) = partial.segments.clone() else {
        return Err("无法合并下载分片");
    };
    let Some(total) = partial.expected else {
        return Err("无法合并下载分片");
    };
    let data = data_path(&partial.parent);
    let assembled = (|| -> Result<(), &'static str> {
        let mut output = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&data)
            .map_err(|_| "无法合并下载分片")?;
        let mut written = 0u64;
        for (index, segment) in states.iter().enumerate() {
            let len = segment.len();
            if segment.committed != len {
                return Err("文件大小与服务器声明不符");
            }
            let path = part_path(&partial.parent, index);
            let meta = fs::metadata(&path).map_err(|_| "无法读取下载分片")?;
            if !meta.is_file() || meta.len() != len {
                return Err("文件大小与服务器声明不符");
            }
            let part = File::open(&path).map_err(|_| "无法读取下载分片")?;
            let mut limited = part.take(len);
            let copied =
                io::copy(&mut limited, &mut output).map_err(|_| "写入失败，请检查磁盘空间")?;
            if copied != len {
                return Err("文件大小与服务器声明不符");
            }
            written += copied;
        }
        output.sync_all().map_err(|_| "无法保存下载进度")?;
        let actual = fs::metadata(&data).map_err(|_| "无法合并下载分片")?.len();
        if written != total || actual != total {
            return Err("文件大小与服务器声明不符");
        }
        Ok(())
    })();
    if assembled.is_err() {
        let _ = fs::remove_file(&data);
    }
    assembled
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
        net::{SocketAddr, TcpListener, TcpStream},
        sync::Arc,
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
        let server = serve(move |headers, index| {
            if index == 0 {
                assert!(!headers.contains("range:"));
                return vec![(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nETag: \"first\"\r\nConnection: close\r\n\r\nAAAA".to_vec(),
                    0,
                )];
            }
            assert!(headers.contains("range: bytes=4-\r\n"));
            assert!(headers.contains("if-range: \"first\"\r\n"));
            let reply: &[u8] = if changed {
                b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nETag: \"second\"\r\nConnection: close\r\n\r\nBBBBBBBB"
            } else {
                b"HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes 4-7/8\r\nETag: \"first\"\r\nConnection: close\r\n\r\nAAAA"
            };
            vec![(reply.to_vec(), 0)]
        });
        let source = Source(server.url("/item.txt"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let original = dest.join("item.txt");
        let journal = dest.join("transfer.json");
        fs::write(&original, b"existing").unwrap();
        let progress = Progress::default();
        let output = completed(
            transfer(&source, &dest, None, &progress, Some(journal.clone())),
            "one transient truncation is retried automatically",
        );
        assert_eq!(server.count(), 2, "one automatic retry, then complete");
        let expected: &[u8] = if changed { b"BBBBBBBB" } else { b"AAAAAAAA" };
        assert_eq!(fs::read(&output).unwrap(), expected);
        assert_eq!(fs::read(&original).unwrap(), b"existing");
        assert_eq!(progress.bytes.load(Relaxed), 8);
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
    }

    #[test]
    fn resumes_matching_resource_without_overwrite() {
        exercise(false);
    }

    #[test]
    fn replaces_partial_when_server_returns_a_new_representation() {
        exercise(true);
    }

    // ---- Local range mock server (no public network is ever used) ----

    type Reply = Vec<(Vec<u8>, u64)>;

    struct MockServer {
        address: SocketAddr,
        requests: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    impl MockServer {
        fn url(&self, path: &str) -> url::Url {
            url::Url::parse(&format!("http://{}{}", self.address, path)).unwrap()
        }

        fn taken(&self, from: usize) -> Vec<String> {
            self.requests.lock().unwrap()[from..].to_vec()
        }

        fn count(&self) -> usize {
            self.requests.lock().unwrap().len()
        }
    }

    /// One connection at a time, like a real origin behind a socket backlog. Each
    /// handler call receives the lowercased request headers and a zero-based index.
    fn serve<F>(mut handler: F) -> MockServer
    where
        F: FnMut(&str, usize) -> Reply + Send + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let recorded = requests.clone();
        let stopped = stop.clone();
        let thread = thread::spawn(move || {
            let mut index = 0usize;
            while !stopped.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                        let headers = request(&mut stream);
                        recorded.lock().unwrap().push(headers.clone());
                        let reply = handler(&headers, index);
                        index += 1;
                        for (chunk, delay_ms) in reply {
                            if delay_ms > 0 {
                                thread::sleep(Duration::from_millis(delay_ms));
                            }
                            if stream.write_all(&chunk).is_err() {
                                break;
                            }
                        }
                        let _ = stream.flush();
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        MockServer {
            address,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn expect_range(headers: &str) -> Option<(u64, u64)> {
        let line = headers
            .lines()
            .find(|line| line.starts_with("range: bytes="))?;
        let spec = line.trim_start_matches("range: bytes=").trim();
        let (first, last) = spec.split_once('-')?;
        Some((first.parse().ok()?, last.parse().ok()?))
    }

    fn body_pattern(length: usize) -> Vec<u8> {
        (0..length)
            .map(|index| (index.wrapping_mul(31).wrapping_add(index / 7) % 251) as u8)
            .collect()
    }

    /// A normal Range-capable origin: 206 for any ranged request, 200 otherwise.
    fn ranged_reply(body: &[u8], headers: &str, etag: &str) -> Vec<u8> {
        let total = body.len() as u64;
        if let Some((first, last)) = expect_range(headers) {
            let first = first.min(total.saturating_sub(1));
            let last = last.min(total.saturating_sub(1)).max(first);
            let slice = &body[first as usize..=last as usize];
            let mut out = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: {}\r\nConnection: close\r\n\r\n",
                slice.len(), first, last, total, etag
            )
            .into_bytes();
            out.extend_from_slice(slice);
            out
        } else {
            let mut out = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: {}\r\nConnection: close\r\n\r\n",
                total, etag
            )
            .into_bytes();
            out.extend_from_slice(body);
            out
        }
    }

    fn missing_ranges(partial: &Partial) -> Vec<(u64, u64)> {
        let mut ranges: Vec<(u64, u64)> = partial
            .segments
            .as_ref()
            .unwrap()
            .iter()
            .filter(|segment| segment.committed < segment.len())
            .map(|segment| (segment.start + segment.committed, segment.end - 1))
            .collect();
        ranges.sort();
        ranges
    }

    fn completed(outcome: Outcome, context: &str) -> PathBuf {
        match outcome {
            Outcome::Complete(path) => path,
            Outcome::Paused(partial) => {
                panic!("{context}: paused at {}/{:?}", partial.committed, partial.expected)
            }
            Outcome::NeedsLink(_) => panic!("{context}: asked for a new link"),
            Outcome::Failed(partial, message) => panic!(
                "{context}: failed with {message:?}, committed={:?}",
                partial.as_ref().map(|partial| partial.committed)
            ),
        }
    }

    #[test]
    fn parallel_ranges_complete_in_order_without_overwriting() {
        let body = body_pattern(320_000);
        let shared = body.clone();
        let server = serve(move |headers, _| vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]);
        let source = Source(server.url("/item.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let original = dest.join("item.bin");
        fs::write(&original, b"existing").unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();

        let output = completed(
            transfer_with_connections(&source, &dest, None, &progress, Some(journal.clone()), 4),
            "the four ranged segments should publish one file",
        );
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(fs::read(&original).unwrap(), b"existing");
        assert_ne!(output, original);
        assert_eq!(progress.total.load(Relaxed), 320_000);
        assert_eq!(progress.bytes.load(Relaxed), 320_000);
        assert_eq!(progress.connections.load(Relaxed), 4);

        let requests = server.taken(0);
        assert_eq!(requests.len(), 5, "one probe plus four segment requests");
        assert!(requests[0].contains("range: bytes=0-0"));
        assert!(!requests[0].contains("if-range:"));
        let mut ranges: Vec<(u64, u64)> = requests[1..]
            .iter()
            .map(|headers| expect_range(headers).expect("each worker sends a Range"))
            .collect();
        assert!(requests[1..].iter().all(|headers| headers.contains("if-range: \"v1\"")));
        ranges.sort();
        assert_eq!(ranges.len(), 4);
        let mut cursor = 0u64;
        for (first, last) in ranges {
            assert_eq!(first, cursor, "segments must start where the previous one ended");
            assert!(last >= first);
            cursor = last + 1;
        }
        assert_eq!(cursor, 320_000);

        assert!(matches!(
            recover(&journal, &dest).unwrap(),
            Recovery::Published(path) if path == output
        ));
        cleanup(&journal, &dest).unwrap();
        assert!(!journal.exists());
        assert!(!dest
            .read_dir()
            .unwrap()
            .any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with(".bosun-part-")));
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(fs::read(&original).unwrap(), b"existing");
    }

    #[test]
    fn range_ignored_falls_back_to_single_connection_once() {
        let body = body_pattern(200_000);
        let shared = body.clone();
        let server = serve(move |_, _| {
            let mut out = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                shared.len()
            )
            .into_bytes();
            out.extend_from_slice(&shared);
            vec![(out, 0)]
        });
        let source = Source(server.url("/whole.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let Outcome::Complete(output) =
            transfer_with_connections(&source, &dest, None, &progress, Some(journal.clone()), 4)
        else {
            panic!("ignoring Range must fall back, not fail");
        };
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(progress.total.load(Relaxed), 200_000);
        assert_eq!(progress.bytes.load(Relaxed), 200_000);
        assert_eq!(progress.connections.load(Relaxed), 1);
        let requests = server.taken(0);
        assert_eq!(requests.len(), 1, "the 200 probe body is consumed, not fetched twice");
        assert!(requests[0].contains("range: bytes=0-0"));
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn small_range_capable_file_probes_then_uses_single_get() {
        let body = body_pattern(1_000);
        let shared = body.clone();
        let server = serve(move |headers, _| vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]);
        let source = Source(server.url("/small.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let Outcome::Complete(output) =
            transfer_with_connections(&source, &dest, None, &progress, Some(journal.clone()), 4)
        else {
            panic!("small files belong on the single path");
        };
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(progress.connections.load(Relaxed), 1);
        let requests = server.taken(0);
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("range: bytes=0-0"));
        assert!(!requests[1].contains("range:"));
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn failed_segment_retry_requests_only_the_missing_ranges() {
        let body = body_pattern(320_000);
        let shared = body.clone();
        let heal = Arc::new(AtomicBool::new(false));
        let heal_flag = heal.clone();
        let server = serve(move |headers, _| {
            if let Some((first, last)) = expect_range(headers) {
                if (80_000..160_000).contains(&first)
                    && last == 159_999
                    && !heal_flag.load(Relaxed)
                {
                    // Announce the requested bytes but close after only half of them;
                    // every automatic retry shrinks the remaining Range again.
                    let full = (last - first + 1) as usize;
                    let cut = full / 2;
                    let mut out = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/320000\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                        full, first, last
                    )
                    .into_bytes();
                    out.extend_from_slice(&shared[first as usize..first as usize + cut]);
                    return vec![(out, 0)];
                }
            }
            vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
        });
        let source = Source(server.url("/retry.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let first_progress = Progress::default();
        let Outcome::Failed(Some(returned), message) = transfer_with_connections(
            &source, &dest, None, &first_progress, Some(journal.clone()), 4,
        ) else {
            panic!("the repeated truncated segment must exhaust its automatic retry budget");
        };
        assert!(
            matches!(message, "下载中断，可重试" | "文件大小与服务器声明不符"),
            "a closed connection surfaces as an interrupted body: {message:?}"
        );
        assert!(returned.committed > 0 && returned.committed < 320_000);
        assert!(returned.segments.is_some());
        assert_eq!(
            first_progress.bytes.load(Relaxed),
            returned.committed,
            "progress is the durable committed bytes, not the sum of attempts"
        );

        // One probe + 3 healthy segments once each + the faulty segment's initial
        // attempt and MAX_RETRIES automatic retries. Complete segments never re-request.
        let requests = server.taken(0);
        assert!(requests[0].contains("range: bytes=0-0"));
        let ranges: Vec<(u64, u64)> = requests[1..]
            .iter()
            .map(|headers| expect_range(headers).expect("segment requests stay ranged"))
            .collect();
        assert_eq!(ranges.len(), 3 + 1 + MAX_RETRIES as usize);
        assert_eq!(
            ranges
                .iter()
                .filter(|(first, _)| (80_000..160_000).contains(first))
                .count(),
            1 + MAX_RETRIES as usize
        );

        let before_retry = server.count();
        let Recovery::Partial(recovered) = recover(&journal, &dest).unwrap() else {
            panic!("the checkpoint must be recoverable without in-memory state");
        };
        assert_eq!(recovered.connections(), 4);
        assert_eq!(recovered.committed, returned.committed);
        let expected = missing_ranges(&recovered);
        assert!(!expected.is_empty());

        heal.store(true, Relaxed);
        let retry_progress = Progress::default();
        let output = completed(
            transfer_with_connections(
                &source, &dest, Some(recovered), &retry_progress, Some(journal.clone()), 4,
            ),
            "the manual retry should finish the remaining bytes",
        );
        let mut actual: Vec<(u64, u64)> = server
            .taken(before_retry)
            .iter()
            .map(|headers| expect_range(headers).expect("retry requests stay ranged"))
            .collect();
        actual.sort();
        assert_eq!(actual, expected, "completed parts must not be downloaded again");
        assert_eq!(retry_progress.bytes.load(Relaxed), 320_000);
        assert_eq!(fs::read(&output).unwrap(), body);
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn mismatched_total_or_validator_discards_parts_and_restarts_fresh() {
        for bad_etag in [false, true] {
            let body = body_pattern(320_000);
            let shared = body.clone();
            let bad = Arc::new(AtomicBool::new(true));
            let flag = bad.clone();
            let server = serve(move |headers, _| {
                if let Some((first, last)) = expect_range(headers) {
                    if first != 0 && flag.swap(false, Relaxed) {
                        let slice = &shared[first as usize..=last as usize];
                        let reported_total = if bad_etag { 320_000 } else { 320_001 };
                        let tag = if bad_etag { "\"v2\"" } else { "\"v1\"" };
                        let mut out = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: {}\r\nConnection: close\r\n\r\n",
                            slice.len(), first, last, reported_total, tag
                        )
                        .into_bytes();
                        out.extend_from_slice(slice);
                        return vec![(out, 0)];
                    }
                }
                vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
            });
            let source = Source(server.url("/changed.bin"));
            let area = tempfile::tempdir().unwrap();
            let dest = area.path().canonicalize().unwrap();
            let journal = dest.join("transfer.json");
            let bad_progress = Progress::default();
            let Outcome::Failed(Some(returned), message) = transfer_with_connections(
                &source, &dest, None, &bad_progress, Some(journal.clone()), 4,
            ) else {
                panic!("a changed range or validator must fail this attempt");
            };
            assert_eq!(message, IDENTITY_CHANGED);
            assert!(
                returned.segments.is_none(),
                "changed responses must discard every part"
            );
            assert_eq!(returned.committed, 0);
            assert!(returned.validator.is_none());
            let Recovery::Partial(recovered) = recover(&journal, &dest).unwrap() else {
                panic!("reset checkpoint must still be recoverable");
            };
            assert!(recovered.segments.is_none());
            assert_eq!(recovered.committed, 0);
            assert!(recovered.validator.is_none());

            let output = completed(
                transfer_with_connections(
                    &source, &dest, Some(recovered), &Progress::default(), Some(journal.clone()), 4,
                ),
                "the fresh retry after a mismatch should complete",
            );
            assert_eq!(fs::read(&output).unwrap(), body);
            cleanup(&journal, &dest).unwrap();
        }
    }

    #[test]
    fn pause_persists_parts_and_recovery_resumes_the_rest() {
        let body = body_pattern(1_000_000);
        let shared = body.clone();
        let slow = Arc::new(AtomicBool::new(true));
        let slow_flag = slow.clone();
        let server = serve(move |headers, _| {
            let reply = ranged_reply(&shared, headers, "\"v1\"");
            if !slow_flag.load(Relaxed) {
                return vec![(reply, 0)];
            }
            let split = reply
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap()
                + 4;
            let (head, payload) = reply.split_at(split);
            let mut chunks = vec![(head.to_vec(), 0u64)];
            for chunk in payload.chunks(32 * 1024) {
                chunks.push((chunk.to_vec(), 6));
            }
            chunks
        });
        let source = Source(server.url("/pause.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();

        let outcome = thread::scope(|scope| {
            let shared_progress = &progress;
            scope.spawn(move || {
                for _ in 0..3000 {
                    if shared_progress.bytes.load(Relaxed) >= 32 * 1024 {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                shared_progress.paused.store(true, Relaxed);
            });
            transfer_with_connections(&source, &dest, None, shared_progress, Some(journal.clone()), 4)
        });
        let Outcome::Paused(partial) = outcome else {
            panic!("the progress pump must observe the pause request");
        };
        assert!(!partial.ready);
        let states = partial.segments.clone().expect("paused ranged transfer keeps parts");
        assert_eq!(states.len(), 4);
        let committed: u64 = states.iter().map(|segment| segment.committed).sum();
        assert!(committed > 0 && committed < 1_000_000);
        assert_eq!(partial.committed, committed);
        assert_eq!(progress.bytes.load(Relaxed), committed);

        let Recovery::Partial(recovered) = recover(&journal, &dest).unwrap() else {
            panic!("the per-part checkpoint must survive a simulated app restart");
        };
        assert_eq!(recovered.connections(), 4);
        assert_eq!(recovered.committed, partial.committed);
        assert_eq!(
            recovered
                .segments
                .as_ref()
                .unwrap()
                .iter()
                .map(|segment| segment.committed)
                .collect::<Vec<_>>(),
            states.iter().map(|segment| segment.committed).collect::<Vec<_>>()
        );
        let expected = missing_ranges(&recovered);
        assert!(!expected.is_empty());
        let before_retry = server.count();

        slow.store(false, Relaxed);
        let resumed_progress = Progress::default();
        let output = completed(
            transfer_with_connections(
                &source, &dest, Some(recovered), &resumed_progress, Some(journal.clone()), 4,
            ),
            "resuming after recovery should complete",
        );
        let mut actual: Vec<(u64, u64)> = server
            .taken(before_retry)
            .iter()
            .map(|headers| expect_range(headers).expect("resumed workers stay ranged"))
            .collect();
        actual.sort();
        assert_eq!(actual, expected, "only the bytes still missing are requested");
        assert_eq!(resumed_progress.bytes.load(Relaxed), 1_000_000);
        assert_eq!(fs::read(&output).unwrap(), body);
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn split_segments_cover_the_body_without_gaps() {
        for (total, connections) in [(320_000u64, 4usize), (1_000_000, 4), (300_123, 8), (131_072, 2)] {
            let segments = split_segments(total, connections);
            assert_eq!(segments.len(), connections);
            let mut cursor = 0u64;
            for segment in segments {
                assert_eq!(segment.start, cursor);
                assert!(segment.end > segment.start);
                cursor = segment.end;
            }
            assert_eq!(cursor, total);
        }
    }

    #[test]
    fn single_429_honours_retry_after_then_succeeds() {
        let body = body_pattern(2048);
        let shared = body.clone();
        let server = serve(move |headers, index| {
            if index == 0 {
                return vec![(
                    b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec(),
                    0,
                )];
            }
            vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
        });
        let source = Source(server.url("/slow-down.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let started = Instant::now();
        let output = completed(
            transfer(&source, &dest, None, &progress, Some(journal.clone())),
            "a 429 is retried automatically after Retry-After",
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(850),
            "Retry-After: 1 should be honoured ({elapsed:?})"
        );
        assert!(
            elapsed < Duration::from_secs(4),
            "Retry-After: 1 should not wait far longer ({elapsed:?})"
        );
        assert_eq!(server.count(), 2);
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(progress.bytes.load(Relaxed), 2048);
        let record: Checkpoint = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        assert_eq!(record.committed, 2048);
        assert!(record.segments.is_empty());
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn single_truncated_body_retries_missing_range_without_double_counting() {
        let body = body_pattern(4096);
        let shared = body.clone();
        let server = serve(move |headers, index| {
            if index == 0 {
                assert!(!headers.contains("range:"));
                let cut = shared.len() / 2;
                let mut out = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                    shared.len()
                )
                .into_bytes();
                out.extend_from_slice(&shared[..cut]);
                return vec![(out, 0)];
            }
            assert!(headers.contains("range: bytes=2048-\r\n"));
            assert!(headers.contains("if-range: \"v1\"\r\n"));
            vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
        });
        let source = Source(server.url("/cut.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let output = completed(
            transfer(&source, &dest, None, &progress, Some(journal.clone())),
            "a truncated single-connection body resumes via Range after one retry",
        );
        assert_eq!(server.count(), 2, "one automatic retry, then complete");
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(progress.bytes.load(Relaxed), 4096);
        let record: Checkpoint = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        assert_eq!(record.committed, 4096);
        assert!(record.segments.is_empty());
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn segmented_transient_503_retries_only_the_failed_segment() {
        let body = body_pattern(320_000);
        let shared = body.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let flag = failed.clone();
        let server = serve(move |headers, _| {
            if let Some((first, last)) = expect_range(headers) {
                if first == 80_000 && last == 159_999 && !flag.swap(true, Relaxed) {
                    return vec![(
                        b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec(),
                        0,
                    )];
                }
            }
            vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
        });
        let source = Source(server.url("/segments.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let output = completed(
            transfer_with_connections(&source, &dest, None, &progress, Some(journal.clone()), 4),
            "a transient 503 on one segment is retried automatically",
        );
        let requests = server.taken(0);
        assert_eq!(requests.len(), 6, "probe + 4 initial segments + 1 retry");
        assert!(requests[0].contains("range: bytes=0-0"));
        let mut ranges: Vec<(u64, u64)> = requests[1..]
            .iter()
            .map(|headers| expect_range(headers).expect("segment requests stay ranged"))
            .collect();
        ranges.sort();
        assert_eq!(
            ranges,
            vec![
                (0, 79_999),
                (80_000, 159_999),
                (80_000, 159_999),
                (160_000, 239_999),
                (240_000, 319_999)
            ]
        );
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(progress.bytes.load(Relaxed), 320_000);
        let record: Checkpoint = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        assert_eq!(record.committed, 320_000);
        assert_eq!(record.segments.len(), 4);
        assert_eq!(
            record.segments.iter().map(|segment| segment.committed).sum::<u64>(),
            320_000
        );
        assert!(record
            .segments
            .iter()
            .all(|segment| segment.committed == segment.len()));
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn single_transient_budget_exhaustion_keeps_resumable_partial() {
        let body = body_pattern(8);
        let shared = body.clone();
        let healthy = Arc::new(AtomicBool::new(false));
        let flag = healthy.clone();
        let server = serve(move |headers, index| {
            if flag.load(Relaxed) {
                return vec![(ranged_reply(&shared, headers, "\"v1\""), 0)];
            }
            if index == 0 {
                // First attempt reads half the announced body, then retries receive
                // explicit 503s (Retry-After 0) until the automatic budget is spent.
                let cut = shared.len() / 2;
                let mut out = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                    shared.len()
                )
                .into_bytes();
                out.extend_from_slice(&shared[..cut]);
                return vec![(out, 0)];
            }
            vec![(
                b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec(),
                0,
            )]
        });
        let source = Source(server.url("/budget.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let outcome = transfer(&source, &dest, None, &progress, Some(journal.clone()));
        let Outcome::Failed(Some(partial), message) = outcome else {
            panic!("the exhausted retry budget must return Failed with its partial");
        };
        assert_eq!(
            message, "服务器暂时不可用，请重试",
            "the last transient message is retained after the budget is exhausted"
        );
        assert_eq!(server.count(), 1 + MAX_RETRIES as usize);
        let first_requests = server.taken(0);
        assert!(!first_requests[0].contains("range:"));
        assert!(
            first_requests[1..]
                .iter()
                .all(|headers| headers.contains("range: bytes=4-\r\n")
                    && headers.contains("if-range: \"v1\"\r\n")),
            "automatic retries resume at the durable suffix, not at zero"
        );
        assert_eq!(partial.committed, 4, "the first truncated body left 4 durable bytes");
        assert_eq!(progress.bytes.load(Relaxed), partial.committed);
        let record: Checkpoint = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        assert_eq!(record.committed, 4);
        assert_eq!(record.expected, Some(8));
        assert_eq!(record.validator.as_deref(), Some("\"v1\""));
        assert!(record.segments.is_empty());
        let Recovery::Partial(recovered) = recover(&journal, &dest).unwrap() else {
            panic!("a Failed result must keep a recoverable checkpoint");
        };
        assert_eq!(recovered.committed, 4);

        let before_retry = server.count();
        healthy.store(true, Relaxed);
        let retry_progress = Progress::default();
        let output = completed(
            transfer(&source, &dest, Some(recovered), &retry_progress, Some(journal.clone())),
            "a manual retry after exhausting automatic attempts resumes the last suffix",
        );
        assert_eq!(server.count() - before_retry, 1);
        let retry_requests = server.taken(before_retry);
        assert!(retry_requests[0].contains("range: bytes=4-\r\n"));
        assert!(retry_requests[0].contains("if-range: \"v1\"\r\n"));
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(retry_progress.bytes.load(Relaxed), 8);
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn auth_missing_and_gone_statuses_are_not_retried() {
        for (code, status, needs_link) in [
            (401u16, "401 Unauthorized", true),
            (403, "403 Forbidden", true),
            (404, "404 Not Found", false),
            (410, "410 Gone", true),
        ] {
            for connections in [1usize, 4] {
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .into_bytes();
                let server = serve(move |_, _| vec![(reply.clone(), 0)]);
                let source = Source(server.url("/blocked.bin"));
                let area = tempfile::tempdir().unwrap();
                let dest = area.path().canonicalize().unwrap();
                let journal = dest.join("transfer.json");
                let outcome = transfer_with_connections(
                    &source,
                    &dest,
                    None,
                    &Progress::default(),
                    Some(journal.clone()),
                    connections,
                );
                assert_eq!(
                    server.count(),
                    1,
                    "{code} with {connections} connection(s) must not be retried"
                );
                if needs_link {
                    assert!(matches!(outcome, Outcome::NeedsLink(_)), "{code}");
                } else {
                    assert!(
                        matches!(outcome, Outcome::Failed(Some(_), "服务器拒绝下载请求")),
                        "{code}"
                    );
                }
                cleanup(&journal, &dest).unwrap();
            }
        }
    }

    #[test]
    fn probe_transient_503_retries_then_switches_to_segments() {
        let body = body_pattern(320_000);
        let shared = body.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let flag = failed.clone();
        let server = serve(move |headers, _| {
            if headers.contains("range: bytes=0-0") && !flag.swap(true, Relaxed) {
                return vec![(
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec(),
                    0,
                )];
            }
            vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
        });
        let source = Source(server.url("/probe.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let started = Instant::now();
        let output = completed(
            transfer_with_connections(&source, &dest, None, &progress, Some(journal.clone()), 4),
            "a transient 503 on the probe is retried with backoff before segmenting",
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(200),
            "the exponential backoff waited before retrying ({elapsed:?})"
        );
        let requests = server.taken(0);
        assert_eq!(requests.len(), 6, "2 probes + 4 segment requests");
        assert!(requests[0].contains("range: bytes=0-0"));
        assert!(requests[1].contains("range: bytes=0-0"));
        let mut ranges: Vec<(u64, u64)> = requests[2..]
            .iter()
            .map(|headers| expect_range(headers).expect("worker requests stay ranged"))
            .collect();
        ranges.sort();
        assert_eq!(
            ranges,
            vec![
                (0, 79_999),
                (80_000, 159_999),
                (160_000, 239_999),
                (240_000, 319_999)
            ]
        );
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(progress.bytes.load(Relaxed), 320_000);
        assert_eq!(progress.connections.load(Relaxed), 4);
        let record: Checkpoint = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        assert_eq!(record.committed, 320_000);
        assert_eq!(record.segments.len(), 4);
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn pause_interrupts_backoff_and_keeps_journal_resumable() {
        let body = body_pattern(4096);
        let shared = body.clone();
        let first = Arc::new(AtomicBool::new(true));
        let flag = first.clone();
        let server = serve(move |headers, _| {
            if flag.swap(false, Relaxed) {
                return vec![(
                    b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 5\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec(),
                    0,
                )];
            }
            vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
        });
        let source = Source(server.url("/backoff.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let (outcome, elapsed) = thread::scope(|scope| {
            let seen = server.requests.clone();
            let shared_progress = &progress;
            scope.spawn(move || {
                for _ in 0..2000 {
                    if !seen.lock().unwrap().is_empty() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                shared_progress.paused.store(true, Relaxed);
            });
            let started = Instant::now();
            let outcome = transfer_with_connections(
                &source,
                &dest,
                None,
                shared_progress,
                Some(journal.clone()),
                1,
            );
            (outcome, started.elapsed())
        });
        let Outcome::Paused(partial) = outcome else {
            panic!("pausing must interrupt the 5s Retry-After wait");
        };
        assert!(
            elapsed < Duration::from_secs(2),
            "the backoff wait must react to Progress.paused quickly: {elapsed:?}"
        );
        assert_eq!(
            server.count(),
            1,
            "no retry request may be sent after pausing during backoff"
        );
        assert!(journal.exists());
        assert_eq!(partial.committed, 0);
        let Recovery::Partial(recovered) = recover(&journal, &dest).unwrap() else {
            panic!("the journal must remain recoverable after a pause during backoff");
        };
        assert_eq!(recovered.committed, 0);

        let resumed_progress = Progress::default();
        let started = Instant::now();
        let output = completed(
            transfer_with_connections(
                &source,
                &dest,
                Some(recovered),
                &resumed_progress,
                Some(journal.clone()),
                1,
            ),
            "resuming after a paused backoff should not inherit the old delay",
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "resume should not wait for the abandoned Retry-After"
        );
        assert_eq!(server.count(), 2);
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(resumed_progress.bytes.load(Relaxed), 4096);
        cleanup(&journal, &dest).unwrap();
    }

    #[test]
    fn pause_interrupts_segment_backoff_and_resumes_missing_ranges() {
        let body = body_pattern(320_000);
        let shared = body.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let flag = failed.clone();
        let server = serve(move |headers, _| {
            if headers.contains("range: bytes=0-0") {
                return vec![(ranged_reply(&shared, headers, "\"v1\""), 0)];
            }
            if !flag.swap(true, Relaxed) {
                return vec![(
                    b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 5\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec(),
                    0,
                )];
            }
            vec![(ranged_reply(&shared, headers, "\"v1\""), 0)]
        });
        let source = Source(server.url("/segment-backoff.bin"));
        let area = tempfile::tempdir().unwrap();
        let dest = area.path().canonicalize().unwrap();
        let journal = dest.join("transfer.json");
        let progress = Progress::default();
        let (outcome, elapsed) = thread::scope(|scope| {
            let seen = server.requests.clone();
            let shared_progress = &progress;
            scope.spawn(move || {
                for _ in 0..2000 {
                    if seen.lock().unwrap().len() >= 2 {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                shared_progress.paused.store(true, Relaxed);
            });
            let started = Instant::now();
            let outcome = transfer_with_connections(
                &source,
                &dest,
                None,
                shared_progress,
                Some(journal.clone()),
                4,
            );
            (outcome, started.elapsed())
        });
        let Outcome::Paused(partial) = outcome else {
            panic!("pausing must interrupt a segment worker's Retry-After wait");
        };
        assert!(
            elapsed < Duration::from_secs(2),
            "paused segment backoff must end quickly instead of waiting 5s: {elapsed:?}"
        );
        assert!(partial.segments.is_some());
        assert!(server.count() >= 2, "a segment request was answered with 429");
        assert!(journal.exists());
        let Recovery::Partial(recovered) = recover(&journal, &dest).unwrap() else {
            panic!("segmented checkpoint must be recoverable after a paused backoff");
        };
        assert_eq!(recovered.committed, partial.committed);
        let expected = missing_ranges(&recovered);
        assert!(!expected.is_empty(), "the 429ed segment still needs its bytes");

        let before_resume = server.count();
        let resumed_progress = Progress::default();
        let output = completed(
            transfer_with_connections(
                &source,
                &dest,
                Some(recovered),
                &resumed_progress,
                Some(journal.clone()),
                4,
            ),
            "resuming paused segmented backoff should finish the missing ranges",
        );
        let mut actual: Vec<(u64, u64)> = server
            .taken(before_resume)
            .iter()
            .filter_map(|headers| expect_range(headers))
            .collect();
        actual.sort();
        assert_eq!(actual, expected, "only the missing ranges are requested after resume");
        assert_eq!(fs::read(&output).unwrap(), body);
        assert_eq!(resumed_progress.bytes.load(Relaxed), 320_000);
        cleanup(&journal, &dest).unwrap();
    }
}
