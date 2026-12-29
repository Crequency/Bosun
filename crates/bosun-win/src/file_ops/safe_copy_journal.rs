//! W4 5.3.3：安全复制的独立 CRC 追加日志。
//! 只用于本模块新 fast path；与旧 recovery.rs 的 journal 分开。读遇第一行坏/半写即停，
//! 恢复只产出文字清单，永远不自动重放删除或覆盖。CRC 只用于发现本地损坏，不是防篡改。

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use bosun_core::undo::UndoCopyItem;
use serde_json::{json, Value};

const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LOG_AGE_SECS: u64 = 7 * 24 * 60 * 60;
const MAX_TEMP_AGE_SECS: u64 = 24 * 60 * 60;
const LOG_NAME: &str = "safe-copy-v1.log";
const OLD_NAME: &str = "safe-copy-v1.log.old";
const ACK_NAME: &str = "safe-copy-v1.log.ack";

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static SESSION: OnceLock<String> = OnceLock::new();
static APPEND_LOCK: Mutex<()> = Mutex::new(());
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

fn session() -> &'static str {
    SESSION.get_or_init(|| {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        format!("{}-{nanos}", std::process::id())
    }).as_str()
}

fn job_id(op_id: u64) -> String { format!("{}:{op_id}", session()) }

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn encode_line(value: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let mut line = Vec::with_capacity(body.len() + 10);
    line.extend_from_slice(format!("{:08x}", crc32(&body)).as_bytes());
    line.push(b'\t');
    line.extend_from_slice(&body);
    line.push(b'\n');
    line
}

/// 逐行校验；遇到缺少换行的尾段、错误 CRC、非法 JSON 就立即停（丢弃其后所有行）。
fn valid_records(text: &[u8]) -> Vec<Value> {
    let mut records = Vec::new();
    let mut cursor = 0usize;
    while cursor < text.len() {
        let Some(rel) = text[cursor..].iter().position(|&byte| byte == b'\n') else { break; };
        let line = &text[cursor..cursor + rel];
        cursor += rel + 1;
        if line.len() < 10 || line[8] != b'\t' { break; }
        let Ok(crc_text) = std::str::from_utf8(&line[..8]) else { break; };
        let Ok(crc) = u32::from_str_radix(crc_text, 16) else { break; };
        if crc32(&line[9..]) != crc { break; }
        let Ok(value) = serde_json::from_slice::<Value>(&line[9..]) else { break; };
        records.push(value);
    }
    records
}

fn append_value_to(path: &Path, value: &Value, durable: bool) -> bool {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() >= MAX_LOG_BYTES {
            let old = path.with_file_name(OLD_NAME);
            let _ = fs::remove_file(&old);
            if fs::rename(path, &old).is_err() { return false; }
        }
    }
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else { return false; };
    if file.write_all(&encode_line(value)).is_err() { return false; }
    if durable { let _ = file.sync_data(); }
    true
}

fn append(value: &Value, durable: bool) -> bool {
    let Some(path) = LOG_PATH.get() else { return false; };
    let _guard = APPEND_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(dir) = path.parent() { let _ = fs::create_dir_all(dir); }
    append_value_to(path, value, durable)
}

/// 启动时：设日志目录、清理超龄日志与该目录下超龄的 .part 临时文件，并返回只读恢复清单。
pub fn init(data_dir: &Path) -> Vec<String> {
    let path = data_dir.join(LOG_NAME);
    let _ = LOG_PATH.set(path);
    cleanup_expired_logs();
    cleanup_stale_parts(data_dir);
    recovery_lines()
}

fn cleanup_expired_logs() {
    let Some(path) = LOG_PATH.get() else { return; };
    let now = now_secs();
    for file in [path.clone(), path.with_file_name(OLD_NAME), path.with_file_name(ACK_NAME)] {
        if let Ok(meta) = fs::metadata(&file) {
            let modified = meta.modified().ok().and_then(|value| value.duration_since(UNIX_EPOCH).ok())
                .map(|value| value.as_secs()).unwrap_or(now);
            if now.saturating_sub(modified) > MAX_LOG_AGE_SECS { let _ = fs::remove_file(file); }
        }
    }
}

fn cleanup_stale_parts(dir: &Path) {
    let now = now_secs();
    let Ok(entries) = fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(".bosun-atomic-") && name.ends_with(".part") {
            if let Ok(meta) = entry.metadata() {
                let modified = meta.modified().ok().and_then(|value| value.duration_since(UNIX_EPOCH).ok())
                    .map(|value| value.as_secs()).unwrap_or(now);
                if now.saturating_sub(modified) > MAX_TEMP_AGE_SECS { let _ = fs::remove_file(entry.path()); }
            }
        }
    }
}

fn fingerprint(stamp: &UndoCopyItem) -> Value {
    json!({
        "volume": stamp.volume as u64,
        "file_id": stamp.file_id,
        "bytes": stamp.bytes,
        "created": stamp.created,
        "changed": stamp.changed,
        "modified": stamp.modified,
    })
}

