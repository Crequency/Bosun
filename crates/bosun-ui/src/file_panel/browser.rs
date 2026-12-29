//! 祖先列只保存导航内容。活动列复用窗格现有的选择、拖放、预览与操作队列。
use super::*;
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default, Clone)]
struct Targets {
    lane: Rc<Cell<Option<Bounds<Pixels>>>>,
    rows: Rc<RefCell<Vec<(Bounds<Pixels>, usize)>>>,
}

#[derive(Clone)]
struct Item {
    name: String,
    path: String,
    dir: bool,
}
struct Lane {
    result: Receiver<Result<Vec<Item>, String>>,
    cancel: Arc<AtomicBool>,
    items: Rc<Vec<Item>>,
    status: String,
    scroll: UniformListScrollHandle,
    highlighted: Option<String>,
}
impl Drop for Lane {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Lane {
    fn load(path: PathBuf, folders: bool, hidden: bool) -> Self {
        let (tx, result) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::spawn(move || {
            let mut entries = Vec::new();
            let result = FsSource.enumerate(
                &path,
                &mut |e| {
                    if (!folders || e.is_dir()) && (hidden || !e.attrs.hidden) {
                        entries.push(Item {
                            dir: e.is_dir(),
                            name: e.name.into_string(),
                            path: e.path.into_string(),
                        });
                    }
                },
                &stop,
            );
            if stop.load(Ordering::Acquire) {
                return;
            }
            let _ = tx.send(
                result
                    .map(|_| {
                        entries.sort_by(|a, b| {
                            b.dir
                                .cmp(&a.dir)
                                .then_with(|| bosun_core::sort::natural_cmp(&a.name, &b.name))
                        });
                        entries
                    })
                    .map_err(|e| e.message()),
            );
        });
        Self {
            result,
            cancel,
            items: Default::default(),
            status: "正在加载…".into(),
            scroll: Default::default(),
            highlighted: None,
        }
    }
}

pub(super) struct Browser {
    targets: Vec<(String, Targets)>,
    pub focus: Option<usize>,
    pub(super) press: Option<(Point<Pixels>, String)>,
    pub(super) pending_drag: Option<String>,
    lanes: HashMap<PathBuf, Lane>,
    options: (bool, bool),
    pinned: Option<PathBuf>,
    pub ratio: f32,
    current: Rc<Vec<Item>>,
    generation: Option<u64>,
    current_scroll: UniformListScrollHandle,
}
impl Default for Browser {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            focus: None,
            press: None,
            pending_drag: None,
            lanes: HashMap::new(),
            options: (false, false),
            pinned: None,
            ratio: 0.35,
            current: Default::default(),
            generation: None,
            current_scroll: Default::default(),
        }
    }
}

