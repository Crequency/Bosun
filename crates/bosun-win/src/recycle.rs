//! 回收站还原（M2c）：撤销"删除到回收站"的唯一可靠路径。
//!
//! 为什么不能用 IFileOperation::MoveItem 把 $R 文件搬回去（实测失败，见
//! docs/notes-rust-m2.md §17）：PostDeleteItem 给的"回收站条目"解析名其实是文件系统路径
//! （C:\$Recycle.Bin\<SID>\$RXXXXXX.txt），IFileOperation 把它当一个**普通隐藏文件**搬走，
//! PerformOperations 返回 S_OK，原文件却没回到原位 —— 回收站的还原语义（按 $I 元数据
//! 把条目放回原路径、必要时重建目录）只存在于 Shell 的回收站命名空间里。
//!
//! 所以这里走 Explorer 自己走的那条路：打开回收站文件夹（CLSID 645FF040...），枚举出
//! 目标条目的**子 PIDL**，用 IShellFolder::GetUIObjectOf 拿到这些条目的 IContextMenu，
//! 找到"还原"（规范动词 undelete）并 InvokeCommand。一个菜单调用可以还原多条。
//!
//! 三条实现约束：
//! 1. 必须在 STA 线程上调用（file-ops 队列线程本来就是，见 file_ops 的模块头）；
//! 2. 枚举出来的 PIDL 归调用方释放，必须 CoTaskMemFree，否则每次撤销漏一块 Shell 内存；
//! 3. 找不到 undelete 动词时必须**报错而不是猜**：猜错会执行到"永久删除"，那是不可撤销的。

use std::ffi::c_void;

use windows::core::{PCSTR, PCWSTR, PSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    IContextMenu, IEnumIDList, IShellFolder, SHBindToObject, SHParseDisplayName, StrRetToBufW,
    CMF_NORMAL, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, GCS_VERBW, SHCONTF_FOLDERS,
    SHCONTF_INCLUDEHIDDEN, SHCONTF_NONFOLDERS, SHGDN_FORPARSING, SHGDN_NORMAL, SHGDNF,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, HMENU, MENU_ITEM_MASK,
    MENUITEMINFOW, MIIM_ID, MIIM_STRING, SW_SHOWNORMAL,
};

/// 回收站（每个用户的视图，跨卷汇总）的 Shell 命名空间 CLSID。
const RECYCLE_BIN_CLSID: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";
/// 菜单命令 id 的起点：偏移 0 是 Shell 的默认动词占位，与我们自己的菜单一样从 1 起。
const CMD_FIRST: u32 = 1;
const CMD_LAST: u32 = 0x7FFF;
/// CMIC_MASK_UNICODE：windows crate 没有导出（shlobj.h 里是 0x4000）。
/// 不给它，扩展会把资源 id 当 ANSI 字符串解释，InvokeCommand 会错到底。
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
/// 菜单文字缓冲："还原(&E)" 这种量级，260 足够。
const TEXT_LEN: usize = 260;

/// 枚举出来的子 PIDL：Shell 分配，必须由我们 CoTaskMemFree。
struct OwnerPidl(*mut ITEMIDLIST);

impl Drop for OwnerPidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const c_void)) };
        }
    }
}

