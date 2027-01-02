//! 左侧栏（M3b）：三个视图 —— 目录树 / 快速访问 / 此电脑。
//!
//! 视图分工（用户明确要求）：
//! - **目录树**：只有树。懒加载、当前路径自动展开并高亮、单击在中央区新开页签；
//! - **快速访问**：桌面/下载/文档/图片/音乐/视频 + 固定项 + 到虚拟位置的快捷入口
//!   （此电脑 / 回收站）。点一下就在中央区开对应的页签；
//! - **此电脑**：驱动器紧凑版（盘符/卷标/占用条/剩余），给 180–480 宽的左栏用。
//!
//! 本文件只管：**视图切换**、**各视图的滚动位置与固定项持久化**、**驱动器快照落地**、
//! **点一行在中央区新开页签**。列表内容在 nav_tree.rs / this_pc_view.rs。
//!
//! 侧车 `left-sidebar.json` 与 session.json 同目录：这里只存 session 里没有的东西
//! （各视图滚动偏移、快速访问固定项）。左栏视图本身写 `shell.left.view`，
//! 但会话 schema 只认 nav/thispc/recycle 三个值，映射见 root.rs 的 LEFT_TABS。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bosun_win::drives::DriveInfo;
use gpui::{point, px, Context, UniformListScrollHandle};

use crate::nav_tree::{NavTree, RowsMode};
use crate::root::RootView;

/// 滚动 handle 的登记键：三个左栏视图 + 中央区 recycle: 页签。
///
/// 为什么虚拟页签的 handle 也放这里：它们同样需要"切走再切回来接着看"，
/// 而 handle 必须由长生命周期持有。放一处登记比每种页面各造一张静态表简单。
pub const VIEWS: [&str; 4] = ["tree", "quickaccess", "thispc", "recycle"];

/// 侧车持久化内容。
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Sidecar {
    /// 视图 key → 滚动偏移（逻辑像素）。
    scroll: BTreeMap<String, f32>,
    /// 快速访问里的"固定项"（绝对路径）。
    pinned: Vec<String>,
    link_tree: bool,
    pin_drives: bool,
}

impl Default for Sidecar {
    fn default() -> Self {
        Self { scroll: BTreeMap::new(), pinned: Vec::new(), link_tree: true, pin_drives: false }
    }
}

/// 左栏状态。
pub struct LeftSidebar {
    /// 当前视图：tree / quickaccess / thispc（规范名，映射见 root.rs）。
    pub view: String,
    pub tree: NavTree,
    pub(crate) branch_motion: Option<crate::nav_tree::BranchMotion>,
    pub link_tree: bool,
    /// 快速访问底栏的固定 expander：默认展开，固定常驻。
    pub env_expanded: bool,
    /// 快速访问底栏「比较工具」子树的展开状态。
    pub compare_expanded: bool,
    pub drives: Vec<DriveInfo>,
    /// 左栏的 Material 图标缓存（目录树的 folder/folder-open）。
    ///
    /// 缓存必须挂在长生命周期上：`uniform_list` 的行渲染闭包每帧都会重建，
    /// 现解析 SVG 会变成"每帧每行一次"。与 `file_panel` 里每窗格一份的做法同构，
    /// 只是左栏只有一条树，挂在这里就够。
    pub(crate) shell_nav_icons: crate::icons::IconState,
    pub nav_icons: crate::file_icons::MaterialIcons,
    /// 上次看到的驱动器缓存代次：变了就把新快照抄进来。
    drives_gen: u64,
    scroll: BTreeMap<String, UniformListScrollHandle>,
    /// 待应用的滚动偏移（重启恢复用；应用一次就清掉）。
    pending_scroll: BTreeMap<String, f32>,
    /// 右键菜单延后一帧再弹（与 file_panel 同一做法，见那边的注释）。
    pub(crate) pending_menu: Option<(String, Option<(i32, i32)>)>,
    /// 当前目录刚变：等它在树里出现就滚过去（否则高亮在视口外，等于没高亮）。
    reveal_pending: bool,
    /// 侧车里有目录树的滚动偏移：首帧恢复它，别被"滚到当前目录"顶掉。
    suppress_reveal: bool,
    sidecar_path: Option<PathBuf>,
    /// 侧车里还没写回的变化。
    dirty: bool,
}

