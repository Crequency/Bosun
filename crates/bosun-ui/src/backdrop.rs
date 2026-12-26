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

    /// 材质是否由界面自己画（26H2 的进程内模糊壁纸）。
    ///
    /// 只在这条路径上窗口才保持不透明、由 `frost` 层铺满客户区；`dwm` 后端仍然靠系统
    /// 在窗口下面合成，界面不能自己画一层底图。`Glow` 走自己的柔光纹理路径，不走 `frost`。
    pub fn in_process(self) -> bool {
        matches!(self, Self::Mica | Self::Acrylic)
            && bosun_win::mica::backend() == bosun_win::mica::Backend::Composition
    }

    /// 把材质落到**会自己画底图**的窗口上（主窗口、设置窗口）。
    pub fn apply_frosted(self, window: &Window, hwnd: isize) -> Self {
        self.install(window, hwnd, true)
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
        self.install(window, hwnd, false)
    }

    /// 把材质落到窗口上，返回**实际**生效的材质。
    ///
    /// 两条后端按 Windows build 选（`bosun_win::mica::backend`）：
    /// - `dwm`：25H2 及更早的默认路径，`DWMWA_SYSTEMBACKDROP_TYPE` + accent 亚克力，行为不变；
    /// - `composition`：26H2 起 DWM 对 DirectComposition 客户区只画平底色。主窗口与设置窗口
    ///   改由 `frost` 层在进程内画模糊壁纸（窗口保持不透明）。
    ///
    /// 任何一步失败都退回 `Glow` / `Solid` 并保持窗口不透明：宁可没有材质，也不能给用户一块黑底
    /// 或者"state 说 acrylic、屏幕上是灰块"。
    fn install(self, window: &Window, hwnd: isize, frosted: bool) -> Self {
        use bosun_win::mica::{self, Backend};

        // Accent Policy 与 DWM 互不清除；切换时先退出旧模式。
        window.set_background_appearance(Background::Opaque);
        mica::clear_accent(hwnd);
        mica::reset(hwnd);
        match self {
            Self::Solid | Self::Glow => self,
            Self::Acrylic | Self::Mica
                if mica::backend() == Backend::Composition =>
            {
                if !mica::materials_enabled() {
                    eprintln!(
                        "[backdrop] hwnd={hwnd:#x} {} disabled by system accessibility/transparency; using solid",
                        self.name()
                    );
                    return Self::Solid;
                }
                if frosted && crate::frost::available() {
                    return self;
                }
                eprintln!(
                    "[backdrop] hwnd={hwnd:#x} {} in-process unavailable; using solid",
                    self.name()
                );
                Self::Solid
            }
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
                    eprintln!("[backdrop] hwnd={hwnd:#x} acrylic unavailable; using solid");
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
        if !mica::materials_enabled() {
            return (Solid.apply_popup(window, popup), None);
        }
        if self.material.in_process() {
            // 26H2：浮窗走与主窗口同一条进程内模糊壁纸路径；保留透明清屏供圆角阴影使用。
            Solid.apply_popup(window, popup);
            if crate::frost::available() {
                return (self.material, None);
            }
            return (Glow.apply_popup(window, popup), None);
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
