use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AnyWindowHandle, Bounds, Context, DispatchPhase, Div, Entity, ExternalPaths,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Stateful, WeakEntity, Window, canvas,
    div, point, prelude::*, px, size, uniform_list,
};

use crate::file_hash::{StatusPanel, StatusPanelView};
use crate::icon_font::icon;
use crate::icons::{self, IconSpec, IconState};
use crate::root::RootView;
use crate::status_bar::ToastKind;
use crate::theme;

pub(crate) struct Stash {
    file: PathBuf,
    paths: Vec<String>,
    selected: HashSet<String>,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    incoming: Option<Instant>,
    hovered: bool,
    added: Option<(usize, Instant)>,
    press: Option<Press>,
    dragging: bool,
    suppress_click: bool,
    pub(crate) popup_open: bool,
    pub(crate) popup_ticket: u64,
    pub(crate) panel_window: Option<AnyWindowHandle>,
    pub(crate) focus_transfer: Option<(isize, isize)>,
}

struct Press {
    origin: Point<Pixels>,
    owner: isize,
    paths: Vec<String>,
}

fn path_key(path: &str) -> String {
    path.replace('/', "\\")
        .trim_end_matches('\\')
        .to_uppercase()
}

fn append_paths(paths: &mut Vec<String>, incoming: impl IntoIterator<Item = String>) -> usize {
    let before = paths.len();
    let mut seen: HashSet<_> = paths.iter().map(|path| path_key(path)).collect();
    paths.extend(incoming.into_iter().filter(|path| {
        !path.contains('\0') && Path::new(path).is_absolute() && seen.insert(path_key(path))
    }));
    paths.len() - before
}

impl Stash {
    pub(crate) fn open(file: PathBuf) -> Self {
        let mut paths = Vec::new();
        if let Some(saved) = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
        {
            append_paths(&mut paths, saved);
        }
        Self {
            file,
            paths,
            selected: HashSet::new(),
            anchor: Rc::default(),
            incoming: None,
            hovered: false,
            added: None,
            press: None,
            dragging: false,
            suppress_click: false,
            popup_open: false,
            popup_ticket: 0,
            panel_window: None,
            focus_transfer: None,
        }
    }

    fn save(&mut self, next: Vec<String>) -> std::io::Result<()> {
        let parent = self
            .file
            .parent()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "stash file is inside the data directory"))?;
        std::fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(file.as_file_mut(), &next)?;
        file.flush()?;
        file.persist(&self.file)?;
        let remaining: HashSet<_> = next.iter().collect();
        self.selected.retain(|path| remaining.contains(path));
        self.paths = next;
        Ok(())
    }

    pub(crate) fn state(&self) -> serde_json::Value {
        serde_json::json!({
            "count": self.paths.len(),
            "paths": self.paths,
            "selected": self.selected.len(),
            "incoming": self.incoming.is_some(),
            "hovered": self.hovered,
            "popup": self.popup_open,
            "bounds": self.anchor.get().map(|bounds| [
                f32::from(bounds.origin.x), f32::from(bounds.origin.y),
                f32::from(bounds.size.width), f32::from(bounds.size.height)
            ]),
        })
    }

    fn contains(&self, position: Point<Pixels>) -> bool {
        self.anchor
            .get()
            .is_some_and(|bounds| bounds.contains(&position))
    }

    pub(crate) fn panel_is_active(&self) -> bool {
        self.focus_transfer
            .is_some_and(|(_, popup)| bosun_win::host_window::is_active(popup))
    }
}

impl RootView {
    fn stash_available(&self) -> bool {
        // The status bar is covered when a window modal is open.
        self.accepts_file_drop() && !self.stash.dragging
    }

    pub(crate) fn stash_hover(
        &mut self,
        position: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let incoming = position.is_some() && self.stash_available();
        let hovered = incoming && position.is_some_and(|point| self.stash.contains(point));
        if (self.stash.incoming.is_some(), self.stash.hovered) != (incoming, hovered) {
            self.stash.incoming =
                incoming.then(|| self.stash.incoming.unwrap_or_else(Instant::now));
            self.stash.hovered = hovered;
            cx.notify();
        }
        hovered
    }

    pub(crate) fn stash_drop_hit(&self, point: Point<Pixels>) -> bool {
        self.stash_available() && self.stash.contains(point)
    }

