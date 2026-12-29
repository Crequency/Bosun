//! 目录模型：条目、可见行、选中集、键盘/框选维护。
//!
//! 只做纯计算，不认识 GPUI、不认识窗口。10 万项时所有高频操作都必须是
//! O(1) 或 O(Δ)：
//! - 分批到达时只 append 可见行，不重排；
//! - 过滤/排序改变时才重建一次 `visible`；
//! - 选中集存的是 `entries` 下标（不是可见行号），所以排序/过滤不会丢选中；
//! - 框选拖动只处理两帧矩形覆盖区间的差集，不复制整张选中表。

use std::collections::HashSet;
use std::time::Instant;

use crate::entry::Entry;
use crate::sort::{compute_filtered_order, FilenameFilter, SortKey, SortSpec};

// 预览签名和状态栏每帧都会读总大小。选中集的所有写操作统一使缓存失效；
// 目录快照替换时也会先清空选中集，再按路径恢复。
#[derive(Debug, Default)]
struct Selection {
    ids: HashSet<u32>,
    bytes: std::sync::OnceLock<u64>,
    folders: std::sync::OnceLock<Vec<u32>>,
}

impl std::ops::Deref for Selection {
    type Target = HashSet<u32>;
    fn deref(&self) -> &Self::Target { &self.ids }
}

impl std::ops::DerefMut for Selection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.bytes.take();
        self.folders.take();
        &mut self.ids
    }
}

/// 目录模型。
#[derive(Debug)]
pub struct DirModel {
    revision:u64,
    pub grouping: crate::grouping::Grouping,
    pub headers: Vec<crate::grouping::Header>,
    collapsed: Vec<u32>,
    pub folder_bytes: std::collections::HashMap<String,u64>,
    entries: Vec<Entry>,
    visible: Vec<u32>,
    selected: Selection,
    filter: String,
    matcher: FilenameFilter,
    show_hidden: bool,
    sort: SortSpec,
    // 焦点与范围锚点绑定条目，筛选掉的条目没有可操作的行号。
    current: Option<u32>,
    anchor: Option<u32>,
    row_by_entry: Vec<u32>,
    loading: bool,
    loaded: bool,
    sort_ms: u64,
}

impl DirModel {
    pub fn new(show_hidden: bool, sort: SortSpec) -> Self {
        Self {
            entries: Vec::new(),
            revision:0,
            grouping: Default::default(),
            headers: Vec::new(),
            collapsed: Vec::new(),
            folder_bytes: Default::default(),
            visible: Vec::new(),
            selected: Selection::default(),
            filter: String::new(),
            matcher: FilenameFilter::new(""),
            show_hidden,
            sort,
            row_by_entry: Vec::new(),
            current: None,
            anchor: None,
            loading: false,
            loaded: false,
            sort_ms: 0,
        }
    }

    // ---- 载入 ----

    /// 开始新一轮载入：整表作废（包括选中集，Qt 换目录时同样清空）。
    pub fn reset(&mut self) {
        self.revision=self.revision.wrapping_add(1);
        self.headers.clear();
        self.collapsed.clear();
        self.folder_bytes.clear();
        self.entries.clear();
        self.row_by_entry.clear();
        self.visible.clear();
        self.selected.clear();
        self.filter.clear();
        self.matcher = FilenameFilter::new("");
        self.current = None;
        self.anchor = None;
        self.loading = true;
        self.loaded = false;
        self.sort_ms = 0;
    }

    /// 追加一批条目。载入过程中保持"到达顺序"，收尾才排序（与旧线行为一致）。
    pub fn append(&mut self, batch: Vec<Entry>) {
        for entry in batch {
            let index = self.entries.len() as u32;
            let hidden = !self.show_hidden && entry.attrs.hidden;
            let matches = self.matcher.matches(&entry.name);
            self.entries.push(entry);
            self.row_by_entry.push(u32::MAX);
            if !hidden && matches {
                self.row_by_entry[index as usize] = self.visible.len() as u32;
                self.visible.push(index);
            }
        }
    }

