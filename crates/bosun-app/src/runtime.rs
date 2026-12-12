//! 运行期状态：探针 `state` 命令的唯一数据源。
//!
//! 为什么要有它：窗口几何、DPI、Mica 生效值分散在 GPUI 与 DWM 两边，`state` 必须在
//! 同一时刻给出"同一份真相"。所有值都由主线程在窗口操作后写入，管道线程只读快照。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use serde_json::{json, Value};

use bosun_ui::PanelMetrics;

use crate::args::AppArgs;

/// `state.uiBackend`：探针用它断言"跑的是新线还是旧线"。
pub const UI_BACKEND: &str = "gpui";
/// 与 Cargo.toml 保持一致；旧线把版本号写进 state 供脚本断言。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 窗口的物理像素矩形（`GetWindowRect` 语义）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectPx {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 逻辑像素矩形（GPUI `window.bounds()` 语义）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectLogical {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

pub struct RuntimeState {
    data_dir: String,
    debug_pipe: Option<String>,
    mica_enabled: AtomicBool,
    /// f32 的位模式；用 AtomicU32 是因为它只被主线程写、管道线程读，不需要锁。
    dpi_scale_bits: AtomicU32,
    window_rect: Mutex<Option<RectPx>>,
    logical_rect: Mutex<Option<RectLogical>>,
    pane_count: AtomicUsize,
    panel: Mutex<Option<PanelMetrics>>,
    /// M3a：左右侧栏/下栏/窗格/页签的快照（`state.layoutSummary`）。
    layout_summary: Mutex<Option<Value>>,
    /// M3b：左栏三视图的快照（`state.leftView` / `navTree` / `drives` / `leftScroll`）。
    /// 单独存一份是为了让它们落在 state 的**顶层**（脚本按 state.leftView 断言）。
    left_state: Mutex<Option<Value>>,
    /// 最近一次 contextMenu query 的菜单项数（探针断言"菜单非空"）。
    context_menu_items: AtomicUsize,
    /// 最近一次 contextMenu invoke 的耗时（Shell 命令执行可能拉起对话框，单独计时）。
    last_invoke_ms: AtomicU64,
    /// M2b2：dropTargetProbe 的成功次数与最近一次落盘耗时。
    drop_probe_count: AtomicUsize,
    last_drop_ms: AtomicU64,
    /// footer toast 的快照（null = 当前没有 toast）。
    /// P1：toast 的超时是 2800ms，脚本只能靠 state.toast 断言「它真的没了」。
    toast: Mutex<Option<Value>>,
    /// P3：外壳语义与窗口观感的快照（`state.sidebar` / `widthReady` / `captionHover` /
    /// `surfaceAlpha` / `src`）。挂在顶层是为了让脚本按 state.sidebar 直接断言。
    shell_state: Mutex<Option<Value>>,
    /// P3：壁纸采样结果（亮度、解码路径、路径）。surfaceAlpha 从哪来必须有据可查，
    /// 否则 0.5 的默认值和"采样成功但恰好 0.5"分不开。
    wallpaper: Mutex<Option<Value>>,
    /// P3：8 DIP 缩放边框的窗口过程是否装上（false = 仍是 GPUI 的默认命中）。
    resize_border_installed: AtomicBool,
    /// P3：caption 悬停采样的轮询次数：为 0 说明 60ms 循环根本没跑起来。
    caption_polls: AtomicUsize,
    /// M5a：设置窗口与 24 项设置的快照（state.settingsOpen / settingsPage / settings）。
    /// 挂在顶层是因为脚本按 state.settingsPage 直接断言，与 M3b 的 leftView 同一条约定。
    settings_state: Mutex<Option<Value>>,
    /// M5a：面板通透度是否跟随壁纸（appearance.wallpaperTint 的**实际生效值**）。
    /// 关掉时 surfaceAlpha 固定 0.50，但采样结果仍然留在 state.wallpaper 里。
    wallpaper_tint: AtomicBool,
    /// M6：图标字体是否真的注册进了文本系统（false = 界面会是回退字体的豆腐块）。
    icon_font_ready: AtomicBool,
    /// M6：字体在 GPUI 文本系统里的**可解析性**探针（家族是否在名单里、解析结果、字形宽度）。
    /// "add_fonts 返回 Ok" 不等于"家族能被解析"——这两件事分开报，否则豆腐块无从定位。
    icon_font_probe: Mutex<Option<Value>>,
    /// M6：窗口样式位快照（`state.windowStyle`）。由 bridge 在装样式后写入，
    /// 与 `window_chrome` 现读的样式是同一次调用的返回值，不是另算一遍。
    window_style: Mutex<Option<Value>>,
}

