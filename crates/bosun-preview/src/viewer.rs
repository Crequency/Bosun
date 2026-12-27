use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

const LIMIT: usize = 4 * 1024 * 1024;
const PACK: &[u8] = include_bytes!("../../../web/preview/monaco/vs.pack");

struct MonacoAsset {
    compressed: &'static [u8],
    decoded: OnceLock<Box<[u8]>>,
}

pub(crate) fn monaco_asset(name: &str) -> Option<(&'static [u8], &'static str)> {
    static ASSETS: OnceLock<HashMap<&'static str, MonacoAsset>> = OnceLock::new();
    let assets = ASSETS.get_or_init(|| {
        // The package stores a gzip member per asset. Index it without loading
        // worker languages that the current editor never uses.
        let mut packed = PACK.strip_prefix(b"BMON2").unwrap_or_default();
        let mut files = HashMap::new();
        while let Some((header, rest)) = packed.split_at_checked(6) {
            let name_len = u16::from_le_bytes([header[0], header[1]]) as usize;
            let size = u32::from_le_bytes([header[2], header[3], header[4], header[5]]) as usize;
            let Some((name, rest)) = rest.split_at_checked(name_len) else {
                break;
            };
            let Some((compressed, rest)) = rest.split_at_checked(size) else {
                break;
            };
            packed = rest;
            if let Ok(name) = std::str::from_utf8(name) {
                files.insert(
                    name,
                    MonacoAsset {
                        compressed,
                        decoded: OnceLock::new(),
                    },
                );
            }
        }
        files
    });
    let mime = match name.rsplit_once('.')?.1 {
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "ttf" => "font/ttf",
        "json" => "application/json",
        _ => return None,
    };
    let asset = assets.get(name)?;
    let bytes = asset.decoded.get_or_init(|| {
        let mut bytes = Vec::new();
        if GzDecoder::new(asset.compressed)
            .read_to_end(&mut bytes)
            .is_err()
        {
            bytes.clear();
        }
        bytes.into_boxed_slice()
    });
    (!bytes.is_empty()).then_some((bytes.as_ref(), mime))
}

