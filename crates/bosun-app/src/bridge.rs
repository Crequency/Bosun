//! --debug-pipe 调试接口：命名管道 + 一行一个 JSON 的请求/响应。
//!
//! 协议与旧线 src/dev/debug_bridge.h 同构，命令名保持 1:1（M1a 落地的部分）：
//!   {"cmd":"ping"}                                -> {"ok":true}
//!   {"cmd":"state"}                               -> {"ok":true,"state":{...}}
//!   {"cmd":"resize","width":1400,"height":900}    -> {"ok":true,...}（逻辑像素）
//!   {"cmd":"shot","path":"D:/Temp/x.png","alpha":false}
//!   {"cmd":"shot","path":"D:/Temp/Bosun-Test/mica.png","menuMaterial":true,"alpha":true}
//!                                                 -> {"ok":true,"source":"wgc"|"printwindow",...}
//!   {"cmd":"navigate","target":"fs:D:/Temp/x"}    -> {"ok":true,"result":{location,navigateMs,...}}
//!   {"cmd":"select","index":0}                    -> {"ok":true,"result":{selectedCount,...}}
//!   {"cmd":"selectByExt","ext":"png,txt"}         -> {"ok":true,"result":{...}}
//!   {"cmd":"viewMode","mode":"details|icons|columns|combined"} -> {"ok":true,"result":{viewMode}}
//!   {"cmd":"band","region":"top|bottom"}          -> {"ok":true,"result":{hits,selectedRows,...}}
//!   {"cmd":"clearRegion","region":"top|bottom"}   -> {"ok":true,"result":{selectedCount:0}}
//!   {"cmd":"scroll","angle":-120,"rows":50000}    -> {"ok":true,"result":{scrollOffset,scrollRow}}
//!   {"cmd":"key","key":"Key_Return","modifier":""}-> {"ok":true,"result":{handled,...}}
//!   {"cmd":"sort","key":"name","descending":false}-> {"ok":true,"result":{sortKey,sortMs}}
//!   {"cmd":"filter","text":"png"}                 -> {"ok":true,"result":{modelCount}}
//!   {"cmd":"iconProbe","path":"D:/x.pdf","size":96}
//!                                                 -> {"ok":true,"result":{ok,width,height,kind,ms}}
//!   {"cmd":"contextMenu","action":"query","target":"selection|background","shift":false}
//!                                                 -> {"ok":true,"result":{items:[{id,text,...}],...}}
//!   {"cmd":"contextMenu","action":"show","target":"selection|background"}
//!                                                 -> {"ok":true,"result":{shown,command,ms}}
//!   {"cmd":"contextMenu","action":"invoke","id":3}-> {"ok":true,"result":{invoked,ms}}
//!   {"cmd":"contextMenu","action":"verb","id":3}  -> {"ok":true,"result":{id,verb}}（核对 id→verb）
//!   {"cmd":"batchRename","paths":[...]}            -> {"ok":true,"result":{opened}}（省略 paths 用当前选中集；复用真实打开路径）
//!   {"cmd":"batchInput","find":"...","replace":"..."} -> 直接写两个输入框（自动化用；绕过 IME）
//!   {"cmd":"batchOptions","regex":true,"all":false,"sensitive":false,"scope":"full|stem|extension","case":"original|lower|upper|sentence|words"}
//!   {"cmd":"batchRules","open":false}              -> 窄分栏规则区展开/折叠
//!   {"cmd":"batchApply"}                           -> 走页脚按钮的 apply 路径
//!   {"cmd":"envOpen","scope":"user|system"}        -> 打开环境变量页并切作用域
//!   {"cmd":"envDraft","new":true,"name":"X","value":"Y"} -> 写编辑草稿（不保存）
//!   {"cmd":"envSandbox","enabled":true}           -> 重定向到 HKCU\Software\Bosun\Tests\... 沙盒（自动化用）
//!   {"cmd":"envSave"} / {"cmd":"envConfirmDelete","name":"X"} -> 仅沙盒允许的保存/确认删除
//!   {"cmd":"dragSourceProbe","selected":[0,1]}    -> {"ok":true,"result":{paths,preferredDropEffect,...}}
//!   {"cmd":"dropTargetProbe","paths":[...],"target":"D:/Temp/x","effect":"copy|move"}
//!                                                 -> {"ok":true,"result":{copied,moved,renamed,...}}
//!   {"cmd":"dropHover","row":0,"effect":"copy"}   -> {"ok":true,"result":{...}}（截图高亮）
//!   {"cmd":"fileOp","action":"copy|move|delete|rename|createFolder","items":[...],
//!    "target":"...","collision":"rename|overwrite|ask","permanent":false}
//!                                                 -> {"ok":true,"opId":N}
//!   {"cmd":"fileOpState"}                         -> {"ok":true,"result":{pending,running,done,...,recent}}
//!   {"cmd":"fileOpWait","timeoutMs":30000}        -> {"ok":true,"result":{idle,timedOut,last,recent,...}}
//!   {"cmd":"fileOpAbort"}                         -> {"ok":true,"result":{requested,running}}
//!   {"cmd":"undo","timeoutMs":20000}              -> {"ok":true,"result":{empty,skipped,description,status,opIds,depth}}
//!   {"cmd":"undoState"}                           -> {"ok":true,"result":{depth,last,reversible,lastKind,capacity,redoDepth,nextRedo,nextRedoKind}}
//!   {"cmd":"clipboard","action":"set","items":[...],"effect":"copy|move"}
//!                                                 -> {"ok":true,"result":{count,effect,paths,ms}}
//!   {"cmd":"clipboard","action":"get"}            -> {"ok":true,"result":{count,paths,effect,effectReported,...}}
//!   {"cmd":"paste"}                               -> {"ok":true,"result":{effect,count,opIds,target,ms}}
//!   {"cmd":"shell","action":"toggleSidebar","target":"left|right"}
//!   {"cmd":"shell","action":"setWidth","target":"left|right","value":320}
//!   {"cmd":"shell","action":"clickTab","view":"tree"}      -> 与真实页签点击同一条处理器
//!   {"cmd":"shell","action":"clickTool","view":"preview"}  -> 图标栏工具（内容区开合）
//!   {"cmd":"shell","action":"captionHover","target":"close"} // auto|none|min|max|close
//!   {"cmd":"shell","action":"hittest","x":4,"y":4}        -> 真实 WM_NCHITTEST 返回值
//!   {"cmd":"shell","action":"window","target":"fileMenu"} -> 菜单客户区、焦点和 DWM 材质，hittest 同样支持此目标
//!   {"cmd":"shell","action":"captionClick","target":"max"} -> 真实窗口消息点一次 caption 按钮
//!                                                 （WM_NCLBUTTONDOWN/UP，wParam=命中码；close 不开放）
//!   {"cmd":"shell","action":"style"}                      -> 当前窗口样式位（WS_CAPTION 等在不在）
//!   {"cmd":"shell","action":"close"}                      -> 走真实关闭路径（会退出）
//!   {"cmd":"layout","action":"toggle","target":"left|right|panel"}
//!                                                 -> {"ok":true,"result":{left,right,panel,paneCount,...}}
//!   {"cmd":"layout","action":"size","target":"left","value":320}
//!                                                 -> {"ok":true,"result":{...}}（夹到 180–480）
//!   {"cmd":"layout","action":"reset","target":"panel"} -> 双击分隔条的同一路径
//!   {"cmd":"palette","action":"open","mode":"command","text":"视图"}
//!                                                 -> {"ok":true,"result":{open,mode,text,count,entries}}
//!   {"cmd":"palette","action":"run","index":0}    -> {"ok":true,"result":{command,label,...}}
//!   {"cmd":"bandDragProbe","from":[8,y],"steps":40,"stepPx":24}
//!                                                 -> 等价真实框选：阈值/内容锚点/自动滚动同一条路径
//!   {"cmd":"clickProbe","x":8,"y":300,"double":false,"ctrl":false}
//!                                                 -> 走真实按下/松开：阈值/按下即选中/空白延迟清空
//!   {"cmd":"focusPane","pane":"p1"}          -> 切活动窗格（多窗格断言先切过去再读 state）
//!   {"cmd":"hover","row":3}                     -> 设置悬停行（截图 hover 色，不注入鼠标）
//!   {"cmd":"toast","text":"已删除 3 项","kind":"success"}
//!                                                 -> 弹 footer toast（验收 2800ms 超时看 state.toast）
//!   {"cmd":"webProbe","focus":false}              -> 右侧栏 WebView2 面：
//!                                                 ready/url/requests(最近20条)/allowedRoots/
//!                                                 deniedCount/selection/idleMs/lastIdleDestroy
//!                                                 focus=true 时额外把焦点移进页面并读 activeElement
//!   {"cmd":"webCapture","path":"D:/Temp/x.png"}   -> 用 WebView2 自己的 CapturePreview 抓页面
//!   {"cmd":"webIdle","action":"destroy|rebuild|idle|hide|show|esc|forward","key":"f","modifier":"ctrl"}
//!                                                 -> 控制器生命周期 / 空闲销毁 / 覆盖层显隐 /
//!                                                    Esc 回焦 / 页面里的主窗快捷键转发
//!   {"cmd":"webSelection","paths":[...],"index":0,"kind":"image"}
//!                                                 -> 直接下发选择集（kind 可强制，用来触发越权 /file/）
//!   {"cmd":"webEval","script":"..."}               -> 在预览页里执行脚本并回读结果（封面/视频/HTTP 断言用）
//!   {"cmd":"pdfThumbProbe","path":"D:/x.pdf"}     -> PDF 封面 PNG 尺寸 / 页数 / 耗时（WinRT）
//!   {"cmd":"webCommand","command":"copyPath","paths":[...]}
//!                                                 -> 预览页命令（copyPath/open/reveal），与页面 webCommand 同一路径
//!   {"cmd":"quit"}                                -> {"ok":true} 然后退出
//!
//! fileOp* 四条命令**不走主线程**：队列有自己的 STA 工作线程，管道线程直接问它，
//! 所以 fileOpWait 可以等满 timeoutMs，也不会和 UI 的 10s 响应超时打架。
//!
//! 三条实现约束：
//! 1. **非法命令不能让管道断开**：任何反序列化失败都回 {"ok":false,"error":...} 后继续读下一行；
//! 2. **事件不在读线程处理**：窗口几何、DPI、GPUI 的 resize 都只能在主线程碰，
//!    读线程只负责 IO，通过 futures mpsc 把命令投给主线程；
//! 3. **一个连接内可连续多条命令**（ui.ps1 -Command @(...) 就是这么用的），
//!    客户端断开后重新 CreateNamedPipe 等下一个连接。每条命令都有 10s 响应超时，
//!    主线程卡死时只失败这一条，连接继续可用。

use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use futures::StreamExt;
use gpui::{
    px, size, AnyWindowHandle, AppContext, AsyncApp, Context, Entity, Window, WindowHandle,
};
use serde::Deserialize;
use serde_json::{json, Value};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

use bosun_win::file_ops::{Collision, Op, OpKind, OpResult, Progress, QueueSnapshot};
use bosun_ui::file_panel::MenuTarget;
use bosun_ui::RootView;

use std::{cell::RefCell, rc::Rc};

use bosun_win::drag_drop::{self, NativeFileDrop};
use bosun_win::drop_feedback::{DropFeedback, DropFeedbackWindows};

use crate::runtime::{Backdrop, RectLogical, RectPx, RuntimeState};

/// 主线程回写的通道类型。sync_channel(1) 足够：一个命令一个响应。
pub type Responder = SyncSender<String>;

/// 调试点击默认完整发出，也可拆开按下和松开验证跨帧交互。
#[derive(Debug, Deserialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum FileDropProbe {
    Enter { paths: Vec<PathBuf> },
    Move,
    Drop,
    Exit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClickPhase {
    #[default]
    Click,
    Down,
    Up,
}

