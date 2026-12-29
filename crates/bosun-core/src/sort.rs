//! 排序与过滤：作用在**已加载**的条目上，不重新枚举目录。
//!
//! 为什么不用 `String::cmp`：Windows 资源管理器是自然序（`file2` < `file10`），
//! 字典序会把 10 排到 2 前面，用户一眼就能看出不像 Explorer。旧 Qt 线用
//! `QString::localeAwareCompare` 得到的是近似自然序，新线按明确规则实现并单测。
//!
//! 目录优先是**分组**而不是排序键：升序/降序都保持目录在前（与旧线
//! `computeOrder` 的 `if (left->isDir != right->isDir) return left->isDir;` 一致）。

use std::cmp::Ordering;

use crate::entry::Entry;

/// 可排序列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Modified,
    Created,
    Accessed,
    Path,
    Attributes,
    Type,
    Size,
}

impl SortKey {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "name" => Some(SortKey::Name),
            "modified" | "modifiedtime" | "date" => Some(SortKey::Modified),
            "type" | "ext" => Some(SortKey::Type),
            "size" => Some(SortKey::Size),
            "created" => Some(Self::Created),
            "accessed" => Some(Self::Accessed),
            "path" => Some(Self::Path),
            "attributes" => Some(Self::Attributes),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Modified => "modified",
            SortKey::Type => "type",
            SortKey::Size => "size",
            Self::Created => "created",
            Self::Accessed => "accessed",
            Self::Path => "path",
            Self::Attributes => "attributes",
        }
    }

    /// 该列默认的排序方向（旧线：名称/类型升序，大小/时间降序）。
    pub fn default_descending(&self) -> bool {
        matches!(self, SortKey::Modified | SortKey::Size | Self::Created | Self::Accessed)
    }
}

/// 当前排序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub key: SortKey,
    pub descending: bool,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            descending: false,
            folders_first: true,
        }
    }
}

/// 自然序比较：数字段按数值比较，字母段大小写不敏感。
///
/// 大小写不同但其余相同的名字返回 `Equal`，由稳定排序保留文件系统的原始顺序；
/// 这样"File.txt / file.txt"不会因为大小写而互相翻转。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (abytes, bbytes) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    loop {
        if i == abytes.len() && j == bbytes.len() {
            return Ordering::Equal;
        }
        if i == abytes.len() {
            return Ordering::Less;
        }
        if j == bbytes.len() {
            return Ordering::Greater;
        }

        if abytes[i].is_ascii_digit() && bbytes[j].is_ascii_digit() {
            let (a_num, a_next) = digit_run(abytes, i);
            let (b_num, b_next) = digit_run(bbytes, j);
            // 先比有效长度（去掉前导零），再逐位比；数值相等时前导零少的在前。
            let a_significant = strip_leading_zeros(a_num);
            let b_significant = strip_leading_zeros(b_num);
            let order = a_significant
                .len()
                .cmp(&b_significant.len())
                .then_with(|| a_significant.cmp(b_significant))
                .then_with(|| a_num.len().cmp(&b_num.len()));
            if order != Ordering::Equal {
                return order;
            }
            i = a_next;
            j = b_next;
            continue;
        }

        let (ac, a_next) = next_char(a, i);
        let (bc, b_next) = next_char(b, j);
        let order = lower_cmp(ac, bc);
        if order != Ordering::Equal {
            return order;
        }
        i = a_next;
        j = b_next;
    }
}

/// 大小写不敏感的名称包含（过滤框用）。
pub fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        // ASCII 字节不可能出现在 UTF-8 多字节序列内部（续字节都 ≥ 0x80），
        // 所以按字节滑窗是安全的，且不需要为每个条目分配小写副本。
        haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
    } else {
        haystack.to_lowercase().contains(&needle.to_lowercase())
    }
}

/// 计算可见行顺序（过滤 + 排序）。
///
/// 返回的是 `entries` 的下标，模型只保存这一张表；10 万项排序是一次
/// O(n log n) 的整数比较，不重新读盘。
#[derive(Debug)]
pub(crate) enum FilenameFilter {
    Plain(String),
    Regex(regex::Regex),
    Invalid,
}

