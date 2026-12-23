//! 文件拖放：外部文件拖入（CF_HDROP 目标）与列表拖出（CF_HDROP 源）。
//!
//! 哪些是 GPUI 给的、哪些是这里补的（M2b2 实测结论）：
//! - **拖入**：主窗口用自己的 IDropTarget，只刷新文件落点覆盖层。GPUI 的默认处理会
//!   把每个 OLE 移动事件转成拖拽预览刷新并要求重绘整窗。辅助窗口保留 GPUI 的目标处理。
//! - **拖出**：GPUI 0.3.0 的类型里有 ExternalDragPayload / start_external_drag，但
//!   gpui_platform_windows-0.3.0 **没有实现** can_start_external_drag（默认 false）与
//!   start_external_drag，external_drag_payload 在这条平台上是个空操作。所以
//!   IDataObject（CF_HDROP + "Preferred DropEffect"）、IDropSource、DoDragDrop、
//!   IDragSourceHelper 拖拽影像全部由本模块补。
//!
//! 线程约束：所有 COM 调用都在 UI 主线程（GPUI 已经在 WindowsPlatform::new 里
//! OleInitialize，主线程本来就是 STA）。DoDragDrop 自带模态消息循环，必须由调用方
//! 在**释放 App 借用之后**调用（与右键菜单同一条规矩，见 context_menu.rs）。
//!
//! 写盘路径（复制/移动/重名改名）与拖入、dropTargetProbe 共用 apply_drop，
//! 不存在"探针一套、鼠标一套"的两份逻辑。

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::core::{implement, BOOL, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DV_E_FORMATETC, E_INVALIDARG, E_NOTIMPL,
    E_OUTOFMEMORY, GlobalFree, HGLOBAL, HWND, OLE_E_ADVISENOTSUPPORTED, POINT, POINTL, RPC_E_CHANGED_MODE, S_OK,
    SIZE,
};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, ScreenToClient, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink,
    IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, IStream, STGMEDIUM, STGMEDIUM_0,
    TYMED_HGLOBAL, TYMED_ISTREAM, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, RegisterDragDrop,
    ReleaseStgMedium, RevokeDragDrop, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::{
    DragQueryFileW, IDragSourceHelper, IDropTargetHelper, SHCreateStdEnumFmtEtc, SHGetFileInfoW, CLSID_DragDropHelper,
    DROPFILES, HDROP, SHDRAGIMAGE, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON};

pub enum NativeFileDrop {
    Hover { sources: Arc<DropSources>, client: [i32; 2], modifiers: DropModifiers },
    Submit { sources: Arc<DropSources>, client: [i32; 2], modifiers: DropModifiers },
    Exit,
}

/// Route file drags through the overlay without GPUI's drag-preview mouse event.
/// GPUI keeps ownership of the HWND and revokes this registration on window destruction.
pub fn install_file_drop_target(
    hwnd: isize,
    on_event: impl Fn(NativeFileDrop) -> bool + 'static,
) -> windows::core::Result<()> {
    let hwnd = HWND(hwnd as *mut c_void);
    let helper = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }.ok();
    let target: IDropTarget = FileDropTarget {
        hwnd, sources: RefCell::default(), helper, on_event: Box::new(on_event),
    }.into();
    unsafe {
        RevokeDragDrop(hwnd)?;
        RegisterDragDrop(hwnd, &target)
    }
}

#[implement(IDropTarget)]
struct FileDropTarget {
    hwnd: HWND,
    sources: RefCell<Option<Arc<DropSources>>>,
    helper: Option<IDropTargetHelper>,
    on_event: Box<dyn Fn(NativeFileDrop) -> bool>,
}

unsafe impl Send for FileDropTarget {}
unsafe impl Sync for FileDropTarget {}

impl FileDropTarget {
    fn pointer(&self, point: &POINTL) -> Option<[i32; 2]> {
        let mut client = POINT { x: point.x, y: point.y };
        unsafe { ScreenToClient(self.hwnd, &mut client).as_bool() }.then_some([client.x, client.y])
    }

    fn hover(&self, point: &POINTL, keys: MODIFIERKEYS_FLAGS) -> bool {
        let sources = self.sources.borrow().clone();
        if let (Some(sources), Some(client)) = (sources, self.pointer(point)) {
            (self.on_event)(NativeFileDrop::Hover { sources, client, modifiers: ole_modifiers(keys) })
        } else {
            false
        }
    }
}

fn ole_modifiers(keys: MODIFIERKEYS_FLAGS) -> DropModifiers {
    DropModifiers { control: keys.contains(MK_CONTROL), shift: keys.contains(MK_SHIFT) }
}

