//! 三个入口共用输入法、过滤和键盘导航。选择的提交时机交给宿主窗口。
use crate::file_panel::address_bar::Editor;
use crate::i18n::{tr, Locale};
use crate::{icon_font, theme};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Target {
    Global,
    Draft,
    Workspace(usize),
}

pub(crate) trait Host: Sized + 'static {
    fn picker(&mut self) -> &mut Option<Picker>;
    fn pick(&mut self, target: Target, choice: Option<Locale>, cx: &mut Context<Self>);
}

pub(crate) struct Picker {
    target: Target,
    anchor: Bounds<Pixels>,
    selected: Option<Locale>,
    previous: Option<FocusHandle>,
    focus: FocusHandle,
    editor: Entity<Editor>,
    _subscription: Subscription,
    matches: Vec<Option<Locale>>,
    cursor: usize,
    scroll: ScrollHandle,
}

fn label_for(target: Target, choice: Option<Locale>) -> &'static str {
    choice.map_or_else(
        || if target == Target::Global {
            tr("workspace.followSystem", "跟随系统")
        } else {
            tr("workspace.inheritLanguage", "跟随全局设置")
        },
        Locale::name,
    )
}

pub(crate) fn label(choice: Option<Locale>) -> &'static str {
    label_for(Target::Workspace(0), choice)
}

fn filtered(target: Target, text: &str) -> Vec<Option<Locale>> {
    let query = text.trim().to_lowercase().replace('_', "-");
    // None 在所有目标里都是第一项：Global 表示跟随系统，Workspace/Draft 表示跟随全局设置。
    std::iter::once(None)
        .chain(Locale::all().map(Some))
        .filter(|&choice| {
            label_for(target, choice).to_lowercase().contains(&query)
                || choice.is_some_and(|locale| locale.tag().to_lowercase().contains(&query))
        })
        .collect()
}