impl FilenameFilter {
    pub(crate) fn new(text: &str) -> Self {
        let text = text.trim();
        let Some(pattern) = text.strip_prefix("regex://") else {
            return Self::Plain(text.to_string());
        };
        if pattern.is_empty() {
            return Self::Plain(String::new());
        }
        // 接受常见的扩展名通配写法，例如 regex://*.txt。其余内容保留标准正则语义。
        let suffix = pattern.strip_prefix("*.").filter(|suffix| {
            !suffix.is_empty() && suffix.split('.').all(|part| {
                !part.is_empty() && part.chars().all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
            })
        });
        let shorthand;
        let pattern = if let Some(suffix) = suffix {
            shorthand = format!(r"\.{}$", regex::escape(suffix));
            &shorthand
        } else {
            pattern
        };
        match regex::RegexBuilder::new(pattern).case_insensitive(true).build() {
            Ok(regex) => Self::Regex(regex),
            Err(_) => Self::Invalid,
        }
    }

    pub(crate) fn matches(&self, name: &str) -> bool {
        match self {
            Self::Plain(needle) => needle.is_empty() || contains_ignore_case(name, needle),
            Self::Regex(regex) => regex.is_match(name),
            // 编辑中的无效表达式不隐藏条目，界面会提示语法错误。
            Self::Invalid => true,
        }
    }
}

pub fn compute_order(
    entries: &[Entry],
    filter: &str,
    show_hidden: bool,
    spec: &SortSpec,
) -> Vec<u32> {
    compute_filtered_order(entries, &FilenameFilter::new(filter), show_hidden, spec)
}

pub(crate) fn compute_filtered_order(
    entries: &[Entry],
    filter: &FilenameFilter,
    show_hidden: bool,
    spec: &SortSpec,
) -> Vec<u32> {
    let mut order: Vec<u32> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        if !show_hidden && entry.attrs.hidden {
            continue;
        }
        if !filter.matches(&entry.name) {
            continue;
        }
        order.push(index as u32);
    }

    let by_index = |index: u32| -> &Entry { &entries[index as usize] };
    order.sort_by(|left, right| {
        let a = by_index(*left);
        let b = by_index(*right);
        if spec.folders_first && a.is_dir() != b.is_dir() {
            return if a.is_dir() {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let primary = match spec.key {
            SortKey::Name => Ordering::Equal,
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Created => a.created.cmp(&b.created),
            SortKey::Accessed => a.accessed.cmp(&b.accessed),
            SortKey::Path => natural_cmp(&a.path, &b.path),
            SortKey::Attributes => crate::grouping::attributes(a).cmp(&crate::grouping::attributes(b)),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Type => a.extension.cmp(&b.extension),
        };
        // 主键相同（或按名称排）时用自然序名称做次级键，保证结果稳定可读。
        let order = if primary == Ordering::Equal {
            natural_cmp(&a.name, &b.name)
        } else {
            primary
        };
        if spec.descending {
            order.reverse()
        } else {
            order
        }
    });
    order
}

fn digit_run(bytes: &[u8], start: usize) -> (&[u8], usize) {
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    (&bytes[start..end], end)
}

fn strip_leading_zeros(run: &[u8]) -> &[u8] {
    let mut start = 0;
    while start + 1 < run.len() && run[start] == b'0' {
        start += 1;
    }
    &run[start..]
}

fn next_char(text: &str, byte_index: usize) -> (char, usize) {
    let ch = text[byte_index..].chars().next().unwrap_or('\0');
    (ch, byte_index + ch.len_utf8())
}

fn lower_cmp(a: char, b: char) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase());
    }
    let mut left = a.to_lowercase();
    let mut right = b.to_lowercase();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(lc), Some(rc)) => {
                let order = lc.cmp(&rc);
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_puts_file2_before_file10() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("a2b", "a10b"), Ordering::Less);
        assert_eq!(natural_cmp("img_09", "img_10"), Ordering::Less);
        assert_eq!(natural_cmp("file", "file1"), Ordering::Less);
        assert_eq!(natural_cmp("File2", "file2"), Ordering::Equal);
        assert_eq!(natural_cmp("file01", "file1"), Ordering::Greater);
    }

    #[test]
    fn filter_is_case_insensitive_and_supports_cjk() {
        assert!(contains_ignore_case("Report.PNG", "report"));
        assert!(contains_ignore_case("Report.PNG", ".png"));
        assert!(contains_ignore_case("季度报告", "报告"));
        assert!(!contains_ignore_case("Report.PNG", "jpg"));
    }
}
