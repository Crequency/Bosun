use bosun_core::Settings;
use gpui::{Window, WindowBackgroundAppearance as Background};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
    #[default]
    Solid,
    Acrylic,
    Mica,
    Glow,
}

impl Backdrop {
    pub fn requested(settings: &Settings) -> Self {
        if !settings.bool_value("appearance.mica") {
            Self::Solid
        } else {
            match settings.text_value("appearance.backdrop").as_str() {
                "mica" => Self::Mica,
                "glow" => Self::Glow,
                _ => Self::Acrylic,
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Acrylic => "acrylic",
            Self::Mica => "mica",
            Self::Glow => "glow",
        }
    }

    pub(crate) fn strength(self, settings: &Settings) -> f32 {
        if self == Self::Solid { return 0.0; }
        if self == Self::Glow { return 1.0; }
        let profile = bosun_core::settings::backdrop_profile(self == Self::Mica, crate::theme::is_dark());
        settings.number_value(profile.strength) as f32 / 100.0
    }

    pub(crate) fn brightness(self, settings: &Settings) -> f32 {
        let profile = bosun_core::settings::backdrop_profile(false, crate::theme::is_dark());
        if self == Self::Acrylic {
            profile.brightness.map_or(0.5, |key| settings.number_value(key) as f32 / 100.0)
        } else {
            0.5
        }
    }

    pub(crate) fn apply_popup(self, window: &Window, hwnd: isize) -> Self {
        use bosun_win::mica;
        let actual = self.apply(window, hwnd);
        mica::set_border_none(hwnd);
        // 圆角外必须保留 GPUI 的覆盖率 alpha；Opaque 会把这些像素清成白色。
        if matches!(actual, Self::Glow | Self::Solid) && mica::supports_transparent_content(hwnd) {
            window.set_background_appearance(Background::Transparent);
            mica::clear_accent(hwnd);
        }
        actual
    }

    pub fn apply(self, window: &Window, hwnd: isize) -> Self {
        use bosun_win::mica;

        // Accent Policy 与 DWM 互不清除；切换时先退出旧模式。
        window.set_background_appearance(Background::Opaque);
        mica::clear_accent(hwnd);
        mica::reset(hwnd);
        match self {
            Self::Solid | Self::Glow => self,
            Self::Acrylic => {
                if mica::supports_transparent_content(hwnd) {
                    // 只向 GPUI 申请透明清屏，实际选择哪条亚克力路径交给 Windows 层。
                    window.set_background_appearance(Background::Transparent);
                    if let Some(backend) = mica::enable_acrylic(hwnd) {
                        eprintln!("[backdrop] hwnd={hwnd:#x} acrylic={backend} dwm={:?}", mica::backdrop_type(hwnd));
                        return Self::Acrylic;
                    }
                    window.set_background_appearance(Background::Opaque);
                    mica::reset(hwnd);
                }
                Self::Glow
            }
            Self::Mica if mica::enable_mica(hwnd) => {
                window.set_background_appearance(Background::MicaBackdrop);
                Self::Mica
            }
            // 不回退到亚克力，避免意外显示窗口背后的其他内容。
            Self::Mica => {
                mica::reset(hwnd);
                Self::Glow
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PopupPlan {
    material: Backdrop,
    pub focus: bool,
}

impl PopupPlan {
    pub fn new(main: Backdrop, settings: &Settings) -> Self {
        use Backdrop::*;
        let mode = settings.text_value(bosun_core::settings::MICA_MENU_FOCUS);
        let material = match (main, mode.as_str()) {
            (Glow | Solid, _) => main,
            (_, "off") => Solid,
            (Mica, "opposite") => Acrylic,
            (Acrylic, "opposite") => Mica,
            _ => main,
        };
        Self { material, focus: mode == "menu" && matches!(material, Mica | Acrylic) }
    }

    pub fn apply(self, window: &Window, popup: isize, owner: isize, dark: bool)
        -> (Backdrop, Option<bosun_win::mica::PopupMica>)
    {
        use bosun_win::mica;
        use Backdrop::*;
        mica::set_dark(popup, dark);
        if matches!(self.material, Solid | Glow) {
            return (self.material.apply_popup(window, popup), None);
        }
        if !mica::popup_materials_enabled() {
            return (Solid.apply_popup(window, popup), None);
        }
        if self.focus {
            return (self.material.apply_popup(window, popup), None);
        }
        // 非激活浮窗由独立的活动画刷合成，否则 DWM 会把云母替换成纯色。
        Solid.apply_popup(window, popup);
        if mica::supports_transparent_content(popup) {
            if let Ok(layer) = mica::PopupMica::new(owner, dark, self.material == Acrylic) {
                return (self.material, Some(layer));
            }
            if self.material == Acrylic {
                if mica::enable_popup_blur(popup) {
                    return (Acrylic, None);
                }
            }
        }
        (Glow, None)
    }
}
