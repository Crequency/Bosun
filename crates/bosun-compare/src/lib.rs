//! Local comparison engines for Bosun's workbench. Folder writes are explicit
//! operations over a reviewed plan; ordinary comparisons stay read-only.

pub mod folder_sync;

use image::GenericImageView;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    FolderCompare,
    FolderMerge,
    FolderSync,
    TextCompare,
    TextMerge,
    TableCompare,
    HexCompare,
    Mp3Compare,
    ImageCompare,
    RegistryCompare,
    VersionCompare,
}

impl Mode {
    pub const ALL: [Mode; 11] = [
        Mode::FolderCompare,
        Mode::FolderMerge,
        Mode::FolderSync,
        Mode::TextCompare,
        Mode::TextMerge,
        Mode::TableCompare,
        Mode::HexCompare,
        Mode::Mp3Compare,
        Mode::ImageCompare,
        Mode::RegistryCompare,
        Mode::VersionCompare,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::FolderCompare => "folder-compare",
            Self::FolderMerge => "folder-merge",
            Self::FolderSync => "folder-sync",
            Self::TextCompare => "text-compare",
            Self::TextMerge => "text-merge",
            Self::TableCompare => "table-compare",
            Self::HexCompare => "hex-compare",
            Self::Mp3Compare => "mp3-compare",
            Self::ImageCompare => "image-compare",
            Self::RegistryCompare => "registry-compare",
            Self::VersionCompare => "version-compare",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FolderCompare => "文件夹比较",
            Self::FolderMerge => "文件夹合并",
            Self::FolderSync => "文件夹同步",
            Self::TextCompare => "文本比较",
            Self::TextMerge => "文本合并",
            Self::TableCompare => "表格比较",
            Self::HexCompare => "16 进制比较",
            Self::Mp3Compare => "MP3 比较",
            Self::ImageCompare => "图片比较",
            Self::RegistryCompare => "注册表比较",
            Self::VersionCompare => "版本比较",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::FolderCompare => "递归对齐两个文件夹，列出仅左、仅右、内容不同与相同项。只读。",
            Self::FolderMerge => "将源文件夹合并到目标；先审阅计划，覆盖前保留备份。",
            Self::FolderSync => "选择源与目标，审阅完整计划后执行同步。",
            Self::TextCompare => "逐行比较两个文本文件，并给出左右行数与差异块。",
            Self::TextMerge => "以基准文件为参照合并左右两个版本，冲突用标记保留。",
            Self::TableCompare => "按 CSV/TSV 行比较，标出发生变化的列。",
            Self::HexCompare => "按 16 字节块并排查看两个二进制文件的字节差异。",
            Self::Mp3Compare => "比较 MP3 的大小、ID3 标签与文件是否一致；不解码音频。",
            Self::ImageCompare => "比较 PNG/图像尺寸、像素差异与字节一致性。",
            Self::RegistryCompare => "比较两个 .reg 快照，按键值行显示文本差异；不改注册表。",
            Self::VersionCompare => "比较两个快照/版本文件；当前按文本（或二进制）内容比较。",
        }
    }

    pub fn is_folder(self) -> bool {
        matches!(self, Self::FolderCompare | Self::FolderMerge | Self::FolderSync)
    }

    pub fn writes_folders(self) -> bool {
        matches!(self, Self::FolderMerge | Self::FolderSync)
    }

    pub fn needs_three(self) -> bool {
        matches!(self, Self::TextMerge)
    }

    pub fn is_monospace(self) -> bool {
        !self.is_folder()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Equal,
    Modified,
    LeftOnly,
    RightOnly,
    Note,
}

