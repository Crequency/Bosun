//! Windows 路径规范化。
//!
//! 为什么需要它：Location URI 与旧 JSON 里的路径可能混用 `/` 与 `\\`、带 `.`/`..`、
//! 或多写一个尾部斜杠。旧线由 Qt 的 `QDir::cleanPath` 负责，新线必须自己保持同一语义，
//! 否则"同一个目录写进 session.json 再读回来"会变成两个字符串，去重与页签恢复都会出错。
//!
//! 只做词法处理：不访问磁盘、不解析符号链接、不区分大小写。

/// 把一段路径规范化成 Windows 形式。
///
/// 支持的形态：
/// - 盘符绝对路径：`C:/a/./b` → `C:\\a\\b`
/// - UNC 路径：`\\\\server\\share\\a\\` → `\\\\server\\share\\a`
/// - 相对路径：`a/../b` → `b`
pub fn normalize(input: &str) -> String {
    let unified = input.trim().replace('/', "\\");
    if unified.is_empty() {
        return String::new();
    }

    let (prefix, rest) = split_prefix(&unified);
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split('\\') {
        match segment {
            // 空段来自重复分隔符与尾部斜杠；"." 无意义。两者都直接丢弃。
            "" | "." => {}
            // ".." 只回退一层；越过根的 ".." 同样丢弃（与 QDir::cleanPath 的收敛行为一致）。
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }

    let mut out = prefix;
    if !segments.is_empty() {
        if !out.is_empty() && !out.ends_with('\\') {
            out.push('\\');
        }
        out.push_str(&segments.join("\\"));
    }
    out
}

/// 拆出"不能参与 `..` 回退"的前缀。
///
/// - `\\\\server\\share` 是 UNC 的根，其后的路径段才可回退。
/// - `C:\\` 是盘符根。
/// - 其余（相对路径）没有前缀。
fn split_prefix(path: &str) -> (String, &str) {
    if let Some(without_unc) = path.strip_prefix("\\\\") {
        let mut parts = without_unc.splitn(3, '\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("");
        if server.is_empty() {
            return ("\\\\".to_string(), "");
        }
        let mut prefix = format!("\\\\{server}");
        if !share.is_empty() {
            prefix.push('\\');
            prefix.push_str(share);
        }
        return (prefix, rest);
    }

    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        let drive = &path[..2];
        let rest = path[2..].trim_start_matches('\\');
        return (format!("{drive}\\"), rest);
    }

    (String::new(), path)
}
