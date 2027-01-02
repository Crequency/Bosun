//! 独立设置窗口，控件即时更新主窗口和持久化设置。

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, AnyWindowHandle, AppContext, Bounds, ClickEvent, Context, Entity, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, WindowBounds,
    WindowKind, WindowOptions, canvas, div, px, size,
};
use serde_json::json;

use bosun_core::settings::{
    BACKGROUND_MENU_PINS, DRIVE_MENU_PINS, ITEM_MENU_PINS, THIS_PC_MENU_PINS,
    GLOW_PRIMARY, GLOW_SECONDARY, parse_rgb,
    MICA_MENU_FOCUS, MICA_MENU_SHADOW, SettingDef, SettingKind, SettingPage, Settings, definitions_of, is_backdrop_parameter,
};

use crate::backdrop::Backdrop;
use crate::theme::MaterialSurface;
use gpui::prelude::FluentBuilder;
use crate::file_panel::address_bar::Editor;
use crate::root::RootView;
use crate::{icon_font, theme};

const COLUMN_WIDTH: f32 = 194.0;
const PAGES: [SettingPage; 8] = [
    SettingPage::Appearance,
    SettingPage::View,
    SettingPage::Sidebar,
    SettingPage::Files,
    SettingPage::Search,
    SettingPage::Downloads,
    SettingPage::Updates,
    SettingPage::Advanced,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Backdrop,
    Layout,
    Wheel,
    Scrollbar,
    MenuPins,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Backdrop => crate::tr_src!("settings", "背景材质"),
            Self::Layout => crate::tr_src!("settings", "文件列表布局"),
            Self::Wheel => crate::tr_src!("settings", "滚轮速度与动画"),
            Self::Scrollbar => crate::tr_src!("settings", "滚动条外观"),
            Self::MenuPins => crate::tr_src!("settings", "右键菜单顶部固定项"),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Backdrop => crate::tr_src!("settings", "窗口背景、浮窗材质与面板不透明度"),
            Self::Layout => crate::tr_src!("settings", "当前窗格、缩放和按文件夹记忆"),
            Self::Wheel => crate::tr_src!("settings", "单格位移、自适应速度和动画时长"),
            Self::Scrollbar => crate::tr_src!("settings", "静置透明度和淡出延迟"),
            Self::MenuPins => crate::tr_src!("settings", "分别选择各类右键菜单顶部的常用命令"),
        }
    }

    fn for_key(key: &str) -> Option<Self> {
        match key {
            "appearance.mica" | "appearance.backdrop" | MICA_MENU_FOCUS | MICA_MENU_SHADOW
                | GLOW_PRIMARY | GLOW_SECONDARY => Some(Self::Backdrop),
            key if is_backdrop_parameter(key) => Some(Self::Backdrop),
            "view.mode" | "view.folderSizes" | "view.zoomLevel" | "view.thisPcMode" | "view.rememberZoomPerFolder" => Some(Self::Layout),
            "scroll.wheelStep" | "scroll.adaptive" | "scroll.speedLow" | "scroll.speedHigh"
            | "scroll.durationSlow" | "scroll.durationFast" => Some(Self::Wheel),
            "scroll.idleOpacity" | "scroll.fadeDelay" => Some(Self::Scrollbar),
            ITEM_MENU_PINS | BACKGROUND_MENU_PINS | DRIVE_MENU_PINS | THIS_PC_MENU_PINS => Some(Self::MenuPins),
            _ => None,
        }
    }
}