fn acknowledge_file_drop(accepted: bool) -> DROPEFFECT {
    // The operation is queued. Returning MOVE would let the source delete
    // its own files before Bosun's IFileOperation has completed.
    if accepted { DROPEFFECT_COPY } else { DROPEFFECT_NONE }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for FileDropTarget_Impl {
    fn DragEnter(
        &self, data: windows::core::Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let Some(effect) = (unsafe { effect.as_mut() }) else { return Ok(()); };
        let data = data.ok()?;
        let paths = if effect.contains(DROPEFFECT_COPY) {
            read_file_paths(data).unwrap_or_default()
        } else {
            Vec::new()
        };
        *self.sources.borrow_mut() = (!paths.is_empty()).then(|| Arc::new(DropSources::new(paths)));
        *effect = acknowledge_file_drop(self.hover(point, keys));
        if let Some(helper) = &self.helper {
            let _ = unsafe { helper.DragEnter(self.hwnd, data, &POINT { x: point.x, y: point.y }, *effect) };
        }
        Ok(())
    }

    fn DragOver(
        &self, keys: MODIFIERKEYS_FLAGS, point: &POINTL, effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let Some(effect) = (unsafe { effect.as_mut() }) else { return Ok(()); };
        *effect = acknowledge_file_drop(self.hover(point, keys));
        if let Some(helper) = &self.helper {
            let _ = unsafe { helper.DragOver(&POINT { x: point.x, y: point.y }, *effect) };
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        self.sources.borrow_mut().take();
        (self.on_event)(NativeFileDrop::Exit);
        if let Some(helper) = &self.helper {
            let _ = unsafe { helper.DragLeave() };
        }
        Ok(())
    }

    fn Drop(
        &self, data: windows::core::Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let Some(effect) = (unsafe { effect.as_mut() }) else { return Ok(()); };
        let sources = self.sources.borrow_mut().take();
        let accepted = if let (Some(sources), Some(client)) = (sources, self.pointer(point)) {
            (self.on_event)(NativeFileDrop::Submit { sources, client, modifiers: ole_modifiers(keys) })
        } else {
            false
        };
        *effect = acknowledge_file_drop(accepted);
        (self.on_event)(NativeFileDrop::Exit);
        if let (Some(helper), Ok(data)) = (&self.helper, data.ok()) {
            let _ = unsafe { helper.Drop(data, &POINT { x: point.x, y: point.y }, *effect) };
        }
        Ok(())
    }
}

/// 开始拖出的鼠标位移阈值（逻辑像素）。4 是 Explorer 的手感量级；
/// 太小会在"点一下"时误判成拖拽，太大则拖起来发涩。state.dragThreshold 报的就是它。
pub const DRAG_THRESHOLD_PX: f32 = 4.0;

/// 拖拽影像边长（物理像素）。SHGFI_LARGEICON 在本机是 32×32。
const DRAG_IMAGE_PX: i32 = 32;

/// 一次落盘用哪种效果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEffect {
    Copy,
    Move,
}

impl DropEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "copy" => Ok(Self::Copy),
            "move" => Ok(Self::Move),
            other => Err(format!("effect must be copy|move, got {other}")),
        }
    }

    fn from_dropeffect(effect: DROPEFFECT) -> Option<Self> {
        if effect.contains(DROPEFFECT_MOVE) {
            Some(Self::Move)
        } else if effect.contains(DROPEFFECT_COPY) {
            Some(Self::Copy)
        } else {
            None
        }
    }
}

/// drop 那一瞬间的修饰键。
///
/// 必须现读 GetAsyncKeyState：GPUI 把 FileDropEvent::Submit 翻译成 MouseUp 时把
/// modifiers 写死成 Modifiers::default()，事件里拿不到 Shift/Ctrl。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DropModifiers {
    pub control: bool,
    pub shift: bool,
}