impl FilePanel {
    pub(super) fn browser_drop(&self, point: Point<Pixels>) -> Option<(&str, Bounds<Pixels>)> {
        if !self.is_browser() || self.everything.active() {
            return None;
        }
        for (path, hits) in &self.browser.targets {
            let Some(lane) = hits.lane.get().filter(|b| b.contains(&point)) else {
                continue;
            };
            let rows = hits.rows.borrow();
            if let Some((rect, target)) = rows.iter().find(|(b, _)| b.contains(&point)) {
                let dest = self
                    .browser
                    .lanes
                    .get(Path::new(path))
                    .map(|l| &l.items)
                    .unwrap_or(&self.browser.current);
                if let Some(item) = dest.get(*target) {
                    return Some((&item.path, *rect));
                }
                return None;
            }
            return Some((path, lane));
        }
        None
    }
    pub(super) fn browser_key(&mut self, key: &str, cx: &mut Context<RootView>) -> bool {
        if self.view_mode != "combined" || self.everything.active() {
            return false;
        }
        if key == "tab" {
            self.browser.focus = if self.browser.focus.is_some() || self.browser.current.is_empty()
            {
                None
            } else {
                Some(0)
            };
        } else if let Some(i) = self.browser.focus {
            let len = self.browser.current.len();
            match key {
                "escape" => self.browser.focus = None,
                "up" => self.browser.focus = Some(i.saturating_sub(1)),
                "down" => self.browser.focus = Some((i + 1).min(len.saturating_sub(1))),
                "home" => self.browser.focus = Some(0),
                "end" => self.browser.focus = Some(len.saturating_sub(1)),
                "enter" | "right" => {
                    if let Some(item) = self.browser.current.get(i) {
                        self.open_item(item.path.clone(), true, cx);
                    }
                }
                "left" | "backspace" => return self.go_up(cx),
                _ => return true,
            }
        } else {
            return false;
        }
        if let Some(i) = self.browser.focus {
            self.browser
                .current_scroll
                .scroll_to_item(i, ScrollStrategy::Nearest);
        }
        cx.notify();
        true
    }
    pub(super) fn browser_drag(
        &mut self,
        pid: &str,
        e: &MouseMoveEvent,
        cx: &mut Context<RootView>,
    ) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.browser.press = None;
            return;
        }
        let Some((start, _)) = &self.browser.press else {
            return;
        };
        if f32::from(e.position.x - start.x)
            .abs()
            .max(f32::from(e.position.y - start.y).abs())
            < 5.
        {
            return;
        }
        let (_, path) = self.browser.press.take().unwrap();
        self.browser.pending_drag = Some(path);
        let pid = pid.to_owned();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            // 捕获阶段收到松手或切换目录后，不应再进入系统模态拖动循环。
            let Some(path) = this
                .update(cx, |root, _| {
                    root.panes
                        .get_mut(&pid)
                        .and_then(|p| p.browser.pending_drag.take())
                })
                .ok()
                .flatten()
            else {
                return;
            };
            let outcome = drag_drop::start_file_drag(&[path]);
            let _ = this.update(cx, |root, cx| {
                if let Some(p) = root.panes.get_mut(&pid) {
                    p.finish_drag_out(outcome, cx);
                }
            });
        })
        .detach();
    }
    pub(super) fn poll_browser(&mut self, cx: &mut Context<RootView>) {
        if !self.is_browser() || self.path.is_none() {
            self.browser.lanes.clear();
            self.browser.targets.clear();
            self.browser.focus = None;
            self.browser.current = Default::default();
            self.browser.generation = None;
            return;
        }
        for lane in self.browser.lanes.values_mut() {
            if let Ok(result) = lane.result.try_recv() {
                match result {
                    Ok(items) => {
                        lane.status = if items.is_empty() { "空文件夹" } else { "" }.into();
                        lane.items = Rc::new(items);
                    }
                    Err(e) => lane.status = e,
                }
                lane.highlighted = None;
                cx.notify();
            }
        }
    }
}

pub(super) fn active_width(width: f32) -> f32 {
    (width * 0.39).clamp(245., 420.).min(width * 0.78)
}

fn label(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
pub(super) fn title(path: &Path, active: bool) -> AnyElement {
    div()
        .h(theme::header_height())
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(10.))
        .border_b_1()
        .border_color(theme::divider())
        .text_size(px(12.))
        .text_color(if active {
            theme::accent()
        } else {
            theme::text_secondary()
        })
        .child(icon_font::icon(
            "folder-open",
            15.,
            if active {
                theme::accent()
            } else {
                theme::icon_color()
            },
        ))
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label(path)),
        )
        .into_any_element()
}

fn drop_handler(
    pid: String,
    path: String,
    cx: &mut Context<RootView>,
) -> Box<dyn Fn(&ExternalPaths, &mut Window, &mut gpui::App)> {
    Box::new(cx.listener(move |root, paths: &ExternalPaths, _, cx| {
        let preference = drop_preference(root.settings());
        let sources = root.file_drag_sources(paths);
        root.activate_pane(&pid, cx);
        root.panel_mut_for(&pid).drop_into(
            &sources,
            path.clone(),
            preference,
            drag_drop::current_modifiers(),
            cx,
        );
        root.clear_file_drag_hover(cx);
        root.end_file_drag();
        cx.stop_propagation();
    }))
}

