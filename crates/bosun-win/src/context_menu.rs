//! Windows 原生 Shell 右键菜单（ADR 0003）。
//!
//! 为什么不自绘：第三方扩展（7-Zip / Git / 杀毒软件）只在 Shell 自己的菜单宿主里被枚举，
//! owner-draw 项还依赖宿主把 WM_INITMENUPOPUP / WM_MEASUREITEM / WM_DRAWITEM / WM_MENUCHAR /
//! WM_MENUSELECT 转给 IContextMenu3::HandleMenuMsg2。自己复刻等于重写 Shell 菜单宿主，
//! 拿不到第三方项 —— 这正是 ADR 0003 选原生菜单的原因。
//!
//! 三段式（与 Qt 线 src/platform/shell_context_menu.cpp 的调用次序一致）：
//!
//! 1. SHParseDisplayName 拿绝对 PIDL → SHBindToParent / SHBindToObject 拿 IShellFolder
//!    → GetUIObjectOf(IID_IContextMenu)（文件行）或 CreateViewObject(IID_IContextMenu)
//!    （目录背景的"查看/排序/新建/粘贴/刷新"）；
//! 2. CreatePopupMenu + QueryContextMenu(hmenu, 0, 1, 0x6FFF, CMF_*) 让 Shell 自己填条目；
//! 3. TrackPopupMenuEx(TPM_RETURNCMD) 弹出，选中后组装 CMINVOKECOMMANDINFOEX
//!    （CMIC_MASK_UNICODE，lpVerb = id - idCmdFirst）调 InvokeCommand。
//!
//! 比 Qt 线多拆了一层"读菜单"与"弹菜单"：系统弹出菜单是独立的 #32768 窗口，
//! 窗口截屏抓不到、也不可能自动点，所以自动化验收只能 QueryContextMenu 之后用
//! GetMenuItemInfoW 读文本/状态（query），人验收才真弹（show）。
//!
//! 线程与 COM（硬约束）：
//! - 所有函数只能在 UI 主线程调用。TrackPopupMenuEx 的模态循环必须跑在拥有菜单宿主窗口
//!   的线程上；GPUI 的窗口与 STA 都在主线程（gpui_platform_windows 在 WindowsPlatform::new
//!   里调了 OleInitialize，主线程本来就是 STA）。
//! - 主线程的 STA 由 apartment() 保证只初始化一次并保持到进程结束：
//!   CoUninitialize 会把 GPUI 的 OLE/D3D 一起收掉。
//! - 查到的菜单存在 thread_local 里（COM 对象有 apartment 亲和性，跨线程要 marshal）；
//!   bosun-app 保证 query / invoke 都来自同一个主线程。
//!
//! 菜单宿主窗口：TrackPopupMenuEx 的 owner 必须是前台窗口，否则点菜单外面收不起来
//! （官方文档写明了这个失败模式）。这里自建一个隐藏的 WS_POPUP 宿主窗口当 owner：
//! 好处是 owner-draw 消息直接进我们自己的 WndProc，不必去 subclass GPUI 的窗口过程。

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::time::Instant;

use windows::core::{Interface, PCSTR, PCWSTR, PSTR, PWSTR};
use windows::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, LRESULT, POINT, RPC_E_CHANGED_MODE, WPARAM,
};
use windows::Win32::System::Com::{
    CoGetApartmentType, CoInitializeEx, IBindCtx, APTTYPE, APTTYPEQUALIFIER,
    APTTYPE_MAINSTA, APTTYPE_MTA, APTTYPE_STA, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IContextMenu, IContextMenu2, IContextMenu3, IShellFolder, ILFindLastID, ILFree, SHBindToObject,
    SHBindToParent, SHParseDisplayName, CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL,
    CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, GCS_VERBW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetCursorPos,
    GetMenuItemCount,
    GetMenuItemInfoW, PostMessageW, RegisterClassExW, SetForegroundWindow, TrackPopupMenuEx,
    HMENU, MENUITEMINFOW, MFS_CHECKED, MFS_DEFAULT, MFS_DISABLED, MFT_SEPARATOR,
    MIIM_BITMAP, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU, SW_SHOWNORMAL,
    TPM_LEFTBUTTON, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM,
    WM_MENUCHAR, WM_MENUSELECT, WM_NULL, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};

#[path = "menu_owners.rs"]
mod menu_owners;
pub use menu_owners::MenuOwner;

pub fn shell_text(raw: &str) -> (String, String) {
    let (name, shortcut) = raw.split_once('\t').unwrap_or((raw, ""));
    let name = name.trim();
    let (name, ellipsis) =
        if let Some(stem) = name.strip_suffix("...").or_else(|| name.strip_suffix('…')) {
            (stem.trim_end(), true)
        } else {
            (name, false)
        };
    let mut label = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(ch) = chars.next() {
        let close = match ch {
            '(' => Some(')'),
            '（' => Some('）'),
            _ => None,
        };
        if let Some(close) = close {
            let mut tail = chars.clone();
            if tail.next() == Some('&')
                && tail
                    .next()
                    .is_some_and(|letter| letter.is_ascii_alphabetic())
                && tail.next() == Some(close)
            {
                chars = tail;
                continue;
            }
        }
        if ch != '&' {
            label.push(ch);
        } else if chars.peek() == Some(&'&') {
            chars.next();
            label.push('&');
        }
    }
    let mut label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if ellipsis {
        label.push('…');
    }
    (
        label,
        shortcut.split_whitespace().collect::<Vec<_>>().join(" "),
    )
}