impl Kind {
    pub fn mark(self) -> &'static str {
        match self {
            Self::Equal => "=",
            Self::Modified => "~",
            Self::LeftOnly => "-",
            Self::RightOnly => "+",
            Self::Note => "i",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Equal => "相同",
            Self::Modified => "不同",
            Self::LeftOnly => "仅左",
            Self::RightOnly => "仅右",
            Self::Note => "提示",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: Kind,
    pub left: String,
    pub right: String,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub summary: String,
    pub left_header: String,
    pub right_header: String,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
    pub merged: Option<String>,
}

pub fn run(mode: Mode, left: &str, right: &str, base: &str) -> Result<Report, String> {
    let left = clean_path(left);
    let right = clean_path(right);
    let base = clean_path(base);
    if left.is_empty() || right.is_empty() {
        return Err("请填写左右两侧的路径".into());
    }
    match mode {
        Mode::FolderCompare | Mode::FolderMerge | Mode::FolderSync => folder_diff(mode, &left, &right),
        Mode::TextCompare | Mode::VersionCompare => text_diff_paths(&left, &right),
        Mode::TextMerge => {
            if base.is_empty() {
                return Err("文本合并还需要填写基准路径".into());
            }
            merge_paths(&left, &base, &right)
        }
        Mode::TableCompare => table_diff(&left, &right),
        Mode::HexCompare => hex_diff(&left, &right),
        Mode::Mp3Compare => mp3_diff(&left, &right),
        Mode::ImageCompare => image_diff(&left, &right),
        Mode::RegistryCompare => registry_diff(&left, &right),
    }
}

fn clean_path(raw: &str) -> String {
    raw.trim().trim_matches('"').trim().to_string()
}

fn read_text(path: &str) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|error| format!("无法读取 {path}：{error}"))?;
    Ok(decode_text(&bytes))
}

fn decode_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
        return String::from_utf16_lossy(&units.collect::<Vec<_>>());
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    let zeros = bytes.iter().step_by(2).filter(|byte| **byte == 0).count();
    if bytes.len() > 8 && zeros > bytes.len() / 16 {
        let units = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
        return String::from_utf16_lossy(&units.collect::<Vec<_>>());
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(|line| line.trim_end_matches('\r').to_string()).collect()
}

// The classic LCS table is intentionally bounded: large text falls back to a
// clear error instead of freezing the UI thread.
fn diff_ops(a: &[String], b: &[String]) -> Result<Vec<(u8, usize, usize)>, String> {
    let (n, m) = (a.len(), b.len());
    if n.saturating_mul(m) > 9_000_000 {
        return Err(format!(
            "文本过大：{} 行 × {} 行超过当前逐行比较上限",
            n, m
        ));
    }
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut ops = Vec::new();
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push((0u8, i, j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push((1, i, usize::MAX));
            i += 1;
        } else {
            ops.push((2, usize::MAX, j));
            j += 1;
        }
    }
    while i < n {
        ops.push((1, i, usize::MAX));
        i += 1;
    }
    while j < m {
        ops.push((2, usize::MAX, j));
        j += 1;
    }
    Ok(ops)
}

fn line_with_number(number: usize, text: &str) -> String {
    format!("{:>4} │ {}", number + 1, text)
}

fn text_rows(a: &[String], b: &[String]) -> Result<Vec<Row>, String> {
    let ops = diff_ops(a, b)?;
    let mut rows = Vec::new();
    let mut index = 0;
    while index < ops.len() {
        let (op, _, _) = ops[index];
        if op == 0 {
            let (_, i, j) = ops[index];
            rows.push(Row {
                kind: Kind::Equal,
                left: line_with_number(i, &a[i]),
                right: line_with_number(j, &b[j]),
            });
            index += 1;
            continue;
        }
        let mut left = Vec::new();
        let mut right = Vec::new();
        while index < ops.len() && ops[index].0 != 0 {
            let (op, i, j) = ops[index];
            if op == 1 {
                left.push(i);
            } else {
                right.push(j);
            }
            index += 1;
        }
        for k in 0..left.len().max(right.len()) {
            match (left.get(k), right.get(k)) {
                (Some(i), Some(j)) => rows.push(Row {
                    kind: Kind::Modified,
                    left: line_with_number(*i, &a[*i]),
                    right: line_with_number(*j, &b[*j]),
                }),
                (Some(i), None) => rows.push(Row {
                    kind: Kind::LeftOnly,
                    left: line_with_number(*i, &a[*i]),
                    right: String::new(),
                }),
                (None, Some(j)) => rows.push(Row {
                    kind: Kind::RightOnly,
                    left: String::new(),
                    right: line_with_number(*j, &b[*j]),
                }),
                _ => {}
            }
        }
    }
    Ok(rows)
}

fn summarize(rows: &[Row]) -> String {
    let count = |kind| rows.iter().filter(|row| row.kind == kind).count();
    format!(
        "相同 {} · 不同 {} · 仅左 {} · 仅右 {}",
        count(Kind::Equal),
        count(Kind::Modified),
        count(Kind::LeftOnly),
        count(Kind::RightOnly)
    )
}

