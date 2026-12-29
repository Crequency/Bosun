//! IFileOperation 文件操作队列（M2b2b1）：专用 STA 线程 + 自有消息泵 + 进度水槽 + 取消。
//!
//! 为什么不用 `std::fs`：大文件复制要能**取消**、要**进度**、删除要**进回收站**、
//! 冲突要走 Explorer 的规则。`IFileOperation` 把这些都给了，代价是它只能在 STA 上创建、
//! 进度只能通过 `IFileOperationProgressSink` 回调拿到，而回调绝不能在 UI 线程上跑。
//! 所以整个操作跑在一条**专用 STA 线程**上：
//!
//! - 线程启动时 `CoInitializeEx(APARTMENTTHREADED)`，**不** `CoUninitialize`（与
//!   `context_menu` / `shell_icons` 同一条规矩：把别的 COM 组件一起收掉会更糟）。
//! - 线程空闲时自己跑消息泵（`PeekMessageW` 循环，50ms 一轮）。STA 线程在等待别的
//!   apartment 投递调用时必须泵消息；`PerformOperations` 是同步阻塞的，所以回调入口
//!   也要按"回调是否落在本线程"补泵一次（见 `ProgressSink::pump_if_owner`）。
//! - **取消没有 `IFileOperation::Abort()`**：SDK 头文件（ShObjIdl_core.h）与 windows-rs
//!   的 IFileOperation 方法表里都没有这个方法。微软文档给出的取消语义是"回调返回错误值时，
//!   本次操作与后续排队操作全部取消"（PreCopyItem 的 Return value 一节）。所以取消 =
//!   在 sink 回调里返回 `E_ABORT`：`PerformOperations` 阻塞期间 UI 线程进不来这条线程，
//!   只能置原子请求，等下一次回调落下来时把错误值交出去。
//!
//! 进度字段的两处来源（如实标注）：
//! - 条目序号/总条目/当前文件名：`Pre*Item` / `Post*Item` / `UpdateProgress` 回调；
//! - 字节：这一版 `IFileOperationProgressSink` **没有字节计数**（`PostCopyItem` 只给
//!   HRESULT），所以字节由采样线程按目标文件当前大小估算（150ms 一次）。宁可字节略滞后，
//!   也不为了字节数再实现一份复制引擎。采样候选路径见 `sample_candidates`。
//!
//! 队列语义：进程内只有一条队列，同一时刻只跑一个操作，后进排队。
//! UI 和探针共用快照。已完成操作另按窗口推送，以免两次轮询之间的结果滚出快照。

use std::collections::VecDeque;
use bosun_core::undo::UndoCopyItem;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{implement, HRESULT, PCWSTR};
use windows::Win32::Foundation::{E_ABORT, HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IOperationsProgressDialog, IOperationsProgressDialog_Impl, IShellItem,
    SHCreateItemFromParsingName, FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NO_UI,
    FOF_RENAMEONCOLLISION, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY, SPACTION,
};
use windows::Win32::UI::Shell::PropertiesSystem::{PDOPSTATUS, PDOPS_RUNNING};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

/// 队列里最多保留最近几条结果（探针 `recent` 与状态栏都只关心最近几条）。
pub const RECENT_LIMIT: usize = 50;
mod controls;
pub use controls::*;
mod conflicts;
mod safe_copy;
mod safe_copy_journal;
pub use safe_copy_journal::init as init_safe_copy_journal;
pub use safe_copy_journal::{dismiss_recovery as dismiss_safe_copy_recovery, recovery_lines as safe_copy_recovery_lines};
pub use conflicts::{Conflict, ConflictChoice, conflict, decide, toggle_all, compare_paths};
/// 字节采样的间隔。150ms 对 200MB 复制够用（约 1% 粒度），也不会把磁盘读得太忙。
const SAMPLE_INTERVAL: Duration = Duration::from_millis(150);
/// 清点目录字节时的条目预算：10 万项目的目录不该为了"总字节"卡住整个操作。
const SIZE_WALK_BUDGET: usize = 50_000;
/// 空闲时消息泵的轮转间隔。队列用 mpsc 收发，泵只在两次 recv 之间跑。
const PUMP_INTERVAL: Duration = Duration::from_millis(50);

// ---- 操作描述 ----

/// 冲突策略。命名与探针的 `collision` 字段一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Collision {
    /// 同名自动改名（`FOF_RENAMEONCOLLISION`，默认）；自动化安全，不会弹对话框。
    Rename,
    /// 覆盖同名文件（`FOF_NOCONFIRMATION` + `FOF_NO_UI`）。
    Overwrite,
    /// 交给系统对话框（**仅人工验证**；自动化会被模态框卡住，所以从不自动测）。
    Ask,
}

impl Collision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Overwrite => "overwrite",
            Self::Ask => "ask",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "rename" => Ok(Self::Rename),
            "overwrite" => Ok(Self::Overwrite),
            "ask" => Ok(Self::Ask),
            other => Err(format!("collision 必须是 rename|overwrite|ask，收到 {other}")),
        }
    }
}

/// 操作种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Copy,
    Move,
    Delete,
    Rename,
    CreateFolder,
}

impl OpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Delete => "delete",
            Self::Rename => "rename",
            Self::CreateFolder => "createFolder",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "copy" => Ok(Self::Copy),
            "move" => Ok(Self::Move),
            "delete" => Ok(Self::Delete),
            "rename" => Ok(Self::Rename),
            "createfolder" | "create_folder" => Ok(Self::CreateFolder),
            other => Err(format!(
                "action 必须是 copy|move|delete|rename|createFolder，收到 {other}"
            )),
        }
    }

    /// 状态栏/进度浮层用的中文动词。
    pub fn verb_cn(self) -> &'static str {
        match self {
            Self::Copy => "复制",
            Self::Move => "移动",
            Self::Delete => "删除",
            Self::Rename => "重命名",
            Self::CreateFolder => "新建",
        }
    }
}

/// 一次文件操作。
///
/// `items` 的语义按种类区分（与探针协议对齐）：
/// - Copy/Move/Delete：源路径列表；
/// - Rename：`items = [旧路径]`，`target = 新名字`（含路径分隔符时取最后一段）；
/// - CreateFolder：`items = [父目录]` 且 `target = 新目录名`；或 `items` 直接给完整新路径。
#[derive(Debug, Clone)]
pub struct Op {
    pub kind: OpKind,
    pub items: Vec<String>,
    pub target: Option<String>,
    pub collision: Collision,
    /// 只对 Delete 生效：true = 永久删除（不加 `FOF_ALLOWUNDO`）。
    pub permanent: bool,
}

impl Op {
    pub fn copy(items: Vec<String>, target: impl Into<String>) -> Self {
        Self {
            kind: OpKind::Copy,
            items,
            target: Some(target.into()),
            collision: Collision::Rename,
            permanent: false,
        }
    }

    pub fn move_to(items: Vec<String>, target: impl Into<String>) -> Self {
        Self {
            kind: OpKind::Move,
            items,
            target: Some(target.into()),
            collision: Collision::Rename,
            permanent: false,
        }
    }

    pub fn delete(items: Vec<String>, permanent: bool) -> Self {
        Self {
            kind: OpKind::Delete,
            items,
            target: None,
            collision: Collision::Rename,
            permanent,
        }
    }

    pub fn rename(path: impl Into<String>, new_name: impl Into<String>) -> Self {
        Self {
            kind: OpKind::Rename,
            items: vec![path.into()],
            target: Some(new_name.into()),
            collision: Collision::Rename,
            permanent: false,
        }
    }

    pub fn create_folder(parent: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            kind: OpKind::CreateFolder,
            items: vec![parent.into()],
            target: Some(name.into()),
            collision: Collision::Rename,
            permanent: false,
        }
    }

    pub fn with_collision(mut self, collision: Collision) -> Self {
        self.collision = collision;
        self
    }

    /// 入队前的基本校验：把"参数根本不成形"挡在队列之外，不要让它变成一条失败记录。
    pub fn validate(&self) -> Result<(), String> {
        if self.items.is_empty() {
            return Err(format!("{}: items 不能为空", self.kind.as_str()));
        }
        if self.items.iter().any(|item| item.trim().is_empty()) {
            return Err(format!("{}: items 里有空路径", self.kind.as_str()));
        }
        match self.kind {
            OpKind::Copy | OpKind::Move => match self.target.as_deref() {
                Some(target) if !target.trim().is_empty() => Ok(()),
                _ => Err(format!("{}: 需要 target 目录", self.kind.as_str())),
            },
            OpKind::Rename => {
                if self.items.len() != 1 {
                    return Err("rename: items 只能是 1 条".to_string());
                }
                match self.target.as_deref() {
                    Some(name) if !name.trim().is_empty() => Ok(()),
                    _ => Err("rename: 需要 target（新名字）".to_string()),
                }
            }
            OpKind::CreateFolder => {
                // 两种形态：父目录 + 名字，或 items 直接给完整新路径。
                if self.target.as_deref().map(str::trim).unwrap_or("").is_empty() {
                    let all_full = self.items.iter().all(|item| {
                        Path::new(item)
                            .parent()
                            .map(|parent| !parent.as_os_str().is_empty())
                            .unwrap_or(false)
                    });
                    if !all_full {
                        return Err(
                            "createFolder: 要么给 target 名 + 父目录，要么 items 给完整路径"
                                .to_string(),
                        );
                    }
                }
                Ok(())
            }
            OpKind::Delete => Ok(()),
        }
    }
}

/// 进度快照：`fileOpState` 的上半截，`state.ioProgress` 也是它。
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub op_id: u64,
    pub kind: String,
    pub current_name: String,
    pub current_index: u32,
    pub total_items: u32,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// 本次操作里已经失败的条目数（浮层的"错误计数"就是它）。
    pub failed: u32,
    /// queued | start | item | progress | finish
    pub phase: String,
    /// IFileOperation 已武装看门狗但尚未收到第一次 Shell 回调的毫秒数（启动后为 0）。
    pub engine_wait_ms: u64,
    /// 已武装且 60 秒内没有任何首次启动/进度信号。仅此阶段报错；已启动后的慢不是它。
    pub engine_stalled: bool,
}

/// 一条操作的最终结果。
#[derive(Debug, Clone, Default)]
pub struct OpResult {
    pub op_id: u64,
    pub kind: String,
    pub ok: bool,
    pub cancelled: bool,
    pub completed: u32,
    pub failed: u32,
    pub bytes: u64,
    pub elapsed_ms: u64,
    /// 失败项的 HRESULT（`0x800700XX` 形式）；没有失败时为 None。
    pub error: Option<String>,
    pub target: String,
    /// 主目录，保留探针原有语义。
    pub folder: String,
    /// 所有可能变化的目录，包括跨窗格移动的各个源目录。
    pub affected_folders: Arc<[String]>,
    pub items: u32,
    /// 回调里拿到的"新建出来的条目"显示名（冲突改名后的真实名字就在这儿）。
    pub created: Vec<String>,
}

/// 队列整体状态（UI 与探针共用同一份）。
#[derive(Debug, Clone, Default)]
pub struct QueueSnapshot {
    /// 已提交、还没开始的操作数。
    pub pending: usize,
    /// 正在跑的操作进度（空闲时 None）。
    pub running: Option<Progress>,
    pub done: u64,
    /// 失败与取消都记在这里（`cancelled` 单独再给一份）。
    pub failed: u64,
    pub cancelled: u64,
    /// 最近 `RECENT_LIMIT` 条结果，最旧在前。
    pub recent: Vec<OpResult>,
    /// 每次状态变化 +1：UI 轮询据此判断要不要重绘。
    pub version: u64,
    /// 本进程见过的「启动前 60 秒无信号」次数（看门狗探针）。
    pub engine_timeouts: u64,
}