/// Shell 命令 id 段的起点。Shell 约定 1..=0x6FFF，自绘项要从 0x7000 起；
/// 本次没有自绘项（复制路径一类的自绘条目属于 M2b 之后的事）。
pub const CMD_FIRST: u32 = 1;
/// Shell 命令 id 段的终点（QueryContextMenu 的 idCmdLast）。
pub const CMD_LAST: u32 = 0x6FFF;

/// shlobj_core.h 的 CMIC_MASK_UNICODE：windows crate 没有生成这个常量。
/// 不设它，CMINVOKECOMMANDINFOEX::lpVerbW 会被扩展忽略、按 ANSI 解释 verb。
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;

/// 菜单宿主窗口类名。进程内只注册一次。
const HOST_CLASS: &str = "BosunShellMenuHost";

/// 一个菜单项（GetMenuItemInfoW 的 MIIM_* 集合）。
///
/// 分隔线记录在下一条命令上，位置与命令 ID 始终使用原始菜单索引。
#[derive(Debug, Clone)]
pub struct MenuItem {
    pub position: u32,
    /// 菜单命令 id（HMENU 里的 wID），invoke_queried 就是拿它定位。
    pub id: u32,
    /// 显示文本，原样来自 Shell（含 & 加速键）。
    pub text: String,
    pub enabled: bool,
    pub default: bool,
    pub checked: bool,
    pub submenu: bool,
    /// 是否带真图标位图。HBMMENU_CALLBACK 这类哨兵不算：那需要宿主自己画。
    pub image: bool,
    pub separator_before: bool,
    pub bitmap: Option<crate::shell_icons::IconBitmap>,
    pub owner: Option<MenuOwner>,
}

/// Shell 给我们的是哪一级 IContextMenu。
///
/// 级别决定 owner-draw 消息能不能转发：IContextMenu3 有 HandleMenuMsg2（能回填
/// WM_MENUCHAR 的 LRESULT），IContextMenu2 只有 HandleMenuMsg，基础 IContextMenu 不管这些消息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuLevel {
    V3,
    V2,
    Base,
}

impl MenuLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V3 => "IContextMenu3",
            Self::V2 => "IContextMenu2",
            Self::Base => "IContextMenu",
        }
    }
}

/// 主线程当前的 COM apartment 类型。探针用它证明菜单确实跑在 STA 上。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apartment {
    Sta,
    Mta,
    Other,
}

impl Apartment {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sta => "sta",
            Self::Mta => "mta",
            Self::Other => "other",
        }
    }
}

/// 一次 query 的结果。
pub struct MenuSummary {
    pub items: Vec<MenuItem>,
    pub level: MenuLevel,
    /// 菜单是不是用 CMF_EXTENDEDVERBS（Shift / "显示更多选项"）要来的。
    pub extended: bool,
    pub apartment: Apartment,
    pub ms: u64,
}

/// query 之后留着的菜单：invoke 要回到同一个 IContextMenu 对象上执行命令。
struct Session {
    menu: IContextMenu,
    hmenu: HMENU,
    id_first: u32,
    items: Vec<MenuItem>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // HMENU 不归 COM 对象所有：QueryContextMenu 之后由调用方销毁。
        unsafe {
            let _ = DestroyMenu(self.hmenu);
        }
    }
}

/// owner-draw 消息的接收者（按 Shell 实际支持的最高级别选）。
#[derive(Clone)]
enum Handler {
    V3(IContextMenu3),
    V2(IContextMenu2),
    Base,
}

impl Handler {
    fn level(&self) -> MenuLevel {
        match self {
            Self::V3(_) => MenuLevel::V3,
            Self::V2(_) => MenuLevel::V2,
            Self::Base => MenuLevel::Base,
        }
    }
}

thread_local! {
    /// 最近一次 query 留下的菜单，等 invoke_queried 用。
    static QUERY: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// TrackPopupMenuEx 模态循环期间当前菜单的 owner-draw 处理器，供宿主窗口 WndProc 取。
    static ACTIVE: RefCell<Option<Handler>> = const { RefCell::new(None) };
    /// 宿主窗口句柄（存 isize：本 crate 之外不出现 HWND，见 lib.rs 的约定）。
    static HOST: Cell<isize> = const { Cell::new(0) };
    /// 主线程 apartment 只探测/初始化一次。
    static APARTMENT: Cell<Option<Apartment>> = const { Cell::new(None) };
}

