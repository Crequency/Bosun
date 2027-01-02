use super::*;
use std::collections::HashSet;

#[derive(Clone)]
pub(crate) struct ArchiveDrag(pub gpui::WeakEntity<Page>, pub usize);

pub(super) struct DragLabel;
impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(theme::settings_card())
            .text_color(theme::text_primary())
            .p(px(8.))
            .child(crate::tr_src!("archive", "解压到此目录"))
    }
}
impl ArchiveDrag {
    pub fn extract(&self, folder: PathBuf, cx: &mut Context<RootView>) {
        let i = self.1;
        let _ = self.0.update(cx, |p, cx| {
            if p.job.is_some() || p.confirm.is_some() {
                return;
            }
            let Some(list) = p.listing.clone() else {
                return;
            };
            if !p.browser.marked.contains(&i) {
                let Some(pos) = p.visible.iter().position(|&row| row == i) else {
                    return;
                };
                p.select_row(pos, Default::default(), false, cx);
            }
            let indices = p.browser.indices(list.entries().len());
            if indices.is_empty() {
                return;
            }
            let password = p.password.value(cx);
            p.start(crate::tr_src!("archive", "拖出解压"), cx, move |job| {
                let n = engine::extract_selection_to_folder(
                    &list,
                    &indices,
                    &folder,
                    engine::Destination::Here,
                    &password,
                    job,
                )?;
                Ok(Outcome::Notice(crate::tr_src_args!("archive", "已解压 {n} 项 → {}", "已解压 {n} 项 → {arg0}", &[("n", &(n)), ("arg0", &(folder.display()))])))
            });
        });
    }
}

#[derive(Default)]
pub(super) struct Browser {
    pub folder: String,
    back: Vec<String>,
    forward: Vec<String>,
    paths: Vec<String>,
    directories: HashSet<usize>,
    tree_order: Vec<usize>,
    folded: Vec<String>,
    implicit: Vec<engine::Entry>,
    pub(super) sizes: Vec<u64>,
    pub marked: HashSet<usize>,
    pub shown: HashSet<usize>,
    pub anchor: Option<usize>,
    pub band: Option<usize>,
    sort_size: bool,
    descending: bool,
    tree: bool,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(p, _)| p)
}

#[cfg(test)]
#[test]
fn implicit_tree_selection_search_and_sort() {
    let entries = [
        ("a/b/c.txt", 13),
        ("a/b/d.txt", 7),
        ("a/x.txt", 3),
        ("ab/m.txt", 4),
    ]
    .map(|(name, size)| engine::Entry {
        name: name.into(),
        directory: false,
        link: false,
        encrypted: false,
        size,
        compressed: 0,
        method: String::new(),
    });
    let mut b = Browser::from_entries(&entries);
    let root = b.rows("");
    assert_eq!(root.len(), 2);
    assert_eq!(b.sizes[root[0]],23);
    assert_eq!(b.sizes[root[1]],4);
    b.marked.extend([root[0], 1]);
    assert_eq!(b.indices(4), [0, 1, 2]);
    b.folder = "a".into();
    assert_eq!(b.rows("").len(), 2);
    assert_eq!(b.rows(".txt"), [0, 1, 2]);
    b.sort_size = true;
    assert_eq!(b.rows(".txt"), [2, 1, 0]);
    b.descending = true;
    assert_eq!(b.rows(".txt"), [0, 1, 2]);
}

impl Browser {
    pub fn from_entries(entries: &[engine::Entry]) -> Self {
        let mut b = Self::default();
        let mut known = HashSet::new();
        for (i, e) in entries.iter().enumerate() {
            let mut path = e.name.replace('\\', "/").trim_end_matches('/').to_owned();
            // Malformed members stay visible at root without synthesizing
            // thousands of parents from a single untrusted filename.
            if path.starts_with('/') || path.len() > 4096 || path.matches('/').count() > 128 {
                path = path.replace('/', "∕");
            }
            if e.directory {
                known.insert(path.clone());
                b.directories.insert(i);
            }
            b.paths.push(path);
            b.sizes.push(e.size);
        }
        for i in 0..entries.len() {
            let mut path = parent(&b.paths[i]).to_owned();
            while !path.is_empty() && known.insert(path.clone()) {
                b.directories.insert(b.paths.len());
                b.paths.push(path.clone());
                b.sizes.push(0);
                b.implicit.push(engine::Entry {
                    name: path.clone(),
                    directory: true,
                    link: false,
                    encrypted: false,
                    size: 0,
                    compressed: 0,
                    method: String::new(),
                });
                path = parent(&path).to_owned();
            }
        }
        // 从现有索引聚合逻辑大小，不解压条目，也不重复累计显式目录记录。
        let mut totals = std::collections::HashMap::<&str,u64>::new();
        for (i,e) in entries.iter().enumerate().filter(|(_,e)| !e.directory && !e.link) {
            let mut path = parent(&b.paths[i]);
            while !path.is_empty() {
                let sum = totals.entry(path).or_default();
                *sum = sum.saturating_add(e.size);
                path = parent(path);
            }
        }
        for &index in &b.directories {
            b.sizes[index] = totals.get(b.paths[index].as_str()).copied().unwrap_or(0);
        }
        b.folded = b.paths.iter().map(|p| p.to_lowercase()).collect();
        b.tree_order = b.directories.iter().copied().collect();
        b.tree_order
            .sort_unstable_by(|&a, &c| b.paths[a].cmp(&b.paths[c]));
        b
    }

