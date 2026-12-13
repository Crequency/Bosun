//! M5a 设置窗口：**覆盖层 Dialog**（不是独立窗口）。
//!
//! 为什么是覆盖层：设置项要**实时作用到当前界面**（显示隐藏文件、侧栏宽度、滚动手感），
//! 独立窗口会多一层焦点/层级关系，主界面还会被挡在后面看不到效果。Qt 版同样是
//! 覆盖层 Dialog（见 docs/notes-interaction-audit.md §7），这里按同一套语义实现。
//!
//! 三条硬约定：
//! 1. **没有保存按钮**：每个控件改完立刻写 settings.json 并作用到界面（Qt 的 setter 落盘）。
//! 2. **点遮罩不关闭**：Qt 的 `closePolicy: Popup.CloseOnEscape` 只认 Esc；
//!    遮罩在这一版刻意不挂点击处理（任务书明确要求按 Qt 来，而不是"点外面就关"）。
//! 3. **控件与定义表一一对应**：分类、范围、单位、占位标记全部来自
//!    `bosun_core::settings::SETTING_DEFS`，这里不重复一份数值——否则界面上的
//!    "0.3–2.0" 会和真正钳制的区间各说各话。

use gpui::{
    div, px, AnyElement, ClickEvent, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use serde_json::json;

use bosun_core::settings::{
    definitions_of, SettingDef, SettingKind, SettingPage, Settings,
};

use crate::root::RootView;
use crate::{icon_font, theme};

/// 对话框宽度上限（逻辑像素）：任务书要求"宽约 720"；窗口更窄时按 −120 收缩。
const PANEL_WIDTH: f32 = 720.0;
/// 左侧分类列宽度（Qt 的 `Layout.preferredWidth: 208`）。
const COLUMN_WIDTH: f32 = 208.0;
/// 对话框高度上限（逻辑像素）与"最多占窗口高度的比例"。
const PANEL_MAX_HEIGHT: f32 = 660.0;
const PANEL_HEIGHT_RATIO: f32 = 0.8;

/// 设置窗口的打开状态。
pub struct SettingsWindow {
    /// 当前分类。
    pub page: SettingPage,
    /// 键盘落点：打开时把焦点交给它，Esc 才能进来（列表会先把 Esc 吃掉）。
    pub focus: FocusHandle,
    /// 展开中的下拉（键名）。同一时刻只允许一个，None = 都收起。
    pub open_dropdown: Option<&'static str>,
}

impl SettingsWindow {
    pub fn new(cx: &mut Context<RootView>) -> Self {
        Self {
            page: SettingPage::Appearance,
            focus: cx.focus_handle(),
            open_dropdown: None,
        }
    }

    /// 左右方向键/PageUp/PageDown 换分类（按 `SettingPage::ALL` 的顺序循环）。
    pub fn step_page(&mut self, delta: i32) {
        let all = SettingPage::ALL;
        let index = all
            .iter()
            .position(|page| *page == self.page)
            .unwrap_or(0) as i32;
        let next = (index + delta).rem_euclid(all.len() as i32) as usize;
        self.page = all[next];
        self.open_dropdown = None;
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
        SettingKind::Number {
            decimals, unit, ..
        } => {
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
fn switch(key: &'static str, checked: bool, cx: &mut Context<RootView>) -> AnyElement {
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
        .border_color(if checked { theme::accent() } else { theme::text_secondary() })
        .bg(if checked {
            theme::accent()
        } else {
            theme::switch_off()
        })
        .cursor_pointer()
        .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
            // 以**当前真值**取反：连续点两次不会被过一次状态更新打乱。
            let current = bool_of(&root.settings_snapshot(), key);
            let _ = root.set_setting(key, json!(!current), cx);
        }));
    pill = if checked {
        pill.justify_end()
    } else {
        pill.justify_start()
    };
    pill.child(
        div()
            .w(px(12.0))
            .h(px(12.0))
            .rounded_full()
            .bg(if checked { theme::sidebar_background(false) } else { theme::switch_knob() }),
    )
    .into_any_element()
}

/// 步进按钮：−/+ 各一颗，目标值直接交给 `set_clamped`（吸附 + 夹紧都在那边）。
fn step_button(key: &'static str, label: &'static str, target: f64, cx: &mut Context<RootView>) -> AnyElement {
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
        .child(icon_font::icon(if label == "+" { "add" } else { "min" }, 13.0, theme::text_primary()))
        .into_any_element()
}

/// 数值控件：− [当前值] +。
fn stepper(def: &'static SettingDef, value: f64, cx: &mut Context<RootView>) -> AnyElement {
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
    cx: &mut Context<RootView>,
) -> AnyElement {
    let SettingKind::Choice { options, labels } = def.kind else {
        return div().into_any_element();
    };
    let index = options.iter().position(|option| *option == current).unwrap_or(0);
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
            if let Some(ui) = root.settings_ui.as_mut() {
                ui.open_dropdown = if ui.open_dropdown == Some(key) {
                    None
                } else {
                    Some(key)
                };
            }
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
                        if let Some(ui) = root.settings_ui.as_mut() {
                            ui.open_dropdown = None;
                        }
                        cx.notify();
                    }))
                    .child(SharedString::from(label.to_string())),
            );
        }
        column = column.child(list);
    }
    column.into_any_element()
}