/// 把回收站里的条目还原到原位置。
///
/// pairs = (回收站条目的解析名, 原始完整路径)。解析名只用最后一段（$RXXXX.txt）来匹配
/// 回收站里的条目 —— 那是 Shell 在条目上的稳定标识。
///
/// 返回参与还原的条目数；找不到条目、找不到还原动词都返回 Err（宁可报错也不猜命令）。
pub fn restore(pairs: &[(String, String)]) -> Result<usize, String> {
    if pairs.is_empty() {
        return Err("restore: items 不能为空".to_string());
    }
    let wanted: Vec<String> = pairs
        .iter()
        .filter_map(|(recycled, _)| last_segment(recycled))
        .collect();
    if wanted.is_empty() {
        return Err("restore: 回收站条目名无法解析".to_string());
    }

    unsafe {
        let folder = bitbucket_folder()?;
        let mut enum_list: Option<IEnumIDList> = None;
        // INCLUDEHIDDEN：$R 条目本身带隐藏属性，不加这个枚举不到东西。
        let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32;
        if folder
            .EnumObjects(HWND::default(), flags, &mut enum_list)
            .is_err()
        {
            return Err("restore: 无法枚举回收站条目".to_string());
        }
        let enum_list = enum_list.ok_or_else(|| "restore: 回收站枚举器为空".to_string())?;

        let mut matched: Vec<OwnerPidl> = Vec::new();
        loop {
            let mut fetched = 0u32;
            let mut one: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
            if enum_list.Next(&mut one, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            if one[0].is_null() {
                break;
            }
            let pidl = OwnerPidl(one[0]);
            let Ok(parsing) = display_name(&folder, pidl.0, SHGDN_FORPARSING) else {
                continue;
            };
            let Some(name) = last_segment(&parsing) else {
                continue;
            };
            if wanted.iter().any(|want| want.eq_ignore_ascii_case(&name)) {
                matched.push(pidl);
            }
        }
        if matched.is_empty() {
            return Err("restore: 回收站里找不到这些条目（可能已被清空）".to_string());
        }

        let children: Vec<*const ITEMIDLIST> = matched
            .iter()
            .map(|pidl| pidl.0 as *const ITEMIDLIST)
            .collect();
        let menu: IContextMenu = folder
            .GetUIObjectOf(HWND::default(), &children, None)
            .map_err(|err| {
                format!(
                    "restore: GetUIObjectOf(IContextMenu) 失败: 0x{:08X}",
                    err.code().0 as u32
                )
            })?;

        let hmenu = CreatePopupMenu().map_err(|err| {
            format!("restore: CreatePopupMenu 失败: 0x{:08X}", err.code().0 as u32)
        })?;
        let hr = menu.QueryContextMenu(hmenu, 0, CMD_FIRST, CMD_LAST, CMF_NORMAL);
        if hr.is_err() {
            let _ = DestroyMenu(hmenu);
            return Err(format!(
                "restore: QueryContextMenu 失败: 0x{:08X}",
                hr.0 as u32
            ));
        }
        let offset = match restore_offset(&menu, hmenu) {
            Ok(offset) => offset,
            Err(err) => {
                let _ = DestroyMenu(hmenu);
                return Err(err);
            }
        };
        let outcome = invoke(&menu, offset);
        let _ = DestroyMenu(hmenu);
        // 菜单与 PIDL 都必须活到 InvokeCommand 之后：Shell 在调用期间还会回头读它们。
        outcome?;
        drop(matched);
        Ok(wanted.len())
    }
}

unsafe fn bitbucket_folder() -> Result<IShellFolder, String> {
    let wide: Vec<u16> = RECYCLE_BIN_CLSID
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    SHParseDisplayName(
        PCWSTR(wide.as_ptr()),
        None::<&IBindCtx>,
        &mut pidl,
        0,
        None,
    )
    .map_err(|err| {
        format!(
            "restore: SHParseDisplayName({RECYCLE_BIN_CLSID}) 失败: 0x{:08X}",
            err.code().0 as u32
        )
    })?;
    if pidl.is_null() {
        return Err("restore: 回收站 PIDL 为空".to_string());
    }
    let pidl = OwnerPidl(pidl);
    SHBindToObject(None::<&IShellFolder>, pidl.0, None::<&IBindCtx>).map_err(|err| {
        format!(
            "restore: SHBindToObject(回收站) 失败: 0x{:08X}",
            err.code().0 as u32
        )
    })
}

/// 读条目的显示名。`flags` 决定读哪一种：`SHGDN_NORMAL` 是界面上的名字（原始文件名），
/// `SHGDN_FORPARSING` 是回收站里的完整路径（`$R` 名，还原与删元数据都靠它）。
unsafe fn display_name(
    folder: &IShellFolder,
    pidl: *mut ITEMIDLIST,
    flags: SHGDNF,
) -> Result<String, String> {
    let mut strret = STRRET::default();
    folder
        .GetDisplayNameOf(pidl, flags, &mut strret)
        .map_err(|err| {
            format!(
                "recycle: GetDisplayNameOf 失败: 0x{:08X}",
                err.code().0 as u32
            )
        })?;
    let mut buffer = [0u16; TEXT_LEN];
    StrRetToBufW(&mut strret, Some(pidl), &mut buffer)
        .map_err(|err| format!("recycle: StrRetToBufW 失败: 0x{:08X}", err.code().0 as u32))?;
    let len = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..len]))
}

