use bosun_win::context_menu_manager::{self, Change, Entry, Scope, State};
use gpui::{
    Context, Entity, FocusHandle, KeyDownEvent, Modifiers, MouseButton, Render, ScrollStrategy,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};

use crate::{
    file_panel::{address_bar::Editor, toolbar_tip},
    icon_font::icon,
    theme,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusFilter {
    Enabled,
    Disabled,
    Managed,
}

struct SearchableEntry {
    entry: Entry,
    search_text: String,
}

impl From<Entry> for SearchableEntry {
    fn from(entry: Entry) -> Self {
        let search_text = [
            entry.name.as_str(),
            entry.path(),
            entry.scope.label(),
            entry.source,
            entry.clsid().unwrap_or_default(),
        ]
        .join("\n")
        .to_lowercase();
        Self { entry, search_text }
    }
}

pub(crate) struct Page {
    search: Entity<Editor>,
    focus: FocusHandle,
    query: String,
    scope: Option<Scope>,
    state: Option<StatusFilter>,
    entries: Vec<SearchableEntry>,
    visible: Vec<usize>,
    scroll: UniformListScrollHandle,
    selected: Option<String>,
    confirm: Option<Change>,
    busy: bool,
    notice: Option<String>,
    error: Option<String>,
    _search: gpui::Subscription,
}

impl Page {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let search = cx.new(|_| Editor::search(focus.clone(), ""));
        let subscription = cx.observe(&search, |page, _, cx| {
            let Some(text) = page.search.read(cx).committed_search_text() else {
                return;
            };
            let text = text.trim().to_lowercase();
            if page.query != text {
                page.query = text;
                page.filter(cx);
            }
        });
        let mut page = Self {
            search,
            focus,
            query: String::new(),
            scope: None,
            state: None,
            entries: Vec::new(),
            visible: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            selected: None,
            confirm: None,
            busy: false,
            notice: None,
            error: None,
            _search: subscription,
        };
        page.load(None, cx);
        page
    }

    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn search_key(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        typed: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == "escape" && self.confirm.take().is_some() {
            cx.notify();
            return true;
        }
        if matches!(key, "up" | "down")
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.shift
            && !modifiers.platform
            && !self.search.read(cx).has_composition()
        {
            if !self.busy && self.confirm.is_none() && !self.visible.is_empty() {
                let index = match (key, self.selected_position()) {
                    ("up", Some(index)) => index.saturating_sub(1),
                    ("down", Some(index)) => (index + 1).min(self.visible.len() - 1),
                    ("up", None) => self.visible.len() - 1,
                    _ => 0,
                };
                self.selected = Some(self.entries[self.visible[index]].entry.path().to_owned());
                self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                cx.notify();
            }
            return true;
        }
        self.search.update(cx, |editor, cx| {
            let handled = editor.search_key(key, modifiers, typed).unwrap_or(false);
            if handled {
                cx.notify();
            }
            handled
        })
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let words: Vec<_> = self.query.split_whitespace().collect();
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let entry = &row.entry;
                let matches_state = match self.state {
                    None => true,
                    Some(StatusFilter::Enabled) => entry.state == State::Enabled,
                    Some(StatusFilter::Disabled) => matches!(
                        entry.state,
                        State::DisabledByBosun | State::DisabledExternally
                    ),
                    Some(StatusFilter::Managed) => entry.state == State::DisabledByBosun,
                };
                (matches_state
                    && self.scope.is_none_or(|scope| entry.scope.includes(scope))
                    && words.iter().all(|word| row.search_text.contains(word)))
                .then_some(index)
            })
            .collect();
        self.confirm = None;
        if let Some(index) = self.selected_position() {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        } else {
            self.selected = None;
            if !self.visible.is_empty() {
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
        cx.notify();
    }

    fn selected_position(&self) -> Option<usize> {
        let path = self.selected.as_deref()?;
        self.visible
            .iter()
            .position(|&index| self.entries[index].entry.path() == path)
    }

    fn selected(&self) -> Option<&Entry> {
        self.selected_position()
            .map(|position| &self.entries[self.visible[position]].entry)
    }

    fn load(&mut self, change: Option<(Entry, Change)>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.confirm = None;
        self.notice = None;
        self.error = None;
        let task = cx.background_spawn(async move {
            let change = change.map(|(entry, change)| {
                context_menu_manager::apply(&entry, change).map(|()| {
                    crate::tr_src_args!("contextMenuManager", "已{}「{}」。请刷新资源管理器；若菜单未更新，请重启 Windows 资源管理器。", "已{arg0}「{arg1}」。请刷新资源管理器；若菜单未更新，请重启 Windows 资源管理器。", &[("arg0", &(change.label())), ("arg1", &(entry.name))])
                })
            });
            (change, context_menu_manager::list())
        });
        cx.spawn(async move |page, cx| {
            let (change, entries) = task.await;
            let _ = page.update(cx, |page, cx| {
                page.busy = false;
                if let Some(result) = change {
                    match result {
                        Ok(message) => page.notice = Some(message),
                        Err(error) => page.error = Some(crate::tr_src_args!("contextMenuManager", "修改失败：{error}", "修改失败：{error}", &[("error", &(error))])),
                    }
                }
                match entries {
                    Ok(entries) => {
                        page.entries = entries.into_iter().map(SearchableEntry::from).collect()
                    }
                    Err(error) => {
                        page.entries.clear();
                        let message = crate::tr_src_args!("contextMenuManager", "无法读取菜单登记：{error}", "无法读取菜单登记：{error}", &[("error", &(error))]);
                        if let Some(previous) = page.error.as_mut() {
                            previous.push_str(&format!("；{message}"));
                        } else {
                            page.error = Some(message);
                        }
                    }
                }
                page.filter(cx);
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        let focused = focus.is_focused(window);
        let empty = self
            .search
            .read(cx)
            .committed_search_text()
            .is_some_and(str::is_empty);
        let search = div()
            .id("menu-manager-search")
            .track_focus(&self.focus)
            .relative()
            .min_w(px(140.))
            .flex_1()
            .h(px(31.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .rounded(px(5.))
            .bg(theme::field(focused))
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::input_border()
            })
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx)
            })
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, _, cx| {
                let stroke = &event.keystroke;
                if page.search_key(&stroke.key, stroke.modifiers, None, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(icon("search", 14., theme::icon_color()))
            .child(self.search.clone())
            .children(empty.then(|| {
                div()
                    .absolute()
                    .left(px(29.))
                    .text_color(theme::text_tertiary())
                    .child(crate::tr_src!("contextMenuManager", "搜索名称、来源、注册路径或 CLSID"))
            }));

        let filters = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .children(
                [
                    (None, crate::tr_src!("contextMenuManager", "全部范围")),
                    (Some(Scope::File), crate::tr_src!("contextMenuManager", "文件")),
                    (Some(Scope::Folder), crate::tr_src!("contextMenuManager", "文件夹")),
                    (Some(Scope::Background), crate::tr_src!("contextMenuManager", "目录背景")),
                ]
                .into_iter()
                .map(|(scope, label)| {
                    button(label, label, true, self.scope == scope).on_click(cx.listener(
                        move |page, _, _, cx| {
                            page.scope = scope;
                            page.filter(cx);
                        },
                    ))
                }),
            )
            .child(div().ml(px(4.)).h(px(18.)).w(px(1.)).bg(theme::divider()))
            .children(
                [
                    (None, crate::tr_src!("contextMenuManager", "全部状态")),
                    (Some(StatusFilter::Enabled), crate::tr_src!("contextMenuManager", "已启用")),
                    (Some(StatusFilter::Disabled), crate::tr_src!("contextMenuManager", "已停用")),
                    (Some(StatusFilter::Managed), crate::tr_src!("contextMenuManager", "Bosun 已停用")),
                ]
                .into_iter()
                .map(|(state, label)| {
                    button(label, label, true, self.state == state).on_click(cx.listener(
                        move |page, _, _, cx| {
                            page.state = state;
                            page.filter(cx);
                        },
                    ))
                }),
            )
            .children(
                (!self.query.is_empty() || self.scope.is_some() || self.state.is_some()).then(
                    || {
                        button("menu-manager-clear-filters", crate::tr_src!("contextMenuManager", "清除筛选"), true, false).on_click(
                            cx.listener(|page, _, window, cx| {
                                page.scope = None;
                                page.state = None;
                                page.query.clear();
                                page.search.update(cx, |editor, cx| {
                                    editor.set_search_text("");
                                    cx.notify();
                                });
                                page.filter(cx);
                                window.focus(&page.focus, cx);
                            }),
                        )
                    },
                ),
            );

        let selected = self.selected();
        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .text_color(theme::text_secondary())
                    .child(selected.map_or_else(
                        || {
                            crate::tr_src_args!("contextMenuManager", "{} / {} 项 · 点击或按 ↑ / ↓ 选择", "{arg0} / {arg1} 项 · 点击或按 ↑ / ↓ 选择", &[("arg0", &(self.visible.len())), ("arg1", &(self.entries.len()))])
                        },
                        |entry| {
                            let detail = match entry.state {
                                State::DisabledExternally => crate::tr_src!("contextMenuManager", "由系统或其他工具停用，Bosun 不会更改"),
                                State::Unavailable => crate::tr_src!("contextMenuManager", "未找到可单独管理的登记"),
                                _ => entry.state.label(),
                            };
                            format!("{} · {detail}", entry.name)
                        },
                    )),
            )
            .children(
                [Change::Enable, Change::Disable, Change::Restore]
                    .into_iter()
                    .map(|change| {
                        let enabled = !self.busy
                            && self.confirm.is_none()
                            && selected.is_some_and(|entry| change.allowed(entry.state));
                        button(change.label(), change.label(), enabled, false).on_click(
                            cx.listener(move |page, _, window, cx| {
                                if !page.busy
                                    && page.confirm.is_none()
                                    && page
                                        .selected()
                                        .is_some_and(|entry| change.allowed(entry.state))
                                {
                                    page.confirm = Some(change);
                                    window.focus(&page.focus, cx);
                                    cx.notify();
                                }
                            }),
                        )
                    }),
            );

        let confirmation =
            self.confirm.zip(selected).map(|(change, entry)| {
                let note = if entry.is_handler() {
                    crate::tr_src!("contextMenuManager", "同一 CLSID 的登记会一起变化，可能影响其他菜单位置或扩展功能。")
                } else {
                    crate::tr_src!("contextMenuManager", "此操作仅修改当前用户的停用标记。")
                };
                div()
                    .rounded(px(5.))
                    .bg(theme::settings_card())
                    .p(px(8.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w(px(160.)).child(crate::tr_src_args!("contextMenuManager", "确认{}「{}」？{note}\n{}", "确认{arg0}「{arg1}」？{note}\n{arg2}", &[("arg0", &(change.label())), ("arg1", &(entry.name)), ("note", &(note)), ("arg2", &(entry.path()))])))
                    .child(button("menu-manager-cancel", crate::tr_src!("contextMenuManager", "取消"), true, false).on_click(
                        cx.listener(|page, _, _, cx| {
                            page.confirm = None;
                            cx.notify();
                        }),
                    ))
                    .child(
                        button("menu-manager-confirm", crate::tr_src!("contextMenuManager", "确认修改"), true, true).on_click(
                            cx.listener(|page, _, _, cx| {
                                if let Some((change, entry)) =
                                    page.confirm.zip(page.selected().cloned())
                                {
                                    page.load(Some((entry, change)), cx);
                                }
                            }),
                        ),
                    )
            });

        div()
            .id("menu-manager")
            .size_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .bg(theme::settings_column(true))
            .text_color(theme::text_primary())
            .text_size(px(12.))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(16.))
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::divider())
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(crate::tr_src!("contextMenuManager", "右键菜单管理")),
                    )
                    .child(
                        div()
                            .text_color(theme::text_secondary())
                            .child(crate::tr_src!("contextMenuManager", "资源管理器菜单登记 · 系统策略或其他工具停用的项目仅供查看")),
                    )
                    .child(
                        div().flex().items_center().gap(px(7.)).child(search).child(
                            button(
                                "menu-manager-reload",
                                crate::tr_src!("contextMenuManager", "重新读取"),
                                !self.busy && self.confirm.is_none(),
                                false,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.confirm.is_none() {
                                    page.load(None, cx);
                                }
                            })),
                        ),
                    )
                    .child(filters)
                    .child(actions)
                    .children(confirmation)
                    .children(
                        self.notice
                            .clone()
                            .map(|notice| div().text_color(theme::accent()).child(notice)),
                    )
                    .children(
                        self.error
                            .clone()
                            .map(|error| div().text_color(theme::danger()).child(error)),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(25.))
                    .flex()
                    .items_center()
                    .px(px(16.))
                    .gap(px(8.))
                    .text_color(theme::text_tertiary())
                    .child(div().flex_1().child(crate::tr_src!("contextMenuManager", "名称 / 注册路径")))
                    .child(div().w(px(100.)).child(crate::tr_src!("contextMenuManager", "作用范围")))
                    .child(div().w(px(108.)).child(crate::tr_src!("contextMenuManager", "来源")))
                    .child(div().w(px(76.)).child(crate::tr_src!("contextMenuManager", "状态"))),
            )
            .children((self.visible.is_empty() || self.busy).then(|| {
                div()
                    .px(px(16.))
                    .py(px(8.))
                    .text_color(theme::text_tertiary())
                    .child(if self.busy {
                        crate::tr_src!("contextMenuManager", "正在读取菜单登记…")
                    } else {
                        crate::tr_src!("contextMenuManager", "没有符合条件的项目")
                    })
            }))
            .child(
                uniform_list(
                    "menu-manager-entries",
                    self.visible.len(),
                    cx.processor(|page, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|index| {
                                let entry = &page.entries.get(*page.visible.get(index)?)?.entry;
                                let path = entry.path().to_owned();
                                let selected = page.selected.as_deref() == Some(path.as_str());
                                let tooltip = match entry.clsid() {
                                    Some(clsid) => format!("HKCR\\{path}\nCLSID {clsid}"),
                                    None => format!("HKCR\\{path}"),
                                };
                                Some(
                                    div()
                                        .id(("menu-manager-entry", index))
                                        .h(px(38.))
                                        .w_full()
                                        .px(px(16.))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .border_b_1()
                                        .border_color(theme::divider())
                                        .cursor_pointer()
                                        .hover(|style| style.bg(theme::row_hover_background()))
                                        .when(selected, |row| row.bg(theme::row_hover_background()))
                                        .tooltip(toolbar_tip(tooltip))
                                        .on_click(cx.listener(move |page, _, window, cx| {
                                            if !page.busy && page.confirm.is_none() {
                                                page.selected = Some(path.clone());
                                                window.focus(&page.focus, cx);
                                                cx.notify();
                                            }
                                        }))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .flex()
                                                .flex_col()
                                                .child(single_line(entry.name.clone()))
                                                .child(
                                                    single_line(entry.path().to_owned())
                                                        .text_size(px(10.))
                                                        .text_color(theme::text_tertiary()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .w(px(100.))
                                                .flex_shrink_0()
                                                .child(entry.scope.label()),
                                        )
                                        .child(
                                            div().w(px(108.)).flex_shrink_0().child(entry.source),
                                        )
                                        .child(
                                            div()
                                                .w(px(76.))
                                                .flex_shrink_0()
                                                .text_color(match entry.state {
                                                    State::DisabledByBosun => theme::accent(),
                                                    State::Enabled => theme::text_primary(),
                                                    _ => theme::text_tertiary(),
                                                })
                                                .child(entry.state.label()),
                                        ),
                                )
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .min_h(px(0.))
                .flex_1()
                .w_full(),
            )
    }
}

fn single_line(text: String) -> gpui::Div {
    div()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

fn button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    selected: bool,
) -> gpui::Stateful<gpui::Div> {
    let color = if !enabled {
        theme::text_hidden()
    } else if selected {
        theme::accent()
    } else {
        theme::text_primary()
    };
    div()
        .id(id)
        .h(px(28.))
        .px(px(9.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .bg(theme::settings_card())
        .text_color(color)
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover_background()))
        })
        .child(label)
}
