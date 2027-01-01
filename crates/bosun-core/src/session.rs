//! session.json：窗口几何 + 分栏树 + 外壳 + 每个页签的位置/视图/滚动/选中/历史。
//!
//! 旧线（v0.3.1 Qt）的会话是 QML 直接 session.save(QVariantMap) 写出来的，形状是
//! { "layout": { "tree": {...}, "panes": { "p1": { "tabs": [...], "locationUri": ...,
//! "viewMode": ..., "zoomLevel": ..., "thisPcRatio": ... } }, "activePaneId": ... },
//! "window": {...}, "sidebars": {"nav": 280, "tool": 0} }。
//! M1a 的 Rust 骨架则用 panes: [PaneState] 数组，且一个窗格只有一个页签。
//!
//! 兼容策略：先按新结构反序列化，失败或关键字段缺失时再逐字段读旧结构；任何读不出来的
//! 字段回落到默认值，绝不因为一个坏字段丢弃整份会话（这是升到 v1.0.0-alpha 时用户布局
//! 不能丢的硬约束）。M3 起还要能把 M1a 的单窗格单页签会话"升级"成带页签的结构。

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::layout::{LayoutNode, ShellLayout, MAX_PANES, MIN_RATIO};
use crate::location::Location;
use crate::sort::{SortKey, SortSpec};

/// 写入会话的选中项上限。
///
/// 选中 10 万项时按路径写盘会得到几 MB 的 JSON，而且每次选中变化都要重写；
/// 超过上限就不持久化选中（位置/视图/滚动照常）。旧线完全不持久化选中，
/// 所以这个取舍不会让任何既有会话变差。
pub const SESSION_SELECTION_LIMIT: usize = 2048;

/// 单个页签保留的历史条数上限。
///
/// 历史是"后退/前进"的全部状态，理论上可以无限长；但会话是每次操作都可能重写的文件，
/// 64 条（足够回溯一整轮浏览）让最坏体积可控。
pub const SESSION_HISTORY_LIMIT: usize = 64;

/// 主窗口几何，逻辑像素（与旧 QML 的 root.x/width 同单位）。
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

/// 一个页签的持久状态：位置、视图、滚动、选中、排序、以及**自己的**后退/前进历史。
///
/// 历史存 Location URI 序列：位置从 Location 派生出来的值必须保持 URI 形式
/// （Qt 线踩过"URI 塞进 path 字段"的坑，见 tabbed_directory.h 的约定）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TabState {
    #[serde(default)]
    pub pinned: bool,
    pub location: String,
    pub view_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_zoom_level: Option<i32>,
    pub combined_ratio: f32,
    /// 分栏与综合视图各自记忆档位，即使保存工作区时正在使用别的视图。
    pub column_zoom: i32,
    pub combined_top_zoom: i32,
    pub combined_bottom_zoom: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_width_ratio: Option<f32>,
    pub last_icon_zoom: i32,
    /// 垂直滚动位置（逻辑像素，向下为正）。
    pub scroll_offset: f64,
    /// 选中项按完整路径持久化（排序/过滤变化不影响）。
    pub selected: Vec<String>,
    pub sort_key: String,
    pub sort_descending: bool,
    /// 历史（Location URI），history_index 指向当前项，-1 = 还没导航过。
    pub history: Vec<String>,
    pub history_index: i64,
}

impl Default for TabState {
    fn default() -> Self {
        Self {
            pinned: false,
            location: "thispc:".to_string(),
            view_mode: "details".to_string(),
            file_zoom_level: None,
            combined_ratio: 0.35,
            column_zoom: -1,
            combined_top_zoom: -1,
            combined_bottom_zoom: -1,
            column_width_ratio: None,
            last_icon_zoom: 3,
            scroll_offset: 0.0,
            selected: Vec::new(),
            sort_key: "name".to_string(),
            sort_descending: false,
            history: Vec::new(),
            history_index: -1,
        }
    }
}

