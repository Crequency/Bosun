//! 虚拟主机的**纯逻辑**：URL 解码、Range 解析、路径白名单、MIME。
//!
//! 为什么单独成模块：这几条都是安全边界（路径白名单、Range 边界），
//! 必须是纯函数、能被 `--self-test` 直接覆盖；混在 WebView2 的 COM 回调里就只能靠手测。
//! 这里不依赖 COM、不打开文件（`canonicalize` 除外），也不认识 WebView2 的类型。

/// 虚拟主机名（ADR 0013 §2：https 虚拟主机 + WebResourceRequested 拦截）。
pub const VIRTUAL_HOST: &str = "https://bosun.local";

/// 一次请求的目标：路径 + 查询参数（已解码）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub path: String,
    pub query: Vec<(String, String)>,
}

impl Target {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn number(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(|value| value.parse::<u64>().ok())
    }
}

/// 从完整 URL 里取 path + query。
///
/// WebView2 的 `Request.Uri` 给的是绝对地址，不能直接拿整条去 match（spike 踩坑 4）。
pub fn parse_target(uri: &str) -> Target {
    let rest = uri.strip_prefix(VIRTUAL_HOST).unwrap_or(uri);
    let rest = rest.split('#').next().unwrap_or("");
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, query),
        None => (rest, ""),
    };
    let path = if path.is_empty() {
        "/".to_string()
    } else {
        path.to_string()
    };
    let mut pairs = Vec::new();
    for item in query.split('&') {
        if item.is_empty() {
            continue;
        }
        let (key, value) = match item.split_once('=') {
            Some((key, value)) => (key, value),
            None => (item, ""),
        };
        if let (Some(key), Some(value)) = (percent_decode(key), percent_decode(value)) {
            pairs.push((key, value));
        }
    }
    Target { path, query: pairs }
}

/// 百分号解码（`encodeURIComponent` 的逆运算）。
///
/// 只认 `%XX`；`+` 保持字面量（`encodeURIComponent` 会把 `+` 编成 `%2B`，
/// 而查询串里的 `+` 在这套协议里没有"空格"语义）。出现 `%00` 或非法转义返回 None：
/// 路径里不该有 NUL，宁可直接 404 也不要把坏字节喂给文件系统。
pub fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[index + 1])?;
            let low = hex_value(bytes[index + 2])?;
            let value = high * 16 + low;
            if value == 0 {
                return None;
            }
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Range 请求的解析结果（RFC 7233 的单区间子集）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeOutcome {
    /// 没有 Range 或无法理解：按整份返回 200。
    Full,
    /// 有效区间（闭区间，已按文件长度收敛）。
    Partial { start: u64, end: u64 },
    /// 区间起点超出文件长度：416 + `Content-Range: bytes */size`。
    Unsatisfiable,
}

/// 解析 `Range: bytes=…`。
///
/// 支持 `start-end` / `start-` / `-suffix` 三种形态；多区间（逗号）按"整份"处理——
/// 视频 seek 只会发单区间，多区间实现成本远高于收益。
pub fn parse_range(header: Option<&str>, size: u64) -> RangeOutcome {
    let Some(header) = header else {
        return RangeOutcome::Full;
    };
    let header = header.trim();
    let Some(list) = header.strip_prefix("bytes=") else {
        return RangeOutcome::Full;
    };
    if list.contains(',') {
        return RangeOutcome::Full;
    }
    let Some((start_text, end_text)) = list.trim().split_once('-') else {
        return RangeOutcome::Full;
    };
    let start_text = start_text.trim();
    let end_text = end_text.trim();
    if start_text.is_empty() && end_text.is_empty() {
        return RangeOutcome::Full;
    }
    if size == 0 {
        return RangeOutcome::Unsatisfiable;
    }
    if start_text.is_empty() {
        // -N：最后 N 字节。
        let Ok(suffix) = end_text.parse::<u64>() else {
            return RangeOutcome::Full;
        };
        if suffix == 0 {
            return RangeOutcome::Unsatisfiable;
        }
        let suffix = suffix.min(size);
        return RangeOutcome::Partial {
            start: size - suffix,
            end: size - 1,
        };
    }
    let Ok(start) = start_text.parse::<u64>() else {
        return RangeOutcome::Full;
    };
    if start >= size {
        return RangeOutcome::Unsatisfiable;
    }
    let end = if end_text.is_empty() {
        size - 1
    } else {
        match end_text.parse::<u64>() {
            Ok(end) => end.min(size - 1),
            Err(_) => return RangeOutcome::Full,
        }
    };
    if end < start {
        return RangeOutcome::Unsatisfiable;
    }
    RangeOutcome::Partial { start, end }
}

