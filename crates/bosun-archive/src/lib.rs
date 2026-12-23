//! Local archive jobs. The ZIP backend never extracts using archive-supplied
//! filesystem paths without checking them, or edits the input stream in place.

use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Mutex,
    },
    time::SystemTime,
};

use anyhow::{ensure, Context, Result};
use tempfile::{NamedTempFile, TempDir};
mod scratch;
pub use scratch::{Scratch, clean_stale_scratch};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

mod formats;
mod seven;
mod streams;
#[cfg(windows)]
mod system;
pub use formats::{Compression, Format};
mod volumes;
pub use volumes::{first_volume, is_volume};

const MAX_ENTRIES: usize = 200_000;
const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const PREVIEW_BYTES: u64 = 256 * 1024;
static EDIT: Mutex<()> = Mutex::new(());

#[derive(Default)]
pub struct Job {
    expected: AtomicU64,
    items: AtomicU64,
    cancelled: AtomicBool,
    paused: AtomicBool,
    bytes: AtomicU64,
}

impl Job {
    pub fn expected(&self) -> (u64, u64) {
        (self.expected.load(Relaxed), self.items.load(Relaxed))
    }

    fn estimate(&self, lengths: impl Iterator<Item = u64>) {
        let (bytes, count) = lengths.fold((self.bytes(), 0), |(sum, n), len| {
            (sum.saturating_add(len), n + 1)
        });
        self.expected.store(bytes, Relaxed);
        self.items.store(count, Relaxed);
    }
    pub fn pause(&self, paused: bool) {
        self.paused.store(paused, Relaxed);
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Relaxed)
    }

    fn check(&self) -> Result<()> {
        while self.paused() && !self.cancelled() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        ensure!(!self.cancelled.load(Relaxed), "操作已取消");
        Ok(())
    }

    fn copy(
        &self,
        input: &mut (impl Read + ?Sized),
        output: &mut (impl Write + ?Sized),
        expected: u64,
    ) -> Result<()> {
        ensure!(
            expected <= MAX_BYTES.saturating_sub(self.bytes()),
            "超过单次操作的展开大小上限"
        );
        let mut actual = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            self.check()?;
            let count = input.read(&mut buffer)?;
            if count == 0 {
                ensure!(actual == expected, "实际大小与目录记录不符");
                return Ok(());
            }
            actual += count as u64;
            ensure!(actual <= expected, "实际大小超过目录记录");
            output.write_all(&buffer[..count])?;
            self.bytes.fetch_add(count as u64, Relaxed);
        }
    }
}

struct JobReader<'a> {
    file: File,
    job: &'a Job,
}

impl Read for JobReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.job.check().map_err(io::Error::other)?;
        self.file.read(buf)
    }
}

impl Seek for JobReader<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

pub fn is_zip_name(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}

fn stamp(meta: &Metadata) -> Result<Stamp> {
    Ok(Stamp {
        len: meta.len(),
        modified: meta.modified()?,
        created: meta.created().ok(),
    })
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn file_stamp(path: &Path) -> Result<Stamp> {
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("无法访问 {}", path.display()))?;
    ensure!(
        meta.is_file() && !is_link(&meta),
        "不支持非普通文件：{}",
        path.display()
    );
    stamp(&meta)
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub link: bool,
    pub encrypted: bool,
    pub size: u64,
    pub compressed: u64,
    pub method: String,
}

#[derive(Debug)]
pub struct Listing {
    path: PathBuf,
    joined: Option<(NamedTempFile, u64)>,
    stamp: Stamp,
    entries: Vec<Entry>,
    editable: bool,
    format: Format,
}

impl Listing {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    pub fn can_edit(&self) -> bool {
        self.editable
    }

    pub fn volume_count(&self) -> Option<u64> {
        self.joined.as_ref().map(|(_, count)| *count)
    }

    pub fn can_recycle_source(&self) -> bool {
        self.joined.is_none() && file_stamp(self.path()).is_ok_and(|stamp| stamp == self.stamp)
    }

    pub fn format(&self) -> Format {
        self.format
    }

    fn data_path(&self) -> &Path {
        self.joined
            .as_ref()
            .map_or(&self.path, |(file, _)| file.path())
    }

    fn open<'a>(&self, job: &'a Job) -> Result<ZipArchive<JobReader<'a>>> {
        let (file, current) = open_zip(self.data_path(), job)?;
        ensure!(current == self.stamp, "压缩包已从外部修改，请重新读取");
        Ok(file)
    }
}

fn open_zip<'a>(path: &Path, job: &'a Job) -> Result<(ZipArchive<JobReader<'a>>, Stamp)> {
    job.check()?;
    let expected = file_stamp(path)?;
    let file = File::open(path)?;
    ensure!(
        stamp(&file.metadata()?)? == expected,
        "压缩包在打开过程中发生变化"
    );
    let zip = ZipArchive::new(JobReader { file, job }).context("无法读取 ZIP 压缩包")?;
    ensure!(zip.len() <= MAX_ENTRIES, "压缩包超过 {MAX_ENTRIES} 项");
    Ok((zip, expected))
}

// zip 4 indexes by decoded name. Compare with the physical directory so an
// archive cannot silently lose a duplicate entry during an edit.
fn directory_records(file: JobReader<'_>, offset: u64, expected: usize, job: &Job) -> Result<bool> {
    let mut file = BufReader::new(file);
    file.seek(SeekFrom::Start(offset))?;
    let mut count = 0;
    loop {
        job.check()?;
        let mut signature = [0; 4];
        file.read_exact(&mut signature)?;
        if signature != *b"PK\x01\x02" {
            ensure!(count == expected, "ZIP 目录含重复条目或条目数量不一致");
            ensure!(
                matches!(&signature, b"PK\x05\x06" | b"PK\x06\x06" | b"PK\x05\x05"),
                "ZIP 中央目录尾部无效"
            );
            return Ok(signature != *b"PK\x05\x05");
        }
        count += 1;
        ensure!(count <= expected, "ZIP 目录含重复条目");
        let mut header = [0; 42];
        file.read_exact(&mut header)?;
        let len = [24, 26, 28]
            .into_iter()
            .map(|i| u16::from_le_bytes([header[i], header[i + 1]]) as i64)
            .sum();
        file.seek_relative(len)?;
    }
}

fn editable_entry<R: Read>(file: &zip::read::ZipFile<'_, R>) -> bool {
    let Ok(name) = file.name() else { return false };
    !file.is_symlink() && file.name_raw() == name.as_bytes() && file.comment().is_empty()
        // ZIP64 sizes are regenerated by the writer. Other extra fields may
        // carry timestamps, attributes, or encoding data we cannot preserve.
        && file.extra_data().is_none_or(|extra| {
            let mut rest = extra.as_slice();
            while !rest.is_empty() {
                let Some((header, data)) = rest.split_at_checked(4) else { return false };
                let len = u16::from_le_bytes([header[2], header[3]]) as usize;
                let aes = file.encrypted() && header[..2] == [1, 0x99] && len == 7;
                if (!aes && header[..2] != [1, 0]) || len > data.len() { return false; }
                rest = &data[len..];
            }
            true
        })
}

