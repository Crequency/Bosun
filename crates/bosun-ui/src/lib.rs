//! GPUI 视图层。
//!
//! 约定：
//! - 这里不碰 Win32 句柄（DPI / Mica 由 `bosun-app` 在窗口创建后调 `bosun-win`），
//!   这样 view 可以独立于平台细节演进；
//! - 每个面板一个文件，M0 只有外壳，文件面板/侧栏/预览按后续里程碑替换占位实现。

pub mod file_panel;
pub mod root;
pub mod status_bar;
pub mod theme;
pub mod titlebar;

pub use root::RootView;
