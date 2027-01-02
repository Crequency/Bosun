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
use std::time::{Duration, Instant};

use bosun_core::file_hash::{self, HashAlgorithm};
use bosun_core::settings::{HASH_AUTO_LIMIT, HASH_CONCURRENCY};
use futures::StreamExt;
use gpui::{
    div, point, prelude::*, px, Animation, AnimationExt, AnyElement, AnyWindowHandle, AppContext,
    Bounds, Context, IntoElement, MouseButton, Pixels, Render, Subscription, Styled, Task,
    WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::backdrop::Backdrop;
use crate::file_panel::{popup_toolbar_tip, toolbar_tip};
use crate::icon_font::icon;
use crate::root::RootView;
use crate::status_bar::ToastKind;
use crate::theme;
use crate::theme::MaterialSurface;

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
    panel_ticket: u64,
    shift: bool,
    panel_window: Option<AnyWindowHandle>,
    focus_transfer: Option<(isize, isize)>,
    panel_material: Option<&'static str>,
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
            panel_ticket: 0,
            shift: false,
            panel_window: None,
            focus_transfer: None,
            panel_material: None,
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
        self.shift = false;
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
                                    let mut queue = queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
                // 一个工作线程都没创建成功时立即结束，避免等待永远不会到来的结果。
                if workers.iter().all(|worker| worker.is_err()) {
                    let _ = sender.unbounded_send(HashEvent::Finished);
                    return;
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
            self.error = Some(crate::tr_src_args!("fileHash", "无法启动哈希线程：{error}", "无法启动哈希线程：{error}", &[("error", &(error))]));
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
                    self.error = Some(crate::tr_src!("fileHash", "所有哈希算法都失败了").into());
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
            "shift": self.hash.shift,
            "panelMaterial": self.hash.panel_material,
            "panelActive": self.hash_panel_is_active(),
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

    pub fn probe_hash_open(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        if self.hash.target.is_none() {
            return Err(crate::tr_src!("fileHash", "当前没有单选文件").into());
        }
        if !self.hash.panel_open {
            self.hash_clicked(window, cx);
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    pub fn probe_hash_close(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        self.close_hash_panel(cx);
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
            self.close_hash_panel(cx);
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

    pub(crate) fn hash_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hash.panel_open {
            self.close_hash_panel(cx);
            return;
        }
        if self.hash.target.is_none() {
            return;
        }
        if matches!(self.hash.phase, HashPhase::Deferred | HashPhase::Idle) {
            self.hash.start(cx);
        }
        self.close_stash_panel(cx);
        self.open_hash_panel(window, cx);
    }

    pub(crate) fn open_hash_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.hash.panel_window {
            if self.hash.focus_transfer.is_some() {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
            return;
        }
        if self.hash.panel_open { return; }
        if let Some(anchor) = self.hash.anchor.get() {
            self.open_status_panel(StatusPanel::Hash, anchor, [500., 560.], window, cx);
        }
    }

    pub(crate) fn open_status_panel(
        &mut self,
        kind: StatusPanel,
        anchor: Bounds<Pixels>,
        [panel_w, panel_h]: [f32; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner_hwnd) = bosun_win::host_window::hwnd_of(window) else {
            return;
        };
        let ticket = match kind {
            StatusPanel::Hash => {
                self.hash.panel_open = true;
                self.hash.panel_ticket = self.hash.panel_ticket.wrapping_add(1);
                self.hash.panel_ticket
            }
            StatusPanel::Stash => self.stash.popup_ticket,
        };
        let bounds = window.bounds();
        let work = window.display(cx).map(|display| display.visible_bounds());
        let display_id = window.display(cx).map(|display| display.id());
        let anchor_x = f32::from(bounds.origin.x + anchor.origin.x + anchor.size.width / 2.0);
        let anchor_top = f32::from(bounds.origin.y + anchor.origin.y);
        let mut x = anchor_x - panel_w / 2.0;
        let mut y = anchor_top - panel_h - 6.0;
        if let Some(work) = work {
            let left = f32::from(work.left()) + 6.0;
            let right = f32::from(work.right()) - panel_w - 6.0;
            x = if right >= left { x.clamp(left, right) } else { left };
            let top = f32::from(work.top()) + 6.0;
            if y < top {
                y = anchor_top + f32::from(anchor.size.height) + 6.0;
            }
            let bottom = f32::from(work.bottom()) - panel_h - 6.0;
            if bottom >= top {
                y = y.clamp(top, bottom);
            }
        }
        let pace = if cx.reduce_motion() || !bosun_win::host_window::menu_animation_enabled() {
            crate::motion::Pace::Off
        } else {
            self.motion_pace()
        };
        let direction = if y < anchor_top { 1. } else { -1. };
        let plan = crate::backdrop::PopupPlan::new(self.backdrop, self.settings());
        let popup_x = x;
        let popup_y = y;
        let root = cx.weak_entity();
        let task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(x), px(y)),
                    size: gpui::size(px(panel_w), px(panel_h)),
                })),
                display_id,
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            move |window, cx| {
                window.set_background_appearance(WindowBackgroundAppearance::Opaque);
                cx.new(|cx| StatusPanelView::new(kind, root, window, cx))
            },
        );
        cx.spawn(async move |this, cx| match task.await {
            Ok(handle) => {
                let still_open = this.update(cx, |root, _| match kind {
                    StatusPanel::Hash => root.hash.panel_open && root.hash.panel_ticket == ticket && root.hash.target.is_some(),
                    StatusPanel::Stash => root.stash.popup_open && root.stash.popup_ticket == ticket,
                }).unwrap_or(false);
                if !still_open {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                    return;
                }
                let dark = theme::is_dark();
                let (material, focus_transfer) = handle
                    .update(cx, |view, window, cx| {
                        let hwnd = bosun_win::host_window::hwnd_of(window).unwrap_or(0);
                        let mut focus_transfer = None;
                        if hwnd != 0 {
                            let scale = window.scale_factor();
                            let physical = |value: f32| (value * scale).round() as i32;
                            let prepared = bosun_win::host_window::prepare_popup(
                                hwnd,
                                physical(popup_x),
                                physical(popup_y),
                                physical(panel_w),
                                physical(panel_h),
                            )
                            .is_ok();
                            let (actual, layer) = if prepared {
                                plan.apply(window, hwnd, owner_hwnd, dark)
                            } else {
                                (Backdrop::Solid.apply_popup(window, hwnd), None)
                            };
                            let activate = plan.focus && matches!(actual, Backdrop::Mica | Backdrop::Acrylic);
                            bosun_win::host_window::attach_popup(hwnd, owner_hwnd, activate);
                            view.material = actual;
                            view.owner_hwnd = Some(owner_hwnd);
                            view.native_mica = layer;
                            if activate {
                                focus_transfer = Some((owner_hwnd, hwnd));
                                let focus = cx.focus_handle();
                                window.focus(&focus, cx);
                                view.focus = Some(focus);
                                let mut was_active = false;
                                cx.observe_window_activation(window, move |panel, window, cx| {
                                    let active = window.is_window_active();
                                    if was_active && !active {
                                        panel.dismiss(window, cx);
                                    }
                                    was_active = active;
                                }).detach();
                            } else {
                                // 去框会安装禁止激活的子类过程，焦点模式保留系统窗框。
                                let _ = bosun_win::host_window::PopupFrame::remove(hwnd, scale);
                            }
                            // 去框会改变客户区尺寸，重新按目标内容区落一次，避免面板被撑大。
                            view.travel = physical(18. * direction);
                            view.offset = if pace == crate::motion::Pace::Off { 0 } else { view.travel };
                            let _ = bosun_win::host_window::prepare_popup(
                                hwnd,
                                physical(popup_x),
                                physical(popup_y) + view.offset,
                                physical(panel_w),
                                physical(panel_h),
                            );
                            // 右键菜单是在窗口句柄创建、外框处理之后再 position_popup；
                            // 提前 position 会留下材质层和内容层对不齐的尺寸。
                            view.position(window, cx);
                            view.slide(0, pace.duration(175.), window, cx);
                        }
                        (view.material.name(), focus_transfer)
                    })
                    .unwrap_or(("solid", None));
                let _ = this.update(cx, |root, cx| {
                    match kind {
                        StatusPanel::Hash => {
                            root.hash.panel_window = Some(handle.into());
                            root.hash.focus_transfer = focus_transfer;
                            root.hash.panel_material = Some(material);
                            root.hash.panel_open = true;
                        }
                        StatusPanel::Stash => {
                            root.stash.panel_window = Some(handle.into());
                            root.stash.focus_transfer = focus_transfer;
                        }
                    }
                    if let Some((owner, popup)) = focus_transfer {
                        bosun_win::host_window::transfer_focus(owner, popup);
                    }
                    cx.notify();
                });
            }
            Err(error) => {
                let _ = this.update(cx, |root, cx| {
                    match kind {
                        StatusPanel::Hash if root.hash.panel_ticket == ticket => root.hash.panel_open = false,
                        StatusPanel::Stash if root.stash.popup_ticket == ticket => root.stash.popup_open = false,
                        _ => return,
                    }
                    root.show_toast(error.to_string(), ToastKind::Error, cx);
                });
            }
        })
        .detach();
    }

    pub fn hash_panel_hwnd(&self, cx: &mut Context<Self>) -> Option<isize> {
        self.hash
            .panel_window?
            .update(cx, |_, window, _| bosun_win::host_window::hwnd_of(window))
            .ok()
            .flatten()
    }

    pub(crate) fn hash_panel_is_active(&self) -> bool {
        self.hash.focus_transfer.is_some_and(|(_, popup)| bosun_win::host_window::is_active(popup))
    }

    pub(crate) fn close_hash_panel(&mut self, cx: &mut Context<Self>) {
        if let Some((owner, popup)) = self.hash.focus_transfer.take() {
            bosun_win::host_window::transfer_focus(popup, owner);
        }
        if let Some(handle) = self.hash.panel_window.take() {
            self.retire_status_panel(handle, true, cx);
        }
        self.hash.panel_open = false;
        self.hash.panel_material = None;
        self.hash.shift = false;
        cx.notify();
    }

    pub(crate) fn retire_status_panel(&self, handle: AnyWindowHandle, animate: bool, cx: &mut Context<Self>) {
        let duration = if animate && !cx.reduce_motion() && bosun_win::host_window::menu_animation_enabled() {
            self.motion_pace().duration(135.)
        } else {
            Duration::ZERO
        };
        cx.defer(move |app| {
            let Some(handle) = handle.downcast::<StatusPanelView>() else { return; };
            let _ = handle.update(app, |view, window, cx| {
                view.closing = true;
                if let Some(hwnd) = bosun_win::host_window::hwnd_of(window) {
                    bosun_win::host_window::set_enabled(hwnd, false);
                }
                view.slide(view.travel, duration, window, cx);
            });
        });
    }

    pub(crate) fn copy_hash(&mut self, algorithm: HashAlgorithm, cx: &mut Context<Self>) {
        let Some(Ok(digest)) = self.hash.result(algorithm) else {
            return;
        };
        match bosun_win::clipboard::set_text(digest) {
            Ok(_) => self.show_toast(
                crate::tr_src_args!("fileHash", "已复制 {}", "已复制 {arg0}", &[("arg0", &(algorithm.label()))]),
                ToastKind::Success,
                cx,
            ),
            Err(error) => self.show_toast(error, ToastKind::Error, cx),
        }
    }

    pub fn probe_hash_shift(
        &mut self,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        self.update_hash_shift(shift, cx);
        Ok(serde_json::json!({ "shift": self.hash.shift }))
    }

    pub(crate) fn update_hash_shift(&mut self, shift: bool, cx: &mut Context<Self>) {
        if self.hash.shift == shift {
            return;
        }
        self.hash.shift = shift;
        if self.hash.panel_open {
            cx.notify();
        }
    }

    pub(crate) fn hash_status_part(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.hash.target.as_ref()?;
        let phase = self.hash.phase;
        let (label, glyph, color) = match phase {
            HashPhase::Running => (
                crate::tr_src_args!("fileHash", "哈希校验中 ({} / {})", "哈希校验中 ({arg0} / {arg1})", &[("arg0", &(self.hash.completed)), ("arg1", &(HASH_TOTAL))]),
                "shield",
                theme::accent(),
            ),
            HashPhase::Done => (
                crate::tr_src_args!("fileHash", "哈希值 ({} / {})", "哈希值 ({arg0} / {arg1})", &[("arg0", &(HASH_TOTAL)), ("arg1", &(HASH_TOTAL))]),
                "check",
                success_color(),
            ),
            HashPhase::Deferred => (
                crate::tr_src!("fileHash", "哈希待计算（点击）").into(),
                "clock",
                theme::text_secondary(),
            ),
            HashPhase::Failed => (crate::tr_src!("fileHash", "哈希计算失败").into(), "warning", theme::danger()),
            HashPhase::Idle => (crate::tr_src!("fileHash", "哈希待计算").into(), "clock", theme::text_secondary()),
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
            .cursor_pointer()
            .tooltip(toolbar_tip(format!(
                "{} · {}",
                target.path.display(),
                format_size(target.size)
            )))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|root, _, window, cx| root.hash_clicked(window, cx)));
        if computing {
            part = part.child(
                div().absolute().inset_0().with_animation(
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


}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusPanel {
    Hash,
    Stash,
}

struct HashPanelSnapshot {
    target: HashTarget,
    phase: HashPhase,
    completed: usize,
    concurrency: usize,
    shift: bool,
    results: Vec<(HashAlgorithm, Option<Result<String, String>>)>,
}

pub(crate) struct StatusPanelView {
    kind: StatusPanel,
    owner_hwnd: Option<isize>,
    root: WeakEntity<RootView>,
    native_mica: Option<bosun_win::mica::PopupMica>,
    material: Backdrop,
    focus: Option<gpui::FocusHandle>,
    _observation: Option<Subscription>,
    pub(crate) stash_icons: crate::stash::StashIcons,
    hash_snapshot: Option<HashPanelSnapshot>,
    closing: bool,
    offset: i32,
    travel: i32,
    animation: Option<Task<()>>,
}

impl StatusPanelView {
    fn new(
        kind: StatusPanel,
        root: WeakEntity<RootView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = root
            .upgrade()
            .map(|entity| cx.observe_in(&entity, window, |_, _, _, cx| cx.notify()));
        Self {
            kind,
            root,
            native_mica: None,
            owner_hwnd: None,
            material: Backdrop::Solid,
            focus: None,
            _observation: observation,
            stash_icons: crate::stash::StashIcons::default(),
            hash_snapshot: None,
            closing: false,
            offset: 0,
            travel: 0,
            animation: None,
        }
    }

    fn slide(&mut self, to: i32, duration: Duration, window: &mut Window, cx: &mut Context<Self>) {
        self.animation = None;
        let from = self.offset;
        if duration.is_zero() || from == to {
            if self.closing {
                window.remove_window();
            }
            return;
        }
        let started = Instant::now();
        self.animation = Some(cx.spawn_in(window, async move |popup, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(12)).await;
                let progress = (started.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.);
                let finished = popup.update_in(cx, |view, window, _| {
                    let eased = if view.closing { progress * progress } else { crate::motion::ease_out(progress) };
                    let offset = from + ((to - from) as f32 * eased).round() as i32;
                    if let Some(hwnd) = bosun_win::host_window::hwnd_of(window) {
                        if offset != view.offset &&
                            bosun_win::host_window::translate_popup(hwnd, view.native_mica.as_ref(), offset - view.offset).is_ok()
                        {
                            view.offset = offset;
                        }
                    }
                    if progress >= 1. && view.closing {
                        window.remove_window();
                    }
                    progress >= 1.
                }).unwrap_or(true);
                if finished { break; }
            }
        }));
    }

    fn dismiss(&self, window: &Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let handle = window.window_handle();
        let kind = self.kind;
        cx.defer(move |app| {
            let _ = root.update(app, |root, cx| match kind {
                StatusPanel::Hash if root.hash.panel_window == Some(handle) => root.close_hash_panel(cx),
                StatusPanel::Stash if root.stash.panel_window == Some(handle) => root.close_stash_panel(cx),
                _ => {}
            });
        });
    }

    pub(crate) fn position(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hwnd) = bosun_win::host_window::hwnd_of(window) else {
            return;
        };
        let scale = window.scale_factor();
        let height = (f32::from(window.bounds().size.height) * scale).round() as i32;
        if bosun_win::host_window::position_popup(
            hwnd,
            self.native_mica.as_ref(),
            None,
            height,
            false,
            0,
        )
        .is_ok()
        {
            window.bounds_changed(cx);
        }
    }

    fn frame(&self, settings: &bosun_core::Settings, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let id = match self.kind { StatusPanel::Hash => "hash-panel", StatusPanel::Stash => "stash-panel" };
        // 26H2 的进程内材质：面板自己铺模糊壁纸 + tint；其余路径交给 material_slice（Glow / Solid / DWM）。
        // Hash 与 Stash 共用这个 frame，两条状态面板都要走同一条材质路径。
        let frost = self.material.in_process().then(|| crate::frost::layer(window, 9.0)).flatten();
        let background = if frost.is_some() {
            theme::frost_popup_background(self.material, settings)
        } else {
            theme::popup_background(self.material, settings)
        };
        div()
            .id(id)
            .size_full()
            .relative()
            .rounded(px(9.))
            .when_else(
                frost.is_some(),
                |panel| {
                    let tint = div()
                        .absolute()
                        .left(px(0.))
                        .top(px(0.))
                        .size_full()
                        .rounded(px(9.))
                        .bg(background);
                    panel.children(frost).child(tint)
                },
                |panel| panel.material_slice(self.material, background, 9., settings,
                    self.owner_hwnd.zip(bosun_win::host_window::hwnd_of(window))
                        .and_then(|(owner,popup)|bosun_win::host_window::popup_horizontal_span(owner,popup))),
            )
            .when_some(self.focus.as_ref(), |panel, focus| {
                panel.track_focus(focus)
                    .on_key_down(cx.listener(|panel, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            panel.dismiss(window, cx);
                        }
                    }))
            })
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(6.))
    }

    fn copy(&mut self, algorithm: HashAlgorithm, cx: &mut Context<Self>) {
        if let Some(root) = self.root.upgrade() {
            let _ = root.update(cx, |root, cx| root.copy_hash(algorithm, cx));
        }
    }
}