fn lane_list(
    pid: String,
    path: PathBuf,
    items: Rc<Vec<Item>>,
    highlight: Option<String>,
    scroll: &UniformListScrollHandle,
    targets: Targets,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let key = SharedString::from(format!("lane-{pid}-{}", path.display()));
    uniform_list(
        key,
        items.len(),
        cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
            targets.rows.borrow_mut().clear();
            range
                .map(|i| {
                    let item = &items[i];
                    let selected = highlight
                        .as_ref()
                        .is_some_and(|h| h.eq_ignore_ascii_case(&item.path));
                    let id = pid.clone();
                    let target = item.path.clone();
                    let parent = path.clone();
                    let dir = item.dir;
                    let press_id = id.clone();
                    let press_path = target.clone();
                    let rows = targets.rows.clone();
                    div()
                        .id(("browser-item", i))
                        .h(theme::row_height())
                        .px(px(4.))
                        .py(px(1.))
                        .relative()
                        .when(dir, |s| {
                            s.child(
                                canvas(
                                    move |bounds, _, _| rows.borrow_mut().push((bounds, i)),
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |root, event: &MouseDownEvent, _, _| {
                                root.panel_mut_for(&press_id).browser.press =
                                    Some((event.position, press_path.clone()));
                            }),
                        )
                        .child(
                            div()
                                .id(("browser-target", i))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .size_full()
                                .px(px(6.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(theme::text_primary())
                                .when(selected, |s| s.bg(theme::view_mode_active_background()))
                                .hover(|s| s.bg(theme::row_hover_background()))
                                .tooltip(toolbar_tip(target.clone()))
                                .child(icon_font::icon(
                                    if dir { "folder" } else { "document" },
                                    15.,
                                    if selected {
                                        theme::accent()
                                    } else {
                                        theme::icon_color()
                                    },
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(item.name.clone()),
                                )
                                .when(dir, |s| {
                                    s.child(icon_font::icon(
                                        "chevron-right",
                                        11.,
                                        theme::text_secondary(),
                                    ))
                                    .drag_over::<ExternalPaths>(|s, _, _, _| {
                                        s.bg(theme::view_mode_active_background())
                                    })
                                    .on_drop(drop_handler(
                                        pid.clone(),
                                        target.clone(),
                                        cx,
                                    ))
                                })
                                .on_click(cx.listener(move |root, e: &ClickEvent, _, cx| {
                                    let p = root.panel_mut_for(&id);
                                    if dir {
                                        p.open_item(target.clone(), true, cx);
                                    } else if e.click_count() >= 2 {
                                        p.open_item(target.clone(), false, cx);
                                    } else {
                                        p.open_item(
                                            parent.to_string_lossy().into_owned(),
                                            true,
                                            cx,
                                        );
                                        p.select_path_after_load(target.clone());
                                    }
                                })),
                        )
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(scroll)
    .flex_1()
    .min_h(px(0.))
    .into_any_element()
}

pub(super) fn render(
    p: &mut FilePanel,
    pid: &str,
    rect: Rect,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Some(current) = p.path.clone() else {
        return div().into_any_element();
    };
    let combined = p.view_mode == "combined";
    let hidden = p.model.show_hidden();
    let width = if combined {
        rect.width
    } else {
        rect.width - active_width(rect.width)
    };
    let paths: Vec<_> = current.ancestors().skip(usize::from(!combined)).collect();
    let n = paths.len();
    let mut expanded = n.min((width / 174.).floor().max(1.) as usize).min(6);
    while expanded > 1 && expanded as f32 * 166. + (n - expanded).min(3) as f32 * 42. > width {
        expanded -= 1;
    }
    let narrow = (n - expanded)
        .min(3)
        .min(((width - expanded as f32 * 150.).max(0.) / 42.) as usize);
    let full = ((width - narrow as f32 * 42.) / expanded.max(1) as f32).max(40.);
    let browser = &mut p.browser;
    browser.targets.clear();
    if browser.options != (combined, hidden) {
        browser.lanes.clear();
        browser.options = (combined, hidden);
    }
    let mut visible: Vec<_> = paths.iter().take(expanded + narrow).copied().collect();
    if !visible
        .iter()
        .any(|path| browser.pinned.as_deref() == Some(path))
    {
        browser.pinned = None;
    }
    if let Some(i) = visible
        .iter()
        .position(|path| browser.pinned.as_deref() == Some(path))
    {
        if i >= expanded && expanded > 0 {
            visible.swap(i, expanded - 1);
        }
    }
    let wide = visible[..expanded].to_vec();
    browser
        .lanes
        .retain(|path, _| wide.contains(&path.as_path()) && path != &current);
    let mut strip = div()
        .flex()
        .flex_shrink_0()
        .w(px(if n == 0 { 0. } else { width }))
        .min_h(px(0.))
        .overflow_hidden();
    for (i, &path) in paths.iter().take(visible.len()).enumerate().rev() {
        let id = pid.to_string();
        let own = path.to_owned();
        let key = SharedString::from(format!("browser-{pid}-{}", path.display()));
        let text = path.to_string_lossy().into_owned();
        let targets = Targets::default();
        browser.targets.push((text.clone(), targets.clone()));
        let bounds = targets.lane.clone();
        let base = div()
            .id(key)
            .relative()
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::divider())
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .on_drop(drop_handler(pid.into(), text.clone(), cx));
        if !wide.contains(&path) {
            strip = strip.child(
                base.w(px(42.))
                    .items_center()
                    .pt(px(10.))
                    .gap(px(9.))
                    .cursor_pointer()
                    .tooltip(toolbar_tip(text))
                    .hover(|s| s.bg(theme::row_hover_background()))
                    .child(icon_font::icon("folder", 17., theme::icon_color()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_secondary())
                            .child(label(path).chars().take(2).collect::<String>()),
                    )
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.panel_mut_for(&id).browser.pinned = Some(own.clone());
                        cx.notify();
                    })),
            );
            continue;
        }
        let mut lane = base.w(px(full)).child(
            div()
                .id(("lane-title", i))
                .cursor_pointer()
                .tooltip(toolbar_tip(text))
                .on_click(cx.listener(move |root, _, _, cx| {
                    let p = root.panel_mut_for(&id);
                    p.browser.pinned = None;
                    if p.path.as_ref() != Some(&own) {
                        p.open_item(own.to_string_lossy().into_owned(), true, cx);
                    }
                    cx.notify();
                }))
                .child(title(path, path == current)),
        );
        if path == current {
            if browser.generation != Some(p.model.revision()) {
                let mut items: Vec<_> = p
                    .model
                    .directories()
                    .take(if p.model.loading() { 0 } else { usize::MAX })
                    .map(|e| Item {
                        name: e.name.to_string(),
                        path: e.path.to_string(),
                        dir: true,
                    })
                    .collect();
                items.sort_by(|a, b| bosun_core::sort::natural_cmp(&a.name, &b.name));
                browser.current = Rc::new(items);
                browser.generation = Some(p.model.revision());
                if p.model.loading() {
                    browser.current_scroll = Default::default();
                }
            }
            let selected = browser
                .focus
                .and_then(|i| browser.current.get(i))
                .map(|e| e.path.clone())
                .or_else(|| {
                    p.model
                        .current_row()
                        .and_then(|r| p.model.entry_at(r))
                        .map(|e| e.path.to_string())
                });
            if browser.focus.is_some() {
                lane = lane.border_1().border_color(theme::accent());
            }
            if browser.current.is_empty() {
                lane = lane.child(status(if p.model.loading() {
                    "正在加载…"
                } else {
                    "无子目录"
                }));
            } else {
                lane = lane.child(lane_list(
                    pid.into(),
                    path.to_owned(),
                    browser.current.clone(),
                    selected,
                    &browser.current_scroll,
                    targets,
                    cx,
                ));
            }
        } else {
            let highlight = if i == 0 { &current } else { paths[i - 1] };
            let highlight = highlight.to_string_lossy().into_owned();
            let data = browser
                .lanes
                .entry(path.to_owned())
                .or_insert_with(|| Lane::load(path.to_owned(), combined, hidden));
            if data.highlighted.as_ref() != Some(&highlight) {
                if let Some(row) = data
                    .items
                    .iter()
                    .position(|e| e.path.eq_ignore_ascii_case(&highlight))
                {
                    data.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
                }
                data.highlighted = Some(highlight.clone());
            }
            if data.items.is_empty() {
                lane = lane.child(status(&data.status));
            } else {
                lane = lane.child(lane_list(
                    pid.into(),
                    path.to_owned(),
                    data.items.clone(),
                    Some(highlight),
                    &data.scroll,
                    targets,
                    cx,
                ));
            }
        }
        strip = strip.child(lane);
    }
    if !combined {
        return strip.h_full().into_any_element();
    }
    let height = (rect.height - 80.).max(60.);
    let ratio = browser.ratio;
    let id = pid.to_string();
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .h(px((ratio * height).min((height - 110.).max(48.))))
        .child(strip.flex_1())
        .child(
            div()
                .id(SharedString::from(format!("browser-split-{pid}")))
                .flex_shrink_0()
                .h(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_ns_resize()
                .border_t_1()
                .border_color(theme::divider())
                .hover(|s| s.bg(theme::view_mode_active_background()))
                .child(
                    div()
                        .w(px(36.))
                        .h(px(3.))
                        .rounded_full()
                        .bg(theme::text_hidden()),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                        let p = root.panel_mut_for(&id);
                        if e.click_count == 2 {
                            p.browser.ratio = 0.35;
                            cx.notify();
                        } else {
                            p.controls.drag =
                                Some(content::Drag::Split(f32::from(e.position.y), ratio, height));
                        }
                        cx.stop_propagation();
                    }),
                ),
        )
        .into_any_element()
}

fn status(message: &str) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(10.))
        .text_color(theme::text_hidden())
        .text_size(px(12.))
        .child(message.to_string())
        .into_any_element()
}
