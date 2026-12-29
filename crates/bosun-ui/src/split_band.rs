//! 拖动始终归按下的列表。源列表用内容坐标保住滚出视口的锚点，
//! 其余列表只取窗口坐标里的交集，不能把源列表的滚动量带进来。

use super::{FilePanel, MouseUpOutcome, RootView};
use crate::theme;
use bosun_core::Rect;
use gpui::{
    canvas, point, px, quad, size, AnyElement, Bounds, Context, DispatchPhase, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Styled,
};
use std::{collections::HashSet, time::Instant};

pub(crate) struct WorkspaceBand {
    source: String,
    origin: Point<Pixels>,
    pointer: Point<Pixels>,
    alt: bool,
    peers: Vec<Peer>,
}

struct Peer {
    id: String,
    load_started: Instant,
    base: HashSet<u32>,
    covered: bool,
}

fn between(a: Point<Pixels>, b: Point<Pixels>) -> Rect {
    let (ax, ay) = (f32::from(a.x), f32::from(a.y));
    let (bx, by) = (f32::from(b.x), f32::from(b.y));
    Rect::new(ax.min(bx), ay.min(by), (ax - bx).abs(), (ay - by).abs())
}

/// 先和列表的真实布局求交，再减去它的原点。页签、工具栏、表头都不参与命中。
fn local_hit(rect: Rect, list: Rect) -> Option<Rect> {
    let x = rect.x.max(list.x);
    let y = rect.y.max(list.y);
    let width = rect.right().min(list.right()) - x;
    let height = rect.bottom().min(list.bottom()) - y;
    (width > 0. && height > 0.).then(|| Rect::new(x - list.x, y - list.y, width, height))
}

#[derive(Debug, PartialEq)]
enum Projection {
    Hit(Rect),
    Restore,
    Unchanged,
}

impl Peer {
    /// 只有原先被框住的窗格需要回退。普通单窗格拖动不应清空其他窗格。
    fn project(&mut self, alt: bool, rect: Rect, list: Option<Rect>) -> Projection {
        if let Some(hit) = list.filter(|_| alt).and_then(|list| local_hit(rect, list)) {
            self.covered = true;
            Projection::Hit(hit)
        } else if std::mem::take(&mut self.covered) {
            Projection::Restore
        } else {
            Projection::Unchanged
        }
    }
}

fn list_rect(panel: &FilePanel) -> Option<Rect> {
    let b = panel.list_bounds.get()?;
    Some(Rect::new(
        b.origin.x.into(),
        b.origin.y.into(),
        b.size.width.into(),
        b.size.height.into(),
    ))
}

impl WorkspaceBand {
    fn distribute(&mut self, root: &mut RootView) {
        let rect = between(self.origin, self.pointer);
        for peer in &mut self.peers {
            let Some(panel) = root.panes.get_mut(&peer.id) else {
                continue;
            };
            // 另一个窗格可能刚被重新加载，旧模型的下标绝不能套用到新目录上。
            if panel.path.is_none() || panel.load_started != peer.load_started {
                continue;
            }
            match peer.project(self.alt, rect, list_rect(panel)) {
                Projection::Hit(r) => {
                    let _ = panel.apply_band((r.x, r.y, r.width, r.height), None, &peer.base);
                }
                Projection::Restore => panel.model.set_selection_base(&peer.base),
                Projection::Unchanged => continue,
            }
            panel.dirty = true;
        }
    }
}

impl RootView {
    pub(crate) fn track_workspace_band(&mut self, source: &str, event: &MouseDownEvent) {
        // 按下已选中的行走系统文件拖出路径，不能把它截成框选。
        if self.panel_for(source).band.is_none() {
            return;
        }
        let peers = self
            .panes
            .iter()
            .filter(|(id, panel)| id.as_str() != source && panel.path.is_some())
            .map(|(id, panel)| Peer {
                id: id.clone(),
                load_started: panel.load_started,
                base: if event.modifiers.control {
                    panel.model.selection_snapshot()
                } else {
                    HashSet::new()
                },
                covered: false,
            })
            .collect();
        self.workspace_band = Some(WorkspaceBand {
            source: source.into(),
            origin: event.position,
            pointer: event.position,
            alt: event.modifiers.alt,
            peers,
        });
    }

