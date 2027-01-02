//! 先显示常用命令，再异步补入 Windows Shell 菜单项。
use super::{MenuRequest, MenuTarget, RootView};
use bosun_core::settings::{BACKGROUND_MENU_PINS, DRIVE_MENU_PINS, ITEM_MENU_PINS, MICA_MENU_SHADOW, THIS_PC_MENU_PINS};
use crate::backdrop::PopupPlan;
use crate::theme::MaterialSurface;
use bosun_core::Settings;
use bosun_win::context_menu::{CMD_FIRST, CMD_LAST, MenuItem, MenuSource, MenuWorker, shell_text};
use bosun_win::drives::{DriveInfo, DriveKind, DriveState};
use bosun_win::host_window;
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

static MENU_ID: AtomicU64 = AtomicU64::new(0);
use crate::{backdrop::Backdrop, icon_font::icon, theme};
use crate::workspaces::{WorkspaceAppearance, WorkspaceMaterial, WorkspaceTheme};
use gpui::{
    AnyElement, AnyWindowHandle, Bounds, ClickEvent, Context, DisplayId, FocusHandle, Modifiers,
    Pixels, Point, WeakEntity, Window, WindowBounds, WindowKind, WindowOptions, div, point,
    prelude::*, px, size,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Cut,
    Copy,
    Rename,
    BatchRename,
    Compare,
    Archive,
    Options(bool),
    OptionsBack,
    RunQuick(Quick),
    Share,
    Delete,
    Open,
    Path,
    Properties,
    More,
    NewFolder,
    ConfigureView,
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
    Workspace(WorkspaceAction),
}
use Action::*;
use crate::archive::Quick;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WorkspaceAction {
    Customize,
    Language,
    Page(WorkspaceMenuPage),
    Theme(WorkspaceTheme),
    Material(WorkspaceMaterial),
    Reset,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WorkspaceMenuPage {
    Main,
    Theme,
    Material,
}

#[derive(Clone)]
struct WorkspaceMenu {
    index: usize,
    page: WorkspaceMenuPage,
}

impl Action {
    fn key(self) -> &'static str {
        match self {
            Cut => "cut",
            Copy => "copy",
            Rename => "rename",
            BatchRename => "batchRename",
            Compare => "compare",
            Archive => "archive",
            Options(false) => "compressOptions",
            Options(true) => "extractOptions",
            OptionsBack => "optionsBack",
            RunQuick(q) => match q {
                Quick::Configure => "configureArchive", Quick::Zip => "zip", Quick::Seven => "sevenZip",
                Quick::SeparateZip => "separateZip", Quick::SeparateSeven => "separateSevenZip",
                Quick::Here => "extractHere", Quick::Smart => "extractSmart", Quick::Separate => "extractSeparate",
                Quick::Choose => "extractTo", Quick::Recycle => "extractRecycle", Quick::Test => "testArchive",
                Quick::Hash => "hash",
            },
            Share => "share",
            Delete => "delete",
            Open => "open",
            Path => "path",
            Properties => "properties",
            More => "more",
            NewFolder => "newFolder",
            ConfigureView => "configureView",
            Refresh => "refresh",
            Paste => "paste",
            SelectAll => "selectAll",
            OpenTab => "openTab",
            OpenWindow => "openWindow",
            BitLocker => "bitLocker",
            Format => "format",
            Disconnect => "disconnect",
            Eject => "eject",
            PinQuick => "pinQuick",
            PinStart => "pinStart",
            MapNetworkDrive => "mapNetworkDrive",
            Workspace(WorkspaceAction::Customize) => "customizeWorkspace",
            Workspace(WorkspaceAction::Language) => "workspaceLanguage",
            Workspace(WorkspaceAction::Page(WorkspaceMenuPage::Main)) => "workspaceMenuBack",
            Workspace(WorkspaceAction::Page(WorkspaceMenuPage::Theme)) => "workspaceThemeMenu",
            Workspace(WorkspaceAction::Page(WorkspaceMenuPage::Material)) => "workspaceMaterialMenu",
            Workspace(WorkspaceAction::Theme(_)) => "setWorkspaceTheme",
            Workspace(WorkspaceAction::Material(_)) => "setWorkspaceMaterial",
            Workspace(WorkspaceAction::Reset) => "resetWorkspaceAppearance",
        }
    }
}

type Command = (Action, &'static str, &'static str, &'static str);

fn archive_options(extract: bool, paths: &[String]) -> Vec<Command> {
    let mut rows: Vec<Command> = vec![(OptionsBack, "chevron-left", "返回", "")];
    if extract {
        rows.extend([
            (RunQuick(Quick::Smart), "extract", "智能解压", ""),
            (RunQuick(Quick::Here), "extract", "解压到当前文件夹", ""),
            (RunQuick(Quick::Separate), "folder-add", "解压到同名文件夹", ""),
            (RunQuick(Quick::Choose), "folder-open", "解压到…", ""),
            (RunQuick(Quick::Test), "check", "测试压缩包", ""),
        ]);
        if paths.len() == 1 && !bosun_archive::is_volume(std::path::Path::new(&paths[0])) {
            rows.push((RunQuick(Quick::Recycle), "delete", "智能解压并删除原包", ""));
        }
    } else {
        rows.extend([
            (RunQuick(Quick::Configure), "compress", "添加到压缩包…", ""),
            (RunQuick(Quick::Zip), "archive-zip", "压缩为 ZIP", ""),
            (RunQuick(Quick::Seven), "archive", "压缩为 7z", ""),
        ]);
        if paths.len() > 1 {
            rows.push((RunQuick(Quick::SeparateZip), "archive-zip", "分别压缩为 ZIP", ""));
            rows.push((RunQuick(Quick::SeparateSeven), "archive", "分别压缩为 7z", ""));
        }
    }
    if paths.len() == 1 && std::path::Path::new(&paths[0]).is_file() {
        rows.push((RunQuick(Quick::Hash), "shield", "校验文件哈希", ""));
    }
    rows
}

impl WorkspaceMenuPage {
    const BACK: Command = (Workspace(WorkspaceAction::Page(Self::Main)), "chevron-left", "返回", "");

    fn commands(self) -> &'static [Command] {
        use WorkspaceAction::{Customize, Material, Page, Reset, Theme};
        match self {
            Self::Main => &[
                (Workspace(Customize), "settings", "自定义工作区…", ""),
                (Workspace(WorkspaceAction::Language), "language", "界面语言", ""),
                (Workspace(Page(Self::Theme)), "theme-auto", "主题", ""),
                (Workspace(Page(Self::Material)), "view-grid", "背景材质", ""),
                (Workspace(Reset), "refresh", "恢复默认外观", ""),
            ],
            Self::Theme => &[
                Self::BACK,
                (Workspace(Theme(WorkspaceTheme::Inherit)), "settings", "跟随全局设置", ""),
                (Workspace(Theme(WorkspaceTheme::System)), "theme-auto", "跟随系统", ""),
                (Workspace(Theme(WorkspaceTheme::Light)), "sun", "浅色", ""),
                (Workspace(Theme(WorkspaceTheme::Dark)), "moon", "深色", ""),
            ],
            Self::Material => &[
                Self::BACK,
                (Workspace(Material(WorkspaceMaterial::Inherit)), "settings", "跟随全局设置", ""),
                (Workspace(Material(WorkspaceMaterial::Mica)), "view-grid", "云母", ""),
                (Workspace(Material(WorkspaceMaterial::Acrylic)), "view-grid", "亚克力", ""),
                (Workspace(Material(WorkspaceMaterial::Glow)), "sun", "柔光（自绘）", ""),
                (Workspace(Material(WorkspaceMaterial::Solid)), "view-grid", "纯色", ""),
            ],
        }
    }
}

/// 工作区菜单的标签在渲染时再查当前工作区语言，静态命令表保持原文与顺序。
fn workspace_command_label(action: Action) -> Option<&'static str> {
    use crate::i18n::tr;
    use WorkspaceAction::{Customize, Language, Material, Page, Reset, Theme};
    Some(match action {
        Workspace(Customize) => tr("workspace.customizeMenu", "自定义工作区…"),
        Workspace(Language) => tr("workspace.language", "界面语言"),
        Workspace(Page(WorkspaceMenuPage::Main)) => tr("workspace.back", "返回"),
        Workspace(Page(WorkspaceMenuPage::Theme)) => tr("workspace.themeMenu", "主题"),
        Workspace(Page(WorkspaceMenuPage::Material)) => tr("workspace.material", "背景材质"),
        Workspace(Theme(WorkspaceTheme::Inherit)) | Workspace(Material(WorkspaceMaterial::Inherit))
            => tr("workspace.inheritLanguage", "跟随全局设置"),
        Workspace(Theme(WorkspaceTheme::System)) => tr("workspace.themeSystem", "跟随系统"),
        Workspace(Theme(WorkspaceTheme::Light)) => tr("workspace.themeLight", "浅色"),
        Workspace(Theme(WorkspaceTheme::Dark)) => tr("workspace.themeDark", "深色"),
        Workspace(Material(WorkspaceMaterial::Mica)) => tr("workspace.materialMica", "云母"),
        Workspace(Material(WorkspaceMaterial::Acrylic)) => tr("workspace.materialAcrylic", "亚克力"),
        Workspace(Material(WorkspaceMaterial::Glow)) => tr("workspace.materialGlow", "柔光（自绘）"),
        Workspace(Material(WorkspaceMaterial::Solid)) => tr("workspace.materialSolid", "纯色"),
        Workspace(Reset) => tr("workspace.resetAppearance", "恢复默认外观"),
        _ => return None,
    })
}