impl QueueSnapshot {
    pub fn idle(&self) -> bool {
        self.running.is_none() && self.pending == 0
    }
}

// ---- 共享状态 ----

/// UI 层注册的 watch 协调钩子：file_ops 在真正开始可能删除/移动/改名的作业前，
/// 请求临时释放覆盖这些路径的目录监视句柄；lease 在作业结束（含失败/取消）后释放。
/// 没有注册时就是 no-op，file_ops 不反向依赖 UI 的 notify 实现。
pub type MutationWatchLease = Box<dyn std::any::Any + Send>;
type MutationWatchHook = dyn Fn(&[PathBuf]) -> MutationWatchLease + Send + Sync;
static MUTATION_WATCH_HOOK: Mutex<Option<(u64, Box<MutationWatchHook>)>> = Mutex::new(None);

pub fn install_mutation_watch_hook<F>(owner: u64, hook: F)
where
    F: Fn(&[PathBuf]) -> MutationWatchLease + Send + Sync + 'static,
{
    let mut slot = MUTATION_WATCH_HOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = Some((owner, Box::new(hook)));
}

/// DirectoryWatch 被 drop 时清掉自己注册的钩子；owner 不匹配（已被新窗口替换）则不动。
pub fn clear_mutation_watch_hook(owner: u64) {
    let mut slot = MUTATION_WATCH_HOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.as_ref().is_some_and(|(current, _)| *current == owner) {
        *slot = None;
    }
}

/// 只对真的会移除/改名路径的 Job 申请 hold；Copy/CreateFolder 不动源，不需要盲停监听。
fn job_mutation_paths(job: &Job) -> Vec<PathBuf> {
    match job {
        Job::Op { op, .. } if matches!(op.kind, OpKind::Delete | OpKind::Move | OpKind::Rename) => {
            op.items.iter().map(PathBuf::from).collect()
        }
        Job::BatchRename { items, .. } => items.iter().map(|item| item.path.clone()).collect(),
        _ => Vec::new(),
    }
}

fn acquire_mutation_watch(paths: &[PathBuf]) -> Option<MutationWatchLease> {
    if paths.is_empty() { return None; }
    let slot = MUTATION_WATCH_HOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let hook = &slot.as_ref()?.1;
    Some(hook(paths))
}

#[derive(Default)]
struct QueueState {
    jobs: VecDeque<Job>,
    paused: bool,
    suspended: bool,
    started: Option<Instant>,
    failed_sources: Vec<String>,
    retries: HashMap<u64, Op>,
    pending: usize,
    running: Option<Progress>,
    done: u64,
    failed: u64,
    cancelled: u64,
    recent: VecDeque<OpResult>,
    subscribers: Vec<Sender<OpResult>>,
    /// 仅 IFileOperation 的实际执行入口才武装；第一次 sink/dialog 回调算已启动。
    engine_watch: Option<EngineWatch>,
    /// 本次进程内看到的「启动前 60 秒无信号」次数（看门狗探针；不是错误重试）。
    engine_timeouts: u64,
}

/// 看门狗只负责“等不到启动信号”，不拥有线程、不自动重试、不杀 Shell。
#[derive(Clone, Copy)]
struct EngineWatch {
    op_id: u64,
    armed_at: Instant,
    started: bool,
    reported: bool,
}

/// 启动信号等待上限。只在 `Progress.engine_wait_ms` 的计算与纯逻辑测试里用。
const ENGINE_START_TIMEOUT: Duration = Duration::from_secs(60);

fn engine_watch_status(state: &mut QueueState) -> (u64, bool) {
    let Some(watch) = state.engine_watch.as_ref() else { return (0, false); };
    if watch.started { return (0, false); }
    let elapsed = watch.armed_at.elapsed();
    let stalled = elapsed >= ENGINE_START_TIMEOUT;
    let newly_reported = stalled && !watch.reported;
    if newly_reported {
        if let Some(watch) = state.engine_watch.as_mut() { watch.reported = true; }
        state.engine_timeouts += 1;
    }
    (elapsed.as_millis() as u64, stalled)
}

struct Shared {
    state: Mutex<QueueState>,
    version: AtomicU64,
    /// 取消请求计数。操作开始时 `swap(0)` 取一次；回调里 `load() > 0` 就取消。
    /// 用"计数"而不是 bool：预置取消（先请求再提交）也能确定性生效，便于自检。
    abort_requests: AtomicUsize,
    /// 取消请求发出那一刻，用户看到的"已传字节"。取消后 Shell 还会补一次 100% 回调，
    /// 拿那个数字当结果会谎报"复制完了"，所以取消类结果一律用它。
    abort_bytes_seen: AtomicU64,
    /// Shell 是否通过 IOperationsProgressDialog 报过字节数。报过就以它为准，
    /// 目标文件的"大小"只是兜底（NTFS 会预分配，文件一创建就是完整长度）。
    transfer_reported: AtomicBool,
}

impl Shared {
    fn bump(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// 操作真正开始（或准备阶段就失败）时从 pending 里摘掉。
    fn dequeue(&self) {
        {
            let mut state = self.lock();
            state.pending = state.pending.saturating_sub(1);
        }
        self.bump();
    }

    fn begin(&self, progress: Progress) {
        {
            let mut state = self.lock();
            state.started = Some(Instant::now());
            state.failed_sources.clear();
            state.running = Some(progress);
        }
        self.bump();
    }

    /// 真正要调用 IFileOperation 时才武装；准备目录、等冲突答复都不算启动。
    fn arm_engine_watch(&self, op_id: u64) {
        {
            let mut state = self.lock();
            state.engine_watch = Some(EngineWatch {
                op_id,
                armed_at: Instant::now(),
                started: false,
                reported: false,
            });
        }
        self.bump();
    }

    /// 第一个 Shell 回调到达：从“等启动”切换为“已启动的慢”，此后不再按 60 秒判死。
    fn signal_engine_started(&self, op_id: u64) {
        let changed = {
            let mut state = self.lock();
            match state.engine_watch.as_mut() {
                Some(watch) if watch.op_id == op_id && !watch.started => {
                    watch.started = true;
                    true
                }
                _ => false,
            }
        };
        if changed { self.bump(); }
    }

    /// 回调推进进度：只改名字/序号/阶段，**不动** bytes_done（字节归采样线程）。
    fn set_progress(
        &self,
        op_id: u64,
        phase: &str,
        name: &str,
        index: u32,
        total_items: u32,
        bytes_total: u64,
    ) {
        {
            let mut state = self.lock();
            let Some(running) = state.running.as_mut() else {
                return;
            };
            if running.op_id != op_id {
                return;
            }
            running.phase = phase.to_string();
            if !name.is_empty() {
                running.current_name = name.to_string();
            }
            running.current_index = index;
            running.total_items = total_items;
            running.bytes_total = bytes_total;
        }
        self.bump();
    }

    /// Shell 通过 IOperationsProgressDialog::UpdateProgress 报来的字节/条目进度。
    fn set_transfer(
        &self,
        op_id: u64,
        bytes_done: u64,
        bytes_total: u64,
        items_done: u64,
        items_total: u64,
    ) {
        {
            let mut state = self.lock();
            let Some(running) = state.running.as_mut() else {
                return;
            };
            if running.op_id != op_id {
                return;
            }
            running.bytes_done = bytes_done;
            if bytes_total > 0 {
                running.bytes_total = bytes_total;
            }
            if items_total > 0 {
                running.total_items = items_total as u32;
            }
            if items_done > 0 {
                running.current_index = items_done as u32;
            }
        }
        self.transfer_reported.store(true, Ordering::SeqCst);
        self.bump();
    }

    /// 回调报了一次条目失败：浮层的错误计数据此更新。
    fn note_failure(&self, op_id: u64) {
        {
            let mut state = self.lock();
            let Some(running) = state.running.as_mut() else {
                return;
            };
            if running.op_id != op_id {
                return;
            }
            running.failed += 1;
        }
        self.bump();
    }

    fn update_bytes(&self, op_id: u64, bytes: u64) {
        // Shell 已经给了真字节数时，采样只是噪声（目标文件被预分配成完整大小）。
        if self.transfer_reported.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut state = self.lock();
            let Some(running) = state.running.as_mut() else {
                return;
            };
            if running.op_id != op_id {
                return;
            }
            running.bytes_done = bytes;
        }
        self.bump();
    }

    fn finish(&self, mut result: OpResult) {
        {
            let mut state = self.lock();
            state.running = None;
            self.abort_requests.store(0, Ordering::SeqCst);
            state.paused = false;
            state.started = None;
            state.engine_watch = None;
            if result.cancelled {
                state.cancelled += 1;
                state.failed += 1;
            } else if result.ok {
                state.done += 1;
            } else {
                state.failed += 1;
            }
            state.subscribers.retain(|tx| tx.send(result.clone()).is_ok());
            result.created.truncate(100);
            result.created.shrink_to_fit();
            state.recent.push_back(result);
            while state.recent.len() > RECENT_LIMIT {
                if let Some(old) = state.recent.pop_front() { state.retries.remove(&old.op_id); }
            }
        }
        self.bump();
    }

    fn snapshot(&self) -> QueueSnapshot {
        let mut state = self.lock();
        let (wait_ms, stalled) = engine_watch_status(&mut state);
        let mut running = state.running.clone();
        if let Some(progress) = running.as_mut() {
            progress.engine_wait_ms = wait_ms;
            progress.engine_stalled = stalled;
        }
        QueueSnapshot {
            pending: state.pending,
            running,
            done: state.done,
            failed: state.failed,
            cancelled: state.cancelled,
            recent: state.recent.iter().cloned().collect(),
            version: self.version.load(Ordering::SeqCst),
            engine_timeouts: state.engine_timeouts,
        }
    }
}

// ---- 队列句柄 ----

/// 队列里的一件事。
///
/// Restore 为什么也走这条通道：IFileOperation 只能在 STA 上创建与使用，而这条队列已经
/// 借好了那条 STA（见模块头）。另起一条 STA 只为还原几项，会把两条 IFileOperation
/// 同时活在同一进程里，却换不来任何好处 —— 串行仍然是唯一正确的语义。
enum Job {
    BatchRename {
        op_id: u64,
        items: Vec<bosun_core::undo::BatchRenameItem>,
        record: bool,
    },
    Op {
        op_id: u64,
        op: Op,
        /// 是否记一条逆操作（撤销自己发起的逆操作时必须为 false）。
        record: bool,
        copies: Vec<UndoCopyItem>,
        recovery: Option<Vec<UndoCopyItem>>,
    },
    Restore {
        op_id: u64,
        /// (回收站条目解析名, 原始完整路径)
        items: Vec<(String, String)>,
    },
}

/// 队列句柄：进程内只有一个（`queue()`）。
struct FileOpQueue {
    tx: Sender<()>,
    shared: Arc<Shared>,
    next_id: AtomicU64,
}

impl FileOpQueue {
    fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(QueueState::default()),
            version: AtomicU64::new(0),
            abort_requests: AtomicUsize::new(0),
            abort_bytes_seen: AtomicU64::new(0),
            transfer_reported: AtomicBool::new(false),
        });
        let worker_shared = shared.clone();
        // 线程创建失败（资源耗尽等）时不能 panic：闭包被丢弃后 rx 随之断开，
        // 之后的 submit/enqueue 会收到「文件操作队列已关闭」的 Result，界面可正常提示。
        if let Err(error) = std::thread::Builder::new()
            .name("bosun-file-ops".to_string())
            .spawn(move || worker_loop(rx, worker_shared))
        {
            eprintln!("[file-ops] 无法创建文件操作工作线程，文件操作将不可用：{error}");
        }
        Self {
            tx,
            shared,
            next_id: AtomicU64::new(1),
        }
    }

    fn submit(&self, op: Op, record: bool, copies: Vec<UndoCopyItem>) -> Result<u64, String> {
        op.validate()?;
        let op_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.enqueue(Job::Op { op_id, op, record, copies, recovery: None })?;
        Ok(op_id)
    }

    fn submit_restore(&self, items: Vec<(String, String)>) -> Result<u64, String> {
        let op_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.enqueue(Job::Restore { op_id, items })?;
        Ok(op_id)
    }
}