pub(super) fn record_begin(op_id: u64, mode: &str, source: &Path, dest: &Path,
    source_stamp: Option<&UndoCopyItem>, dest_stamp: Option<&UndoCopyItem>) -> bool {
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let value = json!({
        "v": 1, "seq": seq, "job": job_id(op_id), "op": op_id, "event": "begin", "mode": mode,
        "source": source.to_string_lossy(), "dest": dest.to_string_lossy(),
        "source_fp": source_stamp.map(fingerprint), "dest_fp": dest_stamp.map(fingerprint),
    });
    if let Some(dir) = dest.parent() { cleanup_stale_parts(dir); }
    append(&value, false)
}

pub(super) fn record_installed(op_id: u64, dest: &Path, bytes: u64) -> bool {
    append(&json!({"v":1, "job":job_id(op_id), "op":op_id, "event":"installed",
        "dest":dest.to_string_lossy(), "bytes":bytes}), true)
}

pub(super) fn record_done(op_id: u64, outcome: &str) -> bool {
    append(&json!({"v":1, "job":job_id(op_id), "op":op_id, "event":"done", "outcome":outcome,
        "at":now_secs()}), true)
}

pub(super) fn record_partial(op_id: u64, detail: &str) -> bool {
    append(&json!({"v":1, "job":job_id(op_id), "op":op_id, "event":"partial", "detail":detail,
        "at":now_secs()}), true)
}

pub(super) fn record_abort(op_id: u64, reason: &str) -> bool {
    append(&json!({"v":1, "job":job_id(op_id), "op":op_id, "event":"abort", "reason":reason,
        "at":now_secs()}), true)
}

/// 非 fast-path（Shell IFileOperation 等）的作业级日志守卫：begin 只说明开始，
/// finish/放弃时写 done 或 abort；没有 installed（Shell 路径不声称已校验）。
pub(super) struct ShellGuard {
    op_id: u64,
    active: bool,
}

impl ShellGuard {
    pub(super) fn finish(mut self, outcome: &str) {
        if outcome == "done" { record_done(self.op_id, "shell"); }
        else { record_abort(self.op_id, outcome); }
        self.active = false;
    }
}

impl Drop for ShellGuard {
    fn drop(&mut self) {
        if self.active {
            record_abort(self.op_id, "interrupted");
        }
    }
}

pub(super) fn begin_shell(op_id: u64, kind: &str, source_summary: &str, dest: &str, items: u32) -> ShellGuard {
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let value = json!({
        "v": 1, "seq": seq, "job": job_id(op_id), "op": op_id, "event": "begin",
        "mode": format!("shell:{kind}"), "source": source_summary, "dest": dest,
        "items": items, "source_fp": null, "dest_fp": null,
    });
    append(&value, false);
    ShellGuard { op_id, active: true }
}

struct Pending {
    mode: String,
    source: String,
    dest: String,
    bytes: u64,
    installed: bool,
    outcome: String,
}

fn recovery_lines_at(current: &Path) -> Vec<String> {
    let old = current.with_file_name(OLD_NAME);
    let mut records = Vec::new();
    if let Ok(bytes) = fs::read(&old) { records.extend(valid_records(&bytes)); }
    if let Ok(bytes) = fs::read(current) { records.extend(valid_records(&bytes)); }
    let mut pending: BTreeMap<String, Pending> = BTreeMap::new();
    for value in records {
        let Some(job) = value["job"].as_str() else { continue; };
        let event = value["event"].as_str().unwrap_or("");
        match event {
            "begin" => {
                pending.insert(job.to_string(), Pending {
                    mode: value["mode"].as_str().unwrap_or("unknown").to_string(),
                    source: value["source"].as_str().unwrap_or("").to_string(),
                    dest: value["dest"].as_str().unwrap_or("").to_string(),
                    bytes: 0,
                    installed: false,
                    outcome: "begin".to_string(),
                });
            }
            "installed" => {
                if let Some(item) = pending.get_mut(job) {
                    item.installed = true;
                    item.bytes = value["bytes"].as_u64().unwrap_or(item.bytes);
                    item.outcome = "installed".to_string();
                }
            }
            "partial" => {
                if let Some(item) = pending.get_mut(job) {
                    item.installed = true;
                    item.outcome = "partial".to_string();
                }
            }
            "done" | "abort" => { pending.remove(job); }
            _ => {}
        }
    }
    pending.iter().filter(|(_, item)| item.outcome != "done" && item.outcome != "abort").map(|(job, item)| {
        if item.mode.starts_with("shell:") {
            return format!("[文件操作恢复] {} · Shell 模式 {} · 源 {} · 目的 {} · Shell 操作未写完成记录即中断；此日志不证明目的已校验，也不会自动重放。请以原 interrupted-transfers 清单或界面结果为准并人工确认。",
                job, item.mode, item.source, item.dest);
        }
        let state = match item.outcome.as_str() {
            "installed" => "目的已校验但未记录完成；请核对该目的文件是否完整".to_string(),
            "partial" => "已校验目的文件，但上次删源失败；源可能仍保留，请手动核对".to_string(),
            _ => "只记录到开始；未能证明目的已校验，请先检查临时文件与源".to_string(),
        };
        format!("[安全复制恢复] {} · 模式 {} · 源 {} · 目的 {} · {} 字节 · {}。不会自动重放；请人工确认后再决定是否手工删除源。",
            job, item.mode, item.source, item.dest, item.bytes, state)
    }).collect()
 }

