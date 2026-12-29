//! 分组只重排已过滤的条目索引。标题永远没有文件索引。
use crate::Entry;
use std::collections::{BTreeMap, BTreeSet};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows::Win32::System::Time::FileTimeToSystemTime;

#[derive(Default, Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Grouping {
    pub key: String,
    pub reverse: bool,
    pub collapsed: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Header {
    pub title: String,
    pub count: usize,
    pub display: usize,
    pub start: usize,
    pub collapsed: bool,
}

pub fn attributes(entry: &Entry) -> &'static str {
    let a = &entry.attrs;
    ["—", "R", "H", "RH", "S", "RS", "HS", "RHS"]
        [a.readonly as usize + 2 * a.hidden as usize + 4 * a.system as usize]
}

pub fn local_date(ticks: u64) -> Option<(u64, SYSTEMTIME)> {
    if ticks == 0 {
        return None;
    }
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut local = FILETIME::default();
    let mut date = SYSTEMTIME::default();
    unsafe {
        FileTimeToLocalFileTime(&utc, &mut local).ok()?;
        FileTimeToSystemTime(&local, &mut date).ok()?;
    }
    Some((
        ((local.dwHighDateTime as u64) << 32 | local.dwLowDateTime as u64) / 864_000_000_000,
        date,
    ))
}

fn date_bucket(ticks: u64, today: &(u64, SYSTEMTIME)) -> (u8, &'static str) {
    let Some((day, date)) = local_date(ticks) else {
        return (255, "未知日期");
    };
    let (now, d) = today;
    let monday = now.saturating_sub(((d.wDayOfWeek + 6) % 7) as u64);
    let months = (d.wYear as i32 - date.wYear as i32) * 12 + d.wMonth as i32 - date.wMonth as i32;
    if day > *now {
        (0, "未来")
    } else if day == *now {
        (1, "今天")
    } else if day + 1 == *now {
        (2, "昨天")
    } else if day >= monday {
        (3, "本周早些时候")
    } else if day + 7 >= monday {
        (4, "上周")
    } else if months == 0 {
        (5, "本月早些时候")
    } else if months == 1 {
        (6, "上个月")
    } else if date.wYear == d.wYear {
        (7, "今年早些时候")
    } else if date.wYear + 1 == d.wYear {
        (8, "去年")
    } else {
        (9, "更早")
    }
}

fn size_bucket(bytes: Option<u64>) -> (u8, &'static str) {
    match bytes {
        None => (255, "大小未知"),
        Some(0) => (0, "空 (0 B)"),
        Some(1..=16383) => (1, "极小 (< 16 KB)"),
        Some(16384..=1048575) => (2, "很小 (16 KB – 1 MB)"),
        Some(1048576..=134217727) => (3, "中等 (1 – 128 MB)"),
        Some(134217728..=1073741823) => (4, "大 (128 MB – 1 GB)"),
        Some(1073741824..=4294967295) => (5, "很大 (1 – 4 GB)"),
        _ => (6, "巨大 (≥ 4 GB)"),
    }
}

pub fn project(
    entries: &[Entry],
    rows: &mut Vec<u32>,
    spec: &Grouping,
    size: impl Fn(&Entry) -> Option<u64>,
) -> (Vec<Header>, Vec<u32>) {
    if spec.key.is_empty() {
        return Default::default();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let today = local_date(116444736000000000 + (now.as_nanos() / 100) as u64).unwrap_or_default();
    let mut groups = BTreeMap::<(u8, String), Vec<u32>>::new();
    for id in rows.drain(..) {
        let e = &entries[id as usize];
        let (rank, name) = match spec.key.as_str() {
            "size" => size_bucket(size(e)),
            "modified" => date_bucket(e.modified, &today),
            "created" => date_bucket(e.created, &today),
            "attributes" => (0, attributes(e)),
            "extension" | "type" if e.is_dir() => (0, "文件夹"),
            "type" => {
                groups.entry((1, e.type_text())).or_default().push(id);
                continue;
            }
            "extension" if e.extension.is_empty() => (1, "无扩展名"),
            "extension" => (2, e.extension.as_ref()),
            _ => match e.name.chars().next().unwrap_or(' ') {
                '0'..='9' => (0, "0–9"),
                c if c.is_ascii_alphabetic() => {
                    groups
                        .entry((1, c.to_ascii_uppercase().to_string()))
                        .or_default()
                        .push(id);
                    continue;
                }
                '\u{3400}'..='\u{9fff}' => (2, "中文"),
                _ => (3, "其他"),
            },
        };
        groups.entry((rank, name.into())).or_default().push(id);
    }
    let mut headers = Vec::new();
    let mut hidden = Vec::new();
    let mut groups: Vec<_> = groups.into_iter().collect();
    if spec.reverse {
        let n = groups.partition_point(|((rank, _), _)| *rank != 255);
        groups[..n].reverse();
    }
    for ((_, title), ids) in groups {
        let collapsed = spec.collapsed.contains(&title);
        headers.push(Header {
            title,
            count: ids.len(),
            display: rows.len() + headers.len(),
            start: rows.len(),
            collapsed,
        });
        if collapsed {
            hidden.extend(ids);
        } else {
            rows.extend(ids);
        }
    }
    (headers, hidden)
}

#[cfg(test)]
mod tests {
    #[test]
    fn size_boundaries() {
        for (i, n) in [0, 1, 16384, 1048576, 134217728, 1073741824, 4294967296]
            .into_iter()
            .enumerate()
        {
            assert_eq!(super::size_bucket(Some(n)).0, i as u8);
        }
        assert_eq!(super::size_bucket(None).0, 255);
    }
}