impl TabState {
    pub fn new(location: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            ..Self::default()
        }
    }

    pub fn view_mode(&self) -> &'static str {
        match self.view_mode.as_str() {
            "columns" => "columns",
            "combined" => "combined",
            "icons" => "icons",
            _ => "details",
        }
    }

    pub fn set_view_mode(&mut self, mode: &str) {
        self.view_mode = mode.into();
        self.view_mode = self.view_mode().into();
    }

    pub fn sort_spec(&self) -> SortSpec {
        let key = SortKey::parse(&self.sort_key).unwrap_or(SortKey::Name);
        SortSpec {
            key,
            descending: self.sort_descending,
            folders_first: true,
        }
    }

    /// 记一次导航：截断前进分支后追加，超长时丢最旧的一条。
    pub fn push_history(&mut self, location: &str) {
        if self.history.is_empty() {
            self.history.push(location.to_string());
            self.history_index = 0;
            return;
        }
        let keep_to = (self.history_index + 1).clamp(0, self.history.len() as i64) as usize;
        self.history.truncate(keep_to);
        if self.history.last().map(String::as_str) == Some(location) {
            self.history_index = self.history.len() as i64 - 1;
            return;
        }
        self.history.push(location.to_string());
        if self.history.len() > SESSION_HISTORY_LIMIT {
            let excess = self.history.len() - SESSION_HISTORY_LIMIT;
            self.history.drain(0..excess);
        }
        self.history_index = self.history.len() as i64 - 1;
    }

    pub fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.history_index >= 0 && (self.history_index as usize + 1) < self.history.len()
    }

    /// 后退/前进目标；不改 index（由调用方在导航成功后写入）。
    pub fn back_target(&self) -> Option<&str> {
        if !self.can_go_back() {
            return None;
        }
        self.history.get((self.history_index - 1) as usize).map(String::as_str)
    }

    pub fn forward_target(&self) -> Option<&str> {
        if !self.can_go_forward() {
            return None;
        }
        self.history.get((self.history_index + 1) as usize).map(String::as_str)
    }

    fn from_value(value: &Value) -> Self {
        let mut tab = TabState::default();
        let Some(object) = value.as_object() else {
            return tab;
        };
        // 位置优先级：locationUri > location > path（v0.3.0 只有裸路径）。
        tab.pinned = object.get("pinned").and_then(Value::as_bool).unwrap_or(false);
        tab.combined_ratio = object.get("combinedRatio").and_then(Value::as_f64).unwrap_or(0.35).clamp(0.16,0.75) as f32;
        let zoom = |key: &str| object.get(key).and_then(Value::as_i64).unwrap_or(-1).clamp(-2, 5) as i32;
        tab.column_zoom = zoom("columnZoom");
        tab.combined_top_zoom = zoom("combinedTopZoom");
        tab.combined_bottom_zoom = zoom("combinedBottomZoom");
        tab.column_width_ratio = object.get("columnWidthRatio").and_then(Value::as_f64)
            .filter(|n| *n>0. && *n<1.).map(|n|n as f32);
        tab.last_icon_zoom = object.get("lastIconZoom").and_then(Value::as_i64).unwrap_or(3).clamp(0,5) as i32;
        let location = object
            .get("locationUri")
            .and_then(Value::as_str)
            .or_else(|| object.get("location").and_then(Value::as_str))
            .or_else(|| object.get("path").and_then(Value::as_str));
        if let Some(location) = location {
            if let Some(normalized) = normalize_location(location) {
                tab.location = normalized;
            }
        }
        if let Some(mode) = object.get("viewMode").and_then(Value::as_str) {
            let lower = mode.to_ascii_lowercase();
            tab.set_view_mode(if matches!(lower.as_str(), "columns" | "combined") { &lower } else if lower.contains("icon") || lower.contains("grid") {
                "icons"
            } else {
                "details"
            });
        }
        tab.file_zoom_level = object.get("fileZoomLevel").and_then(Value::as_i64)
            .map(|level| level.clamp(-2, 5) as i32);
        if let Some(offset) = object.get("scrollOffset").and_then(Value::as_f64) {
            tab.scroll_offset = offset.max(0.0);
        }
        if let Some(selected) = object.get("selected").and_then(Value::as_array) {
            tab.selected = selected
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(SESSION_SELECTION_LIMIT)
                .collect();
        }
        if let Some(key) = object.get("sortKey").and_then(Value::as_str) {
            if SortKey::parse(key).is_some() {
                tab.sort_key = key.to_ascii_lowercase();
            }
        }
        if let Some(descending) = object.get("sortDescending").and_then(Value::as_bool) {
            tab.sort_descending = descending;
        }
        if let Some(history) = object.get("history").and_then(Value::as_array) {
            let mut entries: Vec<String> = history
                .iter()
                .filter_map(Value::as_str)
                .filter_map(normalize_location)
                .collect();
            if entries.len() > SESSION_HISTORY_LIMIT {
                let excess = entries.len() - SESSION_HISTORY_LIMIT;
                entries.drain(0..excess);
            }
            if !entries.is_empty() {
                let index = object
                    .get("historyIndex")
                    .and_then(Value::as_i64)
                    .or_else(|| object.get("index").and_then(Value::as_i64))
                    .unwrap_or(entries.len() as i64 - 1);
                tab.history = entries;
                tab.history_index = index.clamp(0, tab.history.len() as i64 - 1);
            }
        }
        tab
    }

    fn normalize(&mut self) {
        self.combined_ratio = self.combined_ratio.clamp(0.16,0.75);
        self.column_zoom = clamp_zoom(self.column_zoom);
        self.combined_top_zoom = clamp_zoom(self.combined_top_zoom);
        self.combined_bottom_zoom = clamp_zoom(self.combined_bottom_zoom);
        match self.view_mode() {
            "columns" => self.column_zoom = clamp_zoom(*self.file_zoom_level.get_or_insert(self.column_zoom)),
            "combined" => self.combined_bottom_zoom = clamp_zoom(*self.file_zoom_level.get_or_insert(self.combined_bottom_zoom)),
            _ => {}
        }
        self.column_width_ratio=self.column_width_ratio.filter(|&r|r>0. && r<1.);
        self.last_icon_zoom = self.last_icon_zoom.clamp(0,5);
        if self.location.is_empty() {
            self.location = "thispc:".to_string();
        }
        self.scroll_offset = self.scroll_offset.max(0.0);
        if let Some(zoom) = self.file_zoom_level {
            let zoom = clamp_zoom(zoom);
            self.file_zoom_level = Some(zoom);
            if !matches!(self.view_mode(), "columns" | "combined") {
                self.set_view_mode(if zoom == -1 { "details" } else { "icons" });
            }
        }
        if !matches!(self.view_mode(), "icons" | "columns" | "combined") {
            self.view_mode = "details".to_string();
        }
        if SortKey::parse(&self.sort_key).is_none() {
            self.sort_key = "name".to_string();
        }
        if self.history.len() > SESSION_HISTORY_LIMIT {
            let excess = self.history.len() - SESSION_HISTORY_LIMIT;
            self.history.drain(0..excess);
        }
        if self.history.is_empty() {
            self.history_index = -1;
        } else {
            self.history_index = self
                .history_index
                .clamp(0, self.history.len() as i64 - 1);
        }
        self.selected.truncate(SESSION_SELECTION_LIMIT);
    }
}

