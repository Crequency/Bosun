use std::{
    collections::{hash_map::RandomState, HashMap, VecDeque},
    hash::BuildHasher,
    time::{Duration, Instant},
};

use bosun_core::settings::{DOWNLOAD_BROWSER_PROMPTS, DOWNLOAD_CLIPBOARD_MODE};
use bosun_download::{clipboard_link, Source};
use bosun_win::{
    clipboard::watch::{Event, Watch},
    host_window,
};
use gpui::{
    div, point, prelude::*, px, size, AnyWindowHandle, AppContext, Bounds, Context, Render, Task,
    WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::theme::MaterialSurface;
use crate::{backdrop::Backdrop, icon_font::icon, root::RootView, status_bar::ToastKind, theme};

const PROMPT_LIFETIME: Duration = Duration::from_secs(6);
const BROWSER_PROMPT_LIFETIME: Duration = Duration::from_secs(20);
const RECENT_LIFETIME: Duration = Duration::from_secs(600);
/// A decided ticket stays readable for late polls after a service-worker restart.
const TICKET_RETENTION: Duration = Duration::from_secs(120);
/// queue 模式两次自动入队之间的全局最小间隔：剪贴板管理器/批量复制不会一次灌进很多任务。
const QUEUE_COOLDOWN: Duration = Duration::from_secs(3);
/// queue 模式同一链接的短时去重窗口；长于它且任务仍未完成时还有 contains_unfinished 兜底。
const QUEUE_DUPLICATE_LIFETIME: Duration = Duration::from_secs(60);
const QUEUE_RECENT_LIMIT: usize = 128;

/// `downloads.clipboardMode` 的三态。`Off` 不启动监听，`Prompt` 弹确认窗，
/// `Queue` 只对新复制的合法链接自动入队（不弹窗）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ClipboardMode {
    #[default]
    Off,
    Prompt,
    Queue,
}

impl ClipboardMode {
    fn from_text(text: &str) -> Self {
        match text {
            "prompt" => Self::Prompt,
            "queue" => Self::Queue,
            _ => Self::Off,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Prompt => "prompt",
            Self::Queue => "queue",
        }
    }
}

/// queue 模式的纯记账：只保留链接哈希与时间，不保存原文。抽成独立结构是为了
/// 不依赖 GPUI 窗口/Win32 剪贴板就能对冷却与同链接去重做单元测试。
#[derive(Default)]
struct QueueGate {
    recent: VecDeque<(u64, Instant)>,
    last_enqueue: Option<Instant>,
}

impl QueueGate {
    fn clear(&mut self) {
        self.recent.clear();
        self.last_enqueue = None;
    }

    fn allows(&mut self, digest: u64, now: Instant) -> bool {
        while self
            .recent
            .front()
            .is_some_and(|(_, at)| now.duration_since(*at) >= QUEUE_DUPLICATE_LIFETIME)
        {
            self.recent.pop_front();
        }
        if self.recent.iter().any(|(key, _)| *key == digest) {
            return false;
        }
        !self
            .last_enqueue
            .is_some_and(|at| now.duration_since(at) < QUEUE_COOLDOWN)
    }

    /// 只在 URL 真的进入队列之后调用：被已有任务/不可用拦下的链接不占冷却。
    fn record(&mut self, digest: u64, now: Instant) {
        if self.recent.len() >= QUEUE_RECENT_LIMIT {
            self.recent.pop_front();
        }
        self.recent.push_back((digest, now));
        self.last_enqueue = Some(now);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Browser,
    Clipboard,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptOutcome {
    Accept,
    Decline,
    Timeout,
}

/// What a browser extension learns about an offer ticket when it polls or withdraws.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TicketState {
    Pending,
    Accepted,
    Declined,
    Expired,
    Unknown,
}

pub enum BrowserOffer {
    Offered {
        ticket: String,
    },
    /// A retried offer id already accepted by Bosun.
    Accepted,
    Declined,
    Expired,
    AlreadyQueued,
    Busy,
    Disabled,
    Invalid,
    Unavailable,
}

struct PendingPrompt {
    source: Source,
    origin: Origin,
    /// Browser prompts carry a ticket; clipboard prompts do not.
    ticket: Option<String>,
}

struct Ticket {
    state: TicketState,
    /// Every extension offer id that resolved to this ticket. The second download of
    /// the same URL joins the pending ticket, so a retried offer finds it again.
    offer_ids: Vec<String>,
    source: Source,
    created: Instant,
    resolved: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Controller {
    enabled: bool,
    ready: bool,
    watch: Option<Watch>,
    pump: Option<Task<()>>,
    generation: u64,
    prompt_id: u64,
    pending: Option<PendingPrompt>,
    window: Option<AnyWindowHandle>,
    recent: VecDeque<(u64, Instant)>,
    hasher: RandomState,
    tickets: HashMap<String, Ticket>,
    ticket_seq: u64,
    mode: ClipboardMode,
    queue_gate: QueueGate,
}

impl RootView {
    pub(crate) fn stop_download_clipboard(&mut self, cx: &mut Context<Self>) {
        let controller = &mut self.download_clipboard;
        controller.enabled = false;
        controller.ready = false;
        controller.mode = ClipboardMode::Off;
        controller.generation = controller.generation.wrapping_add(1);
        controller.pump = None;
        controller.watch = None;
        controller.recent.clear();
        controller.queue_gate.clear();
        self.close_clipboard_prompt(cx);
    }

