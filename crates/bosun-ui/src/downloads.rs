use std::time::{Duration, Instant};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{atomic::Ordering::Relaxed, Arc},
};

use bosun_core::settings::{Settings, DOWNLOAD_CONNECTIONS};
use bosun_download::{
    http::{self, Outcome, Partial, Progress, Recovery, DEFAULT_CONNECTIONS, MAX_CONNECTIONS},
    parse_batch,
    store::{Record, Snapshot, Store},
    Draft, Queue, State, MAX_ACTIVE,
};
use gpui::{
    div, prelude::*, px, uniform_list, Context, Entity, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, Render, SharedString, Task, Window,
};

use crate::{file_panel::address_bar::Editor, icon_font::icon, theme};

pub(crate) struct Service {
    queue: Queue,
    ticker: Option<Task<()>>,
    destination: Option<PathBuf>,
    storage: Option<Arc<Store>>,
    storage_notice: Option<&'static str>,
    destinations: HashMap<u64, PathBuf>,
    forbidden: Arc<Vec<PathBuf>>,
    active: HashMap<u64, Arc<Progress>>,
    partials: HashMap<u64, Partial>,
    results: HashMap<u64, Result<PathBuf, &'static str>>,
    indeterminate: std::collections::HashSet<u64>,
    connections: usize,
    settings_path: Option<PathBuf>,
}

fn configured_connections(path: Option<&std::path::Path>) -> usize {
    path.filter(|path| path.is_file())
        .map(Settings::load)
        .map(|settings| settings.int_value(DOWNLOAD_CONNECTIONS))
        .map(|value| value.clamp(1, MAX_CONNECTIONS as i64) as usize)
        .unwrap_or(DEFAULT_CONNECTIONS)
}

impl Service {
    pub(crate) fn new(
        destination: Option<PathBuf>,
        forbidden: Vec<PathBuf>,
        directory: PathBuf,
    ) -> Self {
        let settings_path = directory.parent().map(|parent| parent.join("settings.json"));
        let connections = configured_connections(settings_path.as_deref());
        let mut service = Self {
            queue: Queue::http(),
            ticker: None,
            destination,
            storage: None,
            storage_notice: None,
            destinations: HashMap::new(),
            forbidden: Arc::new(forbidden),
            active: HashMap::new(),
            partials: HashMap::new(),
            results: HashMap::new(),
            indeterminate: Default::default(),
            connections,
            settings_path,
        };
        let Ok((store, snapshot)) = Store::open(directory) else {
            service.storage_notice = Some(crate::tr_src!("downloads", "下载记录暂不可用，可能由另一个 Bosun 实例占用"));
            return service;
        };
        let store = Arc::new(store);
        service.queue.set_paused(snapshot.paused, Instant::now());
        let mut cleanup = Vec::new();
        for task in snapshot.tasks {
            let journal = store.journal(task.id);
            let source = task.source.as_deref().and_then(|url| {
                parse_batch(url)
                    .into_iter()
                    .next()
                    .and_then(|draft| draft.result.ok())
            });
            let mut state = task.state;
            let mut progress = 0.;
            if state == State::Completed {
                if let Some(output) = task.output {
                    service.results.insert(task.id, Ok(output));
                }
                cleanup.push((journal, task.destination.clone()));
                progress = 1.;
            } else {
                state = if source.is_none() {
                    State::NeedsLink
                } else if state == State::Failed {
                    State::Failed
                } else {
                    State::Paused
                };
                match http::recover(&journal, &task.destination) {
                    Ok(Recovery::Partial(partial)) => {
                        progress = partial.progress();
                        service.partials.insert(task.id, partial);
                    }
                    Ok(Recovery::Published(output)) => {
                        state = State::Completed;
                        progress = 1.;
                        service.results.insert(task.id, Ok(output));
                        cleanup.push((journal, task.destination.clone()));
                    }
                    Ok(Recovery::Empty) => (),
                    Err(_) => {
                        if state != State::NeedsLink {
                            state = State::Failed;
                        }
                        service.results.insert(task.id, Err(crate::tr_src!("downloads", "无法读取下载恢复记录")));
                    }
                }
            }
            service.destinations.insert(task.id, task.destination);
            service
                .queue
                .restore(task.id, task.name, source, state, progress);
        }
        service.storage = Some(store);
        if !cleanup.is_empty() && service.persist() {
            for (journal, dest) in cleanup {
                let _ = http::cleanup(&journal, &dest);
            }
        }
        service
    }