    /// Replace a background snapshot without dropping the filter or stable
    /// selection and navigation anchors for entries still present.
    pub fn refresh_entries(&mut self, entries: Vec<Entry>) {
        let selected = self.selected_paths(self.selected.len());
        let path_at = |index: Option<u32>| {
            index.and_then(|index| self.entries.get(index as usize)).map(|entry| entry.path.clone())
        };
        let current = path_at(self.current);
        let anchor = path_at(self.anchor);
        self.entries.clear();
        self.visible.clear();
        self.row_by_entry.clear();
        self.selected.clear();
        self.current = None;
        self.anchor = None;
        self.append(entries);
        self.finish_load();
        self.select_paths(&selected);
        let find = |path: Option<_>| {
            path.and_then(|path| self.entries.iter().position(|entry| entry.path == path))
                .map(|index| index as u32)
        };
        let current = find(current);
        let anchor = find(anchor);
        self.current = current.or(self.current);
        self.anchor = anchor.or(self.anchor);
    }

    /// 载入完成：按当前过滤/排序重建一次，之后数值才可信。
    pub fn finish_load(&mut self) {
        self.revision=self.revision.wrapping_add(1);
        self.loading = false;
        self.loaded = true;
        self.rebuild();
    }

    /// 按名补丁：updates 是直接子项的 (完整路径, lstat 结果)；None 表示该项已不存在。
    /// 仅允许在稳定的普通加载态使用；未加载/加载中返回 false，由 caller 回落全量 reload。
    /// 选中的路径、当前项与锚点仍按稳定路径恢复（由 refresh_entries 负责）。
    pub fn patch_children(&mut self, updates: Vec<(String, Option<Entry>)>) -> bool {
        if self.loading || !self.loaded {
            return false;
        }
        let mut next = self.entries.clone();
        let mut changed = false;
        for (path, fresh) in updates {
            let existing = next.iter().position(|entry| entry.path.eq_ignore_ascii_case(&path));
            match (existing, fresh) {
                (Some(index), Some(entry)) => {
                    if next[index] != entry { next[index] = entry; changed = true; }
                }
                (Some(index), None) => {
                    next.remove(index);
                    changed = true;
                }
                (None, Some(entry)) => {
                    next.push(entry);
                    changed = true;
                }
                (None, None) => {}
            }
        }
        if changed {
            self.refresh_entries(next);
        }
        true
    }

    /// 重建可见行。10 万项一次排序是毫秒级，不需要后台线程。
    pub fn rebuild(&mut self) {
        // 分栏中的当前层按可见行顺序取值，排序、过滤和分组也会改变这份快照。
        self.revision = self.revision.wrapping_add(1);
        let started = Instant::now();
        self.visible = compute_filtered_order(&self.entries, &self.matcher, self.show_hidden, &self.sort);
        let size = |e:&Entry| if e.is_dir() { self.folder_bytes.get(e.path.as_ref()).copied() } else { Some(e.size) };
        if self.sort.key == SortKey::Size && !self.folder_bytes.is_empty() {
            let key = |id:&u32| {
                let e = &self.entries[*id as usize];
                let bytes = size(e);
                (self.sort.folders_first && !e.is_dir(), bytes.is_none(),
                    bytes.map(|v| if self.sort.descending { !v } else { v }))
            };
            self.visible.sort_by_cached_key(key);
        }
        (self.headers,self.collapsed) = crate::grouping::project(&self.entries,&mut self.visible,&self.grouping,size);
        self.row_by_entry.fill(u32::MAX);
        for (row, &index) in self.visible.iter().enumerate() {
            self.row_by_entry[index as usize] = row as u32;
        }
        self.sort_ms = started.elapsed().as_millis() as u64;
    }

    fn row_of(&self, index: u32) -> Option<usize> {
        let row = *self.row_by_entry.get(index as usize)?;
        (row != u32::MAX).then_some(row as usize)
    }

    pub fn row_for_entry(&self,index:u32)->Option<usize>{self.row_of(index)}
    pub fn revision(&self)->u64 {self.revision}
    pub fn entry_by_index(&self,index:usize)->Option<&Entry>{ self.entries.get(index) }
    pub fn directories(&self)->impl Iterator<Item=&Entry>{
        self.entries.iter().filter(|e|e.is_dir() && (self.show_hidden || !e.attrs.hidden))
    }

    pub fn display_count(&self) -> usize { self.visible.len()+self.headers.len() }

