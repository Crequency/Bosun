use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read},
    path::Path,
};

use anyhow::{ensure, Context, Result};
use sevenz_rust2::{
    encoder_options::{
        AesEncoderOptions, BrotliOptions, Bzip2Options, DeflateOptions, Lz4Options, Lzma2Options,
        LzmaOptions, PpmdOptions, ZstandardOptions,
    },
    ArchiveEntry, ArchiveReader, ArchiveWriter, EncoderConfiguration, EncoderMethod, EntryDecision,
    Error, Password,
};
use tempfile::NamedTempFile;

use super::{
    file_stamp, stamp, Compression, Entry, Format, Job, JobReader, Listing, Source, Stamp,
    MAX_BYTES, MAX_ENTRIES,
};

pub(super) const SIGNATURE: [u8; 6] = [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c];
const MEMORY_LIMIT_KIB: usize = 256 * 1024;

fn open<'a>(
    path: &Path,
    expected: Stamp,
    password: &str,
    job: &'a Job,
) -> Result<ArchiveReader<JobReader<'a>>> {
    job.check()?;
    ensure!(
        file_stamp(path)? == expected,
        "压缩包已从外部修改，请重新读取"
    );
    let file = File::open(path)?;
    ensure!(
        stamp(&file.metadata()?)? == expected,
        "压缩包在打开过程中发生变化"
    );
    let input = JobReader { file, job };
    let reader =
        ArchiveReader::new_with_memory_limit(input, Password::new(password), MEMORY_LIMIT_KIB)
            .context("无法读取 7z 压缩包")?;
    ensure!(
        reader.archive().files.len() <= MAX_ENTRIES,
        "压缩包超过 {MAX_ENTRIES} 项"
    );
    Ok(reader)
}

pub(super) fn list(path: &Path, stamp: Stamp, password: &str, job: &Job) -> Result<Listing> {
    let archive =
        open(path, stamp, password, job).context("若文件名已加密，请输入正确密码后重新打开")?;
    let archive = archive.archive();
    let mut entries = Vec::with_capacity(archive.files.len());
    let mut names = BTreeSet::new();
    for (index, item) in archive.files.iter().enumerate() {
        job.check()?;
        ensure!(
            names.insert(item.name.as_str()),
            "7z 目录含重复名称：{}",
            item.name
        );
        let method = archive
            .stream_map
            .file_block_index
            .get(index)
            .copied()
            .flatten()
            .and_then(|block| archive.blocks.get(block))
            .map(|block| {
                block
                    .coders
                    .iter()
                    // 加密状态由锁图标表示，方法列保留实际的压缩算法。
                    .filter(|coder| coder.encoder_method_id() != EncoderMethod::AES256_SHA256.id())
                    .map(|coder| {
                        EncoderMethod::by_id(coder.encoder_method_id())
                            .map_or("未知方法", |method| method.name())
                    })
                    .collect::<Vec<_>>()
                    .join(" + ")
            })
            .unwrap_or_else(|| "—".into());
        let attrs = item.windows_attributes;
        let unix_type = attrs >> 16 & 0xf000;
        entries.push(Entry {
            name: item.name.clone(),
            directory: item.is_directory,
            link: item.is_anti_item
                || attrs & 0x400 != 0
                || !matches!(unix_type, 0 | 0x4000 | 0x8000),
            encrypted: archive.is_file_encrypted(index),
            size: item.size,
            compressed: item.compressed_size,
            method,
        });
    }
    let editable = !entries.is_empty()
        && (password.is_empty() || entries.iter().any(|e| e.encrypted && e.size > 0))
        && entries.iter().all(|entry| !entry.link)
        && super::unique(entries.iter().map(|e| (e.name.as_str(), e.directory))).is_ok();
    Ok(Listing {
        path: path.to_owned(),
        joined: None,
        stamp,
        entries,
        editable,
        format: Format::SevenZip,
    })
}