pub fn list(path: &Path, job: &Job) -> Result<Listing> {
    list_with_password(path, "", job)
}

pub fn list_with_password(path: &Path, password: &str, job: &Job) -> Result<Listing> {
    ensure!(path.is_absolute(), "请输入压缩包的绝对路径");
    job.check()?;
    if is_volume(path) {
        let joined = volumes::join(path, job)?;
        let mut listing = list_file(joined.0.path(), &path.with_extension(""), password, job)
            .context("无法读取分卷，请检查末卷是否完整及密码是否正确")?;
        listing.path = path.to_owned();
        listing.joined = Some(joined);
        listing.editable = false;
        return Ok(listing);
    }
    list_file(path, path, password, job)
}

fn list_file(path: &Path, original: &Path, password: &str, job: &Job) -> Result<Listing> {
    let stamp = file_stamp(path)?;
    if let Some(format @ (Format::Tar(_) | Format::Stream(_) | Format::System(_))) =
        Format::from_path(original)
    {
        return streams::list(path, original, stamp, format, job);
    }
    let mut signature = [0; 6];
    File::open(path)?.read_exact(&mut signature)?;
    if signature == seven::SIGNATURE {
        return seven::list(path, stamp, password, job);
    }
    let (mut zip, stamp) = open_zip(path, job)?;
    let mut entries = Vec::with_capacity(zip.len());
    let mut editable = is_zip_name(original) && zip.offset() == 0;
    for index in 0..zip.len() {
        job.check()?;
        let file = zip.by_index_raw(index)?;
        editable &= editable_entry(&file);
        entries.push(Entry {
            name: file.name()?.into_owned(),
            directory: file.is_dir(),
            link: file.is_symlink(),
            encrypted: file.encrypted(),
            size: file.size(),
            compressed: file.compressed_size(),
            method: format!("{:?}", file.compression()),
        });
    }
    let offset = zip.central_directory_start();
    editable &= directory_records(zip.into_inner(), offset, entries.len(), job)?;
    Ok(Listing {
        path: path.to_owned(),
        joined: None,
        stamp,
        entries,
        editable,
        format: Format::Zip,
    })
}

