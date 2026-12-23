//! 看门狗与主进程之间的最小行协议（UTF-8，一行一条，字段用 `\t` 分隔）。
//!
//! 方向固定为主进程 → 看门狗（看门狗是接收方）：
//!   hello\t<pid>\t<version>
//!   heartbeat\t<seq>
//!   expected_exit\t<reason>      主进程预告退出原因（如 update），看门狗据此不再报崩溃/不重启
//!   clean_exit\t<reason>         主进程正常收尾时发的最后一条消息
//!
//! 协议故意不用 JSON：解析器必须很小、无分配依赖也能写单元测试；未知行直接忽略。

pub const MAX_LINE_BYTES: usize = 256;
pub const MAX_REASON_BYTES: usize = 24;
pub const MAX_VERSION_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello { pid: u32, version: String },
    Heartbeat { seq: u64 },
    ExpectedExit { reason: String },
    CleanExit { reason: String },
}

impl Message {
    pub fn encode(&self) -> String {
        let mut line = String::new();
        match self {
            Message::Hello { pid, version } => {
                line.push_str(&format!("hello\t{pid}\t{}\n", safe_token(version, MAX_VERSION_BYTES, "unknown")));
            }
            Message::Heartbeat { seq } => line.push_str(&format!("heartbeat\t{seq}\n")),
            Message::ExpectedExit { reason } => {
                line.push_str(&format!("expected_exit\t{}\n", safe_token(reason, MAX_REASON_BYTES, "other")));
            }
            Message::CleanExit { reason } => {
                line.push_str(&format!("clean_exit\t{}\n", safe_token(reason, MAX_REASON_BYTES, "other")));
            }
        }
        line
    }

    /// 解析一行（可带结尾 CR/LF）。长度超限或字段不合法返回 None。
    pub fn parse(line: &str) -> Option<Message> {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() || line.len() > MAX_LINE_BYTES || line.contains('\0') {
            return None;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        match parts.as_slice() {
            ["hello", pid, version] => Some(Message::Hello {
                pid: pid.parse().ok()?,
                version: safe_token(version, MAX_VERSION_BYTES, "unknown"),
            }),
            ["hello", pid] => Some(Message::Hello {
                pid: pid.parse().ok()?,
                version: "unknown".to_string(),
            }),
            ["heartbeat", seq] => Some(Message::Heartbeat {
                seq: seq.parse().ok()?,
            }),
            ["expected_exit"] => Some(Message::ExpectedExit {
                reason: "other".to_string(),
            }),
            ["expected_exit", reason] => Some(Message::ExpectedExit {
                reason: safe_token(reason, MAX_REASON_BYTES, "other"),
            }),
            ["clean_exit"] => Some(Message::CleanExit {
                reason: "other".to_string(),
            }),
            ["clean_exit", reason] => Some(Message::CleanExit {
                reason: safe_token(reason, MAX_REASON_BYTES, "other"),
            }),
            _ => None,
        }
    }
}

/// 只保留 ASCII 字母数字与 `._-`，其它字符换成 `_`；超长截断；空串用 fallback。
pub fn safe_token(raw: &str, max: usize, fallback: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .collect();
    out.truncate(max);
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

pub fn hello(pid: u32, version: &str) -> String {
    Message::Hello { pid, version: version.to_string() }.encode()
}
pub fn heartbeat(seq: u64) -> String {
    Message::Heartbeat { seq }.encode()
}
pub fn expected_exit(reason: &str) -> String {
    Message::ExpectedExit { reason: reason.to_string() }.encode()
}
pub fn clean_exit(reason: &str) -> String {
    Message::CleanExit { reason: reason.to_string() }.encode()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_every_message() {
        for message in [
            Message::Hello { pid: 4242, version: "1.2.3".into() },
            Message::Heartbeat { seq: 17 },
            Message::ExpectedExit { reason: "update".into() },
            Message::CleanExit { reason: "normal".into() },
        ] {
            let line = message.encode();
            assert!(line.ends_with('\n'));
            assert!(line.len() <= MAX_LINE_BYTES);
            assert_eq!(Message::parse(&line), Some(message), "line={line:?}");
        }
    }

    #[test]
    fn rejects_garbage_and_oversized_lines() {
        assert_eq!(Message::parse(""), None);
        assert_eq!(Message::parse("hello\tnot-a-pid\t1.2.3"), None);
        assert_eq!(Message::parse("heartbeat\t-1"), None);
        assert_eq!(Message::parse("what\tever"), None);
        assert_eq!(Message::parse(&format!("heartbeat\t{}", "9".repeat(300))), None);
        assert_eq!(Message::parse("hello\t1\t1.2.3\textra"), None);
    }

    #[test]
    fn hostile_fields_are_neutralised() {
        let line = Message::ExpectedExit { reason: "update\r\nhello\t1\t1".into() }.encode();
        // 控制字符不会进入网络行；竖线以外的字符都被替换成下划线，且仍然只有一行。
        assert_eq!(line.matches('\n').count(), 1);
        assert_eq!(line.matches('\t').count(), 1);
        assert_eq!(Message::parse(&line), Some(Message::ExpectedExit { reason: "update__hello_1_1".into() }));

        let parsed = Message::parse("hello\t1\t../../evil\r\n").unwrap();
        let Message::Hello { version, .. } = parsed else { panic!() };
        assert!(version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')));
    }
}
