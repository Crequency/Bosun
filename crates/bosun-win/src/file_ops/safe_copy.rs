//! W4 5.3.1：覆盖已有文件的“临时文件 → 校验 → 原子换入”小路径。
//! 只接收单文件覆盖；任何非普通文件/链接/多链接/只读目标由调用方回退 Shell。

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::GetVolumeInformationW;

use bosun_core::undo::UndoCopyItem;

use super::copy_stamp;

/// 盘符卷序列号：只读本地挂载根，UNC 等复杂路径返回 None（回退 Shell）。
fn volume_serial(path: &Path) -> Option<u32> {
    let text = path.to_string_lossy();
    if text.len() < 2 || text.as_bytes()[1] != b':' { return None; }
    let root: Vec<u16> = format!("{}:\\", &text[..1]).encode_utf16().chain(std::iter::once(0)).collect();
    let mut label = [0u16; 128];
    let mut fs_name = [0u16; 64];
    let mut serial = 0u32;
    let mut max_component = 0u32;
    let mut flags = 0u32;
    unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            Some(&mut label),
            Some(&mut serial),
            Some(&mut max_component),
            Some(&mut flags),
            Some(&mut fs_name),
        ).ok()?;
    }
    (serial != 0).then_some(serial)
}

pub(super) struct OverwritePlan {
    pub(super) source: PathBuf,
    pub(super) dest: PathBuf,
    source_stamp: UndoCopyItem,
    dest_stamp: Option<UndoCopyItem>,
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
    Some(OverwritePlan { source: source.to_path_buf(), dest: dest.to_path_buf(), source_stamp, dest_stamp: Some(dest_stamp) })
}

/// 跨卷移动的资格：源/目的必须不同卷，源为普通单链接文件；目的可以不存在，
/// 若已存在则只在调用方允许覆盖时才接（Rename/Ask 回退 Shell）。
/// 目的目录是普通目录且与源不同卷；目的前的只读/链接/重解析点一律拒绝。
pub(super) fn plan_move(source: &Path, dest: &Path, allow_overwrite: bool) -> Option<OverwritePlan> {
    let source_stamp = copy_stamp(&source.to_string_lossy())?;
    let parent = dest.parent()?;
    let parent_meta = fs::symlink_metadata(parent).ok()?;
    if !parent_meta.is_dir() || parent_meta.file_attributes() & 0x400 != 0 {
        return None;
    }
    let dest_volume = volume_serial(parent)?;
    if dest_volume == source_stamp.volume {
        return None;
    }
    let dest_stamp = match fs::symlink_metadata(dest) {
        Ok(meta) => {
            if !allow_overwrite
                || !meta.is_file()
                || meta.file_attributes() & 0x400 != 0
                || meta.permissions().readonly()
            {
                return None;
            }
            Some(copy_stamp(&dest.to_string_lossy())?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    Some(OverwritePlan {
        source: source.to_path_buf(),
        dest: dest.to_path_buf(),
        source_stamp,
        dest_stamp,
    })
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
        match &plan.dest_stamp {
            Some(expected) => {
                let dest_now = copy_stamp(&plan.dest.to_string_lossy())
                    .ok_or_else(|| "目标文件身份已变化".to_string())?;
                if !same_stamp(&dest_now, expected) {
                    return Err("目标在复制期间被修改，已取消覆盖".to_string());
                }
            }
            None => match fs::symlink_metadata(&plan.dest) {
                Ok(_) => return Err("目标在复制期间出现，已取消移动".to_string()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("无法核对目标：{error}")),
            },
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
    if let Err(error) = output.flush() {
        drop(source); drop(output); let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(format!("刷新临时文件失败：{error}")));
    }
    // 结构验证的一部分：保留源修改时间，让目的文件的大小/时间可核对。
    if let Ok(modified) = fs::metadata(&plan.source).and_then(|meta| meta.modified()) {
        if let Err(error) = output.set_times(std::fs::FileTimes::new().set_modified(modified)) {
            drop(source); drop(output); let _ = fs::remove_file(&temp);
            return Err(AtomicCopyFailure::Failed(format!("无法设置修改时间：{error}")));
        }
    }
    if let Err(error) = output.sync_all() {
        drop(source); drop(output); let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(format!("刷新临时文件失败：{error}")));
    }
    drop(output);
    let temp_len = match fs::metadata(&temp) { Ok(meta) => meta.len(), Err(error) => { let _ = fs::remove_file(&temp); return Err(AtomicCopyFailure::Failed(format!("无法核对临时文件：{error}"))); } };
    if temp_len != done || done != plan.source_stamp.bytes {
        let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(format!("临时文件大小不一致（{} / {}）", temp_len, done)));
    }
    let temp_stamp = match copy_stamp(&temp.to_string_lossy()) {
        Some(stamp) => stamp,
        None => { let _ = fs::remove_file(&temp); return Err(AtomicCopyFailure::Failed("临时文件身份不可读".to_string())); }
    };
    if temp_stamp.modified != plan.source_stamp.modified {
        let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed("临时文件修改时间与源不一致".to_string()));
    }
    if let Err(error) = File::open(&temp).and_then(|mut probe| { let mut byte = [0u8; 1]; probe.read(&mut byte)?; Ok(()) }) {
        let _ = fs::remove_file(&temp);
        return Err(AtomicCopyFailure::Failed(format!("临时文件不可读：{error}")));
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

    #[test]
    fn cross_volume_move_plan_allows_absent_dest_and_keeps_mtime() {
        let source_dir = tempfile::tempdir().unwrap();
        let source = source_dir.path().join("move.bin");
        let data = vec![5u8; 200_000];
        fs::write(&source, &data).unwrap();
        let src_vol = volume_serial(source_dir.path()).unwrap();
        let mut other_root = None;
        for letter in ['D', 'E', 'F', 'G'] {
            let root = format!("{letter}:\\Temp");
            if fs::metadata(&root).is_ok() {
                if volume_serial(Path::new(&root)) != Some(src_vol) { other_root = Some(root); break; }
            }
        }
        let Some(root) = other_root else { return; };
        let dest_dir = tempfile::tempdir_in(&root).unwrap();
        let dest = dest_dir.path().join("move.bin");
        // 同卷不归 plan_move 管（由 Shell 原子 rename 即可）。
        assert!(plan_move(&source, &source_dir.path().join("same.bin"), true).is_none());
        let plan = plan_move(&source, &dest, false).expect("cross-volume absent target");
        let before = fs::metadata(&source).unwrap().modified().unwrap();
        let bytes = overwrite_file(&plan, || false, &mut |_| {}).unwrap();
        assert_eq!(bytes, 200_000);
        assert_eq!(fs::read(&dest).unwrap(), data);
        assert_eq!(fs::metadata(&dest).unwrap().modified().unwrap(), before);
        // 这个阶段只做验证后换入；删除源是调用方的下一步，失败要能明确回报。
        assert!(fs::metadata(&source).is_ok());
        fs::write(&dest, b"old").unwrap();
        assert!(plan_move(&source, &dest, false).is_none(), "existing dest with Rename policy must fall back");
        assert!(plan_move(&source, &dest, true).is_some(), "Overwrite allows existing dest");
    }
}
