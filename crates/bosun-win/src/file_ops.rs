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
//! 队列状态本身就是 UI 与探针的共同事实源（`snapshot()`），不做"事件流"——
//! 事件流会被两个消费者（UI 轮询、探针）互相偷走。

use std::collections::VecDeque;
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
    FOF_RENAMEONCOLLISION, SIGDN_NORMALDISPLAY, SPACTION,
};
use windows::Win32::UI::Shell::PropertiesSystem::{PDOPSTATUS, PDOPS_RUNNING};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

/// 队列里最多保留最近几条结果（探针 `recent` 与状态栏都只关心最近几条）。
pub const RECENT_LIMIT: usize = 5;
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
}

/// 一条操作的最终结果。
#[derive(Debug, Clone)]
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
    /// 这次操作真正会变的目录（Copy/Move 是目标目录，其余是源/父目录）：
    /// UI 用它判断"要不要刷新当前列表"。
    pub folder: String,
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
}

impl QueueSnapshot {
    pub fn idle(&self) -> bool {
        self.running.is_none() && self.pending == 0
    }
}

// ---- 共享状态 ----

#[derive(Default)]
struct QueueState {
    pending: usize,
    running: Option<Progress>,
    done: u64,
    failed: u64,
    cancelled: u64,
    recent: VecDeque<OpResult>,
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

    fn enqueue(&self) {
        {
            let mut state = self.lock();
            state.pending += 1;
        }
        self.bump();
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
            state.running = Some(progress);
        }
        self.bump();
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

    fn finish(&self, result: OpResult) {
        {
            let mut state = self.lock();
            state.running = None;
            if result.cancelled {
                state.cancelled += 1;
                state.failed += 1;
            } else if result.ok {
                state.done += 1;
            } else {
                state.failed += 1;
            }
            state.recent.push_back(result);
            while state.recent.len() > RECENT_LIMIT {
                state.recent.pop_front();
            }
        }
        self.bump();
    }

    fn snapshot(&self) -> QueueSnapshot {
        let state = self.lock();
        QueueSnapshot {
            pending: state.pending,
            running: state.running.clone(),
            done: state.done,
            failed: state.failed,
            cancelled: state.cancelled,
            recent: state.recent.iter().cloned().collect(),
            version: self.version.load(Ordering::SeqCst),
        }
    }
}

// ---- 队列句柄 ----

type Job = (u64, Op);

/// 队列句柄：进程内只有一个（`queue()`）。
struct FileOpQueue {
    tx: Sender<Job>,
    shared: Arc<Shared>,
    next_id: AtomicU64,
}

impl FileOpQueue {
    fn start() -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let shared = Arc::new(Shared {
            state: Mutex::new(QueueState::default()),
            version: AtomicU64::new(0),
            abort_requests: AtomicUsize::new(0),
            abort_bytes_seen: AtomicU64::new(0),
            transfer_reported: AtomicBool::new(false),
        });
        let worker_shared = shared.clone();
        std::thread::Builder::new()
            .name("bosun-file-ops".to_string())
            .spawn(move || worker_loop(rx, worker_shared))
            .expect("无法创建 file-ops 工作线程");
        Self {
            tx,
            shared,
            next_id: AtomicU64::new(1),
        }
    }

    fn submit(&self, op: Op) -> Result<u64, String> {
        op.validate()?;
        let op_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.shared.enqueue();
        self.tx
            .send((op_id, op))
            .map_err(|_| "file-ops 工作线程已经不在了".to_string())?;
        Ok(op_id)
    }
}

fn queue() -> &'static FileOpQueue {
    static QUEUE: OnceLock<FileOpQueue> = OnceLock::new();
    QUEUE.get_or_init(FileOpQueue::start)
}

/// 提一个操作，返回 `opId`。队列串行执行，后进排队。
pub fn submit(op: Op) -> Result<u64, String> {
    queue().submit(op)
}

/// 队列与当前操作的最新状态。
pub fn snapshot() -> QueueSnapshot {
    queue().shared.snapshot()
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

fn worker_loop(rx: Receiver<Job>, shared: Arc<Shared>) {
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
            Ok((op_id, op)) => {
                let result = run_op(&shared, op_id, op);
                // 取消请求只对"当前/下一次"操作有效：操作一结束就清账，
                // 否则一次取消会把后面排队的所有操作一起打掉。
                shared.abort_requests.store(0, Ordering::SeqCst);
                shared.finish(result);
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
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
}

fn run_op(shared: &Arc<Shared>, op_id: u64, op: Op) -> OpResult {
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
    });
    shared.dequeue();

    let prepared = match prepare(&op) {
        Ok(prepared) => prepared,
        Err(err) => {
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

    let outcome = perform(shared, op_id, &op, &prepared, pre_abort);

    let sampled_bytes = match sampler {
        Some(sampler) => sampler.stop(),
        None => 0,
    };

    let elapsed_ms = started.elapsed().as_millis() as u64;
    match outcome {
        Ok(performed) => {
            let failed = performed.failed + prepared.missing.len() as u32;
            let ok = failed == 0 && !performed.aborted;
            OpResult {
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
                folder,
                items: item_count,
                created: performed.created,
            }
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
            folder,
            items: item_count,
            created: Vec::new(),
        },
    }
}

fn prepare(op: &Op) -> Result<Prepared, String> {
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
                    bytes_total += path_size(Path::new(item));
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
                    bytes_total += path_size(Path::new(item));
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

struct Performed {
    completed: u32,
    failed: u32,
    aborted: bool,
    error: Option<String>,
    created: Vec<String>,
    bytes: u64,
}

/// 实际执行；`Err` 只用于"根本没能发起操作"。
fn perform(
    shared: &Arc<Shared>,
    op_id: u64,
    op: &Op,
    prepared: &Prepared,
    pre_abort: bool,
) -> Result<Performed, String> {
    if prepared.sources.is_empty() && prepared.folders.is_empty() {
        return Err("没有可执行的条目（源都不存在）".to_string());
    }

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
            shared: shared.clone(),
            op_id,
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
        let aborted = aborted || counters.aborted.load(Ordering::SeqCst);
        let created = counters
            .created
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
        Ok(Performed {
            completed,
            failed,
            aborted,
            error,
            created,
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
/// - **只有 `collision != ask` 才加 `FOF_NO_UI`**：ask 策略靠系统对话框人工验证，
///   加了 `FOF_NO_UI` 就永远看不到对话框，自动化也就不用担心被模态框卡住了。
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
                flags |= FOF_ALLOWUNDO.0;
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

/// 这次操作真正会变的目录。UI 只刷新它，不去枚举无关目录。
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
    shared: Arc<Shared>,
    op_id: u64,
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
        if let Some(name) = item_display_name(item) {
            if let Ok(mut created) = self.counters.created.lock() {
                created.push(name);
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
        if self.post_item(hrcopy, psinewlycreated.as_ref()) {
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PreDeleteItem(
        &self,
        _dwflags: u32,
        psiitem: windows::core::Ref<IShellItem>,
    ) -> windows::core::Result<()> {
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
        if size_total > 0 || items_total > 0 {
            self.counters.bytes.store(size_current, Ordering::SeqCst);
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
fn path_size(path: &Path) -> u64 {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(meta) if meta.is_dir() => {
            let mut budget = SIZE_WALK_BUDGET;
            walk_size(path, &mut budget)
        }
        _ => 0,
    }
}

fn walk_size(dir: &Path, budget: &mut usize) -> u64 {
    if *budget == 0 {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total += walk_size(&entry.path(), budget);
        } else {
            total += meta.len();
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
