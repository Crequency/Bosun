//! 左侧栏"导航树"（M3b 视图 1）：快速访问 / 驱动器 / 目录树三段。
//!
//! 三条实现约束（都是 Qt 线归档缺陷第 0 条的直接对策）：
//!
//! 1. **绝不预枚举整棵磁盘树**：只有用户展开、或当前目录需要展开时才枚举那一层
//!    （`expanded` 集合就是全部真相），且枚举在后台线程里跑；
//! 2. **节点是扁平向量**：`rows()` 把"哪些节点可见"压成一个 `Vec<NavRow>`，
//!    渲染用 `uniform_list` 按可视区间取行。没有嵌套容器，也就没有"每层容器都要参与
//!    布局"的代价 —— 展开 500 个节点与展开 5 个节点的渲染成本一样；
//! 3. **展开与高亮是纯数据**：`expanded` / `children` / `current` 都是普通字段，
//!    自检与探针可以直接断言，不需要真的点鼠标。
//!
//! `rows()` 内部对"已展开的节点"是递归的，但递归深度 = 用户展开的深度而不是目录树
//! 深度，且每一层都只来自后台线程已经交回来的结果，所以它不会退化成"遍历整盘"。
//!
//! ## 图标与展开交互（M6）
//!
//! 目录行不再画小三角，改用 Material 的 `folder` / `folder-open`（assets/icons/material，
//! 与中央列表的文件图标同一套，保留 SVG 自身颜色）。交互分两个命中区，各管一件事：
//!
//! - **点文件夹图标 = 展开/折叠**（`nav-folder-<row>`，stop_propagation）；
//! - **点行内其它地方 = 导航到该目录**（当前页签/新页签，与以前一致）。
//!
//! 这样"看层级"和"进目录"不再抢同一个点击：Win11 资源管理器也是这两件事分给两个目标，
//! 而且折叠态的 folder / 展开态的 folder-open 本身就是状态指示器——不需要额外的三角。
//! 层级的可辨性靠缩进（每层 `INDENT`）+ 图标列固定宽度，不靠箭头。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver};

use bosun_core::Location;
use bosun_win::drives::DriveInfo;
use bosun_win::places::Place;
use gpui::{
    div, px, uniform_list, AnyElement, ClickEvent, Context, InteractiveElement, IntoElement,
    MouseButton, MouseUpEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    UniformListScrollHandle,
};

use crate::file_icons;
use crate::icon_font;
use crate::root::RootView;
use crate::theme;

/// 树行高。左侧栏比中央列表紧凑：22 与状态栏/页头同一档。
pub const NAV_ROW_HEIGHT: f32 = 22.0;
/// 每层缩进。
///
/// 从 12 提到 14：小三角去掉之后，树里唯一能表达"这是第几层"的就是这段留白 +
/// 16 px 的文件夹图标；12 会让图标几乎贴住上一层的图标，层级看不出来。
const INDENT: f32 = 14.0;
/// 目录/快捷项图标边长（逻辑像素）。16 是 Material folder 在树行高（22）里不挤的最大值。
const NAV_ICON: f32 = 16.0;
/// 展开深度上限：防止 junction/symlink 环被用户一路点下去时无限展开。
/// 它与"整盘预枚举"无关 —— 这里限的是**手动展开**的层数。
const MAX_DEPTH: usize = 32;

/// 行集合的两种口径：目录树视图只给树；快速访问视图只给快捷入口。
///
/// 为什么不是两次渲染同一份行：左栏现在是两个独立视图（用户明确要求分开），
/// 各自的行集合必须只包含自己那部分，否则 tab 之间的差别就没了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowsMode {
    Tree,
    QuickAccess,
}