fn text_diff_paths(left: &str, right: &str) -> Result<Report, String> {
    let a = lines(&read_text(left)?);
    let b = lines(&read_text(right)?);
    let rows = text_rows(&a, &b)?;
    let summary = format!("{} 行：{}", a.len().max(b.len()), summarize(&rows));
    Ok(Report {
        summary,
        left_header: "左侧".into(),
        right_header: "右侧".into(),
        rows,
        notes: vec![],
        merged: None,
    })
}

fn folder_entries(root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut entries = BTreeMap::new();
    fn walk(root: &Path, relative: &Path, out: &mut BTreeMap<String, PathBuf>) -> Result<(), String> {
        if out.len() > 5000 {
            return Err("文件夹项目超过 5000 个，当前先限制比较范围".into());
        }
        let mut children: Vec<_> = fs::read_dir(root)
            .map_err(|error| format!("无法读取 {}：{error}", root.display()))?
            .filter_map(Result::ok)
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for entry in children {
            let name = entry.file_name();
            let path = entry.path();
            let rel = relative.join(&name);
            let key = rel.to_string_lossy().replace('\\', "/");
            let metadata = fs::symlink_metadata(&path).map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
            let is_dir = metadata.file_type().is_dir();
            out.insert(key, path.clone());
            if is_dir {
                walk(&path, &rel, out)?;
            }
        }
        Ok(())
    }
    let root_path = PathBuf::from(root);
    walk(&root_path, Path::new(""), &mut entries)?;
    Ok(entries)
}

