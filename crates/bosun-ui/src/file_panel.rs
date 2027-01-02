//! 文件列表：详情视图（`uniform_list` 四列）与大图标网格，以及选中/框选/键盘。
//!
//! 关键约束（10 万项目录）：
//! - 行/格子的构建只在可视区间内发生，`uniform_list` 负责虚拟化；
//! - 选中集存在 `bosun-core::DirModel` 里（按 `entries` 下标），本文件只做几何换算；
//! - 框选起手必须落在空白处：落在行上时由行自己的点击处理负责，父容器的命中区
//!   只在"空白区"启动拖框，避免"点一下行顺带清空选中"；
//! - 框选矩形的**宽度不参与详情视图的命中判断**：纯垂直拖动（start.x == current.x）
//!   也必须能选中整行。Qt 版踩过 `selectRect.width == 0` 导致拖不出选中的坑。
//!
//! 选择语义按 Qt `FilePane.qml:2043-2126` 逐条对齐（P1）：
//! - **未选中**的行按下即选中，随后拖动是框选；**已选中**的行按下不动选择，
//!   拖动是拖出文件，没拖动（<4 DIP）才在松手时收缩成单选 / Ctrl 取消；
//! - Ctrl/Shift 在读**按下那一刻**的修饰键（Qt 的 `ctrlAtPress`），不看松手瞬间；
//! - 空白单击延迟 250ms 只清本窗格，双击清所有窗格；
//! - 框选锚点钉在**内容坐标**里，自动滚动时起点不漂。

use gpui::prelude::FluentBuilder;
pub(crate) mod content;
mod browser;
mod accordion;
use content::{Column, DetailColumns};
use crate::theme::MaterialSurface;
use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bosun_core::{
    DirModel, Entry, EntryError, EntrySource, FsSource, Location, PaneState, Rect, SortKey,
    SortSpec, SplitDirection, TabState, SESSION_SELECTION_LIMIT,
};
use bosun_win::clipboard;
use bosun_win::drag_drop::{self, DragOutcome, DropEffect};
use bosun_win::file_ops::{self, OpResult, Progress};
use bosun_win::undo_ops;
use bosun_win::shell_icons::{CacheStats, IconVariant};
use gpui::{
    canvas, div, point, px, relative, uniform_list, AnyElement, Bounds, ClickEvent, Context,
    ExternalPaths,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Rgba, ScrollDelta,
    ScrollEvent, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled,
    UniformListScrollHandle, Window,
};

use crate::file_icons;
use crate::icon_font;
use crate::icons::{self, IconSpec, IconState};
use crate::root::RootView;
use crate::theme;

#[path = "file_menu.rs"]
pub(crate) mod file_menu;
#[path = "split_band.rs"]
pub(crate) mod split_band;
#[path = "address_bar.rs"]
pub(crate) mod address_bar;

// ---- 交互常量：全部来自 Qt 版 FilePane.qml / PaneArea.qml ----

/// 框选起手阈值（DIP）：Qt `PaneArea.bandThreshold = 4`。
pub const BAND_THRESHOLD_DIP: f32 = 4.0;
/// 空白单击清选中的延迟（毫秒）：Qt `PaneArea.blankClickDelay = 250`。
pub const BLANK_CLEAR_DELAY_MS: u64 = 250;
/// 框选自动滚动的节拍（毫秒）：Qt `autoScrollInterval = 16`。
pub const AUTO_SCROLL_FRAME_MS: u64 = 16;
/// 速度系数：每移出窗格 1 DIP，每秒多滚这么多 DIP。
pub const AUTO_SCROLL_GAIN: f32 = 12.0;
/// 速度上限（DIP/s）：移出很远时也不至于瞬间飞到底。
pub const AUTO_SCROLL_MAX_SPEED: f32 = 1200.0;

/// 位移是否已越过框选阈值。
///
/// 判定必须是**逐轴**的 `|dx| < 4 && |dy| < 4`（Qt `bandMove` 的原样），
/// 不能改成欧氏距离：3.9×3.9 的斜向手抖欧氏距离是 5.5 DIP，按距离判会把
/// "点一下"误判成框选——那正是"轻点空白变框选"这条坑的第二形态。
pub fn band_threshold_reached(dx: f32, dy: f32) -> bool {
    !(dx.abs() < BAND_THRESHOLD_DIP && dy.abs() < BAND_THRESHOLD_DIP)
}

/// 框选自动滚动的速度（DIP/s）：移出量 × 12，夹到 ±1200。
pub fn auto_scroll_speed(overflow: f32) -> f32 {
    (overflow * AUTO_SCROLL_GAIN).clamp(-AUTO_SCROLL_MAX_SPEED, AUTO_SCROLL_MAX_SPEED)
}

/// 单帧位移（DIP）：`speed × 16ms`，夹到 ±19.2（1200 × 0.016）。
///
/// 直接累加 scroll offset，不用动画：Qt 用 180ms 动画逐帧重启，每帧都被新的目标值
/// 抹平，看起来一跳一跳。这里只算"这一帧走多远"。
pub fn auto_scroll_step(overflow: f32) -> f32 {
    let step = auto_scroll_speed(overflow) * (AUTO_SCROLL_FRAME_MS as f32 / 1000.0);
    step.clamp(-19.2, 19.2)
}


/// File drops scroll inside the viewport, without needing to leave the list.
fn drop_edge_scroll_speed(y: f32, height: f32) -> f32 {
    if height <= 0.0 || !(0.0..height).contains(&y) {
        return 0.0;
    }
    let edge = 56.0_f32.min(height * 0.4);
    let proximity = (1.0 - y.min(height - y) / edge).max(0.0);
    let direction = if y < height / 2.0 { -1.0 } else { 1.0 };
    direction * AUTO_SCROLL_MAX_SPEED * proximity * proximity
}

// ---- P2 滚动系统：数值与行为逐条照 Qt SmoothScrollBar.qml ----

/// 滚动参数的**运行期真值**（M5a 起从 settings 读，不再是硬编码常量）。
///
/// 为什么要做成一个 Copy 的值对象、而不是每处现读 `Settings`：滚轮路径一拍要用其中
/// 5 个数值，每拍去查 24 项的 BTreeMap 没有必要；更关键的是渲染、探针与自检必须
/// 读同一份数——三处各读一次 settings 迟早会出现"探针说 84px、界面走了 120px"。
///
/// `Default` 取自 `theme` 的常量（= settings.json 的默认值），所以任何还没接上设置
/// 的路径（例如自检）行为与本轮之前完全一致。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollTuning {
    pub smooth: bool,
    pub wheel_step: f32,
    pub adaptive: bool,
    pub speed_low: f32,
    pub speed_high: f32,
    pub duration_slow: f32,
    pub duration_fast: f32,
    pub idle_opacity: f32,
    pub fade_delay_ms: u64,
    pub fade_duration_ms: f32,
}

impl Default for ScrollTuning {
    fn default() -> Self {
        Self::from_theme()
    }
}

impl ScrollTuning {
    /// 默认值 = theme 常量（与 settings.json 的默认表逐项相同）。
    pub fn from_theme() -> Self {
        Self {
            smooth: true,
            wheel_step: theme::WHEEL_STEP,
            adaptive: true,
            speed_low: theme::WHEEL_SPEED_LOW,
            speed_high: theme::WHEEL_SPEED_HIGH,
            duration_slow: theme::SCROLL_DURATION_SLOW_MS,
            duration_fast: theme::SCROLL_DURATION_FAST_MS,
            idle_opacity: theme::SCROLL_IDLE_OPACITY,
            fade_delay_ms: theme::SCROLL_FADE_DELAY_MS,
            fade_duration_ms: theme::SCROLL_FADE_MS,
        }
    }

    pub fn from_settings(settings: &bosun_core::Settings) -> Self {
        let pace = crate::motion::Pace::from_settings(settings);
        let scaled = |ms| pace.duration(ms).as_secs_f32() * 1000.;
        Self {
            smooth: pace != crate::motion::Pace::Off && settings.bool_value("scroll.smooth"),
            wheel_step: settings.number_value("scroll.wheelStep") as f32,
            adaptive: settings.bool_value("scroll.adaptive"),
            speed_low: settings.number_value("scroll.speedLow") as f32,
            speed_high: settings.number_value("scroll.speedHigh") as f32,
            duration_slow: scaled(settings.number_value("scroll.durationSlow") as f32),
            duration_fast: scaled(settings.number_value("scroll.durationFast") as f32),
            idle_opacity: settings.number_value("scroll.idleOpacity") as f32,
            fade_delay_ms: settings.number_value("scroll.fadeDelay").max(0.0) as u64,
            fade_duration_ms: scaled(theme::SCROLL_FADE_MS),
        }
    }

    /// 一格滚轮（angleDelta=120）折算的基准像素：120 × wheelStep。默认 84。
    pub fn wheel_notch_px(&self) -> f32 {
        120.0 * self.wheel_step
    }
}

/// 滚动条从"活跃"回到"静置"所需的完整窗口（回落延迟 + 160ms 过渡 + 64ms 余量）。
pub fn scroll_fade_window_ms(tuning: &ScrollTuning) -> u128 {
    (tuning.fade_delay_ms + tuning.fade_duration_ms as u64 + 64) as u128
}

/// OutCubic 缓动（Qt 的 `Easing.OutCubic`）。平滑滚动与透明度过渡共用。
pub fn out_cubic(t: f32) -> f32 {
    crate::motion::ease_out(t)
}

/// smoothstep：`k²(3−2k)`。Qt 用它把归一化速度映射到倍率/时长，阈值附近才不跳变。
pub fn smoothstep(k: f32) -> f32 {
    let k = k.clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

/// 速度（px/ms）→ 归一化 0..1。区间取 settings 的 `scroll.speedLow/High`。
pub fn speed_norm(speed: f32, tuning: &ScrollTuning) -> f32 {
    let span = (tuning.speed_high - tuning.speed_low).max(0.001);
    ((speed - tuning.speed_low) / span).clamp(0.0, 1.0)
}

/// 每格位移倍率：1.0× ~ 3.0×。`scroll.adaptive` 关掉时恒为 1.0×（不做速度放大）。
pub fn wheel_gain_for_speed(speed: f32, tuning: &ScrollTuning) -> f32 {
    if !tuning.adaptive {
        return theme::WHEEL_GAIN_MIN;
    }
    let k = smoothstep(speed_norm(speed, tuning));
    theme::WHEEL_GAIN_MIN + (theme::WHEEL_GAIN_MAX - theme::WHEEL_GAIN_MIN) * k
}

/// 平滑滚动时长（ms）：durationSlow → durationFast。慢滚留顺滑感，快滚不拖手。
///
/// `scroll.adaptive` 关掉时固定用 durationSlow；`scroll.smooth` 关掉时返回 0
/// （调用方直接落位，不排动画）。
pub fn wheel_duration_for_speed(speed: f32, tuning: &ScrollTuning) -> f32 {
    if !tuning.smooth {
        return 0.0;
    }
    if !tuning.adaptive {
        return tuning.duration_slow;
    }
    let k = smoothstep(speed_norm(speed, tuning));
    tuning.duration_slow + (tuning.duration_fast - tuning.duration_slow) * k
}

/// 一格滚轮（angleDelta 语义：向上为正）→ 基准像素增量（向下为正）。
///
/// Qt：`pixels = -angleDelta × wheelStep`，所以 −120 一格 = +84（默认 wheelStep=0.7）。
/// 速度倍率在 `WheelSpeed` 外面乘，这条换算全程不变。
pub fn wheel_base_px(angle: f32, tuning: &ScrollTuning) -> f32 {
    -angle * tuning.wheel_step
}

/// GPUI 的 `ScrollDelta::Lines` → angleDelta。Windows 后端把一格当成系统设置的
/// "每次滚动行数"（默认 3），按 `WHEEL_LINES_PER_NOTCH` 反算回 120 才是 Qt 的刻度。
pub fn lines_to_angle(lines: f32) -> f32 {
    lines / theme::WHEEL_LINES_PER_NOTCH * 120.0
}

/// 滚轮速度估计器（Qt `feedWheel` 的移植）。
///
/// 三个边界约定（照抄 Qt 文件头）：
/// - 首次 / 间隔 > 200ms = 新手势：速度归 0，慢速单格就该拿到慢参数；
/// - 方向反转同样归 0：反向第一格不该带 3 倍位移；
/// - 指数 EMA 让不同采样间隔下的时间常数一致。
#[derive(Debug, Clone)]
pub struct WheelSpeed {
    speed: f32,
    last_ms: Option<f32>,
    last_dir: i32,
}

impl Default for WheelSpeed {
    fn default() -> Self {
        Self::new()
    }
}

impl WheelSpeed {
    pub fn new() -> Self {
        Self {
            speed: 0.0,
            last_ms: None,
            last_dir: 0,
        }
    }

    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// 喂一拍滚轮（带符号像素增量，向下为正）。返回这一拍是否被判定成新手势。
    pub fn feed(&mut self, signed_px: f32, now_ms: f32) -> bool {
        let magnitude = signed_px.abs();
        if magnitude <= 0.0 {
            return false;
        }
        let direction = if signed_px > 0.0 { 1 } else { -1 };
        let gap = match self.last_ms {
            Some(last) => now_ms - last,
            None => f32::INFINITY,
        };
        if self.last_ms.is_none() || gap > theme::WHEEL_SPEED_RESET_GAP_MS {
            self.speed = 0.0;
            self.last_ms = Some(now_ms);
            self.last_dir = direction;
            return true;
        }
        if self.last_dir != 0 && direction != self.last_dir {
            self.speed = 0.0;
            self.last_ms = Some(now_ms);
            self.last_dir = direction;
            return true;
        }
        let dt = gap.max(1.0);
        let instant = magnitude / dt;
        let alpha = 1.0 - (-dt / theme::WHEEL_SPEED_TAU_MS.max(1.0)).exp();
        self.speed += (instant - self.speed) * alpha;
        self.last_ms = Some(now_ms);
        self.last_dir = direction;
        false
    }
}

/// 滚动条的几何（纯函数，探针与渲染共用同一份换算）。
#[derive(Debug, Clone, Copy, Default)]
pub struct ScrollMetrics {
    /// 内容是否超出视口（不超出时整体隐藏）。
    pub visible: bool,
    /// 可滚动距离 = content − viewport。
    pub span: f32,
    /// 滑块高：比例 × 轨道长，夹在 [24, 轨道长]。
    pub thumb_height: f32,
    /// 滑块顶（含 trackPadding 的偏移）。
    pub thumb_top: f32,
    /// 轨道可用长度 = 视口高 − 2×padding。
    pub track_len: f32,
    /// 滑块能走的行程 = 轨道长 − 滑块高。
    pub travel: f32,
}

/// 由视口高 / 内容高 / 当前偏移算滚动条几何。
pub fn scroll_metrics(viewport: f32, content: f32, offset: f32) -> ScrollMetrics {
    let span = (content - viewport).max(0.0);
    let visible = span > 0.5;
    if !visible || viewport <= 0.0 || content <= 0.0 {
        return ScrollMetrics {
            visible,
            span,
            thumb_height: 0.0,
            thumb_top: theme::SCROLL_TRACK_PADDING,
            track_len: (viewport - 2.0 * theme::SCROLL_TRACK_PADDING).max(0.0),
            travel: 0.0,
        };
    }
    let track_len = (viewport - 2.0 * theme::SCROLL_TRACK_PADDING).max(0.0);
    let thumb_height = (track_len * (viewport / content)).clamp(
        theme::SCROLL_MIN_HANDLE_HEIGHT.min(track_len),
        track_len,
    );
    let travel = (track_len - thumb_height).max(0.0);
    let ratio = if span > 0.0 { (offset / span).clamp(0.0, 1.0) } else { 0.0 };
    ScrollMetrics {
        visible,
        span,
        thumb_height,
        thumb_top: theme::SCROLL_TRACK_PADDING + ratio * travel,
        track_len,
        travel,
    }
}

/// 滑块局部 y → 内容偏移（拖动跟手时用）。
pub fn offset_for_thumb_y(metrics: &ScrollMetrics, thumb_y: f32) -> f32 {
    if metrics.travel <= 0.0 {
        return 0.0;
    }
    let ratio = ((thumb_y - theme::SCROLL_TRACK_PADDING) / metrics.travel).clamp(0.0, 1.0);
    ratio * metrics.span
}

/// 缩放后让 `row` 停在视口正中的偏移（Qt 的 `positionViewAtIndex(anchor, Center)`）。
///
/// cols = 1 时就是列表：一格高 = 行高。夹紧由调用方做（那里才知道 max offset）。
pub fn zoom_anchor_offset(row: usize, cols: usize, cell_height: f32, viewport: f32) -> f32 {
    let grid_row = row / cols.max(1);
    let centered = grid_row as f32 * cell_height - (viewport - cell_height) * 0.5;
    centered.max(0.0)
}

fn zoom_direction(angle: f32, pixel_delta: f32) -> i32 {
    if angle > 0. || pixel_delta < 0. { 1 }
    else if angle < 0. || pixel_delta > 0. { -1 }
    else { 0 }
}

fn grid_geometry(level: i32, width: f32) -> (f32, f32, f32, usize) {
    let usable = (width - 16.).max(1.);
    if level == -2 {
        return ((usable / 2.).floor().max(1.), theme::TWO_COLUMN_ICON_SIZE, theme::TWO_COLUMN_ROW_HEIGHT, 2);
    }
    let (cell, icon, height) = theme::zoom_geometry(level);
    (cell, icon, height, (usable / cell).floor().max(1.) as usize)
}
/// 空白单击的延迟是否已到执行时刻。
pub fn blank_clear_due(armed_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(armed_at) >= Duration::from_millis(BLANK_CLEAR_DELAY_MS)
}

/// 空白处第几次点击 → 清哪个范围。1 = 延迟只清本窗格；≥2 = 立即清所有窗格。
///
/// 双击的第一下必然先算一次单击，所以单击必须先排队、由双击来作废（Qt 的
/// `blankClickConsumed`）；探针 state 的 `blankClearDelayMs` 读的就是这条延迟。
pub fn blank_click_clears_all(click_count: usize) -> bool {
    click_count >= 2
}

/// 一行/一格的视觉状态。渲染与探针共用同一份换算，校色只信这一处。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowChrome {
    pub background: Rgba,
    pub accent_bar: Rgba,
}

/// 当前窗格内的选择用强调条标识，非活动窗格仅保留中性底色。
pub fn row_chrome(selected: bool, hovered: bool, pane_active: bool) -> RowChrome {
    let background = if selected {
        if pane_active {
            theme::row_selected_background()
        } else {
            theme::row_selected_inactive()
        }
    } else if hovered {
        theme::list_row_hover()
    } else {
        gpui::rgba(0x00000000)
    };
    let accent_bar = if selected && pane_active {
        theme::accent()
    } else {
        gpui::rgba(0x00000000)
    };
    RowChrome {
        background,
        accent_bar,
    }
}

/// 竖条出现的行 = 选中行。
///
/// Qt 的坑：竖条曾经由 `list.currentIndex` 驱动，于是"条亮着但行没选中、框选也擦不掉"。
/// 这里由 `row_chrome` 反推，探针 `state.accentBarRows` 与 `selectedRows` 因此不可能各说各话。
pub fn accent_bar_rows(model: &DirModel) -> Vec<usize> {
    model
        .selected_rows(usize::MAX)
        .into_iter()
        .filter(|_| row_chrome(true, false, true).accent_bar.a > 0.0)
        .collect()
}

/// 会话恢复/初始化的输入。
#[derive(Debug, Clone)]
pub struct PanelInit {
    pub(crate) folder_views: crate::folder_views::SharedFolderViews,
    pub(crate) remember_folder_zoom: bool,
    pub(crate) restore_folder_view: bool,
    pub(crate) search_limit: u32,
    pub location: String,
    pub view_mode: String,
    /// 缩放档位（0..5 网格 / −1 列表 / −2 双栏）。视图名与它必须一致，
    /// 以档位为准则是因为尺寸只能由档位推出来。
    pub zoom_level: i32,
    pub scroll_offset: f32,
    pub selected: Vec<String>,
    pub sort: SortSpec,
    pub show_hidden: bool,
    /// 滚动参数（来自 settings）。默认值 = theme 常量 = settings.json 的默认表。
    pub tuning: ScrollTuning,
    /// 该窗格的全部页签（非活动页签的状态原样保留，切回去时恢复）。
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
}

impl Default for PanelInit {
    fn default() -> Self {
        Self {
            folder_views: crate::folder_views::FolderViews::open(None),
            remember_folder_zoom: true,
            restore_folder_view: false,
            search_limit: bosun_core::settings::DEFAULT_SEARCH_LIMIT,
            location: String::new(),
            view_mode: "details".to_string(),
            zoom_level: -1,
            scroll_offset: 0.0,
            selected: Vec::new(),
            sort: SortSpec::default(),
            show_hidden: false,
            tuning: ScrollTuning::default(),
            tabs: Vec::new(),
            active_tab: 0,
        }
    }
}

impl PanelInit {
    pub fn from_pane(pane: &PaneState) -> Self {
        Self {
            location: pane.location.clone(),
            view_mode: pane.view_mode().to_string(),
            zoom_level: pane.file_zoom_level,
            scroll_offset: pane.scroll_offset.max(0.0) as f32,
            selected: pane.selected.clone(),
            sort: pane.sort_spec(),
            show_hidden: false,
            tuning: ScrollTuning::default(),
            tabs: pane.tabs.clone(),
            active_tab: pane.active_tab,
            ..Self::default()
        }
    }
}

/// `state` 探针读的面板快照。
#[derive(Debug, Clone)]
pub struct PanelMetrics {
    pub content_view:serde_json::Value,
    pub location: String,
    pub entry_count: usize,
    pub model_count: usize,
    pub selected_count: usize,
    pub selected_bytes: u64,
    pub view_mode: String,
    pub scroll_offset: f32,
    pub scroll_row: usize,
    /// 缩放档位（0..5 网格 / −1 列表 / −2 双栏）。
    pub zoom_level: i32,
    /// 网格单元尺寸（如 116×104），state.gridCell 读它。
    pub grid_cell: String,
    /// 一格滚轮的基准位移（84）：速度倍率不改变这个锚点。
    pub wheel_step_px: f32,
    /// 滚动条是否可见（内容不溢出时整体隐藏）。
    pub scrollbar_visible: bool,
    /// 滑块高（DIP）。
    pub scrollbar_thumb: f32,
    /// 当前透明度：静置 0.35 / 活跃 1.0。
    pub scrollbar_alpha: f32,
    /// 缩放后要居中的锚点行（换档瞬间读，用于断言"当前行没被甩出视口"）。
    pub zoom_anchor_row: Option<usize>,
    /// 列表视口高（DIP）：断言"锚点行仍在视口内"需要它。
    pub viewport_height: f32,
    /// 当前网格列数 / 单元宽高：把"锚点行"换算回屏幕坐标要用到。
    pub grid_cols: usize,
    pub grid_cell_width: f32,
    pub grid_cell_height: f32,
    pub load_ms: u64,
    pub first_batch_ms: u64,
    pub sort_ms: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub filter: String,
    pub watch_patches: u64,
    pub watch_full_reloads: u64,
    pub watch_last_fallback: String,
    /// 图标缓存统计（`state.iconCache`）。
    pub icon_cache: CacheStats,
    /// 缩略图是否启用（`state.thumbsEnabled`）。
    pub thumbs_enabled: bool,
    /// 最近一次拖放的结果（复制/移动了多少项、有没有重名改名），状态栏显示。
    pub status_message: Option<String>,
    /// M2c：当前浮层（"rename" / "confirm" / None）。探针据此确认 F2 真的弹出了输入框。
    pub overlay: Option<String>,
    /// 重命名浮层里正在输入的文本（不含光标位置）。
    pub rename_text: Option<String>,
    /// Shift+Delete 待确认的条目数。
    pub confirm_count: usize,
    /// 撤销栈深度（与 state.undoDepth 同源）。
    pub undo_depth: usize,
    /// 框选起手阈值（DIP），state.bandThreshold 读它。
    pub band_threshold: f32,
    /// 空白单击的延迟（毫秒），state.blankClearDelayMs 读它。
    pub blank_clear_delay_ms: u64,
    /// 当前悬停行（state.hoverRow）。截图验收靠它复现 hover 色。
    pub hover_row: Option<usize>,
    /// 竖条行（state.accentBarRows）：应当与 selectedRows 逐项一致。
    pub accent_bar_rows: Vec<usize>,
    /// 选中行（state.selectedRows）：与 accentBarRows 同一次快照。
    pub selected_rows: Vec<usize>,
    /// 过滤框是否有焦点（Ctrl+F 的断言点，也是"窗口快捷键别吞输入框按键"的自检位置）。
    pub filter_focused: bool,
    /// 框选是否已经越过阈值（state.bandActive）。
    pub band_active: bool,
}

impl Default for PanelMetrics {
    fn default() -> Self {
        Self {
            location: String::new(),
            entry_count: 0,
            model_count: 0,
            content_view:serde_json::Value::Null,
            selected_count: 0,
            selected_bytes: 0,
            view_mode: "details".to_string(),
            scroll_offset: 0.0,
            scroll_row: 0,
            zoom_level: -1,
            grid_cell: String::new(),
            wheel_step_px: theme::WHEEL_NOTCH_PX,
            scrollbar_visible: false,
            scrollbar_thumb: 0.0,
            scrollbar_alpha: theme::SCROLL_IDLE_OPACITY,
            zoom_anchor_row: None,
            viewport_height: 0.0,
            grid_cols: 1,
            grid_cell_width: 0.0,
            grid_cell_height: 0.0,
            load_ms: 0,
            first_batch_ms: 0,
            sort_ms: 0,
            loading: false,
            error: None,
            filter: String::new(),
            watch_patches: 0,
            watch_full_reloads: 0,
            watch_last_fallback: String::new(),
            icon_cache: CacheStats::default(),
            thumbs_enabled: true,
            status_message: None,
            overlay: None,
            rename_text: None,
            confirm_count: 0,
            undo_depth: 0,
            band_threshold: BAND_THRESHOLD_DIP,
            blank_clear_delay_ms: BLANK_CLEAR_DELAY_MS,
            hover_row: None,
            accent_bar_rows: Vec::new(),
            selected_rows: Vec::new(),
            filter_focused: false,
            band_active: false,
        }
    }
}

/// 一次粘贴的结果（探针 paste 与状态栏共用）。
#[derive(Debug, Clone)]
pub struct PasteReport {
    /// "copy" | "move"（来自剪贴板的 Preferred DropEffect）。
    pub effect: String,
    pub count: usize,
    pub target: String,
    pub op_id: u64,
}

enum LoadMsg {
    Batch(Vec<Entry>),
    Done(Result<(), EntryError>),
}

/// 后台枚举线程与主线程之间的通道。
struct Loader {
    rx: Receiver<LoadMsg>,
    cancel: Arc<AtomicBool>,
    replacement: Option<Vec<Entry>>,
}

impl Drop for Loader {
    fn drop(&mut self) {
        // 连续导航时旧线程必须尽快停手，否则两个 10 万项目录会互相抢 IO。
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn spawn_loader(path: PathBuf) -> Loader {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("bosun-enum".to_string())
        .spawn(move || {
            let mut first_chunk = true;
            let mut pending: Vec<Entry> = Vec::with_capacity(2048);
            let source = FsSource;
            let result = source.enumerate(
                &path,
                &mut |entry| {
                    pending.push(entry);
                    // 首块 512（首帧更快上屏），之后 2048：10 万项约 50 次投递，
                    // 与旧线 FsSource 的 flush 口径一致。
                    let limit = if first_chunk { 512 } else { 2048 };
                    if pending.len() >= limit {
                        first_chunk = false;
                        let batch = std::mem::replace(&mut pending, Vec::with_capacity(limit));
                        let _ = thread_tx.send(LoadMsg::Batch(batch));
                    }
                },
                &flag,
            );
            if !pending.is_empty() {
                let _ = thread_tx.send(LoadMsg::Batch(pending));
            }
            let _ = thread_tx.send(LoadMsg::Done(result.map(|_| ())));
        })
        .is_ok();
    if !spawned {
        // 线程起不来时让接收端立刻断开，poll 会把它当作失败而不是永远"载入中"。
        drop(tx);
    }
    Loader { rx, cancel, replacement: None }
}

/// 一次框选手势。
///
/// 坐标分两套，不能混：
/// - press_local 是按下那一刻的屏幕（列表局部）坐标，只用来判 4 DIP 阈值；
/// - start_content / current_content 是**内容坐标**（y 里已含滚动量），用来算矩形。
///   锚点必须钉在内容里：自动滚动每推一帧，同一个屏幕 y 对应的行就换一批；
///   Qt 早期拿屏幕 y 当起点，于是起点行一路往上漂。
struct BandDrag {
    press_local: Point<f32>,
    start_content: Point<f32>,
    current_content: Point<f32>,
    /// 最近一次指针的列表局部坐标：自动滚动的「移出量」只能由它算。
    pointer: Point<f32>,
    base: HashSet<u32>,
    prev: Option<(usize, usize)>,
    /// 按下时是否按着 Ctrl（Qt 的 ctrlAtPress）：叠加还是替换看按下那一刻。
    additive: bool,
    /// 这次框选是不是从「未选中的行」上起手的：那种情况松手时不能清空选择，
    /// 选择已经在按下那一笔设好了（Qt 的 bandFromRow）。
    from_row: bool,
    /// 位移是否已越过 4 DIP（Qt 的 bandMoved）。没过就是单击。
    moved: bool,
    /// 最近一次**实际应用**到选择集上的屏幕矩形（列表局部坐标）。
    ///
    /// 渲染层直接画它，而不是自己再算一遍：视觉矩形与命中判定从此是同一组数字。
    /// 旧实现两边各调一次 screen_rect(scroll)，自动滚动推进的那一帧里 scroll 可能不同，
    /// 于是"画出来的框"和"选中的行"会差一行——那正是用户截图里 g-image 不被选中的成因之一。
    rect: (f32, f32, f32, f32),
}

/// 框选的基线：Ctrl（叠加）才继承现有选中集，否则从空集开始。
///
/// Qt 的原样（PaneArea.bandPress）：bases[id] = extend ? snapshot[id] : {}。
/// 行上起手也一样：行已经被按下那一笔选中，但那份「红利」要能被框结果覆盖掉，
/// 否则从第 1 行往下拖时会带着按下前那批无关的选中。
fn band_base(snapshot: HashSet<u32>, additive: bool) -> HashSet<u32> {
    if additive {
        snapshot
    } else {
        HashSet::new()
    }
}

/// 框选矩形（列表局部坐标）→ 模型行区间 [first, last]（**闭区间**）。
///
/// 坐标只在这里换算一次：rect 是列表局部 y（不含页签/工具条/列标题），
/// 加 scroll 得到内容坐标，除以行高得到行号。视觉矩形与命中判定共用一个 rect。
///
/// 底边为什么用 floor(bottom / row_height) 而不是 ceil(bottom / row_height) - 1：
/// - 旧口径是**半开区间** [top, bottom)，底边正好压在行边界上时下一行不算命中；
/// - 但视觉矩形会被设备像素对齐（150% DPI 下 1 DIP 不是整数像素），底边常常正好落
///   下一行的第一行像素上，看起来"框压住了这一行"，却不高亮——用户截图里的 g-image 就是这样；
/// - 所以这里把"碰到上边界"也算重叠：矩形纵向范围与行区间只要有交集（含边界）即选中。
/// 整段矩形落在内容上方/下方时由 apply_band 的 no_overlap 守卫处理，这里只负责夹紧。
pub fn band_rows(
    rect_top: f32,
    rect_height: f32,
    scroll: f32,
    row_height: f32,
    count: usize,
) -> (usize, usize) {
    if count == 0 {
        return (0, 0);
    }
    let row_height = row_height.max(1.0);
    let height = rect_height.max(0.0);
    // 起点可能已经滚出视口（甚至在视口上方很远），所以这里不能先夹到视口内；
    // 夹紧放在最后，否则"从第 1 行往下拖"会被视口顶端截掉一段。
    let top = rect_top + scroll;
    let first = (top / row_height).floor().max(0.0) as usize;
    let bottom = top + height;
    let last_raw = if height <= 0.0 {
        first as f32
    } else {
        (bottom / row_height).floor().max(first as f32)
    };
    let first = first.min(count - 1);
    let last = (last_raw as usize).min(count - 1).max(first);
    (first, last)
}

fn band_columns(x0: f32, x1: f32, cell_width: f32, cols: usize) -> std::ops::Range<usize> {
    // 右边界半开。框刚进入另一窗格时，只该选中第一列。
    let start = (x0 / cell_width).floor().max(0.0) as usize;
    let end = (x1 / cell_width).ceil() as usize;
    start..end.min(cols)
}

fn detail_band_rows(top: f32, height: f32, scroll: f32, count: usize) -> Option<(usize, usize)> {
    let content_top = top + scroll;
    if count == 0 || height <= 0.0 || content_top >= count as f32 * theme::ROW_HEIGHT
        || content_top + height <= 0.0
    {
        return None;
    }
    Some(band_rows(top, height, scroll, theme::ROW_HEIGHT, count))
}

fn band_box((x, y, width, height): (f32, f32, f32, f32)) -> gpui::Div {
    div().absolute().left(px(x)).top(px(y))
        .w(px(width.max(1.))).h(px(height.max(1.)))
        .bg(theme::band_fill()).border_1().border_color(theme::accent())
}

impl BandDrag {
    /// 内容坐标 → 屏幕（列表局部）矩形。每次用当前滚动量现算，锚点因此不会漂。
    fn screen_rect(&self, scroll: f32) -> (f32, f32, f32, f32) {
        let x0 = self.start_content.x.min(self.current_content.x);
        let x1 = self.start_content.x.max(self.current_content.x);
        let top = self.start_content.y.min(self.current_content.y) - scroll;
        let bottom = self.start_content.y.max(self.current_content.y) - scroll;
        (x0, top, x1 - x0, bottom - top)
    }
}

/// bandDragProbe 的结果。root 负责把它摊成 JSON。
#[derive(Debug, Clone, Default)]
pub struct BandDragProbeReport {
    /// 位移是否越过了 4 DIP 阈值（没越过就该全程不动选中集）。
    pub threshold_crossed: bool,
    /// 起点的内容坐标：全程必须不变，否则就是「起点随自动滚动漂移」那条坑。
    pub start_content_y: f32,
    /// 起点行（由内容坐标换算），前后两次都要相等。
    pub start_row: usize,
    pub start_row_after: usize,
    /// 起点在屏幕上的 y：自动滚动后它会变小（内容往上走），这是正常现象。
    pub start_screen_y_before: f32,
    pub start_screen_y_after: f32,
    pub first_row: usize,
    pub last_row: usize,
    pub selected_count: usize,
    /// 选中数按步采样：自动滚动后必须继续增长。
    pub selected_samples: Vec<usize>,
    /// 真的推进过的自动滚动帧数（被夹在顶/底时不算）。
    pub auto_scroll_frames: usize,
    pub scroll_offset: f32,
}

/// 按下之后要什么副作用：清空所有窗格的选择只有 RootView 做得到（它才看得见别的窗格）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseDownOutcome {
    None,
    /// 双击空白：清所有窗格。
    ClearAllPanes,
}

/// 松开之后要什么副作用：空白单击的 250ms 延迟清除由 RootView 排表（跨窗格语义在那儿）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseUpOutcome {
    None,
    /// 空白处单击：只清本窗格，且要等 250ms。
    BlankClick,
}

