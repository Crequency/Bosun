use super::*;

static ASK: AtomicBool = AtomicBool::new(false);
pub fn ask_on_conflict() -> bool {
    ASK.load(Ordering::Relaxed)
}
pub fn toggle_conflict() {
    ASK.fetch_xor(true, Ordering::Relaxed);
}
pub fn submit_interactive(op: Op) -> Result<u64, String> {
    submit(if ask_on_conflict() {
        op.with_collision(Collision::Ask)
    } else {
        op
    })
}

pub fn workload() -> (usize, f64, bool) {
    let state = queue().shared.lock();
    let fraction = state.running.as_ref().map_or(0., |p| {
        let (done, total) = if p.bytes_total > 0 {
            (p.bytes_done, p.bytes_total)
        } else {
            (p.current_index as u64, p.total_items as u64)
        };
        (done as f64 / total.max(1) as f64).min(0.99)
    });
    (
        state.pending + usize::from(state.running.is_some()),
        fraction,
        if state.running.is_some() {
            state.paused
        } else {
            state.suspended
        },
    )
}

pub fn update_taskbar(hwnd: isize, (count, value, paused): (usize, u64, bool)) {
    use std::cell::RefCell;
    use windows::Win32::UI::Shell::{
        ITaskbarList3, TaskbarList, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED,
    };
    thread_local! {
        static LAST:RefCell<Option<(isize,i32,u64)>>=const {RefCell::new(None)};
        static BAR:RefCell<Option<ITaskbarList3>>=const {RefCell::new(None)};
    }
    let mode = if count == 0 {
        TBPF_NOPROGRESS
    } else if paused {
        TBPF_PAUSED
    } else if value == 0 {
        TBPF_INDETERMINATE
    } else {
        TBPF_NORMAL
    };
    let key = (hwnd, mode.0 as i32, value);
    if LAST.with(|v| *v.borrow() == Some(key) || (v.borrow().is_none() && mode == TBPF_NOPROGRESS))
    {
        return;
    }
    BAR.with(|slot| unsafe {
        let mut bar = slot.borrow_mut();
        if bar.is_none() {
            let Ok(instance) = CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_ALL)
            else {
                return;
            };
            if instance.HrInit().is_err() {
                return;
            }
            *bar = Some(instance);
        }
        let api = bar.as_ref().unwrap();
        let h = HWND(hwnd as _);
        if api.SetProgressState(h, mode).is_ok() {
            if mode == TBPF_NORMAL || mode == TBPF_PAUSED {
                let _ = api.SetProgressValue(h, value, 100);
            }
            LAST.with(|v| *v.borrow_mut() = Some(key));
        }
    });
}

impl Job {
    fn id(&self) -> u64 {
        match self {
            Self::Op { op_id, .. }
            | Self::Restore { op_id, .. }
            | Self::BatchRename { op_id, .. } => *op_id,
        }
    }
}

impl FileOpQueue {
    pub(super) fn enqueue(&self, job: Job) -> Result<(), String> {
        let mut state = self.shared.lock();
        if engine_watch_status(&mut state).1 {
            return Err("Shell 文件操作引擎 60 秒内未开始响应；请等待或重启 Bosun 后再试".into());
        }
        self.tx
            .send(())
            .map_err(|_| "文件操作队列已关闭".to_owned())?;
        state.jobs.push_back(job);
        state.pending += 1;
        self.shared.bump();
        Ok(())
    }
}

impl Shared {
    pub(super) fn track_error(&self, result: HRESULT, item: Option<&IShellItem>) {
        if result.is_err() && result != E_ABORT {
            if let Some(path) = item.and_then(item_parsing_name) {
                self.lock().failed_sources.push(path);
            }
        }
    }