fn safe_components(name: &str) -> Result<Vec<&str>> {
    let name = name.strip_suffix(['/', '\\']).unwrap_or(name);
    let parts: Vec<_> = name.split(['/', '\\']).collect();
    for part in &parts {
        let device = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let numbered_device = ["COM", "LPT"].iter().any(|prefix| {
            device.strip_prefix(prefix).is_some_and(|end| {
                matches!(
                    end,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        ensure!(
            !part.is_empty()
                && !part.ends_with([' ', '.'])
                && !part
                    .chars()
                    .any(|ch| ch.is_control() || ":<>\"|?*".contains(ch))
                && !matches!(
                    device.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !numbered_device,
            "Windows 下无法安全使用的路径：{name}"
        );
    }
    Ok(parts)
}

fn output_path(path: &Path) -> Result<(PathBuf, PathBuf)> {
    ensure!(path.is_absolute(), "请输入输出的绝对路径");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("缺少输出名称")?;
    ensure!(safe_components(name)?.len() == 1, "输出名称无效");
    let parent =
        fs::canonicalize(path.parent().context("缺少输出父目录")?).context("输出父目录不存在")?;
    ensure!(parent.is_dir(), "输出父路径不是目录");
    Ok((parent.join(name), parent))
}

fn reader<'a, R: Read + Seek>(
    zip: &'a mut ZipArchive<R>,
    index: usize,
    password: &str,
) -> Result<zip::read::ZipFile<'a, R>> {
    let encrypted = zip.by_index_raw(index)?.encrypted();
    if encrypted {
        ensure!(!password.is_empty(), "该条目需要密码");
        Ok(zip
            .by_index_decrypt(index, password.as_bytes())
            .context("无法使用该密码读取条目")?)
    } else {
        Ok(zip.by_index(index)?)
    }
}

pub struct Preview {
    pub name: String,
    pub text: String,
}

fn read_files(
    list: &Listing,
    indices: impl IntoIterator<Item = usize>,
    password: &str,
    job: &Job,
    mut visit: impl FnMut(usize, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    match list.format {
        Format::SevenZip => seven::read_files(list, indices, password, job, visit),
        Format::Zip => {
            let mut zip = list.open(job)?;
            for index in indices {
                job.check()?;
                visit(index, &mut reader(&mut zip, index, password)?)
                    .with_context(|| format!("读取失败：{}", list.entries[index].name))?;
            }
            Ok(())
        }
        _ => streams::read_files(list, indices, job, visit),
    }
}

pub fn preview(list: &Listing, index: usize, password: &str, job: &Job) -> Result<Preview> {
    let entry = list.entries.get(index).context("条目不存在")?;
    ensure!(
        !entry.directory && !entry.link && entry.size <= PREVIEW_BYTES,
        "首版文本预览仅支持不超过 256 KiB 的普通文件"
    );
    let mut data = Vec::new();
    read_files(list, [index], password, job, |_, input| {
        job.copy(input, &mut data, entry.size)
    })?;
    let text = decode_text(&data)?;
    Ok(Preview {
        name: entry.name.clone(),
        text,
    })
}

fn decode_text(data: &[u8]) -> Result<String> {
    use encoding_rs::{Encoding, GB18030, UTF_8};
    let (encoding, skip) = Encoding::for_bom(data).unwrap_or_else(|| {
        (
            if std::str::from_utf8(data).is_ok() {
                UTF_8
            } else {
                GB18030
            },
            0,
        )
    });
    let text = encoding
        .decode_without_bom_handling_and_without_replacement(&data[skip..])
        .context("无法识别文本编码")?;
    ensure!(
        !text.chars().any(|c| c.is_control() && !c.is_whitespace()),
        "此条目不是文本"
    );
    Ok(text.into_owned())
}

pub fn test(list: &Listing, password: &str, job: &Job) -> Result<usize> {
    job.estimate(list.entries.iter().map(|e| e.size));
    let ids = list
        .entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| (!entry.directory).then_some(index));
    read_files(list, ids, password, job, |index, input| {
        job.copy(input, &mut io::sink(), list.entries[index].size)
    })?;
    Ok(list.entries.len())
}

#[cfg(windows)]
fn move_new_directory(from: &Path, dest: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::PCWSTR,
        Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS},
    };
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let dest = wide(dest);
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(dest.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }?;
    Ok(())
}

#[cfg(not(windows))]
fn move_new_directory(from: &Path, dest: &Path) -> Result<()> {
    ensure!(!dest.exists(), "目标目录已存在");
    Ok(fs::rename(from, dest)?)
}

pub fn extract(
    list: &Listing,
    indices: &[usize],
    dest: &Path,
    password: &str,
    job: &Job,
) -> Result<usize> {
    let (dest, parent) = output_path(dest)?;
    ensure!(!dest.exists(), "目标已存在，请选择一个新的解压目录");
    let wanted: Vec<_> = if indices.is_empty() {
        (0..list.entries.len()).collect()
    } else {
        indices.to_vec()
    };
    let staging = TempDir::new_in(&parent)?;
    job.estimate(
        wanted
            .iter()
            .filter_map(|i| list.entries.get(*i))
            .map(|e| e.size),
    );
    let mut paths = BTreeMap::<String, (String, bool, bool)>::new();
    let mut files = BTreeMap::new();
    for index in &wanted {
        job.check()?;
        let entry = list.entries.get(*index).context("条目不存在")?;
        ensure!(!entry.link, "不解压链接条目：{}", entry.name);
        let parts = safe_components(&entry.name)?;
        let mut path = staging.path().to_owned();
        let mut relative = String::new();
        for (position, part) in parts.iter().enumerate() {
            path.push(part);
            if !relative.is_empty() {
                relative.push('/');
            }
            relative.push_str(part);
            let last = position + 1 == parts.len();
            let directory = !last || entry.directory;
            let key = relative.to_lowercase();
            let first_visit = !paths.contains_key(&key);
            let known = paths
                .entry(key)
                .or_insert_with(|| (relative.clone(), directory, false));
            ensure!(
                known.0 == relative && known.1 == directory && !(last && known.2),
                "压缩包内存在冲突路径：{relative}"
            );
            known.2 |= last;
            if directory && first_visit {
                fs::create_dir(&path)?;
            }
        }
        if !entry.directory {
            files.insert(*index, path);
        }
    }
    read_files(
        list,
        files.keys().copied(),
        password,
        job,
        |index, input| {
            job.copy(
                input,
                &mut File::create_new(&files[&index])?,
                list.entries[index].size,
            )
        },
    )?;
    job.check()?;
    move_new_directory(staging.path(), &dest).context("无法提交解压结果；目标必须是新目录")?;
    Ok(wanted.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Here,
    Smart,
    Separate,
}

/// Keep an existing sibling intact, including when it is a dangling link.
pub fn available_path(path: &Path, directory: bool) -> Result<PathBuf> {
    let name = path.file_name().context("缺少输出名称")?;
    let mut candidate = path.to_owned();
    for n in 2..=10002 {
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        let mut next = if directory {
            name
        } else {
            path.file_stem().unwrap_or(name)
        }
        .to_owned();
        next.push(format!(" ({n})"));
        if !directory {
            if let Some(extension) = path.extension() {
                next.push(".");
                next.push(extension);
            }
        }
        candidate = path.with_file_name(next);
    }
    anyhow::bail!("同名项目过多，请选择其他输出位置")
}

/// Extract into an existing folder without ever following its existing children.
/// Decode completely before publishing top-level entries, never merge trees.
pub fn extract_to_folder(
    list: &Listing,
    folder: &Path,
    mode: Destination,
    password: &str,
    job: &Job,
) -> Result<usize> {
    extract_selection_to_folder(list, &[], folder, mode, password, job)
}

pub fn extract_selection_to_folder(
    list: &Listing,
    indices: &[usize],
    folder: &Path,
    mode: Destination,
    password: &str,
    job: &Job,
) -> Result<usize> {
    let folder = fs::canonicalize(folder)?;
    ensure!(folder.is_dir(), "目标不是目录");
    ensure!(!list.entries.is_empty(), "压缩包为空");
    let staging = TempDir::new_in(&folder)?;
    let tree = staging.path().join("contents");
    let count = extract(list, indices, &tree, password, job)?;
    let children = fs::read_dir(&tree)?.collect::<io::Result<Vec<_>>>()?;
    job.check()?;
    if mode == Destination::Separate || (mode == Destination::Smart && children.len() > 1) {
        let archive = if list.joined.is_some() {
            list.path.with_extension("")
        } else {
            list.path.clone()
        };
        let stem = Format::stem(&archive);
        let name = stem
            .file_name()
            .and_then(|s| s.to_str())
            .context("无效的压缩包名称")?;
        ensure!(safe_components(name)?.len() == 1, "解压目录名无效");
        move_new_directory(&tree, &available_path(&folder.join(name), true)?)?;
    } else {
        let mut published = Vec::new();
        for child in children {
            let publish = || -> Result<PathBuf> {
                let dest =
                    available_path(&folder.join(child.file_name()), child.file_type()?.is_dir())?;
                move_new_directory(&child.path(), &dest)?;
                Ok(dest)
            };
            match publish() {
                Ok(path) => published.push((path, child.path())),
                Err(error) => {
                    for (dest, source) in published.into_iter().rev() {
                        let _ = move_new_directory(&dest, &source);
                    }
                    return Err(error.context("无法提交解压结果，已保留原压缩包"));
                }
            }
        }
    }
    Ok(count)
}

pub struct CreateOptions<'a> {
    pub compression: Compression,
    pub level: u8,
    pub password: &'a str,
    pub encrypt_names: bool,
    pub volume_bytes: Option<u64>,
}

impl Default for CreateOptions<'_> {
    fn default() -> Self {
        Self {
            compression: Compression::Deflate,
            level: 6,
            password: "",
            encrypt_names: false,
            volume_bytes: None,
        }
    }
}

struct Source {
    name: String,
    path: PathBuf,
    file: Option<Stamp>,
}

fn gather(path: &Path, name: String, sources: &mut Vec<Source>, job: &Job) -> Result<()> {
    job.check()?;
    ensure!(sources.len() < MAX_ENTRIES, "输入超过 {MAX_ENTRIES} 项");
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("无法读取 {}", path.display()))?;
    ensure!(
        !is_link(&meta),
        "不打包符号链接或重解析点：{}",
        path.display()
    );
    let file = if meta.is_file() {
        Some(stamp(&meta)?)
    } else {
        ensure!(meta.is_dir(), "不支持特殊文件：{}", path.display());
        None
    };
    sources.push(Source {
        name: name.clone(),
        path: path.to_owned(),
        file,
    });
    if file.is_none() {
        let mut children: Vec<_> = fs::read_dir(path)?.collect::<io::Result<_>>()?;
        children.sort_by_key(|child| child.file_name());
        for child in children {
            let child_name = child.file_name();
            let child_name = child_name.to_str().context("存在不能编码的文件名")?;
            ensure!(safe_components(child_name)?.len() == 1, "源文件名称无效");
            gather(&child.path(), format!("{name}/{child_name}"), sources, job)?;
        }
    }
    Ok(())
}