/// 一次右键菜单请求的目标。
///
/// 之所以和"什么时候弹"分开：TrackPopupMenuEx 自带模态消息循环，不能就在 GPUI 的
/// mouse_up 监听里调用——那时 AppCell 还处于借用中，模态循环里到达的消息会被丢掉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuRequest {
    pub target: MenuTarget,
    /// Shift + 右键 = 经典"打开方式/发送到"（Shell 的 CMF_EXTENDEDVERBS）。
    pub shift: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuTarget {
    /// 右键落在选中行上：Shell 用多选 PIDL 一次性构造菜单。
    Selection(Vec<String>),
    /// 右键落在空白处：当前目录的背景菜单（新建/属性 + 目录背景扩展项）。
    /// 注意"查看/排序/刷新"属于 Explorer 的 DefView，`CreateViewObject` 拿不到。
    Background(String),
}

struct PendingMenu {
    request: MenuRequest,
    /// 点击那一刻的屏幕物理坐标（弹出比点击晚一帧，那时再问 GetCursorPos 会偏）。
    at: Option<(i32, i32)>,
}

/// 鼠标左键按在**已选中**的文件行上：位移超过阈值才升级成系统拖出。
///
/// Qt 的规则是「已选中行按下不改选择」：多选状态下要能把整组一起拖走，
/// 单击的收缩/取消选中留到松手（没拖动）时再判。所以这个结构只在这条路径上出现，
/// 未选中的行按下会立刻选中并转成框选候选。
struct RowPress {
    row: usize,
    start: Point<Pixels>,
    started: bool,
    /// 按下那一刻是否按着 Ctrl（Qt 的 ctrlAtPress）：松手收缩还是取消，看它。
    ctrl: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DropHover {
    row: Option<usize>,
    destination: Option<String>,
    effect: Option<DropEffect>,
    blocked: Option<&'static str>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct DropOverlayGeometry {
    width: f32,
    height: f32,
    scroll: f32,
    grid: Option<(usize, f32, f32)>,
}

impl DropHover {
    fn allowed_effect(&self) -> Option<DropEffect> {
        self.effect.filter(|_| self.blocked.is_none())
    }

    fn verb(&self) -> &'static str {
        match self.effect {
            Some(DropEffect::Copy) => crate::tr_src!("filePanel", "复制"),
            Some(DropEffect::Move) => crate::tr_src!("filePanel", "移动"),
            None => crate::tr_src!("filePanel", "放入"),
        }
    }

    fn label(&self) -> String {
        let verb = self.verb();
        let destination = self.destination.as_deref().and_then(|path| Path::new(path).file_name())
            .and_then(|name| name.to_str()).unwrap_or(crate::tr_src!("filePanel", "此文件夹"));
        self.blocked.map_or_else(|| crate::tr_src_args!("filePanel", "{verb}到 {destination}", "{verb}到 {destination}", &[("verb", &(verb)), ("destination", &(destination))]), str::to_owned)
    }
}

impl DropOverlayGeometry {
    fn target_rect(self, row: Option<usize>) -> Option<[f32; 4]> {
        let (left, top, width, height) = match (row, self.grid) {
            (Some(row), Some((cols, cell_width, cell_height))) => (
                (row % cols) as f32 * cell_width + 4.,
                (row / cols) as f32 * cell_height - self.scroll + 2.,
                cell_width - 8., cell_height - 4.,
            ),
            (Some(row), None) => (
                theme::GUTTER_WIDTH, row as f32 * theme::ROW_HEIGHT - self.scroll + 1.,
                self.width - theme::GUTTER_WIDTH - FILE_SCROLL_GUTTER, theme::ROW_HEIGHT - 2.,
            ),
            (None, _) => (0., 0., self.width, self.height),
        };
        let right = (left + width).min(self.width);
        let bottom = (top + height).min(self.height);
        let top = top.max(0.);
        (right > left && bottom > top).then_some([left, top, right - left, bottom - top])
    }
}

#[derive(Default)]
struct DropOverlay {
    hover: Option<DropHover>,
    geometry: DropOverlayGeometry,
}

impl gpui::Render for DropOverlay {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut layer = div().absolute().inset_0().overflow_hidden();
        let Some(hover) = self.hover.as_ref() else { return layer };
        let accent = if hover.blocked.is_some() { theme::danger() } else { theme::accent() };
        let geometry = self.geometry;
        if let Some(row) = hover.row {
            if let Some([left, top, width, height]) = geometry.target_rect(Some(row)) {
                layer = layer.child(div().absolute().left(px(left)).top(px(top))
                    .w(px(width)).h(px(height)).rounded(px(5.))
                    .border_2().border_color(accent)
                    .bg(if hover.blocked.is_some() { theme::danger_background() } else { theme::band_fill() }));
            }
        } else {
            layer = layer.rounded(px(6.)).border_1().border_color(accent).bg(theme::band_fill());
        }
        let label = hover.label();
        layer.child(div().absolute().left(px(12.)).right(px(12.)).bottom(px(10.)).flex()
            .child(div().h(px(28.)).min_w(px(0.)).px(px(10.)).gap(px(8.)).rounded(px(5.))
                .flex().items_center().bg(theme::palette_card()).border_1().border_color(accent)
                .text_size(px(12.)).text_color(theme::text_primary())
                .children(hover.allowed_effect().map(|effect| {
                    let icon = match effect {
                        DropEffect::Copy => "copy",
                        DropEffect::Move => "forward",
                    };
                    div().flex_shrink_0().child(icon_font::icon(icon, 14., theme::text_primary()))
                }))
                .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(SharedString::from(label)))
                .children(hover.effect.is_some().then(|| div().flex_shrink_0().text_color(theme::text_secondary()).child(crate::tr_src!("filePanel", "Shift 切换"))))))
    }
}

struct IncomingDrop {
    sources: std::sync::Arc<drag_drop::DropSources>,
    modifiers: drag_drop::DropModifiers,
    preference: drag_drop::DropPreference,
    native: bool,
    position: Point<Pixels>,
}

pub(crate) fn drop_preference(settings: &bosun_core::Settings) -> drag_drop::DropPreference {
    use bosun_core::settings::{DROP_CROSS_VOLUME, DROP_SAME_VOLUME};
    let defaults = drag_drop::DropPreference::default();
    let read = |key, fallback| settings.get(key).and_then(serde_json::Value::as_str)
        .and_then(|value| DropEffect::parse(value).ok()).unwrap_or(fallback);
    drag_drop::DropPreference {
        same_volume: read(DROP_SAME_VOLUME, defaults.same_volume),
        cross_volume: read(DROP_CROSS_VOLUME, defaults.cross_volume),
    }
}

pub(crate) fn collect_drop_paths(paths: &ExternalPaths) -> drag_drop::DropSources {
    drag_drop::DropSources::new(paths.paths().iter().map(|path| path.to_string_lossy().into_owned()).collect())
}

/// F2 重命名浮层：一个自绘单行输入框。
///
/// 与文件列表共用焦点，组合输入交由 GPUI 的文本编辑器处理。
struct RenameBox {
    editor: gpui::Entity<address_bar::Editor>,
    /// 正在编辑的新名字。
    text: String,
    /// 原名字：Esc 取消、空名字回退、以及"没改就别提交"都要用它。
    original: String,
    /// 目标条目的完整路径（回车时按它提交 rename）。
    path: String,
    drive: Option<bosun_win::drives::DriveInfo>,
}

/// 删除确认浮层（Delete 与 Shift+Delete 共用）。
struct ConfirmDelete {
    paths: Vec<String>,
    /// 默认焦点在"取消"：永久删除不可撤销，误触的代价不对称。
    cancel_focused: bool,
    /// true = 永久删除（不进回收站）；false = 移到回收站（可还原）。
    /// 两种确认共用一套焦点/按键逻辑，只有文案与落盘参数不同。
    permanent: bool,
}

/// 平滑滚动动画：从 from 到 to，按 OutCubic 插值。
///
/// 不用每次滚轮都"落位"再补动画：Qt 的 animateTo 是从**当前** contentY 重启到新目标，
/// 所以连滚时内容始终连续，不会出现跳回旧目标的一帧。
struct ScrollAnim {
    from: f32,
    to: f32,
    started: Instant,
    duration: f32,
}

/// 滚动条的交互状态。透明度按"活跃/静置"两个目标值过渡（160ms），
/// 活跃 = 悬停 || 拖动 || 正在滚动 || 最近一次 poke 在 1200ms 内。
pub(crate) struct ScrollBarState {
    pub(crate) hovered: bool,
    pub(crate) dragging: bool,
    /// 按下时指针相对滑块顶端的偏移（Qt 的 grabOffset）：拖动期间不变，滑块才不会先跳一下。
    grab_offset: f32,
    /// 最近一次"有交互"的时刻（滚动/悬停/拖动都会刷新它）。
    last_poke: Instant,
    /// 当前透明度，渲染直接读它。
    pub(crate) alpha: f32,
    /// 淡入/淡出的起点、目标与起始时刻：透明度按 OutCubic 插值，
    /// **不按 tick 数累加**——16ms 节拍的实际间隔会被调度拉长，按拍数算会停在半路。
    fade_from: f32,
    fade_to: f32,
    fade_started: Instant,
    /// 最近一次拖动的指针局部 y：探针用相对位移（dy）连续拖动时要有个基准。
    pub(crate) last_pointer_y: f32,
}
/// 一次滚轮的处理结果（探针与断言共用）。
///
/// stepPx 是**这一拍想走的位移**（基准 × 速度倍率）。它不等于"最终 offset 增量"：
/// 平滑滚动是从当前 offset 重新起动画，连滚时前几拍的动画还没走完就被下一拍接管，
/// 所以落位后的总位移会略小于各拍 stepPx 之和——Qt 的手感就是这样，不是丢了像素。
#[derive(Debug, Clone, Copy, Default)]
pub struct WheelReport {
    /// 这一拍之前的 offset。
    pub before: f32,
    /// 这一拍之后的 offset（平滑滚动时是动画起点）。
    pub offset: f32,
    /// 这一拍的目标 offset（已夹到 0..max）。
    pub target: f32,
    /// 基准位移（一格 = 84，未乘倍率）。
    pub base_px: f32,
    /// 这一拍实际想走的位移（基准 × 倍率）。
    pub step_px: f32,
    /// 速度倍率（1.0–3.0）。
    pub gain: f32,
    /// EMA 速度估计值（px/ms）。
    pub speed: f32,
    /// 这一拍的动画时长（ms）。
    pub duration_ms: f32,
    /// 是否被判定成新手势（间隔 >200ms 或方向反转，速度归零）。
    pub reset: bool,
}

/// 文件面板状态。
pub(crate) fn is_file_shortcut(key: &str, modifiers: Modifiers) -> bool {
    modifiers.control && !modifiers.alt && !modifiers.platform
        && matches!(key, "a" | "c" | "v" | "x") && (!modifiers.shift || key == "c")
}

pub struct FilePanel {
    details: content::Details,
    controls: content::Controls,
    sizes: content::Sizes,
    browser: browser::Browser,
    pub(crate) selected_drive: Option<char>,
    pub model: DirModel,
    pub scroll: UniformListScrollHandle,
    pub list_focus: FocusHandle,
    search_editor: Option<(gpui::Entity<address_bar::Editor>, gpui::Subscription)>,
    search_open: bool,
    search_choice: usize,
    pub(crate) everything: crate::content_search::Search,
    search_limit: u32,
    address: Option<gpui::Entity<address_bar::Editor>>,
    address_request: u64,
    filter_text: String,
    view_mode: &'static str,
    /// 缩放只决定图标几何；分栏和综合视图保留各自的导航语义。
    zoom_level: i32,
    /// 图标边长的逻辑像素（随档位变，渲染直接读它）。
    icon_size: f32,
    /// 换档后要重新居中的行（下一帧几何算完后才落位，Qt 的 Qt.callLater）。
    pending_zoom_anchor: Option<usize>,
    /// 最近一次换档锚定的行（落位后仍保留，供 state 断言"当前行没被甩出视口"）。
    last_zoom_anchor: Option<usize>,
    /// 滚轮速度估计器（EMA）。
    wheel: WheelSpeed,
    /// 滚动/淡出参数（M5a：来自 settings，改完立即影响滚动）。
    tuning: ScrollTuning,
    /// Delete 是否先弹确认（settings `files.confirmTrash`）。
    confirm_trash: bool,
    /// Shift+Delete 是否先弹确认（settings `files.permanentDeleteConfirm`）。
    permanent_delete_confirm: bool,
    /// 面板时钟：滚轮时间戳与淡出计时都从这里取，避免每处各调 Instant::now。
    clock: Instant,
    /// 正在跑的平滑滚动（None = 静止）。
    scroll_anim: Option<ScrollAnim>,
    /// 滚动条交互与透明度状态。
    pub(crate) scrollbar: ScrollBarState,
    location: String,
    path: Option<PathBuf>,
    folder_views: crate::folder_views::SharedFolderViews,
    remember_folder_zoom: bool,
    recorded_view: Option<crate::folder_views::FolderView>,
    unfiltered_scroll: Option<f32>,
    loader: Option<Loader>,
    watched_refresh_pending: bool,
    watch_patch_count: u64,
    watch_reload_count: u64,
    /// 最后一次没走按名 patch 的原因（诊断探针，只在失败分支写）。
    watch_last_fallback: String,
    load_started: Instant,
    first_batch_seen: bool,
    first_batch_ms: u64,
    load_ms: u64,
    error: Option<String>,
    /// 载入完成后要恢复的选中路径（会话恢复）。
    restore_selection: Vec<String>,
    folder_selections: std::collections::VecDeque<(String, Vec<String>)>,
    reveal_parent_entry: bool,
    /// 载入完成后要恢复的滚动位置（逻辑像素）。
    restore_scroll: Option<f32>,
    /// 已经在 render 里排好队、等列表按全量行数布局后再设置一次的滚动位置。
    pending_scroll_apply: Option<f32>,
    list_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    band: Option<BandDrag>,
    icon_cols: usize,
    icon_cell_width: f32,
    /// 网格单元高度：由「实际列宽 + 图标边长」按 Qt 公式现算，每帧在 render_pane 更新。
    icon_cell_height: f32,
    /// 悬停行（None = 没有悬停）。由行的 on_hover 与探针 hover 共同写入，
    /// 渲染只读它——这样截图里的 hover 色与 state.hoverRow 不可能各说各话。
    hover_row: Option<usize>,
    /// 过滤框当前是否有焦点：render_pane 每帧抄一份，state.filterFocused 读它。
    /// 也是"按键该进过滤框还是进列表"的分流依据（Qt 的 textInputFocused() 守卫）。
    pub(crate) filter_focused: bool,
    /// 最近一帧的 DPI 缩放比：图标/缩略图按它换算物理像素，行渲染里拿不到 Window。
    icon_scale: f32,
    /// 图标与缩略图（后台线程 + LRU）；行只请求视口内的条目。
    pub(crate) icons: IconState,
    /// Material 类型图标（SVG → 按目标尺寸光栅化后缓存）；与 Shell 图标各管一半。
    material: file_icons::MaterialIcons,
    /// 右键菜单请求：真正弹菜单要等这一次事件派发结束（见 request_menu）。
    pending_menu: Option<PendingMenu>,
    /// 左键按在行上，还没到拖出阈值。
    drag_press: Option<RowPress>,
    /// 阈值已过，等 App 借用释放后调 DoDragDrop 的模型行号。
    pending_drag_row: Option<usize>,
    /// DoDragDrop 正在跑：期间重入的鼠标事件全部忽略（模态消息循环会重入 GPUI）。
    dragging: bool,
    /// 外部文件拖入时的悬停状态（高亮层与状态栏提示都用它）。
    drop_overlay: gpui::Entity<DropOverlay>,
    drop_hover: Option<DropHover>,
    hover_folder_since: Option<Instant>,
    incoming_drop: Option<IncomingDrop>,
    list_ready_at: Option<Instant>,
    load_animation: usize,
    /// 拖出吞掉一次 click：OLE 的模态循环不保证 mouse-up 走 GPUI，万一走回来了
    /// 不能让它把"拖动"当成"点开"。
    pub(crate) suppress_click_row: Option<usize>,
    /// 最近一次拖出/拖入的结果提示（下一次操作覆盖）。
    status_message: Option<String>,
    /// 拖出时的条目数，只用于状态栏文案。
    drag_item_count: usize,
    /// 当前文件操作的进度（来自 bosun_win::file_ops 的快照）；None = 队列空闲，浮层隐藏。
    io_progress: Option<Progress>,
    /// 上次看到的队列版本号：变了才重建浮层与状态栏文案。
    io_version: u64,
    /// F2 的重命名输入浮层（None = 没有浮层）。
    rename_box: Option<RenameBox>,
    /// Shift+Delete 的确认浮层（默认焦点在"取消"）。
    confirm_delete: Option<ConfirmDelete>,
    pub dirty: bool,
    /// 页签元数据。活动页签的实时状态以本结构为准（location/view/scroll/selection/sort），
    /// 非活动页签只在这里保存快照，切回去时重新载入。
    tab_keys: Vec<usize>,
    next_tab_key: usize,
    tab_strip: crate::motion::TabStrip,
    filter_reveal: crate::motion::Reveal,
    filter_height: f32,
    filter_preview: String,
    pub(crate) tabs: Vec<TabState>,
    active_tab: usize,
}

impl FilePanel {
    pub fn new(init: PanelInit, cx: &mut Context<RootView>) -> Self {
        // begin_load 会清空恢复队列（换目录等于放弃旧恢复）；初始这一次要在它之后把
        // 会话里的选中/滚动补回去。
        let restore_selection = init.selected.clone();
        let restore_scroll = init.scroll_offset;
        // 旧会话（M1a）没有 tabs：按顶层字段补一个，保证"每个窗格至少一个页签"。
        let mut tabs = init.tabs;
        if tabs.is_empty() {
            tabs.push(TabState {
                location: init.location.clone(),
                view_mode: init.view_mode.clone(),
                file_zoom_level: Some(init.zoom_level),
                scroll_offset: init.scroll_offset.max(0.0) as f64,
                selected: init.selected.clone(),
                sort_key: init.sort.key.as_str().to_string(),
                sort_descending: init.sort.descending,
                ..TabState::default()
            });
        }
        let active_tab = init.active_tab.min(tabs.len().saturating_sub(1));
        // 保留旧会话根据档位区分图标与详情的规则；分栏单独记录模式。
        let mut zoom_level = theme::clamp_zoom(init.zoom_level);
        if init.view_mode == "icons" && zoom_level == -1 {
            zoom_level = theme::ZOOM_DEFAULT;
        }
        let view_mode = match init.view_mode.as_str() {
            "columns" => "columns", "combined" => "combined",
            _ if zoom_level == -1 => "details", _ => "icons"
        };
        let (_cell_width, icon_size, cell_height) = theme::zoom_geometry(zoom_level);
        let tuning = init.tuning;
        let mut panel = Self {
            model: DirModel::new(init.show_hidden, init.sort),
            scroll: UniformListScrollHandle::new(),
            list_focus: cx.focus_handle(),
            search_editor: None,
            search_open: false,
            search_choice: 0,
            everything: Default::default(),
            selected_drive: None,
            search_limit: init.search_limit,
            address: None,
            address_request: 0,
            filter_text: String::new(),
            view_mode,
            details: Default::default(),
            controls: Default::default(),
            sizes: Default::default(),
            browser: Default::default(),
            zoom_level,
            icon_size,
            pending_zoom_anchor: None,
            last_zoom_anchor: None,
            wheel: WheelSpeed::new(),
            // 初值取默认参数：设置由 RootView 在构造后立刻推送（apply_panel_settings），
            // 首帧之前就已经是用户的取值，不会闪一帧默认参数。
            tuning,
            confirm_trash: false,
            permanent_delete_confirm: true,
            clock: Instant::now(),
            scroll_anim: None,
            scrollbar: ScrollBarState {
                hovered: false,
                dragging: false,
                grab_offset: 0.0,
                // 初始就是静置：首帧不该有一条亮着的滚动条。
                last_poke: Instant::now() - Duration::from_millis(tuning.fade_delay_ms),
                alpha: tuning.idle_opacity,
                fade_from: tuning.idle_opacity,
                fade_to: tuning.idle_opacity,
                fade_started: Instant::now(),
                last_pointer_y: 0.0,
            },
            location: String::new(),
            path: None,
            folder_views: init.folder_views,
            remember_folder_zoom: init.remember_folder_zoom,
            recorded_view: None,
            unfiltered_scroll: None,
            loader: None,
            watched_refresh_pending: false,
            watch_patch_count: 0,
            watch_reload_count: 0,
            watch_last_fallback: String::new(),
            load_started: Instant::now(),
            first_batch_seen: false,
            first_batch_ms: 0,
            load_ms: 0,
            error: None,
            restore_selection: init.selected,
            folder_selections: Default::default(),
            reveal_parent_entry: false,
            restore_scroll: if init.scroll_offset > 0.0 {
                Some(init.scroll_offset)
            } else {
                None
            },
            pending_scroll_apply: None,
            list_bounds: Rc::new(Cell::new(None)),
            band: None,
            icon_cols: 1,
            icon_cell_width: theme::ZOOM_CELL_WIDTHS[theme::ZOOM_DEFAULT as usize],
            icon_cell_height: cell_height,
            hover_row: None,
            filter_focused: false,
            icon_scale: 1.0,
            icons: IconState::new(),
            material: file_icons::MaterialIcons::new(),
            pending_menu: None,
            drag_press: None,
            pending_drag_row: None,
            dragging: false,
            drop_overlay: gpui::AppContext::new(cx, |_| DropOverlay::default()),
            drop_hover: None,
            hover_folder_since: None,
            incoming_drop: None,
            load_animation: 0,
            list_ready_at: None,
            suppress_click_row: None,
            status_message: None,
            drag_item_count: 0,
            io_progress: None,
            io_version: 0,
            rename_box: None,
            confirm_delete: None,
            dirty: false,
            tab_keys: (0..tabs.len()).collect(),
            next_tab_key: tabs.len(),
            tab_strip: Default::default(),
            filter_reveal: Default::default(),
            filter_height: 40.,
            filter_preview: String::new(),
            tabs,
            active_tab,
        };

        if !init.location.trim().is_empty() {
            match parse_location(&init.location) {
                Ok(location) => panel.begin_load(&location),
                Err(message) => {
                    panel.error = Some(message);
                    panel.location = init.location;
                }
            }
        }
        panel.restore_selection = restore_selection;
        panel.browser.ratio=panel.active_tab_state().combined_ratio;
        panel.browser.stack.ratio=panel.active_tab_state().column_width_ratio;
        panel.restore_scroll = if restore_scroll > 0.0 {
            Some(restore_scroll)
        } else {
            None
        };
        if init.restore_folder_view {
            panel.restore_folder_view();
        } else {
            panel.restore_details();
            panel.recorded_view = Some(panel.folder_view());
        }
        // 初始载入不是"用户动作"：不置 dirty，否则首帧会把还没恢复的选中/滚动
        // （都是 0）写回会话，进程被强杀时就把用户的会话冲掉了。
        panel.dirty = false;
        panel
    }

    // ---- 载入 ----

    fn begin_load(&mut self, location: &Location) {
        self.remember_browser_departure(location);
        self.browser.focus=None;
        self.browser.press=None;
        self.browser.upper_band = None;
        self.browser.upper_press = false;
        self.browser.pending_drag=None;
        self.sizes = Default::default();
        self.controls = Default::default();
        self.watched_refresh_pending = false;
        self.drop_hover = None;
        self.hover_folder_since = None;
        self.incoming_drop = None;
        self.load_animation = self.load_animation.wrapping_add(1);
        self.list_ready_at = None;
        self.address = None;
        self.search_editor = None;
        self.search_open = false;
        self.search_choice = 0;
        self.everything.reset();
        self.filter_text.clear();
        self.filter_focused = false;
        self.unfiltered_scroll = None;
        self.recorded_view = None;
        self.scroll_anim = None;
        self.pending_zoom_anchor = None;
        self.restore_scroll = None;
        self.pending_scroll_apply = None;
        self.set_scroll_offset(0.0);
        // 切到虚拟页时也要结束手势，旧列表的下标不能留给下一次导航。
        self.band = None;
        // 导航和后台刷新都会替换模型，旧对话框里的路径不能继续生效。
        self.confirm_delete = None;
        self.rename_box = None;
        let Location::Fs(path) = location else {
            // 虚拟位置（thispc: / recycle:）没有目录可枚举：清空列表模型，
            // 由 render_pane 换成对应的页面；它们的后台数据在主线程的 poll 里预热。
            self.location = location.to_uri();
            self.path = None;
            self.error = None;
            self.model.reset();
            self.loader = None;
            self.icons.abandon();
            self.dirty = true;
            return;
        };
        self.location = location.to_uri();
        self.path = Some(path.clone());
        self.model.reset();
        self.filter_text.clear();
        self.error = None;
        self.load_started = Instant::now();
        self.first_batch_seen = false;
        self.first_batch_ms = 0;
        self.load_ms = 0;
        self.restore_selection.clear();
        self.reveal_parent_entry = false;
        // 旧目录的图标还在排队时结果已经没有意义；作废掉，别让它们占住 4 个线程。
        self.icons.abandon();
        self.loader = Some(spawn_loader(path.clone()));
        self.dirty = true;
    }

    fn folder_view(&self) -> crate::folder_views::FolderView {
        let sort = self.model.sort_spec();
        // 分栏档位属于工作区标签页，不能改写普通视图对同一路径的缩放偏好。
        let zoom = if self.is_browser() {
            self.path.as_deref().and_then(|path| self.folder_views.borrow().get(path)?.zoom)
        } else {
            self.remember_folder_zoom.then_some(self.zoom_level)
        };
        crate::folder_views::FolderView {
            details: self.details.clone(),
            zoom,
            sort_key: sort.key.as_str().to_owned(),
            descending: sort.descending,
            scroll: self.unfiltered_scroll.unwrap_or_else(|| self.restorable_scroll()).round(),
        }
    }

    fn restorable_scroll(&self) -> f32 {
        self.restore_scroll.or(self.pending_scroll_apply).unwrap_or_else(|| self.scroll_offset()).max(0.0)
    }

    pub(crate) fn remember_folder_view(&mut self) {
        let Some(path) = self.path.as_deref() else { return };
        if self.error.is_some() {
            return;
        }
        let state = self.folder_view();
        let mut views = self.folder_views.borrow_mut();
        if self.recorded_view.as_ref() != Some(&state) || views.get(path).is_none() {
            views.record(path, state.clone());
        }
        self.recorded_view = Some(state);
    }

    pub(crate) fn set_remember_folder_zoom(&mut self, enabled: bool) {
        if self.remember_folder_zoom != enabled {
            self.remember_folder_zoom = enabled;
            if let Some(recorded) = self.recorded_view.as_mut() {
                recorded.zoom = enabled.then_some(self.zoom_level);
            }
        }
    }

    fn restore_folder_view(&mut self) {
        self.restore_details();
        let state = self.path.as_deref().and_then(|path| self.folder_views.borrow().get(path).cloned());
        if let Some(state) = state {
            if let Some(zoom) = state.zoom.filter(|_| self.remember_folder_zoom && !self.is_browser()) {
                self.apply_zoom(zoom);
                self.sync_groups();
            }
            if let Some(key) = SortKey::parse(&state.sort_key) {
                self.model.set_sort(key, state.descending);
            }
            self.restore_scroll = (state.scroll > 0.0).then_some(state.scroll);
        }
        // Merely loading a path in another split must not overwrite a more
        // recent view saved by the split where the user was working.
        self.recorded_view = Some(self.folder_view());
    }

    fn navigate_to(&mut self, location: &Location) {
        let previous = self.path.clone();
        if previous.is_some() && self.loader.is_none() {
            self.folder_selections.retain(|(uri, _)| uri != &self.location);
            if let Some(paths) = self.model.selection_for_session(128).filter(|p| !p.is_empty()) {
                self.folder_selections.push_front((self.location.clone(), paths));
                self.folder_selections.truncate(32);
            }
        }
        self.remember_folder_view();
        self.begin_load(location);
        self.restore_folder_view();
        if let Some((_, paths)) = self.folder_selections.iter().find(|(uri, _)| uri == &self.location) {
            self.restore_selection.clone_from(paths);
        }
        if let Some(child) = previous.filter(|p| self.path.is_some() && p.parent() == self.path.as_deref()) {
            let child = child.to_string_lossy().replace('/', "\\");
            if !self.restore_selection.iter().any(|path| path.eq_ignore_ascii_case(&child)) {
                self.restore_selection = vec![child];
            }
            self.reveal_parent_entry = true;
        }
    }