    pub(super) fn save_retry(&self, id: u64, op: &Op, missing: &[String]) {
        // Shell can report children of a partially transferred directory. Only
        // retry explicit top-level files; replaying a tree can duplicate successes.
        let errors = std::mem::take(&mut self.lock().failed_sources);
        let failed: std::collections::HashSet<_> = errors
            .iter()
            .chain(missing)
            .map(|p| p.replace('/', "\\").to_lowercase())
            .collect();
        if failed.is_empty() {
            return;
        }
        let items: Vec<_> = op
            .items
            .iter()
            .filter(|p| failed.contains(&p.replace('/', "\\").to_lowercase()))
            .filter(|p| !Path::new(p).is_dir())
            .cloned()
            .collect();
        if !items.is_empty() {
            self.lock().retries.insert(
                id,
                Op {
                    items,
                    collision: Collision::Rename,
                    target: op.target.clone(),
                    kind: op.kind,
                    permanent: false,
                },
            );
        }
    }
}

pub struct Controls {
    pub paused: bool,
    pub suspended: bool,
    pub elapsed: Duration,
    pub waiting: Vec<(u64, String, bool)>,
    pub retryable: HashMap<u64, (usize, Vec<String>)>,
}

pub fn controls() -> Controls {
    let state = queue().shared.lock();
    Controls {
        paused: state.paused,
        suspended: state.suspended,
        elapsed: state.started.map_or(Duration::ZERO, |t| t.elapsed()),
        waiting: state
            .jobs
            .iter()
            .map(|job| {
                let (label, can_change) = match job {
                    Job::Op { op, record, .. } => (
                        format!(
                            "{} · {} 项 · {}",
                            op.kind.verb_cn(),
                            op.items.len(),
                            op.target.as_deref().unwrap_or_default()
                        ),
                        *record,
                    ),
                    Job::BatchRename { .. } => ("批量重命名".into(), false),
                    Job::Restore { .. } => ("还原".into(), false),
                };
                (job.id(), label, can_change)
            })
            .collect(),
        retryable: state
            .retries
            .iter()
            .map(|(id, op)| {
                (
                    *id,
                    (op.items.len(), op.items.iter().take(50).cloned().collect()),
                )
            })
            .collect(),
    }
}

pub fn pause_current(id: u64, pause: bool) {
    let shared = &queue().shared;
    let mut state = shared.lock();
    if state
        .running
        .as_ref()
        .is_some_and(|p| p.op_id == id && matches!(p.kind.as_str(), "copy" | "move"))
    {
        state.paused = pause;
        shared.bump();
    }
}

