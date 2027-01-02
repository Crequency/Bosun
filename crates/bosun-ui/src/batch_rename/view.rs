use std::ops::Range;

use bosun_win::batch_rename::{self, Case, Rules, Scope};
use gpui::{
    div, prelude::*, px, uniform_list, Context, FontWeight, HighlightStyle, KeyDownEvent,
    MouseButton, StyledText, Window,
};

use super::{completion::Field, Page};
use crate::{
    file_panel::toolbar_tip,
    icon_font::{icon, text_icon},
    theme,
};

fn button(
    id: &'static str,
    text: &'static str,
    glyph: Option<&str>,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let ink = if !enabled {
        theme::text_hidden()
    } else if selected {
        theme::accent()
    } else {
        theme::text_secondary()
    };
    div()
        .id(id)
        .h(px(28.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(5.))
        .border_1()
        .border_color(if selected && enabled {
            theme::selection_border()
        } else {
            theme::divider()
        })
        .bg(if selected && enabled {
            theme::view_mode_active_background()
        } else {
            theme::header_control_background()
        })
        .text_color(ink)
        .when(enabled, |button| {
            button
                .hover(move |style| {
                    style
                        .bg(if selected {
                            theme::view_mode_active_background()
                        } else {
                            theme::row_hover_background()
                        })
                        .border_color(if selected {
                            theme::selection_border()
                        } else {
                            theme::text_tertiary()
                        })
                        .text_color(if selected {
                            theme::accent()
                        } else {
                            theme::text_primary()
                        })
                })
                .active(|style| style.bg(theme::view_mode_active_background()))
                .cursor_pointer()
        })
        .text_size(px(12.))
        .font_weight(FontWeight::NORMAL)
        .children(glyph.map(|glyph| text_icon(glyph, 13.)))
        .children((!text.is_empty()).then_some(text))
}

fn checkbox(checked: bool, partial: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(16.))
        .flex_shrink_0()
        .rounded(px(4.))
        .border_1()
        .border_color(if checked || partial {
            theme::accent()
        } else {
            theme::input_border()
        })
        .bg(if checked || partial {
            theme::accent()
        } else {
            theme::header_control_background()
        })
        .when(checked, |mark| {
            mark.child(icon("check", 12., theme::on_accent()))
        })
        .when(partial, |mark| {
            mark.child(
                div()
                    .w(px(8.))
                    .h(px(2.))
                    .rounded_full()
                    .bg(theme::on_accent()),
            )
        })
}

fn label(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::NORMAL)
        .text_color(theme::text_secondary())
        .child(text)
}

fn section_heading(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_tertiary())
        .child(text)
}

fn hint(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(11.))
        .text_color(theme::text_tertiary())
        .child(text)
}

fn badge(text: &'static str) -> gpui::Div {
    div()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::selection_border())
        .bg(theme::view_mode_active_background())
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::accent())
        .child(text)
}

fn divider() -> gpui::Div {
    div().h(px(1.)).w_full().bg(theme::divider())
}