impl Render for StatusPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(root) = self.root.upgrade() else {
            window.remove_window();
            return div().into_any_element();
        };
        if self.kind == StatusPanel::Stash {
            let settings = Rc::new(root.read(cx).settings_snapshot());
            let frame = self.frame(&settings, window, cx);
            return crate::stash::render_popup(frame, root, self.owner_hwnd, self.material, settings, cx);
        }
        let view = root.read(cx);
        if !self.closing && view.hash.panel_window == Some(window.window_handle()) {
            if let Some(target) = view.hash.target.clone() {
                self.hash_snapshot = Some(HashPanelSnapshot {
                    target,
                    phase: view.hash.phase,
                    completed: view.hash.completed,
                    concurrency: view.hash.concurrency,
                    shift: view.hash.shift,
                    results: HashAlgorithm::ALL.iter()
                        .map(|algorithm| (*algorithm, view.hash.result(*algorithm).cloned())).collect(),
                });
            }
        }
        let Some(snapshot) = self.hash_snapshot.as_ref() else {
            return div().into_any_element();
        };
        let path = snapshot.target.path.display().to_string();
        let size = snapshot.target.size;
        let phase = snapshot.phase;
        let completed = snapshot.completed;
        let concurrency = snapshot.concurrency;
        let shift = snapshot.shift;
        let results = snapshot.results.clone();
        let settings = Rc::new(root.read(cx).settings_snapshot());
        let mut rows = Vec::with_capacity(HASH_TOTAL);
        for (algorithm, result) in results {
            let value = match &result {
                Some(Ok(digest)) => digest.clone(),
                Some(Err(error)) => crate::tr_src_args!("fileHash", "失败：{error}", "失败：{error}", &[("error", &(error))]),
                None if phase == HashPhase::Running => crate::tr_src!("fileHash", "计算中…").into(),
                None if phase == HashPhase::Deferred => crate::tr_src!("fileHash", "等待开始").into(),
                None => crate::tr_src!("fileHash", "未计算").into(),
            };
            let value_color = match &result {
                Some(Ok(_)) => theme::text_primary(),
                Some(Err(_)) => theme::danger(),
                None => theme::text_tertiary(),
            };
            let ok = result.as_ref().is_some_and(|result| result.is_ok());
            let display = if shift && ok && value.len() > 12 {
                format!(
                    "{}..........{}",
                    &value[..6],
                    &value[value.len() - 6..]
                )
            } else if value.len() > 32 && ok {
                value
                    .as_bytes()
                    .chunks(32)
                    .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\u{200b}")
            } else {
                value.clone()
            };
            let copy = result.as_ref().is_some_and(|result| result.is_ok()).then(|| {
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
                    .tooltip(popup_toolbar_tip(crate::tr_src!("fileHash", "复制哈希值"), self.material, settings.clone()))
                    .child(icon("copy", 13., theme::text_secondary()))
                    .on_click(cx.listener(move |view, _, _, cx| view.copy(algorithm, cx)))
            });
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
                            .id(("hash-panel-value", algorithm.index()))
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_normal()
                            .font_family("Consolas")
                            .text_size(px(11.))
                            .text_color(value_color)
                            .tooltip(popup_toolbar_tip(value.clone(), self.material, settings.clone()))
                            .child(display),
                    )
                    .children(copy),
            );
        }
        let status = match phase {
            HashPhase::Running => crate::tr_src_args!("fileHash", "计算中 · {completed}/{HASH_TOTAL}", "计算中 · {completed}/{HASH_TOTAL}", &[("completed", &(completed)), ("HASH_TOTAL", &(HASH_TOTAL))]),
            HashPhase::Done => crate::tr_src_args!("fileHash", "全部完成 · {HASH_TOTAL} 种算法", "全部完成 · {HASH_TOTAL} 种算法", &[("HASH_TOTAL", &(HASH_TOTAL))]),
            HashPhase::Deferred => crate::tr_src!("fileHash", "等待开始（点击状态栏时开始）").into(),
            HashPhase::Failed => crate::tr_src!("fileHash", "计算失败").into(),
            HashPhase::Idle => crate::tr_src!("fileHash", "未计算").into(),
        };
        let panel = self.frame(&settings, window, cx)
            .on_modifiers_changed(cx.listener(|panel, event: &gpui::ModifiersChangedEvent, _, cx| {
                let _ = panel.root.update(cx, |root, cx| root.update_hash_shift(event.modifiers.shift, cx));
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(icon("shield", 16., theme::accent()))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text_primary())
                            .child(crate::tr_src!("fileHash", "文件哈希")),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme::text_tertiary())
                            .child(format_size(size)),
                    )
                    .child(div().flex_1()),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(11.))
                    .text_color(theme::text_secondary())
                    .child(path),
            )
            .child(
                div()
                    .id("hash-panel-rows")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().children(rows)),
            )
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
                    .child(crate::tr_src_args!("fileHash", "{concurrency} 并发", "{concurrency} 并发", &[("concurrency", &(concurrency))])),
            );
        panel.into_any_element()
    }
}
