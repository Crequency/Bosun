//! 颜色与尺寸常量。
//!
//! 深色外壳、内容面和浮层分级，控件与预览共用同一种浅蓝强调色。
//!
//! P3 起有一类数值**不在本文件定义**：caption 按钮 46×48、标题栏 48、缩放边框 8 DIP。
//! 它们的命中判定在 `bosun_win::window_chrome`（窗口过程在那边），如果这里再抄一份，
//! "画出来的按钮"和"点得到的按钮"迟早错位。所以这里只做转发。

use gpui::{px, rgb, rgba, Pixels, Rgba};
use std::sync::atomic::{AtomicBool, Ordering};

static DARK: AtomicBool = AtomicBool::new(true);

use crate::backdrop::Backdrop;

// Hover 样式由 GPUI 在布局之后求值。保留当前工作区实际生效的材质，
// 让独立渲染的编辑器和行组件也能使用相同的色阶。
thread_local! {
    static CONTROLS: std::cell::Cell<(Backdrop, f32, [u32; 2])> =
        const { std::cell::Cell::new((Backdrop::Solid, 1., [0; 2])) };
}

pub(crate) fn sync_controls(material: Backdrop, settings: &bosun_core::Settings, active: bool) {
    let contrast = match material {
        Backdrop::Acrylic => 1.1 + (surface_alpha() - 0.35) * 0.5,
        Backdrop::Mica => 1.05,
        Backdrop::Glow => 1.,
        Backdrop::Solid => 1.,
    };
    CONTROLS.set((material, if active { contrast } else { contrast * 0.88 }, settings.glow_colors()));
}

fn layer(solid: Rgba, color: u32, opacity: f32) -> Rgba {
    let (material, strength, _) = CONTROLS.get();
    if material == Backdrop::Solid { solid } else { translucent(color, opacity * strength) }
}

fn neutral(solid: Rgba, opacity: f32) -> Rgba {
    layer(solid, tone(0xffffff, 0x152e48), opacity)
}

pub fn field(focused: bool) -> Rgba {
    layer(rgb(tone(0x303030, 0xfcfcfd)), 0xffffff,
        match (is_dark(), focused) {
            (true, false) => 0.067, (true, true) => 0.11,
            (false, false) => 0.49, (false, true) => 0.72,
        })
}

pub fn pressed() -> Rgba {
    neutral(header_control_background(), 0.052)
}

pub fn is_dark() -> bool { DARK.load(Ordering::Relaxed) }

pub(crate) fn set_dark(dark: bool) { DARK.store(dark, Ordering::Relaxed); }

fn tone(dark: u32, light: u32) -> u32 {
    if is_dark() { dark } else { light }
}

pub(crate) fn resolve_dark(override_dark: Option<bool>, system: gpui::WindowAppearance) -> bool {
    override_dark.unwrap_or(matches!(system, gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark))
}


/// 标题栏高度（逻辑像素）。旧线 QML 的 captionRow 也是 48。
pub const TITLEBAR_HEIGHT: f32 = bosun_win::window_chrome::TITLEBAR_HEIGHT_DIP;
/// 标题栏按钮宽度：48 高配 46 宽，和 Win11 原生 caption 按钮的比例一致。
pub const CAPTION_BUTTON_WIDTH: f32 = bosun_win::window_chrome::CAPTION_BUTTON_WIDTH_DIP;
/// 窗口四边缩放热区（DIP）：命中在 `bosun_win::window_chrome`，这里只给界面/探针引用。
pub const RESIZE_BORDER_DIP: f32 = bosun_win::window_chrome::RESIZE_BORDER_DIP;
/// caption 悬停采样间隔（毫秒）：NC 区收不到 enter/leave，只能轮询。
pub const CAPTION_POLL_MS: u64 = bosun_win::window_chrome::CAPTION_POLL_MS;
/// 关闭过渡时长（毫秒）：Qt 的 130ms 淡出。
pub const CLOSE_FADE_MS: f32 = 130.0;

// ---- P3 侧栏语义（Qt RightSidebar.qml 的进退场规则） ----

