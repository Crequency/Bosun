//! 工作区布局：分栏树 + 外壳几何（ADR 0006）。
//!
//! 为什么树和几何都在 core：UI 只负责"把算出来的矩形摆上去"，于是比例夹取、
//! 切分/合并、矩形换算这些容易写错的规则可以被 cargo test 与 --self-test
//! 直接覆盖，不需要真的开窗口。
//!
//! 两个硬约束来自 Qt 线（v0.3.1）：
//! - 窗格数量由 MAX_PANES 限制；界面另按剩余空间决定能否继续切分；
//! - 分隔条占 6 DIP：默认 SplitView 给的 1~2 DIP 鼠标抓不住。

use serde::{Deserialize, Serialize};

/// 同屏窗格上限（与 Qt 版一致）。
/// 会话恢复与每窗格后台资源的上限。
pub const MAX_PANES: usize = 16;
/// 单侧最小比例：再小就点不中窗格，也让分隔条互相压住。
pub const MIN_RATIO: f32 = 0.15;
/// 分隔条宽度（逻辑像素）。
pub const SPLITTER_SIZE: f32 = 6.0;

/// 切分方向。
///
/// 序列化用 Qt 的 row / column（旧会话的 layout.tree 就是这么写的），内部命名用
/// Horizontal/Vertical，因为它描述的是"分隔线是竖的还是横的"，与 Horizontal = 左右两半一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SplitDirection {
    /// 左右两半（Qt 的 orientation = "row"）。
    #[default]
    #[serde(rename = "row", alias = "horizontal", alias = "h", alias = "lr")]
    Horizontal,
    /// 上下两半（Qt 的 orientation = "column"）。
    #[serde(rename = "column", alias = "vertical", alias = "v", alias = "tb")]
    Vertical,
}

impl SplitDirection {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "horizontal" | "row" | "h" | "lr" | "leftright" | "left-right" => Some(Self::Horizontal),
            "vertical" | "column" | "v" | "tb" | "topbottom" | "top-bottom" => Some(Self::Vertical),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }

    pub fn is_horizontal(self) -> bool {
        matches!(self, Self::Horizontal)
    }
}