/// 把 URL 里的路径洗成可以比对磁盘路径的形态。
///
/// 拒绝一切 `..` / `.` 组件而不是折叠它们：白名单判定只做前缀比较，
/// 一旦允许 `..` 出现在比较对象里，"前缀相同"就不再等于"真的在根之下"。
pub fn clean_path(path: &str) -> Option<String> {
    if path.trim().is_empty() || path.contains('\0') {
        return None;
    }
    let mut text = path.replace('/', "\\");
    // UNC：\\server\share 的前两个反斜杠有语义，先摘出来。
    let unc = text.starts_with("\\\\");
    let drive_absolute =
        !unc && text.len() >= 3 && text.as_bytes()[1] == b':' && text.as_bytes()[2] == b'\\';
    let drive_relative =
        !unc && text.len() >= 2 && text.as_bytes()[1] == b':' && !text.starts_with("\\\\");
    if !unc && !drive_absolute && !drive_relative {
        return None;
    }
    let body = &text[2..];
    let mut parts: Vec<&str> = Vec::new();
    for part in body.split('\\') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        parts.push(part);
    }
    let joined = parts.join("\\");
    if unc {
        text = format!("\\\\{}", joined);
    } else {
        let mut prefix = String::new();
        prefix.push_str(&text[..2]);
        if joined.is_empty() {
            text = format!("{prefix}\\");
        } else {
            text = format!("{prefix}\\{joined}");
        }
    }
    Some(text)
}

/// `path` 是否落在 `root` 之内（含 root 本身）。
///
/// Windows 路径大小写不敏感；用"根 + 分隔符"边界判断，`D:\Temp\a` 不能匹配 `D:\Temp\ab`。
pub fn is_within(path: &str, root: &str) -> bool {
    let path = path.trim_end_matches('\\').to_ascii_lowercase();
    let mut root = root.trim_end_matches('\\').to_ascii_lowercase();
    if root.is_empty() {
        return false;
    }
    // 盘符根（`D:\`）要补回分隔符再比较：否则 "d:" 也能匹配 "d:whatever"（相对路径）。
    // 补回之后根本身已经带边界，无需再做"下一个字符是分隔符"的检查。
    let drive_root = root.len() == 2 && root.as_bytes()[1] == b':';
    if drive_root {
        root.push('\\');
    }
    if path == root {
        return true;
    }
    if !path.starts_with(&root) {
        return false;
    }
    if drive_root {
        return true;
    }
    matches!(path.as_bytes().get(root.len()), Some(b'\\'))
}

/// 白名单判定：先按 `clean_path` 洗路径（拒绝 `..`），再看是否落在任何一个根里。
pub fn path_allowed(path: &str, roots: &[String]) -> bool {
    let Some(clean) = clean_path(path) else {
        return false;
    };
    roots.iter().any(|root| match clean_path(root) {
        Some(root) => is_within(&clean, &root),
        None => false,
    })
}

