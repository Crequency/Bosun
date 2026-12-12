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
use crate::sort::{compute_order, SortKey, SortSpec};

/// 目录模型。
#[derive(Debug)]
pub struct DirModel {
    entries: Vec<Entry>,
    visible: Vec<u32>,
    selected: HashSet<u32>,
    filter: String,
    show_hidden: bool,
    sort: SortSpec,
    current: Option<usize>,
    anchor: Option<usize>,
    loading: bool,
    loaded: bool,
    sort_ms: u64,
}

impl DirModel {
    pub fn new(show_hidden: bool, sort: SortSpec) -> Self {
        Self {
            entries: Vec::new(),
            visible: Vec::new(),
            selected: HashSet::new(),
            filter: String::new(),
            show_hidden,
            sort,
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
        self.entries.clear();
        self.visible.clear();
        self.selected.clear();
        self.filter.clear();
        self.current = None;
        self.anchor = None;
        self.loading = true;
        self.loaded = false;
        self.sort_ms = 0;
    }

    /// 追加一批条目。载入过程中保持"到达顺序"，收尾才排序（与旧线行为一致）。
    pub fn append(&mut self, batch: Vec<Entry>) {
        let filter = self.filter.clone();
        let needle = filter.trim();
        for entry in batch {
            let index = self.entries.len() as u32;
            let hidden = !self.show_hidden && entry.attrs.hidden;
            let matches = needle.is_empty()
                || crate::sort::contains_ignore_case(&entry.name, needle);
            self.entries.push(entry);
            if !hidden && matches {
                self.visible.push(index);
            }
        }
    }

    /// 载入完成：按当前过滤/排序重建一次，之后数值才可信。
    pub fn finish_load(&mut self) {
        self.loading = false;
        self.loaded = true;
        self.rebuild();
    }

    /// 重建可见行。10 万项一次排序是毫秒级，不需要后台线程。
    pub fn rebuild(&mut self) {
        let started = Instant::now();
        self.visible = compute_order(&self.entries, &self.filter, self.show_hidden, &self.sort);
        self.sort_ms = started.elapsed().as_millis() as u64;
        self.clamp_cursor();
    }

    fn clamp_cursor(&mut self) {
        let count = self.visible.len();
        if count == 0 {
            self.current = None;
            self.anchor = None;
            return;
        }
        if let Some(current) = self.current {
            if current >= count {
                self.current = Some(count - 1);
            }
        }
        if let Some(anchor) = self.anchor {
            if anchor >= count {
                self.anchor = Some(count - 1);
            }
        }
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
        self.selected
            .iter()
            .filter_map(|index| self.entries.get(*index as usize))
            .filter(|entry| !entry.is_dir())
            .map(|entry| entry.size)
            .sum()
    }

    pub fn is_selected_row(&self, row: usize) -> bool {
        self.visible
            .get(row)
            .map(|index| self.selected.contains(index))
            .unwrap_or(false)
    }

    /// 选中路径（按可见顺序，最多 `limit` 条；探针与测试用）。
    pub fn selected_paths(&self, limit: usize) -> Vec<String> {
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
        self.current
    }

    // ---- 过滤 / 排序 / 显示隐藏 ----

    pub fn set_filter(&mut self, text: &str) {
        if self.filter == text {
            return;
        }
        self.filter = text.to_string();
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
        self.current = if row < self.visible.len() { Some(row) } else { None };
        self.anchor = self.current;
    }

    pub fn toggle_row(&mut self, row: usize) {
        let Some(index) = self.visible.get(row).copied() else {
            return;
        };
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
        self.current = Some(row);
        self.anchor = Some(row);
    }

    pub fn select_range_to(&mut self, row: usize, additive: bool) {
        let count = self.visible.len();
        if count == 0 {
            return;
        }
        let target = row.min(count - 1);
        let anchor = self.anchor.or(self.current).unwrap_or(target).min(count - 1);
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
        self.current = Some(target);
        if self.anchor.is_none() {
            self.anchor = Some(anchor);
        }
    }

    pub fn select_all(&mut self) {
        self.selected.clear();
        self.selected.extend(self.visible.iter().copied());
        self.current = if self.visible.is_empty() { None } else { Some(0) };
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
        self.current = first_row;
        self.anchor = first_row;
        self.selected.len()
    }

    /// 按路径恢复选中（会话恢复）。路径大小写不敏感，已不存在的条目自然被忽略。
    pub fn select_paths(&mut self, paths: &[String]) -> usize {
        if paths.is_empty() {
            return 0;
        }
        let wanted: HashSet<String> = paths.iter().map(|path| path.to_lowercase()).collect();
        self.selected.clear();
        for (index, entry) in self.entries.iter().enumerate() {
            if wanted.contains(&entry.path.to_lowercase()) {
                self.selected.insert(index as u32);
            }
        }
        self.current = self
            .visible
            .iter()
            .position(|index| self.selected.contains(index));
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
        let target = match self.current {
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
        let start = self.current.map(|row| (row + 1) % count).unwrap_or(0);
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
        if let Some(row) = self.current {
            if let Some(entry) = self.entry_at(row) {
                return Some((entry.path.to_string(), entry.is_dir()));
            }
        }
        if self.selected.len() == 1 {
            let index = *self.selected.iter().next()?;
            if let Some(entry) = self.entries.get(index as usize) {
                return Some((entry.path.to_string(), entry.is_dir()));
            }
        }
        None
    }

    // ---- 框选 ----

    pub fn selection_snapshot(&self) -> HashSet<u32> {
        self.selected.clone()
    }

    /// 把选中集恢复成某个基线（框选矩形没有覆盖任何行时用）。
    pub fn set_selection_base(&mut self, base: &HashSet<u32>) {
        self.selected = base.clone();
    }

    /// 图标视图的框选：矩形覆盖的是格子而不是连续行，直接用"基线 ∪ 格子下标"重建。
    /// 一次屏幕大小框选最多几百个格子，代价可接受；与旧线 `selectRowsInRect` 的
    /// 网格分支一致（网格不做增量差集）。
    pub fn select_band_indices(&mut self, indices: &[u32], base: &HashSet<u32>) {
        self.selected = base.clone();
        for index in indices {
            self.selected.insert(*index);
        }
        if let Some(last) = indices.last() {
            self.current = self.visible.iter().position(|index| index == last);
        }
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
            self.selected = base.clone();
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
                self.current = Some(last);
                return (first, last, self.selected.len());
            }
        }

        self.selected = base.clone();
        for row in first..=last {
            if let Some(index) = self.visible.get(row) {
                self.selected.insert(*index);
            }
        }
        self.current = Some(last);
        self.anchor = Some(first);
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
            attrs: FileAttrs::default(),
            is_reparse: false,
            extension: name.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("").into(),
        }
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
}
