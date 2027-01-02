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

use bosun_compare::Mode;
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
pub const NAV_ROW_HEIGHT: f32 = 28.0;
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
    pin_drives: bool,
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
            pin_drives: false,
            expanded: BTreeSet::new(),
            children: BTreeMap::new(),
            loading: BTreeSet::new(),
            pending: Vec::new(),
            current: String::new(),
        }
    }

    pub fn set_drives(&mut self, drives: Vec<DriveInfo>) {
        for previous in &self.drives {
            let same_volume = drives.iter().any(|drive| {
                drive.letter == previous.letter && drive.kind == previous.kind
                    && !drive.volume_serial.zip(previous.volume_serial).is_some_and(|(new, old)| new != old)
                    && !drive.network_path.as_ref().zip(previous.network_path.as_ref())
                        .is_some_and(|(new, old)| new != old)
            });
            if !same_volume {
                let root = key_of(&previous.root);
                // 已拔出的卷仍可能有目录查询在路上，别让结果落到复用同一盘符的新卷上。
                self.expanded.retain(|key| !key.starts_with(&root));
                self.children.retain(|key, _| !key.starts_with(&root));
                self.loading.retain(|key| !key.starts_with(&root));
                self.pending.retain(|(key, _)| !key.starts_with(&root));
            }
        }
        self.drives = drives;
        self.set_pin_drives(self.pin_drives);
    }

    pub fn pin_drives(&self) -> bool {
        self.pin_drives
    }

    pub fn set_pin_drives(&mut self, enabled: bool) {
        self.pin_drives = enabled;
        if !enabled {
            return;
        }
        let current_root = ancestors(&self.current).first().map(|path| key_of(path));
        let roots = self.drives.iter().map(|drive| key_of(&drive.root));
        let keep = roots.clone().filter(|root| self.expanded.contains(root))
            .min_by_key(|root| Some(root) != current_root.as_ref());
        if let Some(keep) = keep {
            self.collapse_other_drives(&keep);
        }
    }

    fn collapse_other_drives(&mut self, root: &str) {
        for drive in &self.drives {
            let key = key_of(&drive.root);
            if key != root {
                self.expanded.remove(&key);
            }
        }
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
            self.expand(&ancestor);
        }
    }

    pub fn is_expanded(&self, path: &str) -> bool {
        self.expanded.contains(&key_of(path))
    }

    /// 只展开不折叠（探针 §nav expand§ 与"展开到当前目录"共用）。
    pub fn expand(&mut self, path: &str) {
        let key = key_of(path);
        if self.pin_drives && self.drives.iter().any(|drive| key_of(&drive.root) == key) {
            self.collapse_other_drives(&key);
        }
        self.expanded.insert(key.clone());
        if !self.children.contains_key(&key) {
            self.request_load(path);
        }
    }

    /// 展开/折叠。展开时才枚举这一层（懒加载的唯一入口）。
    pub fn toggle(&mut self, path: &str) -> bool {
        let key = key_of(path);
        if self.expanded.remove(&key) {
            return true;
        }
        self.expand(path);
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
                        Some(Err(crate::tr_src!("navTree", "枚举线程异常退出").to_string()))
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
                .insert(key, Err(crate::tr_src!("navTree", "无法创建枚举线程").to_string()));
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
            rows.push(NavRow::hint(0, crate::tr_src!("navTree", "正在查询驱动器…")));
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
        rows.push(self.place_row(crate::tr_src!("navTree", "此电脑"), "thispc:"));
        rows.push(self.place_row(crate::tr_src!("navTree", "回收站"), "recycle:"));
        rows.push(NavRow::section(crate::tr_src!("navTree", "快速访问")));
        for place in &self.quick {
            rows.push(self.node_row(RowKind::Quick, &place.path, place.label.to_string(), 0));
        }
        for path in &self.pinned {
            let label = last_segment(path).unwrap_or_else(|| path.clone());
            rows.push(self.node_row(RowKind::Pinned, path, label, 0));
        }
        if self.quick.is_empty() && self.pinned.is_empty() {
            rows.push(NavRow::hint(0, crate::tr_src!("navTree", "没有可用的快速访问项")));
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
            None => rows.push(NavRow::hint(depth + 1, crate::tr_src!("navTree", "正在读取…"))),
            Some(Err(err)) => rows.push(NavRow::hint(depth + 1, err)),
            Some(Ok(children)) if children.is_empty() => rows.push(NavRow::hint(depth + 1, crate::tr_src!("navTree", "（空）"))),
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

const TREE_MOTION_LIMIT: usize = 5;

pub(crate) struct BranchMotion {
    path: String,
    started: std::time::Instant,
    closing: bool,
    waiting_for_children: bool,
    departing: Vec<NavRow>,
}

impl BranchMotion {
    pub(crate) fn new(tree: &NavTree, path: &str) -> Self {
        let path = key_of(path);
        let closing = tree.is_expanded(&path);
        let departing = if closing {
            let rows = tree.rows(RowsMode::Tree);
            branch_rows(&rows, &path).map_or_else(Vec::new, |(_, range)| {
                rows[range].iter().take(TREE_MOTION_LIMIT).cloned().collect()
            })
        } else {
            Vec::new()
        };
        let waiting_for_children = !closing && !tree.children.contains_key(&path);
        Self { path, started: std::time::Instant::now(), closing, waiting_for_children, departing }
    }
}

fn branch_rows(rows: &[NavRow], path: &str) -> Option<(usize, std::ops::Range<usize>)> {
    let parent = rows.iter().position(|row| !row.path.is_empty() && key_of(&row.path) == path)?;
    let start = parent + 1;
    let end = start + rows[start..].iter().take_while(|row| row.depth > rows[parent].depth).count();
    Some((parent, start..end))
}

/// 目录树视图：一条 uniform_list，行数与 rows(Tree) 同源。
pub fn render_tree(root: &mut RootView, window: &gpui::Window, cx: &mut Context<RootView>) -> AnyElement {
    let mut toolbar = div().h(px(32.)).flex_shrink_0().flex().items_center().gap_1().px(px(6.));
    for (pin, enabled, icon, label) in [
        (false, root.left.link_tree, "link", crate::tr_src!("navTree", "跟随活动目录")),
        (true, root.left.tree.pin_drives(), "magnet", crate::tr_src!("navTree", "固定驱动器")),
    ] {
        let button = div().id(icon).w(px(26.)).h(px(26.)).rounded(px(5.))
            .flex().items_center().justify_center().cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .tooltip(crate::file_panel::toolbar_tip(label))
            .child(icon_font::icon(icon, 15., if enabled { theme::accent() } else { theme::text_secondary() }))
            .on_click(cx.listener(move |root, _, _, cx| root.toggle_tree_option(pin, cx)));
        toolbar = toolbar.child(if enabled { button.bg(theme::shell_active_background()) } else { button });
    }
    let body = render_rows(root, cx, RowsMode::Tree, window.scale_factor(), Some(window));
    div().flex().flex_col().flex_1().min_h(px(0.)).overflow_hidden().child(toolbar).child(body).into_any_element()
}

/// 快速访问视图。
pub fn render(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    let body = render_rows(root, cx, RowsMode::QuickAccess, 1., None);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .child(body)
        .into_any_element()
}

/// 左侧窗格底部的工具列表。
pub(crate) fn tools_footer(root: &mut RootView, cx: &mut Context<RootView>) -> AnyElement {
    let expanded = root.left.env_expanded;
    let header = div()
        .id("left-tools-toggle")
        .h(px(28.))
        .flex_shrink_0()
        .px(px(6.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(5.))
        .text_size(px(11.5))
        .text_color(theme::text_secondary())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(|root, _, _, cx| {
            root.left.env_expanded = !root.left.env_expanded;
            cx.notify();
        }))
        .child(icon_font::icon("terminal", 15., theme::icon_color()))
        .child(crate::tr_src!("navTree", "工具"))
        .child(div().flex_1())
        .child(icon_font::icon(
            if expanded { "chevron-down" } else { "chevron-right" },
            14.,
            theme::icon_color(),
        ));
    let mut footer = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(1.))
        .p(px(4.))
        .border_t_1()
        .border_color(theme::divider())
        .child(header);
    if expanded {
        footer = footer.child(
            div()
                .id("left-env-editor")
                .h(px(26.))
                .flex_shrink_0()
                .pl(px(22.))
                .pr(px(6.))
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()).text_color(theme::text_primary()))
                .on_click(cx.listener(|root, _, window, cx| root.open_env_editor(window, cx)))
                .child(icon_font::icon("settings", 14., theme::icon_color()))
                .child(crate::tr_src!("navTree", "环境变量编辑器")),
        );
        let compare_expanded = root.left.compare_expanded;
        footer = footer.child(
            div()
                .id("left-compare-toggle")
                .h(px(26.))
                .flex_shrink_0()
                .pl(px(22.))
                .pr(px(6.))
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()).text_color(theme::text_primary()))
                .on_click(cx.listener(|root, _, _, cx| {
                    root.left.compare_expanded = !root.left.compare_expanded;
                    cx.notify();
                }))
                .child(icon_font::icon("view-details", 14., theme::icon_color()))
                .child(crate::tr_src!("navTree", "比较工具"))
                .child(div().flex_1())
                .child(icon_font::icon(
                    if compare_expanded { "chevron-down" } else { "chevron-right" },
                    14.,
                    theme::icon_color(),
                )),
        );
        if compare_expanded {
            let mut tree = div()
                .id("left-compare-tree")
                .flex()
                .flex_col()
                .gap(px(1.))
                .ml(px(22.))
                .pl(px(10.))
                .border_l_1()
                .border_color(theme::divider())
                .max_h(px(286.))
                .overflow_y_scroll();
            for mode in Mode::ALL {
                tree = tree.child(
                    div()
                        .id(SharedString::from(format!("left-compare-mode-{}", mode.key())))
                        .h(px(24.))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(theme::text_secondary())
                        .hover(|style| style.bg(theme::row_hover_background()).text_color(theme::text_primary()))
                        .on_click(cx.listener(move |root, _, window, cx| {
                            if let Err(error) = root.open_compare_mode(mode, window, cx) {
                                root.show_toast(
                                    crate::tr_src_args!("navTree", "无法打开比较工具：{error}", "无法打开比较工具：{error}", &[("error", &(error))]),
                                    crate::status_bar::ToastKind::Error,
                                    cx,
                                );
                            }
                        }))
                        .child(div().w(px(4.)).h(px(4.)).flex_shrink_0().rounded_full().bg(theme::text_hidden()))
                        .child(mode.label()),
                );
            }
            footer = footer.child(tree);
        }
        footer = footer.child(
            div()
                .id("left-context-menu-manager")
                .h(px(26.))
                .flex_shrink_0()
                .pl(px(22.))
                .pr(px(6.))
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()).text_color(theme::text_primary()))
                .on_click(cx.listener(|root, _, window, cx| root.open_context_menu_manager(window, cx)))
                .child(icon_font::icon("view-details", 14., theme::icon_color()))
                .child(crate::tr_src!("navTree", "右键菜单管理")),
        );
        footer = footer.child(
            div()
                .id("left-archive-tools")
                .h(px(26.))
                .flex_shrink_0()
                .pl(px(22.))
                .pr(px(6.))
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(theme::text_secondary())
                .cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()).text_color(theme::text_primary()))
                .on_click(cx.listener(|root, _, window, cx| root.open_archive(Vec::new(), window, cx)))
                .child(icon_font::icon("archive", 14., theme::icon_color()))
                .child(crate::tr_src!("navTree", "压缩工具")),
        );
        footer = footer.child(
            div().id("left-downloads-tool").h(px(26.)).flex_shrink_0()
                .pl(px(22.)).pr(px(6.)).flex().items_center().gap_1().rounded(px(5.))
                .text_size(px(12.)).text_color(theme::text_secondary()).cursor_pointer()
                .hover(|style| style.bg(theme::row_hover_background()).text_color(theme::text_primary()))
                .on_click(cx.listener(|root, _, window, cx| root.open_downloads(window, cx)))
                .child(icon_font::icon("download", 14., theme::icon_color()))
                .child(crate::tr_src!("navTree", "下载管理器")),
        );
    }
    footer.into_any_element()
}

