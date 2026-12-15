//! 先显示常用命令，再异步补入 Windows Shell 菜单项。
use super::{MenuRequest, MenuTarget, RootView};
use bosun_win::context_menu::{CMD_FIRST, CMD_LAST, MenuItem, MenuSource, MenuWorker, shell_text};
use bosun_win::drives::{DriveInfo, DriveKind, DriveState};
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
    OpenTab,
    OpenWindow,
    BitLocker,
    Format,
    Disconnect,
    Eject,
    PinQuick,
    PinStart,
    MapNetworkDrive,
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
const THIS_PC_BACKGROUND: &[Command] = &[
    (Refresh, "refresh", "刷新", ""),
    (MapNetworkDrive, "hard-drive", "映射网络驱动器…", ""),
];

fn drive_commands(kind: DriveKind) -> Vec<Command> {
    let mut commands: Vec<Command> = vec![
        (Copy, "copy", "复制", ""),
        (Paste, "paste", "粘贴", ""),
        (Rename, "rename", "重命名", ""),
        (Open, "folder-open", "打开", "Enter"),
        (OpenTab, "add", "在新标签页中打开", ""),
        (OpenWindow, "open-with", "在新窗口中打开", ""),
    ];
    match kind {
        DriveKind::Remote => commands.push((Disconnect, "link", "断开连接", "")),
        DriveKind::Fixed | DriveKind::Removable => {
            commands.push((BitLocker, "shield", "启用 BitLocker", ""));
            commands.push((Format, "hard-drive", "格式化…", ""));
            if kind == DriveKind::Removable {
                commands.push((Eject, "chevron-up", "弹出", ""));
            }
        }
        DriveKind::CdRom => commands.push((Eject, "chevron-up", "弹出", "")),
        _ => {}
    }
    commands.extend([
        (PinQuick, "pin", "固定到快速访问", ""),
        (PinStart, "pin", "固定到“开始”", ""),
        (Properties, "info", "属性", "Alt+Enter"),
    ]);
    commands
}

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
    request: Option<MenuRequest>,
    at: Point<Pixels>,
    opens_above: bool,
    drive: Option<DriveInfo>,
    drive_commands: Vec<Command>,
    drive_can_paste: bool,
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
    fn layout(&self) -> (&[Command], usize) {
        if self.drive.is_some() {
            return (&self.drive_commands, 3);
        }
        match self.request.as_ref().map(|request| &request.target) {
            Some(MenuTarget::Selection(_)) => (FILE, 5),
            Some(MenuTarget::Background(_)) => (BACKGROUND, 3),
            None => (THIS_PC_BACKGROUND, 0),
        }
    }
    fn enabled(&self, action: Action) -> bool {
        if let Some(drive) = &self.drive {
            return match action {
                Paste => self.drive_can_paste,
                Rename => drive.state == DriveState::Ready,
                Format => matches!(drive.kind, DriveKind::Fixed | DriveKind::Removable) && drive.state == DriveState::Ready,
                Disconnect => drive.kind == DriveKind::Remote,
                BitLocker | Eject | PinStart | Properties => self.drive_shell_row(action).is_some(),
                _ => true,
            };
        }
        !matches!((self.request.as_ref().map(|request| &request.target), action),
            (Some(MenuTarget::Selection(paths)), Rename | Open) if paths.len() != 1)
    }

    fn drive_shell_row(&self, action: Action) -> Option<&ShellRow> {
        self.shell.iter().find(|row| !row.is_submenu() && row.enabled() && drive_shell_action(&row.label) == Some(action))
    }

    fn matches_current(&self, root: &RootView) -> bool {
        if !root.is_active_pane(&self.pid) {
            return false;
        }
        let panel = root.panel_for(&self.pid);
        if let Some(drive) = &self.drive {
            return panel.location() == "thispc:"
                && panel.selected_drive == Some(drive.letter)
                && root.current_drive(drive);
        }
        let Some(request) = &self.request else {
            return panel.location() == "thispc:";
        };
        let target = match request.target {
            MenuTarget::Selection(_) => "selection",
            MenuTarget::Background(_) => "background",
        };
        panel.menu_request(target, false).as_ref().ok() == Some(request)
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
        self.builtins() + if self.drive.is_some() { 0 } else { self.shell.len() }
    }

    pub(crate) fn probe(&self) -> serde_json::Value {
        serde_json::json!({
            "loading": self.loading,
            "error": self.error,
            "branch": self.parents.iter().map(|parent| &parent.title).collect::<Vec<_>>(),
            "drive": self.drive.as_ref().map(|drive| drive.kind.as_str()),
            "thisPcBackground": self.request.is_none(),
            "commands": (self.drive.is_some() || self.request.is_none()).then(|| self.layout().0.iter().map(|&(action, _, label, _)| {
                serde_json::json!({"label": label, "enabled": self.enabled(action)})
            }).collect::<Vec<_>>()),
            "rows": self.shell.iter().filter(|_| self.drive.is_none()).map(|row| serde_json::json!({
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
        let count = native + usize::from(self.request.is_some());
        let mut index = self.cursor.unwrap_or(if forward && builtins > 0 && top > 0 {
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
            self.start_file_menu(pid, request, source, None, at, screen, cx);
        }
        cx.notify();
        Ok(())
    }

    pub(crate) fn current_drive(&self, drive: &DriveInfo) -> bool {
        self.left.drives.iter().any(|current| {
            current.letter == drive.letter && current.kind == drive.kind
                && current.volume_serial == drive.volume_serial
                && current.network_path == drive.network_path
        })
    }

    pub(crate) fn show_drive_menu(
        &mut self, pid: &str, letter: char, at: Point<Pixels>, shift: bool, cx: &mut Context<Self>,
    ) {
        if self.panel_for(pid).location() != "thispc:" || self.palette.is_some()
            || self.panel_for(pid).rename_box.is_some()
        {
            return;
        }
        let Some(drive) = self.left.drives.iter().find(|drive| drive.letter == letter).cloned() else {
            return;
        };
        self.begin_pointer_gesture();
        self.activate_pane(pid, cx);
        self.panel_mut_for(pid).selected_drive = Some(letter);
        let paths = vec![drive.root.clone()];
        let request = MenuRequest { target: MenuTarget::Selection(paths.clone()), shift };
        let screen = bosun_win::context_menu::cursor_screen_position();
        if shift {
            self.panel_mut_for(pid).request_menu(request, screen, cx);
        } else {
            let source = MenuSource::Selection { paths, directories: Some(true) };
            self.start_file_menu(pid, request, source, Some(drive), at, screen, cx);
        }
        cx.notify();
    }

    pub(crate) fn show_this_pc_background_menu(
        &mut self, pid: &str, at: Point<Pixels>, cx: &mut Context<Self>,
    ) {
        if self.panel_for(pid).location() != "thispc:" || self.palette.is_some()
            || self.panel_for(pid).rename_box.is_some()
        {
            return;
        }
        self.begin_pointer_gesture();
        self.activate_pane(pid, cx);
        self.panel_mut_for(pid).selected_drive = None;
        self.file_menu = Some(FileMenu {
            pid: pid.into(),
            request: None,
            at,
            opens_above: f32::from(at.y) > self.geometry.height as f32 / 2.0,
            drive: None,
            drive_commands: Vec::new(),
            drive_can_paste: false,
            screen: None,
            cursor: None,
            token: MENU_ID.fetch_add(1, Ordering::Relaxed),
            worker: None,
            shell: Vec::new(),
            parents: Vec::new(),
            loading: false,
            error: None,
            scroll: gpui::ScrollHandle::new(),
        });
        cx.notify();
    }

    fn start_file_menu(
        &mut self, pid: &str, request: MenuRequest, source: MenuSource, drive: Option<DriveInfo>,
        at: Point<Pixels>, screen: Option<(i32, i32)>, cx: &mut Context<Self>,
    ) {
        let token = MENU_ID.fetch_add(1, Ordering::Relaxed);
        let worker = MenuWorker::start(source);
        let drive_commands = drive.as_ref().map(|drive| drive_commands(drive.kind)).unwrap_or_default();
        let drive_can_paste = drive.as_ref().is_some_and(|drive| {
            drive.state == DriveState::Ready && bosun_win::clipboard::has_files()
        });
        self.file_menu = Some(FileMenu {
            pid: pid.into(), request: Some(request), at, screen, cursor: None, token,
            opens_above: f32::from(at.y) > self.geometry.height as f32 / 2.0,
            drive, drive_commands, drive_can_paste,
            worker: worker.as_ref().ok().map(|(worker, _)| worker.clone()),
            shell: Vec::new(), parents: Vec::new(), loading: worker.is_ok(),
            error: worker.as_ref().err().cloned(), scroll: gpui::ScrollHandle::new(),
        });
        if let Ok((_, pending)) = worker {
            Self::load_shell_items(token, vec![(Vec::new(), Ok(pending))], cx);
        }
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
                            menu.request.as_ref()
                                .filter(|_| at_root && menu.drive.is_none())
                                .map(|request| &request.target),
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
        self.invoke_shell(menu, path, id, window, cx);
    }

    fn invoke_shell(&mut self, menu: FileMenu, path: Vec<u32>, id: u32, window: &Window, cx: &mut Context<Self>) {
        cx.notify();
        if !menu.matches_current(self) {
            self.show_toast(
                "选择已变化，请重新打开菜单",
                crate::status_bar::ToastKind::Error,
                cx,
            );
            return;
        }
        let Some(worker) = &menu.worker else {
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
                    if menu.drive.is_some() {
                        bosun_win::drives::spawn_refresh();
                    } else if menu.matches_current(root) {
                        root.panel_mut_for(&menu.pid).refresh_from_shell(cx);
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
                    if index == menu.native_index() {
                        if key != "right" {
                            self.choose_menu(More, window, cx);
                        }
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
        if menu.drive.is_some() {
            self.choose_drive(action, menu, window, cx);
            return;
        }
        let Some(request) = menu.request else {
            if self.panel_for(&menu.pid).location() != "thispc:" {
                return;
            }
            match action {
                Refresh => bosun_win::drives::spawn_refresh(),
                MapNetworkDrive => {
                    let owner = bosun_win::host_window::hwnd_of(window).unwrap_or_default();
                    cx.spawn(async move |root, cx| {
                        let result = cx.background_spawn(async move {
                            bosun_win::drives::map_network_drive(owner)
                        }).await;
                        match result {
                            Ok(true) => bosun_win::drives::spawn_refresh(),
                            Ok(false) => {}
                            Err(err) => {
                                let _ = root.update(cx, |root, cx| {
                                    root.show_toast(err, crate::status_bar::ToastKind::Error, cx);
                                });
                            }
                        }
                    }).detach();
                }
                _ => {}
            }
            return;
        };
        let panel = self.active_panel_mut();
        let target = match request.target {
            MenuTarget::Selection(_) => "selection",
            MenuTarget::Background(_) => "background",
        };
        if panel.menu_request(target, false).as_ref().ok() != Some(&request) {
            panel.status_message = Some("选择已变化，请重新打开菜单".into());
            return;
        }
        window.focus(&panel.list_focus, cx);
        let result: Result<(), String> = match action {
            More => {
                panel.request_menu(request, menu.screen, cx);
                Ok(())
            }
            Open => {
                let MenuTarget::Selection(paths) = request.target else {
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
                let MenuTarget::Selection(paths) = request.target else {
                    return;
                };
                bosun_win::host_window::hwnd_of(window)
                    .ok_or_else(|| "找不到窗口".to_owned())
                    .and_then(|hwnd| bosun_win::share::show(hwnd, paths).map_err(|e| e.to_string()))
            }
            Path => {
                let text = match request.target {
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

    fn choose_drive(&mut self, action: Action, menu: FileMenu, window: &mut Window, cx: &mut Context<Self>) {
        if !menu.matches_current(self) {
            self.show_toast("驱动器已变化，请重新打开菜单", crate::status_bar::ToastKind::Error, cx);
            return;
        }
        if let Some(row) = menu.drive_shell_row(action).filter(|_| {
            matches!(action, BitLocker | Format | Disconnect | Eject | PinStart | Properties)
        }) {
            let (path, id) = (row.parent_path.clone(), row.item.id);
            self.invoke_shell(menu, path, id, window, cx);
            return;
        }
        let drive = menu.drive.unwrap();
        let target = format!("fs:{}", drive.root.replace('\\', "/"));
        self.focus_pane_list(&menu.pid, window, cx);
        let result = match action {
            Open | OpenTab => self.open_location_tab(&target, action == Open, cx).map(|_| ()),
            OpenWindow => std::env::current_exe()
                .and_then(|exe| std::process::Command::new(exe)
                    .args(["--path", self.data_dir().as_ref(), "--open", &target]).spawn())
                .map(|_| ()).map_err(|err| err.to_string()),
            More => {
                if let Some(request) = menu.request {
                    self.panel_mut_for(&menu.pid).request_menu(request, menu.screen, cx);
                }
                Ok(())
            }
            Copy => bosun_win::clipboard::set_files(&[drive.root], bosun_win::clipboard::ClipEffect::Copy)
                .map(|_| ()),
            Paste => self.panel_mut_for(&menu.pid).paste_into(drive.root, cx).map(|_| ()),
            Rename => {
                self.panel_mut_for(&menu.pid).rename_drive(drive, cx);
                Ok(())
            }
            PinQuick => {
                self.left.toggle_pin(&drive.root);
                self.left.save();
                cx.notify();
                Ok(())
            }
            Format | Disconnect => {
                let owner = bosun_win::host_window::hwnd_of(window).unwrap_or_default();
                cx.spawn(async move |root, cx| {
                    let result = cx.background_spawn(async move {
                        if action == Format {
                            bosun_win::drives::show_format_dialog(owner, drive.letter)
                        } else {
                            bosun_win::drives::disconnect_network_drive(owner, drive.letter)
                        }
                    }).await;
                    bosun_win::drives::spawn_refresh();
                    if let Err(err) = result {
                        let _ = root.update(cx, |root, cx| root.show_toast(
                            err, crate::status_bar::ToastKind::Error, cx,
                        ));
                    }
                }).detach();
                Ok(())
            }
            _ => return,
        };
        if let Err(err) = result {
            self.show_toast(err, crate::status_bar::ToastKind::Error, cx);
        }
    }
}

fn drive_shell_action(label: &str) -> Option<Action> {
    let label = label.trim().trim_end_matches(['.', '…']).trim().to_lowercase();
    match label.as_str() {
        "启用 bitlocker" | "启用bitlocker" | "管理 bitlocker" | "管理bitlocker" | "turn on bitlocker" | "manage bitlocker"
        | "解锁驱动器" | "unlock drive" => Some(BitLocker),
        "格式化" | "format" => Some(Format),
        "断开连接" | "断开网络驱动器" | "disconnect" | "disconnect network drive" => Some(Disconnect),
        "弹出" | "eject" => Some(Eject),
        "固定到“开始”" | "固定到\"开始\"" | "固定到“开始”屏幕" | "固定到开始屏幕" | "pin to start" => Some(PinStart),
        "属性" | "properties" => Some(Properties),
        _ => None,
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

fn vertical_bounds(click: f32, viewport: f32, opens_above: bool, fixed: f32, rows: f32) -> (f32, f32) {
    let edge = click.clamp(6., (viewport - 6.).max(6.));
    let available = if opens_above { edge - 6. } else { viewport - edge - 6. };
    let scroll = rows.min((available.min(608.) - fixed).max(1.));
    (if opens_above { edge - fixed - scroll } else { edge }, scroll)
}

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
    let has_native = menu.request.is_some();
    let width = (if menu.drive.is_some() || !has_native { 258_f32 } else { 340_f32 }).min((w - 12.).max(1.));
    let shell_rows = if menu.drive.is_some() { &menu.shell[..0] } else { &menu.shell[..] };
    let status = menu
        .error
        .as_deref()
        .or(menu.loading.then_some("正在加载 Windows 菜单…"))
        .or_else(|| {
            (!at_root && menu.shell.is_empty()).then_some("请在 Windows 原生菜单中查看此子菜单")
        });
    let header_height = if at_root { 57. } else { 34. };
    let fixed_height = if has_native { header_height + 2. * GROUP_GAP + ROW_HEIGHT + 14. } else { 14. };
    let rows_height = ROW_HEIGHT
        * (commands.len() - top + shell_rows.len() + usize::from(status.is_some())) as f32
        + GROUP_GAP * shell_rows.iter().filter(|row| row.divider).count() as f32;
    let (menu_top, scroll_height) =
        vertical_bounds(menu.at.y.into(), h, menu.opens_above, fixed_height, rows_height);
    let scrollable = rows_height > scroll_height;
    let mut strip = div().flex().items_center().h(px(header_height)).gap(px(2.));
    let mut rows = Vec::new();
    for (index, &(action, glyph, label, hint)) in commands.iter().enumerate() {
        let label = match action {
            BitLocker => menu.drive_shell_row(action).map_or(label, |row| row.label.as_str()),
            PinQuick if menu.drive.as_ref().is_some_and(|drive| {
                let key = crate::nav_tree::key_of(&drive.root);
                root.left.tree.pinned().iter().any(|path| crate::nav_tree::key_of(path) == key)
            }) => "取消固定到快速访问",
            _ => label,
        }.to_owned();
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
            if index > 0 && menu.drive.is_some() {
                strip = strip.child(div().w(px(1.)).h(px(34.)).bg(theme::divider()));
            }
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

    for (index, shell) in shell_rows.iter().enumerate() {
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
        .child(div().flex_1().child(if menu.drive.is_some() { "显示更多选项" } else { "Windows 原生菜单" }))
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
        .pr(px(if scrollable { 8. } else { 0. }))
        .children(rows);
    let thumb = if scrollable {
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
                .top(px(menu_top))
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
                .children(has_native.then_some(header))
                .children(has_native.then(separator))
                .child(scroll_view)
                .children(has_native.then(separator))
                .children(has_native.then_some(native)),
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
    fn native_rows_grow_away_from_the_original_anchor() {
        for rows in [40., 160., 720.] {
            let (top, scroll) = vertical_bounds(400., 520., true, 121., rows);
            assert_eq!(top + 121. + scroll, 400.);
            assert!(top >= 6.);

            let (top, scroll) = vertical_bounds(95., 520., false, 121., rows);
            assert_eq!(top, 95.);
            assert!(top + 121. + scroll <= 514.);
        }
    }

    #[test]
    fn drive_menu_places_volume_and_network_commands_in_the_same_slot() {
        let actions = |kind| drive_commands(kind).into_iter().map(|command| command.0).collect::<Vec<_>>();
        assert_eq!(&actions(DriveKind::Fixed)[..3], &[Copy, Paste, Rename]);
        assert!(actions(DriveKind::Fixed).contains(&Format));
        assert!(!actions(DriveKind::Fixed).contains(&Disconnect));
        assert_eq!(actions(DriveKind::Remote)[6], Disconnect);
        assert!(!actions(DriveKind::Remote).contains(&Format));
        assert_eq!(drive_shell_action("断开连接"), Some(Disconnect));
        assert_eq!(drive_shell_action("Format..."), Some(Format));
        assert_eq!(drive_shell_action("格式化工具"), None);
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
            opens_above: false,
            drive: None,
            drive_commands: Vec::new(),
            drive_can_paste: false,
            request: Some(MenuRequest {
                target: MenuTarget::Selection(vec!["a".into(), "b".into()]),
                shift: false,
            }),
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
