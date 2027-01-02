//! 命令面板：Ctrl+Shift+P（命令）与 Ctrl+P（快速跳转）。
//!
//! 模糊匹配放在这一层而不是 core：它只服务于 UI 的候选列表，纯函数仍然可以
//! 被 --self-test 直接断言（fuzzy_score / command_entries 都是 pub）。

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, ClickEvent, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};

use crate::{file_panel::address_bar::Editor, root::RootView};
use gpui::AppContext;
use std::time::Duration;
use crate::{icon_font, theme};

/// 面板模式：命令集 / 位置跳转。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    Commands,
    Goto,
    Everything,
    Workspaces,
    WorkspaceCreate,
    WorkspaceRename,
}

impl PaletteMode {
    fn uses_editor(self) -> bool {
        !matches!(self, Self::Commands | Self::Goto)
    }

    fn scrolls_results(self) -> bool {
        matches!(self, Self::Everything | Self::Workspaces)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            // 探针协议（docs/notes-rust-m3.md §5）用单数 command；parse 两种都收。
            Self::Commands => "command",
            Self::Goto => "goto",
            Self::Everything => "everything",
            Self::Workspaces => "workspaces",
            Self::WorkspaceCreate => "workspace-create",
            Self::WorkspaceRename => "workspace-rename",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "commands" | "command" | "cmd" | "" => Some(Self::Commands),
            "goto" | "paths" | "path" => Some(Self::Goto),
            "everything" | "search" => Some(Self::Everything),
            "workspaces" => Some(Self::Workspaces),
            "workspace-create" => Some(Self::WorkspaceCreate),
            "workspace-rename" => Some(Self::WorkspaceRename),
            _ => None,
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Self::Commands => crate::tr_src!("palette", "输入命令（例如 视图 / 页签 / 分栏）"),
            Self::Goto => crate::tr_src!("palette", "输入路径或位置（fs:D:/Temp）"),
            Self::Everything => crate::tr_src!("palette", "搜索文件和文件夹 · Everything"),
            Self::Workspaces => crate::tr_src!("palette", "搜索工作区"),
            Self::WorkspaceCreate => crate::tr_src!("palette", "输入新工作区名称"),
            Self::WorkspaceRename => crate::tr_src!("palette", "输入工作区名称"),
        }
    }
}

pub(crate) struct WorkspaceOverflow {
    pub visible_tabs: Vec<usize>,
    pub right_edge: f32,
}

const OVERFLOW_WIDTH: f32 = 330.;

/// 命令面板的状态。不参与会话持久化（打开状态跨启动没有意义）。
pub struct Palette {
    pub mode: PaletteMode,
    pub text: String,
    pub selected: usize,
    pub(crate) workspace_overflow: Option<WorkspaceOverflow>,
    search_offset: usize,
    pub focus: FocusHandle,
    editor: Option<gpui::Entity<Editor>>,
    _editor_subscription: Option<gpui::Subscription>,
    pub search_results: Option<Result<bosun_win::everything::Results, String>>,
    search_worker: Option<SearchWorker>,
    search_revision: u64,
    search_limit: u32,
    pub(crate) search_pending: bool,
}

impl Palette {
    pub fn new(mode: PaletteMode, search_limit: u32, cx: &mut Context<RootView>) -> Self {
        Self {
            mode,
            text: String::new(),
            selected: 0,
            workspace_overflow: None,
            search_offset: 0,
            focus: cx.focus_handle(),
            editor: None,
            _editor_subscription: None,
            search_results: None,
            search_worker: None,
            search_revision: 0,
            search_limit,
            search_pending: false,
        }
    }
    pub(crate) fn change_input_mode(&mut self, mode: PaletteMode, text: String, cx: &mut Context<RootView>) {
        self.mode = mode;
        self.text = text;
        self.selected = 0;
        self.search_offset = 0;
        if let Some(editor) = &self.editor {
            editor.update(cx, |editor, cx| {
                editor.set_search_text(&self.text);
                cx.notify();
            });
        }
    }