/// 档位夹紧：0..5 网格、−1 列表、−2 双栏。与 bosun_ui::theme::clamp_zoom 同一口径，
/// 但会话层不能反过来依赖 UI 层，所以这条规则在两处各有一份实现、由 self-test 对齐。
pub fn clamp_zoom(level: i32) -> i32 {
    level.clamp(-2, 5)
}

/// 一个窗格的状态：id + 若干页签 + 活动页签。
///
/// 顶层字段（location/viewMode/scrollOffset/selected/sortKey/sortDescending）继续保留，
/// 值与活动页签一致：M1a 的会话、探针与旧脚本都还在读它们，去掉等于把兼容面砍掉一半。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PaneState {
    pub id: String,
    /// Location URI，见 bosun_core::Location（活动页签的位置）。
    pub location: String,
    pub view_mode: String,
    /// 视图缩放档位（Qt 的 `fileZoomLevel`）：0..5 网格、−1 列表、−2 双栏。
    ///
    /// 为什么单存一个整数而不是"视图名 + 尺寸"：三档是一条连续的轴，Ctrl+滚轮只做 ±1，
    /// 尺寸、图标边长、单元高度全由档位推出来。存两份就一定会出现"视图是网格、尺寸是列表"
    /// 这种自相矛盾的会话。
    pub file_zoom_level: i32,
    pub scroll_offset: f64,
    pub selected: Vec<String>,
    pub sort_key: String,
    pub sort_descending: bool,
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
}

impl Default for PaneState {
    fn default() -> Self {
        Self {
            id: "p1".to_string(),
            location: "thispc:".to_string(),
            view_mode: "details".to_string(),
            // 与会话默认一致：Qt 的 settings 默认 view.zoomLevel = -1（列表）。
            file_zoom_level: -1,
            scroll_offset: 0.0,
            selected: Vec::new(),
            sort_key: "name".to_string(),
            sort_descending: false,
            tabs: vec![TabState::default()],
            active_tab: 0,
        }
    }
}

impl PaneState {
    pub fn new(id: impl Into<String>, tab: TabState) -> Self {
        let mut pane = PaneState {
            id: id.into(),
            ..Self::default()
        };
        pane.tabs = vec![tab];
        pane.active_tab = 0;
        pane.sync_active_tab();
        pane
    }

