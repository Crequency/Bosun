use std::sync::{Arc, LazyLock};

use gpui::{
    div, px, AnyElement, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, WindowControlArea,
};

use crate::workspaces::{WorkspaceAppearance, WorkspaceIcon, WorkspaceMaterial, WorkspaceTheme};
use crate::{icon_font, theme, RootView};

#[derive(Clone, Copy)]
pub(crate) enum WindowPage {
    About,
    WorkspaceAppearance {
        index: usize,
        draft: WorkspaceAppearance,
    },
}

static LOGO: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        include_bytes!("../../../assets/logo/bosun-256.png").to_vec(),
    ))
});

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(32.))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(px(13.))
        .hover(|style| style.bg(theme::hover_background()))
        .child(label)
}

fn back(cx: &mut Context<RootView>) -> AnyElement {
    button("window-page-back", "返回")
        .child(icon_font::icon("back", 14., theme::icon_color()))
        .flex_row_reverse()
        .tooltip(crate::file_panel::toolbar_tip("返回  Esc"))
        .on_click(cx.listener(|root, _, window, cx| root.close_window_page(window, cx)))
        .into_any_element()
}

pub(crate) fn render(
    page: WindowPage,
    focus: &FocusHandle,
    root: &RootView,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let body = match page {
        WindowPage::About => about(root, cx),
        WindowPage::WorkspaceAppearance { index, draft } => {
            editor(root.workspace_label(index), draft, cx)
        }
    };
    div()
        .id("window-page")
        .size_full()
        .flex()
        .flex_col()
        .font_family("Segoe UI")
        .text_color(theme::text_primary())
        .bg(theme::window_background(root.backdrop, root.settings()))
        .track_focus(focus)
        .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
            root.handle_window_page_key(&event.keystroke.key, window, cx);
        }))
        .child(
            div()
                .flex()
                .items_center()
                .h(theme::titlebar_height())
                .px(px(8.))
                .flex_shrink_0()
                .child(back(cx))
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .window_control_area(WindowControlArea::Drag),
                ),
        )
        .child(body)
        .into_any_element()
}

fn about(root: &RootView, cx: &mut Context<RootView>) -> AnyElement {
    let version = root.updates.managed.as_ref().map(|policy| policy.version().to_string())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    div()
        .id("about-bosun")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .flex()
        .justify_center()
        .items_center()
        .p(px(24.))
        .child(
            div()
                .w_full()
                .max_w(px(450.))
                .flex()
                .flex_col()
                .items_center()
                .text_center()
                .gap(px(12.))
                .child(gpui::img(LOGO.clone()).size(px(92.)))
                .child(
                    div()
                        .text_size(px(35.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Bosun"),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::text_secondary())
                        .child(format!("版本 {version}")),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .child("基于 Rust 和 GPUI 的 Windows 文件管理器。"),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::text_secondary())
                        .child("开源许可  GNU GPL v3.0 或更高版本"),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .pt(px(8.))
                        .child(
                            button("about-home", "项目主页")
                                .bg(theme::settings_card())
                                .child(icon_font::icon("open-with", 13., theme::icon_color()))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.open_url("https://github.com/Crequency/Bosun")
                                })),
                        )
                        .child(
                            button("about-issues", "问题反馈")
                                .bg(theme::settings_card())
                                .child(icon_font::icon("open-with", 13., theme::icon_color()))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.open_url("https://github.com/Crequency/Bosun/issues")
                                })),
                        ),
                )
                .child(update_card(root, cx)),
        )
        .into_any_element()
}

