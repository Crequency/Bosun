use std::sync::{Arc, LazyLock};

use gpui::{
    div, px, AnyElement, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, WindowControlArea,
};

use crate::workspaces::{WorkspaceAppearance, WorkspaceIcon, WorkspaceMaterial, WorkspaceTheme};
use crate::i18n::{tr, Locale};
use crate::{icon_font, theme, RootView};

#[derive(Clone, Copy)]
pub(crate) enum WindowPage {
    About,
    WorkspaceAppearance {
        index: usize,
        draft: WorkspaceAppearance,
        locale: Option<Locale>,
    },
}

static LOGO: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        include_bytes!("../../../assets/logo/bosun-256.png").to_vec(),
    ))
});

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    button_base(id, label).hover(|style| style.bg(theme::hover_background()))
}

fn button_base(id: &'static str, label: &'static str) -> Stateful<Div> {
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
        .child(label)
}

fn back(cx: &mut Context<RootView>) -> AnyElement {
    let label = tr("workspace.back", "返回");
    button("window-page-back", label)
        .child(icon_font::icon("back", 14., theme::icon_color()))
        .flex_row_reverse()
        .tooltip(crate::file_panel::toolbar_tip(format!("{label}  Esc")))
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
        WindowPage::WorkspaceAppearance { index, draft, locale } => {
            editor(root.workspace_label(index), draft, locale, cx)
        }
    };
    div()
        .id("window-page")
        .size_full()
        .flex()
        .flex_col()
        .font_family("Segoe UI")
        .text_color(theme::text_primary())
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
    let dev_suffix = if cfg!(debug_assertions) { crate::tr_src!("windowPage", "（开发版）") } else { "" };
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
                        .child(format!("Bosun{dev_suffix}")),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src_args!("windowPage", "版本 {version}", "版本 {version}", &[("version", &(version))])),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .child(crate::tr_src!("windowPage", "基于 Rust 和 GPUI 的 Windows 文件管理器。")),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src!("windowPage", "开源许可  GNU GPL v3.0 或更高版本")),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .pt(px(8.))
                        .child(
                            button("about-home", crate::tr_src!("windowPage", "项目主页"))
                                .bg(theme::settings_card())
                                .child(icon_font::icon("open-with", 13., theme::icon_color()))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.open_url("https://github.com/Crequency/Bosun")
                                })),
                        )
                        .child(
                            button("about-issues", crate::tr_src!("windowPage", "问题反馈"))
                                .bg(theme::settings_card())
                                .child(icon_font::icon("open-with", 13., theme::icon_color()))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.open_url("https://github.com/Crequency/Bosun/issues")
                                })),
                        ),
                )
                .child(update_card(root, cx.weak_entity(), UpdateSurface::About)),
        )
        .into_any_element()
}