/// 右侧工具图标栏宽度（DIP）。**常驻**：收起只收内容区，图标本身就是开关。
pub const SHELL_RAIL_WIDTH: f32 = 36.0;
/// 右栏内容宽下限（DIP）。再窄预览区什么都放不下。
pub const RIGHT_CONTENT_MIN: f32 = 150.0;
/// 右栏内容宽上限（DIP）：窗宽 60% 与 720 取小。
pub const RIGHT_CONTENT_MAX: f32 = 720.0;
/// 右栏内容宽占窗宽的比重上限。
pub const RIGHT_CONTENT_MAX_RATIO: f32 = 0.6;
/// 首帧布局完成后多久才允许把侧栏宽度写回会话（毫秒）。
/// Qt 踩过的坑：首帧布局把 minimumWidth 当用户拖动结果写盘，从此锁死在最窄。
pub const SHELL_WIDTH_GATE_MS: u64 = 700;
/// 拖动分隔条停手多久才落盘（毫秒）。拖动中每帧只改内存。
pub const SHELL_WIDTH_COMMIT_MS: u64 = 400;
/// 状态栏高度。
pub const STATUS_BAR_HEIGHT: f32 = 30.0;
/// 文件面板顶部工具条（路径 + 过滤框）。
pub const TOOLBAR_HEIGHT: f32 = 44.0;
/// 详情视图的列标题行。
pub const HEADER_HEIGHT: f32 = 30.0;
/// 固定行高。旧线是 30；M1 的验收要求 24–28，取 28 兼顾可读性与一屏行数。
pub const ROW_HEIGHT: f32 = 28.0;
/// 网格六档缩放（Qt `zoomStep` 的 5..0 档）：单元格宽 / 图标边长一一对应。
/// 栅格几何全部由 `icon_cell_height` 推出来，档位之外没有第二份尺寸真值。
pub const ZOOM_CELL_WIDTHS: [f32; 6] = [72.0, 96.0, 116.0, 140.0, 168.0, 200.0];
pub const ZOOM_ICON_SIZES: [f32; 6] = [32.0, 40.0, 48.0, 60.0, 72.0, 88.0];
/// 档位范围：0..5 是网格，−1 是列表（详细信息），−2 是双栏。
///
/// 三档语义的**顺序**就是 Qt 的（网格最小档再缩进列表，列表再缩进双栏），
/// 所以缩放/方向键只认整数加减，不需要额外的映射表。
pub const ZOOM_MIN: i32 = -2;
pub const ZOOM_MAX: i32 = 5;
/// Ctrl+0 的复位档（任务书指定；Qt 的 `resetZoom` 是 5，这里按本轮规格取 3）。
pub const ZOOM_RESET: i32 = 3;
/// 新窗格落在大图标视图时的默认档（档 3 = 140 宽 / 60 图标 / 128 高）。
pub const ZOOM_DEFAULT: i32 = 3;

/// 网格档位夹紧。负档只认 −1（列表）与 −2（双栏），网格档夹到 0..5。
pub fn clamp_zoom(level: i32) -> i32 {
    level.clamp(ZOOM_MIN, ZOOM_MAX)
}

/// 某个档位的网格几何：(单元宽, 图标边长, 单元高)。
///
/// 负档（列表/双栏）也返回一组值：`state.gridCell` 与"从列表放大回网格"都要用它，
/// 而 Qt 的 `gridLevel` 在负档下同样夹到 0..5，两边口径一致。
pub fn zoom_geometry(level: i32) -> (f32, f32, f32) {
    let index = clamp_zoom(level).clamp(0, ZOOM_MAX) as usize;
    let width = ZOOM_CELL_WIDTHS[index];
    let icon = ZOOM_ICON_SIZES[index];
    (width, icon, icon_cell_height(width, icon))
}

/// 双栏档（档 −2）的几何：Qt 的 `twoColGrid` 是 cellHeight = 34 的横排行，
/// 列宽 = 窗格宽 / 2，图标 18 —— 它不是"大图标格缩小"，所以行高不走 icon_cell_height。
pub const TWO_COLUMN_ROW_HEIGHT: f32 = 34.0;
pub const TWO_COLUMN_ICON_SIZE: f32 = 18.0;

// ---- P2 滚动系统（数值全部来自 Qt SmoothScrollBar.qml / settings.json 默认值） ----

/// 滚动条轨道宽（透明，只负责命中与留白）。
pub const SCROLL_TRACK_WIDTH: f32 = 8.0;
/// 滑块厚度。
pub const SCROLL_HANDLE_THICKNESS: f32 = 6.0;
/// 滑块最短高度：内容再多也得点得中。
pub const SCROLL_MIN_HANDLE_HEIGHT: f32 = 24.0;
/// 轨道上下留白，避免滑块顶到窗格边缘。
pub const SCROLL_TRACK_PADDING: f32 = 2.0;
/// 静置透明度。**刻意不归零**（设计意图 #8）：彻底隐藏会让用户不知道这里能滚。
pub const SCROLL_IDLE_OPACITY: f32 = 0.35;
/// 活跃透明度。
pub const SCROLL_ACTIVE_OPACITY: f32 = 1.0;
/// 停手多久淡回静置（毫秒）。
pub const SCROLL_FADE_DELAY_MS: u64 = 1200;
/// 透明度过渡时长（Qt 的 Behavior on opacity: 160ms OutCubic）。
pub const SCROLL_FADE_MS: f32 = 160.0;
/// 滑块颜色：静置 / 悬停或拖动。
pub fn scroll_handle() -> Rgba {
    rgb(tone(0x9aa0a6, 0x73777a))
}
pub fn scroll_handle_active() -> Rgba {
    rgb(tone(0xc8ccd0, 0x51555a))
}

