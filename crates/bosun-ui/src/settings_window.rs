//! 独立设置窗口，控件即时更新主窗口和持久化设置。

use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
    div, px,
};
use serde_json::json;

use bosun_core::settings::{SettingDef, SettingKind, SettingPage, Settings, definitions_of};

use crate::root::RootView;
use crate::{icon_font, theme};

const COLUMN_WIDTH: f32 = 194.0;
const PAGES: [SettingPage; 6] = [
    SettingPage::Appearance,
    SettingPage::View,
    SettingPage::Sidebar,
    SettingPage::Files,
    SettingPage::Search,
    SettingPage::Advanced,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Backdrop,
    Layout,
    Wheel,
    Scrollbar,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Backdrop => "背景材质",
            Self::Layout => "文件列表布局",
            Self::Wheel => "滚轮速度与动画",
            Self::Scrollbar => "滚动条外观",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Backdrop => "云母、亚克力与壁纸透明度",
            Self::Layout => "当前窗格、缩放和按文件夹记忆",
            Self::Wheel => "单格位移、自适应速度和动画时长",
            Self::Scrollbar => "静置透明度和淡出延迟",
        }
    }

    fn for_key(key: &str) -> Option<Self> {
        match key {
            "appearance.mica" | "appearance.backdrop" | "appearance.wallpaperTint" => Some(Self::Backdrop),
            "view.mode" | "view.zoomLevel" | "view.thisPcMode" | "view.rememberZoomPerFolder" => Some(Self::Layout),
            "scroll.wheelStep" | "scroll.adaptive" | "scroll.speedLow" | "scroll.speedHigh"
            | "scroll.durationSlow" | "scroll.durationFast" => Some(Self::Wheel),
            "scroll.idleOpacity" | "scroll.fadeDelay" => Some(Self::Scrollbar),
            _ => None,
        }
    }
}

/// 设置窗口的打开状态。
pub struct SettingsWindow {
    main: WeakEntity<RootView>,
    caption_dark: Option<bool>,
    /// 当前分类。
    page: SettingPage,
    section: Option<Section>,
    /// 键盘落点：打开时把焦点交给它，Esc 才能进来（列表会先把 Esc 吃掉）。
    pub focus: FocusHandle,
    /// 展开中的下拉（键名）。同一时刻只允许一个，None = 都收起。
    open_dropdown: Option<&'static str>,
}

impl SettingsWindow {
    pub fn new(main: WeakEntity<RootView>, cx: &mut Context<Self>) -> Self {
        Self {
            main,
            caption_dark: None,
            page: SettingPage::Appearance,
            section: None,
            focus: cx.focus_handle(),
            open_dropdown: None,
        }
    }

    fn category(&self) -> SettingPage {
        if self.page == SettingPage::Scroll { SettingPage::View } else { self.page }
    }

    fn step_page(&mut self, delta: i32, cx: &mut Context<Self>) {
        let index = PAGES.iter().position(|page| *page == self.category()).unwrap_or(0) as i32;
        let next = (index + delta).rem_euclid(PAGES.len() as i32) as usize;
        self.set_page(PAGES[next], cx);
    }

    pub(crate) fn show_page(&mut self, page: SettingPage) {
        self.page = page;
        self.show_section(None);
    }

    fn show_section(&mut self, section: Option<Section>) {
        self.section = section;
        self.open_dropdown = None;
    }
    fn settings_snapshot(&self, cx: &gpui::App) -> Settings {
        self.main
            .upgrade()
            .map(|root| root.read(cx).settings_snapshot())
            .unwrap_or_default()
    }

    fn set_setting(&self, key: &str, value: serde_json::Value, cx: &mut Context<Self>) {
        let _ = self
            .main
            .update(cx, |root, cx| root.set_setting(key, value, cx));
        cx.notify();
    }