pub fn warms_editor(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    matches!(crate::route::kind_for(name), "text" | "other") && container_kind(path).is_none()
        || path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ps1"))
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Legacy(&'static encoding_rs::Encoding),
}

impl Encoding {
    fn decode(bytes: &[u8], label: Option<&str>) -> Option<(String, Self)> {
        let (text, encoding) = if let Some(body) = bytes.strip_prefix(&[0xff, 0xfe]) {
            (Self::decode_utf16(body, u16::from_le_bytes)?, Self::Utf16Le)
        } else if let Some(body) = bytes.strip_prefix(&[0xfe, 0xff]) {
            (Self::decode_utf16(body, u16::from_be_bytes)?, Self::Utf16Be)
        } else if let Some(body) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
            (std::str::from_utf8(body).ok()?.to_owned(), Self::Utf8Bom)
        } else if let Some(label @ ("gb18030" | "big5" | "shift_jis" | "windows-1252")) = label {
            let encoding = encoding_rs::Encoding::for_label(label.as_bytes())?;
            let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
            (text.into_owned(), Self::Legacy(encoding))
        } else {
            (std::str::from_utf8(bytes).ok()?.to_owned(), Self::Utf8)
        };
        (!text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n' | '\x0c')))
        .then_some((text, encoding))
    }

    fn decode_utf16(body: &[u8], unit: fn([u8; 2]) -> u16) -> Option<String> {
        let pairs = body.chunks_exact(2);
        if !pairs.remainder().is_empty() {
            return None;
        }
        char::decode_utf16(pairs.map(|bytes| unit([bytes[0], bytes[1]])))
            .collect::<Result<String, _>>()
            .ok()
    }

    fn encode(self, text: &str) -> Result<Vec<u8>, String> {
        Ok(match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf8Bom => [&[0xef, 0xbb, 0xbf], text.as_bytes()].concat(),
            Self::Utf16Le => [0xff, 0xfe]
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
                .collect(),
            Self::Utf16Be => [0xfe, 0xff]
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
                .collect(),
            Self::Legacy(encoding) => {
                let (bytes, _, errors) = encoding.encode(text);
                if errors {
                    return Err(format!("包含 {} 无法保存的字符", encoding.name()));
                }
                bytes.into_owned()
            }
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Legacy(encoding) => encoding.name(),
        }
    }
}

pub(crate) struct Document {
    canonical: PathBuf,
    bytes: Vec<u8>,
    encoding: Encoding,
}

fn read_limited(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn is_transport_stream(bytes: &[u8]) -> bool {
    [(0, 188), (4, 192), (0, 204)].into_iter().any(|(start, stride)| {
        (0..3).all(|packet| bytes.get(start + packet * stride) == Some(&0x47))
    })
}

/// A bounded read for the native text preview while the WebView is loading.
pub(crate) fn initial_text(path: &Path) -> Option<String> {
    const PREFIX: u64 = 16 * 1024;
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > LIMIT as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(PREFIX).read_to_end(&mut bytes).ok()?;
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
        && is_transport_stream(&bytes)
    {
        return None;
    }
    let truncated = metadata.len() > bytes.len() as u64;
    let text = if truncated {
        // The sample can end halfway through a UTF-8 character or a UTF-16 pair.
        (0..=3).find_map(|tail| {
            let end = bytes.len().checked_sub(tail)?;
            Encoding::decode(&bytes[..end], None).map(|(text, _)| text)
        })?
    } else {
        Encoding::decode(&bytes, None)?.0
    };
    // Limit layout work too. A minified source may have a single enormous line.
    Some(text.lines().take(80)
        .map(|line| line.chars().take(300).collect::<String>())
        .collect::<Vec<_>>().join("\n"))
}

pub(crate) fn load(path: &Path, encoding_label: Option<&str>) -> (Value, Option<Document>) {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let mut data = json!({ "name": name, "path": path.to_string_lossy() });
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            data["error"] = json!(format!("无法读取文件：{error}"));
            return (data, None);
        }
    };
    data["size"] = json!(metadata.len());
    let kind = if metadata.is_dir() {
        "folder"
    } else {
        crate::route::kind_for(&name)
    };
    let transport_stream = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
        && metadata.is_file() && File::open(path).is_ok_and(|file| {
            let mut header = Vec::new();
            file.take(192 * 4).read_to_end(&mut header).is_ok() && is_transport_stream(&header)
        });
    let kind = if transport_stream { "video" } else { kind };
    data["kind"] = json!(kind);
    if metadata.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            let mut members: Vec<_> = entries
                .filter_map(Result::ok)
                .take(200)
                .map(|entry| {
                    let mut name = entry.file_name().to_string_lossy().into_owned();
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        name.push('/');
                    }
                    name
                })
                .collect();
            members.sort_unstable_by_key(|name| name.to_lowercase());
            data["members"] = json!(members);
        }
        return (data, None);
    }
    if !metadata.is_file() || matches!(kind, "image" | "audio" | "video" | "pdf") {
        return (data, None);
    }
    if container_kind(path).is_some() {
        match load_container(path) {
            Ok(container) => {
                data["kind"] = container["kind"].clone();
                data["members"] = container["members"].clone();
                data["truncated"] = container["truncated"].clone();
            }
            Err(error) => data["error"] = json!(error),
        }
        return (data, None);
    }
    if metadata.len() > LIMIT as u64 {
        data["reason"] = json!("文本编辑支持 4 MiB 以内的文件");
        return (data, None);
    }
    let result = fs::canonicalize(path).and_then(|canonical| {
        let bytes = read_limited(&canonical)?;
        Ok((canonical, bytes))
    });
    match result {
        Ok((canonical, bytes)) if bytes.len() <= LIMIT => {
            if let Some((text, encoding)) = Encoding::decode(&bytes, encoding_label) {
                data["kind"] = json!("text");
                data["text"] = json!(text);
                data["encoding"] = json!(encoding.name());
                data["readOnly"] = json!(metadata.permissions().readonly() || in_recycle_bin(path));
                return (
                    data,
                    Some(Document {
                        canonical,
                        bytes,
                        encoding,
                    }),
                );
            }
        }
        Err(error) => data["error"] = json!(format!("无法读取文件：{error}")),
        _ => data["reason"] = json!("文本编辑支持 4 MiB 以内的文件"),
    }
    (data, None)
}

pub(crate) fn diff_data(diff: &bosun_core::location::GitDiff) -> Value {
    let mut data = json!({
        "kind": "diff",
        "name": diff.file_name(),
        "path": diff.root.join(&diff.path),
        "originalLabel": if diff.staged { "HEAD" } else { "暂存区" },
        "modifiedLabel": if diff.staged { "暂存区" } else { "工作区" },
    });
    match bosun_win::git_workspace::diff_contents(diff) {
        Ok((original, modified)) => {
            match (
                Encoding::decode(&original, None),
                Encoding::decode(&modified, None),
            ) {
                (Some((original, _)), Some((modified, _))) => {
                    data["original"] = json!(original);
                    data["modified"] = json!(modified);
                }
                _ => data["error"] = json!("此文件不是支持的文本编码，无法显示差异"),
            }
        }
        Err(error) => data["error"] = json!(error),
    }
    data
}