fn sources(paths: &[PathBuf], prefix: &str, forbidden: &Path, job: &Job) -> Result<Vec<Source>> {
    ensure!(!paths.is_empty(), "请选择要打包的文件或文件夹");
    let mut result = Vec::new();
    for path in paths {
        ensure!(path.is_absolute(), "源路径必须为绝对路径");
        let normalized = fs::canonicalize(path)?;
        ensure!(normalized != forbidden, "不能把压缩包添加到自己");
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("源路径没有可用名称")?;
        ensure!(safe_components(name)?.len() == 1, "源文件名称无效");
        gather(path, format!("{prefix}{name}"), &mut result, job)?;
    }
    ensure!(
        !result.iter().any(|source| source.file.is_some()
            && fs::canonicalize(&source.path).is_ok_and(|path| path == forbidden)),
        "源目录包含正在编辑的压缩包"
    );
    Ok(result)
}

// 只给本次添加的顶层项目编号。目录及其子项一起改名，保留隐式目录和原有文件。
fn additions_for(
    list: &Listing,
    paths: &[PathBuf],
    prefix: &str,
    dest: &Path,
    job: &Job,
) -> Result<Vec<Source>> {
    let mut used = std::collections::HashSet::new();
    for entry in &list.entries {
        let normalized = safe_components(&entry.name)?.join("/");
        if let Some(rest) = normalized.strip_prefix(prefix) {
            used.insert(rest.split('/').next().unwrap_or_default().to_lowercase());
        }
    }
    let mut result = Vec::new();
    for path in paths {
        job.check()?;
        let mut group = sources(std::slice::from_ref(path), prefix, dest, job)?;
        ensure!(result.len() + group.len() <= MAX_ENTRIES, "添加项目过多");
        let original = group[0].name[prefix.len()..].to_owned();
        let (stem, suffix) = if group[0].file.is_some() {
            let stem = Path::new(&original)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&original);
            (stem, &original[stem.len()..])
        } else {
            (original.as_str(), "")
        };
        let mut name = original.clone();
        let mut n = 1;
        while !used.insert(name.to_lowercase()) {
            job.check()?;
            n += 1;
            name = format!("{stem} ({n}){suffix}");
        }
        if name != original {
            for item in &mut group {
                item.name
                    .replace_range(prefix.len()..prefix.len() + original.len(), &name);
            }
        }
        result.extend(group);
    }
    ensure!(!result.is_empty(), "请选择要添加的文件或文件夹");
    Ok(result)
}

fn unique<'a>(names: impl IntoIterator<Item = (&'a str, bool)>) -> Result<()> {
    let mut known = BTreeMap::<String, (String, bool, bool)>::new();
    for (name, directory) in names {
        let parts = safe_components(name)?;
        let mut relative = String::new();
        for (position, part) in parts.iter().enumerate() {
            if !relative.is_empty() {
                relative.push('/');
            }
            relative.push_str(part);
            let last = position + 1 == parts.len();
            let directory = !last || directory;
            let record = known
                .entry(relative.to_lowercase())
                .or_insert_with(|| (relative.clone(), directory, false));
            ensure!(
                record.0 == relative && record.1 == directory && !(last && record.2),
                "包内名称冲突：{relative}"
            );
            record.2 |= last;
        }
    }
    Ok(())
}

fn write_source(
    zip: &mut ZipWriter<&mut File>,
    src: &Source,
    name: &str,
    settings: &CreateOptions<'_>,
    job: &Job,
) -> Result<()> {
    let method = match settings.compression {
        Compression::Store => CompressionMethod::Stored,
        Compression::Deflate => CompressionMethod::Deflated,
        Compression::Bzip2 => CompressionMethod::Bzip2,
        Compression::Ppmd => CompressionMethod::Ppmd,
        Compression::Zstd => CompressionMethod::Zstd,
        Compression::Lzma2 => CompressionMethod::Xz,
        _ => anyhow::bail!("ZIP 不支持该压缩算法"),
    };
    if let Some(expected) = src.file {
        ensure!(
            file_stamp(&src.path)? == expected,
            "源文件已变化：{}",
            src.path.display()
        );
        let mut options = zip::write::FileOptions::<()>::default()
            .compression_method(method)
            .compression_level(
                settings
                    .compression
                    .has_level()
                    .then_some(settings.level.into()),
            )
            .large_file(expected.len >= 0xff00_0000);
        if !settings.password.is_empty() {
            options = options.with_aes_encryption(zip::AesMode::Aes256, settings.password);
        }
        zip.start_file(name, options)?;
        job.copy(&mut File::open(&src.path)?, zip, expected.len)?;
        ensure!(
            file_stamp(&src.path)? == expected,
            "源文件已变化：{}",
            src.path.display()
        );
    } else {
        job.check()?;
        zip.add_directory(format!("{name}/"), SimpleFileOptions::default())?;
    }
    Ok(())
}

fn check_output(
    file: &NamedTempFile,
    count: usize,
    verify: &[usize],
    password: &str,
    job: &Job,
) -> Result<()> {
    file.as_file().sync_all()?;
    let mut zip = ZipArchive::new(file.reopen()?)?;
    ensure!(zip.len() == count, "输出的条目总数不符");
    let verify_job = Job::default();
    // Re-read changed entries; the rest of an edited archive is raw-copied.
    for index in verify {
        job.check()?;
        let mut entry = reader(&mut zip, *index, password)?;
        let expected = entry.size();
        let mut checked = 0;
        let mut buffer = [0; 64 * 1024];
        loop {
            job.check()?;
            let bytes = entry.read(&mut buffer)?;
            if bytes == 0 {
                break;
            }
            checked += bytes as u64;
            ensure!(
                checked <= expected && verify_job.bytes() <= MAX_BYTES - bytes as u64,
                "输出校验超出大小上限"
            );
            verify_job.bytes.fetch_add(bytes as u64, Relaxed);
        }
        ensure!(checked == expected, "输出条目的大小不符");
    }
    Ok(())
}

pub fn create(
    paths: &[PathBuf],
    dest: &Path,
    compression: Compression,
    job: &Job,
) -> Result<usize> {
    create_with_options(
        paths,
        dest,
        &CreateOptions {
            compression,
            ..Default::default()
        },
        job,
    )
}

