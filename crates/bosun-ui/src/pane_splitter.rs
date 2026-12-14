use super::RootView;
use crate::{shell, theme};
use bosun_core::SplitterRect;
use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Point, SharedString, StatefulInteractiveElement, Styled,
};

pub(super) struct PaneDrag {
    pub(super) split: SplitterRect,
    start: Point<Pixels>,
    pub(super) initial: f32,
}

impl PaneDrag {
    // Anchor the grab point within the handle, even for nested panes with a nonzero origin.
    pub(super) fn ratio(&self, pointer: Point<Pixels>) -> f32 {
        let delta = if self.split.direction.is_horizontal() {
            f32::from(pointer.x - self.start.x)
        } else {
            f32::from(pointer.y - self.start.y)
        };
        if self.split.usable <= 0.0 || delta == 0.0 {
            return self.initial;
        }
        self.split
            .ratio_at(self.split.origin + self.initial * self.split.usable + delta)
    }
}

impl RootView {
    pub(super) fn set_pane_ratio(
        &mut self,
        index: usize,
        ratio: f32,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !ratio.is_finite() || !self.layout.set_ratio(index, ratio) {
            return Err(format!("invalid split index or ratio: {index}, {ratio}"));
        }
        self.pane_drag = None;
        self.save_session();
        cx.notify();
        Ok(())
    }

    pub(super) fn render_pane_splitter(
        &self,
        split: SplitterRect,
        host_hovered: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rect = split.rect;
        let index = split.index;
        let active = self
            .pane_drag
            .as_ref()
            .is_some_and(|d| d.split.index == index)
            || shell::pane_hover_forced(index);
        let bar = div()
            .id(SharedString::from(format!("pane-splitter-{index}")))
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .bg(if active {
                theme::splitter_hover()
            } else {
                gpui::rgba(0)
            })
            .when(host_hovered, |bar| bar.hover(|style| style.bg(theme::splitter_hover())));
        let bar = if split.direction.is_horizontal() {
            bar.cursor_ew_resize()
        } else {
            bar.cursor_ns_resize()
        };
        bar.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, event: &MouseDownEvent, _, cx| {
                if let Some(initial) = root.layout.ratio_at(index) {
                    root.end_shell_drag(cx);
                    root.pane_drag = Some(PaneDrag {
                        split: split.clone(),
                        start: event.position,
                        initial,
                    });
                    cx.notify();
                }
            }),
        )
        .on_click(cx.listener(move |root, event: &ClickEvent, _, cx| {
            if event.click_count() >= 2 {
                let _ = root.set_pane_ratio(index, 0.5, cx);
            }
        }))
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bosun_core::{LayoutNode, Rect, SplitDirection, MIN_RATIO};
    use gpui::point;

    #[test]
    fn nested_drag_follows_local_axis_and_survives_serialization() {
        let mut tree = LayoutNode::single("p1");
        tree.split("p1", SplitDirection::Horizontal, "p2").unwrap();
        tree.split("p2", SplitDirection::Vertical, "p3").unwrap();
        let split = tree
            .geometry(Rect::new(53., 100., 1000., 600.))
            .splitters
            .remove(1);
        let start = point(px(499.), px(433.));
        let drag = PaneDrag {
            split,
            start,
            initial: 0.5,
        };
        assert_eq!(drag.ratio(point(px(400.), start.y)), 0.5);
        let ratio = drag.ratio(point(start.x, start.y + px(drag.split.usable * 0.1)));
        assert!((ratio - 0.6).abs() < 1e-5);
        assert!(tree.set_ratio(1, ratio));
        let json = serde_json::to_string(&tree).unwrap();
        let restored: LayoutNode = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.ratio_at(0), Some(0.5));
        assert_eq!(restored.ratio_at(1), Some(ratio));
    }

    #[test]
    fn horizontal_drag_clamps_and_returns_to_grab_point() {
        let mut tree = LayoutNode::single("p1");
        tree.split("p1", SplitDirection::Horizontal, "p2").unwrap();
        assert!(tree.set_ratio(0, 0.37));
        let split = tree.geometry(Rect::size(800., 500.)).splitters.remove(0);
        let start = point(px(358.), px(517.));
        let drag = PaneDrag {
            split,
            start,
            initial: 0.37,
        };
        assert_eq!(drag.ratio(point(px(-100.), start.y)), MIN_RATIO);
        assert_eq!(drag.ratio(point(px(2000.), start.y)), 1.0 - MIN_RATIO);
        assert_eq!(drag.ratio(start), 0.37);
    }
}
