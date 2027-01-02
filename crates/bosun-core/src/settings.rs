//! `settings.json` 的结构体表示 + M5a 的设置定义表。
//!
//! **兼容性是硬约束**（plan-rust-rewrite §0.2）：旧文件是**扁平点号键**的 JSON 对象，
//! 例如 `{"appearance.mica": true, "view.mode": "details", ...}`，由 C++ 的
//! `SettingsStore::save()` 按 key 直插 QJsonObject 写出。所以这里不能改成嵌套对象，
//! 否则升级到 v1.0.0-alpha 就会丢掉用户 24 项设置。
//!
//! 这里同时是**设置的唯一真相表**（`SETTING_DEFS`）：分类、控件类型、取值范围、
//! 是否真的接上了生效点，全在这一处定义。设置窗口只负责按这张表画控件，
//! 探针与自检也只按这张表断言——三处各写一份范围迟早会互相漂移。
//!
//! 类型化 getter 不认识的键不会被丢弃（`set` 允许未知键，前向兼容优先），
//! 但 UI 的写入口 `set_clamped` 只认表内各项：写错键名应该是错误，而不是静默存进去。

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// 一个设置值。旧线只有 bool/int/double/string 四种，这里用 JSON 值原样承载。
pub type SettingsValue = serde_json::Value;

pub const DEFAULT_SEARCH_LIMIT: u32 = 200;
pub const MAX_SEARCH_LIMIT: u32 = 2000;

/// 设置分类。左栏顺序由设置窗口决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingPage {
    Appearance,
    View,
    Scroll,
    Sidebar,
    Files,
    Search,
    Downloads,
    Updates,
    Advanced,
}

impl SettingPage {
    /// 左栏从上到下的顺序。设置窗口与探针的 `settingsPage` 都按它枚举。
    pub const ALL: [Self; 9] = [
        Self::Appearance,
        Self::View,
        Self::Scroll,
        Self::Sidebar,
        Self::Files,
        Self::Search,
        Self::Downloads,
        Self::Updates,
        Self::Advanced,
    ];

    /// 探针/state 用的机器名（也是 `page` 命令的入参）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::View => "view",
            Self::Scroll => "scroll",
            Self::Sidebar => "sidebar",
            Self::Files => "files",
            Self::Search => "search",
            Self::Downloads => "downloads",
            Self::Updates => "updates",
            Self::Advanced => "advanced",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "外观",
            Self::View => "视图",
            Self::Scroll => "滚动",
            Self::Sidebar => "侧栏",
            Self::Files => "文件操作",
            Self::Search => "搜索",
            Self::Downloads => "下载",
            Self::Updates => "更新",
            Self::Advanced => "高级",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "窗口背景与面板通透度",
            Self::View => "文件列表、布局与滚动",
            Self::Scroll => "滚轮与动画手感",
            Self::Sidebar => "侧栏宽度与目录树行为",
            Self::Files => "删除、确认与哈希校验",
            Self::Search => "Everything 全局与目录搜索",
            Self::Downloads => "下载链接与剪贴板隐私",
            Self::Updates => "版本通道与检查频率",
            Self::Advanced => "管理和重置设置",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "appearance" | "外观" => Some(Self::Appearance),
            "view" | "视图" => Some(Self::View),
            "scroll" | "滚动" => Some(Self::Scroll),
            // 侧栏与预览：旧任务书里也叫 sidebar / preview 两个词，两个都收。
            "sidebar" | "preview" | "侧栏" | "侧栏与预览" => Some(Self::Sidebar),
            "files" | "文件操作" => Some(Self::Files),
            "search" | "搜索" => Some(Self::Search),
            "downloads" | "下载" => Some(Self::Downloads),
            "updates" | "更新" => Some(Self::Updates),
            "advanced" | "高级" => Some(Self::Advanced),
            _ => None,
        }
    }
}

/// 控件类型与对应的落盘值。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingKind {
    Bool,
    /// 可选语言由 UI 构建时的词典决定，核心层仅校验标签格式。
    Language,
    Color { default: &'static str },
    /// min..max 闭区间，step 是步进粒度，decimals=0 时按整数存（旧文件里是 int）。
    Number {
        min: f64,
        max: f64,
        step: f64,
        decimals: u8,
        unit: &'static str,
    },
    /// options 是落盘值，labels 是界面显示名（长度必须与 options 相同）。
    Choice {
        options: &'static [&'static str],
        labels: &'static [&'static str],
    },
    MultiChoice { options: &'static [&'static str] },
}

/// 一项设置的定义。
pub struct SettingDef {
    pub key: &'static str,
    pub page: SettingPage,
    pub label: &'static str,
    pub hint: &'static str,
    pub kind: SettingKind,
    /// M5a 是否**真的接上了生效点**。false = 只保存取值，设置窗口会标「占位」，
    /// 汇报里也必须如实列为未生效项——不能让"能改"看起来像"已生效"。
    pub applied: bool,
    /// 关掉该项时的红字风险提示（空串 = 没有这一行）。
    pub risk_when_off: &'static str,
}

macro_rules! num {
    ($min:expr, $max:expr, $step:expr, $dec:expr, $unit:expr) => {
        SettingKind::Number {
            min: $min,
            max: $max,
            step: $step,
            decimals: $dec,
            unit: $unit,
        }
    };
}

const VIEW_MODE_OPTIONS: &[&str] = &["details", "icons", "columns", "combined"];
const VIEW_MODE_LABELS: &[&str] = &["详细信息", "图标", "手风琴分栏", "综合视图"];
const PREVIEW_OPTIONS: &[&str] = &["web", "native"];
const PREVIEW_LABELS: &[&str] = &["WebView2（默认）", "原生（回退）"];

pub const ADDRESS_NAVIGATE: &str = "files.addressNavigateKey";
pub const ADDRESS_OPEN: &str = "files.addressOpenKey";
pub const ADDRESS_PREVIEW: &str = "files.addressPreviewKey";
const ADDRESS_KEYS: [&str; 3] = [ADDRESS_NAVIGATE, ADDRESS_OPEN, ADDRESS_PREVIEW];
const ADDRESS_DEFAULTS: [&str; 3] = ["enter", "shift+enter", "ctrl+enter"];
const ADDRESS_CHOICES: SettingKind = SettingKind::Choice {
    options: &["enter", "shift+enter", "ctrl+enter", "alt+enter", "ctrl+shift+enter", "ctrl+alt+enter", "shift+alt+enter", "ctrl+shift+alt+enter"],
    labels: &["Enter", "Shift + Enter", "Ctrl + Enter", "Alt + Enter", "Ctrl + Shift + Enter", "Ctrl + Alt + Enter", "Shift + Alt + Enter", "Ctrl + Shift + Alt + Enter"],
};