/// 只读：把 begin/installed/partial 尚未 done/abort 的作业转成人工核对清单。
pub fn recovery_lines() -> Vec<String> {
    match LOG_PATH.get() { Some(current) => recovery_lines_at(current), None => Vec::new() }
}

fn dismiss_recovery_at(current: &Path) -> bool {
    let old = current.with_file_name(OLD_NAME);
    let ack = current.with_file_name(ACK_NAME);
    let _ = fs::remove_file(&ack);
    let _ = fs::remove_file(&old);
    if current.exists() && fs::rename(current, &ack).is_err() { return false; }
    true
}

/// 仅作“我读过清单并确认要忽略”的本地确认：把当前日志改名为 .ack（不修改源/目的）。
pub fn dismiss_recovery() -> bool {
    let Some(current) = LOG_PATH.get() else { return false; };
    let _guard = APPEND_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    dismiss_recovery_at(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(job: &str, event: &str) -> Value {
        json!({"v":1, "job":job, "event":event, "mode":"move-cross-volume",
            "source":"C:/tmp/source.bin", "dest":"D:/tmp/dest.bin", "bytes":7})
    }

    #[test]
    fn recovery_lines_and_ack_clears_pending_list() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join(LOG_NAME);
        let mut stream = Vec::new();
        for value in [request("j:ack", "begin"), request("j:ack", "installed")] {
            stream.extend_from_slice(&encode_line(&value));
        }
        fs::write(&current, stream).unwrap();
        let lines = recovery_lines_at(&current);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("不会自动重放"));
        assert!(dismiss_recovery_at(&current));
        assert!(!current.exists());
        assert!(dir.path().join(ACK_NAME).exists());
        assert!(recovery_lines_at(&current).is_empty(), "ack must not be read as pending recovery");
    }

    #[test]
    fn valid_records_stops_at_first_torn_or_corrupt_line() {
        let a = encode_line(&request("j:1", "begin"));
        let b = encode_line(&request("j:1", "installed"));
        let mut bytes = a.clone(); bytes.extend_from_slice(&b);
        assert_eq!(valid_records(&bytes).len(), 2);
        let mut torn = bytes.clone(); torn.truncate(torn.len() - 3);
        assert!(torn.last() != Some(&b'\n'));
        assert_eq!(valid_records(&torn).len(), 1);
        let mut bad = bytes.clone();
        let pos = a.len() + 10; bad[pos] = if bad[pos] == b'0' { b'1' } else { b'0' };
        assert_eq!(valid_records(&bad).len(), 1, "first bad line stops reading");
        let mut after_bad = bad.clone();
        after_bad.extend_from_slice(&encode_line(&request("j:2", "begin")));
        assert_eq!(valid_records(&after_bad).len(), 1, "records after bad line are conservatively discarded");
    }

    #[test]
    fn recovery_keeps_only_unfinished_jobs_and_never_executes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(LOG_NAME);
        let mut stream = Vec::new();
        for v in [
            request("j:1", "begin"), request("j:1", "installed"), request("j:2", "begin"),
            request("j:2", "done"), request("j:3", "begin"), request("j:3", "installed"),
            request("j:3", "partial"),
        ] { stream.extend_from_slice(&encode_line(&v)); }
        fs::write(&file, &stream).unwrap();
        let records = valid_records(&fs::read(&file).unwrap());
        let mut pending: BTreeMap<String, String> = BTreeMap::new();
        for value in records {
            let job = value["job"].as_str().unwrap().to_string();
            match value["event"].as_str().unwrap() {
                "begin" => { pending.insert(job, "begin".to_string()); }
                "installed" => { pending.insert(job, "installed".to_string()); }
                "partial" => { pending.insert(job, "partial".to_string()); }
                "done" | "abort" => { pending.remove(&job); }
                _ => {}
            }
        }
        assert_eq!(pending.get("j:1").map(String::as_str), Some("installed"));
        assert_eq!(pending.get("j:2"), None);
        assert_eq!(pending.get("j:3").map(String::as_str), Some("partial"));
    }

    #[test]
    fn append_is_append_only_and_crc_frames_records() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(LOG_NAME);
        assert!(append_value_to(&file, &request("j:9", "begin"), false));
        let first = fs::read(&file).unwrap();
        assert!(append_value_to(&file, &request("j:9", "installed"), true));
        let both = fs::read(&file).unwrap();
        assert!(both.starts_with(&first));
        assert_eq!(valid_records(&both).len(), 2);
    }
}