const FILE: &[Command] = &[
    (Cut, "cut", "剪切", "Ctrl+X"),
    (Copy, "copy", "复制", "Ctrl+C"),
    (Paste, "paste", "粘贴", "Ctrl+V"),
    (Rename, "rename", "重命名", ""),
    (Share, "share", "分享", ""),
    (Delete, "delete", "删除", ""),
    (Open, "folder-open", "打开", "Enter"),
    (Path, "document", "复制绝对路径", "Ctrl+Shift+C"),
    (Properties, "info", "属性", "Alt+Enter"),
];
const BACKGROUND: &[Command] = &[
    (Paste, "paste", "粘贴", "Ctrl+V"),
    (NewFolder, "add", "新建文件夹", ""),
    (Compare, "view-details", "比较…", ""),
    (Refresh, "refresh", "刷新", ""),
    (SelectAll, "view-details", "全选", "Ctrl+A"),
    (ConfigureView, "view-columns", "选择列与分组…", ""),
    (Path, "document", "复制当前路径", "Ctrl+Shift+C"),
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

pub(crate) fn pin_choices(key: &str) -> Vec<(&'static str, &'static str)> {
    let mut commands = match key {
        ITEM_MENU_PINS => FILE.to_vec(),
        BACKGROUND_MENU_PINS => BACKGROUND.to_vec(),
        THIS_PC_MENU_PINS => THIS_PC_BACKGROUND.to_vec(),
        DRIVE_MENU_PINS => {
            let mut drives = drive_commands(DriveKind::Removable);
            drives.extend(drive_commands(DriveKind::Remote));
            drives
        }
        _ => return Vec::new(),
    };
    let mut seen = HashSet::new();
    commands.retain(|(action, ..)| seen.insert(action.key()));
    commands.into_iter().map(|(action, _, label, _)| {
        let label = crate::i18n::lookup_dynamic("fileMenu", label).unwrap_or(label);
        (action.key(), label)
    }).collect()
}

fn configured_commands(settings: &Settings, key: &str, mut commands: Vec<Command>) -> (Vec<Command>, usize) {
    let pins = settings.choices_value(key);
    let pinned = |(action, ..): &Command| pins.iter().any(|key| key == action.key());
    commands.sort_by_key(|command| !pinned(command));
    let count = commands.iter().take_while(|command| pinned(command)).count();
    (commands, count)
}

type MenuReply = Receiver<Result<Vec<MenuItem>, String>>;
type StartedMenu = Result<(MenuWorker, MenuReply), String>;
type PendingMenu = (Vec<u32>, Result<MenuReply, String>);

pub(crate) struct PreparedFileMenu {
    pid: String,
    request: MenuRequest,
    started: Instant,
    worker: (MenuWorker, MenuReply),
}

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

#[derive(Clone)]
struct MenuParent {
    title: String,
    rows: Vec<ShellRow>,
    row: usize,
    scroll: gpui::ScrollHandle,
    error: Option<String>,
}

#[derive(Clone)]
pub(crate) struct FileMenu {
    pid: String,
    request: Option<MenuRequest>,
    at: Point<Pixels>,
    popup_id: u64,
    popup_started: bool,
    popup_window: Option<AnyWindowHandle>,
    focus_transfer: Option<(isize, isize)>,
    opens_above: bool,
    drive: Option<DriveInfo>,
    workspace: Option<WorkspaceMenu>,
    options: Option<Vec<Command>>,
    commands: Vec<Command>,
    pinned: usize,
    can_paste: bool,
    screen: Option<(i32, i32)>,
    cursor: Option<usize>,
    token: u64,
    worker: Option<MenuWorker>,
    prefetch_ms: Option<u64>,
    shell: Vec<ShellRow>,
    parents: Vec<MenuParent>,
    loading: bool,
    error: Option<String>,
    scroll: gpui::ScrollHandle,
    /// 菜单已经从逻辑层取走、正在播放离场淡出的时刻。只有放在 `closing_file_menu`
    /// 的显示快照会带这个值；正常的 `file_menu` 始终为 None。
    closing: Option<Instant>,
    /// 进入子级 / 返回上级时递增，Popup 据此触发内容切换动画并取得方向。
    nav_seq: u64,
    nav_forward: bool,
    /// 页面切换动画未结束前忽略菜单动作，避免点到已经离开的旧行。
    nav_lock_until: Option<Instant>,
}

impl FileMenu {
    fn new(pid: &str, at: Point<Pixels>) -> Self {
        let token = MENU_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            pid: pid.into(), at, request: None, popup_id: token, popup_started: false,
            popup_window: None, focus_transfer: None, opens_above: false, drive: None, workspace: None,
            commands: Vec::new(), options: None, pinned: 0, can_paste: false, screen: None, cursor: None, token,
            worker: None, prefetch_ms: None, shell: Vec::new(), parents: Vec::new(),
            loading: false, error: None, scroll: gpui::ScrollHandle::new(), closing: None,
            nav_seq: 0, nav_forward: false, nav_lock_until: None,
        }
    }

    fn note_navigation(&mut self, forward: bool, pace: crate::motion::Pace) {
        self.nav_seq = self.nav_seq.wrapping_add(1);
        self.nav_forward = forward;
        self.nav_lock_until = Some(Instant::now() + pace.duration(FILE_MENU_NAV_MS));
    }

    fn accepting_input(&self) -> bool {
        self.nav_lock_until.is_none_or(|until| Instant::now() >= until)
    }

    fn status(&self) -> Option<&str> {
        if self.options.is_some() { return None; }
        self.error.as_deref()
            .or(self.loading.then_some(crate::tr_src!("fileMenu", "正在加载 Windows 菜单…")))
            .or_else(|| {
                (!self.at_root() && self.shell.is_empty()).then_some(crate::tr_src!("fileMenu", "请在 Windows 原生菜单中查看此子菜单"))
            })
    }

    fn layout(&self) -> (&[Command], usize) {
        if let Some(rows) = &self.options { return (rows, 0); }
        if let Some(workspace) = &self.workspace {
            return (workspace.page.commands(), 0);
        }
        (&self.commands, self.pinned)
    }
    fn enabled(&self, action: Action) -> bool {
        if action == Paste { return self.can_paste; }
        if let Some(drive) = &self.drive {
            return match action {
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
        self.builtins() + self.visible_shell().len()
    }

    fn visible_shell(&self) -> &[ShellRow] {
        if self.drive.is_some() || self.options.is_some() { &[] } else { &self.shell }
    }

    pub(crate) fn probe(&self) -> serde_json::Value {
        let (commands, pinned) = self.layout();
        serde_json::json!({
            "loading": self.loading,
            "opensAbove": self.opens_above,
            "prefetchMs": self.prefetch_ms,
            "nativeTimings": self.worker.as_ref().and_then(MenuWorker::timings).map(|times| serde_json::json!({
                "bindMs": times.bind_ms,
                "queryMs": times.query_ms,
                "readMs": times.read_ms,
                "ownersMs": times.owners_ms,
            })),
            "error": self.error,
            "branch": self.parents.iter().map(|parent| &parent.title).collect::<Vec<_>>(),
            "drive": self.drive.as_ref().map(|drive| drive.kind.as_str()),
            "thisPcBackground": self.request.is_none() && self.workspace.is_none(),
            "workspace": self.workspace.as_ref().map(|workspace| workspace.index),
            "shortcuts": self.at_root().then(|| commands.iter().filter(|entry| !entry.3.is_empty())
                .map(|entry| (entry.0.key(), entry.3)).collect::<std::collections::BTreeMap<_, _>>()),
            "pinned": self.at_root().then(|| commands[..pinned].iter().map(|command| command.0.key()).collect::<Vec<_>>()),
            "builtinRows": self.at_root().then(|| commands[pinned..].iter().map(|command| command.0.key()).collect::<Vec<_>>()),
            "commands": (self.drive.is_some() || self.request.is_none()).then(|| self.layout().0.iter().map(|&(action, _, label, _)| {
                serde_json::json!({"label": label, "enabled": self.enabled(action)})
            }).collect::<Vec<_>>()),
            "rows": self.visible_shell().iter().map(|row| serde_json::json!({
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
        let count = native + usize::from(self.request.is_some() && self.options.is_none());
        let mut index = self.cursor.unwrap_or(if forward && builtins > 0 && top > 0 {
            top - 1
        } else if forward {
            count - 1
        } else if self.opens_above && builtins > 0 && top > 0 {
            top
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
    pub(crate) fn show_workspace_menu(
        &mut self, index: usize, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>,
    ) {
        if index >= self.workspace_count() {
            return;
        }
        self.begin_pointer_gesture();
        self.dismiss_file_menu(cx);
        self.close_palette(cx);
        self.focus_active_list(window, cx);
        self.file_menu = Some(FileMenu {
            workspace: Some(WorkspaceMenu { index, page: WorkspaceMenuPage::Main }),
            ..FileMenu::new("", at)
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub fn file_menu_window_handle(&self) -> Option<AnyWindowHandle> {
        // 逻辑菜单已关闭但离场快照还在时，窗口也还没销毁；调试探针据此可截到动画。
        self.file_menu.as_ref().or(self.closing_file_menu.as_ref())?.popup_window
    }

    pub fn file_menu_material_window(&self, cx: &mut Context<Self>) -> Option<isize> {
        cx.update_window(self.file_menu_window_handle()?, |view, _, app| {
            let popup = view.downcast::<FileMenuPopup>().ok()?;
            Some(popup.read(app).native_material.as_ref()?.raw_window())
        }).ok().flatten()
    }

    pub fn file_menu_material_state(&self, cx: &mut Context<Self>) -> Option<(&'static str, Option<&'static str>)> {
        cx.update_window(self.file_menu_window_handle()?, |view, _, app| {
            let popup = view.downcast::<FileMenuPopup>().ok()?;
            let popup = popup.read(app);
            Some((popup.backdrop?.1.name(), popup.native_material.as_ref().and_then(|layer| layer.state())))
        }).ok().flatten()
    }

    pub(crate) fn file_menu_is_active(&self) -> bool {
        self.file_menu.as_ref().and_then(|menu| menu.focus_transfer)
            .is_some_and(|(_, popup)| host_window::is_active(popup))
    }

    fn take_file_menu(&mut self) -> Option<FileMenu> {
        let menu = self.file_menu.take()?;
        if let Some((owner, popup)) = menu.focus_transfer {
            host_window::transfer_focus(popup, owner);
        }
        Some(menu)
    }

    /// 逻辑上的菜单已经关闭（`file_menu` 已取走）；把显示快照留到离场动画结束。
    /// 交互与状态判断仍看 `file_menu`，因此离场期间不会误触已选命令，也不阻塞后续操作。
    fn retire_file_menu(&mut self, mut menu: FileMenu, cx: &mut Context<Self>) {
        let duration = self.motion_pace().duration(FILE_MENU_EXIT_MS);
        if duration.is_zero() || cx.reduce_motion() || !host_window::menu_animation_enabled() {
            return;
        }
        menu.closing = Some(Instant::now());
        let popup_id = menu.popup_id;
        self.closing_file_menu = Some(menu);
        cx.spawn(async move |root, cx| {
            cx.background_executor().timer(duration).await;
            let _ = root.update(cx, |root, cx| {
                if root.closing_file_menu.as_ref().is_some_and(|menu| menu.popup_id == popup_id) {
                    root.closing_file_menu = None;
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(crate) fn dismiss_file_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.take_file_menu() {
            self.retire_file_menu(menu, cx);
            cx.notify();
        }
    }

    pub(crate) fn prepare_file_menu(&mut self, pid: &str, shift: bool) {
        self.prepared_file_menu = None;
        let panel = self.active_panel();
        if shift || !self.is_active_pane(pid) || self.palette.is_some()
            || panel.confirm_delete.is_some() || panel.rename_box.is_some()
        {
            return;
        }
        let target = if panel.model.visible_selected_count() > 0 { "selection" } else { "background" };
        let Ok(request) = panel.menu_request(target, false) else { return };
        let started = Instant::now();
        if let Ok(worker) = MenuWorker::start(self.file_menu_source(&request)) {
            self.prepared_file_menu = Some(PreparedFileMenu { pid: pid.into(), request, started, worker });
        }
    }

    fn file_menu_source(&self, request: &MenuRequest) -> MenuSource {
        match &request.target {
            MenuTarget::Selection(paths) => {
                let panel = self.active_panel();
                let mut kinds = panel.model.selected_rows(paths.len()).into_iter()
                    .filter_map(|row| panel.model.entry_at(row))
                    .map(|entry| entry.is_dir());
                let directories = kinds.next().filter(|first| kinds.all(|kind| kind == *first));
                MenuSource::Selection { paths: paths.clone(), directories }
            }
            MenuTarget::Background(dir) => MenuSource::Background(dir.clone()),
        }
    }

    pub(crate) fn sync_file_menu_popup(&mut self, window: &Window, cx: &mut Context<Self>) {
        let source = PopupPlan::new(self.backdrop, self.settings());
        let show_shadow = self.settings().bool_value(MICA_MENU_SHADOW);
        let Some(menu) = self.file_menu.as_mut().filter(|menu| !menu.popup_started) else { return };
        let owner_hwnd = bosun_win::host_window::hwnd_of(window);
        let main_scale = window.scale_factor();
        let monitor = owner_hwnd.and_then(|hwnd| bosun_win::host_window::popup_monitor(
            hwnd, (f32::from(menu.at.x) * main_scale).round() as i32,
            (f32::from(menu.at.y) * main_scale).round() as i32,
        ).ok());
        let display = monitor.and_then(|(id, ..)| cx.find_display(DisplayId::new(id)))
            .or_else(|| window.display(cx));
        let Some(display) = display else {
            self.file_menu = None;
            return;
        };
        menu.popup_started = true;
        let popup_id = menu.popup_id;
        let (anchor, scale) = monitor.filter(|(id, ..)| DisplayId::new(*id) == display.id())
            .map_or((window.bounds().origin + menu.at, main_scale), |(_, x, y, scale)| {
                (point(px(x as f32 / scale), px(y as f32 / scale)), scale)
            });
        let placement = MenuPlacement {
            anchor,
            work: display.visible_bounds(),
            scale,
        };
        let initial = placement.layout(menu, None);
        menu.opens_above = initial.opens_above;
        let initial_nav_seq = menu.nav_seq;
        let root = cx.entity();
        let owner = window.window_handle();
        let task = cx.open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(initial.bounds)),
            display_id: Some(display.id()),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        }, move |window, cx| {
            let dark = theme::is_dark();
            let mut backdrop = None;
            let mut native_material = None;
            let mut removed_frame = None;
            let focus_transfer = host_window::hwnd_of(window).zip(owner_hwnd).and_then(|(popup, owner)| {
                let bounds = initial.bounds;
                let physical = |value: Pixels| (f32::from(value) * scale).round() as i32;
                let _ = host_window::prepare_popup(
                    popup, physical(bounds.origin.x), physical(bounds.origin.y),
                    physical(bounds.size.width), physical(bounds.size.height),
                );
                let (actual, layer) = source.apply(window, popup, owner, dark);
                native_material = layer;
                backdrop = Some((source, actual, dark));
                let activate = source.focus && matches!(actual, Backdrop::Mica | Backdrop::Acrylic);
                host_window::attach_popup(popup, owner, activate);
                if uses_custom_shadow(native_material.is_some(), actual.in_process(), show_shadow) {
                    removed_frame = host_window::PopupFrame::remove(popup, scale).ok();
                }
                activate.then_some((owner, popup))
            });
            window.bounds_changed(cx);
            cx.new(|cx| {
                // 页面切换先确定旧快照，再按缓动曲线逐帧改窗口高度。高度变化
                // 与内容滑动用同一 start / duration，避免结束时两套动画错拍。
                cx.observe_in(&root, window, |popup: &mut FileMenuPopup, root, window, cx| {
                    let info = root.read(cx).file_menu.as_ref()
                        .filter(|m| m.popup_id == popup.popup_id && m.popup_window.is_some())
                        .map(|menu| {
                            let layout = popup.placement.layout(menu, Some(menu.opens_above));
                            (menu.nav_seq, menu.nav_forward, layout)
                        });
                    if let Some((nav_seq, forward, layout)) = info {
                        let now = Instant::now();
                        let pace = root.read(cx).motion_pace();
                        let animate = !cx.reduce_motion() && host_window::menu_animation_enabled();
                        let duration = if animate { pace.duration(FILE_MENU_NAV_MS) } else { Duration::ZERO };
                        let nav_changed = nav_seq != popup.nav_seen;
                        if nav_changed {
                            popup.nav_seen = nav_seq;
                            popup.nav_transition = None;
                            if !duration.is_zero() {
                                if let Some(from) = popup.last_menu.clone() {
                                    popup.nav_transition = Some(MenuNavTransition {
                                        from, start: now, duration, forward,
                                    });
                                }
                            }
                        }
                        if popup.height != layout.bounds.size.height {
                            let target = layout.bounds.size.height;
                            let same_resize = popup.resize.as_ref().is_some_and(|resize| {
                                resize.opens_above == layout.opens_above
                                    && (resize.to - f32::from(target)).abs() < 0.01
                            });
                            if nav_changed || !same_resize {
                                if duration.is_zero() {
                                    popup.cancel_resize();
                                    popup.position(&layout, window, cx);
                                } else {
                                    popup.start_resize(target, layout.opens_above, duration, now, window, cx);
                                }
                            }
                        }
                    }
                    cx.notify();
                }).detach();
                cx.observe_release_in(&root, window, |_, _, window, _| window.remove_window()).detach();
                if focus_transfer.is_some() {
                    let mut was_active = false;
                    cx.observe_window_activation(window, move |menu: &mut FileMenuPopup, window, cx| {
                        let active = window.is_window_active();
                        if was_active && !active {
                            menu.dispatch(cx, |root, _, cx| root.dismiss_file_menu(cx));
                        }
                        was_active = active;
                    }).detach();
                }
                FileMenuPopup {
                    root: root.downgrade(),
                    owner_hwnd,
                    owner,
                    popup_id,
                    placement,
                    height: initial.bounds.size.height,
                    resize: None,
                    resize_id: 0,
                    last_menu: None,
                    nav_seen: initial_nav_seq,
                    nav_transition: None,
                    focus_transfer,
                    focus: focus_transfer.map(|_| cx.focus_handle()),
                    native_material,
                    removed_frame,
                    backdrop,
                }
            })
        });
        cx.spawn(async move |root, cx| {
            match task.await {
                Ok(handle) => {
                    let focus_transfer = handle.update(cx, |view, _, _| view.focus_transfer).ok().flatten();
                    let accepted = root.update(cx, |root, _| {
                        let Some(menu) = root.file_menu.as_mut().filter(|menu| menu.popup_id == popup_id) else {
                            return false;
                        };
                        menu.popup_window = Some(handle.into());
                        menu.focus_transfer = focus_transfer;
                        true
                    }).unwrap_or(false);
                    if accepted {
                        let _ = handle.update(cx, |popup, window, cx| {
                            if let Some(root) = popup.root.upgrade() {
                                if let Some(menu) = &root.read(cx).file_menu {
                                    let layout = popup.placement.layout(menu, Some(menu.opens_above));
                                    popup.position(&layout, window, cx);
                                }
                            }
                        });
                    }
                    if let Some((owner, popup)) = focus_transfer.filter(|_| accepted) {
                        host_window::transfer_focus(owner, popup);
                    }
                }
                Err(error) => {
                    let _ = root.update(cx, |root, cx| {
                        if root.file_menu.as_ref().is_some_and(|menu| menu.popup_id == popup_id) {
                            root.dismiss_file_menu(cx);
                            root.show_toast(error.to_string(), crate::status_bar::ToastKind::Error, cx);
                        }
                    });
                }
            }
        }).detach();
    }

    pub(crate) fn show_file_menu(
        &mut self,
        pid: &str,
        target: &str,
        at: Point<Pixels>,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let prepared = self.prepared_file_menu.take();
        let panel = self.active_panel();
        if !self.is_active_pane(pid)
            || self.palette.is_some()
            || panel.confirm_delete.is_some()
            || panel.rename_box.is_some()
        {
            return Err(crate::tr_src!("fileMenu", "当前无法打开文件菜单").into());
        }
        let request = panel.menu_request(target, shift)?;
        let screen = bosun_win::context_menu::cursor_screen_position();
        self.begin_pointer_gesture();
        if shift {
            self.active_panel_mut().request_menu(request, screen, cx);
        } else {
            // 按下到松开之间选中项、目录或 Shift 状态可能已变，旧请求不能拿来执行命令。
            let prepared = prepared.filter(|work| {
                work.pid == pid && work.request == request && work.started.elapsed() < Duration::from_secs(1)
            });
            let prefetch_ms = prepared.as_ref().map(|work| work.started.elapsed().as_millis() as u64);
            let worker = prepared
                .map_or_else(|| MenuWorker::start(self.file_menu_source(&request)), |work| Ok(work.worker));
            self.start_file_menu(pid, request, worker, None, at, screen, cx);
            if let Some(menu) = self.file_menu.as_mut() {
                menu.prefetch_ms = prefetch_ms;
            }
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
            self.start_file_menu(pid, request, MenuWorker::start(source), Some(drive), at, screen, cx);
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
        let (commands, pinned) = configured_commands(self.settings(), THIS_PC_MENU_PINS, THIS_PC_BACKGROUND.to_vec());
        self.file_menu = Some(FileMenu {
            commands,
            pinned,
            ..FileMenu::new(pid, at)
        });
        cx.notify();
    }

    fn start_file_menu(
        &mut self, pid: &str, request: MenuRequest, worker: StartedMenu, drive: Option<DriveInfo>,
        at: Point<Pixels>, screen: Option<(i32, i32)>, cx: &mut Context<Self>,
    ) {
        let (key, commands) = match (&drive, &request.target) {
            (Some(drive), _) => (DRIVE_MENU_PINS, drive_commands(drive.kind)),
            (None, MenuTarget::Selection(paths)) => {
                let mut commands = FILE.to_vec();
                if paths.len() > 1 {
                    commands.insert(7, (BatchRename, "rename", crate::tr_src!("fileMenu", "批量重命名…"), ""));
                    commands.insert(9, (Compare, "view-details", crate::tr_src!("fileMenu", "比较…"), ""));
                } else {
                    commands.insert(8, (Compare, "view-details", crate::tr_src!("fileMenu", "比较…"), ""));
                }
                let index = if paths.len() > 1 { 10 } else { 9 };
                commands.insert(index, (Archive, "archive", crate::tr_src!("fileMenu", "压缩工具…"), ""));
                let extract = paths.iter().all(|p| {
                    let path = std::path::Path::new(p);
                    crate::archive::recognized(path) && !path.is_dir()
                });
                commands.insert(index + 1, if extract {
                    (Options(true), "extract", crate::tr_src!("fileMenu", "解压选项"), "")
                } else {
                    (Options(false), "compress", crate::tr_src!("fileMenu", "压缩选项"), "")
                });
                (ITEM_MENU_PINS, commands)
            }
            (None, MenuTarget::Background(_)) => (BACKGROUND_MENU_PINS, BACKGROUND.to_vec()),
        };
        let (commands, pinned) = configured_commands(self.settings(), key, commands);
        let can_paste = drive.as_ref().is_none_or(|drive| drive.state == DriveState::Ready)
            && bosun_win::clipboard::has_files();
        let menu = FileMenu {
            request: Some(request), screen,
            drive, commands, pinned, can_paste,
            worker: worker.as_ref().ok().map(|(worker, _)| worker.clone()),
            loading: worker.is_ok(), error: worker.as_ref().err().cloned(),
            ..FileMenu::new(pid, at)
        };
        let token = menu.token;
        self.file_menu = Some(menu);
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
                                    .map_err(|_| crate::tr_src!("fileMenu", "Windows 菜单加载超时").to_string())?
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
        let pace = self.motion_pace();
        let Some(menu) = self.file_menu.as_mut() else {
            return;
        };
        if !menu.accepting_input() {
            return;
        }
        let Some(parent) = menu.parents.pop() else {
            return;
        };
        menu.token = MENU_ID.fetch_add(1, Ordering::Relaxed);
        menu.loading = false;
        menu.error = parent.error;
        menu.shell = parent.rows;
        menu.scroll = parent.scroll;
        menu.cursor = Some(menu.builtins() + parent.row);
        menu.note_navigation(false, pace);
        cx.notify();
    }

    fn open_submenu(&mut self, index: usize, cx: &mut Context<Self>) {
        let pace = self.motion_pace();
        let Some(menu) = self.file_menu.as_mut() else {
            return;
        };
        if !menu.accepting_input() {
            return;
        }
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
        menu.note_navigation(true, pace);
        if menu.loading {
            Self::load_shell_items(menu.token, pending, cx);
        }
        cx.notify();
    }

    fn choose_shell(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_ref() else {
            return;
        };
        if !menu.accepting_input() {
            return;
        }
        let Some(row) = menu.shell.get(index).filter(|row| row.enabled()) else {
            return;
        };
        if row.is_submenu() {
            self.open_submenu(index, cx);
            return;
        }
        let id = row.item.id;
        let path = row.parent_path.clone();

        let Some(menu) = self.take_file_menu() else {
            return;
        };
        self.retire_file_menu(menu.clone(), cx);
        self.invoke_shell(menu, path, id, window, cx);
    }

    fn invoke_shell(&mut self, menu: FileMenu, path: Vec<u32>, id: u32, window: &Window, cx: &mut Context<Self>) {
        cx.notify();
        if !menu.matches_current(self) {
            self.show_toast(
                crate::tr_src!("fileMenu", "选择已变化，请重新打开菜单"),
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
                        .map_err(|_| crate::tr_src!("fileMenu", "Windows 菜单命令尚未返回").to_string())?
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
        if !menu.accepting_input() {
            return;
        }
        match key {
            "escape" | "left" if menu.options.is_some() => self.choose_menu(OptionsBack, window, cx),
            "escape" | "left" if menu.workspace.as_ref().is_some_and(|menu| menu.page != WorkspaceMenuPage::Main) => {
                self.choose_menu(Workspace(WorkspaceAction::Page(WorkspaceMenuPage::Main)), window, cx);
            }
            "escape" | "left" if !menu.at_root() => self.shell_back(cx),
            "escape" => self.dismiss_file_menu(cx),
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
                    } else {
                        let action = menu.layout().0[index].0;
                        if key != "right" || matches!(action, Options(_) | Workspace(WorkspaceAction::Page(_) | WorkspaceAction::Language)) {
                            self.choose_menu(action, window, cx);
                        }
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn choose_menu(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_menu.as_ref().is_some_and(FileMenu::accepting_input) {
            return;
        }
        if matches!(action, Options(_) | OptionsBack) {
            let pace = self.motion_pace();
            let Some(menu) = self.file_menu.as_mut() else { return };
            let Some(MenuTarget::Selection(paths)) = menu.request.as_ref().map(|r| &r.target) else { return };
            let was_options = menu.options.is_some();
            if let Options(extract) = action {
                menu.options = Some(archive_options(extract, paths));
                menu.cursor = Some(1);
                if !was_options { menu.note_navigation(true, pace); }
            } else {
                menu.options = None;
                menu.cursor = menu.commands.iter().position(|c| matches!(c.0, Options(_)));
                if was_options { menu.note_navigation(false, pace); }
            }
            menu.scroll = gpui::ScrollHandle::new();
            cx.notify();
            return;
        }
        if let Workspace(action) = action {
            self.choose_workspace_action(action, window, cx);
            return;
        }
        let Some(menu) = self.take_file_menu() else {
            return;
        };
        self.retire_file_menu(menu.clone(), cx);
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
            panel.status_message = Some(crate::tr_src!("fileMenu", "选择已变化，请重新打开菜单").into());
            return;
        }
        window.focus(&panel.list_focus, cx);
        if action == BatchRename {
            if let MenuTarget::Selection(paths) = request.target {
                if let Err(error) = self.open_batch_rename(paths, window, cx) {
                    self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
                }
            }
            return;
        }
        if action == Compare {
            let paths = match request.target {
                MenuTarget::Selection(paths) => paths,
                MenuTarget::Background(_) => {
                    let location = self.active_panel().location();
                    location.strip_prefix("fs:").map(|path| vec![path.replace('/', "\\")]).unwrap_or_default()
                }
            };
            if let Err(error) = self.open_compare(paths, window, cx) {
                self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
            }
            return;
        }
        if let RunQuick(quick) = action {
            if let MenuTarget::Selection(paths) = request.target {
                self.quick_archive(quick, paths, window, cx);
            }
            return;
        }
        if action == Archive {
            if let MenuTarget::Selection(paths) = request.target {
                self.open_archive(paths, window, cx);
            }
            return;
        }
        let result: Result<(), String> = match action {
            More => {
                panel.request_menu(request, menu.screen, cx);
                Ok(())
            }
            Open => {
                let MenuTarget::Selection(_) = request.target else {
                    return;
                };
                let Some(&row) = panel.model.selected_rows(1).first() else {
                    return;
                };
                panel.open_row(row, cx);
                Ok(())
            }
            Share => {
                let MenuTarget::Selection(paths) = request.target else {
                    return;
                };
                bosun_win::host_window::hwnd_of(window)
                    .ok_or_else(|| crate::tr_src!("fileMenu", "找不到窗口").to_owned())
                    .and_then(|hwnd| bosun_win::share::show(hwnd, paths).map_err(|e| e.to_string()))
            }
            Path => {
                let text = match request.target {
                    MenuTarget::Selection(paths) => paths.join("\r\n"),
                    MenuTarget::Background(dir) => dir,
                };
                bosun_win::clipboard::set_text(&text)
                    .map(|_| panel.status_message = Some(crate::tr_src!("fileMenu", "已复制路径").into()))
            }
            Properties => {
                panel.open_properties(cx);
                Ok(())
            }
            NewFolder => panel.create_folder_here(cx).map(|_| ()),
            ConfigureView => {
                if !matches!(panel.view_mode(),"details"|"combined"){let _=panel.set_view_mode("details",cx);}
                panel.content_command("view.configure",cx);
                Ok(())
            }
            Paste => {
                // 单个目录上的粘贴以该目录为目标；文件和多选沿用当前目录。
                if let MenuTarget::Selection(paths) = &request.target {
                    if paths.len() == 1 && panel.model.selected_rows(1).first()
                        .and_then(|&row| panel.model.entry_at(row)).is_some_and(|entry| entry.is_dir())
                    {
                        panel.paste_into(paths[0].clone(), cx).map(|_| ())
                    } else {
                        panel.paste_here(cx).map(|_| ())
                    }
                } else {
                    panel.paste_here(cx).map(|_| ())
                }
            }
            _ => {
                let (key, control) = match action {
                    Cut => ("x", true),
                    Copy => ("c", true),
                    Rename => ("f2", false),
                    Delete => ("delete", false),
                    Refresh => ("f5", false),
                    SelectAll => ("a", true),
                    _ => {
                        panel.status_message = Some(crate::tr_src!("fileMenu", "该菜单项当前不可用").into());
                        return;
                    }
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
            panel.status_message = Some(crate::tr_src_args!("fileMenu", "操作失败：{err}", "操作失败：{err}", &[("err", &(err))]));
        }
    }

    fn choose_workspace_action(&mut self, action: WorkspaceAction, window: &mut Window, cx: &mut Context<Self>) {
        let pace = self.motion_pace();
        let Some(menu) = self.file_menu.as_mut() else { return };
        let Some(workspace) = &mut menu.workspace else { return };
        if let WorkspaceAction::Page(page) = action {
            let changed = workspace.page != page;
            workspace.page = page;
            if changed { menu.note_navigation(page != WorkspaceMenuPage::Main, pace); }
            menu.cursor = None;
            menu.scroll = gpui::ScrollHandle::new();
            cx.notify();
            return;
        }
        let index = workspace.index;
        let anchor = menu.at;
        self.dismiss_file_menu(cx);
        if index >= self.workspace_count() {
            return;
        }
        if action == WorkspaceAction::Customize {
            self.customize_workspace(index, window, cx);
            return;
        }
        let mut appearance = self.workspace_appearance(index);
        match action {
            WorkspaceAction::Language => {
                let selected = self.workspace_locale(index);
                crate::language_picker::open(self, crate::language_picker::Target::Workspace(index),
                    selected, gpui::Bounds::new(anchor, Default::default()), window, cx);
                return;
            }
            WorkspaceAction::Theme(value) => appearance.theme = value,
            WorkspaceAction::Material(value) => appearance.material = value,
            WorkspaceAction::Reset => appearance = WorkspaceAppearance::default(),
            WorkspaceAction::Customize | WorkspaceAction::Page(_) => return,
        }
        self.persist_workspace_appearance(index, appearance, cx);
    }

    fn choose_drive(&mut self, action: Action, menu: FileMenu, window: &mut Window, cx: &mut Context<Self>) {
        if !menu.matches_current(self) {
            self.show_toast(crate::tr_src!("fileMenu", "驱动器已变化，请重新打开菜单"), crate::status_bar::ToastKind::Error, cx);
            return;
        }
        if let Some(row) = menu.drive_shell_row(action).filter(|_| {
            matches!(action, BitLocker | Format | Disconnect | Eject | PinStart | Properties)
        }) {
            let (path, id) = (row.parent_path.clone(), row.item.id);
            self.invoke_shell(menu, path, id, window, cx);
            return;
        }
        let Some(drive) = menu.drive.clone() else {
            self.show_toast(crate::tr_src!("fileMenu", "驱动器信息已失效，请重新打开菜单"), crate::status_bar::ToastKind::Error, cx);
            return;
        };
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
        if label.is_empty() || target.is_some_and(|target| is_builtin_shell_item(&label, target)) {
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

fn is_builtin_shell_item(label: &str, target: &MenuTarget) -> bool {
    let label = label.to_ascii_lowercase();
    match target {
        MenuTarget::Selection(_) => matches!(
            label.as_str(),
            "open"
                | "cut"
                | "copy"
                | "paste"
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
                | "粘贴"
                | "重命名"
                | "删除"
                | "分享"
                | "属性"
                | "開啟"
                | "剪下"
                | "複製"
                | "貼上"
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

const FILE_MENU_CORNER_RADIUS: f32 = host_window::PopupShape::RADIUS_DIP;
/// 菜单卡片入场 / 离场的时长；系统关闭动画或 `motion: off` 时直接省略。
const FILE_MENU_ENTER_MS: f32 = 106.;
const FILE_MENU_EXIT_MS: f32 = 84.;
/// 子页切换时高度与内容滑动共用的时长；保持短促。
pub(crate) const FILE_MENU_NAV_MS: f32 = 140.;
/// 子页横向切换时进入 / 退出两侧的短位移，单位 DIP。
const MENU_NAV_SLIDE: f32 = 18.;

/// 是否启用自绘无框阴影：菜单必须有材质承托（DWM 原生层，或 26H2 进程内 frost），
/// 且用户关闭了系统阴影。把"材质存在"与"有原生承载窗口"拆开，26H2 的 frost 菜单才会
/// 同样拿到柔和阴影和展开裁切。
fn uses_custom_shadow(has_native_material: bool, in_process: bool, show_shadow: bool) -> bool {
    !show_shadow && (has_native_material || in_process)
}

const ROW_HEIGHT: f32 = 32.;
const GROUP_GAP: f32 = 9.;
const WORK_AREA_MARGIN: f32 = 12.;

fn vertical_bounds(
    click: f32, work_height: f32, fixed: f32, rows: f32, locked: Option<bool>, loading: bool,
) -> (f32, f32, f32, bool) {
    let margin = WORK_AREA_MARGIN.min((work_height - 1.).max(0.) / 2.);
    let bottom = work_height - margin;
    let click = click.clamp(margin, bottom.max(margin));
    let above = click - margin;
    let below = bottom - click;
    // Shell 仍在加载时按空间较宽的一侧展开；显示后只朝这一侧伸缩。
    let desired = fixed + rows;
    let opens_above = locked.unwrap_or(above > below && (loading || desired > below));
    let available = if opens_above { above } else { below };
    let height = desired.min(available.max(1.));
    let top = if opens_above { click - height } else { click };
    (top, height, (height - fixed).max(0.), opens_above)
}

struct MenuPlacement {
    anchor: Point<Pixels>,
    work: Bounds<Pixels>,
    scale: f32,
}

struct MenuLayout {
    bounds: Bounds<Pixels>,
    rows_height: f32,
    scroll_height: f32,
    columns: usize,
    header_height: f32,
    header_separator: bool,
    opens_above: bool,
}

impl MenuPlacement {
    fn layout(&self, menu: &FileMenu, locked: Option<bool>) -> MenuLayout {
        let available = self.work.size;
        let click = self.anchor - self.work.origin;
        let (commands, pinned) = menu.layout();
        let builtin_rows = if menu.at_root() { commands.len() - pinned } else { 0 };
        let shell = menu.visible_shell();
        let rows_height = ROW_HEIGHT * (builtin_rows + shell.len() + usize::from(menu.status().is_some())) as f32
            + GROUP_GAP * shell.iter().filter(|row| row.divider).count() as f32;
        let width: f32 = if menu.drive.is_some() || menu.request.is_none() { 258. } else { 340. };
        let width = width.min((f32::from(available.width) - 12.).max(1.));
        let columns = (((width - 14.) / 54.) as usize).clamp(1, 6);
        let header_height = if !menu.at_root() {
            34.
        } else if pinned == 0 {
            0.
        } else {
            6. + 51. * pinned.div_ceil(columns) as f32
        };
        let native = menu.request.is_some() && menu.options.is_none();
        let header_separator = header_height > 0. && (rows_height > 0. || native);
        let fixed = 14. + header_height
            + if header_separator { GROUP_GAP } else { 0. }
            + if native { GROUP_GAP + ROW_HEIGHT } else { 0. };
        let (top, height, scroll_height, opens_above) = vertical_bounds(
            click.y.into(), available.height.into(), fixed, rows_height, locked, menu.loading,
        );
        let left = anchor(click.x.into(), width, available.width.into());
        MenuLayout {
            bounds: Bounds::new(self.work.origin + point(px(left), px(top)), size(px(width), px(height))),
            rows_height,
            scroll_height,
            columns,
            header_height,
            header_separator,
            opens_above,
        }
    }
}

/// 同一菜单内的页面切换：高度按缓动曲线从原值过渡到目标值，逐帧提交窗口边界。
/// 不裁内容，窗口自身负责裁切，因此展开和收缩都能走同一条路径。
struct MenuResize {
    id: u64,
    start: Instant,
    duration: Duration,
    from: f32,
    to: f32,
    opens_above: bool,
}

impl MenuResize {
    fn height(&self, elapsed: Duration) -> Pixels {
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0., 1.);
        px(self.from + (self.to - self.from) * crate::motion::ease_out(t))
    }
}

/// 子页切换时保留的旧菜单内容，用两个叠放图层做反向滑动与交叉淡入淡出。
struct MenuNavTransition {
    from: FileMenu,
    start: Instant,
    duration: Duration,
    forward: bool,
}

struct FileMenuPopup {
    root: WeakEntity<RootView>,
    owner: AnyWindowHandle,
    // 主窗口 HWND：合成材质的承载窗口以它为所有者（菜单自己的 HWND 不能当所有者，
    // 否则承载窗口会被强制排在菜单之上）。
    owner_hwnd: Option<isize>,
    popup_id: u64,
    placement: MenuPlacement,
    height: Pixels,
    resize: Option<MenuResize>,
    resize_id: u64,
    /// 最近一帧显示的菜单快照；下一次页面切换用它做离场图层。
    last_menu: Option<FileMenu>,
    nav_seen: u64,
    nav_transition: Option<MenuNavTransition>,
    focus_transfer: Option<(isize, isize)>,
    focus: Option<FocusHandle>,
    native_material: Option<bosun_win::mica::PopupMaterial>,
    removed_frame: Option<host_window::PopupFrame>,
    backdrop: Option<(PopupPlan, Backdrop, bool)>,
}

impl FileMenuPopup {
    fn place_height(&mut self, height: Pixels, opens_above: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(hwnd) = host_window::hwnd_of(window) else { return false };
        let physical = (f32::from(height) * self.placement.scale).round() as i32;
        let shape = self.removed_frame.as_ref().map(|f| f.shape);
        if host_window::position_popup(hwnd, self.native_material.as_ref(), shape, physical, opens_above, 0).is_ok() {
            self.height = height;
            window.bounds_changed(cx);
            true
        } else {
            false
        }
    }

    fn position(&mut self, layout: &MenuLayout, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.place_height(layout.bounds.size.height, layout.opens_above, window, cx);
    }

    fn cancel_resize(&mut self) {
        self.resize = None;
        self.resize_id = self.resize_id.wrapping_add(1);
    }

    fn start_resize(
        &mut self, target: Pixels, opens_above: bool, duration: Duration, start: Instant,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.resize_id = self.resize_id.wrapping_add(1);
        let id = self.resize_id;
        self.resize = Some(MenuResize {
            id,
            start,
            duration,
            from: f32::from(self.height),
            to: f32::from(target),
            opens_above,
        });
        cx.spawn_in(window, async move |popup, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(12)).await;
                let done = popup
                    .update_in(cx, |popup, window, cx| popup.step_resize(id, window, cx))
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    fn step_resize(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(resize) = self.resize.as_ref().filter(|resize| resize.id == id) else {
            return true;
        };
        let elapsed = resize.start.elapsed();
        let height = resize.height(elapsed);
        let opens_above = resize.opens_above;
        let done = elapsed >= resize.duration;
        let placed = self.place_height(height, opens_above, window, cx);
        if done || !placed {
            self.resize = None;
        }
        done || !placed
    }

    fn shadow_layer(shape: host_window::PopupShape, dark: bool) -> impl IntoElement {
        gpui::canvas(|_, _, _| (), move |outer, _, window, _| {
            let scale = window.scale_factor();
            let inset = shape.shadow_inset();
            let width = (f32::from(outer.size.width) * scale).round() as i32 - 2 * inset;
            let height = (f32::from(outer.size.height) * scale).round() as i32 - 2 * inset;
            if width <= 0 || height <= 0 { return; }
            let menu = outer.inset(px(inset as f32 / scale));
            // 深色背景上黑色阴影的亮度差更小，单独提高不透明度。
            let color = gpui::rgba(if dark { 0x00000066 } else { 0x0000003d });
            // GPUI 将 mask 向外取整。边界向内退 1/4 物理像素，避免分数缩放下
            // 浮点误差多覆盖一行，使相邻遮罩重复叠加或染黑 Mica。
            let mut paint = |left: i32, top: i32, right: i32, bottom: i32, alpha: f32| {
                let start = |v: i32| px((v as f32 + 0.25) / scale);
                let end = |v: i32| px((v as f32 - 0.25) / scale);
                let bounds = Bounds::from_corners(
                    outer.origin + point(start(left), start(top)),
                    outer.origin + point(end(right), end(bottom)),
                );
                let shadow = gpui::BoxShadow::new(px(0.), px(2.), color.opacity(alpha).into())
                    .blur_radius(px(5.));
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    window.paint_drop_shadows(menu, px(FILE_MENU_CORNER_RADIUS).into(), &[shadow]);
                });
            };
            let full_width = width + 2 * inset;
            paint(0, 0, full_width, inset, 1.);
            paint(0, inset + height, full_width, height + 2 * inset, 1.);
            paint(0, inset, inset, inset + height, 1.);
            paint(inset + width, inset, full_width, inset + height, 1.);
            // 圆角每个边缘像素只绘制落在弧线外的那部分阴影。
            let radius = shape.radius(width, height);
            corner_shadow_spans(radius, |x, end, y, alpha| {
                for row in [inset + y, inset + height - 1 - y] {
                    paint(inset + x, row, inset + end, row + 1, alpha);
                    paint(inset + width - end, row, inset + width - x, row + 1, alpha);
                }
            });
        }).absolute().inset_0()
    }

    fn dispatch(
        &self,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
    ) {
        defer_menu_owner(self.root.clone(), self.owner, self.popup_id, cx, action);
    }

}

impl Render for FileMenuPopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(root) = self.root.upgrade() else {
            window.remove_window();
            return div().into_any_element();
        };
        let view = root.read(cx);
        let menu = view
            .file_menu
            .as_ref()
            .filter(|menu| menu.popup_id == self.popup_id)
            .or_else(|| view.closing_file_menu.as_ref().filter(|menu| menu.popup_id == self.popup_id));
        let Some(menu) = menu else {
            window.remove_window();
            return div().into_any_element();
        };
        let closing = menu.closing;
        let rendered_menu = menu.clone();
        self.last_menu = Some(rendered_menu.clone());
        let layout = self.placement.layout(menu, Some(menu.opens_above));
        let source = PopupPlan::new(view.backdrop, view.settings());
        let dark = theme::is_dark();
        let mut replaced = false;
        if !self.backdrop.is_some_and(|(old, _, old_dark)| old == source && old_dark == dark) {
            if let Some((hwnd, owner)) = host_window::hwnd_of(window).zip(self.owner_hwnd) {
                let (actual, layer) = source.apply(window, hwnd, owner, dark);
                replaced = layer.is_some();
                self.native_material = layer;
                self.backdrop = Some((source, actual, dark));
            }
        }
        let actual = self.backdrop.map_or(Backdrop::Solid, |(_, actual, _)| actual);
        let frameless = uses_custom_shadow(
            self.native_material.is_some(),
            actual.in_process(),
            view.settings().bool_value(MICA_MENU_SHADOW),
        );
        let was_frameless = self.removed_frame.is_some();
        if frameless != was_frameless {
            if let Some(hwnd) = host_window::hwnd_of(window) {
                if frameless {
                    self.removed_frame = host_window::PopupFrame::remove(hwnd, self.placement.scale).ok();
                } else if let Some(frame) = self.removed_frame.take() {
                    let _ = frame.restore(hwnd);
                }
            }
        }
        let pace = if cx.reduce_motion() || !host_window::menu_animation_enabled() {
            crate::motion::Pace::Off
        } else {
            view.motion_pace()
        };
        // 两种底色先算好：`view` 借的是 `cx`，而下面 `position` / `root.update` 要可变借用。
        let plain_background = theme::popup_background(actual, view.settings());
        let frost_background = theme::frost_popup_background(actual, view.settings());
        if replaced || was_frameless != self.removed_frame.is_some() {
            self.cancel_resize();
            self.position(&layout, window, cx);
            if replaced && frameless {
                // 新主题的控制器有时在首次显示之后才交付画刷，下一帧重新
                // 绑定一次，以免一直使用二值的 GDI 回退区域。
                let popup = cx.weak_entity();
                window.on_next_frame(move |window, cx| {
                    let _ = popup.update(cx, |popup, cx| {
                        let Some(root) = popup.root.upgrade() else { return };
                        let view = root.read(cx);
                        let Some(menu) = view.file_menu.as_ref()
                            .filter(|m| m.popup_id == popup.popup_id)
                            .or_else(|| view.closing_file_menu.as_ref()
                                .filter(|m| m.popup_id == popup.popup_id))
                        else { return };
                        let layout = popup.placement.layout(menu, Some(menu.opens_above));
                        popup.position(&layout, window, cx);
                    });
                });
            }
        }
        // 26H2：材质是菜单卡自己画的模糊壁纸，底图按窗口所在显示器定位并随卡片
        // 圆角裁切。图层移动时底图仍铺满窗口，随窗口高度变化一起被裁切。
        let frost = actual
            .in_process()
            .then(|| crate::frost::layer(window, FILE_MENU_CORNER_RADIUS))
            .flatten();
        let background = if frost.is_some() { frost_background } else { plain_background };
        let owner = self.owner;
        let glow_span = if actual == Backdrop::Glow {
            self.owner_hwnd.zip(host_window::hwnd_of(window))
                .and_then(|(main, popup)| host_window::popup_horizontal_span(main, popup))
        } else {
            None
        };
        let target_height = layout.bounds.size.height;
        let transition = self.nav_transition.as_ref().and_then(|nav| {
            let progress = if nav.duration.is_zero() {
                1.
            } else {
                (nav.start.elapsed().as_secs_f32() / nav.duration.as_secs_f32()).clamp(0., 1.)
            };
            (progress < 1.).then(|| (nav.from.clone(), progress, nav.forward))
        });
        if self.nav_transition.is_some() && transition.is_none() {
            self.nav_transition = None;
        }
        let new_menu = root.update(cx, |root, cx| render(
            root, &rendered_menu, &layout, owner, actual, background, frost, glow_span, cx,
        ));
        let body = if let Some((from, progress, forward)) = transition {
            let old_layout = self.placement.layout(&from, Some(from.opens_above));
            let old_frost = actual
                .in_process()
                .then(|| crate::frost::layer(window, FILE_MENU_CORNER_RADIUS))
                .flatten();
            let old_menu = root.update(cx, |root, cx| render(
                root, &from, &old_layout, owner, actual, background, old_frost, glow_span, cx,
            ));
            window.request_animation_frame();
            // 先快后慢的 ease-out 让切换立刻响应、再柔和收尾；淡入淡出使用同一进度，
            // 避免缓入阶段旧页停留过久造成双文字重影。
            let eased = crate::motion::ease_out(progress);
            let enter = MENU_NAV_SLIDE * (1. - eased);
            let leave = MENU_NAV_SLIDE * eased;
            // 透明度不按对称交叉淡化：旧页更快退场（平方），把同一份不透明度
            // 补给新页，和恒为 1，底色不会在中段变暗；重叠的文字也不易糊成重影。
            let old_opacity = (1. - eased) * (1. - eased);
            let new_opacity = 1. - old_opacity;
            let (old_left, new_left) = if forward { (-leave, enter) } else { (leave, -enter) };
            let old_top = if layout.opens_above { self.height - old_layout.bounds.size.height } else { px(0.) };
            let new_top = if layout.opens_above { self.height - target_height } else { px(0.) };
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .id("file-menu-leaving")
                        .absolute()
                        .left(px(old_left))
                        .top(old_top)
                        .w_full()
                        .h(old_layout.bounds.size.height)
                        .opacity(old_opacity)
                        .child(old_menu),
                )
                .child(
                    div()
                        .id("file-menu-entering")
                        .absolute()
                        .left(px(new_left))
                        .top(new_top)
                        .w_full()
                        .h(target_height)
                        .opacity(new_opacity)
                        .child(new_menu),
                )
                .into_any_element()
        } else {
            let new_box = div().size_full().child(new_menu);
            if layout.opens_above && self.height != target_height {
                div()
                    .size_full()
                    .relative()
                    .child(new_box.absolute().top(self.height - target_height).h(target_height))
                    .into_any_element()
            } else {
                new_box.into_any_element()
            }
        };
        let mut container = div().size_full().relative();
        if let Some(frame) = &self.removed_frame {
            let padding = px(frame.shape.shadow_inset() as f32 / self.placement.scale);
            container = container.p(padding).child(Self::shadow_layer(frame.shape, dark));
        }
        if closing.is_none() {
            if let Some(focus) = &self.focus {
                if !focus.is_focused(window) {
                    window.focus(focus, cx);
                }
                container = container.track_focus(focus)
                    .on_key_down(cx.listener(|popup, event: &gpui::KeyDownEvent, _, cx| {
                        let key = event.keystroke.key.clone();
                        popup.dispatch(cx, move |root, window, cx| root.menu_key(&key, window, cx));
                        cx.stop_propagation();
                    }));
            }
        }
        let content = container.child(crate::motion::rise(
            div().size_full().child(body), "file-menu-reveal", pace, FILE_MENU_ENTER_MS,
        ));
        let content = content.into_any_element();
        let Some(started) = closing else {
            return content;
        };
        let duration = pace.duration(FILE_MENU_EXIT_MS);
        let progress = if duration.is_zero() {
            1.
        } else {
            (started.elapsed().as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.)
        };
        if progress < 1. {
            window.request_animation_frame();
        }
        let eased = crate::motion::ease_in_out(progress);
        div()
            .size_full()
            .relative()
            .top(px(3. * eased))
            .opacity(1. - eased)
            .child(content)
            .into_any_element()
    }
}

fn on_menu_owner(
    owner: AnyWindowHandle,
    popup_id: u64,
    cx: &mut Context<RootView>,
    action: impl FnOnce(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) {
    defer_menu_owner(cx.weak_entity(), owner, popup_id, cx, action);
}

fn defer_menu_owner<T: 'static>(
    root: WeakEntity<RootView>,
    owner: AnyWindowHandle,
    popup_id: u64,
    cx: &mut Context<T>,
    action: impl FnOnce(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) {
    cx.defer(move |app| {
        let _ = app.update_window(owner, |_, window, app| {
            let _ = root.update(app, |root, cx| {
                if root.file_menu.as_ref().is_some_and(|menu| menu.popup_id == popup_id) {
                    action(root, window, cx);
                }
            });
        });
    });
}

fn separator() -> impl IntoElement {
    div()
        .h(px(GROUP_GAP))
        .flex()
        .items_center()
        .px(px(4.))
        .child(div().h(px(1.)).w_full().bg(theme::divider()))
}

fn render(
    root: &RootView, menu: &FileMenu, layout: &MenuLayout, owner: AnyWindowHandle, material: Backdrop,
    background: gpui::Rgba, frost: Option<AnyElement>,
    glow_span: Option<(f32, f32)>,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let tooltip_settings = std::rc::Rc::new(root.settings_snapshot());
    let tip = |label: String| crate::file_panel::popup_toolbar_tip(label, material, tooltip_settings.clone());
    let popup_id = menu.popup_id;
    let (builtin, pinned) = menu.layout();
    let at_root = menu.at_root();
    let (commands, top) = if at_root {
        (builtin, pinned)
    } else {
        (&builtin[..0], 0)
    };
    let has_native = menu.request.is_some() && menu.options.is_none();
    let shell_rows = menu.visible_shell();
    let status = menu.status();
    let header_height = layout.header_height;
    let rows_height = layout.rows_height;
    let scroll_height = layout.scroll_height;
    let scrollable = rows_height > scroll_height;
    let mut pinned_items = Vec::with_capacity(top);
    let mut rows = Vec::new();
    let workspace_appearance = menu.workspace.as_ref()
        .filter(|workspace| workspace.index < root.workspace_count())
        .map(|workspace| root.workspace_appearance(workspace.index));
    for (index, &(action, glyph, label, hint)) in commands.iter().enumerate() {
        let hint = if action == Workspace(WorkspaceAction::Language) {
            crate::language_picker::label(menu.workspace.as_ref().and_then(|w| root.workspace_locale(w.index)))
        } else { hint };
        let mut label = match action {
            BitLocker => menu.drive_shell_row(action).map_or(label, |row| row.label.as_str()),
            PinQuick if menu.drive.as_ref().is_some_and(|drive| {
                let key = crate::nav_tree::key_of(&drive.root);
                root.left.tree.pinned().iter().any(|path| crate::nav_tree::key_of(path) == key)
            }) => crate::tr_src!("fileMenu", "取消固定到快速访问"),
            _ => label,
        }.to_owned();
        if menu.workspace.is_some() {
            if let Some(localized) = workspace_command_label(action) { label = localized.to_owned(); }
        } else if let Some(localized) = crate::i18n::lookup_dynamic("fileMenu", &label) {
            label = localized.to_owned();
        }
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
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    on_menu_owner(owner, popup_id, cx, move |root, window, cx| root.choose_menu(action, window, cx));
                }));
        }
        if index < top {
            let short_label = match action {
                OpenTab => crate::tr_src!("fileMenu", "新标签页"),
                OpenWindow => crate::tr_src!("fileMenu", "新窗口"),
                BitLocker => "BitLocker",
                PinQuick => crate::tr_src!("fileMenu", "快速访问"),
                PinStart => crate::tr_src!("fileMenu", "开始菜单"),
                MapNetworkDrive => crate::tr_src!("fileMenu", "网络驱动器"),
                _ => &label,
            };
            pinned_items.push(
                item.flex_col()
                    .justify_center()
                    .flex_1()
                    .h(px(51.))
                    .pt(px(5.))
                    .gap(px(3.))
                    .text_size(px(12.))
                    .child(icon(glyph, 17., ink))
                    .child(div().max_w_full().overflow_hidden().whitespace_nowrap().text_ellipsis()
                        .child(short_label.to_owned()))
                    .tooltip(tip(if hint.is_empty() { label } else { format!("{label}  {hint}") }))
                    .into_any_element(),
            );
        } else {
            let trailing_icon = match action {
                Options(_) => Some("chevron-right"),
                Workspace(WorkspaceAction::Language) => Some("chevron-down"),
                Workspace(WorkspaceAction::Page(page)) if page != WorkspaceMenuPage::Main => Some("chevron-right"),
                Workspace(WorkspaceAction::Theme(value))
                    if workspace_appearance.is_some_and(|appearance| appearance.theme == value) => Some("check"),
                Workspace(WorkspaceAction::Material(value))
                    if workspace_appearance.is_some_and(|appearance| appearance.material == value) => Some("check"),
                _ => None,
            };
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
                    .children(trailing_icon.map(|glyph| icon(glyph, 12., ink)))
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
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    on_menu_owner(owner, popup_id, cx, move |root, window, cx| root.choose_shell(index, window, cx));
                }));
        }
        if shell.label.chars().count() > 25 || shell.shortcut.chars().count() > 14 {
            let title = if shell.shortcut.is_empty() {
                shell.label.clone()
            } else {
                format!("{}   {}", shell.label, shell.shortcut)
            };
            row = row.tooltip(tip(title));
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

    let header = if at_root && top == 0 {
        None
    } else if at_root {
        let columns = layout.columns;
        let mut items = pinned_items.into_iter();
        Some(div().h(px(header_height)).flex().flex_col().children(
            (0..top.div_ceil(columns)).map(|_| {
                div().flex().items_center().gap(px(2.)).children(items.by_ref().take(columns))
            })
        ).into_any_element())
    } else {
        Some(div()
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
                    .tooltip(tip(crate::tr_src!("fileMenu", "返回").to_owned()))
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
            .into_any_element())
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
        .child(div().flex_1().child(if menu.drive.is_some() { crate::tr_src!("fileMenu", "显示更多选项") } else { crate::tr_src!("fileMenu", "Windows 原生菜单") }))
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::text_tertiary())
                .child(crate::tr_src!("fileMenu", "Shift + 右键")),
        )
        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            on_menu_owner(owner, popup_id, cx, |root, window, cx| root.choose_menu(More, window, cx));
        }));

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
    let pinned_below = at_root && layout.opens_above;
    let (top_header, bottom_header) = if pinned_below { (None, header) } else { (header, None) };

    // 26H2 的进程内材质：底图与 tint 都排在内容之前，二者各自按圆角裁切；
    // `overflow_hidden` 只能按矩形裁，不能用来裁圆角壁纸。
    // 非进程内路径交给 upstream 的 `material_slice`（处理 Glow / Mica / Acrylic / Solid）。
    let frosted = frost.is_some();
    div()
        .id("file-menu")
        .size_full()
        .relative()
        .rounded(px(FILE_MENU_CORNER_RADIUS))
        .when_else(
            matches!(material, Backdrop::Mica | Backdrop::Glow),
            |menu| menu.p(px(7.)),
            |menu| menu.p(px(6.)).border_1().border_color(theme::settings_panel_border()),
        )
        .when_else(
            frosted,
            |menu| {
                let tint = div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .size_full()
                    .rounded(px(FILE_MENU_CORNER_RADIUS))
                    .bg(background);
                menu.children(frost).child(tint)
            },
            |menu| menu.material_slice(material, background, FILE_MENU_CORNER_RADIUS, root.settings(), glow_span),
        )
        .flex()
        .flex_col()
        .font_family("Segoe UI")
        .text_size(px(13.))
        .text_color(theme::text_primary())
        .children(top_header)
        .children((layout.header_separator && !pinned_below).then(separator))
        .child(scroll_view)
        .children(has_native.then(separator))
        .children(has_native.then_some(native))
        .children((layout.header_separator && pinned_below).then(separator))
        .children(bottom_header)
        .into_any_element()
}

/// 以像素中心到圆弧的有符号距离近似覆盖率。全在弧外的像素按行合并。
fn corner_shadow_spans(radius: f32, mut paint: impl FnMut(i32, i32, i32, f32)) {
    let extent = radius.ceil() as i32;
    for y in 0..extent {
        let dy = (radius - y as f32 - 0.5).max(0.);
        let mut solid = 0;
        for x in 0..extent {
            let dx = (radius - x as f32 - 0.5).max(0.);
            let alpha = (dx * dx + dy * dy).sqrt() - radius + 0.5;
            if alpha <= 0. { break; }
            if alpha >= 1. {
                solid += 1;
            } else {
                paint(x, x + 1, y, alpha);
            }
        }
        if solid > 0 { paint(0, solid, y, 1.); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_resize_eases_height_monotonically_for_growth_and_shrink() {
        let duration = Duration::from_millis(140);
        for (from, to) in [(120., 280.), (280., 120.)] {
            let resize = MenuResize {
                id: 0, start: Instant::now(), duration, from, to, opens_above: true,
            };
            assert!((f32::from(resize.height(Duration::ZERO)) - from).abs() < 0.01);
            assert!((f32::from(resize.height(duration)) - to).abs() < 0.01);
            let mut previous = from;
            for ms in 1..=duration.as_millis() as u64 {
                let current = f32::from(resize.height(Duration::from_millis(ms)));
                if from < to { assert!(current >= previous); } else { assert!(current <= previous); }
                previous = current;
            }
            assert!((previous - to).abs() < 0.01);
        }
    }

    #[test]
    fn menu_resize_uses_ease_out_curve() {
        let resize = MenuResize {
            id: 0, start: Instant::now(), duration: Duration::from_millis(200),
            from: 100., to: 300., opens_above: true,
        };
        let quarter = f32::from(resize.height(Duration::from_millis(50)));
        let three_quarters = f32::from(resize.height(Duration::from_millis(150)));
        assert!((quarter - 215.625).abs() < 0.01);
        assert!((three_quarters - 296.875).abs() < 0.01);
        assert!((f32::from(resize.height(Duration::from_millis(100))) - 275.).abs() < 0.01);
    }
    #[test]
    fn shadow_coverage_is_smooth_and_does_not_overlap() {
        for radius in [9., 11.25, 13.5, 15.75, 18.] {
            let n = f32::ceil(radius) as usize;
            let mut corner = vec![vec![0.; n]; n];
            corner_shadow_spans(radius, |x, end, y, alpha| {
                for cell in &mut corner[y as usize][x as usize..end as usize] {
                    assert_eq!(*cell, 0.);
                    *cell = alpha;
                }
            });
            assert_eq!(corner[0][0], 1.);
            assert!(corner[0].iter().any(|&a| a > 0. && a < 1.));
            for (y, row) in corner.iter().enumerate() {
                assert!(row.windows(2).all(|w| w[0] >= w[1]));
                for (x, &alpha) in row.iter().enumerate() {
                    assert_eq!(alpha, corner[x][y]);
                }
            }
        }
    }
    #[test]
    fn frost_menu_respects_shadow_setting_without_native_material() {
        assert!(uses_custom_shadow(false, true, false));
        assert!(!uses_custom_shadow(false, true, true));
        assert!(uses_custom_shadow(true, false, false));
        assert!(!uses_custom_shadow(true, false, true));
        assert!(!uses_custom_shadow(false, false, false));
    }

    #[test]
    fn workspace_material_menu_includes_glow_material() {
        let labels: Vec<&'static str> = WorkspaceMenuPage::Material
            .commands()
            .iter()
            .map(|command| command.2)
            .collect();
        assert_eq!(
            labels,
            ["返回", "跟随全局设置", "云母", "亚克力", "柔光（自绘）", "纯色"]
        );
    }

    #[test]
    fn menu_flips_at_edges() {
        assert_eq!(anchor(700., 292., 800.), 408.);
        assert_eq!(anchor(100., 292., 800.), 100.);
        assert_eq!(anchor(2., 292., 260.), 6.);
    }

    #[test]
    fn vertical_placement_uses_the_loaded_content_height() {
        assert_eq!(vertical_bounds(300., 520., 57., 64., None, false), (300., 121., 64., false));
        assert_eq!(vertical_bounds(400., 520., 57., 64., None, false), (279., 121., 64., true));
        assert_eq!(vertical_bounds(300., 520., 57., 64., None, true), (179., 121., 64., true));
    }

    #[test]
    fn async_growth_keeps_the_opening_edge_and_work_area_margins() {
        let down = vertical_bounds(150., 520., 57., 64., None, true);
        assert_eq!(vertical_bounds(150., 520., 57., 720., Some(down.3), false), (150., 358., 301., false));
        let up = vertical_bounds(400., 520., 57., 64., None, true);
        let grown = vertical_bounds(400., 520., 57., 720., Some(up.3), false);
        assert_eq!(up.0 + up.1, grown.0 + grown.1);
        assert_eq!(grown, (12., 388., 331., true));
        // 内容变化后本来能向下放得下，也不翻转已经钉住的菜单。
        assert_eq!(vertical_bounds(400., 520., 57., 0., Some(up.3), false), (343., 57., 0., true));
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
    fn paste_is_pinned_by_default_and_remains_available_when_unpinned() {
        let mut settings = Settings::defaults();
        let (items, pinned) = configured_commands(&settings, ITEM_MENU_PINS, FILE.to_vec());
        assert!(items[..pinned].iter().any(|item| item.0 == Paste));
        let (background, pinned) = configured_commands(&settings, BACKGROUND_MENU_PINS, BACKGROUND.to_vec());
        assert_eq!(background[..pinned][0].0, Paste);

        settings.set_clamped(ITEM_MENU_PINS, serde_json::json!(["properties"])).unwrap();
        let (items, pinned) = configured_commands(&settings, ITEM_MENU_PINS, FILE.to_vec());
        assert_eq!(pinned, 1);
        assert_eq!(items[0].0, Properties);
        assert!(items[pinned..].iter().any(|item| item.0 == Paste));
        assert_eq!(items.len(), FILE.len());
    }

    #[test]
    fn multi_selection_skips_single_item_commands() {
        let (commands, pinned) = configured_commands(&Settings::defaults(), ITEM_MENU_PINS, FILE.to_vec());
        let mut menu = FileMenu {
            commands,
            pinned,
            request: Some(MenuRequest {
                target: MenuTarget::Selection(vec!["a".into(), "b".into()]),
                shift: false,
            }),
            cursor: Some(1),
            ..FileMenu::new("left", Default::default())
        };
        menu.step(true);
        assert_eq!(menu.commands[menu.cursor.unwrap()].0, Share);
        menu.step(false);
        assert_eq!(menu.commands[menu.cursor.unwrap()].0, Copy);
    }
}