pub fn current_modifiers() -> DropModifiers {
    let down = |key: u16| unsafe {
        // 高位表示当前按下。OLE 拖放回调并不保证键盘消息发给同一个窗口。
        (GetAsyncKeyState(key as i32) as u16) & 0x8000 != 0
    };
    DropModifiers {
        control: down(VK_CONTROL.0),
        shift: down(VK_SHIFT.0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropPreference {
    pub same_volume: DropEffect,
    pub cross_volume: DropEffect,
}

impl Default for DropPreference {
    fn default() -> Self {
        Self { same_volume: DropEffect::Move, cross_volume: DropEffect::Copy }
    }
}

#[derive(Debug)]
pub struct DropSources {
    paths: Vec<String>,
    keys: Vec<String>,
    source_set: std::collections::HashSet<String>,
    common_parent: Option<String>,
    common_volume: Option<String>,
}

impl DropSources {
    pub fn new(paths: Vec<String>) -> Self {
        let keys: Vec<_> = paths.iter().map(|path| normalized_path(path)).collect();
        let source_set = keys.iter().cloned().collect();
        let common_parent = keys.first().map(|key| parent_key(key)).filter(|parent| {
            keys.iter().skip(1).all(|key| parent_key(key) == *parent)
        }).map(str::to_owned);
        let common_volume = paths.first().map(|path| volume_key(path)).filter(|key| {
            !key.is_empty() && paths.iter().skip(1).all(|path| volume_key(path) == *key)
        });
        Self { paths, keys, source_set, common_parent, common_volume }
    }

    pub fn effect(&self, target: &str, preference: DropPreference, modifiers: DropModifiers) -> DropEffect {
        if modifiers.control {
            return DropEffect::Copy;
        }
        let default = if self.common_volume.as_ref().is_some_and(|source| *source == volume_key(target)) {
            preference.same_volume
        } else {
            preference.cross_volume
        };
        match (default, modifiers.shift) {
            (DropEffect::Copy, false) | (DropEffect::Move, true) => DropEffect::Copy,
            _ => DropEffect::Move,
        }
    }

    pub fn blocked(&self, target: &str, effect: DropEffect) -> Option<&'static str> {
        if self.paths.is_empty() { return Some("没有可拖放的文件"); }
        let target = normalized_path(target);
        // Check only ancestors of the destination. A large selection should cost
        // no more than a single item as the cursor crosses folder rows.
        let mut ancestor = target.as_str();
        while !ancestor.is_empty() {
            if self.source_set.contains(ancestor) {
                return Some("不能放入源文件夹或它的子目录");
            }
            ancestor = parent_key(ancestor);
        }
        if effect == DropEffect::Move && self.common_parent.as_deref() == Some(target.as_str()) {
            return Some("这些项目已在目标文件夹");
        }
        None
    }

    pub fn paths_for(&self, target: &str, effect: DropEffect) -> Vec<String> {
        if effect == DropEffect::Copy { return self.paths.clone(); }
        let target = normalized_path(target);
        self.paths.iter().zip(&self.keys)
            .filter(|(_, key)| parent_key(key) != target)
            .map(|(path, _)| path.clone())
            .collect()
    }
}

fn parent_key(path: &str) -> &str {
    path.rsplit_once('\\').map_or("", |(parent, _)| parent)
}

/// 同一次 drop 里被改了名的条目。
#[derive(Debug, Clone)]
pub struct RenamedItem {
    pub from: String,
    pub to: String,
}

/// 单个条目失败的原因（不中断整批：Explorer 的拖放也是"能做多少做多少"）。
#[derive(Debug, Clone)]
pub struct FailedItem {
    pub path: String,
    pub error: String,
}

/// apply_drop 的结果；探针与真实拖放的返回值同源。
#[derive(Debug, Clone)]
pub struct DropReport {
    pub effect: DropEffect,
    pub target_dir: String,
    pub copied: Vec<String>,
    pub moved: Vec<String>,
    pub renamed: Vec<RenamedItem>,
    pub failed: Vec<FailedItem>,
    pub ms: u64,
}

impl DropReport {
    pub fn completed(&self) -> usize {
        self.copied.len() + self.moved.len()
    }
}

/// 把外部路径批量复制/移动到目标目录。**拖入与 dropTargetProbe 共用这一份**。
///
/// 冲突策略：同名自动加 " - 副本"（第二次起 " - 副本 (2)"），不做对话框
/// （冲突 UI 是下一个任务）。单个条目失败只记进 failed，其余照做。
pub fn apply_drop(
    sources: &[String],
    target_dir: &str,
    effect: DropEffect,
) -> Result<DropReport, String> {
    if sources.is_empty() {
        return Err("drop: 源列表为空".to_string());
    }
    let target = target_dir.trim();
    if target.is_empty() {
        return Err("drop: 目标目录为空".to_string());
    }
    let started = Instant::now();
    // 探针第一次落到的子目录可能还不存在；真实拖放的"当前目录"必然存在。
    // 这里统一建出来，免得探针为了一个 mkdir 再绕一圈。
    create_dir_all(target).map_err(|err| format!("drop: 无法创建目标目录 {target}: {err}"))?;

    let mut report = DropReport {
        effect,
        target_dir: target.to_string(),
        copied: Vec::new(),
        moved: Vec::new(),
        renamed: Vec::new(),
        failed: Vec::new(),
        ms: 0,
    };

    for source in sources {
        let source_path = PathBuf::from(source);
        if !exists(source) {
            report.failed.push(FailedItem {
                path: source.clone(),
                error: "源文件不存在".to_string(),
            });
            continue;
        }
        // 目录拖到它自己或自己的子目录上：不拦会无限递归（copy_tree 一直往下复制）。
        if same_path(target, source) || is_within(target, source) {
            report.failed.push(FailedItem {
                path: source.clone(),
                error: "不能把目录移动/复制到它自身或其子目录".to_string(),
            });
            continue;
        }
        let Some(name) = source_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            report.failed.push(FailedItem {
                path: source.clone(),
                error: "无法从路径取出文件名".to_string(),
            });
            continue;
        };
        // 目标名在"同一批"里也要查重：一次拖两个同名文件时不能都落到同一个候选名上。
        let destination = unique_destination(target, &name, &report);
        let destination_text = destination.to_string_lossy().into_owned();
        if destination_text != destination_display(target, &name) {
            report.renamed.push(RenamedItem {
                from: source.clone(),
                to: destination_text.clone(),
            });
        }

        let outcome = match effect {
            DropEffect::Copy => copy_any(source, &destination_text),
            DropEffect::Move => move_any(source, &destination_text),
        };
        match outcome {
            Ok(()) => match effect {
                DropEffect::Copy => report.copied.push(destination_text),
                DropEffect::Move => report.moved.push(destination_text),
            },
            Err(err) => report.failed.push(FailedItem {
                path: source.clone(),
                error: err,
            }),
        }
    }

    report.ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

// ---- 目录/文件搬运 ----

fn destination_display(target: &str, name: &str) -> String {
    Path::new(target)
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// 同名时找 " - 副本" 候选：a.txt → a - 副本.txt → a - 副本 (2).txt。
fn unique_destination(target: &str, name: &str, report: &DropReport) -> PathBuf {
    let direct = Path::new(target).join(name);
    if !exists_path(&direct) && !claimed(report, &direct) {
        return direct;
    }
    for index in 1..=999usize {
        let candidate = Path::new(target).join(copy_name(name, index));
        if !exists_path(&candidate) && !claimed(report, &candidate) {
            return candidate;
        }
    }
    // 999 个副本还撞名：交给系统报错，别在这里无限循环。
    Path::new(target).join(copy_name(name, 1000))
}

fn copy_name(name: &str, index: usize) -> String {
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

fn claimed(report: &DropReport, path: &Path) -> bool {
    let text = path.to_string_lossy();
    report
        .copied
        .iter()
        .chain(report.moved.iter())
        .any(|existing| existing.eq_ignore_ascii_case(&text))
}

fn exists(path: &str) -> bool {
    exists_path(Path::new(path))
}

fn exists_path(path: &Path) -> bool {
    std::fs::symlink_metadata(io_path(path)).is_ok()
}

fn create_dir_all(path: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(io_path(Path::new(path)))
}

fn io_path(path: &Path) -> PathBuf {
    extended_path(&path.to_string_lossy())
}

/// 复制（递归处理目录）。
fn copy_any(source: &str, destination: &str) -> Result<(), String> {
    copy_tree(Path::new(source), Path::new(destination)).map_err(|err| format!("复制失败: {err}"))
}

fn copy_tree(source: &Path, destination: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(io_path(source))?;
    if metadata.is_dir() {
        std::fs::create_dir_all(io_path(destination))?;
        for entry in std::fs::read_dir(io_path(source))? {
            let entry = entry?;
            let name = entry.file_name();
            copy_tree(&source.join(&name), &destination.join(&name))?;
        }
        Ok(())
    } else {
        std::fs::copy(io_path(source), io_path(destination)).map(|_| ())
    }
}

/// 移动：先试同盘 rename（原子），跨盘时退化为"复制 + 删除源"。
fn move_any(source: &str, destination: &str) -> Result<(), String> {
    if std::fs::rename(io_path(Path::new(source)), io_path(Path::new(destination))).is_ok() {
        return Ok(());
    }
    copy_tree(Path::new(source), Path::new(destination))
        .map_err(|err| format!("移动失败: {err}"))?;
    remove_any(Path::new(source)).map_err(|err| format!("移动后删除源失败: {err}"))
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(io_path(path))?;
    if metadata.is_dir() {
        std::fs::remove_dir_all(io_path(path))
    } else {
        std::fs::remove_file(io_path(path))
    }
}

/// 长路径前缀：C:\a → \\?\C:\a，UNC 是 \\?\UNC\server\share\a。
///
/// 与 bosun-core 的同名逻辑一致；bosun-win 不依赖 core，抄一份十行的版本比多一层依赖划算。
fn extended_path(path: &str) -> PathBuf {
    // 必须先统一成反斜杠：\\?\ 前缀只认反斜杠。探针的 target 传 "D:/Temp/x" 时，
    // 直接拼出来的 \\?\D:/Temp 会被 Win32 当成非法路径（实测 os error 3）。
    let normalized = path.replace('/', "\\");
    if normalized.starts_with("\\\\.\\") || normalized.starts_with("\\\\?\\") {
        return PathBuf::from(normalized);
    }
    if let Some(rest) = normalized.strip_prefix("\\\\") {
        return PathBuf::from(format!("\\\\?\\UNC\\{rest}"));
    }
    if normalized.len() >= 2
        && normalized.as_bytes()[1] == b':'
        && normalized.starts_with(|ch: char| ch.is_ascii_alphabetic())
    {
        return PathBuf::from(format!("\\\\?\\{normalized}"));
    }
    PathBuf::from(normalized)
}

/// 盘符/UNC 共享名，用来判断"同盘默认移动"。
fn volume_key(path: &str) -> String {
    let text = normalized_path(path);
    if let Some(rest) = text.strip_prefix("\\\\") {
        let mut parts = rest.splitn(3, '\\');
        let Some(server) = parts.next().filter(|part| !part.is_empty()) else { return String::new(); };
        let Some(share) = parts.next().filter(|part| !part.is_empty()) else { return String::new(); };
        return format!("\\\\{server}\\{share}");
    }
    if text.as_bytes().get(1) == Some(&b':') && text.as_bytes()[0].is_ascii_alphabetic() {
        return text[..2].to_owned();
    }
    String::new()
}

fn normalized_path(value: &str) -> String {
    let text = value.replace('/', "\\").to_ascii_lowercase();
    let path = if let Some(unc) = text.strip_prefix("\\\\?\\unc\\") {
        format!("\\\\{unc}")
    } else {
        text.strip_prefix("\\\\?\\").unwrap_or(&text).to_owned()
    };
    path.trim_end_matches('\\').to_owned()
}

fn same_path(left: &str, right: &str) -> bool {
    normalized_path(left) == normalized_path(right)
}

/// child 是否在 parent 之下（挡住"把目录拖进它自己的子目录"的死循环）。
fn is_within(child: &str, parent: &str) -> bool {
    let child = normalized_path(child);
    let parent = normalized_path(parent);
    !parent.is_empty() && child != parent && child.starts_with(&format!("{parent}\\"))
}

// ---- 出站数据对象 ----

thread_local! {
    /// 主线程的 COM apartment 只初始化一次并保持到进程结束。
    ///
    /// 主线程在 GPUI 里本来就是 STA；自检进程没有 GPUI 的 OleInitialize，所以这里必须
    /// 自己初始化。**不 CoUninitialize**：会把 GPUI 的 OLE/D3D 一起收掉（同 context_menu）。
    static APARTMENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn ensure_apartment() {
    APARTMENT.with(|ready| {
        if ready.get() {
            return;
        }
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() || hr == RPC_E_CHANGED_MODE {
            ready.set(true);
        }
    });
}

/// "Preferred DropEffect" 的注册格式号。RegisterClipboardFormatW 进程内幂等。
fn preferred_drop_effect_format() -> u16 {
    static FORMAT: OnceLock<u16> = OnceLock::new();
    *FORMAT.get_or_init(|| unsafe {
        // 必须给字面量：windows 的 w! 宏只接受字符串字面量，常量名会编译失败。
        RegisterClipboardFormatW(windows::core::w!("Preferred DropEffect")) as u16
    })
}

fn format_etc(cf: u16) -> FORMATETC {
    format_etc_tymed(cf, TYMED_HGLOBAL.0 as u32)
}

fn format_etc_tymed(cf: u16, tymed: u32) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed,
    }
}

/// 一个 COM 数据对象：CF_HDROP + "Preferred DropEffect"，外加 SetData 存下来的其他格式。
///
/// 为什么支持 SetData：IDragSourceHelper::InitializeFromBitmap 是通过
/// IDataObject::SetData("DragImageBits") 把拖拽影像挂到数据对象上的。只读的数据对象
/// 会让拖拽影像初始化直接失败（然后退回 OLE 默认影像）。
#[implement(IDataObject)]
struct FileDataObject {
    paths: Vec<String>,
    /// DROPEFFECT_COPY | DROPEFFECT_MOVE：目标据此知道两种操作都允许（Explorer 再按
    /// 修饰键与盘符决定默认值）。
    preferred: AtomicU32,
    /// 通过 SetData 存进来的格式；只保留字节，不持有 HGLOBAL —— 对象可能被跨 apartment
    /// 调用，裸 HGLOBAL 的 Send/Sync 说不清。
    formats: Mutex<Vec<StoredFormat>>,
}

struct StoredFormat {
    cf: u16,
    tymed: u32,
    data: StoredData,
}

/// DragImageBits 是 HGLOBAL；DragContext 是 IStream（Shell 用它记录拖拽来源状态）。
/// 两种都必须保住，缺一个 IDragSourceHelper 就直接返回 E_NOTIMPL。
enum StoredData {
    Bytes(Vec<u8>),
    Stream(IStream),
}

unsafe impl Send for FileDataObject {}
unsafe impl Sync for FileDataObject {}

impl FileDataObject {
    fn new(paths: Vec<String>) -> Self {
        Self {
            paths,
            preferred: AtomicU32::new(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0),
            formats: Mutex::new(Vec::new()),
        }
    }

    /// 取一份可交给 OLE 的副本：HGLOBAL 复制字节，IStream 走 AddRef。
    fn stored(&self, cf: u16) -> Option<(u32, StoredData)> {
        let formats = self.formats.lock().ok()?;
        let entry = formats.iter().find(|stored| stored.cf == cf)?;
        let data = match &entry.data {
            StoredData::Bytes(bytes) => StoredData::Bytes(bytes.clone()),
            StoredData::Stream(stream) => StoredData::Stream(stream.clone()),
        };
        Some((entry.tymed, data))
    }
}

fn medium_from_bytes(bytes: &[u8]) -> windows::core::Result<STGMEDIUM> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let target = GlobalLock(memory);
        if target.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err(E_OUTOFMEMORY.into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), target as *mut u8, bytes.len());
        let _ = GlobalUnlock(memory);
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: memory },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }
}