/// 滚轮一格（angleDelta=120）折算的基准像素：120 × 0.7 = 84。
///
/// 速度自适应只改"倍数与时长"，这个基准是全程不变的锚点——
/// 验收脚本断言的也是它（`state.wheelStepPx`）。
pub const WHEEL_STEP: f32 = 0.7;
pub const WHEEL_NOTCH_PX: f32 = 120.0 * WHEEL_STEP;
/// GPUI 的 Windows 后端把滚轮刻度换算成 `ScrollDelta::Lines`，行数是系统设置
/// （SPI_GETWHEELSCROLLLINES，默认 3）。要还原 Qt 的 angleDelta 只能按这个默认值反算：
/// lines / 3 × 120 才是刻度。系统改过行数时一格会偏离 84px —— 这是 GPUI 不给原始
/// angleDelta 造成的接口损耗，调大/调小靠 settings 那条路在本轮范围外。
pub const WHEEL_LINES_PER_NOTCH: f32 = 3.0;
/// 触控板 pixelDelta 的像素换算系数（pixelDelta 本身就是像素）。
pub const WHEEL_PIXEL_STEP: f32 = 1.0;
/// 速度 EMA 的时间常数（ms）：指数形式保证不同采样间隔下时间常数一致。
pub const WHEEL_SPEED_TAU_MS: f32 = 80.0;
/// 相邻事件间隔超过它就算新手势，速度归零（ms）。
pub const WHEEL_SPEED_RESET_GAP_MS: f32 = 200.0;
/// 速度归一化区间（px/ms）。
pub const WHEEL_SPEED_LOW: f32 = 0.5;
pub const WHEEL_SPEED_HIGH: f32 = 2.5;
/// 每格位移倍率区间。
pub const WHEEL_GAIN_MIN: f32 = 1.0;
pub const WHEEL_GAIN_MAX: f32 = 3.0;
/// 平滑滚动动画时长区间（ms）。
pub const SCROLL_DURATION_SLOW_MS: f32 = 200.0;
pub const SCROLL_DURATION_FAST_MS: f32 = 90.0;
/// 翻页位移：至少 40，否则视口 = 0 时不翻。
pub const SCROLL_PAGE_FRACTION: f32 = 0.9;
pub const SCROLL_PAGE_MIN: f32 = 40.0;
/// 选中行左侧强调条宽度（与 Qt 版一致）。
pub const ACCENT_BAR_WIDTH: f32 = 3.0;
/// 行首 gutter：Qt 的 `pane.gutter = 28`。
///
/// 它**不参与行的点击/悬停命中**——Qt 的行 MouseArea 从 `leftMargin: pane.gutter` 起，
/// 所以左边缘任何高度上都是空白区，可以从最左缘起手框选，不会先选中那一行。
pub const GUTTER_WIDTH: f32 = 28.0;
/// 页签栏高度（每个窗格一条）。
pub const TAB_BAR_HEIGHT: f32 = 38.0;
/// 侧栏/下栏的标题栏高度。
pub const SHELL_HEADER_HEIGHT: f32 = 36.0;

pub fn titlebar_height() -> Pixels {
    px(TITLEBAR_HEIGHT)
}

pub fn caption_button_width() -> Pixels {
    px(CAPTION_BUTTON_WIDTH)
}

pub fn status_bar_height() -> Pixels {
    px(STATUS_BAR_HEIGHT)
}

pub fn toolbar_height() -> Pixels {
    px(TOOLBAR_HEIGHT)
}

pub fn header_height() -> Pixels {
    px(HEADER_HEIGHT)
}

pub fn row_height() -> Pixels {
    px(ROW_HEIGHT)
}

pub fn icon_cell_width() -> Pixels {
    px(ZOOM_CELL_WIDTHS[ZOOM_DEFAULT as usize])
}

/// 网格单元高度，与 Qt 的 cellHeight = max(cellWidth - 12, iconSize + 38) 同一条公式。
///
/// 38 的来源是 Qt 的文本块固定 30（防同排跳动）+ 上下各 4 的留白。列宽跟着档位走，
/// 所以高度必须由**档位列宽**现算，不能写死一个数——否则窄档里会露出半行、宽档里白费 20 DIP。
pub fn icon_cell_height(cell_width: f32, icon_size: f32) -> f32 {
    (cell_width - 12.0).max(icon_size + 38.0)
}

pub fn gutter_width() -> Pixels {
    px(GUTTER_WIDTH)
}

