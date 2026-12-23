//! Sequential formats share one pass for all requested files. Only the caller
//! publishes paths; neither tar nor the system decoder writes to disk.
use super::*;
use lzma_rust2::{LzmaOptions, LzmaReader, LzmaWriter, XzOptions, XzReader, XzWriter};
use std::collections::BTreeSet;

fn decode(input: JobReader<'_>, method: Compression) -> Result<Box<dyn Read + '_>> {
    Ok(match method {
        Compression::Store => Box::new(input),
        Compression::Deflate => Box::new(flate2::read::MultiGzDecoder::new(input)),
        Compression::Bzip2 => Box::new(bzip2::read::MultiBzDecoder::new(input)),
        Compression::Lzma2 => Box::new(XzReader::new_mem_limit(input, true, 256 * 1024)),
        Compression::Lzma => Box::new(LzmaReader::new_mem_limit(input, 256 * 1024, None)?),
        Compression::Zstd => {
            let mut decoder = zstd::Decoder::new(input)?;
            decoder.window_log_max(28)?;
            Box::new(decoder)
        }
        Compression::Lz4 => Box::new(lz4_flex::frame::FrameDecoder::new(input)),
        Compression::Brotli => Box::new(brotli::Decompressor::new(input, 64 * 1024)),
        Compression::Ppmd => anyhow::bail!("不支持独立 PPMd 流"),
    })
}

fn walk(
    path: &Path,
    expected: Stamp,
    format: Format,
    job: &Job,
    mut visit: impl FnMut(Entry, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let file = File::open(path)?;
    ensure!(
        stamp(&file.metadata()?)? == expected,
        "归档已变化，请重新打开"
    );
    if let Format::System(_) = format {
        #[cfg(windows)]
        return super::system::walk(path, format, job, visit);
        #[cfg(not(windows))]
        anyhow::bail!("此格式需要 Windows 系统归档组件");
    }
    let mut decoder = decode(JobReader { file, job }, format.default_method())?;
    if matches!(format, Format::Stream(_)) {
        let entry = Entry {
            name: String::new(),
            directory: false,
            link: false,
            encrypted: false,
            size: 0,
            compressed: expected.len,
            method: format.default_method().label().into(),
        };
        return visit(entry, &mut decoder);
    }
    // TAR ends before the enclosing codec's trailer. Drain that trailer too so
    // a truncated GZip/XZ cannot pass a test just because its TAR is complete.
    let mut stream = decoder.take(MAX_BYTES + 512 * 1024 * 1024);
    let mut archive = tar::Archive::new(&mut stream);
    let mut total = 0;
    for item in archive.entries()? {
        job.check()?;
        let mut item = item?;
        let kind = item.header().entry_type();
        let path = item.path()?;
        let name = path
            .to_str()
            .context("TAR 文件名不是有效 Unicode")?
            .replace('\\', "/");
        let name = name.trim_start_matches("./");
        if kind.is_dir() && (name.is_empty() || name == ".") {
            continue;
        }
        ensure!(item.size() <= MAX_BYTES - total, "TAR 展开大小超过 64 GiB");
        total += item.size();
        let entry = Entry {
            name: name.into(),
            directory: kind.is_dir(),
            link: !(kind.is_file() || kind.is_dir() || kind.is_gnu_sparse()),
            encrypted: false,
            size: item.size(),
            compressed: 0,
            method: format.default_method().label().into(),
        };
        visit(entry, &mut item)?;
    }
    io::copy(&mut stream, &mut io::sink())?;
    ensure!(stream.limit() > 0, "TAR 数据量超过限制");
    Ok(())
}

pub(super) fn list(
    path: &Path,
    original: &Path,
    stamp: Stamp,
    format: Format,
    job: &Job,
) -> Result<Listing> {
    let mut entries = Vec::new();
    walk(path, stamp, format, job, |mut entry, input| {
        ensure!(entries.len() < MAX_ENTRIES, "压缩包超过 {MAX_ENTRIES} 项");
        if matches!(format, Format::Stream(_)) {
            entry.name = Format::stem(original)
                .file_name()
                .context("缺少文件名")?
                .to_string_lossy()
                .into_owned();
            entry.size = io::copy(&mut input.take(MAX_BYTES + 1), &mut io::sink())?;
            ensure!(entry.size <= MAX_BYTES, "展开大小超过 64 GiB");
        }
        entries.push(entry);
        Ok(())
    })
    .with_context(|| format!("无法读取 {} 归档", format.label()))?;
    Ok(Listing {
        path: path.to_owned(),
        stamp,
        format,
        entries,
        editable: false,
        joined: None,
    })
}

pub(super) fn read_files(
    list: &Listing,
    indices: impl IntoIterator<Item = usize>,
    job: &Job,
    mut visit: impl FnMut(usize, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut wanted: BTreeSet<_> = indices.into_iter().collect();
    let mut index = 0;
    walk(
        list.data_path(),
        list.stamp,
        list.format,
        job,
        |entry, input| {
            let expected = list.entries.get(index).context("归档目录发生变化")?;
            ensure!(
                matches!(list.format, Format::Stream(_))
                    || (expected.name == entry.name
                        && expected.size == entry.size
                        && expected.link == entry.link
                        && expected.directory == entry.directory),
                "归档条目发生变化"
            );
            if wanted.remove(&index) {
                visit(index, input).with_context(|| format!("读取失败：{}", expected.name))?;
            }
            index += 1;
            Ok(())
        },
    )?;
    ensure!(
        wanted.is_empty() && index == list.entries.len(),
        "归档条目不完整"
    );
    Ok(())
}

fn pack(out: &mut dyn Write, sources: &[Source], format: Format, job: &Job) -> Result<()> {
    if matches!(format, Format::Stream(_)) {
        ensure!(
            sources.len() == 1 && sources[0].file.is_some(),
            "单文件格式只能压缩一个文件，多项或目录请选择 TAR 系列"
        );
        let source = &sources[0];
        let expected = source.file.context("需要普通文件")?;
        ensure!(file_stamp(&source.path)? == expected, "源文件已变化");
        job.copy(&mut File::open(&source.path)?, out, expected.len)?;
        ensure!(file_stamp(&source.path)? == expected, "源文件已变化");
        return Ok(());
    }
    let mut archive = tar::Builder::new(out);
    for source in sources {
        job.check()?;
        let mut header = tar::Header::new_gnu();
        if let Some(expected) = source.file {
            let file = File::open(&source.path)?;
            let meta = file.metadata()?;
            ensure!(expected.len <= MAX_BYTES - job.bytes(), "源文件超过 64 GiB");
            ensure!(
                file_stamp(&source.path)? == expected && stamp(&meta)? == expected,
                "源文件已变化"
            );
            header.set_metadata(&meta);
            let mut reader = JobReader { file, job }.take(expected.len);
            archive.append_data(&mut header, &source.name, &mut reader)?;
            ensure!(
                reader.limit() == 0 && file_stamp(&source.path)? == expected,
                "源文件已变化"
            );
            job.bytes.fetch_add(expected.len, Relaxed);
        } else {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_mode(0o755);
            archive.append_data(&mut header, &source.name, io::empty())?;
        }
    }
    archive.finish()?;
    Ok(())
}

pub(super) fn write(
    out: &mut NamedTempFile,
    sources: &[Source],
    format: Format,
    level: u8,
    job: &Job,
) -> Result<()> {
    let level = u32::from(level);
    let file = out.as_file_mut();
    macro_rules! encode {
        ($codec:expr) => {{
            let mut encoder = $codec;
            pack(&mut encoder, sources, format, job)?;
            encoder.finish()?;
        }};
    }
    match format.default_method() {
        Compression::Store => pack(file, sources, format, job)?,
        Compression::Deflate => encode!(flate2::write::GzEncoder::new(
            file,
            flate2::Compression::new(level)
        )),
        Compression::Bzip2 => encode!(bzip2::write::BzEncoder::new(
            file,
            bzip2::Compression::new(level)
        )),
        Compression::Lzma2 => encode!(XzWriter::new(file, XzOptions::with_preset(level))?),
        Compression::Lzma => encode!(LzmaWriter::new_use_header(
            file,
            &LzmaOptions::with_preset(level),
            None
        )?),
        Compression::Zstd => encode!(zstd::Encoder::new(file, level as i32)?),
        Compression::Lz4 => encode!(lz4_flex::frame::FrameEncoder::new(file)),
        Compression::Brotli => encode!(brotli::CompressorWriter::new(file, 64 * 1024, level, 22)),
        Compression::Ppmd => anyhow::bail!("不支持独立 PPMd 流"),
    }
    out.as_file().sync_all()?;
    Ok(())
}
