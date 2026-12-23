//! 崩溃报告的受限 JSON、原子落盘、轮转与日志尾巴读取。
//!
//! 上限分两层：字段级截断 + 整份序列化后必须 ≤ 64 KiB；超过时按
//! logTail → backtrace → message → location/module 的顺序丢弃并置 `truncated: true`。
//! 落盘先写同目录的 `.<name>.tmp`、sync_all，再 rename 到最终名（同卷原子替换），
//! 读报告的一方不会看到半个 JSON。报告数量 ≤ 40 份，超过保留期的启动/写入时清理。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::sanitize;
use crate::util::{compact_utc, format_utc, truncate_bytes, unix_ms};

pub const MAX_REPORT_BYTES: usize = 64 * 1024;
pub const MAX_REPORTS: usize = 40;
pub const MAX_LOG_TAIL_LINES: usize = 12;
pub const MAX_LOG_TAIL_LINE_BYTES: usize = 240;
pub const MAX_MESSAGE_BYTES: usize = 2048;
pub const MAX_BACKTRACE_BYTES: usize = 4096;
pub const MAX_MINIDUMP_BYTES: u64 = 8 * 1024 * 1024;
const TAIL_READ_BYTES: u64 = 256 * 1024;

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 崩溃 JSON 的唯一结构：主进程（panic / 未处理异常）与看门狗共用，便于日志查看器统一。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CrashReport {
    pub schema: u32,
    pub source: String,
    pub kind: String,
    pub created_at: String,
    pub created_unix_ms: u64,
    pub version: String,
    pub pid: u32,
    pub thread_id: Option<u32>,
    pub thread_name: Option<String>,
    pub exit_code: Option<u32>,
    pub exit_code_hex: Option<String>,
    pub exception_code: Option<String>,
    pub exception_address: Option<String>,
    pub module: Option<String>,
    pub message: Option<String>,
    pub location: Option<String>,
    pub backtrace: Option<String>,
    pub hello_received: Option<bool>,
    pub hello_version: Option<String>,
    pub heartbeats: Option<u64>,
    pub expected_reason: Option<String>,
    pub restart_attempts_in_window: Option<usize>,
    pub restart_limit: Option<usize>,
    pub restart_window_secs: Option<u64>,
    pub restart_blocked: Option<bool>,
    pub minidump: Option<String>,
    pub log_tail: Option<Vec<String>>,
    pub truncated: Option<bool>,
}

impl Default for CrashReport {
    fn default() -> Self {
        Self::new("unknown", "unknown", "", 0)
    }
}

impl CrashReport {
    pub fn new(source: &str, kind: &str, version: &str, pid: u32) -> Self {
        let now = unix_ms();
        Self {
            schema: 1,
            source: source.to_string(),
            kind: kind.to_string(),
            created_at: format_utc(now),
            created_unix_ms: now,
            version: version.to_string(),
            pid,
            thread_id: None,
            thread_name: None,
            exit_code: None,
            exit_code_hex: None,
            exception_code: None,
            exception_address: None,
            module: None,
            message: None,
            location: None,
            backtrace: None,
            hello_received: None,
            hello_version: None,
            heartbeats: None,
            expected_reason: None,
            restart_attempts_in_window: None,
            restart_limit: None,
            restart_window_secs: None,
            restart_blocked: None,
            minidump: None,
            log_tail: None,
            truncated: None,
        }
    }

    fn serialized_len(&self) -> usize {
        serde_json::to_vec_pretty(self).map(|bytes| bytes.len()).unwrap_or(usize::MAX)
    }