    pub(crate) fn cancel_workspace_band(&mut self) {
        let Some(mut drag) = self.workspace_band.take() else {
            return;
        };
        if let Some(panel) = self.panes.get_mut(&drag.source) {
            if let Some(band) = panel.band.take().filter(|b| b.moved) {
                panel.model.set_selection_base(&band.base);
                panel.dirty = true;
            }
        }
        drag.alt = false;
        drag.distribute(self);
    }

    pub(crate) fn cross_band_active(&self) -> bool {
        self.workspace_band.as_ref().is_some_and(|drag| {
            drag.alt
                && !drag.peers.is_empty()
                && self
                    .panes
                    .get(&drag.source)
                    .is_some_and(FilePanel::is_band_active)
        })
    }

    /// 垂直分栏时，指针已在另一个列表内不应继续让起始窗格飞快滚动。
    /// 离开所有列表后仍交给起始窗格原有的越界滚动。
    pub(crate) fn band_over_peer(&self) -> bool {
        let Some(drag) = self.workspace_band.as_ref().filter(|d| d.alt) else {
            return false;
        };
        let x = f32::from(drag.pointer.x);
        let y = f32::from(drag.pointer.y);
        drag.peers.iter().any(|peer| {
            self.panes
                .get(&peer.id)
                .and_then(list_rect)
                .is_some_and(|list| {
                    x >= list.x && x <= list.right() && y >= list.y && y <= list.bottom()
                })
        })
    }

    // GPUI 会派发独立的修饰键事件，因此静止时松开 Alt 也能立即回退。
    pub(crate) fn update_band_alt(&mut self, alt: bool, cx: &mut Context<Self>) {
        let Some(mut drag) = self.workspace_band.take() else {
            return;
        };
        if drag.alt != alt
            && self
                .panes
                .get(&drag.source)
                .is_some_and(FilePanel::is_band_active)
        {
            drag.alt = alt;
            drag.distribute(self);
            if !alt {
                self.ensure_band_autoscroll(&drag.source, cx);
            }
            cx.notify();
        }
        self.workspace_band = Some(drag);
    }

