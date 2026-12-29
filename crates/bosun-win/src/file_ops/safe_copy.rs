//! W4 5.3.1：覆盖已有文件的“临时文件 → 校验 → 原子换入”小路径。
//! 只接收单文件覆盖；任何非普通文件/链接/多链接/只读目标由调用方回退 Shell。

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use bosun_core::undo::UndoCopyItem;

use super::copy_stamp;

pub(super) struct OverwritePlan {
    pub(super) source: PathBuf,
    pub(super) dest: PathBuf,
    source_stamp: UndoCopyItem,
    dest_stamp: UndoCopyItem,
}

#[derive(Debug)]
pub(super) enum AtomicCopyFailure {
    Cancelled { bytes: u64 },
    Failed(String),
}

/// 资格判定：源和目的都必须是普通单链接文件、不是重解析点、目标非只读。
/// 任一不满足（或源/目的同一文件）返回 None，让 original IFileOperation 处理。
pub(super) fn plan_overwrite(source: &Path, dest: &Path) -> Option<OverwritePlan> {
    let source_text = source.to_string_lossy();
    let dest_text = dest.to_string_lossy();
    let source_stamp = copy_stamp(&source_text)?;
    let dest_stamp = copy_stamp(&dest_text)?;
    if source_stamp.volume == dest_stamp.volume && source_stamp.file_id == dest_stamp.file_id {
        return None;
    }
    if fs::metadata(dest).ok()?.permissions().readonly() {
        return None;
    }
    Some(OverwritePlan { source: source.to_path_buf(), dest: dest.to_path_buf(), source_stamp, dest_stamp })
}

fn same_stamp(a: &UndoCopyItem, b: &UndoCopyItem) -> bool {
    a.volume == b.volume && a.file_id == b.file_id && a.modified == b.modified && a.changed == b.changed && a.bytes == b.bytes
}

fn temp_path(dest: &Path) -> Option<PathBuf> {
    let dir = dest.parent()?;
    for attempt in 0u32..1024 {
        let candidate = dir.join(format!(".bosun-atomic-{}-{attempt}.part", std::process::id()));
        if !candidate.exists() { return Some(candidate); }
    }
    None
}