pub fn accent_bar_width() -> Pixels {
    px(ACCENT_BAR_WIDTH)
}

pub fn tab_bar_height() -> Pixels {
    px(TAB_BAR_HEIGHT)
}

pub fn shell_header_height() -> Pixels {
    px(SHELL_HEADER_HEIGHT)
}

/// 当前生效的面板基准不透明度，包含用户设置的偏移。
pub fn surface_alpha() -> f32 {
    bosun_win::wallpaper::surface_alpha()
}

/// 写入调整后的不透明度（界面与 state 都读同一个值）。
pub fn set_surface_alpha(value: f32) {
    bosun_win::wallpaper::set_surface_alpha(value);
}

/// 不透明底色（0xRRGGBB）+ 运行时 alpha → 半透明色。
///
/// 早先这些底色是 `rgba(0x1b1b1bcc)` 这样的字面量。P3 起 alpha 是变量
/// （壁纸越亮，面板越不透明），所以必须现算——写死任何一个字节
/// 都等于把"按壁纸亮度调透明度"这条设计废掉。
fn translucent(hex: u32, alpha: f32) -> Rgba {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    rgba((hex << 8) | alpha)
}

// Mica 的亮度会随壁纸变化。保持基底透明，内容层比导航更实，浮层隔绝底下的文字。
fn surface(mica: bool, color: u32, opacity: f32) -> Rgba {
    if mica {
        translucent(color, surface_alpha() + opacity)
    } else {
        rgb(color)
    }
}

fn backdrop_overlay(color: u32, opacity: f32, strength: f32) -> Rgba {
    // 只调整透过应用底色的比例，系统仍决定实际的模糊和材质采样。
    translucent(color, 1.0 - (1.0 - opacity) * strength)
}

// Combine the brightness tint with the existing overlay before DWM composites it.
fn acrylic_brightness(base: Rgba, brightness: f32) -> Rgba {
    let offset = brightness - 0.5;
    let shade = if offset < 0.0 { 0.0 } else { 1.0 };
    let opacity = offset.abs() * 0.36;
    let a = base.a * (1.0 - opacity) + opacity;
    if a == 0.0 {
        return base;
    }
    let contribution = opacity / a;
    Rgba {
        r: base.r + (shade - base.r) * contribution,
        g: base.g + (shade - base.g) * contribution,
        b: base.b + (shade - base.b) * contribution,
        a,
    }
}

fn material_overlay(
    material: crate::backdrop::Backdrop,
    settings: &bosun_core::Settings,
    color: u32,
    opacity: f32,
) -> Rgba {
    let base = backdrop_overlay(color, opacity, material.strength(settings));
    if material == crate::backdrop::Backdrop::Acrylic {
        acrylic_brightness(base, material.brightness(settings))
    } else {
        base
    }
}

// 纹理按主题复用。光晕覆盖整个窗口，圆角则交给 GPU 在目标分辨率下采样，
// 避免尺寸或 DPI 改变时拉伸已经栅格化的圆弧。
fn glow_texture(dark: bool, colors: [u32; 2]) -> std::sync::Arc<gpui::RenderImage> {
    use std::{cell::RefCell, sync::Arc};
    // 每个主题只保留最近使用的一组颜色，避免连续试色时积累纹理。
    type Cached = Option<([u32; 2], Arc<gpui::RenderImage>)>;
    thread_local! {
        static MAPS: RefCell<[Cached; 2]> = const { RefCell::new([None, None]) };
    }
    MAPS.with_borrow_mut(|maps| {
        let slot = &mut maps[dark as usize];
        if let Some((_, texture)) = slot.as_ref().filter(|(palette, _)| *palette == colors) {
            return texture.clone();
        }
        let base = if dark { [26., 29., 35.] } else { [247., 248., 251.] };
        // 色值作为光源而非底色，在极亮、极暗的自选色下也保持文字对比度。
        let [primary, secondary] = colors.map(|color| {
            let rgb = rgb(color);
            [rgb.r, rgb.g, rgb.b].map(|c| if dark { c * 34. } else { (c - 1.) * 36. })
        });
        let mut seed = 0x7241_50a3u32;
        let pixels = image::RgbaImage::from_fn(768, 512, |x, y| {
            let u = x as f32 / 768.;
            let v = y as f32 / 512.;
            let bloom = |x: f32, y: f32| (1. - x*x - y*y).max(0.).powi(3);
            let weights = [
                bloom((u - 0.14) / 0.83, (v + 0.06) / 1.14),
                bloom((u - 0.87) / 0.71, (v - 0.29) / 0.96),
                bloom((u - 0.56) / 0.73, (v - 1.04) / 0.82),
                bloom((u + 0.08) / 0.62, (v - 0.97) / 0.82),
            ];
            // 各通道共享微小抖动，打散低对比度渐变的色带，不引入彩噪或帧间闪动。
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let grain = (seed >> 24) as f32 / 85. - 1.5;
            let channel = |i: usize| {
                let c = base[i] + primary[i] * (weights[0] + 0.60 * weights[2])
                    + secondary[i] * (weights[1] + 0.48 * weights[3]);
                (c + grain).round() as u8
            };
            image::Rgba([channel(2), channel(1), channel(0), 255])
        });
        let texture = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(pixels)]));
        *slot = Some((colors, texture.clone()));
        texture
    })
}

