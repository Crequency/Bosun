use std::time::{Duration, Instant};

use bosun_core::{settings::MOTION_PACE, Settings};
use gpui::{Animation, AnimationExt, AnyElement, ElementId, IntoElement, Styled, Window};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Pace {
    Off,
    Fast,
    #[default]
    Balanced,
    Relaxed,
}

impl Pace {
    pub fn from_settings(settings: &Settings) -> Self {
        match settings
            .get(MOTION_PACE)
            .and_then(serde_json::Value::as_str)
        {
            Some("off") => Self::Off,
            Some("fast") => Self::Fast,
            Some("relaxed") => Self::Relaxed,
            _ => Self::Balanced,
        }
    }

    pub fn duration(self, ms: f32) -> Duration {
        let scale = match self {
            Self::Off => 0.,
            Self::Fast => 0.68,
            Self::Balanced => 1.,
            Self::Relaxed => 1.6,
        };
        Duration::from_secs_f32(ms * scale / 1000.)
    }
}

pub(crate) fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

pub(crate) fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub(crate) fn enter<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
    pace: Pace,
    ms: f32,
    initial_opacity: f32,
) -> AnyElement {
    transition(element, id, pace, ms, move |element, t| {
        element.opacity(initial_opacity + (1. - initial_opacity) * t)
    })
}

pub(crate) fn rise<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
    pace: Pace,
    ms: f32,
) -> AnyElement {
    transition(element, id, pace, ms, |element, t| {
        element
            .relative()
            .top(gpui::px(5. * (1. - t)))
            .opacity(0.72 + 0.28 * t)
    })
}

pub(crate) fn breathe<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
    pace: Pace,
) -> AnyElement {
    let duration = pace.duration(860.);
    if duration.is_zero() {
        return element.into_any_element();
    }
    element
        .with_animation(
            id,
            Animation::new(duration).repeat().with_max_fps(18.),
            |element, t| element.opacity(0.83 + 0.17 * (std::f32::consts::TAU * t).cos()),
        )
        .into_any_element()
}

fn transition<E: IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    pace: Pace,
    ms: f32,
    apply: impl Fn(E, f32) -> E + 'static,
) -> AnyElement {
    let duration = pace.duration(ms);
    if duration.is_zero() {
        return element.into_any_element();
    }
    element
        .with_animation(id, Animation::new(duration).with_easing(ease_out), apply)
        .into_any_element()
}

/// Progress from the currently painted position, including when an opening is reversed.
#[derive(Default)]
pub(crate) struct Reveal {
    target: Option<bool>,
    from: f32,
    pub value: f32,
    started: Option<Instant>,
    duration: Duration,
}

impl Reveal {
    fn at(visible: bool) -> Self {
        Self {
            target: Some(visible),
            value: if visible { 1. } else { 0. },
            ..Self::default()
        }
    }

    pub fn update(&mut self, visible: bool, pace: Pace, now: Instant, window: &Window) {
        self.sample(visible, pace, now);
        if self.started.is_some() {
            window.request_animation_frame();
        }
    }

    fn sample(&mut self, visible: bool, pace: Pace, now: Instant) {
        let target = if visible { 1. } else { 0. };
        if pace == Pace::Off || self.target.is_none() {
            self.target = Some(visible);
            self.started = None;
            self.value = target;
            return;
        }
        if let Some(started) = self.started {
            let elapsed = now.saturating_duration_since(started);
            if elapsed >= self.duration {
                self.value = if self.target == Some(true) { 1. } else { 0. };
                self.started = None;
            } else {
                let end = if self.target == Some(true) { 1. } else { 0. };
                self.value = self.from
                    + (end - self.from)
                        * ease_in_out(elapsed.as_secs_f32() / self.duration.as_secs_f32());
            }
        }
        if self.target != Some(visible) {
            self.target = Some(visible);
            self.from = self.value;
            self.duration = pace
                .duration(175.)
                .mul_f32((target - self.from).abs().max(0.45));
            self.started = Some(now);
        }
    }
}

#[derive(Default)]
pub(crate) struct TabStrip {
    slots: Vec<TabSlot>,
    order: Vec<usize>,
    initialized: bool,
}

