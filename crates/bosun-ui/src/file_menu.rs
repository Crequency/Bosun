//! 先显示常用命令，再异步补入 Windows Shell 菜单项。
use super::{MenuRequest, MenuTarget, RootView};
use bosun_win::context_menu::{CMD_FIRST, CMD_LAST, MenuItem, MenuSource, MenuWorker};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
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
    (More, "more", "系统原生菜单", "Shift + 右键"),
];
const BACKGROUND: &[Command] = &[
    (Paste, "paste", "粘贴", ""),
    (NewFolder, "add", "新建文件夹", ""),
    (Refresh, "refresh", "刷新", ""),
    (SelectAll, "view-details", "全选", "Ctrl+A"),
    (Path, "document", "复制当前路径", ""),
    (More, "more", "系统原生菜单", "Shift + 右键"),
];

pub(crate) struct FileMenu {
    pid: String,
    request: MenuRequest,
    at: Point<Pixels>,
    screen: Option<(i32, i32)>,
    cursor: Option<usize>,
    token: u64,
    worker: Option<MenuWorker>,
    shell: Vec<MenuItem>,
    branch: Vec<u32>,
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
    fn builtins(&self) -> usize {
        if self.branch.is_empty() {
            self.layout().0.len()
        } else {
            0
        }
    }