fn update_card(root: &RootView, cx: &mut Context<RootView>) -> AnyElement {
    use bosun_update::{Channel, Outcome};
    use bosun_update::managed::Phase;

    let channel = match root.update_channel() {
        Channel::Stable => "稳定通道",
        Channel::Preview => "预览通道",
    };
    let updates = &root.updates;
    if updates.managed.is_some() {
        let phase = updates.managed_status.as_ref().and_then(|item| item.as_ref().ok()).and_then(Option::as_ref);
        let status = if updates.downloading {
            "正在下载并验证更新和恢复安装包…".into()
        } else if let Some(Err(error)) = &updates.managed_status {
            format!("无法准备更新：{error}")
        } else if let Some(status) = phase {
            match status.phase {
                Phase::Prepared => match &status.error {
                    Some(error) => format!("Bosun {} 已准备好。上次安装暂停：{error}", status.version),
                    None => format!("Bosun {} 已验证，可以退出并安装。", status.version),
                },
                Phase::Confirmed => format!("已更新到 Bosun {}。", status.version),
                Phase::Restored => format!("Bosun {} 未通过验收，已恢复旧版。", status.version),
                _ => "更新事务正在等待完成。".into(),
            }
        } else {
            "可以检查并下载更新。".into()
        };
        let action = if phase.is_some_and(|status| status.phase == Phase::Prepared) {
            button("about-install-update", "退出并安装").bg(theme::settings_card())
                .on_click(cx.listener(|root, _, _, cx| root.install_managed_update(cx)))
        } else {
            button("about-download-update", "检查并下载更新").bg(theme::settings_card())
                .on_click(cx.listener(|root, _, _, cx| root.download_managed_update(cx)))
        };
        return div().id("about-managed-update").w_full().pt(px(10.)).flex().flex_col().gap(px(6.))
            .border_t_1().border_color(theme::divider()).text_size(px(13.))
            .child("Bosun 更新")
            .child(div().text_color(theme::text_secondary()).child(status))
            .children((!updates.downloading && !updates.installing).then(|| div().flex().justify_center().child(action)))
            .into_any_element();
    }
    let mut notes = bosun_update::RELEASES_URL.to_owned();
    let mut summary = None;
    let status = if !updates.allowed {
        "开发或隔离实例不检查线上更新。".into()
    } else if !updates.available() {
        "此构建未配置可信更新源。".into()
    } else if updates.checking {
        "正在检查更新…".into()
    } else if updates.downloading {
        "正在下载更新安装包…".into()
    } else if let Some(downloaded) = &updates.downloaded {
        match downloaded {
            Ok(downloaded) => format!(
                "Bosun {} 已下载并通过 SHA-256 校验。",
                downloaded.version
            ),
            Err(error) => format!("下载失败：{error}"),
        }
    } else {
        match &updates.result {
            None => "尚未检查更新。".into(),
            Some(Ok(Outcome::Current)) => "当前已是此通道的最新版本。".into(),
            Some(Ok(Outcome::Incompatible)) => "有新版，但与当前 Windows 或检查协议不兼容。".into(),
            Some(Ok(Outcome::Available(release))) => {
                notes = release.notes_url();
                summary = release.summary.clone();
                format!("已确认 Bosun {} · 安装包 {:.1} MiB", release.version, release.setup_bytes as f64 / 1_048_576.)
            }
            Some(Err(error)) => format!("检查失败：{error}"),
        }
    };
    let downloaded_ready = updates.downloaded.as_ref().is_some_and(|item| item.is_ok());
    let has_update = matches!(updates.result, Some(Ok(Outcome::Available(_))));
    let idle = updates.available() && !updates.checking && !updates.downloading && !downloaded_ready;
    let actions = div().flex().justify_center().gap(px(8.))
        .children((idle && !downloaded_ready).then(|| {
            button("about-check-updates", "检查更新").bg(theme::settings_card())
                .on_click(cx.listener(|root, _, _, cx| root.check_for_updates(false, cx)))
        }))
        .children((idle && has_update).then(|| {
            button("about-download-github-update", "下载更新").bg(theme::settings_card())
                .on_click(cx.listener(|root, _, _, cx| root.download_github_update(cx)))
        }))
        .children((downloaded_ready && !updates.installing).then(|| {
            button("about-install-github-update", "退出并安装")
                .bg(theme::settings_card())
                .on_click(cx.listener(|root, _, _, cx| root.install_github_update(cx)))
        }))
        .child(button("about-release-notes", "GitHub 发布页").bg(theme::settings_card())
            .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&notes))));
    div().id("about-updates").w_full().pt(px(10.)).flex().flex_col().gap(px(6.))
        .border_t_1().border_color(theme::divider()).text_size(px(13.))
        .child(format!("更新 · {channel}"))
        .child(div().text_color(theme::text_secondary()).child(status))
        .children(summary.map(|text| div().text_color(theme::text_secondary()).child(text)))
        .child(actions)
        .into_any_element()
}

fn section(title: &'static str, options: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(options)
}

fn chip(key: &'static str, index: usize, selected: bool) -> Stateful<Div> {
    div()
        .id((key, index))
        .h(px(34.))
        .min_w(px(34.))
        .px(px(9.))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(if selected {
            theme::accent()
        } else {
            theme::divider()
        })
        .rounded(px(6.))
        .bg(if selected {
            theme::view_mode_active_background()
        } else {
            theme::settings_card()
        })
        .hover(|style| style.bg(theme::hover_background()))
        .cursor_pointer()
        .text_size(px(12.))
}

fn choices<T: Copy + PartialEq + 'static>(
    key: &'static str,
    current: T,
    options: &[(T, &'static str)],
    apply: fn(&mut WorkspaceAppearance, T),
    cx: &mut Context<RootView>,
) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .children(
            options
                .iter()
                .copied()
                .enumerate()
                .map(|(index, (choice, label))| {
                    chip(key, index, current == choice)
                        .child(label)
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.edit_workspace_appearance(|draft| apply(draft, choice), cx);
                        }))
                }),
        )
}