struct TabSlot {
    key: usize,
    title: String,
    reveal: Reveal,
}

pub(crate) struct PaintedTab {
    pub key: usize,
    pub title: String,
    pub fraction: f32,
    pub live: bool,
}

impl TabStrip {
    pub fn reset_empty(&mut self) {
        *self = Self {
            initialized: true,
            ..Self::default()
        };
    }

    pub fn fractions(&self) -> Vec<f32> {
        self.slots.iter().map(|slot| slot.reveal.value).collect()
    }

    pub fn update(
        &mut self,
        tabs: &[(usize, String)],
        pace: Pace,
        window: &Window,
    ) -> Vec<PaintedTab> {
        let mut old = std::mem::take(&mut self.slots);
        let now = Instant::now();
        for (key, title) in tabs {
            let mut slot = if let Some(index) = old.iter().position(|slot| slot.key == *key) {
                let mut slot = old.remove(index);
                slot.title.clone_from(title);
                slot
            } else {
                TabSlot {
                    key: *key,
                    title: title.clone(),
                    reveal: Reveal::at(!self.initialized),
                }
            };
            slot.reveal.update(true, pace, now, window);
            self.slots.push(slot);
        }
        self.initialized = true;
        // Keep leaving tabs at their previous slots until the width is gone.
        let previous = std::mem::take(&mut self.order);
        for mut slot in old {
            slot.reveal.update(false, pace, now, window);
            if slot.reveal.value > 0. {
                let index = previous
                    .iter()
                    .position(|key| *key == slot.key)
                    .unwrap_or(self.slots.len());
                self.slots.insert(index.min(self.slots.len()), slot);
            }
        }
        self.order = self.slots.iter().map(|slot| slot.key).collect();
        self.slots
            .iter()
            .map(|slot| PaintedTab {
                key: slot.key,
                title: slot.title.clone(),
                fraction: slot.reveal.value,
                live: slot.reveal.target == Some(true),
            })
            .collect()
    }
}

pub(crate) fn tab_ghost(tab: &PaintedTab, width: f32, height: f32) -> AnyElement {
    use gpui::{div, px, ParentElement};
    div()
        .h(px(height))
        .w(px(width * tab.fraction))
        .min_w(px(0.))
        .overflow_hidden()
        .opacity(tab.fraction)
        .rounded(px(5.))
        .bg(crate::theme::view_mode_active_background())
        .child(
            div()
                .px(px(8.))
                .h_full()
                .flex()
                .items_center()
                .text_size(px(12.))
                .whitespace_nowrap()
                .child(gpui::SharedString::from(tab.title.clone())),
        )
        .into_any_element()
}

#[derive(Default)]
pub(crate) struct PaneMotion {
    painted: Vec<bosun_core::layout::PaneRect>,
    pub leaving: Vec<(String, bosun_core::Rect, f32)>,
    origin: Vec<bosun_core::layout::PaneRect>,
    keys: Vec<String>,
    started: Option<Instant>,
}

impl PaneMotion {
    pub fn animating(&self) -> bool {
        self.started.is_some()
    }

