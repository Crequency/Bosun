use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

pub(crate) type SharedFolderViews = Rc<RefCell<FolderViews>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderView {
    #[serde(default)]
    pub details: crate::file_panel::content::Details,
    pub zoom: Option<i32>,
    pub sort_key: String,
    pub descending: bool,
    pub scroll: f32,
}

#[derive(Debug, Default)]
pub(crate) struct FolderViews {
    file: Option<PathBuf>,
    entries: BTreeMap<String, FolderView>,
    dirty: bool,
}

impl FolderViews {
    pub fn open(session_file: Option<&Path>) -> SharedFolderViews {
        let file = session_file.map(|session| session.with_file_name("folder-views.json"));
        let entries = file.as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|json| serde_json::from_slice::<BTreeMap<String,serde_json::Value>>(&json).ok())
            .map(|rows| rows.into_iter().filter_map(|(k,v)| serde_json::from_value(v).ok().map(|v| (k,v))).collect())
            .unwrap_or_default();
        Rc::new(RefCell::new(Self { file, entries, dirty: false }))
    }

    pub fn get(&self, path: &Path) -> Option<&FolderView> {
        self.entries.get(&folder_key(path))
    }

    pub fn defaults(&self) -> Option<&FolderView> { self.entries.get(":default") }
    pub fn set_defaults(&mut self, view: FolderView) {
        self.entries.insert(":default".into(), view);
        self.dirty = true;
    }

    pub fn record(&mut self, path: &Path, mut state: FolderView) {
        let key = folder_key(path);
        let previous = self.entries.get(&key);
        if state.zoom.is_none() {
            state.zoom = previous.and_then(|view| view.zoom);
        }
        if previous != Some(&state) {
            self.entries.insert(key, state);
            self.dirty = true;
        }
    }

    pub fn save(&mut self) -> io::Result<()> {
        let Some(file) = self.file.as_ref().filter(|_| self.dirty) else { return Ok(()) };
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = file.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temp, serde_json::to_vec(&self.entries)?)?;
        std::fs::rename(temp, file)?;
        self.dirty = false;
        Ok(())
    }
}

fn folder_key(path: &Path) -> String {
    // Use the same lexical normalization as navigation. Resolving here would
    // touch the filesystem on the UI thread, including disconnected drives.
    bosun_core::normalize_path(&path.to_string_lossy()).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_keeps_zoom_when_zoom_memory_is_off() {
        let mut store = FolderViews::default();
        let path = Path::new(r"D:\Documents");
        let state = FolderView {
            details: Default::default(),
            zoom: Some(4),
            sort_key: "modified".into(),
            descending: true,
            scroll: 42.0,
        };
        store.record(path, state.clone());
        store.record(path, FolderView { zoom: None, scroll: 70.0, ..state });
        let saved = store.get(Path::new("d:/documents/.")).unwrap();
        assert_eq!(saved.zoom, Some(4));
        assert_eq!(saved.scroll, 70.0);
        assert!(store.get(Path::new(r"D:\Pictures")).is_none());
    }
}