/// 覆盖复制。返回成功字节数；取消/失败由 caller 映射到 Performed。失败时目标保持不动。
pub(super) fn overwrite_file(
    plan: &OverwritePlan,
    is_cancelled: impl Fn() -> bool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<u64, AtomicCopyFailure> {
    let check_unchanged = || -> Result<(), String> {
        let source_now = copy_stamp(&plan.source.to_string_lossy()).ok_or_else(|| "源文件身份已变化".to_string())?;
        if !same_stamp(&source_now, &plan.source_stamp) {
            return Err("源文件在复制前已变化，已取消覆盖".to_string());
        }
        let dest_now = copy_stamp(&plan.dest.to_string_lossy()).ok_or_else(|| "目标文件身份已变化".to_string())?;
        if !same_stamp(&dest_now, &plan.dest_stamp) {
            return Err("目标在复制期间被修改，已取消覆盖".to_string());
        }
        Ok(())
    };
    if let Err(error) = check_unchanged() { return Err(AtomicCopyFailure::Failed(error)); }
    let Some(temp) = temp_path(&plan.dest) else {
        return Err(AtomicCopyFailure::Failed("无法为覆盖创建临时文件名".to_string()));
    };
    let mut output = match OpenOptions::new().write(true).create_new(true).open(&temp) {
        Ok(file) => file,
        Err(error) => { return Err(AtomicCopyFailure::Failed(format!("创建临时文件失败：{error}"))); }
    };
    let mut source = match File::open(&plan.source) {
        Ok(file) => file,
        Err(error) => { let _ = fs::remove_file(&temp); return Err(AtomicCopyFailure::Failed(format!("打开源文件失败：{error}"))); }
    };
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut done = 0u64;
    loop {
        if is_cancelled() {
            drop(source); drop(output); let _ = fs::remove_file(&temp);
            return Err(AtomicCopyFailure::Cancelled { bytes: done });
        }
        let read = match source.read(&mut buffer) {
            Ok(count) => count,
            Err(error) => { drop(source); drop(output); let _ = fs::remove_file(&temp); return Err(AtomicCopyFailure::Failed(format!("读取源失败：{error}"))); }
        };
        if read == 0 { break; }
        if let Err(error) = output.write_all(&buffer[..read]) {
            drop(source); drop(output); let _ = fs::remove_file(&temp);
            return Err(AtomicCopyFailure::Failed(format!("写入临时文件失败：{error}")));
        }
        done = done.saturating_add(read as u64);
        on_progress(done);
    }
    if let Err(error) = output.flush().and_then(|_| output.sync_all()) {
        drop(source); drop(output); let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(format!("刷新临时文件失败：{error}")));
    }
    drop(output);
    let temp_len = match fs::metadata(&temp) { Ok(meta) => meta.len(), Err(error) => { let _ = fs::remove_file(&temp); return Err(AtomicCopyFailure::Failed(format!("无法核对临时文件：{error}"))); } };
    if temp_len != done || done != plan.source_stamp.bytes {
        let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(format!("临时文件大小不一致（{} / {}）", temp_len, done)));
    }
    // 到最后一个可回滚窗口：目标必须仍是开始时那个文件，源也仍是同一个文件。
    if let Err(error) = check_unchanged() {
        let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(error));
    }
    if let Err(error) = fs::rename(&temp, &plan.dest) {
        let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(format!("原子换入失败：{error}")));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    fn setup(a: &[u8], b: &[u8]) -> (tempfile::TempDir, OverwritePlan) {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.bin");
        let dest = dir.path().join("dest.bin");
        fs::write(&source, a).unwrap();
        fs::write(&dest, b).unwrap();
        let plan = plan_overwrite(&source, &dest).expect("regular files should qualify");
        (dir, plan)
    }

    #[test]
    fn overwrite_is_atomic_and_cleans_temp() {
        let (dir, plan) = setup(&vec![7u8; 3_000_000], b"old");
        let mut seen = 0u64;
        let bytes = overwrite_file(&plan, || false, &mut |done| seen = done).unwrap();
        assert_eq!(bytes, 3_000_000);
        assert_eq!(fs::read(&plan.dest).unwrap(), vec![7u8; 3_000_000]);
        assert_eq!(seen, bytes);
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(!names.iter().any(|name| name.to_string_lossy().contains(".part")), "{names:?}");
    }

    #[test]
    fn cancellation_keeps_old_dest_and_removes_temp() {
        let (dir, plan) = setup(&vec![9u8; 3_000_000], b"untouched");
        let cancel = AtomicBool::new(false);
        let calls = AtomicU64::new(0);
        let result = overwrite_file(&plan, || cancel.load(Ordering::Relaxed), &mut |_| {
            if calls.fetch_add(1, Ordering::Relaxed) >= 1 { cancel.store(true, Ordering::Relaxed); }
        });
        assert!(matches!(result, Err(AtomicCopyFailure::Cancelled { .. })));
        assert_eq!(fs::read(&plan.dest).unwrap(), b"untouched");
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(!names.iter().any(|name| name.to_string_lossy().contains(".part")), "{names:?}");
    }

    #[test]
    fn changed_dest_before_start_is_refused() {
        let (_dir, plan) = setup(b"new", b"old");
        fs::write(&plan.dest, b"changed-by-someone-else").unwrap();
        let result = overwrite_file(&plan, || false, &mut |_| {});
        assert!(matches!(result, Err(AtomicCopyFailure::Failed(_))));
        assert_eq!(fs::read(&plan.dest).unwrap(), b"changed-by-someone-else");
    }

    #[test]
    fn directories_are_not_eligible() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("src"); fs::create_dir(&source).unwrap();
        let dest = dir.path().join("dst"); fs::write(&dest, b"x").unwrap();
        assert!(plan_overwrite(&source, &dest).is_none());
    }
}