pub fn create_with_options(
    paths: &[PathBuf],
    dest: &Path,
    options: &CreateOptions<'_>,
    job: &Job,
) -> Result<usize> {
    ensure!((1..=9).contains(&options.level), "压缩等级应为 1 至 9");
    ensure!(options.volume_bytes != Some(0), "分卷大小必须大于零");
    let format = Format::output_format(dest).context("请使用新建菜单中的压缩格式扩展名")?;
    ensure!(
        format.can_encrypt(options.compression) || options.password.is_empty(),
        "该格式和算法组合不支持密码加密"
    );
    ensure!(
        format.methods().contains(&options.compression),
        "该格式不支持所选压缩算法"
    );
    if matches!(format, Format::Tar(_) | Format::Stream(_)) {
        ensure!(
            format.default_method() == options.compression,
            "压缩算法与输出扩展名不一致"
        );
    }
    ensure!(
        !options.encrypt_names || (format == Format::SevenZip && !options.password.is_empty()),
        "加密文件名需要选择 7z 并填写密码"
    );
    let (dest, parent) = output_path(dest)?;
    ensure!(!dest.exists(), "目标文件已存在");
    let sources = sources(paths, "", &dest, job)?;
    job.estimate(sources.iter().map(|s| s.file.map_or(0, |stamp| stamp.len)));
    unique(
        sources
            .iter()
            .map(|source| (source.name.as_str(), source.file.is_none())),
    )?;
    let mut staging = NamedTempFile::new_in(parent)?;
    if format == Format::SevenZip {
        seven::write(&mut staging, &sources, options, job)?;
    } else if format == Format::Zip {
        let mut zip = ZipWriter::new(staging.as_file_mut());
        for src in &sources {
            write_source(&mut zip, src, &src.name, options, job)?;
        }
        zip.finish()?;
    } else {
        streams::write(&mut staging, &sources, format, options.level, job)?;
    }
    if format == Format::Zip {
        check_output(
            &staging,
            sources.len(),
            &(0..sources.len()).collect::<Vec<_>>(),
            options.password,
            job,
        )?;
    } else {
        let checked = list_file(staging.path(), &dest, options.password, job)?;
        ensure!(checked.entries.len() == sources.len(), "输出的条目总数不符");
        let verify = Job::default();
        read_files(
            &checked,
            checked
                .entries
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| (!entry.directory).then_some(index)),
            options.password,
            job,
            |index, input| verify.copy(input, &mut io::sink(), checked.entries[index].size),
        )?;
    }
    job.check()?;
    if let Some(size) = options.volume_bytes {
        volumes::publish(staging, &dest, size, job)?;
    } else {
        staging
            .persist_noclobber(dest)
            .context("无法提交新压缩包")?;
    }
    Ok(sources.len())
}

pub enum Edit {
    Add(Vec<PathBuf>),
    AddAt {
        paths: Vec<PathBuf>,
        directory: String,
    },
    Remove(Vec<usize>),
    Delete(usize),
    Rename {
        index: usize,
        name: String,
    },
    Replace {
        index: usize,
        source: PathBuf,
    },
}

pub fn edit(list: &Listing, operation: Edit, job: &Job) -> Result<PathBuf> {
    edit_with_password(list, operation, "", job)
}