/// 一行的类型。渲染与点击行为都按它分派。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    /// 段标题（快速访问 / 驱动器 / 目录树），不可点。
    Section,
    /// 虚拟位置（此电脑 / 回收站）：中央区页签，不在文件系统里。
    Place,
    /// 快速访问里的标准目录。
    Quick,
    /// 用户固定的目录。
    Pinned,
    /// 驱动器（平铺列表，点击导航）。
    Drive,
    /// 目录树节点（可展开）。
    Dir,
    /// 提示行（"正在查询驱动器…" / "（空）" / 枚举失败原因）。
    Hint,
}

/// 一个可见行。所有字段都是渲染/点击直接要用的值，渲染期不再查表。
#[derive(Debug, Clone)]
pub struct NavRow {
    pub kind: RowKind,
    /// 缩进层数（渲染时乘 INDENT）。
    pub depth: usize,
    pub label: String,
    /// 目标 location URI；Section/Hint 为空。
    pub target: String,
    /// 目录的绝对路径（展开、高亮、右键菜单都用它）；非目录为空。
    pub path: String,
    /// Some(true) 展开 / Some(false) 折叠 / None 无箭头。
    pub expanded: Option<bool>,
    /// 已展开但子目录还没回来。
    pub loading: bool,
    /// 是不是当前目录（高亮）。
    pub current: bool,
    /// 右侧附加信息（"NTFS · 剩余 420 GB" 这种）。
    pub detail: String,
}

impl NavRow {
    fn section(label: &str) -> Self {
        Self {
            kind: RowKind::Section,
            depth: 0,
            label: label.to_string(),
            target: String::new(),
            path: String::new(),
            expanded: None,
            loading: false,
            current: false,
            detail: String::new(),
        }
    }

    fn hint(depth: usize, label: &str) -> Self {
        Self {
            kind: RowKind::Hint,
            depth,
            label: label.to_string(),
            ..Self::section("")
        }
    }
}

/// 子目录（只有名字与完整路径两项：树不需要大小/时间）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirChild {
    pub name: String,
    pub path: String,
}

/// 导航树模型。
pub struct NavTree {
    quick: Vec<Place>,
    pinned: Vec<String>,
    drives: Vec<DriveInfo>,
    /// 已展开目录的归一化 key。
    expanded: BTreeSet<String>,
    /// 已枚举的子目录：key → 结果。Err 是枚举失败的原因（展开后显示一行灰字）。
    children: BTreeMap<String, Result<Vec<DirChild>, String>>,
    /// 枚举中的 key（渲染成"正在读取…"）。
    loading: BTreeSet<String>,
    /// 进行中的后台枚举。
    pending: Vec<(String, Receiver<Result<Vec<DirChild>, String>>)>,
    /// 当前目录（绝对路径），用于高亮。
    current: String,
}

impl Default for NavTree {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new())
    }
}

impl NavTree {
    pub fn new(quick: Vec<Place>, pinned: Vec<String>) -> Self {
        Self {
            quick,
            pinned,
            drives: Vec::new(),
            expanded: BTreeSet::new(),
            children: BTreeMap::new(),
            loading: BTreeSet::new(),
            pending: Vec::new(),
            current: String::new(),
        }
    }

    pub fn set_drives(&mut self, drives: Vec<DriveInfo>) {
        self.drives = drives;
    }

    pub fn drives(&self) -> &[DriveInfo] {
        &self.drives
    }

    pub fn pinned(&self) -> &[String] {
        &self.pinned
    }

    /// 固定/取消固定一个目录（快速访问的"固定项"）。
    ///
    /// 目前只有探针入口能写：原生 Shell 菜单不接受"插入我们自己的菜单项"，
    /// 而自绘一套要和 M2b 的原生菜单并存，留给后续单独一轮。
    pub fn toggle_pin(&mut self, path: &str) -> bool {
        let key = key_of(path);
        let existing = self.pinned.iter().position(|item| key_of(item) == key);
        match existing {
            Some(index) => {
                self.pinned.remove(index);
                true
            }
            None => {
                if self.pinned.len() >= 12 {
                    // 固定项占的是左栏最宝贵的顶部空间：超过一屏就没意义了。
                    return false;
                }
                self.pinned.push(bosun_core::normalize_path(path));
                true
            }
        }
    }