    pub(crate) fn init_input(&mut self, cx: &mut Context<RootView>) {
        if !self.mode.uses_editor() { return; }
        let editor = cx.new(|_| Editor::search(self.focus.clone(), &self.text));
        self._editor_subscription = Some(cx.observe(&editor, |root, editor, cx| {
            let Some(palette) = &mut root.palette else { return; };
            if palette.editor.as_ref().map(|current| current.entity_id()) != Some(editor.entity_id()) { return; }
            if let Some(query) = editor.read(cx).committed_search_text() {
                if palette.text != query {
                    palette.text = query.to_string();
                    if palette.mode == PaletteMode::Everything {
                        palette.update_search();
                    } else {
                        palette.selected = 0;
                        palette.search_offset = 0;
                    }
                }
            }
            cx.notify();
        }));
        self.editor = Some(editor);
        if self.mode == PaletteMode::Everything {
            self.update_search();
        }
    }

    pub(crate) fn probe_insert_text(&self, text: &str, window: &mut Window, cx: &mut Context<RootView>) -> Result<(), String> {
        use gpui::EntityInputHandler;
        let editor = self.editor.as_ref().ok_or_else(|| crate::tr_src!("palette", "当前面板不支持文本输入探针").to_string())?;
        editor.update(cx, |editor, cx| editor.replace_text_in_range(None, text, window, cx));
        Ok(())
    }

    pub(crate) fn set_search_limit(&mut self, limit: u32) {
        if self.search_limit != limit {
            self.search_limit = limit;
            if self.mode == PaletteMode::Everything {
                self.update_search();
            }
        }
    }

    fn update_search(&mut self) {
        self.selected = 0;
        self.search_offset = 0;
        self.search_results = None;
        self.search_revision = self.search_revision.wrapping_add(1);
        let query = self.text.trim();
        self.search_pending = !query.is_empty();
        if !self.search_pending {
            if let Some(worker) = &self.search_worker {
                let _ = worker.request.send((self.search_revision, String::new(), self.search_limit));
            }
            return;
        }

        if self.search_worker.is_none() {
            match SearchWorker::spawn() {
                Ok(worker) => self.search_worker = Some(worker),
                Err(err) => {
                    self.search_pending = false;
                    self.search_results = Some(Err(err.to_string()));
                    return;
                }
            }
        }
        if self.search_worker.as_ref().unwrap().request.send((self.search_revision, query.to_owned(), self.search_limit)).is_err() {
            self.search_worker = None;
            self.search_pending = false;
            self.search_results = Some(Err(crate::tr_src!("palette", "Everything 搜索线程已退出，请重试").into()));
        }
    }

    pub(crate) fn poll_search(&mut self) -> bool {
        let Some(worker) = &self.search_worker else { return false; };
        let mut changed = false;
        while let Ok((revision, result)) = worker.results.try_recv() {
            if revision == self.search_revision && self.search_pending {
                self.search_pending = false;
                self.search_results = Some(result);
                changed = true;
            }
        }
        changed
    }
}

type SearchReply = Result<bosun_win::everything::Results, String>;

pub(crate) struct SearchWorker {
    pub(crate) request: std::sync::mpsc::Sender<(u64, String, u32)>,
    pub(crate) results: std::sync::mpsc::Receiver<(u64, SearchReply)>,
}