impl LeftSidebar {
    /// 构造：读侧车的滚动/固定项，起一次驱动器后台查询。
    ///
    /// `session_view` 是 session.json 里的槽位值（nav/thispc/recycle），不是规范名。
    pub fn new(session_view: &str, session_file: Option<&Path>, data_dir: &Path) -> Self {
        let sidecar_path = session_file.map(|path| {
            path.parent()
                .unwrap_or_else(|| Path::new("."))
                .join("left-sidebar.json")
        }).or_else(|| Some(data_dir.join("left-sidebar.json")));
        let sidecar = sidecar_path
            .as_deref()
            .and_then(read_sidecar)
            .unwrap_or_default();
        // 重启后"滚到当前目录"与"恢复上次滚动"会打架：既然精确偏移是用户留下的
        // 唯一证据，就让它赢一次（只这一次，之后导航照常滚到目标行）。
        let suppress_reveal = sidecar.scroll.contains_key("tree");
        let places = bosun_win::places::quick_access();
        let mut tree = NavTree::new(places, sidecar.pinned);
        tree.set_pin_drives(sidecar.pin_drives);
        // 卷枚举放后台：构造发生在窗口首帧之前，主线程上不能碰设备。
        bosun_win::drives::spawn_refresh();
        Self {
            view: crate::root::view_of_session(session_view).to_string(),
            tree,
            branch_motion: None,
            link_tree: sidecar.link_tree,
            env_expanded: true,
            compare_expanded: false,
            drives: Vec::new(),
            shell_nav_icons: crate::icons::IconState::new(),
            nav_icons: crate::file_icons::MaterialIcons::new(),
            drives_gen: u64::MAX,
            scroll: BTreeMap::new(),
            pending_scroll: sidecar.scroll,
            pending_menu: None,
            reveal_pending: false,
            suppress_reveal,
            sidecar_path,
            dirty: false,
        }
    }

    pub fn scroll_for(&mut self, view: &str) -> UniformListScrollHandle {
        self.scroll
            .entry(view.to_string())
            .or_insert_with(UniformListScrollHandle::new)
            .clone()
    }

    fn scroll_offset_of(&self, view: &str) -> f32 {
        self.scroll
            .get(view)
            .map(|handle| {
                let offset = -f32::from(handle.0.borrow().base_handle.offset().y);
                if offset == 0.0 {
                    0.0
                } else {
                    offset
                }
            })
            .unwrap_or(0.0)
    }

    /// 各视图的滚动偏移（探针 `state.leftScroll` 用）。
    pub fn scroll_offsets(&self) -> Vec<(String, f32)> {
        VIEWS
            .iter()
            .map(|view| (view.to_string(), self.scroll_offset_of(view)))
            .collect()
    }

    /// 列表完成第一次布局后消费恢复值。重复 set_offset 会覆盖用户滚轮和拖动。
    pub fn apply_pending_scroll(&mut self, view: &str) {
        let Some(&offset) = self.pending_scroll.get(view) else { return };
        let handle = self.scroll_for(view);
        let layout = handle.0.borrow();
        let Some(measured) = layout.last_item_size else { return };
        if view == "tree" {
            let count = self.tree.rows(RowsMode::Tree).iter()
                .filter(|row| !self.tree.pin_drives() || row.depth > 0)
                .count();
            let expected = count as f32 * crate::nav_tree::NAV_ROW_HEIGHT;
            if f32::from(measured.contents.height) < expected {
                return;
            }
        }
        let max = f32::from(layout.base_handle.max_offset().y).max(0.);
        if offset > max && (self.tree.busy() || !self.drives_queried()) {
            return;
        }
        self.pending_scroll.remove(view);
        layout.base_handle.set_offset(point(px(0.), px(-offset.clamp(0., max))));
    }

    pub(crate) fn cancel_scroll_restore(&mut self, view: &str) {
        self.pending_scroll.remove(view);
        if view == "tree" {
            self.reveal_pending = false;
        }
        if let Some(handle) = self.scroll.get(view) {
            handle.0.borrow_mut().deferred_scroll_to_item = None;
        }
    }

    /// 驱动器数据到过没有（空数组有两种含义，界面要分开说）。
    pub fn drives_queried(&self) -> bool {
        self.drives_gen != u64::MAX
    }

    pub(crate) fn drive_icon(&mut self, drive: &DriveInfo, pixels: u32) -> Option<std::sync::Arc<gpui::RenderImage>> {
        self.shell_nav_icons.drive_icon(&drive.root, pixels, u64::from(drive.volume_serial.unwrap_or_default()))
    }

