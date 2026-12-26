//! 轻量滚动日志：单文件 ≤ 512 KiB，最多 3 个备份，启动时按保留天数清理。
//!
//! 主进程写 `<data_dir>/logs/bosun.log`；看门狗写 `<data_dir>/logs/watchdog.log`
//! （不同进程不共用文件，避免 Windows 上的写锁竞争）。日志内容在写入前先过
//! `sanitize::redact`：不记命令行参数、环境变量、设置值，自由文本里的用户名与
//! 口令字段替换掉。崩溃报告只读 `bosun.log` 的尾巴（有界）。

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use crate::sanitize;
use crate::util::{format_utc, unix_ms};

pub const DEFAULT_MAX_LOG_BYTES: u64 = 512 * 1024;
pub const DEFAULT_BACKUPS: usize = 3;
pub const MAX_LOG_LINE_BYTES: usize = 2048;

#[derive(Debug, Clone)]
pub struct LogConfig {
    pub max_bytes: u64,
    pub backups: usize,
    pub retention_days: u32,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_LOG_BYTES,
            backups: DEFAULT_BACKUPS,
            retention_days: 7,
        }
    }
}

pub struct Logger {
    dir: PathBuf,
    name: String,
    config: LogConfig,
    file: Option<File>,
    size: u64,
}

impl Logger {
    pub fn open(dir: &Path, name: &str, config: LogConfig) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(name);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(Self { dir: dir.to_path_buf(), name: name.to_string(), config, file: Some(file), size })
    }

    pub fn path(&self) -> PathBuf { self.dir.join(&self.name) }

    fn backup(&self, index: usize) -> PathBuf {
        self.dir.join(format!("{}.{}", self.name, index))
    }

    /// 调用方须已写过日志或刚打开文件；失败时吞掉错误（日志写不了不该让应用崩）。
    fn rotate(&mut self) {
        // 先关掉当前句柄：Windows 上打开中的文件虽可 rename，但没必要赌共享模式。
        self.file.take();
        let main = self.path();
        let backups = self.config.backups;
        for index in (1..=backups).rev() {
            let target = self.backup(index);
            let _ = fs::remove_file(&target);
            let source = if index == 1 { main.clone() } else { self.backup(index - 1) };
            if source.exists() {
                let _ = fs::rename(&source, &target);
            }
        }
        match OpenOptions::new().create(true).truncate(true).write(true).open(&main) {
            Ok(file) => {
                self.file = Some(file);
                self.size = 0;
            }
            Err(_) => self.file = None,
        }
    }

    pub fn log(&mut self, level: &str, message: &str) {
        let mut body = sanitize::redact(message);
        if body.len() > MAX_LOG_LINE_BYTES {
            body = crate::util::truncate_bytes(&body, MAX_LOG_LINE_BYTES).to_string();
        }
        let line = format!("{} [{}] {}\n", format_utc(unix_ms()), level, body);
        let bytes = line.as_bytes();
        if self.size + bytes.len() as u64 > self.config.max_bytes && self.size > 0 {
            self.rotate();
        }
        if let Some(file) = self.file.as_mut() {
            if file.write_all(bytes).is_ok() {
                let _ = file.flush();
                self.size = self.size.saturating_add(bytes.len() as u64);
            } else {
                self.file = None;
            }
        }
    }

    /// 删除超过保留期的本日志文件（含轮转备份）。按 mtime 判断，不依赖日期文件名。
    pub fn prune_expired(&self) {
        let now = SystemTime::now();
        let Some(cutoff) = now.checked_sub(Duration::from_secs(u64::from(self.config.retention_days.max(1)) * 86_400)) else { return };
        let Ok(entries) = fs::read_dir(&self.dir) else { return };
        let prefix = format!("{}.", self.name);
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if name != self.name && !name.starts_with(&prefix) {
                continue;
            }
            let is_current = path == self.path();
            let old = entry.metadata().ok().and_then(|m| m.modified().ok()).is_some_and(|t| t < cutoff);
            if old && !is_current {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

static GLOBAL: OnceLock<Mutex<Logger>> = OnceLock::new();

/// 初始化全局日志（幂等）：`log_dir = <data_dir>/logs`，保留天数来自
/// `advanced.logRetentionDays`（1–30）。目录建不起来就静默放弃，不拦应用启动。
pub fn init(log_dir: &Path, retention_days: u32) {
    if GLOBAL.get().is_some() {
        return;
    }
    let config = LogConfig {
        retention_days: retention_days.clamp(1, 30),
        ..LogConfig::default()
    };
    if let Ok(logger) = Logger::open(log_dir, "bosun.log", config.clone()) {
        logger.prune_expired();
        let _ = GLOBAL.set(Mutex::new(logger));
    }
}

pub fn log(level: &str, message: &str) {
    let Some(global) = GLOBAL.get() else { return };
    match global.lock() {
        Ok(mut logger) => logger.log(level, message),
        Err(poisoned) => poisoned.into_inner().log(level, message),
    }
}

pub fn info(message: &str) { log("INFO", message); }
pub fn warn(message: &str) { log("WARN", message); }
pub fn error(message: &str) { log("ERROR", message); }

/// 看门狗进程不初始化全局器，直接用独立 Logger（同一套轮转规则）。
pub fn open_watchdog_log(log_dir: &Path, retention_days: u32) -> Option<Logger> {
    let config = LogConfig {
        retention_days: retention_days.clamp(1, 30),
        ..LogConfig::default()
    };
    match Logger::open(log_dir, "watchdog.log", config) {
        Ok(logger) => {
            logger.prune_expired();
            Some(logger)
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::test_temp_dir;

    #[test]
    fn rolls_by_size_and_keeps_bounded_file_count() {
        let dir = test_temp_dir("log-rotate");
        let config = LogConfig { max_bytes: 1024, backups: 2, retention_days: 7 };
        let mut logger = Logger::open(&dir, "bosun.log", config).unwrap();
        for i in 0..200 {
            logger.log("INFO", &format!("line {i} {}", "x".repeat(60)));
        }
        drop(logger);
        let mut names: Vec<String> = fs::read_dir(&dir).unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        assert_eq!(names, vec!["bosun.log", "bosun.log.1", "bosun.log.2"]);
        for name in &names {
            let size = fs::metadata(dir.join(name)).unwrap().len();
            assert!(size <= 1024, "{name} = {size} bytes");
        }
        let current = fs::read_to_string(dir.join("bosun.log")).unwrap();
        assert!(current.contains("line 199"), "latest line is in current file");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn secrets_are_redacted_before_writing() {
        let dir = test_temp_dir("log-redact");
        let mut logger = Logger::open(&dir, "bosun.log", LogConfig::default()).unwrap();
        logger.log("ERROR", "token=supersecret user C:\\Users\\alice\\x failed");
        logger.log("INFO", "normal line");
        drop(logger);
        let text = fs::read_to_string(dir.join("bosun.log")).unwrap();
        assert!(!text.contains("supersecret"));
        assert!(!text.contains("alice"));
        assert!(text.contains("token=***"));
        assert!(text.contains("normal line"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_single_line_stays_bounded() {
        let dir = test_temp_dir("log-long");
        let mut logger = Logger::open(&dir, "bosun.log", LogConfig::default()).unwrap();
        logger.log("INFO", &"y".repeat(100_000));
        drop(logger);
        let size = fs::metadata(dir.join("bosun.log")).unwrap().len();
        assert!(size < 4096, "{size}");
        let _ = fs::remove_dir_all(&dir);
    }
}
