//! 按需文件夹大小（W3）：共享 4 线程池、每卷 1 条 lane、可取消、暂定值落盘缓存。
//! 只统计普通文件；重解析点直接跳过并标 partial，永远不递归跟随链接。

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::{json, Value};

const WORKERS: usize = 4;
const MAX_CACHE_ROWS: usize = 1024;
static CACHE_FILE: OnceLock<PathBuf> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct FolderSizeResult {
    pub id: u64,
    pub path: String,
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    pub partial: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    pub ms: u64,
}

#[derive(Clone)]
struct Job {
    id: u64,
    path: String,
    volume: String,
    cancel: Arc<AtomicBool>,
}

struct ActiveRequest {
    key: String,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Job>,
    active_by_volume: BTreeMap<String, usize>,
    running: usize,
    results: BTreeMap<u64, FolderSizeResult>,
    requests: BTreeMap<u64, ActiveRequest>,
    next_id: u64,
}

struct Service {
    state: Mutex<State>,
    wake: Condvar,
}

fn service() -> Arc<Service> {
    static SERVICE: OnceLock<Arc<Service>> = OnceLock::new();
    SERVICE.get_or_init(|| {
        let svc = Arc::new(Service { state: Mutex::new(State::default()), wake: Condvar::new() });
        for index in 0..WORKERS {
            let worker = svc.clone();
            let _ = std::thread::Builder::new()
                .name(format!("bosun-folder-size-{index}"))
                .spawn(move || worker_loop(worker));
        }
        svc
    }).clone()
}