    pub fn display_row(&self, row:usize) -> usize {
        row + self.headers.partition_point(|h| h.start <= row)
    }

    pub fn file_row(&self, display:usize) -> Option<usize> {
        let n = self.headers.partition_point(|h| h.display < display);
        if display >= self.display_count() || self.headers.get(n).is_some_and(|h| h.display==display) {
            None
        } else { Some(display-n) }
    }

    pub fn file_range(&self, first:usize,last:usize) -> Option<(usize,usize)> {
        let start = first - self.headers.partition_point(|h| h.display < first);
        let end = (last+1).min(self.display_count());
        let end = end - self.headers.partition_point(|h| h.display < end);
        (start<end).then(|| (start,end-1))
    }

    pub fn visible_selected_count(&self) -> usize {
        if self.entries.len() == self.visible.len() {
            return self.selected.len();
        }
        self.selected.iter().filter(|&&id| self.row_of(id).is_some()).count()
    }

    // ---- 查询 ----

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn row_count(&self) -> usize {
        self.visible.len()
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn sort_ms(&self) -> u64 {
        self.sort_ms
    }

    pub fn filter_invalid(&self) -> bool {
        matches!(self.matcher, FilenameFilter::Invalid)
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn sort_spec(&self) -> SortSpec {
        self.sort
    }

    pub fn entry_at(&self, row: usize) -> Option<&Entry> {
        self.visible
            .get(row)
            .and_then(|index| self.entries.get(*index as usize))
    }

    pub fn entry_index_at(&self, row: usize) -> Option<u32> {
        self.visible.get(row).copied()
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    pub fn selected_bytes(&self) -> u64 {
        *self.selected.bytes.get_or_init(|| self.selected
            .iter()
            .filter_map(|index| self.entries.get(*index as usize))
            .filter(|entry| !entry.is_dir())
            .map(|entry| entry.size)
            .fold(0, u64::saturating_add))
    }

    pub fn selection_total(&self)->(u64,usize) {
        let mut bytes=self.selected_bytes();
        let mut pending=0;
        let folders=self.selected.folders.get_or_init(||self.selected.iter().copied()
            .filter(|id|self.entries.get(*id as usize).is_some_and(Entry::is_dir)).collect());
        if self.folder_bytes.is_empty() {return (bytes,folders.len())}
        for id in folders {
            let e=&self.entries[*id as usize];
            if let Some(n)=self.folder_bytes.get(e.path.as_ref()) {bytes=bytes.saturating_add(*n);}
            else {pending+=1;}
        }
        (bytes,pending)
    }

    pub fn is_selected_row(&self, row: usize) -> bool {
        self.visible
            .get(row)
            .map(|index| self.selected.contains(index))
            .unwrap_or(false)
    }

    /// 选中路径（按可见顺序，最多 `limit` 条；探针与测试用）。
    pub fn selected_paths(&self, limit: usize) -> Vec<String> {
        if self.selected.is_empty() || limit == 0 {
            return Vec::new();
        }
        if self.selected.len() < self.visible.len() / 16 {
            return self.selected_rows(limit).into_iter()
                .filter_map(|row| self.entry_at(row).map(|entry| entry.path.to_string()))
                .collect();
        }
        let mut paths = Vec::new();
        for (row, index) in self.visible.iter().enumerate() {
            if self.selected.contains(index) {
                if let Some(entry) = self.entry_at(row) {
                    paths.push(entry.path.to_string());
                    if paths.len() >= limit {
                        break;
                    }
                }
            }
        }
        paths
    }

    /// 会被写入会话的选中路径。选中集过大时不写（见 `session` 的说明），
    /// 返回 `None` 表示"本次不持久化选中"。
    pub fn selection_for_session(&self, limit: usize) -> Option<Vec<String>> {
        if self.selected.len() > limit {
            return None;
        }
        Some(self.selected_paths(limit))
    }

    pub fn selected_rows(&self, limit: usize) -> Vec<usize> {
        if self.selected.is_empty() || limit == 0 {
            return Vec::new();
        }
        // 大目录少量选中时，直接查反向行号，避免每次右键都扫描整个目录。
        if self.selected.len() < self.visible.len() / 16 {
            let mut rows: Vec<_> = self.selected.iter().filter_map(|&id| self.row_of(id)).collect();
            rows.sort_unstable();
            rows.truncate(limit);
            return rows;
        }
        let mut rows = Vec::new();
        for (row, index) in self.visible.iter().enumerate() {
            if self.selected.contains(index) {
                rows.push(row);
                if rows.len() >= limit {
                    break;
                }
            }
        }
        rows
    }

    pub fn current_row(&self) -> Option<usize> {
        self.current.and_then(|id| self.row_of(id))
    }

    // ---- 过滤 / 排序 / 显示隐藏 ----

    pub fn set_filter(&mut self, text: &str) {
        if self.filter == text {
            return;
        }
        self.filter = text.to_string();
        self.matcher = FilenameFilter::new(text);
        self.rebuild();
    }

    pub fn set_sort(&mut self, key: SortKey, descending: bool) {
        if self.sort.key == key && self.sort.descending == descending {
            return;
        }
        self.sort.key = key;
        self.sort.descending = descending;
        self.rebuild();
    }

    pub fn set_show_hidden(&mut self, enabled: bool) {
        self.revision=self.revision.wrapping_add(1);
        if self.show_hidden == enabled {
            return;
        }
        self.show_hidden = enabled;
        self.rebuild();
    }

    /// 目录优先是**分组**而不是排序键（见 sort 模块头），所以它要单独一个入口：
    /// 走 set_sort 会顺带把"按名称/时间"那一项也重置掉。
    pub fn set_folders_first(&mut self, enabled: bool) {
        if self.sort.folders_first == enabled {
            return;
        }
        self.sort.folders_first = enabled;
        self.rebuild();
    }

    // ---- 选中 ----

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.current = None;
        self.anchor = None;
    }

    pub fn select_only(&mut self, row: usize) {
        self.selected.clear();
        if let Some(index) = self.visible.get(row) {
            self.selected.insert(*index);
        }
        self.current = self.entry_index_at(row);
        self.anchor = self.current;
    }

    /// Keyboard focus can move independently of selection.
    pub fn focus_row(&mut self, row: usize) {
        self.current = self.entry_index_at(row);
    }

    pub fn add_row_to_selection(&mut self, row: usize) {
        if let Some(index) = self.entry_index_at(row) {
            self.selected.insert(index);
            self.current = Some(index);
        }
    }

    pub fn toggle_row(&mut self, row: usize) {
        let Some(index) = self.visible.get(row).copied() else {
            return;
        };
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
        self.current = Some(index);
        self.anchor = Some(index);
    }

    pub fn select_range_to(&mut self, row: usize, additive: bool) {
        let count = self.visible.len();
        if count == 0 {
            return;
        }
        let target = row.min(count - 1);
        let anchor = self.anchor.and_then(|id| self.row_of(id)).or_else(|| self.current_row()).unwrap_or(target);
        if !additive {
            self.selected.clear();
        }
        let (first, last) = if anchor <= target {
            (anchor, target)
        } else {
            (target, anchor)
        };
        for source in &self.visible[first..=last] {
            self.selected.insert(*source);
        }
        self.current = self.entry_index_at(target);
        self.anchor = self.entry_index_at(anchor);
    }

    pub fn select_group(&mut self, title: &str, additive: bool) {
        let Some(h) = self.headers.iter().find(|h| h.title == title && !h.collapsed) else { return };
        if !additive { self.selected.clear(); }
        let ids = &self.visible[h.start..h.start+h.count];
        self.selected.extend(ids.iter().copied());
        self.current = ids.first().copied();
        self.anchor = self.current;
    }

    pub fn select_all(&mut self) {
        self.selected.clear();
        self.selected.extend(self.visible.iter().copied());
        self.selected.extend(self.collapsed.iter().copied());
        self.current = self.entry_index_at(0);
        self.anchor = self.current;
    }

    /// 按扩展名选中（`png,txt` 或 `.png,.txt`）。空列表等于不选。
    pub fn select_by_ext(&mut self, extensions: &str) -> usize {
        let wanted: HashSet<String> = extensions
            .split(',')
            .map(|item| item.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|item| !item.is_empty())
            .collect();
        self.selected.clear();
        if wanted.is_empty() {
            self.current = None;
            self.anchor = None;
            return 0;
        }
        let mut first_row = None;
        for (row, index) in self.visible.iter().enumerate() {
            let Some(entry) = self.entries.get(*index as usize) else {
                continue;
            };
            if !entry.is_dir() && wanted.contains(entry.extension.as_ref()) {
                self.selected.insert(*index);
                if first_row.is_none() {
                    first_row = Some(row);
                }
            }
        }
        self.current = first_row.and_then(|row| self.entry_index_at(row));
        self.anchor = self.current;
        self.selected.len()
    }

    /// 按路径恢复选中（会话恢复）。精确匹配，避免在区分大小写的目录选中另一份文件。
    pub fn select_paths(&mut self, paths: &[String]) -> usize {
        if paths.is_empty() {
            return 0;
        }
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        self.selected.clear();
        for (index, entry) in self.entries.iter().enumerate() {
            if wanted.contains::<str>(&entry.path) {
                self.selected.insert(index as u32);
            }
        }
        self.current = self
            .visible
            .iter()
            .copied()
            .find(|index| self.selected.contains(index));
        self.anchor = self.current;
        self.selected.len()
    }

    // ---- 键盘 ----

    /// 移动当前行。`extend` = Shift：从锚点连选；否则收缩为单选（行为与 Explorer 一致）。
    pub fn move_current(&mut self, delta: isize, extend: bool) {
        let count = self.visible.len();
        if count == 0 {
            return;
        }
        let target = match self.current_row() {
            Some(current) => (current as isize + delta).clamp(0, count as isize - 1) as usize,
            None => {
                if delta < 0 {
                    count - 1
                } else {
                    0
                }
            }
        };
        if extend {
            self.select_range_to(target, true);
        } else {
            self.select_only(target);
        }
    }

    /// 直接移动到某一行（Home/End 用）。与 move_current 的区别：不依赖当前行，
    /// 没有当前行时也会落到目标行。
    pub fn move_to(&mut self, row: usize, extend: bool) {
        if self.visible.is_empty() {
            return;
        }
        let target = row.min(self.visible.len() - 1);
        if extend {
            self.select_range_to(target, true);
        } else {
            self.select_only(target);
        }
    }

    pub fn jump_to_letter(&mut self, letter: char) -> bool {
        let count = self.visible.len();
        if count == 0 {
            return false;
        }
        let wanted = letter.to_lowercase().next().unwrap_or(letter);
        let start = self.current_row().map(|row| (row + 1) % count).unwrap_or(0);
        for offset in 0..count {
            let row = (start + offset) % count;
            let Some(entry) = self.entry_at(row) else {
                continue;
            };
            if let Some(first) = entry.name.chars().next() {
                if first.to_lowercase().next().unwrap_or(first) == wanted {
                    self.select_only(row);
                    return true;
                }
            }
        }
        false
    }

    /// 回车/双击的目标：当前行优先；没有当前行但恰好选中一项时用那一项。
    pub fn enter_target(&self) -> Option<(String, bool)> {
        if let Some(row) = self.current_row() {
            if let Some(entry) = self.entry_at(row) {
                return Some((entry.path.to_string(), entry.is_dir()));
            }
        }
        if self.selected.len() == 1 {
            let index = *self.selected.iter().next()?;
            let entry = self.entry_at(self.row_of(index)?)?;
            return Some((entry.path.to_string(), entry.is_dir()));
        }
        None
    }

    // ---- 框选 ----

    pub fn selection_snapshot(&self) -> HashSet<u32> {
        self.selected.clone()
    }

    /// 把选中集恢复成某个基线（框选矩形没有覆盖任何行时用）。
    pub fn set_selection_base(&mut self, base: &HashSet<u32>) {
        self.selected.clone_from(base);
        self.current = self.current.filter(|id| base.contains(id));
        self.anchor = self.anchor.filter(|id| base.contains(id));
    }

    /// 图标视图的框选：矩形覆盖的是格子而不是连续行，直接用"基线 ∪ 格子下标"重建。
    /// 一次屏幕大小框选最多几百个格子，代价可接受；与旧线 `selectRowsInRect` 的
    /// 网格分支一致（网格不做增量差集）。
    pub fn select_band_indices(&mut self, indices: &[u32], base: &HashSet<u32>) {
        self.selected.clone_from(base);
        for index in indices {
            self.selected.insert(*index);
        }
        self.current = indices.last().copied();
        self.anchor = indices.first().copied();
    }

    /// 把可见行区间 `[first, last]` 并进基线 `base`。
    ///
    /// `prev` 是同一轮拖动上一帧的区间：有它时只处理差集（O(Δ)），
    /// 没有时（新拖动）整表重建为 `base ∪ 区间`。
    pub fn apply_band_range(
        &mut self,
        first: usize,
        last: usize,
        base: &HashSet<u32>,
        prev: Option<(usize, usize)>,
    ) -> (usize, usize, usize) {
        let count = self.visible.len();
        if count == 0 {
            self.selected.clone_from(base);
            return (0, 0, self.selected.len());
        }
        let first = first.min(count - 1);
        let last = last.min(count - 1).max(first);

        if let Some((prev_first, prev_last)) = prev {
            if prev_first <= prev_last {
                // 离开区间的行：只有不属于基线时才移除，否则会"滑过就丢"。
                for row in prev_first..=prev_last.min(count - 1) {
                    if row >= first && row <= last {
                        continue;
                    }
                    if let Some(index) = self.visible.get(row) {
                        if !base.contains(index) {
                            self.selected.remove(index);
                        }
                    }
                }
                for row in first..=last {
                    if row >= prev_first && row <= prev_last {
                        continue;
                    }
                    if let Some(index) = self.visible.get(row) {
                        self.selected.insert(*index);
                    }
                }
                self.current = self.entry_index_at(last);
                return (first, last, self.selected.len());
            }
        }

        self.selected.clone_from(base);
        for row in first..=last {
            if let Some(index) = self.visible.get(row) {
                self.selected.insert(*index);
            }
        }
        self.current = self.entry_index_at(last);
        self.anchor = self.entry_index_at(first);
        (first, last, self.selected.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{Entry, EntryKind, FileAttrs};

    fn file(name: &str, size: u64) -> Entry {
        Entry {
            name: name.into(),
            path: format!("C:\\tmp\\{name}").into(),
            kind: EntryKind::File,
            size,
            modified: 0,
            created: 0, accessed: 0,
            attrs: FileAttrs::default(),
            is_reparse: false,
            extension: name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("").into(),
        }
    }

    #[test]
    fn group_rows_are_not_files_and_collapse_preserves_identity() {
        let mut m=DirModel::new(false,SortSpec::default());
        m.grouping.key="extension".into();
        m.append(vec![file("b.txt",4),file("c.md",3),file("a.txt",2)]);
        m.finish_load();
        assert_eq!(m.display_count(),5);
        assert_eq!((0..5).map(|d|m.file_row(d)).collect::<Vec<_>>(),[None,Some(0),None,Some(1),Some(2)]);
        assert_eq!(m.file_range(1,3),Some((0,1)));
        assert_eq!(m.file_range(2,2),None);
        m.select_only(1);
        m.grouping.collapsed.insert("md".into());
        m.rebuild();
        assert_eq!(m.display_row(0),2);
        assert_eq!(m.file_row(2),Some(0));
        assert_eq!(m.current_row(),Some(0));
        m.grouping.collapsed.insert("txt".into());
        m.rebuild();
        assert_eq!(m.row_count(),0);
        assert_eq!(m.display_count(),2);
        assert_eq!(m.selected_count(),1);
        assert!(m.selected_paths(5).is_empty());
        m.select_all();
        assert_eq!(m.selected_count(),3);
        m.grouping.collapsed.clear();
        m.rebuild();
        assert_eq!(m.visible_selected_count(),3);
    }


    #[test]
    fn known_folder_sizes_sort_ahead_of_pending_in_both_directions() {
        let mut m=DirModel::new(false,SortSpec::default());
        let mut dirs=vec![file("a",0),file("b",0),file("c",0)];
        for d in &mut dirs {d.kind=EntryKind::Directory;}
        m.folder_bytes.insert(dirs[1].path.to_string(),3);
        m.folder_bytes.insert(dirs[2].path.to_string(),2);
        m.append(dirs);
        m.finish_load();
        m.set_sort(SortKey::Size,false);
        assert_eq!(m.entry_at(0).unwrap().name.as_ref(),"c");
        m.set_sort(SortKey::Size,true);
        assert_eq!(m.entry_at(0).unwrap().name.as_ref(),"b");
        assert_eq!(m.entry_at(2).unwrap().name.as_ref(),"a");
        m.select_all();
        assert_eq!(m.selection_total(),(5,1));
    }

    #[test]
    fn selection_bytes_follow_changes_and_reloads() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(vec![file("a", 3), file("b", 4)]);
        model.finish_load();
        model.select_only(0);
        assert_eq!(model.selected_bytes(), 3);
        model.select_only(1);
        assert_eq!(model.selected_bytes(), 4);
        model.refresh_entries(vec![file("b", 12)]);
        assert_eq!(model.selected_bytes(), 12);
        model.set_selection_base(&HashSet::new());
        assert_eq!(model.selected_bytes(), 0);
    }

    #[test]
    fn regex_filter_matches_initial_and_appended_rows() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(vec![file("通知.TXT", 1), file("通知.txt.bak", 2)]);
        model.set_filter("regex://*.txt");
        model.append(vec![file("新文件.txt", 3), file("新文件.docx", 4)]);
        assert_eq!(model.row_count(), 2);
        model.finish_load();
        assert_eq!(model.row_count(), 2);
        model.set_filter(r"regex://^新.*\.(txt|docx)$");
        assert_eq!(model.row_count(), 2);
        model.set_filter("regex://[");
        assert!(model.filter_invalid());
        assert_eq!(model.row_count(), 4);
        model.set_filter("通知");
        assert!(!model.filter_invalid());
        assert_eq!(model.row_count(), 2);
    }

    #[test]
    fn watched_snapshot_preserves_filter_selection_and_current_item() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(vec![file("a.txt", 1), file("b.txt", 2), file("ignore.md", 3)]);
        model.finish_load();
        model.set_filter("txt");
        model.select_only(0);
        model.toggle_row(1);
        model.refresh_entries(vec![file("b.txt", 20), file("ignore.md", 3), file("c.txt", 4)]);
        assert_eq!(model.filter(), "txt");
        assert_eq!(model.row_count(), 2);
        assert_eq!(model.selected_paths(10), vec![r"C:\tmp\b.txt"]);
        assert_eq!(model.current_row(), Some(0));
        assert_eq!(model.entry_at(0).unwrap().size, 20);
    }

    #[test]
    fn sparse_selection_respects_visible_order_filter_and_limit() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append((0..256).map(|i| file(&format!("item{i:03}"), i)).collect());
        model.finish_load();
        model.select_only(223);
        model.toggle_row(110);
        model.toggle_row(214);
        assert_eq!(model.selected_rows(2), vec![110, 214]);
        model.set_sort(SortKey::Size, true);
        assert_eq!(model.selected_paths(1), vec![r"C:\tmp\item223"]);
        model.set_filter("item2");
        assert_eq!(model.selected_rows(9), vec![32, 41]);
        assert_eq!(model.selected_paths(9), vec![r"C:\tmp\item223", r"C:\tmp\item214"]);
    }

