//! 主窗口根视图：标题栏 + 文件面板 + 状态栏。
//!
//! 视图持有窗口几何的缓存（每帧从 `Window` 抄一份）：会话保存发生在
//! `on_app_quit` 与探针命令里，那些时机拿不到 `&mut Window`，而几何只有窗口知道。
//! 缓存让"保存"变成纯文件写，不依赖当前帧。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bosun_core::{Session, WindowState};
use gpui::{
    div, Context, InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Window,
};
use serde_json::{json, Value};

use crate::file_panel::{self, FilePanel, PanelInit, PanelMetrics};
use crate::{status_bar, theme, titlebar};

/// 主视图。
pub struct RootView {
    /// 窗口标题（M0 固定 "Bosun"）。
    title: SharedString,
    /// `--path` 生效后的数据目录，状态栏与探针 state 共用同一份。
    data_dir: SharedString,
    /// Mica 是否真的被 DWM 接受（不是"设置里开着"）。
    mica: bool,
    pub(crate) panel: FilePanel,
    /// `None` = 不读写会话（`--path` 隔离模式且没有 `--session-dir`）。
    pub(crate) session_file: Option<PathBuf>,
    /// 最近一帧的窗口几何（逻辑像素），会话保存用。
    pub(crate) geometry: WindowState,
    last_saved: Instant,
    _quit_subscription: Subscription,
}

impl RootView {
    pub fn new(
        title: SharedString,
        data_dir: SharedString,
        init: PanelInit,
        session_file: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let panel = FilePanel::new(init, cx);

        // 后台枚举的批次与图标结果都要在主线程落地：GPUI 空闲帧约 33ms，这里在有活干时
        // 15ms 轮询一次，拿到就 notify；枚举和图标都闲下来时降到 200ms，避免空转。
        cx.spawn(async move |this, cx| loop {
            let busy = match this.update(cx, |root, _| {
                root.panel.is_loading()
                    || root.panel.icons_busy()
                    || root.panel.file_ops_busy()
            }) {
                Ok(busy) => busy,
                Err(_) => break,
            };
            let delay = if busy { 15 } else { 200 };
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            if this
                .update(cx, |root, cx| {
                    root.panel.poll_loader(cx);
                    root.panel.poll_icons(cx);
                    root.panel.poll_file_ops(cx);
                })
                .is_err()
            {
                break;
            }
        })
        .detach();

        let quit_subscription = cx.on_app_quit(|root, _cx| {
            root.save_session();
            async {}
        });

        Self {
            title,
            data_dir,
            mica: false,
            panel,
            session_file,
            geometry: WindowState::default(),
            last_saved: Instant::now() - Duration::from_secs(1),
            _quit_subscription: quit_subscription,
        }
    }

    /// 由 app 在窗口首个 frame 后设置；必须触发重绘，否则标题栏底色一直是不透明黑。
    pub fn set_mica(&mut self, enabled: bool, cx: &mut gpui::Context<Self>) {
        if self.mica != enabled {
            self.mica = enabled;
            cx.notify();
        }
    }

    pub fn mica(&self) -> bool {
        self.mica
    }

    pub fn data_dir(&self) -> SharedString {
        self.data_dir.clone()
    }

    pub fn panel_metrics(&self) -> PanelMetrics {
        self.panel.metrics()
    }

    /// 会话里的面板状态（供 app 组装 `Session` 与测试断言）。
    pub fn pane_state(&self) -> bosun_core::PaneState {
        self.panel.to_pane_state()
    }

    /// 立即落盘。写失败只报错，不 panic：会话不是核心数据，丢一次也不能让进程崩。
    pub fn save_session(&self) {
        let Some(path) = &self.session_file else {
            return;
        };
        let session = Session {
            window: self.geometry.clone(),
            panes: vec![self.panel.to_pane_state()],
            active_pane: "p1".to_string(),
        };
        if let Err(err) = session.save(path) {
            eprintln!("[bosun] session save failed ({}): {err}", path.display());
        }
    }

