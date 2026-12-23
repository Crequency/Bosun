//! 日志/崩溃报告的敏感信息过滤。
//!
//! 原则：先不写敏感内容（不记命令行参数、环境变量、设置值、文件名列表），
//! 再对不得已要写的自由文本（panic message、日志尾巴）做一次尽力而为的脱敏。
//! 这不是安全边界，只是减少把用户名或凭据抄进可分享日志的机会。

use crate::util::truncate_bytes;

pub const MAX_SANITIZED_BYTES: usize = 2048;

/// 折成单行、路径里的用户名替换为 `<user>`、明显的口令/token 字段替换为 `***`，
/// 最后按 2048 字节截断（UTF-8 边界）。
pub fn redact(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let without_user = redact_user_dirs(&flat);
    let without_secrets = redact_secrets(&without_user);
    truncate_bytes(&without_secrets, MAX_SANITIZED_BYTES).to_string()
}

/// `C:\Users\alice\...` / `/Users/alice/...` → `...\Users\<user>\...`。
fn redact_user_dirs(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut i = 0usize;
    while i + 7 <= bytes.len() {
        let marker = if &bytes[i..i + 7] == b"\\users\\" || &bytes[i..i + 7] == b"/users/" {
            Some(7usize)
        } else {
            None
        };
        let Some(len) = marker else { i += 1; continue; };
        let seg_start = i + len;
        let seg_end = text[seg_start..]
            .find(['\\', '/'])
            .map(|offset| seg_start + offset)
            .unwrap_or(text.len());
        out.push_str(&text[last..seg_start]);
        if seg_start < seg_end {
            out.push_str("<user>");
        }
        last = seg_end;
        i = seg_end.max(i + 1);
    }
    out.push_str(&text[last..]);
    out
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "pwd",
        "token",
        "secret",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "signature",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 返回替换后的词；`mask_next` 告诉调用方下一个词也应当被遮掉（如 `password: abc`）。
fn mask_token_word(word: &str) -> Option<(String, bool)> {
    for delimiter in ['=', ':'] {
        let Some(pos) = word.find(delimiter) else { continue; };
        let key = &word[..pos];
        if !is_sensitive_key(key) {
            continue;
        }
        let prefix = &word[..=pos];
        let trailing = word[pos + 1..].trim();
        // 例如 `https://host/x?token=abc&y=1`：冒险把后面一起遮掉，宁可比漏掉安全。
        return Some((format!("{prefix}***"), trailing.is_empty()));
    }
    None
}

fn redact_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut mask_next = false;
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        if mask_next {
            if lower == "bearer" || lower == "basic" {
                out.push_str(word);
                continue;
            }
            out.push_str("***");
            mask_next = false;
            continue;
        }
        if lower == "bearer" || lower == "basic" {
            out.push_str(word);
            mask_next = true;
            continue;
        }
        match mask_token_word(word) {
            Some((masked, also_next)) => {
                out.push_str(&masked);
                mask_next = also_next;
            }
            None => out.push_str(word),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_directory_names_are_removed() {
        let text = "open C:\\Users\\alice\\Documents\\secret.txt failed; also /home/bob is untouched, /Users/carol/x too";
        let out = redact(text);
        assert!(!out.contains("alice"), "{out}");
        assert!(!out.contains("carol"), "{out}");
        assert!(out.contains("C:\\Users\\<user>\\Documents"));
        assert!(out.contains("/Users/<user>/x"));
    }

    #[test]
    fn obvious_credentials_are_masked() {
        let text = "password=hunter2 user=alice token: abcdef Authorization: Bearer eyJhbGciOi api_key=XYZ";
        let out = redact(text);
        for secret in ["hunter2", "abcdef", "eyJhbGciOi", "XYZ"] {
            assert!(!out.contains(secret), "leaked {secret}: {out}");
        }
        assert!(out.contains("password=***"));
        assert!(out.contains("Bearer ***"));
    }

    #[test]
    fn normal_messages_survive_and_long_text_is_capped() {
        let text = "panicked at src\\main.rs:12:5: index out of bounds\nthread 'main' panicked";
        let out = redact(text);
        assert!(out.contains("index out of bounds"));
        assert!(!out.contains('\n'));
        let long = "x".repeat(10_000);
        assert!(redact(&long).len() <= MAX_SANITIZED_BYTES);
    }
}