fn render_rows(
    root: &mut RootView, cx: &mut Context<RootView>, mode: RowsMode, scale: f32, window: Option<&gpui::Window>,
) -> AnyElement {
    let magnetic = mode == RowsMode::Tree && root.left.tree.pin_drives() && !root.left.tree.drives().is_empty();
    let all_rows = root.left.tree.rows(mode);
    let mut motion = None;
    if let Some(window) = window {
        let duration = root.motion_pace().duration(165.);
        if let Some(branch) = root.left.branch_motion.as_mut() {
            if duration.is_zero() || cx.reduce_motion() {
                root.left.branch_motion = None;
            } else if let Some((parent, range)) = branch_rows(&all_rows, &branch.path) {
                let awaiting = branch.waiting_for_children && all_rows[parent].loading;
                if branch.waiting_for_children && !awaiting {
                    branch.waiting_for_children = false;
                    branch.started = std::time::Instant::now();
                }
                let elapsed = branch.started.elapsed();
                if elapsed < duration {
                    let progress = crate::motion::ease_in_out(elapsed.as_secs_f32() / duration.as_secs_f32());
                    motion = Some((parent, range, progress, branch.closing, branch.departing.clone()));
                    window.request_animation_frame();
                } else if !awaiting {
                    root.left.branch_motion = None;
                }
            } else {
                root.left.branch_motion = None;
            }
        }
    }
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut rows = Vec::new();
    if magnetic {
        let mut expanded_seen = false;
        for (index, row) in all_rows.into_iter().enumerate() {
            if row.depth == 0 {
                let expanded = row.expanded == Some(true);
                let root_row = render_row(root, index, &row, scale, cx);
                if expanded_seen { after.push(root_row); } else { before.push(root_row); }
                expanded_seen |= expanded;
            } else {
                rows.push((index, row));
            }
        }
    } else {
        rows.extend(all_rows.into_iter().enumerate());
    }
    let closing_rows = motion.as_ref().and_then(|(parent, _, progress, closing, departing)| {
        if !closing || departing.is_empty() { return None; }
        let insert_at = rows.partition_point(|(index, _)| index <= parent);
        Some((insert_at, departing.len(), *progress))
    });
    let count = rows.len() + closing_rows.map_or(0, |(_, count, _)| count);
    if count == 0 {
        root.left.take_reveal_pending();
        return div().flex().flex_col().flex_1().children(before).children(after).into_any_element();
    }
    // 两个视图各有一条 uniform_list（id 与 scroll handle 都必须分开，否则滚动会串）。
    let (list_id, scroll_key) = match mode {
        RowsMode::Tree => ("left-tree-rows", "tree"),
        RowsMode::QuickAccess => ("left-quick-rows", "quickaccess"),
    };
    let scroll: UniformListScrollHandle = root.left.scroll_for(scroll_key);
    // 导航到新目录后把它的行滚进来：只做一次，之后用户自己滚不会被抢。
    if mode == RowsMode::Tree && root.left.take_reveal_pending() && !root.left.tree.current().is_empty() {
        match rows.iter().position(|(_, row)| row.current) {
            Some(index) => {
                let ghosts = closing_rows.filter(|(start, _, _)| index >= *start).map_or(0, |(_, count, _)| count);
                scroll.scroll_to_item(index + ghosts, gpui::ScrollStrategy::Top);
            }
            // 父链还在枚举/树里没有这个路径（例如无盘符的 UNC）：留着标志等下一帧。
            None if root.left.tree.busy() => root.left.keep_reveal_pending(),
            None => {},
        }
    }
    let list = uniform_list(
        list_id,
        count,
        cx.processor(
            move |root, range: std::ops::Range<usize>, window, cx| {
                // Material 图标按**设备像素**光栅化：DPI 缩放比在这里抄一份（uni-list 的
                // 行渲染闭包拿不到 Window，与 file_panel 的 icon_scale 同一做法）。
                let scale = window.scale_factor();
                let mut items = Vec::with_capacity(range.len());
                for index in range {
                    let mut row_index_in_list = index;
                    let mut offset = 0.;
                    if let Some((start, count, progress)) = closing_rows {
                        if (start..start + count).contains(&index) {
                            let row = &motion.as_ref().unwrap().4[index - start];
                            items.push(tree_motion_row(
                                div().h_full().flex().items_center().gap_1()
                                    .pl(px(10. + row.depth as f32 * INDENT))
                                    .text_size(px(13.)).text_color(theme::text_secondary())
                                    .overflow_hidden().whitespace_nowrap()
                                    .child(icon_font::icon("folder", NAV_ICON, theme::icon_color()))
                                    .child(SharedString::from(row.label.clone())).into_any_element(),
                                -((index - start) as f32) * NAV_ROW_HEIGHT * progress,
                                1. - progress,
                            ));
                            continue;
                        }
                        if index >= start + count {
                            row_index_in_list -= count;
                            offset = -(count as f32) * NAV_ROW_HEIGHT * progress;
                        }
                    }
                    if let Some((row_index, row)) = rows.get(row_index_in_list) {
                        let mut alpha = 1.;
                        if let Some((_, entering, progress, false, _)) = &motion {
                            if entering.contains(row_index) {
                                alpha = *progress;
                                offset = -6. * (1. - progress);
                            } else if *row_index >= entering.end {
                                offset = -(entering.len().min(TREE_MOTION_LIMIT) as f32) * NAV_ROW_HEIGHT * (1. - progress);
                            }
                        }
                        let item = render_row(root, *row_index, row, scale, cx);
                        items.push(if alpha < 1. || offset != 0. { tree_motion_row(item, offset, alpha) } else { item });
                    }
                }
                items
            },
        ),
    )
    .track_scroll(&scroll)
    .size_full();
    let handle = scroll.0.borrow().base_handle.clone();
    let viewport = div().id(SharedString::from(format!("{list_id}-viewport")))
        .relative().flex_1().min_h(px(0.))
        .on_scroll(cx.listener(move |root, _: &gpui::ScrollEvent, _, _| {
            root.left.cancel_scroll_restore(scroll_key);
        }))
        .child(list).child(navigation_scrollbar(list_id, handle, Some(scroll_key), cx));
    div().flex().flex_col().flex_1().min_h(px(0.)).children(before)
        .child(viewport).children(after).into_any_element()
}