    fn set_page(&mut self, page: SettingPage, cx: &mut Context<Self>) {
        self.show_page(page);
        let _ = self
            .main
            .update(cx, |root, cx| root.settings_window_page_changed(page, cx));
        cx.notify();
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.section.is_some() {
            self.show_section(None);
            cx.notify();
        } else if self.page == SettingPage::Scroll {
            self.set_page(SettingPage::View, cx);
        }
    }

    fn reset_settings(&self, cx: &mut Context<Self>) {
        let _ = self.main.update(cx, |root, cx| root.reset_settings(cx));
        cx.notify();
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .main
            .update(cx, |root, cx| root.settings_window_closed(cx));
        window.remove_window();
    }
}

// ---- 取值/格式化：全部走 Settings 的类型化 getter（缺项回落默认表） ----

fn bool_of(settings: &Settings, key: &str) -> bool {
    settings.bool_value(key)
}

fn number_of(settings: &Settings, key: &str) -> f64 {
    settings.number_value(key)
}

fn text_of(settings: &Settings, key: &str) -> String {
    settings.text_value(key)
}

/// 显示值：整数档不带小数点（−1 / 300），小数档按定义表的小数位。
///
/// 单位只跟着数字一起显示（"300ms" / "0.70"），不塞进输入区：
/// 步进按钮旁边那一格要保持等宽，否则数字会随单位长短左右跳。
fn format_number(def: &SettingDef, value: f64) -> String {
    match def.kind {
        SettingKind::Number { decimals, unit, .. } => {
            let text = if decimals == 0 {
                format!("{}", value.round() as i64)
            } else {
                let decimals = decimals as usize;
                format!("{value:.decimals$}")
            };
            if unit.is_empty() {
                text
            } else {
                format!("{text}{unit}")
            }
        }
        _ => String::new(),
    }
}

// ---- 控件 ----

/// 关闭时保留轮廓，打开时让滑块和强调色背景形成明暗反差。
fn switch(key: &'static str, checked: bool, cx: &mut Context<SettingsWindow>) -> AnyElement {
    let mut pill = div()
        .id(SharedString::from(format!("settings-switch-{key}")))
        .w(px(40.0))
        .h(px(20.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(3.0))
        .rounded_full()
        .border_1()
        .border_color(if checked {
            theme::accent()
        } else {
            theme::text_secondary()
        })
        .bg(if checked {
            theme::accent()
        } else {
            theme::switch_off()
        })
        .cursor_pointer()
        .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
            // 以**当前真值**取反：连续点两次不会被过一次状态更新打乱。
            let current = bool_of(&root.settings_snapshot(cx), key);
            let _ = root.set_setting(key, json!(!current), cx);
        }));
    pill = if checked {
        pill.justify_end()
    } else {
        pill.justify_start()
    };
    pill.child(div().w(px(12.0)).h(px(12.0)).rounded_full().bg(if checked {
        theme::sidebar_background(false)
    } else {
        theme::switch_knob()
    }))
    .into_any_element()
}

/// 步进按钮：−/+ 各一颗，目标值直接交给 `set_clamped`（吸附 + 夹紧都在那边）。
fn step_button(
    key: &'static str,
    label: &'static str,
    target: f64,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("settings-step-{key}-{label}")))
        .w(px(28.0))
        .h(px(28.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(theme::settings_card())
        .border_1()
        .border_color(theme::settings_card_border())
        .text_size(px(12.0))
        .text_color(theme::text_primary())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
            let _ = root.set_setting(key, json!(target), cx);
        }))
        .child(icon_font::icon(
            if label == "+" { "add" } else { "min" },
            13.0,
            theme::text_primary(),
        ))
        .into_any_element()
}

