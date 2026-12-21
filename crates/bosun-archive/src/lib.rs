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
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

mod seven;

const MAX_ENTRIES: usize = 200_000;
const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const PREVIEW_BYTES: u64 = 256 * 1024;
static EDIT: Mutex<()> = Mutex::new(());

#[derive(Default)]
pub struct Job {
    cancelled: AtomicBool,
    bytes: AtomicU64,
}

impl Job {
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Relaxed)
    }

    fn check(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Relaxed), "操作已取消");
        Ok(())
    }

    fn copy(
        &self,
        input: &mut (impl Read + ?Sized),
        output: &mut impl Write,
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
        if self.job.cancelled.load(Relaxed) {
            return Err(io::Error::other("操作已取消"));
        }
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
pub enum Format {
    Zip,
    SevenZip,
}

impl Format {
    pub fn from_path(path: &Path) -> Option<Self> {
        if is_zip_name(path) {
            Some(Self::Zip)
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("7z"))
        {
            Some(Self::SevenZip)
        } else {
            None
        }
    }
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

    pub fn format(&self) -> Format {
        self.format
    }

    fn open<'a>(&self, job: &'a Job) -> Result<ZipArchive<JobReader<'a>>> {
        let (file, current) = open_zip(&self.path, job)?;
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
    !file.is_symlink() && !file.encrypted() && file.name_raw() == file.name().as_bytes() && file.comment().is_empty()
        // ZIP64 sizes are regenerated by the writer. Other extra fields may
        // carry timestamps, attributes, or encoding data we cannot preserve.
        && file.extra_data().is_none_or(|extra| {
            let mut rest = extra;
            while !rest.is_empty() {
                let Some((header, data)) = rest.split_at_checked(4) else { return false };
                let len = u16::from_le_bytes([header[2], header[3]]) as usize;
                if header[..2] != [1, 0] || len > data.len() { return false; }
                rest = &data[len..];
            }
            true
        })
}