    fn persist(&mut self) -> bool {
        let Some(store) = &self.storage else {
            return false;
        };
        let snapshot = Snapshot::new(
            self.queue.is_paused(),
            self.queue
                .tasks()
                .iter()
                .filter_map(|task| {
                    let destination = self.destinations.get(&task.id)?.clone();
                    Some(Record {
                        id: task.id,
                        name: task.name.clone(),
                        state: task.state,
                        destination,
                        source: (task.state != State::Completed)
                            .then(|| {
                                task.source
                                    .as_ref()
                                    .and_then(|source| source.recoverable_url())
                                    .map(str::to_owned)
                            })
                            .flatten(),
                        output: self
                            .results
                            .get(&task.id)
                            .and_then(|value| value.as_ref().ok())
                            .cloned(),
                    })
                })
                .collect(),
        );
        self.storage_notice = store.save(&snapshot).err().map(|_| crate::tr_src!("downloads", "无法保存下载队列"));
        self.storage_notice.is_none()
    }

    pub(crate) fn contains_unfinished(&self, source: &bosun_download::Source) -> bool {
        self.queue.tasks().iter().any(|task| task.state != State::Completed && task.source.as_ref() == Some(source))
    }

    pub(crate) fn destination(&self) -> Option<&std::path::Path> {
        self.destination.as_deref()
    }

    pub(crate) fn accepts_downloads(&self) -> bool {
        self.destination.is_some() && self.storage.is_some() && self.storage_notice.is_none()
    }

    pub(crate) fn enqueue(&mut self, sources: Vec<bosun_download::Source>, cx: &mut Context<Self>) {
        if self.destination.is_some() && self.storage.is_some() {
            self.update_queue(cx, |queue, now| queue.enqueue(sources, now));
        }
    }

    pub(crate) fn set_connections(&mut self, connections: usize) {
        self.connections = connections.clamp(1, MAX_CONNECTIONS);
    }

    pub(crate) fn connections(&self) -> usize {
        self.connections
    }

    /// Settings written through any path end up in settings.json; pick up a changed
    /// connection count when a queue operation is about to dispatch work.
    fn sync_connections(&mut self) {
        if let Some(path) = self.settings_path.as_deref().filter(|path| path.is_file()) {
            self.connections = configured_connections(Some(path));
        }
    }

