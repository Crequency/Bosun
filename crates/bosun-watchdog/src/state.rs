//! 看门狗的可单测状态机：退出判定 + 重启滑动窗口。
//!
//! 这里不碰 Win32，也不写文件（除显式调用 load/save）。看门狗主循环只负责把
//! 观察到的协议消息与退出码喂进来，结果因此能被普通的 cargo test 穷举。

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::protocol::Message;

/// 看门狗收到全部消息并等到退出码之后的判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 没收到退出预告，退出码为 0：用户正常关闭（含外部安装器让 Restart Manager 优雅关闭）。
    Normal,
    /// 收到了 expected_exit / clean_exit（或退出码本来就是 0 且带 exit 信号）。
    Expected,
    /// 既没有退出预告，退出码又非 0：需要写崩溃报告并提示。
    Crash,
}

/// 看门狗收到的协议观察值。`record` 只接受白名单消息，未知内容由协议层先丢弃。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchState {
    pub hello_pid: Option<u32>,
    pub hello_version: Option<String>,
    pub heartbeats: u64,
    pub clean_exit: Option<String>,
    pub expected_exit: Option<String>,
}

impl WatchState {
    pub fn record(&mut self, message: Message) {
        match message {
            Message::Hello { pid, version } => {
                self.hello_pid = Some(pid);
                self.hello_version = Some(version);
            }
            Message::Heartbeat { .. } => self.heartbeats = self.heartbeats.saturating_add(1),
            Message::ExpectedExit { reason } => {
                if self.expected_exit.is_none() {
                    self.expected_exit = Some(reason);
                }
            }
            Message::CleanExit { reason } => self.clean_exit = Some(reason),
        }
    }

    pub fn verdict(&self, exit_code: u32) -> Verdict {
        if self.clean_exit.is_some() || self.expected_exit.is_some() {
            return Verdict::Expected;
        }
        if exit_code == 0 {
            Verdict::Normal
        } else {
            Verdict::Crash
        }
    }

    /// 给报告/日志看的退出原因：clean_exit 优先于 earlier expected_exit。
    pub fn expected_reason(&self) -> Option<&str> {
        self.clean_exit.as_deref().or(self.expected_exit.as_deref())
    }
}

pub const DEFAULT_RESTART_LIMIT: usize = 3;
pub const DEFAULT_RESTART_WINDOW_SECS: u64 = 600;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestartLog {
    #[serde(default)]
    restarts: Vec<u64>,
    #[serde(default)]
    schema: u32,
}

/// 重启滑动窗口：窗口内最多 `limit` 次重启，超过后 TaskDialog 不再给出重启按钮。
///
/// 状态持久化到 `<data_dir>/crashes/watchdog-restarts.json`，因为每次崩溃后新拉起的
/// 看门狗是一个新进程；不落盘的话计数会永远从 0 开始，挡不住崩溃循环。
#[derive(Debug, Clone)]
pub struct RestartLimiter {
    limit: usize,
    window_ms: u64,
    restarts: Vec<u64>,
}

impl RestartLimiter {
    pub fn new(limit: usize, window_secs: u64) -> Self {
        Self {
            limit: limit.max(1),
            window_ms: window_secs.max(1).saturating_mul(1000),
            restarts: Vec::new(),
        }
    }

    pub fn limit(&self) -> usize { self.limit }
    pub fn window_secs(&self) -> u64 { self.window_ms / 1000 }

    fn prune(&mut self, now_ms: u64) {
        let cutoff = now_ms.saturating_sub(self.window_ms);
        self.restarts.retain(|&at| at > cutoff && at <= now_ms);
    }

    pub fn recent(&self, now_ms: u64) -> Vec<u64> {
        let mut copy = self.clone();
        copy.prune(now_ms);
        copy.restarts
    }

    pub fn recent_count(&self, now_ms: u64) -> usize {
        self.recent(now_ms).len()
    }

    pub fn can_restart(&self, now_ms: u64) -> bool {
        self.recent_count(now_ms) < self.limit
    }

    /// 尝试占用一次重启额度；额度不足返回 false 且不记录。
    pub fn try_record(&mut self, now_ms: u64) -> bool {
        self.prune(now_ms);
        if self.restarts.len() >= self.limit {
            return false;
        }
        self.restarts.push(now_ms);
        true
    }