    pub(crate) fn stash_add(
        &mut self,
        paths: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut next = self.stash.paths.clone();
        let added = append_paths(&mut next, paths);
        if added == 0 {
            return true;
        }
        if let Err(error) = self.stash.save(next) {
            self.show_toast(crate::tr_src_args!("stash", "暂存栏保存失败 · {error}", "暂存栏保存失败 · {error}", &[("error", &(error))]), ToastKind::Error, cx);
            return false;
        }
        let now = Instant::now();
        self.stash.added = Some((added, now));
        let duration = self
            .motion_pace()
            .duration(740.)
            .max(Duration::from_millis(500));
        cx.spawn(async move |root, cx| {
            cx.background_executor().timer(duration).await;
            let _ = root.update(cx, |root, cx| {
                if root.stash.added.is_some_and(|(_, start)| start == now) {
                    root.stash.added = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn stash_remove(&mut self, path: Option<&str>, cx: &mut Context<Self>) {
        let remaining: Vec<_> = self
            .stash
            .paths
            .iter()
            .filter(|candidate| match path {
                Some(path) => candidate.as_str() != path,
                None => !self.stash.selected.contains(*candidate),
            })
            .cloned()
            .collect();
        if remaining.len() == self.stash.paths.len() {
            return;
        }
        if let Err(error) = self.stash.save(remaining) {
            self.show_toast(crate::tr_src_args!("stash", "暂存栏保存失败 · {error}", "暂存栏保存失败 · {error}", &[("error", &(error))]), ToastKind::Error, cx);
        }
        cx.notify();
    }

    fn toggle_stash_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stash.dragging || self.stash.suppress_click {
            return;
        }
        if self.stash.popup_open {
            self.close_stash_panel(cx);
        } else if let Some(anchor) = self.stash.anchor.get() {
            self.close_hash_panel(cx);
            self.stash.popup_open = true;
            self.stash.popup_ticket = self.stash.popup_ticket.wrapping_add(1);
            self.open_status_panel(StatusPanel::Stash, anchor, [440., 362.], window, cx);
            cx.notify();
        }
    }

    pub fn stash_panel_handle(&self) -> Option<AnyWindowHandle> {
        self.stash.panel_window
    }

    pub fn stash_panel_hwnd(&self, cx: &mut Context<Self>) -> Option<isize> {
        self.stash
            .panel_window?
            .update(cx, |_, window, _| bosun_win::host_window::hwnd_of(window))
            .ok()
            .flatten()
    }

    pub(crate) fn close_stash_panel(&mut self, cx: &mut Context<Self>) {
        if !self.stash.popup_open {
            return;
        }
        self.stash.popup_open = false;
        self.stash.press = None;
        if let Some((owner, popup)) = self.stash.focus_transfer.take() {
            bosun_win::host_window::transfer_focus(popup, owner);
        }
        if let Some(handle) = self.stash.panel_window.take() {
            self.retire_status_panel(handle, !self.stash.dragging, cx);
        }
        cx.notify();
    }

    fn arm_stash_drag(&mut self, origin: Point<Pixels>, owner: Option<isize>, path: Option<&str>) {
        let Some(owner) = owner else {
            return;
        };
        if self.stash.dragging {
            return;
        }
        self.stash.suppress_click = false;
        let paths = match path {
            Some(path) if !self.stash.selected.contains(path) => vec![path.to_owned()],
            Some(_) => self
                .stash
                .paths
                .iter()
                .filter(|path| self.stash.selected.contains(*path))
                .cloned()
                .collect(),
            None => self.stash.paths.clone(),
        };
        self.stash.press = (!paths.is_empty()).then_some(Press {
            origin,
            owner,
            paths,
        });
    }

    fn cancel_stash_press(&mut self) {
        self.stash.press = None;
    }

    fn update_stash_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_stash_press();
            return;
        }
        let Some(press) = self.stash.press.as_ref() else {
            return;
        };
        let delta = event.position - press.origin;
        if f32::from(delta.x).abs().max(f32::from(delta.y).abs()) < 4. {
            return;
        }
        let Press { paths, owner, .. } = self.stash.press.take().unwrap();
        self.stash.dragging = true;
        self.stash.suppress_click = true;
        cx.stop_propagation();
        cx.notify();
        let dark = theme::is_dark();
        // Release the GPUI borrow before entering the OLE message loop.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            if this
                .update(cx, |root, cx| root.close_stash_panel(cx))
                .is_err()
            {
                return;
            }
            let result = bosun_win::drag_drop::start_stash_drag(&paths, owner, dark);
            let _ = this.update(cx, |root, cx| {
                root.stash.dragging = false;
                root.stash_hover(None, cx);
                if let Err(error) = result {
                    root.show_toast(error, ToastKind::Error, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn stash_status_part(&self, cx: &mut Context<Self>) -> AnyElement {
        let stash = &self.stash;
        let anchor = stash.anchor.clone();
        let pace = if cx.reduce_motion() {
            crate::motion::Pace::Off
        } else {
            self.motion_pace()
        };
        let now = Instant::now();
        let phase = stash.incoming.map(|start| {
            let duration = pace.duration(660.).as_secs_f64();
            if duration == 0. {
                0.
            } else {
                ((now.duration_since(start).as_secs_f64() / duration) % 1.) as f32
            }
        });
        let (caption, color) = if stash.incoming.is_some() {
            (icon("add", 16., theme::accent()), theme::accent())
        } else {
            (
                div()
                    .child(crate::tr_src_args!("stash", "暂存栏（{}）", "暂存栏（{arg0}）", &[("arg0", &(stash.paths.len()))]))
                    .into_any_element(),
                theme::text_secondary(),
            )
        };
        let part = div()
            .id("status-stash")
            .relative()
            .h_full()
            .w(px(116.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_color(color)
            .cursor_pointer()
            .when(stash.incoming.is_some() || stash.popup_open, |part| {
                part.bg(theme::accent().opacity(if stash.hovered { 0.23 } else { 0.09 }))
            })
            .when(stash.incoming.is_none(), |part| {
                part.hover(|s| s.bg(theme::row_hover_background()))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|root, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    root.arm_stash_drag(
                        event.position,
                        bosun_win::host_window::hwnd_of(window),
                        None,
                    );
                }),
            )
            .on_click(cx.listener(|root, _, window, cx| root.toggle_stash_panel(window, cx)))
            .on_drop(cx.listener(|root, paths: &ExternalPaths, _, cx| {
                root.stash_hover(None, cx);
                if root.stash_available() {
                    root.stash_add(
                        paths
                            .paths()
                            .iter()
                            .map(|path| path.to_string_lossy().into_owned()),
                        cx,
                    );
                }
            }))
            .child(drag_gesture(cx.weak_entity()))
            .child(caption)
            .children(phase.map(|phase| dashed_outline(phase, pace != crate::motion::Pace::Off)))
            .children(
                stash
                    .added
                    .map(|(count, start)| added_animation(count, now - start, pace)),
            );
        div()
            .h_full()
            .flex_shrink_0()
            .on_children_prepainted(move |bounds, _, _| anchor.set(bounds.first().copied()))
            .child(part)
            .into_any_element()
    }
}

// Window capture keeps the drag threshold working when the pointer leaves a row or the status bar.
fn drag_gesture(root: WeakEntity<RootView>) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let press = root.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && event.pressed_button == Some(MouseButton::Left)
                {
                    let _ = press.update(cx, |root, cx| root.update_stash_drag(event, cx));
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    let _ = root.update(cx, |root, _| root.cancel_stash_press());
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn dashed_outline(phase: f32, animate: bool) -> AnyElement {
    let color = theme::accent();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let left = bounds.left() + px(2.);
            let top = bounds.top() + px(2.);
            let width = f32::from(bounds.size.width) - 5.;
            let height = f32::from(bounds.size.height) - 5.;
            let edges = [
                (point(left, top), point(1., 0.), width),
                (point(left + px(width), top), point(0., 1.), height),
                (
                    point(left + px(width), top + px(height)),
                    point(-1., 0.),
                    width,
                ),
                (point(left, top + px(height)), point(0., -1.), height),
            ];
            let mut distance = 0.;
            for (origin, direction, length) in edges {
                let mut start = (phase * 10. - distance).rem_euclid(10.) - 10.;
                while start < length {
                    let from = start.max(0.);
                    let to = (start + 5.5).min(length);
                    if from < to {
                        let x = origin.x + px((direction.x * from).min(direction.x * to));
                        let y = origin.y + px((direction.y * from).min(direction.y * to));
                        window.paint_quad(gpui::fill(
                            Bounds {
                                origin: point(x, y),
                                size: size(
                                    px((direction.x.abs() * (to - from)).max(1.)),
                                    px((direction.y.abs() * (to - from)).max(1.)),
                                ),
                            },
                            color,
                        ));
                    }
                    start += 10.;
                }
                distance += length;
            }
            if animate {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn added_animation(count: usize, elapsed: Duration, pace: crate::motion::Pace) -> AnyElement {
    let duration = pace.duration(740.);
    let progress = if duration.is_zero() {
        0.
    } else {
        (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.)
    };
    div()
        .absolute()
        .right(px(4.))
        .top(px(-19. - 10. * crate::motion::ease_out(progress)))
        .opacity(1. - ((progress - 0.45) / 0.55).clamp(0., 1.))
        .px(px(7.))
        .rounded(px(4.))
        .bg(theme::row_hover_background())
        .text_color(theme::accent())
        .child(crate::tr_src_args!("stash", "+ {count} 项", "+ {count} 项", &[("count", &(count))]))
        .children((!duration.is_zero()).then(|| {
            canvas(
                |_, _, _| (),
                |_, _, window, _| {
                    window.request_animation_frame();
                },
            )
            .absolute()
            .inset_0()
        }))
        .into_any_element()
}

#[derive(Default)]
pub(crate) struct StashIcons {
    specs: HashMap<String, Option<IconSpec>>,
    material: Option<crate::file_icons::MaterialIcons>,
    shell: Option<IconState>,
}

impl StashIcons {
    fn row_icon(
        &mut self,
        path: &str,
        window: &Window,
        cx: &mut Context<StatusPanelView>,
    ) -> AnyElement {
        let spec = self.specs.entry(path.to_owned()).or_insert_with(|| {
            let path = path.to_owned();
            cx.spawn(async move |popup, cx| {
                let spec = cx
                    .background_spawn(async move {
                        let metadata = std::fs::metadata(&path).ok();
                        let extension = Path::new(&path)
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        IconSpec {
                            path,
                            extension,
                            is_dir: metadata.as_ref().is_some_and(|meta| meta.is_dir()),
                            modified: metadata.as_ref().map_or(0, MetadataExt::last_write_time),
                            size: metadata.as_ref().map_or(0, |meta| meta.len()),
                        }
                    })
                    .await;
                let _ = popup.update(cx, |popup, cx| {
                    popup
                        .stash_icons
                        .specs
                        .insert(spec.path.clone(), Some(spec));
                    cx.notify();
                });
            })
            .detach();
            None
        });
        let Some(spec) = spec.as_ref() else {
            return icons::icon_block(false, 16.);
        };
        let name = Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(path);
        icons::small_file_icon(
            self.material
                .get_or_insert_with(crate::file_icons::MaterialIcons::new),
            self.shell.get_or_insert_with(IconState::new),
            &cx.svg_renderer(),
            spec,
            name,
            spec.is_dir,
            window.scale_factor(),
        )
    }
}

pub(crate) fn render_popup(
    frame: Stateful<Div>,
    root: Entity<RootView>,
    owner: Option<isize>,
    material: crate::backdrop::Backdrop,
    settings: Rc<bosun_core::Settings>,
    cx: &mut Context<StatusPanelView>,
) -> AnyElement {
    let count = root.read(cx).stash.paths.len();
    let selected = root.read(cx).stash.selected.len();
    let list_root = root.clone();
    let list = uniform_list(
        "stash-items",
        count,
        cx.processor(move |popup, range: std::ops::Range<usize>, window, cx| {
            // Release the root read before requesting icons through the popup context.
            let stash = &list_root.read(cx).stash;
            let visible: Vec<_> = range
                .filter_map(|i| {
                    stash
                        .paths
                        .get(i)
                        .map(|path| (path.clone(), stash.selected.contains(path)))
                })
                .collect();
            if let Some(shell) = &mut popup.stash_icons.shell {
                shell.poll();
            }
            let rows: Vec<_> = visible
                .into_iter()
                .map(|(path, selected)| {
                    let file_icon = popup.stash_icons.row_icon(&path, window, cx);
                    let tooltip = crate::file_panel::popup_toolbar_tip(
                        path.clone(),
                        material,
                        settings.clone(),
                    );
                    stash_row(
                        &path,
                        selected,
                        owner,
                        list_root.clone(),
                        file_icon,
                        tooltip,
                        crate::file_panel::popup_toolbar_tip(
                            crate::tr_src!("stash", "移除暂存记录"),
                            material,
                            settings.clone(),
                        ),
                    )
                })
                .collect();
            if popup
                .stash_icons
                .shell
                .as_ref()
                .is_some_and(IconState::is_busy)
            {
                window.request_animation_frame();
            }
            rows
        }),
    )
    .w_full()
    .h_full();
    let select_root = root.clone();
    frame
        .relative()
        .child(drag_gesture(root.downgrade()))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(2.))
                .child(icon("folder", 17., theme::accent()))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme::text_primary())
                        .child(crate::tr_src!("stash", "暂存栏")),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src_args!("stash", "{count} 项", "{count} 项", &[("count", &(count))])),
                ),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::text_secondary())
                .child(if count == 0 {
                    crate::tr_src!("stash", "从 Bosun 或资源管理器拖放文件和文件夹到状态栏。")
                } else {
                    crate::tr_src!("stash", "勾选需要的项目，再从任意已选行拖出。")
                }),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .border_t_1()
                .border_color(theme::divider())
                .mt(px(3.))
                .pt(px(3.))
                .child(list),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(5.))
                .border_t_1()
                .border_color(theme::divider())
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src_args!("stash", "已选 {selected} 项", "已选 {selected} 项", &[("selected", &(selected))])),
                )
                .child(div().flex_1())
                .children((count > 0).then(|| {
                    popup_button(
                        "stash-select-all",
                        if selected == count {
                            crate::tr_src!("stash", "取消全选")
                        } else {
                            crate::tr_src!("stash", "全选")
                        },
                    )
                    .on_click(move |_, _, cx| {
                        select_root.update(cx, |root, cx| {
                            let stash = &mut root.stash;
                            if stash.selected.len() == stash.paths.len() {
                                stash.selected.clear();
                            } else {
                                stash.selected = stash.paths.iter().cloned().collect();
                            }
                            cx.notify();
                        })
                    })
                }))
                .children((selected > 0).then(|| {
                    popup_button("stash-remove", crate::tr_src!("stash", "移除记录")).on_click(move |_, _, cx| {
                        root.update(cx, |root, cx| root.stash_remove(None, cx))
                    })
                })),
        )
        .into_any_element()
}

fn popup_button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .rounded(px(4.))
        .px(px(7.))
        .py(px(4.))
        .text_size(px(11.))
        .text_color(theme::text_primary())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .child(label)
}

fn stash_row(
    path: &str,
    selected: bool,
    owner: Option<isize>,
    root: Entity<RootView>,
    file_icon: AnyElement,
    tooltip: impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView + 'static,
    remove_tooltip: impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView + 'static,
) -> AnyElement {
    let file = Path::new(path);
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
        .to_owned();
    let parent = file
        .parent()
        .map_or_else(|| path.to_owned(), |dir| dir.to_string_lossy().into_owned());
    let drag_path = path.to_owned();
    let select_path = path.to_owned();
    let select_root = root.clone();
    let remove_root = root.clone();
    let remove_path = path.to_owned();
    let height = px(38.);
    let margin = px(2.);
    let row = div()
        .id((gpui::ElementId::Name("stash-row".into()), path.to_owned()))
        .w_full()
        .h(height)
        .px(px(6.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .gap(px(8.))
        .when(selected, |row| row.bg(theme::accent().opacity(0.11)))
        .hover(|style| style.bg(theme::row_hover_background()))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            move |event: &gpui::MouseDownEvent, _, cx| {
                root.update(cx, |root, _| {
                    root.arm_stash_drag(event.position, owner, Some(&drag_path))
                });
            },
        )
        .tooltip(tooltip)
        .child(
            div()
                .id("stash-checkbox")
                .size(px(17.))
                .flex_shrink_0()
                .rounded(px(4.))
                .border_1()
                .border_color(if selected {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    select_root.update(cx, |root, cx| {
                        if !root.stash.selected.remove(&select_path) {
                            root.stash.selected.insert(select_path.clone());
                        }
                        cx.notify();
                    })
                })
                .children(selected.then(|| icon("check", 12., theme::accent()))),
        )
        .child(file_icon)
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_primary())
                        .truncate()
                        .child(name),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(theme::text_secondary())
                        .truncate()
                        .child(parent),
                ),
        )
        .child(
            div()
                .id("stash-remove-row")
                .size(px(24.))
                .flex_shrink_0()
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(theme::danger_background()))
                .child(icon("close", 13., theme::icon_color()))
                .tooltip(remove_tooltip)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    remove_root.update(cx, |root, cx| root.stash_remove(Some(&remove_path), cx));
                }),
        );
    div()
        .w_full()
        .h(height + margin * 2.)
        .py(margin)
        .child(row)
        .into_any_element()
}