fn medium_from_stream(stream: &IStream) -> STGMEDIUM {
    STGMEDIUM {
        tymed: TYMED_ISTREAM.0 as u32,
        u: STGMEDIUM_0 {
            // AddRef 由 stream.clone() 完成；目标 ReleaseStgMedium 时会还回来。
            pstm: std::mem::ManuallyDrop::new(Some(stream.clone())),
        },
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    }
}

/// CF_HDROP 的 HGLOBAL 内容：DROPFILES 头 + UTF-16 路径列表（双 NUL 结尾）。
fn dropfiles_bytes(paths: &[String]) -> Vec<u8> {
    let mut units: Vec<u16> = Vec::new();
    for path in paths {
        units.extend(path.encode_utf16());
        units.push(0);
    }
    units.push(0);

    let header_size = std::mem::size_of::<DROPFILES>();
    let mut bytes = vec![0u8; header_size + units.len() * 2];
    let header = DROPFILES {
        pFiles: header_size as u32,
        pt: POINT::default(),
        fNC: BOOL(0),
        fWide: BOOL(1),
    };
    unsafe {
        std::ptr::copy_nonoverlapping(
            &header as *const DROPFILES as *const u8,
            bytes.as_mut_ptr(),
            header_size,
        );
    }
    for (index, unit) in units.iter().enumerate() {
        let offset = header_size + index * 2;
        bytes[offset..offset + 2].copy_from_slice(&unit.to_ne_bytes());
    }
    bytes
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        if format.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let format = unsafe { *format };
        if format.cfFormat == CF_HDROP.0 {
            if format.tymed & (TYMED_HGLOBAL.0 as u32) == 0 {
                return Err(DV_E_FORMATETC.into());
            }
            return medium_from_bytes(&dropfiles_bytes(&self.paths));
        }
        if format.cfFormat == preferred_drop_effect_format() {
            if format.tymed & (TYMED_HGLOBAL.0 as u32) == 0 {
                return Err(DV_E_FORMATETC.into());
            }
            let value = self.preferred.load(Ordering::Relaxed);
            return medium_from_bytes(&value.to_ne_bytes());
        }
        let Some((tymed, data)) = self.stored(format.cfFormat) else {
            return Err(DV_E_FORMATETC.into());
        };
        if format.tymed & tymed == 0 {
            return Err(DV_E_FORMATETC.into());
        }
        match data {
            StoredData::Bytes(bytes) => medium_from_bytes(&bytes),
            StoredData::Stream(stream) => Ok(medium_from_stream(&stream)),
        }
    }

    fn GetDataHere(
        &self,
        _format: *const FORMATETC,
        _medium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> windows::core::HRESULT {
        if format.is_null() {
            return DV_E_FORMATETC;
        }
        let format = unsafe { *format };
        let supported = if format.cfFormat == CF_HDROP.0
            || format.cfFormat == preferred_drop_effect_format()
        {
            format.tymed & (TYMED_HGLOBAL.0 as u32) != 0
        } else {
            self.formats
                .lock()
                .map(|formats| {
                    formats.iter().any(|stored| {
                        stored.cf == format.cfFormat && format.tymed & stored.tymed != 0
                    })
                })
                .unwrap_or(false)
        };
        if supported {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _input: *const FORMATETC,
        _output: *mut FORMATETC,
    ) -> windows::core::HRESULT {
        // 我们不支持那种"等价格式"折叠；E_NOTIMPL 是标准做法。
        E_NOTIMPL
    }

    fn SetData(
        &self,
        format: *const FORMATETC,
        medium: *const STGMEDIUM,
        release: BOOL,
    ) -> windows::core::Result<()> {
        if format.is_null() || medium.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let format = unsafe { *format };
        let medium = unsafe { &*medium };
        let tymed = medium.tymed;
        let data = if tymed & (TYMED_HGLOBAL.0 as u32) != 0 {
            StoredData::Bytes(
                unsafe { hglobal_bytes(medium.u.hGlobal) }
                    .ok_or_else(|| windows::core::Error::from(E_OUTOFMEMORY))?,
            )
        } else if tymed & (TYMED_ISTREAM.0 as u32) != 0 {
            // DragContext 用 IStream 传；AddRef 后自己留住，原 medium 由下面释放。
            let stream = unsafe { (&*medium.u.pstm).as_ref().cloned() }
                .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
            StoredData::Stream(stream)
        } else {
            return Err(E_NOTIMPL.into());
        };
        if let Ok(mut formats) = self.formats.lock() {
            formats.retain(|stored| stored.cf != format.cfFormat);
            formats.push(StoredFormat {
                cf: format.cfFormat,
                tymed,
                data,
            });
        }
        // frelease = TRUE 表示所有权已经交给我们；存好副本后让 OLE 释放原 medium。
        if release.as_bool() {
            unsafe { ReleaseStgMedium(medium as *const STGMEDIUM as *mut STGMEDIUM) };
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let mut formats = vec![
            format_etc(CF_HDROP.0),
            format_etc(preferred_drop_effect_format()),
        ];
        if let Ok(stored) = self.formats.lock() {
            for entry in stored.iter() {
                if !formats.iter().any(|format| format.cfFormat == entry.cf) {
                    // 每个格式带自己的 tymed：DragContext 是 IStream，不能报成 HGLOBAL。
                    formats.push(format_etc_tymed(entry.cf, entry.tymed));
                }
            }
        }
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(
        &self,
        _format: *const FORMATETC,
        _flags: u32,
        _sink: windows::core::Ref<IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _connection: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

unsafe fn hglobal_bytes(memory: HGLOBAL) -> Option<Vec<u8>> {
    if memory.0.is_null() {
        return Some(Vec::new());
    }
    let size = GlobalSize(memory);
    if size == 0 {
        return Some(Vec::new());
    }
    let pointer = GlobalLock(memory);
    if pointer.is_null() {
        return None;
    }
    let mut bytes = vec![0u8; size];
    std::ptr::copy_nonoverlapping(pointer as *const u8, bytes.as_mut_ptr(), size);
    let _ = GlobalUnlock(memory);
    Some(bytes)
}

/// 拖出时 OLE 回调的"该不该继续拖"。
#[implement(IDropSource)]
struct FileDropSource {
    caption_thread: Option<u32>,
}

impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        escape_pressed: BOOL,
        keys: MODIFIERKEYS_FLAGS,
    ) -> windows::core::HRESULT {
        if escape_pressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        // 左键松开 = 该落下了，DoDragDrop 会接着调目标的 Drop。
        if keys.0 & MK_LBUTTON.0 == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> windows::core::HRESULT {
        if self.caption_thread == Some(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }) {
            crate::drop_feedback::update_drag_source_caption(DropEffect::from_dropeffect(effect));
            return windows::Win32::Foundation::DRAGDROP_S_USEDEFAULTCURSORS;
        }
        S_OK
    }
}

/// 构造一个 CF_HDROP 数据对象（不调用 DoDragDrop）。dragSourceProbe 与拖出共用。
pub fn make_file_data_object(paths: &[String]) -> Result<IDataObject, String> {
    ensure_apartment();
    if paths.is_empty() {
        return Err("drag: 没有选中项".to_string());
    }
    let object: IDataObject = FileDataObject::new(paths.to_vec()).into();
    Ok(object)
}

fn read_file_paths(data: &IDataObject) -> Result<Vec<String>, String> {
    let hdrop_format = format_etc(CF_HDROP.0);
    let queried = unsafe { data.QueryGetData(&hdrop_format) };
    if queried.is_err() {
        return Err(format!(
            "drag: 数据对象不接受 CF_HDROP (0x{:08x})",
            queried.0
        ));
    }
    let mut medium = unsafe { data.GetData(&hdrop_format) }
        .map_err(|err| format!("drag: GetData 失败: {err}"))?;
    let paths = unsafe {
        let handle = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(handle, u32::MAX, None);
        let mut paths = Vec::with_capacity(count as usize);
        for index in 0..count {
            let length = DragQueryFileW(handle, index, None);
            if length == 0 {
                continue;
            }
            let mut buffer = vec![0u16; length as usize + 1];
            let written = DragQueryFileW(handle, index, Some(&mut buffer));
            if written == 0 {
                continue;
            }
            paths.push(String::from_utf16_lossy(&buffer[..written as usize]));
        }
        paths
    };
    // HDROP 的内存归 STGMEDIUM 所有；这里读的是我们自己的对象，也照 OLE 的规矩释放。
    unsafe { ReleaseStgMedium(&mut medium) };
    Ok(paths)
}

/// 从数据对象里把 CF_HDROP 与 "Preferred DropEffect" 读回来（探针用）。
pub struct DataObjectProbe {
    pub paths: Vec<String>,
    pub preferred: u32,
}

pub fn read_file_data_object(data: &IDataObject) -> Result<DataObjectProbe, String> {
    let paths = read_file_paths(data)?;
    let preferred_format = format_etc(preferred_drop_effect_format());
    let preferred = if unsafe { data.QueryGetData(&preferred_format) }.is_ok() {
        match unsafe { data.GetData(&preferred_format) } {
            Ok(mut medium) => {
                let value = unsafe {
                    let pointer = GlobalLock(medium.u.hGlobal);
                    let value = if pointer.is_null() {
                        0
                    } else {
                        *(pointer as *const u32)
                    };
                    let _ = GlobalUnlock(medium.u.hGlobal);
                    value
                };
                unsafe { ReleaseStgMedium(&mut medium) };
                value
            }
            Err(_) => 0,
        }
    } else {
        0
    };

    Ok(DataObjectProbe { paths, preferred })
}

/// 把 DROPEFFECT 位映射成探针友好的文本。
pub fn dropeffect_text(mask: u32) -> String {
    let mut parts = Vec::new();
    if mask & DROPEFFECT_COPY.0 != 0 {
        parts.push("copy");
    }
    if mask & DROPEFFECT_MOVE.0 != 0 {
        parts.push("move");
    }
    if mask & 4 != 0 {
        parts.push("link");
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join("|")
    }
}

/// 一次真实拖出的结果。
#[derive(Debug, Clone, Copy)]
pub struct DragOutcome {
    /// 目标最终接受的效果；None = 取消或没人要。
    pub effect: Option<DropEffect>,
    pub cancelled: bool,
    pub ms: u64,
}

/// 真正开始系统拖拽（DoDragDrop，会阻塞到用户松手）。
///
/// 调用方必须保证此时**没有持有 GPUI 的 App 借用**：DoDragDrop 会跑自己的模态消息循环，
/// 借用期间到达的窗口消息会被 GPUI 的 try_borrow_mut 丢掉（右键菜单踩过同一个坑）。
///
/// 拖拽影像：IDragSourceHelper::InitializeFromBitmap（第一个被拖条目的 32×32 图标，
/// 品红做透明色键）。失败不影响拖拽本身，只是退回 OLE 默认的"光标 + 幽灵"影像。
pub fn start_file_drag(paths: &[String]) -> Result<DragOutcome, String> {
    run_file_drag(paths, false)
}

pub fn start_stash_drag(paths: &[String], owner: isize, dark: bool) -> Result<DragOutcome, String> {
    crate::drop_feedback::with_drag_source_caption(owner, dark, || run_file_drag(paths, true))
}

fn run_file_drag(paths: &[String], stash: bool) -> Result<DragOutcome, String> {
    ensure_apartment();
    if paths.is_empty() {
        return Err("drag: 没有选中项".to_string());
    }
    let started = Instant::now();
    let object = FileDataObject::new(paths.to_vec());
    if stash {
        // 外部目标默认复制；Shift 可按系统拖放规则请求移动。
        object.preferred.store(DROPEFFECT_COPY.0, Ordering::Relaxed);
    }
    let data: IDataObject = object.into();

    // 影像必须在 DoDragDrop 之前挂上；HBITMAP 由 helper 拷贝，拖完再删。
    // 失败不影响拖拽，只是退回 OLE 默认影像。
    let drag_image = attach_drag_image(&data, &paths[0]).ok();
    let caption_thread = stash.then(|| unsafe { windows::Win32::System::Threading::GetCurrentThreadId() });
    let source: IDropSource = FileDropSource { caption_thread }.into();
    let mut effect = DROPEFFECT(0);
    let allowed = DROPEFFECT_COPY | DROPEFFECT_MOVE;
    let result = unsafe { DoDragDrop(&data, &source, allowed, &mut effect) };

    if let Some(bitmap) = drag_image {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
    }

    let ms = started.elapsed().as_millis() as u64;
    if result == DRAGDROP_S_CANCEL {
        return Ok(DragOutcome {
            effect: None,
            cancelled: true,
            ms,
        });
    }
    if result == DRAGDROP_S_DROP || result.is_ok() {
        return Ok(DragOutcome {
            effect: DropEffect::from_dropeffect(effect),
            cancelled: false,
            ms,
        });
    }
    Err(format!("DoDragDrop 失败: 0x{:08x}", result.0))
}

/// 探针用：只跑"挂拖拽影像"这一段（不调 DoDragDrop），失败返回 false。
///
/// 单独暴露是因为影像初始化走 SetData("DragImageBits")，是本模块唯一依赖
/// "数据对象可写" 的路径；真实拖出前能先验证它，省得人眼验收时才暴露。
pub fn probe_drag_image(data: &IDataObject, path: &str) -> Result<(), String> {
    match attach_drag_image(data, path) {
        Ok(bitmap) => {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
            }
            Ok(())
        }
        Err(reason) => Err(reason),
    }
}

/// 构造拖拽影像并挂到数据对象上。任何一步失败都返回 None（调用方继续拖，只是没有影像）。
fn attach_drag_image(data: &IDataObject, path: &str) -> Result<HBITMAP, String> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            Default::default(),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if result == 0 || info.hIcon.0.is_null() {
        return Err("SHGetFileInfoW 没有给出图标".to_string());
    }
    let icon = info.hIcon;
    let bitmap = draw_icon_bitmap(icon);
    unsafe {
        let _ = DestroyIcon(icon);
    }
    let bitmap = bitmap.ok_or_else(|| "HICON 转 DIB 失败".to_string())?;

    let helper: IDragSourceHelper =
        unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) }
            .map_err(|err| format!("CoCreateInstance(CLSID_DragDropHelper) 失败: {err}"))?;
    let image = SHDRAGIMAGE {
        sizeDragImage: SIZE {
            cx: DRAG_IMAGE_PX,
            cy: DRAG_IMAGE_PX,
        },
        ptOffset: POINT {
            x: DRAG_IMAGE_PX / 2,
            y: DRAG_IMAGE_PX / 2,
        },
        hbmpDragImage: bitmap,
        // 品红做透明色键：DrawIconEx 之后剩下没被图标覆盖的像素就是这个值。
        crColorKey: COLORREF(0x00FF_00FF),
    };
    match unsafe { helper.InitializeFromBitmap(&image, data) } {
        Ok(()) => Ok(bitmap),
        Err(err) => {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
            }
            Err(format!("InitializeFromBitmap 失败: {err}"))
        }
    }
}