impl SearchWorker {
    pub(crate) fn spawn() -> std::io::Result<Self> {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        let (request, inbox) = channel::<(u64, String, u32)>();
        let (outbox, results) = channel();
        std::thread::Builder::new().name("bosun-everything".into()).spawn(move || {
            while let Ok(mut latest) = inbox.recv() {
                // 搜索线程独占 Win32 消息泵。输入停顿后只处理最新请求。
                loop {
                    match inbox.recv_timeout(Duration::from_millis(140)) {
                        Ok(next) => latest = next,
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                let (revision, query, limit) = latest;
                if query.is_empty() { continue; }
                if outbox.send((revision, bosun_win::everything::search(&query, limit))).is_err() {
                    return;
                }
            }
        })?;
        Ok(Self { request, results })
    }
}

/// 一条命令：id 用于执行，label 显示，shortcut 是右侧提示。
pub struct Command {
    pub id: &'static str,
    pub label: &'static str,
    pub shortcut: &'static str,
}

/// 命令集。顺序就是"空查询时的展示顺序"：最常用的排前面。
pub const COMMANDS: &[Command] = &[
    Command {
        id: "view.details",
        label: "视图：详情",
        shortcut: "",
    },
    Command {
        id: "view.icons",
        label: "视图：大图标",
        shortcut: "",
    },
    Command {
        id:"view.columns",label:"视图：手风琴分栏",shortcut:"Ctrl+Shift+3",
    },
    Command {
        id:"view.combined",label:"视图：综合视图",shortcut:"Ctrl+Shift+4",
    },
    Command {id:"view.configure",label:"选择列与分组",shortcut:""},
    Command {id:"view.fit",label:"自动调整所有列",shortcut:""},
    Command {id:"view.group.modified",label:"按修改日期分组",shortcut:""},
    Command {id:"view.group.type",label:"按类型分组",shortcut:""},
    Command {id:"view.group.size",label:"按大小分组",shortcut:""},
    Command {id:"view.group.none",label:"取消分组",shortcut:""},
    Command {
        id: "split.horizontal",
        label: "分栏：左右切分",
        shortcut: "Alt+Shift+H",
    },
    Command {
        id: "split.vertical",
        label: "分栏：上下切分",
        shortcut: "Alt+Shift+V",
    },
    Command {
        id: "pane.close",
        label: "关闭当前窗格",
        shortcut: "Ctrl+Shift+W",
    },
    Command {
        id: "tab.new",
        label: "新建页签",
        shortcut: "Ctrl+T",
    },
    Command { id: "tab.reopen", label: "恢复关闭的文件夹页签", shortcut: "Ctrl+Shift+T" },
    Command { id: "tab.duplicate", label: "复制当前文件夹页签", shortcut: "Ctrl+Alt+T" },
    Command { id: "tab.pin", label: "固定 / 取消固定当前页签", shortcut: "Ctrl+Alt+P" },
    Command {
        id: "tab.close",
        label: "关闭当前页签",
        shortcut: "Ctrl+W",
    },
    Command {
        id: "tab.next",
        label: "下一个页签",
        shortcut: "Ctrl+Tab",
    },
    Command {
        id: "sidebar.left",
        label: "切换左侧栏",
        shortcut: "Ctrl+B",
    },
    Command {
        id: "sidebar.right",
        label: "切换右侧栏",
        shortcut: "Ctrl+Alt+B",
    },
    Command {
        id: "panel.bottom",
        label: "切换下栏",
        shortcut: "Ctrl+J",
    },
    Command {
        id: "panel.output",
        label: "下栏：输出",
        shortcut: "",
    },
    Command {
        id: "panel.queue",
        label: "下栏：操作队列",
        shortcut: "",
    },
    Command {
        id: "nav.goto",
        label: "导航到路径…",
        shortcut: "Ctrl+P",
    },
    Command {
        id: "file.refresh",
        label: "刷新",
        shortcut: "F5",
    },
    Command {
        id: "file.lockers",
        label: "查看占用者",
        shortcut: "",
    },
    Command {
        id: "file.folderSize",
        label: "计算文件夹大小",
        shortcut: "",
    },
    Command {
        id: "file.folderSizeCancel",
        label: "取消文件夹大小计算",
        shortcut: "",
    },
    Command {
        id: "file.safeCopyRecovery",
        label: "查看安全复制恢复清单",
        shortcut: "",
    },
    Command {
        id: "file.safeCopyRecoveryDismiss",
        label: "忽略安全复制恢复清单",
        shortcut: "",
    },
    Command {
        id: "edit.undo",
        label: "撤销",
        shortcut: "Ctrl+Z",
    },
    Command {
        id: "edit.redo",
        label: "重做",
        shortcut: "Ctrl+Y",
    },
    Command {
        id: "settings.open",
        label: "打开设置",
        shortcut: "Ctrl+,",
    },
    Command {
        id: "help.about",
        label: "关于 Bosun（占位）",
        shortcut: "",
    },
];

/// 一条候选结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 执行标识：命令 id，或 goto:<Location URI>。
    pub id: String,
    pub label: String,
    pub shortcut: String,
}

/// 子序列模糊匹配：返回得分（越大越靠前），不是子序列则 None。
///
/// 打分为三项之和：连续命中 +8、命中词首 +6、间隔每 4 个字符 -1。
/// 空查询给 0 分（全部候选按原顺序保留），这样 Ctrl+P 刚打开就能看到历史与各窗格位置。
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if query.is_empty() {
        return Some(0);
    }
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut score = 0i32;
    let mut next = 0usize;
    let mut last: Option<usize> = None;
    for (index, ch) in text.iter().enumerate() {
        if next >= query.len() {
            break;
        }
        if *ch != query[next] {
            continue;
        }
        if last == Some(index.wrapping_sub(1)) && index > 0 {
            score += 8;
        }
        if index == 0 || !text[index - 1].is_alphanumeric() {
            score += 6;
        }
        if let Some(previous) = last {
            score -= ((index - previous - 1) / 4) as i32;
        } else {
            score -= (index / 4) as i32;
        }
        last = Some(index);
        next += 1;
    }
    if next == query.len() {
        Some(score)
    } else {
        None
    }
}

