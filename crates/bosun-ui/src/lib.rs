//! GPUI 视图层。
//!
//! 约定：
//! - 这里不碰 Win32 句柄与 COM（DPI / Mica / 图标 / 缩略图都在 `bosun-win` 里，
//!   跨过来的只有普通 RGBA 位图），这样 view 可以独立于平台细节演进；
//! - 每个面板一个文件；M1a 的文件面板（详情/大图标、选中、框选）在 `file_panel.rs`。

pub mod file_icons;
pub mod file_panel;
// M6：图标字体（Fluent System Icons）+ 语义名 → 码位。控件图标一律走它，单色、跟主题色。
pub mod icon_font;
pub mod icons;
// M3b：左侧栏三视图（导航树 / 此电脑 / 回收站）+ 容器状态。
pub mod left_sidebar;
pub mod nav_tree;
pub mod palette;
pub mod recycle_view;
pub mod root;
// M5a：设置窗口（覆盖层 Dialog，7 分类 24 项，写值即落盘）。
pub mod settings_window;
pub mod shell;
pub mod status_bar;
pub mod theme;
pub mod this_pc_view;
pub mod titlebar;

pub use file_panel::{FilePanel, PanelInit, PanelMetrics};
pub use root::RootView;
pub use settings_window::SettingsWindow;