    /// 保证 tabs 非空、active_tab 合法，并把顶层字段对齐到活动页签。
    pub fn normalize(&mut self) {
        if self.tabs.is_empty() {
            // M1a 的会话没有 tabs：用顶层字段补一个，这正是"逐字段回落"的那一步。
            self.tabs.push(TabState {
                location: std::mem::take(&mut self.location),
                view_mode: std::mem::take(&mut self.view_mode),
                file_zoom_level: Some(self.file_zoom_level),
                scroll_offset: self.scroll_offset,
                selected: std::mem::take(&mut self.selected),
                sort_key: std::mem::take(&mut self.sort_key),
                sort_descending: self.sort_descending,
                ..TabState::default()
            });
            self.active_tab = 0;
        }
        for tab in &mut self.tabs {
            tab.normalize();
        }
        if self.active_tab >= self.tabs.len() {
            self.active_tab = 0;
        }
        if self.location.is_empty() {
            self.location = "thispc:".to_string();
        }
        if self.view_mode.is_empty() {
            self.view_mode = "details".to_string();
        }
        self.file_zoom_level = crate::session::clamp_zoom(self.file_zoom_level);
        match self.view_mode() {
            "combined" | "columns" => (),
            _ if self.file_zoom_level == -1 => self.set_view_mode("details"),
            _ => self.set_view_mode("icons"),
        }
        if self.sort_key.is_empty() {
            self.sort_key = "name".to_string();
        }
        self.sync_active_tab();
    }

    /// 顶层字段 = 活动页签。所有写路径（保存前、切页签后）都要调它。
    pub fn sync_active_tab(&mut self) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        self.location = tab.location.clone();
        self.view_mode = tab.view_mode.clone();
        if let Some(zoom) = tab.file_zoom_level {
            self.file_zoom_level = clamp_zoom(zoom);
        }
        self.scroll_offset = tab.scroll_offset;
        self.selected = tab.selected.clone();
        self.sort_key = tab.sort_key.clone();
        self.sort_descending = tab.sort_descending;
    }

    pub fn active_tab(&self) -> &TabState {
        let index = self.active_tab.min(self.tabs.len().saturating_sub(1));
        if let Some(tab) = self.tabs.get(index) {
            return tab;
        }
        // `PaneState` 是公开反序列化类型；外部绕过 normalize 传空页签时，
        // 读方法也返回稳定的空页签，而不是在索引处 panic。
        static EMPTY_TAB: std::sync::OnceLock<TabState> = std::sync::OnceLock::new();
        EMPTY_TAB.get_or_init(TabState::default)
    }

    pub fn active_tab_mut(&mut self) -> &mut TabState {
        if self.tabs.is_empty() {
            self.tabs.push(TabState::default());
        }
        let index = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[index]
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len().max(1)
    }

    pub fn view_mode(&self) -> &'static str {
        match self.view_mode.as_str() {
            "columns" => "columns",
            "combined" => "combined",
            "icons" => "icons",
            _ => "details",
        }
    }

    pub fn set_view_mode(&mut self, mode: &str) {
        self.view_mode = mode.into();
        self.view_mode = self.view_mode().into();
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
            // tabs 必须从空开始：default 里那一个页签是"新建窗格"用的，
            // 读盘时若留着它，M1a 的顶层字段就会被它覆盖（normalize 会同步活动页签）。
            tabs: Vec::new(),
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
            pane.set_view_mode(if matches!(lower.as_str(), "columns" | "combined") { &lower } else if lower.contains("icon") || lower.contains("grid") {
                "icons"
            } else {
                "details"
            });
        }
        // 档位：新字段是 fileZoomLevel；Qt 的会话里叫 zoomLevel，两个都认。
        // 都没有时才从视图名推——旧会话只有 viewMode，不能因为缺字段就退回列表。
        let stored_zoom = object
            .get("fileZoomLevel")
            .and_then(Value::as_i64)
            .or_else(|| object.get("zoomLevel").and_then(Value::as_i64));
        match stored_zoom {
            Some(level) => {
                pane.file_zoom_level = (level as i32).clamp(-2, 5);
            }
            None => {
                if pane.view_mode() == "icons" {
                    pane.file_zoom_level = 3;
                }
            }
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

        // 页签：Qt 的 tabs 数组；没有就留空，交给 normalize 用顶层字段补。
        if let Some(tabs) = object.get("tabs").and_then(Value::as_array) {
            for tab in tabs {
                if tab.get("location").is_some()
                    || tab.get("path").is_some()
                    || tab.get("locationUri").is_some()
                {
                    pane.tabs.push(TabState::from_value(tab));
                }
            }
        }
        if let Some(index) = object.get("activeTab").and_then(Value::as_u64) {
            pane.active_tab = index as usize;
        }
        if pane.tabs.is_empty() {
            // 顶层字段就是唯一的那个页签；normalize 会把它装进 tabs。
            pane.active_tab = 0;
        } else if pane.active_tab >= pane.tabs.len() {
            pane.active_tab = 0;
        }
        // 顶层字段是 M1a 的权威写法（旧脚本与旧测试都只改这里）：只要 JSON 里出现，
        // 就覆盖活动页签的同名字段，否则"改了顶层、页签还是旧值"会读回陈旧状态。
        if let Some(tab) = pane.tabs.get_mut(pane.active_tab) {
            let has = |key: &str| object.get(key).is_some();
            if has("locationUri") || has("location") || has("path") {
                tab.location = pane.location.clone();
            }
            if has("viewMode") {
                tab.view_mode = pane.view_mode.clone();
            }
            if stored_zoom.is_some() && tab.file_zoom_level.is_some() {
                tab.file_zoom_level = Some(pane.file_zoom_level);
            }
            if has("scrollOffset") {
                tab.scroll_offset = pane.scroll_offset;
            }
            if has("selected") {
                tab.selected = pane.selected.clone();
            }
            if has("sortKey") {
                tab.sort_key = pane.sort_key.clone();
            }
            if has("sortDescending") {
                tab.sort_descending = pane.sort_descending;
            }
        }
        pane.normalize();
        pane
    }
}

