//! 只记录正在执行的传输。未正常退出时由用户核对并补复制，绝不重放删除、覆盖或移动。
use super::*;
use std::{fs, io::Read, sync::OnceLock};
use tempfile::NamedTempFile;

static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
type Record = (String, String, Vec<UndoCopyItem>);
static INTERRUPTED: Mutex<Vec<(PathBuf, Record, fs::File)>> = Mutex::new(Vec::new());

pub fn init(dir: PathBuf) {
    if DIRECTORY.set(dir.clone()).is_err() {
        return;
    }
    scan(&dir);
}

fn scan(dir: &Path) {
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("transfer-")
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let Ok(file) = fs::File::open(entry.path()) else {
            continue;
        };
        if file.try_lock().is_err() {
            continue;
        }
        if let Ok(record) = serde_json::from_reader::<_, Record>((&file).take(8 << 20)) {
            INTERRUPTED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((entry.path(), record, file));
        }
    }
}

pub fn interrupted() -> Vec<(PathBuf, String, String, usize)> {
    INTERRUPTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .map(|(key, (kind, target, files), _)| {
            (key.clone(), kind.clone(), target.clone(), files.len())
        })
        .collect()
}

pub fn dismiss(key: &Path) {
    let mut rows = INTERRUPTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(i) = rows.iter().position(|(path, ..)| path == key) {
        let _ = fs::remove_file(key);
        rows.remove(i);
    }
}

fn missing(target: &Path, files: &[UndoCopyItem]) -> Vec<String> {
    files
        .iter()
        .filter_map(|stamp| {
            let name = Path::new(&stamp.path).file_name()?;
            if target.join(name).try_exists().ok()?
                || copy_stamp(&stamp.path).as_ref() != Some(stamp)
            {
                return None;
            }
            Some(stamp.path.clone())
        })
        .collect()
}

pub(super) fn validate(op: &Op, stamps: Option<&[UndoCopyItem]>) -> Result<(), String> {
    let Some(files) = stamps else { return Ok(()) };
    let target = Path::new(op.target.as_deref().ok_or("缺少目标目录")?);
    if !target.is_dir() || missing(target, files) != op.items {
        return Err("排队期间源或目标已变化，请重新核对中断记录".into());
    }
    Ok(())
}

pub fn resume(key: &Path) -> Result<usize, String> {
    let (_, target, files) = INTERRUPTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .find(|(path, ..)| path == key)
        .map(|(_, r, _)| r.clone())
        .ok_or("记录已处理")?;
    let folder = Path::new(&target);
    if !folder.is_dir() {
        return Err("目标目录不可用，请先检查磁盘".into());
    }
    let items = missing(folder, &files);
    let count = items.len();
    if count == 0 {
        return Err("没有可安全补复制的文件，请核对目标目录".into());
    }
    let op = Op::copy(items, target).with_collision(Collision::Rename);
    op.validate()?;
    let queue = queue();
    queue.enqueue(Job::Op {
        op_id: queue.next_id.fetch_add(1, Ordering::SeqCst),
        op,
        record: true,
        copies: Vec::new(),
        recovery: Some(files),
    })?;
    // 用户从恢复条重新提交一次复制，也是新的历史分支。
    bosun_core::undo::clear_redo();
    Ok(count)
}

pub(super) fn start(op: &Op, prepared: &Prepared) -> Option<NamedTempFile> {
    if !matches!(op.kind, OpKind::Copy | OpKind::Move) || prepared.sources.len() > 4096 {
        return None;
    }
    let dir = DIRECTORY.get()?;
    let files: Vec<_> = prepared
        .sources
        .iter()
        .filter_map(|p| copy_stamp(p))
        .collect();
    if files.is_empty() {
        return None;
    }
    write_record(dir, op, files)
}

