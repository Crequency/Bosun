//! 祖先列只保存导航内容。活动列复用窗格现有的选择、拖放、预览与操作队列。
use super::*;
use bosun_win::drives::{DriveInfo, DriveState};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default, Clone)]
struct Targets {
    band: Option<(f32, f32, f32, f32)>,
    grid: Option<(f32, f32, f32, usize)>,
    lane: Rc<Cell<Option<Bounds<Pixels>>>>,
    rows: Rc<RefCell<Vec<(Bounds<Pixels>, usize)>>>,
    items: Rc<Vec<Item>>,
    ancestor: bool,
    folded: bool,
    header_height: Pixels,
}

#[derive(Clone)]
struct Item {
    name: String,
    spec: IconSpec,
    hidden: bool,
    drive: Option<usize>,
    entry: Option<Entry>,
}
impl Item {
    fn entry(e: &Entry) -> Self {
        Self {
            name: e.name.to_string(),
            spec: IconSpec::from_entry(e),
            hidden: e.attrs.hidden,
            drive: None,
            entry: Some(e.clone()),
        }
    }
}
struct Lane {
    result: Receiver<Result<Vec<Item>, String>>,
    cancel: Arc<AtomicBool>,
    items: Rc<Vec<Item>>,
    status: String,
    scroll: UniformListScrollHandle,
    highlighted: Option<String>,
}

struct ScrollAnchor {
    path: PathBuf,
    offset: f32,
    highlighted: Option<String>,
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Lane {
    fn load(path: PathBuf, hidden: bool) -> Self {
        let (tx, result) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::spawn(move || {
            let mut entries = Vec::new();
            let result = FsSource.enumerate(
                &path,
                &mut |e| {
                    if hidden || !e.attrs.hidden {
                        entries.push(Item::entry(&e));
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
                            b.spec
                                .is_dir
                                .cmp(&a.spec.is_dir)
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
            status: crate::tr_src!("filePanel", "正在加载…").into(),
            scroll: Default::default(),
            highlighted: None,
        }
    }
}

pub(super) struct UpperBand {
    blank_click: bool,
    bounds: Bounds<Pixels>,
    start: Point<Pixels>,
    start_y: f32,
    pointer: Point<Pixels>,
    cell_width: f32,
    base: HashSet<u32>,
    rect: Option<(f32, f32, f32, f32)>,
}

pub(super) struct Browser {
    pub(super) upper_press: bool,
    pub(super) upper_band: Option<UpperBand>,
    targets: Vec<(String, Targets)>,
    pub focus: Option<usize>,
    pub(super) press: Option<(Point<Pixels>, String)>,
    pub(super) pending_drag: Option<String>,
    lanes: HashMap<PathBuf, Lane>,
    options: (bool, bool),
    pub stack: accordion::Stack,
    drives: Rc<Vec<DriveInfo>>,
    drive_scroll: UniformListScrollHandle,
    departure: Option<(PathBuf, Vec<Item>)>,
    current_path: Option<PathBuf>,
    offsets: std::collections::VecDeque<ScrollAnchor>,
    pub ratio: f32,
    current: Rc<Vec<Item>>,
    generation: Option<u64>,
    current_scroll: UniformListScrollHandle,
    pub upper_cols: usize,
    upper_height: f32,
    upper_anchor: Option<usize>,
    revealed_row: Option<usize>,
    current_x: gpui::ScrollHandle,
    preview_x: gpui::ScrollHandle,
}
impl Default for Browser {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            upper_band: None,
            upper_press: false,
            focus: None,
            press: None,
            pending_drag: None,
            lanes: HashMap::new(),
            options: (false, false),
            stack: Default::default(),
            drives: Default::default(),
            drive_scroll: Default::default(),
            departure: None,
            current_path: None,
            offsets: Default::default(),
            ratio: 0.35,
            current: Default::default(),
            generation: None,
            current_scroll: Default::default(),
            upper_cols: 1,
            upper_height: theme::ROW_HEIGHT,
            upper_anchor: None,
            revealed_row: None,
            current_x: Default::default(),
            preview_x: Default::default(),
        }
    }
}

impl FilePanel {
    fn upper_scroll(&self) -> f32 {
        -f32::from(
            self.browser
                .current_scroll
                .0
                .borrow()
                .base_handle
                .offset()
                .y,
        )
    }

    fn upper_hit(&self, start: Point<Pixels>, bounds: Bounds<Pixels>, width: f32) -> Option<usize> {
        let x = f32::from(start.x - bounds.origin.x);
        let start_y = f32::from(start.y - bounds.origin.y) + self.upper_scroll();
        let col = (x / width) as usize;
        let row = (start_y / self.browser.upper_height) as usize;
        let cols = self.browser.upper_cols;
        let index = row * cols + col;
        (col < cols && index < self.model.row_count()).then_some(index)
    }

    fn upper_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        bounds: Bounds<Pixels>,
        width: f32,
        cx: &mut Context<RootView>,
    ) -> MouseDownOutcome {
        let start = event.position;
        self.suppress_click_row = None;
        self.drag_press = None;
        self.browser.upper_band = None;
        self.browser.upper_press = false;
        let hit = self.upper_hit(start, bounds, width);
        if let Some(row) = hit {
            self.browser.focus = Some(row);
            let allow_band = self.press_file_row(row, event, cx);
            self.scroll_anim = None;
            self.scroll_to_model_row(row);
            if !allow_band {
                self.browser.upper_press = self.drag_press.is_some();
                return MouseDownOutcome::None;
            }
        } else if blank_click_clears_all(event.click_count) {
            return MouseDownOutcome::ClearAllPanes;
        }
        self.browser.upper_band = Some(UpperBand {
            blank_click: hit.is_none() && !event.modifiers.control,
            bounds,
            start,
            start_y: f32::from(start.y - bounds.origin.y) + self.upper_scroll(),
            pointer: start,
            cell_width: width,
            base: if event.modifiers.control {
                self.model.selection_snapshot()
            } else {
                HashSet::new()
            },
            rect: None,
        });
        MouseDownOutcome::None
    }

    fn update_upper_band(&mut self, pointer: Point<Pixels>) -> bool {
        let scroll = self.upper_scroll();
        let b = &mut self.browser;
        let Some(band) = &mut b.upper_band else {
            return false;
        };
        if band.rect.is_none()
            && !band_threshold_reached(
                f32::from(pointer.x - band.start.x),
                f32::from(pointer.y - band.start.y),
            )
        {
            return false;
        }
        band.pointer = pointer;
        let origin = band.bounds.origin;
        let x0 = f32::from(band.start.x - origin.x);
        let y0 = band.start_y - scroll;
        let x = f32::from(pointer.x - origin.x).clamp(0., f32::from(band.bounds.size.width));
        let y = f32::from(pointer.y - origin.y).clamp(0., f32::from(band.bounds.size.height));
        let rect = (
            x.min(x0),
            y.min(y0),
            (x - x0).abs().max(1.),
            (y - y0).abs().max(1.),
        );
        band.rect = Some(rect);
        let cells = Self::grid_band_cells(
            rect,
            self.model.row_count(),
            scroll,
            b.upper_cols,
            b.upper_height,
            band.cell_width,
        );
        let indices: Vec<_> = cells
            .iter()
            .filter_map(|&i| self.model.entry_index_at(i as usize))
            .collect();
        self.model.select_band_indices(&indices, &band.base);
        // 反向拖动时也不能让选中项联动把上方网格拉回起点。
        b.revealed_row = self.model.current_row();
        b.focus = b.revealed_row;
        self.dirty = true;
        true
    }

    pub(super) fn upper_band_tick(&mut self) -> bool {
        let Some(band) = &self.browser.upper_band else {
            return false;
        };
        let pointer = band.pointer;
        let height = f32::from(band.bounds.size.height);
        let y = f32::from(pointer.y - band.bounds.origin.y);
        let overflow = y - y.clamp(0., height);
        if overflow == 0. || band.rect.is_none() {
            return false;
        }
        let b = &self.browser;
        let max = (self.model.row_count().div_ceil(b.upper_cols) as f32 * b.upper_height - height)
            .max(0.);
        let scroll = self.upper_scroll();
        let next = (scroll + auto_scroll_step(overflow)).clamp(0., max);
        if next == scroll {
            return false;
        }
        b.current_scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(-next)));
        self.update_upper_band(pointer)
    }