/// 数值控件：− [当前值] +。
fn stepper(def: &'static SettingDef, value: f64, cx: &mut Context<SettingsWindow>) -> AnyElement {
    let SettingKind::Number { step, .. } = def.kind else {
        return div().into_any_element();
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(step_button(def.key, "−", value - step, cx))
        .child(
            div()
                .w(px(64.0))
                .text_center()
                .text_size(px(12.0))
                .text_color(theme::settings_value())
                .whitespace_nowrap()
                .child(SharedString::from(format_number(def, value))),
        )
        .child(step_button(def.key, "+", value + step, cx))
        .into_any_element()
}

/// 枚举控件：点开是内联选项列表（不需要第二个浮层，也不会跑出对话框）。
fn combo(
    def: &'static SettingDef,
    current: String,
    open: bool,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let SettingKind::Choice { options, labels } = def.kind else {
        return div().into_any_element();
    };
    let index = options
        .iter()
        .position(|option| *option == current)
        .unwrap_or(0);
    let display = labels.get(index).copied().unwrap_or(current.as_str());
    let key = def.key;
    let trigger = div()
        .id(SharedString::from(format!("settings-combo-{key}")))
        .h(px(30.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(4.0))
        .bg(theme::settings_card())
        .border_1()
        .border_color(theme::settings_card_border())
        .text_size(px(12.0))
        .text_color(theme::text_primary())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
            root.open_dropdown = (root.open_dropdown != Some(key)).then_some(key);
            cx.notify();
        }))
        .child(SharedString::from(display.to_string()))
        .child(icon_font::icon(
            if open { "chevron-up" } else { "chevron-down" },
            12.0,
            theme::text_secondary(),
        ));

    let mut column = div().flex().flex_col().items_end().gap_1().child(trigger);
    if open {
        let mut list = div()
            .id(SharedString::from(format!("settings-combo-list-{key}")))
            .flex()
            .flex_col()
            .gap_1()
            .p(px(3.0))
            .rounded(px(4.0))
            .bg(theme::settings_panel())
            .border_1()
            .border_color(theme::settings_card_border());
        for (option_index, option) in options.iter().enumerate() {
            let option = *option;
            let label = labels.get(option_index).copied().unwrap_or(option);
            let selected = option_index == index;
            list = list.child(
                div()
                    .id(SharedString::from(format!(
                        "settings-combo-option-{key}-{option_index}"
                    )))
                    .h(px(22.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(3.0))
                    .bg(if selected {
                        theme::settings_page_active()
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .text_size(px(12.0))
                    .text_color(if selected {
                        theme::settings_title()
                    } else {
                        theme::text_primary()
                    })
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::row_hover_background()))
                    .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
                        let _ = root.set_setting(key, json!(option), cx);
                        root.open_dropdown = None;
                        cx.notify();
                    }))
                    .child(SharedString::from(label.to_string())),
            );
        }
        column = column.child(list);
    }
    column.into_any_element()
}

/// 一项一张卡片：标题、说明与右侧控件。
fn setting_card(
    def: &'static SettingDef,
    settings: &Settings,
    open_dropdown: Option<&'static str>,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let mut titles = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap_1()
        .child(
            div().text_size(px(13.0)).text_color(theme::settings_row_title()).child(def.label),
        );
    titles = titles.child(
        div()
            .text_size(px(11.0))
            .text_color(theme::text_secondary())
            .whitespace_normal()
            .child(SharedString::from(def.hint)),
    );

    let control = match def.kind {
        SettingKind::Bool => {
            let checked = bool_of(settings, def.key);
            // 风险提示只在这一项**关掉**时出现：它是"后果不可逆"的唯一提示位。
            if !def.risk_when_off.is_empty() && !checked {
                titles = titles.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::settings_risk())
                        .whitespace_normal()
                        .child(SharedString::from(def.risk_when_off)),
                );
            }
            switch(def.key, checked, cx)
        }
        SettingKind::Number { .. } => stepper(def, number_of(settings, def.key), cx),
        SettingKind::Choice { .. } => {
            let current = text_of(settings, def.key);
            combo(def, current, open_dropdown == Some(def.key), cx)
        }
    };

    div()
        .id(SharedString::from(format!("settings-card-{}", def.key)))
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(8.0))
        .bg(theme::settings_card())
        .border_1()
        .border_color(theme::settings_card_border())
        .child(titles)
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