    fn step(&mut self, forward: bool) {
        let (commands, top) = self.layout();
        let builtins = self.builtins();
        let count = builtins + self.shell.len();
        if count == 0 {
            return;
        }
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
                shell_enabled(&self.shell[index - builtins])
            };
            if enabled {
                self.cursor = Some(index);
                let top = if builtins == 0 { 0 } else { top };
                if index >= top {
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
            || self.settings_open()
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
                MenuTarget::Selection(paths) => MenuSource::Selection(paths.clone()),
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
                branch: Vec::new(),
                loading: worker.is_ok(),
                error,
                scroll: gpui::ScrollHandle::new(),
            });
            if let Ok((_, pending)) = worker {
                Self::load_shell_items(token, pending, cx);
            }
        }
        cx.notify();
        Ok(())
    }

    fn load_shell_items(
        token: u64,
        pending: std::sync::mpsc::Receiver<Result<Vec<MenuItem>, String>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |root, cx| {
            let result = cx
                .background_spawn(async move {
                    pending
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|_| "Windows 菜单加载超时".to_string())?
                })
                .await;
            let _ = root.update(cx, |root, cx| {
                let Some(menu) = root.file_menu.as_mut().filter(|menu| menu.token == token) else {
                    return;
                };
                menu.loading = false;
                match result {
                    Ok(items) => {
                        menu.shell = items
                            .into_iter()
                            .filter(|item| {
                                let name = shell_label(&item.text);
                                !name.is_empty()
                                    && (!menu.branch.is_empty()
                                        || !is_pinned_shell_item(&name, &menu.request.target))
                            })
                            .collect()
                    }
                    Err(err) => menu.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn shell_branch(&mut self, path: Vec<u32>, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_mut() else {
            return;
        };
        let Some(worker) = &menu.worker else {
            return;
        };
        let pending = worker.list(path.clone());
        menu.token = MENU_ID.fetch_add(1, Ordering::Relaxed);
        menu.shell.clear();
        menu.cursor = None;
        menu.branch = path;
        menu.loading = pending.is_ok();
        menu.error = pending.as_ref().err().cloned();
        menu.scroll = gpui::ScrollHandle::new();
        if let Ok(pending) = pending {
            Self::load_shell_items(menu.token, pending, cx);
        }
        cx.notify();
    }

    fn shell_back(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_ref() else {
            return;
        };
        let mut path = menu.branch.clone();
        if path.pop().is_some() {
            self.shell_branch(path, cx);
        }
    }

    fn choose_shell(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_ref() else {
            return;
        };
        let Some(item) = menu.shell.get(index).cloned().filter(shell_enabled) else {
            return;
        };
        if item.submenu {
            let mut branch = menu.branch.clone();
            if branch.len() < 16 {
                branch.push(item.position);
                self.shell_branch(branch, cx);
            }
            return;
        }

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
        let pending = worker.invoke(menu.branch, item.id, owner);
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
            "escape" | "left" if !menu.branch.is_empty() => self.shell_back(cx),
            "escape" => self.file_menu = None,
            "down" | "tab" => menu.step(true),
            "up" | "left" => menu.step(false),
            "enter" | "space" | "right" => {
                if let Some(index) = menu.cursor {
                    let builtins = menu.builtins();
                    if index >= builtins {
                        if key != "right"
                            || menu
                                .shell
                                .get(index - builtins)
                                .is_some_and(|item| item.submenu)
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
        if !menu.enabled(action) || !self.is_active_pane(&menu.pid) || self.settings_open() {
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

fn shell_label(value: &str) -> String {
    let label = value.split('\t').next().unwrap_or_default();
    let mut result = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '&' {
            result.push(ch);
        } else if chars.peek() == Some(&'&') {
            chars.next();
            result.push('&');
        }
    }
    // 经典中文菜单常在末尾加快捷字母，例如“复制(&C)”。
    if let Some((name, suffix)) = result.trim_end().rsplit_once('(') {
        if suffix.len() == 2 && suffix.ends_with(')') && suffix.as_bytes()[0].is_ascii_alphabetic()
        {
            return name.trim_end().to_string();
        }
    }
    result.trim().to_string()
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
                | "delete"
                | "share"
                | "properties"
                | "打开"
                | "剪切"
                | "复制"
                | "重命名"
                | "删除"
                | "分享"
                | "共享"
                | "属性"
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

pub(crate) fn render(root: &RootView, w: f32, h: f32, cx: &mut Context<RootView>) -> AnyElement {
    let menu = root.file_menu.as_ref().unwrap();
    let (builtin, pinned) = menu.layout();
    let (commands, top) = if menu.branch.is_empty() {
        (builtin, pinned)
    } else {
        (&builtin[..0], 0)
    };
    let width = 328_f32.min((w - 12.).max(1.));
    let status = menu
        .error
        .as_deref()
        .or(menu.loading.then_some("正在加载 Windows 菜单…"))
        .or_else(|| {
            (!menu.branch.is_empty() && menu.shell.is_empty())
                .then_some("此子菜单需要在系统原生菜单中显示")
        });
    let scroll_height = (36. * (commands.len() - top) as f32
        + 30. * menu.shell.len() as f32
        + if status.is_some() { 30. } else { 0. })
    .min((h - 100.).max(30.));
    let height = scroll_height + if menu.branch.is_empty() { 76. } else { 52. };
    let mut strip = div().flex().items_center().h(px(54.)).gap(px(2.));
    let mut rows = div().flex().flex_col();
    for (i, &(action, glyph, label, hint)) in commands.iter().enumerate() {
        let enabled = menu.enabled(action);
        let ink = if !enabled {
            theme::text_tertiary()
        } else if action == Delete {
            theme::danger()
        } else {
            theme::text_primary()
        };
        let mut item = div()
            .id(("file-command", i))
            .flex()
            .items_center()
            .rounded(px(5.))
            .text_color(ink);
        if menu.cursor == Some(i) {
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
        if i < top {
            strip = strip.child(
                item.flex_col()
                    .justify_center()
                    .flex_1()
                    .h(px(52.))
                    .gap(px(3.))
                    .text_size(px(12.))
                    .child(icon(glyph, 16., ink))
                    .child(label),
            );
        } else {
            rows = rows.child(
                item.h(px(36.))
                    .px(px(10.))
                    .gap(px(12.))
                    .text_size(px(13.))
                    .child(icon(glyph, 15., ink))
                    .child(label)
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_secondary())
                            .child(hint),
                    ),
            );
        }
    }
    for (index, item) in menu.shell.iter().enumerate() {
        let enabled = shell_enabled(item);
        let selected = menu.cursor == Some(menu.builtins() + index);
        let color = if enabled {
            theme::text_primary()
        } else {
            theme::text_tertiary()
        };
        let mut row = div()
            .id(("shell-command", index))
            .h(px(30.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px(px(10.))
            .gap(px(12.))
            .rounded(px(5.))
            .text_color(color)
            .bg(if selected {
                theme::palette_selected()
            } else {
                gpui::rgba(0)
            })
            .child(if item.checked {
                icon("check", 15., color)
            } else {
                div().w(px(15.)).into_any_element()
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(shell_label(&item.text)),
            );
        if item.submenu {
            row = row.child(icon("chevron-right", 13., color));
        }
        if enabled {
            row = row
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover_background()))
                .on_click(cx.listener(move |root, _: &ClickEvent, window, cx| {
                    root.choose_shell(index, window, cx)
                }));
        }
        rows = rows.child(row);
    }

    let header = if menu.branch.is_empty() {
        strip.into_any_element()
    } else {
        div()
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("shell-menu-back")
                    .cursor_pointer()
                    .child("‹ 返回")
                    .on_click(cx.listener(|root, _: &ClickEvent, _, cx| root.shell_back(cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("shell-menu-native")
                    .cursor_pointer()
                    .child("系统原生菜单")
                    .on_click(cx.listener(|root, _: &ClickEvent, window, cx| {
                        root.choose_menu(More, window, cx)
                    })),
            )
            .into_any_element()
    };
    rows = rows.children(status.map(|text| {
        div()
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .text_size(px(11.))
            .text_color(theme::text_secondary())
            .child(text.to_owned())
    }));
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
                .child(header)
                .child(div().my(px(3.)).h(px(1.)).bg(theme::divider()))
                .child(
                    div()
                        .id("file-menu-scroll")
                        .h(px(scroll_height))
                        .overflow_y_scroll()
                        .track_scroll(&menu.scroll)
                        .child(rows),
                ),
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
            branch: Vec::new(),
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
