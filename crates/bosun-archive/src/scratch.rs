//! 每份明文暂存持有独立文件锁。进程退出后锁由系统释放，其他实例仍在使用的目录不会被回收。
use std::{
    fs::{self, File},
    io,
    path::Path,
};
use tempfile::TempDir;

const PREFIX: &str = "bosun-member-";
const MARKER: &str = ".bosun-archive-lease-v1";

pub struct Scratch {
    _lease: File,
    _dir: TempDir,
    payload: std::path::PathBuf,
}

impl Scratch {
    pub fn new() -> io::Result<Self> {
        Self::create_in(&std::env::temp_dir())
    }

    fn create_in(parent: &Path) -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .rand_bytes(20)
            .tempdir_in(parent)?;
        let mut lease = File::create_new(dir.path().join(MARKER))?;
        lease.lock()?;
        // 取得锁之后才写标记，避免与另一个进程启动清理竞争。
        use io::Write;
        lease.write_all(dir.path().file_name().unwrap().as_encoded_bytes())?;
        let payload = dir.path().join("payload");
        fs::create_dir(&payload)?;
        Ok(Self {
            _lease: lease,
            _dir: dir,
            payload,
        })
    }

    pub fn path(&self) -> &Path {
        &self.payload
    }
}

pub fn clean_stale_scratch() {
    sweep(&std::env::temp_dir());
}

fn sweep(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(token) = name.to_str().and_then(|n| n.strip_prefix(PREFIX)) else {
            continue;
        };
        if token.len() != 20 || !token.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let path = entry.path();
        let marker = path.join(MARKER);
        if !regular(&path, true) || !regular(&marker, false) {
            continue;
        }
        let Ok(lease) = File::open(&marker) else {
            continue;
        };
        if lease.try_lock().is_err() {
            continue;
        }
        use io::Read;
        let mut content = Vec::new();
        if (&lease).take(64).read_to_end(&mut content).is_err()
            || content != name.as_encoded_bytes()
        {
            continue;
        }
        // 只回收本模块创建的内容，清理失败时保留标记供下次重试。
        let clean = match fs::remove_dir_all(path.join("payload")) {
            Ok(()) => true,
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        };
        if clean {
            let _ = fs::remove_file(marker);
            drop(lease);
            let _ = fs::remove_dir(path);
        }
    }
}

fn regular(path: &Path, directory: bool) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

#[test]
fn sweep_respects_live_and_unmarked_directories() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let scratch = Scratch::create_in(root.path())?;
    let path = scratch.path().to_owned();
    let other = root.path().join(format!("{PREFIX}{}", "x".repeat(20)));
    fs::create_dir(&other)?;
    fs::create_dir(path.join("tree"))?;
    fs::write(path.join("tree/member"), "sample")?;
    sweep(root.path());
    assert!(path.join("tree/member").exists());
    let _ = scratch._dir.keep();
    drop(scratch._lease);
    sweep(root.path());
    assert!(!path.exists() && other.exists());
    Ok(())
}