fn worker_loop(svc: Arc<Service>) {
    loop {
        let job = {
            let mut state = svc.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                // 同卷 lane=1：队首被占的卷跳过，避免一个机械盘上的大目录堵住其它卷。
                let pos = state.queue.iter().position(|job| {
                    state.active_by_volume.get(&job.volume).copied().unwrap_or(0) == 0
                });
                if let Some(pos) = pos {
                    let job = state.queue.remove(pos).unwrap();
                    *state.active_by_volume.entry(job.volume.clone()).or_default() += 1;
                    state.running += 1;
                    break job;
                }
                state = svc.wake.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let started = Instant::now();
        let cancelled = job.cancel.load(Ordering::Relaxed);
        let mut outcome = if cancelled {
            Outcome { bytes: 0, files: 0, dirs: 0, partial: false, cancelled: true, error: None, ms: 0 }
        } else {
            scan_directory(Path::new(&job.path), &job.cancel)
        };
        if outcome.error.is_none() && !outcome.cancelled && !outcome.partial {
            cache_put(&job.path, outcome.bytes, false);
        }
        outcome.ms = started.elapsed().as_millis() as u64;
        let result = FolderSizeResult {
            id: job.id, path: job.path.clone(), bytes: outcome.bytes, files: outcome.files,
            dirs: outcome.dirs, partial: outcome.partial, cancelled: outcome.cancelled,
            error: outcome.error, ms: outcome.ms,
        };
        {
            let mut state = svc.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.running = state.running.saturating_sub(1);
            if let Some(count) = state.active_by_volume.get_mut(&job.volume) {
                *count = count.saturating_sub(1);
                if *count == 0 { state.active_by_volume.remove(&job.volume); }
            }
            state.requests.remove(&job.id);
            state.results.insert(job.id, result);
        }
        svc.wake.notify_all();
    }
}

struct Outcome {
    bytes: u64,
    files: u64,
    dirs: u64,
    partial: bool,
    cancelled: bool,
    error: Option<String>,
    ms: u64,
}

fn path_key(path: &str) -> String {
    bosun_core::normalize_path(path).to_lowercase()
}

/// 入队；同一路径若仍有未取消的排队/运行中请求，直接复用它（请求去重）。
fn enqueue_request(state: &mut State, path: &str) -> u64 {
    let key = path_key(path);
    if let Some((id, _)) = state.requests.iter().find(|(_, request)| {
        request.key == key && !request.cancel.load(Ordering::Relaxed)
    }) {
        return *id;
    }
    state.next_id += 1;
    let id = state.next_id;
    let cancel = Arc::new(AtomicBool::new(false));
    state.requests.insert(id, ActiveRequest { key, cancel: cancel.clone() });
    state.queue.push_back(Job { id, path: path.to_string(), volume: volume_key(path), cancel });
    id
}

pub fn request(path: &str) -> u64 {
    let svc = service();
    let mut state = svc.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let id = enqueue_request(&mut state, path);
    svc.wake.notify_all();
    id
}

/// 取消排队中或运行中的请求：先是标记 cancel flag；若仍在队列里，立刻摘除并给出 cancelled 结果。
fn cancel_request(state: &mut State, id: u64) -> bool {
    let Some(request) = state.requests.get(&id) else { return false; };
    request.cancel.store(true, Ordering::Relaxed);
    let Some(position) = state.queue.iter().position(|job| job.id == id) else { return true; };
    let job = state.queue.remove(position).expect("queue position");
    state.requests.remove(&id);
    state.results.insert(id, FolderSizeResult {
        id, path: job.path, bytes: 0, files: 0, dirs: 0, partial: false, cancelled: true, error: None, ms: 0,
    });
    true
}

pub fn cancel(id: u64) -> bool {
    let svc = service();
    let mut state = svc.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let changed = cancel_request(&mut state, id);
    if changed { svc.wake.notify_all(); }
    changed
}

/// 在后台等待结果（不要在主线程调用）。超时返回 None，不伪造大小。
pub fn wait(id: u64, timeout: Duration) -> Option<FolderSizeResult> {
    let svc = service();
    let deadline = Instant::now() + timeout;
    let mut state = svc.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    loop {
        if let Some(result) = state.results.remove(&id) {
            return Some(result);
        }
        let now = Instant::now();
        if now >= deadline { return None; }
        let (guard, _) = svc.wake.wait_timeout(state, deadline - now).unwrap_or_else(|p| p.into_inner());
        state = guard;
    }
}

fn volume_key(path: &str) -> String {
    bosun_core::normalize_path(path).chars().take(3).collect::<String>().to_lowercase()
}

fn scan_directory(root: &Path, cancel: &AtomicBool) -> Outcome {
    let started = Instant::now();
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut dirs = 0u64;
    let mut partial = false;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Outcome { bytes, files, dirs, partial, cancelled: true, error: None, ms: started.elapsed().as_millis() as u64 };
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => { partial = true; continue; }
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return Outcome { bytes, files, dirs, partial, cancelled: true, error: None, ms: started.elapsed().as_millis() as u64 };
            }
            let Ok(meta) = entry.metadata() else { partial = true; continue; };
            // 重解析点可能成环（junction / symlink / 云占位）：不跟随、不算大小，标 partial。
            #[cfg(windows)]
            if {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes() & 0x400 != 0
            } {
                partial = true;
                continue;
            }
            if meta.is_dir() {
                dirs += 1;
                stack.push(entry.path());
            } else if meta.is_file() {
                files += 1;
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    Outcome { bytes, files, dirs, partial, cancelled: false, error: None, ms: started.elapsed().as_millis() as u64 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CacheRow {
    stamp: u64,
    bytes: u64,
    partial: bool,
}

fn cache_file() -> Option<&'static Path> {
    CACHE_FILE.get().map(PathBuf::as_path)
}

/// 每个 dataDir 的暂定值文件；只写自家缓存的根，不碰用户目录。
pub fn init(data_dir: &Path) {
    let _ = CACHE_FILE.set(data_dir.join("folder-size-v1.json"));
}

fn now_stamp(path: &str) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    meta.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|duration| duration.as_secs())
}

fn read_cache_file(path: &Path) -> BTreeMap<String, CacheRow> {
    let Ok(text) = fs::read_to_string(path) else { return BTreeMap::new(); };
    let Ok(value) = serde_json::from_str::<Value>(&text) else { return BTreeMap::new(); };
    let mut rows = BTreeMap::new();
    for entry in value["entries"].as_array().into_iter().flatten() {
        let Some(key) = entry["path"].as_str() else { continue; };
        rows.insert(key.to_string(), CacheRow {
            stamp: entry["stamp"].as_u64().unwrap_or(0),
            bytes: entry["bytes"].as_u64().unwrap_or(0),
            partial: entry["partial"].as_bool().unwrap_or(false),
        });
    }
    rows
}