/// 主线程只初始化一次 COM 并保持。
///
/// gpui_platform_windows 在 WindowsPlatform::new 里已经调过 OleInitialize（等价 STA），
/// 所以这里通常拿到 S_FALSE；RPC_E_CHANGED_MODE 说明线程已被初始化成别的 apartment，
/// 那时不能再改，只能如实报告实际类型。
fn apartment() -> Apartment {
    APARTMENT.with(|slot| {
        if let Some(apartment) = slot.get() {
            return apartment;
        }
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let apartment = if hr.is_ok() {
            Apartment::Sta
        } else if hr == RPC_E_CHANGED_MODE {
            probe_apartment()
        } else {
            Apartment::Other
        };
        slot.set(Some(apartment));
        apartment
    })
}

fn probe_apartment() -> Apartment {
    let mut kind = APTTYPE::default();
    let mut qualifier = APTTYPEQUALIFIER::default();
    if unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }.is_err() {
        return Apartment::Other;
    }
    if kind == APTTYPE_STA || kind == APTTYPE_MAINSTA {
        Apartment::Sta
    } else if kind == APTTYPE_MTA {
        Apartment::Mta
    } else {
        Apartment::Other
    }
}
/// 绝对 PIDL 的所有权守卫：ILFree 必须配对，否则每次右键都漏一块 SHELL 分配的内存.
struct Pidl(*mut ITEMIDLIST);

impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ILFree(Some(self.0 as *const ITEMIDLIST)) };
        }
    }
}