pub(crate) fn button<T: Host>(
    target: Target,
    selected: Option<Locale>,
    cx: &mut Context<T>,
) -> AnyElement {
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let anchor = bounds.clone();
    div()
        .id("language-selector")
        .relative()
        .flex()
        .items_center()
        .gap(px(8.))
        .w(px(192.))
        .max_w_full()
        .h(px(32.))
        .px(px(10.))
        .rounded(px(5.))
        .border_1()
        .border_color(theme::settings_card_border())
        .bg(theme::settings_card())
        .hover(|s| s.bg(theme::hover_background()))
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(theme::text_primary())
        .child(icon_font::icon("language", 16., theme::icon_color()))
        .child(div().flex_1().truncate().child(label_for(target, selected)))
        .child(icon_font::icon(
            "chevron-down",
            12.,
            theme::text_secondary(),
        ))
        .child(
            canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .on_click(cx.listener(move |owner, _, window, cx| {
            open(owner, target, selected, anchor.get(), window, cx);
        }))
        .into_any_element()
}

pub(crate) fn open<T: Host>(
    owner: &mut T,
    target: Target,
    selected: Option<Locale>,
    anchor: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let previous = window.focused(cx);
    let focus = cx.focus_handle();
    let editor = cx.new(|_| Editor::search(focus.clone(), ""));
    let subscription = cx.observe(&editor, |owner, editor, cx| {
        let Some(picker) = owner.picker() else { return };
        if let Some(query) = editor.read(cx).committed_search_text() {
            picker.matches = filtered(picker.target, query);
            picker.cursor = 0;
            picker.scroll.set_offset(Default::default());
        }
        cx.notify();
    });
    let matches = filtered(target, "");
    let cursor = matches
        .iter()
        .position(|&item| item == selected)
        .unwrap_or(0);
    let scroll = ScrollHandle::new();
    scroll.scroll_to_item(cursor);
    window.focus(&focus, cx);
    *owner.picker() = Some(Picker {
        target,
        anchor,
        selected,
        previous,
        focus,
        editor,
        _subscription: subscription,
        matches,
        cursor,
        scroll,
    });
    cx.notify();
}

fn close<T: Host>(owner: &mut T, window: &mut Window, cx: &mut Context<T>) -> Option<Target> {
    let picker = owner.picker().take()?;
    if let Some(focus) = picker.previous {
        window.focus(&focus, cx);
    }
    cx.notify();
    Some(picker.target)
}

fn key<T: Host>(owner: &mut T, stroke: &Keystroke, window: &mut Window, cx: &mut Context<T>) {
    let Some(picker) = owner.picker() else { return };
    if picker.editor.read(cx).has_composition() {
        return;
    }
    match stroke.key.as_str() {
        "escape" | "tab" => {
            close(owner, window, cx);
        }
        "enter" => {
            if let Some(choice) = picker.matches.get(picker.cursor).copied() {
                if let Some(target) = close(owner, window, cx) {
                    owner.pick(target, choice, cx);
                }
            }
        }
        "up" | "down" => {
            picker.cursor = if stroke.key == "up" {
                picker.cursor.saturating_sub(1)
            } else {
                (picker.cursor + 1).min(picker.matches.len().saturating_sub(1))
            };
            picker.scroll.scroll_to_item(picker.cursor);
            cx.notify();
        }
        name => {
            let handled = picker.editor.update(cx, |editor, cx| {
                let handled = editor
                    .search_key(name, stroke.modifiers, None)
                    .unwrap_or(false);
                if handled {
                    cx.notify();
                }
                handled
            });
            // GPUI 只把未消费的按键交给文本输入通道，普通字符和输入法均由它提交。
            if !handled {
                return;
            }
            window.notify_text_input_changed(&picker.focus);
        }
    }
    cx.stop_propagation();
}

impl Picker {
    pub(crate) fn render<T: Host>(&self, window: &Window, cx: &mut Context<T>) -> AnyElement {
        let viewport = window.viewport_size();
        let width = px(266.).min(viewport.width - px(16.));
        let height =
            px(54. + 34. * self.matches.len().clamp(1, 7) as f32).min(viewport.height - px(16.));
        let left = if self.target == Target::Global {
            self.anchor.right() - width
        } else {
            self.anchor.left()
        };
        let below = self.anchor.bottom() + px(4.);
        let top = if below + height > viewport.height - px(8.) {
            self.anchor.top() - height - px(4.)
        } else {
            below
        };
        let search = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(8.))
            .h(px(34.))
            .flex_shrink_0()
            .rounded(px(5.))
            .bg(theme::field(true))
            .border_1()
            .border_color(theme::accent())
            .child(icon_font::icon("search", 14., theme::text_secondary()))
            .when(
                self.editor.read(cx).committed_search_text() == Some(""),
                |s| {
                    s.child(
                        div()
                            .absolute()
                            .left(px(31.))
                            .text_color(theme::text_tertiary())
                            .child(tr("workspace.searchLanguage", "搜索语言或语言代码")),
                    )
                },
            )
            .child(self.editor.clone());
        let rows = div()
            .id("language-results")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .when(self.matches.is_empty(), |s| {
                s.child(
                    div()
                        .p(px(8.))
                        .text_color(theme::text_secondary())
                        .child(tr("workspace.noLanguage", "未找到匹配的语言")),
                )
            })
            .children(
                self.matches
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(index, choice)| {
                        div()
                            .id(("language-option", index))
                            .h(px(34.))
                            .flex()
                            .items_center()
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(self.cursor == index, |s| {
                                s.bg(theme::row_hover_background())
                            })
                            .hover(|s| s.bg(theme::view_mode_active_background()))
                            .child(icon_font::icon(
                                if choice.is_none() {
                                    "settings"
                                } else {
                                    "language"
                                },
                                15.,
                                theme::icon_color(),
                            ))
                            .child(div().flex_1().truncate().child(label_for(self.target, choice)))
                            .children(choice.map(|lang| {
                                div()
                                    .text_color(theme::text_secondary())
                                    .text_size(px(11.))
                                    .child(lang.tag())
                            }))
                            .child(
                                div().w(px(14.)).children(
                                    (choice == self.selected)
                                        .then(|| icon_font::icon("check", 14., theme::accent())),
                                ),
                            )
                            .on_click(cx.listener(move |owner, _, window, cx| {
                                if let Some(target) = close(owner, window, cx) {
                                    owner.pick(target, choice, cx);
                                }
                            }))
                    }),
            );
        div()
            .absolute()
            .inset_0()
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                cx.listener(|owner, _, window, cx| {
                    close(owner, window, cx);
                    cx.stop_propagation();
                }),
            ))
            .child(
                div()
                    .id("language-picker")
                    .absolute()
                    .occlude()
                    .left(left.clamp(px(8.), (viewport.width - width - px(8.)).max(px(8.))))
                    .top(top.clamp(px(8.), (viewport.height - height - px(8.)).max(px(8.))))
                    .w(width)
                    .h(height)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(6.))
                    .rounded(px(9.))
                    .bg(theme::settings_panel())
                    .border_1()
                    .border_color(theme::settings_panel_border())
                    .shadow_lg()
                    .text_size(px(13.))
                    .text_color(theme::text_primary())
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(|owner, e: &KeyDownEvent, window, cx| {
                        key(owner, &e.keystroke, window, cx)
                    }))
                    .child(search)
                    .child(rows),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{filtered, Locale};
    #[test]
    fn global_offers_follow_system_while_workspaces_offer_follow_global() {
        use super::Target;
        let previous = crate::i18n::current();
        crate::i18n::activate(Locale::parse("zh-CN").unwrap());
        assert_eq!(filtered(Target::Global, "")[0], None);
        assert_eq!(filtered(Target::Workspace(0), "")[0], None);
        assert_eq!(filtered(Target::Draft, "")[0], None);
        assert_eq!(filtered(Target::Global, "跟随系统"), vec![None]);
        assert_eq!(filtered(Target::Global, "跟随全局设置"), Vec::<Option<Locale>>::new());
        assert_eq!(filtered(Target::Workspace(0), "跟随系统"), Vec::<Option<Locale>>::new());
        assert_eq!(filtered(Target::Draft, "跟随全局设置"), vec![None]);
        assert_eq!(filtered(Target::Global, "EN_us"), vec![Locale::parse("en-US")]);
        assert_eq!(filtered(Target::Global, "简体"), vec![Locale::parse("zh-CN")]);
        assert!(filtered(Target::Global, "no-such-locale").is_empty());
        crate::i18n::activate(previous);
    }
}