    fn persist_after_action(&mut self) {
        self.panel.dirty = false;
        self.last_saved = Instant::now();
        self.save_session();
    }

    pub fn row_clicked(
        &mut self,
        row: usize,
        event: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 拖出时 DoDragDrop 的模态循环不保证把 mouse-up 还给 GPUI；万一还回来了，
        // 这一下是"拖"不是"点"，不能让双击打开顺势执行。
        if self.panel.suppress_click_row.take() == Some(row) {
            return;
        }
        window.focus(&self.panel.list_focus, cx);
        if event.click_count() >= 2 {
            self.panel.open_row(row, cx);
            return;
        }
        let modifiers = event.modifiers();
        if modifiers.shift {
            self.panel.select_range(row, modifiers.control, cx);
        } else if modifiers.control {
            self.panel.toggle_row(row, cx);
        } else {
            self.panel.select_only(row, cx);
        }
    }

    // ---- 探针入口（命令名与 Qt 版一致；返回 `result` 对象） ----

    pub fn probe_navigate(&mut self, target: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        let started = Instant::now();
        let location = self.panel.navigate(target, cx)?;
        self.persist_after_action();
        Ok(json!({
            "location": location,
            "entryCount": self.panel.model.entry_count(),
            "modelCount": self.panel.model.row_count(),
            "navigateMs": started.elapsed().as_millis() as u64,
        }))
    }

    pub fn probe_select(&mut self, index: i64, cx: &mut Context<Self>) -> Result<Value, String> {
        if index < 0 {
            return Err("index must be >= 0".to_string());
        }
        self.panel.select_row(index as usize, cx)?;
        self.persist_after_action();
        Ok(self.selection_result())
    }

    pub fn probe_select_by_ext(&mut self, ext: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        if ext.split(',').all(|part| part.trim().is_empty()) {
            return Err("ext is empty".to_string());
        }
        self.panel.select_by_ext(ext, cx);
        self.persist_after_action();
        Ok(self.selection_result())
    }

    pub fn probe_view_mode(&mut self, mode: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        self.panel.set_view_mode(mode, cx)?;
        self.persist_after_action();
        Ok(json!({ "viewMode": self.panel.view_mode() }))
    }

    pub fn probe_band(&mut self, region: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        // 只量"几何区间 → 选中集"的时间，不含管道/帧等待；与 Qt 的 band 20ms 同口径。
        let started = Instant::now();
        let (first, last, rect) = self.panel.probe_band(region, cx)?;
        let band_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.persist_after_action();
        let mut result = self.selection_result();
        let hits = if self.panel.model.row_count() == 0 {
            0
        } else {
            last.saturating_sub(first) + 1
        };
        result["region"] = json!(region);
        result["bandRect"] = json!([rect.0, rect.1, rect.2, rect.3]);
        result["firstRow"] = json!(first);
        result["lastRow"] = json!(last);
        result["hits"] = json!(hits);
        result["bandMs"] = json!(band_ms);
        Ok(result)
    }

    pub fn probe_clear_region(&mut self, region: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        if region != "top" && region != "bottom" {
            return Err("region must be top|bottom".to_string());
        }
        self.panel.clear_selection(cx);
        self.persist_after_action();
        Ok(self.selection_result())
    }

    pub fn probe_scroll(
        &mut self,
        angle: i32,
        rows: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        // 计时口径：从进入面板的滚动处理到 scroll handle 与模型同步完成，不含管道往返。
        // 十万行滚到第 5 万行如果要靠"每行重建图标"才慢得下来，这里会立刻看到。
        let started = Instant::now();
        match rows {
            Some(row) => {
                if row >= self.panel.model.row_count() {
                    return Err(format!(
                        "row out of range: {row} (modelCount={})",
                        self.panel.model.row_count()
                    ));
                }
                self.panel.scroll_to_row(row, cx);
            }
            None => {
                self.panel.scroll_by_angle(angle, cx);
            }
        }
        let scroll_ms = started.elapsed().as_secs_f64() * 1000.0;
        self.persist_after_action();
        let metrics = self.panel.metrics();
        Ok(json!({
            "scrollOffset": metrics.scroll_offset,
            "scrollRow": metrics.scroll_row,
            "scrollMs": scroll_ms,
            "iconCache": {
                "hits": metrics.icon_cache.hits,
                "misses": metrics.icon_cache.misses,
                "size": metrics.icon_cache.size,
                "inflight": metrics.icon_cache.inflight,
            },
        }))
    }

