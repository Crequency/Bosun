//! 常用命令不查询 Shell 扩展。仅 Shift+右键或“显示更多选项”走原生菜单。
use super::{MenuRequest, MenuTarget, RootView};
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
    (More, "more", "显示更多选项", "Shift + 右键"),
];
const BACKGROUND: &[Command] = &[
    (Paste, "paste", "粘贴", ""),
    (NewFolder, "add", "新建文件夹", ""),
    (Refresh, "refresh", "刷新", ""),
    (SelectAll, "view-details", "全选", "Ctrl+A"),
    (Path, "document", "复制当前路径", ""),
    (More, "more", "显示更多选项", "Shift + 右键"),
];

pub(crate) struct FileMenu {
    pid: String,
    request: MenuRequest,
    at: Point<Pixels>,
    screen: Option<(i32, i32)>,
    cursor: Option<usize>,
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
    fn step(&mut self, forward: bool) {
        let (commands, top) = self.layout();
        let n = commands.len();
        let mut i = self.cursor.unwrap_or(if forward { top - 1 } else { 0 });
        loop {
            i = if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            };
            if self.enabled(commands[i].0) {
                self.cursor = Some(i);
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
            self.file_menu = Some(FileMenu {
                pid: pid.into(),
                request,
                at,
                screen,
                cursor: None,
            });
        }
        cx.notify();
        Ok(())
    }

    pub(crate) fn menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.as_mut() else {
            return;
        };
        match key {
            "escape" => self.file_menu = None,
            "down" | "right" | "tab" => menu.step(true),
            "up" | "left" => menu.step(false),
            "enter" | "space" => {
                if let Some(i) = menu.cursor {
                    let action = menu.layout().0[i].0;
                    self.choose_menu(action, window, cx);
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
    let (commands, top) = menu.layout();
    let width = 292.;
    let height = 76. + 36. * (commands.len() - top) as f32;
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
                .child(strip)
                .child(div().my(px(3.)).h(px(1.)).bg(theme::divider()))
                .child(rows),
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
        };
        menu.step(true);
        assert_eq!(FILE[menu.cursor.unwrap()].0, Share);
        menu.step(false);
        assert_eq!(FILE[menu.cursor.unwrap()].0, Copy);
    }
}
