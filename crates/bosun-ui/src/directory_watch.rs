use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc as wake;
use notify::{event::ModifyKind, EventKind, RecursiveMode, Watcher};

#[derive(Default)]
pub(crate) struct Changes {
    paths: BTreeSet<PathBuf>,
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
}

pub(crate) struct DirectoryWatch {
    current: BTreeSet<PathBuf>,
    desired: Arc<Mutex<BTreeSet<PathBuf>>>,
    reconfigure: mpsc::SyncSender<()>,
    changes: Arc<Mutex<Changes>>,
}

impl DirectoryWatch {
    pub(crate) fn new() -> (Self, wake::Receiver<()>) {
        let (reconfigure, commands) = mpsc::sync_channel(1);
        let (mut signal, events) = wake::channel(1);
        let desired = Arc::new(Mutex::new(BTreeSet::<PathBuf>::new()));
        let changes = Arc::new(Mutex::new(Changes::default()));
        let worker_desired = desired.clone();
        let worker_changes = changes.clone();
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
                                changes
                                    .paths
                                    .extend(error.paths.iter().map(|path| key(path)));
                            }
                            _ => return,
                        }
                        if changes.all {
                            changes.paths.clear();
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
                loop {
                    match commands.recv_timeout(Duration::from_secs(2)) {
                        Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    let requested = worker_desired.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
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
                    if !changed.is_empty() {
                        let mut changes = worker_changes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        changes.paths.extend(changed);
                        let _ = signal.try_send(());
                    }
                }
            });
        (
            Self {
                current: BTreeSet::new(),
                desired,
                reconfigure,
                changes,
            },
            events,
        )
    }

    pub(crate) fn update(&mut self, paths: BTreeSet<PathBuf>) {
        if self.current != paths {
            self.current = paths.clone();
            *self.desired.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = paths;
            let _ = self.reconfigure.try_send(());
        }
    }

    pub(crate) fn take(&self) -> Changes {
        std::mem::take(&mut *self.changes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_change_matches_only_its_own_directory_and_preview() {
        let path = Path::new(r"D:\Tree\Folder\Document.txt");
        let changes = Changes {
            paths: [key(path)].into(),
            all: false,
        };
        assert!(changes.directory(Path::new(r"d:\tree\folder")));
        assert!(changes.file(Path::new(r"d:\tree\folder\document.TXT")));
        assert!(!changes.directory(Path::new(r"D:\Tree")));
        assert!(!changes.file(Path::new(r"D:\Tree\Folder\Other.txt")));
    }
}