    pub fn mark_dirty(&mut self, cx: &mut Context<RootView>) {
        self.dirty = true;
        cx.notify();
    }

    /// 切换左栏视图。视图名是规范名（tree / quickaccess / thispc）。
    pub fn set_view(&mut self, view: &str, cx: &mut Context<RootView>) {
        if self.view == view {
            return;
        }
        self.view = view.to_string();
        self.dirty = true;
        cx.notify();
    }

    /// 把后台结果抄进 UI 状态。返回是否有变化。
    pub fn poll(&mut self, cx: &mut Context<RootView>) -> bool {
        let mut changed = self.shell_nav_icons.poll() > 0;
        if self.tree.poll() {
            changed = true;
        }
        let generation = bosun_win::drives::cache_generation();
        if generation != self.drives_gen {
            if let Some(snapshot) = bosun_win::drives::cached() {
                let first = !self.drives_queried();
                self.drives_gen = generation;
                let visible: Vec<_> = snapshot.drives.into_iter().filter(DriveInfo::is_visible).collect();
                if first || self.drives != visible {
                    self.tree.set_drives(visible.clone());
                    self.drives = visible;
                    changed = true;
                }
            }
        }
        // 待恢复的滚动位置要到"第二帧"才落得上（首帧列表还没量出高度），而空闲时
        // 窗口不一定再出一帧 —— 这里主动催帧，催到 pending_scroll 落完为止。
        if self.pending_scroll.contains_key(self.view.as_str()) {
            cx.notify();
        }
        if changed {
            self.dirty = true;
            cx.notify();
        }
        changed
    }

    /// 当前目录变了：下一帧把它的行滚进视口。
    pub fn mark_reveal(&mut self) {
        if self.suppress_reveal {
            self.suppress_reveal = false;
            return;
        }
        self.reveal_pending = true;
    }

    pub fn take_reveal_pending(&mut self) -> bool {
        std::mem::take(&mut self.reveal_pending)
    }

    /// 树里还没出现当前目录（父链还在枚举）：留着标志，下一帧再看。
    pub fn keep_reveal_pending(&mut self) {
        self.reveal_pending = true;
    }

    /// 有没有后台活在跑（决定轮询节奏：忙 15ms / 闲 200ms）。
    pub fn busy(&self) -> bool {
        self.tree.busy() || self.shell_nav_icons.is_busy()
    }

    /// 会话落盘时一起写侧车（滚动与固定项）。
    pub fn save(&self) {
        let Some(path) = self.sidecar_path.as_ref() else {
            return;
        };
        let mut scroll = BTreeMap::new();
        for view in VIEWS {
            let offset = self.pending_scroll.get(view).copied().unwrap_or_else(|| self.scroll_offset_of(view));
            if offset > 0.0 {
                scroll.insert(view.to_string(), offset);
            }
        }
        let sidecar = Sidecar {
            scroll,
            pinned: self.tree.pinned().to_vec(),
            link_tree: self.link_tree,
            pin_drives: self.tree.pin_drives(),
        };
        let Ok(text) = serde_json::to_string_pretty(&sidecar) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // 写失败只报错不 panic：滚动位置丢了不影响任何数据。
        if let Err(err) = std::fs::write(path, text) {
            eprintln!("[bosun] left sidebar save failed ({}): {err}", path.display());
        }
    }

    /// 探针用：目录树的可见行数。
    pub fn nav_visible_rows(&self) -> usize {
        self.tree.rows(crate::nav_tree::RowsMode::Tree).len()
    }

    /// 这条 Shell 命令可能改过目录内容：作废缓存，下次展开重新枚举。
    pub fn invalidate_dir(&mut self, path: &str) {
        self.tree.invalidate(path);
    }

    /// 快速访问固定项（探针 nav pin 用）。
    pub fn toggle_pin(&mut self, path: &str) -> bool {
        self.tree.toggle_pin(path)
    }
}

fn read_sidecar(path: &Path) -> Option<Sidecar> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

// ---- 渲染 ----

/// 左栏正文（页头由 shell.rs 画，三个视图按钮也在那边）。
pub fn render(root: &mut RootView, window: &gpui::Window, cx: &mut Context<RootView>) -> gpui::AnyElement {
    let view = root.left.view.clone();
    root.left.apply_pending_scroll(&view);
    match view.as_str() {
        "quickaccess" => crate::nav_tree::render(root, cx),
        "thispc" => crate::this_pc_view::render_compact(root, cx),
        _ => crate::nav_tree::render_tree(root, window, cx),
    }
}