/// 命令集的过滤 + 排序（空查询返回全部）。
pub fn command_entries(query: &str) -> Vec<Entry> {
    let mut scored: Vec<(i32, usize, Entry)> = COMMANDS
        .iter()
        .enumerate()
        .filter_map(|(index, command)| {
            let label = crate::i18n::lookup_dynamic("palette", command.label).unwrap_or(command.label);
            fuzzy_score(query, label).map(|score| {
                (
                    score,
                    index,
                    Entry {
                        id: command.id.to_string(),
                        label: label.to_string(),
                        shortcut: command.shortcut.to_string(),
                    },
                )
            })
        })
        .collect();
    // 同分按命令表顺序排，避免"每次打开顺序都不一样"。
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, entry)| entry).collect()
}

/// 当前应该显示的候选（命令模式取命令集，跳转模式取各窗格历史/位置）。
pub fn entries(root: &RootView, palette: &Palette) -> Vec<Entry> {
    match palette.mode {
        PaletteMode::Commands => command_entries(&palette.text),
        PaletteMode::Goto => root.goto_entries(&palette.text),
        PaletteMode::Workspaces | PaletteMode::WorkspaceCreate | PaletteMode::WorkspaceRename => {
            let visible = palette.workspace_overflow.as_ref()
                .map(|overflow| overflow.visible_tabs.as_slice()).unwrap_or_default();
            root.workspace_entries(palette.mode, &palette.text, visible)
        }

        PaletteMode::Everything => match &palette.search_results {
            Some(Ok(results)) => results.hits.iter().enumerate().map(|(index, hit)| Entry {
                id: format!("everything:{index}"),
                label: std::path::Path::new(&hit.path).file_name()
                    .and_then(|name| name.to_str()).unwrap_or(&hit.path).to_string(),
                shortcut: hit.path.clone(),
            }).collect(),
            _ => Vec::new(),
        },
    }
}

