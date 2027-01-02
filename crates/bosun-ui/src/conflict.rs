use crate::{
    RootView,
    icon_font::icon,
    theme::{self, MaterialSurface},
};
use bosun_core::entry::{format_filetime, format_size};
use bosun_win::file_ops::{self as ops, ConflictChoice::*};
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

pub fn handle_key(key: &str) -> bool {
    let Some(c) = ops::conflict() else {
        return false;
    };
    match key {
        "escape" => ops::decide(c.id, Cancel),
        "space" => ops::toggle_all(c.id),
        _ => {}
    }
    true
}

pub fn overlay(cx: &Context<RootView>) -> Option<AnyElement> {
    let c = ops::conflict()?;
    let id = c.id;
    let comparison = match c.times[0].cmp(&c.times[1]) {
        std::cmp::Ordering::Greater => crate::tr_src!("conflict", "源文件较新"),
        std::cmp::Ordering::Less => crate::tr_src!("conflict", "目标文件较新"),
        _ => crate::tr_src!("conflict", "修改时间相同"),
    };
    let mut card = div()
        .id("transfer-conflict")
        .w(px(610.))
        .max_w(gpui::relative(0.94))
        .max_h(gpui::relative(0.92))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(14.))
        .p(px(20.))
        .rounded(px(12.))
        .floating_surface(12.)
        .shadow_lg()
        .border_1()
        .border_color(theme::input_border())
        .font_family("Segoe UI")
        .text_size(px(13.))
        .text_color(theme::text_primary())
        .child(div().text_size(px(17.)).child(crate::tr_src!("conflict", "目标位置已有同名项目")))
        .child(
            div()
                .text_color(theme::text_secondary())
                .child(if c.replaceable {
                    comparison
                } else {
                    crate::tr_src!("conflict", "目录、链接或相同路径仅支持跳过或保留两者")
                }),
        );
    for (i, label) in [crate::tr_src!("conflict", "源项目"), crate::tr_src!("conflict", "目标位置")].into_iter().enumerate() {
        let path = &c.paths[i];
        let size = if c.directories[i] {
            crate::tr_src!("conflict", "文件夹").into()
        } else {
            format_size(c.sizes[i])
        };
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let detail = format!("{label}  ·  {size}  ·  {}", format_filetime(c.times[i]));
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .p(px(10.))
            .rounded(px(7.))
            .bg(theme::settings_card());
        if c.replaceable
            && c.sizes[i] < 8 * 1024 * 1024
            && matches!(
                path.extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase()
                    .as_str(),
                "jpg" | "jpeg" | "png" | "bmp"
            )
        {
            row = row.child(
                gpui::img(path.clone())
                    .size(px(44.))
                    .object_fit(gpui::ObjectFit::Contain),
            );
        } else {
            row = row.child(icon(
                if c.directories[i] {
                    "folder"
                } else {
                    "document"
                },
                24.,
                theme::icon_color(),
            ));
        }
        card = card.child(
            row.child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().truncate().child(name))
                    .child(div().text_color(theme::text_secondary()).child(detail))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_secondary())
                            .child(path.display().to_string()),
                    ),
            ),
        );
    }
    let mut actions = div().flex().flex_wrap().gap(px(6.));
    for (choice, label) in [
        (Rename, crate::tr_src!("conflict", "自动重命名")),
        (Skip, crate::tr_src!("conflict", "跳过")),
        (Newer, crate::tr_src!("conflict", "保留较新")),
        (Overwrite, crate::tr_src!("conflict", "覆盖")),
        (Cancel, crate::tr_src!("conflict", "取消操作")),
    ] {
        if !c.replaceable && matches!(choice, Newer | Overwrite) {
            continue;
        }
        actions = actions.child(
            div()
                .id(SharedString::from(format!("conflict-{choice:?}")))
                .px(px(12.))
                .py(px(7.))
                .rounded(px(6.))
                .cursor_pointer()
                .bg(if choice == Rename {
                    theme::accent()
                } else {
                    theme::settings_card()
                })
                .text_color(match choice {
                    Rename => theme::on_accent(),
                    Overwrite => theme::danger(),
                    _ => theme::text_primary(),
                })
                .hover(move |s| {
                    s.bg(if choice == Rename {
                        theme::accent_hover()
                    } else {
                        theme::row_selected_inactive()
                    })
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    ops::decide(id, choice);
                    cx.notify();
                }))
                .child(label),
        );
    }
    card = card
        .child(
            div()
                .id("conflict-all")
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(16.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(theme::icon_color())
                        .when(c.all, |v| {
                            v.bg(theme::accent())
                                .child(icon("check", 14., theme::on_accent()))
                        }),
                )
                .child(crate::tr_src!("conflict", "应用于本次操作的其余冲突"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    ops::toggle_all(id);
                    cx.notify();
                })),
        )
        .child(actions);
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::palette_backdrop())
            .child(card)
            .into_any_element(),
    )
}
