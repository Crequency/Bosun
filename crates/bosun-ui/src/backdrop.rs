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

    /// 材质是否由界面自己画（26H2 的进程内模糊壁纸）。
    ///
    /// 只在这条路径上窗口才保持不透明、由 `frost` 层铺满客户区；`dwm` 后端仍然靠系统
    /// 在窗口下面合成，界面不能自己画一层底图。
    pub fn in_process(self) -> bool {
        self != Self::Solid && bosun_win::mica::backend() == bosun_win::mica::Backend::Composition
    }

    /// 把材质落到**会自己画底图**的窗口上（主窗口、设置窗口）。
    pub fn apply_frosted(self, window: &Window, hwnd: isize) -> Self {
        self.install(window, hwnd, true)
    }

    /// 把材质落到**不画底图**的窗口上（设置页的小下拉框、菜单的纯色回退）。
    ///
    /// 26H2 上返回 `Solid`：那个窗口没有地方铺模糊壁纸，给它半透明色只会露出清屏色。
    pub fn apply(self, window: &Window, hwnd: isize) -> Self {
        self.install(window, hwnd, false)
    }

    /// 把材质落到窗口上，返回**实际**生效的材质。
    ///
    /// 两条后端按 Windows build 选（`bosun_win::mica::backend`）：
    /// - `dwm`：25H2 及更早的默认路径，`DWMWA_SYSTEMBACKDROP_TYPE` + accent 亚克力，行为不变；
    /// - `composition`：26H2 起 DWM 对 DirectComposition 客户区只画平底色。主窗口与设置窗口
    ///   改由 `frost` 层在进程内画模糊壁纸（窗口保持不透明），菜单仍走系统控制器
    ///   （`bosun-win/src/mica/popup.rs`）。
    ///
    /// 任何一步失败都退回 `Solid` 并保持窗口不透明：宁可没有材质，也不能给用户一块黑底
    /// 或者"state 说 acrylic、屏幕上是灰块"。
    fn install(self, window: &Window, hwnd: isize, frosted: bool) -> Self {
        use bosun_win::mica::{self, Backend, Material};

        // Accent Policy 与 DWM 互不清除；切换时先退出旧模式。
        window.set_background_appearance(Background::Opaque);
        mica::reset(hwnd);
        let material = match self {
            Self::Solid => return Self::Solid,
            Self::Mica => Material::Mica,
            Self::Acrylic => Material::Acrylic,
        };
        if !mica::supports_transparent_content(hwnd) {
            eprintln!("[backdrop] hwnd={hwnd:#x} {} unavailable; using solid", material.name());
            return Self::Solid;
        }
        match mica::backend() {
            Backend::Composition => {
                // 进程内绘制不需要透明清屏：底图与 tint 都画在自己的客户区里，
                // 窗口保持不透明反而避免了"内容没铺满时露出桌面"。
                if frosted && crate::frost::available() {
                    return self;
                }
                eprintln!(
                    "[backdrop] hwnd={hwnd:#x} {} in-process unavailable; using solid",
                    material.name()
                );
                Self::Solid
            }
            Backend::Dwm => match material {
                Material::Mica => {
                    if mica::enable_mica(hwnd) {
                        window.set_background_appearance(Background::MicaBackdrop);
                        Self::Mica
                    } else {
                        mica::reset(hwnd);
                        eprintln!("[backdrop] hwnd={hwnd:#x} mica unavailable; using solid");
                        Self::Solid
                    }
                }
                Material::Acrylic => {
                    // 只向 GPUI 申请透明清屏，实际选择哪条亚克力路径交给 Windows 层。
                    window.set_background_appearance(Background::Transparent);
                    if let Some(backend) = mica::enable_acrylic(hwnd) {
                        eprintln!("[backdrop] hwnd={hwnd:#x} acrylic={backend} dwm={:?}", mica::backdrop_type(hwnd));
                        return Self::Acrylic;
                    }
                    window.set_background_appearance(Background::Opaque);
                    mica::reset(hwnd);
                    eprintln!("[backdrop] hwnd={hwnd:#x} acrylic unavailable; using solid");
                    Self::Solid
                }
            },
        }
    }
}
