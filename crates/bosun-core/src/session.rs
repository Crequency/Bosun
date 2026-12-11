//! `session.json`：窗口几何 + 每个窗格的位置/视图/滚动/选中。
//!
//! 旧线（v0.3.1 Qt）的会话是 QML 直接 `session.save(QVariantMap)` 写出来的，
//! 形状是 `{ "layout": { "panes": { "p1": { "tabs": [...], "locationUri": ...,
//! "viewMode": ..., "zoomLevel": ..., "thisPcRatio": ... } }, ... }, "window": {...},
//! "sidebars": {...} }`。M0 的 Rust 骨架则用 `panes: [PaneState]` 数组。
//!
//! 兼容策略：**先按新结构反序列化，失败或关键字段缺失时再逐字段读旧结构**；
//! 任何读不出来的字段回落到默认值，绝不因为一个坏字段丢弃整份会话（这是
//! 升到 v1.0.0-alpha 时用户布局不能丢的硬约束）。

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::location::Location;
use crate::sort::{SortKey, SortSpec};

/// 写入会话的选中项上限。
///
/// 选中 10 万项时按路径写盘会得到几 MB 的 JSON，而且每次选中变化都要重写；
/// 超过上限就不持久化选中（位置/视图/滚动照常）。旧线完全不持久化选中，
/// 所以这个取舍不会让任何既有会话变差。
pub const SESSION_SELECTION_LIMIT: usize = 2048;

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
        Self {
            x: 0.0,
            y: 0.0,
            width: 1280.0,
            height: 800.0,
            maximized: false,
        }
    }
}

impl WindowState {
    fn from_value(value: &Value) -> Self {
        let mut state = WindowState::default();
        if let Some(object) = value.as_object() {
            if let Some(x) = object.get("x").and_then(Value::as_f64) {
                state.x = x;
            }
            if let Some(y) = object.get("y").and_then(Value::as_f64) {
                state.y = y;
            }
            if let Some(width) = object.get("width").and_then(Value::as_f64) {
                state.width = width;
            }
            if let Some(height) = object.get("height").and_then(Value::as_f64) {
                state.height = height;
            }
            if let Some(maximized) = object.get("maximized").and_then(Value::as_bool) {
                state.maximized = maximized;
            }
        }
        state
    }

    /// 恢复前夹紧：配置被手改成 0 或负数时不能让窗口不可见/不可操作。
    pub fn sanitized(&self) -> Self {
        Self {
            x: self.x.clamp(-50000.0, 50000.0),
            y: self.y.clamp(-50000.0, 50000.0),
            width: self.width.clamp(720.0, 8000.0),
            height: self.height.clamp(480.0, 8000.0),
            maximized: self.maximized,
        }
    }
}

/// 一个页签（窗格）的状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PaneState {
    pub id: String,
    /// Location URI，见 `bosun_core::Location`。
    pub location: String,
    pub view_mode: String,
    /// 垂直滚动位置（逻辑像素，向下为正）。
    pub scroll_offset: f64,
    /// 选中项按完整路径持久化（排序/过滤变化不影响）。
    pub selected: Vec<String>,
    pub sort_key: String,
    pub sort_descending: bool,
}

impl Default for PaneState {
    fn default() -> Self {
        Self {
            id: "p1".to_string(),
            location: "thispc:".to_string(),
            view_mode: "details".to_string(),
            scroll_offset: 0.0,
            selected: Vec::new(),
            sort_key: "name".to_string(),
            sort_descending: false,
        }
    }
}