    pub fn probe_key(
        &mut self,
        key: &str,
        modifier: &str,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let modifiers = parse_modifiers(modifier);
        let handled = self.panel.handle_key(key, modifiers, cx);
        self.persist_after_action();
        let mut result = self.selection_result();
        result["key"] = json!(key);
        result["handled"] = json!(handled);
        // M2c：浮层与状态栏文案也要能被断言，F2 弹输入框不能只靠截图。
        let metrics = self.panel.metrics();
        result["overlay"] = json!(metrics.overlay);
        result["renameText"] = json!(metrics.rename_text);
        result["confirmCount"] = json!(metrics.confirm_count);
        result["status"] = json!(metrics.status_message);
        result["undoDepth"] = json!(metrics.undo_depth);
        Ok(result)
    }

    pub fn probe_sort(
        &mut self,
        key: &str,
        descending: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        let spec = self.panel.set_sort(key, descending, cx)?;
        self.persist_after_action();
        Ok(json!({
            "sortKey": spec.key.as_str(),
            "descending": spec.descending,
            "modelCount": self.panel.model.row_count(),
            "sortMs": self.panel.model.sort_ms(),
        }))
    }

    pub fn probe_filter(&mut self, text: &str, cx: &mut Context<Self>) -> Result<Value, String> {
        self.panel.set_filter(text, cx);
        Ok(json!({
            "filter": self.panel.filter_text(),
            "modelCount": self.panel.model.row_count(),
            "entryCount": self.panel.model.entry_count(),
        }))
    }

    // ---- M2b2 拖放探针 ----

    /// 构造 CF_HDROP 数据对象再读回来，证明编解码与 "Preferred DropEffect" 正确。
    /// **不调用 DoDragDrop**：探针不能真的开始一次系统拖拽。
    pub fn probe_drag_source(&mut self, rows: &[usize]) -> Result<Value, String> {
        let paths = self.panel.source_paths(rows)?;
        let data = bosun_win::drag_drop::make_file_data_object(&paths)?;
        let probe = bosun_win::drag_drop::read_file_data_object(&data)?;
        // 影像初始化走 SetData("DragImageBits")，是数据对象唯一的写路径；
        // 探针顺带验证它，失败不影响拖出（只是退回 OLE 默认影像）。
        let drag_image = match probe.paths.first() {
            Some(path) => bosun_win::drag_drop::probe_drag_image(&data, path),
            None => Err("没有路径".to_string()),
        };
        let (drag_image_ok, drag_image_error) = match drag_image {
            Ok(()) => (true, Value::Null),
            Err(reason) => (false, json!(reason)),
        };
        Ok(json!({
            "paths": probe.paths,
            "preferredDropEffect": bosun_win::drag_drop::dropeffect_text(probe.preferred),
            "count": probe.paths.len(),
            "dragThreshold": bosun_win::drag_drop::DRAG_THRESHOLD_PX,
            "dragImage": drag_image_ok,
            "dragImageError": drag_image_error,
        }))
    }

