use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

static WRITES: Mutex<()> = Mutex::new(());
const ENTRY_LIMIT: usize = 5000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    CreateFolder,
    CreateFile,
    Replace,
    Delete,
    Skip(&'static str),
}

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::CreateFolder => "新建目录",
            Self::CreateFile => "新建文件",
            Self::Replace => "覆盖",
            Self::Delete => "删除（备份）",
            Self::Skip(_) => "跳过",
        }
    }
}

#[derive(Debug)]
pub struct Step {
    pub path: PathBuf,
    pub action: Action,
    source: Option<Entry>,
    target: Option<Entry>,
}

#[derive(Debug)]
pub struct Plan {
    source: PathBuf,
    target: PathBuf,
    steps: Vec<Step>,
    delete_extras: bool,
    source_entries: Entries,
    target_entries: Entries,
}

impl Plan {
    pub fn source(&self) -> &Path {
        &self.source
    }
    pub fn target(&self) -> &Path {
        &self.target
    }
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn change_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| !matches!(step.action, Action::Skip(_)))
            .count()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    bytes: [u8; 32],
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EntryKind {
    Folder,
    File(Stamp),
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    path: PathBuf,
    kind: EntryKind,
}

type Entries = BTreeMap<String, Entry>;

fn io_error(path: &Path, error: io::Error) -> String {
    format!("{}：{error}", display_path(path))
}

pub fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    }
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and cloud placeholders are reparse points too.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn metadata(path: &Path) -> Result<Option<Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(io_error(path, err)),
    }
}

fn plain_directory(path: &Path) -> Result<(), String> {
    if metadata(path)?.is_some_and(|meta| !is_link(&meta) && meta.is_dir()) {
        Ok(())
    } else {
        Err(format!("目录已变化或为链接：{}", display_path(path)))
    }
}

fn root(path: &str) -> Result<PathBuf, String> {
    let path = Path::new(path.trim().trim_matches('"'));
    if !path.is_absolute() {
        return Err("同步与合并需要两个绝对目录路径".into());
    }
    plain_directory(path)?;
    fs::canonicalize(path).map_err(|err| io_error(path, err))
}

fn parents(root: &Path, relative: &Path) -> Result<(), String> {
    plain_directory(root)?;
    let mut path = root.to_owned();
    if let Some(parent) = relative.parent() {
        for part in parent.components() {
            path.push(part);
            plain_directory(&path)?;
        }
    }
    Ok(())
}

fn stamp(path: &Path) -> Result<Stamp, String> {
    let changed = || format!("文件已变化：{}", display_path(path));
    let meta = metadata(path)?
        .filter(|meta| meta.is_file() && !is_link(meta))
        .ok_or_else(changed)?;
    let modified = meta.modified().map_err(|err| io_error(path, err))?;
    let mut file = File::open(path).map_err(|err| io_error(path, err))?;
    let mut bytes = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|err| io_error(path, err))?;
        if count == 0 {
            break;
        }
        bytes.update(&buffer[..count]);
    }
    let current = metadata(path)?
        .filter(|meta| meta.is_file() && !is_link(meta))
        .ok_or_else(changed)?;
    if current.len() != meta.len() || current.modified().ok() != Some(modified) {
        return Err(changed());
    }
    Ok(Stamp {
        len: meta.len(),
        modified,
        bytes: bytes.finalize().into(),
    })
}

fn scan(root: &Path) -> Result<Entries, String> {
    plain_directory(root)?;
    let mut paths = vec![PathBuf::new()];
    let mut found = Entries::new();
    while let Some(relative) = paths.pop() {
        let directory = root.join(&relative);
        plain_directory(&directory)?;
        for entry in fs::read_dir(&directory).map_err(|err| io_error(&directory, err))? {
            let entry = entry.map_err(|err| io_error(&directory, err))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|err| io_error(&path, err))?;
            let path_in_tree = relative.join(entry.file_name());
            let name = path_in_tree.to_str().ok_or("目录包含无法读取的文件名")?;
            let key = name.replace('\\', "/").to_lowercase();
            if found.contains_key(&key) {
                return Err(format!("路径仅大小写不同，无法安全对齐：{name}"));
            }
            if found.len() == ENTRY_LIMIT {
                return Err(format!("单侧目录超过 {ENTRY_LIMIT} 项，请选择较小的目录"));
            }
            let kind = if is_link(&meta) {
                EntryKind::Unsupported
            } else if meta.is_dir() {
                paths.push(path_in_tree.clone());
                EntryKind::Folder
            } else if meta.is_file() {
                EntryKind::File(stamp(&path)?)
            } else {
                EntryKind::Unsupported
            };
            found.insert(
                key,
                Entry {
                    path: path_in_tree,
                    kind,
                },
            );
        }
    }
    Ok(found)
}

