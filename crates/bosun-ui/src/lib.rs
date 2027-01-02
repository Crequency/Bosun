//! GPUI 视图层。
//!
//! 约定：
//! - 这里不碰 Win32 句柄与 COM（DPI / Mica / 图标 / 缩略图都在 `bosun-win` 里，
//!   跨过来的只有普通 RGBA 位图），这样 view 可以独立于平台细节演进；
//! - 每个面板一个文件；M1a 的文件面板（详情/大图标、选中、框选）在 `file_panel.rs`。

pub mod backdrop;
pub mod file_icons;
pub mod file_panel;
// 26H2 的进程内材质：模糊壁纸底图按窗口位置裁切（见 docs/adr/0016）。
pub mod frost;
// 控件图标沿用语义名，统一由 GPUI 绘制内嵌矢量图。
pub mod icon_font;
pub mod icons;
// M3b：左侧栏三视图（导航树 / 此电脑 / 回收站）+ 容器状态。
pub mod left_sidebar;
pub mod nav_tree;
pub mod palette;
pub mod recycle_view;
pub mod root;
// 独立设置窗口，写值即落盘。
pub mod settings_window;
pub mod shell;
mod folder_views;
mod content_search;
mod file_hash;
mod stash;
mod git_workspace;
mod git_history;
mod directory_watch;
pub mod status_bar;
pub mod theme;
pub mod i18n;
mod language_picker;
pub mod this_pc_view;
pub mod titlebar;
mod workspaces;
mod window_page;
mod updates;
mod motion;

pub use file_panel::{FilePanel, PanelInit, PanelMetrics};
pub use root::RootView;
pub use settings_window::SettingsWindow;
mod batch_rename;
mod compare;
mod env_vars;
mod context_menu_manager;
mod archive;
mod downloads;
mod download_clipboard;
mod tasks;
mod conflict;

pub use download_clipboard::{BrowserOffer, TicketState};
