//! Bosun 的纯逻辑层。
//!
//! 这里只允许出现"不需要窗口、不需要 COM、不依赖线程"的代码，因为它是唯一能被
//! `cargo test` 直接覆盖的一层。M1a 在这里落地了目录枚举（Win32）、自然序排序、
//! 目录模型（可见行/选中/键盘/框选几何）、分栏树 + 外壳几何（M3）与会话兼容读取。

pub mod entry;
pub mod grouping;
pub mod file_hash;
pub mod layout;
pub mod location;
pub mod model;
pub mod path;
pub mod session;
pub mod settings;
pub mod sort;
pub mod undo;

pub use file_hash::{HashAlgorithm, hash_file, hash_file_cancellable};
pub use entry::{
    enumerate_fs, extended_path, Entry, EntryError, EntryKind, EntrySource, Enumeration, FileAttrs,
    FsSource,
};
pub use layout::{
    BottomPanelLayout, LayoutGeometry, LayoutNode, PaneRect, Rect, ShellLayout, ShellTarget,
    SidebarLayout, SplitDirection, SplitterRect, MAX_PANES, MIN_RATIO, SPLITTER_SIZE,
};
pub use location::{Location, LocationError};
pub use model::DirModel;
pub use path::normalize as normalize_path;
pub use session::{
    PaneState, Session, TabState, WindowState, SESSION_HISTORY_LIMIT, SESSION_SELECTION_LIMIT,
};
pub use settings::{Settings, SettingsValue};
pub use sort::{SortKey, SortSpec};
pub use undo::{RedoAction, RedoEntry, UndoAction, UndoEntry, UndoState, UNDO_DEPTH};