pub const ITEM_MENU_PINS: &str = "files.itemMenuPins";
pub const BACKGROUND_MENU_PINS: &str = "files.backgroundMenuPins";
pub const DRIVE_MENU_PINS: &str = "files.driveMenuPins";
pub const THIS_PC_MENU_PINS: &str = "files.thisPcMenuPins";

const MENU_PIN_HINT: &str = "选中的命令显示在顶部；取消固定后，命令仍在菜单列表里。";

pub struct BackdropProfile {
    pub strength: &'static str,
    pub wallpaper_tint: &'static str,
    pub panel_opacity_offset: &'static str,
    pub brightness: Option<&'static str>,
}

impl BackdropProfile {
    pub fn contains(&self, key: &str) -> bool {
        [self.strength, self.wallpaper_tint, self.panel_opacity_offset].contains(&key)
            || self.brightness == Some(key)
    }
}

pub const DROP_SAME_VOLUME: &str = "files.dropSameVolume";
pub const DROP_CROSS_VOLUME: &str = "files.dropCrossVolume";
pub const HASH_AUTO_LIMIT: &str = "files.hashAutoLimitMB";
pub const HASH_CONCURRENCY: &str = "files.hashConcurrency";
pub const MOTION_PACE: &str = "appearance.motionPace";
pub const WORKSPACE_LAYOUT: &str = "appearance.workspaceLayout";
pub const MICA_MENU_FOCUS: &str = "appearance.micaMenuFocus";
pub const MICA_MENU_SHADOW: &str = "appearance.micaMenuShadow";
pub const GLOW_PRIMARY: &str = "appearance.glowPrimary";
pub const GLOW_SECONDARY: &str = "appearance.glowSecondary";
const SKY: &str = "#52B9FF";
const OCEAN: &str = "#416CF5";

pub fn parse_rgb(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

pub const MICA_PROFILE: BackdropProfile = BackdropProfile {
    strength: "appearance.micaStrength",
    wallpaper_tint: "appearance.micaWallpaperTint",
    panel_opacity_offset: "appearance.micaPanelOpacityOffset",
    brightness: None,
};

pub const ACRYLIC_PROFILE: BackdropProfile = BackdropProfile {
    strength: "appearance.acrylicStrength",
    wallpaper_tint: "appearance.acrylicWallpaperTint",
    panel_opacity_offset: "appearance.acrylicPanelOpacityOffset",
    brightness: Some(ACRYLIC_BRIGHTNESS),
};

const MICA_LIGHT_PROFILE: BackdropProfile = BackdropProfile {
    strength: "appearance.micaLightStrength",
    wallpaper_tint: "appearance.micaLightWallpaperTint",
    panel_opacity_offset: "appearance.micaLightPanelOpacityOffset",
    brightness: None,
};

const ACRYLIC_LIGHT_PROFILE: BackdropProfile = BackdropProfile {
    strength: "appearance.acrylicLightStrength",
    wallpaper_tint: "appearance.acrylicLightWallpaperTint",
    panel_opacity_offset: "appearance.acrylicLightPanelOpacityOffset",
    brightness: Some(ACRYLIC_LIGHT_BRIGHTNESS),
};

const ACRYLIC_BRIGHTNESS: &str = "appearance.acrylicBrightness";
const ACRYLIC_LIGHT_BRIGHTNESS: &str = "appearance.acrylicLightBrightness";

pub fn backdrop_profile(mica: bool, dark: bool) -> &'static BackdropProfile {
    match (mica, dark) {
        (true, true) => &MICA_PROFILE,
        (true, false) => &MICA_LIGHT_PROFILE,
        (false, true) => &ACRYLIC_PROFILE,
        (false, false) => &ACRYLIC_LIGHT_PROFILE,
    }
}

pub fn is_backdrop_parameter(key: &str) -> bool {
    [MICA_PROFILE, ACRYLIC_PROFILE, MICA_LIGHT_PROFILE, ACRYLIC_LIGHT_PROFILE]
        .iter().any(|profile| profile.contains(key))
}

const MICA_STRENGTH: SettingDef = SettingDef {
    key: MICA_PROFILE.strength,
    page: SettingPage::Appearance,
    label: "云母强度",
    hint: "数值越高，透出的系统云母越明显。",
    kind: num!(0.0, 100.0, 1.0, 0, "%"),
    applied: true,
    risk_when_off: "",
};

const ACRYLIC_STRENGTH: SettingDef = SettingDef {
    key: ACRYLIC_PROFILE.strength,
    label: "亚克力强度",
    hint: "数值越高，越容易看见亚克力模糊后的背景。",
    ..MICA_STRENGTH
};

const ACRYLIC_BRIGHTNESS_DEF: SettingDef = SettingDef {
    key: ACRYLIC_BRIGHTNESS,
    label: "亚克力亮度",
    hint: "调节亚克力底色的明暗，50% 使用原来的色调。",
    ..ACRYLIC_STRENGTH
};

const SETTING_MICA_WALLPAPER_TINT: SettingDef = SettingDef {
    key: MICA_PROFILE.wallpaper_tint,
    page: SettingPage::Appearance,
    label: "面板透明度跟随壁纸",
    hint: "按壁纸亮度调整面板的基准不透明度；关闭后以 50% 为基准。",
    kind: SettingKind::Bool,
    applied: true,
    risk_when_off: "",
};

const SETTING_MICA_PANEL_OPACITY_OFFSET: SettingDef = SettingDef {
    key: MICA_PROFILE.panel_opacity_offset,
    page: SettingPage::Appearance,
    label: "面板不透明度偏移",
    hint: "在基准值上增减百分点；正值加深面板底色，负值让面板更通透。",
    kind: num!(-50.0, 50.0, 1.0, 0, " 个百分点"),
    applied: true,
    risk_when_off: "",
};