pub fn render(root: &mut RootView, window_width: f32, cx: &mut Context<RootView>) -> AnyElement {
    let Some(palette) = root.palette.as_ref() else {
        return div().into_any_element();
    };
    let mode = palette.mode;
    let overflow_left = palette.workspace_overflow.as_ref().map(|overflow| {
        (overflow.right_edge.min(window_width - 8.) - OVERFLOW_WIDTH).max(8.)
    });
    let placeholder = match (mode, palette.workspace_overflow.as_ref()) {
        (PaletteMode::Workspaces, Some(overflow)) if overflow.visible_tabs.len() == root.workspace_count() => {
            crate::tr_src!("palette", "输入名称以新建工作区")
        }
        (PaletteMode::Workspaces, Some(_)) => crate::tr_src!("palette", "搜索其余工作区"),
        _ => mode.placeholder(),
    };
    let text = palette.text.clone();
    let selected = palette.selected;
    let active_hit = palette.search_results.as_ref().and_then(|result| result.as_ref().ok())
        .and_then(|results| results.hits.get(selected));
    let focus = palette.focus.clone();
    let editor = palette.editor.clone();
    let show_placeholder = text.is_empty() && mode != PaletteMode::Everything
        && editor.as_ref().is_some_and(|editor| !editor.read(cx).has_composition());
    let items = entries(root, palette);
    let count = items.len();
    let limit = 10usize;
    // 滚动窗口跟随键盘选择，保留原索引供鼠标与 Enter 执行同一条命令。
    let start = if mode.scrolls_results() {
        palette.search_offset.min(selected).max(selected.saturating_sub(limit - 1))
    } else {
        selected.saturating_sub(limit - 1)
    };
    let window_items: Vec<(usize, Entry)> = items
        .into_iter()
        .enumerate()
        .skip(start)
        .take(limit)
        .collect();

    let rows = window_items
        .into_iter()
        .map(|(index, entry)| {
            let active = index == selected;
            let search_hit = (mode == PaletteMode::Everything).then(|| {
                root.palette.as_ref()?.search_results.as_ref()?.as_ref().ok()?.hits.get(index)
                    .map(|hit| (hit.path.clone(), hit.folder))
            }).flatten();
            let workspace = entry.id.strip_prefix("workspace:").and_then(|index| index.parse::<usize>().ok());
            let appearance = workspace.map(|index| root.workspace_appearance(index));
            let icon = match entry.id.as_str() {
                "view.details" => "view-details",
                "view.icons" => "view-grid",
                "split.horizontal" => "split-side-by-side",
                "split.vertical" => "split-stacked",
                "pane.close" | "tab.close" => "close",
                "tab.new" => "add",
                "tab.next" => "forward",
                "sidebar.left" => "panel-left",
                "sidebar.right" => "panel-right",
                "panel.bottom" => "panel-bottom",
                "panel.queue" => "clock",
                "panel.output" => "document",
                "settings.open" => "settings",
                "edit.undo" => "back",
                "edit.redo" => "forward",
                "file.lockers" => "search",
                "file.folderSize" => "folder",
                "file.folderSizeCancel" => "close",
                "file.safeCopyRecovery" => "search",
                "file.safeCopyRecoveryDismiss" => "close",
                "nav.goto" => "search",
                "workspace.create.open" | "workspace.create" => "add",
                "workspace.rename.open" | "workspace.rename" => "rename",
                "workspace.appearance" => "edit",
                "workspace.close" => "close",
                _ if mode == PaletteMode::Workspaces => appearance.map_or("split-side-by-side", |item| item.icon.glyph()),
                _ if mode == PaletteMode::Goto => "folder",
                _ if mode == PaletteMode::Everything => "document",
                _ => "chevron-right",
            };
            div()
                .id(SharedString::from(format!("palette-item-{index}")))
                .h(px(30.0))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px(px(10.0))
                .rounded(px(5.0))
                .bg(if active {
                    theme::palette_selected()
                } else {
                    gpui::rgba(0x00000000)
                })
                .text_size(px(13.0))
                .text_color(if active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .when_some(workspace, |row, index| {
                    row.on_mouse_up(gpui::MouseButton::Right, cx.listener(move |root, event: &gpui::MouseUpEvent, window, cx| {
                        root.show_workspace_menu(index, event.position, window, cx);
                    }))
                })
                .on_click(cx.listener(move |root, event: &ClickEvent, window, cx| {
                    if let Some((path, folder)) = search_hit.as_ref() {
                        let Some(palette) = root.palette.as_mut() else { return };
                        let current = palette.search_results.as_ref().and_then(|result| result.as_ref().ok())
                            .and_then(|results| results.hits.get(index));
                        if !current.is_some_and(|hit| hit.path == *path) { return; }
                        palette.selected = index;
                        if event.click_count() >= 2 {
                            root.activate_search_result(path, *folder, false, window, cx);
                        } else {
                            cx.notify();
                        }
                        return;
                    }
                    match root.palette_run_at(index, window, cx) {
                        Ok(_) if root.palette.is_none() => root.focus_active_list(window, cx),
                        Err(err) => root.show_toast(err, crate::status_bar::ToastKind::Error, cx),
                        _ => {}
                    }
                }))
                .child(icon_font::icon(
                    icon,
                    15.0,
                    {
                        let fallback = if active { theme::accent() } else { theme::icon_color() };
                        appearance.map_or(fallback, |item| item.icon_color(fallback))
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(SharedString::from(entry.label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(gpui::relative(0.65))
                        .whitespace_nowrap().overflow_hidden().text_ellipsis()
                        .text_size(px(11.0))
                        .text_color(theme::text_tertiary())
                        .child(SharedString::from(entry.shortcut)),
                )
        })
        .collect::<Vec<_>>();

    let footer = if mode == PaletteMode::Everything {
        match &palette.search_results {
            Some(Ok(results)) if count > 0 => crate::tr_src_args!("palette", "Everything · {}–{} / {} 项", "Everything · {arg0}–{arg1} / {arg2} 项", &[("arg0", &(start + 1)), ("arg1", &((start + limit).min(count))), ("arg2", &(results.total))]),
            Some(Ok(_)) => crate::tr_src!("palette", "没有匹配的项目").into(),
            Some(Err(err)) => err.clone(),
            None if text.trim().is_empty() => crate::tr_src!("palette", "Everything · 支持 ext:pdf、通配符和原生查询语法").into(),
            None => crate::tr_src!("palette", "正在查询 Everything…").into(),
        }
    } else if count == 0 {
        crate::tr_src!("palette", "没有匹配项").to_string()
    } else if count > limit {
        crate::tr_src_args!("palette", "第 {}–{} 项，共 {count} 项", "第 {arg0}–{arg1} 项，共 {count} 项", &[("arg0", &(start + 1)), ("arg1", &(start + limit)), ("count", &(count))])
    } else {
        crate::tr_src_args!("palette", "{count} 项匹配", "{count} 项匹配", &[("count", &(count))])
    };

    let help = match mode {
        PaletteMode::Workspaces => crate::tr_src!("palette", "↑↓ 选择 · Enter 切换 · Esc 关闭").to_string(),
        PaletteMode::WorkspaceCreate | PaletteMode::WorkspaceRename => {
            crate::tr_src!("palette", "Enter 确认 · Esc 取消").to_string()
        }
        _ => crate::tr_src_args!("palette", "{footer} · ↑↓ 选择 · Enter 打开 · Esc 关闭", "{footer} · ↑↓ 选择 · Enter 打开 · Esc 关闭", &[("footer", &(footer))]),
    };

    let actions = active_hit.map(|hit| {
        let open = hit.path.clone();
        let locate = hit.path.clone();
        let folder = hit.folder;
        let button = |id, label| div().id(id).px(px(8.)).py(px(3.)).rounded(px(4.))
            .text_size(px(11.)).text_color(theme::accent()).cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background())).child(label);
        div().flex().items_center().gap_1()
            .child(button("everything-locate", crate::tr_src!("palette", "打开所在目录"))
                .on_click(cx.listener(move |root, _, window, cx| root.locate_search_result(&locate, window, cx))))
            .child(button("everything-open", crate::tr_src!("palette", "打开"))
                .on_click(cx.listener(move |root, _, window, cx| root.activate_search_result(&open, folder, false, window, cx))))
    });

    let layer = div()
        .id("palette-backdrop")
        .occlude()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(72.0))
        .when_some(overflow_left, |element, left| {
            element.items_start().pt(theme::titlebar_height() + px(4.)).pl(px(left))
        })
        .bg(theme::palette_backdrop())
        // 点遮罩关闭；卡片自己的点击不会冒到这里的原因是 on_click 只在卡片上，
        // 而这里只处理"没点到卡片"的情况——GPUI 会从命中元素往上冒泡，所以卡片
        // 的点击也会走到这里，用一个标记区分不值得，直接保留"点外面关闭"的行为。
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|root, _event: &gpui::MouseDownEvent, window, cx| {
                root.close_palette(cx);
                root.focus_active_list(window, cx);
            }),
        );
    use crate::theme::MaterialSurface;
    let card = div()
        .id("palette-card")
        .w(px(if overflow_left.is_some() { OVERFLOW_WIDTH } else { 560. }))
        .max_w(gpui::relative(0.94))
        .max_h(px(440.0))
        .flex()
        .flex_col()
        .gap_1()
        .p(px(8.0))
        .rounded(px(8.0))
        .floating_surface(8.)
        .border_1()
        .border_color(theme::settings_panel_border())
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|_root, _event: &gpui::MouseDownEvent, _window, cx| {
                // 卡片内的点击不关闭面板（遮罩那一条在父层，靠这里掐断冒泡）。
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .id("palette-input")
                .h(px(36.0))
                .flex()
                .items_center()
                .px(px(8.0))
                .rounded(px(5.0))
                .gap_2()
                .bg(theme::field(true))
                .border_1()
                .border_color(theme::accent())
                .child(icon_font::icon("search", 16.0, theme::accent()))
                .text_size(px(13.0))
                .text_color(if text.is_empty() {
                    theme::text_tertiary()
                } else {
                    theme::text_primary()
                })
                .whitespace_nowrap()
                .overflow_hidden()
                .track_focus(&focus)

                .child(if let Some(editor) = editor {
                    if show_placeholder {
                        div().relative().flex().flex_1().min_w(px(0.))
                            .child(div().absolute().inset_0().text_color(theme::text_tertiary())
                                .child(placeholder))
                            .child(editor).into_any_element()
                    } else {
                        editor.into_any_element()
                    }
                } else {
                    div().child(SharedString::from(if text.is_empty() {
                        mode.placeholder().to_string()
                    } else {
                        text
                    })).into_any_element()
                }),
        )
        .child(
            div().id("palette-results")
                .on_scroll(cx.listener(move |root, event: &gpui::ScrollEvent, _, cx| {
                    if !mode.scrolls_results() || count <= limit { return; }
                    let delta = match event.delta {
                        gpui::ScrollDelta::Lines(delta) => delta.y,
                        gpui::ScrollDelta::Pixels(delta) => f32::from(delta.y),
                    };
                    if delta == 0. { return; }
                    if let Some(palette) = root.palette.as_mut() {
                        let next = if delta < 0. { (start + 3).min(count - limit) }
                            else { start.saturating_sub(3) };
                        palette.search_offset = next;
                        palette.selected = palette.selected.clamp(next, next + limit - 1);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .children(rows),
        )
        .child(
            div()
                .px(px(8.0))
                .pt(px(2.0))
                .text_size(px(10.5))
                .text_color(theme::text_tertiary())
                .child(div().flex_1().min_w(px(0.)).whitespace_nowrap().overflow_hidden().text_ellipsis()
                    .child(SharedString::from(help)))
                .children(actions),
        );
    let layer = layer.child(crate::motion::rise(card, "palette-card-rise", root.motion_pace(), 146.));
    crate::motion::enter(layer, "palette-reveal", root.motion_pace(), 145., 0.62)
}

/// 面板的键盘处理：打开时它独占键盘（文本输入 + 上下选择）。
pub fn key_down(
    root: &mut RootView,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<RootView>,
) -> bool {
    // 先把面板搬出来：接下来既要改它的查询串，又要调用 root 上会读写 panel 的方法，
    // 直接借 root.palette 会立刻撞上第二笔可变借用。
    let Some(mut palette) = root.palette.take() else {
        return false;
    };
    let key = event.keystroke.key.to_ascii_lowercase();
    let modifiers = event.keystroke.modifiers;
    let mut keep = true;
    if let Some(editor) = palette.editor.clone() {
        if editor.read(cx).has_composition() && key != "escape" {
            root.palette = Some(palette);
            cx.stop_propagation();
            return true;
        }
        if !matches!(key.as_str(), "escape" | "enter" | "up" | "down") {
            let handled = editor.update(cx, |editor, cx| {
                let result = editor.search_key(&key, modifiers, None).unwrap_or(false);
                if result { cx.notify(); }
                result
            });
            if handled {
                window.notify_text_input_changed(&palette.focus);
                cx.stop_propagation();
            }
            root.palette = Some(palette);
            return handled;
        }
    }
    cx.stop_propagation();
    match key.as_str() {
        "escape" => keep = false,
        "enter" => {
            if palette.mode == PaletteMode::Everything && entries(root, &palette).is_empty() {
                root.palette = Some(palette);
                return true;
            }
            let index = palette.selected;
            root.palette = Some(palette);
            if let Err(err) = root.palette_run_at(index, window, cx) {
                root.show_toast(err, crate::status_bar::ToastKind::Error, cx);
            }
            // 执行完一般会收起面板：焦点要还给列表，否则接下来的按键没有落点。
            if root.palette.is_none() {
                root.focus_active_list(window, cx);
            }
            return true;
        }
        "up" => palette.selected = palette.selected.saturating_sub(1),
        "down" => {
            let count = entries(root, &palette).len();
            if palette.selected + 1 < count {
                palette.selected += 1;
            }
        }
        "backspace" => {
            palette.text.pop();
            palette.selected = 0;
        }
        _ => {
            if let Some(text) = event.keystroke.key_char.as_ref() {
                if !modifiers.control && !modifiers.alt {
                    palette.text.push_str(text);
                    palette.selected = 0;
                }
            }
            // 其它键一律吃掉：漏到列表就会变成首字母跳转。
        }
    }
    if keep {
        root.palette = Some(palette);
    } else {
        root.focus_active_list(window, cx);
    }
    cx.notify();
    true
}