/// 一次会话的全部持久状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Session {
    pub window: WindowState,
    /// 分栏树（ADR 0006）。只引用 pane id，窗格状态在 panes 里。
    pub layout: LayoutNode,
    pub panes: Vec<PaneState>,
    pub active_pane: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub workspace_empty: bool,
    /// 左/右侧栏 + 下栏的宽度与可见性。
    pub shell: ShellLayout,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            window: WindowState::default(),
            layout: LayoutNode::single("p1"),
            panes: vec![PaneState::default()],
            active_pane: "p1".to_string(),
            workspace_empty: false,
            shell: ShellLayout::default(),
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

    /// 把当前会话写到 path（原子替换：先写临时文件再 rename）。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = if self.has_batch_rename_drafts() {
            let mut persistent = self.clone();
            persistent.drop_batch_rename_drafts();
            serde_json::to_string_pretty(&persistent)?
        } else {
            serde_json::to_string_pretty(self)?
        };
        let temp = temp_path(path);
        std::fs::write(&temp, text)?;
        std::fs::rename(&temp, path)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn has_batch_rename_drafts(&self) -> bool {
        let draft = |uri: &str| uri.starts_with("batch-rename:") || uri.starts_with("compare:");
        self.panes.iter().any(|pane| draft(&pane.location) || pane.tabs.iter().any(|tab| {
            draft(&tab.location) || tab.history.iter().any(|uri| draft(uri))
        }))
    }

    pub fn drop_batch_rename_drafts(&mut self) {
        let draft = |uri: &str| uri.starts_with("batch-rename:") || uri.starts_with("compare:");
        for pane in &mut self.panes {
            let active = pane.active_tab;
            pane.active_tab = pane.tabs.iter().take(active).filter(|tab| !draft(&tab.location)).count();
            pane.tabs.retain(|tab| !draft(&tab.location));
            if pane.tabs.is_empty() && draft(&pane.location) {
                pane.tabs.push(TabState::default());
            }
            pane.active_tab = pane.active_tab.min(pane.tabs.len().saturating_sub(1));
            for tab in &mut pane.tabs {
                if tab.history.iter().any(|uri| draft(uri)) {
                    let index = tab.history_index.max(0) as usize;
                    tab.history_index = tab.history.iter().take(index + 1).filter(|uri| !draft(uri)).count() as i64 - 1;
                    tab.history.retain(|uri| !draft(uri));
                }
            }
            pane.sync_active_tab();
        }
    }

    /// 恢复后统一收口：树与窗格对齐、比例夹取、外壳宽度夹取。
    pub fn normalized(&self) -> Session {
        let mut session = self.clone();
        if session.workspace_empty {
            session.layout = LayoutNode::single("p1");
            session.panes = vec![PaneState::default()];
            session.active_pane = "p1".into();
        }
        if session.panes.is_empty() {
            session.panes.push(PaneState::default());
        }
        session.panes.truncate(MAX_PANES);
        for (index, pane) in session.panes.iter_mut().enumerate() {
            if pane.id.trim().is_empty() {
                pane.id = format!("p{}", index + 1);
            }
            pane.normalize();
        }
        // 损坏/手改的会话可能出现重复 pane id。面板 map 与布局树都按 id 索引，
        // 重复会让 map 比布局少一个窗格，随后按旧 id 取面板时越界 panic。
        // 在重建布局之前先把重复 id 改成未占用的编号。
        let mut seen_ids = std::collections::HashSet::new();
        for (index, pane) in session.panes.iter_mut().enumerate() {
            if seen_ids.insert(pane.id.clone()) {
                continue;
            }
            let mut suffix = index + 1;
            let id = loop {
                let candidate = format!("p{suffix}");
                if seen_ids.insert(candidate.clone()) {
                    break candidate;
                }
                suffix += 1;
            };
            pane.id = id;
        }
        reconcile(&mut session.panes, &mut session.layout);
        session.layout = session.layout.normalized();
        session.shell = session.shell.sanitized();
        if !session.layout.contains(&session.active_pane) {
            session.active_pane = session
                .layout
                .leaves()
                .first()
                .cloned()
                .unwrap_or_else(|| session.panes[0].id.clone());
        }
        session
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

        session.layout = layout_from_value(value).unwrap_or_else(|| layout_from_panes(&session.panes));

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
            .filter(|id| session.layout.contains(id))
            .map(str::to_string)
            .unwrap_or_else(|| {
                session
                    .layout
                    .leaves()
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "p1".to_string())
            });

        session.workspace_empty = value.get("workspaceEmpty").and_then(Value::as_bool).unwrap_or(false);
        session.shell = shell_from_value(value);
        session.normalized()
    }
}