    pub(super) fn zoom_upper(&mut self, level: i32, cx: &mut Context<RootView>) -> i32 {
        let level = theme::clamp_zoom(level);
        if self.active_tab_state().combined_top_zoom != level {
            let b = &mut self.browser;
            let offset = -f32::from(b.current_scroll.0.borrow().base_handle.offset().y);
            let first = (offset / b.upper_height).floor() as usize * b.upper_cols;
            b.upper_anchor.get_or_insert(b.focus.unwrap_or(first));
            self.active_tab_state_mut().combined_top_zoom = level;
            self.dirty = true;
            cx.notify();
        }
        level
    }

    pub(super) fn remember_browser_departure(&mut self, location: &Location) {
        self.browser.departure = None;
        let (Some(previous), Location::Fs(next)) = (&self.path, location) else {
            return;
        };
        if !self.is_browser() || next == previous || !previous.starts_with(next) {
            return;
        }
        // 退场只重绘刚离开的可视行，不再访问旧目录或接收输入。
        let rows = if self.view_mode == "combined" {
            let offset = self
                .browser
                .current_scroll
                .0
                .borrow()
                .base_handle
                .offset()
                .y;
            let start = (-f32::from(offset) / self.browser.upper_height).max(0.) as usize
                * self.browser.upper_cols;
            self.browser
                .current
                .iter()
                .skip(start)
                .take(72)
                .cloned()
                .collect()
        } else {
            let start = (self.scroll_offset() / f32::from(theme::row_height())) as usize;
            (start..self.model.row_count())
                .take(72)
                .filter_map(|i| self.model.entry_at(i))
                .map(Item::entry)
                .collect()
        };
        self.browser.departure = Some((previous.clone(), rows));
    }

    pub(super) fn lane_offsets(&self) -> [f32; 3] {
        [
            -f32::from(self.browser.current_x.offset().x),
            -f32::from(
                self.browser
                    .current_scroll
                    .0
                    .borrow()
                    .base_handle
                    .offset()
                    .y,
            ),
            -f32::from(self.browser.preview_x.offset().x),
        ]
    }

    pub(super) fn browser_drop(&self, point: Point<Pixels>) -> Option<(&str, Bounds<Pixels>)> {
        if !self.is_browser() || self.everything.active() {
            return None;
        }
        for (path, hits) in self.browser.targets.iter().rev() {
            let Some(lane) = hits.lane.get().filter(|b| b.contains(&point)) else {
                continue;
            };
            let top = lane.origin.y + hits.header_height;
            let bottom = lane.origin.y + lane.size.height
                - px(if hits.ancestor { accordion::LIP } else { 0. });
            if hits.folded
                || point.y < top
                || point.y >= bottom
                || (!hits.ancestor && point.x < lane.origin.x + px(5.))
            {
                return None;
            }
            let rows = hits.rows.borrow();
            if let Some((rect, target)) = rows.iter().find(|(b, _)| b.contains(&point)) {
                let item = hits.items.get(*target)?;
                let left = rect.origin.x.max(lane.origin.x);
                let right = (rect.origin.x + rect.size.width).min(lane.origin.x + lane.size.width);
                let row_top = rect.origin.y.max(top);
                let row_bottom = (rect.origin.y + rect.size.height).min(bottom);
                return Some((
                    &item.spec.path,
                    Bounds {
                        origin: gpui::point(left, row_top),
                        size: gpui::size(right - left, row_bottom - row_top),
                    },
                ));
            }
            return (!path.is_empty()).then_some((
                path,
                Bounds {
                    origin: gpui::point(lane.origin.x, top),
                    size: gpui::size(lane.size.width, bottom - top),
                },
            ));
        }
        None
    }
    fn select_upper(&mut self, row: usize, modifiers: Modifiers, cx: &mut Context<RootView>) {
        self.browser.focus = Some(row);
        if modifiers.shift {
            self.select_range(row, modifiers.control, cx);
        } else if modifiers.control {
            self.model.focus_row(row);
        } else {
            self.select_only(row, cx);
        }
        self.scroll_anim = None;
        self.scroll_to_model_row(row);
    }