impl RuntimeState {
    pub fn new(args: &AppArgs, data_dir: String) -> Self {
        Self {
            data_dir,
            debug_pipe: args.debug_pipe.clone(),
            mica_enabled: AtomicBool::new(false),
            dpi_scale_bits: AtomicU32::new(1.0f32.to_bits()),
            window_rect: Mutex::new(None),
            logical_rect: Mutex::new(None),
            pane_count: AtomicUsize::new(1),
            panel: Mutex::new(None),
            layout_summary: Mutex::new(None),
            left_state: Mutex::new(None),
            context_menu_items: AtomicUsize::new(0),
            last_invoke_ms: AtomicU64::new(0),
            drop_probe_count: AtomicUsize::new(0),
            last_drop_ms: AtomicU64::new(0),
            toast: Mutex::new(None),
            shell_state: Mutex::new(None),
            wallpaper: Mutex::new(None),
            resize_border_installed: AtomicBool::new(false),
            caption_polls: AtomicUsize::new(0),
            settings_state: Mutex::new(None),
            wallpaper_tint: AtomicBool::new(true),
            icon_font_ready: AtomicBool::new(false),
            icon_font_probe: Mutex::new(None),
            window_style: Mutex::new(None),
        }
    }

    /// M6：记录图标字体是否注册成功（注册在 bridge 的启动路径里做一次）。
    pub fn set_icon_font_ready(&self, ready: bool) {
        self.icon_font_ready.store(ready, Ordering::Relaxed);
    }

    /// M6：把当前的 UI 缩放比传给图标子系统（位图按设备像素光栅化）。
    pub fn set_icon_font_scale(&self, scale: f32) {
        bosun_ui::icon_font::set_scale_factor(scale);
    }

    /// M6：记录图标字体的光栅化自检结果。
    pub fn set_icon_font_probe(&self, probe: Option<Value>) {
        *self.icon_font_probe.lock().expect("runtime icon_font_probe poisoned") = probe;
    }

    /// M6：记录窗口样式位快照。
    pub fn set_window_style(&self, style: Option<Value>) {
        *self.window_style.lock().expect("runtime window_style poisoned") = style;
    }