/// 把 HICON 画进一张品红底色的 32bpp DIB，返回 HBITMAP（调用方负责 DeleteObject）。
fn draw_icon_bitmap(icon: HICON) -> Option<HBITMAP> {
    let memory = unsafe { CreateCompatibleDC(None) };
    if memory.0.is_null() {
        return None;
    }
    let header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: DRAG_IMAGE_PX,
        // 负高度 = 自上而下，和 GDI 的默认方向相反，拷贝像素时不用翻转。
        biHeight: -DRAG_IMAGE_PX,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let info = BITMAPINFO {
        bmiHeader: header,
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bitmap = unsafe {
        CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0)
    }
    .ok()?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory);
        }
        return None;
    }
    // 品红 BGRA = FF 00 FF 00。
    let pixels = bits as *mut u32;
    for index in 0..(DRAG_IMAGE_PX * DRAG_IMAGE_PX) as usize {
        unsafe { *pixels.add(index) = 0x00FF_00FF };
    }
    let previous = unsafe { SelectObject(memory, HGDIOBJ(bitmap.0)) };
    let drawn = unsafe {
        DrawIconEx(
            memory,
            0,
            0,
            icon,
            DRAG_IMAGE_PX,
            DRAG_IMAGE_PX,
            0,
            None,
            DI_NORMAL,
        )
    }
    .is_ok();
    unsafe {
        // GDI 批量提交：不 flush 的话 helper 可能拷到没落地的像素。
        let _ = GdiFlush();
        SelectObject(memory, previous);
        let _ = DeleteDC(memory);
    }
    if drawn {
        Some(bitmap)
    } else {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        None
    }
}