fn progress_bar(progress: crate::updates::Progress) -> impl IntoElement {
    use bosun_core::entry::format_size;
    let fraction = (progress.received as f64 / progress.total.max(1) as f64).min(1.);
    let size = if progress.total == 0 {
        crate::tr_src!("windowPage", "正在获取安装包大小…").to_owned()
    } else {
        format!("{} / {}", format_size(progress.received), format_size(progress.total))
    };
    div().w_full().flex().flex_col().gap(px(6.))
        .child(div().w_full().h(px(6.)).bg(theme::divider()).rounded_full()
            .child(div().h_full().w(gpui::relative(fraction as f32)).rounded_full().bg(theme::accent())))
        .child(div().flex().items_center().gap(px(8.)).text_size(px(12.)).text_color(theme::text_secondary())
            .child(size)
            .child(div().flex_1())
            .children((progress.speed > 0 && fraction < 1.).then(|| format!("{}/s", format_size(progress.speed))))
            .child(div().text_color(theme::text_primary()).child(format!("{}%", (fraction * 100.).floor() as u32))))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateSurface {
    About,
    Settings,
    Popup,
}

pub(crate) fn update_card(root: &RootView, main: gpui::WeakEntity<RootView>, surface: UpdateSurface) -> AnyElement {
    use bosun_update::{Channel, Outcome};
    use bosun_update::managed::Phase;
    let popup = surface == UpdateSurface::Popup;
    let action = |id, label, primary, run: fn(&mut RootView, &mut Context<RootView>)| {
        let main = main.clone();
        let control = if primary {
            button_base(id, label).bg(theme::accent()).text_color(theme::on_accent())
                .hover(|s| s.bg(theme::accent_hover()))
        } else {
            button(id, label).bg(theme::settings_card())
        };
        control.on_click(move |_, _, cx| { let _ = main.update(cx, run); })
    };

    let channel = match root.update_channel() {
        Channel::Stable => crate::tr_src!("windowPage", "稳定通道"),
        Channel::Preview => crate::tr_src!("windowPage", "预览通道"),
    };
    let updates = &root.updates;
    let progress = updates.progress;
    let verifying = progress.total > 0 && progress.received == progress.total;
    let idle = !updates.checking && !updates.downloading && !updates.installing;
    let mut card = div().w_full().flex().flex_col().gap(px(10.)).text_size(px(13.))
        .text_color(theme::text_primary());
    if surface == UpdateSurface::About {
        card = card.pt(px(12.)).border_t_1().border_color(theme::divider());
    }
    let actions = div().w_full().flex().flex_wrap().gap(px(8.));
    let actions = if surface == UpdateSurface::About { actions.justify_center() } else { actions.justify_end() };
    let later = || action("update-later", if updates.downloading { crate::tr_src!("windowPage", "后台下载") } else { crate::tr_src!("windowPage", "稍后再说") }, false, |root, cx| {
        root.updates.reminder = false;
        cx.notify();
    });
    if updates.managed.is_some() {
        let phase = updates.managed_status.as_ref().and_then(|item| item.as_ref().ok()).and_then(Option::as_ref);
        let status = if updates.downloading {
            if verifying { crate::tr_src!("windowPage", "正在验证安装包…").into() } else { crate::tr_src!("windowPage", "正在下载更新和恢复安装包…").into() }
        } else if let Some(Err(error)) = &updates.managed_status {
            crate::tr_src_args!("windowPage", "无法准备更新：{error}", "无法准备更新：{error}", &[("error", &(error))])
        } else if let Some(status) = phase {
            match status.phase {
                Phase::Prepared => match &status.error {
                    Some(error) => crate::tr_src_args!("windowPage", "Bosun {} 已准备好。上次安装暂停：{error}", "Bosun {arg0} 已准备好。上次安装暂停：{error}", &[("arg0", &(status.version)), ("error", &(error))]),
                    None => crate::tr_src_args!("windowPage", "Bosun {} 已验证，可以退出并安装。", "Bosun {arg0} 已验证，可以退出并安装。", &[("arg0", &(status.version))]),
                },
                Phase::Confirmed => crate::tr_src_args!("windowPage", "已更新到 Bosun {}。", "已更新到 Bosun {arg0}。", &[("arg0", &(status.version))]),
                Phase::Restored => crate::tr_src_args!("windowPage", "Bosun {} 未通过验收，已恢复旧版。", "Bosun {arg0} 未通过验收，已恢复旧版。", &[("arg0", &(status.version))]),
                _ => crate::tr_src!("windowPage", "更新事务正在等待完成。").into(),
            }
        } else {
            crate::tr_src!("windowPage", "可以检查并下载更新。").into()
        };
        let control = if updates.ready() {
            action("about-install-update", crate::tr_src!("windowPage", "退出并安装"), true, RootView::install_managed_update)
        } else {
            action("about-download-update", if popup { crate::tr_src!("windowPage", "更新") } else { crate::tr_src!("windowPage", "检查并下载更新") }, true, RootView::download_managed_update)
        };
        return card.id("about-managed-update")
            .child(crate::tr_src!("windowPage", "Bosun 更新"))
            .child(div().text_color(theme::text_secondary()).child(status))
            .children(updates.downloading.then(|| progress_bar(progress)))
            .child(actions.children(popup.then(later)).children(idle.then_some(control)))
            .into_any_element();
    }
    let mut notes = bosun_update::RELEASES_URL.to_owned();
    let mut summary = None;
    let status = if !updates.allowed {
        crate::tr_src!("windowPage", "开发或隔离实例不检查线上更新。").into()
    } else if updates.checking {
        crate::tr_src!("windowPage", "正在检查更新…").into()
    } else if updates.downloading {
        if verifying { crate::tr_src!("windowPage", "正在校验安装包…").into() } else { crate::tr_src!("windowPage", "正在下载安装包…").into() }
    } else if let Some(downloaded) = &updates.downloaded {
        match downloaded {
            Ok(downloaded) => crate::tr_src_args!("windowPage", "Bosun {} 已下载并通过 SHA-256 校验。", "Bosun {arg0} 已下载并通过 SHA-256 校验。", &[("arg0", &(downloaded.version))]),
            Err(error) => crate::tr_src_args!("windowPage", "下载失败：{error}", "下载失败：{error}", &[("error", &(error))]),
        }
    } else {
        match &updates.result {
            None => crate::tr_src!("windowPage", "尚未检查更新。").into(),
            Some(Ok(Outcome::Current)) => crate::tr_src!("windowPage", "当前已是此通道的最新版本。").into(),
            Some(Ok(Outcome::Incompatible)) => crate::tr_src!("windowPage", "有新版，但与当前 Windows 或检查协议不兼容。").into(),
            Some(Ok(Outcome::Available(release))) => {
                notes = release.notes_url();
                summary = release.summary.clone();
                crate::tr_src_args!("windowPage", "Bosun {} 可用 · 安装包 {}", "Bosun {arg0} 可用 · 安装包 {arg1}", &[("arg0", &(release.version)), ("arg1", &(bosun_core::entry::format_size(release.setup_bytes)))])
            }
            Some(Err(error)) => crate::tr_src_args!("windowPage", "检查失败：{error}", "检查失败：{error}", &[("error", &(error))]),
        }
    };
    let release = match &updates.result {
        Some(Ok(Outcome::Available(release))) => Some(release),
        _ => None,
    };
    let title = if popup {
        if updates.ready() { crate::tr_src!("windowPage", "更新已就绪").to_owned() }
        else if updates.downloading { crate::tr_src_args!("windowPage", "正在更新 Bosun {}", "正在更新 Bosun {arg0}", &[("arg0", &(release.map(|r| r.version.to_string()).unwrap_or_default()))]) }
        else { crate::tr_src!("windowPage", "发现新版本").to_owned() }
    } else { format!("Bosun {} · {channel}", env!("CARGO_PKG_VERSION")) };
    let actions = actions.children(popup.then(later))
        .children((!popup && idle && !updates.ready()).then(|| {
            let check = action("about-check-updates", crate::tr_src!("windowPage", "检查更新"), release.is_none(), |root, cx| root.check_for_updates(false, cx));
            if updates.allowed { check } else { button_base("check-disabled", crate::tr_src!("windowPage", "检查更新")).bg(theme::divider()).opacity(0.55).cursor_default() }
        }))
        .children((idle && release.is_some() && !updates.ready()).then(|| {
            let label = if matches!(updates.downloaded, Some(Err(_))) { crate::tr_src!("windowPage", "重新下载") } else if popup { crate::tr_src!("windowPage", "更新") } else { crate::tr_src!("windowPage", "下载更新") };
            action("about-download-github-update", label, true, RootView::download_github_update)
        }))
        .children((updates.ready() && idle).then(|| {
            action("about-install-github-update", crate::tr_src!("windowPage", "退出并安装"), true, RootView::install_github_update)
        }))
        .children((!popup).then(|| button("about-release-notes", crate::tr_src!("windowPage", "GitHub 发布页")).bg(theme::settings_card())
            .on_click(move |_, _, cx| cx.open_url(&notes))));
    card.id("about-updates")
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().whitespace_normal().text_color(theme::text_secondary()).child(status))
        .children(updates.downloading.then(|| progress_bar(progress)))
        .children(summary.filter(|_| !popup).map(|text| div().text_color(theme::text_secondary()).child(text)))
        .child(actions)
        .into_any_element()
}