pub fn cancel_current(id: u64) {
    let shared = &queue().shared;
    let state = shared.lock();
    if let Some(p) = state.running.as_ref().filter(|p| p.op_id == id) {
        shared
            .abort_bytes_seen
            .store(p.bytes_done, Ordering::SeqCst);
        shared.abort_requests.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn suspend_queue(suspend: bool) {
    let queue = queue();
    let mut state = queue.shared.lock();
    if state.suspended == suspend {
        return;
    }
    state.suspended = suspend;
    if !suspend {
        for _ in &state.jobs {
            let _ = queue.tx.send(());
        }
    }
    queue.shared.bump();
}

pub fn change_pending(id: u64, cancel: bool) {
    let shared = &queue().shared;
    let mut state = shared.lock();
    let Some(pos) = state.jobs.iter().position(|job| job.id() == id) else {
        return;
    };
    if !matches!(state.jobs[pos], Job::Op { record: true, .. }) {
        return;
    }
    let job = state.jobs.remove(pos).unwrap();
    if cancel {
        state.pending -= 1;
        state.cancelled += 1;
        state.failed += 1;
        let result = OpResult {
            op_id: id,
            cancelled: true,
            error: Some("排队时取消".into()),
            ..Default::default()
        };
        state
            .subscribers
            .retain(|tx| tx.send(result.clone()).is_ok());
        state.recent.push_back(result);
        if state.recent.len() > RECENT_LIMIT {
            if let Some(old) = state.recent.pop_front() {
                state.retries.remove(&old.op_id);
            }
        }
    } else {
        state.jobs.push_front(job);
    }
    shared.bump();
}

pub fn retry_failed(id: u64, item: Option<&str>) -> Result<u64, String> {
    let mut state = queue().shared.lock();
    let saved = state.retries.get_mut(&id).ok_or("没有可重试的失败项")?;
    let op = if let Some(path) = item {
        let index = saved
            .items
            .iter()
            .position(|s| s == path)
            .ok_or("失败项已变化")?;
        let mut single = Op::copy(
            vec![saved.items.remove(index)],
            saved.target.clone().ok_or("缺少目标")?,
        );
        single.kind = saved.kind;
        if saved.items.is_empty() {
            state.retries.remove(&id);
        }
        single
    } else {
        state.retries.remove(&id).unwrap()
    };
    drop(state);
    submit(op)
}

#[cfg(test)]
#[test]
fn queue_control_and_partial_retry() {
    let dir = std::env::temp_dir().join(format!("bosun-file-ops-retry-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("dest");
    let good = dir.join("good.txt");
    let missing = dir.join("missing.txt");
    std::fs::write(&good, b"first").unwrap();
    let missing = missing.to_string_lossy().into_owned();
    let op = Op::copy(
        vec![good.to_string_lossy().into_owned(), missing.clone()],
        dest.to_string_lossy(),
    );
    suspend_queue(true);
    let cancel = submit(op.clone()).unwrap();
    let id = submit(op).unwrap();
    change_pending(id, false);
    assert_eq!(controls().waiting[0].0, id);
    change_pending(cancel, true);
    suspend_queue(false);
    let snapshot = wait_idle(Duration::from_secs(15));
    assert!(snapshot.idle());
    assert_eq!(controls().retryable[&id].1, vec![missing.clone()]);
    std::fs::write(&missing, b"second").unwrap();
    std::fs::write(&good, b"updated").unwrap();
    let retry = retry_failed(id, Some(&missing)).unwrap();
    assert!(retry_failed(id, None).is_err());
    let result = wait_idle(Duration::from_secs(15));
    assert!(result.recent.iter().any(|r| r.op_id == retry && r.ok));
    assert_eq!(std::fs::read(dest.join("good.txt")).unwrap(), b"first");
    assert_eq!(std::fs::read(dest.join("missing.txt")).unwrap(), b"second");
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 2);
    use std::os::windows::fs::OpenOptionsExt;
    let locked = dir.join("locked.bin");
    std::fs::write(&locked, b"occupied").unwrap();
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&locked)
        .unwrap();
    let other = dir.join("other");
    let id = submit(Op::copy(
        vec![good.display().to_string(), locked.display().to_string()],
        other.to_string_lossy(),
    ))
    .unwrap();
    let result = wait_idle(Duration::from_secs(15));
    drop(handle);
    let row = result.recent.iter().find(|r| r.op_id == id).unwrap();
    assert!(!row.ok && !row.cancelled && row.error.is_some(), "{row:?}");
    use ConflictChoice::*;
    let transfer = |choice, all| {
        let items = vec![good.display().to_string(), missing.clone()];
        let id = submit(Op::copy(items, dest.to_string_lossy()).with_collision(Collision::Ask)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut n = 0;
        while is_busy() {
            assert!(Instant::now() < deadline, "未收到冲突结果");
            if let Some(c) = conflict() {
                assert!(c.replaceable);
                if all { toggle_all(c.id); }
                decide(c.id, choice);
                n += 1;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = wait_idle(Duration::from_secs(2));
        let row = result.recent.iter().find(|r| r.op_id == id).unwrap();
        assert_eq!(row.cancelled, choice == Cancel, "{row:?}");
        assert_eq!(row.ok, choice != Cancel, "{row:?}");
        assert_eq!(n, if all || choice == Cancel { 1 } else { 2 });
    };
    transfer(Cancel, false);
    transfer(Skip, true);
    assert_eq!(std::fs::read(dest.join("good.txt")).unwrap(), b"first");
    transfer(Overwrite, false);
    assert_eq!(std::fs::read(dest.join("good.txt")).unwrap(), b"updated");
    transfer(Rename, true);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 4);
    std::fs::remove_dir_all(dir).unwrap();
}

pub fn clear_history() {
    let shared = &queue().shared;
    let mut state = shared.lock();
    state.recent.clear();
    state.retries.clear();
    state.done = 0;
    state.failed = 0;
    state.cancelled = 0;
    shared.bump();
}