    /// 读状态文件；损坏/缺失时退回空状态（最坏是多重启几次，不能因此拒绝启动）。
    pub fn load(path: &Path, limit: usize, window_secs: u64) -> Self {
        let mut limiter = Self::new(limit, window_secs);
        let Ok(text) = fs::read_to_string(path) else { return limiter; };
        let Ok(log) = serde_json::from_str::<RestartLog>(&text) else { return limiter; };
        limiter.restarts = log.restarts;
        limiter
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut restarts = self.restarts.clone();
        restarts.sort_unstable();
        let log = RestartLog { restarts, schema: 1 };
        let text = serde_json::to_vec_pretty(&log)?;
        let temp = path.with_extension("json.tmp");
        {
            use std::io::Write;
            let mut file = fs::File::create(&temp)?;
            file.write_all(&text)?;
            file.sync_all()?;
        }
        fs::rename(&temp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_exit_is_not_a_crash() {
        let state = WatchState::default();
        assert_eq!(state.verdict(0), Verdict::Normal);
    }

    #[test]
    fn nonzero_exit_without_signals_is_a_crash() {
        let mut state = WatchState::default();
        state.record(Message::Hello { pid: 7, version: "1.2.3".into() });
        state.record(Message::Heartbeat { seq: 1 });
        state.record(Message::Heartbeat { seq: 2 });
        assert_eq!(state.verdict(3), Verdict::Crash);
        assert_eq!(state.verdict(0xC0000005), Verdict::Crash);
        assert_eq!(state.hello_pid, Some(7));
        assert_eq!(state.heartbeats, 2);
    }

    #[test]
    fn expected_and_clean_exit_never_crash_even_with_nonzero_code() {
        let mut expected = WatchState::default();
        expected.record(Message::ExpectedExit { reason: "update".into() });
        assert_eq!(expected.verdict(0xC0000005), Verdict::Expected);
        assert_eq!(expected.expected_reason(), Some("update"));

        let mut clean = WatchState::default();
        clean.record(Message::ExpectedExit { reason: "update".into() });
        clean.record(Message::CleanExit { reason: "update".into() });
        assert_eq!(clean.verdict(1), Verdict::Expected);
        assert_eq!(clean.expected_reason(), Some("update"));

        // clean_exit 单独出现也足够；退出码为 0 同样不是崩溃。
        let mut clean_only = WatchState::default();
        clean_only.record(Message::CleanExit { reason: "normal".into() });
        assert_eq!(clean_only.verdict(0), Verdict::Expected);
        assert_eq!(clean_only.verdict(3), Verdict::Expected);
    }

    #[test]
    fn restart_limiter_is_a_sliding_window() {
        let mut limiter = RestartLimiter::new(3, 600);
        let t0 = 1_000_000_000u64;
        assert!(limiter.try_record(t0));
        assert!(limiter.try_record(t0 + 60_000));
        assert!(limiter.try_record(t0 + 120_000));
        assert!(!limiter.can_restart(t0 + 120_001));
        assert!(!limiter.try_record(t0 + 120_001));
        assert_eq!(limiter.recent_count(t0 + 120_001), 3);
        // 第一次记录滑出 600s 窗口后立即恢复一个额度。
        assert!(limiter.can_restart(t0 + 600_000 + 1));
        assert!(limiter.try_record(t0 + 600_000 + 1));
        assert!(!limiter.try_record(t0 + 600_000 + 2));
        assert_eq!(limiter.recent_count(t0 + 600_000 + 2), 3);
        // 很久以后所有旧记录都过期。
        assert_eq!(limiter.recent_count(t0 + 10_000_000), 0);
    }

    #[test]
    fn restart_limiter_round_trips_through_disk() {
        let base = crate::report::test_temp_dir("limiter");
        let path = base.join("watchdog-restarts.json");
        let mut limiter = RestartLimiter::new(2, 60);
        assert!(limiter.try_record(10_000));
        assert!(limiter.try_record(20_000));
        limiter.save(&path).unwrap();
        let loaded = RestartLimiter::load(&path, 2, 60);
        assert_eq!(loaded.recent_count(21_000), 2);
        assert!(!loaded.can_restart(21_000));
        assert!(!path.with_extension("json.tmp").exists());
        // 损坏的文件不能卡住看门狗启动。
        fs::write(&path, b"not json").unwrap();
        let recovered = RestartLimiter::load(&path, 2, 60);
        assert_eq!(recovered.recent_count(21_000), 0);
        let _ = fs::remove_dir_all(&base);
    }
}
