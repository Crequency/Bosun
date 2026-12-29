//! 目录按从左到右的顺序排列。右邻层的左边界同时是本层的绘制和命中裁剪线。
use super::*;
use crate::motion::{ease_out, Pace};

pub(super) const LIP: f32 = 28.;
const NORMAL: f32 = 200.;
const EXPANDED: f32 = 560.;
const MIN_CURRENT: f32 = 260.;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Layer {
    pub path: PathBuf,
    pub left: f32,
    pub width: f32,
    pub natural: f32,
}

pub(super) fn clamp_current(width: f32, requested: f32) -> f32 {
    let max = (width - LIP).max(width * 0.5);
    requested.clamp(MIN_CURRENT.min(width * 0.78).min(max), max)
}

/// 仅为能露出操作入口的祖先分配宽度，其余祖先仍保留在完整路径里。
fn arrange(current: &Path, width: f32, ratio: Option<f32>, expanded: Option<&Path>) -> Vec<Layer> {
    let width = width.max(1.);
    let active = clamp_current(width, width * ratio.unwrap_or(0.48));
    let room = width - active;
    let preferred = NORMAL.min(room);
    let count =
        (1 + ((room - preferred) / LIP).floor() as usize).min((room / LIP).floor() as usize);
    let ancestors: Vec<_> = current
        .ancestors()
        .skip(1)
        .chain([Path::new("")])
        .take(count)
        .collect();
    let n = ancestors.len();
    let mut widths = vec![LIP; n];
    let mut extra = (room - n as f32 * LIP).max(0.);
    for w in &mut widths {
        let add = extra.min(NORMAL - LIP);
        *w += add;
        extra -= add;
    }
    if n > 0 && ratio.is_some() && extra > 0. {
        for w in &mut widths {
            *w += extra / n as f32;
        }
    }
    let mut left = 0.;
    let mut layers = Vec::with_capacity(n + 1);
    for (path, width) in ancestors.into_iter().zip(widths).rev() {
        layers.push(Layer {
            path: path.into(),
            left,
            width,
            natural: width.max(NORMAL),
        });
        left += width;
    }
    layers.push(Layer {
        path: current.into(),
        left,
        width: (width - left).max(0.),
        natural: (width - left).max(0.),
    });
    if let Some(index) =
        expanded.and_then(|path| layers[..n].iter().position(|layer| layer.path == path))
    {
        // 固定左边界，只向右借空间；当前层保留一段可供鼠标移入的名称区。
        let current_min = layers[n].width.min(110.);
        let right_count = n - index - 1;
        let limit = width - current_min - right_count as f32 * LIP;
        let desired = EXPANDED.max(layers[index].width + LIP);
        let first_right = (layers[index].left + desired)
            .min(limit)
            .max(layers[index + 1].left);
        let shift = first_right - layers[index + 1].left;
        layers[index].width = first_right - layers[index].left;
        layers[index].natural = layers[index].natural.max(layers[index].width);
        for (i, layer) in layers.iter_mut().enumerate().skip(index + 1) {
            let reserve = (n - i) as f32 * LIP + current_min;
            layer.left = (layer.left + shift).min(width - reserve);
        }
        for i in index + 1..=n {
            let end = layers.get(i + 1).map_or(width, |layer| layer.left);
            layers[i].width = end - layers[i].left;
        }
    }
    layers
}

#[derive(Default)]
pub(super) struct Stack {
    pub ratio: Option<f32>,
    pub expanded: Option<PathBuf>,
    pub painted: Vec<Layer>,
    start: Vec<f32>,
    target: Vec<Layer>,
    transition: Option<(Instant, Duration)>,
    leaving: Option<(f32, Layer)>,
    pub outgoing: Option<Layer>,
    viewport: f32,
}

impl Stack {
    pub fn active_width(&self) -> f32 {
        self.painted.last().map_or(0., |l| l.width)
    }

    pub fn reset(&mut self) {
        self.expanded = None;
        self.painted.clear();
        self.target.clear();
        self.transition = None;
        self.leaving = None;
        self.outgoing = None;
    }

    pub fn update(
        &mut self,
        current: &Path,
        width: f32,
        snap: bool,
        pace: Pace,
        now: Instant,
    ) -> bool {
        self.sample(now);
        if self.painted.last().is_some_and(|l| l.path != current) {
            self.expanded = None;
        }
        let mut target = arrange(current, width, self.ratio, self.expanded.as_deref());
        if self
            .expanded
            .as_ref()
            .is_some_and(|path| !target.iter().any(|l| &l.path == path))
        {
            self.expanded = None;
            target = arrange(current, width, self.ratio, None);
        }
        if target != self.target {
            let previous = self.painted.last();
            let returning =
                previous.is_some_and(|l| l.path.starts_with(current) && l.path != current);
            let duration = pace.duration(if returning { 165. } else { 190. });
            let animate =
                !snap && !duration.is_zero() && self.viewport == width && previous.is_some();
            self.start = target
                .iter()
                .map(|layer| {
                    self.painted
                        .iter()
                        .find(|old| old.path == layer.path)
                        .map(|old| old.left)
                        .unwrap_or_else(|| if layer.path == current { width } else { 0. })
                })
                .collect();
            // 跨分支导航时，不让一个新出现的层越过仍在屏幕上的父层。
            for i in 1..self.start.len() {
                self.start[i] = self.start[i].max(self.start[i - 1]);
            }
            self.leaving = previous
                .filter(|l| returning && animate && l.width >= 1.)
                .map(|old| {
                    let mut layer = old.clone();
                    layer.natural = old.natural.max(old.width);
                    (old.left, layer)
                });
            self.viewport = width;
            self.target = target;
            self.painted.clone_from(&self.target);
            self.transition = animate.then_some((now, duration));
            self.sample(now);
        }
        if self.transition.is_some() && (snap || pace == Pace::Off) {
            self.painted.clone_from(&self.target);
            self.transition = None;
            self.leaving = None;
            self.outgoing = None;
        }
        self.transition.is_some()
    }