#[cfg(test)]
mod intent_tests {
    use super::*;

    fn make(paths: &[&str]) -> DropSources {
        DropSources::new(paths.iter().map(|path| (*path).to_owned()).collect())
    }

    #[test]
    fn shift_inverts_each_default_and_the_configured_preference() {
        let sources = make(&["D:/source/a.txt", "d:/other/b.txt"]);
        let normal = DropModifiers::default();
        let shift = DropModifiers { shift: true, control: false };
        let defaults = DropPreference::default();

        assert_eq!(sources.effect("d:/target", defaults, normal), DropEffect::Move);
        assert_eq!(sources.effect("D:/target", defaults, shift), DropEffect::Copy);
        assert_eq!(sources.effect("C:/target", defaults, normal), DropEffect::Copy);
        assert_eq!(sources.effect("C:/target", defaults, shift), DropEffect::Move);

        let custom = DropPreference { same_volume: DropEffect::Copy, cross_volume: DropEffect::Move };
        assert_eq!(sources.effect("D:/target", custom, shift), DropEffect::Move);
        assert_eq!(sources.effect("C:/target", custom, shift), DropEffect::Copy);
        assert_eq!(sources.effect("D:/target", defaults, DropModifiers { control: true, ..normal }), DropEffect::Copy);
    }