    /// 某个目录的内容可能被外部改过：丢掉缓存，下次展开重新枚举。
    pub fn invalidate(&mut self, path: &str) {
        let key = key_of(path);
        self.children.remove(&key);
        if self.expanded.contains(&key) {
            self.request_load(path);
        }
    }

    /// 用当前目录更新高亮；目录变了就展开到它的父链（验收要求"自动展开并高亮"）。
    ///
    /// 返回是否产生了变化（调用方据此决定要不要 notify / 落盘）。
    pub fn set_current(&mut self, location: &str) -> bool {
        let path = match Location::parse(location) {
            Ok(Location::Fs(path)) => path.to_string_lossy().into_owned(),
            // 虚拟位置（thispc: / recycle:）没有树节点：清掉高亮即可。
            _ => {
                let changed = !self.current.is_empty();
                self.current.clear();
                return changed;
            }
        };
        let normalized = bosun_core::normalize_path(&path);
        if key_of(&normalized) == key_of(&self.current) {
            return false;
        }
        self.current = normalized.clone();
        self.reveal(&normalized);
        true
    }

    pub fn current(&self) -> &str {
        &self.current
    }

    /// 展开到目标路径的父链（每一层都发起一次枚举；各层并行回来，不必串行等）。
    pub fn reveal(&mut self, path: &str) {
        for ancestor in ancestors(path) {
            let key = key_of(&ancestor);
            if self.expanded.insert(key.clone()) {
                self.request_load(&ancestor);
            } else if !self.children.contains_key(&key) && !self.loading.contains(&key) {
                // 展开过但当时失败/没回来：再要一次，否则用户看到的永远是空节点。
                self.request_load(&ancestor);
            }
        }
    }

    pub fn is_expanded(&self, path: &str) -> bool {
        self.expanded.contains(&key_of(path))
    }

    /// 只展开不折叠（探针 §nav expand§ 与"展开到当前目录"共用）。
    pub fn expand(&mut self, path: &str) {
        self.expanded.insert(key_of(path));
        self.request_load(path);
    }

    /// 展开/折叠。展开时才枚举这一层（懒加载的唯一入口）。
    pub fn toggle(&mut self, path: &str) -> bool {
        let key = key_of(path);
        if self.expanded.remove(&key) {
            return true;
        }
        self.expanded.insert(key);
        if !self.children.contains_key(&key_of(path)) {
            self.request_load(path);
        }
        true
    }

    /// 当前展开的目录（探针 state 用）。
    pub fn expanded_paths(&self) -> Vec<String> {
        self.expanded.iter().cloned().collect()
    }