    fn sample(&mut self, now: Instant) {
        self.outgoing = None;
        let Some((start, duration)) = self.transition else {
            return;
        };
        let t = now.duration_since(start).as_secs_f32() / duration.as_secs_f32();
        if t >= 1. {
            self.painted.clone_from(&self.target);
            self.transition = None;
            self.leaving = None;
            return;
        }
        let progress = ease_out(t);
        let mut right = self.viewport;
        if let Some((left, layer)) = &self.leaving {
            let mut layer = layer.clone();
            layer.left = left + (self.viewport - left) * progress;
            layer.width = self.viewport - layer.left;
            right = layer.left;
            self.outgoing = Some(layer);
        }
        for (i, l) in self.painted.iter_mut().enumerate().rev() {
            l.left = (self.start[i] + (self.target[i].left - self.start[i]) * progress).min(right);
            l.width = (right - l.left).max(0.);
            right = l.left;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deep_stack_preserves_order_and_space() {
        let path = Path::new(r"D:\a\b\c\d\e\f\g\h\i\j\k\l");
        for width in [180., 300., 470., 711., 1024., 1920.] {
            for ratio in [None, Some(0.25), Some(0.9)] {
                let layers = arrange(path, width, ratio, None);
                let active = layers.last().unwrap();
                assert_eq!(active.path, path);
                assert!((active.left + active.width - width).abs() < 0.01);
                for pair in layers.windows(2) {
                    assert_eq!(pair[0].left + pair[0].width, pair[1].left);
                    assert!(pair[0].width >= LIP && pair[0].natural >= pair[0].width);
                }
            }
        }
        let layers = arrange(path, 1000., None, None);
        assert_eq!(layers.last().unwrap().width, 480.);
        assert_eq!(layers[layers.len() - 2].width, NORMAL);
        let open = arrange(path, 1000., None, Some(&layers[0].path));
        assert_eq!(open[0].left, layers[0].left);
        assert!(open[0].width > layers[0].width);
        assert_eq!(open.last().unwrap().path, path);
    }
    #[test]
    fn preview_moves_only_right_neighbors_and_reverses_mid_animation() {
        let current = Path::new(r"D:\Temp\Bosun-Test\Accordion\Projects\Studio\Design");
        let now = Instant::now();
        let mut stack = Stack::default();
        stack.update(current, 978., false, Pace::Balanced, now);
        let original = stack.painted.clone();
        let index = original.len() - 3;
        stack.expanded = Some(original[index].path.clone());
        assert!(stack.update(current, 978., false, Pace::Balanced, now));
        let midway = now + Duration::from_millis(80);
        stack.update(current, 978., false, Pace::Balanced, midway);
        assert_eq!(stack.painted[index].left, original[index].left);
        assert!(stack.painted[index].width > original[index].width);
        for (before, after) in original.iter().zip(&stack.painted).skip(index + 1) {
            assert!(after.left >= before.left);
        }
        let left = stack.painted.last().unwrap().left;
        stack.expanded = None;
        assert!(stack.update(current, 978., false, Pace::Balanced, midway));
        assert_eq!(stack.painted.last().unwrap().left, left);
        assert!(!stack.update(
            current,
            978.,
            false,
            Pace::Balanced,
            now + Duration::from_secs(1)
        ));
        assert_eq!(stack.painted, original);
    }

    #[test]
    fn return_reveals_parent_as_old_layer_leaves() {
        let parent = Path::new(r"D:\a\b");
        let child = parent.join("c");
        let now = Instant::now();
        let pace = Pace::Balanced;
        let mut stack = Stack::default();
        stack.update(&child, 1000., false, pace, now);
        let child_left = stack.painted.last().unwrap().left;
        assert!(stack.update(parent, 1000., false, pace, now));
        assert_eq!(stack.outgoing.as_ref().unwrap().path, child);
        assert_eq!(stack.outgoing.as_ref().unwrap().left, child_left);
        let middle = now + Duration::from_millis(75);
        stack.update(parent, 1000., false, pace, middle);
        let outgoing = stack.outgoing.as_ref().unwrap();
        assert!(outgoing.left > child_left);
        let current = stack.painted.last().unwrap();
        assert!((current.left + current.width - outgoing.left).abs() < 0.01);
        assert!(!stack.update(parent, 1000., false, pace, now + Duration::from_secs(1)));
        assert!(stack.outgoing.is_none());
        assert_eq!(
            stack.active_width(),
            arrange(parent, 1000., None, None).last().unwrap().width
        );
    }

    #[test]
    fn drive_root_keeps_pc_and_manual_width() {
        let layers = arrange(Path::new("D:\\"), 1000., Some(0.55), None);
        assert_eq!(layers.len(), 2);
        assert!(layers[0].path.as_os_str().is_empty());
        assert_eq!(layers[1].width, 550.);
    }
}