/// 需要主线程执行的命令。
pub enum UiCommand {
    BrowserDownload {
        request: bosun_app::native_download::Request,
        deadline: std::time::Instant,
        reply: std::sync::mpsc::SyncSender<bosun_app::native_download::Reply>,
    },
    State {
        respond: Responder,
    },
    Resize {
        width: f32,
        height: f32,
        respond: Responder,
    },
    Shot {
        path: PathBuf,
        alpha: bool,
        settings_window: bool,
        dropdown: bool,
        file_menu: bool,
        menu_material: bool,
        env_confirm: bool,
        hash_panel: bool,
        stash_panel: bool,
        respond: Responder,
    },
    Navigate {
        target: String,
        respond: Responder,
    },
    Select {
        index: i64,
        respond: Responder,
    },
    SelectByExt {
        ext: String,
        respond: Responder,
    },
    ViewMode {
        mode: String,
        respond: Responder,
    },
    Band {
        region: String,
        respond: Responder,
    },
    ClearRegion {
        region: String,
        respond: Responder,
    },
    Scroll {
        angle: i32,
        rows: Option<usize>,
        respond: Responder,
    },
    /// P2：滚动条（state / page / drag / release）。
    Scrollbar {
        action: String,
        y: Option<f32>,
        dy: Option<f32>,
        direction: Option<i32>,
        respond: Responder,
    },
    /// P2：缩放（delta 换 ±1 档，level 直接落档）。
    Zoom {
        delta: Option<i32>,
        level: Option<i32>,
        respond: Responder,
    },
    Key {
        key: String,
        modifier: String,
        settings_window: bool,
        respond: Responder,
    },
    Sort {
        key: String,
        descending: Option<bool>,
        respond: Responder,
    },
    Filter {
        text: String,
        respond: Responder,
    },
    IconProbe {
        path: String,
        /// 目标物理像素；省略时按当前 DPI 的 64 逻辑像素算。
        size: Option<u32>,
        respond: Responder,
    },
    ContextMenu {
        /// query（只读菜单项）/ show（真弹出）/ invoke（执行上次 query 的一项）。
        action: String,
        /// selection | background
        target: String,
        shift: bool,
        /// invoke 的菜单项 id（query 返回的 id）。
        id: Option<u32>,
        respond: Responder,
    },
    DragSourceProbe {
        selected: Vec<usize>,
        respond: Responder,
    },
    DropTargetProbe {
        sources: Vec<String>,
        target: String,
        effect: String,
        respond: Responder,
    },
    DropHover {
        row: Option<usize>,
        effect: Option<String>,
        respond: Responder,
    },
    Paste {
        respond: Responder,
    },
    /// 打开批量重命名标签页（供自动化验收复用真实入口）。
    BatchRename {
        paths: Vec<String>,
        find: Option<String>,
        replace: Option<String>,
        respond: Responder,
    },
    /// 打开比较工具标签页（自动化验证复用真实入口）。
    CompareOpen {
        paths: Vec<String>,
        respond: Responder,
    },
    /// 触发批量重命名的 apply（供自动化验收复用真实入口）。
    BatchApply {
        respond: Responder,
    },
    /// 设置批量重命名规则区的展开状态（供自动化验收复用真实状态）。
    BatchRules {
        open: bool,
        respond: Responder,
    },
    /// 直接写入批量重命名的输入框（供自动化验收）。
    BatchInput {
        find: Option<String>,
        replace: Option<String>,
        respond: Responder,
    },
    /// 设置批量重命名的匹配选项（供自动化验收）。
    BatchOptions {
        regex: Option<bool>,
        all: Option<bool>,
        sensitive: Option<bool>,
        scope: Option<String>,
        case: Option<String>,
        respond: Responder,
    },
    /// 打开环境变量页并切到用户/系统作用域。
    EnvOpen {
        scope: String,
        respond: Responder,
    },
    /// 选中一个环境变量并填充编辑框（不保存）。
    EnvSelect {
        name: String,
        respond: Responder,
    },
    /// 打开删除确认对话框（不删除）。
    EnvConfirm {
        name: String,
        respond: Responder,
    },
    /// 写入环境变量编辑草稿（不保存）。
    EnvDraft {
        new: Option<bool>,
        name: Option<String>,
        value: Option<String>,
        respond: Responder,
    },
    /// 切换注册表沙盒作用域（自动化用）。
    EnvSandbox {
        enabled: bool,
        respond: Responder,
    },
    /// 仅沙盒：走页面保存路径。
    EnvSave {
        respond: Responder,
    },
    /// 仅沙盒：走页面确认删除路径。
    EnvConfirmDelete {
        name: String,
        respond: Responder,
    },
    /// 打开/关闭哈希面板（自动化用）。
    HashOpen {
        respond: Responder,
    },
    HashClose {
        respond: Responder,
    },
    HashShift {
        value: bool,
        respond: Responder,
    },
    /// 列表变量（PATH 等）专用编辑页的自动化入口。
    EnvList {
        action: String,
        name: Option<String>,
        index: Option<usize>,
        value: Option<String>,
        respond: Responder,
    },
    /// 走页面按钮同一路径打开删除确认（自动化用）。
    EnvAskDelete {
        name: String,
        respond: Responder,
    },
    /// 走确认弹窗按钮同一 finish 路径（自动化用）。
    EnvConfirmFinish {
        confirmed: bool,
        respond: Responder,
    },
    /// 关闭环境变量确认弹窗（取消）。
    EnvConfirmCancel {
        respond: Responder,
    },
    /// 仅沙盒：确认弹窗的删除路径。
    EnvConfirmAccept {
        respond: Responder,
    },
    /// M3a：外壳布局（左右栏/下栏的开合与尺寸）。
    Layout {
        action: String,
        target: String,
        value: Option<f64>,
        respond: Responder,
    },
    /// P3：侧栏语义 + 窗口观感（图标栏开合 / 宽度 / caption 悬停 / 命中测试）。
    Shell {
        action: String,
        target: String,
        value: Option<f64>,
        view: Option<String>,
        x: Option<i32>,
        y: Option<i32>,
        respond: Responder,
    },
    /// M3a：命令面板（打开/关闭/执行第 N 项）。
    Palette {
        action: String,
        mode: Option<String>,
        text: Option<String>,
        index: Option<usize>,
        respond: Responder,
    },
    /// M3b：左栏（切视图 / 新开页签 / 展开 / 固定）。
    Nav {
        action: String,
        view: Option<String>,
        path: Option<String>,
        target: Option<String>,
        respond: Responder,
    },
    /// M3b：回收站（列出 / 还原 / 逐项删除 / 清空）。
    Recycle {
        action: String,
        index: Option<usize>,
        respond: Responder,
    },
    /// P1：等价真实框选。
    BandDragProbe {
        from: [f32; 2],
        steps: usize,
        step_px: f32,
        respond: Responder,
    },
    /// P1：设置悬停行。
    Hover {
        row: Option<usize>,
        stash_position: Option<[f32; 2]>,
        window_position: Option<[f32; 2]>,
        respond: Responder,
    },
    /// 分隔条强制悬停（只改一个静态开关，真正的重绘在这里触发）。
    SplitterHover {
        applied: String,
        respond: Responder,
    },
    /// P1：弹 footer toast。
    Toast {
        text: String,
        kind: String,
        respond: Responder,
    },
    /// P1：切活动窗格。
    FocusPane {
        pane: String,
        respond: Responder,
    },
    /// P1：真实按下/松开路径的点击。
    ClickProbe {
        window_relative: bool,
        settings_window: bool,
        stash_panel: bool,
        phase: ClickPhase,
        right: bool,
        middle: bool,
        wheel_y: Option<f32>,
        drag: Option<Vec<[f32; 2]>>,
        file_drop: Option<FileDropProbe>,
        x: f32,
        y: f32,
        double: bool,
        ctrl: bool,
        shift: bool,
        respond: Responder,
    },
    DownloadClipboard {
        action: String,
        text: Option<String>,
        respond: Responder,
    },
    /// M5a：设置窗口与设置（open/close/page/set/get/defaults）。
    Settings {
        action: String,
        page: Option<String>,
        key: Option<String>,
        value: Option<Value>,
        respond: Responder,
    },
    /// M4 spike：WebView2 预览面（真实子窗口）的实时探针。
    WebProbe {
        focus: bool,
        respond: Responder,
    },
    /// M4 spike：用 WebView2 自己的 CapturePreview 抓页面。
    WebCapture {
        path: String,
        respond: Responder,
    },
    /// M4：控制器的销毁 / 重建 / 空闲销毁 / 显隐 / 快捷键转发。
    WebIdle {
        action: String,
        key: Option<String>,
        modifier: Option<String>,
        respond: Responder,
    },
    /// M4：直接下发选择集。
    WebSelection {
        paths: Vec<String>,
        index: i64,
        kind: Option<String>,
        respond: Responder,
    },
    /// M4：页面脚本探针（ExecuteScript）。
    WebEval {
        script: String,
        respond: Responder,
    },
    /// M4：PDF 封面探针。
    PdfThumbProbe {
        path: String,
        respond: Responder,
    },
    /// M4：预览页命令。
    WebCommand {
        command: String,
        paths: Vec<String>,
        respond: Responder,
    },
    Quit {
        respond: Responder,
    },
}

/// 协议请求。未知 cmd 或字段缺失都会在反序列化阶段被拒。
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Request {
    Ping,
    State,
    Resize {
        width: f32,
        height: f32,
    },
    Shot {
        path: String,
        /// 省略时为 false：输出不透明合成图；true 保留 WGC 原始 alpha。
        #[serde(default)]
        alpha: bool,
        #[serde(default, rename = "settingsWindow")]
        settings_window: bool,
        #[serde(default)]
        dropdown: bool,
        #[serde(default, rename = "fileMenu")]
        file_menu: bool,
        #[serde(default, rename = "menuMaterial")]
        menu_material: bool,
        #[serde(default, rename = "envConfirm")]
        env_confirm: bool,
        #[serde(default, rename = "hashPanel")]
        hash_panel: bool,
        #[serde(default, rename = "stashPanel")]
        stash_panel: bool,
    },
    Navigate {
        target: String,
    },
    Select {
        index: i64,
    },
    #[serde(rename = "selectByExt")]
    SelectByExt {
        ext: String,
    },
    #[serde(rename = "viewMode")]
    ViewMode {
        mode: String,
    },
    Band {
        region: String,
    },
    #[serde(rename = "clearRegion")]
    ClearRegion {
        region: String,
    },
    Scroll {
        /// 滚轮刻度（向上正、向下负，一格 120）。与 rows 至少给一个。
        #[serde(default)]
        angle: i32,
        /// 可选：直接定位到某一行。验收要滚到第 5 万行，滚轮刻度（一格 120 约 3 行）
        /// 要发上千次命令，所以真实滚轮路径之外另给一个"定位"参数，走同一个 scroll handle。
        #[serde(default)]
        rows: Option<usize>,
    },
    /// P2：滚动条。action=state/page/drag/release；y 是轨道局部坐标，dy 是相对位移。
    Scrollbar {
        #[serde(default)]
        action: String,
        #[serde(default)]
        y: Option<f32>,
        #[serde(default)]
        dy: Option<f32>,
        #[serde(default)]
        direction: Option<i32>,
    },
    /// P2：缩放。delta=±1 换一档，level 直接落到某档。
    Zoom {
        #[serde(default)]
        delta: Option<i32>,
        #[serde(default)]
        level: Option<i32>,
    },
    Key {
        key: String,
        #[serde(default)]
        modifier: String,
        #[serde(default, rename = "settingsWindow")]
        settings_window: bool,
    },
    Sort {
        key: String,
        #[serde(default)]
        descending: Option<bool>,
    },
    Filter {
        #[serde(default, alias = "text")]
        text: String,
    },
    /// 同步加载单个路径的图标/缩略图。用于单测与无人验收：不问 UI 视口，
    /// 直接回答"这个文件 Shell 到底能不能给出图"。
    #[serde(rename = "iconProbe")]
    IconProbe {
        path: String,
        #[serde(default)]
        size: Option<u32>,
    },
    /// 原生 Shell 右键菜单。query 只读菜单项（不弹、不抢焦点），
    /// show 真弹出（给人验收），invoke 执行上次 query 里的某一项。
    #[serde(rename = "contextMenu")]
    ContextMenu {
        action: String,
        /// selection（默认）| background
        #[serde(default)]
        target: String,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        id: Option<u32>,
    },
    /// 打开批量重命名标签页；省略 paths 时使用当前选中集。
    #[serde(rename = "batchRename")]
    BatchRename {
        #[serde(default)]
        paths: Vec<String>,
        /// 可选：打开后直接写入查找/替换文本（绕过 IME 通道，自动化用）。
        #[serde(default)]
        find: Option<String>,
        #[serde(default)]
        replace: Option<String>,
    },
    /// 打开比较工具标签页；paths 省略或为空时使用当前选中集。
    #[serde(rename = "compareOpen")]
    CompareOpen {
        #[serde(default)]
        paths: Vec<String>,
    },
    /// 走页脚按钮的 apply 路径（自动化用）。
    #[serde(rename = "batchApply")]
    BatchApply,
    /// 展开/折叠窄分栏的规则区（自动化用）。
    #[serde(rename = "batchRules")]
    BatchRules { open: bool },
    /// 直接写入查找/替换文本（自动化用）。
    #[serde(rename = "batchInput")]
    BatchInput {
        #[serde(default)]
        find: Option<String>,
        #[serde(default)]
        replace: Option<String>,
    },
    /// 打开环境变量页并切到用户/系统作用域。
    #[serde(rename = "envOpen")]
    EnvOpen {
        #[serde(default)]
        scope: String,
    },
    /// 选中一个环境变量并填充编辑框（不保存）。
    #[serde(rename = "envSelect")]
    EnvSelect {
        #[serde(default)]
        name: String,
    },
    /// 打开删除确认对话框（不删除）。
    #[serde(rename = "envConfirm")]
    EnvConfirm {
        #[serde(default)]
        name: String,
    },
    /// 写入环境变量编辑草稿（不保存）。
    #[serde(rename = "envDraft")]
    EnvDraft {
        #[serde(default)]
        new: Option<bool>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        value: Option<String>,
    },
    /// 切换注册表沙盒作用域（自动化用）。
    #[serde(rename = "envSandbox")]
    EnvSandbox {
        #[serde(default)]
        enabled: bool,
    },
    /// 仅沙盒：走页面保存路径。
    #[serde(rename = "envSave")]
    EnvSave,
    /// 仅沙盒：走页面确认删除路径。
    #[serde(rename = "envConfirmDelete")]
    EnvConfirmDelete {
        #[serde(default)]
        name: String,
    },
    /// 打开/关闭哈希面板（自动化用）。
    #[serde(rename = "hashOpen")]
    HashOpen,
    #[serde(rename = "hashClose")]
    HashClose,
    #[serde(rename = "hashShift")]
    HashShift {
        value: bool,
    },
    /// 列表变量（PATH 等）专用编辑页的自动化入口。
    #[serde(rename = "envList")]
    EnvList {
        #[serde(default)]
        action: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        value: Option<String>,
    },
    /// 走页面按钮同一路径打开删除确认（自动化用）。
    #[serde(rename = "envAskDelete")]
    EnvAskDelete {
        #[serde(default)]
        name: String,
    },
    /// 走确认弹窗按钮同一 finish 路径（自动化用）。
    #[serde(rename = "envConfirmFinish")]
    EnvConfirmFinish {
        #[serde(default)]
        confirmed: bool,
    },
    /// 关闭环境变量确认弹窗（取消）。
    #[serde(rename = "envConfirmCancel")]
    EnvConfirmCancel,
    /// 仅沙盒：确认弹窗的删除路径。
    #[serde(rename = "envConfirmAccept")]
    EnvConfirmAccept,
    /// 设置正则/匹配全部/大小写/范围/文本格式（自动化用）。
    #[serde(rename = "batchOptions")]
    BatchOptions {
        #[serde(default)]
        regex: Option<bool>,
        #[serde(default)]
        all: Option<bool>,
        #[serde(default)]
        sensitive: Option<bool>,
        #[serde(default)]
        scope: Option<String>,
        #[serde(default)]
        case: Option<String>,
    },
    /// 构造 CF_HDROP 数据对象并读回，**不调用 DoDragDrop**（探针不能真拖）。
    #[serde(rename = "dragSourceProbe")]
    DragSourceProbe { selected: Vec<usize> },
    /// 走与真实 drop 同一条 apply_drop 落盘；effect 决定复制还是移动。
    #[serde(rename = "dropTargetProbe")]
    DropTargetProbe {
        paths: Vec<String>,
        target: String,
        effect: String,
    },
    /// 直接设置拖入高亮（截图验收用；不注入键鼠）。
    #[serde(rename = "dropHover")]
    DropHover {
        #[serde(default)]
        row: Option<usize>,
        #[serde(default)]
        effect: Option<String>,
    },
    /// IFileOperation 队列操作（拷贝/移动/删除/重命名/新建文件夹）。
    #[serde(rename = "fileOp")]
    FileOp {
        action: String,
        #[serde(default)]
        items: Vec<String>,
        #[serde(default)]
        target: Option<String>,
        /// rename|overwrite|ask；省略时按 rename（自动化安全）。
        #[serde(default)]
        collision: Option<String>,
        /// 只对 delete 生效：true = 永久删除，不进回收站。
        #[serde(default)]
        permanent: bool,
    },
    /// 队列与当前操作进度。
    #[serde(rename = "fileOpState")]
    FileOpState,
    /// 等到队列空闲；timeoutMs 省略时 30s。
    #[serde(rename = "fileOpWait")]
    FileOpWait {
        #[serde(rename = "timeoutMs", default = "default_wait_timeout")]
        timeout_ms: u64,
    },
    /// 取消当前操作（或预置取消，见 file_ops 的消费语义）。
    #[serde(rename = "fileOpAbort")]
    FileOpAbort,
    /// M2c：撤销一步（出栈 + 执行逆操作 + 等队列空闲）。
    Undo {
        #[serde(rename = "timeoutMs", default = "default_undo_timeout")]
        timeout_ms: u64,
    },
    /// M2c：撤销栈状态（深度 + 最近一条描述）。
    #[serde(rename = "undoState")]
    UndoState,
    /// M2c：剪贴板。action = set（写 CF_HDROP + Preferred DropEffect）| get（读回）。
    Clipboard {
        #[serde(default)]
        action: String,
        #[serde(default)]
        items: Vec<String>,
        #[serde(default)]
        effect: Option<String>,
    },
    /// M2c：把剪贴板里的文件粘贴到**当前目录**（目标要问 UI，所以走主线程）。
    Paste,
    /// M3a：外壳布局。action = toggle | size | reset。
    Layout {
        action: String,
        #[serde(default)]
        target: String,
        #[serde(default)]
        value: Option<f64>,
    },
    /// M3a：命令面板。action = open | close | run；mode = command | goto。
    Palette {
        action: String,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        index: Option<usize>,
    },
    /// M3b：左栏。action = activateView | openTab | expand | collapse | navigate | pin。
    Nav {
        action: String,
        #[serde(default)]
        view: Option<String>,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        target: Option<String>,
    },
    /// M3b：驱动器列表。与左栏「此电脑」同数据源（bosun-win::drives）。
    Drives,
    /// M3b：回收站。action = list | restore | remove | clear | confirm | cancel。
    Recycle {
        action: String,
        #[serde(default)]
        index: Option<usize>,
    },
    /// P1：等价一次真实框选（阈值、内容坐标锚点、自动滚动与鼠标路径共用同一批函数）。
    #[serde(rename = "bandDragProbe")]
    BandDragProbe {
        /// 起手点，列表局部坐标（[x, y]）。
        from: [f32; 2],
        steps: usize,
        #[serde(rename = "stepPx", default = "default_band_step")]
        step_px: f32,
    },
    /// P1：设置悬停行（截图 hover 色用；row 省略 = 清除）。
    Hover {
        #[serde(default)]
        row: Option<usize>,
        #[serde(default, rename = "stashPosition")]
        stash_position: Option<[f32; 2]>,
        #[serde(default, rename = "windowPosition")]
        window_position: Option<[f32; 2]>,
    },
    /// P1：弹一条 footer toast。kind = success | error（省略按 success）。
    Toast {
        text: String,
        #[serde(default)]
        kind: String,
    },
    /// P1：把某个窗格设为活动窗格（多窗格断言要先切到那个窗格再看 state）。
    #[serde(rename = "focusPane")]
    FocusPane {
        pane: String,
    },
    /// P3：侧栏语义 + 窗口观感。hittest 用 x/y（客户区物理像素）；
    /// clickTab / clickTool 用 view；其余用 target/value。
    Shell {
        action: String,
        #[serde(default)]
        target: String,
        #[serde(default)]
        value: Option<f64>,
        #[serde(default)]
        view: Option<String>,
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
    },
    /// 图标主题：给一个名字，问它会命中哪张 SVG（纯查询，不动界面）。
    ///
    /// 与渲染共用 bosun_ui::file_icons::match_icon，所以探针报的 svg 就是屏幕上那张。
    #[serde(rename = "iconThemeProbe")]
    IconThemeProbe {
        /// 文件名（可带扩展名；目录用尾部分隔符，如 "src/"）。
        name: String,
    },
    /// 分隔条悬停验收：强制某条分隔条进入 hover 配色（渲染路径与真实 hover 相同）。
    ///
    /// 为什么需要：hover 只有真鼠标压上去才出现，本会话禁止合成键鼠；截图验收只能靠它。
    #[serde(rename = "splitterHover")]
    SplitterHover {
        /// left | right | panel | none
        #[serde(default)]
        target: String,
    },
    /// P1：走真实按下/松开路径的点击（x/y 是列表局部坐标）。
    #[serde(rename = "clickProbe")]
    ClickProbe {
        #[serde(default)]
        #[serde(rename = "windowRelative")]
        window_relative: bool,
        #[serde(default, rename = "settingsWindow")]
        settings_window: bool,
        #[serde(default, rename = "stashPanel")]
        stash_panel: bool,
        #[serde(default)]
        phase: ClickPhase,
        #[serde(default)]
        right: bool,
        #[serde(default)]
        middle: bool,
        wheel_y: Option<f32>,
        drag: Option<Vec<[f32; 2]>>,
        #[serde(rename = "fileDrop")]
        file_drop: Option<FileDropProbe>,
        x: f32,
        y: f32,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
    },
    #[serde(rename = "downloadClipboard")]
    DownloadClipboard {
        action: String,
        text: Option<String>,
    },
    /// M5a：设置。
    ///
    /// `value` 用 JSON 原值（bool / number / string 都合法），类型校验在
    /// `Settings::set_clamped` 里做——协议层不做第二套类型判断。
    Settings {
        action: String,
        #[serde(default)]
        page: Option<String>,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        value: Option<Value>,
    },
    /// M4 spike：WebView2 预览面探针。focus=true 时额外把焦点移进页面，
    /// 用 document.activeElement 证明「键盘真的能进 WebView2」。
    #[serde(rename = "webProbe")]
    WebProbe {
        #[serde(default)]
        focus: bool,
    },
    /// M4 spike：用 CapturePreview 抓 WebView2 自己的画面（PNG）。
    #[serde(rename = "webCapture")]
    WebCapture {
        path: String,
    },
    /// M4：控制器生命周期 + 空闲销毁。
    /// action = destroy | rebuild | idle | hide | show | esc | forward（forward 带 key/modifier）。
    #[serde(rename = "webIdle")]
    WebIdle {
        action: String,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        modifier: Option<String>,
    },
    /// M4：直接下发选择集（验证页面渲染，不必真选文件）。
    /// kind 可强制（例如用 "image" 让页面去请求一个越权路径的 /file/）。
    #[serde(rename = "webSelection")]
    WebSelection {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        index: i64,
        #[serde(default)]
        kind: Option<String>,
    },
    /// M4：在页面里执行一段脚本并回读结果（验证封面/视频/分组/HTTP 状态用），
    /// 不是键鼠注入：脚本走 WebView2 的 ExecuteScript，与页面上打开的 devtools 等价。
    #[serde(rename = "webEval")]
    WebEval {
        script: String,
    },
    /// M4：PDF 封面探针（PNG 尺寸 + 耗时 + 页数），不依赖预览面是否挂载。
    #[serde(rename = "pdfThumbProbe")]
    PdfThumbProbe {
        path: String,
    },
    /// M4：预览页命令（copyPath / open / reveal），与页面 webCommand 同一条路径。
    #[serde(rename = "webCommand")]
    WebCommand {
        command: String,
        #[serde(default)]
        paths: Vec<String>,
    },
    Quit,
}