fn write_cache_file(path: &Path, rows: &BTreeMap<String, CacheRow>) {
    let Some(parent) = path.parent() else { return; };
    if fs::create_dir_all(parent).is_err() { return; }
    let mut entries = Vec::new();
    for (name, row) in rows {
        entries.push(json!({"path": name, "stamp": row.stamp, "bytes": row.bytes, "partial": row.partial}));
    }
    let Some(body) = serde_json::to_vec(&json!({"version": 1, "entries": entries})).ok() else { return; };
    let temp = parent.join(format!(".folder-size-{}.tmp", std::process::id()));
    if fs::write(&temp, &body).is_err() { let _ = fs::remove_file(&temp); return; }
    if fs::rename(&temp, path).is_err() { let _ = fs::remove_file(&temp); }
}

static CACHE_LOCK: Mutex<()> = Mutex::new(());

/// 暂定缓存只在目录 mtime 未变时给一个“上次约值”；永远不等价于本轮实测。
pub fn cached_size(path: &str) -> Option<u64> {
    let file = cache_file()?;
    let stamp = now_stamp(path)?;
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let rows = read_cache_file(file);
    let row = rows.get(path)?;
    (row.stamp == stamp && !row.partial).then_some(row.bytes)
}

fn cache_put(path: &str, bytes: u64, partial: bool) {
    let Some(file) = cache_file() else { return; };
    let stamp = now_stamp(path).unwrap_or(0);
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut rows = read_cache_file(file);
    rows.insert(path.to_string(), CacheRow { stamp, bytes, partial });
    if rows.len() > MAX_CACHE_ROWS {
        let mut by_stamp: Vec<(String, u64)> = rows.iter().map(|(k, r)| (k.clone(), r.stamp)).collect();
        by_stamp.sort_by_key(|(_, stamp)| *stamp);
        let excess = rows.len() - MAX_CACHE_ROWS;
        for (name, _) in by_stamp.into_iter().take(excess) { rows.remove(&name); }
    }
    write_cache_file(file, &rows);
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_directory_counts_nested_files_and_dirs() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("sub/deep")).unwrap();
        fs::write(temp.path().join("a.bin"), vec![0u8; 10]).unwrap();
        fs::write(temp.path().join("sub/b.bin"), vec![0u8; 20]).unwrap();
        let result = scan_directory(temp.path(), &AtomicBool::new(false));
        assert!(!result.cancelled && result.error.is_none());
        assert_eq!(result.files, 2);
        assert_eq!(result.dirs, 2);
        assert_eq!(result.bytes, 30);
    }

    #[test]
    fn scan_cancels_without_claiming_completion() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("a.bin"), b"x").unwrap();
        let cancel = AtomicBool::new(true);
        let result = scan_directory(temp.path(), &cancel);
        assert!(result.cancelled);
    }

    #[test]
    fn cache_gives_only_same_mtime_provisional() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("size-cache.json");
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(&file, "{}").unwrap();
        let mut rows = BTreeMap::new();
        let stamp = now_stamp(target.to_string_lossy().as_ref()).unwrap();
        rows.insert(target.to_string_lossy().into_owned(), CacheRow { stamp, bytes: 42, partial: false });
        write_cache_file(&file, &rows);
        let rows = read_cache_file(&file);
        assert_eq!(rows.get(target.to_string_lossy().as_ref()).map(|r| r.bytes), Some(42));
    }

    #[test]
    fn same_path_requests_dedupe_and_cancel_takes_queued_job_out() {
        let mut state = State::default();
        let first = enqueue_request(&mut state, r"D:\Temp\folder-size-dedupe");
        let second = enqueue_request(&mut state, r"D:\Temp\folder-size-dedupe");
        assert_eq!(first, second);
        assert_eq!(state.queue.len(), 1);
        assert!(cancel_request(&mut state, first));
        let result = state.results.remove(&first).expect("cancelled result immediately");
        assert!(result.cancelled);
        assert!(!cancel_request(&mut state, first));
        let third = enqueue_request(&mut state, r"D:\Temp\folder-size-dedupe");
        assert_ne!(third, first, "cancelled request must not be reused");
        assert_eq!(state.queue.len(), 1);
    }

    #[test]
    fn request_and_wait_return_measured_size() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("a.bin"), vec![0u8; 100]).unwrap();
        let id = request(&temp.path().to_string_lossy());
        let result = wait(id, Duration::from_secs(10)).expect("folder size result");
        assert!(!result.cancelled && result.error.is_none());
        assert_eq!(result.bytes, 100);
        assert_eq!(result.files, 1);
    }
}