pub fn edit_with_password(
    list: &Listing,
    operation: Edit,
    password: &str,
    job: &Job,
) -> Result<PathBuf> {
    ensure!(list.can_edit(), "此压缩包仅支持读取");
    let encrypted = list.entries.iter().any(|e| e.encrypted);
    let password = if encrypted {
        ensure!(!password.is_empty(), "修改加密包需要原密码");
        password
    } else {
        ""
    };
    let (dest, parent) = output_path(list.path())?;
    let seven = list.format == Format::SevenZip;
    ensure!(seven || list.format == Format::Zip, "不支持修改此格式");
    let mut names: Vec<_> = list
        .entries
        .iter()
        .map(|entry| Some(entry.name.clone()))
        .collect();
    let mut additions = Vec::new();
    let mut replace = None;
    match operation {
        Edit::Add(paths) => additions = additions_for(list, &paths, "", &dest, job)?,
        Edit::AddAt { paths, directory } => {
            let prefix = format!("{}/", safe_components(&directory)?.join("/"));
            additions = additions_for(list, &paths, &prefix, &dest, job)?;
        }
        Edit::Remove(indices) => {
            ensure!(!indices.is_empty(), "请选择要删除的条目");
            for index in indices {
                *names.get_mut(index).context("条目不存在")? = None;
            }
        }
        Edit::Replace { index, source } => {
            let entry = list.entries.get(index).context("条目不存在")?;
            ensure!(!entry.directory, "目前只能替换文件条目");
            let mut files = sources(&[source], "", &dest, job)?;
            ensure!(
                files.len() == 1 && files[0].file.is_some(),
                "请选择一个普通文件"
            );
            replace = files.pop().map(|source| (index, source));
        }
        Edit::Delete(index) | Edit::Rename { index, .. } => {
            let entry = list.entries.get(index).context("条目不存在")?;
            let old = safe_components(&entry.name)?.join("/");
            let new = if let Edit::Rename { name, .. } = operation {
                Some(safe_components(&name)?.join("/"))
            } else {
                None
            };
            let descendants = format!("{old}/");
            for (candidate, result) in list.entries.iter().zip(&mut names) {
                let path = safe_components(&candidate.name)?.join("/");
                if path == old || entry.directory && path.starts_with(&descendants) {
                    *result = new.as_ref().map(|new| {
                        format!(
                            "{new}{}{}",
                            &path[old.len()..],
                            if candidate.directory { "/" } else { "" }
                        )
                    });
                }
            }
        }
    }
    unique(
        names
            .iter()
            .zip(&list.entries)
            .filter_map(|(name, entry)| name.as_deref().map(|name| (name, entry.directory)))
            .chain(
                additions
                    .iter()
                    .map(|src| (src.name.as_str(), src.file.is_none())),
            ),
    )?;
    let mut staging = NamedTempFile::new_in(&parent)?;
    let mut count = 0;
    let mut verify = Vec::new();
    if seven || encrypted {
        // 加密包完整读取（包括将要删除的条目），避免错误密码或混合密码导致数据丢失。
        let private;
        let local;
        let tree = if encrypted {
            private = Scratch::new()?;
            private.path()
        } else {
            local = TempDir::new_in(&parent)?;
            local.path()
        }.join("tree");
        extract(list, &[], &tree, password, job)?;
        let mut files = Vec::new();
        for (index, name) in names.into_iter().enumerate() {
            let Some(name) = name else { continue };
            let entry = &list.entries[index];
            let path = safe_components(&entry.name)?
                .iter()
                .fold(tree.clone(), |base, part| base.join(part));
            let name = safe_components(&name)?.join("/");
            let source = if replace.as_ref().is_some_and(|(i, _)| *i == index) {
                let (_, mut source) = replace.take().unwrap();
                source.name = name;
                source
            } else {
                Source {
                    name,
                    file: (!entry.directory).then(|| file_stamp(&path)).transpose()?,
                    path,
                }
            };
            files.push(source);
        }
        files.extend(additions);
        ensure!(!files.is_empty(), "不能移除全部条目");
        if encrypted {
            ensure!(
                files.iter().any(|s| s.file.is_some_and(|f| f.len > 0)),
                "加密包至少保留一个非空文件"
            );
        }
        if seven {
            seven::write(
                &mut staging,
                &files,
                &CreateOptions {
                    compression: Compression::Lzma2,
                    password,
                    encrypt_names: encrypted,
                    ..Default::default()
                },
                job,
            )?;
            staging.as_file().sync_all()?;
            let rewritten =
                seven::list(staging.path(), file_stamp(staging.path())?, password, job)?;
            ensure!(
                rewritten.entries.len() == files.len(),
                "7z 重建后条目数不一致"
            );
            ensure!(
                !encrypted
                    || rewritten
                        .entries
                        .iter()
                        .all(|e| e.directory || e.size == 0 || e.encrypted),
                "7z 输出加密校验失败"
            );
            test(&rewritten, password, job)?;
        } else {
            let mut writer = ZipWriter::new(staging.as_file_mut());
            writer.set_raw_comment(list.open(job)?.comment().into())?;
            let options = CreateOptions {
                password,
                compression: Compression::Deflate,
                ..Default::default()
            };
            for src in &files {
                write_source(&mut writer, src, &src.name, &options, job)?;
                if src.file.is_some() {
                    verify.push(count);
                }
                count += 1;
            }
            writer.finish()?;
            let mut output = ZipArchive::new(staging.reopen()?)?;
            for &index in &verify {
                ensure!(
                    output.by_index_raw(index)?.encrypted(),
                    "ZIP 输出加密校验失败"
                );
            }
        }
    } else {
        let mut input = list.open(job)?;
        let mut writer = ZipWriter::new(staging.as_file_mut());
        writer.set_raw_comment(input.comment().into())?;
        for (index, name) in names.into_iter().enumerate() {
            let Some(name) = name else { continue };
            job.check()?;
            if let Some((_, src)) = replace.as_ref().filter(|(i, _)| *i == index) {
                write_source(&mut writer, src, &name, &CreateOptions::default(), job)?;
                verify.push(count);
            } else {
                let file = input.by_index_raw(index)?;
                ensure!(
                    editable_entry(&file),
                    "此包含有暂不能保真的条目元数据：{}；未修改原包",
                    file.name()?
                );
                writer.raw_copy_file_rename(file, name)?;
            }
            count += 1;
        }
        for src in &additions {
            write_source(&mut writer, src, &src.name, &CreateOptions::default(), job)?;
            verify.push(count);
            count += 1;
        }
        writer.finish()?;
    }
    if !seven {
        check_output(&staging, count, &verify, password, job)?;
    }
    ensure!(file_stamp(&dest)? == list.stamp, "原包已变化，未执行修改");
    let backup = tempfile::Builder::new()
        .prefix(".bosun-archive-backup-")
        .suffix(if seven { ".7z" } else { ".zip" })
        .tempfile_in(&parent)?;
    // Copy instead of hard-linking so a process that already has the original
    // open cannot later modify the saved backup through that handle.
    {
        let mut file = File::open(&dest)?;
        let mut output = backup.reopen()?;
        let mut buffer = [0; 64 * 1024];
        loop {
            job.check()?;
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            output.write_all(&buffer[..count])?;
        }
        output.sync_all()?;
    }
    job.check()?;
    // Don't hold the commit lock while a copy can pause. Only the final
    // stamp check and publication need to exclude other Bosun writers.
    let _writer = EDIT.lock().map_err(|_| anyhow::anyhow!("压缩包提交异常"))?;
    ensure!(file_stamp(&dest)? == list.stamp, "原包已变化，未执行修改");
    let (_, backup_path) = backup.keep()?;
    staging
        .persist(&dest)
        .with_context(|| format!("提交失败，备份保留在 {}", backup_path.display()))?;
    Ok(backup_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_extract_preserves_siblings_and_groups_multiple_roots() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        fs::write(&a, "original")?;
        fs::write(&b, "other")?;
        let job = Job::default();
        let archive = root.join("one.zip");
        create(
            std::slice::from_ref(&a),
            &archive,
            Compression::Deflate,
            &job,
        )?;
        fs::write(&a, "keep")?;
        let one = list(&archive, &job)?;
        extract_to_folder(&one, root, Destination::Smart, "", &job)?;
        assert_eq!(fs::read_to_string(&a)?, "keep");
        assert_eq!(fs::read_to_string(root.join("a (2).txt"))?, "original");
        extract_to_folder(&one, root, Destination::Separate, "", &job)?;
        assert_eq!(fs::read_to_string(root.join("one/a.txt"))?, "original");
        let archive = root.join("many.tar.gz");
        create(&[a, b], &archive, Compression::Deflate, &job)?;
        fs::create_dir(root.join("many"))?;
        let many = list(&archive, &job)?;
        extract_to_folder(&many, root, Destination::Smart, "", &job)?;
        assert_eq!(fs::read_to_string(root.join("many (2)/b.txt"))?, "other");
        assert!(fs::read_dir(root.join("many"))?.next().is_none());
        assert!(many.can_recycle_source());
        fs::write(&archive, "changed")?;
        assert!(!many.can_recycle_source());
        Ok(())
    }

    #[test]
    fn tar_volumes_preserve_tree_and_reject_links_and_truncation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let folder = root.join("资料");
        fs::create_dir_all(folder.join("empty"))?;
        fs::write(folder.join("readme.txt"), "archive test")?;
        let archive = root.join("sample.tar.gz");
        let options = CreateOptions {
            volume_bytes: Some(64),
            ..Default::default()
        };
        create_with_options(&[folder], &archive, &options, &Job::default())?;
        let opened = list(&first_volume(&archive), &Job::default())?;
        assert_eq!(opened.format(), Format::Tar(Compression::Deflate));
        let dest = root.join("unpacked");
        extract(&opened, &[], &dest, "", &Job::default())?;
        assert!(dest.join("资料/empty").is_dir());
        assert_eq!(fs::read(dest.join("资料/readme.txt"))?, b"archive test");
        let truncated = root.join("truncated.tgz");
        let mut bytes = fs::read(opened.data_path())?;
        bytes.pop();
        fs::write(&truncated, bytes)?;
        assert!(list(&truncated, &Job::default()).is_err());

        let linked = root.join("linked.tar");
        let mut builder = tar::Builder::new(File::create_new(&linked)?);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        builder.append_link(&mut header, "link", "../unpacked")?;
        builder.finish()?;
        let listing = list(&linked, &Job::default())?;
        let dest = root.join("unsafe");
        assert!(extract(&listing, &[], &dest, "", &Job::default()).is_err());
        assert!(!dest.exists());
        Ok(())
    }

    #[test]
    fn format_matrix_roundtrips() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("文档.txt");
        let text = "Bosun 编码测试\n".repeat(72);
        fs::write(&file, &text)?;
        for format in Format::writable() {
            for &compression in format.methods() {
                if !format.supports_password() && compression != format.default_method() {
                    continue;
                }
                let output = temp
                    .path()
                    .join(format!("文档-{compression:?}.txt.{}", format.extension()));
                let options = CreateOptions {
                    compression,
                    level: 1,
                    ..Default::default()
                };
                create_with_options(
                    std::slice::from_ref(&file),
                    &output,
                    &options,
                    &Job::default(),
                )
                .with_context(|| format!("create {format:?} {compression:?}"))?;
                let opened = list(&output, &Job::default())?;
                assert_eq!(opened.format(), format);
                assert_eq!(preview(&opened, 0, "", &Job::default())?.text, text);
                if format.supports_password() {
                    let encrypted = temp
                        .path()
                        .join(format!("encrypted-{compression:?}.{}", format.extension()));
                    let options = CreateOptions {
                        password: "roundtrip",
                        encrypt_names: format == Format::SevenZip,
                        ..options
                    };
                    let result = create_with_options(
                        std::slice::from_ref(&file),
                        &encrypted,
                        &options,
                        &Job::default(),
                    );
                    if format == Format::SevenZip && compression == Compression::Brotli {
                        assert!(result.is_err() && !encrypted.exists());
                        continue;
                    }
                    result.with_context(|| format!("encrypt {format:?} {compression:?}"))?;
                    let opened = list_with_password(&encrypted, options.password, &Job::default())?;
                    assert_eq!(
                        preview(&opened, 0, options.password, &Job::default())?.text,
                        text
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn encrypted_store_keeps_directory_visible_but_requires_password_for_data() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("docs");
        fs::create_dir(&folder)?;
        fs::write(folder.join("a.txt"), "hello")?;
        fs::write(folder.join("b.txt"), "world")?;
        fs::write(folder.join("empty"), [])?;
        for ext in ["zip", "7z"] {
            let dest = temp.path().join(format!("stored.{ext}"));
            let options = CreateOptions {
                compression: Compression::Store,
                password: "测试123",
                ..Default::default()
            };
            create_with_options(
                std::slice::from_ref(&folder),
                &dest,
                &options,
                &Job::default(),
            )?;
            let archive = list(&dest, &Job::default())?;
            assert_eq!(archive.entries.len(), 4);
            assert!(test(&archive, "", &Job::default()).is_err());
            assert!(test(&archive, "wrong", &Job::default()).is_err());
            let output = temp.path().join(ext);
            extract(&archive, &[], &output, options.password, &Job::default())?;
            assert_eq!(fs::read(output.join("docs/b.txt"))?, b"world");
            assert_eq!(fs::metadata(output.join("docs/empty"))?.len(), 0);
        }
        Ok(())
    }

    #[test]
    fn encrypted_edit_verifies_password_and_preserves_backup() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("data.txt");
        fs::write(&file, "中文")?;
        for ext in ["zip", "7z"] {
            let dest = temp.path().join(format!("encrypted.{ext}"));
            let opts = CreateOptions {
                password: "test-password",
                encrypt_names: ext == "7z",
                ..Default::default()
            };
            create_with_options(std::slice::from_ref(&file), &dest, &opts, &Job::default())?;
            let original = fs::read(&dest)?;
            let listing = list_with_password(&dest, opts.password, &Job::default())?;
            assert!(listing.can_edit(), "{ext}");
            let add = temp.path().join("more.txt");
            fs::write(&add, "more")?;
            let op = || Edit::Add(vec![add.clone()]);
            assert!(edit_with_password(&listing, op(), "wrong", &Job::default()).is_err());
            assert_eq!(fs::read(&dest)?, original);
            let backup = edit_with_password(&listing, op(), opts.password, &Job::default())?;
            assert_eq!(fs::read(backup)?, original);
            let after = list_with_password(&dest, opts.password, &Job::default())?;
            assert!(after.entries.iter().all(|e| e.encrypted));
            assert_eq!(test(&after, opts.password, &Job::default())?, 2);
            assert!(test(&after, "", &Job::default()).is_err());
        }
        Ok(())
    }

    #[test]
    fn add_conflicts_preserve_original_tree() -> Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("docs");
        fs::create_dir(&folder)?;
        fs::write(folder.join("note.txt"), "first")?;
        let dest = root.path().join("docs.zip");
        create(
            std::slice::from_ref(&folder),
            &dest,
            Compression::Deflate,
            &Job::default(),
        )?;
        fs::write(folder.join("note.txt"), "second")?;
        edit(
            &list(&dest, &Job::default())?,
            Edit::Add(vec![folder]),
            &Job::default(),
        )?;
        let updated = list(&dest, &Job::default())?;
        for (path, text) in [("docs/note.txt", "first"), ("docs (2)/note.txt", "second")] {
            let idx = updated.entries.iter().position(|e| e.name == path).unwrap();
            assert_eq!(preview(&updated, idx, "", &Job::default())?.text, text);
        }
        Ok(())
    }

    #[test]
    fn preview_encodings() {
        assert_eq!(decode_text(b"\xff\xfe\x2d\x4e").unwrap(), "中");
        assert_eq!(decode_text(b"\xd6\xd0").unwrap(), "中");
        assert!(decode_text(b"\x00\x01").is_err());
    }

    #[test]
    fn encrypted_volumes_require_password_and_all_parts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("test.txt");
        let text = "Bosun 压缩测试\n".repeat(128);
        fs::write(&file, &text)?;
        for ext in ["zip", "7z"] {
            let dest = temp.path().join(format!("encrypted.{ext}"));
            let opts = CreateOptions {
                password: "测试-123",
                encrypt_names: ext == "7z",
                volume_bytes: Some(64),
                level: 1,
                ..Default::default()
            };
            let create =
                || create_with_options(std::slice::from_ref(&file), &dest, &opts, &Job::default());
            create()?;
            let first = first_volume(&dest);
            let second = dest.with_extension(format!("{ext}.002"));
            let original = fs::read(&first)?;
            assert!(create().is_err());
            assert_eq!(original, fs::read(&first)?);
            if opts.encrypt_names {
                assert!(list(&first, &Job::default()).is_err());
            }
            let archive = list_with_password(&second, opts.password, &Job::default())?;
            assert!(archive.entries[0].encrypted && !archive.can_edit());
            let output = temp.path().join(ext);
            assert!(extract(&archive, &[0], &output, "wrong", &Job::default()).is_err());
            assert!(!output.exists());
            assert_eq!(
                preview(&archive, 0, opts.password, &Job::default())?.text,
                text
            );
            fs::remove_file(second)?;
            assert!(format!(
                "{:#}",
                list_with_password(&first, opts.password, &Job::default()).unwrap_err()
            )
            .contains("第 2 卷"));
        }
        Ok(())
    }

    #[test]
    fn seven_zip_roundtrip_handles_directories_and_empty_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let folder = root.join("资料");
        fs::create_dir(&folder)?;
        fs::write(folder.join("空.txt"), "")?;
        fs::write(folder.join("说明.txt"), "7z 内容")?;
        for (name, compression) in [
            ("compressed", Compression::Deflate),
            ("stored", Compression::Store),
        ] {
            let archive = root.join(format!("{name}.7z"));
            assert_eq!(
                create(
                    std::slice::from_ref(&folder),
                    &archive,
                    compression,
                    &Job::default()
                )?,
                3
            );
            let listing = list(&archive, &Job::default())?;
            assert_eq!(listing.format(), Format::SevenZip);
            assert!(listing.can_edit());
            let index = listing
                .entries()
                .iter()
                .position(|entry| entry.name.ends_with("说明.txt"))
                .unwrap();
            assert_eq!(
                preview(&listing, index, "", &Job::default())?.text,
                "7z 内容"
            );
            assert_eq!(test(&listing, "", &Job::default())?, 3);
            let dest = root.join(name);
            assert_eq!(extract(&listing, &[], &dest, "", &Job::default())?, 3);
            assert_eq!(fs::read_to_string(dest.join("资料/说明.txt"))?, "7z 内容");
            assert_eq!(fs::metadata(dest.join("资料/空.txt"))?.len(), 0);
            let backup = edit(
                &listing,
                Edit::Rename {
                    index,
                    name: "资料/更名.txt".into(),
                },
                &Job::default(),
            )?;
            assert_eq!(
                test(&list(&backup, &Job::default())?, "", &Job::default())?,
                3
            );
            let edited = list(&archive, &Job::default())?;
            assert!(edited.entries().iter().any(|e| e.name == "资料/更名.txt"));
            let extra = root.join("extra.txt");
            fs::write(&extra, b"replacement")?;
            edit(
                &edited,
                Edit::AddAt {
                    paths: vec![extra.clone()],
                    directory: "资料".into(),
                },
                &Job::default(),
            )?;
            let added = list(&archive, &Job::default())?;
            let index = added
                .entries
                .iter()
                .position(|e| e.name == "资料/更名.txt")
                .unwrap();
            edit(
                &added,
                Edit::Replace {
                    index,
                    source: extra,
                },
                &Job::default(),
            )?;
            let changed = list(&archive, &Job::default())?;
            let remove = changed
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| (!e.directory && e.name != "资料/更名.txt").then_some(i))
                .collect();
            edit(&changed, Edit::Remove(remove), &Job::default())?;
            let final_list = list(&archive, &Job::default())?;
            assert_eq!(final_list.entries.len(), 2);
            let out = root.join(format!("final-{name}"));
            extract(&final_list, &[], &out, "", &Job::default())?;
            assert_eq!(fs::read(out.join("资料/更名.txt"))?, b"replacement");
        }
        Ok(())
    }

    #[test]
    fn creates_previews_extracts_and_rewrites_without_losing_the_backup() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let folder = root.join("folder");
        fs::create_dir_all(folder.join("empty"))?;
        fs::write(folder.join("中文.txt"), "原文")?;
        let zip = root.join("archive.zip");
        assert_eq!(
            create(&[folder], &zip, Compression::Deflate, &Job::default())?,
            3
        );
        let original = list(&zip, &Job::default())?;
        assert!(original.can_edit());
        let text_index = original
            .entries()
            .iter()
            .position(|entry| entry.name == "folder/中文.txt")
            .unwrap();
        assert_eq!(
            preview(&original, text_index, "", &Job::default())?.text,
            "原文"
        );
        assert_eq!(test(&original, "", &Job::default())?, 3);
        let dest = root.join("unpacked");
        extract(&original, &[text_index], &dest, "", &Job::default())?;
        assert_eq!(fs::read_to_string(dest.join("folder/中文.txt"))?, "原文");
        assert!(extract(&original, &[], &dest, "", &Job::default()).is_err());

        let backup = edit(
            &original,
            Edit::Rename {
                index: text_index,
                name: "moved/readme.txt".into(),
            },
            &Job::default(),
        )?;
        assert!(preview(&original, text_index, "", &Job::default()).is_err());
        let saved = list(&backup, &Job::default())?;
        assert_eq!(saved.entries()[text_index].name, "folder/中文.txt");
        let updated = list(&zip, &Job::default())?;
        assert_eq!(updated.entries()[text_index].name, "moved/readme.txt");
        assert_eq!(
            preview(&updated, text_index, "", &Job::default())?.text,
            "原文"
        );
        let replacement = root.join("replacement.txt");
        fs::write(&replacement, "替换后的内容")?;
        edit(
            &updated,
            Edit::Replace {
                index: text_index,
                source: replacement.clone(),
            },
            &Job::default(),
        )?;
        let updated = list(&zip, &Job::default())?;
        assert_eq!(
            preview(&updated, text_index, "", &Job::default())?.text,
            "替换后的内容"
        );
        edit(&updated, Edit::Add(vec![replacement]), &Job::default())?;
        let updated = list(&zip, &Job::default())?;
        assert_eq!(updated.entries().len(), 4);
        edit(&updated, Edit::Delete(0), &Job::default())?;
        assert!(!list(&zip, &Job::default())?
            .entries()
            .iter()
            .any(|entry| entry.name.starts_with("folder/")));
        Ok(())
    }

    #[test]
    fn cancelled_large_extract_never_publishes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("large.bin");
        File::create(&source)?.set_len(64 * 1024 * 1024)?;
        let archive = dir.path().join("data.zip");
        create(&[source], &archive, Compression::Deflate, &Job::default())?;
        let listing = list(&archive, &Job::default())?;
        let out = dir.path().join("out");
        let job = Job::default();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| extract(&listing, &[], &out, "", &job));
            while job.bytes() == 0 && !worker.is_finished() {
                std::thread::yield_now();
            }
            job.pause(true);
            job.cancel();
            assert!(worker.join().unwrap().is_err());
        });
        assert!(!out.exists());
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        extract(&listing, &[], &out, "", &Job::default())?;
        assert_eq!(fs::metadata(out.join("large.bin"))?.len(), 64 * 1024 * 1024);
        Ok(())
    }

    #[test]
    fn rejects_conflicting_and_unsafe_paths_without_publishing_output() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        assert!(unique([("file", false), ("file/child", false)]).is_err());
        assert!(unique([("Foo/a", false), ("foo/b", false)]).is_err());
        for invalid in [
            "../file",
            "C:/file",
            r"\\server\share",
            "NUL.txt",
            "one:stream",
            "one.",
        ] {
            assert!(safe_components(invalid).is_err(), "{invalid}");
        }
        let zip = root.join("bad.zip");
        let mut writer = ZipWriter::new(File::create_new(&zip)?);
        writer.start_file("ok.txt", SimpleFileOptions::default())?;
        writer.write_all(b"ok")?;
        writer.start_file("NUL.txt", SimpleFileOptions::default())?;
        writer.write_all(b"bad")?;
        writer.finish()?;
        let listing = list(&zip, &Job::default())?;
        let destination = root.join("unpacked");
        assert!(extract(&listing, &[], &destination, "", &Job::default()).is_err());
        assert!(!destination.exists());
        let cancelled = Job::default();
        cancelled.cancel();
        assert!(extract(&listing, &[0], &destination, "", &cancelled).is_err());
        assert!(!destination.exists());
        Ok(())
    }
}