    /// 字段截断 + 脱敏 + 最终大小闸门。写盘前必须调用；幂等。
    pub fn fit_limits(&mut self) {
        let mut truncated = self.truncated.unwrap_or(false);
        if let Some(text) = self.message.take() {
            let clean = sanitize::redact(&text);
            if clean.len() != text.len() || clean != text { truncated = true; }
            self.message = Some(truncate_bytes(&clean, MAX_MESSAGE_BYTES).to_string());
        }
        if let Some(text) = self.location.take() {
            let clean = sanitize::redact(&text);
            if clean != text { truncated = true; }
            self.location = Some(truncate_bytes(&clean, 512).to_string());
        }
        if let Some(text) = self.module.take() {
            let clean = sanitize::redact(&text);
            if clean != text { truncated = true; }
            self.module = Some(truncate_bytes(&clean, 512).to_string());
        }
        if let Some(text) = self.backtrace.take() {
            let clean = sanitize::redact(&text);
            if clean != text { truncated = true; }
            self.backtrace = Some(truncate_bytes(&clean, MAX_BACKTRACE_BYTES).to_string());
        }
        if let Some(tail) = self.log_tail.take() {
            let start = tail.len().saturating_sub(MAX_LOG_TAIL_LINES);
            if start > 0 { truncated = true; }
            let bounded: Vec<String> = tail[start..].iter().map(|line| {
                let clean = sanitize::redact(line);
                if clean.as_bytes().len() != line.len() { truncated = true; }
                truncate_bytes(&clean, MAX_LOG_TAIL_LINE_BYTES).to_string()
            }).collect();
            self.log_tail = Some(bounded);
        }
        if truncated { self.truncated = Some(true); }
        while self.serialized_len() > MAX_REPORT_BYTES {
            let dropped = if self.log_tail.take().is_some() {
                true
            } else if self.backtrace.take().is_some() {
                true
            } else if self.message.take().is_some() {
                true
            } else if self.location.take().is_some() {
                true
            } else if self.module.take().is_some() {
                true
            } else if self.hello_version.take().is_some() {
                true
            } else { false };
            self.truncated = Some(true);
            if !dropped { break; }
        }
    }
}

/// 读 `path` 的最后 `max_lines` 个非空行（最多读末尾 256 KiB），逐行脱敏+截断。
pub fn read_log_tail(path: &Path, max_lines: usize, max_line_bytes: usize) -> Vec<String> {
    let Ok(mut file) = File::open(path) else { return Vec::new() };
    let Ok(meta) = file.metadata() else { return Vec::new() };
    let start = meta.len().saturating_sub(TAIL_READ_BYTES);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if (&mut file).take(TAIL_READ_BYTES).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    if lines.len() > max_lines {
        lines = lines.split_off(lines.len() - max_lines);
    }
    lines
        .into_iter()
        .map(|line| truncate_bytes(&sanitize::redact(line), max_line_bytes).to_string())
        .collect()
}

/// 写报告：先在同目录写临时文件并 `sync_all`，再 `rename`。返回最终路径。
/// 调用方负责把 `report.log_tail` 填好（可用 `read_log_tail`）；这里只做上限与脱敏。
pub fn write_crash_report(dir: &Path, mut report: CrashReport, retention_days: u32) -> std::io::Result<PathBuf> {
    report.fit_limits();
    let mut bytes = serde_json::to_vec_pretty(&report)?;
    if bytes.len() > MAX_REPORT_BYTES {
        // fit_limits 理论上是硬闸门；这里是最后一道防线，宁可丢字段也不能写出无界文件。
        let mut minimal = CrashReport::new(&report.source, &report.kind, &report.version, report.pid);
        minimal.created_at = report.created_at.clone();
        minimal.created_unix_ms = report.created_unix_ms;
        minimal.truncated = Some(true);
        bytes = serde_json::to_vec_pretty(&minimal)?;
    }
    fs::create_dir_all(dir)?;
    let stamp = compact_utc(report.created_unix_ms);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut attempt = 0u32;
    let final_path = loop {
        let candidate = if attempt == 0 {
            dir.join(format!("crash-{}-{}-{}.json", stamp, report.pid, sequence))
        } else {
            dir.join(format!("crash-{}-{}-{}-{}.json", stamp, report.pid, sequence, attempt))
        };
        if !candidate.exists() { break candidate; }
        attempt = attempt.saturating_add(1);
        if attempt > 100 { return Err(std::io::Error::other("crash report filename exhausted")); }
    };
    let file_name = final_path.file_name().and_then(|n| n.to_str()).unwrap_or("crash.json");
    let temp_path = dir.join(format!(".{file_name}.tmp"));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create(&temp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, &final_path)
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    let _ = prune_crash_reports(dir, MAX_REPORTS, retention_days);
    Ok(final_path)
}