/// bandDragProbe 的默认步长（DIP）：一行 28 的一半，足够让每步都落在不同行。
fn default_band_step() -> f32 {
    24.0
}

fn ok_json() -> String {
    json!({ "ok": true }).to_string()
}

fn error_json(message: impl Into<String>) -> String {
    json!({ "ok": false, "error": message.into() }).to_string()
}

fn result_json(result: Value) -> String {
    json!({ "ok": true, "result": result }).to_string()
}

/// 启动管道服务线程，返回 JoinHandle（调用方自己决定是否等待；进程退出会带走它）。
pub fn start(
    pipe_name: &str,
    commands: UnboundedSender<UiCommand>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let full_name = format!("\\\\.\\pipe\\{pipe_name}");
    std::thread::Builder::new()
        .name("bosun-debug-bridge".to_string())
        .spawn(move || serve(&full_name, &commands))
}

// 为什么没有"唤醒主线程"的回调：AsyncApp 与 ForegroundExecutor 都含 Weak<AppCell> / Rc，
// 是 !Send + !Sync 的，不能从管道线程持有一份。GPUI 的窗口在空闲时仍按
// inactive_frame_interval（约 33ms）出帧，主线程 task 因此会被周期性 poll，
// 命令延迟上限就是一帧，不需要额外唤醒。

/// 管道主循环：创建实例 → 等连接 → 循环读行 → 断开 → 再看下一个。
fn serve(full_name: &str, commands: &UnboundedSender<UiCommand>) {
    let name = wide(full_name);
    loop {
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                None,
            )
        };
        if handle.0.is_null() {
            eprintln!("[bridge] CreateNamedPipeW failed for {full_name}");
            return;
        }

        // ConnectNamedPipe 阻塞到有客户端连上。ERROR_PIPE_CONNECTED 表示客户端已经连上，不算错误。
        let _ = unsafe { ConnectNamedPipe(handle, None) };
        read_connection(handle, commands);

        let _ = unsafe { FlushFileBuffers(handle) };
        let _ = unsafe { DisconnectNamedPipe(handle) };
        let _ = unsafe { CloseHandle(handle) };
    }
}

fn read_connection(handle: HANDLE, commands: &UnboundedSender<UiCommand>) {
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        match unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut read), None) } {
            Ok(()) => {}
            Err(_) => break,
        }
        if read == 0 {
            break;
        }
        pending.extend_from_slice(&chunk[..read as usize]);
        while let Some(index) = pending.iter().position(|byte| *byte == b'\n') {
            let line = pending[..index].to_vec();
            pending.drain(..=index);
            let text = String::from_utf8_lossy(&line).trim().to_string();
            if text.is_empty() {
                continue;
            }
            let reply = handle_line(&text, commands);
            write_reply(handle, &reply);
        }
    }
}

fn write_reply(handle: HANDLE, reply: &str) {
    let mut payload = reply.as_bytes().to_vec();
    payload.push(b'\n');
    let mut written = 0u32;
    let _ = unsafe { WriteFile(handle, Some(&payload), Some(&mut written), None) };
}

