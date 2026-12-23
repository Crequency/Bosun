//! 撤销栈（M2c）：只保存"逆操作该怎么描述"，不碰文件系统、不碰 COM。
//!
//! 分层原因：真正执行逆操作必须走 bosun-win::file_ops 的 STA 队列（MoveItem /
//! DeleteItem 只能在那个 apartment 里跑），而从回收站还原还要 IFileOperation
//! 的回收站命名空间。本模块刻意留在"纯逻辑"这一层，于是它能被 cargo test 与
//! --self-test 直接覆盖（栈深、出栈顺序、不可撤销标记、描述文案），
//! 执行部分在 bosun_win::undo_ops。
//!
//! 栈语义（与 Explorer 的 Ctrl+Z 对齐的三条）：
//! 1. **深度 20**：超出时丢最旧的一条，用户的"刚才那步"永远不会被挤掉。
//! 2. **一次撤销只退一步**：出栈即消费。Copy 的逆操作是"删掉这次新建的文件"，
//!    那条删除**不再进栈**（否则删了又删，Ctrl+Z 变成绞肉机）。
//! 3. **不可撤销的操作仍然进栈**：永久删除没法反悔，但"按了 Ctrl+Z 却没反应"
//!    是最差的手感。所以它占一个位置，撤销时把"这一步不可撤销"报给状态栏后跳过
//!    （UndoAction::Irreversible），栈继续往下走。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

/// 撤销栈深度（步）。20 步覆盖"复制/移动/改名/删除"揉在一起的日常节奏，
/// 再深也记不住自己 30 步前干了什么。
pub const UNDO_DEPTH: usize = 20;

/// Move 的逆：把 now（移动后的完整路径）搬回 dir（原来的父目录），名字恢复成 name。
///
/// 为什么要带 name：目标目录里已经有同名文件时 Shell 会改名成 "x - 副本.txt"，
/// 只搬回目录的话文件就叫 "x - 副本.txt" 了。Explorer 的 Ctrl+Z 会把名字也改回来，
/// 这里靠"搬回之后再改名"两条队列动作达到同样效果（队列串行，顺序有保证）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoMoveItem {
    pub now: String,
    pub dir: String,
    pub name: String,
}

/// Delete 的逆：把回收站里的 recycled 还原成 original。
///
/// recycled 是回收站条目的解析名（形如 ::{645FF040-...}\$RZ1234.txt），由
/// IFileOperationProgressSink::PostDeleteItem 的 psiNewlyCreated 给出 —— 这是
/// 唯一"当场拿到回收站条目"的时机，事后再按时间戳去回收站里猜会认错文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoRestoreItem {
    pub original: String,
    pub recycled: String,
}

/// 仅记录 Shell 回调确认的新副本。文件 ID 防止同路径替换，变更时间用于拒绝事后编辑。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UndoCopyItem {
    pub path: String,
    pub volume: u32,
    pub file_id: u64,
    pub created: i64,
    pub changed: i64,
    pub modified: i64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRenameItem {
    pub path: std::path::PathBuf,
    pub name: String,
    /// （卷序号, 文件索引, 0）。第三位恒为 0：NTFS 文件系统隧道会在改名后把旧名字的
    /// 创建时间带到新名字上，创建时间不能作为跨改名的稳定身份。
    pub identity: (u32, u64, u64),
}

/// 一条逆操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoAction {
    /// Copy 的逆：核验副本后移入回收站。
    RemoveCopies { items: Vec<UndoCopyItem> },
    /// Move 的逆：搬回原目录。
    MoveBack { items: Vec<UndoMoveItem> },
    /// Rename 的逆：改回原名。
    RenameBack { current: String, name: String },
    BatchRenameBack { items: Vec<BatchRenameItem> },
    /// 删除到回收站的逆：从回收站还原。
    RestoreRecycled { items: Vec<UndoRestoreItem> },
    /// CreateFolder 的逆：删掉这个（此时应为空的）目录。
    RemoveFolder { paths: Vec<String> },
    /// 无法撤销的操作（永久删除、找不到回收站条目……）。占位用，撤销时跳过并说明。
    Irreversible { reason: String },
}

impl UndoAction {
    /// 这一步真的能反悔吗。Irreversible 是唯一否。
    pub fn reversible(&self) -> bool {
        !matches!(self, Self::Irreversible { .. })
    }

    /// 这一条会影响多少个条目（状态栏与探针用）。
    pub fn item_count(&self) -> usize {
        match self {
            Self::RemoveCopies { items } => items.len(),
            Self::RemoveFolder { paths } => paths.len(),
            Self::MoveBack { items } => items.len(),
            Self::RestoreRecycled { items } => items.len(),
            Self::RenameBack { .. } => 1,
            Self::BatchRenameBack { items } => items.len(),
            Self::Irreversible { .. } => 0,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::RemoveCopies { .. } => "removeCopies",
            Self::MoveBack { .. } => "moveBack",
            Self::RenameBack { .. } => "renameBack",
            Self::BatchRenameBack { .. } => "batchRenameBack",
            Self::RestoreRecycled { .. } => "restoreRecycled",
            Self::RemoveFolder { .. } => "removeFolder",
            Self::Irreversible { .. } => "irreversible",
        }
    }
}

/// 栈里的一条记录：对用户说的是 description，对执行层说的是 action。
#[derive(Debug, Clone)]
pub struct UndoEntry {
    /// 状态栏文案的主语部分，例如"复制 3 项"、"重命名 a.txt"。
    pub description: String,
    pub action: UndoAction,
    /// 产生这一步的 file-ops opId（探针据此把"结果"和"可撤销项"对上号）。
    pub op_id: u64,
}