/// 显示路径 → 绝对 PIDL。
///
/// 用 SHParseDisplayName 而不是 ILCreateFromPathW：前者按 Shell 命名空间解析，
/// 后者只认文件系统形态；UNC 与长路径都靠前者。
fn parse_pidl(path: &str) -> Result<Pidl, String> {
    let wide = wide(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe {
        SHParseDisplayName(
            PCWSTR(wide.as_ptr()),
            None::<&IBindCtx>,
            &mut pidl,
            0,
            None,
        )
    }
    .map_err(|err| format!("SHParseDisplayName({path}) failed: 0x{:08x}", err.code().0 as u32))?;
    if pidl.is_null() {
        return Err(format!("SHParseDisplayName({path}) returned a null PIDL"));
    }
    Ok(Pidl(pidl))
}

pub fn rename_drive(path: &str, name: &str) -> Result<(), String> {
    use windows::Win32::System::Com::CoUninitialize;
    use windows::Win32::UI::Shell::SHGDN_NORMAL;

    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(|err| err.to_string())?;
    let result = (|| {
        let pidl = parse_pidl(path)?;
        let mut child = std::ptr::null_mut();
        let folder: IShellFolder = unsafe { SHBindToParent(pidl.0, Some(&mut child)) }
            .map_err(|err| err.to_string())?;
        let name = wide(name);
        unsafe { folder.SetNameOf(None, child, PCWSTR(name.as_ptr()), SHGDN_NORMAL, None) }
            .map_err(|err| err.to_string())
    })();
    unsafe { CoUninitialize() };
    result
}

/// 文件行的菜单：父目录的 IShellFolder + 每个选中项的子 PIDL。
///
/// 多选时传多个子 PIDL —— Shell 据此给出合并后的菜单（含第三方扩展的批量命令）。
fn selection_menu(paths: &[String], hwnd: HWND) -> Result<IContextMenu, String> {
    let mut pidls = Vec::with_capacity(paths.len());
    for path in paths {
        pidls.push(parse_pidl(path)?);
    }
    // 父目录用第一项的：GetUIObjectOf 要求所有子 PIDL 同属一个 IShellFolder，
    // 而本应用的多选永远落在当前目录里（跨目录多选要等搜索/拖放那一步）。
    let mut first_child: *mut ITEMIDLIST = std::ptr::null_mut();
    let folder: IShellFolder = unsafe { SHBindToParent(pidls[0].0, Some(&mut first_child)) }
        .map_err(|err| format!("SHBindToParent failed: 0x{:08x}", err.code().0 as u32))?;
    let children: Vec<*const ITEMIDLIST> = pidls
        .iter()
        .map(|pidl| unsafe { ILFindLastID(pidl.0) } as *const ITEMIDLIST)
        .collect();
    unsafe { folder.GetUIObjectOf::<IContextMenu>(hwnd, &children, None) }.map_err(|err| {
        format!(
            "GetUIObjectOf(IContextMenu) failed: 0x{:08x}",
            err.code().0 as u32
        )
    })
}

/// 空白处的菜单：当前目录的视图对象菜单（查看/排序/新建/粘贴/刷新 + 目录背景扩展项）。
fn background_menu(dir: &str, hwnd: HWND) -> Result<IContextMenu, String> {
    let pidl = parse_pidl(dir)?;
    let folder: IShellFolder =
        unsafe { SHBindToObject(None::<&IShellFolder>, pidl.0, None::<&IBindCtx>) }.map_err(
            |err| format!("SHBindToObject({dir}) failed: 0x{:08x}", err.code().0 as u32),
        )?;
    unsafe { folder.CreateViewObject::<IContextMenu>(hwnd) }.map_err(|err| {
        format!(
            "CreateViewObject(IContextMenu) failed for {dir}: 0x{:08x}",
            err.code().0 as u32
        )
    })
}

/// QueryContextMenu 的 uFlags。
///
/// CMF_EXPLORE 与 Qt 线一致；Shift 追加 CMF_EXTENDEDVERBS，这是经典菜单里
/// "打开方式/发送到"等扩展动词的入口（Explorer 的 Shift+右键走同一套）。
fn query_flags(shift: bool) -> u32 {
    CMF_NORMAL | CMF_EXPLORE | if shift { CMF_EXTENDEDVERBS } else { 0 }
}

/// 让 Shell 把条目填进一个新的 HMENU；是否需要读出条目由调用方决定。
fn populate_menu(menu: &IContextMenu, shift: bool) -> Result<HMENU, String> {
    let hmenu = unsafe { CreatePopupMenu() }
        .map_err(|err| format!("CreatePopupMenu failed: 0x{:08x}", err.code().0 as u32))?;
    let hr = unsafe { menu.QueryContextMenu(hmenu, 0, CMD_FIRST, CMD_LAST, query_flags(shift)) };
    if hr.is_err() {
        unsafe {
            let _ = DestroyMenu(hmenu);
        }
        return Err(format!("QueryContextMenu failed: 0x{:08x}", hr.0 as u32));
    }
    Ok(hmenu)
}

fn build_menu(menu: &IContextMenu, shift: bool) -> Result<(HMENU, Handler, Vec<MenuItem>), String> {
    let hmenu = populate_menu(menu, shift)?;
    let items = match read_items(hmenu, false) {
        Ok(items) => items,
        Err(err) => {
            unsafe {
                let _ = DestroyMenu(hmenu);
            }
            return Err(err);
        }
    };
    Ok((hmenu, handler_for(menu), items))
}

fn handler_for(menu: &IContextMenu) -> Handler {
    if let Ok(menu3) = menu.cast::<IContextMenu3>() {
        Handler::V3(menu3)
    } else if let Ok(menu2) = menu.cast::<IContextMenu2>() {
        Handler::V2(menu2)
    } else {
        Handler::Base
    }
}

/// 读整个 HMENU：文本、id、禁用/默认/勾选、子菜单、图标位图。
fn read_items(hmenu: HMENU, copy_bitmaps: bool) -> Result<Vec<MenuItem>, String> {
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    if count < 0 {
        return Err("GetMenuItemCount failed".to_string());
    }
    let mut items = Vec::with_capacity(count as usize);
    let mut separator_before = false;
    let mut text_buffer = vec![0u16; 256];
    for index in 0..count as u32 {
        let info = loop {
            text_buffer[0] = 0;
            let mut info = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_SUBMENU | MIIM_BITMAP | MIIM_STRING,
                dwTypeData: PWSTR(text_buffer.as_mut_ptr()),
                cch: text_buffer.len() as u32,
                ..Default::default()
            };
            unsafe { GetMenuItemInfoW(hmenu, index, true, &mut info) }.map_err(|err| {
                format!("GetMenuItemInfoW({index}) failed: 0x{:08x}", err.code().0 as u32)
            })?;
            // cch 不含结尾的 NUL；恰好填满时扩容重读，避免截断长标签。
            if info.fType.0 & MFT_SEPARATOR.0 != 0
                || text_buffer[0] == 0
                || (info.cch as usize) < text_buffer.len() - 1
            {
                break info;
            }
            text_buffer.resize((text_buffer.len() * 2).max(info.cch as usize + 2), 0);
        };
        if info.fType.0 & MFT_SEPARATOR.0 != 0 {
            separator_before = !items.is_empty();
            continue;
        }
        let text = if text_buffer[0] == 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&text_buffer[..info.cch as usize])
        };
        // Small constants refer to predefined or owner-drawn images;
        // only HBITMAPs are safe to pass to GDI for pixel extraction.
        let image = !(-1..=11).contains(&(info.hbmpItem.0 as isize));
        let bitmap = if image && copy_bitmaps { crate::shell_icons::menu_bitmap(info.hbmpItem) } else { None };
        items.push(MenuItem {
            position: index,
            id: info.wID,
            text,
            enabled: info.fState.0 & MFS_DISABLED.0 == 0,
            default: info.fState.0 & MFS_DEFAULT.0 != 0,
            checked: info.fState.0 & MFS_CHECKED.0 != 0,
            submenu: !info.hSubMenu.0.is_null(),
            image,
            separator_before: std::mem::take(&mut separator_before),
            bitmap,
            owner: None,
        });
    }
    Ok(items)
}

// ---- 菜单宿主窗口 ----