    pub(crate) fn sync_download_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings().bool_value(DOWNLOAD_BROWSER_PROMPTS)
            && self.pending_from(Origin::Browser)
        {
            self.close_download_prompt(cx);
        }
        let mode = ClipboardMode::from_text(&self.settings().text_value(DOWNLOAD_CLIPBOARD_MODE));
        let previous = std::mem::replace(&mut self.download_clipboard.mode, mode);
        if mode == previous {
            return;
        }
        // Leaving prompt mode dismisses an unanswered clipboard prompt: accepting it
        // requires prompt mode, so leaving it on screen would be a dead button. queue
        // mode never opens a prompt.
        if previous == ClipboardMode::Prompt {
            self.close_clipboard_prompt(cx);
            self.download_clipboard.recent.clear();
        }
        if previous == ClipboardMode::Queue {
            // Leaving queue mode resets its short-term dedupe/cooldown state, just
            // like leaving prompt mode clears the prompt history.
            self.download_clipboard.queue_gate.clear();
        }
        if mode == ClipboardMode::Off {
            self.stop_download_clipboard(cx);
            return;
        }
        if previous != ClipboardMode::Off {
            // prompt <-> queue: keep the watcher and its generation; every text event
            // is routed by the mode current at handling time.
            return;
        }
        self.download_clipboard.enabled = true;
        let Ok(watch) = Watch::start() else {
            self.show_toast(crate::tr_src!("downloads", "无法启动下载剪贴板监听"), ToastKind::Error, cx);
            return;
        };
        self.download_clipboard.watch = Some(watch);
        let generation = self.download_clipboard.generation;
        self.download_clipboard.pump = Some(cx.spawn_in(window, async move |root, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(175))
                .await;
            let running = root
                .update_in(cx, |root, window, cx| {
                    if root.download_clipboard.generation != generation {
                        return false;
                    }
                    while let Some(event) = root
                        .download_clipboard
                        .watch
                        .as_ref()
                        .and_then(Watch::receive)
                    {
                        match event {
                            Event::Ready => root.download_clipboard.ready = true,
                            Event::Suspended => root.close_download_prompt(cx),
                            Event::Unavailable => {
                                root.download_clipboard.watch = None;
                                root.download_clipboard.ready = false;
                                root.close_clipboard_prompt(cx);
                                root.show_toast(
                                    crate::tr_src!("downloads", "当前 Windows 会话无法监听剪贴板"),
                                    ToastKind::Error,
                                    cx,
                                );
                                return false;
                            }
                            Event::Text(text, at) if at.elapsed() < PROMPT_LIFETIME => {
                                root.accept_clipboard_text(&text, window, cx);
                            }
                            Event::Text(..) => {}
                        }
                    }
                    true
                })
                .unwrap_or(false);
            if !running {
                break;
            }
        }));
    }

    fn offer_clipboard_download(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings().text_value(DOWNLOAD_CLIPBOARD_MODE) != "prompt"
            || self.pending_from(Origin::Browser)
            || !self.downloads.read(cx).accepts_downloads()
        {
            return;
        }
        let Some(source) = clipboard_link(text) else {
            return;
        };
        if self.downloads.read(cx).contains_unfinished(&source) {
            return;
        }
        let now = Instant::now();
        let controller = &mut self.download_clipboard;
        let digest = controller.hasher.hash_one(&source);
        while controller
            .recent
            .front()
            .is_some_and(|(_, at)| now.duration_since(*at) >= RECENT_LIFETIME)
        {
            controller.recent.pop_front();
        }
        if controller.recent.iter().any(|(key, _)| *key == digest) {
            return;
        }
        if controller.recent.len() >= 128 {
            controller.recent.pop_front();
        }
        controller.recent.push_back((digest, now));
        self.show_download_prompt(source, Origin::Clipboard, None, window, cx);
    }

    /// Route one fresh clipboard text by the live mode. Called by the watcher pump and
    /// by the debug probe's `candidate` action.
    fn accept_clipboard_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Read the live setting, not the cached watcher mode: the debug probe can be
        // called in the same frame a setting changed, before the next render syncs it.
        match ClipboardMode::from_text(&self.settings().text_value(DOWNLOAD_CLIPBOARD_MODE)) {
            ClipboardMode::Prompt => self.offer_clipboard_download(text, window, cx),
            ClipboardMode::Queue => self.auto_enqueue_clipboard_download(text, cx),
            ClipboardMode::Off => {}
        }
    }

    /// queue mode: a fresh valid single link goes straight into the existing download
    /// queue, without a confirmation window or focus change. Validation, duplicate
    /// checks and enqueueing reuse the existing `downloads` path; invalid text is ignored.
    fn auto_enqueue_clipboard_download(&mut self, text: &str, cx: &mut Context<Self>) {
        if ClipboardMode::from_text(&self.settings().text_value(DOWNLOAD_CLIPBOARD_MODE))
            != ClipboardMode::Queue
        {
            return;
        }
        let Some(source) = clipboard_link(text) else {
            return;
        };
        // Do not take a URL that is already on screen in a prompt: a browser accept
        // owns it (and cancels the browser item), a decline hands it back. Other URLs
        // may still enter the queue — no prompt is closed or replaced here.
        if let Some(pending) = &self.download_clipboard.pending {
            if pending.origin == Origin::Clipboard || pending.source == source {
                return;
            }
        }
        // Bosun's own clipboard writes are already dropped by the watcher (its owner
        // window belongs to this process). The global 3s cooldown and the 60s URL
        // digest are a second guard against clipboard-manager floods and repeat events.
        let now = Instant::now();
        let digest = self.download_clipboard.hasher.hash_one(&source);
        if !self.download_clipboard.queue_gate.allows(digest, now) {
            return;
        }
        let mut enqueued = false;
        let queued_source = source.clone();
        self.downloads.update(cx, |service, cx| {
            if service.accepts_downloads() && !service.contains_unfinished(&queued_source) {
                service.enqueue(vec![queued_source.clone()], cx);
                enqueued = true;
            }
        });
        if !enqueued {
            return;
        }
        self.download_clipboard.queue_gate.record(digest, now);
        // Light status-bar toast only: no window activation, no browser prompt change.
        self.show_toast(crate::tr_src!("downloads", "已加入下载"), ToastKind::Success, cx);
    }

    /// Offer a browser download. `offer_id` is generated by the extension per download
    /// and reused when it retries after a service-worker restart, so a retry either
    /// gets the same ticket back or the final decision without opening a second prompt.
    pub fn offer_browser_download(
        &mut self,
        url: &str,
        offer_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BrowserOffer {
        self.prune_download_tickets();
        let Some(source) = clipboard_link(url) else {
            return BrowserOffer::Invalid;
        };
        if let Some(offer_id) = offer_id {
            let existing = self
                .download_clipboard
                .tickets
                .iter()
                .find(|(_, ticket)| {
                    ticket.offer_ids.iter().any(|id| id == offer_id) && ticket.source == source
                })
                .map(|(id, ticket)| (id.clone(), ticket.state));
            if let Some((ticket, state)) = existing {
                return match state {
                    TicketState::Pending => BrowserOffer::Offered { ticket },
                    TicketState::Accepted => BrowserOffer::Accepted,
                    TicketState::Declined => BrowserOffer::Declined,
                    TicketState::Expired => BrowserOffer::Expired,
                    TicketState::Unknown => BrowserOffer::Unavailable,
                };
            }
        }
        if !self.settings().bool_value(DOWNLOAD_BROWSER_PROMPTS) {
            return BrowserOffer::Disabled;
        }
        let (accepts, queued) = {
            let service = self.downloads.read(cx);
            (
                service.accepts_downloads(),
                service.contains_unfinished(&source),
            )
        };
        if !accepts {
            return BrowserOffer::Unavailable;
        }
        if queued {
            return BrowserOffer::AlreadyQueued;
        }
        // Two downloads of the same URL share one prompt and one ticket: accepting
        // cancels both browser items and enqueues the URL once; declining resumes both.
        let shared = self
            .download_clipboard
            .pending
            .as_ref()
            .filter(|pending| pending.origin == Origin::Browser && pending.source == source)
            .and_then(|pending| pending.ticket.clone());
        if let Some(ticket) = shared {
            if let (Some(offer_id), Some(entry)) =
                (offer_id, self.download_clipboard.tickets.get_mut(&ticket))
            {
                if !entry.offer_ids.iter().any(|id| id == offer_id) {
                    entry.offer_ids.push(offer_id.to_owned());
                }
            }
            return BrowserOffer::Offered { ticket };
        }
        // A prompt is already on screen (clipboard or another URL): let the browser
        // keep this download instead of silently replacing the pending question.
        if self.download_clipboard.pending.is_some() {
            return BrowserOffer::Busy;
        }
        let ticket = self.new_download_ticket(source.clone(), offer_id);
        if self.show_download_prompt(source, Origin::Browser, Some(ticket.clone()), window, cx) {
            BrowserOffer::Offered { ticket }
        } else {
            self.download_clipboard.tickets.remove(&ticket);
            BrowserOffer::Unavailable
        }
    }

    fn pending_from(&self, origin: Origin) -> bool {
        self.download_clipboard
            .pending
            .as_ref()
            .is_some_and(|pending| pending.origin == origin)
    }

    fn close_clipboard_prompt(&mut self, cx: &mut Context<Self>) {
        if self.pending_from(Origin::Clipboard) {
            self.close_download_prompt(cx);
        }
    }

    fn show_download_prompt(
        &mut self,
        source: Source,
        origin: Origin,
        ticket: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(display) = window.display(cx) else {
            return false;
        };
        self.close_download_prompt(cx);
        let browser = origin == Origin::Browser;
        let destination = if browser {
            self.downloads
                .read(cx)
                .destination()
                .map(|path| path.display().to_string())
        } else {
            None
        };
        let visible = display.visible_bounds();
        let width = px(340.);
        let height = px(if browser { 146. } else { 123. });
        let x = (visible.right() - width - px(18.)).max(visible.left());
        let y = (visible.bottom() - height - px(18.)).max(visible.top());
        let display_id = display.id();
        let popup_material = if self.backdrop == Backdrop::Glow {
            Backdrop::Glow
        } else {
            Backdrop::Solid
        };
        let settings = self.settings_snapshot();
        let host = source.host().to_owned();
        let controller = &mut self.download_clipboard;
        controller.prompt_id = controller.prompt_id.wrapping_add(1);
        let id = controller.prompt_id;
        controller.pending = Some(PendingPrompt {
            source,
            origin,
            ticket,
        });
        let root = cx.weak_entity();
        let open = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(x, y),
                    size: size(width, height),
                })),
                display_id: Some(display_id),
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
                cx.new(|cx| {
                    let owner_release = root.upgrade().map(|owner| {
                        window.observe_release(&owner, cx, |_, window, _| window.remove_window())
                    });
                    Prompt {
                        id,
                        root,
                        host,
                        destination,
                        browser,
                        material: popup_material,
                        settings,
                        _owner_release: owner_release,
                    }
                })
            },
        );
        cx.spawn(async move |root, cx| {
            if let Ok(handle) = open.await {
                let accepted = root
                    .update(cx, |root, _| {
                        let controller = &mut root.download_clipboard;
                        if controller.prompt_id != id || controller.pending.is_none() {
                            return false;
                        }
                        controller.window = Some(handle.into());
                        true
                    })
                    .unwrap_or(false);
                let shown = handle
                    .update(cx, |_, window, cx| {
                        if !accepted {
                            window.remove_window();
                            return false;
                        }
                        let Some(hwnd) = host_window::hwnd_of(window) else {
                            return false;
                        };
                        let scale = window.scale_factor();
                        let physical = |value| (f32::from(value) * scale).round() as i32;
                        host_window::attach_popup(hwnd, 0, false);
                        let _ = host_window::PopupFrame::remove(hwnd, scale);
                        if host_window::prepare_popup(
                            hwnd,
                            physical(x),
                            physical(y),
                            physical(width),
                            physical(height),
                        )
                        .is_err()
                            || host_window::put_popup_on_top(hwnd).is_err()
                            || host_window::position_popup(
                                hwnd,
                                None,
                                None,
                                physical(height),
                                false,
                                0,
                            )
                            .is_err()
                        {
                            return false;
                        }
                        window.bounds_changed(cx);
                        true
                    })
                    .unwrap_or(false);
                if accepted && !shown {
                    let _ = root.update(cx, |root, cx| {
                        root.resolve_download_prompt(id, PromptOutcome::Decline, cx)
                    });
                }
            } else {
                let _ = root.update(cx, |root, cx| {
                    root.resolve_download_prompt(id, PromptOutcome::Decline, cx)
                });
                return;
            }
            let timeout = if browser {
                BROWSER_PROMPT_LIFETIME
            } else {
                PROMPT_LIFETIME
            };
            cx.background_executor().timer(timeout).await;
            let _ = root.update(cx, |root, cx| {
                root.resolve_download_prompt(id, PromptOutcome::Timeout, cx)
            });
        })
        .detach();
        true
    }

    fn close_download_prompt(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.download_clipboard.pending.take() {
            if let Some(ticket) = pending.ticket {
                self.finish_download_ticket(&ticket, TicketState::Declined);
            }
        }
        self.remove_download_prompt_window(cx);
    }

    fn remove_download_prompt_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.download_clipboard.window.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    fn resolve_download_prompt(&mut self, id: u64, outcome: PromptOutcome, cx: &mut Context<Self>) {
        if id != self.download_clipboard.prompt_id {
            return;
        }
        let pending = self.download_clipboard.pending.take();
        self.remove_download_prompt_window(cx);
        let Some(pending) = pending else {
            return;
        };
        let confirmed = outcome == PromptOutcome::Accept;
        let enabled = match pending.origin {
            Origin::Browser => self.settings().bool_value(DOWNLOAD_BROWSER_PROMPTS),
            Origin::Clipboard => self.settings().text_value(DOWNLOAD_CLIPBOARD_MODE) == "prompt",
        };
        // The browser item may only be cancelled when Bosun really owns the URL after
        // this decision: enqueued now, or already present as an unfinished task.
        let mut accepted = false;
        if confirmed && enabled {
            let source = pending.source.clone();
            self.downloads.update(cx, |service, cx| {
                if service.accepts_downloads() {
                    if !service.contains_unfinished(&source) {
                        service.enqueue(vec![source.clone()], cx);
                    }
                    accepted = true;
                }
            });
        }
        if let Some(ticket) = pending.ticket.as_deref() {
            let state = if accepted {
                TicketState::Accepted
            } else if outcome == PromptOutcome::Timeout {
                TicketState::Expired
            } else {
                TicketState::Declined
            };
            self.finish_download_ticket(ticket, state);
        }
    }

    fn new_download_ticket(&mut self, source: Source, offer_id: Option<&str>) -> String {
        let controller = &mut self.download_clipboard;
        controller.ticket_seq = controller.ticket_seq.wrapping_add(1);
        let sequence = controller.ticket_seq;
        let ticket = format!(
            "{:016x}{:016x}",
            controller.hasher.hash_one((sequence, &source)),
            controller.hasher.hash_one((sequence, std::process::id())),
        );
        controller.tickets.insert(
            ticket.clone(),
            Ticket {
                state: TicketState::Pending,
                offer_ids: offer_id.map(str::to_owned).into_iter().collect(),
                source,
                created: Instant::now(),
                resolved: None,
            },
        );
        ticket
    }

    fn finish_download_ticket(&mut self, ticket: &str, state: TicketState) {
        if let Some(entry) = self.download_clipboard.tickets.get_mut(ticket) {
            if entry.state == TicketState::Pending {
                entry.state = state;
                entry.resolved = Some(Instant::now());
            }
        }
    }

    fn prune_download_tickets(&mut self) {
        let now = Instant::now();
        self.download_clipboard.tickets.retain(|_, ticket| {
            let since = ticket.resolved.unwrap_or(ticket.created);
            now.duration_since(since) < TICKET_RETENTION
        });
    }

    /// Called by the native pipe for `pollDownload`. Also expires a ticket whose prompt
    /// timer never fired, so an extension can never wait forever.
    pub fn poll_browser_download(&mut self, ticket: &str, cx: &mut Context<Self>) -> TicketState {
        self.prune_download_tickets();
        let Some(entry) = self.download_clipboard.tickets.get_mut(ticket) else {
            return TicketState::Unknown;
        };
        let mut expired = false;
        if entry.state == TicketState::Pending
            && entry.created.elapsed() > BROWSER_PROMPT_LIFETIME + Duration::from_secs(2)
        {
            entry.state = TicketState::Expired;
            entry.resolved = Some(Instant::now());
            expired = true;
        }
        let state = entry.state;
        if expired
            && self
                .download_clipboard
                .pending
                .as_ref()
                .is_some_and(|pending| pending.ticket.as_deref() == Some(ticket))
        {
            self.close_download_prompt(cx);
        }
        state
    }

    /// Called by the native pipe for `withdrawDownload`: the extension abandoned its
    /// browser item (it finished, was erased, or polling failed). Dismiss the prompt so
    /// a later click on "加入下载" cannot enqueue a duplicate, and report a decision
    /// that already happened so the caller can still cancel the browser item.
    pub fn withdraw_browser_download(
        &mut self,
        ticket: &str,
        cx: &mut Context<Self>,
    ) -> TicketState {
        self.prune_download_tickets();
        let Some(state) = self
            .download_clipboard
            .tickets
            .get(ticket)
            .map(|entry| entry.state)
        else {
            return TicketState::Unknown;
        };
        if state != TicketState::Pending {
            return state;
        }
        self.finish_download_ticket(ticket, TicketState::Declined);
        if self
            .download_clipboard
            .pending
            .as_ref()
            .is_some_and(|pending| pending.ticket.as_deref() == Some(ticket))
        {
            self.close_download_prompt(cx);
        }
        TicketState::Declined
    }

    pub fn probe_download_clipboard(
        &mut self,
        action: &str,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let mut polled = None;
        let mut offer_status = None;
        match action {
            "candidate" => self.accept_clipboard_text(text.unwrap_or_default(), window, cx),
            // Debug bridge hook so the ticket flow can be exercised without a browser.
            "offerBrowser" => {
                let offer = self.offer_browser_download(text.unwrap_or_default(), None, window, cx);
                offer_status = Some(match offer {
                    BrowserOffer::Offered { .. } => "offered",
                    BrowserOffer::Accepted => "accepted",
                    BrowserOffer::Declined => "declined",
                    BrowserOffer::Expired => "expired",
                    BrowserOffer::AlreadyQueued => "alreadyQueued",
                    BrowserOffer::Busy => "busy",
                    BrowserOffer::Disabled => "disabled",
                    BrowserOffer::Invalid => "invalid",
                    BrowserOffer::Unavailable => "unavailable",
                });
            }
            "accept" => self.resolve_download_prompt(
                self.download_clipboard.prompt_id,
                PromptOutcome::Accept,
                cx,
            ),
            "dismiss" => self.resolve_download_prompt(
                self.download_clipboard.prompt_id,
                PromptOutcome::Decline,
                cx,
            ),
            "poll" => {
                polled = Some(self.poll_browser_download(text.unwrap_or_default(), cx));
            }
            "withdraw" => {
                polled = Some(self.withdraw_browser_download(text.unwrap_or_default(), cx));
            }
            "state" => (),
            _ => return Err(crate::tr_src!("downloads", "未知剪贴板下载探针").into()),
        }
        let controller = &self.download_clipboard;
        Ok(serde_json::json!({
            "enabled": controller.enabled, "ready": controller.ready,
            "mode": controller.mode.as_str(),
            "queueRecent": controller.queue_gate.recent.len(),
            "pending": controller.pending.is_some(), "shown": controller.window.is_some(),
            "pendingTicket": controller.pending.as_ref().and_then(|pending| pending.ticket.clone()),
            "tickets": controller.tickets.len(),
            "offerStatus": offer_status,
            "ticketState": polled.map(|state| match state {
                TicketState::Pending => "pending",
                TicketState::Accepted => "accepted",
                TicketState::Declined => "declined",
                TicketState::Expired => "expired",
                TicketState::Unknown => "unknown",
            }),
        }))
    }
}