    /// 有没有后台枚举在跑（决定轮询节奏）。
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// 收后台枚举结果。返回是否发生变化。
    pub fn poll(&mut self) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut index = 0;
        while index < self.pending.len() {
            let finished: Option<Result<Vec<DirChild>, String>> =
                match self.pending[index].1.try_recv() {
                    Ok(result) => Some(result),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    // 线程挂了：按枚举失败处理，不能让节点永远停在"正在读取…"。
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        Some(Err("枚举线程异常退出".to_string()))
                    }
                };
            match finished {
                Some(result) => {
                    let (path, _) = self.pending.remove(index);
                    let key = key_of(&path);
                    self.loading.remove(&key);
                    self.children.insert(key, result);
                    changed = true;
                }
                None => index += 1,
            }
        }
        changed
    }

    fn request_load(&mut self, path: &str) {
        let key = key_of(path);
        if self.children.contains_key(&key) || self.loading.contains(&key) {
            return;
        }
        self.loading.insert(key.clone());
        let (sender, receiver) = channel();
        let target = path.to_string();
        // 枚举放后台线程：网络路径/坏扇区都可能让一次 read 卡上几秒，
        // 主线程绝不能等它（Qt 线的卡死就是这么来的）。
        let spawned = std::thread::Builder::new()
            .name("bosun-nav-tree".to_string())
            .spawn(move || {
                let _ = sender.send(enumerate_children(&target));
            });
        if spawned.is_err() {
            self.loading.remove(&key);
            self.children
                .insert(key, Err("无法创建枚举线程".to_string()));
            return;
        }
        self.pending.push((key, receiver));
    }

    /// 把树压成可见行向量。
    pub fn rows(&self, mode: RowsMode) -> Vec<NavRow> {
        match mode {
            RowsMode::Tree => self.tree_rows(),
            RowsMode::QuickAccess => self.quick_rows(),
        }
    }

    /// 目录树视图：只有树（驱动器根 + 已展开的子目录）。
    fn tree_rows(&self) -> Vec<NavRow> {
        let mut rows = Vec::new();
        let roots: Vec<String> = self.drives.iter().map(|drive| drive.root.clone()).collect();
        if roots.is_empty() {
            rows.push(NavRow::hint(0, "正在查询驱动器…"));
        }
        for root in roots {
            self.push_tree(&root, 0, &mut rows);
        }
        rows
    }

    /// 快速访问视图：两个虚拟位置快捷入口 + 六个标准目录 + 固定项。
    fn quick_rows(&self) -> Vec<NavRow> {
        let mut rows = Vec::new();
        // 此电脑 / 回收站是**中央区页签**的入口，不是左栏内嵌页面。
        rows.push(self.place_row("此电脑", "thispc:"));
        rows.push(self.place_row("回收站", "recycle:"));
        rows.push(NavRow::section("快速访问"));
        for place in &self.quick {
            rows.push(self.node_row(RowKind::Quick, &place.path, place.label.to_string(), 0));
        }
        for path in &self.pinned {
            let label = last_segment(path).unwrap_or_else(|| path.clone());
            rows.push(self.node_row(RowKind::Pinned, path, label, 0));
        }
        if self.quick.is_empty() && self.pinned.is_empty() {
            rows.push(NavRow::hint(0, "没有可用的快速访问项"));
        }
        rows
    }

    fn push_tree(&self, path: &str, depth: usize, rows: &mut Vec<NavRow>) {
        let key = key_of(path);
        let expanded = self.expanded.contains(&key);
        let mut row = self.node_row(RowKind::Dir, path, display_name(path), depth);
        row.expanded = Some(expanded);
        row.loading = self.loading.contains(&key);
        rows.push(row);
        if !expanded || depth >= MAX_DEPTH {
            return;
        }
        match self.children.get(&key) {
            None => rows.push(NavRow::hint(depth + 1, "正在读取…")),
            Some(Err(err)) => rows.push(NavRow::hint(depth + 1, err)),
            Some(Ok(children)) if children.is_empty() => rows.push(NavRow::hint(depth + 1, "（空）")),
            Some(Ok(children)) => {
                for child in children {
                    self.push_tree(&child.path, depth + 1, rows);
                }
            }
        }
    }

    fn place_row(&self, label: &str, target: &str) -> NavRow {
        NavRow {
            kind: RowKind::Place,
            depth: 0,
            label: label.to_string(),
            target: target.to_string(),
            path: String::new(),
            expanded: None,
            loading: false,
            current: false,
            detail: String::new(),
        }
    }

    fn node_row(&self, kind: RowKind, path: &str, label: String, depth: usize) -> NavRow {
        let target = format!("fs:{}", path.replace('\\', "/"));
        NavRow {
            kind,
            depth,
            label,
            target,
            path: path.to_string(),
            expanded: None,
            loading: false,
            current: !self.current.is_empty() && key_of(path) == key_of(&self.current),
            detail: String::new(),
        }
    }
}