fn write_record(dir: &Path, op: &Op, files: Vec<UndoCopyItem>) -> Option<NamedTempFile> {
    fs::create_dir_all(dir).ok()?;
    let mut journal = tempfile::Builder::new()
        .prefix("transfer-")
        .tempfile_in(dir)
        .ok()?;
    journal.as_file().lock().ok()?;
    use std::io::{BufWriter, Write};
    let mut writer = BufWriter::new(journal.as_file_mut());
    serde_json::to_writer(
        &mut writer,
        &(op.kind.verb_cn(), op.target.as_ref()?, files),
    )
    .ok()?;
    writer.flush().ok()?;
    drop(writer);
    journal.as_file().sync_data().ok()?;
    Some(journal)
}

// 同卷移动无需额外复制。询问/覆盖可能跳过文件或释放空间，交由 Shell 做最终判断。
pub(super) fn check_space(op: &Op, prepared: &Prepared) -> Result<(), String> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    if !matches!(op.kind, OpKind::Copy | OpKind::Move) || op.collision != Collision::Rename {
        return Ok(());
    }
    let Some(target) = &prepared.dest else {
        return Ok(());
    };
    let mut available = 0;
    let path = wide(&target.to_string_lossy());
    if unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&mut available), None, None) }
        .is_err()
    {
        return Ok(());
    }
    if available >= prepared.bytes_total {
        return Ok(());
    }
    let mut required = 0u64;
    for source in &prepared.sources {
        let src = Path::new(source);
        if op.kind == OpKind::Move && !different_drives(src, target) {
            continue;
        }
        if let Ok(meta) = src.symlink_metadata() {
            if meta.is_file() {
                required = required.saturating_add(meta.len());
            }
        }
    }
    capacity(required, available)
}

fn different_drives(a: &Path, b: &Path) -> bool {
    use std::path::{Component::Prefix, Prefix::Disk};
    matches!((a.components().next(), b.components().next()), (Some(Prefix(x)),Some(Prefix(y)))
        if matches!((x.kind(), y.kind()), (Disk(i),Disk(j)) if !i.eq_ignore_ascii_case(&j)))
}

fn capacity(required: u64, available: u64) -> Result<(), String> {
    use bosun_core::entry::format_size;
    if required > available {
        return Err(format!(
            "目标磁盘空间不足：需要 {}，可用 {}，请腾出空间后重试",
            format_size(required),
            format_size(available)
        ));
    }
    Ok(())
}

#[test]
fn journal_skips_live_owner_and_revalidates_queued_files() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.txt");
    let out = dir.path().join("output");
    fs::create_dir(&out).unwrap();
    fs::write(&source, "payload").unwrap();
    let stamp = copy_stamp(source.to_str().unwrap()).unwrap();
    let op = Op::copy(vec![stamp.path.clone()], out.to_str().unwrap());
    let journal = write_record(dir.path(), &op, vec![stamp]).unwrap();
    let key = journal.path().to_owned();
    scan(dir.path());
    assert!(interrupted().is_empty());
    drop(journal.keep().unwrap());
    scan(dir.path());
    assert_eq!(interrupted().len(), 1);
    let stamps = INTERRUPTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())[0].1 .2.clone();
    validate(&op, Some(&stamps)).unwrap();
    fs::write(out.join("source.txt"), "other").unwrap();
    assert!(validate(&op, Some(&stamps)).is_err());
    dismiss(&key);
    assert!(!key.exists());
}

#[test]
fn recovery_skips_changed_and_existing_files() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("out");
    fs::create_dir(&target).unwrap();
    let files = ["a", "b", "c"].map(|name| {
        let file = root.path().join(name);
        fs::write(&file, "original").unwrap();
        copy_stamp(file.to_str().unwrap()).unwrap()
    });
    fs::write(target.join("a"), "keep").unwrap();
    fs::write(&files[1].path, "changed").unwrap();
    assert_eq!(missing(&target, &files), vec![files[2].path.clone()]);
    assert!(capacity(4097, 4096).is_err());
    assert!(capacity(4096, 4096).is_ok());
    assert!(different_drives(Path::new("C:\\a"), Path::new("D:\\b")));
    assert!(!different_drives(Path::new("D:\\a"), Path::new("d:\\b")));
}
