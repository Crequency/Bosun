//! GPUI 视图层。
//!
//! 约定：
//! - 这里不碰 Win32 句柄（DPI / Mica 由 `bosun-app` 在窗口创建后调 `bosun-win`），
//!   这样 view 可以独立于平台细节演进；
//! - 每个面板一个文件；M1a 的文件面板（详情/大图标、选中、框选）在 `file_panel.rs`。

pub mod file_panel;
pub mod root;
pub mod status_bar;
pub mod theme;
pub mod titlebar;

pub use file_panel::{FilePanel, PanelInit, PanelMetrics};
pub use root::RootView;
