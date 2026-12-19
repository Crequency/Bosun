//! 撤销的执行侧（M2c）：把 bosun_core::undo 里的"逆操作描述"变成队列动作。
//!
//! 为什么在这里而不是 core：真正干活的是 IFileOperation，它只能在 file_ops 那条 STA
//! 队列里跑。本模块只做三件事 —— 出栈、把描述翻译成 Op、等队列空闲 —— 所有落盘动作
//! 仍然走 submit_unrecorded，因此撤销**不会**再往栈里塞新条目（见 file_ops 的说明）。
//!
//! 一条约束：只有"看一眼就不该做"的情况才在提交前拒绝（目录已经不空了、源已经不在了），
//! 其余一律交给队列，由它报真实结果。撤销的正确性靠文件系统的结果说话，不靠猜。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use bosun_core::undo::{self, UndoAction, UndoState};

use crate::file_ops::{self, Op};

/// 一次 Ctrl+Z 的结局。
#[derive(Debug, Clone, Default)]
pub struct UndoOutcome {
    /// 栈里没有东西可撤。
    pub empty: bool,
    /// 这一步不可撤销（永久删除），已跳过。
    pub skipped: bool,
    /// 被跳过的原因 / 提交前的拒绝理由。
    pub reason: Option<String>,
    /// 这条记录的描述（"复制 3 项"）。
    pub description: String,
    /// 提交给队列的 opId（探针用它去 fileOpState 里对结果）。
    pub op_ids: Vec<u64>,
    /// 逆操作已经提交给队列，结果还没出来（UI 用 pending_undo 等结果再播报）。
    pub pending: bool,
    /// 队列跑完后的成功率判断（有失败就是 false）。
    pub ok: bool,
    /// 队列里的错误原文（第一条）。
    pub error: Option<String>,
    pub waited_ms: u64,
}

impl UndoOutcome {
    /// 状态栏文案：成功是"已撤销：复制 3 项"，失败带上原因。
    pub fn status(&self) -> String {
        if self.empty {
            return "没有可撤销的操作".to_string();
        }
        if self.skipped {
            return format!(
                "无法撤销：{} · {}",
                self.description,
                self.reason.clone().unwrap_or_else(|| "不可撤销".to_string())
            );
        }
        if let Some(error) = &self.error {
            return format!("撤销失败：{error}");
        }
        undo::undo_status(&self.description)
    }
}

/// 撤销栈快照（探针 undoState 与 state.undoDepth 同源）。
pub fn state() -> UndoState {
    undo::state()
}

/// 栈里还有没有东西可撤。
pub fn can_undo() -> bool {
    undo::depth() > 0
}

/// Ctrl+Z：出栈一步并执行它的逆操作，最多等 timeout。
///
/// 一次调用**只消费一步**：即使这一步包含 3 个文件，也只在栈上退一格 —— 与 Explorer 的
/// Ctrl+Z 一致（一次复制 3 个文件，一次撤销就是"这 3 个"）。
pub fn undo_now(timeout: Duration) -> UndoOutcome {
    // 队列快照仅保留最近几项，多目录撤销可能超出此限制。
    let completed = file_ops::subscribe_results();
    let mut outcome = undo_submit();
    if !outcome.pending {
        return outcome;
    }
    let started = std::time::Instant::now();
    let mut results = Vec::new();
    while results.len() < outcome.op_ids.len() {
        let Ok(item) = completed.recv_timeout(timeout.saturating_sub(started.elapsed())) else {
            break;
        };
        if outcome.op_ids.contains(&item.op_id) {
            results.push(item);
        }
    }
    outcome.waited_ms += started.elapsed().as_millis() as u64;
    outcome.pending = false;
    outcome.ok = outcome.error.is_none()
        && results.len() == outcome.op_ids.len()
        && results.iter().all(|result| result.ok);
    if !outcome.ok {
        outcome.error = results
            .iter()
            .find(|result| !result.ok)
            .map(|result| {
                result
                    .error
                    .clone()
                    .unwrap_or_else(|| format!("{} 项未完成", result.failed))
            })
            .or(outcome.error)
            .or_else(|| Some("撤销结果不完整，未能确认全部操作完成".into()));
    }
    outcome
}