fn queue() -> &'static FileOpQueue {
    static QUEUE: OnceLock<FileOpQueue> = OnceLock::new();
    QUEUE.get_or_init(FileOpQueue::start)
}

/// 提一个操作，返回 `opId`。队列串行执行，后进排队。
pub fn submit(op: Op) -> Result<u64, String> {
    let op_id = queue().submit(op, true, Vec::new())?;
    // 新的用户操作让历史分叉：旧 Redo 全部作废。清空放在入队成功后，
    // 验证/队列失败不误伤原来的 Redo 栈；Redo 自己走 submit_redo，不清。
    bosun_core::undo::clear_redo();
    Ok(op_id)
}

pub fn submit_batch_rename(items: Vec<bosun_core::undo::BatchRenameItem>, record: bool) -> Result<u64, String> {
    if items.is_empty() { return Err("没有可重命名的项目".into()); }
    let queue = queue();
    let op_id = queue.next_id.fetch_add(1, Ordering::SeqCst);
    queue.enqueue(Job::BatchRename { op_id, items, record })?;
    if record { bosun_core::undo::clear_redo(); }
    Ok(op_id)
}

/// Redo 路径：和普通 submit 一样记录新的 Undo 条目（这样重做后还能再 Ctrl+Z），
/// 但不发起“新操作清空 Redo”；它只是把 Redo 游标向前走一步，剩余 Redo 要保留。
pub(crate) fn submit_redo(op: Op) -> Result<u64, String> {
    queue().submit(op, true, Vec::new())
}

/// 批量重命名的 Redo 版本：记录新的 Undo，但不清空剩余 Redo。
pub(crate) fn submit_batch_rename_redo(items: Vec<bosun_core::undo::BatchRenameItem>) -> Result<u64, String> {
    if items.is_empty() { return Err("没有可重命名的项目".into()); }
    let queue = queue();
    let op_id = queue.next_id.fetch_add(1, Ordering::SeqCst);
    queue.enqueue(Job::BatchRename { op_id, items, record: true })?;
    Ok(op_id)
}

/// 提一个**不记逆操作**的操作。
///
/// 只有撤销自己会用它：撤销的逆操作如果再进栈，下一次 Ctrl+Z 就会把刚还原的东西又动一遍，
/// 栈变成绞肉机。界面（复制/移动/删除/改名/新建）一律走 submit。
pub fn submit_unrecorded(op: Op) -> Result<u64, String> {
    queue().submit(op, false, Vec::new())
}

/// 传递身份到工作线程。排队期间路径可能改变，因此不能只在按键时核验。
pub(crate) fn submit_copy_undo(items: Vec<UndoCopyItem>) -> Result<u64, String> {
    if items.is_empty() {
        return Err("没有可核验的副本".into());
    }
    let paths = items.iter().map(|item| item.path.clone()).collect();
    queue().submit(Op::delete(paths, false), false, items)
}

/// 从回收站还原（撤销"删除到回收站"的逆操作）。
///
/// items = (回收站条目解析名, 原始完整路径)。解析名来自 PostDeleteItem，这里用
/// IFileOperation::MoveItem 把条目搬回原目录。
pub fn submit_restore(items: Vec<(String, String)>) -> Result<u64, String> {
    let op_id = submit_restore_inner(items)?;
    // 回收站视图的“还原”也是新的用户操作；它没有 Undo 条目，但仍应作废旧 Redo。
    bosun_core::undo::clear_redo();
    Ok(op_id)
}

/// 撤销“删除到回收站”时的还原入口：不清 Redo（撤销自己不是新操作）。
pub(crate) fn submit_restore_undo(items: Vec<(String, String)>) -> Result<u64, String> {
    submit_restore_inner(items)
}

fn submit_restore_inner(items: Vec<(String, String)>) -> Result<u64, String> {
    if items.is_empty() {
        return Err("restore: items 不能为空".to_string());
    }
    queue().submit_restore(items)
}

/// 队列与当前操作的最新状态。
pub fn snapshot() -> QueueSnapshot {
    queue().shared.snapshot()
}

/// 每个窗口独立消费后续结果，不回放历史，也不影响探针读取快照。
pub fn subscribe_results() -> Receiver<OpResult> {
    let (tx, rx) = mpsc::channel();
    queue().shared.lock().subscribers.push(tx);
    rx
}

/// 高频轮询只复制进度，避开历史结果中可能很大的文件名列表。
pub fn progress() -> (u64, Option<Progress>) {
    let shared = &queue().shared;
    let mut state = shared.lock();
    let (wait_ms, stalled) = engine_watch_status(&mut state);
    let running = state.running.clone().map(|mut progress| {
        progress.engine_wait_ms = wait_ms;
        progress.engine_stalled = stalled;
        progress
    });
    (shared.version.load(Ordering::SeqCst), running)
}

/// 是否有操作在跑或排队（UI 轮询据此提升刷新频率）。
pub fn is_busy() -> bool {
    let state = queue().shared.lock();
    state.running.is_some() || state.pending > 0
}

/// 请求取消：正在跑的操作在下一次回调里 `Abort()`；还没开始的会在开始时立刻中止。
/// 返回"确实有东西可取消"。
pub fn request_abort() -> bool {
    let shared = &queue().shared;
    let (busy, seen) = {
        let state = shared.lock();
        (
            state.running.is_some() || state.pending > 0,
            state
                .running
                .as_ref()
                .map(|progress| progress.bytes_done)
                .unwrap_or(0),
        )
    };
    shared.abort_bytes_seen.store(seen, Ordering::SeqCst);
    shared.abort_requests.fetch_add(1, Ordering::SeqCst);
    busy
}

