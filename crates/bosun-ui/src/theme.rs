//! 颜色与尺寸常量。
//!
//! 数值直接取自旧线 QML（`#1b1b1b` / `#151515` / `#2f4d76` / `#4c9aff` 等），
//! 目的是新线截图能与旧基线直接对比；等 M5 做设置窗口时再抽成主题表。
//!
//! P3 起有一类数值**不在本文件定义**：caption 按钮 46×48、标题栏 48、缩放边框 8 DIP。
//! 它们的命中判定在 `bosun_win::window_chrome`（窗口过程在那边），如果这里再抄一份，
//! "画出来的按钮"和"点得到的按钮"迟早错位。所以这里只做转发。

use gpui::{px, rgb, rgba, Pixels, Rgba};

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
pub const STATUS_BAR_HEIGHT: f32 = 26.0;
/// 文件面板顶部工具条（路径 + 过滤框）。
pub const TOOLBAR_HEIGHT: f32 = 40.0;
/// 详情视图的列标题行。
pub const HEADER_HEIGHT: f32 = 26.0;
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
    rgb(0x9aa0a6)
}
pub fn scroll_handle_active() -> Rgba {
    rgb(0xc8ccd0)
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
pub const TAB_BAR_HEIGHT: f32 = 30.0;
/// 侧栏/下栏的标题栏高度。
pub const SHELL_HEADER_HEIGHT: f32 = 28.0;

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

/// 当前生效的 surfaceAlpha（0.35–0.65）。
///
/// 真值在 `bosun_win::wallpaper` 的原子变量里：启动时采样一次壁纸亮度就算完，
/// 界面每帧只读。放那边是因为公式与 SPI 调用都属平台层，bosun-ui 不该再有一份。
pub fn surface_alpha() -> f32 {
    bosun_win::wallpaper::surface_alpha()
}

/// 写入启动采样结果（`RootView` 与 state 都读同一个值）。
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

/// 标题栏底色：开着 Mica 时必须透明，否则系统 backdrop 被盖住。
pub fn titlebar_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x00000000)
    } else {
        rgb(0x1b1b1b)
    }
}

/// 内容区底色：Mica 下用 `surfaceAlpha` 半透明，让材质透出来但文字仍然可读。
///
/// 这里**不能**用 `rgb()` 不透明色：整个窗口的 D3D11 表面已按 alpha 预乘合成，
/// 只要任何一层铺满不透明色，Mica 就被彻底盖住（M0 第一次验收就是这么失败的）。
pub fn panel_background(mica: bool) -> Rgba {
    if mica {
        translucent(0x1b1b1b, surface_alpha())
    } else {
        rgb(0x1b1b1b)
    }
}

/// 状态栏底色。Mica 下同样必须半透明，否则窗口底部会形成一条"实心"横带。
/// 比面板略实一点（+0.06）：状态栏要压住底下滚上来的内容，不能全透。
pub fn status_bar_background(mica: bool) -> Rgba {
    if mica {
        translucent(0x161616, (surface_alpha() + 0.06).min(0.80))
    } else {
        rgb(0x151515)
    }
}

/// 工具条/列标题的底色：比面板略亮一档（+0.10 alpha），用来分隔内容。
pub fn chrome_background(mica: bool) -> Rgba {
    if mica {
        translucent(0x242424, (surface_alpha() + 0.10).min(0.85))
    } else {
        rgb(0x232323)
    }
}

/// 主文字色。
pub fn text_primary() -> Rgba {
    rgb(0xe8e8e8)
}

/// 次要文字色（状态栏、列标题、大小/时间列）。
pub fn text_secondary() -> Rgba {
    rgb(0x9a9a9a)
}

/// 第三级文字（类型列、图标名）。
pub fn text_tertiary() -> Rgba {
    rgb(0x7f868c)
}

/// 隐藏项灰显色（与 Qt 的 #8a8a8a 一致）。
pub fn text_hidden() -> Rgba {
    rgb(0x8a8a8a)
}