/// 左侧分类列。
fn page_column(current: SettingPage, cx: &mut Context<SettingsWindow>) -> AnyElement {
    let mut column = div()
        .id("settings-pages")
        .w(px(COLUMN_WIDTH))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap_1()
        .pt(px(22.0))
        .pb(px(18.0))
        .bg(theme::settings_column())
        .child(
            div()
                .px(px(20.0))
                .pb(px(10.0))
                .text_size(px(17.0))
                .text_color(theme::settings_title())
                .child(SharedString::from("设置")),
        );
    for page in PAGES {
        let active = page == current;
        let mut row = div()
            .id(SharedString::from(format!("settings-page-{}", page.key())))
            .h(px(36.0))
            .mx(px(10.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(5.0))
            .bg(if active {
                theme::settings_page_active()
            } else {
                gpui::rgba(0x00000000)
            })
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
                root.set_page(page, cx);
            }));
        // 选中位置的强调条：Explorer 设置里也是这一条，比整块换色更轻。
        row = row.child(div().w(px(3.0)).h(px(16.0)).rounded(px(1.5)).bg(if active {
            theme::accent()
        } else {
            gpui::rgba(0x00000000)
        }));
        let icon = match page {
            SettingPage::Appearance => "desktop",
            SettingPage::View => "view-grid",
            SettingPage::Scroll => "view-details",
            SettingPage::Sidebar => "panel-right",
            SettingPage::Files => "folder",
            SettingPage::Search => "search",
            SettingPage::Advanced => "settings",
        };
        row = row.child(icon_font::icon(
            icon,
            16.0,
            if active {
                theme::accent()
            } else {
                theme::icon_color()
            },
        ));
        column = column.child(
            row.child(
                div()
                    .text_size(px(12.0))
                    .text_color(if active {
                        theme::settings_title()
                    } else {
                        theme::text_secondary()
                    })
                    .child(SharedString::from(page.label())),
            ),
        );
    }
    column
        .child(div().flex_1())
        .child(
            div()
                .px(px(20.0))
                .text_size(px(10.0))
                .text_color(theme::text_tertiary())
                .whitespace_normal()
                .child(SharedString::from("设置会自动保存")),
        )
        .into_any_element()
}

fn subpage_row(title: &'static str, hint: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(title)
        .w_full().flex_shrink_0().flex().items_center().gap_3()
        .px(px(14.0)).py(px(10.0)).rounded(px(8.0))
        .bg(theme::settings_card()).border_1().border_color(theme::settings_card_border())
        .cursor_pointer().hover(|style| style.bg(theme::row_hover_background()))
        .child(
            div().flex_1().min_w(px(0.0)).flex().flex_col().gap_1()
                .child(div().text_size(px(13.0)).text_color(theme::settings_row_title()).child(title))
                .child(div().text_size(px(11.0)).text_color(theme::text_secondary()).child(hint)),
        )
        .child(icon_font::icon("chevron-right", 16.0, theme::text_secondary()))
}