fn in_recycle_bin(path: &Path) -> bool {
    path.iter().any(|part| {
        part.to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("$Recycle.Bin"))
    })
}

fn container_kind(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "zip" => Some("zip"),
        "docx" | "docm" => Some("docx"),
        "xlsx" | "xlsm" => Some("xlsx"),
        "pptx" | "pptm" => Some("pptx"),
        "odt" | "ods" | "odp" => Some("odf"),
        _ => None,
    }
}

fn open_container(path: &Path) -> Result<zip::ZipArchive<File>, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    zip::ZipArchive::new(file).map_err(|error| format!("无法读取压缩容器：{error}"))
}

fn numbered_member(path: &str, prefix: &str) -> Option<u32> {
    path.strip_prefix(prefix)?
        .strip_suffix(".xml")?
        .parse()
        .ok()
}

fn load_container(path: &Path) -> Result<Value, String> {
    let kind = container_kind(path).ok_or("不支持此容器")?;
    let zip = open_container(path)?;
    let mut members: Vec<String> = match kind {
        "zip" => zip.file_names().filter_map(Result::ok).map(|name| name.into_owned()).take(2000).collect(),
        "pptx" => zip
            .file_names()
            .filter_map(Result::ok)
            .filter(|name| numbered_member(name, "ppt/slides/slide").is_some())
            .map(|name| name.into_owned())
            .collect(),
        "xlsx" => zip
            .file_names()
            .filter_map(Result::ok)
            .filter(|name| numbered_member(name, "xl/worksheets/sheet").is_some())
            .map(|name| name.into_owned())
            .collect(),
        "docx" => vec!["word/document.xml".to_owned()],
        "odf" => vec!["content.xml".to_owned()],
        _ => return Err("不支持此容器".into()),
    };
    if kind == "pptx" || kind == "xlsx" {
        let prefix = if kind == "pptx" {
            "ppt/slides/slide"
        } else {
            "xl/worksheets/sheet"
        };
        members.sort_unstable_by_key(|name| numbered_member(name, prefix));
    } else {
        members.sort_unstable();
    }
    let truncated = (kind == "zip" && zip.len() > members.len()) || members.len() > 2000;
    members.truncate(2000);
    Ok(json!({ "kind": kind, "members": members, "truncated": truncated }))
}

pub(crate) fn container_member(path: &Path, name: &str) -> Result<Vec<u8>, String> {
    let allowed = match container_kind(path) {
        Some("docx") => name == "word/document.xml",
        Some("odf") => name == "content.xml",
        Some("pptx") => numbered_member(name, "ppt/slides/slide").is_some(),
        Some("xlsx") => {
            matches!(
                name,
                "xl/sharedStrings.xml" | "xl/workbook.xml" | "xl/_rels/workbook.xml.rels"
            ) || numbered_member(name, "xl/worksheets/sheet").is_some()
        }
        _ => false,
    };
    if !allowed {
        return Err("不支持此文档组件".to_owned());
    }
    let mut archive = open_container(path)?;
    let member = archive.by_name(name).map_err(|error| error.to_string())?;
    const XML_LIMIT: u64 = 8 * 1024 * 1024;
    let mut xml = Vec::new();
    member
        .take(XML_LIMIT + 1)
        .read_to_end(&mut xml)
        .map_err(|error| error.to_string())?;
    if xml.len() as u64 > XML_LIMIT {
        return Err("此文档组件超过预览大小限制".to_owned());
    }
    Ok(xml)
}

