//! 7-Zip 的数字分卷是完整归档的连续字节段，不是带磁盘编号的 PKZIP .z01。
use super::*;

const MAX_PARTS: u64 = 10_000;

fn part(base: &Path, number: u64) -> PathBuf {
    let mut path = base.as_os_str().to_owned();
    path.push(format!(".{number:03}"));
    path.into()
}

pub fn first_volume(base: &Path) -> PathBuf {
    part(base, 1)
}

fn number(path: &Path) -> Option<u64> {
    let ext = path.extension()?.to_str()?;
    let n = ext.parse::<u64>().ok()?;
    (n > 0 && ext == format!("{n:03}")).then_some(n)
}

pub fn is_volume(path: &Path) -> bool {
    number(path).is_some() && Format::from_path(&path.with_extension("")).is_some()
}

fn last_part(base: &Path, job: &Job) -> Result<u64> {
    let mut last = 0;
    for item in fs::read_dir(base.parent().context("缺少分卷目录")?)? {
        job.check()?;
        let name = item?.file_name();
        let path = Path::new(&name);
        if let Some(n) = number(path) {
            if path
                .file_stem()
                .zip(base.file_name())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                last = last.max(n);
            }
        }
    }
    Ok(last)
}

pub(super) fn join(path: &Path, job: &Job) -> Result<(NamedTempFile, u64)> {
    let base = path.with_extension("");
    let last = last_part(&base, job)?;
    ensure!(last <= MAX_PARTS, "分卷超过 {MAX_PARTS} 卷");
    ensure!(number(path).is_some_and(|n| n <= last), "找不到指定的分卷");
    let mut joined = NamedTempFile::new()?;
    let mut total = 0;
    let mut size = 0;
    for n in 1..=last {
        job.check()?;
        let path = part(&base, n);
        let expected = file_stamp(&path)
            .with_context(|| format!("缺少或无法访问第 {n} 卷：{}", path.display()))?;
        if n == 1 {
            size = expected.len;
        }
        ensure!(
            expected.len > 0 && (expected.len == size || (n == last && expected.len < size)),
            "第 {n} 卷大小异常"
        );
        ensure!(expected.len <= MAX_BYTES - total, "分卷总大小超过 64 GiB");
        total += expected.len;
        let input = JobReader {
            file: File::open(&path)?,
            job,
        };
        ensure!(
            io::copy(&mut input.take(expected.len), &mut joined)? == expected.len
                && file_stamp(&path)? == expected,
            "第 {n} 卷读取期间发生变化"
        );
    }
    Ok((joined, last))
}

pub(super) fn publish(archive: NamedTempFile, base: &Path, size: u64, job: &Job) -> Result<()> {
    let len = archive.as_file().metadata()?.len();
    let count = len.div_ceil(size);
    ensure!(
        len <= MAX_BYTES && count <= MAX_PARTS,
        "请增大分卷大小，最多支持 {MAX_PARTS} 卷、合计 64 GiB"
    );
    ensure!(last_part(base, job)? == 0, "已存在同名分卷，请更换输出名称");
    // 首卷最后提交。提交失败或取消时，由 TempPath 回收本次已发布的卷。
    let mut published = Vec::new();
    for n in (1..=count).rev() {
        job.check()?;
        let offset = (n - 1) * size;
        let mut temp = NamedTempFile::new_in(base.parent().context("缺少输出目录")?)?;
        let mut reader = JobReader {
            file: archive.reopen()?,
            job,
        };
        reader.seek(SeekFrom::Start(offset))?;
        let bytes = (len - offset).min(size);
        ensure!(
            io::copy(&mut reader.take(bytes), &mut temp)? == bytes,
            "分卷写入不完整"
        );
        temp.as_file().sync_all()?;
        job.check()?;
        let path = part(base, n);
        temp.persist_noclobber(&path)
            .context("无法提交分卷，目标可能已存在")?;
        published.push(tempfile::TempPath::try_from_path(path)?);
    }
    for mut path in published {
        path.disable_cleanup(true);
    }
    Ok(())
}
