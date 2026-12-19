//! 单选文件的哈希校验：后台计算、状态栏进度和锚定面板。
//!
//! 状态栏只负责显示；文件读取和算法计算全部在工作线程里，UI 线程只接收
//! “某个算法算完了”的事件。默认并发数、自动计算体积上限来自设置。

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use bosun_core::file_hash::{self, HashAlgorithm};
use bosun_core::settings::{HASH_AUTO_LIMIT, HASH_CONCURRENCY};
use futures::StreamExt;
use gpui::{
    anchored, div, point, prelude::*, px, Anchor, Animation, AnimationExt, AnyElement, Bounds,
    Context, IntoElement, MouseButton, Pixels, Styled, Task,
};

use crate::file_panel::toolbar_tip;
use crate::icon_font::{icon, text_icon};
use crate::root::RootView;
use crate::status_bar::ToastKind;
use crate::theme;

const HASH_TOTAL: usize = HashAlgorithm::ALL.len();
const MIB: u64 = 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
struct HashTarget {
    path: PathBuf,
    size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HashPhase {
    Idle,
    Deferred,
    Running,
    Done,
    Failed,
}

impl HashPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Deferred => "deferred",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

enum HashEvent {
    Result {
        algorithm: HashAlgorithm,
        result: Result<String, String>,
    },
    Finished,
}

pub(crate) struct HashController {
    target: Option<HashTarget>,
    phase: HashPhase,
    results: [Option<Result<String, String>>; HASH_TOTAL],
    completed: usize,
    pub(crate) panel_open: bool,
    pub(crate) anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    task: Option<Task<()>>,
    auto_limit_mb: u64,
    concurrency: usize,
    error: Option<String>,
}

impl Default for HashController {
    fn default() -> Self {
        Self {
            target: None,
            phase: HashPhase::Idle,
            results: std::array::from_fn(|_| None),
            completed: 0,
            panel_open: false,
            anchor: Rc::new(Cell::new(None)),
            generation: 0,
            cancel: None,
            task: None,
            auto_limit_mb: 512,
            concurrency: 4,
            error: None,
        }
    }
}

impl HashController {
    fn configure(&mut self, auto_limit_mb: u64, concurrency: usize) -> bool {
        let auto_limit_mb = auto_limit_mb.min(8192);
        let concurrency = concurrency.clamp(1, HASH_TOTAL);
        if self.auto_limit_mb == auto_limit_mb && self.concurrency == concurrency {
            return false;
        }
        self.auto_limit_mb = auto_limit_mb;
        self.concurrency = concurrency;
        true
    }

    fn cancel_current(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.task = None;
    }

    fn reset(&mut self, target: Option<HashTarget>) {
        self.cancel_current();
        self.generation = self.generation.wrapping_add(1);
        self.target = target;
        self.phase = HashPhase::Idle;
        self.results = std::array::from_fn(|_| None);
        self.completed = 0;
        self.panel_open = false;
        self.error = None;
    }