/// 树与窗格列表互相补齐：谁少了谁就按另一边重建（数据比比例重要）。
fn reconcile(panes: &mut Vec<PaneState>, layout: &mut LayoutNode) {
    let mut leaves = layout.leaves();
    leaves.retain(|id| !id.trim().is_empty());
    let no_duplicates = {
        let mut sorted = leaves.clone();
        sorted.sort();
        sorted.dedup();
        sorted.len() == leaves.len()
    };
    let ids: Vec<String> = panes.iter().map(|pane| pane.id.clone()).collect();
    let aligned = no_duplicates
        && leaves.len() <= MAX_PANES
        && leaves.len() == panes.len()
        && leaves.iter().all(|leaf| ids.contains(leaf));
    if aligned {
        return;
    }
    *layout = layout_from_panes(panes);
}

/// 没有树（M1a / v0.3.0 会话）或树坏了时的回落：按窗格顺序横向排开。
///
/// 按窗格数量分配比例，单层比例仍受 MIN_RATIO 约束。
fn layout_from_panes(panes: &[PaneState]) -> LayoutNode {
    let ids: Vec<String> = panes
        .iter()
        .take(MAX_PANES)
        .map(|pane| pane.id.clone())
        .collect();
    match ids.len() {
        0 => LayoutNode::single("p1"),
        1 => LayoutNode::single(ids[0].clone()),
        _ => {
            // 从右往左把"第 index 只"与"后面全部"合成一层，比例取 1/剩余数量：
            let mut node = LayoutNode::single(ids[ids.len() - 1].clone());
            for index in (0..ids.len() - 1).rev() {
                let remaining = (ids.len() - index) as f32;
                let ratio = (1.0 / remaining).clamp(MIN_RATIO, 1.0 - MIN_RATIO);
                node = LayoutNode::split_node(
                    crate::layout::SplitDirection::Horizontal,
                    ratio,
                    LayoutNode::single(ids[index].clone()),
                    node,
                );
            }
            node
        }
    }
}

fn layout_from_value(value: &Value) -> Option<LayoutNode> {
    // 新结构：顶层 layout 就是树；Qt 结构：layout.tree。
    let candidate = value
        .get("layout")
        .and_then(|layout| layout.get("tree").or(Some(layout)))
        .filter(|layout| layout.get("kind").is_some())?;
    serde_json::from_value::<LayoutNode>(candidate.clone()).ok()
}

fn shell_from_value(value: &Value) -> ShellLayout {
    let mut shell = ShellLayout::default();
    if let Some(object) = value.get("shell").and_then(Value::as_object) {
        if let Some(left) = object.get("left") {
            if let Some(width) = left.get("width").and_then(Value::as_f64) {
                shell.left.width = width;
            }
            if let Some(visible) = left.get("visible").and_then(Value::as_bool) {
                shell.left.visible = visible;
            }
            if let Some(view) = left.get("view").and_then(Value::as_str) {
                shell.left.view = view.to_string();
            }
        }
        if let Some(right) = object.get("right") {
            if let Some(width) = right.get("width").and_then(Value::as_f64) {
                shell.right.width = width;
            }
            if let Some(visible) = right.get("visible").and_then(Value::as_bool) {
                shell.right.visible = visible;
            }
        }
        if let Some(panel) = object.get("panel") {
            if let Some(height) = panel.get("height").and_then(Value::as_f64) {
                shell.panel.height = height;
            }
            if let Some(visible) = panel.get("visible").and_then(Value::as_bool) {
                shell.panel.visible = visible;
            }
            if let Some(tab) = panel.get("activeTab").and_then(Value::as_u64) {
                shell.panel.active_tab = tab as usize;
            }
        }
        if let Some(order) = object.get("tabOrder").and_then(|order| serde_json::from_value(order.clone()).ok()) {
            shell.tab_order = order;
        }
        return shell.sanitized();
    }
    // Qt 的 sidebars：nav / tool 是像素宽度，0 表示收起。
    if let Some(sidebars) = value.get("sidebars").and_then(Value::as_object) {
        if let Some(nav) = sidebars.get("nav").and_then(Value::as_f64) {
            shell.left.width = nav;
            shell.left.visible = nav > 0.0;
        }
        if let Some(tool) = sidebars.get("tool").and_then(Value::as_f64) {
            if tool > 0.0 {
                shell.right.width = tool;
                shell.right.visible = true;
            } else {
                shell.right.visible = false;
            }
        }
    }
    shell.sanitized()
}