    pub fn update(
        &mut self,
        geometry: &mut bosun_core::layout::LayoutGeometry,
        pace: Pace,
        window: &Window,
    ) {
        let now = Instant::now();
        let changed = self
            .keys
            .iter()
            .map(String::as_str)
            .ne(geometry.panes.iter().map(|pane| pane.pane.as_str()));
        if changed {
            self.keys = geometry
                .panes
                .iter()
                .map(|pane| pane.pane.clone())
                .collect();
            self.origin.clone_from(&self.painted);
            self.started = (!self.origin.is_empty()).then_some(now);
        }
        let duration = pace.duration(185.);
        self.leaving.clear();
        if let Some(start) = self.started.filter(|_| !duration.is_zero()) {
            let delta = now.saturating_duration_since(start);
            if delta < duration {
                let progress = ease_in_out(delta.as_secs_f32() / duration.as_secs_f32());
                for pane in &mut geometry.panes {
                    let target = pane.rect;
                    let origin = self
                        .origin
                        .iter()
                        .find(|old| old.pane == pane.pane)
                        .map_or_else(|| collapsed_origin(target, &self.origin), |old| old.rect);
                    pane.rect = interpolate_rect(origin, target, progress);
                }
                for old in &self.origin {
                    if !self.keys.contains(&old.pane) {
                        let rect = old.rect;
                        let edge = self
                            .origin
                            .iter()
                            .filter(|pane| self.keys.contains(&pane.pane))
                            .find(|pane| {
                                let p = pane.rect;
                                let x = rect.x + rect.width / 2.;
                                let y = rect.y + rect.height / 2.;
                                let shared_row = y >= p.y && y <= p.bottom();
                                let shared_column = x >= p.x && x <= p.right();
                                shared_row
                                    && (p.right() - rect.x).abs() <= bosun_core::SPLITTER_SIZE + 1.
                                    || shared_row
                                        && (p.x - rect.right()).abs()
                                            <= bosun_core::SPLITTER_SIZE + 1.
                                    || shared_column
                                        && (p.bottom() - rect.y).abs()
                                            <= bosun_core::SPLITTER_SIZE + 1.
                                    || shared_column
                                        && (p.y - rect.bottom()).abs()
                                            <= bosun_core::SPLITTER_SIZE + 1.
                            });
                        // The surviving pane slides into the old bounds. The old
                        // surface is decorative and can fade in place if no edge is shared.
                        let end = edge.map_or(rect, |neighbor| retiring_rect(rect, neighbor.rect));
                        self.leaving.push((
                            old.pane.clone(),
                            interpolate_rect(rect, end, progress),
                            1. - progress,
                        ));
                    }
                }
                // A handle cannot accept input at its final position before the panes reach it.
                geometry.splitters.clear();
                window.request_animation_frame();
            } else {
                self.started = None;
            }
        } else {
            self.started = None;
        }
        self.painted.clone_from(&geometry.panes);
    }
}

fn retiring_rect(old: bosun_core::Rect, neighbor: bosun_core::Rect) -> bosun_core::Rect {
    if neighbor.right() <= old.x {
        return bosun_core::Rect::new(old.right(), old.y, 0., old.height);
    }
    if neighbor.x >= old.right() {
        return bosun_core::Rect::new(old.x, old.y, 0., old.height);
    }
    if neighbor.bottom() <= old.y {
        return bosun_core::Rect::new(old.x, old.bottom(), old.width, 0.);
    }
    bosun_core::Rect::new(old.x, old.y, old.width, 0.)
}

fn collapsed_origin(
    target: bosun_core::Rect,
    old: &[bosun_core::layout::PaneRect],
) -> bosun_core::Rect {
    let x = target.x + target.width / 2.;
    let y = target.y + target.height / 2.;
    let enclosing = old
        .iter()
        .map(|pane| pane.rect)
        .find(|r| x >= r.x && x <= r.right() && y >= r.y && y <= r.bottom());
    if let Some(r) = enclosing {
        if target.x - r.x > target.y - r.y {
            return bosun_core::Rect::new(r.right(), target.y, 0., target.height);
        }
        return bosun_core::Rect::new(target.x, r.bottom(), target.width, 0.);
    }
    bosun_core::Rect::new(x, y, 0., 0.)
}

fn interpolate_rect(a: bosun_core::Rect, b: bosun_core::Rect, t: f32) -> bosun_core::Rect {
    let lerp = |from, to| from + (to - from) * t;
    bosun_core::Rect::new(
        lerp(a.x, b.x),
        lerp(a.y, b.y),
        lerp(a.width, b.width),
        lerp(a.height, b.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversing_a_reveal_keeps_its_painted_position() {
        let start = Instant::now();
        let mut reveal = Reveal::default();
        reveal.sample(false, Pace::Balanced, start);
        reveal.sample(true, Pace::Balanced, start);
        let halfway = start + Duration::from_millis(80);
        reveal.sample(true, Pace::Balanced, halfway);
        let painted = reveal.value;
        assert!(painted > 0. && painted < 1.);
        reveal.sample(false, Pace::Balanced, halfway);
        assert_eq!(reveal.value, painted);
        reveal.sample(false, Pace::Balanced, halfway + Duration::from_secs(1));
        assert_eq!(reveal.value, 0.);
        reveal.sample(true, Pace::Off, halfway);
        assert_eq!(reveal.value, 1.);
    }
}