/// 分栏树：叶子是窗格，内部节点是二分。
///
/// 树里只放 PaneId，窗格自己的状态（页签、位置、视图）平铺在 Session::panes 里：
/// 切分/关闭只需要动树，不需要跟着搬窗格状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum LayoutNode {
    #[serde(rename = "pane")]
    Leaf {
        #[serde(rename = "paneId", alias = "pane")]
        pane: String,
    },
    Split {
        #[serde(rename = "orientation", alias = "direction")]
        direction: SplitDirection,
        #[serde(default = "default_ratio")]
        ratio: f32,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

fn default_ratio() -> f32 {
    0.5
}

impl Default for LayoutNode {
    fn default() -> Self {
        Self::single("p1")
    }
}

impl LayoutNode {
    pub fn single(pane: impl Into<String>) -> Self {
        Self::Leaf { pane: pane.into() }
    }

    /// 直接拼一个内部节点（会话迁移时按窗格列表重建树用）。
    pub fn split_node(
        direction: SplitDirection,
        ratio: f32,
        first: LayoutNode,
        second: LayoutNode,
    ) -> Self {
        Self::Split {
            direction,
            ratio: clamp_ratio(ratio),
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    pub fn leaves(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(MAX_PANES);
        self.collect_leaves(&mut out);
        out
    }

    fn collect_leaves(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf { pane } => out.push(pane.clone()),
            Self::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    pub fn pane_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Split { first, second, .. } => first.pane_count() + second.pane_count(),
        }
    }

    pub fn contains(&self, pane: &str) -> bool {
        match self {
            Self::Leaf { pane: own } => own == pane,
            Self::Split { first, second, .. } => first.contains(pane) || second.contains(pane),
        }
    }

    /// 把 target 叶子一分为二：原叶子留在 first，新窗格在 second。
    ///
    /// 新窗格放在 second 是刻意的：横向切分后"右边是新窗格"、纵向切分后"下面是新窗格"，
    /// 与 Explorer/Qt 版一致，用户按方向猜得到落点。
    pub fn split(
        &mut self,
        target: &str,
        direction: SplitDirection,
        new_pane: &str,
    ) -> Result<(), String> {
        if !self.contains(target) {
            return Err(format!("窗格不存在：{target}"));
        }
        if self.pane_count() >= MAX_PANES {
            return Err(format!("最多 {MAX_PANES} 个窗格"));
        }
        if self.contains(new_pane) {
            return Err(format!("窗格 id 重复：{new_pane}"));
        }
        let Some(node) = self.find_leaf_mut(target) else {
            return Err(format!("窗格不存在：{target}"));
        };
        let original = std::mem::replace(node, Self::Leaf { pane: String::new() });
        *node = Self::Split {
            direction,
            ratio: default_ratio(),
            first: Box::new(original),
            second: Box::new(Self::single(new_pane)),
        };
        Ok(())
    }

    fn find_leaf_mut(&mut self, pane: &str) -> Option<&mut LayoutNode> {
        match self {
            Self::Leaf { pane: own } if own == pane => Some(self),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .find_leaf_mut(pane)
                .or_else(|| second.find_leaf_mut(pane)),
        }
    }

    /// 关闭一个窗格：它的空间并入兄弟节点。
    ///
    /// 只剩一个窗格时拒绝（每个窗格恒有内容，关掉最后一个等于关窗口，不是布局操作）。
    pub fn close(&mut self, pane: &str) -> Result<String, String> {
        if self.pane_count() <= 1 {
            return Err("至少要保留一个窗格".to_string());
        }
        self.close_inner(pane).ok_or_else(|| format!("窗格不存在：{pane}"))
    }

    fn edge_leaf(&self, trailing: bool) -> &str {
        match self {
            Self::Leaf { pane } => pane,
            Self::Split { first, second, .. } => {
                if trailing { second } else { first }.edge_leaf(trailing)
            }
        }
    }

    fn close_inner(&mut self, target: &str) -> Option<String> {
        let Self::Split { first, second, .. } = self else {
            return None;
        };
        let first_is_target = matches!(**first, Self::Leaf { ref pane } if pane == target);
        let second_is_target = matches!(**second, Self::Leaf { ref pane } if pane == target);
        let (sibling, trailing) = if first_is_target {
            (second, false)
        } else if second_is_target {
            (first, true)
        } else {
            return first.close_inner(target).or_else(|| second.close_inner(target));
        };
        // 把同一分隔条另一侧上提，并返回离原窗格最近的树边界。
        let neighbor = sibling.edge_leaf(trailing).to_owned();
        *self = std::mem::replace(sibling.as_mut(), Self::single(""));
        Some(neighbor)
    }

    /// 分隔条数量 = 内部节点数（DFS 顺序，与 geometry().splitters 对齐）。
    pub fn split_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 0,
            Self::Split { first, second, .. } => 1 + first.split_count() + second.split_count(),
        }
    }

    pub fn ratio_at(&self, index: usize) -> Option<f32> {
        let mut cursor = 0usize;
        self.ratio_at_inner(index, &mut cursor)
    }

    fn ratio_at_inner(&self, index: usize, cursor: &mut usize) -> Option<f32> {
        match self {
            Self::Leaf { .. } => None,
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                if *cursor == index {
                    return Some(*ratio);
                }
                *cursor += 1;
                if let Some(found) = first.ratio_at_inner(index, cursor) {
                    return Some(found);
                }
                second.ratio_at_inner(index, cursor)
            }
        }
    }

    /// 按 DFS 下标设置比例（探针 splitRatio 与拖动分隔条共用）。
    pub fn set_ratio(&mut self, index: usize, ratio: f32) -> bool {
        let clamped = clamp_ratio(ratio);
        let mut cursor = 0usize;
        self.set_ratio_inner(index, clamped, &mut cursor)
    }

    fn set_ratio_inner(&mut self, index: usize, ratio: f32, cursor: &mut usize) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split {
                ratio: own,
                first,
                second,
                ..
            } => {
                if *cursor == index {
                    *own = ratio;
                    return true;
                }
                *cursor += 1;
                first.set_ratio_inner(index, ratio, cursor)
                    || second.set_ratio_inner(index, ratio, cursor)
            }
        }
    }

    /// 读盘后统一夹取：手改坏的 ratio（0 / 负数 / NaN）不能让窗格消失。
    pub fn normalized(&self) -> Self {
        match self {
            Self::Leaf { pane } => Self::Leaf { pane: pane.clone() },
            Self::Split {
                direction,
                ratio,
                first,
                second,
            } => Self::Split {
                direction: *direction,
                ratio: clamp_ratio(*ratio),
                first: Box::new(first.normalized()),
                second: Box::new(second.normalized()),
            },
        }
    }

    /// 递归算矩形。之所以不用嵌套分栏控件：分隔条宽度要可控、比例要是我们的真实状态
    /// （而不是"布局引擎算出来的近似值"），见 ADR 0006 的取舍。
    pub fn geometry(&self, area: Rect) -> LayoutGeometry {
        let mut geometry = LayoutGeometry::default();
        self.walk(area, &mut geometry, &mut 0usize);
        geometry
    }

    fn walk(&self, area: Rect, out: &mut LayoutGeometry, cursor: &mut usize) {
        match self {
            Self::Leaf { pane } => out.panes.push(PaneRect {
                pane: pane.clone(),
                rect: area,
            }),
            Self::Split {
                direction,
                ratio,
                first,
                second,
            } => {
                let index = *cursor;
                *cursor += 1;
                let horizontal = direction.is_horizontal();
                let span = if horizontal { area.width } else { area.height };
                let usable = (span - SPLITTER_SIZE).max(0.0);
                let first_span = (usable * clamp_ratio(*ratio))
                    .round()
                    .clamp(0.0, usable);
                let (first_area, splitter, second_area) = if horizontal {
                    (
                        Rect::new(area.x, area.y, first_span, area.height),
                        Rect::new(area.x + first_span, area.y, SPLITTER_SIZE, area.height),
                        Rect::new(
                            area.x + first_span + SPLITTER_SIZE,
                            area.y,
                            usable - first_span,
                            area.height,
                        ),
                    )
                } else {
                    (
                        Rect::new(area.x, area.y, area.width, first_span),
                        Rect::new(area.x, area.y + first_span, area.width, SPLITTER_SIZE),
                        Rect::new(
                            area.x,
                            area.y + first_span + SPLITTER_SIZE,
                            area.width,
                            usable - first_span,
                        ),
                    )
                };
                out.splitters.push(SplitterRect {
                    index,
                    direction: *direction,
                    rect: splitter,
                    // 拖动时"指针位置 -> 比例"要换算：origin/usable 就是这一层的可用区间。
                    origin: if horizontal { area.x } else { area.y },
                    usable,
                });
                first.walk(first_area, out, cursor);
                second.walk(second_area, out, cursor);
            }
        }
    }
}