    #[test]
    fn every_source_participates_in_volume_resolution() {
        let defaults = DropPreference::default();
        let normal = DropModifiers::default();
        assert_eq!(make(&["D:/a", "C:/b"]).effect("D:/target", defaults, normal), DropEffect::Copy);
        assert_eq!(make(&["//?/UNC/Server/Share/a"]).effect("//server/share/b", defaults, normal), DropEffect::Move);
        assert_eq!(make(&["//server/share/a"]).effect("//server/other/b", defaults, normal), DropEffect::Copy);
        assert_eq!(make(&["unknown"]).effect("relative", defaults, normal), DropEffect::Copy);
    }

    #[test]
    fn rejects_recursive_drops_and_skips_same_folder_moves() {
        let folders = make(&["D:/project"]);
        assert!(folders.blocked("D:/project/subdir", DropEffect::Copy).is_some());
        assert!(folders.blocked("d:/PROJECT", DropEffect::Move).is_some());
        assert!(folders.blocked("D:/project-other", DropEffect::Move).is_none());

        let file = make(&["D:/target/current.txt"]);
        assert!(file.blocked("D:/target", DropEffect::Move).is_some());
        assert!(file.blocked("D:/target", DropEffect::Copy).is_none());
        let batch = make(&["D:/target/current.txt", "D:/source/incoming.txt"]);
        assert!(batch.blocked("D:/target", DropEffect::Move).is_none());
        assert_eq!(batch.paths_for("D:/target", DropEffect::Move), ["D:/source/incoming.txt"]);
    }
}