/// 等到队列空闲（或超时）。返回那一刻的快照，调用方用 `idle()` 判断是否等到。
pub fn wait_idle(timeout: Duration) -> QueueSnapshot {
    let started = Instant::now();
    loop {
        let snapshot = self::snapshot();
        if snapshot.idle() || started.elapsed() >= timeout {
            return snapshot;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---- 工作线程 ----

fn worker_loop(rx: Receiver<()>, shared: Arc<Shared>) {
    unsafe {
        // STA 是 IFileOperation 的硬要求；RPC_E_CHANGED_MODE 说明线程已经是别的
        // apartment（我们自己的新线程不该发生），仍继续处理。
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if !hr.is_ok() && hr != RPC_E_CHANGED_MODE {
            eprintln!(
                "[bosun] file-ops CoInitializeEx failed: 0x{:08x}",
                hr.0 as u32
            );
        }
        // 与用户正在用的程序抢 CPU 没有意义：整条队列降到 BelowNormal。
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }

    loop {
        // 空闲轮转时自己泵消息：STA 上 Shell 往这个线程投递的调用必须有人取走。
        pump_messages();
        match rx.recv_timeout(PUMP_INTERVAL) {
            Ok(()) => {
                let job = {
                    let mut state = shared.lock();
                    if state.suspended { continue; }
                    let Some(job) = state.jobs.pop_front() else { continue };
                    job
                };
                let watch_paths = job_mutation_paths(&job);
                let watch_lease = acquire_mutation_watch(&watch_paths);
                let result = match job {
                    Job::BatchRename { op_id, items, record } => run_batch_rename(&shared, op_id, items, record),
                    Job::Op { op_id, op, record, copies, recovery } => run_op(&shared, op_id, op, record, copies, recovery),
                    Job::Restore { op_id, items } => run_restore(&shared, op_id, items),
                };
                // 先释放 watch lease（要求 watcher rearm 并强制重扫），再向 UI 发布结果。
                // 返回值不参与操作结果；即使失败/取消也一定会到这里。
                drop(watch_lease);
                // 取消请求只对"当前/下一次"操作有效：操作一结束就清账，
                // 否则一次取消会把后面排队的所有操作一起打掉。
                shared.finish(result);
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn run_batch_rename(shared: &Shared, op_id: u64, items: Vec<bosun_core::undo::BatchRenameItem>, record: bool) -> OpResult {
    let started = Instant::now();
    let total = items.len() as u32;
    let paths: Vec<_> = items.iter().map(|item| crate::batch_rename::display_path(&item.path)).collect();
    let folders = parent_folders(paths.iter(), None);
    shared.begin(Progress {
        op_id, kind: "rename".into(), current_name: "批量重命名".into(), current_index: 0,
        total_items: total, bytes_done: 0, bytes_total: 0, failed: 0, phase: "start".into(),
        engine_wait_ms: 0, engine_stalled: false,
    });
    shared.dequeue();
    let batch_summary = items.iter().take(4)
        .map(|item| crate::batch_rename::display_path(&item.path))
        .collect::<Vec<_>>().join("; ");
    let shell_journal = safe_copy_journal::begin_shell(op_id, "batch-rename", &batch_summary, "", total);
    let result = crate::batch_rename::execute(&items, || shared.abort_requests.load(Ordering::SeqCst) > 0);
    let (error, created) = match result {
        Ok(reverse) => {
            let paths = reverse.iter().map(|item| crate::batch_rename::display_path(&item.path)).collect();
            if record {
                bosun_core::undo::push(bosun_core::undo::UndoEntry::new(
                    format!("批量重命名 {total} 项"),
                    bosun_core::undo::UndoAction::BatchRenameBack { items: reverse }, op_id,
                ).with_redo(bosun_core::undo::RedoAction::BatchRename { items: items.clone() }));
            }
            (None, paths)
        }
        Err(error) => (Some(error), Vec::new()),
    };
    let ok = error.is_none();
    let cancelled = error.as_deref() == Some("已取消");
    shell_journal.finish(if cancelled { "cancelled" } else if ok { "done" } else { "failed" });
    OpResult {
        op_id, kind: "rename".into(), ok, cancelled, completed: if ok { total } else { 0 },
        failed: if ok || cancelled { 0 } else { total }, elapsed_ms: started.elapsed().as_millis() as u64,
        error, folder: folders.first().cloned().unwrap_or_default(), affected_folders: folders,
        items: total, created, ..Default::default()
    }
}

/// 取走本线程消息队列里的消息。没有窗口，所以 DispatchMessage 基本是空操作，
/// 但这正是 STA 需要的"泵"：把等待中的跨 apartment 调用送进目标对象。
fn pump_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ---- 单条操作 ----

/// 准备阶段的产物：真正交给 IFileOperation 的东西。
struct Prepared {
    /// 实际存在的源（不存在的进 missing，直接记失败）。
    sources: Vec<String>,
    missing: Vec<String>,
    /// Copy/Move 的目标目录。
    dest: Option<PathBuf>,
    /// CreateFolder 的（父目录, 名字）对。
    folders: Vec<(PathBuf, String)>,
    bytes_total: u64,
    total_items: u32,
}

/// sink 的计数器放在 Arc 里：sink 本身要被搬进 COM 对象，搬完后就拿不到字段了；
/// 而 PerformOperations 返回后我们还要读这些计数来组装结果。
#[derive(Default)]
struct SinkCounters {
    completed: AtomicU32,
    failed: AtomicU32,
    /// 进度对话框最后报来的"已传输字节"，取消/超快复制时采样线程可能什么都没抓到。
    bytes: AtomicU64,
    aborted: AtomicBool,
    first_error: Mutex<Option<String>>,
    created: Mutex<Vec<String>>,
    copies: Mutex<Vec<UndoCopyItem>>,
    /// M2c：删除进回收站时，PostDeleteItem 的 psiNewlyCreated 就是回收站里的那个条目。
    /// 这里存它的**绝对解析名**（::{645FF040-...}\$RZxxxx.txt）——撤销（还原）要拿它
    /// 构造 IShellItem。事后再去回收站里按时间戳猜会认错文件，所以必须当场记下。
    recycled: Mutex<Vec<String>>,
}

pub mod recovery;

fn run_op(shared: &Arc<Shared>, op_id: u64, op: Op, record: bool, copies: Vec<UndoCopyItem>, recovery: Option<Vec<UndoCopyItem>>) -> OpResult {
    let started = Instant::now();
    let kind = op.kind.as_str().to_string();
    let target_text = op.target.clone().unwrap_or_default();
    let item_count = op.items.len() as u32;
    let folder = op_folder(&op);
    // 预置取消：先 request_abort 再 submit 时，操作一开始就知道要中止。
    let pre_abort = shared.abort_requests.swap(0, Ordering::SeqCst) > 0;

    // 先占位再摘 pending：worker 把 job 从通道取走后，pending 必须立刻让位给 running，
    // 否则 wait_idle 会在这条极短的缝里看到"既没在跑、也没排队"，误判队列空闲。
    shared.begin(Progress {
        op_id,
        kind: kind.clone(),
        current_name: String::new(),
        current_index: 0,
        total_items: item_count.max(1),
        bytes_done: 0,
        bytes_total: 0,
        failed: 0,
        phase: "start".to_string(),
        engine_wait_ms: 0,
        engine_stalled: false,
    });
    shared.dequeue();

    let prepared = match recovery::validate(&op, recovery.as_deref()).and_then(|_| prepare(&op,shared)).and_then(|prepared| {
        if !pre_abort && record { recovery::check_space(&op, &prepared)?; }
        Ok(prepared)
    }) {
        Ok(prepared) => prepared,
        Err(err) => {
            if record && recovery.is_none() && matches!(op.kind, OpKind::Move | OpKind::Copy) {
                shared.save_retry(op_id,&op,&op.items);
            }
            return OpResult {
                op_id,
                kind,
                ok: false,
                cancelled: false,
                completed: 0,
                failed: item_count.max(1),
                bytes: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                error: Some(err),
                target: target_text,
                folder: folder.clone(),
                affected_folders: Arc::default(),
                items: item_count,
                created: Vec::new(),
            };
        }
    };

    // 准备阶段清点出来的真实条目数/总字节数补进同一条进度。
    shared.set_progress(
        op_id,
        "start",
        "",
        0,
        prepared.total_items,
        prepared.bytes_total,
    );

    // 字节采样：只有真的会写数据的两类操作才开（Delete/Rename/CreateFolder 没有字节进度）。
    let sampler = if matches!(op.kind, OpKind::Copy | OpKind::Move) {
        let candidates = prepared
            .dest
            .as_deref()
            .map(|dest| {
                let names: Vec<String> = prepared
                    .sources
                    .iter()
                    .filter_map(|source| {
                        Path::new(source)
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                    })
                    .collect();
                sample_candidates(dest, &names)
            })
            .unwrap_or_default();
        Some(start_sampler(
            shared.clone(),
            op_id,
            candidates,
            prepared.bytes_total,
        ))
    } else {
        None
    };

    let _journal = if record && !pre_abort { recovery::start(&op, &prepared) } else { None };
    let mut prepared = prepared;
    let mut op = op;
    let outcome = if !pre_abort && record && op.collision == Collision::Ask
        && matches!(op.kind, OpKind::Copy | OpKind::Move) {
        conflicts::transfer(shared, op_id, &mut op, &mut prepared)
    } else {
        perform(shared, op_id, &op, &prepared, pre_abort, copies)
    };

    let sampled_bytes = match sampler {
        Some(sampler) => sampler.stop(),
        None => 0,
    };

    let elapsed_ms = started.elapsed().as_millis() as u64;
    if record && matches!(op.kind, OpKind::Move | OpKind::Copy) {
        shared.save_retry(op_id, &op, &prepared.missing);
    }
    match outcome {
        Ok(performed) => {
            let failed = performed.failed + prepared.missing.len() as u32;
            let ok = failed == 0 && !performed.aborted && performed.error.is_none();
            let recycled = performed.recycled.clone();
            let result = OpResult {
                op_id,
                kind,
                ok,
                cancelled: performed.aborted,
                completed: performed.completed,
                failed,
                bytes: if matches!(op.kind, OpKind::Copy | OpKind::Move) {
                    // 取消时不能取采样值：NTFS 预分配让那个半成品文件"看起来是满的"。
                    if performed.aborted {
                        performed.bytes
                    } else {
                        sampled_bytes.max(performed.bytes)
                    }
                } else {
                    prepared.bytes_total
                },
                elapsed_ms,
                error: performed.error.or_else(|| {
                    prepared
                        .missing
                        .first()
                        .map(|path| format!("源不存在: {path}"))
                }),
                target: target_text,
                affected_folders: affected_folders(&op, &folder),
                folder,
                items: item_count,
                created: performed.created,
            };
            // M2c：操作落地后记一条逆操作。record=false 只出现在"撤销自己"这条路径上
            // （见 submit_unrecorded），否则 Ctrl+Z 会不断往栈里塞新条目。
            if record {
                record_undo(&op, &prepared, &result, &recycled, performed.copies);
            }
            result
        }
        Err(err) => OpResult {
            op_id,
            kind,
            ok: false,
            cancelled: false,
            completed: 0,
            failed: item_count.max(1),
            bytes: 0,
            elapsed_ms,
            error: Some(err),
            target: target_text,
            affected_folders: affected_folders(&op, &folder),
            folder,
            items: item_count,
            created: Vec::new(),
        },
    }
}

/// 一步操作成功后，把它"怎么反悔"记进撤销栈（bosun_core::undo）。
///
/// 只在**真的成功**时记：失败/取消的半成品状态没有一条干净的逆操作，硬记一条会让
/// Ctrl+Z 去搬一个不存在或只搬了一半的东西。
fn record_undo(op: &Op, prepared: &Prepared, result: &OpResult, recycled: &[String], copies: Vec<UndoCopyItem>) {
    use bosun_core::undo::{RedoAction, UndoAction, UndoEntry, UndoMoveItem, UndoRestoreItem};

    if !result.ok || result.cancelled || result.completed == 0 {
        return;
    }
    let entry = match op.kind {
        OpKind::Copy => {
            let action = copy_action(op.collision, &prepared.sources, prepared.dest.as_deref(), copies);
            let entry = UndoEntry::new(format!("复制 {} 项", prepared.sources.len()), action, result.op_id);
            match prepared.dest.as_deref() {
                Some(dest) => entry.with_redo(RedoAction::Copy {
                    sources: prepared.sources.clone(),
                    dest: dest.to_string_lossy().into_owned(),
                    overwrite: op.collision == Collision::Overwrite,
                }),
                None => entry,
            }
        }
        OpKind::Move => {
            let Some(dest) = prepared.dest.as_deref() else {
                return;
            };
            let dest_text = dest.to_string_lossy().into_owned();
            let mut items = Vec::new();
            for (index, source) in prepared.sources.iter().enumerate() {
                let name = result.created.get(index).cloned().or_else(|| {
                    Path::new(source)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                });
                let (Some(name), Some(parent)) = (name, Path::new(source).parent()) else {
                    continue;
                };
                // 原名与"实际搬过去的名字"可能不同（冲突改名）：两个都要记，
                // 撤销时先把文件搬回原目录、再改回原名。
                let original_name = Path::new(source)
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| name.clone());
                items.push(UndoMoveItem {
                    now: join_path(&dest_text, &name),
                    dir: parent.to_string_lossy().into_owned(),
                    name: original_name,
                });
            }
            if items.is_empty() {
                return;
            }
            let count = items.len();
            UndoEntry::new(
                format!("移动 {count} 项"),
                UndoAction::MoveBack { items },
                result.op_id,
            )
            .with_redo(RedoAction::Move {
                sources: prepared.sources.clone(),
                dest: dest_text.clone(),
                overwrite: op.collision == Collision::Overwrite,
            })
        }
        OpKind::Rename => {
            let Some(source) = prepared.sources.first() else {
                return;
            };
            let Some(old_name) = Path::new(source)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
            else {
                return;
            };
            // RenameItem 不会因为撞名而改名（撞名直接失败），所以新路径可以直接算出来。
            let Some(parent) = Path::new(source).parent() else {
                return;
            };
            let new_name = last_component(op.target.as_deref().unwrap_or(old_name.as_str()));
            UndoEntry::new(
                format!("重命名 {old_name} → {new_name}"),
                UndoAction::RenameBack {
                    current: join_path(&parent.to_string_lossy(), &new_name),
                    name: old_name,
                },
                result.op_id,
            )
            .with_redo(RedoAction::Rename {
                path: source.clone(),
                name: new_name.to_string(),
            })
        }
        OpKind::Delete => {
            let count = prepared.sources.len().max(result.completed as usize);
            if op.permanent {
                // 永久删除不进回收站，没有任何可编程的反悔入口：进栈但标不可撤销，
                // 让 Ctrl+Z 至少能说一句"这一步撤不回来"，而不是假装没听见。
                UndoEntry::new(
                    format!("永久删除 {count} 项"),
                    UndoAction::Irreversible {
                        reason: "未进入回收站".to_string(),
                    },
                    result.op_id,
                )
            } else {
                let mut items = Vec::new();
                for (index, source) in prepared.sources.iter().enumerate() {
                    if let Some(recycled_name) = recycled.get(index) {
                        items.push(UndoRestoreItem {
                            original: source.clone(),
                            recycled: recycled_name.clone(),
                        });
                    }
                }
                if items.is_empty() {
                    UndoEntry::new(
                        format!("删除 {count} 项到回收站"),
                        UndoAction::Irreversible {
                            reason: "回收站条目未定位".to_string(),
                        },
                        result.op_id,
                    )
                } else {
                    let count = items.len();
                    let redo_paths = items.iter().map(|item| item.original.clone()).collect();
                    UndoEntry::new(
                        format!("删除 {count} 项到回收站"),
                        UndoAction::RestoreRecycled { items },
                        result.op_id,
                    )
                    .with_redo(RedoAction::Delete { paths: redo_paths })
                }
            }
        }
        OpKind::CreateFolder => {
            let paths: Vec<String> = prepared
                .folders
                .iter()
                .map(|(parent, name)| join_path(&parent.to_string_lossy(), name))
                .collect();
            if paths.is_empty() {
                return;
            }
            let description = if paths.len() == 1 {
                format!("新建 {}", last_component(&paths[0]))
            } else {
                format!("新建 {} 个文件夹", paths.len())
            };
            UndoEntry::new(
                description,
                UndoAction::RemoveFolder { paths: paths.clone() },
                result.op_id,
            )
            .with_redo(RedoAction::CreateFolder { paths })
        }
    };
    bosun_core::undo::push(entry);
}

fn join_path(dir: &str, name: &str) -> String {
    Path::new(dir).join(name).to_string_lossy().into_owned()
}

/// "从回收站还原"这一条操作（撤销栈的执行侧，见 bosun_core::undo）。
///
/// 成败判据不看 HRESULT 而是**看文件是否真的回到了原路径** —— 还原走的是 Shell 的
/// 回收站命名空间，中途可能出现"MoveItem 成功、文件却没回来"的怪状态，用结果说话
/// 才不会谎报"已撤销"。
fn run_restore(shared: &Arc<Shared>, op_id: u64, items: Vec<(String, String)>) -> OpResult {
    let started = Instant::now();
    let total = items.len().max(1) as u32;
    let folder = items
        .first()
        .and_then(|(_, original)| Path::new(original).parent())
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default();

    shared.begin(Progress {
        op_id,
        kind: "restore".to_string(),
        current_name: String::new(),
        current_index: 0,
        total_items: total,
        bytes_done: 0,
        bytes_total: 0,
        failed: 0,
        phase: "start".to_string(),
        engine_wait_ms: 0,
        engine_stalled: false,
    });
    shared.dequeue();

    let error = restore_from_recycle(shared, op_id, &items);
    let completed = items
        .iter()
        .filter(|(_, original)| Path::new(original).exists())
        .count() as u32;
    let failed = total.saturating_sub(completed);
    shared.set_progress(op_id, "finish", "", completed, total, 0);

    OpResult {
        op_id,
        kind: "restore".to_string(),
        ok: error.is_none() && failed == 0,
        cancelled: false,
        completed,
        failed,
        bytes: 0,
        elapsed_ms: started.elapsed().as_millis() as u64,
        error,
        target: folder.clone(),
        affected_folders: parent_folders(items.iter().map(|(_, original)| original), None),
        folder,
        items: total,
        created: Vec::new(),
    }
}

/// 把回收站条目还原到原路径。返回第一条错误（None = Shell 接受并执行了还原）。
///
/// 为什么不用 IFileOperation::MoveItem 直接搬：实测搬到的是 $R 隐藏文件，PerformOperations
/// 报 S_OK 而原文件不回原位（详见 crate::recycle 的模块头与 notes §17）。还原语义只有
/// Shell 回收站命名空间里的"还原"动词有，所以这里走菜单这条路。
fn restore_from_recycle(
    shared: &Arc<Shared>,
    op_id: u64,
    items: &[(String, String)],
) -> Option<String> {
    let total = items.len() as u32;
    // 还原是一次菜单调用完成的，进度只能按"正在处理第几条"更新。
    for (index, (recycled, _)) in items.iter().enumerate() {
        shared.set_progress(op_id, "item", recycled, index as u32, total, 0);
    }
    crate::recycle::restore(items).err()
}

fn prepare(op: &Op, shared:&Shared) -> Result<Prepared, String> {
    let mut budget=SIZE_WALK_BUDGET;
    let mut sources = Vec::new();
    let mut missing = Vec::new();
    let mut bytes_total = 0u64;
    let mut dest = None;
    let mut folders = Vec::new();

    match op.kind {
        OpKind::Copy | OpKind::Move => {
            let target = op
                .target
                .as_deref()
                .ok_or_else(|| format!("{}: 缺少目标目录", op.kind.as_str()))?;
            std::fs::create_dir_all(target)
                .map_err(|err| format!("无法创建目标目录 {target}: {err}"))?;
            for item in &op.items {
                if Path::new(item).exists() {
                    bytes_total = bytes_total.saturating_add(path_size(Path::new(item),&mut budget,shared));
                    sources.push(item.clone());
                } else {
                    missing.push(item.clone());
                }
            }
            dest = Some(PathBuf::from(target));
        }
        OpKind::Delete => {
            for item in &op.items {
                if Path::new(item).exists() {
                    bytes_total = bytes_total.saturating_add(path_size(Path::new(item),&mut budget,shared));
                    sources.push(item.clone());
                } else {
                    missing.push(item.clone());
                }
            }
        }
        OpKind::Rename => {
            let path = op.items[0].clone();
            if !Path::new(&path).exists() {
                missing.push(path);
            } else {
                sources.push(path);
            }
        }
        OpKind::CreateFolder => {
            let name = op.target.clone().unwrap_or_default();
            if name.trim().is_empty() {
                // items 直接给完整新路径
                for item in &op.items {
                    let path = PathBuf::from(item);
                    let parent = path
                        .parent()
                        .map(Path::to_path_buf)
                        .ok_or_else(|| format!("createFolder: {item} 没有父目录"))?;
                    let leaf = path
                        .file_name()
                        .map(|leaf| leaf.to_string_lossy().into_owned())
                        .ok_or_else(|| format!("createFolder: {item} 没有名字"))?;
                    folders.push((parent, leaf));
                }
            } else {
                let leaf = last_component(&name);
                for item in &op.items {
                    let parent = PathBuf::from(item);
                    if !parent.is_dir() {
                        missing.push(item.clone());
                        continue;
                    }
                    folders.push((parent, leaf.clone()));
                }
            }
            if folders.is_empty() && !missing.is_empty() {
                return Err("createFolder: 父目录不存在".to_string());
            }
        }
    }

    let total_items = match op.kind {
        OpKind::CreateFolder => folders.len().max(1) as u32,
        OpKind::Rename => 1,
        _ => sources.len().max(1) as u32,
    };

    Ok(Prepared {
        sources,
        missing,
        dest,
        folders,
        bytes_total,
        total_items,
    })
}

// 带 FILE_FLAG_OPEN_REPARSE_POINT 打开末端对象，防止链接指向另一个文件。
// 文件 ID、卷、时间和大小必须从同一个句柄读，不能分别按路径查询。
fn copy_stamp(path: &str) -> Option<UndoCopyItem> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };

    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .ok()?;
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    unsafe {
        GetFileInformationByHandle(handle, &mut info).ok()?;
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        ).ok()?;
    }
    let file_id = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    if file_id == 0 || info.dwVolumeSerialNumber == 0 || basic.ChangeTime == 0
        || info.nNumberOfLinks != 1
        || basic.FileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DIRECTORY.0) != 0
    {
        return None;
    }
    Some(UndoCopyItem {
        path: path.to_owned(),
        volume: info.dwVolumeSerialNumber,
        file_id,
        created: basic.CreationTime,
        changed: basic.ChangeTime,
        modified: basic.LastWriteTime,
        bytes: ((info.nFileSizeHigh as u64) << 32) | info.nFileSizeLow as u64,
    })
}

/// 比较两个目录是否同一处。Shell 给的解析名可能是长路径，而进程的 TEMP 可能是 8.3 短路径
/// （本机 `TEMP=C:\Users\DYNESS~1\...`）——逐字符比较会把刚成功的复制判成"无法确认"。
/// 直接相等走快路径，否则交给 canonicalize 归一化（仅失败分支有开销）。
fn same_directory(a: Option<&Path>, b: Option<&Path>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            if a == b {
                return true;
            }
            match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
                (Ok(x), Ok(y)) => x == y,
                _ => false,
            }
        }
        _ => false,
    }
}