    pub(crate) fn directory_path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }

    pub(crate) fn refresh_watched_directory(&mut self) {
        let Some(path) = self.path.clone() else { return };
        if self.loader.is_some() {
            self.watched_refresh_pending = true;
            return;
        }
        self.watch_reload_count = self.watch_reload_count.saturating_add(1);
        let mut loader = spawn_loader(path);
        loader.replacement = Some(Vec::new());
        self.loader = Some(loader);
    }

    /// W3：把一次目录事件尽量收成对直接子项的 re-stat 补丁；任何前置条件
    /// （正在载入/过滤中/Everything/事件超出本目录/批量溢出/stat 失败）都不猜，
    /// 返回 false 让 RootView 走原来的整目录 reload。
    pub(crate) fn apply_watch_changes(&mut self, changes: &crate::directory_watch::Changes) -> bool {
        let Some(directory) = self.path.clone() else { return false; };
        if changes.all() { self.watch_last_fallback = "changes-all".into(); return false; }
        if self.loader.is_some() { self.watch_last_fallback = "loader-active".into(); return false; }
        if self.model.loading() { self.watch_last_fallback = "model-loading".into(); return false; }
        if !self.model.loaded() { self.watch_last_fallback = "model-not-loaded".into(); return false; }
        if self.everything.active() { self.watch_last_fallback = "everything-active".into(); return false; }
        if !self.filter_text.is_empty() || !self.model.filter().is_empty() {
            self.watch_last_fallback = "filter-active".into(); return false;
        }
        let raw = changes.raw_paths();
        if raw.is_empty() { self.watch_last_fallback = "raw-empty".into(); return false; }
        if raw.len() > 128 { self.watch_last_fallback = format!("raw-overflow:{}", raw.len()); return false; }
        let dir_key = bosun_core::normalize_path(&directory.to_string_lossy()).to_lowercase();
        let mut seen = HashSet::new();
        let mut updates: Vec<(String, Option<Entry>)> = Vec::with_capacity(raw.len());
        for path in raw {
            let raw_key = bosun_core::normalize_path(&path.to_string_lossy()).to_lowercase();
            // 被监视目录自身的 mtime 变化不是它的子项变化；不应因为这条伴随事件放弃整批 patch。
            if raw_key == dir_key { continue; }
            let Some(parent) = path.parent() else { self.watch_last_fallback = "no-parent".into(); return false; };
            let parent_key = bosun_core::normalize_path(&parent.to_string_lossy()).to_lowercase();
            if parent_key != dir_key { self.watch_last_fallback = format!("other-directory:{}", path.display()); return false; }
            let Some(name) = path.file_name() else { self.watch_last_fallback = "no-file-name".into(); return false; };
            let child = directory.join(name);
            let child_key = child.to_string_lossy().to_lowercase();
            if !seen.insert(child_key) { continue; }
            let fresh = match bosun_core::entry::stat_entry(&child) {
                Ok(entry) => Some(entry),
                Err(EntryError::NotFound) => None,
                Err(error) => { self.watch_last_fallback = format!("stat:{}", error.kind()); return false; }
            };
            updates.push((child.to_string_lossy().into_owned(), fresh));
        }
        if updates.is_empty() { return true; }
        for (path,_) in &updates {
            self.sizes.invalidate(path);
            self.model.folder_bytes.remove(path);
        }
        if self.model.patch_children(updates) {
            self.watch_patch_count = self.watch_patch_count.saturating_add(1);
            true
        } else {
            self.watch_last_fallback = "patch-rejected".into();
            false
        }
    }

    /// 主线程收批次。返回是否应该重绘。
    pub fn poll_loader(&mut self, workspace_band: bool, cx: &mut Context<RootView>) -> bool {
        if self.loader.as_ref().is_some_and(|loader| loader.replacement.is_some())
            && (workspace_band || self.band.is_some() || self.drag_press.is_some())
        {
            return false;
        }
        let Some(mut loader) = self.loader.take() else {
            return false;
        };

        let mut changed = false;
        let mut done: Option<Result<(), EntryError>> = None;
        let mut drained = 0usize;
        loop {
            match loader.rx.try_recv() {
                Ok(LoadMsg::Batch(batch)) => {
                    if let Some(replacement) = &mut loader.replacement {
                        replacement.extend(batch);
                    } else {
                        if !batch.is_empty() && !self.first_batch_seen {
                            self.first_batch_seen = true;
                            self.list_ready_at = Some(Instant::now());
                            self.first_batch_ms = self.load_started.elapsed().as_millis() as u64;
                        }
                        self.model.append(batch);
                        changed = true;
                    }
                    drained += 1;
                    // 一帧最多搬 8 块（≈1.6 万项），避免单帧被十万项的反序列化/搬移卡住。
                    if drained >= 8 {
                        break;
                    }
                }
                Ok(LoadMsg::Done(result)) => {
                    done = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err(EntryError::Win32(0)));
                    break;
                }
            }
        }

        if let Some(result) = done {
            if let Some(entries) = loader.replacement.take() {
                // Keep showing the old snapshot while enumerating. Preserve the
                // live filter and the selection by path when swapping snapshots.
                self.restore_scroll = Some(self.scroll_offset());
                self.band = None;
                self.drag_press = None;
                self.hover_row = None;
                self.sizes = Default::default();
                self.model.folder_bytes.clear();
                self.model.refresh_entries(entries);
            } else {
                self.load_ms = self.load_started.elapsed().as_millis() as u64;
                self.model.finish_load();
            }
            match result {
                Ok(()) => self.error = None,
                Err(err) => self.error = Some(err.message()),
            }
            if !self.restore_selection.is_empty() {
                self.model.select_paths(&self.restore_selection);
                if self.reveal_parent_entry && self.model.current_row().is_none() && self.model.selected_count()>0 {
                    self.details.group.collapsed.clear();
                    self.sync_groups();
                    self.model.select_paths(&self.restore_selection);
                }
                self.restore_selection.clear();
            }
            if std::mem::take(&mut self.reveal_parent_entry) {
                if let Some(row) = self.model.current_row() {
                    let height = if self.is_grid() { self.icon_cell_height } else { theme::ROW_HEIGHT };
                    let y = self.list_item_for_row(row) as f32 * height;
                    let view = self.list_height().max(height);
                    let offset = self.restore_scroll.unwrap_or_default();
                    if y < offset || y + height > offset + view {
                        self.restore_scroll = Some((y - (view - height) / 2.).max(0.));
                    }
                }
            }
            if let Some(offset) = self.restore_scroll.take() {
                // 这里只排队；真正 set_offset 放在下一帧 render 里——那一帧列表已经
                // 按全量行数布局，prepaint 的 max_offset 才是对的，否则会被夹成 0。
                self.pending_scroll_apply = Some(offset);
            }
            if std::mem::take(&mut self.watched_refresh_pending) {
                self.refresh_watched_directory();
            }
            changed = true;
        } else {
            self.loader = Some(loader);
        }

        if changed {
            cx.notify();
        }
        changed
    }

    pub fn is_loading(&self) -> bool {
        self.loader.is_some()
    }

    /// 主线程收图标结果。返回是否应该重绘。
    pub fn poll_icons(&mut self, cx: &mut Context<RootView>) -> bool {
        let accepted = self.icons.poll();
        if accepted > 0 {
            cx.notify();
            return true;
        }
        false
    }

    /// 还有图标在加载：轮询间隔据此从 200ms 降到 15ms。
    pub fn icons_busy(&self) -> bool {
        self.icons.is_busy()
    }

    // ---- 查询 ----

    pub fn metrics(&self) -> PanelMetrics {
        let offset = self.scroll_offset();
        let row_height = if self.is_grid() {
            self.icon_cell_height
        } else {
            theme::ROW_HEIGHT
        };
        let scrollbar = self.scrollbar_metrics();
        PanelMetrics {
            location: self.location.clone(),
            entry_count: self.model.entry_count(),
            model_count: self.model.row_count(),
            content_view:self.content_metrics(),
            selected_count: self.model.selected_count(),
            selected_bytes: self.model.selected_bytes(),
            view_mode: self.view_mode.to_string(),
            scroll_offset: offset,
            scroll_row: (offset / row_height).floor().max(0.0) as usize,
            zoom_level: self.zoom_level,
            grid_cell: self.grid_cell_text(),
            // 一格 = 120 × wheelStep：settings 改完这里立刻跟着变（断言读的就是它）。
            wheel_step_px: self.tuning.wheel_notch_px(),
            scrollbar_visible: scrollbar.visible,
            scrollbar_thumb: scrollbar.thumb_height,
            scrollbar_alpha: self.scrollbar.alpha,
            zoom_anchor_row: self.last_zoom_anchor,
            viewport_height: self.list_height(),
            grid_cols: self.icon_cols.max(1),
            grid_cell_width: self.icon_cell_width,
            grid_cell_height: self.icon_cell_height,
            load_ms: self.load_ms,
            first_batch_ms: self.first_batch_ms,
            sort_ms: self.model.sort_ms(),
            loading: self.loader.is_some(),
            error: self.error.clone(),
            filter: self.filter_text.clone(),
            watch_patches: self.watch_patch_count,
            watch_full_reloads: self.watch_reload_count,
            watch_last_fallback: self.watch_last_fallback.clone(),
            icon_cache: self.icons.stats(),
            thumbs_enabled: self.icons.thumbs_enabled(),
            status_message: self.status_message.clone(),
            overlay: if self.rename_box.is_some() {
                Some("rename".to_string())
            } else if self.confirm_delete.is_some() {
                Some("confirm".to_string())
            } else {
                None
            },
            rename_text: self.rename_box.as_ref().map(|rename| rename.text.clone()),
            confirm_count: self
                .confirm_delete
                .as_ref()
                .map(|confirm| confirm.paths.len())
                .unwrap_or(0),
            undo_depth: bosun_core::undo::depth(),
            band_threshold: BAND_THRESHOLD_DIP,
            blank_clear_delay_ms: BLANK_CLEAR_DELAY_MS,
            hover_row: self.hover_row,
            accent_bar_rows: accent_bar_rows(&self.model),
            selected_rows: self.model.selected_rows(usize::MAX),
            filter_focused: self.filter_focused,
            band_active: self.band.as_ref().map(|band| band.moved).unwrap_or(false),
        }
    }

    pub fn view_mode(&self) -> &'static str {
        self.view_mode
    }

    pub fn location(&self) -> &str {
        &self.location
    }

    pub fn filter_text(&self) -> &str {
        &self.filter_text
    }

    pub fn scroll_offset(&self) -> f32 {
        let state = self.scroll.0.borrow();
        let value = -f32::from(state.base_handle.offset().y);
        // 顶端时 offset 是 -0.0，直接透出去会在 JSON 里变成 -0，断言读起来别扭。
        if value == 0.0 {
            0.0
        } else {
            value
        }
    }

    /// 把模型行号换算成 uniform_list 的条目下标（图标视图一行是多个格子）。
    fn list_item_for_row(&self, row: usize) -> usize {
        if self.is_grid() {
            row / self.icon_cols.max(1)
        } else {
            self.model.display_row(row)
        }
    }

    fn scroll_to_model_row(&self, row: usize) {
        self.scroll
            .scroll_to_item(self.list_item_for_row(row), ScrollStrategy::Nearest);
    }

    /// 把模型行精确滚到视口顶部（探针定位用）。直接算像素偏移，保证命令返回时
    /// state 读到的就是最终值。
    fn scroll_to_model_row_top(&mut self, row: usize) {
        let offset = if self.is_grid() {
            ((row / self.icon_cols.max(1)) as f32) * self.icon_cell_height
        } else {
            self.model.display_row(row) as f32 * theme::ROW_HEIGHT
        };
        self.set_scroll_offset(offset);
    }

    /// 把活动页签的实时状态写回 `tabs`。保存会话、切页签、关页签之前都要先走它：
    /// 同一份状态只能有一个真值来源（活动页签是实时结构，其余是快照）。
    pub(crate) fn remove_tab_for_move(&mut self, index: usize, cx: &mut Context<RootView>) -> Option<TabState> {
        if index >= self.tabs.len() { return None; }
        self.sync_active_tab();
        let tab = self.tabs[index].clone();
        if self.tabs.len() > 1 { self.close_tab(index, cx); }
        Some(tab)
    }

    fn push_tab_key(&mut self) {
        self.tab_keys.push(self.next_tab_key);
        self.next_tab_key += 1;
    }

    pub(crate) fn receive_tab(&mut self, tab: TabState, cx: &mut Context<RootView>) {
        self.sync_active_tab();
        self.tabs.push(tab);
        self.push_tab_key();
        self.active_tab = self.tabs.len() - 1;
        self.apply_active_tab(cx);
    }

    pub(crate) fn reorder_tab(&mut self, from: usize, to: usize) -> bool {
        if !crate::shell::move_item(&mut self.tabs, from, to) {
            return false;
        }
        crate::shell::move_item(&mut self.tab_keys, from, to);
        let active = self.active_tab;
        self.active_tab = if active == from {
            to
        } else if from < active && active <= to {
            active - 1
        } else if to <= active && active < from {
            active + 1
        } else {
            active
        };
        true
    }

    pub(crate) fn sync_active_tab(&mut self) {
        self.remember_folder_view();
        let spec = self.model.sort_spec();
        let scroll = self.unfiltered_scroll.unwrap_or_else(|| self.restorable_scroll()) as f64;
        let selected = self
            .model
            .selection_for_session(SESSION_SELECTION_LIMIT)
            .unwrap_or_default();
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.location = self.location.clone();
            tab.view_mode = self.view_mode.to_string();
            tab.file_zoom_level = Some(self.zoom_level);
            tab.combined_ratio=self.browser.ratio;
            tab.column_width_ratio=self.browser.stack.ratio;
            if self.zoom_level>=0 {tab.last_icon_zoom=self.zoom_level;}
            tab.scroll_offset = scroll;
            tab.selected = selected;
            tab.sort_key = spec.key.as_str().to_string();
            tab.sort_descending = spec.descending;
        }
    }

    pub fn to_pane_state(&self, id: &str) -> PaneState {
        let mut pane = PaneState {
            id: id.to_string(),
            location: self.location.clone(),
            view_mode: self.view_mode.to_string(),
            file_zoom_level: self.zoom_level,
            scroll_offset: self.unfiltered_scroll.unwrap_or_else(|| self.restorable_scroll()) as f64,
            selected: self
                .model
                .selection_for_session(SESSION_SELECTION_LIMIT)
                .unwrap_or_default(),
            sort_key: self.model.sort_spec().key.as_str().to_string(),
            sort_descending: self.model.sort_spec().descending,
            tabs: self.tabs.clone(),
            active_tab: self.active_tab,
        };
        // 顶层的实时值覆盖 tabs 里的活动页签，再按活动页签回写顶层字段（两者必须一致）。
        if let Some(tab) = pane.tabs.get_mut(pane.active_tab) {
            tab.location = pane.location.clone();
            tab.view_mode = pane.view_mode.clone();
            tab.file_zoom_level = Some(pane.file_zoom_level);
            tab.combined_ratio=self.browser.ratio;
            tab.column_width_ratio=self.browser.stack.ratio;
            if self.zoom_level>=0 {tab.last_icon_zoom=self.zoom_level;}
            tab.scroll_offset = pane.scroll_offset;
            tab.selected = pane.selected.clone();
            tab.sort_key = pane.sort_key.clone();
            tab.sort_descending = pane.sort_descending;
        }
        pane.sync_active_tab();
        pane
    }

    pub fn active_tab_state(&self) -> &TabState {
        &self.tabs[self.active_tab.min(self.tabs.len().saturating_sub(1))]
    }

    fn active_tab_state_mut(&mut self) -> &mut TabState {
        let index = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[index]
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    /// 页签栏的标题与活动标记。活动页签取实时位置：它才是用户眼前那一个。
    pub(crate) fn motion_state(&self) -> serde_json::Value {
        serde_json::json!({
            "tabs": self.tab_strip.fractions(),
            "search": self.filter_reveal.value,
        })
    }

    pub fn tab_entries(&self) -> Vec<(usize, String, bool)> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let location = if index == self.active_tab {
                    self.location.as_str()
                } else {
                    tab.location.as_str()
                };
                (index, tab_title(location), index == self.active_tab)
            })
            .collect()
    }

    pub(crate) fn tab_location(&self, index: usize) -> Option<&str> {
        self.tabs.get(index).map(|tab| {
            if index == self.active_tab { self.location.as_str() } else { tab.location.as_str() }
        })
    }

    pub fn can_go_back(&self) -> bool {
        self.active_tab_state().can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.active_tab_state().can_go_forward()
    }

    fn record_history(&mut self, uri: &str) {
        let current = self.location.clone();
        let tab = self.active_tab_state_mut();
        if tab.history.is_empty() && !current.is_empty() && current != uri {
            tab.push_history(&current);
        }
        tab.push_history(uri);
    }

    /// 切到某个页签：先把当前页签的实时状态存回快照，再按目标页签的位置/视图/选中/滚动重新载入。
    pub fn switch_tab(&mut self, index: usize, cx: &mut Context<RootView>) -> bool {
        if index >= self.tabs.len() || index == self.active_tab {
            return false;
        }
        self.sync_active_tab();
        self.active_tab = index;
        self.apply_active_tab(cx);
        true
    }

    /// 新页签沿用当前页签的位置/视图/排序，但**不继承**历史与选中：那是上一个页签的事。
    pub fn new_tab(&mut self, cx: &mut Context<RootView>) -> bool {
        self.sync_active_tab();
        let current = self.tabs[self.active_tab].clone();
        let location = match Location::parse(&current.location) {
            Ok(Location::Preview(path)) => path.parent()
                .map(|parent| Location::Fs(parent.to_path_buf()).to_uri())
                .unwrap_or_else(|| Location::ThisPc.to_uri()),
            Ok(Location::GitDiff(diff)) => Location::Fs(diff.root).to_uri(),
            Ok(Location::BatchRename(_)) => self.batch_rename_source_location(),
            _ => current.location,
        };
        self.tabs.push(TabState {
            location,
            view_mode: current.view_mode,
            file_zoom_level: current.file_zoom_level,
            combined_ratio:current.combined_ratio,
            column_zoom:current.column_zoom,
            combined_top_zoom:current.combined_top_zoom,
            combined_bottom_zoom:current.combined_bottom_zoom,
            column_width_ratio:current.column_width_ratio,
            last_icon_zoom:current.last_icon_zoom,
            sort_key: current.sort_key,
            sort_descending: current.sort_descending,
            ..TabState::default()
        });
        self.push_tab_key();
        self.active_tab = self.tabs.len() - 1;
        self.apply_active_tab(cx);
        self.restore_folder_view();
        true
    }

    pub(crate) fn batch_rename_source_location(&self) -> String {
        self.tabs[..self.active_tab].iter().rev()
            .find(|tab| tab.location.starts_with("fs:"))
            .map(|tab| tab.location.clone())
            .unwrap_or_else(|| Location::ThisPc.to_uri())
    }

    /// 打开一个新位置时直接载入目标，避免先枚举当前目录再取消。
    pub fn new_tab_at(&mut self, target: &str, cx: &mut Context<RootView>) -> Result<String, String> {
        let location = parse_location(target)?;
        let uri = location.to_uri();
        self.sync_active_tab();
        let mut tab = TabState::new(&uri);
        tab.push_history(&uri);
        self.tabs.push(tab);
        self.push_tab_key();
        self.active_tab = self.tabs.len() - 1;
        self.begin_load(&location);
        self.restore_folder_view();
        cx.notify();
        Ok(uri)
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<RootView>) -> bool {
        // 最后一个标签页由 RootView 关闭整个窗格，保持布局树与窗格状态同步。
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.sync_active_tab();
        self.tabs.remove(index);
        self.tab_keys.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
        } else if index == self.active_tab {
            self.active_tab = self.active_tab.min(self.tabs.len() - 1);
            self.apply_active_tab(cx);
        }
        self.dirty = true;
        cx.notify();
        true
    }

    pub(crate) fn reset_for_empty_workspace(&mut self, cx: &mut Context<RootView>) {
        self.remember_folder_view();
        self.tabs = vec![TabState::default()];
        self.tab_keys.clear();
        self.push_tab_key();
        self.tab_strip.reset_empty();
        self.active_tab = 0;
        self.apply_active_tab(cx);
    }

    pub fn next_tab(&mut self, cx: &mut Context<RootView>) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        let next = (self.active_tab + 1) % self.tabs.len();
        self.switch_tab(next, cx)
    }

    /// Ctrl+Shift+Tab：反向切页签。
    pub fn prev_tab(&mut self, cx: &mut Context<RootView>) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        let prev = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
        self.switch_tab(prev, cx)
    }

    pub(crate) fn apply_active_tab(&mut self, cx: &mut Context<RootView>) {
        let tab = self.active_tab_state();
        let zoom = tab.file_zoom_level.unwrap_or_else(|| {
            if tab.view_mode() == "icons" { theme::ZOOM_DEFAULT } else { -1 }
        });
        let spec = tab.sort_spec();
        let mode = tab.view_mode();
        let ratio = tab.combined_ratio;
        let column_width_ratio=tab.column_width_ratio;
        let scroll=tab.scroll_offset;
        match parse_location(&tab.location) {
            Ok(location) => {
                self.begin_load(&location);
                self.apply_zoom(zoom);
                self.browser.ratio=ratio;
                self.browser.stack.reset();
                self.browser.stack.ratio=column_width_ratio;
                if matches!(mode,"columns"|"combined") { self.view_mode=mode; }
                self.restore_details();
                self.model.set_sort(spec.key, spec.descending);
                // begin_load 清空了恢复队列，目标页签的选中/滚动要在它之后补回去。
                self.restore_selection = self.active_tab_state().selected.clone();
                self.restore_scroll = if scroll > 0.0 {
                    Some(scroll as f32)
                } else {
                    None
                };
                self.recorded_view = Some(self.folder_view());
            }
            Err(message) => {
                self.location = tab.location.clone();
                self.path = None;
                self.error = Some(message);
                self.model.reset();
                self.loader = None;
            }
        }
        self.dirty = true;
        cx.notify();
    }

    pub fn go_back(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(target) = self.active_tab_state().back_target().map(str::to_string) else {
            return false;
        };
        let Ok(location) = parse_location(&target) else {
            return false;
        };
        self.navigate_to(&location);
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.history_index -= 1;
        }
        self.dirty = true;
        cx.notify();
        true
    }

    pub fn go_forward(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(target) = self.active_tab_state().forward_target().map(str::to_string) else {
            return false;
        };
        let Ok(location) = parse_location(&target) else {
            return false;
        };
        self.navigate_to(&location);
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.history_index += 1;
        }
        self.dirty = true;
        cx.notify();
        true
    }

    fn list_height(&self) -> f32 {
        self.list_bounds
            .get()
            .map(|bounds| f32::from(bounds.size.height))
            .unwrap_or(0.0)
    }

    fn visible_rows(&self) -> usize {
        let rows = (self.list_height() / theme::ROW_HEIGHT).floor() as usize;
        rows.max(1)
    }

    fn visible_grid_rows(&self) -> usize {
        ((self.list_height() / self.icon_cell_height.max(1.)).floor() as usize).max(1)
    }

    fn icon_rows(&self) -> usize {
        let count = self.model.row_count();
        if count == 0 {
            return 0;
        }
        count.div_ceil(self.icon_cols.max(1))
    }

    // ---- 导航 ----

    /// 探针/键盘共用的导航入口。
    pub fn navigate(&mut self, target: &str, cx: &mut Context<RootView>) -> Result<String, String> {
        let parsed = parse_location(target)?;
        let uri = parsed.to_uri();
        if uri == self.location && self.error.is_none() {
            // 同一位置不重新枚举：与旧线 `applyLocation` 的提前返回一致。
            return Ok(uri);
        }
        self.record_history(&uri);
        self.navigate_to(&parsed);
        cx.notify();
        Ok(uri)
    }

    pub fn can_go_up(&self) -> bool {
        self.path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(false)
    }

    pub fn go_up(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        let Some(parent) = path.parent() else {
            return false;
        };
        let parent = parent.to_path_buf();
        if parent.as_os_str().is_empty() {
            return false;
        }
        let location = Location::Fs(parent);
        let uri = location.to_uri();
        self.record_history(&uri);
        self.navigate_to(&location);
        cx.notify();
        true
    }

    pub fn open_row(&mut self, row: usize, cx: &mut Context<RootView>) -> bool {
        let Some(entry) = self.model.entry_at(row) else {
            return false;
        };
        self.open_item(entry.path.to_string(), entry.is_dir(), cx);
        true
    }

    pub fn enter_current(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some((path, is_dir)) = self.model.enter_target() else {
            return false;
        };
        self.open_item(path, is_dir, cx);
        true
    }

    fn open_item(&mut self, path: String, is_dir: bool, cx: &mut Context<RootView>) {
        if is_dir {
            let location = Location::Fs(PathBuf::from(path));
            self.record_history(&location.to_uri());
            self.navigate_to(&location);
            cx.notify();
        } else {
            RootView::open_external_files(vec![path], cx);
        }
    }

    // ---- 视图 / 排序 / 过滤 ----

    /// 显式选择视图会切换外层布局；分栏内的缩放只改变当前层。
    pub fn set_view_mode(&mut self, mode: &str, cx: &mut Context<RootView>) -> Result<(), String> {
        if self.zoom_level>=0 {self.tabs[self.active_tab].last_icon_zoom=self.zoom_level;}
        match mode {
            "columns" | "combined" => {
                let tab = self.active_tab_state();
                let level = if mode == "combined" { tab.combined_bottom_zoom } else { tab.column_zoom };
                self.change_zoom(level, true, cx);
                self.view_mode = if mode=="columns" { "columns" } else { "combined" };
                self.sync_groups();
                self.dirty = true;
                cx.notify();
                Ok(())
            }
            "details" => {
                self.change_zoom(-1, false, cx);
                Ok(())
            }
            "icons" => {
                if self.zoom_level < 0 {
                    self.change_zoom(self.active_tab_state().last_icon_zoom, false, cx);
                } else if self.view_mode != "icons" {
                    // 档位已经是网格、视图名却落后（只可能是会话写坏了）：对齐回来。
                    self.view_mode = "icons";
                    self.dirty = true;
                    cx.notify();
                }
                Ok(())
            }
            other => Err(format!("unknown viewMode: {other}")),
        }
    }

    // ---- M5a：设置项的作用点（全部由 RootView 推送，窗口自己不读 settings.json） ----

    /// 换滚动参数。静置透明度变了要**立刻**反映到滚动条上：设置窗口是"实时生效"的，
    /// 等下一次滚动才生效就成了"看起来没反应"。
    pub fn set_tuning(&mut self, tuning: ScrollTuning) {
        if self.tuning == tuning {
            return;
        }
        self.tuning = tuning;
        if !tuning.smooth {
            if let Some(anim) = self.scroll_anim.take() {
                self.set_scroll_offset(anim.to);
            }
        }
        let idle = !self.scrollbar.hovered && !self.scrollbar.dragging && self.scroll_anim.is_none();
        if idle {
            self.scrollbar.alpha = tuning.idle_opacity;
            self.scrollbar.fade_from = tuning.idle_opacity;
            self.scrollbar.fade_to = tuning.idle_opacity;
        }
        self.dirty = true;
    }

    pub fn tuning(&self) -> ScrollTuning {
        self.tuning
    }

    /// `view.showHidden`：改模型可见集，不重新枚举目录（隐藏项一直在 entries 里）。
    pub fn set_show_hidden(&mut self, enabled: bool, cx: &mut Context<RootView>) {
        if self.model.show_hidden() == enabled {
            return;
        }
        self.model.set_show_hidden(enabled);
        self.dirty = true;
        cx.notify();
    }

    /// `view.foldersFirst`：目录优先分组。
    pub fn set_folders_first(&mut self, enabled: bool, cx: &mut Context<RootView>) {
        if self.model.sort_spec().folders_first == enabled {
            return;
        }
        self.model.set_folders_first(enabled);
        self.dirty = true;
        cx.notify();
    }

    /// 删除确认策略（`files.confirmTrash` / `files.permanentDeleteConfirm`）。
    pub fn set_delete_policy(&mut self, confirm_trash: bool, permanent_confirm: bool) {
        self.confirm_trash = confirm_trash;
        self.permanent_delete_confirm = permanent_confirm;
    }

    pub fn header_sort(&mut self, key: SortKey, cx: &mut Context<RootView>) {
        let current = self.model.sort_spec();
        let descending = if current.key == key {
            !current.descending
        } else {
            key.default_descending()
        };
        self.model.set_sort(key, descending);
        self.dirty = true;
        cx.notify();
    }

    pub fn set_sort(&mut self, key: &str, descending: Option<bool>, cx: &mut Context<RootView>) -> Result<SortSpec, String> {
        let Some(key) = SortKey::parse(key) else {
            return Err(format!("unknown sort key: {key}"));
        };
        let current = self.model.sort_spec();
        let descending = descending.unwrap_or(if current.key == key {
            current.descending
        } else {
            key.default_descending()
        });
        self.model.set_sort(key, descending);
        self.set_scroll_offset(0.0);
        self.dirty = true;
        cx.notify();
        Ok(self.model.sort_spec())
    }

    pub fn set_filter(&mut self, text: &str, cx: &mut Context<RootView>) {
        if let Some((editor, _)) = &self.search_editor {
            editor.update(cx, |editor, _| editor.set_search_text(text));
        }
        self.apply_search_text(text, cx);
    }

    fn apply_search_text(&mut self, text: &str, cx: &mut Context<RootView>) {
        if self.filter_text == text { return; }
        if !text.is_empty() && self.filter_text.is_empty() {
            self.unfiltered_scroll = Some(self.restorable_scroll());
        }
        self.filter_text = text.to_string();
        self.search_choice = 0;
        let query = text.strip_prefix("everything://");
        if let Some(path) = self.path.as_deref() {
            if query.is_some() || self.everything.active() {
                self.everything.update(path, query, self.search_limit);
            }
        }
        if query.is_some() {
            self.model.clear_selection();
            self.model.set_filter("");
        } else {
            self.model.set_filter(text);
        }
        let offset = if text.is_empty() { self.unfiltered_scroll.take().unwrap_or(0.0) } else { 0.0 };
        self.pending_scroll_apply = Some(offset);
        cx.notify();
    }

    // ---- 选中 ----

    pub(crate) fn select_path_after_load(&mut self, path: String) {
        if self.is_loading() {
            self.restore_selection = vec![path];
        } else {
            self.model.select_paths(&[path]);
        }
    }

    pub fn select_row(&mut self, row: usize, cx: &mut Context<RootView>) -> Result<(), String> {
        if row >= self.model.row_count() {
            return Err(format!(
                "index out of range: {row} (modelCount={})",
                self.model.row_count()
            ));
        }
        self.model.select_only(row);
        self.scroll_to_model_row(row);
        self.dirty = true;
        cx.notify();
        Ok(())
    }

    pub fn select_by_ext(&mut self, ext: &str, cx: &mut Context<RootView>) -> usize {
        let count = self.model.select_by_ext(ext);
        if let Some(row) = self.model.current_row() {
            self.scroll_to_model_row(row);
        }
        self.dirty = true;
        cx.notify();
        count
    }

    pub fn clear_selection(&mut self, cx: &mut Context<RootView>) {
        self.browser.focus = None;
        self.model.clear_selection();
        self.dirty = true;
        cx.notify();
    }

    /// 框选是否已经越过阈值（延迟清空要据此放弃：延迟期间开始拖框 = 已经不是单击了）。
    pub(crate) fn is_band_active(&self) -> bool {
        self.band.as_ref().map(|band| band.moved).unwrap_or(false)
    }

    /// Ctrl+F 之后立刻把 filterFocused 标记置位：state 探针可能早于下一帧被读。
    pub(crate) fn mark_filter_focused(&mut self) {
        self.search_open = true;
        self.filter_focused = true;
    }

    /// 行/格子进入悬停。只在真的换行时 notify：鼠标在 10 万行的列表上划过，
    /// 每帧重绘整条可见区代价不大，但同一条上反复 notify 会让 GPUI 白跑渲染。
    pub(crate) fn hover_enter(&mut self, row: usize, cx: &mut Context<RootView>) {
        if self.hover_row != Some(row) {
            self.hover_row = Some(row);
            cx.notify();
        }
    }

    /// 离开悬停。只在"离开的就是当前悬停行"时清空：
    /// GPUI 的 enter/leave 顺序不保证，先来的 leave 不能把刚进的新行擦掉。
    pub(crate) fn hover_leave(&mut self, row: usize, cx: &mut Context<RootView>) {
        if self.hover_row == Some(row) {
            self.hover_row = None;
            cx.notify();
        }
    }

    /// 探针 hover：截图验收要能复现 hover 色，不能靠真实鼠标（那会抢用户的指针）。
    pub fn probe_hover(
        &mut self,
        row: Option<usize>,
        cx: &mut Context<RootView>,
    ) -> Result<(), String> {
        if let Some(row) = row {
            if row >= self.model.row_count() {
                return Err(format!(
                    "row out of range: {row} (modelCount={})",
                    self.model.row_count()
                ));
            }
        }
        self.hover_row = row;
        cx.notify();
        Ok(())
    }

    pub(crate) fn toggle_row(&mut self, row: usize, cx: &mut Context<RootView>) {
        self.model.toggle_row(row);
        self.dirty = true;
        cx.notify();
    }

    pub(crate) fn select_range(&mut self, row: usize, additive: bool, cx: &mut Context<RootView>) {
        self.model.select_range_to(row, additive);
        self.dirty = true;
        cx.notify();
    }

    pub(crate) fn select_only(&mut self, row: usize, cx: &mut Context<RootView>) {
        self.model.select_only(row);
        self.dirty = true;
        cx.notify();
    }

    // ---- 滚动 ----

    /// 面板时钟（毫秒，自面板创建）。滚轮的 EMA 与滚动条淡出共用一条时基：
    /// 两处各调一次 Instant::now 会让"间隔 200ms"这类边界在不同调用点判定不一致。
    fn now_ms(&self) -> f32 {
        self.clock.elapsed().as_secs_f32() * 1000.0
    }

    /// 滚动条、滚轮、键盘、自动滚动共用的**唯一**落点。
    ///
    /// Qt 踩过"滚轮和滚动条各写 contentY → 一顿一顿"，所以这里只留一个函数碰
    /// scroll handle 的 offset：所有入口算好目标值后都走它。
    fn set_scroll_offset(&mut self, offset: f32) {
        let clamped = offset.clamp(0.0, self.max_scroll_offset());
        let mut state = self.scroll.0.borrow_mut();
        // 取消还没落到下一帧的 scroll_to_item：否则它会在滚轮之后才生效，把结果顶回去。
        state.deferred_scroll_to_item = None;
        state.base_handle.set_offset(point(px(0.0), px(-clamped)));
    }

    /// 点亮滚动条：活跃状态从此刻起算 1200ms。
    fn poke_scrollbar(&mut self) {
        self.scrollbar.last_poke = Instant::now();
    }

    /// 平滑滚动到目标（已夹紧）。到顶/到底时直接落位并停掉动画：
    /// 否则旧动画还会按自己的时长再"补"一小段，边界处就会抖一下（Qt animateTo 的原逻辑）。
    fn animate_to(&mut self, target: f32, duration: f32) {
        let destination = target.clamp(0.0, self.max_scroll_offset());
        let current = self.scroll_offset();
        if duration <= 0. || (destination - current).abs() < 0.5 {
            self.scroll_anim = None;
            self.set_scroll_offset(destination);
            return;
        }
        self.poke_scrollbar();
        self.scroll_anim = Some(ScrollAnim {
            from: current,
            to: destination,
            started: Instant::now(),
            duration: duration.max(1.0),
        });
    }

    /// 这一帧要推多远：OutCubic 插值到目标；返回是否还需要继续跑。
    ///
    /// 同时照顾滚动条的透明度过渡——两者都是 16ms 节拍，没必要各起一个定时器。
    pub(crate) fn scroll_frame_tick(&mut self, now: Instant) -> bool {
        if let Some(anim) = self.scroll_anim.take() {
            let elapsed = now.saturating_duration_since(anim.started).as_secs_f32() * 1000.0;
            let t = elapsed / anim.duration.max(1.0);
            if t >= 1.0 {
                self.set_scroll_offset(anim.to);
            } else {
                let value = anim.from + (anim.to - anim.from) * out_cubic(t);
                self.set_scroll_offset(value);
                self.scroll_anim = Some(anim);
            }
            self.dirty = true;
        }
        self.scrollbar_frame(now)
    }

    /// 滚动条透明度：活跃（悬停/拖动/滚动/1200ms 内）→ 1.0，否则 0.35。
    /// 过渡 160ms（Qt Behavior on opacity）。返回是否还要继续跑节拍。
    fn scrollbar_frame(&mut self, now: Instant) -> bool {
        let tuning = self.tuning;
        let idle_for = now.saturating_duration_since(self.scrollbar.last_poke);
        let fading = idle_for.as_millis() < tuning.fade_delay_ms as u128;
        let active = self.scrollbar.hovered
            || self.scrollbar.dragging
            || self.scroll_anim.is_some()
            || fading;
        let target = if active {
            theme::SCROLL_ACTIVE_OPACITY
        } else {
            tuning.idle_opacity
        };
        // 目标变了就重开一段过渡（Qt 的 Behavior on opacity）。
        if (target - self.scrollbar.fade_to).abs() > f32::EPSILON {
            self.scrollbar.fade_from = self.scrollbar.alpha;
            self.scrollbar.fade_to = target;
            self.scrollbar.fade_started = now;
        }
        let elapsed = now
            .saturating_duration_since(self.scrollbar.fade_started)
            .as_secs_f32()
            * 1000.0;
        let t = if tuning.fade_duration_ms > 0. { elapsed / tuning.fade_duration_ms } else { 1. };
        self.scrollbar.alpha = if t >= 1.0 {
            self.scrollbar.fade_to
        } else {
            self.scrollbar.fade_from
                + (self.scrollbar.fade_to - self.scrollbar.fade_from) * out_cubic(t)
        };
        // 还要跑：动画没停 / 指针还挂着 / 淡出（1200ms）与过渡（160ms）没走完。
        // 多留 64ms 余量：定时器的实际间隔会被调度拉长，卡着边界停表会让透明度停在半路。
        self.scroll_anim.is_some()
            || self.scrollbar.hovered
            || self.scrollbar.dragging
            || idle_for.as_millis() < scroll_fade_window_ms(&self.tuning)
    }

    /// 有没有理由继续跑 16ms 节拍（render_pane 据此起/续定时器）。
    pub(crate) fn needs_scroll_ticker(&self) -> bool {
        let idle_for = Instant::now().saturating_duration_since(self.scrollbar.last_poke);
        self.scroll_anim.is_some()
            || self.scrollbar.hovered
            || self.scrollbar.dragging
            || (self.scrollbar.alpha - self.tuning.idle_opacity).abs() > f32::EPSILON
            || idle_for.as_millis() < scroll_fade_window_ms(&self.tuning)
    }

    /// 滚轮：`angle` 按 Qt 的 angleDelta 语义（一格 120，向上为正），`pixel_delta`
    /// 是触控板/精密滚轮的真实像素增量（非 0 时优先：精度高于刻度）。
    ///
    /// 这一拍的位移 = 基准（84/格）× 速度倍率（1.0–3.0）。倍率只改"走多远"，
    /// 不改"往哪走"——方向永远由输入符号决定。
    pub fn wheel(&mut self, angle: f32, pixel_delta: f32) -> WheelReport {
        let tuning = self.tuning;
        let base = if pixel_delta != 0.0 {
            -pixel_delta * theme::WHEEL_PIXEL_STEP
        } else {
            wheel_base_px(angle, &tuning)
        };
        let before = self.scroll_offset();
        if base == 0.0 {
            return WheelReport {
                before,
                offset: before,
                target: before,
                base_px: 0.0,
                step_px: 0.0,
                gain: theme::WHEEL_GAIN_MIN,
                speed: self.wheel.speed(),
                duration_ms: wheel_duration_for_speed(self.wheel.speed(), &tuning),
                reset: false,
            };
        }
        let reset = self.wheel.feed(base, self.now_ms());
        let speed = self.wheel.speed();
        let gain = wheel_gain_for_speed(speed, &tuning);
        let duration = wheel_duration_for_speed(speed, &tuning);
        let step = base * gain;
        let target = before + step;
        if tuning.smooth {
            self.animate_to(target, duration);
        } else {
            // `scroll.smooth = false`：一格就落位一格，不排动画（Qt 关平滑就是这个手感）。
            // 时长报 0 让探针能区分"动画 0ms 走完"与"根本没动画"。
            self.scroll_anim = None;
            self.set_scroll_offset(target);
            self.poke_scrollbar();
        }
        self.dirty = true;
        WheelReport {
            before,
            offset: self.scroll_offset(),
            target: target.clamp(0.0, self.max_scroll_offset()),
            base_px: base,
            step_px: step,
            gain,
            speed,
            duration_ms: duration,
            reset,
        }
    }

    /// 滚轮事件入口：Ctrl 是缩放修饰键（不滚），其余交给 `wheel`。
    pub fn wheel_event(
        &mut self,
        angle: f32,
        pixel_delta: f32,
        ctrl: bool,
        cx: &mut Context<RootView>,
    ) {
        if ctrl {
            // 缩放只认方向：向上（或触控板向下滑动）放大、向下缩小。
            let direction = zoom_direction(angle, pixel_delta);
            self.set_zoom_level(self.zoom_level + direction, cx);
            return;
        }
        self.wheel(angle, pixel_delta);
        cx.notify();
    }

    pub fn scroll_to_row(&mut self, row: usize, cx: &mut Context<RootView>) {
        self.scroll_anim = None;
        self.scroll_to_model_row_top(row);
        self.dirty = true;
        cx.notify();
    }

    /// 滚动条几何（探针与渲染同一份换算）。
    pub fn scrollbar_metrics(&self) -> ScrollMetrics {
        let viewport = self.list_height();
        let content = viewport + self.max_scroll_offset();
        scroll_metrics(viewport, content, self.scroll_offset())
    }

    /// 指针在轨道上按下：命中滑块 → 开始拖动并记住 grabOffset；否则朝点击方向翻一页。
    ///
    /// 刻意不做"直接跳到点击位置"：那等于把一屏拆成一两个像素的精度，一点就越过好几屏。
    pub fn scrollbar_press(&mut self, local_y: f32) -> bool {
        self.poke_scrollbar();
        let metrics = self.scrollbar_metrics();
        if !metrics.visible {
            return false;
        }
        let on_handle =
            local_y >= metrics.thumb_top && local_y <= metrics.thumb_top + metrics.thumb_height;
        if on_handle {
            self.scrollbar.dragging = true;
            self.scrollbar.grab_offset = local_y - metrics.thumb_top;
            self.scrollbar.last_pointer_y = local_y;
            self.scroll_anim = None;
            true
        } else {
            self.scrollbar_page(if local_y < metrics.thumb_top { -1 } else { 1 });
            false
        }
    }

    /// 拖动滑块：跟手（内容随指针走），不播动画——"手指在哪内容在哪"。
    pub fn scrollbar_drag_to(&mut self, local_y: f32) {
        if !self.scrollbar.dragging {
            return;
        }
        self.poke_scrollbar();
        self.scrollbar.last_pointer_y = local_y;
        let metrics = self.scrollbar_metrics();
        let offset = offset_for_thumb_y(&metrics, local_y - self.scrollbar.grab_offset);
        self.scroll_anim = None;
        self.set_scroll_offset(offset);
        self.dirty = true;
    }

    pub(crate) fn drag_scrollbar_pointer(&mut self, point: Point<Pixels>) {
        self.scrollbar_drag_to(self.scrollbar_local_y(point));
    }

    pub fn scrollbar_release(&mut self) {
        if self.scrollbar.dragging {
            self.scrollbar.dragging = false;
            self.poke_scrollbar();
            self.dirty = true;
        }
    }

    /// 翻一页：一屏的 90%，最少 40 DIP（Qt pageBy）。翻页不乘速度倍率。
    pub fn scrollbar_page(&mut self, direction: i32) {
        if direction == 0 {
            return;
        }
        let viewport = self.list_height();
        let step = (viewport * theme::SCROLL_PAGE_FRACTION).max(theme::SCROLL_PAGE_MIN);
        let target = self.scroll_offset() + direction as f32 * step;
        let tuning = self.tuning;
        let duration = wheel_duration_for_speed(self.wheel.speed(), &tuning);
        if tuning.smooth {
            self.animate_to(target, duration);
        } else {
            self.scroll_anim = None;
            self.set_scroll_offset(target.clamp(0.0, self.max_scroll_offset()));
            self.poke_scrollbar();
        }
        self.dirty = true;
    }

    /// 指针进入/离开轨道：悬停期间不淡化（Qt 的 hovered）。
    pub fn scrollbar_hover(&mut self, hovered: bool, cx: &mut Context<RootView>) {
        if self.scrollbar.hovered == hovered {
            return;
        }
        self.scrollbar.hovered = hovered;
        self.poke_scrollbar();
        self.dirty = true;
        cx.notify();
    }

    /// 窗口坐标 → 轨道局部 y。滚动条覆盖层与列表区同原点（top:0 right:0 bottom:0），
    /// 所以只差 listBounds.origin.y 这一项。
    pub fn scrollbar_local_y(&self, window_point: Point<Pixels>) -> f32 {
        self.list_bounds
            .get()
            .map(|bounds| f32::from(window_point.y - bounds.origin.y))
            .unwrap_or(0.0)
    }

    // ---- 缩放（Ctrl+滚轮 / Ctrl+= / Ctrl+- / Ctrl+0） ----

    pub fn zoom_level(&self) -> i32 {
        self.zoom_level
    }

    /// `state.gridCell` 的文本：当前档位的单元宽 × 单元高。
    ///
    /// 双栏档的列宽 = 窗格宽 / 2，只能读上一帧量到的实际值（渲染里算）；
    /// 其余档位是六档表格里的固定值，不依赖窗格宽度。
    pub fn grid_cell_text(&self) -> String {
        if self.zoom_level == -2 {
            return format!(
                "{}×{}",
                self.icon_cell_width.max(1.0).round() as i32,
                theme::TWO_COLUMN_ROW_HEIGHT.round() as i32
            );
        }
        let (width, icon, _) = theme::zoom_geometry(self.zoom_level);
        format!(
            "{}×{}",
            width.round() as i32,
            theme::icon_cell_height(width, icon).round() as i32
        )
    }

    fn is_grid(&self) -> bool {
        self.zoom_level != -1
    }

    pub fn set_zoom_level(&mut self, level: i32, cx: &mut Context<RootView>) -> bool {
        let changed = self.change_zoom(level, self.is_browser(), cx);
        let level = self.zoom_level;
        match self.view_mode {
            "columns" => self.active_tab_state_mut().column_zoom = level,
            "combined" => self.active_tab_state_mut().combined_bottom_zoom = level,
            _ => {}
        }
        changed
    }

    fn change_zoom(&mut self, level: i32, keep_browser: bool, cx: &mut Context<RootView>) -> bool {
        let level = theme::clamp_zoom(level);
        if level == self.zoom_level && (keep_browser || !self.is_browser()) {
            return false;
        }
        let anchor = self.anchor_row();
        let anchor_id = self.model.entry_index_at(anchor);
        self.scroll_anim = None;
        let mode = self.view_mode;
        self.apply_zoom(level);
        if keep_browser && matches!(mode, "columns" | "combined") {
            self.view_mode = mode;
        }
        self.sync_groups();
        let anchor=anchor_id.and_then(|id|self.model.row_for_entry(id)).map(|r|self.model.display_row(r)).unwrap_or(anchor);
        self.pending_zoom_anchor = Some(anchor);
        self.last_zoom_anchor = Some(anchor);
        self.dirty = true;
        cx.notify();
        true
    }

    fn apply_zoom(&mut self, level: i32) {
        let level = theme::clamp_zoom(level);
        self.zoom_level = level;
        self.view_mode = if level == -1 { "details" } else { "icons" };
        self.icon_size = if level == -2 {
            theme::TWO_COLUMN_ICON_SIZE
        } else {
            theme::zoom_geometry(level).1
        };
    }

    /// Ctrl+滚轮：每格 ±1 档。返回换档后的档位（到边界时不变）。
    pub fn zoom_step(&mut self, delta: i32, cx: &mut Context<RootView>) -> i32 {
        if self.view_mode == "combined" && self.browser.focus.is_some() {
            return self.zoom_upper(self.active_tab_state().combined_top_zoom + delta.signum(), cx);
        }
        let step = delta.signum();
        if step != 0 {
            self.set_zoom_level(self.zoom_level + step, cx);
        }
        self.zoom_level
    }

    /// Ctrl+0：复位到档 3（任务书指定；Qt 的 resetZoom 是 5）。
    pub fn zoom_reset(&mut self, cx: &mut Context<RootView>) -> i32 {
        if self.view_mode == "combined" && self.browser.focus.is_some() {
            return self.zoom_upper(theme::ZOOM_RESET, cx);
        }
        self.set_zoom_level(theme::ZOOM_RESET, cx);
        self.zoom_level
    }

    /// 缩放锚点行：有"当前行"就用它，否则用视口顶行。
    /// 锚点必须落在**行**上而不是像素上：换档后行高变了，像素没有可比性。
    fn anchor_row(&self) -> usize {
        if let Some(row) = self.model.current_row() {
            return row;
        }
        if self.is_grid() {
            let cell = self.icon_cell_height.max(1.0);
            let cols = self.icon_cols.max(1);
            (self.scroll_offset() / cell).floor().max(0.0) as usize * cols
        } else {
            let display = (self.scroll_offset() / theme::ROW_HEIGHT).floor().max(0.0) as usize;
            self.model.file_range(display,self.model.display_count()).map(|(row,_)|row).unwrap_or(0)
        }
    }

    // ---- 几何 ----

    /// 列表局部坐标 → 模型行号（探针照真实点击派发用）。
    pub(crate) fn row_at_local(&self, x: f32, y: f32) -> Option<usize> {
        self.hit_test(Point { x, y })
    }

    /// 列表在窗口里的原点：探针要把「列表局部坐标」换成 MouseEvent 的窗口坐标。
    pub(crate) fn list_origin(&self) -> Option<Point<Pixels>> {
        self.list_bounds.get().map(|bounds| bounds.origin)
    }

    fn local_point(&self, window_point: Point<Pixels>) -> Option<Point<f32>> {
        let bounds = self.list_bounds.get()?;
        Some(Point {
            x: f32::from(window_point.x - bounds.origin.x),
            y: f32::from(window_point.y - bounds.origin.y),
        })
    }

    /// 命中测试：返回模型行号；None 表示空白（框选起手区）。
    ///
    /// 详情视图的 gutter 不参与行命中：Qt 的行 MouseArea 从 leftMargin: pane.gutter 起，
    /// 左侧 28 DIP 永远是面板底色。于是任意一行高度上都能从最左缘起手框选，
    /// 不会先选中那一行（“单击 gutter 只清当前窗格”那条设计意图也落在这里）。
    fn hit_test(&self, local: Point<f32>) -> Option<usize> {
        let scroll = self.scroll_offset();
        let count = self.model.row_count();
        if count == 0 || self.list_bounds.get().is_some_and(|bounds| {
            local.x >= f32::from(bounds.size.width) - FILE_SCROLL_GUTTER
        }) {
            return None;
        }
        if self.is_grid() {
            if local.y < 0.0 || local.x < 0.0 {
                return None;
            }
            let row = ((local.y + scroll) / self.icon_cell_height.max(1.0)).floor();
            let col = (local.x / self.icon_cell_width.max(1.0)).floor();
            if row < 0.0 || col < 0.0 || col as usize >= self.icon_cols.max(1) {
                return None;
            }
            let index = row as usize * self.icon_cols.max(1) + col as usize;
            if index < count {
                Some(index)
            } else {
                None
            }
        } else {
            if local.x < theme::GUTTER_WIDTH {
                return None;
            }
            let content_y = local.y + scroll;
            if content_y < 0.0 {
                return None;
            }
            let row = (content_y / theme::ROW_HEIGHT).floor() as usize;
            self.model.file_row(row)
        }
    }

    fn band_row_range(&self, rect: (f32, f32, f32, f32)) -> (usize, usize) {
        let row_height = if self.is_grid() {
            self.icon_cell_height.max(1.0)
        } else {
            theme::ROW_HEIGHT
        };
        band_rows(
            rect.1,
            rect.3,
            self.scroll_offset(),
            row_height,
            self.model.row_count(),
        )
    }

    /// 图标视图的框选把矩形覆盖的格子逐个落成下标；详情视图按行区间（宽度无关）。
    fn band_cells(&self, rect: (f32, f32, f32, f32)) -> Vec<u32> {
        let count = self.model.row_count();
        if count == 0 {
            return Vec::new();
        }
        if !self.is_grid() {
            return Vec::new();
        }
        let scroll = self.scroll_offset();
        let cols = self.icon_cols.max(1);
        let row_height = self.icon_cell_height.max(1.0);
        let cell_width = self.icon_cell_width.max(1.0);
        Self::grid_band_cells(rect, count, scroll, cols, row_height, cell_width)
    }

    fn grid_band_cells(rect: (f32, f32, f32, f32), count: usize, scroll: f32,
                       cols: usize, row_height: f32, cell_width: f32) -> Vec<u32> {
        // 矩形整段落在内容之外（最后一行下方/内容上方）时一个格子都不选。
        // 没有这道守卫，尾行夹紧会把"框在空白处"变成"选中最后一行"。
        let content_top = rect.1 + scroll;
        let rows = count.div_ceil(cols);
        let content_height = rows as f32 * row_height;
        if rect.3 <= 0.0 || content_top >= content_height || content_top + rect.3 <= 0.0 {
            return Vec::new();
        }
        // 纯垂直拖动（width == 0）在网格里按"整行宽"处理：这正是 Qt 版踩过的坑。
        let (x0, x1) = if rect.2 <= 0.0 {
            (0.0, cols as f32 * cell_width)
        } else {
            (rect.0, rect.0 + rect.2)
        };
        // 栅格行与详情行共用同一份闭区间换算：底边压在格子边界上也算命中。
        let (row0, row1) = band_rows(
            rect.1,
            rect.3,
            scroll,
            row_height,
            rows,
        );
        let columns = band_columns(x0, x1, cell_width, cols);
        let mut cells = Vec::new();
        for row in row0..=row1 {
            for col in columns.clone() {
                let index = row * cols + col;
                if index < count {
                    cells.push(index as u32);
                }
            }
        }
        cells
    }

    fn apply_band(
        &mut self,
        rect: (f32, f32, f32, f32),
        prev: Option<(usize, usize)>,
        base: &HashSet<u32>,
    ) -> Option<(usize, usize)> {
        if self.is_grid() {
            let model_indices: Vec<_> = self.band_cells(rect).into_iter()
                .filter_map(|index| self.model.entry_index_at(index as usize))
                .collect();
            self.model.select_band_indices(&model_indices, base);
            return None;
        }
        let Some((first, last)) =
            detail_band_rows(rect.1, rect.3, self.scroll_offset(), self.model.display_count())
                .and_then(|(a,b)| self.model.file_range(a,b))
        else {
            // 空白帧必须忘掉前一次区间。否则向上拖回内容时增量计算会跳过最后一行。
            self.model.set_selection_base(base);
            return None;
        };
        self.model.apply_band_range(first, last, base, prev);
        Some((first, last))
    }

    // ---- 鼠标 / 键盘事件 ----

    /// 两个文件区共用按下语义。返回 true 表示接下来允许从此行起框。
    fn press_file_row(&mut self, row: usize, event: &MouseDownEvent, cx: &mut Context<RootView>) -> bool {
        let ctrl = event.modifiers.control;
        if event.modifiers.shift {
            self.select_range(row, ctrl, cx);
            return false;
        }
        if self.model.is_selected_row(row) {
            // 保留多选供拖出；没有拖动时才在松手时收缩或取消。
            self.drag_press = Some(RowPress { row, start: event.position, started: false, ctrl });
            return false;
        }
        if ctrl {
            self.toggle_row(row, cx);
        } else {
            self.select_only(row, cx);
        }
        true
    }

    /// 左键按下。返回值告诉调用方要不要「清所有窗格」：跨窗格的清除只有 RootView 能做。
    /// 1. 未选中的行**按下即选中**，这一笔随后拖动就是框选（bandFromRow）；
    /// 2. 已选中的行**按下不改选择**，只是排一个拖出候选；收缩/取消留到松手时判；
    /// 3. Ctrl/Shift 读的是按下这一刻的修饰键，不能等松手再看。
    pub(crate) fn list_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<RootView>) -> MouseDownOutcome {
        // 新手势开始：
        // - 「吞一次 click」标记到这里过期：拖出被取消、OLE 又没把 mouse-up 还给 GPUI 时，
        //   它会一直挂着，把用户下一次正常点击吞掉；
        // - 上一次按下的行也作废：没有配对的 mouse_up 时，残留的按下会在下一次松手时
        //   去收缩一个早已不相关的行。
        self.suppress_click_row = None;
        self.drag_press = None;
        if event.button != MouseButton::Left {
            return MouseDownOutcome::None;
        }
        let Some(local) = self.local_point(event.position) else {
            return MouseDownOutcome::None;
        };
        let scroll = self.scroll_offset();
        if let Some(row) = self.hit_test(local) {
            let ctrl = event.modifiers.control;
            if !self.press_file_row(row, event, cx) {
                return MouseDownOutcome::None;
            }
            self.band = Some(BandDrag {
                press_local: local,
                start_content: Point {
                    x: local.x,
                    y: local.y + scroll,
                },
                current_content: Point {
                    x: local.x,
                    y: local.y + scroll,
                },
                pointer: local,
                // 基线：Ctrl 才继承现有选中集。Qt 的原样是「行已经被按下那一笔选中，
                // 但那份红利要能被框结果覆盖掉」，所以非叠加模式下框外的旧选中一律落选。
                base: band_base(self.model.selection_snapshot(), ctrl),
                prev: None,
                additive: ctrl,
                from_row: true,
                moved: false,
                // 零尺寸矩形：还没越过阈值，渲染层画出来就是一条看不见的线。
                rect: (local.x, local.y, 0.0, 0.0),
            });
            self.dirty = true;
            cx.notify();
            return MouseDownOutcome::None;
        }
        // 空白：单击只清本窗格，而且要延迟（由 root 排 250ms）；双击清所有窗格。
        if blank_click_clears_all(event.click_count) {
            // 第二拍：不启动框选，也不在这里清——交给 root 一次清干净并吞掉随后的 release。
            self.band = None;
            return MouseDownOutcome::ClearAllPanes;
        }
        self.band = Some(BandDrag {
            press_local: local,
            start_content: Point {
                x: local.x,
                y: local.y + scroll,
            },
            current_content: Point {
                x: local.x,
                y: local.y + scroll,
            },
            pointer: local,
            base: band_base(self.model.selection_snapshot(), event.modifiers.control),
            prev: None,
            additive: event.modifiers.control,
            from_row: false,
            moved: false,
            rect: (local.x, local.y, 0.0, 0.0),
        });
        cx.notify();
        MouseDownOutcome::None
    }

    /// 左键移动。返回 true = 这一帧刚把框选推进到「已越过 4 DIP」，
    /// 调用方据此启动 16ms 的自动滚动节拍器（指针移出窗格后不会再收到 move 事件）。
    fn list_mouse_move(&mut self, pid: &str, event: &MouseMoveEvent, cx: &mut Context<RootView>) -> bool {
        if self.dragging {
            return false;
        }

        if cx.has_active_drag() {
            return false;
        }
        self.clear_drop_hover(cx);

        // 行上按下 + 位移过阈值 = 拖出。
        if let Some(press) = self.drag_press.as_mut() {
            if event.pressed_button == Some(MouseButton::Left) && !press.started {
                let dx = f32::from(event.position.x - press.start.x);
                let dy = f32::from(event.position.y - press.start.y);
                if dx * dx + dy * dy >= drag_drop::DRAG_THRESHOLD_PX * drag_drop::DRAG_THRESHOLD_PX
                {
                    press.started = true;
                    let row = press.row;
                    self.pending_drag_row = Some(row);
                    // 先立起"拖拽中"：DoDragDrop 的模态循环会把鼠标消息重入回 GPUI，
                    // 不清这个闸门就会在拖动过程中又启动一次。
                    self.dragging = true;
                    self.suppress_click_row = Some(row);
                    self.spawn_drag_out(pid.to_owned(), cx);
                    return false;
                }
            }
        }

        if self.band.is_none() {
            return false;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // 在容器外松手时收不到 mouse_up；这里兜底结束拖框（不清选择）。
            self.band = None;
            cx.notify();
            return false;
        }
        let Some(local) = self.local_point(event.position) else {
            return false;
        };
        let scroll = self.scroll_offset();
        let crossed = {
            let Some(band) = self.band.as_ref() else {
                return false;
            };
            band_threshold_reached(local.x - band.press_local.x, local.y - band.press_local.y)
        };
        {
            let Some(band) = self.band.as_mut() else {
                return false;
            };
            band.pointer = local;
            band.current_content = Point {
                x: local.x,
                y: local.y + scroll,
            };
            if !band.moved {
                if !crossed {
                    // 3 DIP 的手抖仍是单击：阈值内一律不动选中集。
                    // 这就是「轻点空白变框选」那条坑的正解——松手才判单击。
                    return false;
                }
                band.moved = true;
            }
        }
        self.refresh_band(cx);
        true
    }

    /// 按当前起点/终点重算矩形并分发选择。每帧都从基线重算，不做增量累加——
    /// 松开 Alt / 自动滚动改矩形时，选择集自然退回正确状态。
    fn refresh_band(&mut self, cx: &mut Context<RootView>) {
        if self.refresh_band_geometry() {
            self.dirty = true;
            cx.notify();
        }
    }

    /// 不碰 Context 的那一半：自动滚动节拍器在定时器回调里没有 GPUI Context 可借。
    /// 返回是否真的重算过（没有框选时什么都不做）。
    fn refresh_band_geometry(&mut self) -> bool {
        // 临时取出手势，避免 Ctrl 框选每一帧都复制整份基线。
        let Some(mut band) = self.band.take() else {
            return false;
        };
        band.rect = band.screen_rect(self.scroll_offset());
        band.prev = self.apply_band(band.rect, band.prev, &band.base);
        self.band = Some(band);
        true
    }

    /// 框选自动滚动的一帧。返回 false = 该停表了。
    ///
    /// 与 Qt 的 autoScrollTick 同构：只看垂直移出量，速度 = 移出量×12 夹到 ±1200，
    /// 单帧 ≤19.2 DIP，**直接累加 offset**。用动画逐帧重启会被每帧的新目标抹平，
    /// 看起来一跳一跳；直接累加才是匀速的。
    pub(crate) fn band_autoscroll_tick(&mut self) -> bool {
        if self.browser.upper_band.is_some() {
            return self.upper_band_tick();
        }
        let Some(band) = self.band.as_ref() else {
            return false;
        };
        if !band.moved {
            return false;
        }
        let pointer_y = band.pointer.y;
        let height = self.list_height();
        if height <= 0.0 {
            return false;
        }
        let overflow = if pointer_y < 0.0 {
            pointer_y
        } else if pointer_y > height {
            pointer_y - height
        } else {
            0.0
        };
        if overflow == 0.0 {
            // 指针回到窗格内：立刻停，别空转。下一次移出时 move 会重新起表。
            return false;
        }
        let step = auto_scroll_step(overflow);
        let current = self.scroll_offset();
        let target = (current + step).clamp(0.0, self.max_scroll_offset());
        if (target - current).abs() < f32::EPSILON {
            // 到顶/到底：保持节拍器（内容或指针可能马上变），但不再重算框选。
            return true;
        }
        self.set_scroll_offset(target);
        {
            let Some(band) = self.band.as_mut() else {
                return false;
            };
            // 终点也在内容坐标里跟着滚动走：指针没动，框的下沿就该跟着内容一起长。
            band.current_content = Point {
                x: band.pointer.x,
                y: pointer_y + target,
            };
        }
        if self.refresh_band_geometry() {
            self.dirty = true;
        }
        true
    }

    /// 内容总高按当前视图的行高算：自动滚动的上限必须自己夹，
    /// 不能指望 scroll handle 在下一帧替你夹——那会让最后一帧多滚出去一截。
    fn max_scroll_offset(&self) -> f32 {
        let row_height = if self.is_grid() {
            self.icon_cell_height.max(1.0)
        } else {
            theme::ROW_HEIGHT
        };
        let rows = if self.is_grid() {
            self.icon_rows()
        } else {
            self.model.display_count()
        };
        (rows as f32 * row_height - self.list_height()).max(0.0)
    }

    /// 左键松开。返回值 BlankClick = 「在空白处单击了」，由 root 排 250ms 的延迟清除。
    ///
    /// 三个分支（Qt onReleased 的两条路径）：
    /// - 已选中行的单击且没拖动：收缩成单选；按下时按着 Ctrl 就取消该项；
    /// - 框选拖动过：收尾重算一次矩形；框空了就连当前项一起退掉；
    /// - 空白/未选中行起手但没拖动：空白要延迟清本窗格，行上起手什么都不做（选择已在按下时设好）。
    pub(crate) fn list_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<RootView>) -> MouseUpOutcome {
        if !self.dragging {
            if let Some(press) = self.drag_press.take() {
                if !press.started {
                    // 没拖动 = 单击已经选中的行：Ctrl 取消该项，否则收缩为单选。
                    if press.ctrl {
                        self.toggle_row(press.row, cx);
                    } else {
                        self.select_only(press.row, cx);
                    }
                    self.dirty = true;
                }
            }
        }
        if self.band.is_none() {
            return MouseUpOutcome::None;
        }
        let scroll = self.scroll_offset();
        if let Some(local) = self.local_point(event.position) {
            if let Some(band) = self.band.as_mut() {
                band.pointer = local;
                band.current_content = Point {
                    x: local.x,
                    y: local.y + scroll,
                };
            }
        }
        let Some((moved, from_row, additive)) = self
            .band
            .as_ref()
            .map(|band| (band.moved, band.from_row, band.additive))
        else {
            return MouseUpOutcome::None;
        };
        if moved {
            // 松手这一下也要按最终矩形重算：自动滚动可能把指针甩出很远，
            // 而最后一次 move 与 release 之间往往还隔着几行。
            self.refresh_band(cx);
            // 框空了（且不是叠加模式）：连「当前项」一起退掉，否则预览会留在上一个文件上。
            if !additive && self.model.selected_count() == 0 {
                self.model.clear_selection();
            }
            self.band = None;
            self.dirty = true;
            cx.notify();
            return MouseUpOutcome::None;
        }
        self.band = None;
        if from_row || additive {
            // 行上起手：选择已在按下那一笔设好；Ctrl 单击空白是「叠加」，不该减少选择。
            self.dirty = true;
            cx.notify();
            return MouseUpOutcome::None;
        }
        cx.notify();
        MouseUpOutcome::BlankClick
    }

    // ---- 拖出 / 拖入（M2b2） ----

    /// 排队开始系统拖拽：等这一轮事件派发与 App 借用结束再进 DoDragDrop 的模态循环。
    /// 与右键菜单同一条规矩——借用期间到达的 GPUI 窗口消息会被 try_borrow_mut 丢掉。
    fn spawn_drag_out(&mut self, pid: String, cx: &mut Context<RootView>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let paths = this
                .update(cx, |root, _cx| root.panes.get_mut(&pid).and_then(FilePanel::take_drag_paths))
                .ok()
                .flatten();
            let Some(paths) = paths else {
                let _ = this.update(cx, |root, cx| {
                    if let Some(panel) = root.panes.get_mut(&pid) {
                        panel.finish_drag_out(Err(crate::tr_src!("filePanel", "没有可拖出的条目").to_string()), cx);
                    }
                });
                return;
            };
            let outcome = drag_drop::start_file_drag(&paths);
            let _ = this.update(cx, |root, cx| {
                if let Some(panel) = root.panes.get_mut(&pid) {
                    panel.finish_drag_out(outcome, cx);
                }
            });
        })
        .detach();
    }

    /// 真正要拖的路径：按在未选中的行上时先选它（Explorer 行为），再取整个选中集。
    fn take_drag_paths(&mut self) -> Option<Vec<String>> {
        let row = self.pending_drag_row.take()?;
        if !self.model.is_selected_row(row) {
            self.model.select_only(row);
            self.dirty = true;
        }
        let paths = self.model.selected_paths(usize::MAX);
        self.drag_item_count = paths.len();
        if paths.is_empty() {
            None
        } else {
            Some(paths)
        }
    }

    fn finish_drag_out(
        &mut self,
        outcome: Result<DragOutcome, String>,
        cx: &mut Context<RootView>,
    ) {
        self.dragging = false;
        self.drag_press = None;
        self.pending_drag_row = None;
        match outcome {
            // Move 由目标的 Shell 处理器完成（Explorer 自己移动文件）；这里只刷新，
            // 绝不再执行一次移动/删除 —— 那会把已经搬走的源再删一遍。
            Ok(outcome) if outcome.effect == Some(DropEffect::Move) => {
                self.status_message = Some(crate::tr_src_args!("filePanel", "已移动 {} 项", "已移动 {arg0} 项", &[("arg0", &(self.drag_item_count))]));
                self.refresh_from_shell(cx);
            }
            Ok(outcome) if outcome.cancelled => {}
            Ok(_) => {}
            Err(err) => self.status_message = Some(crate::tr_src_args!("filePanel", "拖出失败：{err}", "拖出失败：{err}", &[("err", &(err))])),
        }
        cx.notify();
    }

    pub(crate) fn accepts_file_drop(&self, position: Point<Pixels>) -> bool {
        self.path.is_some() && !self.everything.active()
            && (self.list_bounds.get().is_some_and(|bounds| bounds.contains(&position)) || self.browser_drop(position).is_some())
    }

    fn drop_destination(&self, position: Point<Pixels>) -> Option<(Option<usize>, std::borrow::Cow<'_, str>)> {
        if !self.accepts_file_drop(position) { return None; }
        if let Some((target,_))=self.browser_drop(position) {return Some((None,std::borrow::Cow::Borrowed(target)))}
        if let Some(index) = self.local_point(position).and_then(|local| self.hit_test(local)) {
            if let Some(entry) = self.model.entry_at(index).filter(|entry| entry.is_dir()) {
                return Some((Some(index), std::borrow::Cow::Borrowed(entry.path.as_ref())));
            }
        }
        self.path.as_ref().map(|path| (None, path.to_string_lossy()))
    }

    pub(crate) fn update_drop_hover(
        &mut self, sources: &std::sync::Arc<drag_drop::DropSources>, position: Point<Pixels>,
        preference: drag_drop::DropPreference, modifiers: drag_drop::DropModifiers, native: bool,
        cx: &mut Context<RootView>,
    ) -> bool {
        let Some((row, target)) = self.drop_destination(position) else {
            self.clear_drop_hover(cx);
            return false;
        };
        let same_drag = self.incoming_drop.as_ref()
            .is_some_and(|old| std::sync::Arc::ptr_eq(&old.sources, sources));
        if same_drag && self.incoming_drop.as_ref().is_some_and(|drag| {
            drag.modifiers == modifiers && drag.preference == preference && drag.native == native
        }) && self.drop_hover.as_ref().is_some_and(|hover| {
            hover.row == row && hover.destination.as_deref() == Some(target.as_ref())
        }) {
            if let Some(drag) = &mut self.incoming_drop {
                drag.position = position;
            }
            return self.drop_hover.as_ref().is_some_and(|hover| hover.blocked.is_none());
        }
        let target = target.into_owned();
        self.incoming_drop = Some(IncomingDrop { sources: sources.clone(), modifiers, preference, native, position });
        let effect = sources.effect(&target, preference, modifiers);
        let hover = DropHover {
            row, blocked: sources.blocked(&target, effect), destination: Some(target), effect: Some(effect),
        };
        let accepted = hover.blocked.is_none();
        if self.drop_hover.as_ref() != Some(&hover) {
            self.hover_folder_since = (accepted && (row.is_some() || self.browser_drop(position).is_some())).then(Instant::now);
            self.drop_hover = Some(hover);
            self.publish_drop_overlay(cx);
        }
        accepted
    }

    pub(crate) fn enter_hovered_folder(&mut self, cx: &mut Context<RootView>) {
        let Some(since) = self.hover_folder_since else { return };
        if since.elapsed() < Duration::from_millis(900) || self.drop_autoscroll_speed() != 0. { return }
        self.hover_folder_since = None;
        let (Some(hover), Some(position)) = (&self.drop_hover, self.drop_pointer()) else { return };
        if let Some((target,_))=self.browser_drop(position){
            if hover.blocked.is_none() && hover.destination.as_deref()==Some(target) && self.path.as_deref()!=Some(Path::new(target)) {
                self.open_item(target.to_owned(),true,cx);
            }
            return
        }
        let Some((Some(row), target)) = self.drop_destination(position) else { return };
        if hover.blocked.is_some() || hover.destination.as_deref() != Some(target.as_ref()) { return }
        self.open_row(row, cx);
    }

    pub(crate) fn drop_pointer(&self) -> Option<Point<Pixels>> {
        self.incoming_drop.as_ref().map(|drag| drag.position)
    }

    pub(crate) fn drop_autoscroll_speed(&self) -> f32 {
        let Some(position) = self.drop_pointer().filter(|position| self.accepts_file_drop(*position)) else { return 0.0; };
        if self.browser_drop(position).is_some(){return 0.}
        let Some(local) = self.local_point(position) else { return 0.0; };
        let speed = drop_edge_scroll_speed(local.y, self.list_height());
        let offset = self.scroll_offset();
        if (speed < 0.0 && offset <= 0.0) || (speed > 0.0 && offset >= self.max_scroll_offset()) {
            0.0
        } else {
            speed
        }
    }

    pub(crate) fn drop_autoscroll_tick(&mut self, elapsed: Duration, cx: &mut Context<RootView>) {
        let speed = self.drop_autoscroll_speed();
        let Some(drag) = self.incoming_drop.as_ref().filter(|_| speed != 0.0) else { return; };
        let (sources, position, preference, modifiers, native) =
            (drag.sources.clone(), drag.position, drag.preference, drag.modifiers, drag.native);
        self.scroll_anim = None;
        self.set_scroll_offset(self.scroll_offset() + speed * elapsed.as_secs_f32().min(0.05));
        self.poke_scrollbar();
        self.dirty = true;
        // The pointer has not moved, but a different model row may now be under it.
        self.update_drop_hover(&sources, position, preference, modifiers, native, cx);
        cx.notify();
    }

    pub(crate) fn refresh_drop_modifiers(&mut self, cx: &mut Context<RootView>) -> bool {
        let Some(drag) = self.incoming_drop.as_mut() else { return false; };
        if !cx.has_active_drag() {
            self.clear_drop_hover(cx);
            return false;
        }
        let modifiers = drag_drop::current_modifiers();
        if modifiers != drag.modifiers {
            drag.modifiers = modifiers;
            if let Some(hover) = &mut self.drop_hover {
                if let Some(target) = &hover.destination {
                    let effect = drag.sources.effect(target, drag.preference, modifiers);
                    hover.effect = Some(effect);
                    hover.blocked = drag.sources.blocked(target, effect);
                }
            }
            self.publish_drop_overlay(cx);
        }
        true
    }

    fn publish_drop_overlay(&self, cx: &mut Context<RootView>) {
        let hover = self.gpui_drop_hover();
        self.drop_overlay.update(cx, |overlay, cx| {
            if overlay.hover.as_ref() != hover {
                overlay.hover = hover.cloned();
                cx.notify();
            }
        });
    }

    fn gpui_drop_hover(&self) -> Option<&DropHover> {
        if self.incoming_drop.as_ref().is_some_and(|drag| drag.native) {
            None
        } else {
            self.drop_hover.as_ref()
        }
    }

    fn drop_overlay_geometry(&self, width: f32, height: f32) -> DropOverlayGeometry {
        let extra=self.drop_hover.as_ref().and_then(|h|h.row).map(|r|self.model.display_row(r)-r).unwrap_or(0);
        DropOverlayGeometry {
            width, height, scroll: self.scroll_offset()-extra as f32*theme::ROW_HEIGHT,
            grid: self.is_grid().then_some((
                self.icon_cols.max(1), self.icon_cell_width, self.icon_cell_height,
            )),
        }
    }

    pub(crate) fn native_drop_feedback(&self, scale: f32) -> Option<bosun_win::drop_feedback::DropFeedback> {
        let hover = self.drop_hover.as_ref()?;
        let bounds = self.drop_pointer().and_then(|pos|self.browser_drop(pos)).map(|(_,b)| b).or(self.list_bounds.get())?;
        let [width, height] = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
        let geometry = self.drop_overlay_geometry(width, height);
        let target = geometry.target_rect(hover.row)?;
        let px = |value: f32| (value * scale).round() as i32;
        let rect = |[left, top, width, height]: [f32; 4]| {
            let x = f32::from(bounds.origin.x) + left;
            let y = f32::from(bounds.origin.y) + top;
            [px(x), px(y), px(x + width) - px(x), px(y + height) - px(y)]
        };
        let color = |value| u32::from(value).to_be_bytes();
        // The highlighted row identifies the destination. Keep the caption stable as it moves,
        // so passing over another folder only repositions the already-painted highlight.
        let text = hover.blocked.map_or_else(|| crate::tr_src_args!("filePanel", "{}到此处   ·   Shift 切换", "{arg0}到此处   ·   Shift 切换", &[("arg0", &(hover.verb()))]), str::to_owned);
        let mut surface = color(theme::palette_card());
        surface[3] = 255;
        Some(bosun_win::drop_feedback::DropFeedback {
            target: rect(target),
            caption: rect([12., (height - 38.).max(0.), (width - 24.).clamp(0., 226.), height.min(28.)]),
            border_width: px(if hover.row.is_some() { 2. } else { 1. }).max(1),
            font_size: px(12.).max(1),
            accent: color(if hover.blocked.is_some() { theme::danger() } else { theme::accent() }),
            fill: color(if hover.blocked.is_some() { theme::danger_background() } else { theme::band_fill() }),
            surface,
            text_color: color(theme::text_primary()),
            effect: hover.allowed_effect(),
            text,
        })
    }

    pub(crate) fn external_drop(
        &mut self,
        sources: &drag_drop::DropSources,
        position: Point<Pixels>,
        preference: drag_drop::DropPreference,
        modifiers: drag_drop::DropModifiers,
        cx: &mut Context<RootView>,
    ) -> bool {
        self.clear_drop_hover(cx);
        self.drag_press = None;
        let Some((_, target)) = self.drop_destination(position) else { return false; };
        let target = target.into_owned();
        self.drop_into(sources,target,preference,modifiers,cx)
    }

    fn drop_into(&mut self,sources:&drag_drop::DropSources,target:String,preference:drag_drop::DropPreference,
        modifiers:drag_drop::DropModifiers,cx:&mut Context<RootView>)->bool {
        let effect = sources.effect(&target, preference, modifiers);
        if let Some(blocked) = sources.blocked(&target, effect) {
            self.status_message = Some(blocked.into());
            cx.notify();
            return false;
        }
        let sources = sources.paths_for(&target, effect);
        let count = sources.len();
        let (verb, op) = match effect {
            DropEffect::Copy => (crate::tr_src!("filePanel", "复制"), file_ops::Op::copy(sources, target)),
            DropEffect::Move => (crate::tr_src!("filePanel", "移动"), file_ops::Op::move_to(sources, target)),
        };
        let result = file_ops::submit_interactive(op);
        let submitted = result.is_ok();
        self.status_message = Some(match result {
            Ok(_) => crate::tr_src_args!("filePanel", "{verb} {count} 项已加入队列", "{verb} {count} 项已加入队列", &[("verb", &(verb)), ("count", &(count))]),
            Err(err) => crate::tr_src_args!("filePanel", "拖入失败：{err}", "拖入失败：{err}", &[("err", &(err))]),
        });
        cx.notify();
        submitted
    }

    pub(crate) fn drop_visual_state(&self) -> Option<serde_json::Value> {
        self.drop_hover.as_ref().map(|hover| serde_json::json!({
            "row": hover.row, "effect": hover.effect.map(DropEffect::as_str),
            "destination": hover.destination, "blocked": hover.blocked,
        }))
    }

    /// 同一轮可能有多个操作涉及当前窗格，合并为一次目录枚举。
    pub(crate) fn poll_file_ops(
        &mut self,
        version: u64,
        progress: &Option<Progress>,
        results: &[OpResult],
        cx: &mut Context<RootView>,
    ) {
        if version != self.io_version {
            self.io_version = version;
            self.io_progress = progress.clone();
            cx.notify();
        }
        if results
            .iter()
            .flat_map(|r| r.affected_folders.iter())
            .any(|dir| self.target_is_current(dir))
        {
            self.refresh_from_shell(cx);
        }
    }

    pub(crate) fn set_queue_status(&mut self, status: String) {
        self.status_message = Some(status);
    }

    /// 队列里还有活（含排队未开始的），主循环用它决定轮询频率。
    pub fn file_ops_busy(&self) -> bool {
        file_ops::is_busy()
    }

    pub(crate) fn path_text(&self) -> Option<String> {
        self.path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
    }

    /// 探针用：直接设置悬停高亮（截图验收不注入真实拖拽，只能这样进入高亮态）。
    pub(crate) fn set_drop_hover(
        &mut self,
        row: Option<usize>,
        effect: Option<&str>,
        cx: &mut Context<RootView>,
    ) -> Result<(), String> {
        if let Some(row) = row {
            if row >= self.model.row_count() {
                return Err(format!(
                    "row out of range: {row} (modelCount={})",
                    self.model.row_count()
                ));
            }
        }
        let effect = match effect {
            Some(text) => Some(DropEffect::parse(text)?),
            None => None,
        };
        self.drop_hover = Some(DropHover { row, destination: None, effect, blocked: None });
        self.publish_drop_overlay(cx);
        Ok(())
    }

    pub(crate) fn clear_drop_hover(&mut self, cx: &mut Context<RootView>) {
        self.hover_folder_since = None;
        self.incoming_drop = None;
        if self.drop_hover.take().is_some() {
            self.publish_drop_overlay(cx);
        }
    }

    /// 探针 dragSourceProbe 的路径来源：与拖出用的是同一份"选中集 → 路径"换算。
    pub(crate) fn source_paths(&self, rows: &[usize]) -> Result<Vec<String>, String> {
        let mut paths = Vec::with_capacity(rows.len());
        for row in rows {
            let entry = self
                .model
                .entry_at(*row)
                .ok_or_else(|| format!("index out of range: {row}"))?;
            paths.push(entry.path.to_string());
        }
        if paths.is_empty() {
            return Err(crate::tr_src!("filePanel", "dragSourceProbe 需要至少一行 selected").to_string());
        }
        Ok(paths)
    }

    /// 刷新后当前目录是否就是 target（探针落到当前目录时列表要更新）。
    pub(crate) fn target_is_current(&self, target: &str) -> bool {
        fn normalize(value: &str) -> String {
            value
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        }
        self.path_text()
            .map(|current| normalize(&current) == normalize(target))
            .unwrap_or(false)
    }

    // ---- 右键菜单（原生 IContextMenu，ADR 0003） ----

    /// 组装菜单目标。探针与鼠标共用：selection 取当前选中集，background 取当前目录。
    pub fn menu_request(&self, target: &str, shift: bool) -> Result<MenuRequest, String> {
        match target {
            "selection" => {
                let paths = self.model.selected_paths(usize::MAX);
                if paths.is_empty() {
                    return Err(crate::tr_src!("filePanel", "contextMenu: 没有选中的项目（先用 select 选中一行）").to_string());
                }
                Ok(MenuRequest {
                    target: MenuTarget::Selection(paths),
                    shift,
                })
            }
            "background" => {
                let Some(path) = self.path.as_ref() else {
                    return Err(crate::tr_src!("filePanel", "contextMenu: 当前面板不是文件系统目录").to_string());
                };
                Ok(MenuRequest {
                    target: MenuTarget::Background(path.to_string_lossy().into_owned()),
                    shift,
                })
            }
            other => Err(format!(
                "contextMenu: target must be selection|background, got {other}"
            )),
        }
    }

    /// 右键按下：只定选中集（与 Explorer 一致），菜单等松开再弹。
    fn list_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<RootView>,
    ) {
        window.focus(&self.list_focus, cx);
        let Some(local) = self.local_point(event.position) else {
            return;
        };
        self.select_for_menu(self.hit_test(local), cx);
    }

    fn select_for_menu(&mut self, row: Option<usize>, cx: &mut Context<RootView>) {
        match row {
            Some(row) => {
                // 落在已选中的行上时保留多选：菜单要作用于整个选中集。
                if !self.model.is_selected_row(row) {
                    self.model.select_only(row);
                    self.dirty = true;
                }
            }
            None => {
                self.model.clear_selection();
                self.dirty = true;
            }
        }
        cx.notify();
    }

    /// 右键松开：弹原生菜单。
    ///
    /// 用 mouse_up 而不是 mouse_down：菜单的模态循环会先吃掉紧随的按键松开事件，
    /// 排队弹菜单，并在"App 没被借用"的时刻真正调用 TrackPopupMenuEx。
    fn request_menu(
        &mut self,
        request: MenuRequest,
        at: Option<(i32, i32)>,
        cx: &mut Context<RootView>,
    ) {
        self.pending_menu = Some(PendingMenu { request, at });
        // 等一帧再弹：让 mouse_up 的派发彻底结束。Task 由 GPUI 在前台执行器上跑，
        // 那时 AppCell 的借用已经释放，模态循环里给自己的窗口发消息才不会被丢掉。
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let Some(pending) = this
                .update(cx, |root, _| root.active_panel_mut().pending_menu.take())
                .ok()
                .flatten()
            else {
                return;
            };
            let outcome = match &pending.request.target {
                MenuTarget::Selection(paths) => bosun_win::context_menu::show_selection(
                    paths,
                    pending.request.shift,
                    pending.at,
                ),
                MenuTarget::Background(dir) => bosun_win::context_menu::show_background(
                    dir,
                    pending.request.shift,
                    pending.at,
                ),
            };
            match outcome {
                // 只有真的执行了命令才重新枚举：取消菜单时文件系统没动，
                // 十万项目录不该为一次"点开又关掉"付 270ms 的枚举。
                Ok(Some(_)) => {
                    let _ = this.update(cx, |root, cx| root.active_panel_mut().refresh_from_shell(cx));
                }
                Ok(None) => {}
                Err(err) => eprintln!("[bosun] context menu failed: {err}"),
            }
        })
        .detach();
    }

    /// 重新枚举当前目录。
    ///
    /// 菜单命令仍可主动请求刷新。选中集按路径恢复，被改名的条目自然落空。
    pub fn refresh_from_shell(&mut self, cx: &mut Context<RootView>) {
        let Ok(location) = parse_location(&self.location) else {
            return;
        };
        let selected = self.model.selected_paths(SESSION_SELECTION_LIMIT);
        let scroll = self.scroll_offset();
        let filter = self.filter_text.clone();
        let unfiltered_scroll = self.unfiltered_scroll;
        let recorded_view = self.recorded_view.take();
        let rename = self.rename_box.take();
        self.begin_load(&location);
        self.rename_box = rename;
        self.unfiltered_scroll = unfiltered_scroll;
        self.recorded_view = recorded_view;
        // begin_load 会清空过滤并重置模型；批次到达时 append 只认模型自己的 filter。
        self.search_open = !filter.is_empty();
        self.apply_search_text(&filter, cx);
        self.restore_selection = selected;
        self.restore_scroll = (scroll > 0.0).then_some(scroll);
        cx.notify();
    }

    /// 探针 `band`：走与鼠标完全相同的 `apply_band` 路径，只是矩形由参数生成。
    pub fn probe_band(&mut self, region: &str, cx: &mut Context<RootView>) -> Result<(usize, usize, (f32, f32, f32, f32)), String> {
        if region != "top" && region != "bottom" {
            return Err("region must be top|bottom".to_string());
        }
        let height = self.list_height().max(theme::ROW_HEIGHT * 8.0);
        let span = (height * 0.55).min(theme::ROW_HEIGHT * 12.0).max(theme::ROW_HEIGHT);
        let y = if region == "top" { 0.0 } else { (height - span).max(0.0) };
        // 宽度刻意给 0：验收要求"纯垂直拖动也能选中整行"，这就是那个场景。
        let rect = (0.0, y, 0.0, span);
        let base = self.model.selection_snapshot();
        let _ = self.apply_band(rect, None, &base);
        let (first, last) = self.band_row_range(rect);
        self.dirty = true;
        cx.notify();
        Ok((first, last, rect))
    }

    /// 探针 bandDragProbe：等价一次真实框选，只是指针位置由参数生成。
    ///
    /// 与鼠标路径共用同一批函数（阈值判定、内容坐标锚点、apply_band、自动滚动），
    /// 不另写一套几何——否则探针绿了界面还是错的。
    ///
    /// from 是列表局部坐标；每一步指针下移 step_px（可为负），每步之后跑一帧自动滚动，
    /// 因此「拖到视口外 → 内容继续滚 → 选中数继续涨」这条验收可以在无人值守下复现。
    pub fn probe_band_drag(&mut self, from: (f32, f32), steps: usize, step_px: f32) -> BandDragProbeReport {
        let scroll = self.scroll_offset();
        let local = Point {
            x: from.0,
            y: from.1,
        };
        // 从空白起手：基线是当前选中集，本探针不预先清空（与真实按下同一个语义）。
        self.band = Some(BandDrag {
            press_local: local,
            start_content: Point {
                x: local.x,
                y: local.y + scroll,
            },
            current_content: Point {
                x: local.x,
                y: local.y + scroll,
            },
            pointer: local,
            base: band_base(self.model.selection_snapshot(), false),
            prev: None,
            additive: false,
            from_row: false,
            moved: false,
            rect: (local.x, local.y, 0.0, 0.0),
        });
        let row_height = if self.is_grid() {
            self.icon_cell_height.max(1.0)
        } else {
            theme::ROW_HEIGHT
        };
        let mut report = BandDragProbeReport {
            start_content_y: local.y + scroll,
            start_row: ((local.y + scroll) / row_height).floor().max(0.0) as usize,
            start_screen_y_before: local.y,
            ..BandDragProbeReport::default()
        };
        let total = steps.clamp(1, 4000);
        let sample_every = (total / 16).max(1);
        for step in 1..=total {
            let pointer = Point {
                x: local.x,
                y: local.y + step as f32 * step_px,
            };
            let scroll_now = self.scroll_offset();
            let crossed = {
                let Some(band) = self.band.as_ref() else {
                    break;
                };
                band_threshold_reached(
                    pointer.x - band.press_local.x,
                    pointer.y - band.press_local.y,
                )
            };
            let already_moved = self.band.as_ref().map(|band| band.moved).unwrap_or(false);
            if !already_moved && !crossed {
                // 阈值内：什么都不做，与真实鼠标完全一致。
                continue;
            }
            report.threshold_crossed = true;
            if let Some(band) = self.band.as_mut() {
                band.pointer = pointer;
                band.current_content = Point {
                    x: pointer.x,
                    y: pointer.y + scroll_now,
                };
                band.moved = true;
            }
            let before_scroll = self.scroll_offset();
            self.refresh_band_geometry();
            // 一帧自动滚动：指针在窗外才会真的动。
            if self.band_autoscroll_tick() && (self.scroll_offset() - before_scroll).abs() > f32::EPSILON {
                report.auto_scroll_frames += 1;
            }
            if step % sample_every == 0 || step == total {
                report.selected_samples.push(self.model.selected_count());
            }
        }
        let scroll_end = self.scroll_offset();
        if let Some(band) = self.band.as_ref() {
            let rect = band.screen_rect(scroll_end);
            let (first, last) = self.band_row_range(rect);
            report.first_row = first;
            report.last_row = last;
            report.start_content_y = band.start_content.y;
            report.start_screen_y_after = band.start_content.y - scroll_end;
        }
        // 起点行的第二次换算：用的是同一个内容坐标，所以它必须等于 start_row。
        // 若哪天有人把锚点改回屏幕坐标，这里立刻会不等——这就是这条断言的用处。
        report.start_row_after = (report.start_content_y / row_height).floor().max(0.0) as usize;
        report.selected_count = self.model.selected_count();
        report.scroll_offset = scroll_end;
        self.band = None;
        self.dirty = true;
        report
    }

    fn search_editor(&mut self, pid: &str, cx: &mut Context<RootView>) -> gpui::Entity<address_bar::Editor> {
        if let Some((editor, _)) = &self.search_editor {
            return editor.clone();
        }
        use gpui::AppContext;
        let editor = cx.new(|_| address_bar::Editor::search(self.list_focus.clone(), &self.filter_text));
        let pane = pid.to_string();
        let observer = cx.observe(&editor, move |root, editor, cx| {
            let Some(panel) = root.panes.get_mut(&pane) else { return };
            let Some((current, _)) = &panel.search_editor else { return };
            if current.entity_id() == editor.entity_id() {
                panel.sync_search_editor(cx);
            }
        });
        self.search_editor = Some((editor.clone(), observer));
        editor
    }

    fn sync_search_editor(&mut self, cx: &mut Context<RootView>) {
        if let Some((editor, _)) = &self.search_editor {
            let cancelled = editor.update(cx, |editor, _| editor.take_search_cancelled());
            if cancelled {
                self.search_open = false;
                self.filter_focused = false;
                self.apply_search_text("", cx);
                cx.notify();
                return;
            }
            let text = editor.read(cx).committed_search_text().map(str::to_string);
            if let Some(text) = text {
                if !text.is_empty() {
                    self.mark_filter_focused();
                }
                self.apply_search_text(&text, cx);
            } else {
                self.mark_filter_focused();
            }
            cx.notify();
        }
    }

    pub(crate) fn poll_everything(&mut self) -> bool {
        self.path.as_deref().is_some_and(|root| self.everything.poll(root))
    }

    pub(crate) fn set_search_limit(&mut self, limit: u32) {
        if self.search_limit == limit {
            return;
        }
        self.search_limit = limit;
        if let (Some(path), Some(query)) = (self.path.as_deref(), self.filter_text.strip_prefix("everything://")) {
            self.everything.update(path, Some(query), limit);
        }
    }

    fn complete_search_protocol(&mut self, protocol: &str, cx: &mut Context<RootView>) {
        self.set_filter(protocol, cx);
        self.mark_filter_focused();
    }

    pub(crate) fn search_suggestions(&self) -> Vec<&'static str> {
        if self.search_open {
            crate::content_search::candidates(&self.filter_text).collect()
        } else {
            Vec::new()
        }
    }

    pub(crate) fn list_key_down(&mut self, event: &KeyDownEvent, probe: bool, window: &mut Window, cx: &mut Context<RootView>) -> bool {
        let stroke = &event.keystroke;
        if self.rename_box.is_some() {
            let typed = if probe && stroke.key == "space" { Some(" ") } else if probe { stroke.key_char.as_deref() } else { None };
            let handled = self.rename_key(&stroke.key, stroke.modifiers, typed, cx);
            if handled { cx.stop_propagation(); }
            return handled;
        }
        if self.confirm_delete.is_some() || self.path.is_none() {
            return self.key_down(event, cx);
        }
        if self.edit_width(&stroke.key,cx){cx.stop_propagation();return true}
        if !self.search_open && !stroke.modifiers.alt && self.browser_key(&stroke.key, stroke.modifiers, cx) {
            cx.stop_propagation();
            return true
        }
        if stroke.modifiers.control && matches!(stroke.key.as_str(),"add"|"numpadadd"|"+") && !self.search_open {
            self.fit(None,window);
            cx.stop_propagation();
            cx.notify();
            return true
        }
        if stroke.key == "escape" && (self.search_open || !self.filter_text.is_empty()) {
            self.search_open = false;
            self.filter_focused = false;
            self.set_filter("", cx);
            window.notify_text_input_changed(&self.list_focus);
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if let Some((editor, _)) = &self.search_editor {
            let editor = editor.clone();
            if editor.read(cx).has_composition() {
                cx.stop_propagation();
                return true;
            }
            let suggestions = self.search_suggestions();
            if !suggestions.is_empty() && !stroke.modifiers.modified() {
                match stroke.key.as_str() {
                    "up" | "down" => {
                        let step = if stroke.key == "up" { suggestions.len() - 1 } else { 1 };
                        self.search_choice = (self.search_choice + step) % suggestions.len();
                    }
                    "tab" => {
                        if let Some(suggestion) = suggestions.get(self.search_choice) {
                            self.complete_search_protocol(suggestion, cx);
                        }
                        window.notify_text_input_changed(&self.list_focus);
                    }
                    _ => {}
                }
                if matches!(stroke.key.as_str(), "up" | "down" | "tab") {
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
            }
            let grid_selection_space = !self.search_open && self.is_grid()
                && stroke.key == "space" && stroke.modifiers.shift;
            let typed = stroke.key_char.as_deref().filter(|text| {
                !grid_selection_space && !stroke.modifiers.control && !stroke.modifiers.alt && !stroke.modifiers.platform
                    && !text.is_empty() && text.chars().all(|ch| !ch.is_control())
            });
            if self.search_open || (probe && typed.is_some()) {
                let inserted = if probe { typed } else { None };
                let handled = editor.update(cx, |editor, cx| {
                    let handled = editor.search_key(&stroke.key, stroke.modifiers, inserted);
                    if matches!(handled, Ok(true)) {
                        cx.notify();
                    }
                    handled
                });
                match handled {
                    Ok(true) => {
                        self.sync_search_editor(cx);
                        window.notify_text_input_changed(&self.list_focus);
                        cx.stop_propagation();
                        return true;
                    }
                    Err(err) => {
                        self.status_message = Some(err);
                        cx.stop_propagation();
                        cx.notify();
                        return true;
                    }
                    Ok(false) => {}
                }
            }
            // Windows 的普通文本与 IME 结果走 InputHandler，同一字符无需在 KeyDown 重放。
            if typed.is_some() && !probe {
                return false;
            }
        }
        if self.everything.active() {
            // Directory-row actions must never operate on the hidden directory model.
            if !stroke.modifiers.modified() && matches!(stroke.key.as_str(), "up" | "down") {
                self.everything.select_next(stroke.key == "down");
                cx.stop_propagation();
                cx.notify();
                return true;
            }
            if is_file_shortcut(&stroke.key, stroke.modifiers) {
                match stroke.key.as_str() {
                    "a" => self.everything.select_all(),
                    "c" if stroke.modifiers.shift => self.copy_absolute_paths(cx),
                    "c" => self.copy_selection_to_clipboard(clipboard::ClipEffect::Copy, cx),
                    "x" => self.copy_selection_to_clipboard(clipboard::ClipEffect::Move, cx),
                    "v" => self.paste_from_clipboard(cx),
                    _ => unreachable!(),
                }
                cx.stop_propagation();
                cx.notify();
                return true;
            }
            return false;
        }
        self.key_down(event, cx)
    }

    pub fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<RootView>) -> bool {
        let key = event.keystroke.key.to_ascii_lowercase();
        let modifiers = event.keystroke.modifiers;
        // key_char 是"用户实际打出来的字符"（已考虑 Shift 与键盘布局）。探针没有它，
        // 所以浮层输入同时接受键名兜底（见 rename_key）。
        let text = event.keystroke.key_char.clone();
        let handled = self.handle_key_text(&key, modifiers, text.as_deref(), cx);
        if handled {
            cx.stop_propagation();
        }
        handled
    }

    /// 探针 `key` 与真实按键共用的实现。`key` 可以是 GPUI 键名（"enter"）或
    /// Qt 风格的 "Key_Return"。
    pub fn handle_key(
        &mut self,
        raw_key: &str,
        modifiers: Modifiers,
        cx: &mut Context<RootView>,
    ) -> bool {
        self.handle_key_text(raw_key, modifiers, None, cx)
    }

    /// text = 真实按键的 key_char（探针路径为 None）。
    pub fn handle_key_text(
        &mut self,
        raw_key: &str,
        modifiers: Modifiers,
        text: Option<&str>,
        cx: &mut Context<RootView>,
    ) -> bool {
        let key = normalize_key(raw_key);
        // 浮层优先：浮层开着的时候字母属于输入框，漏到列表就变成"首字母跳转"了。
        if self.confirm_delete.is_some() {
            return self.confirm_key(&key, cx);
        }
        if self.rename_box.is_some() {
            return self.rename_key(&key, modifiers, text, cx);
        }
        let extend = modifiers.shift;
        if key == "escape" && (self.controls.open || self.controls.drag.is_some()) {
            self.cancel_column_drag();
            cx.notify();
            return true;
        }
        if modifiers.control && modifiers.shift && !modifiers.alt {
            let mode=match key.as_str() {"1"=>Some("details"),"2"=>Some("icons"),"3"=>Some("columns"),"4"=>Some("combined"),_=>None};
            if let Some(mode)=mode { return self.set_view_mode(mode,cx).is_ok(); }
        }
        if self.is_browser() && !self.is_grid() && !modifiers.alt && !modifiers.control && !modifiers.shift {
            if key=="left" { return self.go_up(cx) }
            if key=="right" && self.model.current_row().and_then(|r|self.model.entry_at(r)).is_some_and(Entry::is_dir) {
                return self.enter_current(cx)
            }
        }
        let count = self.model.row_count();
        let grid = self.is_grid();
        if grid && !modifiers.alt && !modifiers.platform {
            if let Some(target) = grid_navigation_target(
                &key, self.model.current_row(), count, self.icon_cols, self.visible_grid_rows(),
            ) {
                if modifiers.shift {
                    self.model.select_range_to(target, modifiers.control);
                } else if modifiers.control {
                    self.model.focus_row(target);
                } else {
                    self.model.select_only(target);
                }
                self.scroll_to_model_row(target);
                self.dirty = true;
                cx.notify();
                return true;
            }
        }
        match key.as_str() {
            "up" => self.model.move_current(-1, extend),
            "down" => self.model.move_current(1, extend),
            "home" => self.model.move_to(0, extend),
            "end" => self.model.move_to(count.saturating_sub(1), extend),
            "pageup" => {
                let step = self.visible_rows() as isize;
                self.model.move_current(-step, extend);
            }
            "pagedown" => {
                let step = self.visible_rows() as isize;
                self.model.move_current(step, extend);
            }
            // Alt+Enter 必须在 Enter 之前：否则会先被"打开"吃掉。
            "enter" if modifiers.alt => self.open_properties(cx),
            "enter" => return self.enter_current(cx),
            "backspace" => return self.go_up(cx),
            "escape" => {
                self.browser.upper_band = None;
                self.browser.upper_press = false;
                self.drag_press = None;
                self.clear_selection(cx);
                return true;
            }
            "a" if is_file_shortcut(&key, modifiers) => self.model.select_all(),
            "space" if grid && modifiers.shift && !modifiers.control && !modifiers.alt && !modifiers.platform => {
                self.model.add_row_to_selection(self.model.current_row().unwrap_or(0));
            }
            "space" if modifiers.control => self.model.toggle_row(
                self.model.current_row().unwrap_or(0),
            ),
            // ---- M2c：日常快捷键（M5a 起确认与否由 settings 决定） ----
            "delete" if modifiers.shift => {
                if self.permanent_delete_confirm {
                    self.ask_permanent_delete(cx)
                } else {
                    self.permanent_delete_now(cx)
                }
            }
            "delete" => {
                if self.confirm_trash {
                    self.ask_trash(cx)
                } else {
                    self.trash_selection(cx)
                }
            }
            "f2" => self.open_rename_box(cx),
            "f5" => {
                // 不报条目数：begin_load 已经把模型清空了，此刻读出来一定是 0
                // （第一版就是这么写出"已刷新 · 0 项"的）。条目数在状态栏本来就有。
                self.refresh_from_shell(cx);
                self.status_message = Some(crate::tr_src!("filePanel", "已刷新").to_string());
            }
            "z" if modifiers.control && !modifiers.shift && !modifiers.alt && !modifiers.platform => self.undo_step(cx),
            "z" if modifiers.control && modifiers.shift && !modifiers.alt && !modifiers.platform => self.redo_step(cx),
            "y" if modifiers.control && !modifiers.shift && !modifiers.alt && !modifiers.platform => self.redo_step(cx),
            "c" if modifiers.control && modifiers.shift && !modifiers.alt && !modifiers.platform => {
                self.copy_absolute_paths(cx);
            }
            "c" if modifiers.control && !modifiers.shift && !modifiers.alt && !modifiers.platform => {
                self.copy_selection_to_clipboard(clipboard::ClipEffect::Copy, cx)
            }
            "x" if is_file_shortcut(&key, modifiers) => {
                self.copy_selection_to_clipboard(clipboard::ClipEffect::Move, cx)
            }
            "v" if is_file_shortcut(&key, modifiers) => {
                self.paste_from_clipboard(cx);
            }
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    // 带 Ctrl/Alt 的单字母是窗口级快捷键（Ctrl+T/W/B/J/P），
                    // 列表不能把它当成"首字母跳转"吃掉，否则 root 永远收不到。
                    (Some(ch), None)
                        if ch.is_alphabetic() && !modifiers.control && !modifiers.alt =>
                    {
                        self.model.jump_to_letter(ch);
                    }
                    _ => return false,
                }
            }
        }
        if let Some(row) = self.model.current_row() {
            self.scroll_to_model_row(row);
        }
        self.dirty = true;
        cx.notify();
        true
    }

    // ---- M2c：撤销栈 / 剪贴板 / 日常快捷键 ----

    /// 焦点可以停在取消选中的行上。文件操作只能使用当前可见的明确选择。
    fn action_paths(&self) -> Vec<String> {
        self.model.selected_paths(usize::MAX)
    }

    /// Delete：进回收站，退路是 Ctrl+Z。
    ///
    /// 默认不确认（settings 的 `files.confirmTrash` 默认 false）：回收站可还原，
    /// 多一次确认只会打断连续删除；打开后走 ask_trash 的同一套浮层。
    fn trash_selection(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some(crate::tr_src!("filePanel", "删除：没有选中项").to_string());
            cx.notify();
            return;
        }
        let count = paths.len();
        self.status_message = Some(match file_ops::submit(file_ops::Op::delete(paths, false)) {
            Ok(_) => crate::tr_src_args!("filePanel", "删除 {count} 项已加入队列", "删除 {count} 项已加入队列", &[("count", &(count))]),
            Err(err) => crate::tr_src_args!("filePanel", "删除失败：{err}", "删除失败：{err}", &[("err", &(err))]),
        });
        cx.notify();
    }

    /// `files.confirmTrash` 打开时的 Delete：先确认再进回收站。
    fn ask_trash(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some(crate::tr_src!("filePanel", "删除：没有选中项").to_string());
            cx.notify();
            return;
        }
        self.status_message = None;
        self.confirm_delete = Some(ConfirmDelete {
            paths,
            cancel_focused: true,
            permanent: false,
        });
        self.dirty = true;
        cx.notify();
    }

    /// Shift+Delete：永久删除不可撤销，先弹确认（默认焦点在"取消"）。
    fn ask_permanent_delete(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some(crate::tr_src!("filePanel", "永久删除：没有选中项").to_string());
            cx.notify();
            return;
        }
        self.status_message = None;
        self.confirm_delete = Some(ConfirmDelete {
            paths,
            cancel_focused: true,
            permanent: true,
        });
        self.dirty = true;
        cx.notify();
    }

    /// 关掉确认后的 Shift+Delete：直接永久删除，但必须留一句红字状态。
    ///
    /// 文案里带"无法"是**故意的**：toast 的红/绿按失败词表分类（status_bar::ToastKind），
    /// 不含这些词就会被当成功显示成绿色——"不可恢复"这件事不能是绿色。
    fn permanent_delete_now(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some(crate::tr_src!("filePanel", "永久删除：没有选中项").to_string());
            cx.notify();
            return;
        }
        let count = paths.len();
        self.status_message =
            Some(
                match file_ops::submit(file_ops::Op::delete(paths, true)) {
                    Ok(_) => crate::tr_src_args!("filePanel", "永久删除 {count} 项已加入队列（无法还原）", "永久删除 {count} 项已加入队列（无法还原）", &[("count", &(count))]),
                    Err(err) => crate::tr_src_args!("filePanel", "永久删除失败：{err}", "永久删除失败：{err}", &[("err", &(err))]),
                },
            );
        self.dirty = true;
        cx.notify();
    }

    /// 确认浮层按键：Tab/方向键换焦点，回车执行当前焦点，Esc 取消。
    fn confirm_key(&mut self, key: &str, cx: &mut Context<RootView>) -> bool {
        match key {
            "escape" => self.cancel_confirm(cx),
            "tab" | "left" | "right" | "up" | "down" => {
                if let Some(confirm) = self.confirm_delete.as_mut() {
                    confirm.cancel_focused = !confirm.cancel_focused;
                }
                self.dirty = true;
                cx.notify();
            }
            "enter" => self.accept_confirm(cx),
            // 浮层吃掉其余按键：确认框开着的时候按 F2/Delete 不该穿透到列表。
            _ => {}
        }
        true
    }

    pub(crate) fn cancel_confirm(&mut self, cx: &mut Context<RootView>) {
        if self.confirm_delete.take().is_some() {
            self.status_message = Some(crate::tr_src!("filePanel", "已取消删除").to_string());
            self.dirty = true;
            cx.notify();
        }
    }

    pub(crate) fn accept_confirm(&mut self, cx: &mut Context<RootView>) {
        let Some(confirm) = self.confirm_delete.take() else {
            return;
        };
        if confirm.cancel_focused {
            self.status_message = Some(crate::tr_src!("filePanel", "已取消删除").to_string());
        } else if self.action_paths() != confirm.paths {
            self.status_message = Some(crate::tr_src!("filePanel", "选择已变化，已取消删除").to_string());
        } else {
            let count = confirm.paths.len();
            self.status_message = Some(if confirm.permanent {
                match file_ops::submit(file_ops::Op::delete(confirm.paths, true)) {
                    Ok(_) => crate::tr_src_args!("filePanel", "永久删除 {count} 项已加入队列（无法还原）", "永久删除 {count} 项已加入队列（无法还原）", &[("count", &(count))]),
                    Err(err) => crate::tr_src_args!("filePanel", "永久删除失败：{err}", "永久删除失败：{err}", &[("err", &(err))]),
                }
            } else {
                match file_ops::submit(file_ops::Op::delete(confirm.paths, false)) {
                    Ok(_) => crate::tr_src_args!("filePanel", "删除 {count} 项已加入队列", "删除 {count} 项已加入队列", &[("count", &(count))]),
                    Err(err) => crate::tr_src_args!("filePanel", "删除失败：{err}", "删除失败：{err}", &[("err", &(err))]),
                }
            });
        }
        self.dirty = true;
        cx.notify();
    }

    /// 文件默认选中主名；文件夹即使包含点号也选中全名。
    fn open_rename_box(&mut self, cx: &mut Context<RootView>) {
        use gpui::AppContext;
        let Some(entry) = self.model.selected_rows(1).first().and_then(|i| self.model.entry_at(*i)) else {
            self.status_message = Some(crate::tr_src!("filePanel", "重命名：没有选中项").to_string());
            cx.notify();
            return;
        };
        let path = entry.path.to_string();
        let name = entry.name.to_string();
        let directory = entry.is_dir();
        self.status_message = None;
        let editor = cx.new(|_| address_bar::Editor::rename(self.list_focus.clone(), &name, directory));
        self.rename_box = Some(RenameBox {
            editor,
            text: name.clone(),
            original: name,
            path,
            drive: None,
        });
        self.dirty = true;
        cx.notify();
    }

    fn rename_drive(&mut self, drive: bosun_win::drives::DriveInfo, cx: &mut Context<RootView>) {
        use gpui::AppContext;
        let label = drive.label.clone();
        self.rename_box = Some(RenameBox {
            editor: cx.new(|_| address_bar::Editor::rename(self.list_focus.clone(), &label, true)),
            text: label.clone(),
            original: label,
            path: drive.root.clone(),
            drive: Some(drive),
        });
        cx.notify();
    }

    fn rename_key(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        text: Option<&str>,
        cx: &mut Context<RootView>,
    ) -> bool {
        let Some(mut rename) = self.rename_box.take() else {
            return true;
        };
        if rename.editor.read(cx).has_composition() {
            self.rename_box = Some(rename);
            return false;
        }
        match key {
            "escape" => {
                self.status_message = Some(crate::tr_src!("filePanel", "已取消重命名").to_string());
            }
            "enter" | "tab" => {
                rename.text = rename.editor.read(cx).committed_search_text().unwrap_or_default().to_owned();
                let message = match self.commit_rename(&rename, cx) {
                    Ok(message) => message,
                    Err(error) => {
                        self.status_message = Some(crate::tr_src_args!("filePanel", "重命名失败：{error}", "重命名失败：{error}", &[("error", &(error))]));
                        self.rename_box = Some(rename);
                        cx.notify();
                        return true;
                    }
                };
                if key == "tab" && rename.drive.is_none() {
                    let step = if modifiers.shift { -1 } else { 1 };
                    if let Some(next) = self.model.current_row().and_then(|row| row.checked_add_signed(step))
                        .filter(|&i| i < self.model.row_count()) {
                        self.select_only(next, cx);
                        self.scroll_to_model_row(next);
                        self.open_rename_box(cx);
                    }
                }
                self.status_message = Some(message);
            }
            _ => {
                let handled = rename.editor.update(cx, |editor, cx| {
                    let handled = editor.search_key(key, modifiers, text).unwrap_or(true);
                    if handled { cx.notify(); }
                    handled
                });
                rename.text = rename.editor.read(cx).committed_search_text().unwrap_or_default().to_owned();
                self.rename_box = Some(rename);
                return handled || modifiers.control || modifiers.alt;
            }
        }
        self.dirty = true;
        cx.notify();
        true
    }

    /// 回车提交：先做本地校验，能被 Shell 直接拒绝的形状不要变成一条失败记录。
    fn commit_rename(&mut self, rename: &RenameBox, cx: &mut Context<RootView>) -> Result<String, String> {
        let name = rename.text.trim().to_string();
        if name.is_empty() && rename.drive.is_none() {
            return Err(crate::tr_src!("filePanel", "名字不能为空").into());
        }
        if name == rename.original {
            return Ok(crate::tr_src!("filePanel", "名字没有变化").into());
        }
        if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            return Err(crate::tr_src_args!("filePanel", "名字里有非法字符（{name}）", "名字里有非法字符（{name}）", &[("name", &(name))]));
        }
        if let Some(drive) = rename.drive.clone() {
            use gpui::AppContext;
            cx.spawn(async move |root, cx| {
                if !root.update(cx, |root, _| root.current_drive(&drive)).unwrap_or(false) {
                    let _ = root.update(cx, |root, cx| root.show_toast(
                        crate::tr_src!("filePanel", "驱动器已变化，请重新打开菜单"),
                        crate::status_bar::ToastKind::Error, cx,
                    ));
                    return;
                }
                let result = cx.background_spawn(async move {
                    bosun_win::context_menu::rename_drive(&drive.root, &name)
                }).await;
                bosun_win::drives::spawn_refresh();
                let _ = root.update(cx, |root, cx| match result {
                    Ok(()) => root.show_toast(crate::tr_src!("filePanel", "驱动器已重命名"), crate::status_bar::ToastKind::Success, cx),
                    Err(err) => root.show_toast(err, crate::status_bar::ToastKind::Error, cx),
                });
            }).detach();
            return Ok(crate::tr_src!("filePanel", "正在重命名驱动器…").into());
        }
        if name.ends_with('.') || name.chars().any(char::is_control) {
            return Err(crate::tr_src!("filePanel", "文件名不能以点结尾或包含控制字符").into());
        }
        file_ops::submit(file_ops::Op::rename(rename.path.clone(), name.clone()))?;
        Ok(crate::tr_src_args!("filePanel", "重命名已加入队列：{name}", "重命名已加入队列：{name}", &[("name", &(name))]))
    }

    pub(crate) fn accept_rename(&mut self, cx: &mut Context<RootView>) {
        self.rename_key("enter", Modifiers::default(), None, cx);
    }

    pub(crate) fn cancel_rename(&mut self, cx: &mut Context<RootView>) {
        if self.rename_box.take().is_some() {
            self.status_message = Some(crate::tr_src!("filePanel", "已取消重命名").to_string());
            self.dirty = true;
            cx.notify();
        }
    }

    /// 撤销可能跨多个目录和任务。由窗口持有对应的编号，关闭发起窗格后仍能收到结果。
    fn undo_step(&mut self, cx: &mut Context<RootView>) {
        let outcome = undo_ops::undo_submit();
        if outcome.pending {
            self.status_message = Some(crate::tr_src_args!("filePanel", "撤销已加入队列：{}", "撤销已加入队列：{arg0}", &[("arg0", &(outcome.description))]));
            let root = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = root.update(cx, |view, _| view.pending_undo.push(outcome));
            });
        } else {
            self.status_message = Some(outcome.status());
        }
        self.dirty = true;
        cx.notify();
    }

    /// Ctrl+Y / Ctrl+Shift+Z：重做一步。和撤销共用 pending_undo 回执，
    /// 因为 Redo 完成时会正常记录新的 Undo 条目，只是不把它再压回 Redo。
    fn redo_step(&mut self, cx: &mut Context<RootView>) {
        let outcome = undo_ops::redo_submit();
        if outcome.pending {
            self.status_message = Some(crate::tr_src_args!("filePanel", "重做已加入队列：{}", "重做已加入队列：{arg0}", &[("arg0", &(outcome.description))]));
            let root = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = root.update(cx, |view, _| view.pending_undo.push(outcome));
            });
        } else {
            self.status_message = Some(outcome.status());
        }
        self.dirty = true;
        cx.notify();
    }

    fn copy_absolute_paths(&mut self, cx: &mut Context<RootView>) {
        let paths = if self.everything.active() { self.everything.selected_paths() }
            else { self.model.selected_paths(usize::MAX) };
        let text = if paths.is_empty() {
            self.path.as_ref().map(|path| path.to_string_lossy().into_owned())
        } else {
            Some(paths.join("\r\n"))
        };
        if let Some(text) = text {
            self.status_message = Some(match clipboard::set_text(&text) {
                Ok(_) => crate::tr_src!("filePanel", "已复制绝对路径").into(),
                Err(error) => crate::tr_src_args!("filePanel", "复制路径失败：{error}", "复制路径失败：{error}", &[("error", &(error))]),
            });
            cx.notify();
        }
    }

    /// Ctrl+C / Ctrl+X：写 CF_HDROP + Preferred DropEffect，Explorer 能直接粘贴。
    fn copy_selection_to_clipboard(
        &mut self,
        effect: clipboard::ClipEffect,
        cx: &mut Context<RootView>,
    ) {
        let paths = if self.everything.active() { self.everything.selected_paths() } else { self.action_paths() };
        if paths.is_empty() {
            self.status_message = Some(crate::tr_src!("filePanel", "剪贴板：没有选中项").to_string());
            cx.notify();
            return;
        }
        let verb = if effect == clipboard::ClipEffect::Move {
            crate::tr_src!("filePanel", "剪切")
        } else {
            crate::tr_src!("filePanel", "复制")
        };
        self.status_message = Some(match clipboard::set_files(&paths, effect) {
            Ok(count) => crate::tr_src_args!("filePanel", "已{verb} {count} 项到剪贴板 · Ctrl+V 粘贴", "已{verb} {count} 项到剪贴板 · Ctrl+V 粘贴", &[("verb", &(verb)), ("count", &(count))]),
            Err(err) => crate::tr_src_args!("filePanel", "{verb}到剪贴板失败：{err}", "{verb}到剪贴板失败：{err}", &[("verb", &(verb)), ("err", &(err))]),
        });
        self.dirty = true;
        cx.notify();
    }

    fn paste_from_clipboard(&mut self, cx: &mut Context<RootView>) {
        if let Err(error) = self.paste_here(cx) {
            self.status_message = Some(error);
            cx.notify();
        }
    }

    /// Ctrl+V / 探针 paste：读剪贴板，按 DropEffect 走队列。
    pub fn paste_here(&mut self, cx: &mut Context<RootView>) -> Result<PasteReport, String> {
        let Some(target) = self.path_text() else {
            return Err(crate::tr_src!("filePanel", "粘贴：当前不是文件系统目录").to_string());
        };
        self.paste_into(target, cx)
    }

    fn paste_into(&mut self, target: String, cx: &mut Context<RootView>) -> Result<PasteReport, String> {
        let payload = clipboard::read_files()?;
        if payload.paths.is_empty() {
            return Err(crate::tr_src!("filePanel", "剪贴板里没有文件").to_string());
        }
        let count = payload.paths.len();
        let op = match payload.effect {
            clipboard::ClipEffect::Copy => {
                file_ops::Op::copy(payload.paths.clone(), target.clone())
            }
            clipboard::ClipEffect::Move => {
                file_ops::Op::move_to(payload.paths.clone(), target.clone())
            }
        };
        let op_id = file_ops::submit_interactive(op)?;
        let verb = if payload.effect == clipboard::ClipEffect::Move {
            crate::tr_src!("filePanel", "剪切")
        } else {
            crate::tr_src!("filePanel", "复制")
        };
        self.status_message = Some(crate::tr_src_args!("filePanel", "粘贴 {count} 项已加入队列（{verb}自剪贴板）", "粘贴 {count} 项已加入队列（{verb}自剪贴板）", &[("count", &(count)), ("verb", &(verb))]));
        self.dirty = true;
        cx.notify();
        Ok(PasteReport {
            effect: payload.effect.as_str().to_string(),
            count,
            target,
            op_id,
        })
    }

    /// Ctrl+Shift+N：在当前目录新建文件夹，走 IFileOperation 队列。
    ///
    /// Qt 版先弹一个可输入名字的对话框；本期的 F2 重命名框是唯一的自绘输入控件，
    /// 把它扩展成通用输入框会把「没有 IME、没有选区」的限制扩散到创建流程，
    /// 所以这里按 Explorer 的默认名建「新建文件夹」，重名补 (2)/(3)，建完能直接 F2 改名。
    pub fn create_folder_here(&mut self, cx: &mut Context<RootView>) -> Result<String, String> {
        let dir = self
            .path_text()
            .ok_or_else(|| crate::tr_src!("filePanel", "当前页签不是文件系统目录").to_string())?;
        let name = unique_folder_name(Path::new(&dir), crate::tr_src!("filePanel", "新建文件夹"));
        let target = Path::new(&dir).join(&name);
        let outcome = file_ops::submit(file_ops::Op::create_folder(dir, name.clone()));
        self.status_message = Some(match &outcome {
            Ok(_) => crate::tr_src_args!("filePanel", "新建文件夹已加入队列：{name}", "新建文件夹已加入队列：{name}", &[("name", &(name))]),
            Err(err) => crate::tr_src_args!("filePanel", "新建文件夹失败：{err}", "新建文件夹失败：{err}", &[("err", &(err))]),
        });
        self.dirty = true;
        cx.notify();
        outcome.map(|_| target.to_string_lossy().into_owned())
    }

    /// Alt+Enter：属性对话框。复用 context_menu 的 properties verb（不另造一套 Shell 调用）。
    ///
    /// 为什么用 Task 延后一帧：属性对话框自带模态消息循环，不能在 GPUI 的事件派发里
    /// 直接进（那时 AppCell 还被借用），与右键菜单同一个理由（见 request_menu）。
    fn open_properties(&mut self, cx: &mut Context<RootView>) {
        let paths = self.action_paths();
        if paths.is_empty() {
            self.status_message = Some(crate::tr_src!("filePanel", "属性：没有选中项").to_string());
            cx.notify();
            return;
        }
        self.status_message = Some(crate::tr_src_args!("filePanel", "正在打开属性（{} 项）", "正在打开属性（{arg0} 项）", &[("arg0", &(paths.len()))]));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let outcome = show_properties(&paths);
            let _ = this.update(cx, |root, cx| {
                let panel = root.active_panel_mut();
                panel.status_message = Some(match outcome {
                    Ok(()) => crate::tr_src!("filePanel", "属性对话框已关闭").to_string(),
                    Err(err) => crate::tr_src_args!("filePanel", "打开属性失败：{err}", "打开属性失败：{err}", &[("err", &(err))]),
                });
                // 属性里能改只读/隐藏：回来重新枚举一次，列表才对得上。
                panel.refresh_from_shell(cx);
            });
        })
        .detach();
    }
}

