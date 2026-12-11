//! Bosun 的纯逻辑层。
//!
//! 这里只允许出现"不需要窗口、不需要 COM、不依赖线程"的代码，因为它是唯一能被
//! `cargo test` 直接覆盖的一层。M0 只落地 Location URI、路径规范化、设置与会话
//! 结构体三块；文件列表、排序、导航树由后续里程碑继续加。

pub mod location;
pub mod path;
pub mod session;
pub mod settings;

pub use location::{Location, LocationError};
pub use path::normalize as normalize_path;
pub use session::Session;
pub use settings::{Settings, SettingsValue};