/// 处理一行请求。**任何分支都不能返回 Err 逃出去**，否则管道就断了。
fn handle_line(line: &str, commands: &UnboundedSender<UiCommand>) -> String {
    let request: Request = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(err) => return error_json(format!("invalid request: {err}")),
    };

    match request {
        Request::Ping => ok_json(),
        Request::State => dispatch(|respond| UiCommand::State { respond }, commands),
        Request::Resize { width, height } => {
            if width <= 0.0 || height <= 0.0 {
                return error_json("resize needs positive width/height");
            }
            dispatch(
                |respond| UiCommand::Resize {
                    width,
                    height,
                    respond,
                },
                commands,
            )
        }
        Request::Shot { path, alpha, settings_window, dropdown, file_menu, menu_material, env_confirm, hash_panel, stash_panel } => {
            let path = PathBuf::from(path);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            dispatch(
                |respond| UiCommand::Shot {
                    path,
                    alpha,
                    settings_window,
                    dropdown,
                    file_menu,
                    menu_material,
                    env_confirm,
                    hash_panel,
                    stash_panel,
                    respond,
                },
                commands,
            )
        }
        Request::Navigate { target } => {
            if target.trim().is_empty() {
                return error_json("navigate needs a non-empty target");
            }
            dispatch(
                |respond| UiCommand::Navigate { target, respond },
                commands,
            )
        }
        Request::Select { index } => {
            if index < 0 {
                return error_json("select needs index >= 0");
            }
            dispatch(
                |respond| UiCommand::Select { index, respond },
                commands,
            )
        }
        Request::SelectByExt { ext } => {
            if ext.split(',').all(|part| part.trim().is_empty()) {
                return error_json("selectByExt needs ext like \"png,txt\"");
            }
            dispatch(
                |respond| UiCommand::SelectByExt { ext, respond },
                commands,
            )
        }
        Request::ViewMode { mode } => {
            if !matches!(mode.as_str(),"details"|"icons"|"columns"|"combined") {
                return error_json("viewMode must be details|icons|columns|combined");
            }
            dispatch(
                |respond| UiCommand::ViewMode { mode, respond },
                commands,
            )
        }
        Request::Band { region } => {
            if region != "top" && region != "bottom" {
                return error_json("region must be top|bottom");
            }
            dispatch(|respond| UiCommand::Band { region, respond }, commands)
        }
        Request::ClearRegion { region } => {
            if region != "top" && region != "bottom" {
                return error_json("region must be top|bottom");
            }
            dispatch(
                |respond| UiCommand::ClearRegion { region, respond },
                commands,
            )
        }
        Request::Scroll { angle, rows } => {
            if angle == 0 && rows.is_none() {
                return error_json("scroll needs a non-zero angle or rows");
            }
            dispatch(
                |respond| UiCommand::Scroll {
                    angle,
                    rows,
                    respond,
                },
                commands,
            )
        }
        Request::Scrollbar {
            action,
            y,
            dy,
            direction,
        } => {
            if y.is_none() && dy.is_none() && action == "drag" {
                return error_json("scrollbar drag needs y or dy");
            }
            let action = if action.trim().is_empty() {
                "state".to_string()
            } else {
                action
            };
            dispatch(
                |respond| UiCommand::Scrollbar {
                    action,
                    y,
                    dy,
                    direction,
                    respond,
                },
                commands,
            )
        }
        Request::Zoom { delta, level } => {
            if delta.is_none() && level.is_none() {
                return error_json("zoom needs delta or level");
            }
            dispatch(
                |respond| UiCommand::Zoom {
                    delta,
                    level,
                    respond,
                },
                commands,
            )
        }
        Request::Key { key, modifier, settings_window } => {
            if key.trim().is_empty() {
                return error_json("key is required");
            }
            dispatch(
                |respond| UiCommand::Key {
                    key,
                    modifier,
                    settings_window,
                    respond,
                },
                commands,
            )
        }
        Request::Sort { key, descending } => {
            if key.trim().is_empty() {
                return error_json("sort needs key");
            }
            dispatch(
                |respond| UiCommand::Sort {
                    key,
                    descending,
                    respond,
                },
                commands,
            )
        }
        Request::Filter { text } => {
            dispatch(|respond| UiCommand::Filter { text, respond }, commands)
        }
        Request::IconProbe { path, size } => {
            if path.trim().is_empty() {
                return error_json("iconProbe needs a non-empty path");
            }
            if let Some(size) = size {
                // 单张图的物理尺寸：小于 1 或大得离谱的请求直接拒绝，别让 16k 纹理拖垮进程。
                if size == 0 || size > 1024 {
                    return error_json("iconProbe size must be 1..=1024");
                }
            }
            dispatch(
                |respond| UiCommand::IconProbe {
                    path,
                    size,
                    respond,
                },
                commands,
            )
        }
        Request::ContextMenu {
            action,
            target,
            shift,
            id,
        } => {
            // 省略 target 时取默认值；显式给了非法值就拒绝（别让脚本以为在查目录背景）。
            let target = if target.trim().is_empty() {
                "selection".to_string()
            } else {
                target
            };
            match action.as_str() {
                "query" | "show" | "popup" => {
                    if target != "selection" && target != "background" {
                        return error_json("contextMenu target must be selection|background");
                    }
                    dispatch(
                        |respond| UiCommand::ContextMenu {
                            action,
                            target,
                            shift,
                            id,
                            respond,
                        },
                        commands,
                    )
                }
                "invoke" | "verb" => {
                    if id.is_none() {
                        return error_json(format!("contextMenu {action} needs id"));
                    }
                    dispatch(
                        |respond| UiCommand::ContextMenu {
                            action,
                            target,
                            shift,
                            id,
                            respond,
                        },
                        commands,
                    )
                }
                other => error_json(format!(
                    "contextMenu action must be query|show|invoke|verb, got {other}"
                )),
            }
        }
        Request::DragSourceProbe { selected } => {
            if selected.is_empty() {
                return error_json("dragSourceProbe needs a non-empty selected array");
            }
            dispatch(
                |respond| UiCommand::DragSourceProbe { selected, respond },
                commands,
            )
        }
        Request::DropTargetProbe {
            paths,
            target,
            effect,
        } => {
            if paths.is_empty() {
                return error_json("dropTargetProbe needs a non-empty paths array");
            }
            if target.trim().is_empty() {
                return error_json("dropTargetProbe needs a target directory");
            }
            if effect != "copy" && effect != "move" {
                return error_json("dropTargetProbe effect must be copy|move");
            }
            dispatch(
                |respond| UiCommand::DropTargetProbe {
                    sources: paths,
                    target,
                    effect,
                    respond,
                },
                commands,
            )
        }
        Request::DropHover { row, effect } => {
            if let Some(effect) = &effect {
                if effect != "copy" && effect != "move" {
                    return error_json("dropHover effect must be copy|move");
                }
            }
            dispatch(
                |respond| UiCommand::DropHover { row, effect, respond },
                commands,
            )
        }
        Request::FileOp {
            action,
            items,
            target,
            collision,
            permanent,
        } => match build_file_op(&action, items, target, collision, permanent) {
            Ok(op) => match bosun_win::file_ops::submit(op) {
                Ok(op_id) => json!({ "ok": true, "opId": op_id }).to_string(),
                Err(err) => error_json(err),
            },
            Err(err) => error_json(err),
        },
        Request::FileOpState => result_json(file_op_state_json()),
        Request::FileOpWait { timeout_ms } => {
            // 上限 5 分钟：探针再久也没有意义，卡死的管道比超时更难查。
            let timeout = Duration::from_millis(timeout_ms.min(300_000));
            let started = Instant::now();
            let snapshot = bosun_win::file_ops::wait_idle(timeout);
            result_json(json!({
                "idle": snapshot.idle(),
                "timedOut": !snapshot.idle(),
                "waitedMs": started.elapsed().as_millis() as u64,
                "pending": snapshot.pending,
                "running": snapshot.running.is_some(),
                "done": snapshot.done,
                "failed": snapshot.failed,
                "cancelled": snapshot.cancelled,
                "last": snapshot.recent.last().map(op_result_json),
                "recent": snapshot.recent.iter().map(op_result_json).collect::<Vec<_>>(),
            }))
        }
        Request::FileOpAbort => {
            let requested = bosun_win::file_ops::request_abort();
            result_json(json!({
                "requested": requested,
                "running": bosun_win::file_ops::snapshot().running.is_some(),
            }))
        }
        Request::Undo { timeout_ms } => {
            // 撤销不走主线程：它要等 IFileOperation 队列跑完，等在主线程上会冻 UI。
            // 管道线程可以大方地阻塞（每条命令独立超时，见模块头）。
            let timeout = Duration::from_millis(timeout_ms.clamp(1_000, 120_000));
            let started = Instant::now();
            let outcome = bosun_win::undo_ops::undo_now(timeout);
            result_json(json!({
                "empty": outcome.empty,
                "skipped": outcome.skipped,
                "reason": outcome.reason,
                "description": outcome.description,
                "status": outcome.status(),
                "queued": outcome.op_ids.len(),
                "opIds": outcome.op_ids,
                "ok": outcome.ok,
                "error": outcome.error,
                "waitedMs": started.elapsed().as_millis() as u64,
                "depth": bosun_core::undo::depth(),
            }))
        }
        Request::UndoState => {
            let state = bosun_win::undo_ops::state();
            result_json(json!({
                "depth": state.depth,
                "last": state.last,
                "reversible": state.reversible,
                "lastKind": state.last_kind,
                "lastReversible": state.last_reversible,
                "capacity": bosun_core::undo::UNDO_DEPTH,
                "redoDepth": state.redo_depth,
                "nextRedo": state.next_redo,
                "nextRedoKind": state.next_redo_kind,
            }))
        }
        Request::Clipboard {
            action,
            items,
            effect,
        } => match action.trim().to_ascii_lowercase().as_str() {
            "set" => {
                if items.is_empty() {
                    return error_json("clipboard set needs a non-empty items array");
                }
                let effect = match bosun_win::clipboard::ClipEffect::parse(
                    effect.as_deref().unwrap_or("copy"),
                ) {
                    Ok(effect) => effect,
                    Err(err) => return error_json(err),
                };
                let started = Instant::now();
                match bosun_win::clipboard::set_files(&items, effect) {
                    Ok(count) => result_json(json!({
                        "count": count,
                        "effect": effect.as_str(),
                        "paths": items,
                        "ms": started.elapsed().as_millis() as u64,
                    })),
                    Err(err) => error_json(err),
                }
            }
            "get" => {
                let started = Instant::now();
                match bosun_win::clipboard::read_files() {
                    Ok(payload) => result_json(json!({
                        "count": payload.paths.len(),
                        "paths": payload.paths,
                        "effect": payload.effect.as_str(),
                        "effectReported": payload.effect_reported,
                        "rawEffect": payload.raw_effect,
                        "ms": started.elapsed().as_millis() as u64,
                    })),
                    Err(err) => error_json(err),
                }
            }
            other => error_json(format!("clipboard action must be set|get, got {other}")),
        },
        Request::Paste => dispatch(|respond| UiCommand::Paste { respond }, commands),
        Request::BatchRename { paths, find, replace } => {
            dispatch(
                |respond| UiCommand::BatchRename { paths, find, replace, respond },
                commands,
            )
        }
        Request::CompareOpen { paths } => {
            dispatch(|respond| UiCommand::CompareOpen { paths, respond }, commands)
        }
        Request::BatchApply => dispatch(|respond| UiCommand::BatchApply { respond }, commands),
        Request::EnvOpen { scope } => {
            dispatch(|respond| UiCommand::EnvOpen { scope, respond }, commands)
        }
        Request::EnvSelect { name } => {
            dispatch(|respond| UiCommand::EnvSelect { name, respond }, commands)
        }
        Request::EnvSandbox { enabled } => {
            dispatch(|respond| UiCommand::EnvSandbox { enabled, respond }, commands)
        }
        Request::EnvSave => dispatch(|respond| UiCommand::EnvSave { respond }, commands),
        Request::EnvConfirmDelete { name } => {
            dispatch(|respond| UiCommand::EnvConfirmDelete { name, respond }, commands)
        }
        Request::HashOpen => dispatch(|respond| UiCommand::HashOpen { respond }, commands),
        Request::HashClose => dispatch(|respond| UiCommand::HashClose { respond }, commands),
        Request::HashShift { value } => {
            dispatch(|respond| UiCommand::HashShift { value, respond }, commands)
        }
        Request::EnvList { action, name, index, value } => {
            dispatch(
                |respond| UiCommand::EnvList { action, name, index, value, respond },
                commands,
            )
        }
        Request::EnvAskDelete { name } => {
            dispatch(|respond| UiCommand::EnvAskDelete { name, respond }, commands)
        }
        Request::EnvConfirmFinish { confirmed } => {
            dispatch(|respond| UiCommand::EnvConfirmFinish { confirmed, respond }, commands)
        }
        Request::EnvConfirmCancel => {
            dispatch(|respond| UiCommand::EnvConfirmCancel { respond }, commands)
        }
        Request::EnvConfirmAccept => {
            dispatch(|respond| UiCommand::EnvConfirmAccept { respond }, commands)
        }
        Request::EnvConfirm { name } => {
            dispatch(|respond| UiCommand::EnvConfirm { name, respond }, commands)
        }
        Request::EnvDraft { new, name, value } => {
            dispatch(|respond| UiCommand::EnvDraft { new, name, value, respond }, commands)
        }
        Request::BatchRules { open } => {
            dispatch(|respond| UiCommand::BatchRules { open, respond }, commands)
        }
        Request::BatchInput { find, replace } => {
            dispatch(|respond| UiCommand::BatchInput { find, replace, respond }, commands)
        }
        Request::BatchOptions { regex, all, sensitive, scope, case } => dispatch(
            |respond| UiCommand::BatchOptions { regex, all, sensitive, scope, case, respond },
            commands,
        ),
        Request::Layout {
            action,
            target,
            value,
        } => {
            let action = action.trim().to_ascii_lowercase();
            if !matches!(action.as_str(), "toggle" | "size" | "reset") {
                return error_json(format!(
                    "layout action must be toggle|size|reset, got {action}"
                ));
            }
            if target.trim().is_empty() {
                return error_json("layout needs target left|right|panel");
            }
            if action == "size" && value.is_none() {
                return error_json("layout size needs value");
            }
            dispatch(
                |respond| UiCommand::Layout {
                    action,
                    target,
                    value,
                    respond,
                },
                commands,
            )
        }
        Request::Shell {
            action,
            target,
            value,
            view,
            x,
            y,
        } => {
            let action = action.trim().to_ascii_lowercase();
            if !matches!(
                action.as_str(),
                "togglesidebar"
                    | "toggle"
                    | "setwidth"
                    | "clicktab"
                    | "clicktool"
                    | "captionhover"
                    | "hittest"
                    | "captionclick"
                    | "style"
                    | "window"
                    | "close"
            ) {
                return error_json(format!(
                    "shell action must be toggleSidebar|setWidth|clickTab|clickTool|captionHover|hittest|captionClick|style|window|close, got {action}"
                ));
            }
            if action == "setwidth" && value.is_none() {
                return error_json("shell setWidth needs value");
            }
            dispatch(
                |respond| UiCommand::Shell {
                    action,
                    target,
                    value,
                    view,
                    x,
                    y,
                    respond,
                },
                commands,
            )
        }
        Request::Palette {
            action,
            mode,
            text,
            index,
        } => {
            let action = action.trim().to_ascii_lowercase();
            if !matches!(action.as_str(), "open" | "close" | "run" | "get" | "type") {
                return error_json(format!(
                    "palette action must be open|close|run|get|type, got {action}"
                ));
            }
            dispatch(
                |respond| UiCommand::Palette {
                    action,
                    mode,
                    text,
                    index,
                    respond,
                },
                commands,
            )
        }
        Request::Nav {
            action,
            view,
            path,
            target,
        } => {
            let action = action.trim().to_ascii_lowercase();
            if !matches!(
                action.as_str(),
                "activateview" | "view" | "opentab" | "expand" | "collapse" | "navigate" | "pin"
                    | "togglelink" | "togglemagnet" | "togglecompare"
            ) {
                return error_json(format!(
                    "nav action must be activateView|openTab|expand|collapse|navigate|pin|toggleLink|toggleMagnet|toggleCompare, got {action}"
                ));
            }
            dispatch(
                |respond| UiCommand::Nav {
                    action,
                    view,
                    path,
                    target,
                    respond,
                },
                commands,
            )
        }
        // 驱动器查询**不进主线程**：它会真的碰设备（空光驱、掉线网络盘），
        // 而管道线程本来就在等这一条命令，界面不该陪着等。
        Request::Drives => {
            let started = Instant::now();
            let snapshot = bosun_win::drives::refresh();
            let enumerate_ms = started.elapsed().as_millis() as u64;
            let drives: Vec<Value> = snapshot
                .drives
                .iter()
                .map(|drive| {
                    json!({
                        "letter": drive.letter.to_string(),
                        "root": drive.root,
                        "kind": drive.kind.as_str(),
                        "typeLabel": drive.kind.label(),
                        "label": drive.label,
                        "fs": drive.file_system,
                        "used": drive.used(),
                        "total": drive.total,
                        "free": drive.free,
                        // 占用比给「与资源管理器一致」这条验收用（百分比）。
                        "usedPercent": drive.used_ratio().map(|ratio| (ratio * 1000.0).round() / 10.0),
                        "state": drive.state.as_str(),
                        "note": drive.note,
                    })
                })
                .collect();
            result_json(json!({
                "count": drives.len(),
                "drives": drives,
                "enumerateMs": enumerate_ms,
                "listMs": snapshot.list_ms,
                "volumeMs": snapshot.volume_ms,
                "generatedMs": snapshot.generated_ms,
            }))
        }
        Request::BandDragProbe {
            from,
            steps,
            step_px,
        } => {
            if steps == 0 {
                return error_json("bandDragProbe needs steps >= 1");
            }
            if !from[0].is_finite() || !from[1].is_finite() {
                return error_json("bandDragProbe from must be finite numbers");
            }
            dispatch(
                |respond| UiCommand::BandDragProbe {
                    from,
                    steps,
                    step_px,
                    respond,
                },
                commands,
            )
        }
        Request::IconThemeProbe { name } => {
            if name.trim().is_empty() {
                return error_json("iconThemeProbe needs name");
            }
            let hit = bosun_ui::file_icons::probe_name(&name);
            return result_json(json!({
                "name": name,
                "theme": bosun_ui::file_icons::theme_name(),
                "version": bosun_ui::file_icons::theme_version(),
                "icon": hit.icon,
                "svg": hit.svg_name(),
                "matched": hit.source.as_str(),
                "mapped": hit.source != bosun_ui::file_icons::MatchSource::Shell,
            }));
        }
        Request::SplitterHover { target } => {
            let applied = match bosun_ui::shell::set_forced_hover(&target) {
                Ok(applied) => applied,
                Err(err) => return error_json(err),
            };
            dispatch(
                |respond| UiCommand::SplitterHover {
                    applied: applied.to_string(),
                    respond,
                },
                commands,
            )
        }
        Request::Hover { row, stash_position, window_position } => dispatch(
            |respond| UiCommand::Hover { row, stash_position, window_position, respond },
            commands,
        ),
        Request::Toast { text, kind } => {
            if text.trim().is_empty() {
                return error_json("toast needs a non-empty text");
            }
            dispatch(|respond| UiCommand::Toast { text, kind, respond }, commands)
        }
        Request::FocusPane { pane } => {
            if pane.trim().is_empty() {
                return error_json("focusPane needs a pane id");
            }
            dispatch(|respond| UiCommand::FocusPane { pane, respond }, commands)
        }
        Request::ClickProbe {
            window_relative,
            settings_window,
            stash_panel,
            phase,
            right,
            middle,
            wheel_y,
            drag,
            file_drop,
            x,
            y,
            double,
            ctrl,
            shift,
        } => dispatch(
            |respond| UiCommand::ClickProbe {
                window_relative,
                settings_window,
                stash_panel,
                phase,
                right,
            middle,
                wheel_y,
                drag,
                file_drop,
                x,
                y,
                double,
                ctrl,
                shift,
                respond,
            },
            commands,
        ),
        Request::Recycle { action, index } => {
            let action = action.trim().to_ascii_lowercase();
            if !matches!(
                action.as_str(),
                "list" | "restore" | "remove" | "clear" | "confirm" | "cancel"
            ) {
                return error_json(format!(
                    "recycle action must be list|restore|remove|clear|confirm|cancel, got {action}"
                ));
            }
            if matches!(action.as_str(), "restore" | "remove") && index.is_none() {
                return error_json(format!("recycle {action} needs index"));
            }
            dispatch(
                |respond| UiCommand::Recycle {
                    action,
                    index,
                    respond,
                },
                commands,
            )
        }
        Request::DownloadClipboard { action, text } => dispatch(
            |respond| UiCommand::DownloadClipboard { action, text, respond },
            commands,
        ),
        Request::Settings {
            action,
            page,
            key,
            value,
        } => {
            let action = action.trim().to_ascii_lowercase();
            if !matches!(
                action.as_str(),
                "open" | "close" | "page" | "set" | "get" | "defaults"
            ) {
                return error_json(format!(
                    "settings action must be open|close|page|set|get|defaults, got {action}"
                ));
            }
            if action == "set" && (key.is_none() || value.is_none()) {
                return error_json("settings set needs key and value");
            }
            if action == "page" && page.is_none() {
                return error_json("settings page needs page");
            }
            dispatch(
                |respond| UiCommand::Settings {
                    action,
                    page,
                    key,
                    value,
                    respond,
                },
                commands,
            )
        }
        Request::WebProbe { focus } => {
            dispatch(|respond| UiCommand::WebProbe { focus, respond }, commands)
        }
        Request::WebCapture { path } => {
            if path.trim().is_empty() {
                return error_json("webCapture needs path");
            }
            let path = PathBuf::from(path);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            dispatch(
                |respond| UiCommand::WebCapture {
                    path: path.display().to_string(),
                    respond,
                },
                commands,
            )
        }
        Request::WebIdle {
            action,
            key,
            modifier,
        } => {
            let action = action.trim().to_ascii_lowercase();
            if !matches!(
                action.as_str(),
                "destroy" | "rebuild" | "idle" | "hide" | "show" | "esc" | "forward" | "forwardkey"
            ) {
                return error_json(format!(
                    "webIdle action must be destroy|rebuild|idle|hide|show|esc|forward, got {action}"
                ));
            }
            dispatch(
                |respond| UiCommand::WebIdle {
                    action,
                    key,
                    modifier,
                    respond,
                },
                commands,
            )
        }
        Request::WebSelection { paths, index, kind } => {
            if paths.is_empty() {
                return error_json("webSelection needs paths");
            }
            dispatch(
                |respond| UiCommand::WebSelection {
                    paths,
                    index,
                    kind,
                    respond,
                },
                commands,
            )
        }
        Request::WebEval { script } => {
            if script.trim().is_empty() {
                return error_json("webEval needs script");
            }
            dispatch(
                |respond| UiCommand::WebEval { script, respond },
                commands,
            )
        }
        Request::PdfThumbProbe { path } => {
            if path.trim().is_empty() {
                return error_json("pdfThumbProbe needs path");
            }
            dispatch(
                |respond| UiCommand::PdfThumbProbe { path, respond },
                commands,
            )
        }
        Request::WebCommand { command, paths } => {
            let command = command.trim().to_string();
            if command.is_empty() {
                return error_json("webCommand needs command");
            }
            dispatch(
                |respond| UiCommand::WebCommand {
                    command,
                    paths,
                    respond,
                },
                commands,
            )
        }
        Request::Quit => dispatch(|respond| UiCommand::Quit { respond }, commands),
    }
}