/// 不撞名的文件夹名：新建文件夹 → 新建文件夹 (2) → (3)…（Explorer 的命名方式）。
///
/// 为什么不让 IFileOperation 去撞名：NewItem 不吃 FOF_RENAMEONCOLLISION，
/// 撞名时 PT_SHELL_EXTENSIONS 的行为是实现细节，自己算一遍是唯一确定的做法。
fn unique_folder_name(dir: &Path, base: &str) -> String {
    let mut candidate = base.to_string();
    let mut index = 2;
    while dir.join(&candidate).exists() {
        candidate = format!("{base} ({index})");
        index += 1;
        if index > 1000 {
            break;
        }
    }
    candidate
}

/// 多步撤销只在所有编号都有结果时播报一次。无关任务不能改变撤销的成败。
pub(crate) fn queue_status(
    pending: &mut Vec<undo_ops::UndoOutcome>,
    result: &OpResult,
) -> Option<(String, bool)> {
    let Some(index) = pending.iter().position(|u| u.op_ids.contains(&result.op_id)) else {
        return Some((file_op_status(result), result.ok && !result.cancelled));
    };
    let undo = &mut pending[index];
    undo.op_ids.retain(|id| *id != result.op_id);
    if (!result.ok || result.cancelled) && undo.error.is_none() {
        undo.error = Some(file_op_status(result));
    }
    if !undo.op_ids.is_empty() {
        return None;
    }
    let undo = pending.swap_remove(index);
    let verb = if undo.is_redo { crate::tr_src!("filePanel", "重做") } else { crate::tr_src!("filePanel", "撤销") };
    match undo.error {
        Some(error) => Some((crate::tr_src_args!("filePanel", "{verb}未完成：{}（{error}）", "{verb}未完成：{arg0}（{error}）", &[("verb", &(verb)), ("arg0", &(undo.description)), ("error", &(error))]), false)),
        None => {
            if let Some(redo) = undo.redo.clone() {
                bosun_core::undo::push_redo(redo);
            }
            let text = if undo.is_redo {
                bosun_core::undo::redo_status(&undo.description)
            } else {
                bosun_core::undo::undo_status(&undo.description)
            };
            Some((text, true))
        }
    }
}