pub(crate) fn navigation_scrollbar(
    list_id: &str, handle: gpui::ScrollHandle, scroll_key: Option<&'static str>, cx: &Context<RootView>,
) -> AnyElement {
    let drag_handle = handle.clone();
    let rail = gpui::canvas(|bounds, _, _| bounds, move |_, bounds, window, _| {
        let height = f32::from(bounds.size.height);
        let total = height + f32::from(handle.max_offset().y);
        let metrics = crate::file_panel::scroll_metrics(height, total, -f32::from(handle.offset().y));
        if metrics.visible {
            window.paint_quad(gpui::quad(
                gpui::Bounds::new(gpui::point(bounds.origin.x + px(2.), bounds.origin.y + px(metrics.thumb_top)),
                    gpui::size(px(4.), px(metrics.thumb_height))),
                px(2.), theme::scroll_handle(), px(0.), gpui::transparent_black(), gpui::BorderStyle::Solid,
            ));
        }
    }).size_full();
    let handle = drag_handle;
    div().id(SharedString::from(format!("{list_id}-scrollbar"))).absolute()
            .top(px(0.)).right(px(0.)).bottom(px(0.)).w(px(8.))
            .on_mouse_down(MouseButton::Left, cx.listener(move |root, event: &gpui::MouseDownEvent, _, cx| {
                if let Some(key) = scroll_key { root.left.cancel_scroll_restore(key); }
                let height = f32::from(handle.bounds().size.height);
                let max = f32::from(handle.max_offset().y);
                let offset = -f32::from(handle.offset().y);
                let metrics = crate::file_panel::scroll_metrics(height, height + max, offset);
                if !metrics.visible { return; }
                let y = f32::from(event.position.y - handle.bounds().origin.y);
                if (metrics.thumb_top..=metrics.thumb_top + metrics.thumb_height).contains(&y) {
                    root.scroll_drag = Some(crate::root::ScrollDrag::Navigation { handle: handle.clone(), grab: y - metrics.thumb_top });
                } else {
                    let delta = if y < metrics.thumb_top { -height } else { height };
                    handle.set_offset(gpui::point(px(0.), px(-(offset + delta).clamp(0., max))));
                }
                cx.stop_propagation();
                cx.notify();
            })).child(rail).into_any_element()
}