/// 选中行底色（Qt 活动窗格的 #2f4d76）。
pub fn row_selected_background() -> Rgba {
    rgb(0x2f4d76)
}

/// 行悬停底色。
///
/// 侧栏/树/命令面板用的是"白色低透明度叠加"：它们底下是面板色，叠出来就有层次。
pub fn row_hover_background() -> Rgba {
    rgba(0xffffff12)
}

/// 文件列表行的悬停底色：Qt 的 `#242424` 实色。
///
/// 与 `row_hover_background()` 分开是**故意的**：文件行要能在截图里按 RGB 取值对照 Qt 基线，
/// 半透明叠加的颜色取出来是随背景变的，没法当验收证据。
pub fn list_row_hover() -> Rgba {
    rgb(0x242424)
}

/// 非活动窗格的选中底色：Qt 的 `#3a3a3a`。
///
/// 多窗格时必须一眼看出"这组选中不在我这边"——活动窗格是 `row_selected_background()`。
pub fn row_selected_inactive() -> Rgba {
    rgb(0x3a3a3a)
}

/// 选中/强调色（左侧竖条、框选边框、过滤框焦点）。
pub fn accent() -> Rgba {
    rgb(0x4c9aff)
}

/// 分隔线。
pub fn divider() -> Rgba {
    rgba(0xffffff1f)
}

/// 输入框边框。
pub fn input_border() -> Rgba {
    rgb(0x3a3a3a)
}

/// 框选矩形的填充色（低透明度强调色）。
pub fn band_fill() -> Rgba {
    rgba(0x4c9aff33)
}

/// 视图切换按钮的选中底色。
pub fn view_mode_active_background() -> Rgba {
    rgba(0x4c9aff2e)
}

/// 错误横幅文字色。
pub fn danger() -> Rgba {
    rgb(0xff8a80)
}

/// 错误横幅底色。
pub fn danger_background() -> Rgba {
    rgba(0x5a1f1f66)
}

/// 文件夹占位图标色（M2 换成 Shell 图标）。
pub fn folder_icon() -> Rgba {
    rgb(0xe0b45c)
}

/// 文件占位图标色。
pub fn file_icon() -> Rgba {
    rgb(0x6a737d)
}

/// 悬停高亮（caption 按钮）。
pub fn hover_background() -> Rgba {
    rgba(0xffffff14)
}

/// caption 字形的常态颜色。
///
/// 与正文的 `text_primary` 同值但**单独命名**：图标字体的笔画比正文细，
/// 以后若要按材质/壁纸亮度单独调 caption 的对比度，改这里不会牵动全站文字。
pub fn caption_glyph_color() -> Rgba {
    rgb(0xe8e8e8)
}

/// 图标（Fluent 单色字形）的常态颜色：与次要文字同色，压在工具条/页签上不抢视线。
pub fn icon_color() -> Rgba {
    rgb(0x9a9a9a)
}

/// 图标在"不可用/禁用"时的颜色。
pub fn icon_disabled_color() -> Rgba {
    rgb(0x5a5f64)
}

/// 关闭按钮的悬停色，与系统 caption 一致。
pub fn close_hover_background() -> Rgba {
    rgb(0xc42b1c)
}

/// 分隔条的**常态**底色：必须与相邻内容面同色，常态下完全看不出这里有把手。
///
/// 为什么不是透明：透明像素会让 Mica 材质直接透出来，在 #1b1b1b 的面板之间形成
/// 一条明显更亮的 6 DIP 竖条——用户看到的"三条与背景不同的分隔线"就是它。
/// 也不能用 divider()：那是半透明白，同样会亮一条。
/// 取 panel_background 是因为分隔条两侧里**中央内容区**占的面更大（左右各一条、
/// 下栏那条也在内容区下方），贴它才不会在列表旁边画出第三种颜色。
pub fn splitter_idle(mica: bool) -> Rgba {
    panel_background(mica)
}

/// 分隔条悬停与拖动中的高亮色（叠在面板色上是明显的蓝）。
pub fn splitter_hover() -> Rgba {
    rgba(0x4c9aff66)
}

