use bosun_core::Settings;
use gpui::{Window, WindowBackgroundAppearance as Background};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
    #[default]
    Solid,
    Acrylic,
    Mica,
}

impl Backdrop {
    pub fn requested(settings: &Settings) -> Self {
        if !settings.bool_value("appearance.mica") {
            Self::Solid
        } else if settings.text_value("appearance.backdrop") == "mica" {
            Self::Mica
        } else {
            Self::Acrylic
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Acrylic => "acrylic",
            Self::Mica => "mica",
        }
    }

    pub(crate) fn strength(self, settings: &Settings) -> f32 {
        if self == Self::Solid { return 0.0; }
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

    pub fn apply(self, window: &Window, hwnd: isize) -> Self {
        use bosun_win::mica;

        // Accent Policy 与 DWM 互不清除；切换时先退出旧模式。
        window.set_background_appearance(Background::Opaque);
        mica::reset(hwnd);
        match self {
            Self::Solid => Self::Solid,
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
                eprintln!("[backdrop] hwnd={hwnd:#x} acrylic unavailable; using solid");
                Self::Solid
            }
            Self::Mica if mica::enable_mica(hwnd) => {
                window.set_background_appearance(Background::MicaBackdrop);
                Self::Mica
            }
            // 不回退到亚克力，避免意外显示窗口背后的其他内容。
            Self::Mica => {
                mica::reset(hwnd);
                Self::Solid
            }
        }
    }
}