/// 枚举一层子目录（后台线程里跑）。
///
/// 只用 bosun_core::enumerate_fs：它已经是 10 万项目录的快路径（FindFirstFileExW +
/// LARGE_FETCH），并且带属性位 —— 隐藏/系统目录按资源管理器的默认行为滤掉，
/// 否则 $Recycle.Bin、System Volume Information 会爬满整棵树。
pub fn children_for(path: &str) -> Result<Vec<DirChild>, String> {
    enumerate_children(path)
}

fn enumerate_children(path: &str) -> Result<Vec<DirChild>, String> {
    let cancel = AtomicBool::new(false);
    let mut children: Vec<DirChild> = Vec::new();
    let result = bosun_core::enumerate_fs(
        Path::new(path),
        &mut |entry| {
            if !entry.is_dir() || entry.attrs.hidden || entry.attrs.system {
                return;
            }
            children.push(DirChild {
                name: entry.name.to_string(),
                path: entry.path.to_string(),
            });
        },
        &cancel,
    );
    match result {
        Ok(_) => {
            children.sort_by(|left, right| {
                left.name
                    .to_lowercase()
                    .cmp(&right.name.to_lowercase())
                    .then_with(|| left.name.cmp(&right.name))
            });
            Ok(children)
        }
        Err(err) => Err(err.message()),
    }
}

/// 路径归一化成比较用的 key：反斜杠、小写、驱动器根补尾部反斜杠。
///
/// Windows 路径大小写不敏感；不归一化就会出现"两个大小写不同的同一个目录各展开一份"。
pub fn key_of(path: &str) -> String {
    let normalized = bosun_core::normalize_path(path);
    let lower = normalized.to_lowercase();
    if lower.len() == 2 && lower.ends_with(':') {
        format!("{lower}\\")
    } else {
        lower
    }
}

/// 目标路径的所有祖先（含目标自己）。
///
/// `D:\Temp\a` → `[D:\, D:\Temp, D:\Temp\a]`；UNC 路径同理按段切。
pub fn ancestors(path: &str) -> Vec<String> {
    let normalized = bosun_core::normalize_path(path);
    if normalized.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut current = normalized.clone();
    loop {
        out.push(current.clone());
        let trimmed = current.trim_end_matches('\\');
        // 驱动器根（"D:"）停在这里。
        if trimmed.len() <= 2 && trimmed.ends_with(':') {
            break;
        }
        match trimmed.rsplit_once('\\') {
            Some((parent, _)) if !parent.is_empty() => {
                let next = if parent.ends_with(':') {
                    format!("{parent}\\")
                } else {
                    parent.to_string()
                };
                if next == current {
                    break;
                }
                current = next;
            }
            _ => break,
        }
    }
    out.reverse();
    out
}

fn display_name(path: &str) -> String {
    last_segment(path).unwrap_or_else(|| path.to_string())
}

fn last_segment(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let name = trimmed.rsplit(['\\', '/']).next()?;
    (!name.is_empty()).then(|| name.to_string())
}

// ---- 渲染 ----

/// 目录树视图：一条 uniform_list，行数与 rows(Tree) 同源。
pub fn render_tree(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    render_rows(root, cx, RowsMode::Tree)
}

/// 快速访问视图。
pub fn render(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    render_rows(root, cx, RowsMode::QuickAccess)
}