pub(crate) fn file_op_status(result: &OpResult) -> String {
    let verb = if result.kind == "restore" {
        crate::tr_src!("filePanel", "还原")
    } else {
        file_ops::OpKind::parse(&result.kind)
            .map(|kind| kind.verb_cn())
            .unwrap_or(crate::tr_src!("filePanel", "操作"))
    };
    if result.cancelled {
        return crate::tr_src_args!("filePanel", "{verb}已取消（完成 {} 项，失败 {} 项）", "{verb}已取消（完成 {arg0} 项，失败 {arg1} 项）", &[("verb", &(verb)), ("arg0", &(result.completed)), ("arg1", &(result.failed))]);
    }
    if result.ok {
        let mut text = crate::tr_src_args!("filePanel", "已{verb} {} 项 · {} ms", "已{verb} {arg0} 项 · {arg1} ms", &[("verb", &(verb)), ("arg0", &(result.completed)), ("arg1", &(result.elapsed_ms))]);
        // 删除的 created 是回收站里的内部名（$RZxxxx.txt），播报出来只会让人困惑。
        if !result.created.is_empty() && result.kind != "delete" {
            let shown = result.created.iter().take(3).cloned().collect::<Vec<_>>();
            text.push_str("：");
            text.push_str(&shown.join("、"));
        }
        return text;
    }
    let state = if result.completed > 0 { crate::tr_src!("filePanel", "部分完成") } else { crate::tr_src!("filePanel", "失败") };
    let mut text = crate::tr_src_args!("filePanel", "{verb}{state}（完成 {} 项", "{verb}{state}（完成 {arg0} 项", &[("verb", &(verb)), ("state", &(state)), ("arg0", &(result.completed))]);
    if result.failed > 0 {
        text.push_str(&crate::tr_src_args!("filePanel", "，失败 {} 项", "，失败 {arg0} 项", &[("arg0", &(result.failed))]));
    }
    text.push('）');
    if let Some(error) = &result.error {
        text.push_str(" · ");
        let code=error.to_ascii_uppercase();
        for (codes,hint) in [
            (["80070020","80070021"],crate::tr_src!("filePanel", "文件被占用，请关闭使用它的程序后重试")),
            (["80070005","80270005"],crate::tr_src!("filePanel", "权限不足，请检查源和目标目录权限")),
            (["80070070","80070027"],crate::tr_src!("filePanel", "磁盘空间不足，请释放空间后重试")),
        ] {
            if codes.iter().any(|s|code.contains(s)) {text.push_str(hint);text.push_str(" · ");break;}
        }
        text.push_str(error);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_drop_scroll_accelerates_towards_each_edge() {
        let speed = |y| drop_edge_scroll_speed(y, 300.0);
        assert_eq!(speed(150.0), 0.0);
        assert_eq!(speed(56.0), 0.0);
        assert_eq!(speed(244.0), 0.0);
        assert_eq!(speed(-1.0), 0.0);
        assert_eq!(speed(300.0), 0.0);
        assert!(speed(3.0) < speed(28.0) && speed(28.0) < 0.0);
        assert!(speed(297.0) > speed(272.0) && speed(272.0) > 0.0);
        assert_eq!(speed(3.0), -speed(297.0));
        assert_eq!(drop_edge_scroll_speed(20.0, 40.0), 0.0);
    }

    #[test]
    fn grid_navigation_follows_columns_and_stays_in_bounds() {
        let next = |key, item| grid_navigation_target(key, Some(item), 11, 4, 2);
        assert_eq!(next("right", 2), Some(3));
        assert_eq!(next("right", 3), Some(3));
        assert_eq!(next("left", 4), Some(4));
        assert_eq!(next("down", 2), Some(6));
        assert_eq!(next("down", 7), Some(10));
        assert_eq!(next("up", 10), Some(6));
        assert_eq!(next("pagedown", 1), Some(9));
        assert_eq!(next("pageup", 9), Some(1));
        assert_eq!(grid_navigation_target("down", None, 0, 4, 2), None);
    }

    fn result(op_id: u64) -> OpResult {
        OpResult {
            op_id,
            kind: "move".into(),
            ok: true,
            completed: 1,
            ..Default::default()
        }
    }

    #[test]
    fn undo_waits_for_its_ids_and_preserves_early_failure() {
        let mut pending = vec![undo_ops::UndoOutcome {
            op_ids: vec![1, 3],
            description: "移动".into(),
            ..Default::default()
        }];
        let failed = OpResult {
            ok: false,
            failed: 1,
            error: Some("权限不足".into()),
            ..result(1)
        };
        assert!(queue_status(&mut pending, &failed).is_none());
        let (message, ok) = queue_status(&mut pending, &result(2)).unwrap();
        assert!(ok && !message.contains("撤销"));
        let (message, ok) = queue_status(&mut pending, &result(3)).unwrap();
        assert!(!ok && message.contains("部分完成") && message.contains("权限不足"));
        assert!(pending.is_empty());
    }

    #[test]
    fn overlapping_undos_and_cancellation_are_independent() {
        let mut pending: Vec<_> = [1, 2].into_iter().map(|id| undo_ops::UndoOutcome {
            op_ids: vec![id],
            description: format!("任务 {id}"),
            ..Default::default()
        }).collect();
        let cancelled = OpResult { cancelled: true, ok: false, ..result(2) };
        let (message, ok) = queue_status(&mut pending, &cancelled).unwrap();
        assert!(!ok && message.contains("任务 2") && message.contains("已取消"));
        let (message, ok) = queue_status(&mut pending, &result(1)).unwrap();
        assert!(ok && message.contains("已撤销") && message.contains("任务 1"));
    }
}

/// 查一次文件行菜单并执行其中的"属性"项。
///
/// 复用 context_menu 的 query_selection + item_verb + invoke_queried：属性对话框是
/// Shell 自己的实现，任何"自己画属性页"的做法都会和系统脱节（大小/权限/自定义页签）。
fn show_properties(paths: &[String]) -> Result<(), String> {
    let summary = bosun_win::context_menu::query_selection(paths, false)?;
    // 先按显示文本找：中文系统上是"属性(&R)"，滤掉加速键标记后含"属性"即可。
    let by_text = summary.items.iter().find(|item| {
        let text: String = item.text.chars().filter(|ch| *ch != '&').collect();
        text.contains("属性")
    });
    let id = match by_text {
        Some(item) => item.id,
        None => {
            // 兜底走规范动词：第三方/localized 菜单的显示文本不可靠，verb 是稳定的。
            let mut found = None;
            for item in &summary.items {
                if let Ok(verb) = bosun_win::context_menu::item_verb(item.id) {
                    if verb.eq_ignore_ascii_case("properties") {
                        found = Some(item.id);
                        break;
                    }
                }
            }
            found.ok_or_else(|| crate::tr_src!("filePanel", "菜单里没有属性项").to_string())?
        }
    };
    bosun_win::context_menu::invoke_queried(id)
}

fn grid_navigation_target(key: &str, current: Option<usize>, count: usize, cols: usize, page: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let cols = cols.max(1);
    if key == "home" { return Some(0); }
    if key == "end" { return Some(last); }
    let current = match current {
        Some(row) => row.min(last),
        None => return match key {
            "left" | "up" | "pageup" => Some(last),
            "right" | "down" | "pagedown" => Some(0),
            _ => None,
        },
    };
    let row = current / cols;
    let col = current % cols;
    let last_row = last / cols;
    let target_row = match key {
        "left" => return Some(if col > 0 { current - 1 } else { current }),
        "right" => return Some(if col + 1 < cols { (current + 1).min(last) } else { current }),
        "up" => row.saturating_sub(1),
        "down" => (row + 1).min(last_row),
        "pageup" => row.saturating_sub(page),
        "pagedown" => row.saturating_add(page).min(last_row),
        _ => return None,
    };
    Some((target_row * cols + col).min(last))
}

fn normalize_key(raw: &str) -> String {
    let text = raw.trim();
    let stripped = text
        .strip_prefix("Key_")
        .or_else(|| text.strip_prefix("key_"))
        .unwrap_or(text);
    let lower = stripped.to_ascii_lowercase();
    match lower.as_str() {
        "return" | "enter" => "enter".to_string(),
        "backspace" | "back" => "backspace".to_string(),
        "up" | "down" | "home" | "end" | "pageup" | "pagedown" | "escape" | "space" => lower,
        other => other.to_string(),
    }
}

/// 解析导航目标：fs:<path>（默认）/ thispc: / recycle:。
///
/// 为什么要接受虚拟位置：M3b 起「此电脑」与「回收站」是中央区的**页签**，
/// 它们的 location 就是这两个 URI（与 Qt 线的 locationUri 同名），
/// 页签切换、前进后退、会话恢复因此只走同一个解析入口。
fn parse_location(target: &str) -> Result<Location, String> {
    let text = target.trim();
    if text.is_empty() {
        return Err("target is empty".to_string());
    }
    let raw = if text.contains(':') && !text.starts_with("\\\\") && text.as_bytes().get(1) != Some(&b':') {
        text.to_string()
    } else {
        format!("fs:{text}")
    };
    match Location::parse(&raw) {
        // 文件系统与两个虚拟位置都放行；搜索等还没实现的 scheme 继续报错。
        Ok(location @ Location::Fs(_)) | Ok(location @ Location::ThisPc) | Ok(location @ Location::RecycleBin) | Ok(location @ Location::Preview(_)) | Ok(location @ Location::GitDiff(_)) | Ok(location @ Location::BatchRename(_)) | Ok(location @ Location::Compare(_)) | Ok(location @ Location::Archive(_)) | Ok(location @ Location::Environment) | Ok(location @ Location::ContextMenuManager) | Ok(location @ Location::Downloads) => {
            Ok(location)
        }
        Ok(other) => Err(crate::tr_src_args!("filePanel", "不支持的位置：{}", "不支持的位置：{scheme}", &[("scheme", &(other.scheme()))])),
        Err(err) => Err(err.to_string()),
    }
}

// ---- 渲染 ----

/// 一条详情/图标视图行的快照。
///
/// 抄出来而不是持借用：行渲染既要读 model，又要可变借用同一格的图标状态去发请求，
/// 而 Entry 还借在 model 上（与 icons.rs 里 IconSpec 的存在理由相同）。
pub(crate) struct RowData {
    pub name: SharedString,
    pub hidden: bool,
    pub is_dir: bool,
    pub selected: bool,
    pub spec: IconSpec,
}

impl RootView {
    pub(crate) fn content_key_down(&mut self, event: &KeyDownEvent, probe: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let stroke = &event.keystroke;
        let panel = self.active_panel();
        if stroke.key == "escape" && panel.rename_box.is_none() && !panel.editing_address() {
            if panel.location().starts_with("thispc:") {
                self.active_panel_mut().selected_drive = None;
            } else if panel.location().starts_with("recycle:") {
                if self.recycle.confirm.is_some() {
                    self.recycle.cancel_confirm();
                } else {
                    self.recycle.selected = None;
                }
            } else {
                return self.active_panel_mut().list_key_down(event, probe, window, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if stroke.key == "space" && stroke.modifiers == Modifiers::default()
            && panel.confirm_delete.is_none() && panel.rename_box.is_none()
            && !panel.editing_address() && !panel.search_open
            && !panel.search_editor.as_ref().is_some_and(|(editor, _)| editor.read(cx).has_composition())
        {
            let target = if panel.everything.active() {
                panel.everything.selected().map(|(path, _)| path)
            } else if panel.location().starts_with("recycle:") && self.recycle.confirm.is_none() {
                self.recycle.selected.and_then(|index| self.recycle.items.get(index)).map(|item| item.parsing.clone())
            } else if panel.location().starts_with("fs:") {
                panel.model.current_row().filter(|row| panel.model.is_selected_row(*row))
                    .or_else(|| panel.model.selected_rows(1).first().copied())
                    .and_then(|row| panel.model.entry_at(row)).map(|entry| entry.path.to_string())
            } else { None };
            if let Some(path) = target {
                if !event.is_held {
                    self.view_item(&path, cx);
                }
                cx.stop_propagation();
                return true;
            }
        }
        self.active_panel_mut().list_key_down(event, probe, window, cx)
    }

    pub(crate) fn row_data(&self, pid: &str, row: usize) -> Option<RowData> {
        let panel = self.panel_for(pid);
        let entry = panel.model.entry_at(row)?;
        Some(RowData {
            name: SharedString::from(entry.name.to_string()),
            hidden: entry.attrs.hidden,
            is_dir: entry.is_dir(),
            selected: panel.model.is_selected_row(row),
            spec: IconSpec::from_entry(entry),
        })
    }

    /// Material 图标（按目标设备像素光栅化，保留 SVG 自身颜色）。
    ///
    /// 返回 None 表示这类图标本轮不接管（Shell 白名单）或 SVG 渲染失败——
    /// 调用方继续走原来的 Shell 图标/占位块，界面不会因为图标而空一格。
    fn material_icon(
        &mut self,
        pid: &str,
        icon: &'static str,
        size: f32,
        cx: &mut Context<RootView>,
    ) -> Option<AnyElement> {
        let renderer = cx.svg_renderer();
        let scale = self.panel_for(pid).icon_scale;
        let image = self
            .panel_mut_for(pid)
            .material
            .image(&renderer, icon, size, scale)?;
        Some(file_icons::icon_element(image, size))
    }

    /// 详情视图行首图标：16 逻辑像素，与占位方块共用同一套外边距，换图时行不跳。
    ///
    /// 详情行一律用**类型图标**（Material）：pdf/docx/mp4/txt/png 在 16px 下要能分辨。
    /// shellWhitelist（.exe/.lnk…）仍走 Shell，因为只有它知道真实图标长什么样。
    pub(crate) fn small_icon(
        &mut self,
        pid: &str,
        spec: &IconSpec,
        name: &str,
        is_dir: bool,
        cx: &mut Context<RootView>,
    ) -> AnyElement {
        let renderer = cx.svg_renderer();
        let panel = self.panel_mut_for(pid);
        icons::small_file_icon(&mut panel.material, &mut panel.icons, &renderer, spec, name, is_dir, panel.icon_scale)
    }

    /// 大图标视图的格子图标：边长跟着档位走（32–88）。
    ///
    /// 分工：**有内容预览的类型**（图片/视频，Shell 缩略图）继续走 Thumb 位图，
    /// 其余类型画 Material（矢量，按档位尺寸现光栅化，88 档也清晰）。
    /// 白名单里的 .exe/.lnk 同样交给 Shell。
    fn thumb_icon_at(&mut self, pid: &str, spec: &IconSpec, name: &str, is_dir: bool,
                     size: f32, cx: &mut Context<RootView>) -> AnyElement {
        if is_dir {
            let panel = self.panel_mut_for(pid);
            let pixels = (size * panel.icon_scale).round() as u32;
            if let Some(image) = panel.icons.custom_folder(&spec.path, pixels.max(1), spec.modified) {
                return div().w(px(size)).h(px(size)).flex_shrink_0()
                    .child(icons::icon_element(image, size)).into_any_element();
            }
        }
        let choice = file_icons::match_icon(name, &spec.extension, is_dir, false);
        let content_preview = !is_dir && file_icons::has_content_preview(&spec.extension);
        if !content_preview && choice.source != file_icons::MatchSource::Shell {
            if let Some(icon) = self.material_icon(pid, choice.icon, size, cx) {
                return div()
                    .w(px(size))
                    .h(px(size))
                    .flex_shrink_0()
                    .child(icon)
                    .into_any_element();
            }
        }
        let panel = self.panel_mut_for(pid);
        let scale = panel.icon_scale;
        match panel.icons.request(IconVariant::Thumb, spec, scale) {
            Some(image) => div()
                .w(px(size))
                .h(px(size))
                .flex_shrink_0()
                .child(icons::icon_element(image, size))
                .into_any_element(),
            None => icons::icon_block(is_dir, size * 0.62),
        }
    }
}

/// 页签标题：目录名（过长在渲染时省略），盘符根本身就用 "D:"。
pub fn tab_title(location: &str) -> String {
    if location.starts_with("batch-rename:") {
        return crate::tr_src!("filePanel", "批量重命名").into();
    }
    if location.starts_with("compare:") {
        return crate::tr_src!("filePanel", "比较工具").into();
    }
    if location.starts_with("archive:") {
        return crate::tr_src!("filePanel", "压缩工具").into();
    }
    if location.starts_with("env:") {
        return crate::tr_src!("filePanel", "环境变量").into();
    }
    if location == "downloads:" {
        return crate::tr_src!("filePanel", "下载管理器").into();
    }
    if location.starts_with("context-menu-manager:") {
        return crate::tr_src!("filePanel", "右键菜单管理").into();
    }
    if let Ok(Location::GitDiff(diff)) = Location::parse(location) {
        let state = if diff.staged { crate::tr_src!("filePanel", "已暂存") } else { crate::tr_src!("filePanel", "未暂存") };
        return format!("{} ({})", diff.file_name(), state);
    }
    // 虚拟位置有固定名字：页签上"此电脑"比"thispc:"可读。
    if location.starts_with("thispc:") {
        return crate::tr_src!("filePanel", "此电脑").to_string();
    }
    if location.starts_with("recycle:") {
        return crate::tr_src!("filePanel", "回收站").to_string();
    }
    let rest = location.strip_prefix("fs:").or_else(|| location.strip_prefix("preview:")).unwrap_or(location);
    let trimmed = rest.trim_end_matches(['/', '\\']);
    if let Some(name) = trimmed.rsplit(['/', '\\']).next() {
        if !name.is_empty() {
            return name.to_string();
        }
    }
    trimmed.to_string()
}

/// 虚拟位置窗格：页签栏 + 此电脑/回收站页面。
///
/// 与文件列表窗格共用同一个外层容器语义（绝对定位 + 点击激活），但**不画工具条**：
/// 对着一个没有列表的页面摆出「详情/大图标/左右上下/过滤」只会让人乱点。
fn render_virtual_pane(
    root: &mut RootView,
    pid: &str,
    rect: Rect,
    location: &str,
    window: &Window,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let scale = window.scale_factor();
    let pid_key = SharedString::from(pid);
    let destination = pid_key.clone();
    let rename_pane = pid_key.clone();
    let tab_bar = render_tab_bar(root, pid, window, cx);
    let address = root.panel_for(pid).address.as_ref()
        .map(|_| address_bar::standalone(root, pid, cx));
    let body = if location.starts_with("thispc:") {
        crate::this_pc_view::render(root, pid, rect.width, scale, cx)
    } else if location.starts_with("env:") {
        let page = root.env_vars_page(cx);
        crate::env_vars::Page::resize(&page, rect.width, rect.height - theme::TAB_BAR_HEIGHT, cx);
        page.into_any_element()
    } else if location.starts_with("context-menu-manager:") {
        root.context_menu_manager_page(cx).into_any_element()
    } else if location == "downloads:" {
        root.download_page(pid, cx).into_any_element()
    } else if let Ok(Location::BatchRename(id)) = Location::parse(location) {
        root.batch_renames.get(&id).map(|page| {
            crate::batch_rename::Page::resize(page, rect.width, rect.height - theme::TAB_BAR_HEIGHT, cx);
            page.clone().into_any_element()
        })
            .unwrap_or_else(|| div().p(px(16.)).child(crate::tr_src!("filePanel", "请在文件列表中重新选择要重命名的项目。")).into_any_element())
    } else if let Ok(Location::Compare(id)) = Location::parse(location) {
        root.compare_pages.get(&id).map(|page| {
            crate::compare::Page::resize(page, rect.width, rect.height - theme::TAB_BAR_HEIGHT, cx);
            page.clone().into_any_element()
        })
            .unwrap_or_else(|| div().p(px(16.)).child(crate::tr_src!("filePanel", "比较页面已关闭。")).into_any_element())
    } else if let Ok(Location::Archive(id)) = Location::parse(location) {
        root.archive_pages.get(&id).map(|page| {
            crate::archive::Page::resize(page, rect.width, cx);
            let target = page.read(cx).drop_bounds.clone();
            div().relative().flex_1().min_h(px(0.)).child(
                canvas(move |bounds,_,_| target.set(Some(bounds)), |_,_,_,_| ()).absolute().inset_0()
            ).child(page.clone()).into_any_element()
        })
            .unwrap_or_else(|| div().p(px(16.)).child(crate::tr_src!("filePanel", "请从「快速访问 → 工具」重新打开压缩工具。")).into_any_element())
    } else if location.starts_with("preview:") || location.starts_with("git-diff:") {
        if let Some(text) = root.viewer_initial_text(pid, location) {
            let title = tab_title(location);
            let path = location.strip_prefix("preview:").unwrap_or(location);
            div().flex_1().min_h(px(0.)).flex().flex_col()
                .child(
                    div().h(px(50.)).px(px(12.)).flex_shrink_0().flex().flex_col().justify_center()
                        .border_b_1().border_color(theme::divider())
                        .child(div().text_size(px(13.)).text_color(theme::text_primary())
                            .whitespace_nowrap().overflow_hidden().text_ellipsis().child(title))
                        .child(div().text_size(px(11.)).text_color(theme::text_tertiary())
                            .whitespace_nowrap().overflow_hidden().text_ellipsis().child(path.to_owned())),
                )
                .child(
                    div().id(SharedString::from(format!("opening-text-{pid}")))
                        .flex_1().min_h(px(0.)).overflow_y_scroll().px(px(12.)).pt(px(8.))
                        .font_family("Consolas").text_size(px(14.)).line_height(px(20.))
                        .text_color(theme::text_primary()).whitespace_nowrap()
                        .child(SharedString::from(text)),
                )
                .into_any_element()
        } else {
            let body = div().flex_1().flex().items_center().justify_center();
            if root.viewer_ready(pid, location) {
                body.into_any_element()
            } else {
                body.text_color(theme::text_tertiary()).child(crate::tr_src!("filePanel", "正在加载预览…")).into_any_element()
            }
        }
    } else {
        crate::recycle_view::render(root, cx)
    };
    let rename = root.panel_for(pid).rename_box.as_ref().map(|rename| rename_overlay(rename, pid, cx));
    div()
        .id(SharedString::from(format!("file-pane-{pid}")))
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width.max(1.0)))
        .h(px(rect.height.max(1.0)))
        .flex()
        .flex_col()
        .overflow_hidden()
        .track_focus(&root.panel_for(pid).list_focus)
        .capture_any_mouse_down(cx.listener(move |root, _, window, cx| {
            if !root.panel_for(pid_key.as_ref()).editing_address() {
                root.focus_content_pane(pid_key.as_ref(), window, cx);
            }
        }))
        .on_drop(cx.listener(move |root, tab: &TabDrag, window, cx| {
            root.move_tab(&tab.pane, tab.index, destination.as_ref(), window, cx);
        }))
        .on_key_down(cx.listener(move |root, event: &KeyDownEvent, window, cx| {
            let panel = root.panel_mut_for(rename_pane.as_ref());
            if panel.rename_box.is_some() {
                let key = &event.keystroke;
                if panel.rename_key(&key.key, key.modifiers, None, cx) { cx.stop_propagation(); }
            } else if ((panel.location().starts_with("recycle:") && matches!(event.keystroke.key.as_str(), "space" | "escape"))
                || (panel.location().starts_with("thispc:") && event.keystroke.key == "escape"))
                && panel.list_focus.is_focused(window)
            {
                root.content_key_down(event, false, window, cx);
            }
        }))
        .child(tab_bar)
        .children(address)
        .child(body)
        .children(rename)
        .into_any_element()
}

/// 渲染一个窗格：页签栏 + 工具条 + 列标题 + 列表 + 浮层。
///
/// 几何由 bosun_core::LayoutNode::geometry 算好后以绝对定位摆进来（ADR 0006），
/// 这里只认 rect，不参与分隔条换算。
pub fn render_pane(
    root: &mut RootView,
    pid: &str,
    rect: Rect,
    active: bool,
    window: &mut Window,
    cx: &mut Context<RootView>,
) -> AnyElement {
    root.panel_mut_for(pid).dismiss_blurred_address(window, cx);
    // 非文件系统的位置（此电脑 / 回收站）走另一条渲染路径：没有工具条/列标题/列表，
    // 也没有枚举器 —— 它们的页面本身就是内容。
    let location = root.panel_for(pid).location.clone();
    if let Ok(Location::ThisPc | Location::RecycleBin | Location::Preview(_) | Location::GitDiff(_) | Location::BatchRename(_) | Location::Compare(_) | Location::Archive(_) | Location::Environment | Location::ContextMenuManager | Location::Downloads) = Location::parse(&location) {
        let _ = active;
        let _ = window;
        return render_virtual_pane(root, pid, rect, &location, window, cx);
    }

    let scale = window.scale_factor();
    let view_mode = root.panel_for(pid).view_mode;
    let recursive = root.panel_for(pid).everything.active();
    let compact = view_mode == "columns" && !recursive;
    let combined = view_mode == "combined" && !recursive;
    let pace = if cx.reduce_motion() { crate::motion::Pace::Off } else { root.motion_pace() };
    // 先布局目录链，网格行数、命中检测和缩放锚点都依赖本帧实际露出的宽度。
    let previous_width = root.panel_for(pid).browser.stack.active_width();
    let browser = (compact || combined).then(|| {
        let drives = root.left.drives.clone();
        browser::render(root.panel_mut_for(pid), pid, rect, &drives, pace, window, cx)
    });
    let current_width = root.panel_for(pid).browser.stack.active_width();
    let filter_focused;
    {
        let panel = root.panel_mut_for(pid);
        // 会话恢复的滚动位置必须等到列表按全量行数布局后的第一帧才设置。
        if let Some(offset) = panel.pending_scroll_apply.take() {
            let state = panel.scroll.0.borrow();
            state.base_handle.set_offset(point(px(0.0), px(-offset)));
        }
        // 行/格子的渲染函数拿不到 Window：DPI 缩放比在这里抄一份。
        panel.icon_scale = scale;
        // 网格几何完全由档位决定（Qt：cellWidth 就是档位列宽，不被窗格宽度摊开）。
        // 双栏档按两列算，列宽 = 可用宽度对半——这正是 Qt twoColGrid 的做法。
        let (cell_width, icon_size, cell_height, cols) =
            grid_geometry(panel.zoom_level, if compact { current_width } else { rect.width });
        let old_cols = panel.icon_cols.max(1);
        panel.icon_cell_width = cell_width;
        panel.icon_size = icon_size;
        panel.icon_cell_height = cell_height;
        panel.icon_cols = cols;
        // 换档后的锚定行要等几何算完才落位：像素偏移在两种行高之间没有可比性。
        if let Some(anchor) = panel.pending_zoom_anchor.take() {
            let viewport = panel.list_height();
            let offset = if panel.is_grid() {
                zoom_anchor_offset(anchor, panel.icon_cols, panel.icon_cell_height, viewport)
            } else {
                zoom_anchor_offset(anchor, 1, theme::ROW_HEIGHT, viewport)
            };
            panel.set_scroll_offset(offset);
        } else if compact && panel.is_grid() && old_cols != panel.icon_cols
            && previous_width > 0. && current_width > 0. && !panel.model.loading()
            && panel.browser.stack.expanded.is_none() && panel.browser.stack.outgoing.is_none()
        {
            // 拖动分隔线跨过换行阈值时，固定可见选中项（否则固定首行）的位置。
            let scroll = panel.scroll_offset();
            let top = (scroll / cell_height).floor() as usize * old_cols;
            let anchor = panel.model.current_row().filter(|index| {
                let y = (index / old_cols) as f32 * cell_height - scroll;
                y + cell_height > 0. && y < panel.list_height()
            }).unwrap_or(top);
            let delta = (anchor / panel.icon_cols) as f32 - (anchor / old_cols) as f32;
            panel.scroll_anim = None;
            panel.set_scroll_offset(scroll + delta * cell_height);
        }
        filter_focused = panel.search_open && panel.list_focus.is_focused(window);
        panel.filter_focused = filter_focused;
    }

    let pid_key = SharedString::from(pid);
    let scroll = root.panel_for(pid).scroll.clone();
    let list_focus = root.panel_for(pid).list_focus.clone();
    let bounds_handle = root.panel_for(pid).list_bounds.clone();

    let error = root.panel_for(pid).error.clone();
    let sort_spec = root.panel_for(pid).model.sort_spec();
    let row_count = root.panel_for(pid).model.display_count();
    let panel = root.panel_for(pid);
    let loading = panel.loader.as_ref().is_some_and(|loader| loader.replacement.is_none());
    let load_age = panel.load_started.elapsed();
    let list_ready_at = panel.list_ready_at;
    let load_generation = panel.load_animation;
    let tab_bar = render_tab_bar(root, pid, window, cx);
    let toolbar = render_toolbar(root, pid, rect, cx);
    let panel = root.panel_mut_for(pid);
    let can_search = panel.path.is_some() && panel.confirm_delete.is_none() && panel.rename_box.is_none();
    let search_visible = panel.search_open || !panel.filter_text.is_empty();
    let editor = can_search.then(|| panel.search_editor(pid, cx));
    let panel = root.panel_mut_for(pid);
    panel.filter_reveal.update(search_visible, pace, Instant::now(), window);
    if search_visible {
        let suggestions = if filter_focused { panel.search_suggestions().len() } else { 0 };
        panel.filter_height = 40. + suggestions as f32 * 31.;
        panel.filter_preview.clone_from(&panel.filter_text);
    }
    let height = panel.filter_height;
    let reveal = panel.filter_reveal.value;
    let filter = if search_visible {
        editor.clone().map(|editor| {
            let filter = render_filter(root, pid, editor, filter_focused, cx);
            let strip = div().flex_shrink_0().overflow_hidden().opacity(0.7 + 0.3 * reveal);
            if reveal < 1. { strip.h(px(height * reveal)).child(filter) } else { strip.child(filter) }
                .into_any_element()
        })
    } else if reveal > 0. {
        let previous = SharedString::from(root.panel_for(pid).filter_preview.clone());
        // IME returns to the hidden editor immediately; the old strip is display-only.
        Some(div().h(px(height * reveal)).flex_shrink_0().overflow_hidden().opacity(reveal)
            .px(px(8.)).child(div().h(px(30.)).rounded(px(5.)).px(px(9.))
                .flex().items_center().gap(px(8.)).bg(theme::field(filter_focused)).border_1().border_color(theme::input_border())
                .child(icon_font::icon("filter", 15., theme::text_secondary()))
                .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis()
                    .child(previous)))
            .into_any_element())
    } else {
        None
    };
    // 搜索栏隐藏时也注册输入处理器，首个拼音组合消息就有接收方。
    let hidden_input = if !search_visible {
        editor.map(|editor| {
            let focus = list_focus.clone();
            canvas(|_, _, _| (), move |bounds, _, window, cx| {
                window.handle_input(&focus, gpui::ElementInputHandler::new(bounds, editor), cx);
            }).absolute().left(px(32.)).bottom(px(9.)).w(px(2.)).h(px(20.))
        })
    } else {
        None
    };

    let current_left = root.panel_for(pid).browser.stack.painted.last().map_or(0., |layer| layer.left);
    let preview_only = compact && root.panel_for(pid).browser.stack.expanded.is_some();
    if preview_only { bounds_handle.set(None); }
    let pressed = matches!(root.panel_for(pid).controls.drag, Some(content::Drag::Current { .. }));
    let handle=(compact && !preview_only).then(||browser::width_handle(pid,rect.width,current_left,current_width,pressed,cx));
    let outgoing = compact.then(|| {
        let browser = &root.panel_for(pid).browser;
        browser.outgoing()
    }).flatten();
    let grid = root.panel_for(pid).is_grid();
    let detail = !grid && !recursive;
    let controls = &mut root.panel_mut_for(pid).controls;
    let show_config = detail && !preview_only && controls.open && controls.editing.is_none();
    controls.reveal.update(show_config, pace, Instant::now(), window);
    let config = (detail && !preview_only && (controls.open || controls.reveal.value > 0.))
        .then(|| content::configure(root.panel_for(pid), pid, window.viewport_size(), cx));
    let columns = root.panel_mut_for(pid).details.layout(if compact {current_width} else {rect.width},false);
    let horizontal=(detail && columns.total>columns.viewport).then(||content::horizontal(&columns,pid,cx));
    let header = if detail {
        render_header(sort_spec, &columns, pid, &root.panel_for(pid).controls, cx)
    } else {
        div().h(px(0.0)).into_any_element()
    };

    let error_banner = match &error {
        Some(message) => div()
            .id(SharedString::from(format!("pane-error-{pid}")))
            .h(px(24.0))
            .flex()
            .items_center()
            .px(px(12.0))
            .text_size(px(12.0))
            .text_color(theme::danger())
            .bg(theme::danger_background())
            .child(SharedString::from(crate::tr_src_args!("filePanel", "打开失败：{message}", "打开失败：{message}", &[("message", &(message))])))
            .into_any_element(),
        None => div().h(px(0.0)).into_any_element(),
    };

    let list = if recursive {
        crate::content_search::render(root, pid, cx)
    } else if row_count == 0 && loading {
        if load_age < Duration::from_millis(95) {
            // Quick folders can show their items directly without flashing a loading label.
            window.request_animation_frame();
            div().h_full().into_any_element()
        } else {
            let placeholder = div().size_full().flex().flex_col().gap(px(12.)).pt(px(12.))
                .pl(px(theme::GUTTER_WIDTH + 12.)).text_size(px(12.)).text_color(theme::text_secondary())
                .child(crate::tr_src!("filePanel", "正在载入…"))
                .children([146., 207., 173., 122.].into_iter().map(|width| {
                    div().flex().items_center().gap(px(11.))
                        .child(div().size(px(20.)).rounded(px(5.)).bg(theme::view_mode_active_background()))
                        .child(div().w(px(width)).h(px(7.)).rounded(px(4.)).bg(theme::view_mode_active_background()))
                }));
            crate::motion::breathe(placeholder, SharedString::from(format!("load-wait-{pid}-{load_generation}")), pace)
        }
    } else if row_count == 0 {
        let (glyph, message) = if error.is_some() {
            ("folder", crate::tr_src!("filePanel", "无法读取此目录"))
        } else if !root.panel_for(pid).filter_text.is_empty() {
            ("filter", crate::tr_src!("filePanel", "没有匹配的项目"))
        } else {
            ("folder-open", crate::tr_src!("filePanel", "此文件夹为空"))
        };
        div()
            .when(error.is_none() && root.panel_for(pid).filter_text.is_empty(), |empty| empty.pt(px(56.)))
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .items_center()
            .justify_center()
            .text_color(theme::text_secondary())
            .text_size(px(13.0))
            .child(icon_font::icon(glyph, 36.0, theme::text_tertiary()))
            .child(message)
            .into_any_element()
    } else if grid {
        let cols = root.panel_for(pid).icon_cols;
        let rows = root.panel_for(pid).icon_rows();
        uniform_list(
            SharedString::from(format!("file-icons-{pid}")),
            rows,
            cx.processor({
                let pid = pid_key.clone();
                move |root, range: std::ops::Range<usize>, _window, cx| {
                    let mut items = Vec::with_capacity(range.len());
                    for grid_row in range {
                        items.push(render_icon_row(root, pid.as_ref(), grid_row, cols, cx));
                    }
                    items
                }
            }),
        )
        .track_scroll(&scroll)
        .h_full()
        .into_any_element()
    } else {
        uniform_list(
            SharedString::from(format!("file-rows-{pid}")),
            row_count,
            cx.processor({
                let pid = pid_key.clone();
                move |root, range: std::ops::Range<usize>, _window, cx| {
                    let mut items = Vec::with_capacity(range.len());
                    for row in range {
                        if let Some(file)=root.panel_for(&pid).model.file_row(row) {
                            items.push(render_details_row(root, pid.as_ref(), file, &columns, false, cx));
                        } else {
                            items.push(content::group_header(root.panel_for(&pid),&pid,row,cx));
                        }
                    }
                    items
                }
            }),
        )
        .track_scroll(&scroll)
        .h_full()
        .into_any_element()
    };

    let arrival = pace.duration(210.);
    let arrival_progress = list_ready_at
        .filter(|_| !recursive && row_count > 0)
        .map(|start| start.elapsed())
        .filter(|elapsed| *elapsed < arrival)
        .map(|elapsed| elapsed.as_secs_f32() / arrival.as_secs_f32());
    let list = if let Some(progress) = arrival_progress {
        let alpha = crate::motion::ease_out(progress);
        window.request_animation_frame();
        div().relative().size_full()
            .child(div().size_full().opacity(0.48 + 0.52 * alpha).child(list))
            .child(div().absolute().left(px(theme::GUTTER_WIDTH)).top(px(0.))
                .w(gpui::relative(0.14 + 0.37 * alpha)).h(px(2.))
                .rounded_full().bg(theme::accent()).opacity(1. - crate::motion::ease_in_out(progress)))
            .into_any_element()
    } else {
        list
    };

    // 框选矩形画的是**最近一次已应用到选择集的那个矩形**（BandDrag.rect），不再自己重算：
    // 渲染与命中用同一组数字，"画出来压住了这一行、却没选中"这类分叉从结构上消失。
    // 自动滚动每推一帧都会先 refresh_band_geometry 再重绘，所以矩形仍然跟着内容走。
    let band_overlay = root.panel_for(pid).band.as_ref().filter(|band| {
        band.moved && !root.cross_band_active()
    }).map(|band| band_box(band.rect));

    let drop_overlay = root.panel_for(pid).drop_overlay.clone();
    let panel = root.panel_for(pid);
    let geometry = panel.drop_overlay_geometry(rect.width, panel.list_height());
    let hover = panel.gpui_drop_hover();
    drop_overlay.update(cx, |overlay, cx| {
        if overlay.geometry != geometry || overlay.hover.as_ref() != hover {
            overlay.geometry = geometry;
            overlay.hover = hover.cloned();
            if overlay.hover.is_some() { cx.notify(); }
        }
    });

    // 进度浮层：只在 IFileOperation 队列有活时出现，绝对定位在列表底部，不占布局高度。
    let io_progress = root.panel_for(pid).io_progress.clone();
    let io_overlay = io_progress.map(|progress| file_op_overlay(&progress, pid, cx));
    let io_overlay = io_overlay.map(|element| crate::motion::enter(
        div().absolute().inset_0().child(element), SharedString::from(format!("io_overlay-{pid}")),
        pace, 125., 0.72,
    ));

    // M2c 浮层：与进度浮层同一种做法 —— 绝对定位、不占布局高度，
    // 按键由 handle_key 的"浮层优先"分支接管（见 handle_key_text）。
    let rename_layer = root
        .panel_for(pid)
        .rename_box
        .as_ref()
        .map(|rename| rename_overlay(rename, pid, cx));
    let rename_layer = rename_layer.map(|element| crate::motion::enter(
        div().absolute().inset_0().child(element), SharedString::from(format!("rename_layer-{pid}")),
        pace, 125., 0.72,
    ));
    let confirm_layer = root
        .panel_for(pid)
        .confirm_delete
        .as_ref()
        .map(|confirm| confirm_overlay(confirm, pid, cx));
    let confirm_layer = confirm_layer.map(|element| crate::motion::enter(
        div().absolute().inset_0().child(element), SharedString::from(format!("confirm_layer-{pid}")),
        pace, 125., 0.72,
    ));

    // 滚动条覆盖层：列表之后画，占最右侧 8 DIP（只吃那一窄条的鼠标）。
    let scrollbar = render_scrollbar(root, pid, cx);

    let bounds_canvas = canvas(
        move |bounds, _window, _cx| {
            bounds_handle.set(Some(bounds));
        },
        |_bounds, _state, _window, _cx| {},
    )
    .absolute()
    .top(px(0.0))
    .left(px(0.0))
    .size_full();

    // 用户要求：中央内容区不要高亮边框。活动窗格仍由点击激活（导航只作用于活动窗格），
    // 所有窗格共用 pane-layer 的底色，静止的分隔条不绘制。
    let _ = active;

    // 平滑滚动和"1200ms 后淡回 0.35"都需要 16ms 节拍。只在有活干时起表：
    // 静止的面板不该常驻一个定时器。
    if root.panel_for(pid).needs_scroll_ticker() {
        root.ensure_scroll_ticker(pid, cx);
    }

    div()
        .id(SharedString::from(format!("file-pane-{pid}")))
        .on_mouse_move(cx.listener({
            let pid=pid_key.clone();
            move|root,e:&MouseMoveEvent,_,cx|{
                let p=root.panel_mut_for(&pid);
                p.browser_drag(&pid,e,cx);
                if !p.browser_resize_active() { p.drag_content(e,cx); }
            }
        }))
        .on_mouse_up(MouseButton::Left,cx.listener({
            let pid=pid_key.clone();
            move|root,_,_,cx|{
                let panel=root.panel_mut_for(&pid);
                panel.browser.press=None;
                panel.browser.pending_drag=None;
                if let Some(drag)=panel.controls.drag.take() {
                    if panel.controls.moved {
                        if !matches!(drag,content::Drag::Current{..}|content::Drag::Split(..)){panel.changed();}
                        root.save_session();
                    }
                    cx.notify();
                }
            }
        }))
        .on_mouse_up_out(MouseButton::Left,cx.listener({
            let pid=pid_key.clone();
            move|root,_,_,_|{
                let p=root.panel_mut_for(&pid);
                p.controls.drag=None;
                p.browser.press=None;
                p.browser.pending_drag=None;
            }
        }))
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width.max(1.0)))
        .h(px(rect.height.max(1.0)))
        .flex()
        .flex_col()
        .overflow_hidden()
        .capture_any_mouse_down(
            cx.listener({
                let pid = pid_key.clone();
                move |root, _event: &MouseDownEvent, window, cx| {
                    root.panel_mut_for(&pid).browser.focus=None;
                    root.panel_mut_for(&pid).browser.press=None;
                    root.panel_mut_for(&pid).browser.pending_drag=None;
                    if !root.panel_for(pid.as_ref()).editing_address() {
                        root.focus_content_pane(pid.as_ref(), window, cx);
                    }
                }
            }),
        )
        .drag_over::<TabDrag>({
            let destination = pid_key.clone();
            move |style, tab, _, _| {
                if tab.pane != destination.as_ref() {
                    style.border_1().border_color(theme::accent())
                } else { style }
            }
        })
        .on_drop(cx.listener({
            let destination = pid_key.clone();
            move |root, tab: &TabDrag, window, cx| {
                root.move_tab(&tab.pane, tab.index, destination.as_ref(), window, cx);
            }
        }))
        .child(tab_bar)
        .child(toolbar)
        .child(div().relative().flex().flex_1().min_h(px(0.)).overflow_hidden().when(!compact,|s|s.flex_col())
        .children(browser)
        .children((!preview_only).then(|| div().flex().flex_col().min_h(px(0.)).min_w(px(0.)).overflow_hidden()
        .when(compact, |area| area.w(px(current_width)).flex_shrink_0())
        .when(!compact, |area| area.flex_1())
        .child(header)
        .child(error_banner)
        .child(
            div()
                .id(SharedString::from(format!("file-list-area-{pid}")))
                // 连同命中检测和框选原点一起下移，保持虚拟列表行高一致。
                .when(!recursive && row_count > 0, |area| area.mt(px(6.)))
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .track_focus(&list_focus)
                .capture_any_mouse_down(cx.listener({
                    let pid = pid_key.clone();
                    move |root, _, _, cx| {
                        let panel = root.panel_mut_for(pid.as_ref());
                        if panel.search_open {
                            panel.search_open = false;
                            panel.filter_focused = false;
                            cx.notify();
                        }
                    }
                }))
                .on_key_down(cx.listener({
                    let pid = pid_key.clone();
                    move |root, event: &KeyDownEvent, window, cx| {
                        root.activate_pane(pid.as_ref(), cx);
                        root.content_key_down(event, false, window, cx);
                    }
                }))
                .when(!recursive, |list_area| list_area
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseDownEvent, window, cx| {
                            root.focus_content_pane(pid.as_ref(), window, cx);
                            // 新手势开始：作废上一轮排着的空白单击（否则它会把刚选的清掉）。
                            root.begin_pointer_gesture();
                            let outcome = {
                                root.panel_mut_for(pid.as_ref())
                                    .list_mouse_down(event, cx)
                            };
                            if outcome == MouseDownOutcome::ClearAllPanes {
                                // 双击空白只在这里做得到：它要清的是**所有**窗格。
                                root.clear_all_pane_selections(cx);
                            } else {
                                root.track_workspace_band(pid.as_ref(), event);
                            }
                        }
                    }),
                )
                .on_mouse_move(cx.listener({
                    let pid = pid_key.clone();
                    move |root, event: &MouseMoveEvent, _window, cx| {
                        // 框选交由工作区捕获。列表本身只处理系统拖入、拖出。
                        if root.workspace_band.is_none() {
                            root.panel_mut_for(pid.as_ref()).list_mouse_move(pid.as_ref(), event, cx);
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseUpEvent, _window, cx| {
                            let outcome = {
                                root.panel_mut_for(pid.as_ref()).list_mouse_up(event, cx)
                            };
                            if outcome == MouseUpOutcome::BlankClick {
                                // 空白单击：延迟 250ms 只清本窗格（双击会把它作废）。
                                root.blank_click_single(pid.as_ref(), cx);
                            }
                        }
                    }),
                )
                // 右键按下更新选中集并提前查询；松开才弹菜单。
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseDownEvent, window, cx| {
                            root.activate_pane(pid.as_ref(), cx);
                            root.panel_mut_for(pid.as_ref()).list_right_mouse_down(event, window, cx);
                            root.prepare_file_menu(pid.as_ref(), event.modifiers.shift);
                        }
                    }),
                )
                .on_mouse_up_out(MouseButton::Right, cx.listener({
                    let pid = pid_key.clone();
                    move |root, _, _, _| {
                        if root.is_active_pane(pid.as_ref()) { root.prepared_file_menu = None; }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, event: &MouseUpEvent, _window, cx| {
                            let target = if root.panel_for(pid.as_ref()).model.visible_selected_count() > 0 {
                                "selection"
                            } else { "background" };
                            if let Err(err) = root.show_file_menu(pid.as_ref(), target, event.position, event.modifiers.shift, cx) {
                                root.panel_mut_for(pid.as_ref()).status_message = Some(err);
                                cx.notify();
                            }
                        }
                    }),
                )
                // 滚轮：只负责把事件换算成"角度/像素"，真怎么滚交给滚动条那一套
                // （速度倍率 + OutCubic 动画）。两处各自改 contentY 就会一顿一顿。
                .child(content::capture_wheel(cx.listener({
                    let pid = pid_key.clone();
                    move |root, event: &ScrollEvent, _window, cx| {
                        if let Some(dx) = content::shift_delta(event).filter(|_| detail) {
                            let p = root.panel_mut_for(&pid);
                            p.details.offset = (p.details.offset - f32::from(dx)).max(0.);
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        // GPUI 的 Lines 是"系统行数"（默认 3 行/格），换算回 Qt 的 angleDelta
                        // 才能保证一格 = 84px；触控板给的是真实像素，直接用。
                        let (angle, pixels) = match event.delta {
                            ScrollDelta::Pixels(delta) => (0.0, f32::from(delta.y)),
                            ScrollDelta::Lines(delta) => (lines_to_angle(delta.y), 0.0),
                        };
                        let ctrl = event.modifiers.control;
                        root.panel_mut_for(pid.as_ref())
                            .wheel_event(angle, pixels, ctrl, cx);
                        cx.stop_propagation();
                    }
                })))
                .on_drop(cx.listener({
                    let pid=pid_key.clone();
                    move|root,drag:&crate::archive::ArchiveDrag,window,cx|{
                        if let Some((_,path))=root.panel_for(pid.as_ref()).drop_destination(window.mouse_position()){
                            drag.extract(PathBuf::from(path.into_owned()),cx);
                            cx.stop_propagation();
                        }
                    }
                }))
                .on_drop(cx.listener({
                    let pid = pid_key.clone();
                    move |root, paths: &ExternalPaths, window, cx| {
                        let preference = drop_preference(root.settings());
                        root.activate_pane(pid.as_ref(), cx);
                        let sources = root.file_drag_sources(paths);
                        root.panel_mut_for(pid.as_ref()).external_drop(
                            &sources, window.mouse_position(), preference, drag_drop::current_modifiers(), cx,
                        );
                        root.clear_file_drag_hover(cx);
                        root.end_file_drag();
                        cx.stop_propagation();
                    }
                }))
                )
                .child(div().size_full().pr(px(if recursive { 0. } else { FILE_SCROLL_GUTTER })).child(list))
                .children((!recursive).then_some(scrollbar))
                .children(band_overlay)
                .child(drop_overlay)
                .children(io_overlay)
                .children(rename_layer)
                .children(confirm_layer)
                .child(bounds_canvas)
                .children(hidden_input),
        )
        .children(horizontal)
        .children(filter)))
        .children(outgoing)
        .children(handle))
        .children(config)
        .into_any_element()
}