impl PaneState {
    pub fn view_mode(&self) -> &'static str {
        match self.view_mode.as_str() {
            "icons" => "icons",
            _ => "details",
        }
    }

    pub fn set_view_mode(&mut self, mode: &str) {
        self.view_mode = if mode == "icons" { "icons" } else { "details" }
            .to_string();
    }

    pub fn sort_spec(&self) -> SortSpec {
        let key = SortKey::parse(&self.sort_key).unwrap_or(SortKey::Name);
        SortSpec {
            key,
            descending: self.sort_descending,
            folders_first: true,
        }
    }

    fn from_value(id: &str, value: &Value) -> Self {
        let mut pane = PaneState {
            id: id.to_string(),
            ..Default::default()
        };
        let Some(object) = value.as_object() else {
            return pane;
        };

        // 位置优先级：locationUri（新）> location（M0/树结构）> 第一个页签的 location > path（v0.3.0）。
        let location = object
            .get("locationUri")
            .and_then(Value::as_str)
            .or_else(|| object.get("location").and_then(Value::as_str))
            .or_else(|| {
                object
                    .get("tabs")
                    .and_then(Value::as_array)
                    .and_then(|tabs| tabs.first())
                    .and_then(|tab| tab.get("location"))
                    .and_then(Value::as_str)
            })
            .or_else(|| object.get("path").and_then(Value::as_str));
        if let Some(location) = location {
            if let Some(normalized) = normalize_location(location) {
                pane.location = normalized;
            }
        }

        if let Some(mode) = object.get("viewMode").and_then(Value::as_str) {
            let lower = mode.to_ascii_lowercase();
            pane.set_view_mode(if lower.contains("icon") || lower.contains("grid") {
                "icons"
            } else {
                "details"
            });
        }
        if let Some(offset) = object.get("scrollOffset").and_then(Value::as_f64) {
            pane.scroll_offset = offset.max(0.0);
        }
        if let Some(selected) = object.get("selected").and_then(Value::as_array) {
            pane.selected = selected
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(SESSION_SELECTION_LIMIT)
                .collect();
        }
        if let Some(key) = object.get("sortKey").and_then(Value::as_str) {
            if SortKey::parse(key).is_some() {
                pane.sort_key = key.to_ascii_lowercase();
            }
        }
        if let Some(descending) = object.get("sortDescending").and_then(Value::as_bool) {
            pane.sort_descending = descending;
        }
        pane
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

impl Session {
    /// 读会话。文件不存在、JSON 坏掉、字段类型不对都只影响对应字段。
    pub fn load(path: &Path) -> Session {
        match std::fs::read_to_string(path) {
            Ok(text) => Session::from_json(&text),
            Err(_) => Session::default(),
        }
    }

    pub fn from_json(text: &str) -> Session {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return Session::default();
        };
        Session::from_value(&value)
    }

    /// 把当前会话写到 `path`（原子替换：先写临时文件再 rename）。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        let temp = temp_path(path);
        std::fs::write(&temp, text)?;
        std::fs::rename(&temp, path)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    fn from_value(value: &Value) -> Session {
        let mut session = Session::default();

        if let Some(window) = value.get("window") {
            session.window = WindowState::from_value(window);
        } else {
            // 更旧的会话把 width/height 放在顶层。
            let mut window = WindowState::default();
            if let Some(width) = value.get("width").and_then(Value::as_f64) {
                window.width = width;
            }
            if let Some(height) = value.get("height").and_then(Value::as_f64) {
                window.height = height;
            }
            session.window = window;
        }

        session.panes = panes_from_value(value);
        if session.panes.is_empty() {
            session.panes = vec![PaneState::default()];
        }

        let active = value
            .get("activePane")
            .and_then(Value::as_str)
            .or_else(|| {
                value
                    .get("layout")
                    .and_then(|layout| layout.get("activePaneId"))
                    .and_then(Value::as_str)
            });
        session.active_pane = active
            .filter(|id| session.panes.iter().any(|pane| &pane.id == id))
            .map(str::to_string)
            .unwrap_or_else(|| session.panes[0].id.clone());

        session
    }
}