fn editor(name: &str, draft: WorkspaceAppearance, cx: &mut Context<RootView>) -> AnyElement {
    use WorkspaceIcon::*;
    let icons = [
        (Workspace, "工作区"),
        (Folder, "文件夹"),
        (Project, "项目"),
        (Terminal, "终端"),
        (Document, "文档"),
        (Media, "媒体"),
        (Archive, "归档"),
        (Star, "星标"),
        (Cloud, "云端"),
    ];
    let colors = [
        (None, "默认"),
        (Some(0x2689df), "蓝色"),
        (Some(0x008e85), "青色"),
        (Some(0x31924e), "绿色"),
        (Some(0xe3962c), "橙色"),
        (Some(0xe35f68), "红色"),
        (Some(0xcf63af), "粉色"),
        (Some(0x9370e4), "紫色"),
    ];
    let glyph_color = draft.icon_color(theme::icon_color());
    let icons = div()
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .children(icons.into_iter().enumerate().map(|(index, (icon, label))| {
            chip("workspace-icon", index, draft.icon == icon)
                .child(icon_font::icon(icon.glyph(), 16., glyph_color))
                .tooltip(crate::file_panel::toolbar_tip(label))
                .on_click(cx.listener(move |root, _, _, cx| {
                    root.edit_workspace_appearance(|draft| draft.icon = icon, cx);
                }))
        }));
    let colors = div()
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .children(
            colors
                .into_iter()
                .enumerate()
                .map(|(index, (color, label))| {
                    chip("workspace-color", index, draft.icon_color == color)
                        .child(
                            div()
                                .size(px(14.))
                                .rounded(px(7.))
                                .bg(color.map_or_else(theme::icon_color, gpui::rgb)),
                        )
                        .tooltip(crate::file_panel::toolbar_tip(label))
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.edit_workspace_appearance(|draft| draft.icon_color = color, cx);
                        }))
                }),
        );
    let title = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(icon_font::icon(draft.icon.glyph(), 21., glyph_color))
        .child(
            div()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(15.))
                .child(SharedString::from(name.to_owned())),
        );
    let themes = choices(
        "workspace-theme",
        draft.theme,
        &[
            (WorkspaceTheme::Inherit, "跟随全局设置"),
            (WorkspaceTheme::System, "跟随系统"),
            (WorkspaceTheme::Light, "浅色"),
            (WorkspaceTheme::Dark, "深色"),
        ],
        |appearance, choice| appearance.theme = choice,
        cx,
    );
    let materials = choices(
        "workspace-material",
        draft.material,
        &[
            (WorkspaceMaterial::Inherit, "跟随全局设置"),
            (WorkspaceMaterial::Mica, "云母"),
            (WorkspaceMaterial::Acrylic, "亚克力"),
            (WorkspaceMaterial::Glow, "柔光（自绘）"),
            (WorkspaceMaterial::Solid, "纯色"),
        ],
        |appearance, choice| appearance.material = choice,
        cx,
    );
    div()
        .id("workspace-appearance-page")
        .flex_1()
        .min_h(px(0.))
        .flex()
        .justify_center()
        .items_center()
        .px(px(20.))
        .pb(px(16.))
        .child(
            div()
                .w_full()
                .max_w(px(570.))
                .h_full()
                .max_h(px(500.))
                .flex()
                .flex_col()
                .rounded(px(9.))
                .border_1()
                .border_color(theme::divider())
                .bg(theme::settings_card())
                .child(
                    div()
                        .id("workspace-appearance-scroll")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .p(px(22.))
                        .flex()
                        .flex_col()
                        .gap(px(15.))
                        .child(
                            div()
                                .text_size(px(22.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("自定义工作区"),
                        )
                        .child(title)
                        .child(section("图标", icons))
                        .child(section("图标颜色", colors))
                        .child(section("深浅主题", themes))
                        .child(section("背景材质", materials)),
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(8.))
                        .p(px(12.))
                        .border_t_1()
                        .border_color(theme::divider())
                        .child(button("workspace-reset", "恢复默认").on_click(cx.listener(
                            |root, _, _, cx| {
                                root.edit_workspace_appearance(
                                    |draft| *draft = WorkspaceAppearance::default(),
                                    cx,
                                );
                            },
                        )))
                        .child(div().flex_1())
                        .child(button("workspace-cancel", "取消").on_click(
                            cx.listener(|root, _, window, cx| root.close_window_page(window, cx)),
                        ))
                        .child(
                            button("workspace-save", "保存")
                                .bg(theme::view_mode_active_background())
                                .on_click(cx.listener(|root, _, window, cx| {
                                    root.commit_workspace_appearance(window, cx)
                                })),
                        ),
                ),
        )
        .into_any_element()
}
