//! 时间与截断的小工具（纯 Rust，可在单测里断言）。

use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 按 UTF-8 字符边界截到不超过 `max_bytes` 字节；空串原样返回。
pub fn truncate_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `2026-12-24T04:13:05.123Z`（UTC）。崩溃报告/日志都用一种可排序、跨时区可读的格式。
pub fn format_utc(unix_ms_value: u64) -> String {
    let (y, mo, d, h, mi, s, ms) = utc_parts(unix_ms_value);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z")
}

/// 文件名安全的 UTC 形式：`20261224-041305`。
pub fn compact_utc(unix_ms_value: u64) -> String {
    let (y, mo, d, h, mi, s, _) = utc_parts(unix_ms_value);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

pub fn utc_parts(unix_ms_value: u64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let total_secs = unix_ms_value / 1000;
    let ms = (unix_ms_value % 1000) as u32;
    let days = (total_secs / 86_400) as i64;
    let rem = total_secs % 86_400;
    let (y, mo, d) = civil_from_days(days);
    let h = (rem / 3600) as u32;
    let mi = ((rem % 3600) / 60) as u32;
    let s = (rem % 60) as u32;
    (y, mo, d, h, mi, s, ms)
}

/// Howard Hinnant 的 civil_from_days（days since 1970-01-01）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

/// `0xC0000005` 风格的 32 位十六进制退出码。
pub fn hex_u32(code: u32) -> String {
    format!("0x{code:08X}")
}

/// `0x0000000000000000` 风格的地址（保留原始位宽，方便对照 dump）。
pub fn hex_pointer(address: usize) -> String {
    format!("0x{address:016X}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_and_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_utc(1_700_000_000_000), "2023-11-14T22:13:20.000Z");
        assert_eq!(format_utc(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(compact_utc(1_700_000_000_000), "20231114-221320");
        // 闰日与月/年边界。
        assert_eq!(format_utc(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
        assert_eq!(format_utc(1_735_689_600_000), "2025-01-01T00:00:00.000Z");
    }

    #[test]
    fn truncation_respects_utf8_boundaries() {
        assert_eq!(truncate_bytes("abc", 2), "ab");
        let chinese = "崩溃看门狗";
        let cut = truncate_bytes(chinese, 7);
        assert_eq!(cut, "崩溃");
        assert!(cut.len() <= 7);
        assert_eq!(hex_u32(0xC0000005), "0xC0000005");
        assert_eq!(hex_u32(3), "0x00000003");
    }
}