// 固定留出轨道和间距，避免文件行随滚动条显隐改变布局。
const FILE_SCROLL_GUTTER: f32 = theme::SCROLL_TRACK_WIDTH + 2.0;

/// 滚动条覆盖层：8 DIP 透明轨道 + 6 DIP 圆角滑块。
///
/// 它是**唯一**的滚动视觉与交互来源：滚轮/键盘/探针/自动滚动都只改 offset，
/// 位置、滑块高、透明度全部由 offset 现算，不存在"滑块与内容各说各话"。
/// 内容不溢出时整体隐藏（Qt 的 visible: scrollable）。
fn render_scrollbar(root: &mut RootView, pid: &str, cx: &mut Context<RootView>) -> AnyElement {
    let panel = root.panel_for(pid);
    let metrics = panel.scrollbar_metrics();
    if !metrics.visible {
        return div().into_any_element();
    }
    let alpha = panel.scrollbar.alpha;
    let active = panel.scrollbar.hovered || panel.scrollbar.dragging;
    let pid_key = SharedString::from(pid);
    let color = if active {
        theme::scroll_handle_active()
    } else {
        theme::scroll_handle()
    };

    let handle = div()
        .absolute()
        .left(px((theme::SCROLL_TRACK_WIDTH - theme::SCROLL_HANDLE_THICKNESS) / 2.0))
        .top(px(metrics.thumb_top))
        .w(px(theme::SCROLL_HANDLE_THICKNESS))
        .h(px(metrics.thumb_height))
        .rounded(px(theme::SCROLL_HANDLE_THICKNESS / 2.0))
        .bg(color);

    div()
        .id(SharedString::from(format!("pane-scrollbar-{pid}")))
        .absolute()
        .top(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .w(px(theme::SCROLL_TRACK_WIDTH))
        .cursor_pointer()
        // 透明度挂在整层上：滑块颜色保持常量，截图能直接按 alpha 断言两种状态。
        .opacity(alpha)
        .on_hover(cx.listener({
            let pid = pid_key.clone();
            move |root, hovered: &bool, _window, cx| {
                root.panel_mut_for(pid.as_ref()).scrollbar_hover(*hovered, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener({
                let pid = pid_key.clone();
                move |root, event: &MouseDownEvent, _window, cx| {
                    // 滚动条压在列表上，事件会冒泡到 file-list-area 的按下处理，
                    // 那里会把按下当成框选起点——拖滑块就等于拖框选。这里必须截断。
                    cx.stop_propagation();
                    root.begin_pointer_gesture();
                    let panel = root.panel_mut_for(pid.as_ref());
                    let local_y = panel.scrollbar_local_y(event.position);
                    if panel.scrollbar_press(local_y) {
                        root.scroll_drag = Some(crate::root::ScrollDrag::Pane(pid.to_string()));
                    }
                    cx.notify();
                }
            }),
        )
        .child(handle)
        .into_any_element()
}

pub(crate) struct ToolbarTip {
    label: SharedString,
    popup_surface: Option<(crate::backdrop::Backdrop, std::rc::Rc<bosun_core::Settings>)>,
}

impl ToolbarTip {
    pub(crate) fn plain(label: SharedString) -> Self {
        Self { label, popup_surface: None }
    }
}

impl gpui::Render for ToolbarTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use crate::theme::MaterialSurface;
        let tip = div()
            .px(px(9.0))
            .py(px(5.0))
            .rounded(px(5.0))
            .border_1()
            .border_color(theme::input_border())
            .text_color(theme::text_primary())
            .text_size(px(12.0))
            .shadow_lg();
        let tip = match &self.popup_surface {
            Some((material, settings)) => {
                let tint = theme::popup_background(*material, settings);
                let fill = theme::palette_card().alpha(1.).blend(tint);
                tip.material_surface(*material, fill, 5., settings)
            }
            None => tip.tooltip_surface(5.),
        };
        tip.child(self.label.clone())
    }
}

pub(crate) fn toolbar_tip(label: impl Into<SharedString>) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView {
    use gpui::AppContext;
    let label = label.into();
    move |_, cx| cx.new(|_| ToolbarTip::plain(label.clone())).into()
}

pub(crate) fn popup_toolbar_tip(
    label: impl Into<SharedString>,
    material: crate::backdrop::Backdrop,
    settings: std::rc::Rc<bosun_core::Settings>,
) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView {
    use gpui::AppContext;
    let label = label.into();
    move |_, cx| cx.new(|_| ToolbarTip {
        label: label.clone(), popup_surface: Some((material, settings.clone())),
    }).into()
}

struct TabDrag { pane: String, index: usize, title: String }

struct TabDragPreview(String);
impl gpui::Render for TabDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px(px(12.)).py(px(6.)).rounded(px(5.)).bg(theme::palette_card())
            .text_color(theme::text_primary()).child(SharedString::from(self.0.clone()))
    }
}

fn render_tab_bar(root: &mut RootView, pid: &str, window: &Window, cx: &mut Context<RootView>) -> AnyElement {
    let pace = if cx.reduce_motion() { crate::motion::Pace::Off } else { root.motion_pace() };
    let scale = window.scale_factor();
    let panel = root.panel_mut_for(pid);
    let entries = panel.tab_entries();
    let keys: Vec<_> = entries.iter().map(|(index, title, _)| (panel.tab_keys[*index], title.clone())).collect();
    let painted = panel.tab_strip.update(&keys, pace, window);
    let pid_key = SharedString::from(pid);

    let mut bar = div()
        .id(SharedString::from(format!("tab-bar-{pid}")))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0))
        .px(px(7.0))
        .h(theme::tab_bar_height())
        .flex_shrink_0()
        .overflow_hidden();

    for slot in painted {
        if slot.fraction <= 0. { continue; }
        if !slot.live {
            bar = bar.child(crate::motion::tab_ghost(&slot, 172., theme::TAB_BAR_HEIGHT - 8.));
            continue;
        }
        let Some((index, title, active_tab)) = entries.iter().find(|(index, _, _)| keys[*index].0 == slot.key).cloned() else { continue; };
        let panel = root.panel_for(pid);
        let location = if active_tab { &panel.location } else { &panel.tabs[index].location };
        let glyph = if location.starts_with("thispc:") {
            "desktop"
        } else if location.starts_with("recycle:") {
            "delete"
        } else if location.starts_with("git-diff:") {
            "git-branch"
        } else if location.starts_with("batch-rename:") {
            "rename"
        } else if location.starts_with("archive:") {
            "archive"
        } else if location == "downloads:" {
            "download"
        } else if location.starts_with("env:") || location.starts_with("context-menu-manager:") {
            "settings"
        } else if location.starts_with("preview:") {
            "eye"
        } else if active_tab {
            "folder-open"
        } else {
            "folder"
        };
        let folder = match Location::parse(location) {
            Ok(Location::Fs(path)) => root.left.shell_nav_icons.folder_icon(&path.to_string_lossy(), scale),
            _ => None,
        };
        let active = active_tab && root.is_active_pane(pid);
        let pinned = root.panel_for(pid).tabs.get(index).is_some_and(|tab| tab.pinned);
        let icon = div().w(px(16.0)).h(px(16.0)).flex_shrink_0().child(match folder {
            Some(image) => file_icons::icon_element(image, 16.0),
            None => icon_font::icon(glyph, 16.0, if active { theme::accent() } else { theme::icon_color() }),
        });
        bar = bar.child(
            div()
                .id(SharedString::from(format!("tab-{pid}-{}", slot.key)))
                .h(px(theme::TAB_BAR_HEIGHT - 8.0))
                .w(px(172. * slot.fraction))
                .opacity(0.65 + 0.35 * slot.fraction)
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .pl(px(10.0))
                .pr(px(5.0))
                .rounded(px(6.0))
                .overflow_hidden()
                .border_1()
                .border_color(if active_tab { theme::input_border() } else { gpui::rgba(0) })
                .bg(if active_tab { theme::settings_card() } else { gpui::rgba(0) })
                .text_size(px(12.5))
                .text_color(if active_tab { theme::text_primary() } else { theme::text_secondary() })
                .cursor_pointer()
                .hover(move |style| style.bg(if active_tab {
                    theme::row_selected_inactive()
                } else {
                    theme::row_hover_background()
                }))
                .active(|s| s.bg(theme::pressed()))
                .on_drag(TabDrag { pane: pid.into(), index, title: title.clone() }, |tab, _, _, cx| {
                    use gpui::AppContext;
                    cx.new(|_| TabDragPreview(tab.title.clone()))
                })
                .drag_over::<TabDrag>({
                    let pid = pid_key.clone();
                    move |style, tab, _, _| {
                        if tab.pane != pid.as_ref() || tab.index != index {
                            style.bg(theme::palette_selected())
                        } else {
                            style
                        }
                    }
                })
                .on_drop(cx.listener({
                    let pid = pid_key.clone();
                    move |root, tab: &TabDrag, window, cx| {
                        if tab.pane == pid.as_ref() {
                            if root.panel_mut_for(pid.as_ref()).reorder_tab(tab.index, index) {
                                root.save_session();
                                cx.notify();
                            }
                        } else {
                            root.move_tab(&tab.pane, tab.index, pid.as_ref(), window, cx);
                        }
                    }
                }))
                .on_click(cx.listener({
                    let pid = pid_key.clone();
                    move |root, _event: &ClickEvent, window, cx| {
                        root.focus_pane_list(pid.as_ref(), window, cx);
                        root.activate_tab(pid.as_ref(), index, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener({
                        let pid = pid_key.clone();
                        move |root, _event: &MouseDownEvent, window, cx| {
                            if root.close_tab(pid.as_ref(), index, cx) {
                                root.focus_active_list(window, cx);
                            }
                        }
                    }),
                )
                .child(icon)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("tab-close-{pid}-{index}")))
                        .w(px(20.0))
                        .h(px(20.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .tooltip(toolbar_tip(if pinned { crate::tr_src!("filePanel", "取消固定 (Ctrl+Alt+P)") } else { crate::tr_src!("filePanel", "关闭标签页 (Ctrl+W) · 固定 Ctrl+Alt+P") }))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover_background()))
                        .on_click(cx.listener({
                            let pid = pid_key.clone();
                            move |root, _event: &ClickEvent, window, cx| {
                                // 关闭字形在页签里面：不掐断冒泡会连带触发外层页签的切换。
                                cx.stop_propagation();
                                if pinned {
                                    if let Some(tab) = root.panel_mut_for(&pid).tabs.get_mut(index) {
                                        tab.pinned = false;
                                    }
                                    root.save_session();
                                    cx.notify();
                                    return;
                                }
                                if root.close_tab(pid.as_ref(), index, cx) {
                                    root.focus_active_list(window, cx);
                                }
                            }
                        }))
                        .child(icon_font::icon(
                            if pinned { "pin" } else { "close" },
                            icon_font::SIZE_TAB_CLOSE,
                            theme::icon_color(),
                        )),
                ),
        );
    }

    bar.child(
        div()
            .id(SharedString::from(format!("tab-new-{pid}")))
            .h(px(28.0))
            .w(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .tooltip(toolbar_tip(crate::tr_src!("filePanel", "新建标签页")))
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener({
                let pid = pid_key.clone();
                move |root, _event: &ClickEvent, _window, cx| {
                    root.new_tab(pid.as_ref(), cx);
                }
            }))
            .child(icon_font::icon("add", 16.0, theme::icon_color())),
    )
    .into_any_element()
}