fn render_rows(root: &mut RootView, cx: &mut Context<RootView>, mode: RowsMode) -> AnyElement {
    let rows = root.left.tree.rows(mode);
    let count = rows.len();
    if count == 0 {
        return div().flex_1().into_any_element();
    }
    // 两个视图各有一条 uniform_list（id 与 scroll handle 都必须分开，否则滚动会串）。
    let (list_id, scroll_key) = match mode {
        RowsMode::Tree => ("left-tree-rows", "tree"),
        RowsMode::QuickAccess => ("left-quick-rows", "quickaccess"),
    };
    let scroll: UniformListScrollHandle = root.left.scroll_for(scroll_key);
    // 导航到新目录后把它的行滚进来：只做一次，之后用户自己滚不会被抢。
    if mode == RowsMode::Tree && root.left.take_reveal_pending() {
        match rows.iter().position(|row| row.current) {
            Some(index) => scroll.scroll_to_item(index, gpui::ScrollStrategy::Top),
            // 父链还在枚举/树里没有这个路径（例如无盘符的 UNC）：留着标志等下一帧。
            None => root.left.keep_reveal_pending(),
        }
    }
    uniform_list(
        list_id,
        count,
        cx.processor(
            move |root, range: std::ops::Range<usize>, window, cx| {
                // 行数据每帧现算：它只包含"可见节点"，成本与展开深度成正比，
                // 与磁盘上有多少目录无关。
                let rows = if mode == RowsMode::Tree {
                    root.left.tree.rows(RowsMode::Tree)
                } else {
                    root.left.tree.rows(RowsMode::QuickAccess)
                };
                // Material 图标按**设备像素**光栅化：DPI 缩放比在这里抄一份（uni-list 的
                // 行渲染闭包拿不到 Window，与 file_panel 的 icon_scale 同一做法）。
                let scale = window.scale_factor();
                let mut items = Vec::with_capacity(range.len());
                for index in range {
                    let row = rows.get(index).cloned();
                    if let Some(row) = row {
                        items.push(render_row(root, index, &row, scale, cx));
                    }
                }
                items
            },
        ),
    )
    .track_scroll(&scroll)
    .h_full()
    .into_any_element()
}

fn render_row(
    root: &mut RootView,
    index: usize,
    row: &NavRow,
    scale: f32,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let is_section = row.kind == RowKind::Section;
    let is_hint = row.kind == RowKind::Hint;
    let selectable = !is_section && !is_hint;

    let mut element = div()
        .id(SharedString::from(format!("nav-row-{index}")))
        .h(px(NAV_ROW_HEIGHT))
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .pl(px(6.0 + row.depth as f32 * INDENT))
        .pr(px(6.0))
        .text_size(px(if is_section { 11.0 } else { 12.0 }))
        .text_color(if is_section {
            theme::text_tertiary()
        } else if row.current {
            theme::text_primary()
        } else if is_hint {
            theme::text_tertiary()
        } else {
            theme::text_secondary()
        });

    if row.current {
        // 当前目录：底色标出来就够了。左栏不抢中央列表的焦点与选中语义。
        element = element.bg(theme::shell_active_background());
    } else if selectable {
        element = element.hover(|style| style.bg(theme::row_hover_background()));
    }

    // 图标列：固定 16 px，所有行（含段标题/提示）都占同一格，
    // 于是"标签起点"只由层级缩进决定，不会被图标有无推来推去。
    // 目录行的文件夹图标就是展开指示器，也是展开/折叠的命中区（见 render_row_icon）。
    element = element.child(render_row_icon(root, row, index, scale, cx));

    element = element.child(
        div()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(SharedString::from(row.label.clone())),
    );
    if !row.detail.is_empty() {
        element = element.child(
            div()
                .flex_shrink_0()
                .text_size(px(10.0))
                .text_color(theme::text_tertiary())
                .child(SharedString::from(row.detail.clone())),
        );
    }

    if selectable {
        let target = row.target.clone();
        let path = row.path.clone();
        let expandable = row.expanded.is_some();
        element = element
            .cursor_pointer()
            .on_click(cx.listener(move |root, event: &ClickEvent, _window, cx| {
                // Ctrl+点击复用当前页签；否则开新页签（左栏是"去哪"的入口）。
                root.nav_activate(&target, event.modifiers().control, cx);
            }))
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |root, _event: &MouseUpEvent, _window, cx| {
                    // 只有目录树节点有 Shell 目录菜单；快速访问/驱动器行不弹，
                    // 避免"点什么都是同一份新建/属性菜单"的噪声。
                    if expandable {
                        root.nav_open_menu(&path, cx);
                    }
                }),
            );
    }

    element.into_any_element()
}