/// 懒创建宿主窗口：一个隐藏的 WS_POPUP，只用来当 TrackPopupMenuEx 的 owner。
///
/// 为什么不直接用 GPUI 的 HWND：owner-draw 消息只会送到菜单 owner 窗口的过程函数，
/// 用 GPUI 的窗口就得在弹出期间 subclass 它的 WndProc，风险远高于自己开一个空壳窗口。
fn host_window() -> Result<HWND, String> {
    let cached = HOST.with(|cell| cell.get());
    if cached != 0 {
        return Ok(HWND(cached as *mut c_void));
    }
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|err| format!("GetModuleHandleW failed: 0x{:08x}", err.code().0 as u32))?;
    let instance = HINSTANCE(module.0);
    let class = wide(HOST_CLASS);
    let window_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(host_proc),
        hInstance: instance,
        lpszClassName: PCWSTR(class.as_ptr()),
        ..Default::default()
    };
    // 同名类重复注册返回 0（ERROR_CLASS_ALREADY_EXISTS）：进程内只注册一次，重复不是错误。
    unsafe { RegisterClassExW(&window_class) };
    let hwnd = unsafe {
        CreateWindowExW(
            // 不进任务栏 / Alt+Tab：它只是菜单宿主，不是用户能看见的窗口。
            WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR(class.as_ptr()),
            WS_POPUP,
            -32000,
            -32000,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .map_err(|err| format!("CreateWindowExW({HOST_CLASS}) failed: 0x{:08x}", err.code().0 as u32))?;
    HOST.with(|cell| cell.set(hwnd.0 as isize));
    Ok(hwnd)
}

/// 宿主窗口过程：把菜单消息转给当前 IContextMenu3 / IContextMenu2。
///
/// 这一层是 owner-draw 第三方项能正常显示的全部原因：扩展在 WM_MEASUREITEM /
/// WM_DRAWITEM 里自己画项，不转发就只剩空白。
unsafe extern "system" fn host_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if is_menu_message(msg) {
        if let Some(result) = forward_menu_message(msg, wparam, lparam) {
            return result;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn is_menu_message(msg: u32) -> bool {
    matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR | WM_MENUSELECT
    )
}

/// 返回 Some 表示扩展已经处理了这条消息（LRESULT 就是它的答复）。
///
/// 降级顺序：IContextMenu3::HandleMenuMsg2 -> IContextMenu2::HandleMenuMsg -> 交回 DefWindowProc。
/// 少数扩展 QI 得到 IContextMenu3 却只在 IContextMenu2 上实现了处理，所以要真的退一层。
fn forward_menu_message(msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    // clone 一份再松开 RefCell：扩展在处理消息时可能反过来查菜单（重入），
    // 攥着借用不放会直接 panic。
    let handler = ACTIVE.with(|slot| slot.borrow().clone())?;
    let mut result = LRESULT(0);
    match &handler {
        Handler::V3(menu) => {
            if unsafe { menu.HandleMenuMsg2(msg, wparam, lparam, Some(&mut result)) }.is_ok() {
                return Some(result);
            }
            if unsafe { menu.HandleMenuMsg(msg, wparam, lparam) }.is_ok() {
                return Some(result);
            }
            None
        }
        Handler::V2(menu) => unsafe { menu.HandleMenuMsg(msg, wparam, lparam) }
            .is_ok()
            .then_some(result),
        Handler::Base => None,
    }
}

// ---- 弹出与执行 ----

/// 弹菜单，返回用户选中的菜单命令 id（取消返回 None）。
fn popup(hmenu: HMENU, handler: &Handler, hwnd: HWND, at: (i32, i32)) -> Option<u32> {
    // 模态循环期间 WndProc 要靠它找 owner-draw 处理器。
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(handler.clone()));
    // 官方要求：owner 是前台窗口，否则点菜单外面收不起来。
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    let command = unsafe {
        TrackPopupMenuEx(
            hmenu,
            // TPM_RETURNCMD：命令由我们自己交给 InvokeCommand，而不是等 WM_COMMAND。
            (TPM_RETURNCMD | TPM_LEFTBUTTON | TPM_RIGHTBUTTON).0,
            at.0,
            at.1,
            hwnd,
            None,
        )
    };
    ACTIVE.with(|slot| slot.borrow_mut().take());
    // 经典收尾：模态循环里残留的鼠标捕获/激活要靠这条空消息松开
    // （不 post 的话下一次点击偶尔会落在菜单已经消失的位置上）。
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    }
    (command.0 > 0).then_some(command.0 as u32)
}

/// 执行一个菜单命令。
///
/// idCmdFirst = 1，所以菜单命令 id 到 verb 偏移的换算是 id - 1；偏移 0 是 Shell 的
/// 默认动词占位（id 0 不会出现在我们读到的列表里，但保留这条映射不会错）。
fn invoke(menu: &IContextMenu, hwnd: HWND, id: u32, id_first: u32) -> Result<(), String> {
    let offset = id.saturating_sub(id_first);
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        // CMIC_MASK_UNICODE：同时给 ANSI 的 lpVerb 与宽字符的 lpVerbW，
        // 扩展才不会把一个资源 id 当成 ANSI 字符串去解释。
        fMask: CMIC_MASK_UNICODE,
        hwnd,
        lpVerb: PCSTR(offset as usize as *const u8),
        lpVerbW: PCWSTR(offset as usize as *const u16),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        menu.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO)
    }
    .map_err(|err| format!("InvokeCommand(id={id}) failed: 0x{:08x}", err.code().0 as u32))
}

/// 鼠标当前的屏幕坐标（物理像素）。
///
/// TrackPopupMenuEx 要的是屏幕物理坐标；GPUI 给的是窗口内逻辑坐标，窗口几何还含
/// DWM 阴影外框（notes-rust-m0 §3.9），从事件坐标反推容易差一条边。直接在点击时问
/// GetCursorPos 最准 —— 调用方要把结果带上，因为弹菜单比点击晚一帧。
pub fn cursor_screen_position() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some((point.x, point.y))
}