/// 只出栈 + 提交，不等队列（UI 的 Ctrl+Z 用这条：主线程一秒都不能停）。
///
/// 返回的 UndoOutcome.pending 为 true 时，调用方应当记住 description，等队列结果落地
/// 再播报"已撤销：…"（见 file_panel::poll_file_ops 的 pending_undo）。
pub fn undo_submit() -> UndoOutcome {
    let Some(entry) = undo::pop() else {
        return UndoOutcome {
            empty: true,
            description: String::new(),
            ..UndoOutcome::default()
        };
    };

    let description = entry.description.clone();
    let mut outcome = UndoOutcome {
        description: description.clone(),
        ..UndoOutcome::default()
    };

    if let UndoAction::Irreversible { reason } = &entry.action {
        return UndoOutcome {
            skipped: true,
            reason: Some(reason.clone()),
            ..outcome
        };
    }

    let started = std::time::Instant::now();
    let mut note: Option<String> = None;
    match entry.action {
        UndoAction::RemoveCopies { items } => {
            match file_ops::submit_copy_undo(items) {
                Ok(op_id) => outcome.op_ids.push(op_id),
                Err(err) => note = Some(err),
            }
        }
        UndoAction::MoveBack { items } => {
            // 按原目录分组：队列一个 Op 只带一个目标目录，分组后仍然串行执行。
            let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
            // 搬回之后还要改回原名的条目（冲突改名过的）：队列串行，所以紧接着提交
            // rename 一定在 move 之后执行，不必等结果。
            let mut rename_back: Vec<(String, String)> = Vec::new();
            for item in items {
                if !Path::new(&item.now).exists() {
                    continue;
                }
                let current = Path::new(&item.now)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if current != item.name {
                    let moved_back = Path::new(&item.dir)
                        .join(&current)
                        .to_string_lossy()
                        .into_owned();
                    rename_back.push((moved_back, item.name.clone()));
                }
                by_dir.entry(item.dir).or_default().push(item.now);
            }
            if by_dir.is_empty() {
                outcome.reason = Some("这些条目已经不在移动后的位置".to_string());
            }
            for (dir, paths) in by_dir {
                submit(&mut outcome, &mut note, Op::move_to(paths, dir));
            }
            for (path, name) in rename_back {
                submit(&mut outcome, &mut note, Op::rename(path, name));
            }
        }
        UndoAction::RenameBack { current, name } => {
            if !Path::new(&current).exists() {
                outcome.reason = Some(format!("{current} 已经不在原处"));
            } else {
                submit(&mut outcome, &mut note, Op::rename(current, name));
            }
        }
        UndoAction::BatchRenameBack { items } => {
            match file_ops::submit_batch_rename(items, false) {
                Ok(op_id) => outcome.op_ids.push(op_id),
                Err(error) => note = Some(error),
            }
        }
        UndoAction::RestoreRecycled { items } => {
            let pairs: Vec<(String, String)> = items
                .into_iter()
                .filter(|item| !Path::new(&item.original).exists())
                .map(|item| (item.recycled, item.original))
                .collect();
            if pairs.is_empty() {
                outcome.reason = Some("原位置已经有同名条目".to_string());
            } else {
                match file_ops::submit_restore(pairs) {
                    Ok(op_id) => outcome.op_ids.push(op_id),
                    Err(err) => note = Some(err),
                }
            }
        }
        UndoAction::RemoveFolder { paths } => {
            // 只删"此刻确实是空"的目录：用户可能在撤销前又往里面放了东西，
            // 永久删除一个非空目录是不可挽回的错误，宁可拒绝并说明。
            let empty: Vec<String> = paths
                .into_iter()
                .filter(|path| {
                    std::fs::read_dir(path)
                        .map(|mut entries| entries.next().is_none())
                        .unwrap_or(false)
                })
                .collect();
            if empty.is_empty() {
                outcome.reason = Some("目录已不为空".to_string());
            } else {
                submit(&mut outcome, &mut note, Op::delete(empty, true));
            }
        }
        UndoAction::Irreversible { .. } => unreachable!("上面已经拦掉"),
    }

    outcome.waited_ms = started.elapsed().as_millis() as u64;
    if outcome.op_ids.is_empty() {
        outcome.ok = false;
        outcome.error = Some(note.unwrap_or_else(|| {
            outcome
                .reason
                .clone()
                .unwrap_or_else(|| "没有可执行的逆操作".to_string())
        }));
        return outcome;
    }
    // 逆操作已经进了队列，结果还没出来：调用方按 pending 决定是等还是先播报。
    outcome.error = note;
    outcome.pending = true;
    outcome.ok = outcome.error.is_none();
    outcome
}

fn submit(outcome: &mut UndoOutcome, note: &mut Option<String>, op: Op) {
    match file_ops::submit_unrecorded(op) {
        Ok(op_id) => outcome.op_ids.push(op_id),
        Err(err) => *note = Some(err),
    }
}