    fn start(&mut self, cx: &mut Context<RootView>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        self.cancel_current();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.phase = HashPhase::Running;
        self.results = std::array::from_fn(|_| None);
        self.completed = 0;
        self.error = None;
        let (sender, receiver) = futures::channel::mpsc::unbounded::<HashEvent>();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let path = target.path;
        let concurrency = self.concurrency.clamp(1, HASH_TOTAL);
        let spawned = std::thread::Builder::new()
            .name("bosun-hash".into())
            .spawn(move || {
                let queue = Arc::new(Mutex::new(
                    HashAlgorithm::ALL.into_iter().collect::<VecDeque<_>>(),
                ));
                let (done_sender, done_receiver) =
                    mpsc::channel::<(HashAlgorithm, Result<String, String>)>();
                let mut workers = Vec::new();
                for _ in 0..concurrency {
                    let queue = queue.clone();
                    let done_sender = done_sender.clone();
                    let path = path.clone();
                    let cancel = worker_cancel.clone();
                    workers.push(
                        std::thread::Builder::new()
                            .name("bosun-hash-worker".into())
                            .spawn(move || loop {
                                let algorithm = {
                                    let mut queue = queue.lock().unwrap();
                                    queue.pop_front()
                                };
                                let Some(algorithm) = algorithm else { break };
                                let result = file_hash::hash_file_cancellable(
                                    &path,
                                    algorithm,
                                    Some(&cancel),
                                );
                                let cancelled = result
                                    .as_ref()
                                    .err()
                                    .is_some_and(|error| error.contains("取消"));
                                if done_sender.send((algorithm, result)).is_err() || cancelled {
                                    break;
                                }
                            }),
                    );
                }
                for _ in 0..HASH_TOTAL {
                    let Ok((algorithm, result)) = done_receiver.recv() else {
                        break;
                    };
                    if sender
                        .unbounded_send(HashEvent::Result { algorithm, result })
                        .is_err()
                    {
                        worker_cancel.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                for worker in workers {
                    if let Ok(worker) = worker {
                        let _ = worker.join();
                    }
                }
                let _ = sender.unbounded_send(HashEvent::Finished);
            });
        if let Err(error) = spawned {
            self.phase = HashPhase::Failed;
            self.error = Some(format!("无法启动哈希线程：{error}"));
            return;
        }
        self.cancel = Some(cancel);
        self.task = Some(cx.spawn(async move |root, cx| {
            let mut receiver = receiver;
            while let Some(event) = receiver.next().await {
                let keep = root
                    .update(cx, |root, cx| root.hash.apply_event(event, generation, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn apply_event(
        &mut self,
        event: HashEvent,
        generation: u64,
        cx: &mut Context<RootView>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        match event {
            HashEvent::Result { algorithm, result } => {
                let slot = &mut self.results[algorithm.index()];
                if slot.is_none() {
                    *slot = Some(result);
                    self.completed = self.results.iter().filter(|slot| slot.is_some()).count();
                    cx.notify();
                }
            }
            HashEvent::Finished => {
                let any_ok = self.results.iter().flatten().any(|result| result.is_ok());
                self.phase = if any_ok {
                    HashPhase::Done
                } else {
                    HashPhase::Failed
                };
                if self.phase == HashPhase::Failed {
                    self.error = Some("所有哈希算法都失败了".into());
                }
                cx.notify();
            }
        }
        true
    }

    fn result(&self, algorithm: HashAlgorithm) -> Option<&Result<String, String>> {
        self.results[algorithm.index()].as_ref()
    }

    fn auto_limit_bytes(&self) -> u64 {
        self.auto_limit_mb.saturating_mul(MIB)
    }
}

fn success_color() -> gpui::Rgba {
    gpui::rgb(if theme::is_dark() { 0x6fcf97 } else { 0x236641 })
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

impl RootView {
    pub fn hash_probe(&self) -> serde_json::Value {
        let results = HashAlgorithm::ALL
            .iter()
            .map(|algorithm| {
                serde_json::json!({
                    "algorithm": algorithm.key(),
                    "label": algorithm.label(),
                    "result": self.hash.result(*algorithm).map(|result| match result {
                        Ok(value) => serde_json::json!({ "ok": value }),
                        Err(error) => serde_json::json!({ "error": error }),
                    }),
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "phase": self.hash.phase.as_str(),
            "completed": self.hash.completed,
            "total": HASH_TOTAL,
            "panelOpen": self.hash.panel_open,
            "concurrency": self.hash.concurrency,
            "autoLimitMb": self.hash.auto_limit_mb,
            "anchor": self.hash.anchor.get().map(|bounds| serde_json::json!({
                "x": f32::from(bounds.origin.x),
                "y": f32::from(bounds.origin.y),
                "w": f32::from(bounds.size.width),
                "h": f32::from(bounds.size.height),
            })),
            "target": self.hash.target.as_ref().map(|target| serde_json::json!({
                "path": target.path.display().to_string(),
                "size": target.size,
            })),
            "results": results,
        })
    }

    pub fn probe_hash_open(&mut self, cx: &mut Context<Self>) -> Result<serde_json::Value, String> {
        if self.hash.target.is_none() {
            return Err("当前没有单选文件".into());
        }
        if !self.hash.panel_open {
            self.hash_clicked(cx);
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_hash_close(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        if self.hash.panel_open {
            self.hash.panel_open = false;
            cx.notify();
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    fn hash_target(&self) -> Option<HashTarget> {
        let panel = self.active_panel();
        if !panel.location().starts_with("fs:") || panel.model.selected_count() != 1 {
            return None;
        }
        let row = *panel.model.selected_rows(1).first()?;
        let entry = panel.model.entry_at(row)?;
        if entry.is_dir() {
            return None;
        }
        Some(HashTarget {
            path: PathBuf::from(entry.path.as_ref()),
            size: entry.size,
        })
    }

    pub(crate) fn sync_file_hash(&mut self, cx: &mut Context<Self>) {
        let target = self.hash_target();
        let auto_limit_mb = self
            .settings()
            .number_value(HASH_AUTO_LIMIT)
            .max(0.0)
            .min(8192.0)
            .round() as u64;
        let concurrency = self
            .settings()
            .number_value(HASH_CONCURRENCY)
            .round()
            .clamp(1.0, HASH_TOTAL as f64) as usize;
        let config_changed = self.hash.configure(auto_limit_mb, concurrency);
        let target_changed = self.hash.target.as_ref() != target.as_ref();
        if target_changed {
            self.hash.reset(target.clone());
        }
        if target_changed || config_changed {
            let Some(target) = self.hash.target.clone() else {
                return;
            };
            let limit = self.hash.auto_limit_bytes();
            let auto = limit > 0 && target.size <= limit;
            if auto || self.hash.panel_open {
                self.hash.start(cx);
            } else {
                self.hash.phase = HashPhase::Deferred;
            }
        } else if self.hash.panel_open && self.hash.phase == HashPhase::Deferred {
            self.hash.start(cx);
        }
    }

    pub(crate) fn hash_clicked(&mut self, cx: &mut Context<Self>) {
        if self.hash.target.is_none() {
            return;
        }
        self.hash.panel_open = !self.hash.panel_open;
        if self.hash.panel_open && matches!(self.hash.phase, HashPhase::Deferred | HashPhase::Idle)
        {
            self.hash.start(cx);
        }
        cx.notify();
    }

    pub(crate) fn copy_hash(&mut self, algorithm: HashAlgorithm, cx: &mut Context<Self>) {
        let Some(Ok(digest)) = self.hash.result(algorithm) else {
            return;
        };
        match bosun_win::clipboard::set_text(digest) {
            Ok(_) => self.show_toast(
                format!("已复制 {}", algorithm.label()),
                ToastKind::Success,
                cx,
            ),
            Err(error) => self.show_toast(error, ToastKind::Error, cx),
        }
    }

    pub(crate) fn hash_status_part(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.hash.target.as_ref()?;
        let phase = self.hash.phase;
        let (label, glyph, color) = match phase {
            HashPhase::Running => (
                format!("哈希校验中 ({} / {})", self.hash.completed, HASH_TOTAL),
                "shield",
                theme::accent(),
            ),
            HashPhase::Done => (
                format!("哈希值 ({} / {})", HASH_TOTAL, HASH_TOTAL),
                "check",
                success_color(),
            ),
            HashPhase::Deferred => (
                "哈希待计算（点击）".into(),
                "clock",
                theme::text_secondary(),
            ),
            HashPhase::Failed => ("哈希计算失败".into(), "warning", theme::danger()),
            HashPhase::Idle => ("哈希待计算".into(), "clock", theme::text_secondary()),
        };
        let computing = phase == HashPhase::Running;
        let anchor = self.hash.anchor.clone();
        let generation = self.hash.generation;
        let content = div()
            .relative()
            .h_full()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(8.))
            .child(icon(glyph, 13., color))
            .child(div().text_size(px(11.5)).text_color(color).child(label));
        let mut part = div()
            .id("status-hash")
            .relative()
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .tooltip(toolbar_tip(format!(
                "{} · {}",
                target.path.display(),
                format_size(target.size)
            )))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|root, _, _, cx| root.hash_clicked(cx)));
        if computing {
            part = part.child(
                div().absolute().inset_0().rounded(px(4.)).with_animation(
                    ("hash-shimmer", generation),
                    Animation::new(Duration::from_millis(1100))
                        .repeat()
                        .with_max_fps(30.),
                    |element, progress| {
                        element.bg(gpui::linear_gradient(
                            25. + 310. * progress,
                            gpui::linear_color_stop(theme::accent().opacity(0.30), 0.),
                            gpui::linear_color_stop(theme::accent().opacity(0.04), 1.),
                        ))
                    },
                ),
            );
        } else if phase == HashPhase::Done {
            part = part.bg(theme::accent().opacity(0.08));
        } else {
            part = part.hover(|style| style.bg(theme::row_hover_background()));
        }
        let part = part.child(content);
        Some(
            div()
                .h_full()
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(bounds) = bounds.first() {
                        anchor.set(Some(*bounds));
                    }
                })
                .child(part)
                .into_any_element(),
        )
    }

    pub(crate) fn hash_panel_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.hash.panel_open {
            return div().into_any_element();
        }
        let Some(target) = self.hash.target.as_ref() else {
            return div().into_any_element();
        };
        let Some(anchor) = self.hash.anchor.get() else {
            return div().into_any_element();
        };
        let mut rows = Vec::with_capacity(HASH_TOTAL);
        for algorithm in HashAlgorithm::ALL {
            let result = self.hash.result(algorithm);
            let value = match result {
                Some(Ok(digest)) => digest.clone(),
                Some(Err(error)) => format!("失败：{error}"),
                None if self.hash.phase == HashPhase::Running => "计算中…".into(),
                None if self.hash.phase == HashPhase::Deferred => "等待开始".into(),
                None => "未计算".into(),
            };
            let value_color = match result {
                Some(Ok(_)) => theme::text_primary(),
                Some(Err(_)) => theme::danger(),
                None => theme::text_tertiary(),
            };
            let copy = result.is_some_and(|result| result.is_ok()).then(|| {
                div()
                    .id(("hash-copy", algorithm.index()))
                    .size(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::row_hover_background()))
                    .tooltip(toolbar_tip("复制哈希值"))
                    .child(text_icon("copy", 13.))
                    .on_click(cx.listener(move |root, _, _, cx| root.copy_hash(algorithm, cx)))
            });
            let display_value = if value.len() > 32 && result.is_some_and(|result| result.is_ok()) {
                value
                    .as_bytes()
                    .chunks(32)
                    .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\u{200b}")
            } else {
                value.clone()
            };
            rows.push(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .min_h(px(28.))
                    .py(px(4.))
                    .child(
                        div()
                            .w(px(78.))
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(theme::text_secondary())
                            .child(algorithm.label()),
                    )
                    .child(
                        div()
                            .id(("hash-value", algorithm.index()))
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .text_size(px(10.5))
                            .text_color(value_color)
                            .tooltip(toolbar_tip(value.clone()))
                            .child(display_value),
                    )
                    .children(copy),
            );
        }
        let status = match self.hash.phase {
            HashPhase::Running => format!("计算中 · {}/{}", self.hash.completed, HASH_TOTAL),
            HashPhase::Done => format!("全部完成 · {HASH_TOTAL} 种算法"),
            HashPhase::Deferred => "等待开始（点击状态栏时开始）".into(),
            HashPhase::Failed => "计算失败".into(),
            HashPhase::Idle => "未计算".into(),
        };
        let panel = div()
            .id("hash-panel")
            .w(px(500.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::divider())
            .bg(theme::settings_column(true))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(div().flex_1().min_w(px(0.)))
                    .child(icon("shield", 16., theme::accent()))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text_primary())
                            .child("文件哈希"),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme::text_tertiary())
                            .child(format_size(target.size)),
                    ),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(theme::text_secondary())
                    .child(target.path.display().to_string()),
            )
            .children(rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(theme::divider())
                    .text_size(px(10.5))
                    .text_color(theme::text_tertiary())
                    .child(status)
                    .child(div().flex_1())
                    .child(format!("{} 并发", self.hash.concurrency)),
            );
        anchored()
            .anchor(Anchor::BottomCenter)
            .attach(anchor, Anchor::TopCenter)
            .snap_to_window_with_margin(gpui::Edges::all(px(6.)))
            .offset(point(px(0.), px(-6.)))
            .child(panel)
            .into_any_element()
    }
}