// ---- 对外 API ----

/// 只查询文件行菜单，不弹出：给自动化验收用。
///
/// 查过的菜单会留在 thread_local 里，invoke_queried 可以接着执行其中一项。
pub fn query_selection(paths: &[String], shift: bool) -> Result<MenuSummary, String> {
    if paths.is_empty() {
        return Err("contextMenu: selection is empty".to_string());
    }
    let started = Instant::now();
    let apartment = apartment();
    // 查询阶段没有窗口也无所谓：GetUIObjectOf 的 hwndOwner 允许为空。
    let hwnd = host_window().unwrap_or_default();
    let menu = selection_menu(paths, hwnd)?;
    let (hmenu, handler, items) = build_menu(&menu, shift)?;
    let summary = MenuSummary {
        items: items.clone(),
        level: handler.level(),
        extended: shift,
        apartment,
        ms: started.elapsed().as_millis() as u64,
    };
    QUERY.with(|slot| {
        *slot.borrow_mut() = Some(Session {
            menu,
            hmenu,
            id_first: CMD_FIRST,
            items,
        });
    });
    Ok(summary)
}

/// 只查询目录背景菜单，不弹出。
pub fn query_background(dir: &str, shift: bool) -> Result<MenuSummary, String> {
    let started = Instant::now();
    let apartment = apartment();
    let hwnd = host_window().unwrap_or_default();
    let menu = background_menu(dir, hwnd)?;
    let (hmenu, handler, items) = build_menu(&menu, shift)?;
    let summary = MenuSummary {
        items: items.clone(),
        level: handler.level(),
        extended: shift,
        apartment,
        ms: started.elapsed().as_millis() as u64,
    };
    QUERY.with(|slot| {
        *slot.borrow_mut() = Some(Session {
            menu,
            hmenu,
            id_first: CMD_FIRST,
            items,
        });
    });
    Ok(summary)
}

/// 真弹出文件行菜单，返回被执行的菜单命令 id（用户取消则 None）。
///
/// at 是屏幕物理坐标；None 时用调用瞬间的 GetCursorPos。
pub fn show_selection(
    paths: &[String],
    shift: bool,
    at: Option<(i32, i32)>,
) -> Result<Option<u32>, String> {
    if paths.is_empty() {
        return Err("contextMenu: selection is empty".to_string());
    }
    let _apartment = apartment();
    let hwnd = host_window()?;
    let menu = selection_menu(paths, hwnd)?;
    show_and_invoke(&menu, hwnd, shift, at)
}

/// 真弹出目录背景菜单。
pub fn show_background(
    dir: &str,
    shift: bool,
    at: Option<(i32, i32)>,
) -> Result<Option<u32>, String> {
    let _apartment = apartment();
    let hwnd = host_window()?;
    let menu = background_menu(dir, hwnd)?;
    show_and_invoke(&menu, hwnd, shift, at)
}

fn show_and_invoke(
    menu: &IContextMenu,
    hwnd: HWND,
    shift: bool,
    at: Option<(i32, i32)>,
) -> Result<Option<u32>, String> {
    // show 用的是一次性菜单：不覆盖 query 留下的会话（两者互不干扰）。
    let hmenu = populate_menu(menu, shift)?;
    let handler = handler_for(menu);
    let point = match at {
        Some(point) => Some(point),
        None => cursor_screen_position(),
    };
    let chosen = point.and_then(|point| popup(hmenu, &handler, hwnd, point));
    unsafe {
        let _ = DestroyMenu(hmenu);
    }
    if let Some(id) = chosen {
        invoke(menu, hwnd, id, CMD_FIRST)?;
    }
    Ok(chosen)
}

/// 读某个菜单项的规范动词（GetCommandString(GCS_VERBW)）。
///
/// 只给探针核对"菜单 id 到 verb 偏移"的映射用。列表路径刻意不调用它：第三方扩展的
/// GetCommandString 历史上崩过（Qt 线为此改成按文本匹配），单条显式查询风险可控。
pub fn item_verb(id: u32) -> Result<String, String> {
    let _apartment = apartment();
    let (menu, id_first) = QUERY.with(|slot| {
        let session = slot.borrow();
        let Some(session) = session.as_ref() else {
            return Err("contextMenu: no menu has been queried yet".to_string());
        };
        if !session.items.iter().any(|item| item.id == id) {
            return Err(format!("contextMenu: id {id} is not in the last query"));
        }
        Ok((session.menu.clone(), session.id_first))
    })?;
    let offset = id.saturating_sub(id_first) as usize;
    let mut buffer = [0u16; 260];
    unsafe {
        menu.GetCommandString(
            offset,
            GCS_VERBW,
            None,
            PSTR(buffer.as_mut_ptr() as *mut u8),
            buffer.len() as u32,
        )
    }
    .map_err(|err| {
        format!(
            "GetCommandString(id={id}, offset={offset}) failed: 0x{:08x}",
            err.code().0 as u32
        )
    })?;
    let len = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..len]))
}