/// 从三种形状里取窗格：新数组、Qt 的 layout.panes 对象、更旧的 leftTabs/rightTabs。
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

    // v0.3.0 及更早：左右两侧各一个 tabs 数组。
    let mut result = Vec::new();
    for (id, key) in [("p1", "leftTabs"), ("p2", "rightTabs")] {
        if let Some(tabs) = value.get(key).and_then(Value::as_array) {
            if let Some(first) = tabs.first() {
                // 没有位置信息的空页签不算一个窗格，否则会凭空多出默认的 thispc 窗格。
                if first.get("location").is_some() || first.get("path").is_some() {
                    let mut pane = PaneState::from_value(id, first);
                    pane.tabs = tabs.iter().map(TabState::from_value).collect();
                    pane.normalize();
                    result.push(pane);
                }
            }
        }
    }
    if !result.is_empty() {
        return result;
    }

    Vec::new()
}

/// 把会话里的位置字符串统一成 fs:<规范化路径> 或原样的虚拟位置 URI。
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
    fn active_tab_handles_uninitialized_pane() {
        let mut pane = PaneState::default();
        pane.tabs.clear();
        assert!(pane.tabs.is_empty());
        let _ = pane.active_tab();
        let _ = pane.active_tab_mut();
        assert_eq!(pane.tabs.len(), 1);
    }

    #[test]
    fn column_grid_zoom_survives_pane_round_trip() {
        for level in [-2, -1, 0, 3, 5] {
            let mut pane = PaneState::default();
            pane.location = "fs:D:/Temp/Bosun-Test".into();
            pane.set_view_mode("columns");
            pane.file_zoom_level = level;
            pane.tabs.clear();
            pane.normalize();
            let restored = PaneState::from_value("p1", &serde_json::to_value(&pane).unwrap());
            assert_eq!(restored.view_mode(), "columns");
            assert_eq!(restored.file_zoom_level, level);
            assert_eq!(restored.active_tab().file_zoom_level, Some(level));
        }
    }

    #[test]
    fn browser_modes_survive_legacy_zoom_and_tab_round_trip() {
        for mode in ["columns","combined"] {
            let mut tab=TabState::new("fs:D:/Temp");
            tab.set_view_mode(mode);
            tab.combined_ratio=0.57;
            tab.column_width_ratio=Some(0.62);
            tab.file_zoom_level=Some(-1);
            tab.last_icon_zoom=5;
            let restored=TabState::from_value(&serde_json::to_value(&tab).unwrap());
            assert_eq!(restored.view_mode(),mode);
            assert_eq!(restored.combined_ratio,0.57);
            assert_eq!(restored.column_width_ratio,Some(0.62));
            assert_eq!(restored.last_icon_zoom,5);
            let mut pane=PaneState::default();
            pane.tabs=vec![restored];
            pane.normalize();
            assert_eq!(pane.view_mode(),mode);
        }
    }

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
        // Qt 的 sidebars.nav = 280 要落到左侧栏宽度上，tool = 0 表示右侧收起。
        assert_eq!(session.shell.left.width, 280.0);
        assert!(!session.shell.right.visible);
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
        // M1a 的单页签会话读进来之后要有一个页签，且顶层字段与它一致。
        assert_eq!(session.panes[0].tab_count(), 1);
        assert_eq!(session.panes[0].active_tab().location, "fs:C:/Windows");
    }

    #[test]
    fn duplicate_pane_ids_are_made_unique_before_layout_rebuild() {
        let text = r#"{
            "panes": [
                {"id": "p1", "location": "fs:C:/Windows"},
                {"id": "p1", "location": "fs:C:/Users"},
                {"id": "p2", "location": "fs:C:/Temp"}
            ],
            "activePane": "p2"
        }"#;
        let session = Session::from_json(text);
        let ids: Vec<String> = session.panes.iter().map(|pane| pane.id.clone()).collect();
        assert_eq!(ids, vec!["p1", "p2", "p3"]);
        let leaves = session.layout.leaves();
        assert_eq!(leaves.len(), session.panes.len());
        let unique: std::collections::HashSet<_> = leaves.iter().collect();
        assert_eq!(unique.len(), session.panes.len());
        assert!(session.panes.iter().all(|pane| leaves.contains(&pane.id)));
        assert_eq!(session.panes[1].location, "fs:C:/Users");
    }

    #[test]
    fn m1a_single_pane_gains_layout_and_shell() {
        let text = r#"{
            "window": {"width": 1280, "height": 800},
            "panes": [{"id": "p1", "location": "fs:D:/Temp/Bosun-Test/big10w",
                       "viewMode": "icons", "scrollOffset": 640.0,
                       "sortKey": "size", "sortDescending": true}],
            "activePane": "p1"
        }"#;
        let session = Session::from_json(text);
        assert_eq!(session.layout.leaves(), vec!["p1"]);
        let tab = session.panes[0].active_tab();
        assert_eq!(tab.location, "fs:D:/Temp/Bosun-Test/big10w");
        assert_eq!(tab.view_mode(), "icons");
        assert_eq!(tab.scroll_offset, 640.0);
        assert_eq!(tab.sort_key, "size");
        assert!(tab.sort_descending);
        // 没有 shell 字段的会话拿到默认外壳（左栏可见 260，下栏收起）。
        assert!(session.shell.left.visible);
        assert_eq!(session.shell.left.width, crate::layout::LEFT_WIDTH_DEFAULT);
        assert!(!session.shell.panel.visible);
    }

    #[test]
    fn roundtrip_saves_layout_tabs_and_shell() {
        let mut session = Session::default();
        session.window.width = 1440.0;
        session.shell.left.width = 320.0;
        session.shell.panel.visible = true;
        session.shell.panel.height = 260.0;
        session.shell.panel.active_tab = 1;
        session.shell.tab_order.left = [2, 0, 1];
        session.shell.tab_order.right = [1, 0];
        session.shell.tab_order.bottom = [1, 0];
        session.shell.tab_order.status = [2, 1, 0];
        let mut tree = LayoutNode::single("p1");
        tree.split("p1", crate::layout::SplitDirection::Horizontal, "p2")
            .unwrap();
        tree.set_ratio(0, 0.62);
        session.layout = tree;
        let mut second = PaneState::new(
            "p2",
            TabState::new("fs:D:/Temp/Bosun-Test/big10w"),
        );
        let mut tab = TabState::new("fs:D:/Temp/Bosun-Test");
        tab.pinned = true;
        tab.push_history("fs:D:/Temp/Bosun-Test");
        tab.push_history("fs:D:/Temp/Bosun-Test/big10w");
        tab.set_view_mode("icons");
        tab.scroll_offset = 1234.5;
        tab.selected = vec!["D:\\Temp\\a.txt".to_string()];
        second.tabs.push(tab);
        second.active_tab = 1;
        second.normalize();
        session.panes.push(second);
        session.active_pane = "p2".to_string();

        let back = Session::from_json(&session.to_json());
        assert_eq!(back, session);
        assert_eq!(back.layout.pane_count(), 2);
        assert_eq!(back.panes[1].active_tab().scroll_offset, 1234.5);
        assert!(back.panes[1].active_tab().can_go_back());
        assert_eq!(back.shell.panel.active_tab, 1);
    }

    #[test]
    fn empty_workspace_roundtrips_without_reopening_last_path() {
        let mut session = Session::default();
        session.panes[0] = PaneState { location: "fs:D:/Temp".into(), ..PaneState::default() };
        session.workspace_empty = true;
        let restored = Session::from_json(&session.to_json());
        assert!(restored.workspace_empty);
        assert_eq!(restored.panes[0].location, "thispc:");
    }

    #[test]
    fn restores_nested_layout_with_more_than_four_panes() {
        use crate::layout::SplitDirection;

        let mut session = Session::default();
        for (source, new, direction) in [
            ("p1", "p2", SplitDirection::Horizontal),
            ("p2", "p3", SplitDirection::Vertical),
            ("p2", "p4", SplitDirection::Horizontal),
            ("p1", "p5", SplitDirection::Vertical),
        ] {
            session.layout.split(source, direction, new).unwrap();
            session.panes.push(PaneState { id: new.to_string(), ..PaneState::default() });
        }
        session.active_pane = "p5".to_string();
        let restored = Session::from_json(&session.to_json());
        assert_eq!(restored.layout, session.layout);
        assert_eq!(restored.panes.len(), 5);
        assert_eq!(restored.active_pane, "p5");
    }

    #[test]
    fn layout_orphans_are_reconciled() {
        // 树里多了一个不存在的窗格 id：数据比比例重要，按窗格列表重建。
        let text = r#"{
            "layout": {"kind": "split", "orientation": "row", "ratio": 0.3,
                        "first": {"kind": "pane", "paneId": "p1"},
                        "second": {"kind": "pane", "paneId": "p9"}},
            "panes": [{"id": "p1", "location": "fs:C:/"}],
            "activePane": "p9"
        }"#;
        let session = Session::from_json(text);
        assert_eq!(session.layout.leaves(), vec!["p1"]);
        assert_eq!(session.active_pane, "p1");
    }
}