fn copy_action(
    collision: Collision,
    sources: &[String],
    dest: Option<&Path>,
    copies: Vec<UndoCopyItem>,
) -> bosun_core::undo::UndoAction {
    use bosun_core::undo::UndoAction;
    let mut seen = std::collections::HashSet::new();
    let complete = !copies.is_empty() && copies.len() == sources.len()
        && copies.iter().all(|item| {
            let path = Path::new(&item.path);
            path.is_absolute()
                && same_directory(path.parent(), dest)
                && seen.insert((item.volume, item.file_id))
        });
    // 覆盖和手动冲突决策无法证明目标之前不存在。目录也可能新增内容。
    if collision != Collision::Rename || !complete {
        return UndoAction::Irreversible {
            reason: "涉及覆盖、目录或无法确认新副本身份，已保留全部文件".into(),
        };
    }
    UndoAction::RemoveCopies { items: copies }
}

#[derive(Default)]
struct Performed {
    copies: Vec<UndoCopyItem>,
    completed: u32,
    failed: u32,
    aborted: bool,
    error: Option<String>,
    created: Vec<String>,
    /// 仅 Delete（非永久）有：回收站条目的绝对解析名，顺序与 sources 一一对应。
    recycled: Vec<String>,
    bytes: u64,
}

/// 实际执行；`Err` 只用于"根本没能发起操作"。
fn perform(
    shared: &Arc<Shared>,
    op_id: u64,
    op: &Op,
    prepared: &Prepared,
    pre_abort: bool,
    copies: Vec<UndoCopyItem>,
) -> Result<Performed, String> {
    if copies.iter().any(|saved| copy_stamp(&saved.path).as_ref() != Some(saved)) {
        return Err("副本已修改、替换或不可访问，已保留全部文件".into());
    }
    if prepared.sources.is_empty() && prepared.folders.is_empty() {
        return Err("没有可执行的条目（源都不存在）".to_string());
    }

    // W4 5.3.1：只接管"一个普通文件覆盖另一个普通文件"的 Copy，先写同目录临时文件，
    // 校验大小/身份/目标未变后 rename 原子换入。其余（多文件、Rename、目录、链接、
    // 只读目标、源/目的同一文件）一律不满足资格，继续走原 IFileOperation。
    if !pre_abort
        && op.kind == OpKind::Copy
        && op.collision == Collision::Overwrite
        && copies.is_empty()
        && prepared.missing.is_empty()
        && prepared.sources.len() == 1
        && prepared.total_items == 1
    {
        if let (Some(dest_dir), Some(source_name)) = (
            prepared.dest.as_deref(),
            Path::new(&prepared.sources[0]).file_name(),
        ) {
            let source = Path::new(&prepared.sources[0]);
            let dest = dest_dir.join(source_name);
            if let Some(plan) = safe_copy::plan_overwrite(source, &dest) {
                let source_stamp = copy_stamp(&source.to_string_lossy());
                let dest_stamp = copy_stamp(&dest.to_string_lossy());
                safe_copy_journal::record_begin(op_id, "copy-overwrite", source, &dest,
                    source_stamp.as_ref(), dest_stamp.as_ref());
                let mut progress = |done| shared.update_bytes(op_id, done);
                let cancelled = || shared.abort_requests.load(Ordering::SeqCst) > 0;
                return match safe_copy::overwrite_file(&plan, cancelled, &mut progress) {
                    Ok(bytes) => {
                        safe_copy_journal::record_installed(op_id, &dest, bytes);
                        safe_copy_journal::record_done(op_id, "copy-overwrite");
                        Ok(Performed {
                        completed: 1,
                        bytes,
                        created: vec![source_name.to_string_lossy().into_owned()],
                        ..Performed::default()
                    })
                    }
                    Err(safe_copy::AtomicCopyFailure::Cancelled { bytes }) => {
                        safe_copy_journal::record_abort(op_id, "cancelled");
                        Ok(Performed {
                        aborted: true,
                        bytes,
                        ..Performed::default()
                    })
                    }
                    Err(safe_copy::AtomicCopyFailure::Failed(error)) => {
                        safe_copy_journal::record_abort(op_id, "failed");
                        Err(error)
                    }
                };
            }
        }
    }

    // W4 5.3.2：跨卷 Move 的单普通文件小路径。先经同一套临时文件+结构校验+原子换入，
    // 换入成功后才删源；若删源失败，明确返回“已复制但源仍在”的部分完成态（ok=false），
    // 不自动重试删除，也不记录可撤销条目。同卷 Move 不接管，让 Shell 直接 rename。
    if !pre_abort
        && op.kind == OpKind::Move
        && op.collision != Collision::Ask
        && copies.is_empty()
        && prepared.missing.is_empty()
        && prepared.sources.len() == 1
        && prepared.total_items == 1
    {
        if let (Some(dest_dir), Some(source_name)) = (
            prepared.dest.as_deref(),
            Path::new(&prepared.sources[0]).file_name(),
        ) {
            let source = Path::new(&prepared.sources[0]);
            let dest = dest_dir.join(source_name);
            let allow_overwrite = op.collision == Collision::Overwrite;
            if let Some(plan) = safe_copy::plan_move(source, &dest, allow_overwrite) {
                let source_stamp = copy_stamp(&source.to_string_lossy());
                let dest_stamp = copy_stamp(&dest.to_string_lossy());
                safe_copy_journal::record_begin(op_id, "move-cross-volume", source, &dest,
                    source_stamp.as_ref(), dest_stamp.as_ref());
                let mut progress = |done| shared.update_bytes(op_id, done);
                let cancelled = || shared.abort_requests.load(Ordering::SeqCst) > 0;
                return match safe_copy::overwrite_file(&plan, cancelled, &mut progress) {
                    Ok(bytes) => {
                        safe_copy_journal::record_installed(op_id, &dest, bytes);
                        match std::fs::remove_file(source) {
                        Ok(()) => {
                            safe_copy_journal::record_done(op_id, "move-cross-volume");
                            Ok(Performed {
                            completed: 1,
                            bytes,
                            created: vec![source_name.to_string_lossy().into_owned()],
                            ..Performed::default()
                        })
                        }
                        Err(error) => {
                            let message = format!(
                                "已复制并验证到 {}，但删除源失败（{error}）。源仍保留：{}；未回滚目的，不会自动重试。",
                                dest.display(), source.display()
                            );
                            safe_copy_journal::record_partial(op_id, &message);
                            Ok(Performed {
                            completed: 0,
                            failed: 1,
                            bytes,
                            created: vec![source_name.to_string_lossy().into_owned()],
                            error: Some(message),
                            ..Performed::default()
                        })
                        }
                        }
                    }
                    Err(safe_copy::AtomicCopyFailure::Cancelled { bytes }) => {
                        safe_copy_journal::record_abort(op_id, "cancelled");
                        Ok(Performed {
                        aborted: true,
                        bytes,
                        ..Performed::default()
                    })
                    }
                    Err(safe_copy::AtomicCopyFailure::Failed(error)) => {
                        safe_copy_journal::record_abort(op_id, "failed");
                        Err(error)
                    }
                };
            }
        }
    }

    // 非 fast-path 的 Shell 操作也写同一 CRC 日志，但只记作业级开始/结束（不写 installed，不声称已校验）。
    let mut shell_source = prepared.sources.iter().take(4).cloned().collect::<Vec<_>>().join("; ");
    if prepared.sources.is_empty() {
        shell_source = prepared.folders.iter().take(4)
            .map(|(parent, name)| parent.join(name).to_string_lossy().into_owned())
            .collect::<Vec<_>>().join("; ");
    }
    if prepared.sources.len() > 4 { shell_source.push_str(&format!(" …(+{} 项)", prepared.sources.len() - 4)); }
    let shell_dest = prepared.dest.as_deref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
    let shell_journal = safe_copy_journal::begin_shell(op_id, op.kind.as_str(), &shell_source, &shell_dest, prepared.total_items);

    // 到这里才进入真实 IFileOperation；先等信号。首个 sink/IOperationsProgressDialog
    // 回调之前 60 秒没有动静才算主引擎卡住，已经响应后的慢不算。
    shared.arm_engine_watch(op_id);

    unsafe {
        let file_op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|err| format!("CoCreateInstance(FileOperation) 失败: {err}"))?;
        file_op
            .SetOperationFlags(operation_flags(op))
            .map_err(|err| format!("SetOperationFlags 失败: {err}"))?;
        // 不给 owner 窗口：自动化里没有（也不该抢）前台窗口；FOF_NO_UI 下不弹任何 UI。
        let _ = file_op.SetOwnerWindow(HWND::default());

        let counters = Arc::new(SinkCounters::default());
        let sink = ProgressSink {
            guarded: copies.into_iter().map(|item| (item.path.clone(), item)).collect(),
            shared: shared.clone(),
            op_id,
            kind: op.kind,
            bytes_total: prepared.bytes_total,
            total_items: prepared.total_items,
            pre_abort,
            owner_thread: GetCurrentThreadId(),
            counters: counters.clone(),
        };
        let callback: IFileOperationProgressSink = sink.into();
        let cookie = file_op
            .Advise(&callback)
            .map_err(|err| format!("IFileOperation::Advise 失败: {err}"))?;

        // 字节进度只能从这里来：IFileOperationProgressSink 这一版没有字节计数，
        // 而 IOperationsProgressDialog::UpdateProgress 有 (sizeNow, sizeTotal)。
        // 我们只记账、不显示 UI（FOF_NO_UI 已经把系统进度条关掉）。
        // 变量必须活到 PerformOperations 之后，否则 Shell 拿到的是悬空接口。
        let dialog: IOperationsProgressDialog = ProgressDialog {
            shared: shared.clone(),
            op_id,
            counters: counters.clone(),
        }
        .into();
        let _ = file_op.SetProgressDialog(&dialog);

        if let Err(err) = add_items(&file_op, op, prepared) {
            let _ = file_op.Unadvise(cookie);
            return Err(err);
        }

        let perform_hr = file_op.PerformOperations();
        let aborted = file_op
            .GetAnyOperationsAborted()
            .map(|flag| flag.as_bool())
            .unwrap_or(false);
        let _ = file_op.Unadvise(cookie);

        let completed = counters.completed.load(Ordering::SeqCst);
        let failed = counters.failed.load(Ordering::SeqCst);
        // GetAnyOperationsAborted also covers failed transfers such as a
        // sharing violation. Preserve their HRESULT for the retry UI.
        let aborted = (aborted && failed==0) || counters.aborted.load(Ordering::SeqCst);
        let created = counters
            .created
            .lock()
            .map(|names| names.clone())
            .unwrap_or_default();
        let recycled = counters
            .recycled
            .lock()
            .map(|names| names.clone())
            .unwrap_or_default();
        // 取消时 PerformOperations 返回的就是 E_ABORT：那不是"错误"，别再报一遍。
        let error = if aborted {
            None
        } else {
            counters
                .first_error
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
                .or_else(|| {
                    perform_hr
                        .err()
                        .map(|err| format!("PerformOperations: 0x{:08X}", err.code().0 as u32))
                })
        };

        let bytes = if aborted {
            // 取消：报"用户按下取消那一刻看到的字节数"，不报 Shell 补发的 100%。
            shared.abort_bytes_seen.load(Ordering::SeqCst)
        } else {
            counters.bytes.load(Ordering::SeqCst)
        };
        let copies = counters.copies.lock().map(|mut items| std::mem::take(&mut *items)).unwrap_or_default();
        let journal_outcome = if aborted { "cancelled" } else if error.is_some() || failed > 0 { "failed" } else { "done" };
        shell_journal.finish(journal_outcome);
        Ok(Performed {
            copies,
            completed,
            failed,
            aborted,
            error,
            created,
            recycled,
            bytes,
        })
    }
}