/// 执行最近一次 query 菜单里的一项。
///
/// 破坏性项（删除/移动/压缩）由调用方自己决定要不要碰；探针只用
/// 打开/属性/复制这类安全项。
pub fn invoke_queried(id: u32) -> Result<(), String> {
    let _apartment = apartment();
    let hwnd = host_window()?;
    // 借出而不是取出：探针可以对同一次 query 连续执行多项。
    // 借用必须在 InvokeCommand 之前松开 —— 属性对话框会跑自己的消息循环。
    let (menu, id_first, known) = QUERY.with(|slot| {
        let session = slot.borrow();
        let Some(session) = session.as_ref() else {
            return Err("contextMenu: no menu has been queried yet".to_string());
        };
        Ok((
            session.menu.clone(),
            session.id_first,
            session.items.iter().any(|item| item.id == id),
        ))
    })?;
    if !known {
        return Err(format!("contextMenu: id {id} is not in the last query"));
    }
    invoke(&menu, hwnd, id, id_first)
}

// 自绘菜单每次都新建会话。IContextMenu 和 HMENU 始终留在创建它们的 STA；
// 只复用已经释放会话的线程和宿主窗口，避免扩展阻塞时拖住下一次右键。
pub enum MenuSource {
    Selection { paths: Vec<String>, directories: Option<bool> },
    Background(String),
}

enum WorkerCommand {
    List(Vec<u32>, std::sync::mpsc::Sender<Result<Vec<MenuItem>, String>>),
    Invoke(Vec<u32>, u32, isize, std::sync::mpsc::Sender<Result<(), String>>),
}

struct MenuJob {
    source: MenuSource,
    commands: std::sync::mpsc::Receiver<WorkerCommand>,
    ready: std::sync::mpsc::Sender<Result<Vec<MenuItem>, String>>,
    timings: std::sync::Arc<std::sync::OnceLock<MenuTimings>>,
}

#[derive(Clone, Copy)]
pub struct MenuTimings {
    pub bind_ms: u64,
    pub query_ms: u64,
    pub read_ms: u64,
    pub owners_ms: u64,
}

static IDLE_MENU_THREAD: std::sync::Mutex<Option<std::sync::mpsc::Sender<MenuJob>>> =
    std::sync::Mutex::new(None);

#[derive(Clone)]
pub struct MenuWorker {
    commands: std::sync::mpsc::Sender<WorkerCommand>,
    timings: std::sync::Arc<std::sync::OnceLock<MenuTimings>>,
}

impl MenuWorker {
    pub fn start(source: MenuSource) -> Result<(Self, std::sync::mpsc::Receiver<Result<Vec<MenuItem>, String>>), String> {
        use std::sync::mpsc;
        let (send, commands) = mpsc::channel();
        let (ready, pending) = mpsc::channel();
        let worker = Self { commands: send, timings: Default::default() };
        let mut job = MenuJob { source, commands, ready, timings: worker.timings.clone() };
        let idle = IDLE_MENU_THREAD.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        if let Some(idle) = idle {
            match idle.send(job) {
                Ok(()) => return Ok((worker, pending)),
                Err(error) => job = error.0,
            }
        }
        std::thread::Builder::new().name("bosun-shell-menu".into())
            .spawn(move || menu_thread(job)).map_err(|err| err.to_string())?;
        Ok((worker, pending))
    }

    pub fn timings(&self) -> Option<MenuTimings> {
        self.timings.get().copied()
    }

    pub fn list(&self, path: Vec<u32>) -> Result<std::sync::mpsc::Receiver<Result<Vec<MenuItem>, String>>, String> {
        let (send, receive) = std::sync::mpsc::channel();
        self.commands.send(WorkerCommand::List(path, send)).map_err(|_| "Windows 菜单已关闭".to_string())?;
        Ok(receive)
    }

    pub fn invoke(&self, path: Vec<u32>, id: u32, owner: isize) -> Result<std::sync::mpsc::Receiver<Result<(), String>>, String> {
        let (send, receive) = std::sync::mpsc::channel();
        self.commands.send(WorkerCommand::Invoke(path, id, owner, send)).map_err(|_| "Windows 菜单已关闭".to_string())?;
        Ok(receive)
    }
}

fn menu_thread(mut job: MenuJob) {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;
    use windows::Win32::System::Com::CoUninitialize;

    if apartment() != Apartment::Sta {
        let _ = job.ready.send(Err("无法初始化 Windows Shell 菜单".into()));
        return;
    }
    loop {
        run_menu_job(job);
        let (send, receive) = mpsc::channel();
        {
            let mut idle = IDLE_MENU_THREAD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if idle.is_some() { break; }
            *idle = Some(send);
        }
        let next = loop {
            pump_menu_messages();
            match receive.recv_timeout(Duration::from_secs(1)) {
                Ok(next) => break Some(next),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break None,
            }
        };
        let Some(next) = next else { break };
        job = next;
    }
    close();
    unsafe { CoUninitialize(); }
}

fn pump_menu_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