/// 关闭为默认主按钮，恢复默认保持低强调度。
fn footer_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    let primary = id == "settings-close";
    div()
        .id(id)
        .h(px(30.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(if primary {
            theme::accent()
        } else {
            theme::settings_card_border()
        })
        .bg(if primary {
            theme::accent()
        } else {
            theme::settings_card()
        })
        .text_size(px(12.0))
        .text_color(if primary {
            theme::sidebar_background(false)
        } else {
            theme::text_primary()
        })
        .cursor_pointer()
        .hover(move |style| {
            style.bg(if primary {
                gpui::rgb(0x88dbff)
            } else {
                theme::row_hover_background()
            })
        })
        .child(SharedString::from(label))
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = theme::is_dark();
        if self.caption_dark != Some(dark) {
            if let Some(hwnd) = bosun_win::host_window::hwnd_of(window) {
                bosun_win::mica::set_dark(hwnd, dark);
            }
            self.caption_dark = Some(dark);
        }
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let page = self.page;
        let category = self.category();
        let section = self.section;
        let can_go_back = page != category || section.is_some();
        let open_dropdown = self.open_dropdown;
        let focus = self.focus.clone();
        let settings = self.settings_snapshot(cx);

        let mut rows: Vec<AnyElement> = definitions_of(page)
            .filter(|def| def.applied && Section::for_key(def.key) == section)
            .map(|def| setting_card(def, &settings, open_dropdown, cx))
            .collect();
        if section.is_none() {
            let sections: &[Section] = match page {
                SettingPage::Appearance => &[Section::Backdrop],
                SettingPage::View => &[Section::Layout],
                SettingPage::Scroll => &[Section::Wheel, Section::Scrollbar],
                _ => &[],
            };
            for &section in sections {
                rows.push(subpage_row(section.title(), section.hint()).on_click(cx.listener(
                    move |settings, _, _, cx| {
                        settings.show_section(Some(section));
                        cx.notify();
                    },
                )).into_any_element());
            }
            if page == SettingPage::View {
                rows.push(subpage_row("滚动", "调整滚轮手感与滚动条外观").on_click(cx.listener(
                    |settings, _, _, cx| settings.set_page(SettingPage::Scroll, cx),
                )).into_any_element());
            }
            if page == SettingPage::Advanced {
                rows.push(
                    div().flex().items_center().gap_3().p(px(14.0))
                        .rounded(px(8.0)).border_1().border_color(theme::settings_card_border())
                        .bg(theme::settings_card())
                        .child(div().flex_1().text_size(px(12.0)).text_color(theme::text_secondary())
                            .child("将各分类的设置值恢复为默认值。"))
                        .child(footer_button("settings-reset", "恢复默认").on_click(cx.listener(
                            |settings, _, _, cx| settings.reset_settings(cx),
                        )))
                        .into_any_element(),
                );
            }
        }

        let title = section.map_or(page.label(), Section::title);
        let subtitle = section.map_or(page.subtitle(), Section::hint);
        let parent = if section.is_some() && page != category {
            format!("{} / {}", category.label(), page.label())
        } else {
            category.label().to_owned()
        };

        let content = div()
            .id("settings-content")
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .gap_2()
            .px(px(24.0))
            .pt(px(22.0))
            .pb(px(14.0))
            .children(can_go_back.then(|| {
                div().id("settings-back").flex().items_center().gap_1()
                    .cursor_pointer().text_size(px(12.0)).text_color(theme::accent())
                    .on_click(cx.listener(|settings, _, _, cx| settings.go_back(cx)))
                    .child(icon_font::icon("chevron-left", 14.0, theme::accent()))
                    .child(parent)
            }))
            .child(
                div()
                    .text_size(px(20.0))
                    .text_color(theme::settings_title())
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme::text_secondary())
                    .child(subtitle),
            )
            .child(
                // 行多了要能滚：固定高度下这一层是唯一可滚区域（滚轮不会穿透到列表）。
                div()
                    .id(SharedString::from(format!("settings-rows-{}-{title}", page.key())))
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt(px(12.0))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .pt(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(10.5))
                            .text_color(theme::text_tertiary())
                            .child(if can_go_back { "按 Esc 返回" } else { "按 Esc 关闭" }),
                    )
                    .child(
                        footer_button("settings-close", "关闭").on_click(cx.listener(
                            |root, _event: &ClickEvent, window, cx| {
                                root.close(window, cx);
                            },
                        )),
                    ),
            );

        div()
            .id("settings-window")
            .size_full()
            .flex()
            .font_family("Segoe UI")
            .bg(theme::settings_panel())
            .track_focus(&focus)
            .on_key_down(cx.listener(|settings, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        if settings.open_dropdown.take().is_some() {
                            cx.notify();
                        } else if settings.section.is_some() || settings.page != settings.category() {
                            settings.go_back(cx);
                        } else {
                            settings.close(window, cx);
                        }
                    }
                    "left" | "pageup" | "right" | "pagedown" => {
                        let step = if matches!(event.keystroke.key.as_str(), "left" | "pageup") {
                            -1
                        } else {
                            1
                        };
                        settings.step_page(step, cx);
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(page_column(category, cx))
            .child(content)
    }
}
