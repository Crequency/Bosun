//! `settings.json` 的结构体表示。
//!
//! **兼容性是硬约束**（plan-rust-rewrite §0.2）：旧文件是**扁平点号键**的 JSON 对象，
//! 例如 `{"appearance.mica": true, "view.mode": "details", ...}`，由 C++ 的
//! `SettingsStore::save()` 按 key 直插 QJsonObject 写出。所以这里不能改成嵌套对象，
//! 否则升级到 v1.0.0-alpha 就会丢掉用户 24 项设置。
//!
//! 类型化 getter 只覆盖 M0 实际用到的键；其余键由 `values` 原样携带，M5 补 UI 时再加。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 一个设置值。旧线只有 bool/int/double/string 四种，这里用 JSON 值原样承载。
pub type SettingsValue = serde_json::Value;

/// settings.json 的全部内容。
///
/// `#[serde(transparent)]` 让序列化结果就是内部的 key→value 对象，不额外包一层，
/// 从而与旧文件 1:1 互读。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Settings {
    values: BTreeMap<String, SettingsValue>,
}

impl Settings {
    /// 旧线 `SettingsStore::definitions()` 的同一张表（顺序即写入顺序的语义分组）。
    ///
    /// 默认值必须与旧版逐项一致：任何一项不同都会让"升级后第一次启动"看起来像用户改了设置。
    pub fn defaults() -> Self {
        let table: [(&str, SettingsValue); 24] = [
            ("appearance.mica", true.into()),
            ("appearance.wallpaperTint", true.into()),
            ("view.mode", "details".into()),
            ("view.zoomLevel", (-1).into()),
            ("view.rememberZoomPerFolder", true.into()),
            ("view.showHidden", false.into()),
            ("view.foldersFirst", true.into()),
            ("scroll.smooth", true.into()),
            ("scroll.wheelStep", 0.7.into()),
            ("scroll.adaptive", true.into()),
            ("scroll.speedLow", 0.5.into()),
            ("scroll.speedHigh", 2.5.into()),
            ("scroll.durationSlow", 200.into()),
            ("scroll.durationFast", 90.into()),
            ("scroll.idleOpacity", 0.35.into()),
            ("scroll.fadeDelay", 1200.into()),
            ("sidebar.width", 280.into()),
            ("preview.videoFrames", true.into()),
            ("preview.backend", "web".into()),
            ("files.confirmTrash", false.into()),
            ("files.permanentDeleteConfirm", true.into()),
            ("search.resultLimit", 300.into()),
            ("advanced.logRetentionDays", 7.into()),
            ("advanced.crashHelper", true.into()),
        ];
        let mut values = BTreeMap::new();
        for (key, value) in table {
            values.insert(key.to_string(), value);
        }
        Self { values }
    }

    /// 按 key 取值；未知 key 返回 `None`（旧线同样只认表内的 24 个键）。
    pub fn get(&self, key: &str) -> Option<&SettingsValue> {
        self.values.get(key)
    }

    /// 写一项。未知 key 允许写入：前向兼容比"严格白名单"更重要，坏值由调用方夹紧。
    pub fn set(&mut self, key: &str, value: SettingsValue) {
        self.values.insert(key.to_string(), value);
    }

    /// 键数量，self-test 用它断言"24 项默认值没漏"。
    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// 供 `state` 探针直接返回的结构（旧线的 `SettingsStore.snapshot()`）。
    pub fn snapshot(&self) -> &BTreeMap<String, SettingsValue> {
        &self.values
    }

    // ---- M0 实际用到的类型化 getter ----

    pub fn mica(&self) -> bool {
        self.get("appearance.mica")
            .and_then(SettingsValue::as_bool)
            .unwrap_or(true)
    }

    pub fn view_mode(&self) -> &str {
        self.get("view.mode")
            .and_then(SettingsValue::as_str)
            .unwrap_or("details")
    }

    pub fn show_hidden(&self) -> bool {
        self.get("view.showHidden")
            .and_then(SettingsValue::as_bool)
            .unwrap_or(false)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::defaults()
    }
}
