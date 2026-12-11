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
    SHCONTF_INCLUDEHIDDEN, SHCONTF_NONFOLDERS, SHGDN_FORPARSING,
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
            let Ok(parsing) = display_name(&folder, pidl.0) else {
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

unsafe fn display_name(folder: &IShellFolder, pidl: *mut ITEMIDLIST) -> Result<String, String> {
    let mut strret = STRRET::default();
    folder
        .GetDisplayNameOf(pidl, SHGDN_FORPARSING, &mut strret)
        .map_err(|err| {
            format!(
                "restore: GetDisplayNameOf 失败: 0x{:08X}",
                err.code().0 as u32
            )
        })?;
    let mut buffer = [0u16; TEXT_LEN];
    StrRetToBufW(&mut strret, Some(pidl), &mut buffer)
        .map_err(|err| format!("restore: StrRetToBufW 失败: 0x{:08X}", err.code().0 as u32))?;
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