    pub(super) fn browser_key(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        cx: &mut Context<RootView>,
    ) -> bool {
        if self.view_mode != "combined" || self.everything.active() {
            return false;
        }
        if key == "tab" && !modifiers.control {
            self.browser.focus = if self.browser.focus.is_some() || self.browser.current.is_empty()
            {
                None
            } else {
                self.model.current_row().or(Some(0))
            };
        } else if let Some(i) = self.browser.focus {
            let len = self.browser.current.len();
            let cols = self.browser.upper_cols;
            let grid = self.active_tab_state().combined_top_zoom != -1;
            let page = self
                .browser
                .targets
                .iter()
                .find(|(_, t)| !t.ancestor)
                .and_then(|(_, t)| t.lane.get().map(|b| b.size.height - t.header_height))
                .map_or(1, |height| {
                    (f32::from(height) / self.browser.upper_height) as usize
                });
            match key {
                "up" | "down" | "home" | "end" | "pageup" | "pagedown" | "left" | "right"
                    if grid || !matches!(key, "left" | "right") =>
                {
                    if let Some(row) = grid_navigation_target(key, Some(i), len, cols, page) {
                        self.select_upper(row, modifiers, cx);
                    }
                }
                _ if modifiers.control => return false,
                "enter" | "right" => {
                    if let Some(item) = self.browser.current.get(i) {
                        if item.spec.is_dir || key == "enter" {
                            self.open_item(item.spec.path.clone(), item.spec.is_dir, cx);
                        }
                    }
                }
                "left" | "backspace" => return self.go_up(cx),
                _ => return false,
            }
        } else {
            return false;
        }
        if let Some(i) = self.browser.focus {
            self.browser
                .current_scroll
                .scroll_to_item(i / self.browser.upper_cols, ScrollStrategy::Nearest);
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
            self.browser.stack.reset();
            self.browser.lanes.clear();
            self.browser.targets.clear();
            self.browser.focus = None;
            self.browser.upper_band = None;
            self.browser.current = Default::default();
            self.browser.generation = None;
            return;
        }
        for lane in self.browser.lanes.values_mut() {
            if let Ok(result) = lane.result.try_recv() {
                match result {
                    Ok(items) => {
                        lane.status = if items.is_empty() { crate::tr_src!("filePanel", "空文件夹") } else { "" }.into();
                        lane.items = Rc::new(items);
                    }
                    Err(e) => lane.status = e,
                }
                cx.notify();
            }
        }
    }
}