// 菜单越出主窗体时延续最外侧的纹理列，避免透明缺口或挪动窗内的光斑。
fn glow_strip(
    source: std::sync::Arc<gpui::RenderImage>, (left, right): (f32, f32),
) -> std::sync::Arc<gpui::RenderImage> {
    use std::{cell::RefCell, sync::Arc};
    type Strip = (Arc<gpui::RenderImage>, i32, i32, Arc<gpui::RenderImage>);
    thread_local! {
        static LAST: RefCell<Option<Strip>> = const { RefCell::new(None) };
    }
    let size = source.size(0);
    let width = size.width.0;
    let start = (left * width as f32).round() as i32;
    let span = ((right * width as f32).round() as i32 - start).max(1);
    let len = span.min(width * 2) as u32;
    LAST.with_borrow_mut(|last| {
        if let Some((image, x, w, strip)) = last.as_ref() {
            if Arc::ptr_eq(image, &source) && *x == start && *w == span {
                return strip.clone();
            }
        }
        let Some(bytes) = source.as_bytes(0) else {
            // 纹理没有 CPU 帧时退回原图，至少不会因为一张过期/异常纹理中断渲染。
            return source;
        };
        let pixels = image::RgbaImage::from_fn(len, size.height.0 as u32, |x, y| {
            let column = (start + (x as i64 * span as i64 / len as i64) as i32).clamp(0, width - 1);
            let i = (y as usize * width as usize + column as usize) * 4;
            image::Rgba([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
        });
        let strip = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(pixels)]));
        *last = Some((source, start, span, strip.clone()));
        strip
    })
}

fn glow_image_bounds(mut bounds: gpui::Bounds<Pixels>, left: f32, right: f32) -> gpui::Bounds<Pixels> {
    bounds.size.width = bounds.size.width / (right - left);
    bounds.origin.x -= bounds.size.width * left;
    bounds
}

#[cfg(test)]
#[test]
fn menu_glow_tracks_owner_columns() {
    use gpui::{point, size, Bounds};
    for scale in [1., 1.25, 1.5, 2.] {
        let menu = Bounds::new(point(px(0.), px(3.)), size(px(320. * scale), px(450.)));
        let image = glow_image_bounds(menu, 0.5, 0.75);
        assert_eq!(image.origin, point(px(-640. * scale), px(3.)));
        assert_eq!(image.size, size(px(1280. * scale), px(450.)));
    }
    let pixels = image::RgbaImage::from_fn(4, 1, |x, _| image::Rgba([x as u8, 0, 0, 255]));
    let texture = std::sync::Arc::new(gpui::RenderImage::new(vec![image::Frame::new(pixels)]));
    for (span, expected) in [((-0.25, 0.5), [0, 0, 1]), ((0.5, 1.25), [2, 3, 3])] {
        let strip = glow_strip(texture.clone(), span);
        let columns: Vec<_> = strip.as_bytes(0).unwrap().iter().step_by(4).copied().collect();
        assert_eq!(columns, expected);
    }
}

pub(crate) trait MaterialSurface: gpui::Styled + gpui::ParentElement + Sized {
    // 同一 HWND 内的浮层要遮住下方文字；柔光直接取主窗口纹理对应区域。
    fn floating_surface(self, radius: f32) -> Self {
        use gpui::Styled;
        let (material, _, colors) = CONTROLS.get();
        if material != Backdrop::Glow { return self.bg(palette_card()); }
        let texture = glow_texture(is_dark(), colors);
        self.child(gpui::canvas(|_,_,_| (), move |bounds, _, window, _| {
            let viewport = gpui::Bounds::new(gpui::Point::default(), window.viewport_size());
            let _ = window.paint_image(bounds, viewport, px(radius).into(), texture, 0, false);
        }).absolute().inset_0())
    }
    fn tooltip_surface(self, radius: f32) -> Self {
        if CONTROLS.get().0 == Backdrop::Glow {
            self.floating_surface(radius)
        } else {
            self.bg(palette_card().alpha(1.))
        }
    }