/// 只清理 `crash-*.json` / `crash-*.dmp`：数量最多 `max_count`，mtime 早于保留期的删除。
/// 返回删除数量。目录不存在当 0 处理。
pub fn prune_crash_reports(dir: &Path, max_count: usize, retention_days: u32) -> std::io::Result<usize> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let now = SystemTime::now();
    let cutoff = now.checked_sub(Duration::from_secs(u64::from(retention_days.max(1)) * 86_400));
    let stale_temp_cutoff = now.checked_sub(Duration::from_secs(3_600));
    let mut reports: Vec<(PathBuf, SystemTime)> = Vec::new();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(UNIX_EPOCH_TIME);
        if name.starts_with(".crash-") && name.ends_with(".tmp") {
            if stale_temp_cutoff.is_some_and(|cutoff| modified < cutoff) {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if name.starts_with("crash-") && (name.ends_with(".json") || name.ends_with(".dmp")) {
            reports.push((path, modified));
        }
    }
    reports.sort_by(|a, b| b.1.cmp(&a.1));
    for (index, (path, modified)) in reports.into_iter().enumerate() {
        let too_old = cutoff.is_some_and(|cutoff| modified < cutoff);
        if index >= max_count || too_old {
            if fs::remove_file(&path).is_ok() { removed += 1; }
        }
    }
    Ok(removed)
}

const UNIX_EPOCH_TIME: SystemTime = SystemTime::UNIX_EPOCH;

#[cfg(test)]
pub(crate) fn test_temp_dir(tag: &str) -> PathBuf {
    let root = std::env::var_os("BOSUN_WATCHDOG_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let preferred = PathBuf::from(r"D:\Temp\Bosun-Test\watchdog-unit");
            if preferred.parent().is_some_and(|parent| parent.exists()) {
                preferred
            } else {
                std::env::temp_dir().join("Bosun-Watchdog-Unit")
            }
        });
    let dir = root.join(format!("{tag}-{}-{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&dir).expect("create unit-test temp dir");
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_is_atomic_and_valid_json() {
        let dir = test_temp_dir("report-basic").join("crashes");
        let mut report = CrashReport::new("watchdog", "unexpected-exit", "1.2.3", 4242);
        report.exit_code = Some(7);
        report.exit_code_hex = Some("0x00000007".into());
        report.message = Some("boom".into());
        let path = write_crash_report(&dir, report, 7).unwrap();
        assert!(path.exists());
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("json"));
        let text = fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["schema"], 1);
        assert_eq!(parsed["source"], "watchdog");
        assert_eq!(parsed["exitCode"], 7);
        assert_eq!(parsed["message"], "boom");
        let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp file must be renamed away");
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn oversized_fields_are_truncated_to_the_hard_cap() {
        let dir = test_temp_dir("report-cap").join("crashes");
        let mut report = CrashReport::new("app-panic", "panic", "1.2.3", 99);
        report.message = Some(format!("token=secret {} ", "m".repeat(30_000)));
        report.backtrace = Some("b".repeat(80_000));
        report.log_tail = Some((0..500).map(|i| format!("line-{i} {}", "z".repeat(1000))).collect());
        let path = write_crash_report(&dir, report, 7).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.len() <= MAX_REPORT_BYTES, "got {} bytes", bytes.len());
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["truncated"], true);
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("secret"), "secrets must be redacted");
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn crash_reports_are_pruned_to_the_count_limit() {
        let dir = test_temp_dir("report-prune").join("crashes");
        fs::create_dir_all(&dir).unwrap();
        for index in 0..12 {
            fs::write(dir.join(format!("crash-20260101-0000{index:02}-1-{index}.json")), b"{}").unwrap();
        }
        // 不相关的文件不能被误删。
        fs::write(dir.join("keep.txt"), b"keep").unwrap();
        let removed = prune_crash_reports(&dir, 5, 7).unwrap();
        assert_eq!(removed, 7);
        let mut reports: Vec<_> = fs::read_dir(&dir).unwrap().flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with("crash-"))
            .collect();
        reports.sort();
        assert_eq!(reports.len(), 5);
        assert!(dir.join("keep.txt").exists());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn log_tail_keeps_only_the_bounded_tail() {
        let dir = test_temp_dir("report-tail");
        let path = dir.join("bosun.log");
        let mut content = String::new();
        for index in 0..100 {
            content.push_str(&format!("line-{index} token=abc{index} C:\\Users\\alice\\x\n"));
        }
        fs::write(&path, content).unwrap();
        let tail = read_log_tail(&path, 12, 240);
        assert_eq!(tail.len(), 12);
        assert!(tail.last().unwrap().contains("line-99"));
        assert!(!tail.iter().any(|line| line.contains("abc99") || line.contains("alice")));
        assert!(tail.iter().all(|line| line.len() <= 240));
        let _ = fs::remove_dir_all(&dir);
    }
}