fn files_equal(a: &Path, b: &Path) -> Result<bool, String> {
    let ma = fs::metadata(a).map_err(|error| format!("无法读取 {}：{error}", a.display()))?;
    let mb = fs::metadata(b).map_err(|error| format!("无法读取 {}：{error}", b.display()))?;
    if ma.len() != mb.len() {
        return Ok(false);
    }
    if ma.is_dir() || mb.is_dir() {
        return Ok(ma.is_dir() && mb.is_dir());
    }
    let mut fa = fs::File::open(a).map_err(|error| error.to_string())?;
    let mut fb = fs::File::open(b).map_err(|error| error.to_string())?;
    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let na = fa.read(&mut ba).map_err(|error| error.to_string())?;
        let nb = fb.read(&mut bb).map_err(|error| error.to_string())?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

fn folder_diff(mode: Mode, left: &str, right: &str) -> Result<Report, String> {
    if !Path::new(left).is_dir() || !Path::new(right).is_dir() {
        return Err("文件夹比较需要左右两侧都是文件夹".into());
    }
    let a = folder_entries(Path::new(left))?;
    let b = folder_entries(Path::new(right))?;
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut rows = Vec::new();
    for key in keys {
        let pa = a.get(key);
        let pb = b.get(key);
        let label = |path: Option<&PathBuf>| match path {
            Some(path) => format!("[{}] {key}", if path.is_dir() { "目录" } else { "文件" }),
            None => String::new(),
        };
        let left_text = label(pa);
        let right_text = label(pb);
        let kind = match (pa, pb) {
            (Some(_), None) => Kind::LeftOnly,
            (None, Some(_)) => Kind::RightOnly,
            (Some(pa), Some(pb)) => {
                let da = pa.is_dir();
                let db = pb.is_dir();
                if da != db {
                    Kind::Modified
                } else if da || files_equal(pa, pb).unwrap_or(false) {
                    Kind::Equal
                } else {
                    Kind::Modified
                }
            }
            (None, None) => continue,
        };
        rows.push(Row { kind, left: left_text, right: right_text });
    }
    let summary = summarize(&rows);
    let notes = match mode {
        Mode::FolderMerge => vec!["当前为只读合并计划；不会删除或覆盖任何文件。".into()],
        Mode::FolderSync => vec!["当前为只读同步差异计划；目标写入与备份留待下一阶段。".into()],
        _ => vec!["目录项最多 5000 个；文件相同性按完整字节内容判断。".into()],
    };
    Ok(Report {
        summary,
        left_header: "左侧文件夹".into(),
        right_header: "右侧文件夹".into(),
        rows,
        notes,
        merged: None,
    })
}

fn table_diff(left: &str, right: &str) -> Result<Report, String> {
    let a = lines(&read_text(left)?);
    let b = lines(&read_text(right)?);
    let delimiter = if a.concat().contains('\t') { '\t' } else { ',' };
    let rows = text_rows(&a, &b)?;
    let cells = |line: &str| line.split(delimiter).count();
    let mut rows = rows;
    for row in &mut rows {
        if row.kind == Kind::Modified {
            let ac = cells(&row.left.split('│').nth(1).unwrap_or(""));
            let bc = cells(&row.right.split('│').nth(1).unwrap_or(""));
            let ta = row.left.split('│').nth(1).unwrap_or("").trim().split(delimiter).collect::<Vec<_>>();
            let tb = row.right.split('│').nth(1).unwrap_or("").trim().split(delimiter).collect::<Vec<_>>();
            let mut changed = Vec::new();
            for i in 0..ta.len().max(tb.len()) {
                if ta.get(i) != tb.get(i) { changed.push(i + 1); }
            }
            if !changed.is_empty() {
                row.right = format!("{}  [列 {}]", row.right, changed.iter().map(usize::to_string).collect::<Vec<_>>().join(","));
            }
            let _ = (ac, bc);
        }
    }
    Ok(Report {
        summary: format!("{} 行 · 分隔符 {} · {}", a.len().max(b.len()), if delimiter == '\t' { "Tab" } else { "逗号" }, summarize(&rows)),
        left_header: "左侧表格".into(),
        right_header: "右侧表格".into(),
        rows,
        notes: vec!["按行对齐并提示变化列，不解析引号内换行与合并单元格。".into()],
        merged: None,
    })
}

fn hex_diff(left: &str, right: &str) -> Result<Report, String> {
    let a = fs::read(left).map_err(|error| format!("无法读取 {left}：{error}"))?;
    let b = fs::read(right).map_err(|error| format!("无法读取 {right}：{error}"))?;
    let limit = 1_048_576usize;
    let (aa, bb) = (&a[..a.len().min(limit)], &b[..b.len().min(limit)]);
    let mut rows = Vec::new();
    let mut blocks = 0usize;
    for offset in (0..aa.len().max(bb.len())).step_by(16) {
        // 两侧长度不同时，短的一侧在越过末尾后必须当空块处理，不能直接切片。
        let la = aa.get(offset..).map_or(&[][..], |rest| &rest[..rest.len().min(16)]);
        let lb = bb.get(offset..).map_or(&[][..], |rest| &rest[..rest.len().min(16)]);
        if la == lb && la.is_empty() { break; }
        let kind = if la == lb { Kind::Equal } else { Kind::Modified };
        if kind == Kind::Modified { blocks += 1; }
        rows.push(Row {
            kind,
            left: format!("{:08X}  {}", offset, hex_line(la)),
            right: format!("{:08X}  {}", offset, hex_line(lb)),
        });
    }
    if rows.is_empty() {
        rows.push(Row { kind: Kind::Equal, left: String::new(), right: String::new() });
    }
    let mut notes = vec![format!("左侧 {} 字节 / 右侧 {} 字节", a.len(), b.len())];
    if a.len() > limit || b.len() > limit {
        notes.push("超过 1 MiB 的部分未逐块显示。".into());
    }
    Ok(Report {
        summary: format!("{} 个 16 字节块，其中 {} 块不同", blocks, blocks),
        left_header: "左侧 Hex".into(),
        right_header: "右侧 Hex".into(),
        rows,
        notes,
        merged: None,
    })
}

fn hex_line(bytes: &[u8]) -> String {
    let hex = bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
    let ascii = bytes.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' }).collect::<String>();
    format!("{:<47}  {}", hex, ascii)
}

fn mp3_diff(left: &str, right: &str) -> Result<Report, String> {
    let a = fs::read(left).map_err(|error| format!("无法读取 {left}：{error}"))?;
    let b = fs::read(right).map_err(|error| format!("无法读取 {right}：{error}"))?;
    let tags_a = id3_tags(&a);
    let tags_b = id3_tags(&b);
    let mut rows = vec![
        Row { kind: if a.len() == b.len() { Kind::Equal } else { Kind::Modified }, left: format!("{} 字节", a.len()), right: format!("{} 字节", b.len()) },
        Row { kind: if a == b { Kind::Equal } else { Kind::Modified }, left: if a == b { "字节一致".into() } else { "字节不同".into() }, right: if a == b { "字节一致".into() } else { "字节不同".into() } },
    ];
    for key in ["标题", "艺术家", "专辑"] {
        let l = tags_a.get(key).cloned().unwrap_or_default();
        let r = tags_b.get(key).cloned().unwrap_or_default();
        rows.push(Row { kind: if l == r { Kind::Equal } else { Kind::Modified }, left: l, right: r });
    }
    Ok(Report {
        summary: format!("{} 项属性", rows.len()),
        left_header: "左侧 MP3".into(),
        right_header: "右侧 MP3".into(),
        rows,
        notes: vec!["比较文件字节与 ID3 标签；不做音频解码或波形比较。".into()],
        merged: None,
    })
}

fn id3_tags(bytes: &[u8]) -> BTreeMap<&'static str, String> {
    let mut tags = BTreeMap::new();
    if bytes.len() < 10 || &bytes[..3] != b"ID3" { return tags; }
    let size = ((bytes[6] as usize & 0x7f) << 21) | ((bytes[7] as usize & 0x7f) << 14) | ((bytes[8] as usize & 0x7f) << 7) | (bytes[9] as usize & 0x7f);
    let end = (10 + size).min(bytes.len());
    let mut pos = 10;
    while pos + 10 <= end {
        let id = &bytes[pos..pos + 4];
        let frame_size = u32::from_be_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        if frame_size == 0 || pos + 10 + frame_size > end { break; }
        let key = match id { b"TIT2" => Some("标题"), b"TPE1" => Some("艺术家"), b"TALB" => Some("专辑"), _ => None };
        if let Some(key) = key {
            let mut data = bytes[pos + 10..pos + 10 + frame_size].to_vec();
            if data.first() == Some(&0) { data.remove(0); }
            let text = data.iter().filter(|b| **b != 0).map(|b| *b as char).collect::<String>();
            if !text.is_empty() { tags.insert(key, text); }
        }
        pos += 10 + frame_size;
    }
    tags
}