impl Document {
    pub(crate) fn save(&mut self, path: &Path, text: &str) -> Result<(), String> {
        if in_recycle_bin(path) {
            return Err("回收站内的文件只能查看".to_owned());
        }
        static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SAVE_LOCK.lock().map_err(|err| err.to_string())?;
        let bytes = self.encoding.encode(text)?;
        if bytes.len() > LIMIT {
            return Err("文本超过 4 MiB".to_owned());
        }
        self.confirm_disk_version(path)?;
        let permissions = fs::metadata(&self.canonical)
            .map_err(|err| err.to_string())?
            .permissions();
        if permissions.readonly() {
            return Err("该文件是只读的".to_owned());
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = self.canonical.parent().ok_or("找不到文件所在目录")?;
        let mut target = None;
        for _ in 0..16 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let temporary = parent.join(format!(".bosun-save-{}-{id}.tmp", std::process::id()));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
            {
                Ok(file) => {
                    target = Some((temporary, file));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.to_string()),
            }
        }
        let (temporary, mut file) = target.ok_or("无法创建临时文件")?;
        let written = file.write_all(&bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = written
            .map_err(|err| err.to_string())
            .and_then(|()| self.confirm_disk_version(path))
            .and_then(|()| replace_file(&self.canonical, &temporary));
        if let Err(error) = result {
            let _ = fs::remove_file(temporary);
            return Err(error);
        }
        self.bytes = bytes;
        Ok(())
    }

    fn confirm_disk_version(&self, path: &Path) -> Result<(), String> {
        if fs::canonicalize(path).map_err(|err| err.to_string())? != self.canonical
            || read_limited(&self.canonical).map_err(|err| err.to_string())? != self.bytes
        {
            return Err("磁盘上的文件已更改。请保留编辑内容，放弃修改后重新读取文件。".to_owned());
        }
        Ok(())
    }
}

fn replace_file(destination: &Path, temporary: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACE_FILE_FLAGS};
    let destination: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
    let temporary: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        ReplaceFileW(
            PCWSTR(destination.as_ptr()),
            PCWSTR(temporary.as_ptr()),
            PCWSTR::null(),
            REPLACE_FILE_FLAGS(0),
            None,
            None,
        )
    }
    .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_text_shows_a_bounded_unicode_prefix_and_rejects_binary() {
        let path = std::env::temp_dir().join(format!("bosun-viewer-prefix-{}.txt", std::process::id()));
        let text = format!("第一行\n{}尾", "a".repeat(16 * 1024 - 11));
        fs::write(&path, text).unwrap();
        let prefix = initial_text(&path).unwrap();
        assert!(prefix.starts_with("第一行\n"));
        assert_eq!(prefix.lines().nth(1).unwrap().len(), 300);
        fs::write(&path, b"content\x00\x01").unwrap();
        assert!(initial_text(&path).is_none());
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn detects_text_and_preserves_unicode_encoding() {
        for encoding in [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            let bytes = encoding.encode("文件🙂\r\n").unwrap();
            let (text, detected) = Encoding::decode(&bytes, None).unwrap();
            assert_eq!(text, "文件🙂\r\n");
            assert_eq!(detected.encode(&text).unwrap(), bytes);
        }
        assert!(Encoding::decode(b"binary\0data", None).is_none());
    }

    #[test]
    fn reads_selected_legacy_encoding() {
        let (text, encoding) =
            Encoding::decode(&[0xd6, 0xd0, 0xce, 0xc4], Some("gb18030")).unwrap();
        assert_eq!(text, "中文");
        assert_eq!(encoding.encode(&text).unwrap(), [0xd6, 0xd0, 0xce, 0xc4]);
        let (_, encoding) = Encoding::decode(b"ASCII", Some("windows-1252")).unwrap();
        assert!(encoding.encode("文件").is_err());
    }

    #[test]
    fn reads_only_known_office_members() {
        let path = std::env::temp_dir().join(format!("bosun-viewer-{}.docx", std::process::id()));
        let mut archive = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        archive.start_file("word/document.xml", options).unwrap();
        archive.write_all(b"<document>text</document>").unwrap();
        archive.finish().unwrap();
        assert_eq!(load(&path, None).0["kind"], "docx");
        assert_eq!(
            container_member(&path, "word/document.xml").unwrap(),
            b"<document>text</document>"
        );
        assert!(container_member(&path, "../whatever.xml").is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn saves_text_and_rejects_external_changes() {
        let path =
            std::env::temp_dir().join(format!("bosun-viewer-test-{}.txt", std::process::id()));
        fs::write(&path, b"old").unwrap();
        let (_, document) = load(&path, None);
        let mut document = document.unwrap();
        document.save(&path, "new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        fs::write(&path, b"external").unwrap();
        assert!(document.save(&path, "newer").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn packages_editor_loader_and_worker() {
        for path in [
            "vs/loader.js",
            "vs/editor/editor.main.js",
            "vs/base/worker/workerMain.js",
        ] {
            assert!(!monaco_asset(path).unwrap().0.is_empty());
        }
    }
}