/// 设置窗口的打开状态。
pub struct SettingsWindow {
    language_picker: Option<crate::language_picker::Picker>,
    main: WeakEntity<RootView>,
    caption_dark: Option<bool>,
    applied_backdrop: Option<(Backdrop, Backdrop)>,
    glow_inactive: crate::motion::Reveal,
    /// 当前分类。
    page: SettingPage,
    section: Option<Section>,
    /// 键盘落点：打开时把焦点交给它，Esc 才能进来（列表会先把 Esc 吃掉）。
    pub focus: FocusHandle,
    /// 展开中的下拉（键名）。同一时刻只允许一个，None = 都收起。
    open_dropdown: Option<&'static str>,
    dropdown_window: Option<AnyWindowHandle>,
    dropdown_generation: u64,
    value_edit: Option<(&'static str, Entity<Editor>)>,
    slider_drag: Option<(&'static SettingDef, Bounds<Pixels>)>,
    backdrop_edit_dark: Option<bool>,
}

impl SettingsWindow {
    pub fn dropdown_window_handle(&self) -> Option<AnyWindowHandle> {
        self.dropdown_window
    }

    pub fn new(main: WeakEntity<RootView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_activation(window, |settings: &mut Self, window, cx| {
            if matches!(settings.applied_backdrop, Some((_, Backdrop::Glow))) {
                cx.notify();
            }
            if !window.is_window_active() {
                settings.finish_value_edit(true, window, cx);
                settings.slider_drag = None;
            }
        }).detach();
        Self {
            main,
            language_picker: None,
            caption_dark: None,
            applied_backdrop: None,
            glow_inactive: Default::default(),
            page: SettingPage::Appearance,
            section: None,
            focus: cx.focus_handle(),
            open_dropdown: None,
            dropdown_window: None,
            dropdown_generation: 0,
            value_edit: None,
            slider_drag: None,
            backdrop_edit_dark: None,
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

    pub(crate) fn show_page(&mut self, page: SettingPage, cx: &mut Context<Self>) {
        self.close_dropdown(cx);
        self.page = page;
        self.show_section(None);
    }

    fn show_section(&mut self, section: Option<Section>) {
        self.language_picker = None;
        self.section = section;
        self.open_dropdown = None;
        self.value_edit = None;
        self.slider_drag = None;
    }

    fn settings_snapshot(&self, cx: &gpui::App) -> Settings {
        self.main
            .upgrade()
            .map(|root| root.read(cx).settings_snapshot())
            .unwrap_or_default()
    }

    fn set_setting(&self, key: &str, value: serde_json::Value, cx: &mut Context<Self>) {
        let _ = self.main.update(cx, |root, cx| {
            let applied = root.set_setting(key, value, cx);
            if applied.is_ok() && key == bosun_core::settings::DOWNLOAD_CONNECTIONS {
                let connections = root.settings().int_value(key).max(1) as usize;
                root.downloads.update(cx, |service, cx| {
                    service.set_connections(connections);
                    cx.notify();
                });
            }
            applied
        });
        cx.notify();
    }

    fn finish_value_edit(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, editor)) = self.value_edit.take() else { return };
        if commit {
            let value = editor.read(cx).committed_search_text().and_then(|text| {
                if matches!(key, GLOW_PRIMARY | GLOW_SECONDARY) {
                    parse_rgb(text).map(|_| json!(text))
                } else {
                    text.trim().parse::<i64>().ok().map(|v| json!(v))
                }
            });
            if let Some(value) = value {
                self.set_setting(key, value, cx);
            }
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn set_slider(&self, def: &SettingDef, bounds: Bounds<Pixels>, x: Pixels, cx: &mut Context<Self>) {
        let SettingKind::Number { min, max, .. } = def.kind else { return };
        if bounds.size.width <= px(0.) { return; }
        let ratio = (f64::from(x - bounds.left()) / f64::from(bounds.size.width)).clamp(0.0, 1.0);
        let value = (min + (max - min) * ratio).round() as i64;
        if self.main.upgrade().is_some_and(|root| root.read(cx).settings().int_value(def.key) != value) {
            self.set_setting(def.key, json!(value), cx);
        }
    }

    fn close_dropdown(&mut self, cx: &mut Context<Self>) {
        self.open_dropdown = None;
        self.dropdown_generation = self.dropdown_generation.wrapping_add(1);
        if let Some(handle) = self.dropdown_window.take() {
            cx.defer(move |app| {
                let _ = app.update_window(handle, |_, window, _| window.remove_window());
            });
        }
        cx.notify();
    }

    fn open_choice(
        &mut self,
        def: &'static SettingDef,
        selected: usize,
        anchor: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_open = self.open_dropdown == Some(def.key);
        self.close_dropdown(cx);
        if was_open { return; }
        let SettingKind::Choice { options, .. } = def.kind else { return };

        let display = window.display(cx);
        let origin = window.bounds().origin;
        let width = anchor.size.width.max(px(174.));
        let height = px(10. + options.len() as f32 * 30.);
        let mut position = origin + anchor.bottom_right();
        position.x -= width;
        position.y += px(4.);
        if let Some(display) = &display {
            let work = display.visible_bounds();
            position.x = position.x.clamp(work.left(), (work.right() - width).max(work.left()));
            if position.y + height > work.bottom() {
                position.y = (origin.y + anchor.top() - height - px(4.)).max(work.top());
            }
        }
        self.open_dropdown = Some(def.key);
        let owner_hwnd = bosun_win::host_window::hwnd_of(window);
        let owner = cx.entity();
        let generation = self.dropdown_generation;
        let main = self.main.clone();
        let task = cx.open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(position, size(width, height)))),
            display_id: display.map(|display| display.id()),
            titlebar: None,
            kind: WindowKind::PopUp,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        }, move |window, cx| {
            cx.new(|cx| {
                cx.observe_window_activation(window, |menu: &mut ChoicePopup, window, cx| {
                    if !window.is_window_active() { menu.dismiss(None, window, cx); }
                }).detach();
                cx.observe_release_in(&owner, window, |_, _, window, _| window.remove_window()).detach();
                if let Some(root) = main.upgrade() {
                    cx.observe(&root, |_, _, cx| cx.notify()).detach();
                }
                ChoicePopup {
                    owner_hwnd,
                    owner: owner.downgrade(),
                    main,
                    generation,
                    def,
                    selected,
                    cursor: selected,
                    focus: cx.focus_handle(),
                    backdrop: None,
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let handle = result.ok();
            let accepted = this.update(cx, |settings, cx| {
                if settings.dropdown_generation != generation || settings.open_dropdown != Some(def.key) {
                    return false;
                }
                settings.dropdown_window = handle.map(Into::into);
                if handle.is_none() { settings.open_dropdown = None; }
                cx.notify();
                true
            }).unwrap_or(false);
            if let Some(handle) = handle.filter(|_| !accepted) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }).detach();
    }

    fn set_page(&mut self, page: SettingPage, cx: &mut Context<Self>) {
        self.show_page(page, cx);
        let _ = self
            .main
            .update(cx, |root, cx| root.settings_window_page_changed(page, cx));
        cx.notify();
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        self.close_dropdown(cx);
        if self.section.is_some() {
            self.show_section(None);
            cx.notify();
        } else if self.page == SettingPage::Scroll {
            self.set_page(SettingPage::View, cx);
        }
    }

    fn reset_settings(&self, cx: &mut Context<Self>) {
        let _ = self.main.update(cx, |root, cx| {
            root.reset_settings(cx);
            let connections = root
                .settings()
                .int_value(bosun_core::settings::DOWNLOAD_CONNECTIONS)
                .max(1) as usize;
            root.downloads.update(cx, |service, cx| {
                service.set_connections(connections);
                cx.notify();
            });
        });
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
    strength: f32,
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
        .bg(theme::settings_item(strength))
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
fn stepper(def: &'static SettingDef, value: f64, strength: f32, cx: &mut Context<SettingsWindow>) -> AnyElement {
    let SettingKind::Number { step, .. } = def.kind else {
        return div().into_any_element();
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(step_button(def.key, "−", value - step, strength, cx))
        .child(
            div()
                .w(px(64.0))
                .text_center()
                .text_size(px(12.0))
                .text_color(theme::settings_value())
                .whitespace_nowrap()
                .child(SharedString::from(format_number(def, value))),
        )
        .child(step_button(def.key, "+", value + step, strength, cx))
        .into_any_element()
}

fn material_number(
    def: &'static SettingDef,
    value: f64,
    editor: Option<Entity<Editor>>,
    strength: f32,
    cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let SettingKind::Number { min, max, unit, .. } = def.kind else {
        unreachable!("material_number only renders numeric settings");
    };
    let filled = ((value - min) / (max - min)) as f32;
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let measured = bounds.clone();
    let track = div()
        .id(SharedString::from(format!("material-slider-{}", def.key)))
        .w(px(136.))
        .h(px(30.))
        .relative()
        .flex()
        .items_center()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, cx.listener(move |root, event: &gpui::MouseDownEvent, window, cx| {
            let bounds = measured.get();
            root.finish_value_edit(true, window, cx);
            root.slider_drag = Some((def, bounds));
            root.set_slider(def, bounds, event.position.x, cx);
        }))
        .child(
            div().w_full().h(px(4.)).relative().rounded_full().bg(theme::switch_off())
                .child(div().h_full().w(gpui::relative(filled)).rounded_full().bg(theme::accent()))
                .child(div().absolute().left(gpui::relative(filled)).top(px(-4.))
                    .ml(px(-6.)).size(px(12.)).rounded_full().bg(theme::accent()))
        )
        .child(canvas(move |area, _, _| bounds.set(area), |_, (), _, _| {}).absolute().inset_0());

    let field = material_field(def, (value as i64).to_string(), editor, strength, cx);
    div().flex().items_center().gap_3()
        .child(track)
        .child(field)
        .child(div().w(px(50.)).text_size(px(10.)).text_color(theme::text_secondary()).child(unit.trim()))
        .into_any_element()
}

fn material_field(
    def: &'static SettingDef, value: String, editor: Option<Entity<Editor>>,
    strength: f32, cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let color = matches!(def.kind, SettingKind::Color { .. });
    let invalid = color && editor.as_ref().is_some_and(|e| {
        e.read(cx).committed_search_text().is_some_and(|text| parse_rgb(text).is_none())
    });
    let field = div()
        .id(SharedString::from(format!("material-input-{}", def.key)))
        .w(px(if color { 92. } else { 51. })).h(px(30.)).px(px(6.))
        .flex().items_center()
        .rounded(px(4.)).border_1()
        .border_color(if invalid { theme::settings_risk() } else if editor.is_some() { theme::accent() } else { theme::settings_card_border() })
        .bg(theme::settings_item(strength))
        .text_size(px(12.))
        .text_color(theme::settings_value());
    let field = if let Some(editor) = editor {
        field.on_mouse_down_out(cx.listener(|root, _, window, cx| {
            root.finish_value_edit(true, window, cx);
        })).child(editor)
    } else {
        let initial = value.clone();
        field.cursor(gpui::CursorStyle::IBeam)
            .on_click(cx.listener(move |root, _, window, cx| {
                let focus = cx.focus_handle();
                let editor = cx.new(|_| {
                    let mut editor = Editor::text_field(focus.clone());
                    editor.set_search_text(&initial);
                    let _ = editor.search_key("a", gpui::Modifiers { control: true, ..Default::default() }, None);
                    editor
                });
                root.value_edit = Some((def.key, editor));
                window.focus(&focus, cx);
                cx.notify();
            })).child(value)
    };
    field.into_any_element()
}

fn glow_color(
    def: &'static SettingDef, value: String, default: &'static str,
    editor: Option<Entity<Editor>>, strength: f32, cx: &mut Context<SettingsWindow>,
) -> AnyElement {
    let current = parse_rgb(&value).unwrap_or_default();
    let swatches = [0x52b9ff, 0x416cf5, 0x9762ed, 0xe66ba3, 0xf6a34b, 0x40c5a2, 0x8996a9];
    div().flex().items_center().gap_2()
        .child(div().flex().items_center().gap_1().children(swatches.into_iter().map(|color| {
            div().id(SharedString::from(format!("{}-{color}", def.key)))
                .size(px(21.)).rounded_full().border_1().p(px(2.))
                .border_color(if color == current { theme::text_primary() } else { gpui::rgba(0) })
                .hover(|s| s.border_color(theme::accent())).cursor_pointer()
                .child(div().size_full().rounded_full().bg(gpui::rgb(color)))
                .on_click(cx.listener(move |root, _, _, cx| {
                    root.set_setting(def.key, json!(format!("#{color:06X}")), cx);
                }))
        })))
        .child(div().w(px(1.)).h(px(18.)).bg(theme::divider()))
        .child(div().size(px(18.)).rounded(px(4.)).bg(gpui::rgb(current))
            .border_1().border_color(theme::settings_panel_border()))
        .child(material_field(def, value, editor, strength, cx))
        .child(div().id(SharedString::from(format!("reset-{}", def.key)))
            .text_size(px(12.)).text_color(theme::accent()).cursor_pointer()
            .hover(|s| s.text_color(theme::accent_hover())).child(crate::tr_src!("settings", "恢复默认"))
            .on_click(cx.listener(move |root, _, _, cx| root.set_setting(def.key, json!(default), cx))))
        .into_any_element()
}

/// 独立的弹出窗口让 DWM 为菜单自身合成材质。
struct ChoicePopup {
    owner_hwnd: Option<isize>,
    owner: WeakEntity<SettingsWindow>,
    main: WeakEntity<RootView>,
    generation: u64,
    def: &'static SettingDef,
    selected: usize,
    cursor: usize,
    focus: FocusHandle,
    backdrop: Option<(Backdrop, Backdrop, bool)>,
}

impl ChoicePopup {
    fn dismiss(&self, value: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |owner, cx| {
            if owner.dropdown_generation == self.generation {
                owner.open_dropdown = None;
                owner.dropdown_window = None;
                if let Some(value) = value {
                    owner.set_setting(self.def.key, json!(value), cx);
                }
                cx.notify();
            }
        });
        window.remove_window();
    }
}

impl Render for ChoicePopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = self.main.upgrade();
        let source = root.as_ref().map_or(Backdrop::Solid, |root| root.read(cx).backdrop);
        let dark = theme::is_dark();
        if !self.backdrop.is_some_and(|(old, _, old_dark)| old == source && old_dark == dark) {
            if let Some(hwnd) = bosun_win::host_window::hwnd_of(window) {
                bosun_win::mica::set_dark(hwnd, dark);
                self.backdrop = Some((source, source.apply_popup(window, hwnd), dark));
            }
        }
        let actual = self.backdrop.map_or(Backdrop::Solid, |(_, actual, _)| actual);
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let SettingKind::Choice { options, labels } = self.def.kind else { unreachable!() };
        div().id("settings-choice-popup")
            .size_full().flex().flex_col().p(px(4.))
            .rounded(px(9.))
            .when(actual != Backdrop::Glow, |menu| menu.border_1().border_color(theme::settings_panel_border()))
            .font_family("Segoe UI")
            .track_focus(&self.focus)
            .when_some(root.as_ref(), |menu, root| {
                let settings = root.read(cx).settings();
                menu.material_slice(actual, theme::popup_background(actual, settings), 9., settings,
                    self.owner_hwnd.zip(bosun_win::host_window::hwnd_of(window))
                        .and_then(|(owner,popup)|bosun_win::host_window::popup_horizontal_span(owner,popup)))
            })
            .on_key_down(cx.listener(move |menu, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => menu.dismiss(None, window, cx),
                    "enter" | "space" => menu.dismiss(options.get(menu.cursor).copied(), window, cx),
                    "up" => menu.cursor = menu.cursor.saturating_sub(1),
                    "down" => menu.cursor = (menu.cursor + 1).min(options.len().saturating_sub(1)),
                    _ => return,
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .children(options.iter().enumerate().map(|(index, &option)| {
                let label = labels.get(index).copied().unwrap_or(option);
                div().id(index)
                    .h(px(30.)).px(px(8.)).gap_2()
                    .flex().items_center().rounded(px(4.))
                    .bg(if index == self.cursor { theme::row_hover_background() } else { gpui::rgba(0) })
                    .text_size(px(12.)).text_color(theme::text_primary())
                    .cursor_pointer().hover(|style| style.bg(theme::settings_page_active()))
                    .on_click(cx.listener(move |menu, _, window, cx| menu.dismiss(Some(option), window, cx)))
                    .child(div().w(px(16.)).children((index == self.selected)
                        .then(|| icon_font::icon("check", 13., theme::accent()))))
                    .child(label)
            }))
    }
}

fn combo(
    def: &'static SettingDef,
    current: String,
    open: bool,
    strength: f32,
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
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let measured = bounds.clone();
    div()
        .id(SharedString::from(format!("settings-combo-{key}")))
        .h(px(30.0))
        .relative()
        .px(px(10.0))
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(4.0))
        .bg(theme::settings_item(strength))
        .border_1()
        .border_color(theme::settings_card_border())
        .text_size(px(12.0))
        .text_color(theme::text_primary())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(move |root, _event: &ClickEvent, window, cx| {
            root.open_choice(def, index, measured.get(), window, cx);
        }))
        .child(SharedString::from(display.to_string()))
        .child(icon_font::icon(
            if open { "chevron-up" } else { "chevron-down" },
            12.0,
            theme::text_secondary(),
        ))
        .child(canvas(move |area, _, _| bounds.set(area), |_, (), _, _| {}).absolute().inset_0())
        .into_any_element()
}

fn settings_card_surface(strength: f32) -> gpui::Div {
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(8.0))
        .bg(theme::settings_item(strength))
        .border_1()
        .border_color(theme::settings_card_border())
}

/// 一项一张卡片：标题、说明与右侧控件。
fn setting_card(
    def: &'static SettingDef,
    settings: &Settings,
    open_dropdown: Option<&'static str>,
    strength: f32,
    editor: Option<Entity<Editor>>,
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
        SettingKind::Language => crate::language_picker::button(
            crate::language_picker::Target::Global, crate::i18n::global_choice(settings), cx),
        SettingKind::Color { default } => glow_color(def, text_of(settings, def.key), default, editor, strength, cx),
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
        SettingKind::Number { .. } if is_backdrop_parameter(def.key) =>
        {
            material_number(def, number_of(settings, def.key), editor, strength, cx)
        }
        SettingKind::Number { .. } => stepper(def, number_of(settings, def.key), strength, cx),
        SettingKind::Choice { .. } => {
            let current = text_of(settings, def.key);
            combo(def, current, open_dropdown == Some(def.key), strength, cx)
        }
        SettingKind::MultiChoice { .. } => {
            let selected = settings.choices_value(def.key);
            let pane_picker = def.key == bosun_core::settings::LEFT_TOOL_PANES;
            let choices = if pane_picker {
                crate::shell::left_view_choices()
            } else {
                crate::file_panel::file_menu::pin_choices(def.key)
            };
            return div()
                .id(def.key).w_full().flex_shrink_0().flex().flex_col().gap_3()
                .p(px(14.)).rounded(px(8.)).border_1().border_color(theme::settings_card_border())
                .bg(theme::settings_item(strength))
                .child(titles)
                .child(div().flex().flex_wrap().gap_2().children(choices.into_iter().map(|(key, label)| {
                    let checked = selected.iter().any(|option| option == key);
                    div().id(key).flex().items_center().gap_2().px(px(10.)).py(px(6.))
                        .rounded(px(5.)).border_1().border_color(theme::settings_card_border())
                        .bg(if checked { theme::settings_page_active() } else { theme::settings_item(strength) })
                        .cursor_pointer().text_size(px(12.)).text_color(theme::text_primary())
                        .hover(|style| style.border_color(theme::accent()))
                        .on_click(cx.listener(move |root, _, _, cx| {
                            let mut values = root.settings_snapshot(cx).choices_value(def.key);
                            if let Some(index) = values.iter().position(|option| option == key) {
                                values.remove(index);
                            } else {
                                values.push(key.to_owned());
                            }
                            root.set_setting(def.key, json!(values), cx);
                        }))
                        .child(div().size(px(15.)).flex().items_center().justify_center()
                            .when(pane_picker, |box_| box_.rounded(px(3.)).border_1()
                                .border_color(if checked { theme::accent() } else { theme::text_tertiary() }))
                            .children(checked.then(|| icon_font::icon("check", 12., theme::accent()))))
                        .child(label)
                })))
                .into_any_element();
        }
    };