    fn update_queue(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut Queue, Instant)) {
        self.sync_connections();
        update(&mut self.queue, Instant::now());
        if let Some(dest) = self.destination.as_ref() {
            for task in self.queue.tasks() {
                self.destinations
                    .entry(task.id)
                    .or_insert_with(|| dest.clone());
            }
        }
        self.persist();
        self.dispatch(cx);
        cx.notify();
        if self.ticker.is_none() && (self.queue.has_running() || !self.active.is_empty()) {
            self.ticker = Some(cx.spawn(async |service, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(175))
                        .await;
                    let running = service
                        .update(cx, |service, cx| {
                            service.queue.tick(Instant::now());
                            for (&id, progress) in &service.active {
                                let total = progress.total.load(Relaxed);
                                let bytes = progress.bytes.load(Relaxed);
                                let unknown = total == u64::MAX;
                                if unknown {
                                    service.indeterminate.insert(id);
                                } else {
                                    service.indeterminate.remove(&id);
                                }
                                service.queue.update_task(id, |task| {
                                    if !unknown && total > 0 {
                                        task.progress =
                                            (bytes as f64 / total as f64).clamp(0., 1.) as f32;
                                    }
                                });
                            }
                            service.dispatch(cx);
                            cx.notify();
                            service.queue.has_running() || !service.active.is_empty()
                        })
                        .unwrap_or(false);
                    if !running {
                        break;
                    }
                }
                let _ = service.update(cx, |service, _| service.ticker = None);
            }));
        }
    }

    fn dispatch(&mut self, cx: &mut Context<Self>) {
        let Some(store) = &self.storage else {
            return;
        };
        for task in self.queue.tasks() {
            if task.state != State::Running {
                if let Some(progress) = self.active.get(&task.id) {
                    progress.paused.store(true, Relaxed);
                }
            }
        }
        if self.storage_notice.is_some() {
            return;
        }
        let slots = MAX_ACTIVE.saturating_sub(self.active.len());
        let ready: Vec<_> = self
            .queue
            .tasks()
            .iter()
            .filter(|task| task.state == State::Running && !self.active.contains_key(&task.id))
            .filter_map(|task| {
                Some((
                    task.id,
                    task.source.clone()?,
                    self.destinations.get(&task.id)?.clone(),
                ))
            })
            .take(slots)
            .collect();
        for (id, source, dest) in ready {
            let progress = Arc::new(Progress::default());
            progress.total.store(u64::MAX, Relaxed);
            self.active.insert(id, progress.clone());
            self.results.remove(&id);
            self.indeterminate.insert(id);
            let partial = self.partials.remove(&id);
            let connections = self.connections;
            let store = store.clone();
            let journal = store.journal(id);
            let forbidden = self.forbidden.clone();
            cx.spawn(async move |service, cx| {
                let outcome = cx
                    .background_spawn(async move {
                        let Ok(dest) = dest.canonicalize() else {
                            return Outcome::Failed(partial, crate::tr_src!("downloads", "下载目录不可用"));
                        };
                        let canonical = dest.to_string_lossy().to_ascii_lowercase();
                        if forbidden
                            .iter()
                            .filter_map(|path| path.canonicalize().ok())
                            .any(|path| {
                                let denied = path.to_string_lossy().to_ascii_lowercase();
                                canonical == denied
                                    || canonical
                                        .strip_prefix(&denied)
                                        .is_some_and(|s| s.starts_with('\\'))
                            })
                        {
                            return Outcome::Failed(partial, crate::tr_src!("downloads", "下载目录不能位于更新或安装目录"));
                        }
                        // Hold the data directory lease until the worker has closed its files.
                        let _lease = store;
                        let partial = match partial {
                            Some(partial) => Some(partial),
                            None => match http::recover(&journal, &dest) {
                                Ok(Recovery::Partial(partial)) => Some(partial),
                                Ok(Recovery::Published(output)) => {
                                    return Outcome::Complete(output)
                                }
                                Ok(Recovery::Empty) => None,
                                Err(_) => return Outcome::Failed(None, crate::tr_src!("downloads", "无法读取下载恢复记录")),
                            },
                        };
                        http::transfer_with_connections(
                            &source,
                            &dest,
                            partial,
                            &progress,
                            Some(journal),
                            connections,
                        )
                    })
                    .await;
                let _ = service.update(cx, |service, cx| service.finish(id, outcome, cx));
            })
            .detach();
        }
    }

    fn finish(&mut self, id: u64, outcome: Outcome, cx: &mut Context<Self>) {
        let stopping = self
            .active
            .remove(&id)
            .is_some_and(|progress| progress.paused.load(Relaxed));
        self.indeterminate.remove(&id);
        match outcome {
            Outcome::Paused(partial) => {
                self.partials.insert(id, partial);
            }
            Outcome::NeedsLink(partial) => {
                self.partials.insert(id, partial);
                self.queue.update_task(id, |task| {
                    task.state = State::NeedsLink;
                    task.source = None;
                });
            }
            Outcome::Failed(partial, reason) => {
                if let Some(partial) = partial {
                    self.partials.insert(id, partial);
                }
                if !stopping {
                    self.queue
                        .update_task(id, |task| task.state = State::Failed);
                    self.results.insert(id, Err(reason));
                }
            }
            Outcome::Complete(path) => {
                self.results.insert(id, Ok(path));
                self.queue.update_task(id, |task| {
                    task.state = State::Completed;
                    task.progress = 1.;
                });
            }
        }
        self.update_queue(cx, |queue, now| queue.tick(now));
        if self.storage_notice.is_none() && self.results.get(&id).is_some_and(Result::is_ok) {
            if let Some((store, dest)) = self.storage.as_ref().zip(self.destinations.get(&id)) {
                let _ = http::cleanup(&store.journal(id), dest);
            }
        }
    }

    fn replace_source(&mut self, id: u64, source: bosun_download::Source, cx: &mut Context<Self>) {
        let Some((store, dest)) = self.storage.as_ref().zip(self.destinations.get(&id)) else {
            return;
        };
        if !self
            .queue
            .tasks()
            .iter()
            .any(|task| task.id == id && task.state == State::NeedsLink)
        {
            return;
        }
        if http::cleanup(&store.journal(id), dest).is_err() {
            self.results.insert(id, Err(crate::tr_src!("downloads", "无法清理旧的暂存记录")));
            cx.notify();
            return;
        }
        self.partials.remove(&id);
        self.results.remove(&id);
        self.update_queue(cx, |queue, now| {
            queue.update_task(id, |task| {
                task.name = source.name();
                task.source = Some(source);
                task.state = State::Queued;
                task.progress = 0.;
            });
            queue.tick(now);
        });
    }

    pub(crate) fn probe(&self) -> serde_json::Value {
        let configured = self
            .settings_path
            .as_deref()
            .filter(|path| path.is_file())
            .map(|path| configured_connections(Some(path)))
            .unwrap_or(self.connections);
        serde_json::json!({
            "paused": self.queue.is_paused(),
            "connections": configured,
            "tasks": self.queue.tasks().iter().map(|task| {
                let connections = self
                    .active
                    .get(&task.id)
                    .map(|progress| progress.connections.load(Relaxed) as usize)
                    .or_else(|| self.partials.get(&task.id).map(Partial::connections))
                    .unwrap_or(0);
                serde_json::json!({
                    "id": task.id, "state": label(task.state), "progress": task.progress,
                    "connections": connections,
                })
            }).collect::<Vec<_>>(),
        })
    }
}

