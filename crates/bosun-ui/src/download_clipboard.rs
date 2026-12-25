use std::{
    collections::{hash_map::RandomState, VecDeque},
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Browser,
    Clipboard,
}

pub enum BrowserOffer {
    Offered,
    AlreadyQueued,
    Busy,
    Disabled,
    Invalid,
    Unavailable,
}

#[derive(Default)]
pub(crate) struct Controller {
    enabled: bool,
    ready: bool,
    watch: Option<Watch>,
    pump: Option<Task<()>>,
    generation: u64,
    prompt_id: u64,
    pending: Option<(Source, Origin)>,
    window: Option<AnyWindowHandle>,
    recent: VecDeque<(u64, Instant)>,
    hasher: RandomState,
}

impl RootView {
    pub(crate) fn stop_download_clipboard(&mut self, cx: &mut Context<Self>) {
        let controller = &mut self.download_clipboard;
        controller.enabled = false;
        controller.ready = false;
        controller.generation = controller.generation.wrapping_add(1);
        controller.pump = None;
        controller.watch = None;
        controller.recent.clear();
        self.close_clipboard_prompt(cx);
    }

    pub(crate) fn sync_download_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings().bool_value(DOWNLOAD_BROWSER_PROMPTS)
            && self.pending_from(Origin::Browser)
        {
            self.close_download_prompt(cx);
        }
        let enabled = self.settings().text_value(DOWNLOAD_CLIPBOARD_MODE) == "prompt";
        if enabled == self.download_clipboard.enabled {
            return;
        }
        self.stop_download_clipboard(cx);
        if !enabled {
            return;
        }
        self.download_clipboard.enabled = true;
        let Ok(watch) = Watch::start() else {
            self.show_toast("无法启动下载剪贴板监听", ToastKind::Error, cx);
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
                                    "当前 Windows 会话无法监听剪贴板",
                                    ToastKind::Error,
                                    cx,
                                );
                                return false;
                            }
                            Event::Text(text, at) if at.elapsed() < PROMPT_LIFETIME => {
                                root.offer_clipboard_download(&text, window, cx);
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
        self.show_download_prompt(source, Origin::Clipboard, window, cx);
    }

    pub fn offer_browser_download(
        &mut self,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BrowserOffer {
        if !self.settings().bool_value(DOWNLOAD_BROWSER_PROMPTS) {
            return BrowserOffer::Disabled;
        }
        let Some(source) = clipboard_link(url) else {
            return BrowserOffer::Invalid;
        };
        let service = self.downloads.read(cx);
        if !service.accepts_downloads() {
            return BrowserOffer::Unavailable;
        }
        if service.contains_unfinished(&source) {
            return BrowserOffer::AlreadyQueued;
        }
        if self.pending_from(Origin::Browser) {
            return BrowserOffer::Busy;
        }
        if self.show_download_prompt(source, Origin::Browser, window, cx) {
            BrowserOffer::Offered
        } else {
            BrowserOffer::Unavailable
        }
    }

    fn pending_from(&self, origin: Origin) -> bool {
        self.download_clipboard
            .pending
            .as_ref()
            .is_some_and(|(_, from)| *from == origin)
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
        controller.pending = Some((source, origin));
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
                    let _ = root.update(cx, |root, cx| root.resolve_download_prompt(id, false, cx));
                }
            } else {
                let _ = root.update(cx, |root, cx| root.resolve_download_prompt(id, false, cx));
                return;
            }
            let timeout = if browser {
                BROWSER_PROMPT_LIFETIME
            } else {
                PROMPT_LIFETIME
            };
            cx.background_executor().timer(timeout).await;
            let _ = root.update(cx, |root, cx| root.resolve_download_prompt(id, false, cx));
        })
        .detach();
        true
    }

    fn close_download_prompt(&mut self, cx: &mut Context<Self>) {
        self.download_clipboard.pending = None;
        if let Some(handle) = self.download_clipboard.window.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    fn resolve_download_prompt(&mut self, id: u64, confirmed: bool, cx: &mut Context<Self>) {
        if id != self.download_clipboard.prompt_id {
            return;
        }
        let pending = self.download_clipboard.pending.take();
        self.close_download_prompt(cx);
        let Some((source, origin)) = pending.filter(|_| confirmed) else {
            return;
        };
        let enabled = match origin {
            Origin::Browser => self.settings().bool_value(DOWNLOAD_BROWSER_PROMPTS),
            Origin::Clipboard => self.settings().text_value(DOWNLOAD_CLIPBOARD_MODE) == "prompt",
        };
        if enabled {
            self.downloads.update(cx, |service, cx| {
                if service.accepts_downloads() && !service.contains_unfinished(&source) {
                    service.enqueue(vec![source], cx);
                }
            });
        }
    }

    pub fn probe_download_clipboard(
        &mut self,
        action: &str,
        text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        match action {
            "candidate" => self.offer_clipboard_download(text.unwrap_or_default(), window, cx),
            "accept" | "dismiss" => self.resolve_download_prompt(
                self.download_clipboard.prompt_id,
                action == "accept",
                cx,
            ),
            "state" => (),
            _ => return Err("未知剪贴板下载探针".into()),
        }
        let controller = &self.download_clipboard;
        Ok(serde_json::json!({
            "enabled": controller.enabled, "ready": controller.ready,
            "pending": controller.pending.is_some(), "shown": controller.window.is_some()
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
                                "浏览器下载确认"
                            } else {
                                "检测到下载链接"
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
                        .child(format!("保存到 {destination}")),
                )
            })
            .child(div().flex_1())
            .child(
                div().flex().justify_end().gap(px(7.)).children(
                    [(false, "忽略"), (true, "加入下载")]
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
                                    let _ = prompt.root.update(cx, |root, cx| {
                                        root.resolve_download_prompt(prompt.id, accept, cx)
                                    });
                                }))
                                .child(label)
                        }),
                ),
            )
    }
}