/// 一行左侧的图标 + （目录行时）展开命中区。
///
/// 为什么目录的展开/折叠落在**图标**上而不是整行：整行已经是"导航到该目录"的命中区，
/// 一个点击不能同时表达两个意图。图标独立成一个小命中区（16×16，比 12 px 的三角更好点中），
/// 点击时 `stop_propagation`，行上的导航就不会跟着触发——与 Qt 线"箭头只管展开"是同一条语义，
/// 只是把箭头换成了本身就表达状态的文件夹图标（folder / folder-open）。
fn render_row_icon(
    root: &mut RootView,
    row: &NavRow,
    index: usize,
    scale: f32,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let body = match row.kind {
        RowKind::Dir => {
            let expanded = row.expanded.unwrap_or(false);
            let choice = file_icons::match_icon(&row.label, "", true, expanded);
            let image = {
                let renderer = cx.svg_renderer();
                root.left
                    .nav_icons
                    .image(&renderer, choice.icon, NAV_ICON, scale)
            };
            match image {
                // Material 保留 SVG 自身颜色（folder 是琥珀色）：树里"这是目录"靠形状+颜色，
                // 与下面 Fluent 单色字号的控制类图标区分得开。
                Some(image) => file_icons::icon_element(image, NAV_ICON),
                // SVG 坏了也不能让行少一个图标位：退回同族的单色字形。
                None => icon_font::icon("folder", NAV_ICON, theme::icon_color()),
            }
        }
        RowKind::Place => {
            // 虚拟位置：此电脑 / 回收站（target 前缀判别，比按 label 文案判更稳）。
            let name = if row.target.starts_with("recycle") {
                "delete"
            } else {
                "desktop"
            };
            icon_font::icon(name, NAV_ICON, theme::icon_color())
        }
        RowKind::Quick | RowKind::Pinned => {
            // 它们确实都是目录：与树上同一张 folder，多一种图标只是多一种噪音。
            let choice = file_icons::match_icon(&row.label, "", true, false);
            let image = {
                let renderer = cx.svg_renderer();
                root.left
                    .nav_icons
                    .image(&renderer, choice.icon, NAV_ICON, scale)
            };
            match image {
                Some(image) => file_icons::icon_element(image, NAV_ICON),
                None => icon_font::icon("folder", NAV_ICON, theme::icon_color()),
            }
        }
        RowKind::Drive => icon_font::icon("hard-drive", NAV_ICON, theme::icon_color()),
        // 段标题与提示行只占位：不画图标，但不能不占位（否则标签会比节点更靠左）。
        _ => div().w(px(NAV_ICON)).into_any_element(),
    };

    let mut cell = div()
        .id(SharedString::from(format!("nav-icon-{index}")))
        .w(px(NAV_ICON))
        .h(px(NAV_ICON))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center();

    // 只有"可展开的目录"才把点击接到展开/折叠上：快速访问与固定项是叶子。
    if row.kind == RowKind::Dir && row.expanded.is_some() {
        let path = row.path.clone();
        cell = cell
            .cursor_pointer()
            .on_click(cx.listener(move |root, _event: &ClickEvent, _window, cx| {
                // 吃掉这次点击：否则同一帧里外层行的"导航"也会触发，用户会以为点图标进目录了。
                cx.stop_propagation();
                root.nav_toggle(&path, cx);
            }));
    }

    cell.child(body).into_any_element()
}

/// 探针/自检用的窄入口：祖先链的归一化 key（纯函数，可离线断言）。
pub fn ancestor_keys(path: &str) -> Vec<String> {
    ancestors(path).iter().map(|item| key_of(item)).collect()
}