    settings_card_surface(strength)
        .id(SharedString::from(format!("settings-card-{}", def.key)))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .when(matches!(def.kind, SettingKind::Color { .. }), |card| card.flex_wrap())
        .child(titles.when(matches!(def.kind, SettingKind::Color { .. }), |titles| titles.min_w(px(195.))))
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

/// 左侧分类列。
fn page_column(current: SettingPage, material: bool, cx: &mut Context<SettingsWindow>) -> AnyElement {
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
        .bg(theme::settings_column(material))
        .child(
            div()
                .px(px(20.0))
                .pb(px(10.0))
                .text_size(px(17.0))
                .text_color(theme::settings_title())
                .child(SharedString::from(crate::tr_src!("settings", "设置"))),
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
            SettingPage::Downloads => "download",
            SettingPage::Updates => "refresh",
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
                .child(SharedString::from(crate::tr_src!("settings", "设置会自动保存"))),
        )
        .into_any_element()
}

fn subpage_row(title: &'static str, hint: &'static str, strength: f32) -> gpui::Stateful<gpui::Div> {
    div().id(title)
        .w_full().flex_shrink_0().flex().items_center().gap_3()
        .px(px(14.0)).py(px(10.0)).rounded(px(8.0))
        .bg(theme::settings_item(strength)).border_1().border_color(theme::settings_card_border())
        .cursor_pointer().hover(|style| style.bg(theme::row_hover_background()))
        .child(
            div().flex_1().min_w(px(0.0)).flex().flex_col().gap_1()
                .child(div().text_size(px(13.0)).text_color(theme::settings_row_title()).child(title))
                .child(div().text_size(px(11.0)).text_color(theme::text_secondary()).child(hint)),
        )
        .child(icon_font::icon("chevron-right", 16.0, theme::text_secondary()))
}

/// 关闭为默认主按钮，恢复默认保持低强调度。
fn footer_button(id: &'static str, label: &'static str, strength: f32) -> gpui::Stateful<gpui::Div> {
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
            theme::settings_item(strength)
        })
        .text_size(px(12.0))
        .text_color(if primary {
            theme::on_accent()
        } else {
            theme::text_primary()
        })
        .cursor_pointer()
        .hover(move |style| {
            style.bg(if primary {
                theme::accent_hover()
            } else {
                theme::row_hover_background()
            })
        })
        .child(SharedString::from(label))
}