pub fn plan(source: &str, target: &str, delete_extras: bool) -> Result<Plan, String> {
    let source = root(source)?;
    let target = root(target)?;
    let a = PathBuf::from(display_path(&source).to_lowercase());
    let b = PathBuf::from(display_path(&target).to_lowercase());
    if a.starts_with(&b) || b.starts_with(&a) {
        return Err("源和目标不能是同一个目录或彼此的子目录".into());
    }
    if target.parent().is_none() {
        return Err("请选择卷或共享下的子目录，以便保存同卷备份".into());
    }
    let source_entries = scan(&source)?;
    let target_entries = scan(&target)?;
    let keys: BTreeSet<_> = source_entries.keys().chain(target_entries.keys()).collect();
    let mut blocked = BTreeSet::new();
    let mut steps = Vec::with_capacity(keys.len());
    for key in keys {
        let source = source_entries.get(key);
        let target = target_entries.get(key);
        let a = source.map(|entry| &entry.kind);
        let b = target.map(|entry| &entry.kind);
        let has_conflict = matches!(a, Some(EntryKind::Unsupported))
            || matches!(b, Some(EntryKind::Unsupported))
            || matches!(
                (a, b),
                (Some(EntryKind::Folder), Some(EntryKind::File(_)))
                    | (Some(EntryKind::File(_)), Some(EntryKind::Folder))
            );
        let blocked_parent = key
            .match_indices('/')
            .any(|(offset, _)| blocked.contains(&key[..offset]));
        if has_conflict {
            blocked.insert(key.as_str());
        }
        let action = if blocked_parent {
            Action::Skip("上级目录存在类型冲突或重解析点")
        } else if has_conflict {
            Action::Skip("类型冲突、链接或不支持的项目")
        } else {
            match (a, b) {
                (Some(EntryKind::Folder), None) => Action::CreateFolder,
                (Some(EntryKind::File(_)), None) => Action::CreateFile,
                (Some(EntryKind::File(a)), Some(EntryKind::File(b))) if a.bytes != b.bytes => {
                    Action::Replace
                }
                (None, Some(EntryKind::File(_))) if delete_extras => Action::Delete,
                (None, Some(EntryKind::Folder)) => Action::Skip("保留目标端目录"),
                (None, Some(EntryKind::File(_))) => Action::Skip("保留目标端多余文件"),
                _ => Action::Skip("相同"),
            }
        };
        steps.push(Step {
            path: target.or(source).unwrap().path.clone(),
            action,
            source: source.cloned(),
            target: target.cloned(),
        });
    }
    Ok(Plan {
        source,
        target,
        steps,
        delete_extras,
        source_entries,
        target_entries,
    })
}

#[derive(Debug)]
pub struct Failure {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug)]
struct Applied {
    index: usize,
    path: PathBuf,
    action: Action,
    before: Option<Stamp>,
    after: Option<Stamp>,
    directory_created: Option<SystemTime>,
}

#[derive(Debug)]
pub struct Receipt {
    target: PathBuf,
    backup: PathBuf,
    applied: Vec<Applied>,
    pub completed: usize,
    pub failures: Vec<Failure>,
}

impl Receipt {
    pub fn backup(&self) -> &Path {
        &self.backup
    }
    pub fn undo_remaining(&self) -> usize {
        self.applied.len()
    }
}

fn log(file: &mut File, value: Value) -> Result<(), String> {
    writeln!(file, "{value}")
        .and_then(|_| file.sync_data())
        .map_err(|err| format!("无法写入同步记录：{err}"))
}

fn same(expected: &Stamp, path: &Path) -> Result<(), String> {
    if stamp(path)? != *expected {
        return Err(format!("文件与预览不一致：{}", display_path(path)));
    }
    Ok(())
}

fn absent(path: &Path) -> Result<(), String> {
    if metadata(path)?.is_some() {
        return Err(format!("路径已被占用：{}", display_path(path)));
    }
    Ok(())
}