pub fn list(path: &Path, job: &Job) -> Result<Listing> {
    ensure!(path.is_absolute(), "请输入压缩包的绝对路径");
    job.check()?;
    let stamp = file_stamp(path)?;
    let mut signature = [0; 6];
    File::open(path)?.read_exact(&mut signature)?;
    if signature == seven::SIGNATURE {
        return seven::list(path, stamp, job);
    }
    let (mut zip, stamp) = open_zip(path, job)?;
    let mut entries = Vec::with_capacity(zip.len());
    let mut editable = zip.offset() == 0;
    for index in 0..zip.len() {
        job.check()?;
        let file = zip.by_index_raw(index)?;
        editable &= editable_entry(&file);
        entries.push(Entry {
            name: file.name().to_owned(),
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

pub fn preview(list: &Listing, index: usize, password: &str, job: &Job) -> Result<Preview> {
    let entry = list.entries.get(index).context("条目不存在")?;
    ensure!(
        !entry.directory && !entry.link && entry.size <= PREVIEW_BYTES,
        "首版文本预览仅支持不超过 256 KiB 的普通文件"
    );
    let mut data = Vec::new();
    if list.format == Format::SevenZip {
        seven::read_files(list, [index], password, job, |_, input| {
            job.copy(input, &mut data, entry.size)
        })?;
    } else {
        let mut zip = list.open(job)?;
        job.copy(
            &mut reader(&mut zip, index, password)?,
            &mut data,
            entry.size,
        )?;
    }
    let data = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data);
    let text = std::str::from_utf8(data).context("此条目不是 UTF-8 文本")?;
    ensure!(!text.contains('\0'), "此条目不是文本");
    Ok(Preview {
        name: entry.name.clone(),
        text: text.to_owned(),
    })
}

pub fn test(list: &Listing, password: &str, job: &Job) -> Result<usize> {
    if list.format == Format::SevenZip {
        let ids = list
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| (!entry.directory).then_some(index));
        seven::read_files(list, ids, password, job, |index, input| {
            job.copy(input, &mut io::sink(), list.entries[index].size)
        })?;
        return Ok(list.entries.len());
    }
    let mut zip = list.open(job)?;
    for (index, entry) in list.entries.iter().enumerate() {
        job.check()?;
        if !entry.directory {
            let result = (|| {
                job.copy(
                    &mut reader(&mut zip, index, password)?,
                    &mut io::sink(),
                    entry.size,
                )
            })();
            result.with_context(|| format!("校验失败：{}", entry.name))?;
        }
    }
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
    if list.format == Format::SevenZip {
        seven::read_files(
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
    } else {
        let mut zip = list.open(job)?;
        for (index, path) in files {
            let entry = &list.entries[index];
            let copy = (|| {
                job.copy(
                    &mut reader(&mut zip, index, password)?,
                    &mut File::create_new(path)?,
                    entry.size,
                )
            })();
            copy.with_context(|| format!("解压失败：{}", entry.name))?;
        }
    }
    job.check()?;
    move_new_directory(staging.path(), &dest).context("无法提交解压结果；目标必须是新目录")?;
    Ok(wanted.len())
}

#[derive(Clone, Copy, Debug)]
pub enum Compression {
    Store,
    Deflate,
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
    compression: Compression,
    job: &Job,
) -> Result<()> {
    let method = match compression {
        Compression::Store => CompressionMethod::Stored,
        Compression::Deflate => CompressionMethod::Deflated,
    };
    if let Some(expected) = src.file {
        ensure!(
            file_stamp(&src.path)? == expected,
            "源文件已变化：{}",
            src.path.display()
        );
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .large_file(expected.len >= 0xff00_0000);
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

fn check_output(file: &NamedTempFile, count: usize, verify: &[usize], job: &Job) -> Result<()> {
    file.as_file().sync_all()?;
    let mut zip = ZipArchive::new(file.reopen()?)?;
    ensure!(zip.len() == count, "输出的条目总数不符");
    let verify_job = Job::default();
    // Re-read changed entries; the rest of an edited archive is raw-copied.
    for index in verify {
        job.check()?;
        let mut entry = zip.by_index(*index)?;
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
    let format = Format::from_path(dest).context("输出文件需要使用 .zip 或 .7z 扩展名")?;
    let (dest, parent) = output_path(dest)?;
    ensure!(!dest.exists(), "目标文件已存在");
    let sources = sources(paths, "", &dest, job)?;
    unique(
        sources
            .iter()
            .map(|source| (source.name.as_str(), source.file.is_none())),
    )?;
    let mut staging = NamedTempFile::new_in(parent)?;
    if format == Format::SevenZip {
        seven::write(&mut staging, &sources, compression, job)?;
    } else {
        let mut zip = ZipWriter::new(staging.as_file_mut());
        for src in &sources {
            write_source(&mut zip, src, &src.name, compression, job)?;
        }
        zip.finish()?;
    }
    if format == Format::Zip {
        check_output(
            &staging,
            sources.len(),
            &(0..sources.len()).collect::<Vec<_>>(),
            job,
        )?;
    } else {
        let checked = list(staging.path(), job)?;
        ensure!(checked.entries.len() == sources.len(), "输出的条目总数不符");
        let verify = Job::default();
        seven::read_files(
            &checked,
            checked
                .entries
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| (!entry.directory).then_some(index)),
            "",
            job,
            |index, input| verify.copy(input, &mut io::sink(), checked.entries[index].size),
        )?;
    }
    job.check()?;
    staging
        .persist_noclobber(dest)
        .context("无法提交新压缩包")?;
    Ok(sources.len())
}

pub enum Edit {
    Add(Vec<PathBuf>),
    Delete(usize),
    Rename { index: usize, name: String },
    Replace { index: usize, source: PathBuf },
}

pub fn edit(list: &Listing, operation: Edit, job: &Job) -> Result<PathBuf> {
    let _writer = EDIT
        .try_lock()
        .map_err(|_| anyhow::anyhow!("另一个压缩包编辑正在提交"))?;
    ensure!(
        list.can_edit(),
        "此 ZIP 包含暂不能保真的条目或元数据，仅支持读取"
    );
    let (dest, parent) = output_path(list.path())?;
    let mut input = list.open(job)?;
    let mut names: Vec<_> = list
        .entries
        .iter()
        .map(|entry| Some(entry.name.clone()))
        .collect();
    let mut additions = Vec::new();
    let mut replace = None;
    match operation {
        Edit::Add(paths) => additions = sources(&paths, "", &dest, job)?,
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
    {
        let mut writer = ZipWriter::new(staging.as_file_mut());
        writer.set_raw_comment(input.comment().into());
        for (index, name) in names.into_iter().enumerate() {
            let Some(name) = name else { continue };
            job.check()?;
            if let Some((_, src)) = replace.as_ref().filter(|(i, _)| *i == index) {
                write_source(&mut writer, src, &name, Compression::Deflate, job)?;
                verify.push(count);
            } else {
                let file = input.by_index_raw(index)?;
                ensure!(
                    editable_entry(&file),
                    "此包含有暂不能保真的条目元数据：{}；未修改原包",
                    file.name()
                );
                writer.raw_copy_file_rename(file, name)?;
            }
            count += 1;
        }
        for src in &additions {
            write_source(&mut writer, src, &src.name, Compression::Deflate, job)?;
            verify.push(count);
            count += 1;
        }
        writer.finish()?;
    }
    check_output(&staging, count, &verify, job)?;
    ensure!(file_stamp(&dest)? == list.stamp, "原包已变化，未执行修改");
    let backup = tempfile::Builder::new()
        .prefix(".bosun-archive-backup-")
        .suffix(".zip")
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
    ensure!(file_stamp(&dest)? == list.stamp, "原包已变化，未执行修改");
    job.check()?;
    let (_, backup_path) = backup.keep()?;
    drop(input);
    staging
        .persist(&dest)
        .with_context(|| format!("提交失败，备份保留在 {}", backup_path.display()))?;
    Ok(backup_path)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert!(!listing.can_edit());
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