pub(crate) struct Page {
    service: Entity<Service>,
    root: gpui::WeakEntity<crate::RootView>,
    focus: FocusHandle,
    input_focus: FocusHandle,
    input: Entity<Editor>,
    draft: Vec<Draft>,
    composing: bool,
    replacement: Option<u64>,
    notice: Option<SharedString>,
    _changes: gpui::Subscription,
}

impl Page {
    pub(crate) fn new(
        service: Entity<Service>,
        root: gpui::WeakEntity<crate::RootView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let input_focus = cx.focus_handle();
        let input = cx.new(|_| Editor::text_field(input_focus.clone()));
        let changes = cx.observe(&service, |_, _, cx| cx.notify());
        Self {
            service,
            root,
            focus: cx.focus_handle(),
            input_focus,
            input,
            draft: Vec::new(),
            composing: false,
            replacement: None,
            notice: None,
            _changes: changes,
        }
    }

    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composing = true;
        self.replacement = None;
        window.focus(&self.input_focus, cx);
        cx.notify();
    }

    fn append(&mut self, text: &str, cx: &mut Context<Self>) {
        let input = self
            .draft
            .iter()
            .map(|row| row.line.as_str())
            .chain(std::iter::once(text))
            .collect::<Vec<_>>()
            .join("\n");
        self.draft = parse_batch(&input);
        self.notice = None;
        cx.notify();
    }

    fn add_input(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.input.read(cx).committed_search_text() else {
            return false;
        };
        let text = text.to_owned();
        if !text.trim().is_empty() {
            self.append(&text, cx);
            self.input.update(cx, |input, cx| {
                input.set_search_text("");
                cx.notify();
            });
        }
        true
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Ok(text) = bosun_win::clipboard::read_text() {
            self.append(&text, cx);
        } else {
            self.notice = Some(crate::tr_src!("downloads", "剪贴板中没有可读取的文本").into());
            cx.notify();
        }
    }

    fn submit(&mut self, only_valid: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.add_input(cx) {
            return;
        }
        let sources: Vec<_> = self
            .draft
            .iter()
            .filter_map(|row| row.result.clone().ok())
            .collect();
        if sources.is_empty() || (!only_valid && sources.len() != self.draft.len()) {
            self.notice = Some(
                if sources.is_empty() {
                    crate::tr_src!("downloads", "请填写至少一个有效的 HTTP(S) 链接")
                } else {
                    crate::tr_src!("downloads", "请检查链接，也可以仅添加有效项")
                }
                .into(),
            );
            cx.notify();
            return;
        }
        if let Some(id) = self.replacement {
            if sources.len() != 1 {
                self.notice = Some(crate::tr_src!("downloads", "请只提供一个有效链接").into());
                cx.notify();
                return;
            }
            let source = sources.into_iter().next().unwrap();
            self.service
                .update(cx, |service, cx| service.replace_source(id, source, cx));
            self.replacement = None;
        } else {
            self.service
                .update(cx, |service, cx| service.enqueue(sources, cx));
        }
        self.draft.retain(|row| row.result.is_err());
        self.notice = None;
        self.composing = !self.draft.is_empty();
        if !self.composing {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub(crate) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn key(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        typed: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.input_focus.is_focused(window) || self.input.read(cx).has_composition() {
            return false;
        }
        let handled = match (key, modifiers.control) {
            ("v", true) => match bosun_win::clipboard::read_text() {
                Ok(text) if text.contains(['\r', '\n']) => {
                    self.append(&text, cx);
                    true
                }
                Ok(text) => self.input.update(cx, |input, cx| {
                    let inserted = input.insert_text(&text);
                    cx.notify();
                    inserted
                }),
                Err(_) => true,
            },
            ("enter", false) => self.add_input(cx),
            _ => self.input.update(cx, |input, cx| {
                let handled = input.search_key(key, modifiers, typed).unwrap_or(false);
                if handled {
                    cx.notify();
                }
                handled
            }),
        };
        if handled {
            window.notify_text_selection_changed(&self.input_focus);
        }
        handled
    }

    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.key(
            &event.keystroke.key,
            event.keystroke.modifiers,
            None,
            window,
            cx,
        ) {
            cx.stop_propagation();
        }
    }

    fn remove_draft(&mut self, index: usize, cx: &mut Context<Self>) {
        let remaining = self
            .draft
            .iter()
            .enumerate()
            .filter_map(|(row, item)| (row != index).then_some(item.line.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        self.draft = parse_batch(&remaining);
        self.notice = None;
        cx.notify();
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let invalid = self.draft.iter().filter(|row| row.result.is_err()).count();
        let count = self.draft.len();
        let preview = uniform_list(
            "download-batch-links",
            self.draft.len(),
            cx.processor(|page, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| {
                        let row = &page.draft[index];
                        div()
                            .w_full()
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .child(row.line.clone()),
                            )
                            .children(
                                row.result
                                    .as_ref()
                                    .err()
                                    .map(|error| div().text_color(theme::danger()).child(*error)),
                            )
                            .child(
                                div()
                                    .id(("download-remove-link", index))
                                    .size(px(22.))
                                    .flex_shrink_0()
                                    .rounded(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(theme::row_hover_background()))
                                    .child(icon("close", 12., theme::icon_color()))
                                    .on_click(cx.listener(move |page, _, _, cx| {
                                        page.remove_draft(index, cx)
                                    })),
                            )
                    })
                    .collect()
            }),
        )
        .w_full()
        .h(px(self.draft.len().min(4) as f32 * 24.));
        div()
            .id("download-form")
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(7.))
            .p(px(10.))
            .border_1()
            .border_color(theme::input_border())
            .child(div().child(if count == 0 {
                crate::tr_src!("downloads", "输入一个 HTTP(S) 链接，或一次粘贴多行").into()
            } else {
                crate::tr_src_args!("downloads", "{} 个链接可加入 · {} 个需检查", "{arg0} 个链接可加入 · {arg1} 个需检查", &[("arg0", &(count - invalid)), ("arg1", &(invalid))])
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("download-url")
                            .flex()
                            .flex_1()
                            .min_w(px(115.))
                            .h(px(29.))
                            .px(px(7.))
                            .items_center()
                            .rounded(px(4.))
                            .bg(theme::field(false))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|page, _, window, cx| {
                                    window.focus(&page.input_focus, cx);
                                }),
                            )
                            .child(self.input.clone()),
                    )
                    .child(
                        button("download-add-line", crate::tr_src!("downloads", "添加链接")).on_click(cx.listener(
                            |page, _, _, cx| {
                                page.add_input(cx);
                            },
                        )),
                    )
                    .child(
                        button("download-paste-batch", crate::tr_src!("downloads", "粘贴多行"))
                            .on_click(cx.listener(|page, _, _, cx| page.paste(cx))),
                    ),
            )
            .child(preview)
            .children(
                self.notice
                    .clone()
                    .map(|notice| div().text_color(theme::danger()).child(notice)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        button(
                            "download-submit",
                            if self.replacement.is_some() {
                                crate::tr_src!("downloads", "更新并继续")
                            } else {
                                crate::tr_src!("downloads", "加入队列")
                            },
                        )
                        .on_click(
                            cx.listener(|page, _, window, cx| page.submit(false, window, cx)),
                        ),
                    )
                    .children((invalid > 0 && count > invalid).then(|| {
                        button("download-submit-valid", crate::tr_src!("downloads", "仅添加有效项")).on_click(
                            cx.listener(|page, _, window, cx| page.submit(true, window, cx)),
                        )
                    }))
                    .child(button("download-close-form", crate::tr_src!("downloads", "取消")).on_click(cx.listener(
                        |page, _, window, cx| {
                            page.composing = false;
                            page.replacement = None;
                            page.draft.clear();
                            page.notice = None;
                            page.input.update(cx, |input, cx| {
                                input.set_search_text("");
                                cx.notify();
                            });
                            window.focus(&page.focus, cx);
                            cx.notify();
                        },
                    ))),
            )
    }
}