/// 窗格工具条：后退/前进/上一级 + 位置 + 分栏 + 视图切换 + 过滤框。
fn render_toolbar(
    root: &mut RootView,
    pid: &str,
    rect: Rect,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    let panel = root.panel_for(pid);
    let view_mode = panel.view_mode;
    let width = rect.width;
    let narrow = width < 520.;
    if width < 690. && panel.address.is_some() {
        return address_bar::standalone(root, pid, cx);
    }
    let can_back = panel.can_go_back();
    let can_forward = panel.can_go_forward();
    let can_up = panel.can_go_up();

    let nav_button = |glyph: &'static str, id: &'static str, enabled: bool| {
        let label = match glyph {
            "back" => crate::tr_src!("filePanel", "后退"),
            "forward" => crate::tr_src!("filePanel", "前进"),
            _ => crate::tr_src!("filePanel", "上一级"),
        };
        let mut button = div()
            .id(SharedString::from(format!("{id}-{pid}")))
            .w(px(28.0))
            .h(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .tooltip(toolbar_tip(label));
        if enabled {
            button = button
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()));
        }
        button.child(icon_font::icon(
            glyph,
            16.0,
            if enabled { theme::text_primary() } else { theme::icon_disabled_color() },
        ))
    };

    let mut back = nav_button("back", "nav-back", can_back);
    if can_back {
        back = back.on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.go_back(pid.as_ref(), cx);
            }
        }));
    }
    let mut forward = nav_button("forward", "nav-forward", can_forward);
    if can_forward {
        forward = forward.on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.go_forward(pid.as_ref(), cx);
            }
        }));
    }
    let mut up = nav_button("up", "nav-up", can_up);
    if can_up {
        up = up.on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.go_up(pid.as_ref(), cx);
            }
        }));
    }

    let split_button = |label: &'static str,
                        glyph: &'static str,
                        id: &'static str,
                        direction: SplitDirection,
                        cx: &mut Context<RootView>| {
        let blocked = root.split_block_reason(rect, direction);
        let can_split = blocked.is_none();
        let color = if can_split { theme::icon_color() } else { theme::icon_disabled_color() };
        let mut button = div()
            .id(SharedString::from(format!("{id}-{pid}")))
            .h(px(28.0))
            .w(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .tooltip(toolbar_tip(blocked.unwrap_or(label)));
        if can_split {
            button = button
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()))
                .on_click(cx.listener({
                    let pid = pid_key.clone();
                    move |root, _event: &ClickEvent, window, cx| {
                        match root.split_pane(pid.as_ref(), direction, cx) {
                            Ok(()) => root.focus_active_list(window, cx),
                            Err(reason) => root.show_toast(reason, crate::status_bar::ToastKind::Error, cx),
                        }
                    }
                }));
        }
        button.child(icon_font::icon(glyph, 16.0, color))
    };

    let divider = || div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).bg(theme::divider());
    let mut toolbar = div()
        .id(SharedString::from(format!("file-toolbar-{pid}")))
        .h(theme::toolbar_height())
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(2.0))
        .px(px(8.0))
        .child(back)
        .child(forward)
        .child(up)
        .child(address_bar::render(root, pid, cx))
        .child(split_button(
            crate::tr_src!("filePanel", "左右分栏"),
            "split-side-by-side",
            "split-horizontal",
            SplitDirection::Horizontal,
            cx,
        ))
        .child(split_button(
            crate::tr_src!("filePanel", "上下分栏"),
            "split-stacked",
            "split-vertical",
            SplitDirection::Vertical,
            cx,
        ));

    if !narrow {
        toolbar = toolbar
            .child(divider())
            .child(view_mode_button(
                crate::tr_src!("filePanel", "详情"),
                "view-details",
                "details",
                view_mode,
                pid,
                cx,
            ))
            .child(view_mode_button(
                crate::tr_src!("filePanel", "大图标"),
                "view-grid",
                "icons",
                view_mode,
                pid,
                cx,
            ))
            .child(view_mode_button(crate::tr_src!("filePanel", "手风琴分栏"),"view-columns","columns",view_mode,pid,cx))
            .child(view_mode_button(crate::tr_src!("filePanel", "综合视图"),"view-combined","combined",view_mode,pid,cx));
    }
    toolbar.into_any_element()
}