struct Prompt {
    id: u64,
    root: WeakEntity<RootView>,
    host: String,
    destination: Option<String>,
    browser: bool,
    material: Backdrop,
    settings: bosun_core::Settings,
    _owner_release: Option<gpui::Subscription>,
}

impl Render for Prompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(13.))
            .rounded(px(8.))
            .flex()
            .flex_col()
            .gap(px(7.))
            .material_surface(
                self.material,
                theme::popup_background(self.material, &self.settings),
                8.,
                &self.settings,
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(icon("download", 17., theme::accent()))
                    .child(
                        div()
                            .text_color(theme::text_primary())
                            .child(if self.browser {
                                crate::tr_src!("downloads", "浏览器下载确认")
                            } else {
                                crate::tr_src!("downloads", "检测到下载链接")
                            }),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .child(self.host.clone()),
            )
            .when_some(self.destination.clone(), |element, destination| {
                element.child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src_args!("downloads", "保存到 {destination}", "保存到 {destination}", &[("destination", &(destination))])),
                )
            })
            .child(div().flex_1())
            .child(
                div().flex().justify_end().gap(px(7.)).children(
                    [(false, crate::tr_src!("downloads", "忽略")), (true, crate::tr_src!("downloads", "加入下载"))]
                        .into_iter()
                        .map(|(accept, label)| {
                            div()
                                .id(label)
                                .rounded(px(5.))
                                .px(px(10.))
                                .py(px(5.))
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(theme::text_primary())
                                .bg(if accept {
                                    theme::row_selected_background()
                                } else {
                                    theme::settings_card()
                                })
                                .hover(|style| style.bg(theme::row_hover_background()))
                                .on_click(cx.listener(move |prompt, _, _, cx| {
                                    let outcome = if accept {
                                        PromptOutcome::Accept
                                    } else {
                                        PromptOutcome::Decline
                                    };
                                    let _ = prompt.root.update(cx, |root, cx| {
                                        root.resolve_download_prompt(prompt.id, outcome, cx)
                                    });
                                }))
                                .child(label)
                        }),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_mode_accepts_only_the_three_known_values() {
        assert_eq!(ClipboardMode::from_text("off"), ClipboardMode::Off);
        assert_eq!(ClipboardMode::from_text("prompt"), ClipboardMode::Prompt);
        assert_eq!(ClipboardMode::from_text("queue"), ClipboardMode::Queue);
        assert_eq!(ClipboardMode::from_text(""), ClipboardMode::Off);
        assert_eq!(ClipboardMode::from_text("QUEUE"), ClipboardMode::Off);
        assert_eq!(ClipboardMode::default(), ClipboardMode::Off);
        assert_eq!(ClipboardMode::Queue.as_str(), "queue");
    }

    #[test]
    fn queue_gate_enforces_global_cooldown_and_short_lived_url_dedupe() {
        let mut gate = QueueGate::default();
        let t0 = Instant::now();
        assert!(gate.allows(1, t0));
        gate.record(1, t0);
        assert!(
            !gate.allows(2, t0 + Duration::from_millis(500)),
            "cooldown blocks a different URL"
        );
        assert!(
            gate.allows(2, t0 + QUEUE_COOLDOWN),
            "cooldown ends at the 3s boundary"
        );
        gate.record(2, t0 + QUEUE_COOLDOWN);
        assert!(
            !gate.allows(1, t0 + Duration::from_secs(10)),
            "same URL is deduped for 60s"
        );
        assert!(
            !gate.allows(3, t0 + Duration::from_secs(4)),
            "a second enqueue restarts the global cooldown"
        );
        assert!(
            gate.allows(3, t0 + QUEUE_COOLDOWN * 2),
            "a different URL is allowed after cooldown"
        );
        assert!(
            gate.allows(1, t0 + QUEUE_DUPLICATE_LIFETIME + Duration::from_millis(1)),
            "the duplicate window expires"
        );
    }

    #[test]
    fn queue_gate_clear_resets_after_switching_off() {
        let mut gate = QueueGate::default();
        let t0 = Instant::now();
        gate.record(7, t0);
        assert!(!gate.allows(7, t0));
        gate.clear();
        assert!(gate.allows(7, t0));
    }

    #[test]
    fn queue_gate_recent_history_stays_bounded() {
        let mut gate = QueueGate::default();
        let t0 = Instant::now();
        for index in 0..(QUEUE_RECENT_LIMIT as u64 + 10) {
            gate.record(index, t0 + Duration::from_secs(index * 4));
        }
        assert!(gate.recent.len() <= QUEUE_RECENT_LIMIT);
    }
}