impl UndoEntry {
    pub fn new(description: impl Into<String>, action: UndoAction, op_id: u64) -> Self {
        Self {
            description: description.into(),
            action,
            op_id,
        }
    }

    pub fn reversible(&self) -> bool {
        self.action.reversible()
    }
}

/// 撤销栈快照（探针 undoState 与 state.undoDepth 同源）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UndoState {
    pub depth: usize,
    /// 最近一条（下一次 Ctrl+Z 会回退的那一步）的描述。
    pub last: Option<String>,
    /// 栈里可撤销的条数（永久删除这类占位不算）。
    pub reversible: usize,
    /// 最近一条的动作种类（UndoAction::kind）。
    pub last_kind: Option<String>,
    /// 最近一条是否可撤销。
    pub last_reversible: bool,
}

#[derive(Default)]
struct Stack {
    entries: VecDeque<UndoEntry>,
    total_pushed: u64,
    total_popped: u64,
}

fn stack() -> &'static Mutex<Stack> {
    static STACK: OnceLock<Mutex<Stack>> = OnceLock::new();
    STACK.get_or_init(|| Mutex::new(Stack::default()))
}

fn lock() -> std::sync::MutexGuard<'static, Stack> {
    // 栈只存字符串，锁里没有会 panic 的操作；毒化时直接用内部值继续。
    stack().lock().unwrap_or_else(|err| err.into_inner())
}

/// 记一条逆操作，返回入栈后的深度。超出深度时丢最旧的一条。
pub fn push(entry: UndoEntry) -> usize {
    let mut stack = lock();
    stack.entries.push_back(entry);
    stack.total_pushed += 1;
    while stack.entries.len() > UNDO_DEPTH {
        stack.entries.pop_front();
    }
    stack.entries.len()
}

/// 取走最近一条（出栈）。
pub fn pop() -> Option<UndoEntry> {
    let mut stack = lock();
    let entry = stack.entries.pop_back();
    if entry.is_some() {
        stack.total_popped += 1;
    }
    entry
}

/// 只看不取（探针核对"最近一条会是什么"）。
pub fn peek() -> Option<UndoEntry> {
    lock().entries.back().cloned()
}

pub fn depth() -> usize {
    lock().entries.len()
}

pub fn clear() {
    let mut stack = lock();
    stack.entries.clear();
}

/// 快照。depth/last 是协议字段，其余是给人看的旁证。
pub fn state() -> UndoState {
    let stack = lock();
    let last = stack.entries.back();
    UndoState {
        depth: stack.entries.len(),
        last: last.map(|entry| entry.description.clone()),
        reversible: stack
            .entries
            .iter()
            .filter(|entry| entry.reversible())
            .count(),
        last_kind: last.map(|entry| entry.action.kind().to_string()),
        last_reversible: last.map(UndoEntry::reversible).unwrap_or(false),
    }
}

/// 累计入栈/出栈次数。自检用它证明"撤销真的消费了一步"。
pub fn counters() -> (u64, u64) {
    let stack = lock();
    (stack.total_pushed, stack.total_popped)
}

/// 状态栏/探针共用的文案：已撤销：复制 3 项。
pub fn undo_status(description: &str) -> String {
    format!("已撤销：{description}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // 这些测试共用进程级栈，不能交错 clear / push / pop。
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn copy_entry(items: usize) -> UndoEntry {
        UndoEntry::new(
            format!("复制 {items} 项"),
            UndoAction::RemoveCopies {
                items: (0..items)
                    .map(|index| UndoCopyItem {
                        path: format!("C:\\x\\{index}.txt"),
                        volume: 1,
                        file_id: index as u64 + 1,
                        created: 10,
                        changed: 11,
                        modified: 11,
                        bytes: 32,
                    })
                    .collect(),
            },
            1,
        )
    }

    #[test]
    fn stack_is_lifo_and_consumes_on_pop() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear();
        push(copy_entry(1));
        push(copy_entry(2));
        assert_eq!(depth(), 2);
        assert_eq!(peek().unwrap().description, "复制 2 项");
        assert_eq!(pop().unwrap().description, "复制 2 项");
        assert_eq!(depth(), 1);
        assert_eq!(state().last.as_deref(), Some("复制 1 项"));
        clear();
    }

    #[test]
    fn stack_drops_oldest_beyond_depth() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear();
        for index in 0..(UNDO_DEPTH + 5) {
            push(UndoEntry::new(
                format!("复制 {index}"),
                UndoAction::RemoveCopies { items: Vec::new() },
                0,
            ));
        }
        assert_eq!(depth(), UNDO_DEPTH);
        // 最旧的被挤掉了：栈底应该是第 5 条。
        let oldest = lock().entries.front().cloned().unwrap();
        assert_eq!(oldest.description, "复制 5");
        clear();
    }

    #[test]
    fn irreversible_is_marked_and_counted() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear();
        push(UndoEntry::new(
            "永久删除 2 项",
            UndoAction::Irreversible {
                reason: "永久删除".to_string(),
            },
            9,
        ));
        let state = state();
        assert_eq!(state.depth, 1);
        assert_eq!(state.reversible, 0);
        assert!(!state.last_reversible);
        assert_eq!(state.last_kind.as_deref(), Some("irreversible"));
        assert_eq!(pop().unwrap().action.item_count(), 0);
        clear();
    }

    #[test]
    fn undo_status_text() {
        assert_eq!(undo_status("复制 3 项"), "已撤销：复制 3 项");
    }
}