pub(super) fn read_files(
    list: &Listing,
    indices: impl IntoIterator<Item = usize>,
    password: &str,
    job: &Job,
    mut on_file: impl FnMut(usize, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut reader = open(list.data_path(), list.stamp, password, job)?;
    let mut wanted = std::collections::BTreeMap::new();
    for index in indices {
        let entry = list.entries.get(index).context("条目不存在")?;
        ensure!(
            !entry.encrypted || !password.is_empty(),
            "该条目需要密码：{}",
            entry.name
        );
        wanted.insert(entry.name.as_str(), index);
    }
    if wanted.is_empty() {
        return Ok(());
    }
    // Solid archives can require decoding unselected entries before the target.
    let total = reader
        .archive()
        .files
        .iter()
        .fold(0u64, |sum, entry| sum.saturating_add(entry.size));
    ensure!(total <= MAX_BYTES, "7z 归档超过单次操作的展开大小上限");
    let mut failed = None;
    reader
        .for_each_entries_with_decision(|entry, input| {
            let result = job.check().and_then(|()| {
                if let Some(index) = wanted.remove(entry.name.as_str()) {
                    on_file(index, input).with_context(|| format!("读取失败：{}", entry.name))?;
                }
                Ok(if wanted.is_empty() {
                    EntryDecision::Stop
                } else {
                    EntryDecision::Continue
                })
            });
            match result {
                Ok(decision) => Ok(decision),
                Err(error) => {
                    failed = Some(error);
                    Err(Error::Other("作业无法继续".into()))
                }
            }
        })
        .map_err(|error| failed.take().unwrap_or_else(|| error.into()))
        .with_context(|| {
            if password.is_empty() {
                "读取 7z 失败"
            } else {
                "读取 7z 失败，请检查密码及归档完整性"
            }
        })?;
    ensure!(wanted.is_empty(), "部分 7z 条目未找到");
    Ok(())
}

struct SourceReader<'a> {
    input: JobReader<'a>,
    remaining: u64,
}

impl Read for SourceReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let size = self.input.read(buf)?;
        self.remaining = self
            .remaining
            .checked_sub(size as u64)
            .ok_or_else(|| io::Error::other("源文件在压缩过程中增大"))?;
        self.input.job.bytes.fetch_add(size as u64, super::Relaxed);
        Ok(size)
    }
}

pub(super) fn write(
    output: &mut NamedTempFile,
    sources: &[Source],
    options: &super::CreateOptions<'_>,
    job: &Job,
) -> Result<()> {
    let mut archive = ArchiveWriter::new(output.as_file_mut())?;
    let methods = || {
        let mut methods = Vec::new();
        if !options.password.is_empty() {
            let mut aes = AesEncoderOptions::new(Password::new(options.password));
            aes.num_cycles_power = 19;
            methods.push(aes.into());
        }
        let level = options.level.into();
        methods.push(match options.compression {
            Compression::Store => EncoderConfiguration::new(EncoderMethod::COPY),
            Compression::Lzma2 => Lzma2Options::from_level(level).into(),
            Compression::Lzma => LzmaOptions::from_level(level).into(),
            Compression::Deflate => DeflateOptions::from_level(level).into(),
            Compression::Bzip2 => Bzip2Options::from_level(level).into(),
            Compression::Ppmd => PpmdOptions::from_level(level).into(),
            Compression::Lz4 => Lz4Options::default().into(),
            Compression::Brotli => BrotliOptions::from_quality_window(level, 22).into(),
            Compression::Zstd => ZstandardOptions::from_level(level).into(),
        });
        methods
    };
    archive.set_encrypt_header(options.encrypt_names);
    archive.set_content_methods(methods());
    for source in sources {
        job.check()?;
        if let Some(expected) = source.file {
            ensure!(
                expected.len <= MAX_BYTES.saturating_sub(job.bytes()),
                "超过单次操作的大小上限"
            );
            ensure!(
                file_stamp(&source.path)? == expected,
                "源文件已变化：{}",
                source.path.display()
            );
            let file = File::open(&source.path)?;
            ensure!(
                stamp(&file.metadata()?)? == expected,
                "源文件已变化：{}",
                source.path.display()
            );
            let entry = ArchiveEntry::new_file(&source.name);
            if !options.password.is_empty() {
                archive.set_content_methods(methods());
            }
            let reader = SourceReader {
                input: JobReader { file, job },
                remaining: expected.len,
            };
            let written = archive.push_archive_entry(entry, Some(reader))?;
            ensure!(
                written.size == expected.len && file_stamp(&source.path)? == expected,
                "源文件已变化：{}",
                source.path.display()
            );
        } else {
            archive.push_archive_entry::<File>(ArchiveEntry::new_directory(&source.name), None)?;
        }
    }
    if options.encrypt_names {
        archive.set_content_methods(methods());
    }
    archive.finish()?.sync_all()?;
    Ok(())
}