fn image_diff(left: &str, right: &str) -> Result<Report, String> {
    let a = fs::read(left).map_err(|error| format!("无法读取 {left}：{error}"))?;
    let b = fs::read(right).map_err(|error| format!("无法读取 {right}：{error}"))?;
    let ia = image::load_from_memory(&a).map_err(|error| format!("左侧不是可解码图片：{error}"))?;
    let ib = image::load_from_memory(&b).map_err(|error| format!("右侧不是可解码图片：{error}"))?;
    let (wa, ha) = ia.dimensions();
    let (wb, hb) = ib.dimensions();
    let mut rows = vec![
        Row { kind: if (wa, ha) == (wb, hb) { Kind::Equal } else { Kind::Modified }, left: format!("{wa} × {ha}"), right: format!("{wb} × {hb}") },
        Row { kind: if a == b { Kind::Equal } else { Kind::Modified }, left: format!("{} 字节", a.len()), right: format!("{} 字节", b.len()) },
    ];
    let mut notes = Vec::new();
    if (wa, ha) == (wb, hb) {
        let ra = ia.to_rgba8();
        let rb = ib.to_rgba8();
        let mut diff_pixels = 0usize;
        let mut sum = 0u64;
        for (pa, pb) in ra.pixels().zip(rb.pixels()) {
            if pa != pb {
                diff_pixels += 1;
                for c in 0..4 { sum += (pa[c] as i32 - pb[c] as i32).unsigned_abs() as u64; }
            }
        }
        rows.push(Row { kind: if diff_pixels == 0 { Kind::Equal } else { Kind::Modified }, left: format!("{diff_pixels} 像素不同"), right: format!("{diff_pixels} 像素不同") });
        rows.push(Row { kind: Kind::Equal, left: format!("平均通道差 {:.2}", sum as f64 / ((wa * ha * 4).max(1) as f64)), right: String::new() });
        notes.push("按 RGBA 像素精确比较；不支持容差/抗锯齿容忍与叠加预览。".into());
    } else {
        notes.push("尺寸不同，未逐像素比较。".into());
    }
    Ok(Report { summary: format!("{wa}×{ha} 对比 {wb}×{hb}"), left_header: "左侧图片".into(), right_header: "右侧图片".into(), rows, notes, merged: None })
}

fn registry_diff(left: &str, right: &str) -> Result<Report, String> {
    let mut report = text_diff_paths(left, right)?;
    report.left_header = "左侧注册表".into();
    report.right_header = "右侧注册表".into();
    report.notes.push("只读比较 .reg 文本，不回写注册表。".into());
    Ok(report)
}