pub const UPDATE_AUTO: &str = "updates.autoCheck";
pub const UPDATE_CHANNEL: &str = "updates.channel";
/// 崩溃看门狗开关（默认开）：关闭后主进程不启动看门狗，也不安装崩溃落盘 hook。
pub const CRASH_HELPER: &str = "advanced.crashHelper";
/// 滚动日志与崩溃报告的保留天数（1–30，默认 7）。
pub const LOG_RETENTION_DAYS: &str = "advanced.logRetentionDays";

pub const LEFT_TOOL_PANES: &str = "sidebar.toolPanes";

/// 设置定义表（顺序即写入顺序，与旧线 `definitions()` 一致）。
pub const DOWNLOAD_CLIPBOARD_MODE: &str = "downloads.clipboardMode";

pub const DOWNLOAD_BROWSER_PROMPTS: &str = "downloads.browserPrompts";

/// 单个下载任务使用的最大并行连接数（1–8，默认 4）；服务器不支持 Range 时自动回退单连接。
pub const DOWNLOAD_CONNECTIONS: &str = "downloads.connections";

pub const LANGUAGE: &str = "appearance.language";
/// `appearance.language` 的哨兵值：跟随 Windows 当前用户默认 locale。
pub const LANGUAGE_SYSTEM: &str = "system";

