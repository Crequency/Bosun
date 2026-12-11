//! `session.json` 的结构体表示。
//!
//! 旧线是"QML 直接 `save(QVariantMap)`"，字段名是 camelCase，且各里程碑陆续加键。
//! 因此这里用 `#[serde(default)]` + 允许未知字段：读旧文件不能因为多出 `layoutTree`
//! 之类的键而整份失败，M1/M3 再逐项把字段升成强类型。
//!
//! M0 只需要"默认值可断言 + JSON 往返稳定"，窗口几何与页签数量是骨架可见的最小集。

use serde::{Deserialize, Serialize};

/// 主窗口几何，逻辑像素（与旧 QML 的 `root.x/width` 同单位）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowState {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        // 与 M0 骨架的初始窗口一致：1280x800，未最大化。
        Self {
            x: 0.0,
            y: 0.0,
            width: 1280.0,
            height: 800.0,
            maximized: false,
        }
    }
}

/// 一个页签（窗格）的最小状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PaneState {
    pub id: String,
    /// Location URI，见 `bosun_core::Location`。
    pub location: String,
    pub view_mode: String,
}

impl Default for PaneState {
    fn default() -> Self {
        Self {
            id: "p1".to_string(),
            location: "thispc:".to_string(),
            view_mode: "details".to_string(),
        }
    }
}

/// 一次会话的全部持久状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Session {
    pub window: WindowState,
    pub panes: Vec<PaneState>,
    pub active_pane: String,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            window: WindowState::default(),
            panes: vec![PaneState::default()],
            active_pane: "p1".to_string(),
        }
    }
}