fn merge_paths(left: &str, base: &str, right: &str) -> Result<Report, String> {
    let l = lines(&read_text(left)?);
    let b = lines(&read_text(base)?);
    let r = lines(&read_text(right)?);
    let mut out = Vec::new();
    let mut rows = Vec::new();
    let mut conflicts = 0usize;
    let n = l.len().max(b.len()).max(r.len());
    for i in 0..n {
        let lv = l.get(i).cloned();
        let bv = b.get(i).cloned();
        let rv = r.get(i).cloned();
        if lv == rv {
            if let Some(line) = lv { out.push(line.clone()); rows.push(Row { kind: Kind::Equal, left: line.clone(), right: line }); }
        } else if lv == bv {
            if let Some(line) = rv { out.push(line.clone()); rows.push(Row { kind: Kind::RightOnly, left: String::new(), right: line }); }
        } else if rv == bv {
            if let Some(line) = lv { out.push(line.clone()); rows.push(Row { kind: Kind::Equal, left: line.clone(), right: line }); }
        } else {
            conflicts += 1;
            out.push("<<<<<<< 左".into());
            if let Some(line) = &lv { out.push(line.clone()); }
            out.push("=======".into());
            if let Some(line) = &rv { out.push(line.clone()); }
            out.push(">>>>>>> 右".into());
            rows.push(Row { kind: Kind::Modified, left: lv.unwrap_or_default(), right: rv.unwrap_or_default() });
        }
    }
    let merged = out.join("\n");
    let summary = format!("{n} 行，{conflicts} 处冲突");
    Ok(Report {
        summary,
        left_header: "左侧（本地）".into(),
        right_header: "右侧（远端）".into(),
        rows,
        notes: vec!["按行位置进行三方合并；插入/删除会按缺失行报告冲突，请保存或复制前核对。".into()],
        merged: Some(merged),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bosun-compare-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn text_diff_finds_line_changes() {
        let dir = temp_dir("text");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&a, "same\nleft\nboth\n").unwrap();
        fs::write(&b, "same\nright\nboth\nextra\n").unwrap();
        let report = run(Mode::TextCompare, a.to_str().unwrap(), b.to_str().unwrap(), "").unwrap();
        assert_eq!(report.rows.iter().filter(|row| row.kind == Kind::Modified).count(), 1);
        assert_eq!(report.rows.iter().filter(|row| row.kind == Kind::RightOnly).count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn folder_diff_marks_missing_and_changed() {
        let dir = temp_dir("folder");
        let a = dir.join("a");
        let b = dir.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("same.txt"), "same").unwrap();
        fs::write(b.join("same.txt"), "same").unwrap();
        fs::write(a.join("changed.txt"), "left").unwrap();
        fs::write(b.join("changed.txt"), "right").unwrap();
        fs::write(a.join("left.txt"), "x").unwrap();
        fs::write(b.join("right.txt"), "y").unwrap();
        let report = run(Mode::FolderCompare, a.to_str().unwrap(), b.to_str().unwrap(), "").unwrap();
        assert_eq!(report.rows.iter().filter(|row| row.kind == Kind::Equal).count(), 1);
        assert_eq!(report.rows.iter().filter(|row| row.kind == Kind::Modified).count(), 1);
        assert_eq!(report.rows.iter().filter(|row| row.kind == Kind::LeftOnly).count(), 1);
        assert_eq!(report.rows.iter().filter(|row| row.kind == Kind::RightOnly).count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    #[cfg(windows)]
    fn folder_sync_validates_stale_plans_continues_on_locked_files_and_undoes() {
        use std::os::windows::fs::OpenOptionsExt;
        use folder_sync::{Action, execute, plan, undo};

        let dir = temp_dir("sync");
        let source = dir.join("source");
        let target = dir.join("target");
        fs::create_dir_all(source.join("sub")).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join("edit.txt"), b"new").unwrap();
        fs::write(source.join("sub").join("new.txt"), b"created").unwrap();
        fs::write(target.join("edit.txt"), b"old").unwrap();
        fs::write(target.join("extra.txt"), b"extra").unwrap();

        let preview = |delete| plan(source.to_str().unwrap(), target.to_str().unwrap(), delete).unwrap();
        let stale = preview(false);
        assert!(stale.steps().iter().all(|step| step.action != Action::Delete));
        fs::write(target.join("edit.txt"), b"user edited").unwrap();
        assert!(execute(&stale).unwrap_err().contains("预览后"));
        assert!(!target.join("sub").exists());

        let reviewed = preview(true);
        let locked = fs::OpenOptions::new().read(true).share_mode(1).open(target.join("edit.txt")).unwrap();
        let mut partial = execute(&reviewed).unwrap();
        assert_eq!(partial.failures.len(), 1);
        assert_eq!(partial.completed, 3);
        assert!(!target.join("extra.txt").exists());
        assert!(target.join("sub").join("new.txt").is_file());
        assert!(partial.backup().join("operations.jsonl").is_file());
        drop(locked);

        let mut remaining = execute(&preview(true)).unwrap();
        assert_eq!(remaining.completed, 1);
        assert_eq!(fs::read(target.join("edit.txt")).unwrap(), b"new");
        assert!(undo(&mut remaining).unwrap().is_empty());
        assert_eq!(fs::read(target.join("edit.txt")).unwrap(), b"user edited");
        assert!(undo(&mut partial).unwrap().is_empty());
        assert_eq!(partial.undo_remaining(), 0);
        assert_eq!(fs::read(target.join("extra.txt")).unwrap(), b"extra");
        assert!(!target.join("sub").exists());

        let mut receipt = execute(&preview(false)).unwrap();
        fs::write(target.join("edit.txt"), b"edited after sync").unwrap();
        assert_eq!(undo(&mut receipt).unwrap().len(), 1);
        assert_eq!(fs::read(target.join("edit.txt")).unwrap(), b"edited after sync");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn hex_diff_detects_byte_change() {
        let dir = temp_dir("hex");
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        fs::write(&a, [0u8, 1, 2, 3]).unwrap();
        fs::write(&b, [0u8, 1, 9, 3]).unwrap();
        let report = run(Mode::HexCompare, a.to_str().unwrap(), b.to_str().unwrap(), "").unwrap();
        assert!(report.rows.iter().any(|row| row.kind == Kind::Modified));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn hex_diff_handles_different_lengths() {
        let dir = temp_dir("hex-lengths");
        let cases: [(Vec<u8>, Vec<u8>); 3] = [
            (vec![], vec![0x5A; 32]),
            (vec![1], vec![0x5A; 32]),
            (vec![3; 17], vec![0x5A; 33]),
        ];
        for (index, (left, right)) in cases.into_iter().enumerate() {
            let a = dir.join(format!("a-{index}.bin"));
            let b = dir.join(format!("b-{index}.bin"));
            fs::write(&a, &left).unwrap();
            fs::write(&b, &right).unwrap();
            let report = run(
                Mode::HexCompare,
                a.to_str().unwrap(),
                b.to_str().unwrap(),
                "",
            )
            .unwrap();
            assert_eq!(report.rows.len(), left.len().max(right.len()).div_ceil(16));
            assert!(report.rows.iter().all(|row| row.kind == Kind::Modified));
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn merge_keeps_one_sided_changes() {
        let dir = temp_dir("merge");
        let base = dir.join("base.txt");
        let left = dir.join("left.txt");
        let right = dir.join("right.txt");
        fs::write(&base, "a\nb\nc\n").unwrap();
        fs::write(&left, "a\nB\nc\n").unwrap();
        fs::write(&right, "a\nb\nC\n").unwrap();
        let report = run(
            Mode::TextMerge,
            left.to_str().unwrap(),
            right.to_str().unwrap(),
            base.to_str().unwrap(),
        )
        .unwrap();
        let merged = report.merged.unwrap();
        assert!(merged.contains('B'));
        assert!(merged.contains('C'));
        assert!(!merged.contains("<<<<<<<"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn image_diff_counts_changed_pixels() {
        let dir = temp_dir("image");
        let a = dir.join("a.png");
        let b = dir.join("b.png");
        let mut ia = image::RgbaImage::new(2, 2);
        ia.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        ia.save(&a).unwrap();
        let mut ib = image::RgbaImage::new(2, 2);
        ib.put_pixel(0, 0, image::Rgba([0, 255, 0, 255]));
        ib.save(&b).unwrap();
        let report = run(Mode::ImageCompare, a.to_str().unwrap(), b.to_str().unwrap(), "").unwrap();
        assert!(report.rows.iter().any(|row| row.kind == Kind::Modified && row.left.contains("像素不同")));
        let _ = fs::remove_dir_all(dir);
    }
}