impl Focusable for Page {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.service.read(cx);
        let queue = &state.queue;
        let subtitle = state.destination.as_ref().map_or_else(
            || crate::tr_src!("downloads", "下载目录不可用").to_owned(),
            |path| crate::tr_src_args!("downloads", "保存到 {}", "保存到 {arg0}", &[("arg0", &(path.display()))]),
        );
        let storage_notice = state.storage_notice;
        let can_create = state.destination.is_some() && state.storage.is_some();
        let paused = queue.is_paused();
        let empty = queue.tasks().is_empty();
        let rows = uniform_list(
            "download-queue",
            queue.tasks().len(),
            cx.processor(|page, range: std::ops::Range<usize>, _, cx| {
                let service = page.service.clone();
                range
                    .map(|index| {
                        let snapshot = service.read(cx);
                        let task = &snapshot.queue.tasks()[index];
                        let result = snapshot.results.get(&task.id).cloned();
                        let unknown = snapshot.indeterminate.contains(&task.id);
                        let root = page.root.clone();
                        let (id, state, progress) = (task.id, task.state, task.progress);
                        let percent = if unknown {
                            "—".to_owned()
                        } else {
                            format!("{:.0}%", progress * 100.)
                        };
                        let action = match state {
                            State::Completed | State::NeedsLink => None,
                            State::Paused => Some((crate::tr_src!("downloads", "继续"), false)),
                            State::Failed => Some((crate::tr_src!("downloads", "重试"), false)),
                            State::Queued | State::Running => Some((crate::tr_src!("downloads", "暂停"), true)),
                        };
                        div().w_full().h(px(54.)).py(px(3.)).child(
                            div()
                                .w_full()
                                .h_full()
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .px(px(9.))
                                .rounded(px(5.))
                                .bg(theme::settings_card())
                                .child(icon("document", 16., theme::icon_color()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(theme::text_primary())
                                                .child(task.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(3.))
                                                .rounded_full()
                                                .overflow_hidden()
                                                .bg(theme::divider())
                                                .child(
                                                    div()
                                                        .w(gpui::relative(progress))
                                                        .h_full()
                                                        .bg(theme::accent()),
                                                ),
                                        ),
                                )
                                .child(
                                    div().text_color(theme::text_secondary()).child(
                                        result
                                            .as_ref()
                                            .and_then(|outcome| outcome.as_ref().err())
                                            .copied()
                                            .unwrap_or(label(state)),
                                    ),
                                )
                                .child(
                                    div()
                                        .w(px(34.))
                                        .text_right()
                                        .text_color(theme::text_secondary())
                                        .child(percent),
                                )
                                .child(
                                    div()
                                        .w(px(76.))
                                        .children((state == State::NeedsLink).then(|| {
                                            button(("download-update-link", id), crate::tr_src!("downloads", "更新链接"))
                                                .on_click(cx.listener(
                                                    move |page, _, window, cx| {
                                                        page.begin(window, cx);
                                                        page.replacement = Some(id);
                                                        page.draft.clear();
                                                        page.notice = None;
                                                        page.input.update(cx, |input, cx| {
                                                            input.set_search_text("");
                                                            cx.notify();
                                                        });
                                                    },
                                                ))
                                        }))
                                        .children(result.and_then(Result::ok).map(|path| {
                                            button(("locate-download", id), crate::tr_src!("downloads", "定位")).on_click(
                                                move |_, window, cx| {
                                                    let _ = root.update(cx, |root, cx| {
                                                        root.locate_search_result(
                                                            &path.to_string_lossy(),
                                                            window,
                                                            cx,
                                                        )
                                                    });
                                                },
                                            )
                                        }))
                                        .children(action.map(|(caption, pause)| {
                                            let service = service.clone();
                                            button(("download-task", id), caption).on_click(
                                                move |_, _, cx| {
                                                    service.update(cx, |service, cx| {
                                                        service.update_queue(cx, |queue, now| {
                                                            queue.set_task_paused(id, pause, now);
                                                        })
                                                    });
                                                },
                                            )
                                        })),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h(px(0.))
        .w_full();
        div()
            .id("downloads-page")
            .track_focus(&self.focus)
            .flex_1()
            .min_h(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .text_size(px(12.))
            .text_color(theme::text_secondary())
            .on_key_down(cx.listener(|page, event, window, cx| page.handle_key(event, window, cx)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .text_color(theme::text_primary())
                            .child(crate::tr_src!("downloads", "下载管理器")),
                    )
                    .child(div().flex_1())
                    .children(can_create.then(|| {
                        button("download-new", crate::tr_src!("downloads", "新建下载"))
                            .on_click(cx.listener(|page, _, window, cx| page.begin(window, cx)))
                    }))
                    .children((!empty).then(|| {
                        button(
                            "download-toggle-queue",
                            if paused {
                                crate::tr_src!("downloads", "继续队列")
                            } else {
                                crate::tr_src!("downloads", "暂停队列")
                            },
                        )
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.service.update(cx, |service, cx| {
                                service
                                    .update_queue(cx, |queue, now| queue.set_paused(!paused, now));
                            })
                        }))
                    })),
            )
            .child(div().truncate().child(subtitle))
            .child(div().truncate().child(crate::tr_src_args!("downloads", "并行连接：最多 {} 个（服务器不支持分段时回退单连接）", "并行连接：最多 {arg0} 个（服务器不支持分段时回退单连接）", &[("arg0", &(state.connections()))])))
            .children(storage_notice.map(|notice| div().text_color(theme::danger()).child(notice)))
            .children(self.composing.then(|| self.form(cx)))
            .children((empty && !self.composing).then(|| {
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::tr_src!("downloads", "暂无下载。选择「新建下载」可批量粘贴链接。"))
            }))
            .children((!empty).then_some(rows))
    }
}

fn button(id: impl Into<gpui::ElementId>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(8.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .bg(theme::settings_card())
        .text_color(theme::text_primary())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .child(label)
}

fn label(state: State) -> &'static str {
    match state {
        State::Queued => crate::tr_src!("downloads", "排队中"),
        State::Running => crate::tr_src!("downloads", "下载中"),
        State::Paused => crate::tr_src!("downloads", "已暂停"),
        State::Completed => crate::tr_src!("downloads", "已完成"),
        State::Failed => crate::tr_src!("downloads", "失败"),
        State::NeedsLink => crate::tr_src!("downloads", "需要更新链接"),
    }
}