/// 把条目加进 IFileOperation。每一项单独 `CopyItem/MoveItem/...`，最后一次
/// `PerformOperations` 统一执行 —— 这样 sink 能拿到"总共几项"，也便于逐项跳过坏源。
fn add_items(file_op: &IFileOperation, op: &Op, prepared: &Prepared) -> Result<(), String> {
    let no_sink: Option<&IFileOperationProgressSink> = None;
    unsafe {
        match op.kind {
            OpKind::Copy | OpKind::Move => {
                let dest_text = prepared
                    .dest
                    .as_ref()
                    .ok_or_else(|| "缺少目标目录".to_string())?
                    .to_string_lossy()
                    .into_owned();
                let dest = shell_item(&dest_text)?;
                for source in &prepared.sources {
                    let item = shell_item(source)?;
                    if op.kind == OpKind::Copy {
                        file_op
                            .CopyItem(&item, &dest, PCWSTR::null(), no_sink)
                            .map_err(|err| format!("CopyItem({source}) 失败: {err}"))?;
                    } else {
                        file_op
                            .MoveItem(&item, &dest, PCWSTR::null(), no_sink)
                            .map_err(|err| format!("MoveItem({source}) 失败: {err}"))?;
                    }
                }
            }
            OpKind::Delete => {
                for source in &prepared.sources {
                    let item = shell_item(source)?;
                    file_op
                        .DeleteItem(&item, no_sink)
                        .map_err(|err| format!("DeleteItem({source}) 失败: {err}"))?;
                }
            }
            OpKind::Rename => {
                let source = prepared
                    .sources
                    .first()
                    .ok_or_else(|| "rename: 源不存在".to_string())?;
                let item = shell_item(source)?;
                let new_name = last_component(
                    op.target
                        .as_deref()
                        .ok_or_else(|| "rename: 缺少新名字".to_string())?,
                );
                let wide = wide(&new_name);
                file_op
                    .RenameItem(&item, PCWSTR(wide.as_ptr()), no_sink)
                    .map_err(|err| format!("RenameItem({source}) 失败: {err}"))?;
            }
            OpKind::CreateFolder => {
                for (parent, name) in &prepared.folders {
                    let parent_text = parent.to_string_lossy().into_owned();
                    let folder = shell_item(&parent_text)?;
                    let wide = wide(name);
                    file_op
                        .NewItem(
                            &folder,
                            FILE_ATTRIBUTE_DIRECTORY.0,
                            PCWSTR(wide.as_ptr()),
                            PCWSTR::null(),
                            no_sink,
                        )
                        .map_err(|err| format!("NewItem({parent_text}\\{name}) 失败: {err}"))?;
                }
            }
        }
    }
    Ok(())
}

/// 操作标志。顺序与"为什么"：
/// - 删除默认 `FOF_ALLOWUNDO`（进回收站，可撤销）；`permanent` 才不回退。
/// - 冲突 `rename` 用 `FOF_RENAMEONCOLLISION`；`overwrite` 用 `FOF_NOCONFIRMATION` 让
///   "是否替换"自动答是。
/// - 交互复制和移动在提交 Shell 前已拆分；其他 Ask 操作仍交给系统询问。
fn operation_flags(op: &Op) -> FILEOPERATION_FLAGS {
    let mut flags = 0u32;
    match op.kind {
        OpKind::Copy | OpKind::Move => {
            if op.collision == Collision::Rename {
                flags |= FOF_RENAMEONCOLLISION.0;
            }
            if op.collision != Collision::Ask {
                flags |= FOF_NO_UI.0;
            }
            if op.collision == Collision::Overwrite {
                flags |= FOF_NOCONFIRMATION.0;
            }
        }
        OpKind::Delete => {
            if op.permanent {
                // 永久删除：不回收站、不提问、不出错误框。
                flags |= FOF_NOCONFIRMATION.0 | FOF_NO_UI.0;
            } else {
                flags |= FOF_ALLOWUNDO.0 | windows::Win32::UI::Shell::FOFX_RECYCLEONDELETE.0;
                // 回收站删除也要能自动化：确认框会卡住管道。
                flags |= FOF_NO_UI.0;
            }
        }
        OpKind::Rename | OpKind::CreateFolder => {
            if op.collision != Collision::Ask {
                flags |= FOF_NO_UI.0;
            }
            if op.collision == Collision::Overwrite {
                flags |= FOF_NOCONFIRMATION.0;
            }
        }
    }
    FILEOPERATION_FLAGS(flags)
}

fn shell_item(path: &str) -> Result<IShellItem, String> {
    // SHCreateItemFromParsingName 只认反斜杠：探针允许写 "D:/Temp/x"，这里统一一下，
    // 否则 Shell 直接回 0x80070057（参数错误）。
    let normalized = path.replace('/', "\\");
    let wide_path = wide(&normalized);
    unsafe {
        // 走 Shell 命名空间解析（与右键菜单同一条路径），长路径/UNC 都认。
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide_path.as_ptr()), None)
            .map_err(|err| format!("SHCreateItemFromParsingName({path}) 失败: {err}"))?;
        Ok(item)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 目录去重在工作线程做，大批量移动只需要刷新每个目录一次。
fn parent_folders<'a>(
    paths: impl Iterator<Item = &'a String>,
    target: Option<&'a str>,
) -> Arc<[String]> {
    let mut folders = std::collections::BTreeSet::new();
    if let Some(target) = target {
        folders.insert(Path::new(target));
    }
    folders.extend(paths.filter_map(|path| Path::new(path).parent()));
    folders
        .into_iter()
        .map(|folder| folder.to_string_lossy().into_owned())
        .collect()
}

