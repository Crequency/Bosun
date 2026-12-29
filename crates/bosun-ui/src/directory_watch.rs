use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc as wake;
use notify::{event::ModifyKind, EventKind, RecursiveMode, Watcher};

#[derive(Default)]
pub(crate) struct Changes {
    paths: BTreeSet<PathBuf>,
    /// 原始事件路径（保大小写），仅用于按名 re-stat；匹配/去重仍用 paths 的小写 key。
    raw_paths: Vec<PathBuf>,
    all: bool,
}

fn key(path: &Path) -> PathBuf {
    let normalized = bosun_core::normalize_path(&path.to_string_lossy());
    if cfg!(windows) {
        PathBuf::from(normalized.to_lowercase())
    } else {
        PathBuf::from(normalized)
    }
}

impl Changes {
    pub(crate) fn file(&self, path: &Path) -> bool {
        self.all || self.paths.contains(&key(path))
    }

    pub(crate) fn directory(&self, path: &Path) -> bool {
        let path = key(path);
        self.all
            || self.paths.contains(&path)
            || self.paths.iter().any(|event| event.parent() == Some(&path))
    }

    pub(crate) fn all(&self) -> bool { self.all }
    pub(crate) fn raw_paths(&self) -> &[PathBuf] { &self.raw_paths }
}

pub(crate) struct DirectoryWatch {
    current: BTreeSet<PathBuf>,
    desired: Arc<Mutex<BTreeSet<PathBuf>>>,
    reconfigure: mpsc::SyncSender<WatchCommand>,
    changes: Arc<Mutex<Changes>>,
    hook_owner: u64,
}

static NEXT_WATCH_OWNER: AtomicU64 = AtomicU64::new(1);

/// 给 watcher worker 的控制消息。Hold 要等 worker 真正 unwatch 后才 ack，
/// 不能让文件操作在旧句柄还开着时先跑；Release 则一定重新 watch 并强制 rescan。
enum WatchCommand {
    Wake,
    Hold { token: u64, paths: Vec<PathBuf>, ack: mpsc::SyncSender<bool> },
    Release { token: u64 },
}

struct WatchLeaseGuard {
    tx: mpsc::SyncSender<WatchCommand>,
    token: u64,
}

impl Drop for WatchLeaseGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(WatchCommand::Release { token: self.token });
    }
}