    pub fn entry<'a>(
        &'a self,
        entries: &'a [engine::Entry],
        i: usize,
    ) -> Option<&'a engine::Entry> {
        entries
            .get(i)
            .or_else(|| self.implicit.get(i.checked_sub(entries.len())?))
    }

    pub fn rows(&mut self, query: &str) -> Vec<usize> {
        let prefix = format!("{}/", self.folder);
        let mut rows: Vec<_> = self
            .paths
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let show = if query.is_empty() {
                    parent(p) == self.folder
                } else {
                    (self.folder.is_empty() || p.starts_with(&prefix))
                        && self.folded[i].contains(query)
                };
                show.then_some(i)
            })
            .collect();
        rows.sort_by_cached_key(|&i| {
            let key = (
                if self.sort_size { self.sizes[i] } else { 0 },
                self.folded[i].as_str(),
            );
            (!self.directories.contains(&i), key)
        });
        if self.descending {
            let n = rows.partition_point(|i| self.directories.contains(i));
            rows[..n].reverse();
            rows[n..].reverse();
        }
        self.shown = rows.iter().copied().collect();
        rows
    }

    pub fn indices(&self, count: usize) -> Vec<usize> {
        let dirs: HashSet<_> = self
            .marked
            .intersection(&self.directories)
            .map(|&i| self.paths[i].as_str())
            .collect();
        (0..count)
            .filter(|i| {
                if self.marked.contains(i) {
                    return true;
                }
                let mut p = parent(&self.paths[*i]);
                while !p.is_empty() {
                    if dirs.contains(p) {
                        return true;
                    }
                    p = parent(p);
                }
                false
            })
            .collect()
    }
}

impl Page {
    fn navigate_folder(&mut self, path: String, history: bool, cx: &mut Context<Self>) {
        if self.job.is_some() || self.confirm.is_some() {
            return;
        }
        if history && self.browser.folder != path {
            self.browser.back.push(self.browser.folder.clone());
            self.browser.forward.clear();
        }
        self.browser.folder = path;
        self.search.set("", cx);
        self.query.clear();
        self.browser.marked.clear();
        self.selected = None;
        self.filter();
        cx.notify();
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        if self.job.is_some() || self.confirm.is_some() {
            return;
        }
        if self.browser.folder.is_empty() {
            if let Some((list, folder, output, password, _temp)) = self.parents.pop() {
                self.archive.set(&show_path(list.path()), cx);
                self.password.set(&password, cx);
                self.output.set(&output, cx);
                self.browser = Browser::from_entries(list.entries());
                self.encrypted = list.entries().iter().any(|e| e.encrypted);
                self.total_size = list
                    .entries()
                    .iter()
                    .fold(0u64, |s, e| s.saturating_add(e.size));
                self.listing = Some(list);
                self.navigate_folder(folder, false, cx);
            }
        } else {
            self.navigate_folder(parent(&self.browser.folder).to_owned(), true, cx);
        }
    }

    pub(super) fn select_row(
        &mut self,
        pos: usize,
        m: gpui::Modifiers,
        double: bool,
        cx: &mut Context<Self>,
    ) {
        if self.confirm.is_some() || self.job.is_some() {
            return;
        }
        let Some(&i) = self.visible.get(pos) else {
            return;
        };
        let b = &mut self.browser;
        if !m.control {
            b.marked.clear();
        }
        if m.shift {
            let a = b.anchor.unwrap_or(pos);
            b.marked.extend(&self.visible[a.min(pos)..=a.max(pos)]);
        } else {
            b.anchor = Some(pos);
            if !b.marked.insert(i) {
                b.marked.remove(&i);
            }
        }
        self.selected = if b.marked.contains(&i) {
            Some(i)
        } else {
            b.marked.iter().next().copied()
        };
        if double {
            self.preview_selected(cx);
        }
        cx.notify();
    }