// ---- 用户交互（都在 RootView 上，因为它们要动中央窗格） ----

impl RootView {
    /// 点左栏的一行：在活动窗格里**新开一个页签**打开它。
    ///
    /// `reuse`（Ctrl+点击）复用当前页签。默认新开是刻意的：左栏是"去哪"的入口，
    /// 不是"替换我现在看的东西"的开关。
    pub(crate) fn nav_activate(&mut self, target: &str, reuse: bool, cx: &mut Context<Self>) {
        if target.trim().is_empty() {
            return;
        }
        if let Err(err) = self.open_location_tab(target, reuse, cx) {
            self.output.push(crate::tr_src_args!("leftSidebar", "打开失败：{err}", "打开失败：{err}", &[("err", &(err))]));
            cx.notify();
        }
    }

    pub(crate) fn toggle_tree_option(&mut self, pin: bool, cx: &mut Context<Self>) {
        let enabled = if pin { self.left.tree.pin_drives() } else { self.left.link_tree };
        self.set_tree_option(pin, !enabled, cx);
    }

    pub(crate) fn set_tree_option(&mut self, pin: bool, enabled: bool, cx: &mut Context<Self>) {
        if pin {
            if self.left.tree.pin_drives() == enabled { return; }
            self.left.tree.set_pin_drives(enabled);
            self.left.cancel_scroll_restore("tree");
        } else {
            if self.left.link_tree == enabled { return; }
            self.left.link_tree = enabled;
            self.left.take_reveal_pending();
            if self.left.link_tree {
                let location = self.active_panel().location().to_owned();
                self.left.tree.set_current(&location);
                let current = self.left.tree.current().to_owned();
                self.left.tree.reveal(&current);
            }
        }
        if self.left.link_tree && !self.left.tree.current().is_empty() {
            self.left.mark_reveal();
        }
        self.left.save();
        self.refresh_settings_window(cx);
        cx.notify();
    }

    /// 点展开箭头：只展开/折叠，不导航。
    pub(crate) fn nav_toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.left.tree.pin_drives() && self.left.tree.drives().iter().any(|drive| {
            crate::nav_tree::key_of(&drive.root) == crate::nav_tree::key_of(path)
        }) {
            self.left.cancel_scroll_restore("tree");
            self.left.scroll_for("tree").0.borrow().base_handle.set_offset(point(px(0.), px(0.)));
        }
        if self.motion_pace() != crate::motion::Pace::Off && !cx.reduce_motion() {
            self.left.branch_motion = Some(crate::nav_tree::BranchMotion::new(&self.left.tree, path));
        }
        self.left.tree.toggle(path);
        self.left.mark_dirty(cx);
    }

    /// 右键目录节点：弹原生目录菜单（M2b 的 context_menu）。
    ///
    /// 菜单要等这一帧的事件派发结束再弹：TrackPopupMenuEx 的模态循环会先吃掉紧随的
    /// 按键松开，否则第一项会被误执行（Qt 线与 M2b 都踩过）。
    pub(crate) fn nav_open_menu(&mut self, path: &str, cx: &mut Context<Self>) {
        let at = bosun_win::context_menu::cursor_screen_position();
        let dir = path.to_string();
        self.left.pending_menu = Some((dir.clone(), at));
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1))
                .await;
            let Some((dir, at)) = this
                .update(cx, |root, _| root.left.pending_menu.take())
                .ok()
                .flatten()
            else {
                return;
            };
            let outcome = bosun_win::context_menu::show_background(&dir, false, at);
            match outcome {
                Ok(Some(_)) => {
                    let _ = this.update(cx, |root, cx| {
                        root.left.invalidate_dir(&dir);
                        cx.notify();
                    });
                }
                Ok(None) => {}
                // 拿不到原生菜单就跳过（记录一行），不为此另造一套自绘菜单。
                Err(err) => {
                    let _ = this.update(cx, |root, cx| {
                        root.output.push(crate::tr_src_args!("leftSidebar", "目录右键菜单不可用：{err}", "目录右键菜单不可用：{err}", &[("err", &(err))]));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

/// 左栏可见行数（探针 state 复用）。
pub fn view_row_count(state: &LeftSidebar) -> usize {
    state.nav_visible_rows()
}
