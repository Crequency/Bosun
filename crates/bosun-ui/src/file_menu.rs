//! 先显示常用命令，再异步补入 Windows Shell 菜单项。
use super::{MenuRequest, MenuTarget, RootView};
use bosun_win::context_menu::{CMD_FIRST, CMD_LAST, MenuItem, MenuSource, MenuWorker, shell_text};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

static MENU_ID: AtomicU64 = AtomicU64::new(0);
use crate::{icon_font::icon, theme};
use gpui::{
    AnyElement, ClickEvent, Context, Modifiers, MouseButton, MouseUpEvent, Pixels, Point, Window,
    div, prelude::*, px,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Cut,
    Copy,
    Rename,
    Share,
    Delete,
    Open,
    Path,
    Properties,
    More,
    NewFolder,
    Refresh,
    Paste,
    SelectAll,
}
use Action::*;

type Command = (Action, &'static str, &'static str, &'static str);
const FILE: &[Command] = &[
    (Cut, "cut", "剪切", ""),
    (Copy, "copy", "复制", ""),
    (Rename, "rename", "重命名", ""),
    (Share, "share", "分享", ""),
    (Delete, "delete", "删除", ""),
    (Open, "folder-open", "打开", "Enter"),
    (Path, "document", "复制路径", ""),
    (Properties, "info", "属性", "Alt+Enter"),
];
const BACKGROUND: &[Command] = &[
    (Paste, "paste", "粘贴", ""),
    (NewFolder, "add", "新建文件夹", ""),
    (Refresh, "refresh", "刷新", ""),
    (SelectAll, "view-details", "全选", "Ctrl+A"),
    (Path, "document", "复制当前路径", ""),
];

type PendingMenu = (
    Vec<u32>,
    Result<Receiver<Result<Vec<MenuItem>, String>>, String>,
);

#[derive(Clone)]
struct ShellRow {
    item: MenuItem,
    label: String,
    shortcut: String,
    divider: bool,
    parent_path: Vec<u32>,
    submenu_paths: Vec<Vec<u32>>,
    bitmap: Option<std::sync::Arc<gpui::RenderImage>>,
    children: Vec<ShellRow>,
}

impl ShellRow {
    fn enabled(&self) -> bool {
        !self.children.is_empty() || !self.submenu_paths.is_empty() || shell_enabled(&self.item)
    }

    fn is_submenu(&self) -> bool {
        !self.children.is_empty() || !self.submenu_paths.is_empty() || self.item.submenu
    }
}

struct MenuParent {
    title: String,
    rows: Vec<ShellRow>,
    row: usize,
    scroll: gpui::ScrollHandle,
    error: Option<String>,
}

pub(crate) struct FileMenu {
    pid: String,
    request: MenuRequest,
    at: Point<Pixels>,
    screen: Option<(i32, i32)>,
    cursor: Option<usize>,
    token: u64,
    worker: Option<MenuWorker>,
    shell: Vec<ShellRow>,
    parents: Vec<MenuParent>,
    loading: bool,
    error: Option<String>,
    scroll: gpui::ScrollHandle,
}

impl FileMenu {
    fn layout(&self) -> (&'static [Command], usize) {
        match self.request.target {
            MenuTarget::Selection(_) => (FILE, 5),
            MenuTarget::Background(_) => (BACKGROUND, 3),
        }
    }
    fn enabled(&self, action: Action) -> bool {
        !matches!((&self.request.target,action),(MenuTarget::Selection(paths),Rename|Open) if paths.len()!=1)
    }
    fn at_root(&self) -> bool {
        self.parents.is_empty()
    }

    fn builtins(&self) -> usize {
        if self.at_root() {
            self.layout().0.len()
        } else {
            0
        }
    }

    fn native_index(&self) -> usize {
        self.builtins() + self.shell.len()
    }

    pub(crate) fn probe(&self) -> serde_json::Value {
        serde_json::json!({
            "loading": self.loading,
            "error": self.error,
            "branch": self.parents.iter().map(|parent| &parent.title).collect::<Vec<_>>(),
            "rows": self.shell.iter().map(|row| serde_json::json!({
                "position": row.children.is_empty().then_some(row.item.position),
                "id": row.children.is_empty().then_some(row.item.id),
                "applicationCommands": row.children.iter().map(|child| &child.label).collect::<Vec<_>>(),
                "label": row.label,
                "shortcut": row.shortcut,
                "separatorBefore": row.divider,
                "submenu": row.is_submenu(),
                "submenuSources": row.submenu_paths.len(),
                "parentPath": row.parent_path,
                "bitmap": row.bitmap.is_some(),
                "glyph": shell_icon(&row.label, row.is_submenu()),
            })).collect::<Vec<_>>(),
        })
    }

    fn step(&mut self, forward: bool) {
        let (commands, top) = self.layout();
        let builtins = self.builtins();
        let native = self.native_index();
        let count = native + 1;
        let mut index = self.cursor.unwrap_or(if forward && builtins > 0 {
            top - 1
        } else if forward {
            count - 1
        } else {
            0
        });
        for _ in 0..count {
            index = if forward {
                (index + 1) % count
            } else {
                (index + count - 1) % count
            };
            let enabled = if index < builtins {
                self.enabled(commands[index].0)
            } else {
                index == native || self.shell[index - builtins].enabled()
            };
            if enabled {
                self.cursor = Some(index);
                let top = if builtins == 0 { 0 } else { top };
                if index >= top && index < native {
                    self.scroll.scroll_to_item(index - top);
                }
                break;
            }
        }
    }
}

impl RootView {
    pub(crate) fn show_file_menu(
        &mut self,
        pid: &str,
        target: &str,
        at: Point<Pixels>,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let panel = self.active_panel();
        if !self.is_active_pane(pid)
            || self.palette.is_some()
            || panel.confirm_delete.is_some()
            || panel.rename_box.is_some()
        {
            return Err("当前无法打开文件菜单".into());
        }
        let request = panel.menu_request(target, shift)?;
        let screen = bosun_win::context_menu::cursor_screen_position();
        self.begin_pointer_gesture();
        if shift {
            self.active_panel_mut().request_menu(request, screen, cx);
        } else {
            let source = match &request.target {
                MenuTarget::Selection(paths) => {
                    let mut kinds = self
                        .active_panel()
                        .model
                        .selected_rows(paths.len())
                        .into_iter()
                        .filter_map(|row| self.active_panel().model.entry_at(row))
                        .map(|entry| entry.is_dir());
                    let directories = kinds
                        .next()
                        .filter(|first| kinds.all(|kind| kind == *first));
                    MenuSource::Selection {
                        paths: paths.clone(),
                        directories,
                    }
                }
                MenuTarget::Background(dir) => MenuSource::Background(dir.clone()),
            };
            let token = MENU_ID.fetch_add(1, Ordering::Relaxed);
            let worker = MenuWorker::start(source);
            let error = worker.as_ref().err().cloned();
            self.file_menu = Some(FileMenu {
                pid: pid.into(),
                request,
                at,
                screen,
                cursor: None,
                token,
                worker: worker.as_ref().ok().map(|(worker, _)| worker.clone()),
                shell: Vec::new(),
                parents: Vec::new(),
                loading: worker.is_ok(),
                error,
                scroll: gpui::ScrollHandle::new(),
            });
            if let Ok((_, pending)) = worker {
                Self::load_shell_items(token, vec![(Vec::new(), Ok(pending))], cx);
            }
        }
        cx.notify();
        Ok(())
    }

    fn load_shell_items(token: u64, pending: Vec<PendingMenu>, cx: &mut Context<Self>) {
        cx.spawn(async move |root, cx| {
            let results = cx
                .background_spawn(async move {
                    let expires = Instant::now() + Duration::from_secs(5);
                    pending
                        .into_iter()
                        .map(|(path, receiver)| {
                            let result = receiver.and_then(|receiver| {
                                receiver
                                    .recv_timeout(expires.saturating_duration_since(Instant::now()))
                                    .map_err(|_| "Windows 菜单加载超时".to_string())?
                            });
                            (path, result)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = root.update(cx, |root, cx| {
                let Some(menu) = root.file_menu.as_mut().filter(|menu| menu.token == token) else {
                    return;
                };
                menu.loading = false;
                let at_root = menu.at_root();
                let mut blocks = Vec::new();
                for (path, result) in results {
                    match result {
                        Ok(items) => blocks.push(shell_rows(
                            items,
                            &path,
                            at_root.then_some(&menu.request.target),
                        )),
                        Err(err) => menu.error = Some(err),
                    }
                }
                for mut rows in prune_duplicate_blocks(blocks) {
                    if let Some(first) = rows.first_mut() {
                        first.divider |= !menu.shell.is_empty();
                    }
                    menu.shell.extend(rows);
                }
                menu.shell = merge_duplicate_rows(std::mem::take(&mut menu.shell));
                cx.notify();
            });
        })
        .detach();
    }

    fn shell_back(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_mut() else {
            return;
        };
        let Some(parent) = menu.parents.pop() else {
            return;
        };
        menu.token = MENU_ID.fetch_add(1, Ordering::Relaxed);
        menu.loading = false;
        menu.error = parent.error;
        menu.shell = parent.rows;
        menu.scroll = parent.scroll;
        menu.cursor = Some(menu.builtins() + parent.row);
        cx.notify();
    }

    fn open_submenu(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_mut() else {
            return;
        };
        if menu.parents.len() >= 16 {
            return;
        }
        let Some(row) = menu.shell.get(index) else {
            return;
        };
        let title = row.label.clone();
        let children = row.children.clone();
        let pending: Vec<PendingMenu> = menu
            .worker
            .as_ref()
            .into_iter()
            .flat_map(|worker| {
                row.submenu_paths.iter().cloned().map(|path| {
                    let reply = worker.list(path.clone());
                    (path, reply)
                })
            })
            .collect();
        menu.parents.push(MenuParent {
            title,
            rows: std::mem::take(&mut menu.shell),
            row: index,
            scroll: std::mem::replace(&mut menu.scroll, gpui::ScrollHandle::new()),
            error: menu.error.take(),
        });
        menu.shell = children;
        menu.cursor = None;
        menu.loading = !pending.is_empty();
        menu.token = MENU_ID.fetch_add(1, Ordering::Relaxed);
        if menu.loading {
            Self::load_shell_items(menu.token, pending, cx);
        }
        cx.notify();
    }

    fn choose_shell(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_ref() else {
            return;
        };
        let Some(row) = menu.shell.get(index).filter(|row| row.enabled()) else {
            return;
        };
        if row.is_submenu() {
            self.open_submenu(index, cx);
            return;
        }
        let id = row.item.id;
        let path = row.parent_path.clone();

        let Some(menu) = self.file_menu.take() else {
            return;
        };
        cx.notify();
        if !self.is_active_pane(&menu.pid) {
            return;
        }
        let target = match &menu.request.target {
            MenuTarget::Selection(_) => "selection",
            MenuTarget::Background(_) => "background",
        };
        if self
            .active_panel()
            .menu_request(target, false)
            .as_ref()
            .ok()
            != Some(&menu.request)
        {
            self.show_toast(
                "选择已变化，请重新打开菜单",
                crate::status_bar::ToastKind::Error,
                cx,
            );
            return;
        }
        let Some(worker) = menu.worker else {
            return;
        };
        let owner = bosun_win::host_window::hwnd_of(window).unwrap_or_default();
        let pending = worker.invoke(path, id, owner);
        cx.spawn(async move |root, cx| {
            let result = cx
                .background_spawn(async move {
                    pending?
                        .recv_timeout(Duration::from_secs(120))
                        .map_err(|_| "Windows 菜单命令尚未返回".to_string())?
                })
                .await;
            let _ = root.update(cx, |root, cx| match result {
                Ok(()) => {
                    if let Some(panel) = root.panes.get_mut(&menu.pid) {
                        if panel.menu_request(target, false).as_ref().ok() == Some(&menu.request) {
                            panel.refresh_from_shell(cx);
                        }
                    }
                }
                Err(err) => root.show_toast(err, crate::status_bar::ToastKind::Error, cx),
            });
        })
        .detach();
    }

    pub(crate) fn menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_mut() else {
            return;
        };
        match key {
            "escape" | "left" if !menu.at_root() => self.shell_back(cx),
            "escape" => self.file_menu = None,
            "down" | "tab" => menu.step(true),
            "up" | "left" => menu.step(false),
            "enter" | "space" | "right" => {
                if let Some(index) = menu.cursor {
                    let builtins = menu.builtins();
                    if index == menu.native_index() && key != "right" {
                        self.choose_menu(More, window, cx);
                    } else if index >= builtins {
                        if key != "right"
                            || menu
                                .shell
                                .get(index - builtins)
                                .is_some_and(ShellRow::is_submenu)
                        {
                            self.choose_shell(index - builtins, window, cx);
                        }
                    } else if key != "right" {
                        let action = menu.layout().0[index].0;
                        self.choose_menu(action, window, cx);
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn choose_menu(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.take() else {
            return;
        };
        cx.notify();
        if !menu.enabled(action) || !self.is_active_pane(&menu.pid) {
            return;
        }
        let panel = self.active_panel_mut();
        let target = match menu.request.target {
            MenuTarget::Selection(_) => "selection",
            MenuTarget::Background(_) => "background",
        };
        if panel.menu_request(target, false).as_ref().ok() != Some(&menu.request) {
            panel.status_message = Some("选择已变化，请重新打开菜单".into());
            return;
        }
        window.focus(&panel.list_focus, cx);
        let result: Result<(), String> = match action {
            More => {
                panel.request_menu(menu.request, menu.screen, cx);
                Ok(())
            }
            Open => {
                let MenuTarget::Selection(paths) = menu.request.target else {
                    return;
                };
                let Some(&row) = panel.model.selected_rows(1).first() else {
                    return;
                };
                if panel.open_row(row, cx) {
                    Ok(())
                } else {
                    bosun_win::shell_open::open(&paths[0])
                }
            }
            Share => {
                let MenuTarget::Selection(paths) = menu.request.target else {
                    return;
                };
                bosun_win::host_window::hwnd_of(window)
                    .ok_or_else(|| "找不到窗口".to_owned())
                    .and_then(|hwnd| bosun_win::share::show(hwnd, paths).map_err(|e| e.to_string()))
            }
            Path => {
                let text = match menu.request.target {
                    MenuTarget::Selection(paths) => paths.join("\r\n"),
                    MenuTarget::Background(dir) => dir,
                };
                bosun_win::clipboard::set_text(&text)
                    .map(|_| panel.status_message = Some("已复制路径".into()))
            }
            Properties => {
                panel.open_properties(cx);
                Ok(())
            }
            NewFolder => panel.create_folder_here(cx).map(|_| ()),
            _ => {
                let (key, control) = match action {
                    Cut => ("x", true),
                    Copy => ("c", true),
                    Rename => ("f2", false),
                    Delete => ("delete", false),
                    Paste => ("v", true),
                    Refresh => ("f5", false),
                    SelectAll => ("a", true),
                    _ => unreachable!(),
                };
                panel.handle_key(
                    key,
                    Modifiers {
                        control,
                        ..Default::default()
                    },
                    cx,
                );
                Ok(())
            }
        };
        if let Err(err) = result {
            panel.status_message = Some(format!("操作失败：{err}"));
        }
    }
}

fn shell_rows(items: Vec<MenuItem>, path: &[u32], target: Option<&MenuTarget>) -> Vec<ShellRow> {
    let mut rows = Vec::with_capacity(items.len());
    let mut divider = false;
    for mut item in items {
        divider |= item.separator_before;
        let (label, shortcut) = shell_text(&item.text);
        if label.is_empty() || target.is_some_and(|target| is_pinned_shell_item(&label, target)) {
            continue;
        }
        let bitmap = item.bitmap.take().as_ref().map(crate::icons::render_image);
        let parent_path = path.to_vec();
        let submenu_paths = (item.submenu && item.enabled)
            .then(|| {
                let mut child_path = parent_path.clone();
                child_path.push(item.position);
                child_path
            })
            .into_iter()
            .collect();
        rows.push(ShellRow {
            item,
            label,
            shortcut,
            divider: divider && !rows.is_empty(),
            parent_path,
            submenu_paths,
            bitmap,
            children: Vec::new(),
        });
        divider = false;
    }
    if target.is_none() {
        return rows;
    }

    // Extensions can register ahead of Open With and Send To in the native
    // menu. Bring those familiar Windows commands within easy reach, while
    // retaining the original order and separators of the remaining commands.
    let (mut standard, mut remaining): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|row| is_standard_shell_item(&row.label));
    for row in &mut standard {
        row.divider = false;
    }
    if let Some(first) = standard.first_mut() {
        first.divider = true;
    }
    remaining = group_applications(remaining);
    if let Some(first) = remaining.first_mut() {
        first.divider = true;
    }
    standard.extend(remaining);
    standard
}

fn group_applications(rows: Vec<ShellRow>) -> Vec<ShellRow> {
    let mut groups: Vec<Vec<ShellRow>> = Vec::new();
    for row in rows {
        let existing = row.item.owner.as_ref().and_then(|owner| {
            groups.iter_mut().find(|group| {
                group[0]
                    .item
                    .owner
                    .as_ref()
                    .is_some_and(|first| first.same_application(owner))
            })
        });
        if let Some(group) = existing {
            group.push(row);
        } else {
            groups.push(vec![row]);
        }
    }
    groups
        .into_iter()
        .map(|mut children| {
            if children.len() == 1 {
                return children.pop().unwrap();
            }
            let first = &children[0];
            let label = first.item.owner.as_ref().unwrap().name.clone();
            let bitmap = children.iter().find_map(|row| row.bitmap.clone());
            let divider = first.divider;
            let first_parent = first.parent_path.clone();
            // The header never invokes a command. All children still carry their
            // original HMENU ID and path for Windows to execute.
            let mut item = first.item.clone();
            item.checked = false;
            item.default = false;
            for child in &mut children {
                child.divider = false;
            }
            ShellRow {
                item,
                label,
                shortcut: String::new(),
                divider,
                parent_path: first_parent,
                submenu_paths: Vec::new(),
                bitmap,
                children,
            }
        })
        .collect()
}

fn prune_duplicate_blocks(blocks: Vec<Vec<ShellRow>>) -> Vec<Vec<ShellRow>> {
    // Two registrations sometimes expose an identical sequence, or one
    // exposes a subset of the other. Require a complete, ordered match of
    // several distinct leaf commands before treating a registration as redundant.
    let signatures: Vec<_> = blocks
        .iter()
        .map(|block| {
            if block.iter().any(ShellRow::is_submenu) {
                return None;
            }
            let rows: Vec<_> = block
                .iter()
                .map(|row| {
                    (
                        row.label.to_lowercase(),
                        row.shortcut.as_str(),
                        row.item.enabled,
                        row.item.checked,
                        row.item.default,
                    )
                })
                .collect();
            (rows.iter().collect::<HashSet<_>>().len() >= 3).then_some(rows)
        })
        .collect();
    let redundant: Vec<_> = signatures
        .iter()
        .enumerate()
        .map(|(index, rows)| {
            rows.as_ref().is_some_and(|rows| {
                signatures.iter().enumerate().any(|(other, candidate)| {
                    let Some(candidate) = candidate else {
                        return false;
                    };
                    if candidate.len() < rows.len()
                        || (candidate.len() == rows.len() && other >= index)
                    {
                        return false;
                    }
                    let mut candidate = candidate.iter();
                    rows.iter().all(|row| candidate.any(|other| other == row))
                })
            })
        })
        .collect();
    blocks
        .into_iter()
        .zip(redundant)
        .filter_map(|(block, duplicate)| (!duplicate).then_some(block))
        .collect()
}

fn merge_duplicate_rows(rows: Vec<ShellRow>) -> Vec<ShellRow> {
    let mut merged: Vec<ShellRow> = Vec::with_capacity(rows.len());
    let mut cascades = HashMap::new();
    let mut commands = HashSet::new();
    let mut divider = false;
    for mut row in rows {
        divider |= row.divider;
        let label = row.label.to_lowercase();
        if row.is_submenu() {
            if let Some(&index) = cascades.get(&label) {
                // The same titled cascade may be registered more than once,
                // or coincide with a Bosun application group. Keep every
                // original source and dispatch children by their own path.
                let first: &mut ShellRow = &mut merged[index];
                for path in row.submenu_paths {
                    if !first.submenu_paths.contains(&path) {
                        first.submenu_paths.push(path);
                    }
                }
                first.children.extend(row.children);
                first.item.enabled |= row.item.enabled;
                if first.bitmap.is_none() {
                    first.bitmap = row.bitmap;
                }
                continue;
            }
            cascades.insert(label, merged.len());
        } else if (CMD_FIRST..=CMD_LAST).contains(&row.item.id)
            && !commands.insert((row.item.id, label, row.item.enabled, row.item.checked))
        {
            // The same ID is invoked with the same offset on the same
            // IContextMenu; equal captions alone cannot identify actions.
            continue;
        }
        row.divider = std::mem::take(&mut divider);
        merged.push(row);
    }
    merged
}

fn is_standard_shell_item(label: &str) -> bool {
    matches!(
        label.trim_end_matches('…').to_ascii_lowercase().as_str(),
        "edit"
            | "编辑"
            | "在记事本中编辑"
            | "open with"
            | "打开方式"
            | "選擇開啟方式"
            | "send to"
            | "发送到"
            | "傳送到"
            | "共享"
            | "授予访问权限"
            | "give access to"
            | "open in terminal"
            | "在终端中打开"
            | "在終端機中開啟"
            | "new"
            | "新建"
            | "新增"
            | "view"
            | "查看"
            | "檢視"
            | "sort by"
            | "排序方式"
            | "排序依據"
            | "group by"
            | "分组依据"
            | "分組依據"
            | "print"
            | "打印"
            | "列印"
            | "properties"
            | "属性"
            | "內容"
            | "run as administrator"
            | "以管理员身份运行"
            | "以系統管理員身分執行"
            | "create shortcut"
            | "创建快捷方式"
            | "建立捷徑"
            | "restore previous versions"
            | "还原以前的版本"
            | "還原舊版"
            | "add to favorites"
            | "添加到收藏夹"
    )
}

fn shell_icon(label: &str, submenu: bool) -> &'static str {
    let label = label.trim_end_matches('…').to_ascii_lowercase();
    match label.as_str() {
        "open with" | "打开方式" | "選擇開啟方式" => "open-with",
        "send to" | "发送到" | "傳送到" | "share" | "共享" | "分享" => "share",
        "run as administrator" | "以管理员身份运行" | "以系統管理員身分執行" => {
            "shield"
        }
        "print" | "打印" | "列印" => "print",
        "new" | "新建" | "新增" | "新建文件夹" => "add",
        "view" | "查看" | "檢視" => "view-grid",
        "sort by" | "排序方式" | "排序依據" => "sort",
        "group by" | "分组依据" | "分組依據" => "view-details",
        "refresh" | "刷新" | "重新整理" => "refresh",
        "paste" | "粘贴" | "貼上" | "paste shortcut" | "粘贴快捷方式" => "paste",
        "cut" | "剪切" | "剪下" => "cut",
        "copy" | "复制" | "複製" | "copy as path" | "复制文件地址" | "复制为路径"
        | "複製為路徑" => "copy",
        "delete" | "删除" | "刪除" => "delete",
        "rename" | "重命名" | "重新命名" => "rename",
        "properties" | "属性" | "內容" => "info",
        "open" | "打开" | "開啟" | "open in new window" | "在新窗口中打开" => {
            "folder-open"
        }
        "create shortcut" | "创建快捷方式" | "建立捷徑" | "授予访问权限" | "give access to" => {
            "link"
        }
        "restore previous versions" | "还原以前的版本" | "還原舊版" => "history",
        "add to favorites" | "添加到收藏夹" => "star",
        "edit" | "编辑" | "在记事本中编辑" => "edit",
        _ if label.contains("defender") || label.contains("沙箱") => "shield",
        _ if label.contains("onedrive") => "cloud",
        _ if label.starts_with("open with ") => "open-with",
        _ if label.contains("terminal") || label.contains("终端") || label.contains("終端") => {
            "terminal"
        }
        _ if label.contains("pin to") || label.contains("固定") => "pin",
        _ if label.contains("archive")
            || label.contains("compress")
            || label.contains("压缩")
            || label.contains("壓縮") =>
        {
            "archive"
        }
        _ if submenu => "folder",
        _ => "document",
    }
}

fn is_pinned_shell_item(label: &str, target: &MenuTarget) -> bool {
    let label = label.to_ascii_lowercase();
    match target {
        MenuTarget::Selection(_) => matches!(
            label.as_str(),
            "open"
                | "cut"
                | "copy"
                | "rename"
                | "copy as path"
                | "复制文件地址"
                | "复制为路径"
                | "複製為路徑"
                | "delete"
                | "share"
                | "properties"
                | "打开"
                | "剪切"
                | "复制"
                | "重命名"
                | "删除"
                | "分享"
                | "属性"
                | "開啟"
                | "剪下"
                | "複製"
                | "重新命名"
                | "刪除"
                | "內容"
        ),
        MenuTarget::Background(_) => matches!(
            label.as_str(),
            "paste"
                | "new folder"
                | "refresh"
                | "select all"
                | "粘贴"
                | "新建文件夹"
                | "刷新"
                | "全选"
                | "貼上"
                | "重新整理"
                | "全選"
        ),
    }
}

fn shell_enabled(item: &MenuItem) -> bool {
    item.enabled && (item.submenu || (CMD_FIRST..=CMD_LAST).contains(&item.id))
}

fn anchor(pos: f32, extent: f32, limit: f32) -> f32 {
    let start = if pos + extent + 6. > limit {
        pos - extent
    } else {
        pos
    };
    start.clamp(6., (limit - extent - 6.).max(6.))
}

const ROW_HEIGHT: f32 = 32.;
const GROUP_GAP: f32 = 9.;

fn separator() -> impl IntoElement {
    div()
        .h(px(GROUP_GAP))
        .flex()
        .items_center()
        .px(px(4.))
        .child(div().h(px(1.)).w_full().bg(theme::divider()))
}

pub(crate) fn render(root: &RootView, w: f32, h: f32, cx: &mut Context<RootView>) -> AnyElement {
    let menu = root.file_menu.as_ref().unwrap();
    let (builtin, pinned) = menu.layout();
    let at_root = menu.at_root();
    let (commands, top) = if at_root {
        (builtin, pinned)
    } else {
        (&builtin[..0], 0)
    };
    let width = 340_f32.min((w - 12.).max(1.));
    let status = menu
        .error
        .as_deref()
        .or(menu.loading.then_some("正在加载 Windows 菜单…"))
        .or_else(|| {
            (!at_root && menu.shell.is_empty()).then_some("请在 Windows 原生菜单中查看此子菜单")
        });
    let header_height = if at_root { 57. } else { 34. };
    let fixed_height = header_height + 2. * GROUP_GAP + ROW_HEIGHT + 14.;
    let rows_height = ROW_HEIGHT
        * (commands.len() - top + menu.shell.len() + usize::from(status.is_some())) as f32
        + GROUP_GAP * menu.shell.iter().filter(|row| row.divider).count() as f32;
    let scroll_height = rows_height.min((h.min(620.) - fixed_height - 12.).max(1.));
    let height = fixed_height + scroll_height;
    let mut strip = div().flex().items_center().h(px(header_height)).gap(px(2.));
    let mut rows = Vec::new();
    for (index, &(action, glyph, label, hint)) in commands.iter().enumerate() {
        let enabled = menu.enabled(action);
        let ink = if !enabled {
            theme::text_tertiary()
        } else if action == Delete {
            theme::danger()
        } else {
            theme::text_primary()
        };
        let mut item = div()
            .id(("file-command", index))
            .flex()
            .items_center()
            .rounded(px(5.))
            .text_color(ink);
        if menu.cursor == Some(index) {
            item = item.bg(theme::palette_selected());
        }
        if enabled {
            item = item
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover_background()))
                .on_click(cx.listener(move |root, _: &ClickEvent, window, cx| {
                    root.choose_menu(action, window, cx)
                }));
        }
        if index < top {
            strip = strip.child(
                item.flex_col()
                    .justify_center()
                    .flex_1()
                    .h(px(51.))
                    .pt(px(5.))
                    .gap(px(3.))
                    .text_size(px(12.))
                    .child(icon(glyph, 17., ink))
                    .child(label),
            );
        } else {
            rows.push(
                item.h(px(ROW_HEIGHT))
                    .flex_shrink_0()
                    .px(px(10.))
                    .gap(px(9.))
                    .child(icon(glyph, 16., ink))
                    .child(label)
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme::text_secondary())
                            .child(hint),
                    )
                    .into_any_element(),
            );
        }
    }

    for (index, shell) in menu.shell.iter().enumerate() {
        let item = &shell.item;
        let enabled = shell.enabled();
        let selected = menu.cursor == Some(commands.len() + index);
        let color = if enabled {
            theme::text_primary()
        } else {
            theme::text_tertiary()
        };
        let graphic = shell
            .bitmap
            .as_ref()
            .map(|image| crate::icons::icon_element(image.clone(), 16.))
            .unwrap_or_else(|| {
                icon(
                    shell_icon(&shell.label, shell.is_submenu()),
                    16.,
                    theme::icon_color(),
                )
            });
        let mut row = div()
            .id(("shell-command", index))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .px(px(10.))
            .gap(px(9.))
            .rounded(px(5.))
            .text_color(color)
            .bg(if selected {
                theme::palette_selected()
            } else {
                gpui::rgba(0)
            })
            .child(
                div()
                    .size(px(16.))
                    .flex_shrink_0()
                    .opacity(if enabled { 1. } else { 0.45 })
                    .child(graphic),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(item.default, |label| {
                        label.font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .child(shell.label.clone()),
            )
            .children((!shell.shortcut.is_empty()).then(|| {
                div()
                    .max_w(px(104.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(theme::text_tertiary())
                    .child(shell.shortcut.clone())
            }))
            .child(
                div()
                    .w(px(13.))
                    .flex_shrink_0()
                    .children(if shell.is_submenu() {
                        Some(icon("chevron-right", 13., color))
                    } else if item.checked {
                        Some(icon("check", 13., theme::accent()))
                    } else {
                        None
                    }),
            );
        if enabled {
            row = row
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover_background()))
                .on_click(cx.listener(move |root, _: &ClickEvent, window, cx| {
                    root.choose_shell(index, window, cx)
                }));
        }
        if shell.label.chars().count() > 25 || shell.shortcut.chars().count() > 14 {
            let title = if shell.shortcut.is_empty() {
                shell.label.clone()
            } else {
                format!("{}   {}", shell.label, shell.shortcut)
            };
            row = row.tooltip(crate::file_panel::toolbar_tip(title));
        }
        // Keep each command and its separator in the same scroll child so
        // keyboard navigation always scrolls to the command's visual row.
        rows.push(
            div()
                .flex_shrink_0()
                .children(shell.divider.then(separator))
                .child(row)
                .into_any_element(),
        );
    }
    rows.extend(status.map(|text| {
        div()
            .h(px(ROW_HEIGHT))
            .flex_shrink_0()
            .px(px(10.))
            .flex()
            .items_center()
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child(text.to_owned())
            .into_any_element()
    }));

    let header = if at_root {
        strip.into_any_element()
    } else {
        div()
            .h(px(header_height))
            .px(px(4.))
            .flex()
            .items_center()
            .gap(px(7.))
            .child(
                div()
                    .id("shell-menu-back")
                    .px(px(5.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hover_background()))
                    .tooltip(crate::file_panel::toolbar_tip("返回"))
                    .child(icon("chevron-left", 15., theme::icon_color()))
                    .on_click(cx.listener(|root, _: &ClickEvent, _, cx| root.shell_back(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(
                        menu.parents
                            .last()
                            .map(|parent| parent.title.clone())
                            .unwrap_or_default(),
                    ),
            )
            .into_any_element()
    };
    let native = div()
        .id("shell-menu-native")
        .h(px(ROW_HEIGHT))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(5.))
        .cursor_pointer()
        .bg(if menu.cursor == Some(menu.native_index()) {
            theme::palette_selected()
        } else {
            gpui::rgba(0)
        })
        .hover(|s| s.bg(theme::hover_background()))
        .child(icon("more", 16., theme::icon_color()))
        .child(div().flex_1().child("Windows 原生菜单"))
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::text_tertiary())
                .child("Shift + 右键"),
        )
        .on_click(
            cx.listener(|root, _: &ClickEvent, window, cx| root.choose_menu(More, window, cx)),
        );

    let mut scroll_area = div()
        .id("file-menu-scroll")
        .h(px(scroll_height))
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .track_scroll(&menu.scroll)
        .children(rows);
    let thumb = if rows_height > scroll_height {
        let thumb_height = (scroll_height * scroll_height / rows_height)
            .max(24.)
            .min(scroll_height);
        let progress =
            (-f32::from(menu.scroll.offset().y) / (rows_height - scroll_height)).clamp(0., 1.);
        scroll_area = scroll_area.on_scroll(cx.listener(|_, _, _, cx| cx.notify()));
        Some(
            div()
                .absolute()
                .right(px(1.))
                .top(px((scroll_height - thumb_height) * progress))
                .w(px(3.))
                .h(px(thumb_height))
                .rounded(px(2.))
                .bg(theme::scroll_handle())
                .opacity(0.6),
        )
    } else {
        None
    };
    let scroll_view = div().relative().child(scroll_area).children(thumb);

    let mut backdrop = div().id("menu-shield").absolute().size_full().occlude();
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        backdrop = backdrop.on_mouse_up(
            button,
            cx.listener(|root, _: &MouseUpEvent, _, cx| {
                root.file_menu = None;
                cx.stop_propagation();
                cx.notify();
            }),
        );
    }
    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full()
        .child(backdrop)
        .child(
            div()
                .id("file-menu")
                .absolute()
                .occlude()
                .left(px(anchor(menu.at.x.into(), width, w)))
                .top(px(anchor(menu.at.y.into(), height, h)))
                .w(px(width))
                .rounded(px(9.))
                .shadow_lg()
                .border_1()
                .border_color(theme::settings_panel_border())
                .bg(theme::palette_card())
                .p(px(6.))
                .flex()
                .flex_col()
                .font_family("Segoe UI")
                .text_size(px(13.))
                .text_color(theme::text_primary())
                .child(header)
                .child(separator())
                .child(scroll_view)
                .child(separator())
                .child(native),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_flips_at_edges() {
        assert_eq!(anchor(700., 292., 800.), 408.);
        assert_eq!(anchor(100., 292., 800.), 100.);
        assert_eq!(anchor(2., 292., 260.), 6.);
    }
    #[test]
    fn shell_names_keep_shortcuts_and_literal_ampersands() {
        assert_eq!(
            shell_text("  R&&D   工具（&T）...\tCtrl+T  "),
            ("R&D 工具…".into(), "Ctrl+T".into())
        );
        assert_eq!(
            shell_text("打开方式（&H）\tCtrl+O"),
            ("打开方式".into(), "Ctrl+O".into())
        );
        assert_eq!(
            shell_text("&Print (PDF)..."),
            ("Print (PDF)…".into(), String::new())
        );
    }

    fn menu_item(position: u32, text: &str, separator_before: bool) -> MenuItem {
        MenuItem {
            position,
            id: position + 1,
            text: text.into(),
            enabled: true,
            default: false,
            checked: false,
            submenu: false,
            image: false,
            separator_before,
            bitmap: None,
            owner: None,
        }
    }

    #[test]
    fn duplicate_native_and_generated_cascades_keep_their_command_paths() {
        let native = |position, label| MenuItem {
            submenu: true,
            ..menu_item(position, label, false)
        };
        let mut generated = shell_rows(vec![menu_item(6, "Unpacked Tools", false)], &[], None)
            .pop()
            .unwrap();
        generated.children = shell_rows(vec![menu_item(7, "Extract in place", false)], &[], None);
        let mut rows = shell_rows(
            vec![native(3, "Unpacked &Tools"), native(9, "unpacked tools")],
            &[],
            None,
        );
        rows.insert(1, generated);
        let merged = merge_duplicate_rows(rows);
        assert_eq!(merged.len(), 1);
        let menu = &merged[0];
        assert!(menu.is_submenu());
        assert_eq!(menu.submenu_paths, vec![vec![3], vec![9]]);
        assert_eq!(menu.children[0].item.id, 8);
        assert!(menu.children[0].parent_path.is_empty());
    }

    #[test]
    fn removes_only_complete_duplicate_registrations() {
        let make = |base, path, labels: &[&str]| {
            let items = labels
                .iter()
                .enumerate()
                .map(|(i, label)| menu_item(base + i as u32, label, false))
                .collect();
            shell_rows(items, &[path], None)
        };
        let partial = make(30, 3, &["Create ZIP", "Create 7z", "Select options"]);
        let complete = make(
            60,
            6,
            &["Create ZIP", "Create 7z", "Select options", "Open"],
        );
        let distinct = make(
            90,
            9,
            &["Create ZIP", "Create 7z", "Select options", "Configure"],
        );
        let result = prune_duplicate_blocks(vec![partial, complete, distinct]);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0][3].label, "Open");
        assert_eq!(result[0][0].parent_path, vec![6]);
        assert_eq!(result[1][3].label, "Configure");
    }

    #[test]
    fn same_text_commands_with_distinct_ids_are_not_discarded() {
        let mut rows = shell_rows(vec![menu_item(2, "Extract here", false)], &[3], None);
        rows.extend(shell_rows(
            vec![menu_item(4, "Extract here", false)],
            &[9],
            None,
        ));
        rows.extend(shell_rows(
            vec![menu_item(2, "Extract here", false)],
            &[11],
            None,
        ));
        let merged = merge_duplicate_rows(rows);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].parent_path, vec![3]);
        assert_eq!(merged[1].parent_path, vec![9]);
    }

    #[test]
    fn hidden_duplicates_preserve_the_next_group_boundary() {
        let target = MenuTarget::Selection(vec!["file.txt".into()]);
        let rows = shell_rows(
            vec![
                menu_item(0, "&Open", false),
                menu_item(2, "&Print", true),
                menu_item(3, "第一项扩展", false),
                menu_item(4, "复制(&C)", true),
                menu_item(5, "第二项扩展", false),
                menu_item(7, "&Properties", true),
            ],
            &[],
            Some(&target),
        );
        assert_eq!(
            rows.iter()
                .map(|row| (row.item.position, row.label.as_str(), row.divider))
                .collect::<Vec<_>>(),
            vec![
                (2, "Print", true),
                (3, "第一项扩展", true),
                (5, "第二项扩展", true)
            ]
        );
        assert_eq!(shell_icon(&rows[0].label, false), "print");
    }

    #[test]
    fn multi_selection_skips_single_item_commands() {
        let mut menu = FileMenu {
            pid: "left".into(),
            at: Default::default(),
            request: MenuRequest {
                target: MenuTarget::Selection(vec!["a".into(), "b".into()]),
                shift: false,
            },
            screen: None,
            cursor: Some(1),
            token: 0,
            worker: None,
            shell: Vec::new(),
            parents: Vec::new(),
            loading: false,
            error: None,
            scroll: gpui::ScrollHandle::new(),
        };
        menu.step(true);
        assert_eq!(FILE[menu.cursor.unwrap()].0, Share);
        menu.step(false);
        assert_eq!(FILE[menu.cursor.unwrap()].0, Copy);
    }
}