    pub fn set_mica_enabled(&self, enabled: bool) {
        self.mica_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn mica_enabled(&self) -> bool {
        self.mica_enabled.load(Ordering::Relaxed)
    }

    pub fn set_dpi_scale(&self, scale: f32) {
        self.dpi_scale_bits.store(scale.to_bits(), Ordering::Relaxed);
    }

    pub fn dpi_scale(&self) -> f32 {
        f32::from_bits(self.dpi_scale_bits.load(Ordering::Relaxed))
    }

    pub fn set_window_rect(&self, rect: Option<RectPx>) {
        *self.window_rect.lock().expect("runtime window_rect poisoned") = rect;
    }

    pub fn set_logical_rect(&self, rect: Option<RectLogical>) {
        *self.logical_rect.lock().expect("runtime logical_rect poisoned") = rect;
    }

    /// 文件面板的快照在 `state` 命令里现取（主线程），这里只做一次交接口。
    pub fn set_panel(&self, metrics: PanelMetrics) {
        *self.panel.lock().expect("runtime panel poisoned") = Some(metrics);
    }

    /// `layoutSummary` 与 `paneCount` 从同一份快照落地：两个字段不可能各说各话。
    pub fn set_layout_summary(&self, summary: Value) {
        let panes = summary
            .get("paneCount")
            .and_then(Value::as_u64)
            .unwrap_or(1) as usize;
        self.pane_count.store(panes, Ordering::Relaxed);
        *self
            .layout_summary
            .lock()
            .expect("runtime layout_summary poisoned") = Some(summary);
    }

    /// `state.leftView` 等字段与 `layoutSummary` 同一次 State 命令落地。
    pub fn set_left_state(&self, snapshot: Value) {
        *self.left_state.lock().expect("runtime left_state poisoned") = Some(snapshot);
    }

    pub fn set_context_menu_items(&self, count: usize) {
        self.context_menu_items.store(count, Ordering::Relaxed);
    }

    pub fn set_last_invoke_ms(&self, ms: u64) {
        self.last_invoke_ms.store(ms, Ordering::Relaxed);
    }

    /// state 命令现取一次 toast 快照（与界面同源，不缓存过期值）。
    pub fn set_toast(&self, value: Value) {
        *self.toast.lock().expect("runtime toast poisoned") = if value.is_null() {
            None
        } else {
            Some(value)
        };
    }

    /// P3：外壳语义快照与 layoutSummary 同一次 State 命令落地。
    pub fn set_shell_state(&self, value: Value) {
        *self.shell_state.lock().expect("runtime shell_state poisoned") = Some(value);
    }

    /// P3：壁纸采样结果（`sample()` 的输出）。
    pub fn set_wallpaper(&self, value: Value) {
        *self.wallpaper.lock().expect("runtime wallpaper poisoned") = Some(value);
    }

    /// 当前壁纸采样结果（M5a：切回"跟随壁纸"时要从这里取回亮度，而不是重新采样）。
    pub fn wallpaper(&self) -> Option<Value> {
        self.wallpaper
            .lock()
            .expect("runtime wallpaper poisoned")
            .clone()
    }

    /// M5a：设置快照与其它 State 字段同一次落地。
    pub fn set_settings_state(&self, value: Value) {
        *self
            .settings_state
            .lock()
            .expect("runtime settings_state poisoned") = Some(value);
    }

    pub fn set_wallpaper_tint(&self, enabled: bool) {
        self.wallpaper_tint.store(enabled, Ordering::Relaxed);
    }

    pub fn wallpaper_tint(&self) -> bool {
        self.wallpaper_tint.load(Ordering::Relaxed)
    }

    /// P3：缩放边框窗口过程是否安装成功。
    pub fn set_resize_border_installed(&self, installed: bool) {
        self.resize_border_installed
            .store(installed, Ordering::Relaxed);
    }

    /// P3：caption 悬停采样次数（自增）。
    pub fn record_caption_poll(&self) {
        self.caption_polls.fetch_add(1, Ordering::Relaxed);
    }

    /// 记一次成功的 dropTargetProbe：次数自增，耗时取本次。
    pub fn record_drop_probe(&self, ms: u64) {
        self.drop_probe_count.fetch_add(1, Ordering::Relaxed);
        self.last_drop_ms.store(ms, Ordering::Relaxed);
    }

    /// 探针 `state` 的 `state` 字段。
    pub fn snapshot(&self) -> Value {
        let rect = *self.window_rect.lock().expect("runtime window_rect poisoned");
        let logical = *self
            .logical_rect
            .lock()
            .expect("runtime logical_rect poisoned");

        let window_rect = match rect {
            Some(r) => json!({"x": r.x, "y": r.y, "width": r.width, "height": r.height}),
            None => Value::Null,
        };
        let window_geometry = match logical {
            Some(r) => json!({
                "x": r.x as f64,
                "y": r.y as f64,
                "width": r.width as f64,
                "height": r.height as f64,
                "maximized": r.maximized,
            }),
            None => Value::Null,
        };
        let window_size = match logical {
            Some(r) => json!([r.width as f64, r.height as f64]),
            None => Value::Null,
        };
        let panel = self
            .panel
            .lock()
            .expect("runtime panel poisoned")
            .clone()
            .unwrap_or_default();
        let layout_summary = self
            .layout_summary
            .lock()
            .expect("runtime layout_summary poisoned")
            .clone()
            .unwrap_or(Value::Null);
        // 队列状态自己带锁，直接问它：state 与 fileOpState 于是不可能各说各话。
        let io = bosun_win::file_ops::snapshot();
        // 撤销栈同理：undoState 与 state.undoDepth 读的是同一份快照。
        let undo = bosun_core::undo::state();

        // M6：最大化状态与 caption 字形。**真值在窗口过程里**（WM_SIZE 维护的原子量），
        // 这里只读：标题栏画什么、这里报什么、命中判定按什么，是同一次读取的同一个值。
        let maximized = bosun_win::window_chrome::is_maximized();
        let glyph = |slot: &str| bosun_ui::icon_font::caption_glyph(slot, maximized);
        let window_style = self
            .window_style
            .lock()
            .expect("runtime window_style poisoned")
            .clone()
            .unwrap_or(Value::Null);

        // 图标字体：表本身（state_json）+ 文本系统里的可解析性（probe）。
        // 两个来源合并成一个对象，脚本只看 state.iconFont 就能区分
        // "字体给进去了"（ready）与"家族真的能解析成字形"（familyInSystem / advanceClosePx）。
        let mut icon_font_json = bosun_ui::icon_font::state_json(
            self.icon_font_ready.load(Ordering::Relaxed),
        );
        let probe = self
            .icon_font_probe
            .lock()
            .expect("runtime icon_font_probe poisoned")
            .clone();
        if let (Some(probe), Some(target)) = (probe, icon_font_json.as_object_mut()) {
            if let Some(source) = probe.as_object() {
                for (key, value) in source {
                    target.insert(key.clone(), value.clone());
                }
            }
        }

        let mut state = json!({
            // --- 新线字段：探针协议按这些断言 ---
            "windowRect": window_rect,
            // --- M6 窗口状态与图标 ---
            // maximized 与 titlebar 现读的是同一个原子量（window_chrome::is_maximized），
            // captionGlyph 是"最大化/还原那一颗"当前画的图标名（max | restore）。
            "maximized": maximized,
            "captionGlyph": glyph("max"),
            "captionGlyphs": {
                "min": glyph("min"),
                "max": glyph("max"),
                "close": glyph("close"),
            },
            "iconFont": icon_font_json,
            "windowStyle": window_style,
            "dpiScale": self.dpi_scale() as f64,
            "micaEnabled": self.mica_enabled(),
            // 诚实标注实际起作用的材质：DWM Mica 在 GPUI 的 DComp 窗口上不出图，
            // 本机真正可见的是 acrylic（GPUI 的 Blurred）。M3/M5 换窗口模型时再验证 mica。
            "backdrop": "acrylic",
            "dataDir": self.data_dir.clone(),
            "paneCount": self.pane_count.load(Ordering::Relaxed),
            // --- M3a 外壳：左右栏宽度/可见性、下栏、窗格与页签数 ---
            "layoutSummary": layout_summary,
            "uiBackend": UI_BACKEND,
            "version": VERSION,
            // --- M1 文件列表字段：名字与 Qt 版 state 对齐 ---
            "location": panel.location,
            "entryCount": panel.entry_count,
            "modelCount": panel.model_count,
            "selectedCount": panel.selected_count,
            "selectedBytes": panel.selected_bytes,
            "viewMode": panel.view_mode,
            "scrollOffset": panel.scroll_offset as f64,
            "scrollRow": panel.scroll_row,
            // --- P2 滚动系统：滚动条 / 滚轮锚点 / 缩放档位 ---
            // wheelStepPx 是"一格 84px"的锚点，速度倍率不改变它。
            "wheelStepPx": panel.wheel_step_px as f64,
            "scrollbar": {
                "visible": panel.scrollbar_visible,
                "thumb": panel.scrollbar_thumb as f64,
                "alpha": panel.scrollbar_alpha as f64,
            },
            "viewportHeight": panel.viewport_height as f64,
            // 锚点换算：gridRow = row / gridCols，屏幕 y = gridRow × gridCellHeight − scrollOffset
            "gridCols": panel.grid_cols,
            "gridCellWidth": panel.grid_cell_width as f64,
            "gridCellHeight": panel.grid_cell_height as f64,
            "zoomLevel": panel.zoom_level,
            "gridCell": panel.grid_cell,
            "zoomAnchorRow": match panel.zoom_anchor_row {
                Some(row) => json!(row),
                None => Value::Null,
            },
            "loadMs": panel.load_ms,
            "firstBatchMs": panel.first_batch_ms,
            "sortMs": panel.sort_ms,
            "loading": panel.loading,
            "panelError": panel.error,
            "filter": panel.filter,
            // --- M2a 图标/缩略图：命中率与在途数量是"10 万项不卡死"的判据 ---
            "iconCache": {
                "hits": panel.icon_cache.hits,
                "misses": panel.icon_cache.misses,
                "size": panel.icon_cache.size,
                "bytes": panel.icon_cache.bytes,
                "inflight": panel.icon_cache.inflight,
            },
            "thumbsEnabled": panel.thumbs_enabled,
            // --- M2b1 右键菜单：菜单项数与最近一次 InvokeCommand 耗时 ---
            "contextMenuItems": self.context_menu_items.load(Ordering::Relaxed),
            "lastInvokeMs": self.last_invoke_ms.load(Ordering::Relaxed),
            // --- M2b2 拖放：探针次数 / 最近一次落盘耗时 / 拖出阈值 ---
            "dropProbeCount": self.drop_probe_count.load(Ordering::Relaxed),
            "lastDropMs": self.last_drop_ms.load(Ordering::Relaxed),
            "dragThreshold": bosun_win::drag_drop::DRAG_THRESHOLD_PX as f64,
            // --- M2b2b1 文件操作队列：计数 + 当前进度（与 fileOpState 同源） ---
            "fileOps": {
                "pending": io.pending,
                "running": if io.running.is_some() { 1 } else { 0 },
                "done": io.done,
                "failed": io.failed,
            },
            "ioProgress": match &io.running {
                Some(progress) => json!({
                    "opId": progress.op_id,
                    "kind": progress.kind,
                    "currentName": progress.current_name,
                    "currentIndex": progress.current_index,
                    "totalItems": progress.total_items,
                    "bytesDone": progress.bytes_done,
                    "bytesTotal": progress.bytes_total,
                    "failed": progress.failed,
                    "phase": progress.phase,
                }),
                None => Value::Null,
            },
            // --- M2c 撤销栈：深度 + 最近一条描述（Ctrl+Z 能回退到哪一步） ---
            "undoDepth": undo.depth,
            "undoLast": undo.last,
            "undoReversible": undo.reversible,
            "undoCapacity": bosun_core::undo::UNDO_DEPTH,
            // 浮层：F2 的重命名框 / Shift+Delete 的确认框（截图之外的可断言证据）。
            "overlay": panel.overlay,
            "renameText": panel.rename_text,
            "confirmCount": panel.confirm_count,
            // --- P1 交互对齐：阈值 / 延迟 / 悬停 / 竖条与选中集的同源证据 ---
            "bandThreshold": panel.band_threshold as f64,
            "blankClearDelayMs": panel.blank_clear_delay_ms,
            "hoverRow": match panel.hover_row {
                Some(row) => json!(row),
                None => Value::Null,
            },
            "bandActive": panel.band_active,
            "filterFocused": panel.filter_focused,
            "selectedRows": panel.selected_rows,
            // 竖条行必须与 selectedRows 逐项一致：Qt 的竖条只表示选中，不表示 currentIndex。
            "accentBarRows": panel.accent_bar_rows,
            // --- UI 美化：图标主题（Material 子集）与分隔条悬停态 ---
            // iconTheme 与渲染读同一份映射表（bosun_ui::file_icons），mapped=false 就是没加载上。
            "iconTheme": bosun_ui::file_icons::theme_json(),
            // splitterHover 是验收截图用的强制悬停开关：常态必须是 "none"。
            "splitterHover": bosun_ui::shell::forced_hover_name(),
            "toast": self
                .toast
                .lock()
                .expect("runtime toast poisoned")
                .clone()
                .unwrap_or(Value::Null),
            // --- P3 窗口观感：壁纸采样 → surfaceAlpha 的证据链 ---
            "wallpaper": self
                .wallpaper
                .lock()
                .expect("runtime wallpaper poisoned")
                .clone()
                .unwrap_or(Value::Null),
            "resizeBorderInstalled": self.resize_border_installed.load(Ordering::Relaxed),
            "captionPolls": self.caption_polls.load(Ordering::Relaxed),
            // --- M5a 设置：是否跟随壁纸（暂时性证据链，与 shell.surfaceAlpha 对照看） ---
            "wallpaperTint": self.wallpaper_tint(),
            // --- 旧线同名字段，脚本与人工对照都还在用 ---
            "windowGeometry": window_geometry,
            "windowSize": window_size,
            "debugPipe": self.debug_pipe.clone(),
        });
        // M3b 左栏字段直接挂在顶层：脚本按 state.leftView / navTree / drives 断言。
        // 合并在最后一次写，避免与上面两处同名键打架（目前没有同名键）。
        if let Some(left) = self
            .left_state
            .lock()
            .expect("runtime left_state poisoned")
            .clone()
        {
            if let (Value::Object(target), Value::Object(extra)) = (&mut state, left) {
                for (key, value) in extra {
                    target.insert(key, value);
                }
            }
        }
        // P3 的外壳语义同样按顶层合并：`state.sidebar.left.width` 这类断言不该走
        // layoutSummary 那条历史路径（旧脚本还在读它）。
        if let Some(shell) = self
            .shell_state
            .lock()
            .expect("runtime shell_state poisoned")
            .clone()
        {
            if let (Value::Object(target), Value::Object(extra)) = (&mut state, shell) {
                for (key, value) in extra {
                    target.insert(key, value);
                }
            }
        }
        // M5a 的设置三项（settingsOpen / settingsPage / settings）同样挂在顶层。
        if let Some(settings) = self
            .settings_state
            .lock()
            .expect("runtime settings_state poisoned")
            .clone()
        {
            if let (Value::Object(target), Value::Object(extra)) = (&mut state, settings) {
                for (key, value) in extra {
                    target.insert(key, value);
                }
            }
        }
        state
    }
}