/// 菜单里的一项：真实命令 id + 显示文本。
struct MenuEntry {
    id: u32,
    text: String,
}

/// 读出菜单项的真实命令 id 与文本。
///
/// 为什么不能拿"位置"当 id：QueryContextMenu 期间 Shell 会插入分隔线与子菜单，
/// 它们同样消耗 id 序号，于是 position != (id - idCmdFirst)。用错位置去
/// InvokeCommand 会得到 E_INVALIDARG（0x80070057）—— 这是实测踩到的第一个坑。
unsafe fn menu_entries(hmenu: HMENU) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    let count = GetMenuItemCount(Some(hmenu)).max(0) as u32;
    for position in 0..count {
        let mut buffer = [0u16; TEXT_LEN];
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MENU_ITEM_MASK(MIIM_ID.0 | MIIM_STRING.0),
            dwTypeData: PWSTR(buffer.as_mut_ptr()),
            cch: buffer.len() as u32,
            ..Default::default()
        };
        if GetMenuItemInfoW(hmenu, position, true, &mut info).is_err() {
            continue;
        }
        // id 小于 CMD_FIRST 的是分隔线/占位，不参与命令匹配。
        if info.wID < CMD_FIRST {
            continue;
        }
        let len = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
        entries.push(MenuEntry {
            id: info.wID,
            text: String::from_utf16_lossy(&buffer[..len]),
        });
    }
    entries
}

/// 找"还原"项的菜单命令 id。
///
/// 先看规范动词（undelete / restore，与语言无关），再退回菜单文字（中文「还原」、
/// 英文「Restore」）。两条都不中就直接报错 —— 猜错会执行到"永久删除"。
unsafe fn restore_offset(menu: &IContextMenu, hmenu: HMENU) -> Result<u32, String> {
    let entries = menu_entries(hmenu);
    if entries.is_empty() {
        return Err("restore: 回收站菜单是空的".to_string());
    }
    for entry in &entries {
        let offset = entry.id.saturating_sub(CMD_FIRST) as usize;
        let mut buffer = [0u16; TEXT_LEN];
        if menu
            .GetCommandString(
                offset,
                GCS_VERBW,
                None,
                PSTR(buffer.as_mut_ptr() as *mut u8),
                buffer.len() as u32,
            )
            .is_ok()
        {
            let len = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
            let verb = String::from_utf16_lossy(&buffer[..len]);
            if verb.eq_ignore_ascii_case("undelete") || verb.eq_ignore_ascii_case("restore") {
                return Ok(entry.id);
            }
        }
    }
    for entry in &entries {
        if entry.text.contains("还原") || entry.text.to_ascii_lowercase().contains("restore") {
            return Ok(entry.id);
        }
    }
    Err("restore: 回收站菜单里没有还原项".to_string())
}

unsafe fn invoke(menu: &IContextMenu, id: u32) -> Result<(), String> {
    let offset = id.saturating_sub(CMD_FIRST);
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_UNICODE,
        hwnd: HWND::default(),
        lpVerb: PCSTR(offset as usize as *const u8),
        lpVerbW: PCWSTR(offset as usize as *const u16),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    menu.InvokeCommand(&info as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO)
        .map_err(|err| format!("restore: InvokeCommand 失败: 0x{:08X}", err.code().0 as u32))
}