    /// 走与真实 drop 完全相同的 apply_drop：复制/移动、重名改名、失败收集都在那边。
    /// 返回 (探针结果, 落盘耗时)。
    pub fn probe_drop_target(
        &mut self,
        sources: &[String],
        target: &str,
        effect: &str,
        cx: &mut Context<Self>,
    ) -> Result<(Value, u64), String> {
        let effect = bosun_win::drag_drop::DropEffect::parse(effect)?;
        let report = bosun_win::drag_drop::apply_drop(sources, target, effect)?;
        let renamed: Vec<Value> = report
            .renamed
            .iter()
            .map(|item| json!({ "from": item.from, "to": item.to }))
            .collect();
        let failed: Vec<Value> = report
            .failed
            .iter()
            .map(|item| json!({ "path": item.path, "error": item.error }))
            .collect();
        let value = json!({
            "target": report.target_dir,
            "effect": report.effect.as_str(),
            "copied": report.copied,
            "moved": report.moved,
            "renamed": renamed,
            "failed": failed,
            "completed": report.completed(),
            "conflictRenamed": report.renamed.len(),
            "ms": report.ms,
        });
        // 目标就是当前目录时把列表刷新到最新（探针落盘后 state 立刻能读到新文件）。
        if self.panel.target_is_current(&report.target_dir) {
            self.panel.refresh_from_shell(cx);
        }
        Ok((value, report.ms))
    }

    /// 探针直接设置/清除拖入高亮（截图验收用；不注入真实拖拽）。
    pub fn probe_drop_hover(
        &mut self,
        row: Option<usize>,
        effect: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        if row.is_none() && effect.is_none() {
            self.panel.clear_drop_hover(cx);
            return Ok(json!({ "cleared": true }));
        }
        self.panel.set_drop_hover(row, effect, cx)?;
        Ok(json!({ "cleared": false, "row": row, "effect": effect }))
    }

    // ---- M2c 剪贴板粘贴 ----

    /// 探针 paste：把剪贴板里的文件放到当前目录（目标目录只有 UI 知道，所以走主线程）。
    pub fn probe_paste(&mut self, cx: &mut Context<Self>) -> Result<Value, String> {
        let started = Instant::now();
        let report = self.panel.paste_here(cx)?;
        self.persist_after_action();
        Ok(json!({
            "effect": report.effect,
            "count": report.count,
            "target": report.target,
            "opId": report.op_id,
            "pasteMs": started.elapsed().as_millis() as u64,
        }))
    }

    fn selection_result(&self) -> Value {
        let model = &self.panel.model;
        json!({
            "selectedCount": model.selected_count(),
            "selectedBytes": model.selected_bytes(),
            "selected": model.selected_paths(16),
            "selectedRows": model.selected_rows(16),
            "currentIndex": model.current_row(),
        })
    }
}

fn parse_modifiers(text: &str) -> gpui::Modifiers {
    let mut modifiers = gpui::Modifiers::default();
    for part in text.split(['+', ' ', ',']) {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers.control = true,
            "shift" => modifiers.shift = true,
            "alt" => modifiers.alt = true,
            _ => {}
        }
    }
    modifiers
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = window.bounds();
        self.geometry = WindowState {
            x: f64::from(bounds.origin.x),
            y: f64::from(bounds.origin.y),
            width: f64::from(bounds.size.width),
            height: f64::from(bounds.size.height),
            maximized: window.is_maximized(),
        };

        let mica = self.mica;
        let panel = file_panel::render(self, window, cx);
        let metrics = self.panel.metrics();
        let session_enabled = self.session_file.is_some();

        // 真实交互（点选/滚轮/键盘）只置 dirty，落盘在这里节流：
        // 连续滚动时每秒几十次写盘没有意义，150ms 合并一次足够。
        if self.panel.dirty && self.last_saved.elapsed() >= Duration::from_millis(150) {
            self.panel.dirty = false;
            self.last_saved = Instant::now();
            self.save_session();
        }

        div()
            .id("bosun-root")
            .size_full()
            .flex()
            .flex_col()
            // 根不设底色：Mica 下必须让系统材质从透明像素透出来。
            .bg(theme::titlebar_background(mica))
            .child(titlebar::render(mica, self.title.clone()))
            .child(panel)
            .child(status_bar::render(
                mica,
                self.data_dir.clone(),
                &metrics,
                session_enabled,
            ))
            .into_any_element()
    }
}
