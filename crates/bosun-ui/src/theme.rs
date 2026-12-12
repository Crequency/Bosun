//! 颜色与尺寸常量。
//!
//! 数值直接取自旧线 QML（`#1b1b1b` / `#151515` / `#2f4d76` / `#4c9aff` 等），
//! 目的是新线截图能与旧基线直接对比；等 M5 做设置窗口时再抽成主题表。

use gpui::{px, rgb, rgba, Pixels, Rgba};

/// 标题栏高度（逻辑像素）。旧线 QML 的 captionRow 也是 48。
pub const TITLEBAR_HEIGHT: f32 = 48.0;
/// 标题栏按钮宽度：48 高配 46 宽，和 Win11 原生 caption 按钮的比例一致。
pub const CAPTION_BUTTON_WIDTH: f32 = 46.0;
/// 状态栏高度。
pub const STATUS_BAR_HEIGHT: f32 = 26.0;
/// 文件面板顶部工具条（路径 + 过滤框）。
pub const TOOLBAR_HEIGHT: f32 = 40.0;
/// 详情视图的列标题行。
pub const HEADER_HEIGHT: f32 = 26.0;
/// 固定行高。旧线是 30；M1 的验收要求 24–28，取 28 兼顾可读性与一屏行数。
pub const ROW_HEIGHT: f32 = 28.0;
/// 大图标网格的默认列宽。六档缩放的取值见 `ZOOM_CELL_WIDTHS`：P1 固定用这一档，
/// Ctrl+滚轮换档是 P2 的事，这里先把"列宽 → 单元高度"的公式立起来。
pub const ICON_CELL_WIDTH: f32 = 104.0;
/// 默认档的图标边长。必须与 `thumb_icon` 真正画出来的尺寸一致，
/// 否则 `icon_cell_height` 算出的文本块留白就是个假数字。
pub const ICON_SIZE: f32 = 64.0;
/// 网格六档缩放（Qt `zoomStep` 的 5..0 档）：单元格宽 / 图标边长一一对应。
/// P2 接 Ctrl+滚轮时只该改"当前档位"，栅格几何全部由 `icon_cell_height` 推出来。
pub const ZOOM_CELL_WIDTHS: [f32; 6] = [72.0, 96.0, 116.0, 140.0, 168.0, 200.0];
pub const ZOOM_ICON_SIZES: [f32; 6] = [32.0, 40.0, 48.0, 60.0, 72.0, 88.0];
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
    px(ICON_CELL_WIDTH)
}

/// 网格单元高度，与 Qt 的 cellHeight = max(cellWidth - 12, iconSize + 38) 同一条公式。
///
/// 38 的来源是 Qt 的文本块固定 30（防同排跳动）+ 上下各 4 的留白。列宽会被窗格宽度摊开，
/// 所以高度必须跟着**实际列宽**算，不能写死一个数——否则窄窗格里会露出半行、宽窗格里白费 20 DIP。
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

/// 标题栏底色：开着 Mica 时必须透明，否则系统 backdrop 被盖住。
pub fn titlebar_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x00000000)
    } else {
        rgb(0x1b1b1b)
    }
}

/// 内容区底色：Mica 下用半透明深色（~80%），让材质透出来但文字仍然可读。
///
/// 这里**不能**用 `rgb()` 不透明色：整个窗口的 D3D11 表面已按 alpha 预乘合成，
/// 只要任何一层铺满不透明色，Mica 就被彻底盖住（M0 第一次验收就是这么失败的）。
/// 0xcc ≈ 80%：壁纸细节能透出，正文对比度还能接受。
pub fn panel_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x1b1b1bcc)
    } else {
        rgb(0x1b1b1b)
    }
}

/// 状态栏底色。Mica 下同样必须半透明，否则窗口底部会形成一条"实心"横带。
pub fn status_bar_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x1b1b1bdc)
    } else {
        rgb(0x151515)
    }
}

/// 工具条/列标题的底色：比面板略亮一档，用来分隔内容。
pub fn chrome_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x242424b3)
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

/// 关闭按钮的悬停色，与系统 caption 一致。
pub fn close_hover_background() -> Rgba {
    rgb(0xc42b1c)
}

/// 分隔条底色：默认透明（看得出是空隙），悬停/拖动时才亮。
pub fn splitter_idle() -> Rgba {
    rgba(0x00000000)
}

/// 分隔条悬停与拖动中的高亮色。
pub fn splitter_hover() -> Rgba {
    rgba(0x4c9aff66)
}

/// 侧栏/下栏的底色：比中央内容略深，一眼能分出"这是壳不是内容"。
pub fn sidebar_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x1f1f1fdc)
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