    fn band_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            if self.workspace_band.is_some() {
                self.cancel_workspace_band();
                cx.notify();
            }
            return;
        }
        let Some(mut drag) = self.workspace_band.take() else {
            return;
        };
        let Some(panel) = self
            .panes
            .get_mut(&drag.source)
            .filter(|p| p.band.is_some())
        else {
            drag.alt = false;
            drag.distribute(self);
            cx.notify();
            return;
        };
        drag.pointer = event.position;
        drag.alt = event.modifiers.alt;
        if panel.list_mouse_move(&drag.source, event, cx) {
            drag.distribute(self);
            self.ensure_band_autoscroll(&drag.source, cx);
        }
        self.workspace_band = Some(drag);
    }

    fn band_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(mut drag) = self.workspace_band.take() else {
            return;
        };
        let moved = self
            .panes
            .get(&drag.source)
            .is_some_and(FilePanel::is_band_active);
        // 释放可能发生在另一个窗格甚至窗口外，最后一帧用释放时的位置与 Alt。
        drag.alt = moved && event.modifiers.alt;
        drag.pointer = event.position;
        drag.distribute(self);
        if let Some(panel) = self.panes.get_mut(&drag.source) {
            if panel.list_mouse_up(event, cx) == MouseUpOutcome::BlankClick {
                self.blank_click_single(&drag.source, cx);
            }
        }
        if moved {
            cx.stop_propagation();
        }
    }

    pub(crate) fn workspace_band_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let tracking = self.workspace_band.is_some();
        let overlay = self
            .workspace_band
            .as_ref()
            .filter(|_| self.cross_band_active())
            .and_then(|drag| {
                let source = self.panes.get(&drag.source)?;
                let list = list_rect(source)?;
                let (x, y, width, height) = source.band.as_ref()?.rect;
                Some(Rect::new(list.x + x, list.y + y, width, height))
            });
        let on_move = cx.listener(|root, event: &MouseMoveEvent, _, cx| root.band_move(event, cx));
        let on_up = cx.listener(|root, event: &MouseUpEvent, _, cx| root.band_up(event, cx));
        // GPUI 的 Div.on_mouse_move 只对当前悬停区域派发。窗口捕获阶段还能收到
        // 越过分隔条后的移动和松手，且不需要覆盖一层会挡住正常点击的 hitbox。
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && (tracking || event.pressed_button == Some(MouseButton::Left))
                    {
                        on_move(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        on_up(event, window, cx);
                    }
                });
                if let Some(rect) = overlay {
                    window.paint_quad(quad(
                        Bounds::new(
                            point(px(rect.x), px(rect.y)),
                            size(px(rect.width.max(1.)), px(rect.height.max(1.))),
                        ),
                        px(0.),
                        theme::band_fill(),
                        px(1.),
                        theme::accent(),
                        Default::default(),
                    ));
                }
            },
        )
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .size_full()
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_overlap_only_hits_first_icon_column_and_blank_frames_have_no_row() {
        use super::super::{band_columns, detail_band_rows};
        assert_eq!(band_columns(0., 1., 84., 5), 0..1);
        assert_eq!(band_columns(84., 168., 84., 5), 1..2);
        assert_eq!(band_columns(83., 85., 84., 5), 0..2);
        let h = theme::ROW_HEIGHT;
        assert_eq!(detail_band_rows(3. * h, 5., h, 4), None);
        assert_eq!(detail_band_rows(3. * h - 1., 5., h, 4), Some((3, 3)));
    }

    #[test]
    fn reverse_drag_is_clipped_per_list_and_excludes_headers() {
        let frame = between(point(px(412.), px(360.)), point(px(18.), px(125.)));
        assert_eq!(
            local_hit(frame, Rect::new(300., 165., 200., 400.)),
            Some(Rect::new(0., 0., 112., 195.))
        );
        assert_eq!(local_hit(frame, Rect::new(0., 360., 240., 180.)), None);
        assert_eq!(local_hit(frame, Rect::new(412., 80., 320., 600.)), None);
        assert_eq!(
            local_hit(frame, Rect::new(10., 80., 220., 110.)),
            Some(Rect::new(8., 45., 212., 65.))
        );
    }

    #[test]
    fn releasing_alt_without_motion_restores_each_covered_peer_once() {
        let mut peer = Peer {
            id: "right".into(),
            load_started: Instant::now(),
            base: HashSet::new(),
            covered: false,
        };
        let list = Some(Rect::new(220., 80., 280., 320.));
        let rect = Rect::new(120., 90., 150., 44.);
        assert_eq!(peer.project(false, rect, list), Projection::Unchanged);
        assert_eq!(
            peer.project(true, rect, list),
            Projection::Hit(Rect::new(0., 10., 50., 44.))
        );
        assert_eq!(peer.project(false, rect, list), Projection::Restore);
        assert_eq!(peer.project(false, rect, list), Projection::Unchanged);
        assert!(matches!(peer.project(true, rect, list), Projection::Hit(_)));
        assert_eq!(
            peer.project(true, Rect::size(100., 100.), list),
            Projection::Restore
        );
    }

    #[test]
    fn ctrl_baseline_survives_repeated_alt_and_empty_baseline_clears_focus() {
        use bosun_core::{DirModel, Entry, EntryKind, FileAttrs, SortSpec};
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(
            (0..5)
                .map(|i| Entry {
                    name: i.to_string().into(),
                    path: i.to_string().into(),
                    kind: EntryKind::File,
                    size: 0,
                    modified: 0,
                    created: 0, accessed: 0,
                    attrs: FileAttrs::default(),
                    is_reparse: false,
                    extension: "".into(),
                })
                .collect(),
        );
        model.select_only(0);
        let base = model.selection_snapshot();
        for first in [1, 2] {
            model.apply_band_range(first, first + 1, &base, None);
            assert_eq!(model.selected_count(), 3);
            model.set_selection_base(&base);
            assert_eq!(model.selected_rows(5), vec![0]);
        }
        model.set_selection_base(&HashSet::new());
        assert_eq!(model.selected_count(), 0);
        assert_eq!(model.current_row(), None);
    }
}