fn field(
    page: &Page,
    kind: Field,
    disabled: bool,
    window: &Window,
    cx: &mut Context<Page>,
) -> impl IntoElement {
    let (id, focus, error, glyph) = match kind {
        Field::Find => (
            "batch-find",
            &page.find_focus,
            page.pattern_error.as_ref(),
            "search",
        ),
        Field::Replace => ("batch-replace", &page.replace_focus, None, "edit"),
    };
    let focused = focus.is_focused(window);
    let focus = focus.clone();
    let editor = page.editor(kind);
    let message = error.map(|error| {
        error
            .lines()
            .last()
            .unwrap_or(error)
            .trim_start_matches("error: ")
            .to_owned()
    });
    let invalid = message.is_some();
    // 组合中的输入法文本 committed_search_text() 返回 None；此时不能画占位符，
    // 否则会盖在未上屏的拼音下面。
    let empty = editor
        .read(cx)
        .committed_search_text()
        .is_some_and(str::is_empty);
    let placeholder = match kind {
        Field::Find => crate::tr_src!("batchRename", "输入要查找的内容（支持正则）"),
        Field::Replace => crate::tr_src!("batchRename", "输入替换内容，可用 $1、$YYYY 等变量"),
    };
    let input = div()
        .id(id)
        .relative()
        .h(px(36.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(if invalid {
            theme::danger()
        } else if focused {
            theme::accent()
        } else {
            theme::input_border()
        })
        .bg(theme::field(focused))
        .when(!disabled && !focused && !invalid, |field| {
            field.hover(|style| style.border_color(theme::text_tertiary()))
        })
        .when(!disabled, |field| {
            field
                .cursor(gpui::CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.focus(&focus, cx)
                })
        })
        .child(icon(
            glyph,
            14.,
            if invalid {
                theme::danger()
            } else if focused {
                theme::accent()
            } else {
                theme::icon_color()
            },
        ))
        .children((!disabled).then(|| editor.clone()))
        .children((!disabled && empty).then(|| {
            div()
                .absolute()
                .left(px(32.))
                .right(px(10.))
                .top(px(0.))
                .bottom(px(0.))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(12.5))
                .text_color(theme::text_hidden())
                .child(placeholder)
        }))
        .children(disabled.then(|| {
            div()
                .min_w(px(0.))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(theme::text_hidden())
                .child(
                    editor
                        .read(cx)
                        .committed_search_text()
                        .unwrap_or_default()
                        .to_owned(),
                )
        }));

    let suggestions = (focused && !disabled && !invalid)
        .then(|| page.suggestions(kind, cx))
        .flatten()
        .filter(|(_, candidates)| !candidates.is_empty());
    let popup =
        suggestions.map(|(_, candidates)| {
            let selected = page.completion.selected.min(candidates.len() - 1);
            let first = selected
                .saturating_sub(2)
                .min(candidates.len().saturating_sub(4));
            div()
                .w_full()
                .p(px(3.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme::input_border())
                .bg(theme::settings_card())
                .shadow_lg()
                .child(div().flex().flex_col().children(
                    candidates.into_iter().enumerate().skip(first).take(4).map(
                        |(index, candidate)| {
                            div()
                                .id(("batch-candidate", index))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(7.))
                                .h(px(27.))
                                .rounded(px(4.))
                                .text_size(px(12.))
                                .when(index == selected, |row| {
                                    row.bg(theme::palette_selected())
                                        .text_color(theme::text_primary())
                                })
                                .hover(|style| style.bg(theme::hover_background()))
                                .cursor_pointer()
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .flex_1()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .font_family("Consolas")
                                        .child(candidate.text),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.))
                                        .text_color(theme::text_secondary())
                                        .child(candidate.detail),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |page, _, window, cx| {
                                        let focus = match kind {
                                            Field::Find => &page.find_focus,
                                            Field::Replace => &page.replace_focus,
                                        };
                                        window.focus(focus, cx);
                                    }),
                                )
                                .on_click(cx.listener(move |page, _, window, cx| {
                                    page.accept_suggestion(kind, index, window, cx)
                                }))
                        },
                    ),
                ))
                .child(
                    div()
                        .h(px(22.))
                        .px(px(7.))
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .text_color(theme::text_tertiary())
                        .child(crate::tr_src!("batchRename", "↑↓ 选择 · Tab 接受 · Esc 收起")),
                )
        });

    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(input)
        .children(popup)
        .children(message.map(|message| {
            let full = error.cloned().unwrap_or_default();
            div()
                .id("batch-pattern-error")
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(11.5))
                .text_color(theme::danger())
                .tooltip(toolbar_tip(full.to_owned()))
                .child(icon("warning", 12., theme::danger()))
                .child(
                    div()
                        .min_w(px(0.))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(crate::tr_src_args!("batchRename", "无效正则：{message}", "无效正则：{message}", &[("message", &(message))])),
                )
        }))
}

fn name_cell() -> gpui::Div {
    div().flex_1().min_w(px(0.)).overflow_hidden()
}

