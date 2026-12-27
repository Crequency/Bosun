use super::*;
use std::os::windows::fs::MetadataExt;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChoice {
    Rename,
    Skip,
    Overwrite,
    Newer,
    Cancel,
}

#[derive(Clone)]
pub struct Conflict {
    pub id: u64,
    pub paths: [PathBuf; 2],
    pub sizes: [u64; 2],
    pub times: [u64; 2],
    pub directories: [bool; 2],
    pub replaceable: bool,
    pub all: bool,
}

type Answer = (ConflictChoice, bool);
static NEXT: AtomicU64 = AtomicU64::new(1);
static PROMPTS: LazyLock<Mutex<VecDeque<(Conflict, Sender<Answer>)>>> =
    LazyLock::new(Default::default);

pub fn conflict() -> Option<Conflict> {
    PROMPTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).front().map(|(c, _)| c.clone())
}
pub fn toggle_all(id: u64) {
    if let Some((c, _)) = PROMPTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .front_mut()
        .filter(|(c, _)| c.id == id)
    {
        c.all = !c.all;
    }
}
pub fn decide(id: u64, choice: ConflictChoice) {
    let mut prompts = PROMPTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if prompts.front().is_some_and(|(c, _)| {
        c.id == id
            && (c.replaceable
                || !matches!(choice, ConflictChoice::Overwrite | ConflictChoice::Newer))
    }) {
        if let Some((c, tx)) = prompts.pop_front() {
            let _ = tx.send((choice, c.all));
        }
    }
}

/// Called only on a worker. A pending comparison never holds a queue lock.
pub fn compare_paths(
    source: &Path,
    target: &Path,
    apply: &mut Option<ConflictChoice>,
    cancel: impl Fn() -> bool,
) -> Result<ConflictChoice, String> {
    use ConflictChoice::*;
    let meta = [source, target].map(std::fs::symlink_metadata);
    let [a, b] = meta;
    let a = a.map_err(|e| e.to_string())?;
    let b = b.map_err(|e| e.to_string())?;
    let replaceable = [&a, &b]
        .iter()
        .all(|m| m.is_file() && m.file_attributes() & 0x400 == 0)
        && !source
            .to_string_lossy()
            .eq_ignore_ascii_case(&target.to_string_lossy());
    let times = [a.last_write_time(), b.last_write_time()];
    let choice = if let Some(choice) = apply.filter(|v| replaceable || matches!(v, Skip | Rename)) {
        choice
    } else {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let request = Conflict {
            id,
            paths: [source.to_owned(), target.to_owned()],
            sizes: [a.len(), b.len()],
            times,
            directories: [a.is_dir(), b.is_dir()],
            replaceable,
            all: false,
        };
        let (tx, rx) = mpsc::channel();
        PROMPTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push_back((request, tx));
        loop {
            if cancel() {
                PROMPTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|(c, _)| c.id != id);
                return Ok(Cancel);
            }
            match rx.recv_timeout(Duration::from_millis(40)) {
                Ok((choice, all)) => {
                    if all {
                        *apply = Some(choice);
                    }
                    break choice;
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(Cancel),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    };
    Ok(match choice {
        Newer if times[0] > times[1] => Overwrite,
        Newer => Skip,
        other => other,
    })
}

pub(super) fn transfer(
    shared: &Arc<Shared>,
    id: u64,
    op: &mut Op,
    prepared: &mut Prepared,
) -> Result<Performed, String> {
    use ConflictChoice::*;
    let folder = prepared.dest.clone().ok_or("缺少目标目录")?;
    let mut normal = Vec::new();
    let mut replacements = Vec::new();
    let mut apply = None;
    let cancelled = || shared.abort_requests.load(Ordering::SeqCst) > 0;
    let abort = || Performed {
        aborted: true,
        ..Default::default()
    };
    for source in &prepared.sources {
        if cancelled() {
            return Ok(abort());
        }
        let path = Path::new(source);
        let target = folder.join(path.file_name().ok_or("源文件名无效")?);
        if !target.try_exists().map_err(|e| e.to_string())? {
            normal.push(source.clone());
            continue;
        }
        let target_text = target.to_string_lossy();
        let stamp = copy_stamp(&target_text);
        let original = copy_stamp(source);
        match compare_paths(path, &target, &mut apply, || {
            pump_messages();
            cancelled()
        })? {
            Cancel => return Ok(abort()),
            Skip => continue,
            Rename => normal.push(source.clone()),
            Overwrite => {
                let stamp = stamp.ok_or("目标被占用或无法校验，已保留文件")?;
                let src = original.ok_or("源被占用或无法校验，已保留文件")?;
                if src.volume == stamp.volume && src.file_id == stamp.file_id {
                    return Err("源和目标是同一文件".into());
                }
                replacements.push((source.clone(), src, stamp));
            }
            Newer => return Err("比较结果未转换为覆盖或跳过".into()),
        }
    }
    // IFileOperation flags apply to an entire batch. Keep all unapproved
    // destinations in rename mode, even if a new collision appears after scanning.
    op.collision = Collision::Rename;
    prepared.sources = normal;
    prepared.total_items = prepared.sources.len() as u32;
    let mut result = if prepared.sources.is_empty() {
        Performed::default()
    } else {
        perform(shared, id, op, prepared, false, vec![])?
    };
    if replacements.is_empty() {
        return Ok(result);
    }
    op.collision = Collision::Overwrite;
    for (source, src, dest) in replacements {
        if cancelled() || result.aborted {
            result.aborted = true;
            break;
        }
        let one = Prepared {
            sources: vec![source.clone()],
            dest: Some(folder.clone()),
            missing: vec![],
            folders: vec![],
            bytes_total: prepared.bytes_total,
            total_items: 1,
        };
        let outcome = if copy_stamp(&source).as_ref() != Some(&src)
            || copy_stamp(&dest.path).as_ref() != Some(&dest)
        {
            Err("源或目标已变化，已保留文件".to_string())
        } else {
            perform(shared, id, op, &one, false, vec![])
        };
        match outcome {
            Ok(mut part) => {
                result.created.append(&mut part.created);
                result.completed += part.completed;
                result.failed += part.failed;
                result.aborted = part.aborted;
                result.error = result.error.or(part.error);
                result.bytes = result.bytes.saturating_add(part.bytes);
                prepared.sources.push(source);
            }
            Err(e) => {
                shared.lock().failed_sources.push(source);
                result.failed += 1;
                result.error.get_or_insert(e);
            }
        }
    }
    Ok(result)
}