impl crate::language_picker::Host for SettingsWindow {
    fn picker(&mut self) -> &mut Option<crate::language_picker::Picker> {
        &mut self.language_picker
    }

    fn pick(&mut self, target: crate::language_picker::Target, choice: Option<crate::i18n::Locale>, cx: &mut Context<Self>) {
        if target != crate::language_picker::Target::Global { return; }
        let value = choice.map_or_else(
            || json!(bosun_core::settings::LANGUAGE_SYSTEM),
            |locale| json!(locale),
        );
        self.set_setting(bosun_core::settings::LANGUAGE, value, cx);
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (settings, backdrop) = self.main.upgrade().map(|root| {
            let root = root.read(cx);
            (root.settings_snapshot(), root.backdrop)
        }).unwrap_or_default();
        let dark = theme::is_dark();
        if let Some(hwnd) = bosun_win::host_window::hwnd_of(window) {
            let theme_changed = self.caption_dark != Some(dark);
            let backdrop_changed = self.applied_backdrop.map(|(source, _)| source) != Some(backdrop);
            if theme_changed {
                bosun_win::mica::set_dark(hwnd, dark);
                self.caption_dark = Some(dark);
            }
            if backdrop_changed {
                self.applied_backdrop = Some((backdrop, backdrop.apply_frosted(window, hwnd)));
            }
            if theme_changed || backdrop_changed {
                let opaque = matches!(self.applied_backdrop, Some((_, Backdrop::Solid | Backdrop::Glow)))
                    || self.applied_backdrop.is_some_and(|(_, actual)| actual.in_process());
                bosun_win::mica::apply_native_caption(hwnd, opaque);
            }
        }
        let actual = self.applied_backdrop.map_or(Backdrop::Solid, |(_, actual)| actual);
        let material = actual != Backdrop::Solid;
        let strength = actual.strength(&settings);
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let page = self.page;
        let category = self.category();
        let section = self.section;
        let can_go_back = page != category || section.is_some();
        let open_dropdown = self.open_dropdown;
        let focus = self.focus.clone();
        let editing_theme = self.backdrop_edit_dark;
        let profile = settings.backdrop_profile(editing_theme.unwrap_or(dark));
        let glow = Backdrop::requested(&settings) == Backdrop::Glow || backdrop == Backdrop::Glow;
        if self.value_edit.as_ref().is_some_and(|(key, _)| {
            if glow { !matches!(*key, GLOW_PRIMARY | GLOW_SECONDARY) } else { !profile.contains(key) }
        }) {
            self.finish_value_edit(false, window, cx);
        }
        if self.slider_drag.is_some_and(|(def, _)| !profile.contains(def.key)) {
            self.slider_drag = None;
        }

        let show_shadow = matches!(backdrop, Backdrop::Mica | Backdrop::Acrylic)
            && matches!(settings.text_value(MICA_MENU_FOCUS).as_str(), "window" | "opposite");
        let mut rows: Vec<AnyElement> = definitions_of(page)
            .filter(|def| def.applied && Section::for_key(def.key) == section)
            .filter(|def| profile.contains(def.key) || !is_backdrop_parameter(def.key))
            .filter(|def| match def.key {
                MICA_MENU_SHADOW => show_shadow,
                GLOW_PRIMARY | GLOW_SECONDARY => glow,
                key if is_backdrop_parameter(key) => !glow,
                _ => true,
            })
            .map(|def| {
                let editor = self.value_edit.as_ref()
                    .filter(|(key, _)| *key == def.key)
                    .map(|(_, editor)| editor.clone());
                setting_card(def, &settings, open_dropdown, strength, editor, cx)
            })
            .collect();
        if page == SettingPage::Updates {
            if let Some(main) = self.main.upgrade() {
                rows.insert(0, settings_card_surface(strength)
                    .id("settings-card-update-status")
                    .child(crate::window_page::update_card(main.read(cx), self.main.clone(), crate::window_page::UpdateSurface::Settings))
                    .into_any_element());
            }
        }
        if section == Some(Section::Backdrop) && !glow {
            let current = if dark { crate::tr_src!("settings", "当前（深色）") } else { crate::tr_src!("settings", "当前（浅色）") };
            rows.insert(if show_shadow { 4 } else { 3 }, div()
                .id("backdrop-parameter-theme")
                .flex().items_center().justify_between().flex_wrap().gap_2()
                .p(px(14.)).rounded(px(8.)).border_1().border_color(theme::settings_card_border())
                .bg(theme::settings_item(strength))
                .child(div().flex().flex_col().gap_1()
                    .child(div().text_size(px(13.)).text_color(theme::settings_row_title()).child(crate::tr_src!("settings", "参数主题")))
                    .child(div().text_size(px(11.)).text_color(theme::text_secondary())
                        .child(crate::tr_src!("settings", "可以编辑另一套参数，当前窗口主题不会改变。"))))
                .child(div().flex().gap_1().children(
                    [(None, current), (Some(true), crate::tr_src!("settings", "深色")), (Some(false), crate::tr_src!("settings", "浅色"))]
                        .into_iter().map(|(choice, label)| {
                            div().id(label).px(px(10.)).py(px(5.)).rounded(px(4.))
                                .text_size(px(12.)).text_color(theme::text_primary()).cursor_pointer()
                                .bg(if editing_theme == choice { theme::settings_page_active() } else { gpui::rgba(0) })
                                .hover(|style| style.bg(theme::row_hover_background()))
                                .on_click(cx.listener(move |root, _, window, cx| {
                                    root.finish_value_edit(true, window, cx);
                                    root.backdrop_edit_dark = choice;
                                    root.slider_drag = None;
                                    cx.notify();
                                }))
                                .child(label)
                        }),
                ))
                .into_any_element());
        }
        if section.is_none() {
            let sections: &[Section] = match page {
                SettingPage::Appearance => &[Section::Backdrop],
                SettingPage::View => &[Section::Layout],
                SettingPage::Scroll => &[Section::Wheel, Section::Scrollbar],
                SettingPage::Files => &[Section::MenuPins],
                _ => &[],
            };
            for &section in sections {
                rows.push(subpage_row(section.title(), section.hint(), strength).on_click(cx.listener(
                    move |settings, _, _, cx| {
                        settings.show_section(Some(section));
                        cx.notify();
                    },
                )).into_any_element());
            }
            if page == SettingPage::View {
                rows.push(subpage_row(crate::tr_src!("settings", "滚动"), crate::tr_src!("settings", "调整滚轮手感与滚动条外观"), strength).on_click(cx.listener(
                    |settings, _, _, cx| settings.set_page(SettingPage::Scroll, cx),
                )).into_any_element());
            }
            if page == SettingPage::Advanced {
                rows.push(
                    div().flex().items_center().gap_3().p(px(14.0))
                        .rounded(px(8.0)).border_1().border_color(theme::settings_card_border())
                        .bg(theme::settings_item(strength))
                        .child(div().flex_1().text_size(px(12.0)).text_color(theme::text_secondary())
                            .child(crate::tr_src!("settings", "将各分类的设置值恢复为默认值。")))
                        .child(footer_button("settings-reset", crate::tr_src!("settings", "恢复默认"), strength).on_click(cx.listener(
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
                            .child(if can_go_back { crate::tr_src!("settings", "按 Esc 返回") } else { crate::tr_src!("settings", "按 Esc 关闭") }),
                    )
                    .child(
                        footer_button("settings-close", crate::tr_src!("settings", "关闭"), strength).on_click(cx.listener(
                            |root, _event: &ClickEvent, window, cx| {
                                root.close(window, cx);
                            },
                        )),
                    ),
            );

        // 与主窗口同一条 26H2 路径：材质是自己画的模糊壁纸，底图和 tint 排在内容之前，
        // 页面/栏的半透明底色透出的就是它们。
        let frost_layer = if actual.in_process() { crate::frost::layer(window, 0.0) } else { None };
        let frost_tint = frost_layer.is_some().then(|| {
            div()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size_full()
                .bg(theme::frost_settings_background(actual, &settings))
        });
        let base_bg = if frost_tint.is_some() {
            gpui::rgba(0)
        } else {
            theme::settings_background(actual, &settings)
        };
        let panel = div()
            .id("settings-window")
            .size_full()
            .relative()
            .flex()
            .font_family("Segoe UI")
            .window_material(actual, base_bg, &settings, &mut self.glow_inactive, window, cx)
            .children(frost_layer)
            .children(frost_tint)
            .track_focus(&focus)
            .on_mouse_move(cx.listener(|root, event: &gpui::MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    if let Some((def, bounds)) = root.slider_drag {
                        root.set_slider(def, bounds, event.position.x, cx);
                    }
                } else {
                    root.slider_drag = None;
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|root, _, _, _| {
                root.slider_drag = None;
            }))
            .on_key_down(cx.listener(|settings, event: &KeyDownEvent, window, cx| {
                if settings.language_picker.is_some() { return; }
                if let Some((_, editor)) = settings.value_edit.clone() {
                    match event.keystroke.key.as_str() {
                        "enter" | "tab" if !editor.read(cx).has_composition() => {
                            settings.finish_value_edit(true, window, cx);
                        }
                        "escape" => settings.finish_value_edit(false, window, cx),
                        key => {
                            let handled = editor.update(cx, |editor, cx| {
                                let handled = editor.search_key(key, event.keystroke.modifiers, None).unwrap_or(false);
                                if handled {
                                    cx.notify();
                                }
                                handled
                            });
                            if !handled { return; }
                            cx.notify();
                        }
                    }
                    cx.stop_propagation();
                    return;
                }
                match event.keystroke.key.as_str() {
                    "escape" => {
                        if settings.open_dropdown.is_some() {
                            settings.close_dropdown(cx);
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
            .child(page_column(category, material, cx))
            .child(content)
            .children(self.language_picker.as_ref().map(|p| p.render(window, cx)));
        crate::motion::enter(
            panel, "settings-window-reveal", crate::motion::Pace::from_settings(&settings), 160., 0.76,
        )
    }
}