/// 从三种形状里取窗格：新数组、Qt 的 `layout.panes` 对象、更旧的 `leftTabs/rightTabs`。
fn panes_from_value(value: &Value) -> Vec<PaneState> {
    if let Some(panes) = value.get("panes").and_then(Value::as_array) {
        let mut result = Vec::new();
        for (index, pane) in panes.iter().enumerate() {
            let id = pane
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("p{}", index + 1));
            result.push(PaneState::from_value(&id, pane));
        }
        if !result.is_empty() {
            return result;
        }
    }

    if let Some(panes) = value
        .get("layout")
        .and_then(|layout| layout.get("panes"))
        .and_then(Value::as_object)
    {
        let mut result = Vec::new();
        for (id, pane) in panes {
            result.push(PaneState::from_value(id, pane));
        }
        if !result.is_empty() {
            return result;
        }
    }

    // v0.3.0 及更早：左右两侧各一个 `tabs` 数组。
    let mut result = Vec::new();
    for (id, key) in [("p1", "leftTabs"), ("p2", "rightTabs")] {
        if let Some(tabs) = value.get(key).and_then(Value::as_array) {
            if let Some(first) = tabs.first() {
                // 没有位置信息的空页签不算一个窗格，否则会凭空多出默认的 thispc 窗格。
                if first.get("location").is_some() || first.get("path").is_some() {
                    result.push(PaneState::from_value(id, first));
                }
            }
        }
    }
    if !result.is_empty() {
        return result;
    }

    Vec::new()
}

/// 把会话里的位置字符串统一成 `fs:<规范化路径>` 或原样的虚拟位置 URI。
fn normalize_location(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    // 盘符路径的 scheme 只有 1 个字符（"D:"）；更长的才是真 scheme。
    let is_scheme = text
        .split_once(':')
        .map(|(scheme, _)| {
            scheme.len() > 1
                && scheme
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '+' || ch == '-')
        })
        .unwrap_or(false);
    if is_scheme {
        match Location::parse(text) {
            Ok(location) => return Some(location.to_uri()),
            Err(_) => return None,
        }
    }
    match Location::parse(&format!("fs:{text}")) {
        Ok(location) => Some(location.to_uri()),
        Err(_) => None,
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let mut temp = path.to_path_buf();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "session.json".to_string());
    temp.set_file_name(format!("{name}.tmp"));
    temp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_legacy_qt_layout_map() {
        let text = r#"{
            "layout": {
                "panes": {
                    "p1": {
                        "tabs": [{"location": "fs:D:/Temp/Bosun-Test", "path": "D:/Temp/Bosun-Test"}],
                        "locationUri": "fs:D:/Temp/Bosun-Test",
                        "path": "D:/Temp/Bosun-Test",
                        "viewMode": "details",
                        "zoomLevel": -1
                    }
                },
                "activePaneId": "p1",
                "nextSerial": 2
            },
            "window": {"x": 100, "y": 50, "width": 1200, "height": 760, "maximized": true},
            "sidebars": {"nav": 280, "tool": 0}
        }"#;
        let session = Session::from_json(text);
        assert_eq!(session.window.width, 1200.0);
        assert!(session.window.maximized);
        assert_eq!(session.panes.len(), 1);
        assert_eq!(session.panes[0].location, "fs:D:/Temp/Bosun-Test");
        assert_eq!(session.panes[0].view_mode(), "details");
        assert_eq!(session.active_pane, "p1");
    }

    #[test]
    fn bad_field_keeps_rest_of_session() {
        let text = r#"{
            "window": {"x": "oops", "width": 1400, "height": 900},
            "panes": [{"id": "p1", "location": "fs:C:/Windows", "viewMode": 7,
                       "scrollOffset": "nope", "selected": ["C:\\Windows\\notepad.exe"]}],
            "activePane": "p1"
        }"#;
        let session = Session::from_json(text);
        assert_eq!(session.window.width, 1400.0);
        assert_eq!(session.window.height, 900.0);
        assert_eq!(session.panes[0].location, "fs:C:/Windows");
        assert_eq!(session.panes[0].view_mode(), "details");
        assert_eq!(session.panes[0].selected.len(), 1);
    }

    #[test]
    fn roundtrip_saves_scroll_and_selection() {
        let mut session = Session::default();
        session.window.width = 1440.0;
        session.panes[0].location = "fs:D:/Temp/Bosun-Test/big10w".to_string();
        session.panes[0].set_view_mode("icons");
        session.panes[0].scroll_offset = 1234.5;
        session.panes[0].selected = vec!["D:\\Temp\\a.txt".to_string()];
        let back = Session::from_json(&session.to_json());
        assert_eq!(back, session);
    }
}