    pub(super) fn browser_key(
        &mut self,
        key: &str,
        m: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.create
            || self.confirm.is_some()
            || self.job.is_some()
            || self
                .listing
                .as_ref()
                .is_none_or(|l| l.path() != input_path(&self.archive.value(cx)))
        {
            return false;
        }
        match key {
            "space" | " " if self.browser.marked.len() > 1 || self.preview_target(cx).is_some() => cx.emit(PreviewAction::Toggle),
            "space" | " " | "enter" => self.preview_selected(cx),
            "backspace" => self.up(cx),
            "up" | "down" if !self.visible.is_empty() => {
                let old = self.visible.iter().position(|i| Some(*i) == self.selected);
                let next = old.map_or(0, |i| {
                    if key == "up" {
                        i.saturating_sub(1)
                    } else {
                        (i + 1).min(self.visible.len() - 1)
                    }
                });
                self.select_row(next, m, false, cx);
            }
            "escape" => cx.emit(PreviewAction::Close),
            "a" if m.control => {
                self.browser.marked = self.browser.shown.clone();
                self.selected = self.visible.first().copied();
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn preview_selected(&mut self, cx: &mut Context<Self>) {
        if self.confirm.is_some() || self.job.is_some() || self.browser.marked.len() != 1 {
            return;
        }
        let Some(i) = self.selected else { return };
        if self.browser.directories.contains(&i) {
            self.navigate_folder(self.browser.paths[i].clone(), true, cx);
            return;
        }
        let Some(list) = self.listing.clone() else {
            return;
        };
        let Some(entry) = list.entries().get(i).filter(|e| !e.link) else { return };
        if !recognized(Path::new(&entry.name)) {
            cx.emit(PreviewAction::Open);
            return;
        }
        let password = self.password.value(cx);
        let depth = self.parents.len();
        self.start(crate::tr_src!("archive", "打开嵌套归档"), cx, move |job| {
            anyhow::ensure!(depth < 5, crate::tr_src!("archive", "嵌套超过五层，请先解压"));
            let (temp, file) = preview::extract_member(&list, i, &password, job)?;
            Ok(Outcome::Nested(engine::list(&file, job)?, temp))
        });
    }

    pub(super) fn navigation(&self, cx: &Context<Self>) -> Div {
        let b = &self.browser;
        let mut bar = table_bar()
            .child(
                icon_button("arc-back", "back", crate::tr_src!("archive", "后退")).on_click(cx.listener(|p, _, _, cx| {
                    if p.job.is_none() && p.confirm.is_none() {
                        if let Some(path) = p.browser.back.pop() {
                            p.browser.forward.push(p.browser.folder.clone());
                            p.navigate_folder(path, false, cx);
                        }
                    }
                })),
            )
            .child(
                icon_button("arc-forward", "forward", crate::tr_src!("archive", "前进")).on_click(cx.listener(
                    |p, _, _, cx| {
                        if p.job.is_none() && p.confirm.is_none() {
                            if let Some(path) = p.browser.forward.pop() {
                                p.browser.back.push(p.browser.folder.clone());
                                p.navigate_folder(path, false, cx);
                            }
                        }
                    },
                )),
            )
            .child(
                icon_button("arc-up", "up", crate::tr_src!("archive", "上级目录或外层压缩包"))
                    .on_click(cx.listener(|p, _, _, cx| p.up(cx))),
            )
            .child(
                icon_button("arc-tree", "folder", crate::tr_src!("archive", "目录树")).on_click(cx.listener(|p, _, _, cx| {
                    p.browser.tree = !p.browser.tree;
                    cx.notify();
                })),
            );
        let mut crumbs = div().flex().flex_1().min_w(px(0.)).overflow_hidden();
        let mut path = String::new();
        for (i, part) in std::iter::once(crate::tr_src!("archive", "根目录"))
            .chain(b.folder.split('/').filter(|s| !s.is_empty()))
            .enumerate()
        {
            if i > 0 {
                if !path.is_empty() {
                    path.push('/')
                }
                path.push_str(part);
            }
            let target = path.clone();
            crumbs = crumbs.child(
                div()
                    .id(("arc-part", i))
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme::accent()))
                    .child(format!(" {part} /"))
                    .on_click(
                        cx.listener(move |p, _, _, cx| p.navigate_folder(target.clone(), true, cx)),
                    ),
            );
        }
        bar = bar.child(crumbs).child(crate::tr_src_args!("archive", "已选 {}", "已选 {arg0}", &[("arg0", &(b.marked.len()))]));
        for (i, label) in [crate::tr_src!("archive", "名称"), crate::tr_src!("archive", "大小")].into_iter().enumerate() {
            let active = b.sort_size == (i == 1);
            bar = bar.child(
                div()
                    .id(("arc-sort", i))
                    .cursor_pointer()
                    .child(format!(
                        "{label}{}",
                        if !active {
                            ""
                        } else if b.descending {
                            " ↓"
                        } else {
                            " ↑"
                        }
                    ))
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.browser.descending = active && !p.browser.descending;
                        p.browser.sort_size = i == 1;
                        p.filter();
                        cx.notify();
                    })),
            );
        }
        let mut result = div().flex().flex_col().flex_shrink_0().child(bar);
        if b.tree {
            result = result.child(
                uniform_list(
                    "arc-tree-list",
                    b.tree_order.len(),
                    cx.processor(move |page, range: Range<usize>, _, cx| {
                        let b = &page.browser;
                        range
                            .map(|i| {
                                let path = b.paths[b.tree_order[i]].clone();
                                div()
                                    .id(("arc-dir", i))
                                    .h(px(24.))
                                    .pl(px(12. + 14. * path.matches('/').count() as f32))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::row_hover_background()))
                                    .child(format!("▸ {}", path.rsplit('/').next().unwrap_or("")))
                                    .on_click(cx.listener(move |p, _, _, cx| {
                                        p.navigate_folder(path.clone(), true, cx)
                                    }))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .h(px(96.)),
            );
        }
        result
    }
}