/// 一项一张卡片：标题 + 副标题（+ 风险红字 + 占位标记）+ 右侧控件。
fn setting_card(
    def: &'static SettingDef,
    settings: &Settings,
    open_dropdown: Option<&'static str>,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let mut titles = div().flex().flex_col().flex_1().min_w(px(0.0)).gap_1().child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme::settings_row_title())
                    .child(SharedString::from(def.label)),
            )
            .children(if def.applied {
                None
            } else {
                // 占位项必须**看得见**：能改但不生效，只能靠这个标记说明白。
                Some(
                    div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .bg(theme::settings_card_border())
                        .text_size(px(9.5))
                        .text_color(theme::text_tertiary())
                        .child(SharedString::from("仅保存，暂不生效")),
                )
            }),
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
fn page_column(current: SettingPage, cx: &mut Context<RootView>) -> AnyElement {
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
    for page in SettingPage::ALL {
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
                if let Some(ui) = root.settings_ui.as_mut() {
                    ui.page = page;
                    ui.open_dropdown = None;
                }
                cx.notify();
            }));
        // 选中位置的强调条：Explorer 设置里也是这一条，比整块换色更轻。
        row = row.child(
            div()
                .w(px(3.0))
                .h(px(16.0))
                .rounded(px(1.5))
                .bg(if active {
                    theme::accent()
                } else {
                    gpui::rgba(0x00000000)
                }),
        );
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
            if active { theme::accent() } else { theme::icon_color() },
        ));
        column = column.child(row.child(
            div()
                .text_size(px(12.0))
                .text_color(if active {
                    theme::settings_title()
                } else {
                    theme::text_secondary()
                })
                .child(SharedString::from(page.label())),
        ));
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
        .border_color(if primary { theme::accent() } else { theme::settings_card_border() })
        .bg(if primary { theme::accent() } else { theme::settings_card() })
        .text_size(px(12.0))
        .text_color(if primary { theme::sidebar_background(false) } else { theme::text_primary() })
        .cursor_pointer()
        .hover(move |style| style.bg(if primary { gpui::rgb(0x88dbff) } else { theme::row_hover_background() }))
        .child(SharedString::from(label))
}

/// 画整个对话框。`width`/`height` 是窗口的逻辑尺寸（决定"最多 80% 高"）。
pub fn render(
    root: &mut RootView,
    width: f32,
    height: f32,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Some(ui) = root.settings_ui.as_ref() else {
        return div().into_any_element();
    };
    let page = ui.page;
    let open_dropdown = ui.open_dropdown;
    let focus = ui.focus.clone();
    let settings = root.settings_snapshot();

    let card_width = (width - 120.0).clamp(420.0, PANEL_WIDTH);
    let card_height = (height * PANEL_HEIGHT_RATIO)
        .min(PANEL_MAX_HEIGHT)
        .min(height - 40.0)
        .max(280.0);

    let rows: Vec<AnyElement> = definitions_of(page)
        .map(|def| setting_card(def, &settings, open_dropdown, cx))
        .collect();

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
        .child(
            div()
                .text_size(px(20.0))
                .text_color(theme::settings_title())
                .child(SharedString::from(page.label())),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme::text_secondary())
                .child(SharedString::from(page.subtitle())),
        )
        .child(
            // 行多了要能滚：固定高度下这一层是唯一可滚区域（滚轮不会穿透到列表）。
            div()
                .id("settings-rows")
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
                    footer_button("settings-reset", "恢复默认").on_click(cx.listener(
                        |root, _event: &ClickEvent, _window, cx| {
                            root.reset_settings(cx);
                        },
                    )),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .justify_center()
                        .text_size(px(10.5))
                        .text_color(theme::text_tertiary())
                        .child(SharedString::from("按 Esc 关闭")),
                )
                .child(
                    footer_button("settings-close", "关闭").on_click(cx.listener(
                        |root, _event: &ClickEvent, window, cx| {
                            root.close_settings(window, cx);
                        },
                    )),
                ),
        );

    div()
        .id("settings-backdrop")
        .occlude()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::settings_backdrop())
        // 遮罩**不挂点击处理**：Qt 只允许 Esc 关闭（点外面不关）。
        // 主界面仍能在遮罩下看到（半透明），这才是"实时看效果"的前提。
        .child(
            div()
                .id("settings-card")
                .w(px(card_width))
                .h(px(card_height))
                .flex()
                .flex_row()
                .rounded(px(8.0))
                .bg(theme::settings_panel())
                .border_1()
                .border_color(theme::settings_panel_border())
                .overflow_hidden()
                .track_focus(&focus)
                .on_key_down(cx.listener(
                    |root, event: &KeyDownEvent, window, cx| {
                        // 对话框有焦点时键盘先归它：否则 Esc 会被文件列表当"取消"吃掉。
                        if key_down(root, &event.keystroke.key, window, cx) {
                            cx.stop_propagation();
                        }
                    },
                ))
                .child(page_column(page, cx))
                .child(content),
        )
        .into_any_element()
}

/// 对话框的键盘处理：Esc 关闭、←/→ 换分类。返回是否消费。
pub fn key_down(
    root: &mut RootView,
    raw_key: &str,
    window: &mut Window,
    cx: &mut Context<RootView>,
) -> bool {
    let key = raw_key.to_ascii_lowercase();
    // 下拉展开时 Esc 先收起下拉（与系统菜单同一层语义），再按一次才关窗口。
    if key == "escape" && root.settings_ui.as_ref().is_some_and(|ui| ui.open_dropdown.is_some()) {
        if let Some(ui) = root.settings_ui.as_mut() {
            ui.open_dropdown = None;
        }
        cx.notify();
        return true;
    }
    match key.as_str() {
        "escape" => {
            root.close_settings(window, cx);
            true
        }
        // 上下键留给未来的行内焦点；现在只接管左右（分类）。
        "left" | "pageup" => {
            if let Some(ui) = root.settings_ui.as_mut() {
                ui.step_page(-1);
            }
            cx.notify();
            true
        }
        "right" | "pagedown" => {
            if let Some(ui) = root.settings_ui.as_mut() {
                ui.step_page(1);
            }
            cx.notify();
            true
        }
        _ => false,
    }
}