fn run_menu_job(job: MenuJob) {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;
    let MenuJob { source, commands, ready, timings } = job;
    let initial = (|| {
        let started = Instant::now();
        let hwnd = host_window().unwrap_or_default();
        let menu = match &source {
            MenuSource::Selection { paths, .. } if !paths.is_empty() => selection_menu(paths, hwnd)?,
            MenuSource::Selection { .. } => return Err("contextMenu: selection is empty".into()),
            MenuSource::Background(path) => background_menu(path, hwnd)?,
        };
        let bound = Instant::now();
        let hmenu = populate_menu(&menu, false)?;
        QUERY.with(|slot| *slot.borrow_mut() = Some(Session {
            menu, hmenu, id_first: CMD_FIRST, items: Vec::new(),
        }));
        let queried = Instant::now();
        let mut items = worker_list(&[], true)?;
        let read = Instant::now();
        menu_owners::attribute(&source, &mut items);
        let _ = timings.set(MenuTimings {
            bind_ms: (bound - started).as_millis() as u64,
            query_ms: (queried - bound).as_millis() as u64,
            read_ms: (read - queried).as_millis() as u64,
            owners_ms: read.elapsed().as_millis() as u64,
        });
        Ok(items)
    })();
    let ready_to_read = initial.is_ok();
    if ready.send(initial).is_ok() && ready_to_read {
        loop {
            pump_menu_messages();
            match commands.recv_timeout(Duration::from_millis(25)) {
                Ok(WorkerCommand::List(path, reply)) => {
                    let result = worker_list(&path, true).map(|mut items| {
                        if path.is_empty() { menu_owners::attribute(&source, &mut items); }
                        items
                    });
                    let _ = reply.send(result);
                }
                Ok(WorkerCommand::Invoke(path, id, owner, reply)) => {
                    let result = worker_list(&path, false).and_then(|items| {
                        if !(CMD_FIRST..=CMD_LAST).contains(&id)
                            || !items.iter().any(|item| item.id == id && item.enabled && !item.submenu)
                        {
                            return Err("Windows 菜单项目已改变".into());
                        }
                        let menu = QUERY.with(|slot| slot.borrow().as_ref().map(|session| session.menu.clone()))
                            .ok_or_else(|| "Windows 菜单已关闭".to_string())?;
                        invoke(&menu, HWND(owner as *mut c_void), id, CMD_FIRST)
                    });
                    let _ = reply.send(result);
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    drop(QUERY.with(|slot| slot.borrow_mut().take()));
}

fn worker_list(path: &[u32], initialize: bool) -> Result<Vec<MenuItem>, String> {
    use windows::Win32::UI::WindowsAndMessaging::GetSubMenu;
    let (mut menu, handler) = QUERY.with(|slot| {
        let slot = slot.borrow();
        slot.as_ref().map(|session| (session.hmenu, handler_for(&session.menu)))
    }).ok_or_else(|| "Windows 菜单已关闭".to_string())?;

    if initialize && path.is_empty() {
        ACTIVE.with(|slot| *slot.borrow_mut() = Some(handler.clone()));
        forward_menu_message(WM_INITMENUPOPUP, WPARAM(menu.0 as usize), LPARAM(0));
        ACTIVE.with(|slot| slot.borrow_mut().take());
    }
    for &position in path {
        menu = unsafe { GetSubMenu(menu, position as i32) };
        if menu.0.is_null() {
            return Err("找不到 Windows 子菜单".into());
        }
        if initialize {
            ACTIVE.with(|slot| *slot.borrow_mut() = Some(handler.clone()));
            forward_menu_message(WM_INITMENUPOPUP, WPARAM(menu.0 as usize), LPARAM(position as isize));
            ACTIVE.with(|slot| slot.borrow_mut().take());
        }
    }
    read_items(menu, initialize)
}

/// 释放 query 留下的菜单对象与宿主窗口。
///
/// 为什么需要它：Shell 的 IContextMenu（尤其第三方扩展）在进程退出路径上被释放时
/// 可能阻塞十几秒甚至更久（自检实测 45s 仍未退出）。退出前显式收掉，退出就干净了。
pub fn close() {
    // 先收回菜单：Release 走的是扩展自己的实现，越早越好。
    QUERY.with(|slot| {
        slot.borrow_mut().take();
    });
    let host = HOST.with(|cell| cell.replace(0));
    if host != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(host as *mut c_void));
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, MF_SEPARATOR, MF_STRING};

    #[test]
    fn reads_long_and_short_labels_without_truncating_or_carrying_text_over() {
        let hmenu = unsafe { CreatePopupMenu() }.unwrap();
        let long = format!("{}\tCtrl+K", "长标签".repeat(100));
        unsafe {
            AppendMenuW(hmenu, MF_STRING, 1, PCWSTR(wide(&long).as_ptr())).unwrap();
            AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null()).unwrap();
            AppendMenuW(hmenu, MF_STRING, 2, PCWSTR(wide("短").as_ptr())).unwrap();
        }
        let items = read_items(hmenu, false);
        let _ = unsafe { DestroyMenu(hmenu) };
        let items = items.unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, long);
        assert_eq!(items[1].text, "短");
        assert!(items[1].separator_before);
    }
}