    #[test]
    fn selection_survives_sort_and_filter() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(vec![file("b.txt", 1), file("a.txt", 2), file("c.txt", 3)]);
        model.finish_load();
        assert_eq!(model.row_count(), 3);
        // 默认自然序：a, b, c
        assert_eq!(model.entry_at(0).unwrap().name.as_ref(), "a.txt");
        model.select_only(1);
        model.set_sort(SortKey::Size, true);
        // 按大小降序：c, a, b；选中的是 b.txt 那一条，不是第 2 行。
        assert_eq!(model.entry_at(2).unwrap().name.as_ref(), "b.txt");
        assert!(model.is_selected_row(2));
        model.set_filter("a");
        assert_eq!(model.row_count(), 1);
        assert_eq!(model.entry_at(0).unwrap().name.as_ref(), "a.txt");
        // 选中的 b.txt 被过滤掉；选中集仍记录它，清空过滤后回来。
        assert_eq!(model.selected_count(), 1);
        model.set_filter("");
        assert!(model.is_selected_row(2));
    }

    #[test]
    fn focus_and_anchor_follow_entries_through_load_sort_and_filter() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(vec![file("b.txt", 1), file("a.txt", 2)]);
        model.select_only(0);
        model.append(vec![file("c.txt", 3)]);
        model.finish_load();
        assert_eq!(model.current_row(), Some(1));
        model.set_sort(SortKey::Size, true);
        assert_eq!(model.current_row(), Some(2));
        model.set_filter("a");
        assert_eq!(model.current_row(), None);
        assert_eq!(model.enter_target(), None);
        assert_eq!(model.visible_selected_count(), 0);
        assert!(model.selected_paths(usize::MAX).is_empty());
        model.set_filter("");
        assert_eq!(model.current_row(), Some(2));
        model.select_range_to(1, false);
        assert_eq!(model.selected_rows(10), vec![1, 2]);
        model.set_filter("a");
        assert_eq!(model.visible_selected_count(), 1);
        assert_eq!(model.selected_paths(10), vec![r"C:\tmp\a.txt"]);
        model.toggle_row(0);
        assert!(model.selected_paths(10).is_empty());
    }

    #[test]
    fn restoring_selection_never_expands_case_variants() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(vec![file("A.txt", 1), file("a.txt", 2)]);
        model.finish_load();
        let wanted = [String::from(r"C:\tmp\A.txt")];
        assert_eq!(model.select_paths(&wanted), 1);
        assert_eq!(model.selected_paths(10), wanted);
    }

    #[test]
    fn shift_range_and_ctrl_toggle_follow_anchor() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(
            (0..6)
                .map(|i| file(&format!("f{i}.txt"), 1))
                .collect(),
        );
        model.finish_load();
        model.select_only(1);
        model.select_range_to(4, false);
        assert_eq!(model.selected_count(), 4);
        assert!(model.is_selected_row(4));
        model.toggle_row(2);
        assert_eq!(model.selected_count(), 3);
        assert!(!model.is_selected_row(2));
        model.select_only(0);
        model.select_range_to(3, true);
        assert_eq!(model.selected_count(), 4);
        assert!(model.is_selected_row(0) && model.is_selected_row(3));
    }

    #[test]
    fn band_diff_keeps_base_rows() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append((0..10).map(|i| file(&format!("f{i:02}.txt"), 1)).collect());
        model.finish_load();
        model.select_only(0);
        let base = model.selection_snapshot();
        let first = model.apply_band_range(2, 4, &base, None);
        assert_eq!(first.2, 4); // 0 + 2..=4
        let second = model.apply_band_range(3, 5, &base, Some((2, 4)));
        assert_eq!(second.2, 4); // 0 + 3..=5
        assert!(model.is_selected_row(0));
        assert!(!model.is_selected_row(2));
        assert!(model.is_selected_row(5));
    }

    #[test]
    fn patch_children_updates_inserts_removes_and_preserves_selection() {
        let mut model = DirModel::new(false, SortSpec::default());
        model.append(vec![file("a.txt", 1), file("b.txt", 2), file("c.txt", 3)]);
        model.finish_load();
        model.select_paths(&[r"C:\tmp\b.txt".to_string()]);
        assert!(model.patch_children(vec![
            (r"C:\tmp\a.txt".into(), None),
            (r"C:\tmp\b.txt".into(), Some(file("b.txt", 20))),
            (r"C:\tmp\d.txt".into(), Some(file("d.txt", 4))),
        ]));
        assert_eq!(model.entry_count(), 3);
        let b = model.entries.iter().find(|entry| entry.name.as_ref() == "b.txt").unwrap();
        assert_eq!(b.size, 20);
        assert!(model.entries.iter().any(|entry| entry.name.as_ref() == "d.txt"));
        assert!(model.entries.iter().all(|entry| entry.name.as_ref() != "a.txt"));
        assert_eq!(model.selected_paths(10), vec![r"C:\tmp\b.txt"]);
        // 未载入/加载中的模型必须拒绝 patch，由调用方退回全量 reload。
        let mut loading = DirModel::new(false, SortSpec::default());
        assert!(!loading.patch_children(vec![(r"C:\tmp\x".into(), None)]));
    }
}