fn affected_folders(op: &Op, folder: &str) -> Arc<[String]> {
    match op.kind {
        OpKind::Move => parent_folders(op.items.iter(), Some(folder)),
        OpKind::Delete | OpKind::Rename => parent_folders(op.items.iter(), None),
        OpKind::Copy | OpKind::CreateFolder => Arc::from([folder.to_owned()]),
    }
}

fn op_folder(op: &Op) -> String {
    match op.kind {
        OpKind::Copy | OpKind::Move => op.target.clone().unwrap_or_default(),
        OpKind::Delete | OpKind::Rename => op
            .items
            .first()
            .and_then(|item| Path::new(item).parent())
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default(),
        OpKind::CreateFolder => {
            let named = op
                .target
                .as_deref()
                .map(|target| !target.trim().is_empty())
                .unwrap_or(false);
            if named {
                op.items.first().cloned().unwrap_or_default()
            } else {
                op.items
                    .first()
                    .and_then(|item| Path::new(item).parent())
                    .map(|parent| parent.to_string_lossy().into_owned())
                    .unwrap_or_default()
            }
        }
    }
}

/// 名字的最后一段（探针允许 `rename` 的 target 直接给完整新路径）。
fn last_component(text: &str) -> String {
    Path::new(text)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| text.to_string())
}

// ---- 进度水槽 ----

// 注意：IFileOperation 没有 Abort() 方法（SDK 头文件与 windows-rs 的方法表都没有），
// 取消的唯一可编程入口就是"回调返回错误值"，所以 sink 里没有任何 COM 反向调用。

#[implement(IFileOperationProgressSink)]
struct ProgressSink {
    guarded: HashMap<String, UndoCopyItem>,
    shared: Arc<Shared>,
    op_id: u64,
    /// 只有 Delete 需要区分（回收站条目要单独记）；其余种类不看它。
    kind: OpKind,
    bytes_total: u64,
    total_items: u32,
    pre_abort: bool,
    owner_thread: u32,
    counters: Arc<SinkCounters>,
}

impl ProgressSink {
    /// 回调可能落在 Shell 的复制引擎线程上（同进程直接调用，不走封送）。只有落在
    /// 我们自己的 STA 线程时才该泵消息；在别人的线程上泵只会取走别人的消息。
    fn pump_if_owner(&self) {
        if unsafe { GetCurrentThreadId() } == self.owner_thread {
            pump_messages();
        }
    }

    fn publish(&self, phase: &str, name: &str, index: u32) {
        self.shared.signal_engine_started(self.op_id);
        self.shared.set_progress(
            self.op_id,
            phase,
            name,
            index,
            self.total_items,
            self.bytes_total,
        );
    }

    /// 该不该中止了。第一次命中就记下来，之后每个回调都继续交错误值 ——
    /// 只要有一个回调放行，Shell 就会继续往下做。
    fn abort_now(&self) -> bool {
        while !self.pre_abort && self.shared.abort_requests.load(Ordering::SeqCst) == 0
            && self.shared.lock().paused
        {
            self.pump_if_owner();
            std::thread::sleep(Duration::from_millis(40));
        }
        if self.counters.aborted.load(Ordering::SeqCst) {
            return true;
        }
        let requested = self.pre_abort || self.shared.abort_requests.load(Ordering::SeqCst) > 0;
        if requested {
            self.counters.aborted.store(true, Ordering::SeqCst);
        }
        requested
    }

    fn note_failure(&self, hr: HRESULT) {
        self.counters.failed.fetch_add(1, Ordering::SeqCst);
        self.shared.note_failure(self.op_id);
        if hr.is_err() {
            if let Ok(mut slot) = self.counters.first_error.lock() {
                if slot.is_none() {
                    *slot = Some(format!("0x{:08X}", hr.0 as u32));
                }
            }
        }
    }

    fn note_created(&self, item: &IShellItem) {
        // SIGDN_NORMALDISPLAY 跟随资源管理器的“隐藏已知扩展名”：CI 默认隐藏时，
        // move.txt 的显示名只有 move，撤销 Move 再拼 dest\move 就找不到文件。
        // 撤销要构造真实路径，必须用绝对解析名取 basename。
        let name = item_parsing_name(item)
            .and_then(|path| Path::new(&path).file_name().map(|name| name.to_string_lossy().into_owned()))
            .or_else(|| item_display_name(item));
        if let Some(name) = name {
            if let Ok(mut created) = self.counters.created.lock() {
                created.push(name);
            }
        }
        // Delete 的 psiNewlyCreated 是回收站条目：记它的解析名，撤销（还原）时要用。
        // 解析名拿不到时留空 —— record_undo 会把这一步标成不可撤销，而不是编一个假路径。
        if self.kind == OpKind::Delete {
            if let Some(parsing) = item_parsing_name(item) {
                if let Ok(mut recycled) = self.counters.recycled.lock() {
                    recycled.push(parsing);
                }
            }
        }
    }

    /// 单条 Pre 回调共用：泵一次、推进"当前项"，返回"要不要中止"。
    fn pre_item(&self, item: &IShellItem) -> bool {
        self.pump_if_owner();
        let name = item_display_name(item).unwrap_or_default();
        self.publish("item", &name, self.counters.completed.load(Ordering::SeqCst));
        self.abort_now()
    }

    /// 单条 Post 回调共用：记成功/失败、推进已处理计数，返回"要不要中止"。
    fn post_item(&self, hr: HRESULT, created: Option<&IShellItem>) -> bool {
        self.pump_if_owner();
        // 已经取消：这一条是半成品（Shell 给的 HRESULT 是"用户取消"），
        // 记成功会谎报"完成 1 项"，记失败又会在状态栏写"1 项失败"，两头都不对。
        if self.counters.aborted.load(Ordering::SeqCst) {
            self.publish("progress", "", self.counters.completed.load(Ordering::SeqCst));
            return true;
        }
        if hr.is_ok() {
            if let Some(item) = created {
                self.note_created(item);
            }
        } else {
            self.note_failure(hr);
        }
        let done = self.counters.completed.fetch_add(1, Ordering::SeqCst) + 1;
        self.publish("progress", "", done);
        self.abort_now()
    }
}