fn tree_motion_row(row: AnyElement, offset: f32, alpha: f32) -> AnyElement {
    div().h(px(NAV_ROW_HEIGHT)).w_full().relative().top(px(offset)).opacity(alpha).child(row).into_any_element()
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
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .rounded(px(5.0))
        .pl(px(10.0 + row.depth as f32 * INDENT))
        .pr(px(6.0))
        .text_size(px(if is_section { 11.5 } else { 13.0 }))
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
        // 指示条独立于缩进，深层目录也能在边缘看到当前位置。
        element = element.relative().bg(theme::shell_active_background()).child(
            div().absolute().left(px(1.0)).top(px((NAV_ROW_HEIGHT - 16.0) / 2.0))
                .w(px(3.0)).h(px(16.0)).rounded_full().bg(theme::accent()),
        );
    } else if selectable {
        element = element.hover(|style| style.bg(theme::row_hover_background()));
    }

    for depth in 0..row.depth {
        let x = 10. + depth as f32 * INDENT + NAV_ICON / 2.;
        element = element.child(div().absolute().left(px(x)).top(px(0.)).w(px(1.)).h_full().bg(theme::divider()));
    }
    if row.depth > 0 {
        let x = 10. + (row.depth - 1) as f32 * INDENT + NAV_ICON / 2.;
        element = element.child(div().absolute().left(px(x)).top(px(NAV_ROW_HEIGHT / 2.)).w(px(INDENT - NAV_ICON / 2.)).h(px(1.)).bg(theme::divider()));
    }
    // 图标列：固定 16 px，所有行（含段标题/提示）都占同一格，
    // 于是"标签起点"只由层级缩进决定，不会被图标有无推来推去。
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
        let toggle_path = path.clone();
        let middle_target = target.clone();
        element = element
            .cursor_pointer()
            .on_click(cx.listener(move |root, event: &ClickEvent, window, cx| {
                if event.click_count() >= 2 && expandable {
                    root.nav_activate(&target, true, cx);
                    root.focus_active_list(window, cx);
                } else if expandable {
                    root.nav_toggle(&toggle_path, cx);
                } else if event.click_count() == 1 {
                    root.nav_activate(&target, event.modifiers().control, cx);
                }
            }))
            .on_mouse_up(MouseButton::Middle, cx.listener(move |root, _, window, cx| {
                if expandable {
                    root.nav_activate(&middle_target, false, cx);
                    root.focus_active_list(window, cx);
                    cx.stop_propagation();
                }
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

    div().flex_shrink_0().pl(px(5.)).pr(px(10.)).child(element).into_any_element()
}

fn render_row_icon(
    root: &mut RootView,
    row: &NavRow,
    index: usize,
    scale: f32,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let custom = match row.kind {
        RowKind::Dir | RowKind::Quick | RowKind::Pinned => root.left.shell_nav_icons.folder_icon(&row.path, scale),
        _ => None,
    };
    let body = if let Some(image) = custom {
        crate::icons::icon_element(image, NAV_ICON)
    } else { match row.kind {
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
                Some(image) => file_icons::icon_element(image, NAV_ICON),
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
    }};

    let cell = div()
        .id(SharedString::from(format!("nav-icon-{index}")))
        .w(px(NAV_ICON))
        .h(px(NAV_ICON))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center();

    cell.child(body).into_any_element()
}

/// 探针/自检用的窄入口：祖先链的归一化 key（纯函数，可离线断言）。
pub fn ancestor_keys(path: &str) -> Vec<String> {
    ancestors(path).iter().map(|item| key_of(item)).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use bosun_win::drives::{DriveKind, DriveState};

    fn drive(letter: char) -> DriveInfo {
        DriveInfo {
            letter,
            root: format!("{letter}:\\"),
            kind: DriveKind::Fixed,
            network_path: None,
            label: String::new(),
            file_system: String::new(),
            volume_serial: None,
            total: 0,
            free: 0,
            state: DriveState::Ready,
            note: String::new(),
        }
    }

    #[test]
    fn pinned_drives_share_one_expanded_root_and_keep_nested_state() {
        let mut tree = NavTree::default();
        tree.set_drives(vec![drive('C'), drive('D')]);
        for path in ["C:\\", "C:\\nested", "C:\\nested\\leaf", "D:\\"] {
            tree.children.insert(key_of(path), Ok(Vec::new()));
        }
        tree.expand("C:\\");
        tree.expand("C:\\nested");
        tree.expand("D:\\");
        assert!(tree.is_expanded("C:\\") && tree.is_expanded("D:\\"));

        tree.set_current("fs:D:/");
        tree.set_pin_drives(true);
        assert!(!tree.is_expanded("C:\\"));
        assert!(tree.is_expanded("D:\\"));

        tree.reveal("C:\\nested\\leaf");
        assert!(tree.is_expanded("C:\\"));
        assert!(tree.is_expanded("C:\\nested"));
        assert!(!tree.is_expanded("D:\\"));

        tree.set_pin_drives(false);
        tree.expand("D:\\");
        assert!(tree.is_expanded("C:\\") && tree.is_expanded("D:\\"));
    }

    #[test]
    fn replacing_a_volume_discards_expanded_directories_from_the_previous_volume() {
        let mut tree = NavTree::default();
        let mut removable = drive('F');
        removable.kind = DriveKind::Removable;
        tree.set_drives(vec![drive('C'), removable.clone()]);
        for path in ["C:\\", "F:\\", "F:\\old"] {
            let key = key_of(path);
            tree.children.insert(key.clone(), Ok(Vec::new()));
            tree.expanded.insert(key);
        }

        removable.volume_serial = Some(1);
        removable.free = 10;
        tree.set_drives(vec![drive('C'), removable.clone()]);
        assert!(tree.is_expanded("F:\\old"));

        removable.volume_serial = Some(2);
        tree.set_drives(vec![drive('C'), removable]);
        assert!(tree.is_expanded("C:\\"));
        assert!(!tree.is_expanded("F:\\"));
        assert!(!tree.children.contains_key(&key_of("F:\\old")));
    }
}