/// 把命令投给主线程并等响应。超时只影响本条命令，不影响连接。
fn dispatch(
    build: impl FnOnce(Responder) -> UiCommand,
    commands: &UnboundedSender<UiCommand>,
) -> String {
    let (respond, reply) = sync_channel::<String>(1);
    if commands.unbounded_send(build(respond)).is_err() {
        return error_json("ui thread is gone");
    }
    match reply.recv_timeout(Duration::from_secs(10)) {
        Ok(text) => text,
        Err(_) => error_json("ui thread did not answer in time"),
    }
}

/// 主线程侧：处理来自管道的命令，直到 quit 或窗口关闭。
///
/// 必须作为 GPUI task 跑（cx.spawn），因为 Window::resize / DWM 调用都要求主线程。
pub async fn pump(
    cx: &mut AsyncApp,
    window: WindowHandle<RootView>,
    runtime: std::sync::Arc<RuntimeState>,
    mut commands: futures::channel::mpsc::UnboundedReceiver<UiCommand>,
) {
    let window: AnyWindowHandle = window.into();

    // P3：先采壁纸亮度再建第一帧。surfaceAlpha 决定所有面板的 alpha，
    // 晚一步设就会有一帧"按默认 0.50 画"的闪烁。
    sample_wallpaper(&runtime);

    // P3：补 8 DIP 缩放边框（GPUI 只算上边那一小条，左右下仍是系统的 1px）。
    let installed = cx
        .update_window(window, |_, window, _| {
            hwnd_of(window)
                .map(bosun_win::window_chrome::install_hittest)
                .unwrap_or(false)
        })
        .unwrap_or(false);
    runtime.set_resize_border_installed(installed);

    // M6：窗口样式补成"标准可缩放窗口"（WS_CAPTION 等）。
    //
    // 必须在 install_hittest **之后**：改样式会触发 WM_NCCALCSIZE/WM_SIZE，
    // 那时窗口过程已经挂上，客户区与最大化状态才会按我们的口径重算一遍。
    let style = cx
        .update_window(window, |_, window, _| {
            hwnd_of(window)
                .and_then(bosun_win::window_chrome::install_system_style)
                .map(style_json)
        })
        .unwrap_or(None);
    runtime.set_window_style(style);

    // 真实设置窗口与调试接口都修改同一个 RootView，订阅随窗口存活。
    let _environment = observe_environment(cx, window, runtime.clone());
    refresh_metrics(cx, window, &runtime);

    start_caption_poll(cx, window, runtime.clone());
    register_close_fade(cx, window);
    let native_file_drop = install_native_file_drop(cx, window);
    let _ = run_root(cx, window, |root, _, _| root.set_native_file_drop_installed(native_file_drop.is_some()));
    let mut probe_drop_sources: Option<std::sync::Arc<bosun_win::drag_drop::DropSources>> = None;

    // 把刚装好的窗口样式和壁纸采样应用到标题栏。
    let _ = run_root(cx, window, |_root, _window, cx| cx.notify());

    // 用户点窗口关闭按钮时不走 quit 命令，所以收尾挂在这里：右键菜单的 COM 对象与宿主
    // 窗口必须在进程退出前释放 —— 第三方 IContextMenu 在退出路径上 Release 会阻塞
    // 几十秒（self-test 实测 45s 不退出）。Subscription 要一直活着，卸载即失效。
    let _menu_cleanup = cx.update(|app| {
        app.on_app_quit(|_| async {
            bosun_win::context_menu::close();
        })
    });

    while let Some(command) = commands.next().await {
        match command {
            UiCommand::BrowserDownload { request, deadline, reply } => {
                use bosun_app::native_download::{Reply, Request, Status};
                use bosun_ui::{BrowserOffer, TicketState};
                let response = if std::time::Instant::now() >= deadline {
                    Reply::new(Status::Unavailable)
                } else {
                    match request {
                        Request::OfferLink { url, offer_id, .. } => {
                            match run_root(cx, window, |root, window, cx| {
                                root.offer_browser_download(&url, offer_id.as_deref(), window, cx)
                            }) {
                                Ok(BrowserOffer::Offered { ticket }) => Reply::offered(ticket),
                                Ok(BrowserOffer::Accepted) => Reply::new(Status::Accepted),
                                Ok(BrowserOffer::Declined) => Reply::new(Status::Declined),
                                Ok(BrowserOffer::Expired) => Reply::new(Status::Expired),
                                Ok(BrowserOffer::AlreadyQueued) => Reply::new(Status::AlreadyQueued),
                                Ok(BrowserOffer::Busy) => Reply::new(Status::Busy),
                                Ok(BrowserOffer::Disabled) => Reply::new(Status::Disabled),
                                Ok(BrowserOffer::Invalid) => Reply::new(Status::Invalid),
                                Ok(BrowserOffer::Unavailable) | Err(_) => Reply::new(Status::Unavailable),
                            }
                        }
                        Request::PollDownload { ticket, .. } => {
                            match run_root(cx, window, |root, _, cx| {
                                root.poll_browser_download(&ticket, cx)
                            }) {
                                Ok(TicketState::Pending) => Reply::new(Status::Pending),
                                Ok(TicketState::Accepted) => Reply::new(Status::Accepted),
                                Ok(TicketState::Declined) => Reply::new(Status::Declined),
                                Ok(TicketState::Expired) => Reply::new(Status::Expired),
                                Ok(TicketState::Unknown) | Err(_) => Reply::new(Status::Unknown),
                            }
                        }
                        Request::WithdrawDownload { ticket, .. } => {
                            match run_root(cx, window, |root, _, cx| {
                                root.withdraw_browser_download(&ticket, cx)
                            }) {
                                Ok(TicketState::Accepted) => Reply::new(Status::Accepted),
                                Ok(TicketState::Pending) | Ok(TicketState::Declined) => {
                                    Reply::new(Status::Declined)
                                }
                                Ok(TicketState::Expired) => Reply::new(Status::Expired),
                                Ok(TicketState::Unknown) | Err(_) => Reply::new(Status::Unknown),
                            }
                        }
                    }
                };
                let _ = reply.send(response);
            }
            UiCommand::State { respond } => {
                refresh_metrics(cx, window, &runtime);
                if let Ok(metrics) = run_root(cx, window, |root, _window, _cx| root.panel_metrics()) {
                    runtime.set_panel(metrics);
                }
                if let Ok(summary) =
                    run_root(cx, window, |root, _window, _cx| root.layout_summary())
                {
                    runtime.set_layout_summary(summary);
                }
                // 左栏与页签类型的快照与 layoutSummary 同一次落地：脚本读到的
                // state.leftView / tabKinds / drives 不会比外壳状态晚一帧。
                if let Ok(left) = run_root(cx, window, |root, _window, _cx| root.left_state()) {
                    runtime.set_left_state(left);
                }
                // toast 与界面同源：2800ms 的定时器一摘掉它，这里立刻读到 null。
                if let Ok(toast) = run_root(cx, window, |root, _window, _cx| root.toast_json()) {
                    runtime.set_toast(toast);
                }
                // P3 的侧栏/窗口观感快照：state.sidebar / widthReady / captionHover 走这里。
                if let Ok(shell) = run_root(cx, window, |root, window, cx| {
                    let mut shell = root.shell_state();
                    shell["downloads"] = root.download_state(cx);
                    shell["batchRename"] = root.batch_rename_probe(window, cx);
                    shell["envVars"] = root.env_vars_probe(cx);
                shell["envConfirm"] = root.env_confirm_probe();
                shell["hash"] = root.hash_probe();
                    if let Some(menu) = shell["fileMenu"].as_object_mut() {
                        let state = root.file_menu_material_state(cx);
                        menu.insert("material".into(), json!(state.map(|s| s.0)));
                        menu.insert("nativeMicaState".into(), json!(state.and_then(|s| s.1)));
                    }
                    shell
                }) {
                    runtime.set_shell_state(shell);
                }
                // M5a：设置窗口状态与设置快照同一次落地（state.settingsOpen / settingsPage / settings）。
                if let Ok(settings) =
                    run_root(cx, window, |root, _window, _cx| root.settings_state())
                {
                    runtime.set_settings_state(settings);
                }
                let _ =
                    respond.send(json!({ "ok": true, "state": runtime.snapshot() }).to_string());
            }
            UiCommand::Resize {
                width,
                height,
                respond,
            } => {
                let _ = cx.update_window(window, |_, window, _| {
                    window.resize(size(px(width), px(height)));
                });
                // SetWindowPos 由 GPUI 在 executor 上异步执行；这里只回报请求值，
                // 真实几何由随后的 state 命令读（脚本本来也是 resize 后立刻 state）。
                let _ = respond
                    .send(json!({ "ok": true, "width": width, "height": height }).to_string());
            }
            UiCommand::Shot {
                path,
                alpha,
                settings_window,
                dropdown,
                file_menu,
                menu_material,
                env_confirm,
                hash_panel,
                stash_panel,
                respond,
            } => {
                if hash_panel || stash_panel {
                    let panel = run_root(cx, window, |root, _, cx| {
                        if stash_panel { root.stash_panel_hwnd(cx) } else { root.hash_panel_hwnd(cx) }
                    });
                    let reply = match panel {
                        Ok(Some(hwnd)) => capture_result(bosun_win::capture::capture_window_png(hwnd, &path, alpha), &path),
                        _ => error_json(if stash_panel { "暂存栏浮窗未打开" } else { "哈希面板未打开" }),
                    };
                    let _ = respond.send(reply);
                    continue;
                }
                if env_confirm {
                    let reply = match run_root(cx, window, |root, _, cx| root.env_confirm_hwnd(cx)) {
                        Ok(Some(hwnd)) => capture_result(bosun_win::capture::capture_window_png(hwnd, &path, alpha), &path),
                        _ => error_json("环境变量确认弹窗未打开"),
                    };
                    let _ = respond.send(reply);
                    continue;
                }
                if menu_material {
                    let reply = match run_root(cx, window, |root, _, cx| root.file_menu_material_window(cx)) {
                        Ok(Some(hwnd)) => capture_result(bosun_win::capture::capture_window_png(hwnd, &path, alpha), &path),
                        _ => error_json("菜单材质窗口未打开"),
                    };
                    let _ = respond.send(reply);
                    continue;
                }
                let target = if dropdown {
                    probe_window(cx, window, true).and_then(|settings| {
                        cx.update_window(settings, |view, _, app| {
                            view.downcast::<bosun_ui::SettingsWindow>().ok()
                                .and_then(|ui| ui.read(app).dropdown_window_handle())
                        }).map_err(|err| err.to_string())?.ok_or_else(|| "下拉菜单未打开".to_string())
                    })
                } else if file_menu {
                    probe_file_menu(cx, window)
                } else {
                    probe_window(cx, window, settings_window)
                };
                let reply = match target {
                    Ok(target) => capture(cx, target, &path, alpha),
                    Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Navigate { target, respond } => {
                let started = Instant::now();
                let reply =
                    match run_root(cx, window, |root, _window, cx| root.probe_navigate(&target, cx))
                    {
                        Ok(Ok(mut value)) => {
                            value["navigateRoundtripMs"] =
                                json!(started.elapsed().as_millis() as u64);
                            result_json(value)
                        }
                        Ok(Err(err)) | Err(err) => error_json(err),
                    };
                let _ = respond.send(reply);
            }
            UiCommand::Select { index, respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_select(index, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::SelectByExt { ext, respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_select_by_ext(&ext, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::ViewMode { mode, respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_view_mode(&mode, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Band { region, respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_band(&region, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::ClearRegion { region, respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_clear_region(&region, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Scroll {
                angle,
                rows,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_scroll(angle, rows, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Scrollbar {
                action,
                y,
                dy,
                direction,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_scrollbar(&action, y, dy, direction, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Zoom {
                delta,
                level,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_zoom(delta, level, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Key {
                key,
                modifier,
                settings_window,
                respond,
            } => {
                if settings_window {
                    let reply = (|| {
                        let settings = probe_window(cx, window, true)?;
                        let target = cx.update_window(settings, |view, _, app| {
                            view.downcast::<bosun_ui::SettingsWindow>().ok()
                                .and_then(|ui| ui.read(app).dropdown_window_handle())
                                .unwrap_or(settings)
                        }).map_err(|err| err.to_string())?;
                        let stroke = bosun_ui::root::probe_keystroke(&key, &modifier);
                        cx.update_window(target, |_, window, app| window.dispatch_keystroke(stroke, app))
                            .map_err(|err| err.to_string())
                    })();
                    let _ = respond.send(match reply {
                        Ok(handled) => result_json(json!({ "handled": handled })),
                        Err(err) => error_json(err),
                    });
                    continue;
                }
                let reply = match cx.update_window(window, |view, window, app| {
                    let root = view.downcast::<RootView>().map_err(|_| "root view is gone".to_string())?;
                    if root.read(app).language_picker_open() {
                        let stroke = bosun_ui::root::probe_keystroke(&key, &modifier);
                        let handled = window.dispatch_keystroke(stroke, app);
                        return Ok(json!({"handled": handled, "languagePicker": root.read(app).language_picker_open()}));
                    }
                    root.update(app, |root, cx| root.probe_key(&key, &modifier, window, cx))
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) => error_json(err),
                    Err(err) => error_json(err.to_string()),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Sort {
                key,
                descending,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_sort(&key, descending, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Filter { text, respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_filter(&text, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::IconProbe {
                path,
                size,
                respond,
            } => {
                // 这里同步等一次 Shell（单张图约 10–50 ms）。探针本身就是"同步问一句"，
                // 放进后台线程反而要把结果再绕一圈回主线程；列表路径走的是异步线程池。
                let started = Instant::now();
                let pixels = size.unwrap_or_else(|| {
                    let scale = runtime.dpi_scale();
                    ((64.0 * scale).round().max(1.0)) as u32
                });
                let reply = match bosun_win::shell_icons::probe_path(&path, pixels) {
                    Ok(bitmap) => result_json(json!({
                        "ok": true,
                        "path": path,
                        "width": bitmap.width,
                        "height": bitmap.height,
                        "kind": bitmap.kind.as_str(),
                        "bytes": bitmap.bytes(),
                        "pixels": pixels,
                        "ms": started.elapsed().as_millis() as u64,
                    })),
                    Err(err) => json!({
                        "ok": false,
                        "path": path,
                        "error": err,
                        "pixels": pixels,
                        "ms": started.elapsed().as_millis() as u64,
                    })
                    .to_string(),
                };
                let _ = respond.send(reply);
            }
            UiCommand::ContextMenu {
                action,
                target,
                shift,
                id,
                respond,
            } => {
                let reply = if action == "popup" {
                    match run_root(cx, window, |root, _, cx| root.probe_popup(&target, cx)) {
                        Ok(Ok(value)) => result_json(value),
                        Ok(Err(err)) | Err(err) => error_json(err),
                    }
                } else {
                    context_menu_command(cx, window, &action, &target, shift, id, &runtime)
                };
                let _ = respond.send(reply);
            }
            UiCommand::DragSourceProbe { selected, respond } => {
                let reply = match run_root(cx, window, |root, _window, _cx| {
                    root.probe_drag_source(&selected)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::DropTargetProbe {
                sources,
                target,
                effect,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_drop_target(&sources, &target, &effect, cx)
                }) {
                    Ok(Ok((value, ms))) => {
                        runtime.record_drop_probe(ms);
                        result_json(value)
                    }
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::DropHover {
                row,
                effect,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_drop_hover(row, effect.as_deref(), cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Layout {
                action,
                target,
                value,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_layout(&action, &target, value, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Shell {
                action,
                target,
                value,
                view,
                x,
                y,
                respond,
            } => {
                let reply = match action.as_str() {
                    // 命中测试、探针点击与关闭都必须在窗口线程上做（SendMessage / PostMessage）。
                    "hittest" | "window" => {
                        let handle = if target.eq_ignore_ascii_case("fileMenu") {
                            probe_file_menu(cx, window)
                        } else {
                            Ok(window)
                        };
                        match handle {
                            Ok(handle) if action == "window" => shell_window(cx, handle),
                            Ok(handle) => shell_hittest(cx, handle, x.unwrap_or(0), y.unwrap_or(0)),
                            Err(err) => error_json(err),
                        }
                    }
                    "captionclick" => shell_caption_click(cx, window, &target),
                    "style" => shell_style(cx, window, &runtime),
                    "close" => shell_close(cx, window),
                    _ => match run_root(cx, window, |root, _window, cx| {
                        root.probe_shell(&action, &target, value, view.as_deref(), cx)
                    }) {
                        Ok(Ok(value)) => result_json(value),
                        Ok(Err(err)) | Err(err) => error_json(err),
                    },
                };
                let _ = respond.send(reply);
            }
            UiCommand::Palette {
                action,
                mode,
                text,
                index,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.probe_palette(
                        &action,
                        mode.as_deref(),
                        text.as_deref(),
                        index,
                        window,
                        cx,
                    )
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Nav {
                action,
                view,
                path,
                target,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_nav(
                        &action,
                        view.as_deref(),
                        path.as_deref(),
                        target.as_deref(),
                        cx,
                    )
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Recycle {
                action,
                index,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_recycle(&action, index, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::BatchRename { paths, find, replace, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    let paths = if paths.is_empty() {
                        match root.probe_menu_request("selection", false)?.target {
                            MenuTarget::Selection(paths) => paths,
                            MenuTarget::Background(_) => {
                                return Err("请先选中两个以上项目".to_string())
                            }
                        }
                    } else {
                        paths.clone()
                    };
                    let count = paths.len();
                    root.open_batch_rename(paths, window, cx)?;
                    root.probe_batch_inputs(find.as_deref(), replace.as_deref(), cx)?;
                    Ok::<_, String>(json!({ "opened": true, "count": count }))
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::CompareOpen { paths, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    let paths = if paths.is_empty() {
                        match root.probe_menu_request("selection", false)?.target {
                            MenuTarget::Selection(paths) => paths,
                            MenuTarget::Background(_) => {
                                return Err("请先选中要比较的项目".to_string())
                            }
                        }
                    } else {
                        paths.clone()
                    };
                    let count = paths.len();
                    root.open_compare(paths, window, cx)?;
                    Ok::<_, String>(json!({ "opened": true, "count": count }))
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::BatchApply { respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_batch_apply(cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvOpen { scope, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    let scope = match scope.as_str() {
                        "user" => bosun_win::env_vars::Scope::User,
                        "system" => bosun_win::env_vars::Scope::System,
                        other => return Err(format!("未知作用域：{other}")),
                    };
                    root.open_env_vars(scope, window, cx);
                    Ok::<_, String>(json!({ "opened": true }))
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvSave { respond } => {
                let reply = match run_root(cx, window, |root, window, cx| root.probe_env_save(window, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::HashOpen { respond } => {
                let reply = match run_root(cx, window, |root, window, cx| root.probe_hash_open(window, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::HashClose { respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_hash_close(cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::HashShift { value, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_hash_shift(value, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvList { action, name, index, value, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.probe_env_list(
                        &action,
                        name.as_deref(),
                        index,
                        value.as_deref(),
                        window,
                        cx,
                    )
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvAskDelete { name, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| root.probe_env_ask_delete(&name, window, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvConfirmFinish { confirmed, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_env_confirm_finish(confirmed, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvConfirmCancel { respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_env_confirm_cancel(cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvConfirmAccept { respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_env_confirm_accept(cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvConfirmDelete { name, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_env_confirm_delete(&name, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvSandbox { enabled, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_env_sandbox(enabled, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvConfirm { name, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| root.probe_env_confirm(&name, window, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvSelect { name, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_env_select(&name, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::EnvDraft { new, name, value, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| {
                    root.probe_env_draft(new, name.as_deref(), value.as_deref(), cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::BatchInput { find, replace, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| {
                    root.probe_batch_inputs(find.as_deref(), replace.as_deref(), cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::BatchOptions { regex, all, sensitive, scope, case, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| {
                    root.probe_batch_options(regex, all, sensitive, scope.as_deref(), case.as_deref(), cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::BatchRules { open, respond } => {
                let reply = match run_root(cx, window, |root, _, cx| root.probe_batch_rules(open, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Paste { respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| root.probe_paste(cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::BandDragProbe {
                from,
                steps,
                step_px,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_band_drag((from[0], from[1]), steps, step_px, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::SplitterHover { applied, respond } => {
                // 静态开关已经写好，这一帧只需要重新画一次（WGC 截图会拿到新配色）。
                let redrawn = cx
                    .update_window(window, |_, window, _| {
                        window.refresh();
                    })
                    .is_ok();
                let _ = respond.send(
                    json!({ "ok": true, "splitterHover": applied, "redrawn": redrawn })
                        .to_string(),
                );
            }
            UiCommand::Hover { row, stash_position, window_position, respond } => {
                if let Some([x, y]) = stash_position.or(window_position) {
                    let target = if stash_position.is_some() {
                        run_root(cx, window, |root, _, _| root.stash_panel_handle())
                    } else {
                        Ok(Some(window))
                    };
                    let reply = match target {
                        Ok(Some(target)) => cx.update_window(target, |_, window, app| {
                            window.dispatch_event(gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                                position: gpui::point(px(x), px(y)), ..Default::default()
                            }), app);
                            result_json(json!({ "dispatched": true }))
                        }).unwrap_or_else(|error| error_json(error.to_string())),
                        _ => error_json("暂存栏浮窗未打开"),
                    };
                    let _ = respond.send(reply);
                    continue;
                }
                let reply = match run_root(cx, window, |root, _window, cx| root.probe_hover(row, cx)) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Toast {
                text,
                kind,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_toast(&text, &kind, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::FocusPane { pane, respond } => {
                let reply = match run_root(cx, window, |root, _window, cx| {
                    root.probe_focus_pane(&pane, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::ClickProbe {
                window_relative,
                settings_window,
                stash_panel,
                phase,
                right,
            middle,
                wheel_y,
                drag,
                file_drop,
                x,
                y,
                double,
                ctrl,
                shift,
                respond,
            } => {
                if let (Some(feedback), Some(file_drop), false) =
                    (native_file_drop.as_ref(), file_drop.as_ref(), settings_window || stash_panel)
                {
                    use drag_drop::{DropModifiers, DropSources};
                    let started = std::time::Instant::now();
                    let scale = cx.update_window(window, |_, window, _| window.scale_factor()).unwrap_or(1.);
                    let client = [(x * scale).round() as i32, (y * scale).round() as i32];
                    let modifiers = DropModifiers { control: ctrl, shift };
                    let event = match file_drop {
                        FileDropProbe::Enter { paths } => {
                            let paths = paths.iter().map(|path| path.to_string_lossy().into_owned()).collect();
                            let sources = std::sync::Arc::new(DropSources::new(paths));
                            probe_drop_sources = Some(sources.clone());
                            Some(NativeFileDrop::Hover { sources, client, modifiers })
                        }
                        FileDropProbe::Move => probe_drop_sources.clone()
                            .map(|sources| NativeFileDrop::Hover { sources, client, modifiers }),
                        FileDropProbe::Drop => probe_drop_sources.take()
                            .map(|sources| NativeFileDrop::Submit { sources, client, modifiers }),
                        FileDropProbe::Exit => {
                            probe_drop_sources = None;
                            Some(NativeFileDrop::Exit)
                        }
                    };
                    let accepted = event.is_some_and(|event| dispatch_file_drop(cx, window, feedback, event));
                    let handler_micros = started.elapsed().as_micros() as u64;
                    let _ = respond.send(result_json(json!({
                        "dispatched": true,
                        "accepted": accepted,
                        "native": true,
                        "overlayVisible": feedback.borrow().visible(),
                        "overlayInterceptsPoint": feedback.borrow().intercepts_point(client),
                        "handlerMicros": handler_micros,
                    })));
                    continue;
                }
                if window_relative || settings_window || stash_panel || file_drop.is_some() || phase != ClickPhase::Click {
                    let target = if stash_panel {
                        run_root(cx, window, |root, _, _| root.stash_panel_handle())
                            .and_then(|handle| handle.ok_or_else(|| "暂存栏浮窗未打开".to_string()))
                    } else {
                        probe_window(cx, window, settings_window)
                    };
                    let target = match target {
                        Ok(target) => target,
                        Err(err) => {
                            let _ = respond.send(error_json(err));
                            continue;
                        }
                    };
                    // 直接交给 GPUI 做命中测试，验证浮层遮挡，不移动系统鼠标。
                    let reply = cx.update_window(target, |_, window, app| {
                        use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px};
                        let position = point(px(x), px(y));
                        if let Some(file_drop) = file_drop {
                            use gpui::{ExternalPaths, FileDropEvent};
                            let event = match file_drop {
                                FileDropProbe::Enter { paths } => FileDropEvent::Entered {
                                    position,
                                    paths: ExternalPaths(paths.into_iter().collect()),
                                },
                                FileDropProbe::Move => FileDropEvent::Pending { position },
                                FileDropProbe::Drop => FileDropEvent::Submit { position },
                                FileDropProbe::Exit => FileDropEvent::Exited,
                            };
                            window.dispatch_event(PlatformInput::FileDrop(event), app);
                            return;
                        }
                        let button = if middle { MouseButton::Middle } else if right { MouseButton::Right } else { MouseButton::Left };
                        let modifiers = gpui::Modifiers {control:ctrl, shift, ..Default::default()};
                        if let Some(y) = wheel_y {
                            window.dispatch_event(PlatformInput::Scroll(gpui::ScrollEvent {
                                position, modifiers,
                                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(y))),
                                ..Default::default()
                            }), app);
                            return;
                        }
                        for click_count in 1..=if double {2} else {1} {
                            if phase != ClickPhase::Up {
                                window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                                    button, position, modifiers, click_count, first_mouse:false,
                                }), app);
                            }
                            let mut release = position;
                            for &[x, y] in drag.as_deref().unwrap_or_default() {
                                release = point(px(x), px(y));
                                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent {
                                    position: release, modifiers, pressed_button: Some(button),
                                }), app);
                            }
                            if phase != ClickPhase::Down {
                                window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                                    button, position: release, modifiers, click_count,
                                }), app);
                            }
                        }
                    });
                    let _ = respond.send(match reply {
                        Ok(()) => result_json(json!({"dispatched":true})),
                        Err(err) => error_json(err.to_string()),
                    });
                    continue;
                }
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.probe_click(x, y, double, ctrl, shift, window, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::DownloadClipboard { action, text, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.probe_download_clipboard(&action, text.as_deref(), window, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(error)) | Err(error) => error_json(error),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Settings {
                action,
                page,
                key,
                value,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.probe_settings(&action, page.as_deref(), key.as_deref(), value, window, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::WebProbe { focus, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    let mut value = root.probe_web(window, cx);
                    if focus {
                        // 焦点子探针失败不影响主探针：主探针的 ready/bounds 仍然可用。
                        if let Ok(extra) = root.web_focus_probe() {
                            value["focus"] = extra;
                        }
                    }
                    value
                }) {
                    Ok(value) => result_json(value),
                    Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::WebCapture { path, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.web_capture(&path, window, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::WebIdle {
                action,
                key,
                modifier,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.web_idle(&action, key.as_deref(), modifier.as_deref(), window, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::WebSelection {
                paths,
                index,
                kind,
                respond,
            } => {
                let index = if index < 0 { 0 } else { index as usize };
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.web_selection(&paths, index, kind.as_deref(), window, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::WebEval { script, respond } => {
                let reply = match run_root(cx, window, |root, window, cx| {
                    root.web_eval(&script, window, cx)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::PdfThumbProbe { path, respond } => {
                let reply = match run_root(cx, window, |root, _window, _cx| {
                    root.pdf_thumb_probe(&path)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::WebCommand {
                command,
                paths,
                respond,
            } => {
                let reply = match run_root(cx, window, |root, _window, _cx| {
                    root.web_command(&command, &paths)
                }) {
                    Ok(Ok(value)) => result_json(value),
                    Ok(Err(err)) | Err(err) => error_json(err),
                };
                let _ = respond.send(reply);
            }
            UiCommand::Quit { respond } => {
                // quit 前最后落一次会话：探针 quit 是自动化里唯一的优雅退出路径。
                let _ = run_root(cx, window, |root, _window, _cx| root.save_session());
                // 右键菜单的 COM 对象与宿主窗口要在退出前显式收回：第三方 IContextMenu 在
                // 进程退出路径上 Release 会阻塞（self-test 实测超过 45s 不退出）。
                bosun_win::context_menu::close();
                let _ = respond.send(ok_json());
                cx.update(|app| app.quit());
                break;
            }
        }
    }
}

/// 在窗口的 RootView 上跑一段主线程代码。
///
/// 三层错误都收敛成 String：窗口没了 / 视图类型不对 / 业务错误，
/// 调用方只需要把它原样作为 {"ok":false,"error":...} 回给探针。
fn probe_window(cx: &mut AsyncApp, main: AnyWindowHandle, settings: bool) -> Result<AnyWindowHandle, String> {
    if settings {
        run_root(cx, main, |root, _, _| root.settings_window_handle())?
            .ok_or_else(|| "设置窗口未打开".to_string())
    } else {
        Ok(main)
    }
}

fn probe_file_menu(cx: &mut AsyncApp, main: AnyWindowHandle) -> Result<AnyWindowHandle, String> {
    run_root(cx, main, |root, _, _| root.file_menu_window_handle())?
        .ok_or_else(|| "右键菜单未打开".to_string())
}

fn install_native_file_drop(cx: &mut AsyncApp, window: AnyWindowHandle) -> Option<Rc<RefCell<DropFeedbackWindows>>> {
    let hwnd = cx.update_window(window, |_, window, _| hwnd_of(window)).ok()??;
    let result = (|| {
        let feedback = Rc::new(RefCell::new(DropFeedbackWindows::new(hwnd)?));
        let scroll_overlay = Rc::downgrade(&feedback);
        let scroll_app = cx.clone();
        feedback.borrow_mut().on_autoscroll(bosun_ui::file_panel::AUTO_SCROLL_FRAME_MS as u32, move |elapsed| {
            let Some(overlay) = scroll_overlay.upgrade() else { return; };
            if let Ok((visual, can_scroll)) = run_root(&mut scroll_app.clone(), window, |root, window, cx| {
                root.file_drop_scroll_tick(elapsed, cx);
                (root.native_drop_feedback(window.scale_factor()), root.file_drop_can_scroll())
            }) {
                update_drop_feedback(&overlay, visual, can_scroll);
            }
        });
        let app = cx.clone();
        let overlay = feedback.clone();
        drag_drop::install_file_drop_target(hwnd, move |event| {
            dispatch_file_drop(&mut app.clone(), window, &overlay, event)
        })?;
        Ok::<_, windows::core::Error>(feedback)
    })();
    match result {
        Ok(feedback) => Some(feedback),
        Err(error) => {
            eprintln!("[bosun] native file drop target: {error}");
            None
        }
    }
}

fn dispatch_file_drop(
    app: &mut AsyncApp,
    handle: AnyWindowHandle,
    overlay: &RefCell<DropFeedbackWindows>,
    event: NativeFileDrop,
) -> bool {
    if !matches!(&event, NativeFileDrop::Hover { .. }) {
        // Hide immediately on release or escape, even if GPUI is busy.
        update_drop_feedback(overlay, None, false);
    }
    let outcome = run_root(app, handle, |root, window, cx| {
        let accepted = root.native_file_drop(event, window, cx);
        (accepted, root.native_drop_feedback(window.scale_factor()), root.file_drop_can_scroll())
    });
    let Ok((accepted, visual, can_scroll)) = outcome else { return false; };
    update_drop_feedback(overlay, visual, can_scroll);
    accepted
}

fn update_drop_feedback(overlay: &RefCell<DropFeedbackWindows>, visual: Option<DropFeedback>, can_scroll: bool) {
    let mut overlay = overlay.borrow_mut();
    overlay.set_autoscroll(can_scroll);
    if let Some(visual) = visual {
        if overlay.show(visual).is_err() {
            overlay.hide();
        }
    } else {
        overlay.hide();
    }
}

fn run_root<R>(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    f: impl FnOnce(&mut RootView, &mut Window, &mut Context<RootView>) -> R,
) -> Result<R, String> {
    match cx.update_window(window, |view, window, app| {
        let Ok(root) = view.downcast::<RootView>() else {
            return Err("root view is gone".to_string());
        };
        Ok(root.update(app, |root, cx| f(root, window, cx)))
    }) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(err),
        Err(err) => Err(format!("window is gone: {err}")),
    }
}

fn capture(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    path: &std::path::Path,
    alpha: bool,
) -> String {
    let result = cx.update_window(window, |_, window, _| {
        let Some(hwnd) = hwnd_of(window) else {
            return Err("window has no HWND".to_string());
        };
        bosun_win::capture::capture_window_png(hwnd, path, alpha)
    });

    match result {
        Ok(result) => capture_result(result, path),
        Err(err) => error_json(format!("window is gone: {err}")),
    }
}

fn capture_result(result: Result<bosun_win::capture::Capture, String>, path: &std::path::Path) -> String {
    match result {
        Ok(capture) => json!({
            "ok": true,
            "path": path.display().to_string(),
            "width": capture.width,
            "height": capture.height,
            // 验收时据此判断像素来自 WGC 窗口合成表面还是 PrintWindow 降级。
            "source": capture.source.as_str(),
        })
        .to_string(),
        Err(err) => error_json(format!("capture failed: {err}")),
    }
}

/// 右键菜单命令（原生 IContextMenu）。
///
/// 分成三段：**取数据**（App 借用内）→ **调 Shell**（借用外）→ **回写刷新**（借用内）。
/// 中间的 TrackPopupMenuEx / InvokeCommand 会跑消息循环（属性对话框甚至有自己的模态循环），
/// 调用期间不能还握着 AppCell 的借用：那样 GPUI 自己的窗口消息会被直接丢掉。
fn context_menu_command(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    action: &str,
    target: &str,
    shift: bool,
    id: Option<u32>,
    runtime: &RuntimeState,
) -> String {
    match action {
        "query" => {
            let request = match run_root(cx, window, |root, _window, _cx| {
                root.probe_menu_request(target, shift)
            }) {
                Ok(Ok(request)) => request,
                Ok(Err(err)) | Err(err) => return error_json(err),
            };
            let started = Instant::now();
            let summary = match &request.target {
                MenuTarget::Selection(paths) => {
                    bosun_win::context_menu::query_selection(paths, request.shift)
                }
                MenuTarget::Background(dir) => {
                    bosun_win::context_menu::query_background(dir, request.shift)
                }
            };
            let summary = match summary {
                Ok(summary) => summary,
                Err(err) => return error_json(err),
            };
            runtime.set_context_menu_items(summary.items.len());
            let items: Vec<Value> = summary
                .items
                .iter()
                .map(|item| {
                    json!({
                        "id": item.id,
                        "text": item.text,
                        "image": item.image,
                        "separatorBefore": item.separator_before,
                        "default": item.default,
                        "enabled": item.enabled,
                        "submenu": item.submenu,
                        "checked": item.checked,
                    })
                })
                .collect();
            result_json(json!({
                "target": target,
                "shift": request.shift,
                "extended": summary.extended,
                "count": summary.items.len(),
                "items": items,
                // 探针用来证明菜单真的跑在 STA，并且拿到的是哪一级 IContextMenu。
                "apartment": summary.apartment.as_str(),
                "handler": summary.level.as_str(),
                "queryMs": summary.ms,
                "ms": started.elapsed().as_millis() as u64,
            }))
        }
        "show" => {
            let request = match run_root(cx, window, |root, _window, _cx| {
                root.probe_menu_request(target, shift)
            }) {
                Ok(Ok(request)) => request,
                Ok(Err(err)) | Err(err) => return error_json(err),
            };
            let started = Instant::now();
            let outcome = match &request.target {
                MenuTarget::Selection(paths) => {
                    bosun_win::context_menu::show_selection(paths, request.shift, None)
                }
                MenuTarget::Background(dir) => {
                    bosun_win::context_menu::show_background(dir, request.shift, None)
                }
            };
            let command = match outcome {
                Ok(command) => command,
                Err(err) => return error_json(err),
            };
            // 真的执行了命令才重新枚举：取消菜单时文件系统没动。
            if command.is_some() {
                let _ = run_root(cx, window, |root, _window, cx| root.after_menu(cx));
            }
            result_json(json!({
                "target": target,
                "shown": true,
                "command": command,
                "ms": started.elapsed().as_millis() as u64,
            }))
        }
        "invoke" => {
            let Some(id) = id else {
                return error_json("contextMenu invoke needs id");
            };
            let started = Instant::now();
            if let Err(err) = bosun_win::context_menu::invoke_queried(id) {
                return error_json(err);
            }
            let _ = run_root(cx, window, |root, _window, cx| root.after_menu(cx));
            let ms = started.elapsed().as_millis() as u64;
            runtime.set_last_invoke_ms(ms);
            result_json(json!({ "invoked": id, "ms": ms }))
        }
        "verb" => {
            let Some(id) = id else {
                return error_json("contextMenu verb needs id");
            };
            match bosun_win::context_menu::item_verb(id) {
                Ok(verb) => result_json(json!({ "id": id, "verb": verb })),
                Err(err) => error_json(err),
            }
        }
        other => error_json(format!(
            "contextMenu action must be query|show|invoke|verb, got {other}"
        )),
    }
}

fn observe_environment(
    cx: &mut AsyncApp,
    handle: AnyWindowHandle,
    runtime: std::sync::Arc<RuntimeState>,
) -> Option<gpui::Subscription> {
    cx.update_window(handle, |view, window, app| {
        let root = view.downcast::<RootView>().ok()?;
        let hwnd = hwnd_of(window)?;
        let mut previous = None;
        let mut apply = move |root: Entity<RootView>, window: &mut Window, app: &mut gpui::App| {
            let view = root.read(app);
            let settings = view.settings();
            let dark = view.dark_for_window(window);
            let requested = view.requested_backdrop();
            let profile = match requested {
                Backdrop::Solid => settings.backdrop_profile(dark),
                _ => bosun_core::settings::backdrop_profile(requested == Backdrop::Mica, dark),
            };
            let tint = requested != Backdrop::Glow && settings.bool_value(profile.wallpaper_tint);
            let opacity_offset = if requested == Backdrop::Glow { 0 } else { settings.int_value(profile.panel_opacity_offset) };
            let next = (requested, dark, tint, opacity_offset);
            if previous == Some(next) {
                return;
            }
            let material_changed = previous.map(|(old, _, _, _)| old) != Some(requested);
            if previous.map(|(_, old, _, _)| old) != Some(dark) {
                bosun_win::mica::set_dark(hwnd, dark);
            }
            previous = Some(next);
            let alpha = if tint {
                runtime.wallpaper()
                    .and_then(|sample| sample.get("surfaceAlpha").and_then(Value::as_f64))
                    .map(|value| value as f32)
            } else {
                None
            };
            let alpha = alpha.unwrap_or(bosun_win::wallpaper::ALPHA_UNKNOWN);
            bosun_ui::theme::set_surface_alpha(alpha + opacity_offset as f32 / 100.0);
            runtime.set_wallpaper_tint(tint);
            if material_changed {
                // 主窗口自己画底图（26H2 的进程内模糊壁纸），菜单/弹窗仍走 `apply`。
                let actual = requested.apply_frosted(window, hwnd);
                runtime.set_backdrop(requested, actual);
                runtime.set_window_style(bosun_win::window_chrome::style_snapshot(hwnd).map(style_json));
                root.update(app, |root, cx| root.set_material(actual, cx));
            }
            window.refresh();
            app.refresh_windows();
        };
        apply(root.clone(), window, app);
        Some(window.observe(&root, app, apply))
    }).ok().flatten()
}

/// P3：启动时采样壁纸亮度 → surfaceAlpha。
///
/// 失败（纯色壁纸 / 解码不了 / SPI 拒绝）时回落 0.50，并把 `source: "unknown"` 写进
/// state：这样「0.5 是默认值」和「采样成功但恰好 0.5」在断言里分得开。
fn sample_wallpaper(runtime: &RuntimeState) {
    let sample = bosun_win::wallpaper::sample();
    let (alpha, wallpaper) = match &sample {
        Some(sample) => (
            sample.surface_alpha,
            json!({
                "path": sample.path,
                "luminance": sample.luminance,
                "surfaceAlpha": sample.surface_alpha,
                "source": sample.source,
            }),
        ),
        None => (
            bosun_win::wallpaper::ALPHA_UNKNOWN,
            json!({
                "path": Value::Null,
                "luminance": Value::Null,
                "surfaceAlpha": bosun_win::wallpaper::ALPHA_UNKNOWN,
                "source": "unknown",
            }),
        ),
    };
    bosun_ui::theme::set_surface_alpha(alpha);
    eprintln!("[bosun] wallpaper: {wallpaper}");
    runtime.set_wallpaper(wallpaper);
}

/// P3：caption 悬停的 60ms 采样循环。
///
/// 为什么只能轮询：caption 按钮在 NC 区，GPUI 的 enter/leave 与元素级 hover 都不会触发
/// （见 titlebar 模块头）。采样本身是一条 GetCursorPos + WindowFromPoint，成本可以忽略；
/// 60ms 的间隔足以跟上人手移动，也不会让空转的窗口一直唤醒 CPU。
fn start_caption_poll(
    cx: &mut AsyncApp,
    window: AnyWindowHandle,
    runtime: std::sync::Arc<RuntimeState>,
) {
    cx.spawn(async move |cx: &mut AsyncApp| loop {
        let sampled = cx.update_window(window, |_, window, _| {
            hwnd_of(window).and_then(bosun_win::window_chrome::caption_hover)
        });
        let sampled = match sampled {
            Ok(value) => value,
            // 窗口没了：循环自己退出，不要留一条永远失败的采样。
            Err(_) => break,
        };
        runtime.record_caption_poll();
        let _ = run_root(cx, window, |root, _window, cx| {
            root.set_caption_hover(sampled, cx)
        });
        cx.background_executor()
            .timer(Duration::from_millis(bosun_ui::theme::CAPTION_POLL_MS))
            .await;
    })
    .detach();
}

/// P3：关闭过渡（Qt 的 130ms 淡出）。
///
/// 做法：首次 close 被 `on_window_should_close` 拦下（返回 false），起一个 16ms 的淡出循环；
/// 淡完再投一次 WM_CLOSE，这次放行。
///
/// 为什么用 **Entity** 而不是 `AnyWindowHandle::update`：窗口关闭消息是在平台消息循环里
/// 派发的，此刻窗口可能正被 `update_window_erased` 从 map 里取出（实测报 `window not found`），
/// 于是这一条整段失效、窗口秒关。Entity 的 update 只碰实体表，不依赖窗口 map。
fn register_close_fade(cx: &mut AsyncApp, handle: AnyWindowHandle) {
    let _ = cx.update_window(handle, |root_view, window, cx| {
        let hwnd = hwnd_of(window);
        let entity: Option<Entity<RootView>> = root_view.downcast::<RootView>().ok();
        window.on_window_should_close(cx, move |_window, cx| {
            let Some(entity) = entity.clone() else {
                return true;
            };
            // 已在淡出 / 视图没了：放行，让窗口真的关掉。
            match entity.update(cx, |root, cx| root.begin_close(cx)) {
                Some(true) => return true,
                Some(false) => {}
                None => return false,
            }
            let duration = entity.read(cx).close_animation_duration();
            if duration.is_zero() || cx.reduce_motion() {
                return true;
            }
            let Some(hwnd) = hwnd else {
                return true;
            };
            cx.spawn(async move |cx: &mut AsyncApp| {
                let started = Instant::now();
                loop {
                    let progress = (started.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.0);
                    let _ = entity.update(cx, |root, cx| root.set_close_progress(progress, cx));
                    if progress >= 1.0 {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                }
                // 淡完再投一次 WM_CLOSE：这一次 begin_close 已返回 true，钩子放行。
                let handle = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(handle),
                        windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            })
            .detach();
            false
        });
    });
}

/// P3：读一次真实的 WM_NCHITTEST 返回值（探针断言 8 DIP 边框与 caption 优先级）。
fn shell_hittest(cx: &mut AsyncApp, window: AnyWindowHandle, x: i32, y: i32) -> String {
    let result = cx.update_window(window, |_, window, _| {
        let hwnd = hwnd_of(window)?;
        let code = bosun_win::window_chrome::hittest_probe(hwnd, x, y)?;
        Some((code, bosun_win::window_chrome::hittest_name(code)))
    });
    match result {
        Ok(Some((code, hit))) => result_json(json!({
            "x": x,
            "y": y,
            "result": code,
            "hit": hit,
        })),
        Ok(None) => error_json("hittest failed"),
        Err(err) => error_json(format!("window is gone: {err}")),
    }
}

/// M6：用真实窗口消息点一次 caption 按钮（min / max）。
///
/// 走 `WM_NCLBUTTONDOWN` + `WM_NCLBUTTONUP`（wParam = 命中码），由我们自己的窗口过程
/// 执行 `WM_SYSCOMMAND`——与用户点击同一条代码路径，只是消息由 SendMessage 送来。
/// 这正是"最大化后能不能靠点最大化还原"的可测化形式：`maximizedBefore/After` 是硬证据，
/// 不需要人眼看。close 不开放（SC_CLOSE 会真的走关闭过渡并退出进程）。
fn shell_caption_click(cx: &mut AsyncApp, window: AnyWindowHandle, target: &str) -> String {
    let part = match bosun_win::window_chrome::CaptionPart::parse(target) {
        Some(part) => part,
        None => return error_json(format!("captionClick target must be min|max, got {target}")),
    };
    let result = cx.update_window(window, |_, window, _| {
        let hwnd = hwnd_of(window)?;
        bosun_win::window_chrome::caption_click(hwnd, part)
    });
    match result {
        Ok(Some(click)) => result_json(json!({
            "part": click.part.as_str(),
            "sysCommand": click.syscommand(),
            "sysCommandCode": click.code,
            "maximizedBefore": click.maximized_before,
            "maximizedAfter": click.maximized_after,
            "maximized": bosun_win::window_chrome::is_maximized(),
        })),
        Ok(None) => error_json("captionClick refused: only min|max, and the window must exist"),
        Err(err) => error_json(format!("window is gone: {err}")),
    }
}



/// 窗口样式位 → state / 探针的 JSON。
///
/// `bosun-win` 只返回结构体（该 crate 不做序列化，与 wallpaper / drives 一致），
/// 所以"怎么写成 JSON"只在这里出现一次，`state.windowStyle` 与 `shell style` 共用。
fn style_json(report: bosun_win::window_chrome::StyleReport) -> serde_json::Value {
    json!({
        "style": format!("0x{:08X}", report.style),
        "exStyle": format!("0x{:08X}", report.ex_style),
        // 注意：`state.windowStyle` 来自只读快照，不报"这次调用有没有改样式"
        // （那个值只对 install 调用有意义，混在一起会让人以为样式没生效）。
        "flags": report.style_flags(),
        "exFlags": report.ex_style_flags(),
    })
}

/// M6：窗口侧事实（IsZoomed / 缓存的最大化 / 客户区 / DPI / 三者是否一致）。
///
/// 为什么需要它：`hittest` 只回答"窗口过程怎么说"，而这条链上有三个"最大化":
/// 系统的 `IsZoomed`、窗口过程的原子量（标题栏与 state 读它）、GPUI 的 `window.is_maximized()`。
/// 三者只要有一个不同步，"点最大化还原不回来"就会复现，而单看 `state.maximized` 看不出来。
fn shell_window(cx: &mut AsyncApp, window: AnyWindowHandle) -> String {
    let probed = cx.update_window(window, |_, window, _| {
        let hwnd = hwnd_of(window)?;
        let probe = bosun_win::window_chrome::window_probe(hwnd)?;
        Some((probe, window.is_maximized(), hwnd))
    });
    match probed {
        Ok(Some((probe, gpui_maximized, hwnd))) => result_json(json!({
            "keyboardFocus": bosun_win::host_window::has_keyboard_focus(hwnd),
            "foreground": bosun_win::host_window::is_foreground(hwnd),
            "dwmBackdrop": bosun_win::mica::backdrop_type(hwnd),
            // 26H2 起主窗口的材质由界面进程内绘制（bosun-ui/src/frost.rs），系统控制器
            // 只剩菜单在用，所以这里不再有 "materialState" 一类的控制器诊断。
            "isZoomed": probe.is_zoomed,
            "cachedMaximized": probe.cached_maximized,
            "gpuiMaximized": gpui_maximized,
            "agree": probe.is_zoomed == probe.cached_maximized && probe.is_zoomed == gpui_maximized,
            "client": { "width": probe.client_width, "height": probe.client_height },
            "clientOrigin": { "x": probe.client_x, "y": probe.client_y },
            "dpi": probe.dpi,
            // caption 按钮几何按 DPI 现算，与命中判定同一个常量（不在这里再抄一次 46/48）。
            "captionButtonWidth": (bosun_win::window_chrome::CAPTION_BUTTON_WIDTH_DIP
                * probe.dpi as f32 / 96.0).round() as i32,
            "captionButtonHeight": (bosun_win::window_chrome::TITLEBAR_HEIGHT_DIP
                * probe.dpi as f32 / 96.0).round() as i32,
        })),
        Ok(None) => error_json("window probe failed"),
        Err(err) => error_json(format!("window is gone: {err}")),
    }
}

/// M6：读当前窗口样式位（`WS_CAPTION` / `WS_MAXIMIZEBOX` / `WS_EX_NOREDIRECTIONBITMAP` …）。
///
/// 这一条是为了让"最小化/最大化有没有系统过渡、Snap Layouts 面板会不会弹"这类
/// **只能人眼确认**的问题至少有一个可读的样式前提：DWM 只给标准窗口播过渡。
fn shell_style(cx: &mut AsyncApp, window: AnyWindowHandle, runtime: &RuntimeState) -> String {
    let report = cx.update_window(window, |_, window, _| {
        hwnd_of(window).and_then(bosun_win::window_chrome::style_snapshot)
    });
    match report {
        Ok(Some(report)) => {
            runtime.set_window_style(Some(style_json(report)));
            result_json(style_json(report))
        }
        Ok(None) => error_json("style probe failed: no window handle or no style"),
        Err(err) => error_json(format!("window is gone: {err}")),
    }
}

/// P3：走真实关闭路径（等价于点 caption 关闭按钮）。
///
/// 投 WM_CLOSE 而不是直接 remove_window：这样 should_close 钩子会拦下第一次并播淡出，
/// 探针才能真正测到关闭过渡，而不是绕过它。
fn shell_close(cx: &mut AsyncApp, window: AnyWindowHandle) -> String {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

    let posted = cx
        .update_window(window, |_, window, _| {
            let Some(hwnd) = hwnd_of(window) else {
                return false;
            };
            let handle = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
            unsafe { PostMessageW(Some(handle), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
        })
        .unwrap_or(false);
    if posted {
        result_json(json!({ "closing": true }))
    } else {
        error_json("close failed")
    }
}
/// 刷新 state 依赖的几何：逻辑像素来自 GPUI，物理像素来自 GetWindowRect。
fn refresh_metrics(cx: &mut AsyncApp, window: AnyWindowHandle, runtime: &RuntimeState) {
    let _ = cx.update_window(window, |_, window, _| {
        runtime.set_dpi_scale(window.scale_factor());

        let bounds = window.bounds();
        runtime.set_logical_rect(Some(RectLogical {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
            maximized: window.is_maximized(),
        }));

        // 窗口过程自己也在 WM_SIZE 里维护同一个值；这里兜底同步一次，防止
        // SetWindowPos 改样式的那一轮没有被当成"尺寸变化"派发。
        bosun_win::window_chrome::set_maximized(window.is_maximized());

        let rect = hwnd_of(window)
            .and_then(bosun_win::gdi::window_rect)
            .map(|rect| RectPx {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            });
        runtime.set_window_rect(rect);
        // 样式位随 state 一起刷新：`state.windowStyle` 不需要单独一条探针去问。
        let style = hwnd_of(window)
            .and_then(bosun_win::window_chrome::style_snapshot)
            .map(style_json);
        runtime.set_window_style(style);
    });
}

/// 从 GPUI 的 raw window handle 里拿出 HWND。
///
/// Window::window_handle() 的名字被 GPUI 自己的 AnyWindowHandle 占用了，
/// 所以这里必须用 trait 的 UFCS 形式调用。
fn hwnd_of(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get() as isize),
        _ => None,
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// fileOpWait 的缺省等待时长。
/// 撤销要等队列把逆操作做完才回报。20s 覆盖"撤销一次 3GB 移动"这种量级；
/// 探针显式给 timeoutMs 时可以更长（上限 2 分钟）。
fn default_undo_timeout() -> u64 {
    20_000
}

fn default_wait_timeout() -> u64 {
    30_000
}

/// 探针参数 → 队列操作。参数不成形就当场拒绝，别让它变成一条"失败记录"。
///
/// createFolder 允许两种形态（与 file_ops::Op 的文档一致）：给 target 名 + 父目录，
/// 或 items 直接给完整新路径（此时 target 省略）。
fn build_file_op(
    action: &str,
    items: Vec<String>,
    target: Option<String>,
    collision: Option<String>,
    permanent: bool,
) -> Result<Op, String> {
    let kind = OpKind::parse(action)?;
    let collision = Collision::parse(collision.as_deref().unwrap_or(""))?;
    let target = target
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let require_target = || {
        target
            .clone()
            .ok_or_else(|| format!("{}: 需要 target", kind.as_str()))
    };
    let op = match kind {
        OpKind::Copy => Op::copy(items, require_target()?),
        OpKind::Move => Op::move_to(items, require_target()?),
        OpKind::Delete => Op::delete(items, permanent),
        OpKind::Rename => {
            if items.len() != 1 {
                return Err("rename: items 只能是 1 条".to_string());
            }
            Op::rename(items[0].clone(), require_target()?)
        }
        OpKind::CreateFolder => Op {
            kind,
            items,
            target,
            collision,
            permanent,
        },
    };
    let op = op.with_collision(collision);
    op.validate()?;
    Ok(op)
}

fn progress_json(progress: &Progress) -> Value {
    json!({
        "opId": progress.op_id,
        "kind": progress.kind,
        "currentName": progress.current_name,
        "currentIndex": progress.current_index,
        "totalItems": progress.total_items,
        "bytesDone": progress.bytes_done,
        "bytesTotal": progress.bytes_total,
        "failed": progress.failed,
        "phase": progress.phase,
        "engineWaitMs": progress.engine_wait_ms,
        "engineStalled": progress.engine_stalled,
    })
}

fn op_result_json(result: &OpResult) -> Value {
    json!({
        "opId": result.op_id,
        "kind": result.kind,
        "ok": result.ok,
        "cancelled": result.cancelled,
        "completed": result.completed,
        "failed": result.failed,
        "bytes": result.bytes,
        "elapsedMs": result.elapsed_ms,
        "error": result.error,
        "target": result.target,
        "folder": result.folder,
        "items": result.items,
        "created": result.created,
    })
}

/// fileOpState 的 result：队列计数 + 当前操作进度（扁平，空闲时各项为 null）+ 最近结果。
fn file_op_state_json() -> Value {
    let snapshot: QueueSnapshot = bosun_win::file_ops::snapshot();
    let progress = snapshot.running.as_ref();
    json!({
        "pending": snapshot.pending,
        "running": if progress.is_some() { 1 } else { 0 },
        "done": snapshot.done,
        "failed": snapshot.failed,
        "cancelled": snapshot.cancelled,
        "engineTimeouts": snapshot.engine_timeouts,
        "opId": progress.map(|progress| progress.op_id),
        "kind": progress.map(|progress| progress.kind.clone()),
        "currentName": progress.map(|progress| progress.current_name.clone()),
        "currentIndex": progress.map(|progress| progress.current_index),
        "totalItems": progress.map(|progress| progress.total_items),
        "bytesDone": progress.map(|progress| progress.bytes_done),
        "bytesTotal": progress.map(|progress| progress.bytes_total),
        "failedItems": progress.map(|progress| progress.failed),
        "phase": progress.map(|progress| progress.phase.clone()),
        "engineWaitMs": progress.map(|progress| progress.engine_wait_ms),
        "engineStalled": progress.map(|progress| progress.engine_stalled),
        "progress": progress.map(progress_json),
        "recent": snapshot.recent.iter().map(op_result_json).collect::<Vec<_>>(),
    })
}

/// self-test 用：请求解析与响应编码都在这里，往返断言必须走同一套代码。
pub fn decode_request(line: &str) -> Result<Request, String> {
    serde_json::from_str(line).map_err(|err| err.to_string())
}

/// self-test 用：构造错误响应，断言 ok:false 与 error 字段存在。
pub fn decode_response(line: &str) -> Result<Value, String> {
    serde_json::from_str(line).map_err(|err| err.to_string())
}