    // 只对独立工作窗口跟踪激活状态。右键菜单、哈希浮窗本身可以不激活，
    // 不能把它们的 WS_EX_NOACTIVATE 当成用户已经切走。
    fn window_material(
        self, material: crate::backdrop::Backdrop, base: Rgba, settings: &bosun_core::Settings,
        inactive: &mut crate::motion::Reveal, window: &gpui::Window, cx: &gpui::App,
    ) -> Self {
        use crate::motion::Pace;
        use gpui::Styled;
        if material != crate::backdrop::Backdrop::Glow {
            *inactive = Default::default();
            return self.bg(base);
        }
        let pace = if cx.reduce_motion() { Pace::Off } else { Pace::from_settings(settings) };
        inactive.update(!window.is_window_active(), pace, std::time::Instant::now(), window);
        let surface = self.material_surface(material, base, 0., settings);
        if inactive.value <= 0. {
            return surface;
        }
        // 在材质与内容之间混入中性底色，保留少量原色。过渡只改变混合量，
        // 不重新生成纹理，也不改变文字、图标或选中项的不透明度。
        let tint = translucent(tone(0x161719, 0xdadce0), 0.80 * inactive.value);
        surface.child(gpui::div().absolute().inset_0().bg(tint))
    }

    fn material_surface(self, material: crate::backdrop::Backdrop, base: Rgba, radius: f32, settings: &bosun_core::Settings) -> Self {
        self.material_slice(material, base, radius, settings, None)
    }

    fn material_slice(self, material: crate::backdrop::Backdrop, base: Rgba, radius: f32, settings: &bosun_core::Settings, span: Option<(f32, f32)>) -> Self {
        use gpui::Styled;
        if material != crate::backdrop::Backdrop::Glow {
            return self.bg(base);
        }
        let texture = glow_texture(is_dark(), settings.glow_colors());
        // 窗内直接裁切同一张 GPU 纹理；仅越界时需要补齐两侧像素。
        let (texture, span) = match span {
            Some((left, right)) if left < 0. || right > 1. => (glow_strip(texture, (left, right)), None),
            _ => (texture, span),
        };
        self.relative().child(gpui::canvas(|_, _, _| (), move |bounds, _, window, _| {
            let image = span.map_or(bounds, |(left, right)| glow_image_bounds(bounds, left, right));
            let _ = window.paint_image(bounds, image, px(radius).into(), texture, 0, false);
        }).absolute().inset_0())
    }
}

impl<T: gpui::Styled + gpui::ParentElement> MaterialSurface for T {}

pub fn window_background(material: crate::backdrop::Backdrop, settings: &bosun_core::Settings) -> Rgba {
    use crate::backdrop::Backdrop;
    if material == Backdrop::Solid { return rgb(tone(0x191919, 0xf1f3f5)); }
    // Desktop Acrylic 可以采到很亮的窗口；深色外壳铺一层深色底，保留轮廓与模糊。
    let opacity = if material == Backdrop::Acrylic && is_dark() {
        0.34 + surface_alpha() * 0.42
    } else {
        surface_alpha() * 0.45
    };
    material_overlay(material, settings, tone(0x202020, 0xf6f8fb), opacity)
}

/// 26H2 进程内模式（`frost`）的窗口底色。
///
/// 与 `window_background` 同一个颜色，只把不透明度再压一档。原因：DWM 的系统材质本身
/// 已经把壁纸重度模糊、去饱和并压平，面板色只是叠在"已经很淡的材质"上；进程内方案
/// 直接采原始壁纸，若沿用同一份 alpha，花色壁纸会直接顶掉正文对比度——26H2 实测：
/// 浅色云母下左侧导航的 `text_secondary` 几乎看不清。
///
/// `keep` 是**材质愿意露出的壁纸比例**：云母（系统的"透出壁纸"更收敛）留 25%，
/// 亚克力留 62%（用户设置里的强度越高，这个比例越接近它的上限）。这是观感参数，
/// 不是物理量——系统材质没有可移植的公式，数值按 26H2 实机截图定。
pub fn frost_window_background(material: crate::backdrop::Backdrop, settings: &bosun_core::Settings) -> Rgba {
    frost_veil(window_background(material, settings), material)
}

/// 设置窗口的进程内底色，理由同上。
pub fn frost_settings_background(material: crate::backdrop::Backdrop, settings: &bosun_core::Settings) -> Rgba {
    frost_veil(settings_background(material, settings), material)
}

/// 菜单的进程内底色，理由同上：菜单字号小、行密，比窗口更需要保证对比度。
pub fn frost_popup_background(material: crate::backdrop::Backdrop, settings: &bosun_core::Settings) -> Rgba {
    frost_veil(popup_background(material, settings), material)
}

fn frost_veil(base: Rgba, material: crate::backdrop::Backdrop) -> Rgba {
    let keep = if material == crate::backdrop::Backdrop::Acrylic { 0.62 } else { 0.25 };
    Rgba { a: 1.0 - (1.0 - base.a) * keep, ..base }
}