pub const SETTING_DEFS: [SettingDef; 67] = [
    SettingDef {
        key: LANGUAGE,
        page: SettingPage::Appearance,
        label: "界面语言",
        hint: "应用于所有跟随全局设置的工作区。",
        kind: SettingKind::Language,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "appearance.theme",
        page: SettingPage::Appearance,
        label: "主题",
        hint: "切换主窗口、预览和编辑器的配色。",
        kind: SettingKind::Choice {
            options: &["system", "light", "dark"],
            labels: &["跟随系统", "浅色", "深色"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: MOTION_PACE,
        page: SettingPage::Appearance,
        label: "动画节奏",
        hint: "调整窗口、窗格和浮层过渡的速度，也可以关闭动画。",
        kind: SettingKind::Choice {
            options: &["off", "fast", "balanced", "relaxed"],
            labels: &["关闭", "迅捷", "轻快", "舒缓"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: WORKSPACE_LAYOUT,
        page: SettingPage::Appearance,
        label: "标题栏工作区布局",
        hint: "选择工作区下拉选择器，或在标题栏显示最近使用的工作区标签。",
        kind: SettingKind::Choice {
            options: &["picker", "tabs"],
            labels: &["下拉选择器", "最近工作区标签"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "appearance.mica",
        page: SettingPage::Appearance,
        label: "启用背景材质",
        hint: "关闭后使用不透明纯色，保留下方的材质选择。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "appearance.backdrop",
        page: SettingPage::Appearance,
        label: "背景材质",
        hint: "云母和亚克力由 Windows 合成。柔光由 Bosun 自绘，系统材质不可用时也会自动使用。",
        kind: SettingKind::Choice {
            options: &["acrylic", "mica", "glow"],
            labels: &["亚克力", "云母 (Mica)", "柔光（自绘）"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: MICA_MENU_FOCUS,
        page: SettingPage::Appearance,
        label: "浮窗材质",
        hint: "适用于右键菜单和哈希值浮窗。相反材质会互换云母与亚克力；焦点模式会临时激活浮窗。柔光始终跟随主窗口。",
        kind: SettingKind::Choice {
            options: &["window", "opposite", "menu", "off"],
            labels: &["同时启用材质", "使用相反材质", "焦点启用材质", "不使用材质"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: MICA_MENU_SHADOW,
        page: SettingPage::Appearance,
        label: "右键菜单使用系统阴影",
        hint: "关闭时使用较柔和的 Bosun 阴影，开启时使用 Windows 系统阴影。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: GLOW_PRIMARY,
        page: SettingPage::Appearance,
        label: "柔光主色",
        hint: "左上和底部的光晕。选择色块或输入 #RRGGBB。",
        kind: SettingKind::Color { default: SKY },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: GLOW_SECONDARY,
        page: SettingPage::Appearance,
        label: "柔光辅色",
        hint: "右侧和左下的光晕。深浅主题会自动调整亮度。",
        kind: SettingKind::Color { default: OCEAN },
        applied: true,
        risk_when_off: "",
    },
    MICA_STRENGTH,
    ACRYLIC_STRENGTH,
    SettingDef { key: MICA_LIGHT_PROFILE.strength, ..MICA_STRENGTH },
    SettingDef { key: ACRYLIC_LIGHT_PROFILE.strength, ..ACRYLIC_STRENGTH },
    ACRYLIC_BRIGHTNESS_DEF,
    SettingDef { key: ACRYLIC_LIGHT_BRIGHTNESS, ..ACRYLIC_BRIGHTNESS_DEF },
    SETTING_MICA_WALLPAPER_TINT,
    SETTING_MICA_PANEL_OPACITY_OFFSET,
    SettingDef {
        key: ACRYLIC_PROFILE.wallpaper_tint,
        ..SETTING_MICA_WALLPAPER_TINT
    },
    SettingDef {
        key: ACRYLIC_PROFILE.panel_opacity_offset,
        ..SETTING_MICA_PANEL_OPACITY_OFFSET
    },
    SettingDef { key: MICA_LIGHT_PROFILE.wallpaper_tint, ..SETTING_MICA_WALLPAPER_TINT },
    SettingDef { key: MICA_LIGHT_PROFILE.panel_opacity_offset, ..SETTING_MICA_PANEL_OPACITY_OFFSET },
    SettingDef { key: ACRYLIC_LIGHT_PROFILE.wallpaper_tint, ..SETTING_MICA_WALLPAPER_TINT },
    SettingDef { key: ACRYLIC_LIGHT_PROFILE.panel_opacity_offset, ..SETTING_MICA_PANEL_OPACITY_OFFSET },
    SettingDef {
        key: "view.folderSizes",
        page: SettingPage::View,
        label: "文件夹大小",
        hint: "自动统计仅适用于本地固定磁盘；网络和移动设备仅展示缓存。",
        kind: SettingKind::Choice {
            options: &["off", "cache", "visible", "all"],
            labels: &["关闭", "仅缓存", "可见时计算", "当前目录全部"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "view.mode",
        page: SettingPage::View,
        label: "当前视图",
        hint: "作用到当前活动窗格；新切分的窗格从这里继承。",
        kind: SettingKind::Choice {
            options: VIEW_MODE_OPTIONS,
            labels: VIEW_MODE_LABELS,
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "view.zoomLevel",
        page: SettingPage::View,
        label: "缩放档",
        hint: "−1 为列表，0–5 为网格大小，−2 为双栏（Ctrl+滚轮也能改）。",
        kind: num!(-2.0, 5.0, 1.0, 0, ""),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "view.thisPcMode",
        page: SettingPage::View,
        label: "此电脑布局",
        hint: "只作用于此电脑的中央内容页，也可以用 Ctrl+滚轮切换。",
        kind: SettingKind::Choice {
            options: &["details", "tiles", "icons"],
            labels: &["详细信息", "平铺网格", "大图标"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "view.rememberZoomPerFolder",
        page: SettingPage::View,
        label: "按文件夹记住缩放",
        hint: "重新打开文件夹时恢复上次的视图和缩放档。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "view.showHidden",
        page: SettingPage::View,
        label: "显示隐藏文件",
        hint: "全局开关，对所有窗格立即生效。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "view.foldersFirst",
        page: SettingPage::View,
        label: "文件夹排在前面",
        hint: "排序时文件夹永远在前，不随名称顺序沉底。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.smooth",
        page: SettingPage::Scroll,
        label: "平滑滚动",
        hint: "关闭后滚轮一格直接落位，不做动画。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.wheelStep",
        page: SettingPage::Scroll,
        label: "滚轮单格位移",
        hint: "一格 = 120 × 该值像素；0.7 即 84px。",
        kind: num!(0.3, 2.0, 0.05, 2, ""),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.adaptive",
        page: SettingPage::Scroll,
        label: "速度自适应",
        hint: "快速连滚时缩短动画、加大步长，慢慢滚时更细腻。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.speedLow",
        page: SettingPage::Scroll,
        label: "慢速区间上限",
        hint: "像素/毫秒，低于此速度按最长动画时间滚动。",
        kind: num!(0.1, 2.0, 0.1, 1, "px/ms"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.speedHigh",
        page: SettingPage::Scroll,
        label: "快速区间下限",
        hint: "像素/毫秒，高于此速度按最短动画时间滚动。",
        kind: num!(1.0, 6.0, 0.1, 1, "px/ms"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.durationSlow",
        page: SettingPage::Scroll,
        label: "慢速动画时长",
        hint: "毫秒。",
        kind: num!(60.0, 600.0, 10.0, 0, "ms"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.durationFast",
        page: SettingPage::Scroll,
        label: "快速动画时长",
        hint: "毫秒。",
        kind: num!(30.0, 400.0, 10.0, 0, "ms"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.idleOpacity",
        page: SettingPage::Scroll,
        label: "滚动条静置透明度",
        hint: "停在原处时滚动条的可见程度。",
        kind: num!(0.1, 1.0, 0.05, 2, ""),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "scroll.fadeDelay",
        page: SettingPage::Scroll,
        label: "静置回落延迟",
        hint: "毫秒，滚完多久后滚动条开始变淡。",
        kind: num!(300.0, 3000.0, 100.0, 0, "ms"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "sidebar.width",
        page: SettingPage::Sidebar,
        label: "侧栏宽度",
        hint: "立即改左栏宽度；会话里记住的是同一份宽度。",
        kind: num!(180.0, 480.0, 4.0, 0, "DIP"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "sidebar.followActiveFolder",
        page: SettingPage::Sidebar,
        label: "目录树跟随活动文件夹",
        hint: "切换标签页或进入其他文件夹时，在目录树展开并定位。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "sidebar.pinDrives",
        page: SettingPage::Sidebar,
        label: "在目录树顶部固定驱动器",
        hint: "滚动目录树时，盘符仍显示在上方。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: LEFT_TOOL_PANES,
        page: SettingPage::Sidebar,
        label: "左栏工具列表",
        hint: "选择在哪些左侧窗格的底部显示工具列表。",
        kind: SettingKind::MultiChoice { options: &["tree", "quickaccess", "thispc"] },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "preview.videoFrames",
        page: SettingPage::Sidebar,
        label: "视频帧预览",
        hint: "用 ffmpeg 抽一帧当缩略图。M4 接预览后生效；本轮只保存取值。",
        kind: SettingKind::Bool,
        applied: false,
        risk_when_off: "",
    },
    SettingDef {
        key: "preview.backend",
        page: SettingPage::Sidebar,
        label: "预览后端",
        hint: "默认 WebView2，可切回原生工具栈。M4 接预览后生效；本轮只保存取值。",
        kind: SettingKind::Choice {
            options: PREVIEW_OPTIONS,
            labels: PREVIEW_LABELS,
        },
        applied: false,
        risk_when_off: "",
    },
    SettingDef {
        key: DROP_SAME_VOLUME,
        page: SettingPage::Files,
        label: "同盘拖放",
        hint: "选择同一磁盘上的默认操作。拖拽时按住 Shift 切换为另一项操作。",
        kind: SettingKind::Choice { options: &["copy", "move"], labels: &["复制", "移动"] },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: DROP_CROSS_VOLUME,
        page: SettingPage::Files,
        label: "跨盘拖放",
        hint: "选择跨磁盘或网络共享时的默认操作。拖拽时按住 Shift 切换为另一项操作。",
        kind: SettingKind::Choice { options: &["copy", "move"], labels: &["复制", "移动"] },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "files.confirmTrash",
        page: SettingPage::Files,
        label: "删除到回收站时二次确认",
        hint: "默认关闭：回收站可还原，多一次确认会打断操作。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "files.permanentDeleteConfirm",
        page: SettingPage::Files,
        label: "永久删除时二次确认",
        hint: "Shift+Delete 不经过回收站，建议保持开启。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "永久删除不可撤销：关闭确认后，文件会被直接删除，无法从回收站恢复。",
    },
    SettingDef {
        key: ADDRESS_NAVIGATE,
        page: SettingPage::Files,
        label: "地址栏：进入文件所在目录",
        hint: "编辑地址时生效。选择已分配的组合键会交换两项的按键。",
        kind: ADDRESS_CHOICES,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: ADDRESS_OPEN,
        page: SettingPage::Files,
        label: "地址栏：用默认应用打开文件",
        hint: "编辑地址时生效。选择已分配的组合键会交换两项的按键。",
        kind: ADDRESS_CHOICES,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: ADDRESS_PREVIEW,
        page: SettingPage::Files,
        label: "地址栏：在 Bosun 中预览文件",
        hint: "编辑地址时生效。选择已分配的组合键会交换两项的按键。",
        kind: ADDRESS_CHOICES,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: ITEM_MENU_PINS,
        page: SettingPage::Files,
        label: "文件和文件夹",
        hint: MENU_PIN_HINT,
        kind: SettingKind::MultiChoice {
            options: &["cut", "copy", "paste", "rename", "share", "delete", "open", "path", "properties"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: BACKGROUND_MENU_PINS,
        page: SettingPage::Files,
        label: "文件夹空白处",
        hint: MENU_PIN_HINT,
        kind: SettingKind::MultiChoice {
            options: &["paste", "newFolder", "refresh", "selectAll", "path"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: DRIVE_MENU_PINS,
        page: SettingPage::Files,
        label: "驱动器",
        hint: "只显示当前驱动器适用的命令；未固定的命令仍在菜单列表里。",
        kind: SettingKind::MultiChoice {
            options: &[
                "copy", "paste", "rename", "open", "openTab", "openWindow",
                "bitLocker", "format", "eject", "disconnect", "pinQuick", "pinStart", "properties",
            ],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: THIS_PC_MENU_PINS,
        page: SettingPage::Files,
        label: "「此电脑」空白处",
        hint: MENU_PIN_HINT,
        kind: SettingKind::MultiChoice { options: &["refresh", "mapNetworkDrive"] },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: "search.resultLimit",
        page: SettingPage::Search,
        label: "搜索结果上限",
        hint: "限制全局搜索和目录内 everything:// 搜索返回的条数。",
        kind: num!(50.0, MAX_SEARCH_LIMIT as f64, 50.0, 0, " 条"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: LOG_RETENTION_DAYS,
        page: SettingPage::Advanced,
        label: "日志保留天数",
        hint: "超过天数的滚动日志与崩溃报告在启动/看门狗写入时清理；单份日志 512 KiB，自动轮转并最多保留 3 个备份。",
        kind: num!(1.0, 30.0, 1.0, 0, "天"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: DOWNLOAD_CLIPBOARD_MODE,
        page: SettingPage::Downloads,
        label: "监听剪贴板下载链接",
        hint: "仅读取新复制的单个 HTTP(S) 纯文本链接（单行、≤8 KiB），不记录原文与历史。询问后下载：确认才入队；自动加入下载：不弹确认，直接进入下载队列（3 秒全局冷却，同链接短时去重）。默认关闭。",
        kind: SettingKind::Choice {
            options: &["off", "prompt", "queue"],
            labels: &["关闭", "询问后下载", "自动加入下载"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: DOWNLOAD_BROWSER_PROMPTS,
        page: SettingPage::Downloads,
        label: "接收浏览器发送的链接",
        hint: "安装并注册 Bosun 浏览器扩展后，可从链接右键菜单发送。每次都需要确认。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: DOWNLOAD_CONNECTIONS,
        page: SettingPage::Downloads,
        label: "并行连接数",
        hint: "单个下载任务最多使用的连接数（1–8）。默认 4；服务器不支持分段或文件较小时自动回退单连接。",
        kind: num!(1.0, 8.0, 1.0, 0, " 个"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: UPDATE_AUTO,
        page: SettingPage::Updates,
        label: "自动检查更新",
        hint: "后台检查新版本，主窗口回到前台时显示更新提醒。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: UPDATE_CHANNEL,
        page: SettingPage::Updates,
        label: "更新通道",
        hint: "切回稳定通道不会降级，Bosun 会等待更新的稳定版本。",
        kind: SettingKind::Choice {
            options: &["stable", "preview"],
            labels: &["稳定版", "预览版"],
        },
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: CRASH_HELPER,
        page: SettingPage::Advanced,
        label: "崩溃看门狗",
        hint: "程序异常退出时记录崩溃报告并弹原生对话框（重启/打开日志/退出）；关闭后不启动看门狗。自检、--no-crash-helper 与 --path/--debug-pipe/--session-dir 隔离模式本来就不启动。",
        kind: SettingKind::Bool,
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: HASH_AUTO_LIMIT,
        page: SettingPage::Files,
        label: "自动计算哈希的大小上限",
        hint: "单选文件小于此值时自动计算全部哈希；更大的文件需要点开状态栏的哈希面板才计算。0 表示从不自动计算。",
        kind: num!(0.0, 8192.0, 64.0, 0, " MB"),
        applied: true,
        risk_when_off: "",
    },
    SettingDef {
        key: HASH_CONCURRENCY,
        page: SettingPage::Files,
        label: "哈希计算并发数",
        hint: "同时计算的算法数量（1–7）。默认 4；并行度越高，后台 CPU 占用越明显。",
        kind: num!(1.0, 7.0, 1.0, 0, " 个"),
        applied: true,
        risk_when_off: "",
    },
];

/// 按键取定义；不在表内的键返回 None。
pub fn definition(key: &str) -> Option<&'static SettingDef> {
    SETTING_DEFS.iter().find(|def| def.key == key)
}

/// 某一分类的全部设置项（设置窗口按它逐行画）。
pub fn definitions_of(page: SettingPage) -> impl Iterator<Item = &'static SettingDef> {
    SETTING_DEFS.iter().filter(move |def| def.page == page)
}

/// 步进吸附 + 夹紧 + 按 decimals 决定存的 JSON 类型。
///
/// 为什么要吸附而不是只夹紧：界面上给的是步进按钮，落盘值必须正好落在步进格上，
/// 否则"点一下 0.70 → 0.75 → 0.800000000011"这种浮点尾巴会写进用户文件。
pub fn snap_number(raw: f64, min: f64, max: f64, step: f64, decimals: u8) -> SettingsValue {
    let step = if step > 0.0 { step } else { 1.0 };
    let low = min.min(max);
    let high = max.max(min);
    let snapped = if raw.is_finite() { raw.clamp(low, high) } else { low };
    let steps = ((snapped - low) / step).round();
    let value = (low + steps * step).clamp(low, high);
    if decimals == 0 {
        SettingsValue::from(value.round() as i64)
    } else {
        let factor = 10f64.powi(decimals as i32);
        SettingsValue::from((value * factor).round() / factor)
    }
}

/// 把一个外来值校正成该设置项的合法值；类型不对时返回原因（不静默改成默认值）。
fn coerce(def: &SettingDef, value: &SettingsValue) -> Result<SettingsValue, String> {
    match def.kind {
        SettingKind::Language => {
            let tag = value.as_str().map(str::trim).unwrap_or("");
            if tag.eq_ignore_ascii_case(LANGUAGE_SYSTEM) {
                Ok(SettingsValue::from(LANGUAGE_SYSTEM))
            } else if !tag.is_empty()
                && tag.split('-').all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            {
                Ok(SettingsValue::from(tag))
            } else {
                Err("无效的语言标签".to_owned())
            }
        }
        SettingKind::Color { .. } => value.as_str().and_then(parse_rgb)
            .map(|color| format!("#{color:06X}").into())
            .ok_or_else(|| "请输入六位十六进制颜色，例如 #52B9FF".to_owned()),
        SettingKind::Bool => match value {
            SettingsValue::Bool(flag) => Ok(SettingsValue::Bool(*flag)),
            SettingsValue::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "on" | "yes" => Ok(SettingsValue::Bool(true)),
                "false" | "0" | "off" | "no" => Ok(SettingsValue::Bool(false)),
                other => Err(format!("{} 需要布尔值，收到 {other:?}", def.key)),
            },
            other => Err(format!("{} 需要布尔值，收到 {other}", def.key)),
        },
        SettingKind::Number {
            min,
            max,
            step,
            decimals,
            ..
        } => {
            let raw = match value {
                SettingsValue::Number(number) => number.as_f64(),
                SettingsValue::String(text) => text.trim().parse::<f64>().ok(),
                SettingsValue::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
                _ => None,
            }
            .ok_or_else(|| format!("{} 需要数值，收到 {value}", def.key))?;
            if !raw.is_finite() {
                return Err(format!("{} 需要有限数值，收到 {raw}", def.key));
            }
            Ok(snap_number(raw, min, max, step, decimals))
        }
        SettingKind::Choice { options, .. } => {
            let text = value
                .as_str()
                .ok_or_else(|| format!("{} 需要字符串，收到 {value}", def.key))?
                .trim();
            options
                .iter()
                .find(|option| option.eq_ignore_ascii_case(text))
                .map(|option| SettingsValue::String((*option).to_string()))
                .ok_or_else(|| {
                    format!(
                        "{} 只接受 {}，收到 {text:?}",
                        def.key,
                        options.join(" / ")
                    )
                })
        }
        SettingKind::MultiChoice { options } => {
            let items = value.as_array().ok_or_else(|| format!("{} 需要选项数组", def.key))?;
            if items.iter().any(|item| !item.as_str().is_some_and(|key| options.contains(&key))) {
                return Err(format!("{} 包含未知选项", def.key));
            }
            Ok(SettingsValue::Array(options.iter().filter_map(|&key| {
                items.iter().any(|item| item.as_str() == Some(key)).then(|| key.into())
            }).collect()))
        }
    }
}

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
        let table: [(&str, SettingsValue); SETTING_DEFS.len()] = [
            ("appearance.mica", true.into()),
            // 旧版的开关虽叫 mica，实际使用 GPUI Blurred。升级不应改变既有外观。
            ("appearance.backdrop", "acrylic".into()),
            (MICA_MENU_FOCUS, "window".into()),
            (MICA_MENU_SHADOW, false.into()),
            (GLOW_PRIMARY, SKY.into()),
            (GLOW_SECONDARY, OCEAN.into()),
            (MICA_PROFILE.strength, 100.into()),
            (ACRYLIC_PROFILE.strength, 100.into()),
            (MICA_LIGHT_PROFILE.strength, 100.into()),
            (ACRYLIC_LIGHT_PROFILE.strength, 100.into()),
            (ACRYLIC_BRIGHTNESS, 35.into()),
            (ACRYLIC_LIGHT_BRIGHTNESS, 50.into()),
            ("appearance.theme", "system".into()),
            (LANGUAGE, LANGUAGE_SYSTEM.into()),
            (WORKSPACE_LAYOUT, "picker".into()),
            (MOTION_PACE, "balanced".into()),
            (MICA_PROFILE.wallpaper_tint, true.into()),
            (ACRYLIC_PROFILE.wallpaper_tint, true.into()),
            (MICA_PROFILE.panel_opacity_offset, 0.into()),
            (ACRYLIC_PROFILE.panel_opacity_offset, 0.into()),
            (MICA_LIGHT_PROFILE.wallpaper_tint, true.into()),
            (ACRYLIC_LIGHT_PROFILE.wallpaper_tint, true.into()),
            (MICA_LIGHT_PROFILE.panel_opacity_offset, 0.into()),
            (ACRYLIC_LIGHT_PROFILE.panel_opacity_offset, 0.into()),
            ("view.mode", "details".into()),
            ("view.folderSizes", "visible".into()),
            ("view.zoomLevel", (-1).into()),
            ("view.thisPcMode", "tiles".into()),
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
            ("sidebar.followActiveFolder", true.into()),
            ("sidebar.pinDrives", false.into()),
            (LEFT_TOOL_PANES, serde_json::json!(["quickaccess"])),
            ("preview.videoFrames", true.into()),
            ("preview.backend", "web".into()),
            (DROP_SAME_VOLUME, "move".into()),
            (DROP_CROSS_VOLUME, "copy".into()),
            ("files.confirmTrash", false.into()),
            ("files.permanentDeleteConfirm", true.into()),
            (HASH_AUTO_LIMIT, 512.into()),
            (HASH_CONCURRENCY, 4.into()),
            (ITEM_MENU_PINS, serde_json::json!(["cut", "copy", "paste", "rename", "share", "delete"])),
            (BACKGROUND_MENU_PINS, serde_json::json!(["paste", "newFolder", "refresh"])),
            (DRIVE_MENU_PINS, serde_json::json!(["copy", "paste", "rename"])),
            (THIS_PC_MENU_PINS, serde_json::json!([])),
            ("search.resultLimit", DEFAULT_SEARCH_LIMIT.into()),
            (LOG_RETENTION_DAYS, 7.into()),
            (CRASH_HELPER, true.into()),
            (DOWNLOAD_CLIPBOARD_MODE, "off".into()),
            (DOWNLOAD_BROWSER_PROMPTS, true.into()),
            (DOWNLOAD_CONNECTIONS, 4.into()),
            (UPDATE_AUTO, true.into()),
            (UPDATE_CHANNEL, "stable".into()),
            (ADDRESS_NAVIGATE, ADDRESS_DEFAULTS[0].into()),
            (ADDRESS_OPEN, ADDRESS_DEFAULTS[1].into()),
            (ADDRESS_PREVIEW, ADDRESS_DEFAULTS[2].into()),
        ];
        let mut values = BTreeMap::new();
        for (key, value) in table {
            values.insert(key.to_string(), value);
        }
        Self { values }
    }

    /// 按 key 取值；未知 key 返回 `None`。
    pub fn get(&self, key: &str) -> Option<&SettingsValue> {
        self.values.get(key)
    }

    /// 写一项。未知 key 允许写入：前向兼容比"严格白名单"更重要，坏值由调用方夹紧。
    pub fn set(&mut self, key: &str, value: SettingsValue) {
        self.values.insert(key.to_string(), value);
    }

    /// UI 与探针的唯一写入口：表内键 + 类型校验 + 步进吸附 + 夹紧。
    ///
    /// 返回**实际落盘的值**（钳制之后），调用方据此回报探针；写错键名是错误而不是静默成功。
    pub fn set_clamped(
        &mut self,
        key: &str,
        value: SettingsValue,
    ) -> Result<SettingsValue, String> {
        let def = definition(key).ok_or_else(|| format!("未知设置项：{key}"))?;
        let fixed = coerce(def, &value)?;
        if let Some(index) = ADDRESS_KEYS.iter().position(|candidate| *candidate == key) {
            if let Some(other) = ADDRESS_KEYS.into_iter().find(|other| *other != key && self.get(other) == Some(&fixed)) {
                let previous = self.get(key).cloned().unwrap_or_else(|| ADDRESS_DEFAULTS[index].into());
                self.values.insert(other.to_owned(), previous);
            }
        }
        self.values.insert(key.to_string(), fixed.clone());
        Ok(fixed)
    }

    /// 恢复默认：直接换掉整张表（未知键一并清掉）。
    pub fn reset_to_defaults(&mut self) {
        *self = Self::defaults();
    }

    /// 校正一份可能来自旧文件/手改文件的设置：缺项补默认、坏值夹到合法区间、未知键保留。
    ///
    /// 只改内存，不回写文件：读盘时悄悄重写用户文件会让人以为"自己改的值没了"。
    pub fn normalized(&self) -> Self {
        let mut out = Self::defaults();
        // 旧版的共用值给两套参数各作一次初值；已有的独立值优先。
        for profile in [MICA_PROFILE, ACRYLIC_PROFILE] {
            for (old, new) in [
                ("appearance.wallpaperTint", profile.wallpaper_tint),
                ("appearance.panelOpacityOffset", profile.panel_opacity_offset),
            ] {
                if let Some(value) = self.get(old) {
                    let _ = out.set_clamped(new, value.clone());
                }
            }
        }
        for (key, value) in &self.values {
            if matches!(key.as_str(), "appearance.wallpaperTint" | "appearance.panelOpacityOffset") {
                continue;
            }
            match definition(key) {
                Some(def) => {
                    if let Ok(fixed) = coerce(def, value) {
                        out.values.insert(key.clone(), fixed);
                    }
                }
                // 未知键原样保留：前向兼容（新版本写的键不该被旧版本抹掉）。
                None => {
                    out.values.insert(key.clone(), value.clone());
                }
            }
        }
        // 未拆分主题的文件沿用既有外观；已保存的浅色值不被覆盖。
        for (dark, light) in [(MICA_PROFILE, MICA_LIGHT_PROFILE), (ACRYLIC_PROFILE, ACRYLIC_LIGHT_PROFILE)] {
            for (old, new) in [
                (dark.strength, light.strength),
                (dark.wallpaper_tint, light.wallpaper_tint),
                (dark.panel_opacity_offset, light.panel_opacity_offset),
            ] {
                if self.get(new).is_none() {
                    let value = out.values[old].clone();
                    out.values.insert(new.to_string(), value);
                }
            }
        }
        let bindings = ADDRESS_KEYS.map(|key| out.text_value(key));
        if (0..bindings.len()).any(|index| bindings[..index].contains(&bindings[index])) {
            for (key, value) in ADDRESS_KEYS.into_iter().zip(ADDRESS_DEFAULTS) {
                out.values.insert(key.to_owned(), value.into());
            }
        }
        out
    }

    pub fn glow_colors(&self) -> [u32; 2] {
        [(GLOW_PRIMARY, SKY), (GLOW_SECONDARY, OCEAN)].map(|(key, default)| {
            self.get(key).and_then(SettingsValue::as_str).and_then(parse_rgb)
                .unwrap_or_else(|| parse_rgb(default).unwrap())
        })
    }

    pub fn backdrop_profile(&self, dark: bool) -> &'static BackdropProfile {
        backdrop_profile(self.get("appearance.backdrop").and_then(SettingsValue::as_str) == Some("mica"), dark)
    }

    /// 键数量，self-test 用它断言默认值完整。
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

    // ---- 类型化 getter（缺项时回落到定义表里的默认值） ----

    /// 取原始值：表里没有就去默认表里找。返回 owned 值是为了让 getter 不必
    /// 在"本结构"与"临时构造的默认表"之间共享借用。
    fn raw(&self, key: &str) -> Option<SettingsValue> {
        match self.get(key) {
            Some(value) => Some(value.clone()),
            None => Self::defaults().get(key).cloned(),
        }
    }

    pub fn bool_value(&self, key: &str) -> bool {
        self.raw(key)
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    }

    pub fn number_value(&self, key: &str) -> f64 {
        self.raw(key)
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0)
    }

    pub fn int_value(&self, key: &str) -> i64 {
        self.number_value(key).round() as i64
    }

    pub fn text_value(&self, key: &str) -> String {
        self.raw(key)
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default()
    }

    pub fn choices_value(&self, key: &str) -> Vec<String> {
        self.raw(key).and_then(|value| match value {
            SettingsValue::Array(items) => Some(items.into_iter()
                .filter_map(|item| item.as_str().map(str::to_owned)).collect()),
            _ => None,
        }).unwrap_or_default()
    }

    // ---- M0 起就在用的三个兼容 getter ----

    pub fn mica(&self) -> bool {
        self.bool_value("appearance.mica")
    }

    pub fn view_mode(&self) -> String {
        self.text_value("view.mode")
    }

    pub fn show_hidden(&self) -> bool {
        self.bool_value("view.showHidden")
    }

    // ---- 落盘 ----

    /// 读盘。文件不存在 / 解析失败都回落默认值（设置不是核心数据，坏文件不该让程序起不来）。
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(settings) => settings.normalized(),
                Err(err) => {
                    eprintln!("[settings] {} 解析失败：{err}", path.display());
                    Self::defaults()
                }
            },
            Err(_) => Self::defaults(),
        }
    }

    /// 写盘：先写临时文件再 rename，进程被强杀也不会留下半个 JSON。
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, text)?;
        std::fs::rename(&temp, path)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_default_follows_system_and_system_sentinel_is_valid() {
        let mut settings = Settings::defaults();
        assert_eq!(settings.text_value(LANGUAGE), LANGUAGE_SYSTEM);
        assert_eq!(
            settings.set_clamped(LANGUAGE, " SYSTEM ".into()).unwrap(),
            serde_json::json!(LANGUAGE_SYSTEM)
        );
        assert!(settings.set_clamped(LANGUAGE, "".into()).is_err());
    }

    #[test]
    fn definition_table_matches_defaults() {
        // 定义表与默认值表必须逐项对齐：少一项 UI 就画不出来，多一项就是死键。
        let defaults = Settings::defaults();
        assert_eq!(defaults.len(), SETTING_DEFS.len());
        for def in SETTING_DEFS.iter() {
            assert!(
                defaults.get(def.key).is_some(),
                "定义表里的 {} 没有默认值",
                def.key
            );
        }
        for page in SettingPage::ALL {
            let count = definitions_of(page).count();
            assert!(count > 0, "分类 {} 没有任何设置项", page.key());
        }
    }

    #[test]
    fn legacy_material_switch_preserves_acrylic_and_can_remain_disabled() {
        for enabled in [true, false] {
            let old: Settings = serde_json::from_value(serde_json::json!({
                "appearance.mica": enabled,
            })).unwrap();
            let mut settings = old.normalized();
            assert_eq!(settings.mica(), enabled);
            assert_eq!(settings.text_value("appearance.backdrop"), "acrylic");
            assert!(settings.set_clamped("appearance.backdrop", "unknown".into()).is_err());
            settings.set_clamped("appearance.backdrop", "Mica".into()).unwrap();
            assert_eq!(settings.text_value("appearance.backdrop"), "mica");
            assert_eq!(settings.mica(), enabled);
        }
    }

    #[test]
    fn assigning_an_address_shortcut_swaps_the_existing_binding() {
        let mut settings = Settings::defaults();
        settings.set_clamped(ADDRESS_PREVIEW, "enter".into()).unwrap();
        assert_eq!(settings.text_value(ADDRESS_PREVIEW), "enter");
        assert_eq!(settings.text_value(ADDRESS_NAVIGATE), "ctrl+enter");
        assert_eq!(settings.text_value(ADDRESS_OPEN), "shift+enter");
        assert_eq!(settings.normalized().text_value(ADDRESS_PREVIEW), "enter");
    }

    #[test]
    fn numbers_snap_to_step_and_clamp() {
        assert_eq!(snap_number(0.73, 0.3, 2.0, 0.05, 2), serde_json::json!(0.75));
        assert_eq!(snap_number(9.0, 180.0, 480.0, 4.0, 0), serde_json::json!(180));
        assert_eq!(snap_number(999.0, 180.0, 480.0, 4.0, 0), serde_json::json!(480));
        assert_eq!(snap_number(-9.0, -2.0, 5.0, 1.0, 0), serde_json::json!(-2));
        assert_eq!(snap_number(2.7, 1.0, 30.0, 1.0, 0), serde_json::json!(3));
    }

    #[test]
    fn bad_values_are_rejected_not_silently_defaulted() {
        let mut settings = Settings::defaults();
        assert!(settings.set_clamped("view.mode", "grid".into()).is_err());
        assert!(settings.set_clamped("view.showHidden", 3.into()).is_err());
        assert!(settings.set_clamped("no.such.key", true.into()).is_err());
        assert_eq!(
            settings.set_clamped("view.mode", "ICONS".into()).unwrap(),
            serde_json::json!("icons")
        );
        assert_eq!(
            settings.set_clamped("view.zoomLevel", 99.into()).unwrap(),
            serde_json::json!(5)
        );
    }

    #[test]
    fn clipboard_mode_offers_queue_but_defaults_to_off() {
        let mut settings = Settings::defaults();
        assert_eq!(settings.text_value(DOWNLOAD_CLIPBOARD_MODE), "off");
        for mode in ["prompt", "queue", "off"] {
            assert_eq!(
                settings
                    .set_clamped(DOWNLOAD_CLIPBOARD_MODE, mode.into())
                    .unwrap(),
                serde_json::json!(mode)
            );
        }
        assert_eq!(
            settings
                .set_clamped(DOWNLOAD_CLIPBOARD_MODE, "QUEUE".into())
                .unwrap(),
            serde_json::json!("queue")
        );
        assert!(settings
            .set_clamped(DOWNLOAD_CLIPBOARD_MODE, "auto".into())
            .is_err());
        let SettingKind::Choice { options, labels } =
            definition(DOWNLOAD_CLIPBOARD_MODE).unwrap().kind
        else {
            panic!("clipboard mode must be a choice");
        };
        assert_eq!(options, &["off", "prompt", "queue"][..]);
        assert_eq!(labels.len(), options.len());
    }
}