impl IFileOperationProgressSink_Impl for ProgressSink_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        self.pump_if_owner();
        self.publish("start", "", 0);
        // 起点就取消：这里返回错误值，Shell 一个条目都不会动。
        if self.abort_now() {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn FinishOperations(&self, _hrresult: HRESULT) -> windows::core::Result<()> {
        self.pump_if_owner();
        self.publish("finish", "", self.counters.completed.load(Ordering::SeqCst));
        Ok(())
    }

    fn PreRenameItem(
        &self,
        _dwflags: u32,
        psiitem: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        if let Some(item) = psiitem.as_ref() {
            if self.pre_item(item) {
                return Err(E_ABORT.into());
            }
        }
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        hrrename: HRESULT,
        psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if self.post_item(hrrename, psinewlycreated.as_ref()) {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _dwflags: u32,
        psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        if let Some(item) = psiitem.as_ref() {
            if self.pre_item(item) {
                return Err(E_ABORT.into());
            }
        }
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        hrmove: HRESULT,
        psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        self.shared.track_error(hrmove, _psiitem.as_ref());
        if self.post_item(hrmove, psinewlycreated.as_ref()) {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _dwflags: u32,
        psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        if let Some(item) = psiitem.as_ref() {
            if self.pre_item(item) {
                return Err(E_ABORT.into());
            }
        }
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        hrcopy: HRESULT,
        psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        self.shared.track_error(hrcopy, _psiitem.as_ref());
        // 只接受实际创建项的绝对解析名。显示名可能隐藏扩展名，源名也可能因冲突被改写。
        if hrcopy.0 == 0 {
            if let Some(stamp) = psinewlycreated.as_ref()
                .and_then(item_parsing_name)
                .and_then(|path| copy_stamp(&path))
            {
                if let Ok(mut copies) = self.counters.copies.lock() {
                    copies.push(stamp);
                }
            }
        }
        if self.post_item(hrcopy, psinewlycreated.as_ref()) {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PreDeleteItem(
        &self,
        dwflags: u32,
        psiitem: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        // Shell 可能因回收站不可用再次请求永久删除。副本撤销必须拒绝这类回退，
        // 并在每项实际处理前复核，覆盖前面几项执行期间的外部修改。
        if !self.guarded.is_empty() {
            let recycling = dwflags & windows::Win32::UI::Shell::TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 != 0;
            let verified = psiitem.as_ref().and_then(item_parsing_name)
                .and_then(|path| self.guarded.get(&path))
                .is_some_and(|saved| copy_stamp(&saved.path).as_ref() == Some(saved));
            if !recycling || !verified {
                if let Ok(mut error) = self.counters.first_error.lock() {
                    *error = Some("无法确认副本身份或无法回收，已停止撤销".into());
                }
                self.note_failure(E_ABORT);
                return Err(E_ABORT.into());
            }
        }
        if let Some(item) = psiitem.as_ref() {
            if self.pre_item(item) {
                return Err(E_ABORT.into());
            }
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: windows::core::Ref<IShellItem>,
        hrdelete: HRESULT,
        psinewlycreated: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if self.post_item(hrdelete, psinewlycreated.as_ref()) {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PreNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        self.pump_if_owner();
        let name = unsafe { psznewname.to_string() }.unwrap_or_default();
        self.publish("item", &name, self.counters.completed.load(Ordering::SeqCst));
        if self.abort_now() {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: windows::core::Ref<IShellItem>,
        _psznewname: &PCWSTR,
        _psztemplatename: &PCWSTR,
        _dwfileattributes: u32,
        hrnew: HRESULT,
        psinewitem: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        if self.post_item(hrnew, psinewitem.as_ref()) {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn UpdateProgress(&self, iworktotal: u32, iworksofar: u32) -> windows::core::Result<()> {
        // 这两个参数在文档里是 (总数, 已完成)，但 Shell 的实际实现被广泛报告为相反顺序，
        // 不同 Windows 版本还不一致 —— 条目数我们自己数，所以不拿它当真相，只推进阶段。
        // 单文件大复制期间这是唯一会反复落下来的回调，取消只能从这里交错误值。
        let _ = (iworktotal, iworksofar);
        self.pump_if_owner();
        self.publish("progress", "", self.counters.completed.load(Ordering::SeqCst));
        if self.abort_now() {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

/// 只做记账的进度对话框。
///
/// 为什么非它不可：`IFileOperationProgressSink` 的 Post* 回调只给 HRESULT，没有字节数；
/// 而目标文件一开始就被 NTFS 预分配成完整长度，"看文件多大"根本不是进度。Shell 自己
/// 通过这个接口汇报 `(sizeNow, sizeTotal)`，是唯一准确的字节来源。
#[implement(IOperationsProgressDialog)]
struct ProgressDialog {
    shared: Arc<Shared>,
    op_id: u64,
    counters: Arc<SinkCounters>,
}

impl IOperationsProgressDialog_Impl for ProgressDialog_Impl {
    fn StartProgressDialog(
        &self,
        _hwndowner: HWND,
        _flags: u32,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn StopProgressDialog(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetOperation(&self, _action: SPACTION) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetMode(&self, _mode: u32) -> windows::core::Result<()> {
        Ok(())
    }

    fn UpdateProgress(
        &self,
        _points_current: u64,
        _points_total: u64,
        size_current: u64,
        size_total: u64,
        items_current: u64,
        items_total: u64,
    ) -> windows::core::Result<()> {
        // size_total 为 0 说明 Shell 还在算总量（计算阶段），此时不覆盖已有进度。
        while self.shared.lock().paused && self.shared.abort_requests.load(Ordering::SeqCst)==0 {
            std::thread::sleep(Duration::from_millis(40));
        }
        if size_total > 0 || items_total > 0 {
            self.counters.bytes.store(size_current, Ordering::SeqCst);
            self.shared.signal_engine_started(self.op_id);
            self.shared
                .set_transfer(self.op_id, size_current, size_total, items_current, items_total);
        }
        Ok(())
    }

    fn UpdateLocations(
        &self,
        _source: windows::core::Ref<IShellItem>,
        _target: windows::core::Ref<IShellItem>,
        _item: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetMilliseconds(
        &self,
        _elapsed: *mut u64,
        _remaining: *mut u64,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetOperationStatus(&self) -> windows::core::Result<PDOPSTATUS> {
        // 状态是只读查询：Shell 想知道现在跑到哪一步。我们一直报 RUNNING，
        // 取消由 sink 回调返回错误值完成（这个接口版本没有 HasUserCancelled）。
        Ok(PDOPS_RUNNING)
    }
}

/// 绝对解析名：对回收站条目是 ::{645FF040-...}\$RZxxxx.txt，能直接喂给
/// SHCreateItemFromParsingName。SIGDN_NORMALDISPLAY 只给显示名（$RZxxxx.txt），不够。
fn item_parsing_name(item: &IShellItem) -> Option<String> {
    unsafe {
        let name = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const c_void));
        text
    }
}

fn item_display_name(item: &IShellItem) -> Option<String> {
    unsafe {
        let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let text = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const c_void));
        text
    }
}

// ---- 字节采样 ----

/// 目标目录里"这次操作会写到"的候选文件，以及操作开始时它们的大小。
///
/// 采样必须容忍 Shell 自己起的副本名（`x - 副本.txt`）。我们按 Explorer 的中文命名
/// 规则列前 10 个候选：命中就采样，没命中就当作"还没开始写"。
fn sample_candidates(dest: &Path, names: &[String]) -> Vec<(PathBuf, u64)> {
    let mut candidates = Vec::new();
    for name in names {
        let direct = dest.join(name);
        let base = std::fs::metadata(&direct).map(|meta| meta.len()).unwrap_or(0);
        candidates.push((direct, base));
        for index in 1..=10usize {
            let candidate = dest.join(collision_name(name, index));
            let base = std::fs::metadata(&candidate)
                .map(|meta| meta.len())
                .unwrap_or(0);
            candidates.push((candidate, base));
        }
    }
    candidates
}

/// Explorer 在冲突改名时的中文形态：`a.txt` → `a - 副本.txt` → `a - 副本 (2).txt`。
/// 与 `drag_drop::copy_name` 同一规则（两处都必须跟系统对齐，否则浮层会显示错名字）。
fn collision_name(name: &str, index: usize) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let extension = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    if index <= 1 {
        format!("{stem} - 副本{extension}")
    } else {
        format!("{stem} - 副本 ({index}){extension}")
    }
}

struct Sampler {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicU64>,
    candidates: Vec<(PathBuf, u64)>,
    bytes_total: u64,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    /// 停采样并返回最终字节数。
    ///
    /// 停机后再量一次：PerformOperations 返回时目标文件已经是完整大小，而采样线程的
    /// 最后一轮很可能停在复制中间（本机 200MB 复制只要 150ms，正好一个采样周期）。
    fn stop(mut self) -> u64 {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let final_bytes = measure(&self.candidates, self.bytes_total);
        final_bytes.max(self.done.load(Ordering::SeqCst))
    }
}

/// 采样一次：目标候选文件相对操作开始时增长了 多少字节（封顶 bytes_total）。
fn measure(candidates: &[(PathBuf, u64)], bytes_total: u64) -> u64 {
    let mut total = 0u64;
    for (path, base) in candidates {
        if let Ok(meta) = std::fs::metadata(path) {
            total += meta.len().saturating_sub(*base);
        }
    }
    total.min(bytes_total.max(1))
}

fn start_sampler(
    shared: Arc<Shared>,
    op_id: u64,
    candidates: Vec<(PathBuf, u64)>,
    bytes_total: u64,
) -> Sampler {
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicU64::new(0));
    let thread_stop = stop.clone();
    let thread_done = done.clone();
    // 采样线程自己拿一份候选列表：stop() 里还要用同一份做最后一次测量。
    let thread_candidates = candidates.clone();
    let handle = std::thread::Builder::new()
        .name("bosun-file-ops-sampler".to_string())
        .spawn(move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            while !thread_stop.load(Ordering::SeqCst) {
                let value = measure(&thread_candidates, bytes_total);
                thread_done.store(value, Ordering::SeqCst);
                shared.update_bytes(op_id, value);
                std::thread::sleep(SAMPLE_INTERVAL);
            }
        })
        .ok();
    Sampler {
        stop,
        done,
        candidates,
        bytes_total,
        handle,
    }
}

// ---- 路径工具 ----

/// 单条目字节数：文件取 metadata，目录递归累加（带条目预算，避免卡死在大目录上）。
fn path_size(path: &Path,budget:&mut usize,shared:&Shared) -> u64 {
    use std::os::windows::fs::MetadataExt;
    if *budget==0 || shared.abort_requests.load(Ordering::Relaxed)>0 {return 0}
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_attributes() & 0x400!=0=>0,
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(meta) if meta.is_dir() => walk_size(path,budget,shared,0),
        _ => 0,
    }
}

fn walk_size(dir: &Path, budget: &mut usize,shared:&Shared,depth:usize) -> u64 {
    use std::os::windows::fs::MetadataExt;
    if *budget == 0 || depth>=128 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if *budget == 0 || shared.abort_requests.load(Ordering::Relaxed)>0 {
            break;
        }
        *budget -= 1;
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.file_attributes() & 0x400!=0 {continue}
        if meta.is_dir() {
            total = total.saturating_add(walk_size(&entry.path(), budget,shared,depth+1));
        } else {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_undo_requires_complete_unique_confirmed_destinations() {
        use bosun_core::undo::UndoAction;
        let files = vec![r"C:\source\a.txt".to_owned()];
        let dest = Some(Path::new(r"C:\out"));
        let stamp = UndoCopyItem {
            path: r"C:\out\a - 副本.txt".into(),
            volume: 1,
            file_id: 22,
            created: 10,
            modified: 10,
            changed: 10,
            bytes: 10,
        };
        let copy = vec![stamp.clone()];
        assert_eq!(
            copy_action(Collision::Rename, &files, dest, copy.clone()),
            UndoAction::RemoveCopies { items: copy.clone() },
        );
        for collision in [Collision::Overwrite, Collision::Ask] {
            assert!(!copy_action(collision, &files, dest, copy.clone()).reversible());
        }
        assert!(!copy_action(Collision::Rename, &files, dest, vec![]).reversible());
        assert!(!copy_action(Collision::Rename, &files, Some(Path::new(r"C:\elsewhere")), copy).reversible());
        let pair = [files[0].clone(), files[0].clone()];
        assert!(!copy_action(Collision::Rename, &pair, dest, vec![stamp.clone(), stamp]).reversible());
    }

    #[test]
    fn move_refreshes_all_parents_but_copy_only_refreshes_destination() {
        let sources = vec!["a/1".into(), "a/2".into(), "b/3".into()];
        let moving = Op::move_to(sources.clone(), "c");
        let copying = Op::copy(sources, "c");
        assert_eq!(&*affected_folders(&moving, "c"), &["a", "b", "c"]);
        assert_eq!(&*affected_folders(&copying, "c"), &["c"]);
    }

    #[test]
    fn subscriber_keeps_results_beyond_recent_window() {
        let shared = Shared {
            state: Default::default(),
            version: Default::default(),
            abort_requests: Default::default(),
            abort_bytes_seen: Default::default(),
            transfer_reported: Default::default(),
        };
        let (tx, rx) = mpsc::channel();
        shared.lock().subscribers.push(tx);
        for op_id in 1..=RECENT_LIMIT as u64 + 2 {
            shared.finish(OpResult { op_id, ok: true, ..Default::default() });
        }
        assert_eq!(shared.snapshot().recent.len(), RECENT_LIMIT);
        let ids: Vec<_> = rx.try_iter().map(|result| result.op_id).collect();
        assert_eq!(ids, (1..=RECENT_LIMIT as u64 + 2).collect::<Vec<_>>());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn collision_names_match_explorer() {
        assert_eq!(collision_name("a.txt", 1), "a - 副本.txt");
        assert_eq!(collision_name("a.txt", 2), "a - 副本 (2).txt");
        assert_eq!(collision_name("noext", 1), "noext - 副本");
    }

    #[test]
    fn op_validation_rejects_broken_shapes() {
        assert!(Op::copy(vec![], "C:\\x").validate().is_err());
        assert!(Op::copy(vec!["C:\\a".to_string()], "").validate().is_err());
        assert!(Op::copy(vec!["C:\\a".to_string()], "C:\\x").validate().is_ok());
        assert!(Op::rename("C:\\a.txt", "b.txt").validate().is_ok());
        assert!(Op::delete(vec!["C:\\a.txt".to_string()], false)
            .validate()
            .is_ok());
        assert!(Op::create_folder("C:\\x", "new").validate().is_ok());
    }

    #[test]
    fn collision_and_kind_roundtrip() {
        assert_eq!(Collision::parse("rename").unwrap(), Collision::Rename);
        assert_eq!(Collision::parse("").unwrap(), Collision::Rename);
        assert_eq!(Collision::parse("overwrite").unwrap(), Collision::Overwrite);
        assert_eq!(Collision::parse("ask").unwrap(), Collision::Ask);
        assert!(Collision::parse("whatever").is_err());
        assert_eq!(OpKind::parse("createFolder").unwrap(), OpKind::CreateFolder);
        assert_eq!(OpKind::parse("copy").unwrap(), OpKind::Copy);
        assert!(OpKind::parse("x").is_err());
    }

    #[test]
    fn engine_watch_stalls_only_before_the_first_signal_and_counts_once() {
        let mut state = QueueState::default();
        state.engine_watch = Some(EngineWatch {
            op_id: 7,
            armed_at: Instant::now() - ENGINE_START_TIMEOUT - Duration::from_millis(1),
            started: false,
            reported: false,
        });
        let (wait_ms, stalled) = engine_watch_status(&mut state);
        assert!(stalled && wait_ms >= 60_000);
        assert_eq!(state.engine_timeouts, 1);
        let _ = engine_watch_status(&mut state);
        assert_eq!(state.engine_timeouts, 1, "同一次等待只记一次超时");
        state.engine_watch.as_mut().unwrap().started = true;
        assert_eq!(engine_watch_status(&mut state), (0, false));
        assert_eq!(state.engine_timeouts, 1, "已启动后的慢永远不算启动超时");
    }

    #[test]
    fn only_paths_removing_jobs_ask_for_a_watch_hold() {
        let delete = Job::Op {
            op_id: 1,
            op: Op::delete(vec!["C:\\gone".into()], false),
            record: true,
            copies: Vec::new(),
            recovery: None,
        };
        let rename = Job::Op {
            op_id: 2,
            op: Op::rename("C:\\old", "new"),
            record: true,
            copies: Vec::new(),
            recovery: None,
        };
        let copy = Job::Op {
            op_id: 3,
            op: Op::copy(vec!["C:\\src".into()], "C:\\dst"),
            record: true,
            copies: Vec::new(),
            recovery: None,
        };
        assert_eq!(job_mutation_paths(&delete), vec![PathBuf::from("C:\\gone")]);
        assert_eq!(job_mutation_paths(&rename), vec![PathBuf::from("C:\\old")]);
        assert!(job_mutation_paths(&copy).is_empty());
    }
}