impl DirectoryWatch {
    pub(crate) fn new() -> (Self, wake::Receiver<()>) {
        let (reconfigure, commands) = mpsc::sync_channel::<WatchCommand>(32);
        let (mut signal, events) = wake::channel(1);
        let desired = Arc::new(Mutex::new(BTreeSet::<PathBuf>::new()));
        let changes = Arc::new(Mutex::new(Changes::default()));
        let worker_desired = desired.clone();
        let worker_changes = changes.clone();
        let hook_tx = reconfigure.clone();
        let hook_next = Arc::new(AtomicU64::new(1));
        let hook_owner = NEXT_WATCH_OWNER.fetch_add(1, Ordering::Relaxed);
        let _ = std::thread::Builder::new()
            .name("bosun-file-watch".into())
            .spawn(move || {
                let callback_changes = worker_changes.clone();
                let invalidated = Arc::new(Mutex::new(Changes::default()));
                let callback_invalidated = invalidated.clone();
                let mut callback_signal = signal.clone();
                let mut watcher = match notify::recommended_watcher(
                    move |result: notify::Result<notify::Event>| {
                        let mut changes = callback_changes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        match result {
                            Ok(event) if event.need_rescan() => changes.all = true,
                            Ok(event) if !matches!(event.kind, EventKind::Access(_)) => {
                                if matches!(
                                    event.kind,
                                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                                ) {
                                    let mut paths = callback_invalidated.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                    paths.paths.extend(event.paths.iter().map(|path| key(path)));
                                }
                                changes.all |= event.paths.is_empty();
                                changes.raw_paths.extend(event.paths.iter().cloned());
                                changes
                                    .paths
                                    .extend(event.paths.iter().map(|path| key(path)));
                                changes.all |= changes.paths.len() > 512;
                            }
                            Err(error) => {
                                // ReadDirectoryChangesW can give up on a disconnected
                                // volume. A pathname that exists again is not proof the
                                // old notification handle is still valid.
                                let mut invalidated = callback_invalidated.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                                invalidated.all |= error.paths.is_empty();
                                invalidated
                                    .paths
                                    .extend(error.paths.iter().map(|path| key(path)));
                                changes.all |= error.paths.is_empty();
                                changes.raw_paths.extend(error.paths.iter().cloned());
                                changes
                                    .paths
                                    .extend(error.paths.iter().map(|path| key(path)));
                            }
                            _ => return,
                        }
                        if changes.all {
                            changes.paths.clear();
                            changes.raw_paths.clear();
                        }
                        let _ = callback_signal.try_send(());
                    },
                ) {
                    Ok(watcher) => watcher,
                    Err(error) => {
                        eprintln!("[bosun] directory watcher: {error}");
                        return;
                    }
                };
                let mut registered = BTreeSet::<PathBuf>::new();
                let mut unavailable = BTreeSet::<PathBuf>::new();
                let mut holds = BTreeMap::<u64, BTreeSet<PathBuf>>::new();
                loop {
                    let mut ack: Option<mpsc::SyncSender<bool>> = None;
                    let mut released = BTreeSet::<PathBuf>::new();
                    match commands.recv_timeout(Duration::from_secs(2)) {
                        Ok(WatchCommand::Wake) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(WatchCommand::Hold { token, paths, ack: waiter }) => {
                            holds.insert(token, paths.into_iter().map(|path| key(&path)).collect());
                            ack = Some(waiter);
                        }
                        Ok(WatchCommand::Release { token }) => {
                            if let Some(paths) = holds.remove(&token) {
                                released = paths;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    let requested_base = worker_desired.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                    // 只有被 hold 路径本身及其后代 watcher 才需要释放句柄；用规范化 key 比较，
                    // 不受盘符大小写/斜杠方向影响。父目录 watcher 保留，不扩大失明范围。
                    let held: Vec<PathBuf> = holds.values().flatten().cloned().collect();
                    let requested: BTreeSet<PathBuf> = requested_base.into_iter().filter(|path| {
                        let path_key = key(path);
                        !held.iter().any(|hold| path_key.starts_with(hold))
                    }).collect();
                    let invalidated = std::mem::take(&mut *invalidated.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
                    registered.retain(|path| {
                        if requested.contains(path) {
                            return true;
                        }
                        let _ = watcher.unwatch(path);
                        false
                    });
                    unavailable.retain(|path| requested.contains(path));

                    let mut changed = BTreeSet::new();
                    for path in requested {
                        let path_key = key(&path);
                        let exists = path.is_dir();
                        let reopen = invalidated.all || invalidated.paths.contains(&path_key);
                        let watched = registered.contains(&path);
                        if watched && (!exists || reopen) {
                            registered.remove(&path);
                            let _ = watcher.unwatch(&path);
                        }
                        if !exists {
                            if unavailable.insert(path) && watched {
                                changed.insert(path_key);
                            }
                            continue;
                        }
                        let recovered = unavailable.remove(&path);
                        if !registered.contains(&path)
                            && watcher.watch(&path, RecursiveMode::NonRecursive).is_ok()
                        {
                            registered.insert(path);
                        }
                        if recovered || (reopen && watched) {
                            changed.insert(path_key);
                        }
                    }
                    // 释放后无论监视器有没有补事件，都强制所有窗格做一次全量 rescan。
                    // 保守但正确：hold 期间的路径可能被改名/删除，不能靠名字 patch 猜。
                    if !released.is_empty() {
                        let mut changes = worker_changes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        changes.all = true;
                        changes.paths.clear();
                        changes.raw_paths.clear();
                        let _ = signal.try_send(());
                    } else if !changed.is_empty() {
                        let mut changes = worker_changes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        changes.paths.extend(changed);
                        let _ = signal.try_send(());
                    }
                    if let Some(ack) = ack {
                        let _ = ack.send(true);
                    }
                }
            });
        bosun_win::file_ops::install_mutation_watch_hook(hook_owner, move |paths: &[PathBuf]| {
            let token = hook_next.fetch_add(1, Ordering::Relaxed);
            let (ack_tx, ack_rx) = mpsc::sync_channel(1);
            let _ = hook_tx.send(WatchCommand::Hold { token, paths: paths.to_vec(), ack: ack_tx });
            // 等 worker 真正 unwatch 再放行文件操作；超时也只等 2 秒，避免 UI 卡死。
            let _ = ack_rx.recv_timeout(Duration::from_secs(2));
            Box::new(WatchLeaseGuard { tx: hook_tx.clone(), token })
        });
        (
            Self {
                current: BTreeSet::new(),
                desired,
                reconfigure,
                changes,
                hook_owner,
            },
            events,
        )
    }

    pub(crate) fn update(&mut self, paths: BTreeSet<PathBuf>) {
        if self.current != paths {
            self.current = paths.clone();
            *self.desired.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = paths;
            let _ = self.reconfigure.try_send(WatchCommand::Wake);
        }
    }

    pub(crate) fn take(&self) -> Changes {
        std::mem::take(&mut *self.changes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        bosun_win::file_ops::clear_mutation_watch_hook(self.hook_owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这些用例共用进程级 hook 与 file_ops 队列，必须串行，不能和彼此并行。
    static WATCH_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn an_item_change_matches_only_its_own_directory_and_preview() {
        let path = Path::new(r"D:\Tree\Folder\Document.txt");
        let changes = Changes {
            paths: [key(path)].into(),
            raw_paths: vec![path.to_path_buf()],
            all: false,
        };
        assert!(changes.directory(Path::new(r"d:\tree\folder")));
        assert!(changes.file(Path::new(r"d:\tree\folder\document.TXT")));
        assert!(!changes.directory(Path::new(r"D:\Tree")));
        assert!(!changes.file(Path::new(r"D:\Tree\Folder\Other.txt")));
    }

    #[test]
    fn watched_directory_itself_rename_works_without_hold() {
        let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = a.join("b");
        std::fs::create_dir_all(&b).unwrap();
        let (mut watch, _wake) = DirectoryWatch::new();
        watch.update(BTreeSet::from([a.clone(), b.clone()]));
        std::thread::sleep(Duration::from_millis(300));
        let result = std::fs::rename(&b, a.join("c"));
        assert!(result.is_ok(), "watched directory rename should not be blocked: {result:?}");
    }

    #[test]
    fn ancestor_rename_uses_watch_hold_and_then_rearms() {
        let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = a.join("b");
        std::fs::create_dir_all(&b).unwrap();
        let (mut watch, _wake) = DirectoryWatch::new();
        watch.update(BTreeSet::from([a.clone(), b.clone()]));
        std::thread::sleep(Duration::from_millis(300));
        let op = bosun_win::file_ops::Op::rename(a.to_string_lossy().into_owned(), "a2");
        let id = bosun_win::file_ops::submit(op).expect("submit rename");
        let idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
        let result = idle.recent.iter().rev().find(|result| result.op_id == id).cloned();
        assert!(
            result.as_ref().is_some_and(|result| result.ok),
            "watch hold should let ancestor rename through: {result:?}"
        );
        let a2 = temp.path().join("a2");
        assert!(a2.join("b").is_dir(), "ancestor rename should move its watched descendant");
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            watch.take().directory(&a),
            "releasing hold must force a rescan for the old watched root"
        );
        watch.update(BTreeSet::from([a2.clone(), a2.join("b")]));
        std::thread::sleep(Duration::from_millis(250));
        let probe = a2.join("b").join("rearmed.txt");
        std::fs::write(&probe, b"after").unwrap();
        let mut seen = false;
        for _ in 0..40 {
            if watch.take().file(&probe) { seen = true; break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(seen, "watcher should be rearmed after hold/release");
        drop(watch);
        std::thread::sleep(Duration::from_millis(2200));
        bosun_core::undo::clear();
    }
}