fn render_filter(
    root: &RootView,
    pid: &str,
    editor: gpui::Entity<address_bar::Editor>,
    focused: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pane = SharedString::from(pid);
    let panel = root.panel_for(pid);
    let invalid = panel.model.filter_invalid();
    let selected = panel.search_choice;
    let suggestions = if focused { panel.search_suggestions() } else { Vec::new() };
    let completions = suggestions.into_iter().enumerate().map(|(index, protocol)| {
        let pane = pane.clone();
        div().id(protocol).px(px(9.)).py(px(4.)).rounded(px(4.)).cursor_pointer()
            .text_size(px(12.)).text_color(theme::text_primary())
            .bg(if selected == index { theme::palette_selected() } else { theme::palette_card() })
            .hover(|s| s.bg(theme::row_hover_background()))
            .on_click(cx.listener(move |root, _, window, cx| {
                root.focus_pane_list(pane.as_ref(), window, cx);
                root.panel_mut_for(pane.as_ref()).complete_search_protocol(protocol, cx);
            }))
            .child(protocol)
    }).collect::<Vec<_>>();
    div().flex_shrink_0().px(px(8.)).py(px(5.)).flex().flex_col().gap_1()
        .children(completions).child(
        div().id(SharedString::from(format!("filter-box-{pid}")))
            .w_full().h(px(30.)).flex().items_center().gap(px(8.)).px(px(9.))
            .rounded(px(5.)).bg(theme::field(focused)).border_1()
            .border_color(if invalid { theme::danger() } else if focused { theme::accent() } else { theme::input_border() })
            .on_mouse_down(MouseButton::Left, cx.listener(move |root, _, window, cx| {
                root.focus_pane_list(pane.as_ref(), window, cx);
                root.panel_mut_for(pane.as_ref()).mark_filter_focused();
                cx.notify();
            }))
            .child(icon_font::icon("filter", 15., if focused { theme::accent() } else { theme::icon_color() }))
            .child(editor)
            .children(invalid.then(|| div().flex_shrink_0().text_size(px(11.)).text_color(theme::danger()).child(crate::tr_src!("filePanel", "正则表达式无效"))))
    ).into_any_element()
}

/// 进度浮层：动词 + 当前文件名 + 条目序号 + 进度条 + 取消按钮 + 错误计数。
///
/// 只读 io_progress（由 poll_file_ops 从队列快照写入），渲染里不改任何状态；
/// 取消按钮只置队列的取消请求，真正的取消发生在下一次 sink 回调（见 bosun_win::file_ops）。
fn file_op_overlay(
    progress: &Progress,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    let verb = file_ops::OpKind::parse(&progress.kind)
        .map(|kind| kind.verb_cn())
        .unwrap_or(crate::tr_src!("filePanel", "操作"));
    let total = progress.total_items.max(1);
    let index = progress.current_index.min(total);
    // 字节进度优先（复制/移动有字节，删除/重命名没有）；没有字节时退回条目比例。
    let ratio = if progress.bytes_total > 0 {
        (progress.bytes_done as f32 / progress.bytes_total as f32).clamp(0.0, 1.0)
    } else {
        index as f32 / total as f32
    };
    let percent = (ratio * 100.0).round() as u32;
    let name = if progress.current_name.is_empty() {
        crate::tr_src!("filePanel", "准备中…").to_string()
    } else {
        progress.current_name.clone()
    };
    let mut detail = format!("{index}/{total} · {percent}%");
    if progress.bytes_total > 0 {
        detail.push_str(&format!(
            " · {} / {}",
            bosun_core::entry::format_size(progress.bytes_done),
            bosun_core::entry::format_size(progress.bytes_total)
        ));
    }
    if progress.failed > 0 {
        detail.push_str(&format!(" · {} 项失败", progress.failed));
    }

    div()
        .id("file-op-progress")
        .absolute()
        .left(px(0.0))
        .bottom(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .bg(theme::palette_card())
        // 顶部 1px 分隔线就是"浮层与列表的分界"，比整圈边框更贴近系统进度条观感。
        .child(div().h(px(1.0)).w_full().bg(theme::divider()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px(px(12.0))
                .py(px(7.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.0))
                                .text_color(theme::text_primary())
                                .child(SharedString::from(crate::tr_src_args!("filePanel", "{verb}中 · {name}", "{verb}中 · {name}", &[("verb", &(verb)), ("name", &(name))]))),
                        )
                        .child(
                            div()
                                .id("file-op-cancel")
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::row_hover_background()))
                                .h(px(26.0))
                                .px(px(10.0))
                                .flex()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(theme::accent())
                                .text_size(px(12.0))
                                .text_color(theme::accent())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        file_ops::request_abort();
                                        root.panel_mut_for(pid.as_ref()).status_message =
                                            Some(crate::tr_src!("filePanel", "正在取消…").to_string());
                                        cx.notify();
                                    }
                                }))
                                .child(SharedString::from(crate::tr_src!("filePanel", "取消"))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .h(px(4.0))
                                .rounded_md()
                                .bg(theme::divider())
                                .child(
                                    div()
                                        .h(px(4.0))
                                        .w(relative(ratio))
                                        .rounded_md()
                                        .bg(theme::accent()),
                                ),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_size(px(11.0))
                                .text_color(theme::text_secondary())
                                .child(SharedString::from(detail)),
                        ),
                ),
        )
        .into_any_element()
}

fn rename_overlay(
    rename: &RenameBox,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    div()
        .id("rename-overlay")
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .px(px(10.0))
        .bg(gpui::rgba(0x00000075))
        .child(
            div()
                .w(px(408.0))
                .min_w(px(0.0))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(14.0))
                .px(px(20.0))
                .py(px(18.0))
                .rounded(px(9.0))
                .floating_surface(9.)
                .border_1()
                .border_color(theme::input_border())
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme::text_primary())
                        .child(crate::tr_src!("filePanel", "重命名")),
                )
                .child(
                    div()
                        .id("rename-input")
                        .bg(theme::field(true))
                        .h(px(34.0))
                        .flex()
                        .items_center()
                        .px(px(8.0))
                        .rounded_md()
                        .border_1()
                        .border_color(theme::accent())
                        .text_size(px(13.0))
                        .text_color(theme::text_primary())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(rename.editor.clone()),
                )
                .when(rename.drive.is_none(), |dialog| dialog.child(div().text_size(px(12.))
                    .text_color(theme::text_secondary()).child(crate::tr_src!("filePanel", "Tab 下一项 · Shift+Tab 上一项 · Ctrl+A 选择全名"))))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("rename-cancel")
                                .h(px(30.0))
                                .min_w(px(72.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(theme::settings_card())
                                .hover(|style| style.bg(theme::row_selected_inactive()))
                                .border_1()
                                .border_color(theme::divider())
                                .text_size(px(12.0))
                                .text_color(theme::text_secondary())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).cancel_rename(cx);
                                    }
                                }))
                                .child(SharedString::from(crate::tr_src!("filePanel", "取消"))),
                        )
                        .child(
                            div()
                                .id("rename-ok")
                                .h(px(30.0))
                                .min_w(px(72.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(theme::accent())
                                .hover(|style| style.bg(theme::accent_hover()))
                                .text_size(px(12.5))
                                .text_color(theme::on_accent())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).accept_rename(cx);
                                    }
                                }))
                                .child(SharedString::from(crate::tr_src!("filePanel", "确定"))),
                        ),
                )

        )
        .into_any_element()
}

/// Shift+Delete 的确认浮层。默认焦点在"取消"：永久删除不可撤销，误触代价不对称。
fn confirm_overlay(
    confirm: &ConfirmDelete,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    let cancel_border = if confirm.cancel_focused {
        theme::accent()
    } else {
        theme::divider()
    };
    // 永久删除用危险色强调"不可逆"；移到回收站只是普通动作（可还原），不该染成红色。
    let delete_accent = if confirm.permanent {
        theme::danger()
    } else {
        theme::accent()
    };
    let delete_border = if confirm.cancel_focused {
        theme::divider()
    } else {
        delete_accent
    };
    let title = if confirm.permanent {
        crate::tr_src_args!("filePanel", "永久删除 {} 项？", "永久删除 {count} 项？", &[("count", &(confirm.paths.len()))])
    } else {
        crate::tr_src_args!("filePanel", "将 {} 项移到回收站？", "将 {count} 项移到回收站？", &[("count", &(confirm.paths.len()))])
    };
    let subtitle = if confirm.permanent {
        crate::tr_src!("filePanel", "这些项目将跳过回收站，删除后无法还原。")
    } else {
        crate::tr_src!("filePanel", "移入回收站后可从回收站还原。")
    };
    let accept_label = if confirm.permanent {
        crate::tr_src!("filePanel", "永久删除")
    } else {
        crate::tr_src!("filePanel", "移到回收站")
    };
    div()
        .id("confirm-overlay")
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .px(px(10.0))
        .bg(gpui::rgba(0x00000075))
        .child(
            div()
                .w(px(408.0))
                .min_w(px(0.0))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(14.0))
                .px(px(20.0))
                .py(px(18.0))
                .rounded(px(9.0))
                .floating_surface(9.)
                .border_1()
                .border_color(theme::input_border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(px(16.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme::text_primary())
                        .child(icon_font::icon("delete", 18.0, delete_accent))
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::text_secondary())
                        .child(SharedString::from(subtitle)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div()
                                .id("confirm-cancel")
                                .h(px(30.0))
                                .min_w(px(72.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(theme::settings_card())
                                .hover(|style| style.bg(theme::row_selected_inactive()))
                                .border_1()
                                .border_color(cancel_border)
                                .text_size(px(12.0))
                                .text_color(theme::text_primary())
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).cancel_confirm(cx);
                                    }
                                }))
                                .child(crate::tr_src!("filePanel", "取消")),
                        )
                        .child(
                            div()
                                .id("confirm-delete")
                                .h(px(30.0))
                                .min_w(px(72.0))
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .bg(theme::settings_card())
                                .hover(|style| style.bg(theme::row_selected_inactive()))
                                .border_1()
                                .border_color(delete_border)
                                .text_size(px(12.0))
                                .text_color(delete_accent)
                                .on_click(cx.listener({
                                    let pid = pid_key.clone();
                                    move |root, _event: &ClickEvent, _window, cx| {
                                        root.panel_mut_for(pid.as_ref()).accept_confirm(cx);
                                    }
                                }))
                                .child(accept_label),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::text_tertiary())
                        .child(SharedString::from(crate::tr_src!("filePanel", "Tab 切换 · Enter 确认 · Esc 取消"))),
                ),
        )
        .into_any_element()
}

fn view_mode_button(
    label: &'static str,
    glyph: &'static str,
    mode: &'static str,
    current: &'static str,
    pid: &str,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let active = current == mode;
    let pid_key = SharedString::from(pid);
    let color = if active {
        theme::accent()
    } else {
        theme::icon_color()
    };
    div()
        .id(SharedString::from(format!("view-mode-{mode}-{pid}")))
        .h(px(28.0))
        .w(px(30.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .bg(if active { theme::view_mode_active_background() } else { gpui::rgba(0) })
        .tooltip(toolbar_tip(label))
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, _event: &ClickEvent, _window, cx| {
                root.panel_mut_for(pid.as_ref()).set_view_mode(mode, cx).ok();
                root.save_session();
            }
        }))
        .child(icon_font::icon(glyph, 16.0, color))
        .into_any_element()
}

const DETAIL_RIGHT: f32 = 24.0;
const DETAIL_ICON_SLOT: f32 = 10.0 + 24.0 + 6.0;

fn render_header(
    sort_spec: SortSpec,
    columns: &DetailColumns,
    pid: &str,
    controls: &content::Controls,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let pid_key = SharedString::from(pid);
    let trigger = controls.trigger.clone();
    let column = |c:Column,width:f32,cx: &mut Context<RootView>| {
        let active = Some(sort_spec.key) == c.4;
        let right=c.right();
        // The outer cell keeps the same width as the data column. Extend the
        // button past the text anchor on its aligned side to preserve alignment.
        let padding = px(7.0);
        let gap = px(9.0);
        let mut cell = div()
            .id(SharedString::from(format!("sort-{pid}-{}", c.0)))
            .absolute()
            .top(px(2.0))
            .bottom(px(2.0))
            .left(if c.0=="name" {px(DETAIL_ICON_SLOT)-padding} else if right { gap } else { px(0.) })
            .right(gap)
            .px(padding)
            .flex()
            .items_center()
            .gap(px(5.0))
            .rounded(px(4.0))
            .text_size(px(12.0))
            .cursor_pointer()
            .overflow_hidden()
            .hover(|style| style.bg(theme::row_hover_background()))
            .text_color(if active {
                theme::text_primary()
            } else {
                theme::text_secondary()
            })
            .whitespace_nowrap()
            .on_mouse_down(MouseButton::Left,cx.listener({
                let cells=columns.cells.clone();
                let pid=pid_key.clone();
                move|root,e:&MouseDownEvent,_,_|{
                    root.panel_mut_for(&pid).begin_column_drag((c.0!="name").then(||content::Drag::Reorder(c.0,f32::from(e.position.x),cells.clone())));
                }
            }))
            .on_click(cx.listener({
                let pid = pid_key.clone();
                move |root, _event: &ClickEvent, _window, cx| {
                    let panel=root.panel_mut_for(pid.as_ref());
                    if panel.controls.moved {return}
                    if let Some(key)=c.4 {panel.header_sort(key,cx);}
                    root.save_session();
                }
            }))
            .child(crate::i18n::lookup_dynamic("filePanel", c.1).unwrap_or(c.1));
        if active {
            let glyph = if sort_spec.descending { "chevron-down" } else { "chevron-up" };
            cell = cell.child(icon_font::icon(glyph, 12.0, theme::accent()));
        }
        if right {
            cell = cell.justify_end();
        }
        let id=pid_key.clone();
        div().relative().h_full().w(px(width)).flex_shrink_0().child(cell)
            .child(div().id(SharedString::from(format!("resize-{pid}-{}",c.0))).absolute().right(px(0.))
                .top(px(4.)).bottom(px(4.)).w(px(9.)).cursor_ew_resize().flex().justify_center()
                .tooltip(toolbar_tip(crate::tr_src!("filePanel", "拖动调整列宽 · 双击自动适配 · 右键输入宽度")))
                .on_mouse_down(MouseButton::Right,cx.listener({
                    let id=pid_key.clone();
                    move|root,event:&MouseDownEvent,_,cx|{
                        let p=root.panel_mut_for(&id);
                        p.controls.open=true;
                        p.controls.edit_at=event.position;
                        p.controls.editing=Some((c,String::new()));
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .hover(|s|s.bg(theme::view_mode_active_background()))
                .child(div().w(px(1.)).h_full().bg(theme::divider()))
                .on_mouse_down(MouseButton::Left,cx.listener(move|root,e:&MouseDownEvent,window,cx|{
                    let p=root.panel_mut_for(&id);
                    if e.click_count==2 {p.fit(Some(c),window);cx.notify();}
                    else {p.begin_column_drag(Some(content::Drag::Width(c,f32::from(e.position.x),width)));}
                    cx.stop_propagation();
                })))
    };

    div()
        .id(SharedString::from(format!("file-header-{pid}")))
        .relative()
        .h(theme::header_height())
        .flex()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .pl(px(theme::GUTTER_WIDTH))
        .pr(px(DETAIL_RIGHT + FILE_SCROLL_GUTTER))
        .border_b_1()
        .border_color(theme::divider())
        .on_mouse_down(MouseButton::Right,cx.listener({
            let id=pid_key.clone();
            move|root,_,_,cx|{root.panel_mut_for(&id).content_command("view.configure",cx);cx.stop_propagation();}
        }))
        .child(div().id(SharedString::from(format!("column-config-{pid}"))).absolute().left(px(5.)).top(px(4.))
            .w(px(25.)).h(px(22.)).rounded(px(6.)).border_1().border_color(theme::divider())
            .flex().items_center().justify_center().cursor_pointer()
            .bg(theme::row_hover_background()).hover(|s|s.bg(theme::row_selected_background()))
            .when(controls.open && controls.editing.is_none(), |s|s.bg(theme::view_mode_active_background()).border_color(theme::accent()))
            .tooltip(toolbar_tip(crate::tr_src!("filePanel", "选择列、分组与自动列宽")))
            .child(canvas(move|b,_,_|trigger.set(b),|_,_,_,_|{}).absolute().inset_0())
            .child(icon_font::icon("more",15.,if controls.open {theme::accent()} else {theme::text_primary()}))
            .on_click(cx.listener({
                let id=pid_key.clone();
                move|root,_,_,cx|{root.panel_mut_for(&id).content_command("view.configure",cx);}
            })))
        .child(column(Column("name","名称",160.,120.,Some(SortKey::Name)),columns.name,cx))
        .child(div().h_full().w(px(columns.viewport)).overflow_hidden().child(
            div().flex().h_full().ml(px(-columns.offset)).w(px(columns.total))
                .children(columns.cells.iter().map(|&(c,w)|column(c,w,cx)))))
        .into_any_element()
}

fn render_details_row(
    root: &mut RootView,
    pid: &str,
    row: usize,
    columns: &DetailColumns,
    upper: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Some(data) = root.row_data(pid, row) else {
        return div().into_any_element();
    };
    let selected = data.selected;
    let hidden = data.hidden;
    let name_color = if hidden {
        theme::text_hidden()
    } else {
        theme::text_primary()
    };
    let icon = root.small_icon(pid, &data.spec, &data.name, data.is_dir, cx);
    let panel=root.panel_for(pid);
    let entry=panel.model.entry_at(row).unwrap();
    let compact=upper || panel.view_mode=="columns";
    let metadata = |c:Column,width: f32| {
        let value=c.value(entry,&panel.sizes);
        let cell = div()
            .id(SharedString::from(format!("cell-{pid}-{row}-{}",c.0)))
            .w(px(width))
            .pl(px(7.)).pr(px(16.))
            .flex_shrink_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(12.0))
            .text_color(if hidden { theme::text_hidden() } else { theme::text_secondary() });
        let cell=if entry.is_dir() && c.0=="size" {
            if let Some(tip)=panel.sizes.tooltip(&entry.path){cell.tooltip(toolbar_tip(tip))}else{cell}
        }else{cell};
        if c.right() {
            cell.text_right().child(value)
        } else {
            cell.child(value)
        }
    };
    let pid_key = SharedString::from(pid);
    let active_pane = root.is_active_pane(pid);
    let hovered = !upper && root.panel_for(pid).hover_row == Some(row);
    let chrome = row_chrome(selected, hovered, active_pane);

    // 外层只负责 gutter 的左内边距：gutter 里没有可交互元素，
    // 所以左边缘任何高度上都是"空白区"，可以起手框选（Qt 的行 MouseArea 也是从 gutter 起）。
    div()
        .id(SharedString::from(format!("file-row-{pid}-{row}")))
        .h(theme::row_height())
        .w_full()
        .pl(theme::gutter_width())
        .child(
            div()
                .id(SharedString::from(format!("file-row-hit-{pid}-{row}")))
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .flex()
                .flex_row()
                .items_center()
                // 列表项不给手型光标：文件行不是"按钮"，Explorer/Qt 版都是默认箭头。
                // 这里只改行/格子本身，工具条按钮、页签、滚动条的光标保持不变。
                .on_click(cx.listener({
                    let pid = pid_key.clone();
                    move |root, event: &ClickEvent, window, cx| {
                        root.row_clicked_for(pid.as_ref(), row, event, window, cx);
                    }
                }))
                // 悬停只记「哪一行」这一个事实（颜色由 row_chrome 推）：
                // 这样截图里的 hover 色与 state.hoverRow 不可能各说各话。
                .on_hover(cx.listener({
                    let pid = pid_key.clone();
                    move |root, hovered: &bool, _window, cx| {
                        if upper || cx.has_active_drag() { return; }
                        if *hovered {
                            root.panel_mut_for(pid.as_ref()).hover_enter(row, cx);
                        } else {
                            root.panel_mut_for(pid.as_ref()).hover_leave(row, cx);
                        }
                    }
                }))
                .when(upper && !selected, |s| s.hover(|s| s.bg(theme::list_row_hover())))
                .child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .right(px(10.0))
                        .top(px(1.0))
                        .bottom(px(1.0))
                        .rounded(px(4.0))
                        .bg(chrome.background),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(6.0))
                        .bottom(px(6.0))
                        .w(theme::accent_bar_width())
                        .rounded(px(2.0))
                        .bg(chrome.accent_bar),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .h_full()
                        .w_full()
                        .child(div().flex().items_center().flex_shrink_0().w(px(columns.name)).pl(px(10.)).child(icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .pl(px(6.0))
                                .pr(px(12.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(13.0))
                                .text_color(name_color)
                                .child(data.name),
                        )
                        .when(compact && data.is_dir,|s|s.child(icon_font::icon("chevron-right",13.,theme::text_secondary()))))
                        .child(div().w(px(columns.viewport)).overflow_hidden().child(div().flex()
                            .ml(px(-columns.offset)).w(px(columns.total))
                            .children(columns.cells.iter().map(|&(c,w)|metadata(c,w))))),
                ),
        )
        .into_any_element()
}

fn render_icon_row(
    root: &mut RootView,
    pid: &str,
    grid_row: usize,
    cols: usize,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let panel = root.panel_for(pid);
    let cell_width = panel.icon_cell_width;
    let cell_height = panel.icon_cell_height;
    let count = panel.model.row_count();
    let first = grid_row * cols;
    let mut row = div()
        .h(px(cell_height))
        .w_full()
        .flex()
        .flex_row()
        .items_center();
    for col in 0..cols {
        let index = first + col;
        if index >= count {
            break;
        }
        row = row.child(render_icon_cell(root, pid, index, cell_width, false, cx));
    }
    row.into_any_element()
}

fn render_icon_cell(
    root: &mut RootView,
    pid: &str,
    index: usize,
    width: f32,
    upper: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    // 双栏档是另一种栅格（横排行、行高 34）：走独立渲染，免得把两套几何混在一起。
    let panel = root.panel_for(pid);
    let zoom = if upper { panel.active_tab_state().combined_top_zoom } else { panel.zoom_level };
    if zoom == -2 {
        return render_two_column_cell(root, pid, index, width, upper, cx);
    }
    let Some(data) = root.row_data(pid, index) else {
        return div().into_any_element();
    };
    let selected = data.selected;
    let hidden = data.hidden;
    let name = data.name.clone();
    let name_color = if hidden {
        theme::text_hidden()
    } else {
        theme::text_primary()
    };
    let (_, icon_size, cell_height) = theme::zoom_geometry(zoom);
    let icon = root.thumb_icon_at(pid, &data.spec, &data.name, data.is_dir, icon_size, cx);
    let pid_key = SharedString::from(pid);
    let active_pane = root.is_active_pane(pid);
    let keyboard_focus = active_pane && root.panel_for(pid).model.current_row() == Some(index);
    let hovered = !upper && root.panel_for(pid).hover_row == Some(index);
    let chrome = row_chrome(selected, hovered, active_pane);
    div()
        .id(SharedString::from(format!("file-cell-{pid}-{index}")))
        // 内缩只影响底色与边框，命中继续按原有列宽计算。
        .w(px(width - 8.0))
        .mx(px(4.0))
        .h(px(cell_height - 4.0))
        .my(px(2.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(if keyboard_focus { theme::accent() } else if selected && active_pane { theme::selection_border() } else { gpui::rgba(0) })
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        // 图标格同样用默认箭头（与详情行一致；见 render_details_row 的说明）。
        .bg(chrome.background)
        .when(upper && !selected, |s| s.hover(|s| s.bg(theme::list_row_hover())))
        .on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, event: &ClickEvent, window, cx| {
                root.row_clicked_for(pid.as_ref(), index, event, window, cx);
            }
        }))
        .on_hover(cx.listener({
            let pid = pid_key.clone();
            move |root, hovered: &bool, _window, cx| {
                if upper || cx.has_active_drag() { return; }
                if *hovered {
                    root.panel_mut_for(pid.as_ref()).hover_enter(index, cx);
                } else {
                    root.panel_mut_for(pid.as_ref()).hover_leave(index, cx);
                }
            }
        }))
        .child(
            div().size(px(icon_size)).flex_shrink_0()
                .flex().items_center().justify_center().overflow_hidden().rounded(px(4.0))
                .child(icon),
        )
        .child(
            div()
                .mt(px(6.0))
                .w(px(width - 12.0))
                .h(px(18.0))
                .line_height(px(18.0))
                .flex_shrink_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.5))
                .text_color(name_color)
                .text_center()
                .child(name),
        )
        .into_any_element()
}

/// 双栏档的一格：图标 + 名称横排，行高 34（Qt 的 twoColCell）。
/// 选中/hover 底色与网格格同源（row_chrome），所以在截图里两档的选中色一致。
fn render_two_column_cell(
    root: &mut RootView,
    pid: &str,
    index: usize,
    width: f32,
    upper: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Some(data) = root.row_data(pid, index) else {
        return div().into_any_element();
    };
    let name = data.name.clone();
    let name_color = if data.hidden {
        theme::text_hidden()
    } else {
        theme::text_primary()
    };
    let icon = root.thumb_icon_at(pid, &data.spec, &data.name, data.is_dir, theme::TWO_COLUMN_ICON_SIZE, cx);
    let pid_key = SharedString::from(pid);
    let active_pane = root.is_active_pane(pid);
    let keyboard_focus = active_pane && root.panel_for(pid).model.current_row() == Some(index);
    let hovered = !upper && root.panel_for(pid).hover_row == Some(index);
    let chrome = row_chrome(data.selected, hovered, active_pane);
    div()
        .id(SharedString::from(format!("file-cell-{pid}-{index}")))
        .w(px((width - 4.0).max(1.0)))
        .mx(px(2.0))
        .h(px(theme::TWO_COLUMN_ROW_HEIGHT - 4.0))
        .my(px(2.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .border_1().border_color(if keyboard_focus { theme::accent() } else { gpui::rgba(0) })
        .overflow_hidden()
        // 双栏格与详情行/图标格同一套光标语义：默认箭头。
        .bg(chrome.background)
        .when(upper && !data.selected, |s| s.hover(|s| s.bg(theme::list_row_hover())))
        .on_click(cx.listener({
            let pid = pid_key.clone();
            move |root, event: &ClickEvent, window, cx| {
                root.row_clicked_for(pid.as_ref(), index, event, window, cx);
            }
        }))
        .on_hover(cx.listener({
            let pid = pid_key.clone();
            move |root, hovered: &bool, _window, cx| {
                if upper || cx.has_active_drag() { return; }
                if *hovered {
                    root.panel_mut_for(pid.as_ref()).hover_enter(index, cx);
                } else {
                    root.panel_mut_for(pid.as_ref()).hover_leave(index, cx);
                }
            }
        }))
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.5))
                .text_color(name_color)
                .child(name),
        )
        .into_any_element()
}

// ---- 探针入口 ----
//
// 探针的 COM 调用由 bosun-app 在 App 借用之外执行：这里只做"取数据"和"改完刷新"，
// 因为 TrackPopupMenuEx / InvokeCommand 会跑消息循环，借用期间 GPUI 收不到自己的消息。
impl RootView {
    /// contextMenu 的目标数据（选中集路径 / 当前目录）。
    pub fn probe_menu_request(&mut self, target: &str, shift: bool) -> Result<MenuRequest, String> {
        self.active_panel().menu_request(target, shift)
    }

    /// 菜单关闭或命令执行后刷新当前目录（Shell 可能已经改了文件系统）。
    pub fn after_menu(&mut self, cx: &mut Context<Self>) {
        self.active_panel_mut().refresh_from_shell(cx);
    }
}