pub fn clamp_ratio(ratio: f32) -> f32 {
    if !ratio.is_finite() {
        return 0.5;
    }
    ratio.clamp(MIN_RATIO, 1.0 - MIN_RATIO)
}

/// 逻辑像素矩形（与 GPUI 的 Bounds<Pixels> 同语义，但不依赖 GPUI）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn size(width: f32, height: f32) -> Self {
        Self::new(0.0, 0.0, width, height)
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaneRect {
    pub pane: String,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SplitterRect {
    /// DFS 下标，LayoutNode::set_ratio 用它定位。
    pub index: usize,
    pub direction: SplitDirection,
    pub rect: Rect,
    /// 所在父容器沿切分轴的起点。
    pub origin: f32,
    /// 父容器扣除分隔条后的可用长度。
    pub usable: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayoutGeometry {
    pub panes: Vec<PaneRect>,
    pub splitters: Vec<SplitterRect>,
}

impl SplitterRect {
    /// 指针绝对位置 -> 比例。用绝对位置而不是位移增量：越过阈值后窗格立刻贴住指针，
    /// 不会出现"拖了 40px 才开始动、位置却对不上"的错位感。
    pub fn ratio_at(&self, pointer: f32) -> f32 {
        if self.usable <= 0.0 {
            return 0.5;
        }
        clamp_ratio((pointer - self.origin) / self.usable)
    }
}

// ---- 外壳：左/右侧栏 + 下栏 ----

pub const LEFT_WIDTH_MIN: f64 = 180.0;
pub const LEFT_WIDTH_MAX: f64 = 480.0;
pub const LEFT_WIDTH_DEFAULT: f64 = 260.0;
pub const RIGHT_WIDTH_MIN: f64 = 240.0;
pub const RIGHT_WIDTH_MAX: f64 = 600.0;
pub const RIGHT_WIDTH_DEFAULT: f64 = 300.0;
pub const PANEL_HEIGHT_MIN: f64 = 120.0;
pub const PANEL_HEIGHT_MAX: f64 = 480.0;
pub const PANEL_HEIGHT_DEFAULT: f64 = 220.0;

/// 外壳里可拖拽/可折叠的三个区域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellTarget {
    Left,
    Right,
    Panel,
}

impl ShellTarget {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "left" | "leftsidebar" | "nav" | "sidebar" => Some(Self::Left),
            "right" | "rightsidebar" | "preview" => Some(Self::Right),
            "panel" | "bottom" | "bottompanel" => Some(Self::Panel),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Panel => "panel",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SidebarLayout {
    pub visible: bool,
    pub width: f64,
    /// 左侧栏当前视图（nav / thispc / recycle）；右侧栏固定 preview。
    pub view: String,
}

impl Default for SidebarLayout {
    fn default() -> Self {
        Self {
            visible: true,
            width: LEFT_WIDTH_DEFAULT,
            view: "nav".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BottomPanelLayout {
    pub visible: bool,
    pub height: f64,
    /// 下栏当前页签（0 = 输出，1 = 队列）。
    pub active_tab: usize,
}

impl Default for BottomPanelLayout {
    fn default() -> Self {
        Self {
            visible: false,
            height: PANEL_HEIGHT_DEFAULT,
            active_tab: 0,
        }
    }
}

/// 工作区外壳：左右侧栏 + 下栏。中央内容区的分栏树在 LayoutNode。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellTabOrder {
    pub left: [usize; 3],
    pub right: [usize; 2],
    pub bottom: [usize; 2],
    pub status: [usize; 3],
}

impl Default for ShellTabOrder {
    fn default() -> Self {
        Self { left: [0, 1, 2], right: [0, 1], bottom: [0, 1], status: [0, 1, 2] }
    }
}

impl ShellTabOrder {
    fn sanitize(&mut self) {
        for order in [self.left.as_mut_slice(), self.right.as_mut_slice(),
            self.bottom.as_mut_slice(), self.status.as_mut_slice()] {
            if !(0..order.len()).all(|index| order.contains(&index)) {
                for (index, slot) in order.iter_mut().enumerate() {
                    *slot = index;
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShellLayout {
    pub left: SidebarLayout,
    pub right: SidebarLayout,
    pub panel: BottomPanelLayout,
    pub tab_order: ShellTabOrder,
}

impl Default for ShellLayout {
    fn default() -> Self {
        Self {
            left: SidebarLayout::default(),
            // 右栏默认收起：ADR 0015 要求首次启动不被两侧挤窄，用户自己按 Ctrl+Alt+B 展开。
            right: SidebarLayout {
                visible: false,
                width: RIGHT_WIDTH_DEFAULT,
                view: "preview".to_string(),
            },
            panel: BottomPanelLayout::default(),
            tab_order: ShellTabOrder::default(),
        }
    }
}

impl ShellLayout {
    pub fn width_of(&self, target: ShellTarget) -> f64 {
        match target {
            ShellTarget::Left => self.left.width,
            ShellTarget::Right => self.right.width,
            ShellTarget::Panel => self.panel.height,
        }
    }

    pub fn visible_of(&self, target: ShellTarget) -> bool {
        match target {
            ShellTarget::Left => self.left.visible,
            ShellTarget::Right => self.right.visible,
            ShellTarget::Panel => self.panel.visible,
        }
    }

    pub fn set_visible(&mut self, target: ShellTarget, visible: bool) {
        match target {
            ShellTarget::Left => self.left.visible = visible,
            ShellTarget::Right => self.right.visible = visible,
            ShellTarget::Panel => self.panel.visible = visible,
        }
    }

    pub fn toggle(&mut self, target: ShellTarget) {
        let visible = self.visible_of(target);
        self.set_visible(target, !visible);
    }

    /// 设宽度/高度并夹取。UI 的拖拽与探针都走这里，不存在"探针绕过了夹取"的口子。
    pub fn set_width(&mut self, target: ShellTarget, value: f64) {
        match target {
            ShellTarget::Left => self.left.width = clamp_left(value),
            ShellTarget::Right => self.right.width = clamp_right(value),
            ShellTarget::Panel => self.panel.height = clamp_panel(value),
        }
    }

    pub fn sanitized(&self) -> Self {
        let mut shell = self.clone();
        shell.tab_order.sanitize();
        shell.left.width = clamp_left(shell.left.width);
        shell.right.width = clamp_right(shell.right.width);
        shell.panel.height = clamp_panel(shell.panel.height);
        if shell.panel.active_tab > 1 {
            shell.panel.active_tab = 0;
        }
        if !matches!(shell.left.view.as_str(), "nav" | "thispc" | "recycle") {
            shell.left.view = "nav".to_string();
        }
        if shell.right.view.is_empty() {
            shell.right.view = "preview".to_string();
        }
        shell
    }

    /// 侧栏实际占用的水平宽度（收起时为 0），布局算矩形要用。
    pub fn horizontal_reserve(&self) -> f64 {
        let left = if self.left.visible { self.left.width } else { 0.0 };
        let right = if self.right.visible { self.right.width } else { 0.0 };
        left + right
    }

    pub fn bottom_reserve(&self) -> f64 {
        if self.panel.visible {
            self.panel.height
        } else {
            0.0
        }
    }
}

pub fn clamp_left(value: f64) -> f64 {
    clamp_or_default(value, LEFT_WIDTH_MIN, LEFT_WIDTH_MAX, LEFT_WIDTH_DEFAULT)
}

pub fn clamp_right(value: f64) -> f64 {
    clamp_or_default(value, RIGHT_WIDTH_MIN, RIGHT_WIDTH_MAX, RIGHT_WIDTH_DEFAULT)
}

pub fn clamp_panel(value: f64) -> f64 {
    clamp_or_default(value, PANEL_HEIGHT_MIN, PANEL_HEIGHT_MAX, PANEL_HEIGHT_DEFAULT)
}

fn clamp_or_default(value: f64, min: f64, max: f64, default: f64) -> f64 {
    if !value.is_finite() {
        return default;
    }
    value.clamp(min, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_then_close_returns_to_single() {
        let mut tree = LayoutNode::single("p1");
        tree.split("p1", SplitDirection::Horizontal, "p2").unwrap();
        assert_eq!(tree.pane_count(), 2);
        assert_eq!(tree.split_count(), 1);
        tree.split("p2", SplitDirection::Vertical, "p3").unwrap();
        assert_eq!(tree.leaves(), vec!["p1", "p2", "p3"]);
        assert_eq!(tree.close("p2").unwrap(), "p3");
        assert_eq!(tree.leaves(), vec!["p1", "p3"]);
        assert_eq!(tree.close("p3").unwrap(), "p1");
        assert_eq!(tree, LayoutNode::single("p1"));
        assert!(tree.close("p1").is_err());
    }

    #[test]
    fn additional_panes_and_ratio_clamp() {
        let mut tree = LayoutNode::single("p1");
        for index in 1..MAX_PANES {
            tree.split(&format!("p{index}"), SplitDirection::Horizontal, &format!("p{}", index + 1)).unwrap();
        }
        assert_eq!(tree.pane_count(), MAX_PANES);
        assert!(tree.split("p1", SplitDirection::Horizontal, "overflow").is_err());
        assert_eq!(tree.close(&format!("p{MAX_PANES}")).unwrap(), format!("p{}", MAX_PANES - 1));
        tree.set_ratio(0, 0.9);
        assert_eq!(tree.ratio_at(0), Some(1.0 - MIN_RATIO));
        tree.set_ratio(0, f32::NAN);
        assert_eq!(tree.ratio_at(0), Some(0.5));
    }

    #[test]
    fn geometry_splits_without_gaps() {
        let mut tree = LayoutNode::single("p1");
        tree.split("p1", SplitDirection::Horizontal, "p2").unwrap();
        let geometry = tree.geometry(Rect::size(1000.0, 600.0));
        assert_eq!(geometry.panes.len(), 2);
        let first = &geometry.panes[0].rect;
        let second = &geometry.panes[1].rect;
        assert!((first.width - 497.0).abs() < 0.001);
        assert!((second.x - (first.right() + SPLITTER_SIZE)).abs() < 0.001);
        assert!((second.right() - 1000.0).abs() < 0.001);
        assert_eq!(geometry.splitters[0].rect.width, SPLITTER_SIZE);
    }

    #[test]
    fn shell_clamps_and_toggles() {
        let mut shell = ShellLayout::default();
        shell.set_width(ShellTarget::Left, 10.0);
        assert_eq!(shell.left.width, LEFT_WIDTH_MIN);
        shell.set_width(ShellTarget::Left, 9999.0);
        assert_eq!(shell.left.width, LEFT_WIDTH_MAX);
        shell.set_width(ShellTarget::Panel, 5.0);
        assert_eq!(shell.panel.height, PANEL_HEIGHT_MIN);
        shell.toggle(ShellTarget::Panel);
        assert!(shell.panel.visible);
        assert_eq!(shell.bottom_reserve(), PANEL_HEIGHT_MIN);
        let bad = ShellLayout {
            left: SidebarLayout { visible: true, width: f64::NAN, view: "nope".into() },
            ..ShellLayout::default()
        };
        assert_eq!(bad.sanitized().left.width, LEFT_WIDTH_DEFAULT);
        assert_eq!(bad.sanitized().left.view, "nav");
    }
}