fn last_segment(path: &str) -> Option<String> {
    let text = path.trim_end_matches(['\\', '/']);
    let name = text.rsplit(['\\', '/']).next()?;
    (!name.is_empty() && name != "$Recycle.Bin").then(|| name.to_string())
}
// ---- M3b：回收站列表 / 清空 / 逐项删除 ----

/// 回收站里的一个条目。
///
/// 名称/时间/原路径来自 Shell 的回收站命名空间 + 同目录 `$I` 元数据文件：
/// 命名空间给"这一条目叫什么、在哪"，`$I` 给"原来在哪、多大、什么时候删的"。
/// 两者都不全（`$I` 缺失时原路径为空），界面按"未知"显示而不是丢条目。
#[derive(Debug, Clone, PartialEq)]
pub struct RecycleItem {
    /// 条目显示名（通常是原始文件名）。
    pub name: String,
    /// 原始完整路径；空串 = 元数据里读不到。
    pub original_path: String,
    /// 删除时间（Unix 毫秒）；0 = 未知。
    pub deleted_ms: i64,
    /// 删除时间的本地时间文本（§YYYY-MM-DD HH:MM§），0 时是 "—"。
    /// 在这里算而不是在 UI 算：时区换算要 FileTimeToLocalFileTime，bosun-ui 不碰 Win32。
    pub deleted_text: String,
    /// 原始大小（字节）。目录为 0 —— 与资源管理器"文件夹不显示大小"一致。
    pub size: u64,
    /// 回收站内部的解析路径（`C:\$Recycle.Bin\<SID>\$RXXXX.txt`）。
    /// 它是还原与逐项删除的稳定标识，也许探针会用。
    pub parsing: String,
}

/// `$I` 元数据解析出来的三项。
#[derive(Debug, Clone, PartialEq)]
pub struct InfoMeta {
    pub original_path: String,
    pub size: u64,
    pub deleted_ms: i64,
}

/// 列出回收站条目（跨卷、按删除时间倒序）。
///
/// 与 `restore` 同一条路径：Shell 回收站命名空间 + `EnumObjects`（含隐藏项）。
/// 不能直接扫 `C:\$Recycle.Bin`：回收站是**跨卷聚合**的视图，其他盘上的条目不在 C: 下。
pub fn list() -> Result<Vec<RecycleItem>, String> {
    ensure_com();
    unsafe {
        let folder = bitbucket_folder()?;
        let mut enum_list: Option<IEnumIDList> = None;
        let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32;
        if folder
            .EnumObjects(HWND::default(), flags, &mut enum_list)
            .is_err()
        {
            return Err("list: 无法枚举回收站条目".to_string());
        }
        let enum_list = enum_list.ok_or_else(|| "list: 回收站枚举器为空".to_string())?;

        let mut items = Vec::new();
        loop {
            let mut fetched = 0u32;
            let mut one: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
            if enum_list.Next(&mut one, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            if one[0].is_null() {
                break;
            }
            let pidl = OwnerPidl(one[0]);
            // 解析名拿不到就跳过这一条：没有 `$R` 名就无法还原、也无法定位 `$I`。
            let Ok(parsing) = display_name(&folder, pidl.0, SHGDN_FORPARSING) else {
                continue;
            };
            let normal = display_name(&folder, pidl.0, SHGDN_NORMAL)
                .unwrap_or_else(|_| last_segment(&parsing).unwrap_or_default());
            let meta = info_path(&parsing)
                .and_then(|info| std::fs::read(info).ok())
                .and_then(|bytes| parse_info(&bytes));
            let (original_path, size, deleted_ms) = match meta {
                Some(meta) => (meta.original_path, meta.size, meta.deleted_ms),
                None => (String::new(), 0, 0),
            };
            // SHGDN_NORMAL 对一部分条目（原目录已不存在的、或某些快捷方式）返回的是
            // 完整路径而不是名字。资源管理器那一列永远只显示名字，所以这里统一取
            // $I 里原路径的最后一段；拿不到才退回 SHGDN_NORMAL 的最后一个分量。
            let name = if normal.contains(['\\', '/']) || normal.trim().is_empty() {
                last_segment(&original_path)
                    .or_else(|| last_segment(&normal))
                    .unwrap_or(normal.clone())
            } else {
                normal
            };
            items.push(RecycleItem {
                name,
                original_path,
                deleted_ms,
                deleted_text: format_unix_ms(deleted_ms),
                size,
                parsing,
            });
        }
        // 最新的删除排在最前面：用户刚删的东西应该一眼看到。
        items.sort_by(|left, right| {
            right
                .deleted_ms
                .cmp(&left.deleted_ms)
                .then_with(|| left.name.cmp(&right.name))
        });
        Ok(items)
    }
}

/// 清空回收站。
///
/// 走 `SHEmptyRecycleBinW` 而不是自己删 `$R`/`$I`：清空要处理所有卷、所有用户的条目
/// 权限边界，还要让 Shell 更新自带的状态。三个标志位都打开 —— 确认框由我们自己的
/// 浮层负责（见 bosun-ui 的回收站视图），系统那套再弹一次就重复了。
pub fn empty() -> Result<(), String> {
    use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
    let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    ensure_com();
    unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), flags) }
        .map_err(|err| format!("empty: SHEmptyRecycleBinW 失败: 0x{:08X}", err.code().0 as u32))
}