const POPUP_WIDTH: f32 = 354.;
const POPUP_HEIGHT: f32 = 200.;
const POPUP_BOTTOM: f32 = 40.;

// Native WebView2 child windows always paint above GPUI overlays. Reserve only
// the overlapping bottom edge, so the user can keep reading during a download.
pub(crate) fn preview_height(root: &RootView, window: &gpui::Window, right: f32, top: f32, height: f32) -> f32 {
    let size = window.bounds().size;
    if root.updates.reminder && window.is_window_active() && right > f32::from(size.width) - POPUP_WIDTH - 24. {
        height.min(f32::from(size.height) - POPUP_BOTTOM - POPUP_HEIGHT - top - 8.).max(0.)
    } else {
        height
    }
}

pub(crate) fn update_popup(root: &RootView, window: &gpui::Window, cx: &Context<RootView>) -> Option<AnyElement> {
    use crate::theme::MaterialSurface;
    (root.updates.reminder && window.is_window_active()).then(|| {
        div().id("update-reminder").absolute().right(px(16.)).bottom(px(POPUP_BOTTOM))
            .w(px(POPUP_WIDTH)).max_w(gpui::relative(0.93)).rounded(px(12.))
            .max_h(px(POPUP_HEIGHT)).overflow_y_scroll()
            .shadow_lg().border_1().border_color(theme::input_border())
            .floating_surface(12.).p(px(16.)).occlude()
            .child(update_card(root, cx.weak_entity(), UpdateSurface::Popup)).into_any_element()
    })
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

fn editor(name: &str, draft: WorkspaceAppearance, locale: Option<Locale>, cx: &mut Context<RootView>) -> AnyElement {
    use WorkspaceIcon::*;
    let icons = [
        (Workspace, tr("workspace.iconWorkspace", "工作区")),
        (Folder, tr("workspace.iconFolder", "文件夹")),
        (Project, tr("workspace.iconProject", "项目")),
        (Terminal, tr("workspace.iconTerminal", "终端")),
        (Document, tr("workspace.iconDocument", "文档")),
        (Media, tr("workspace.iconMedia", "媒体")),
        (Archive, tr("workspace.iconArchive", "归档")),
        (Star, tr("workspace.iconStar", "星标")),
        (Cloud, tr("workspace.iconCloud", "云端")),
    ];
    let colors = [
        (None, tr("workspace.colorDefault", "默认")),
        (Some(0x2689df), tr("workspace.colorBlue", "蓝色")),
        (Some(0x008e85), tr("workspace.colorCyan", "青色")),
        (Some(0x31924e), tr("workspace.colorGreen", "绿色")),
        (Some(0xe3962c), tr("workspace.colorOrange", "橙色")),
        (Some(0xe35f68), tr("workspace.colorRed", "红色")),
        (Some(0xcf63af), tr("workspace.colorPink", "粉色")),
        (Some(0x9370e4), tr("workspace.colorPurple", "紫色")),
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
    let languages = crate::language_picker::button(crate::language_picker::Target::Draft, locale, cx);
    let themes = choices(
        "workspace-theme",
        draft.theme,
        &[
            (WorkspaceTheme::Inherit, tr("workspace.inheritLanguage", "跟随全局设置")),
            (WorkspaceTheme::System, tr("workspace.themeSystem", "跟随系统")),
            (WorkspaceTheme::Light, tr("workspace.themeLight", "浅色")),
            (WorkspaceTheme::Dark, tr("workspace.themeDark", "深色")),
        ],
        |appearance, choice| appearance.theme = choice,
        cx,
    );
    let materials = choices(
        "workspace-material",
        draft.material,
        &[
            (WorkspaceMaterial::Inherit, tr("workspace.inheritLanguage", "跟随全局设置")),
            (WorkspaceMaterial::Mica, tr("workspace.materialMica", "云母")),
            (WorkspaceMaterial::Acrylic, tr("workspace.materialAcrylic", "亚克力")),
            (WorkspaceMaterial::Glow, tr("workspace.materialGlow", "柔光（自绘）")),
            (WorkspaceMaterial::Solid, tr("workspace.materialSolid", "纯色")),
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
                .max_h(px(580.))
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
                                .child(tr("workspace.customize", "自定义工作区")),
                        )
                        .child(title)
                        .child(section(tr("workspace.language", "界面语言"), languages))
                        .child(section(tr("workspace.icon", "图标"), icons))
                        .child(section(tr("workspace.iconColor", "图标颜色"), colors))
                        .child(section(tr("workspace.theme", "深浅主题"), themes))
                        .child(section(tr("workspace.material", "背景材质"), materials)),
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
                        .child(button("workspace-reset", tr("workspace.reset", "恢复默认")).on_click(cx.listener(
                            |root, _, _, cx| {
                                root.edit_workspace_appearance(
                                    |draft| *draft = WorkspaceAppearance::default(),
                                    cx,
                                );
                                root.edit_workspace_locale(None, cx);
                            },
                        )))
                        .child(div().flex_1())
                        .child(button("workspace-cancel", tr("workspace.cancel", "取消")).on_click(
                            cx.listener(|root, _, window, cx| root.close_window_page(window, cx)),
                        ))
                        .child(
                            button("workspace-save", tr("workspace.save", "保存"))
                                .bg(theme::view_mode_active_background())
                                .on_click(cx.listener(|root, _, window, cx| {
                                    root.commit_workspace_appearance(window, cx)
                                })),
                        ),
                ),
        )
        .into_any_element()
}