impl Page {
    fn rule_controls(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frozen = self.pending.is_some() || self.result.is_some();
        let mut matching = div().flex().flex_wrap().gap_1();
        for (id, label, glyph, help, checked, update) in [
            (
                "batch-regex",
                crate::tr_src!("batchRename", "正则表达式"),
                Some("search"),
                crate::tr_src!("batchRename", "在输入框键入表达式或 Ctrl+Space 查看补全；↑↓ 选择，Tab 接受，Esc 收起"),
                self.rules.regex,
                (|r: &mut Rules| r.regex = !r.regex) as fn(&mut Rules),
            ),
            (
                "batch-all",
                crate::tr_src!("batchRename", "匹配全部"),
                Some("copy"),
                crate::tr_src!("batchRename", "替换所有匹配内容；关闭时只替换第一处"),
                self.rules.all,
                |r| r.all = !r.all,
            ),
            (
                "batch-case-sensitive",
                crate::tr_src!("batchRename", "区分大小写"),
                None,
                crate::tr_src!("batchRename", "区分查找内容的大小写"),
                self.rules.sensitive,
                |r| r.sensitive = !r.sensitive,
            ),
        ] {
            matching = matching.child(
                button(id, label, glyph, checked, !frozen)
                    .tooltip(toolbar_tip(help))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if !frozen {
                            update(&mut page.rules);
                            if !page.rules.regex {
                                page.completion = Default::default();
                            }
                            page.plan(cx);
                        }
                    })),
            );
        }

        let mut scopes = div().flex().gap_1();
        for (id, label, scope) in [
            ("batch-full", crate::tr_src!("batchRename", "全名"), Scope::Full),
            ("batch-stem", crate::tr_src!("batchRename", "文件名"), Scope::Stem),
            ("batch-ext", crate::tr_src!("batchRename", "扩展名"), Scope::Extension),
        ] {
            scopes = scopes.child(
                button(id, label, None, self.rules.scope == scope, !frozen)
                    .h(px(30.))
                    .flex_1()
                    .justify_center()
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if !frozen {
                            page.rules.scope = scope;
                            page.plan(cx);
                        }
                    })),
            );
        }
        let mut included = div().flex().flex_wrap().gap_1();
        for (id, label, glyph, checked, update) in [
            (
                "batch-files",
                crate::tr_src!("batchRename", "文件"),
                "document",
                self.rules.files,
                (|r: &mut Rules| r.files = !r.files) as fn(&mut Rules),
            ),
            (
                "batch-folders",
                crate::tr_src!("batchRename", "文件夹"),
                "folder",
                self.rules.folders,
                |r| r.folders = !r.folders,
            ),
        ] {
            included = included.child(button(id, label, Some(glyph), checked, !frozen).on_click(
                cx.listener(move |page, _, _, cx| {
                    if !frozen {
                        update(&mut page.rules);
                        page.plan(cx);
                    }
                }),
            ));
        }
        included = included.child(
            button(
                "batch-recursive",
                crate::tr_src!("batchRename", "含子项"),
                Some("view-grid"),
                self.recursive,
                !frozen,
            )
            .tooltip(toolbar_tip(crate::tr_src!("batchRename", "包含子文件夹里的项目")))
            .on_click(cx.listener(move |page, _, _, cx| {
                if !frozen {
                    page.recursive = !page.recursive;
                    page.scan(cx);
                }
            })),
        );

        let mut cases = div().flex().flex_wrap().gap_1();
        for (id, label, help, case) in [
            ("batch-original", crate::tr_src!("batchRename", "原样"), crate::tr_src!("batchRename", "保留大小写"), Case::Original),
            ("batch-lower", "aa", crate::tr_src!("batchRename", "转为小写"), Case::Lower),
            ("batch-upper", "AA", crate::tr_src!("batchRename", "转为大写"), Case::Upper),
            ("batch-sentence", "Aa", crate::tr_src!("batchRename", "首字母大写"), Case::Sentence),
            ("batch-words", "Aa Aa", crate::tr_src!("batchRename", "单词首字母大写"), Case::Words),
        ] {
            cases = cases.child(
                button(id, label, None, self.rules.case == case, !frozen)
                    .tooltip(toolbar_tip(help))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if !frozen {
                            page.rules.case = case;
                            page.plan(cx);
                        }
                    })),
            );
        }

        let mut tokens = div().flex().flex_wrap().gap_1();
        for (id, label, token) in [
            ("batch-token-number", crate::tr_src!("batchRename", "编号"), "${padding=3;start=1}"),
            ("batch-token-date", crate::tr_src!("batchRename", "创建日期"), "$YYYY-$MM-$DD"),
            ("batch-token-uuid", crate::tr_src!("batchRename", "随机 ID"), "${ruuidv4}"),
            ("batch-token-camera", crate::tr_src!("batchRename", "相机型号"), "$CAMERA_MODEL"),
            ("batch-token-dimensions", crate::tr_src!("batchRename", "照片尺寸"), "$WIDTH×$HEIGHT"),
        ] {
            tokens = tokens.child(
                button(id, label, Some("add"), false, !frozen)
                    .tooltip(toolbar_tip(token))
                    .on_click(cx.listener(move |page, _, window, cx| {
                        if frozen {
                            return;
                        }
                        let inserted = page.replacement.update(cx, |editor, cx| {
                            let inserted = editor.insert_text(token);
                            if inserted {
                                cx.notify();
                            }
                            inserted
                        });
                        if inserted {
                            match id {
                                "batch-token-number" => page.rules.number = true,
                                "batch-token-uuid" => page.rules.random = true,
                                "batch-token-camera" | "batch-token-dimensions" => {
                                    page.rules.photo = true
                                }
                                _ => {}
                            }
                            window.focus(&page.replace_focus, cx);
                            page.plan(cx);
                        }
                    })),
            );
        }
        let extras = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .child(
                button("batch-number", crate::tr_src!("batchRename", "编号"), None, self.rules.number, !frozen).on_click(
                    cx.listener(move |page, _, _, cx| {
                        if !frozen {
                            page.rules.number = !page.rules.number;
                            page.plan(cx);
                        }
                    }),
                ),
            )
            .child(
                button("batch-random", crate::tr_src!("batchRename", "随机值"), None, self.rules.random, !frozen).on_click(
                    cx.listener(move |page, _, _, cx| {
                        if !frozen {
                            page.rules.random = !page.rules.random;
                            page.plan(cx);
                        }
                    }),
                ),
            )
            .child(
                button(
                    "batch-metadata",
                    crate::tr_src!("batchRename", "照片元数据"),
                    None,
                    self.rules.photo,
                    !frozen,
                )
                .on_click(cx.listener(move |page, _, _, cx| {
                    if !frozen {
                        page.rules.photo = !page.rules.photo;
                        page.plan(cx);
                    }
                })),
            );

        let find_title = div()
            .flex()
            .items_center()
            .justify_between()
            .child(label(crate::tr_src!("batchRename", "查找")))
            .children(self.rules.regex.then(|| badge(crate::tr_src!("batchRename", "正则"))));
        let replace_title = div()
            .flex()
            .items_center()
            .justify_between()
            .child(label(crate::tr_src!("batchRename", "替换为")))
            .child(
                button(
                    "batch-token-toggle",
                    crate::tr_src!("batchRename", "插入变量"),
                    Some(if self.tokens_open {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    }),
                    self.tokens_open,
                    true,
                )
                .h(px(24.))
                .px(px(7.))
                .text_size(px(11.5))
                .tooltip(toolbar_tip(crate::tr_src!("batchRename", "插入日期、编号、随机值、照片元数据等变量")))
                .on_click(cx.listener(|page, _, _, cx| {
                    page.tokens_open = !page.tokens_open;
                    cx.notify();
                })),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(find_title)
                    .child(field(self, Field::Find, frozen, window, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(section_heading(crate::tr_src!("batchRename", "匹配选项")))
                    .child(matching),
            )
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(replace_title)
                    .child(field(self, Field::Replace, frozen, window, cx))
                    .children(self.tokens_open.then(|| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(hint(crate::tr_src!("batchRename", "插入到替换文本")))
                            .child(tokens)
                    })),
            )
            .child(divider())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section_heading(crate::tr_src!("batchRename", "应用范围")))
                    .child(scopes)
                    .child(included),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section_heading(crate::tr_src!("batchRename", "文本格式")))
                    .child(cases),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section_heading(crate::tr_src!("batchRename", "变量开关")))
                    .child(hint(crate::tr_src!("batchRename", "让替换文本里的日期、编号、随机值和照片元数据生效")))
                    .child(extras),
            )
    }

    fn preview_table(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected_count();
        let total = self.rows.len();
        let all = total > 0 && selected == total;
        let partial = selected > 0 && selected < total;
        let select = div()
            .id("batch-select-all")
            .flex()
            .items_center()
            .justify_center()
            .size(px(24.))
            .rounded(px(4.))
            .hover(|style| style.bg(theme::hover_background()))
            .cursor_pointer()
            .tooltip(toolbar_tip(if all {
                crate::tr_src!("batchRename", "清除整批勾选")
            } else {
                crate::tr_src!("batchRename", "勾选整批项目")
            }))
            .on_click(cx.listener(|page, _, _, cx| page.toggle_all(cx)))
            .child(checkbox(all, partial));
        let filter = div()
            .id("batch-changed-only")
            .flex()
            .items_center()
            .justify_center()
            .size(px(27.))
            .flex_shrink_0()
            .rounded(px(5.))
            .text_color(if self.changed_only {
                theme::accent()
            } else {
                theme::text_secondary()
            })
            .when(self.changed_only, |button| {
                button.bg(theme::view_mode_active_background())
            })
            .hover(|style| {
                style
                    .bg(theme::row_hover_background())
                    .text_color(theme::text_primary())
            })
            .cursor_pointer()
            .tooltip(toolbar_tip(if self.changed_only {
                crate::tr_src!("batchRename", "显示全部项目")
            } else {
                crate::tr_src!("batchRename", "仅显示有变化的项目")
            }))
            .child(text_icon("filter", 14.))
            .on_click(cx.listener(|page, _, _, cx| {
                page.changed_only = !page.changed_only;
                page.update_visibility();
                cx.notify();
            }));
        let header = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(38.))
            .px(px(12.))
            .flex_shrink_0()
            .bg(theme::header_control_background())
            .border_b_1()
            .border_color(theme::divider())
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_primary())
            .child(select)
            .child(
                name_cell().child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(div().size(px(16.)).flex_shrink_0())
                        .child(
                            div()
                                .min_w(px(0.))
                                .flex()
                                .items_center()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::tr_src!("batchRename", "原名称")))
                                .child(
                                    div()
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(theme::text_tertiary())
                                        .child(format!(" · {total}")),
                                ),
                        ),
                ),
            )
            .child(
                name_cell()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .border_l_1()
                    .border_color(theme::divider())
                    .pl(px(10.))
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::tr_src!("batchRename", "新名称")))
                            .child(
                                div()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(theme::text_tertiary())
                                    .child(format!(" · {}", self.ready)),
                            ),
                    )
                    .child(filter),
            );
        let preview = uniform_list(
            "batch-preview",
            self.visible.len(),
            cx.processor(|page, range: Range<usize>, _, cx| {
                range
                    .filter_map(|visible| {
                        let index = *page.visible.get(visible)?;
                        let row = page.rows.get(index)?;
                        let checked = !page.excluded.contains(&row.path);
                        let changed = checked && row.renamed.is_some();
                        let invalid = checked && row.error.is_some();
                        let detail = changed.then_some(row.renamed.as_deref()).flatten();
                        let mut info = batch_rename::display_path(&row.path);
                        if let Some(name) = detail {
                            info.push_str(&format!("\n{name}"));
                        }
                        if let Some(error) = row.error.as_ref().filter(|_| invalid) {
                            info.push_str(&format!("\n{error}"));
                        }
                        Some(
                            div()
                                .id(index)
                                .w_full()
                                .h(px(36.))
                                .px(px(12.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(px(13.))
                                .border_b_1()
                                .border_color(theme::divider())
                                .when(changed && !invalid, |row| {
                                    row.bg(theme::settings_item(0.26))
                                })
                                .when(invalid, |row| row.bg(theme::danger_background()))
                                .hover(|style| style.bg(theme::row_hover_background()))
                                .cursor_pointer()
                                .on_click(
                                    cx.listener(move |page, _, _, cx| page.toggle_row(index, cx)),
                                )
                                .tooltip(toolbar_tip(info))
                                .child(
                                    div()
                                        .w(px(24.))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_center()
                                        .child(checkbox(checked, false)),
                                )
                                .child(
                                    name_cell()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .child(div().size(px(16.)).flex_shrink_0().child(icon(
                                            if row.directory { "folder" } else { "document" },
                                            15.,
                                            if row.directory {
                                                theme::folder_icon()
                                            } else {
                                                theme::file_icon()
                                            },
                                        )))
                                        .child(
                                            div()
                                                .min_w(px(0.))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .text_color(if checked {
                                                    theme::text_primary()
                                                } else {
                                                    theme::text_tertiary()
                                                })
                                                .child(
                                                    StyledText::new(row.original.clone())
                                                        .with_highlights(
                                                            row.matches
                                                                .iter()
                                                                .filter(|_| checked)
                                                                .cloned()
                                                                .map(|range| {
                                                                    (
                                                                    range,
                                                                    HighlightStyle {
                                                                        color: Some(
                                                                            theme::accent().into(),
                                                                        ),
                                                                        background_color: Some(
                                                                            theme::accent()
                                                                                .opacity(0.18)
                                                                                .into(),
                                                                        ),
                                                                        font_weight: Some(
                                                                            FontWeight::SEMIBOLD,
                                                                        ),
                                                                        ..Default::default()
                                                                    },
                                                                )
                                                                }),
                                                        ),
                                                ),
                                        ),
                                )
                                .child(
                                    name_cell()
                                        .border_l_1()
                                        .border_color(theme::divider())
                                        .pl(px(10.))
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_color(if invalid {
                                            theme::danger()
                                        } else if changed {
                                            theme::text_primary()
                                        } else {
                                            theme::text_tertiary()
                                        })
                                        .child(
                                            detail
                                                .or(row.error.as_deref().filter(|_| invalid))
                                                .unwrap_or("—")
                                                .to_owned(),
                                        ),
                                ),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h(px(0.));
        div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::divider())
            .bg(theme::settings_column(true))
            .overflow_hidden()
            .child(header)
            .when(self.visible.is_empty(), |panel| {
                panel.child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .child(icon("rename", 24., theme::text_tertiary()))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme::text_secondary())
                                .child(if self.loading || self.planning {
                                    crate::tr_src!("batchRename", "正在生成预览…")
                                } else if self.changed_only && total > 0 {
                                    crate::tr_src!("batchRename", "没有名称变化")
                                } else {
                                    crate::tr_src!("batchRename", "没有可预览的项目")
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme::text_tertiary())
                                .child(if self.changed_only && total > 0 {
                                    crate::tr_src!("batchRename", "关闭右上角的筛选查看全部项目")
                                } else {
                                    crate::tr_src!("batchRename", "修改查找或替换内容即可看到新旧名称对照")
                                }),
                        ),
                )
            })
            .when(!self.visible.is_empty(), |panel| panel.child(preview))
    }

    fn caption(&self) -> (String, bool) {
        if let Some((ok, message)) = &self.result {
            return (message.clone(), !ok);
        }
        if let Some(error) = &self.error {
            return (error.clone(), true);
        }
        let caption = if self.loading {
            crate::tr_src!("batchRename", "正在读取项目…").to_owned()
        } else if self.planning {
            crate::tr_src!("batchRename", "正在更新预览…").to_owned()
        } else if self.pending.is_some() {
            crate::tr_src!("batchRename", "正在应用批量重命名…").to_owned()
        } else if self.conflicts > 0 {
            crate::tr_src_args!("batchRename", "{} 项有冲突，请修改规则或取消勾选", "{arg0} 项有冲突，请修改规则或取消勾选", &[("arg0", &(self.conflicts))])
        } else {
            crate::tr_src_args!("batchRename", "已勾选 {} 项，{} 项将改名", "已勾选 {arg0} 项，{arg1} 项将改名", &[("arg0", &(self.selected_count())), ("arg1", &(self.ready))])
        };
        (
            caption,
            self.conflicts > 0 && !self.loading && !self.planning,
        )
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wide = self.wide();
        let rules = div()
            .relative()
            .flex_shrink_0()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::divider())
            .bg(theme::settings_column(true))
            .overflow_hidden()
            .when(wide, |rail| {
                rail.w(px((self.viewport.0 * 0.30).clamp(292., 336.)))
            })
            .when(!wide, |rail| {
                rail.max_h(px((self.viewport.1 * 0.53).max(44.)))
            })
            .child(
                div()
                    .id("batch-rule-section")
                    .h(px(38.))
                    .flex_shrink_0()
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .bg(theme::header_control_background())
                    .border_b_1()
                    .border_color(theme::divider())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .when(!wide, |bar| {
                        bar.cursor_pointer()
                            .hover(|style| style.bg(theme::hover_background()))
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.rules_open = !page.rules_open;
                                cx.notify();
                            }))
                    })
                    .child(icon("rename", 15., theme::icon_color()))
                    .child(div().flex_1().child(crate::tr_src!("batchRename", "命名规则")))
                    .when(!wide && !self.rules_open && self.ready > 0, |bar| {
                        bar.child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(theme::text_tertiary())
                                .child(crate::tr_src_args!("batchRename", "{} 项将改名", "{arg0} 项将改名", &[("arg0", &(self.ready))])),
                        )
                    })
                    .when(!wide, |bar| {
                        bar.child(icon(
                            if self.rules_open {
                                "chevron-up"
                            } else {
                                "chevron-down"
                            },
                            14.,
                            theme::icon_color(),
                        ))
                    }),
            )
            .children((wide || self.rules_open).then(|| {
                div()
                    .id("batch-rule-controls")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .when(!wide, |controls| controls.pb(px(24.)))
                    .child(self.rule_controls(window, cx))
            }))
            .children((!wide && self.rules_open).then(|| {
                // 盖住滚动容器底部被裁掉的半行，同时明确"还能往下滚"。
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .h(px(24.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .border_t_1()
                    .border_color(theme::divider())
                    .bg(theme::settings_column(false))
                    .text_size(px(10.5))
                    .text_color(theme::text_tertiary())
                    .child(icon("chevron-down", 12., theme::text_tertiary()))
                    .child(crate::tr_src!("batchRename", "向下滚动查看更多规则"))
            }));
        let (status, error) = self.caption();
        let can_apply = self.can_apply();
        let apply_reason = if can_apply {
            crate::tr_src!("batchRename", "应用这一批重命名；可用 Ctrl+Z 整批撤销").to_owned()
        } else if self.pattern_error.is_some() {
            crate::tr_src!("batchRename", "先修正查找框里的正则表达式").to_owned()
        } else if self.conflicts > 0 {
            crate::tr_src_args!("batchRename", "{} 项存在命名冲突，先取消勾选或调整规则", "{arg0} 项存在命名冲突，先取消勾选或调整规则", &[("arg0", &(self.conflicts))])
        } else if self.error.is_some() {
            crate::tr_src!("batchRename", "预览失败，先处理上方错误").to_owned()
        } else if self.pending.is_some() {
            crate::tr_src!("batchRename", "正在应用…").to_owned()
        } else {
            crate::tr_src!("batchRename", "还没有名称变化").to_owned()
        };
        let apply = div()
            .id("batch-apply")
            .h(px(32.))
            .px(px(14.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(6.))
            .text_size(px(12.5))
            .font_weight(FontWeight::NORMAL)
            .bg(if can_apply {
                theme::accent()
            } else {
                theme::header_control_background()
            })
            .text_color(if can_apply {
                theme::on_accent()
            } else {
                theme::text_hidden()
            })
            .when(can_apply, |apply| {
                apply
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::accent_hover()))
                    .active(|style| style.bg(theme::accent()))
            })
            .child(text_icon("check", 14.))
            .child(crate::tr_src!("batchRename", "应用重命名"))
            .tooltip(toolbar_tip(apply_reason))
            .on_click(cx.listener(|page, _, _, cx| page.apply(cx)));
        div()
            .id("batch-rename-page")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .p(px(10.))
            .gap(px(8.))
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if page.field_key(&key.key, key.modifiers, None, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .gap(px(10.))
                    .when(!wide, |body| body.flex_col())
                    .child(rules)
                    .child(self.preview_table(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .children(error.then(|| icon("warning", 12., theme::danger())))
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .text_size(px(12.))
                                    .text_color(if error {
                                        theme::danger()
                                    } else {
                                        theme::text_secondary()
                                    })
                                    .child(status),
                            ),
                    )
                    .child(apply),
            )
    }
}