#[cfg(windows)]
fn move_new(from: &Path, to: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW},
        core::PCWSTR,
    };
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let from_w = wide(from);
    let to_w = wide(to);
    // No REPLACE_EXISTING: never overwrite a file created after validation.
    unsafe {
        MoveFileExW(
            PCWSTR(from_w.as_ptr()),
            PCWSTR(to_w.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(|err| {
        format!(
            "无法移动 {} → {}：{err}",
            display_path(from),
            display_path(to)
        )
    })
}

#[cfg(not(windows))]
fn move_new(from: &Path, to: &Path) -> Result<(), String> {
    fs::hard_link(from, to).map_err(|err| io_error(to, err))?;
    fs::remove_file(from).map_err(|err| io_error(from, err))
}

fn move_checked(from: &Path, to: &Path, expected: &Stamp) -> Result<(), String> {
    same(expected, from)?;
    move_new(from, to)?;
    if let Err(error) = same(expected, to) {
        return Err(restore_error(to, from, error));
    }
    Ok(())
}

fn restore_error(from: &Path, to: &Path, error: String) -> String {
    match move_new(from, to) {
        Ok(()) => error,
        Err(restore) => format!("{error}；原文件留在 {}：{restore}", display_path(from)),
    }
}

fn apply_step(plan: &Plan, step: &Step, backup: &Path, index: usize) -> Result<Applied, String> {
    parents(&plan.target, &step.path)?;
    let target = plan.target.join(&step.path);
    let mut applied = Applied {
        index,
        path: step.path.clone(),
        action: step.action,
        before: None,
        after: None,
        directory_created: None,
    };
    let old = backup.join(format!("{index}.before"));
    if step.action == Action::CreateFolder {
        let source = step.source.as_ref().unwrap();
        parents(&plan.source, &source.path)?;
        plain_directory(&plan.source.join(&source.path))?;
        fs::create_dir(&target).map_err(|err| io_error(&target, err))?;
        applied.directory_created = fs::symlink_metadata(&target)
            .and_then(|meta| meta.created())
            .ok();
        return Ok(applied);
    }

    let staged = backup.join(format!("{index}.new"));
    if let Some(Entry {
        path,
        kind: EntryKind::File(expected),
    }) = &step.source
    {
        parents(&plan.source, path)?;
        let source = plan.source.join(path);
        same(expected, &source)?;
        fs::copy(&source, &staged).map_err(|err| io_error(&staged, err))?;
        let copied = stamp(&staged)?;
        same(expected, &source)?;
        if copied.bytes != expected.bytes {
            return Err(format!("复制时源文件变化：{}", display_path(&source)));
        }
        applied.after = Some(copied);
    }
    parents(&plan.target, &step.path)?;
    if let Some(Entry {
        kind: EntryKind::File(expected),
        ..
    }) = &step.target
    {
        move_checked(&target, &old, expected)?;
        applied.before = Some(expected.clone());
    }
    if applied.after.is_some() {
        if let Err(error) = absent(&target).and_then(|_| move_new(&staged, &target)) {
            return Err(if applied.before.is_some() {
                restore_error(&old, &target, error)
            } else {
                error
            });
        }
    }
    Ok(applied)
}

pub fn execute(plan: &Plan) -> Result<Receipt, String> {
    let _guard = WRITES
        .try_lock()
        .map_err(|_| "另一个同步或撤销操作正在执行")?;
    if plan.change_count() == 0 {
        return Err("计划没有需要执行的变更".into());
    }
    for (root, expected) in [
        (&plan.source, &plan.source_entries),
        (&plan.target, &plan.target_entries),
    ] {
        let current = scan(root)?;
        if let Some(changed) = expected
            .iter()
            .find_map(|(key, entry)| (current.get(key) != Some(entry)).then_some(entry))
            .or_else(|| {
                current
                    .iter()
                    .find_map(|(key, entry)| (!expected.contains_key(key)).then_some(entry))
            })
        {
            return Err(format!(
                "预览后路径已变化，请重新生成计划；未写入任何文件：{}",
                display_path(&root.join(&changed.path))
            ));
        }
    }
    let Some(target_parent) = plan.target.parent() else {
        return Err("目标目录没有上级目录，无法建立回滚目录".into());
    };
    let backup = target_parent.join(format!(".bosun-sync-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&backup).map_err(|err| io_error(&backup, err))?;
    let journal = backup.join("operations.jsonl");
    let mut file = File::create_new(&journal).map_err(|err| io_error(&journal, err))?;
    log(
        &mut file,
        json!({
            "source": display_path(&plan.source), "target": display_path(&plan.target),
            "deleteExtras": plan.delete_extras,
            "steps": plan.steps.iter().map(|step| json!({
                "path": step.path, "action": step.action.label(),
            })).collect::<Vec<_>>()
        }),
    )?;
    let mut receipt = Receipt {
        target: plan.target.clone(),
        backup,
        applied: Vec::new(),
        completed: 0,
        failures: Vec::new(),
    };
    for (index, step) in plan
        .steps
        .iter()
        .enumerate()
        .filter(|(_, step)| !matches!(step.action, Action::Skip(_)))
    {
        if let Err(reason) = log(&mut file, json!({"event":"started", "index": index})) {
            receipt.failures.push(Failure {
                path: step.path.clone(),
                reason,
            });
            break;
        }
        let outcome = match apply_step(plan, step, &receipt.backup, index) {
            Ok(applied) => {
                receipt.applied.push(applied);
                receipt.completed += 1;
                json!({"event":"done", "index":index})
            }
            Err(reason) => {
                let event = json!({"event":"failed", "index":index, "reason": reason});
                receipt.failures.push(Failure {
                    path: step.path.clone(),
                    reason,
                });
                event
            }
        };
        if let Err(reason) = log(&mut file, outcome) {
            receipt.failures.push(Failure {
                path: step.path.clone(),
                reason,
            });
            break;
        }
    }
    Ok(receipt)
}

fn undo_step(target_root: &Path, backup: &Path, applied: &Applied) -> Result<(), String> {
    parents(target_root, &applied.path)?;
    let target = target_root.join(&applied.path);
    if applied.action == Action::CreateFolder {
        plain_directory(&target)?;
        if applied.directory_created.is_none()
            || fs::symlink_metadata(&target)
                .and_then(|meta| meta.created())
                .ok()
                != applied.directory_created
        {
            return Err(format!(
                "无法确认目录仍是同步时创建的目录：{}",
                display_path(&target)
            ));
        }
        return fs::remove_dir(&target).map_err(|err| io_error(&target, err));
    }
    let before = backup.join(format!("{}.before", applied.index));
    let displaced = backup.join(format!("{}.undone", applied.index));
    if let Some(expected) = &applied.before {
        same(expected, &before)?;
    }
    if let Some(expected) = &applied.after {
        move_checked(&target, &displaced, expected)?;
    }
    if applied.before.is_some() {
        if let Err(error) = move_new(&before, &target) {
            return Err(if applied.after.is_some() {
                restore_error(&displaced, &target, error)
            } else {
                error
            });
        }
    }
    Ok(())
}

pub fn undo(receipt: &mut Receipt) -> Result<Vec<Failure>, String> {
    let _guard = WRITES
        .try_lock()
        .map_err(|_| "另一个同步或撤销操作正在执行")?;
    plain_directory(&receipt.backup)?;
    let journal = receipt.backup.join("operations.jsonl");
    let mut file = OpenOptions::new()
        .append(true)
        .open(&journal)
        .map_err(|err| io_error(&journal, err))?;
    let mut failures = Vec::new();
    for index in (0..receipt.applied.len()).rev() {
        let change = &receipt.applied[index];
        if let Err(reason) = log(
            &mut file,
            json!({"event":"undo-started", "index":change.index}),
        ) {
            failures.push(Failure {
                path: change.path.clone(),
                reason,
            });
            break;
        }
        let event = match undo_step(&receipt.target, &receipt.backup, change) {
            Ok(()) => {
                let step = receipt.applied.remove(index);
                json!({"event":"undone", "index":step.index})
            }
            Err(reason) => {
                let event = json!({"event":"undo-failed", "index":change.index, "reason":reason});
                failures.push(Failure {
                    path: change.path.clone(),
                    reason,
                });
                event
            }
        };
        if let Err(reason) = log(&mut file, event) {
            failures.push(Failure {
                path: journal.clone(),
                reason,
            });
            break;
        }
    }
    Ok(failures)
}