pub fn panel_background(mica: bool) -> Rgba {
    if mica { rgba(0) } else { rgb(tone(0x202020, 0xffffff)) }
}

pub fn chrome_background(mica: bool) -> Rgba {
    surface(mica, tone(0x252525, 0xf5f7fa), 0.26)
}

pub fn sidebar_background(mica: bool) -> Rgba {
    if mica { rgba(0) } else { rgb(tone(0x191919, 0xf1f3f5)) }
}

pub fn status_bar_background(mica: bool) -> Rgba {
    sidebar_background(mica)
}

pub fn splitter_idle(mica: bool) -> Rgba {
    sidebar_background(mica)
}

pub fn text_primary() -> Rgba {
    rgb(tone(0xf5f5f5, 0x202124))
}

pub fn text_secondary() -> Rgba {
    rgb(tone(0xbcbcbc, 0x535960))
}

pub fn text_tertiary() -> Rgba {
    rgb(tone(0xa9a9a9, 0x646a71))
}

pub fn text_hidden() -> Rgba {
    rgb(tone(0x909090, 0x72777b))
}

pub fn row_selected_background() -> Rgba {
    layer(rgb(tone(0x303b43, 0xdcecf7)), tone(0x75cfff, 0x0076c8), 0.175)
}

pub fn row_hover_background() -> Rgba {
    neutral(rgba(tone(0xffffff10, 0x172b4010)), 0.072)
}

pub fn list_row_hover() -> Rgba {
    neutral(rgb(tone(0x2d2d2d, 0xe9ebed)), 0.075)
}

pub fn row_selected_inactive() -> Rgba {
    neutral(rgb(tone(0x363636, 0xe4e7eb)), 0.115)
}

pub fn accent() -> Rgba {
    rgb(tone(0x60cdff, 0x005e9c))
}

pub fn accent_hover() -> Rgba {
    rgb(tone(0x88daff, 0x075384))
}

pub fn on_accent() -> Rgba {
    rgb(tone(0x101010, 0xffffff))
}

pub fn divider() -> Rgba {
    rgba(tone(0xffffff17, 0x172b4021))
}

pub fn input_border() -> Rgba {
    neutral(rgb(tone(0x414141, 0xbfc6cc)), if is_dark() { 0.12 } else { 0.18 })
}

pub fn band_fill() -> Rgba {
    layer(rgba(tone(0x60cdff30, 0x0066b335)), tone(0x60cdff, 0x0066b3), 0.19)
}

pub fn selection_border() -> Rgba {
    rgba(tone(0x60cdff55, 0x005e9c55))
}

pub fn view_mode_active_background() -> Rgba {
    layer(rgba(tone(0x60cdff22, 0x0066b322)), tone(0x60cdff, 0x0066b3), 0.14)
}

pub fn danger() -> Rgba {
    rgb(tone(0xff999e, 0xaa291f))
}

pub fn danger_background() -> Rgba {
    rgba(tone(0x602427a6, 0xb437251b))
}

pub fn folder_icon() -> Rgba {
    rgb(tone(0xffcb64, 0x9a5c12))
}

pub fn file_icon() -> Rgba {
    rgb(tone(0xa7c5ed, 0x315e91))
}

pub fn hover_background() -> Rgba {
    neutral(rgba(tone(0xffffff15, 0x172b4015)), 0.095)
}

pub fn header_control_background() -> Rgba {
    neutral(rgba(tone(0xffffff0c, 0x172b400c)), 0.055)
}

pub fn caption_glyph_color() -> Rgba {
    rgb(tone(0xf5f5f5, 0x202124))
}

pub fn icon_color() -> Rgba {
    rgb(tone(0xe2e2e2, 0x353a41))
}

pub fn icon_disabled_color() -> Rgba {
    rgb(tone(0x838383, 0x858a90))
}

pub fn close_hover_background() -> Rgba {
    rgb(0xc42b1c)
}

pub fn splitter_hover() -> Rgba {
    rgba(tone(0x60cdff99, 0x0066b399))
}

pub fn palette_backdrop() -> Rgba {
    rgba(0x00000055)
}

pub fn palette_card() -> Rgba {
    let color = tone(0x282828, 0xf8f9fa);
    if CONTROLS.get().0 == Backdrop::Solid { rgb(color) } else { translucent(color, 0.97) }
}

pub fn palette_selected() -> Rgba {
    row_selected_background()
}

pub fn shell_active_background() -> Rgba {
    row_selected_background()
}

pub fn rail_active_background() -> Rgba {
    row_selected_background()
}

pub fn settings_panel() -> Rgba {
    rgb(tone(0x252525, 0xf7f8f9))
}

