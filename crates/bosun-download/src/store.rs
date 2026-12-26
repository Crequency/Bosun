//! Durable queue snapshot. The process lock covers the snapshot and transfer journals.

use crate::State;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
pub struct Record {
    pub id: u64,
    pub name: String,
    pub source: Option<String>,
    pub state: State,
    pub destination: PathBuf,
    pub output: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    version: u32,
    pub paused: bool,
    pub tasks: Vec<Record>,
}

impl Snapshot {
    pub fn new(paused: bool, tasks: Vec<Record>) -> Self {
        Self {
            version: 1,
            paused,
            tasks,
        }
    }
}

pub struct Store {
    directory: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(directory: PathBuf) -> io::Result<(Self, Snapshot)> {
        fs::create_dir_all(&directory)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join("downloads.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let store = Self {
            directory,
            _lock: lock,
        };
        let snapshot = match fs::read(store.path()) {
            Ok(data) => serde_json::from_slice::<Snapshot>(&data).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Snapshot::new(false, Vec::new())
            }
            Err(error) => return Err(error),
        };
        let mut ids = std::collections::HashSet::new();
        if snapshot.version != 1
            || snapshot
                .tasks
                .iter()
                .any(|task| task.id == 0 || !ids.insert(task.id) || !task.destination.is_absolute())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid download state",
            ));
        }
        Ok((store, snapshot))
    }

    pub fn save(&self, snapshot: &Snapshot) -> io::Result<()> {
        atomic_json(&self.path(), snapshot)
    }

    pub fn journal(&self, id: u64) -> PathBuf {
        self.directory.join(format!("transfer-{id}.json"))
    }

    fn path(&self) -> PathBuf {
        self.directory.join("state.json")
    }
}

pub(crate) fn atomic_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut file, value)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