fn label(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        return crate::tr_src!("filePanel", "此电脑").into();
    }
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
            if path.as_os_str().is_empty() {
                "hard-drive"
            } else {
                "folder-open"
            },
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
    cx: &mut Context<RootView>,
) -> Box<dyn Fn(&ExternalPaths, &mut Window, &mut gpui::App)> {
    Box::new(cx.listener(move |root, paths: &ExternalPaths, window, cx| {
        let position = window.mouse_position();
        let Some(target) = root
            .panel_for(&pid)
            .browser_drop(position)
            .map(|(path, _)| path.to_owned())
        else {
            return;
        };
        let preference = drop_preference(root.settings());
        let sources = root.file_drag_sources(paths);
        root.activate_pane(&pid, cx);
        root.panel_mut_for(&pid).drop_into(
            &sources,
            target,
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
    drives: Rc<Vec<DriveInfo>>,
    highlight: Option<String>,
    scroll: &UniformListScrollHandle,
    targets: Targets,
    columns: Option<DetailColumns>,
    horizontal: &gpui::ScrollHandle,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let items = targets.items.clone();
    let grid = targets.grid;
    let current = !targets.ancestor;
    let band_pid = pid.clone();
    let overlay = targets.band.map(band_box);
    let (cell_width, _, row_height, cols) = grid.unwrap_or((0., 16., theme::ROW_HEIGHT, 1));
    let key = SharedString::from(format!("lane-{pid}-{}-{row_height}", path.display()));
    let details_width = columns.as_ref().map(|c| c.name + c.total);
    let header = columns.as_ref().map(lane_header);
    // 上方列表由外层横向滚动，行本身要显示全部元数据，避免下方的列偏移重复生效。
    let mut columns = columns;
    if let Some(layout) = columns.as_mut().filter(|_| current) {
        layout.offset = 0.;
        layout.viewport = layout.total;
    }
    let list = uniform_list(
        key.clone(),
        items.len().div_ceil(cols),
        cx.processor(move |root, range: std::ops::Range<usize>, window, cx| {
            targets.rows.borrow_mut().clear();
            range
                .map(|row| {
                    let mut line = div().flex().w_full().h(px(row_height));
                    for i in row * cols..((row + 1) * cols).min(items.len()) {
                        let item = &items[i];
                        if current && (grid.is_some() || columns.is_some()) {
                            let rows = targets.rows.clone();
                            let content = if let Some(layout) = &columns {
                                render_details_row(root, &pid, i, layout, true, cx)
                            } else {
                                render_icon_cell(root, &pid, i, cell_width, true, cx)
                            };
                            line = line.child(
                                div()
                                    .relative()
                                    .h_full()
                                    .when(grid.is_some(), |s| s.w(px(cell_width)).flex_shrink_0())
                                    .when(grid.is_none(), |s| s.flex_1().min_w(px(0.)))
                                    .when(item.spec.is_dir, |s| {
                                        s.child(
                                            canvas(
                                                move |bounds, _, _| {
                                                    rows.borrow_mut().push((bounds, i))
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .inset_0(),
                                        )
                                    })
                                    .child(content),
                            );
                            continue;
                        }
                        let selected = highlight
                            .as_ref()
                            .is_some_and(|h| h.eq_ignore_ascii_case(&item.spec.path));
                        let id = pid.clone();
                        let target = item.spec.path.clone();
                        let parent = path.clone();
                        let dir = item.spec.is_dir;
                        let drive = item.drive.and_then(|i| drives.get(i));
                        let path_is_drive = drive.is_some();
                        let ready = drive.is_none_or(|d| d.state == DriveState::Ready);
                        let icon = if let Some(d) = drive {
                            root.left
                                .drive_icon(d, (16. * window.scale_factor()).round() as u32)
                                .map(|image| icons::icon_element(image, 16.))
                                .unwrap_or_else(|| {
                                    icon_font::icon("hard-drive", 16., theme::icon_color())
                                        .into_any_element()
                                })
                        } else {
                            root.small_icon(&pid, &item.spec, &item.name, dir, cx)
                        };
                        let details = columns.as_ref().zip(item.entry.as_ref());
                        let sizes = &root.panel_for(&pid).sizes;
                        let cells = details
                            .into_iter()
                            .flat_map(|(columns, entry)| {
                                columns.cells.iter().map(move |&(column, width)| {
                                    detail_cell(column.value(entry, sizes), width, column.right())
                                })
                            })
                            .collect::<Vec<_>>();
                        let name_width = columns
                            .as_ref()
                            .map(|columns| (columns.name - 24.).max(40.));
                        let tip = drive.map(|d| d.title()).unwrap_or_else(|| target.clone());
                        let press_id = id.clone();
                        let press_path = target.clone();
                        let rows = targets.rows.clone();
                        let cell = div()
                            .id(("browser-item", i))
                            .h(px(row_height))
                            .flex_1()
                            .min_w(px(0.))
                            .px(px(4.))
                            .py(px(1.))
                            .relative()
                            .when(dir && ready, |s| {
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
                                    if current || !ready || path_is_drive {
                                        return;
                                    }
                                    root.panel_mut_for(&press_id).browser.press =
                                        Some((event.position, press_path.clone()));
                                }),
                            )
                            .child(
                                div()
                                    .id(("browser-target", i))
                                    .flex()
                                    .items_center()
                                    .gap(px(if columns.is_some() { 0. } else { 6. }))
                                    .size_full()
                                    .px(px(6.))
                                    .rounded(px(4.))
                                    .when(!current, |s| s.cursor_pointer())
                                    .text_size(px(12.))
                                    .text_color(if !ready || item.hidden {
                                        theme::text_hidden()
                                    } else {
                                        theme::text_primary()
                                    })
                                    .when(selected, |s| {
                                        s.bg(theme::row_selected_background())
                                            .border_l_2()
                                            .border_color(theme::accent())
                                    })
                                    .when(!selected, |s| s.hover(|s| s.bg(theme::list_row_hover())))
                                    .tooltip(toolbar_tip(tip))
                                    .child(icon)
                                    .when_some(drive, |s, d| {
                                        let ratio = d.used_ratio().unwrap_or(0.);
                                        s.relative()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .text_size(px(12.))
                                                    .child(item.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(theme::text_secondary())
                                                    .child(if ready && d.total > 0 {
                                                        crate::tr_src_args!("filePanel", "{} 可用", "{arg0} 可用", &[("arg0", &(bosun_core::entry::format_size(d.free)))])
                                                    } else {
                                                        "—".into()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .absolute()
                                                    .bottom(px(1.))
                                                    .left(px(30.))
                                                    .right(px(6.))
                                                    .h(px(2.))
                                                    .bg(theme::divider())
                                                    .child(div().h_full().w(relative(ratio)).bg(
                                                        if ratio > 0.9 {
                                                            theme::danger()
                                                        } else {
                                                            theme::accent()
                                                        },
                                                    )),
                                            )
                                    })
                                    .when(drive.is_none(), |s| {
                                        s.child(
                                            div()
                                                .when_some(name_width, |s, width| {
                                                    s.w(px(width)).flex_shrink_0()
                                                })
                                                .when(name_width.is_none(), |s| s.flex_1())
                                                .min_w(px(0.))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(item.name.clone()),
                                        )
                                    })
                                    .when(dir && ready, |s| {
                                        let s = if drive.is_none() && columns.is_none() {
                                            s.child(icon_font::icon(
                                                "chevron-right",
                                                11.,
                                                theme::text_secondary(),
                                            ))
                                        } else {
                                            s
                                        };
                                        s.drag_over::<ExternalPaths>(|s, _, _, _| {
                                            s.bg(theme::view_mode_active_background())
                                        })
                                    })
                                    .children(cells)
                                    .on_click(cx.listener(
                                        move |root, e: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            if !ready || (!current && dir && e.click_count() > 1) {
                                                return;
                                            }
                                            root.activate_pane(&id, cx);
                                            let p = root.panel_mut_for(&id);
                                            if current {
                                                if !p.model.entry_at(i).is_some_and(|entry| {
                                                    entry.path.as_ref() == target.as_str()
                                                }) {
                                                    return;
                                                }
                                                root.row_clicked_for(&id, i, e, window, cx);
                                            } else if dir {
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
                                        },
                                    )),
                            )
                            .into_any_element();
                        line = line.child(cell);
                    }
                    line.into_any_element()
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(scroll)
    .flex_1()
    .min_h(px(0.));
    div()
        .flex_1()
        .min_h(px(0.))
        .relative()
        .when(details_width.is_some(), |s| {
            let x = horizontal.clone();
            s.child(content::capture_wheel(cx.listener(
                move |_, event: &ScrollEvent, _, cx| {
                    let Some(dx) = content::shift_delta(event) else {
                        return;
                    };
                    let next = (x.offset().x + dx).clamp(-x.max_offset().x, px(0.));
                    x.set_offset(point(next, px(0.)));
                    cx.stop_propagation();
                    cx.notify();
                },
            )))
        })
        .child(
            div()
                .id(SharedString::from(format!("lane-details-{key}")))
                .size_full()
                .when(details_width.is_some(), |s| {
                    s.overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(horizontal)
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .h_full()
                        .when_some(details_width, |s, width| s.min_w(px(width + 22.)))
                        .children(header)
                        .child(list),
                ),
        )
        .when(current, |s| {
            let header_height = if details_width.is_some() {
                theme::header_height()
            } else {
                px(0.)
            };
            let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
            let measured = bounds.clone();
            let right_bounds = bounds.clone();
            let right_down = band_pid.clone();
            let right_up = band_pid.clone();
            let right_out = band_pid.clone();
            let down = band_pid.clone();
            let moving = band_pid.clone();
            let on_move = cx.listener(move |root, e: &MouseMoveEvent, _, cx| {
                let p = root.panel_mut_for(&moving);
                if p.browser.upper_press && e.pressed_button == Some(MouseButton::Left) {
                    p.list_mouse_move(&moving, e, cx);
                } else if e.pressed_button != Some(MouseButton::Left) {
                    if std::mem::take(&mut p.browser.upper_press) {
                        p.drag_press = None;
                    }
                    if p.browser.upper_band.take().is_some() {
                        cx.notify();
                    }
                } else if p.update_upper_band(e.position) {
                    root.ensure_band_autoscroll(&moving, cx);
                    cx.notify();
                }
            });
            let on_up = cx.listener(move |root, e: &MouseUpEvent, _, cx| {
                let p = root.panel_mut_for(&band_pid);
                if std::mem::take(&mut p.browser.upper_press) {
                    p.list_mouse_up(e, cx);
                    return;
                }
                let moved = p.update_upper_band(e.position);
                let blank = p
                    .browser
                    .upper_band
                    .take()
                    .is_some_and(|band| band.blank_click);
                if moved {
                    if let Some(row) = p.model.current_row() {
                        p.scroll_anim = None;
                        p.scroll_to_model_row(row);
                    }
                    cx.notify();
                    cx.stop_propagation();
                } else if blank {
                    root.blank_click_single(&band_pid, cx);
                }
            });
            s.overflow_hidden()
                .children(overlay.map(|rect| {
                    div()
                        .absolute()
                        .inset_0()
                        .top(header_height)
                        .overflow_hidden()
                        .child(rect)
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |root, e: &MouseDownEvent, window, cx| {
                        if let Some(bounds) = bounds.get().filter(|b| b.contains(&e.position)) {
                            root.focus_content_pane(&down, window, cx);
                            root.begin_pointer_gesture();
                            let width = grid.map_or(f32::from(bounds.size.width).max(1.), |g| g.0);
                            if root
                                .panel_mut_for(&down)
                                .upper_mouse_down(e, bounds, width, cx)
                                == MouseDownOutcome::ClearAllPanes
                            {
                                root.clear_all_pane_selections(cx);
                            }
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |root, e: &MouseDownEvent, window, cx| {
                        let Some(bounds) = right_bounds.get().filter(|b| b.contains(&e.position))
                        else {
                            return;
                        };
                        root.focus_content_pane(&right_down, window, cx);
                        let panel = root.panel_mut_for(&right_down);
                        let width = grid.map_or(f32::from(bounds.size.width).max(1.), |g| g.0);
                        let row = panel.upper_hit(e.position, bounds, width);
                        panel.select_for_menu(row, cx);
                        panel.browser.focus = row;
                        root.prepare_file_menu(&right_down, e.modifiers.shift);
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Right,
                    cx.listener(move |root, _, _, _| {
                        if root.is_active_pane(&right_out) {
                            root.prepared_file_menu = None;
                        }
                    }),
                )
                .on_mouse_up(
                    MouseButton::Right,
                    cx.listener(move |root, e: &MouseUpEvent, _, cx| {
                        let target = if root.panel_for(&right_up).model.visible_selected_count() > 0
                        {
                            "selection"
                        } else {
                            "background"
                        };
                        if let Err(err) = root.show_file_menu(
                            &right_up,
                            target,
                            e.position,
                            e.modifiers.shift,
                            cx,
                        ) {
                            root.panel_mut_for(&right_up).status_message = Some(err);
                            cx.notify();
                        }
                    }),
                )
                .child(
                    canvas(
                        move |b, _, _| measured.set(Some(b)),
                        move |_, _, window, _| {
                            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    on_move(e, window, cx);
                                }
                            });
                            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture
                                    && e.button == MouseButton::Left
                                {
                                    on_up(e, window, cx);
                                }
                            });
                        },
                    )
                    .absolute()
                    .inset_0()
                    .top(header_height),
                )
        })
        .into_any_element()
}

fn lane_header(columns: &DetailColumns) -> AnyElement {
    div()
        .h(theme::header_height())
        .flex_shrink_0()
        .flex()
        .items_center()
        .px(px(10.))
        .border_b_1()
        .border_color(theme::divider())
        .child(detail_cell(crate::tr_src!("filePanel", "名称").to_owned(), columns.name, false))
        .children(
            columns
                .cells
                .iter()
                .map(|&(c, w)| detail_cell(crate::i18n::lookup_dynamic("filePanel", c.1).unwrap_or(c.1).to_owned(), w, c.right())),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .id("lane-column-header")
        .on_click(|_, _, cx| cx.stop_propagation())
        .into_any_element()
}

fn detail_cell(value: String, width: f32, right: bool) -> impl IntoElement {
    div()
        .w(px(width))
        .flex_shrink_0()
        .pl(px(7.))
        .pr(px(12.))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(12.))
        .text_color(theme::text_secondary())
        .when(right, |s| s.text_right())
        .child(value)
}

fn edge(active: bool, folded: bool) -> impl IntoElement {
    // 在前一层内部投影，避免半透明材质叠加后透出被遮挡的文字。
    let alpha = match (theme::is_dark(), active) {
        (true, true) => 100,
        (true, false) => 80,
        (false, true) => 42,
        (false, false) => 30,
    };
    div()
        .absolute()
        .right(px(0.))
        .top(px(0.))
        .bottom(px(0.))
        .w(px(if folded {
            8.
        } else if active {
            17.
        } else {
            13.
        }))
        .bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(gpui::rgba(0), 0.),
            gpui::linear_color_stop(gpui::rgba(alpha), 1.),
        ))
        .child(
            div()
                .absolute()
                .right(px(0.))
                .h_full()
                .w(px(1.))
                .bg(theme::divider()),
        )
}

fn expand_button(
    pid: &str,
    path: &Path,
    expanded: bool,
    cx: &mut Context<RootView>,
) -> impl IntoElement {
    let id = pid.to_owned();
    let own = path.to_owned();
    let text = if own.as_os_str().is_empty() {
        crate::tr_src!("filePanel", "此电脑").into()
    } else {
        own.display().to_string()
    };
    div()
        .id(SharedString::from(format!("expand-{pid}-{text}")))
        .absolute()
        .bottom(px(3.))
        .left(px(3.))
        .size(px(accordion::LIP - 5.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .rounded(px(5.))
        .when(expanded, |s| s.bg(theme::view_mode_active_background()))
        .hover(|s| s.bg(theme::row_hover_background()))
        .tooltip(toolbar_tip({
            let action = if expanded { crate::tr_src!("filePanel", "恢复自动布局") } else { crate::tr_src!("filePanel", "展开此层") };
            crate::tr_src_args!("filePanel", "{} · {text}", "{action} · {text}", &[("action", &action), ("text", &(text))])
        }))
        .child(icon_font::icon(
            if expanded {
                "chevron-left"
            } else {
                "chevron-right"
            },
            14.,
            if expanded {
                theme::accent()
            } else {
                theme::text_secondary()
            },
        ))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |root, _, _, cx| {
            let stack = &mut root.panel_mut_for(&id).browser.stack;
            stack.expanded = (!expanded).then(|| own.clone());
            root.panel_mut_for(&id).browser.preview_x = Default::default();
            cx.notify();
            cx.stop_propagation();
        }))
}

pub(super) fn width_handle(
    pid: &str,
    viewport: f32,
    left: f32,
    width: f32,
    pressed: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let id = pid.to_owned();
    let dots = div()
        .absolute()
        .bottom(px(2.))
        .left(px(5.))
        .w(px(16.))
        .h(px(16.))
        .children(
            (0..3)
                .flat_map(|x| (0..3).map(move |y| (x, y)))
                .filter(|&(x, y)| x <= y)
                .map(|(x, y)| {
                    div()
                        .absolute()
                        .left(px(3. + 4. * x as f32))
                        .top(px(3. + 4. * y as f32))
                        .size(px(2.))
                        .rounded_full()
                        .bg(if !pressed {
                            theme::text_secondary()
                        } else if theme::is_dark() {
                            theme::text_primary()
                        } else {
                            gpui::rgb(0x92989e)
                        })
                }),
        );
    let grab = move |root: &mut RootView,
                     e: &MouseDownEvent,
                     _: &mut Window,
                     cx: &mut Context<RootView>| {
        let p = root.panel_mut_for(&id);
        p.browser.press = None;
        p.browser.pending_drag = None;
        if e.click_count >= 2 {
            p.controls.drag = None;
            p.browser.stack.ratio = None;
            p.browser.stack.expanded = None;
            p.dirty = true;
            root.save_session();
        } else {
            p.begin_column_drag(Some(content::Drag::Current {
                origin: f32::from(e.position.x),
                width,
                viewport: viewport.max(1.),
                original: p.browser.stack.ratio,
                expanded: p.browser.stack.expanded.clone(),
            }));
        }
        cx.notify();
        cx.stop_propagation();
    };
    div()
        .id(SharedString::from(format!("active-width-{pid}")))
        .absolute()
        .left(px(left - 4.))
        .top(px(0.))
        .bottom(px(0.))
        .w(px(9.))
        .cursor_ew_resize()
        .occlude()
        .tooltip(toolbar_tip(crate::tr_src!("filePanel", "拖动调整当前层宽度 · 双击复位")))
        .child(
            div()
                .absolute()
                .left(px(4.))
                .w(px(1.))
                .h_full()
                .bg(theme::divider()),
        )
        .child(
            div()
                .id(SharedString::from(format!("active-grip-{pid}")))
                .absolute()
                .bottom(px(0.))
                .left(px(0.))
                .w(px(24.))
                .h(px(23.))
                .occlude()
                .cursor_ew_resize()
                .rounded(px(4.))
                .on_mouse_down(MouseButton::Left, cx.listener(grab.clone()))
                .child(dots),
        )
        .on_mouse_down(MouseButton::Left, cx.listener(grab))
        .into_any_element()
}

pub(super) fn render(
    p: &mut FilePanel,
    pid: &str,
    rect: Rect,
    drives: &[DriveInfo],
    pace: crate::motion::Pace,
    window: &Window,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let Some(current) = p.path.clone() else {
        return div().into_any_element();
    };
    let combined = p.view_mode == "combined";
    let top_zoom = p.active_tab_state().combined_top_zoom;
    let hidden = p.model.show_hidden();
    let browser = &mut p.browser;
    browser.targets.clear();
    if browser.options != (combined, hidden) {
        browser.lanes.clear();
        browser.stack.reset();
        browser.options = (combined, hidden);
    }
    if browser.stack.update(
        &current,
        rect.width,
        matches!(p.controls.drag, Some(content::Drag::Current { .. })),
        pace,
        Instant::now(),
    ) {
        window.request_animation_frame();
    }
    if browser.stack.outgoing.is_none() {
        browser.departure = None;
    }
    let preview = browser.stack.expanded.is_some();
    let width = if combined || preview {
        rect.width
    } else {
        browser.stack.painted.last().map_or(0., |layer| layer.left)
    };
    let layers = &browser.stack.painted;
    if browser.current_path.as_ref() != Some(&current) {
        browser.upper_anchor = None;
        browser.revealed_row = None;
        browser.current_x = Default::default();
        browser.current = Default::default();
        browser.generation = None;
        if let Some(previous) = browser
            .current_path
            .replace(current.clone())
            .filter(|_| combined)
        {
            let offset = f32::from(browser.current_scroll.0.borrow().base_handle.offset().y);
            browser.offsets.retain(|anchor| anchor.path != previous);
            browser.offsets.push_front(ScrollAnchor {
                path: previous,
                offset,
                highlighted: None,
            });
        }
        browser.current_scroll = Default::default();
        let restore_offset = browser
            .lanes
            .get(&current)
            .map(|lane| f32::from(lane.scroll.0.borrow().base_handle.offset().y))
            .or_else(|| {
                browser
                    .offsets
                    .iter()
                    .find(|anchor| anchor.path == current)
                    .map(|anchor| anchor.offset)
            });
        if let Some(offset) = restore_offset {
            browser
                .current_scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.), px(offset)));
        }
        browser.offsets.truncate(64);
    }
    browser.lanes.retain(|path, lane| {
        if layers.iter().any(|l| l.path == *path && path != &current) {
            return true;
        }
        let y = f32::from(lane.scroll.0.borrow().base_handle.offset().y);
        browser.offsets.retain(|anchor| &anchor.path != path);
        browser.offsets.push_front(ScrollAnchor {
            path: path.clone(),
            offset: y,
            highlighted: lane.highlighted.clone(),
        });
        browser.offsets.truncate(64);
        false
    });
    browser.drives = Rc::new(drives.to_vec());
    let mut strip = div()
        .relative()
        .flex_shrink_0()
        .w(px(width.max(0.)))
        .min_h(px(0.))
        .overflow_hidden();
    for (i, layer) in layers.iter().enumerate() {
        let path = layer.path.as_path();
        let active = path == current;
        if (active && !combined && !preview) || layer.width < 1. {
            continue;
        }
        let pc = path.as_os_str().is_empty();
        let expanded = browser.stack.expanded.as_deref() == Some(path);
        let folded = !active && !expanded && layer.width <= accordion::LIP + 4.;
        let grid = (active && combined && !preview && top_zoom != -1)
            .then(|| grid_geometry(top_zoom, layer.width));
        if active && (preview || browser.generation != Some(p.model.revision())) {
            browser.upper_band = None;
        }
        let full = !pc && (expanded || (active && !preview && grid.is_none()));
        let columns = full.then(|| p.details.clone().layout(layer.width, false));
        let id = pid.to_string();
        let own = path.to_owned();
        let key = SharedString::from(format!("browser-{pid}-{}", path.display()));
        let text = path.to_string_lossy().into_owned();
        let mut targets = Targets {
            band: browser.upper_band.as_ref().and_then(|b| b.rect),
            grid,
            ancestor: !active,
            folded,
            header_height: theme::header_height() * if full { 2. } else { 1. },
            ..Targets::default()
        };
        let bounds = targets.lane.clone();
        let hover_id = id.clone();
        let zoom_id = id.clone();
        let blank_id = id.clone();
        let blank_path = own.clone();
        let mut clip = div()
            .id(key)
            .absolute()
            .left(px(layer.left))
            .top(px(0.))
            .w(px(layer.width))
            .overflow_hidden()
            .h_full()
            .when(active && combined && !preview, |s| {
                s.child(content::capture_wheel(cx.listener(
                    move |root, event: &ScrollEvent, _, cx| {
                        if !event.modifiers.control {
                            return;
                        }
                        let step = match event.delta {
                            ScrollDelta::Pixels(delta) => zoom_direction(0., f32::from(delta.y)),
                            ScrollDelta::Lines(delta) => {
                                zoom_direction(lines_to_angle(delta.y), 0.)
                            }
                        };
                        let panel = root.panel_mut_for(&zoom_id);
                        panel.zoom_upper(panel.active_tab_state().combined_top_zoom + step, cx);
                        cx.stop_propagation();
                    },
                )))
            })
            .when(active && preview, |s| {
                s.on_mouse_move(cx.listener(move |root, e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button.is_none() {
                        let stack = &mut root.panel_mut_for(&hover_id).browser.stack;
                        if stack.expanded.take().is_some() {
                            cx.notify();
                        }
                    }
                }))
            })
            .when(!active, |s| {
                s.on_click(cx.listener(move |root, _, _, cx| {
                    let p = root.panel_mut_for(&blank_id);
                    if blank_path.as_os_str().is_empty() {
                        let _ = p.navigate("thispc:", cx);
                    } else {
                        p.open_item(blank_path.to_string_lossy().into_owned(), true, cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }))
            })
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            );
        let mut lane = div()
            .flex()
            .flex_col()
            .w(px(if active {
                layer.width
            } else {
                layer.natural.max(layer.width)
            }))
            .h_full()
            .when(!active, |s| s.pb(px(accordion::LIP)))
            .child(
                div()
                    .id(("lane-title", i))
                    .cursor_pointer()
                    .tooltip(toolbar_tip(if pc {
                        crate::tr_src!("filePanel", "此电脑").to_string()
                    } else {
                        text.clone()
                    }))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        let p = root.panel_mut_for(&id);
                        p.browser.stack.expanded = None;
                        cx.stop_propagation();
                        if pc {
                            let _ = p.navigate("thispc:", cx);
                        } else if p.path.as_ref() != Some(&own) {
                            p.open_item(own.to_string_lossy().into_owned(), true, cx);
                        }
                        cx.notify();
                    }))
                    .child(if folded {
                        div()
                            .h(theme::header_height())
                            .flex()
                            .items_center()
                            .px(px(4.))
                            .text_size(px(11.))
                            .text_color(theme::text_secondary())
                            .child(label(path).chars().take(2).collect::<String>())
                            .into_any_element()
                    } else {
                        title(path, active)
                    }),
            );
        if active {
            let (_, _, height, cols) = grid.unwrap_or((0., 16., theme::ROW_HEIGHT, 1));
            browser.upper_cols = cols;
            browser.upper_height = height;
            if browser.generation != Some(p.model.revision()) && !p.model.loading() {
                let items = (0..p.model.row_count())
                    .filter_map(|index| p.model.entry_at(index))
                    .map(Item::entry)
                    .collect();
                browser.current = Rc::new(items);
                browser.generation = Some(p.model.revision());
            }
            if let Some(index) = browser.upper_anchor.take() {
                let row = index.min(browser.current.len().saturating_sub(1)) / cols;
                browser
                    .current_scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.), px(-(row as f32) * height)));
            }
            // 仅在当前项变化时联动滚动，保留两区独立浏览的位置。
            let row = p.model.current_row();
            if browser.revealed_row != row {
                browser.revealed_row = row;
                if let Some(i) = row {
                    browser
                        .current_scroll
                        .scroll_to_item(i / cols, ScrollStrategy::Nearest);
                }
                if browser.focus.is_some() {
                    browser.focus = row;
                }
            }
            if browser.current.is_empty() {
                lane = lane
                    .children(columns.as_ref().map(lane_header))
                    .child(status(if p.model.loading() {
                        crate::tr_src!("filePanel", "正在加载…")
                    } else {
                        crate::tr_src!("filePanel", "此文件夹为空")
                    }));
            } else {
                targets.items = browser.current.clone();
                lane = lane.child(lane_list(
                    pid.into(),
                    path.to_owned(),
                    browser.drives.clone(),
                    None,
                    &browser.current_scroll,
                    targets.clone(),
                    columns.clone(),
                    &browser.current_x,
                    cx,
                ));
            }
        } else if pc && !folded {
            targets.items = Rc::new(
                drives
                    .iter()
                    .enumerate()
                    .filter(|(_, d)| d.is_visible())
                    .map(|(index, d)| Item {
                        name: format!("{}:", d.letter),
                        drive: Some(index),
                        hidden: false,
                        entry: None,
                        spec: IconSpec {
                            path: d.root.clone(),
                            extension: String::new(),
                            is_dir: true,
                            modified: 0,
                            size: 0,
                        },
                    })
                    .collect(),
            );
            if targets.items.is_empty() {
                lane = lane.child(status(crate::tr_src!("filePanel", "正在读取磁盘…")))
            } else {
                lane = lane.child(lane_list(
                    pid.into(),
                    path.to_owned(),
                    browser.drives.clone(),
                    Some(layers[i + 1].path.to_string_lossy().replace('/', "\\")),
                    &browser.drive_scroll,
                    targets.clone(),
                    columns.clone(),
                    &browser.preview_x,
                    cx,
                ));
            }
        } else if !folded {
            let highlight = layers[i + 1].path.to_string_lossy().into_owned();
            let data = browser.lanes.entry(path.to_owned()).or_insert_with(|| {
                let mut lane = Lane::load(path.to_owned(), hidden);
                if let Some(anchor) = browser.offsets.iter().find(|anchor| anchor.path == path) {
                    lane.scroll
                        .0
                        .borrow()
                        .base_handle
                        .set_offset(point(px(0.), px(anchor.offset)));
                    lane.highlighted.clone_from(&anchor.highlighted);
                }
                lane
            });
            if data.highlighted.as_ref() != Some(&highlight) {
                if let Some(row) = data
                    .items
                    .iter()
                    .position(|e| e.spec.path.eq_ignore_ascii_case(&highlight))
                {
                    data.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
                }
                if !data.items.is_empty() {
                    data.highlighted = Some(highlight.clone());
                }
            }
            if data.items.is_empty() {
                lane = lane
                    .children(columns.as_ref().map(lane_header))
                    .child(status(&data.status));
            } else {
                targets.items = data.items.clone();
                lane = lane.child(lane_list(
                    pid.into(),
                    path.to_owned(),
                    browser.drives.clone(),
                    Some(highlight),
                    &data.scroll,
                    targets.clone(),
                    columns.clone(),
                    &browser.preview_x,
                    cx,
                ));
            }
        }
        clip = clip.on_drop(drop_handler(pid.into(), cx));
        browser.targets.push((text, targets));
        clip = clip.child(lane);
        if !active {
            clip = clip
                .child(edge(i + 2 == layers.len(), folded))
                .child(expand_button(pid, path, expanded, cx));
        }
        strip = strip.child(clip);
    }
    if !combined {
        return strip.h_full().into_any_element();
    }
    strip = strip.children(browser.outgoing());
    let height = (rect.height - 80.).max(60.);
    let ratio = browser.ratio;
    let id = pid.to_string();
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .h(px((ratio * height).min((height - 110.).max(48.))))
        .child(strip.flex_1().children((!preview).then(|| {
            width_handle(
                pid,
                rect.width,
                browser.stack.painted.last().map_or(0., |layer| layer.left),
                browser.stack.active_width(),
                matches!(p.controls.drag, Some(content::Drag::Current { .. })),
                cx,
            )
        })))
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
                            p.finish_browser_resize();
                            p.browser.ratio = 0.35;
                            root.save_session();
                            cx.notify();
                        } else {
                            p.begin_column_drag(Some(content::Drag::Split(
                                f32::from(e.position.y),
                                ratio,
                                height,
                            )));
                        }
                        cx.stop_propagation();
                    }),
                ),
        )
        .into_any_element()
}

impl Browser {
    pub(super) fn outgoing(&self) -> Option<AnyElement> {
        let layer = self
            .stack
            .outgoing
            .as_ref()
            .filter(|layer| layer.width >= 1.)?;
        let rows = self
            .departure
            .as_ref()
            .filter(|(path, _)| path == &layer.path)
            .map(|(_, rows)| rows.as_slice())
            .unwrap_or_default();
        Some(
            div()
                .absolute()
                .top(px(0.))
                .bottom(px(0.))
                .left(px(layer.left))
                .w(px(layer.width))
                .overflow_hidden()
                .occlude()
                .child(
                    div()
                        .w(px(layer.natural))
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(title(&layer.path, true))
                        .children(rows.iter().map(|row| {
                            div()
                                .h(theme::row_height())
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .px(px(10.))
                                .text_size(px(12.))
                                .text_color(if row.hidden {
                                    theme::text_hidden()
                                } else {
                                    theme::text_primary()
                                })
                                .child(icon_font::icon(
                                    if row.spec.is_dir {
                                        "folder"
                                    } else {
                                        "document"
                                    },
                                    16.,
                                    theme::icon_color(),
                                ))
                                .child(row.name.clone())
                        })),
                )
                .into_any_element(),
        )
    }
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