fn media_format(extension: &str) -> Option<(&'static str, &'static str)> {
    Some(match extension {
        "png" => ("image", "image/png"),
        "jpg" | "jpeg" | "jpe" | "jfif" => ("image", "image/jpeg"),
        "gif" => ("image", "image/gif"),
        "webp" => ("image", "image/webp"),
        "avif" => ("image", "image/avif"),
        "bmp" | "dib" => ("image", "image/bmp"),
        "svg" => ("image", "image/svg+xml"),
        "ico" => ("image", "image/x-icon"),
        "tif" | "tiff" => ("image", "image/tiff"),
        "heic" | "heif" => ("image", "image/heif"),
        "jxl" => ("image", "image/jxl"),
        "mp4" | "m4v" | "mp4v" => ("video", "video/mp4"),
        "webm" => ("video", "video/webm"),
        "mkv" => ("video", "video/x-matroska"),
        "mov" | "qt" => ("video", "video/quicktime"),
        "avi" | "divx" => ("video", "video/x-msvideo"),
        "flv" => ("video", "video/x-flv"),
        "ts" | "mts" | "m2ts" | "m2t" => ("video", "video/mp2t"),
        "mpg" | "mpeg" | "mpe" | "m2v" | "vob" => ("video", "video/mpeg"),
        "wmv" | "asf" => ("video", "video/x-ms-asf"),
        "3gp" | "3gpp" => ("video", "video/3gpp"),
        "3g2" => ("video", "video/3gpp2"),
        "ogv" => ("video", "video/ogg"),
        "rm" | "rmvb" => ("video", "application/vnd.rn-realmedia"),
        "mp3" | "mp2" | "mpa" => ("audio", "audio/mpeg"),
        "wav" | "wave" => ("audio", "audio/wav"),
        "flac" => ("audio", "audio/flac"),
        "ogg" | "oga" | "opus" => ("audio", "audio/ogg"),
        "m4a" | "m4b" | "alac" => ("audio", "audio/mp4"),
        "aac" | "adts" => ("audio", "audio/aac"),
        "aif" | "aiff" | "aifc" => ("audio", "audio/aiff"),
        "wma" => ("audio", "audio/x-ms-wma"),
        "ape" => ("audio", "audio/ape"),
        "mka" => ("audio", "audio/x-matroska"),
        "weba" => ("audio", "audio/webm"),
        "ac3" | "eac3" => ("audio", "audio/ac3"),
        "amr" => ("audio", "audio/amr"),
        "mid" | "midi" => ("audio", "audio/midi"),
        _ => return None,
    })
}

/// 扩展名 → MIME。命中不了就 application/octet-stream（视频/图片容器都能被 Chromium 嗅探）。
pub fn mime_for(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, ext)| ext);
    if let Some((_, mime)) = media_format(ext) {
        return mime;
    }
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "txt" | "md" | "log" | "ini" | "yaml" | "yml" | "csv" | "xml" => {
            "text/plain; charset=utf-8"
        }
        "pdf" => "application/pdf",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

/// 扩展名 → 前端 `KIND_ORDER` 的 kind（与 web/preview/app.js 的 kindOf 同口径）。
///
/// 宿主在 selection 消息里直接给 kind：页面仍然会自己算一遍，但显式传值让"宿主怎么分类"
/// 与"页面怎么分组"只有一处定义，探针断言也更好写。
pub fn kind_for(name_or_path: &str) -> &'static str {
    let lower = name_or_path.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, ext)| ext);
    if lower.ends_with('\\') {
        return "folder";
    }
    // TypeScript and transport streams share .ts. The central viewer
    // distinguishes their contents before choosing an editor or player.
    if ext == "ts" {
        return "other";
    }
    if let Some((kind, _)) = media_format(ext) {
        return kind;
    }
    match ext {
        "txt" | "md" | "json" | "xml" | "log" | "csv" | "ini" | "yaml" | "yml" => "text",
        "pdf" => "pdf",
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "rtf" | "odt" => "office",
        "exe" | "dll" | "msi" | "lnk" | "bat" | "ps1" | "cmd" => "executable",
        _ => "other",
    }
}

/// 从 `Content-Range` 生成响应头（测试与探针共用同一份格式）。
pub fn content_range(start: u64, end: u64, size: u64) -> String {
    format!("bytes {start}-{end}/{size}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_flv_and_new_media_formats_consistently() {
        assert_eq!(
            (kind_for("CLIP.FLV"), mime_for("CLIP.FLV")),
            ("video", "video/x-flv")
        );
        assert_eq!(kind_for("clip.M2TS"), "video");
        assert_eq!(kind_for("clip.OGV"), "video");
        assert_eq!(kind_for("recording.WMA"), "audio");
        assert_eq!(kind_for("picture.TIFF"), "image");
        assert_eq!(kind_for("code.ts"), "other");
    }
}