/// 逐项永久删除（回收站里的"删除"= 永久删除，不再进回收站）。
///
/// 直接删 `$R` 与配对 `$I`：走 Shell 菜单的 delete 动词要再过一遍 IContextMenu 与
/// 确认流程，而这里已经由调用方确认过了。删只读文件前先清属性 —— 回收站会保留
/// 原始只读属性，不清就会 ERROR_ACCESS_DENIED。
///
/// 返回真正删掉的条目数；单条失败会继续删后面的，错误在结果里汇总。
pub fn remove(parsing_names: &[String]) -> Result<usize, String> {
    if parsing_names.is_empty() {
        return Err("remove: items 不能为空".to_string());
    }
    ensure_com();
    let mut removed = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for parsing in parsing_names {
        let name = last_segment(parsing).unwrap_or_else(|| parsing.clone());
        let target = std::path::Path::new(parsing);
        let outcome = if target.is_dir() {
            remove_tree(target)
        } else {
            remove_file_forced(target)
        };
        match outcome {
            Ok(()) => {
                if let Some(info) = info_path(parsing) {
                    let _ = remove_file_forced(std::path::Path::new(&info));
                }
                removed += 1;
            }
            Err(err) => failures.push(format!("{name}: {err}")),
        }
    }
    if failures.is_empty() {
        Ok(removed)
    } else if removed == 0 {
        Err(format!("remove: {}", failures.join("; ")))
    } else {
        // 部分成功要如实说：界面会显示"删掉 N 项，M 项失败"。
        Err(format!(
            "remove: 删掉 {removed} 项，失败 {} 项（{}）",
            failures.len(),
            failures.join("; ")
        ))
    }
}

fn remove_file_forced(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) => {
            // 只读属性会挡住删除；清成 NORMAL 再来一次（回收站里这类条目不少）。
            clear_attributes(path);
            std::fs::remove_file(path).map_err(|_| err)
        }
    }
}

fn remove_tree(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) => {
            clear_attributes_tree(path);
            std::fs::remove_dir_all(path).map_err(|_| err)
        }
    }
}

fn clear_attributes(path: &std::path::Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_NORMAL};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_ATTRIBUTE_NORMAL);
    }
}

fn clear_attributes_tree(path: &std::path::Path) {
    clear_attributes(path);
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        if child.is_dir() {
            clear_attributes_tree(&child);
        } else {
            clear_attributes(&child);
        }
    }
}

/// `$R` 条目路径 → 配对 `$I` 元数据路径。
fn info_path(parsing: &str) -> Option<String> {
    let (dir, name) = parsing.rsplit_once(['\\', '/'])?;
    let tail = name.strip_prefix("$R")?;
    Some(format!("{dir}\\$I{tail}"))
}