pub fn settings_background(material: crate::backdrop::Backdrop, settings: &bosun_core::Settings) -> Rgba {
    use crate::backdrop::Backdrop;
    if material == Backdrop::Solid { return settings_panel(); }
    let opacity = if material == Backdrop::Acrylic && is_dark() {
        0.32 + surface_alpha() * 0.52
    } else {
        surface_alpha() + 0.10
    };
    material_overlay(material, settings, tone(0x252525, 0xf7f8f9), opacity)
}

pub fn settings_panel_border() -> Rgba {
    rgba(tone(0xffffff26, 0x172b4030))
}

pub fn settings_column(material: bool) -> Rgba {
    let color = tone(0x202020, 0xffffff);
    if material { translucent(color, 0.24) } else { rgb(color) }
}

pub fn settings_card() -> Rgba {
    layer(rgb(tone(0x303030, 0xfcfcfd)), 0xffffff, if is_dark() { 0.082 } else { 0.56 })
}

pub fn settings_item(strength: f32) -> Rgba {
    if CONTROLS.get().0 != Backdrop::Solid && strength > 0.0 { return settings_card(); }
    backdrop_overlay(tone(0x303030, 0xfcfcfd), surface_alpha() + 0.05, strength)
}

pub fn popup_background(material: crate::backdrop::Backdrop, settings: &bosun_core::Settings) -> Rgba {
    use crate::backdrop::Backdrop;
    let opacity = match material {
        Backdrop::Mica => surface_alpha() * 0.55,
        Backdrop::Acrylic if is_dark() => (surface_alpha() + 0.15).clamp(0.58, 0.90),
        _ => (surface_alpha() + 0.15).clamp(0.45, 0.90),
    };
    material_overlay(material, settings, tone(0x303030, 0xfcfcfd), opacity)
}

pub fn settings_card_border() -> Rgba {
    rgba(tone(0xffffff13, 0x172b401c))
}

pub fn settings_page_active() -> Rgba {
    row_selected_background()
}

pub fn settings_title() -> Rgba {
    rgb(tone(0xf5f5f5, 0x202124))
}

pub fn settings_row_title() -> Rgba {
    rgb(tone(0xefefef, 0x24272a))
}

pub fn settings_value() -> Rgba {
    rgb(tone(0xc6c6c6, 0x444b51))
}

pub fn switch_off() -> Rgba {
    rgb(tone(0x484848, 0xc2c8ce))
}

pub fn switch_knob() -> Rgba {
    rgb(tone(0xfafafa, 0xffffff))
}

pub fn settings_risk() -> Rgba {
    rgb(tone(0xff999e, 0xaa291f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backdrop::Backdrop;

    #[test]
    fn material_controls_keep_selection_distinct_and_solid_opaque() {
        let settings = bosun_core::Settings::defaults();
        for material in [Backdrop::Glow, Backdrop::Mica, Backdrop::Acrylic, Backdrop::Solid] {
            for active in [false, true] {
                sync_controls(material, &settings, active);
                for color in [field(false), field(true), settings_card(), row_selected_background(), list_row_hover(), row_selected_inactive()] {
                    assert_eq!(color.a == 1., material == Backdrop::Solid);
                    assert!(color.a > 0.);
                }
                assert_ne!(row_selected_background(), row_selected_inactive());
                assert_ne!(list_row_hover(), row_selected_inactive());
            }
        }
    }

    #[test]
    fn acrylic_brightness_changes_the_overlay_without_making_it_opaque() {
        let base = rgba(0x30303099);
        assert_eq!(acrylic_brightness(base, 0.5), base);
        for backdrop in [0.0, 1.0] {
            let composite = |color: Rgba| color.r * color.a + backdrop * (1.0 - color.a);
            let dim = acrylic_brightness(base, 0.0);
            let bright = acrylic_brightness(base, 1.0);
            assert!(composite(dim) < composite(base));
            assert!(composite(bright) > composite(base));
            assert!(dim.a < 1.0 && bright.a < 1.0);
        }
    }

    #[test]
    fn acrylic_brightness_leaves_other_materials_unchanged() {
        let mut dim = bosun_core::Settings::defaults();
        let mut bright = dim.clone();
        for dark in [false, true] {
            let key = bosun_core::settings::backdrop_profile(false, dark).brightness.unwrap();
            dim.set_clamped(key, 0.into()).unwrap();
            bright.set_clamped(key, 100.into()).unwrap();
        }
        let popup = |material, settings| material_overlay(material, settings, 0x303030, 0.6);
        assert_ne!(popup(Backdrop::Acrylic, &dim), popup(Backdrop::Acrylic, &bright));
        for material in [Backdrop::Mica, Backdrop::Solid] {
            assert_eq!(popup(material, &dim), popup(material, &bright));
        }
    }
}