/// 侧栏/下栏的底色：比中央内容略深，一眼能分出"这是壳不是内容"。
///
/// alpha 与面板同一档（Qt 的 Rectangle 也用同一个 surfaceAlpha）：壳与内容靠 RGB
/// 深浅区分，不靠透明度——两档 alpha 叠在一起会让 Mica 的层次看起来忽深忽浅。
pub fn sidebar_background(mica: bool) -> Rgba {
    if mica {
        translucent(0x1f1f1f, surface_alpha())
    } else {
        rgb(0x1f1f1f)
    }
}

/// 命令面板背后的遮罩。
pub fn palette_backdrop() -> Rgba {
    rgba(0x00000066)
}

/// 命令面板卡片底色：必须不透明，否则底下的列表会把文字搅乱。
pub fn palette_card() -> Rgba {
    rgb(0x252526)
}

/// 命令面板里被选中那一行的底色。
pub fn palette_selected() -> Rgba {
    rgba(0x4c9aff33)
}

/// 侧栏/下栏里"当前项"的底色。
pub fn shell_active_background() -> Rgba {
    rgba(0x4c9aff2b)
}

/// 右侧图标栏里"当前工具"的底色：Qt 的 `#2b3a4d` 实色，压在比内容区深一档的 rail 上。
pub fn rail_active_background() -> Rgba {
    rgb(0x2b3a4d)
}

// ---- M5a 设置窗口（覆盖层 Dialog，数值取自 Qt SettingsWindow.qml 的 contentItem） ----

/// 遮罩：Qt 的 `#4d000000`。比命令面板的遮罩更暗——设置是模态的，底层不该抢注意力；
/// 但这层是**半透明**的：改 displayHidden / 缩放的实时效果要能从底下看见。
pub fn settings_backdrop() -> Rgba {
    // GPUI 的 rgba 是 0xRRGGBBAA（Qt 的 #AARRGGBB 要换序）。
    rgba(0x0000004d)
}

/// 对话框本体：`#F21E1E20`（不透明，否则底下的文件列表会把文字搅乱）。
pub fn settings_panel() -> Rgba {
    rgba(0x1e1e20f2)
}

/// 对话框描边：`#26FFFFFF`。
pub fn settings_panel_border() -> Rgba {
    rgba(0xffffff26)
}

/// 左侧分类列：`#12FFFFFF`。
pub fn settings_column() -> Rgba {
    rgba(0xffffff12)
}

/// 一个设置项卡片的底色/描边：`#0AFFFFFF` / `#1AFFFFFF`。
pub fn settings_card() -> Rgba {
    rgba(0xffffff0a)
}
pub fn settings_card_border() -> Rgba {
    rgba(0xffffff1a)
}

/// 分类列里当前项的底色：`#2b3a4d`（与右栏当前工具同色）。
pub fn settings_page_active() -> Rgba {
    rgb(0x2b3a4d)
}

/// 分类标题与设置项标题的白：`#F5F5F7` / `#E6E6E6`。
pub fn settings_title() -> Rgba {
    rgb(0xf5f5f7)
}
pub fn settings_row_title() -> Rgba {
    rgb(0xe6e6e6)
}

/// 控件的"值"文本：`#B8BDC2`。
pub fn settings_value() -> Rgba {
    rgb(0xb8bdc2)
}

/// 关掉的开关底色（Qt Fluent 的天地色：#3f3f46）。
pub fn switch_off() -> Rgba {
    rgb(0x3f3f46)
}

/// 开关滑块/步进按钮的圆角块底色。
pub fn switch_knob() -> Rgba {
    rgb(0xf5f5f7)
}

/// 风险提示红字：Qt 的 `#E5484D`。
///
/// 与 `danger()`（0xff8a80，错误横幅用的浅红）**分开**：这一句是"关掉之后后果不可逆"
/// 的唯一提示位，要能在同一张卡片里比正文更抢眼。
pub fn settings_risk() -> Rgba {
    rgb(0xe5484d)
}