/// 解析 `$I` 元数据。
///
/// 格式（Vista 起一直是这个布局，两个版本只有路径段不同）：
/// ~~~text
/// 0..8    u64  版本（1 = 定长 520 字节路径；2 = 带长度的 UTF-16）
/// 8..16   u64  原始大小
/// 16..24  u64  删除时间（FILETIME）
/// 24..      v2: u32 字符数（含结尾 NUL）+ UTF-16LE 路径
///           v1: 260 个 UTF-16 字符（定长，NUL 截断）
/// ~~~
/// 截断/字段缺失一律返回 None：调用方按"未知"显示，不能猜。
pub fn parse_info(data: &[u8]) -> Option<InfoMeta> {
    if data.len() < 24 {
        return None;
    }
    let version = u64::from_le_bytes(data[0..8].try_into().ok()?);
    let size = u64::from_le_bytes(data[8..16].try_into().ok()?);
    let filetime = u64::from_le_bytes(data[16..24].try_into().ok()?);
    let path = if version >= 2 {
        if data.len() < 28 {
            return None;
        }
        let chars = u32::from_le_bytes(data[24..28].try_into().ok()?) as usize;
        let start = 28;
        // 字符数是"含 NUL"，但真实文件可能只有一半（被截断）——取两者中更小的。
        let available = (data.len() - start) / 2;
        let count = chars.min(available);
        decode_utf16(&data[start..start + count * 2])
    } else {
        let available = ((data.len() - 24) / 2).min(260);
        decode_utf16(&data[24..24 + available * 2])
    };
    let original_path = path.trim_end_matches('\0').trim_end_matches('\\').to_string();
    Some(InfoMeta {
        original_path,
        size,
        deleted_ms: filetime_to_unix_ms(filetime),
    })
}

fn decode_utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// FILETIME（1601-01-01 起的 100ns 计数）→ Unix 毫秒。
fn filetime_to_unix_ms(filetime: u64) -> i64 {
    if filetime == 0 {
        return 0;
    }
    // 1601-01-01 → 1970-01-01 之间是 11644473600 秒。
    let ms = (filetime / 10_000) as i64 - 11_644_473_600_000;
    ms.max(0)
}
/// 本进程/本线程的 COM 只初始化一次（STA）。
///
/// 传 §S_FALSE§（已初始化过）与 §RPC_E_CHANGED_MODE§（线程已是别的 apartment）
/// 都不算错误：回收站命名空间在 STA 与 MTA 下都能用，我们只需要"不像未初始化那样炸"。
fn ensure_com() {
    use std::sync::Once;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    });
}

/// FILETIME（100ns 计数）→ 本地时间文本。
///
/// 为什么在这里算：时区换算是 Win32 的事（FileTimeToLocalFileTime +
/// FileTimeToSystemTime），bosun-ui 不引入 Win32；而 `$I` 里存的本来就是 FILETIME。
pub fn format_filetime(filetime: u64) -> String {
    if filetime == 0 {
        return "—".to_string();
    }
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    use windows::Win32::System::Time::FileTimeToSystemTime;
    let utc = FILETIME {
        dwLowDateTime: filetime as u32,
        dwHighDateTime: (filetime >> 32) as u32,
    };
    let mut local = FILETIME::default();
    let mut parts = SYSTEMTIME::default();
    unsafe {
        if FileTimeToLocalFileTime(&utc, &mut local).is_err()
            || FileTimeToSystemTime(&local, &mut parts).is_err()
        {
            return "—".to_string();
        }
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        parts.wYear, parts.wMonth, parts.wDay, parts.wHour, parts.wMinute
    )
}

/// Unix 毫秒 → 本地时间文本（探针与界面共用同一个格式化）。
pub fn format_unix_ms(ms: i64) -> String {
    if ms <= 0 {
        return "—".to_string();
    }
    // Unix 纪元 → FILETIME：1970-01-01 相对 1601-01-01 差 11644473600 秒。
    let filetime = (ms as i128 + 11_644_473_600_000i128) as u64 * 10_000;
    format_filetime(filetime)
}
