use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, div, px, uniform_list,
};

use gpui::prelude::FluentBuilder;

use crate::{RootView, icon_font, icons::IconSpec, palette::SearchWorker, theme};

pub(crate) const PROTOCOLS: [&str; 2] = ["regex://", "everything://"];

pub(crate) fn candidates(text: &str) -> impl Iterator<Item = &'static str> + '_ {
    PROTOCOLS
        .into_iter()
        .filter(move |prefix| text != *prefix && prefix.starts_with(text))
}

#[derive(Clone)]
struct Row {
    path: String,
    name: String,
    parent: String,
    depth: usize,
    folder: bool,
    expand: bool,
}

#[derive(Default)]
struct Node {
    folders: BTreeMap<String, Node>,
    files: BTreeMap<String, Row>,
}

#[derive(Default)]
pub(crate) struct Search {
    worker: Option<SearchWorker>,
    revision: u64,
    active: bool,
    pub(crate) pending: bool,
    error: Option<String>,
    flat: bool,
    total: u32,
    selected: HashSet<String>,
    anchor: Option<String>,
    cursor: Option<String>,
    hits: Vec<Row>,
    rows: Vec<Row>,
    collapsed: HashSet<String>,
    scroll: UniformListScrollHandle,
}

impl Search {
    pub(crate) fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn reset(&mut self) {
        self.update(Path::new(""), None, 0);
    }

    pub(crate) fn update(&mut self, root: &Path, query: Option<&str>, limit: u32) {
        self.revision = self.revision.wrapping_add(1);
        self.active = query.is_some();
        self.pending = false;
        self.hits.clear();
        self.rows.clear();
        self.collapsed.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.error = None;
        self.total = 0;
        self.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(gpui::point(px(0.), px(0.)));
        let request = query
            .map(str::trim)
            .filter(|query| !query.is_empty())
            .map_or_else(String::new, |query| scoped_query(root, query));
        if request.is_empty() && self.worker.is_none() {
            return;
        }
        if self.worker.is_none() {
            match SearchWorker::spawn() {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => {
                    self.error = Some(error.to_string());
                    return;
                }
            }
        }
        self.pending = !request.is_empty();
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.request.send((self.revision, request, limit)).is_err())
        {
            self.worker = None;
            self.pending = false;
            self.error = Some(crate::tr_src!("contentSearch", "Everything 查询已中断").into());
        }
    }

    pub(crate) fn poll(&mut self, root: &Path) -> bool {
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        let mut changed = false;
        while let Ok((revision, result)) = worker.results.try_recv() {
            if revision != self.revision || !self.pending {
                continue;
            }
            self.pending = false;
            changed = true;
            match result {
                Ok(result) => {
                    self.total = result.total;
                    self.hits = result
                        .hits
                        .into_iter()
                        .filter_map(|hit| make_row(root, hit.path, hit.folder))
                        .collect();
                }
                Err(error) => self.error = Some(error),
            }
        }
        if changed {
            self.rebuild(root);
        }
        changed
    }

    fn rebuild(&mut self, root: &Path) {
        if self.flat {
            self.rows = self.hits.clone();
            return;
        }
        let mut tree = Node::default();
        for hit in &self.hits {
            let mut node = &mut tree;
            for part in Path::new(&hit.parent).components() {
                node = node
                    .folders
                    .entry(part.as_os_str().to_string_lossy().into_owned())
                    .or_default();
            }
            if hit.folder {
                node.folders.entry(hit.name.clone()).or_default();
            } else {
                node.files.insert(hit.name.clone(), hit.clone());
            }
        }
        self.rows.clear();
        append_rows(&tree, root, 0, &self.collapsed, &mut self.rows);
    }

    pub(crate) fn select_next(&mut self, down: bool) {
        if self.rows.is_empty() {
            return;
        }
        let selected = self
            .cursor
            .as_ref()
            .and_then(|path| self.rows.iter().position(|row| row.path == *path));
        let next = match selected {
            Some(index) if down => (index + 1).min(self.rows.len() - 1),
            Some(index) => index.saturating_sub(1),
            None if down => 0,
            None => self.rows.len() - 1,
        };
        let path = self.rows[next].path.clone();
        self.select(path, false);
        self.scroll
            .scroll_to_item(next, gpui::ScrollStrategy::Nearest);
    }

    pub(crate) fn selected(&self) -> Option<(String, bool)> {
        self.rows
            .iter()
            .find(|row| self.cursor.as_ref() == Some(&row.path) && self.selected.contains(&row.path))
            .map(|row| (row.path.clone(), row.folder))
    }

    fn select(&mut self, path: String, toggle: bool) {
        self.anchor = Some(path.clone());
        if !toggle {
            self.selected.clear();
        }
        self.cursor = Some(path.clone());
        if !toggle || !self.selected.remove(&path) {
            self.selected.insert(path);
        }
    }

    fn extend_to(&mut self, path: &str, additive: bool) {
        let start = self.rows.iter().position(|r| Some(&r.path) == self.anchor.as_ref());
        let end = self.rows.iter().position(|r| r.path == path);
        if let (Some(a), Some(b)) = (start, end) {
            if !additive { self.selected.clear(); }
            self.selected.extend(self.rows[a.min(b)..=a.max(b)].iter().map(|r| r.path.clone()));
            self.cursor = Some(path.to_owned());
        } else {
            self.select(path.to_owned(), additive);
        }
    }

    pub(crate) fn select_all(&mut self) {
        // Tree-only ancestors are navigation rows, not Everything matches.
        let matches: HashSet<_> = self.hits.iter().map(|row| crate::nav_tree::key_of(&row.path)).collect();
        self.selected = self.rows.iter().filter(|row| matches.contains(&crate::nav_tree::key_of(&row.path)))
            .map(|row| row.path.clone()).collect();
    }

    pub(crate) fn selected_paths(&self) -> Vec<String> {
        self.rows.iter().filter(|row| self.selected.contains(&row.path))
            .map(|row| row.path.clone()).collect()
    }

    pub(crate) fn probe(&self) -> serde_json::Value {
        serde_json::json!({"active": self.active, "pending": self.pending, "flat": self.flat,
            "hits": self.hits.len(), "total": self.total, "error": self.error,
            "rows": self.rows.iter().take(15).map(|row| serde_json::json!({"name":row.name,"depth":row.depth,"path":row.path})).collect::<Vec<_>>()})
    }
}

fn scoped_query(root: &Path, query: &str) -> String {
    let base = root.to_string_lossy();
    format!(r#""{}\" <{}>"#, base.trim_end_matches('\\'), query)
}

fn make_row(root: &Path, path: String, folder: bool) -> Option<Row> {
    let path = bosun_core::normalize_path(&path);
    let candidate = Path::new(&path);
    let mut actual = candidate.components();
    for expected in root.components() {
        if actual.next()?.as_os_str().to_string_lossy().to_lowercase()
            != expected.as_os_str().to_string_lossy().to_lowercase()
        {
            return None;
        }
    }
    let relative: PathBuf = actual.collect();
    let name = relative.file_name()?.to_string_lossy().into_owned();
    let parent = relative.parent()?.to_string_lossy().into_owned();
    Some(Row {
        path,
        name,
        parent,
        depth: 0,
        folder,
        expand: false,
    })
}

fn append_rows(
    node: &Node,
    root: &Path,
    depth: usize,
    closed: &HashSet<String>,
    rows: &mut Vec<Row>,
) {
    for (name, child) in &node.folders {
        let next = root.join(name);
        let path = next.to_string_lossy().into_owned();
        let expand = !(child.files.is_empty() && child.folders.is_empty());
        rows.push(Row {
            path: path.clone(),
            name: name.clone(),
            parent: String::new(),
            depth,
            folder: true,
            expand,
        });
        if !closed.contains(&path) {
            append_rows(child, &next, depth + 1, closed, rows);
        }
    }
    for file in node.files.values() {
        rows.push(Row {
            depth,
            ..file.clone()
        });
    }
}

pub(crate) fn render(root: &RootView, pid: &str, cx: &mut Context<RootView>) -> AnyElement {
    let search = &root.panel_for(pid).everything;
    let flat = search.flat;
    let count = search.rows.len();
    let status = if let Some(error) = &search.error {
        error.clone()
    } else if search.pending {
        crate::tr_src!("contentSearch", "正在查询 Everything…").into()
    } else if search.total != 0 {
        crate::tr_src_args!("contentSearch", "{} / {} 项", "{arg0} / {arg1} 项", &[("arg0", &(search.hits.len())), ("arg1", &(search.total))])
    } else if root.panel_for(pid).filter_text().trim() == "everything://" {
        crate::tr_src!("contentSearch", "输入关键词以搜索当前目录及子目录").into()
    } else {
        crate::tr_src!("contentSearch", "没有匹配的项目").into()
    };
    let bar =
        div()
            .h(px(34.))
            .flex()
            .items_center()
            .gap_2()
            .px(px(10.))
            .border_b_1()
            .border_color(theme::divider())
            .child(
                div()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .child(status),
            )
            .children([(false, crate::tr_src!("contentSearch", "目录树")), (true, crate::tr_src!("contentSearch", "扁平列表"))].into_iter().map(
                |(layout, label)| {
                    let pane = pid.to_owned();
                    div()
                        .id(label)
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(theme::text_primary())
                        .bg(if flat == layout {
                            theme::view_mode_active_background()
                        } else {
                            gpui::rgba(0)
                        })
                        .hover(|s| s.bg(theme::row_hover_background()))
                        .on_click(cx.listener(move |root, _, _, cx| {
                            let panel = root.panel_mut_for(&pane);
                            if let Some(path) = panel.directory_path().map(Path::to_path_buf) {
                                panel.everything.flat = layout;
                                panel.everything.rebuild(&path);
                                panel
                                    .everything
                                    .scroll
                                    .0
                                    .borrow()
                                    .base_handle
                                    .set_offset(gpui::point(px(0.), px(0.)));
                                cx.notify();
                            }
                        }))
                        .child(label)
                },
            ));
    let pane = pid.to_owned();
    let rows = uniform_list(
        gpui::SharedString::from(format!("everything-results-{pid}")),
        count,
        cx.processor(move |root, range: std::ops::Range<usize>, _, cx| {
            range
                .filter_map(|index| {
                    let search = &root.panel_for(&pane).everything;
                    let row = search.rows.get(index).map(|row| {
                        (row.clone(), search.selected.contains(&row.path), search.collapsed.contains(&row.path))
                    });
                    row.map(|(row, selected, collapsed)| {
                        let path = row.path.clone();
                        let folder = row.folder;
                        let extension = if folder {
                            String::new()
                        } else {
                            Path::new(&row.name).extension().and_then(|ext| ext.to_str())
                                .unwrap_or_default().to_lowercase()
                        };
                        // Everything returns paths and kinds; icon lookup stays on the
                        // same cached rendering path as directory rows without stat'ing hits.
                        let spec = IconSpec {
                            path: row.path.clone(), extension, is_dir: folder, modified: 0, size: 0,
                        };
                        let icon = root.small_icon(&pane, &spec, &row.name, folder, cx);
                        let pane_id = pane.clone();
                        let mut item = div()
                            .id(index)
                            .h(px(28.))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pl(px(8.
                                + if flat {
                                    0.
                                } else {
                                    row.depth.min(24) as f32 * 15.
                                }))
                            .pr(px(10.))
                            .text_size(px(13.))
                            .text_color(theme::text_primary())
                            .bg(if selected {
                                theme::row_selected_background()
                            } else {
                                gpui::rgba(0)
                            })
                            .hover(|s| s.bg(theme::row_hover_background()))
                            .on_click(cx.listener(move |root, event: &ClickEvent, window, cx| {
                                root.focus_pane_list(&pane_id, window, cx);
                                if event.modifiers().shift {
                                    root.panel_mut_for(&pane_id).everything.extend_to(&path, event.modifiers().control);
                                    cx.notify();
                                } else if event.click_count() >= 2 {
                                    root.activate_search_result(
                                        &path,
                                        folder,
                                        false,
                                        window,
                                        cx,
                                    );
                                } else {
                                    root.panel_mut_for(&pane_id).everything
                                        .select(path.clone(), event.modifiers().control);
                                    cx.notify();
                                }
                            }));
                        if !flat {
                            let path = row.path.clone();
                            let pane_id = pane.clone();
                            let mut arrow = div().id("branch").w(px(13.)).flex_shrink_0();
                            if row.expand {
                                arrow = arrow
                                    .cursor_pointer()
                                    .child(icon_font::icon(
                                        if collapsed {
                                            "chevron-right"
                                        } else {
                                            "chevron-down"
                                        },
                                        12.,
                                        theme::text_secondary(),
                                    ))
                                    .on_click(cx.listener(move |root, _, _, cx| {
                                        let panel = root.panel_mut_for(&pane_id);
                                        if let Some(base) =
                                            panel.directory_path().map(Path::to_path_buf)
                                        {
                                            if !panel.everything.collapsed.remove(&path) {
                                                panel.everything.collapsed.insert(path.clone());
                                            }
                                            panel.everything.rebuild(&base);
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    }));
                            }
                            item = item.child(arrow);
                        }
                        item.child(icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(row.name),
                        )
                        .when(flat, |item| {
                            item.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::text_tertiary())
                                    .max_w(gpui::relative(0.58))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(row.parent),
                            )
                        })
                    })
                })
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&search.scroll)
    .flex_1()
    .min_h(px(0.))
    .w_full();
    // The pane's list wrapper is not a flex container. Give the virtual list a
    // definite viewport through this column, even on the frame with zero hits.
    div()
        .size_full()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .child(bar.flex_shrink_0())
        .child(rows)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocols_and_scope_match_only_actual_descendants() {
        assert_eq!(candidates("").collect::<Vec<_>>(), PROTOCOLS);
        assert_eq!(candidates("eve").collect::<Vec<_>>(), vec!["everything://"]);
        assert_eq!(candidates("regex://").count(), 0);
        let root = Path::new(r"D:\Work Folder");
        assert_eq!(
            scoped_query(root, "one|two"),
            r#""D:\Work Folder\" <one|two>"#
        );
        assert!(make_row(root, r"d:\WORK Folder\a\one.txt".into(), false).is_some());
        assert!(make_row(root, r"D:\Work Folder2\one.txt".into(), false).is_none());
    }
}
