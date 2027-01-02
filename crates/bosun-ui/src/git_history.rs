use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use bosun_win::git_workspace::{self, Commit, GitStatus};
use gpui::{
    canvas, div, point, px, size, uniform_list, AnyElement, Bounds, Context,
    InteractiveElement, IntoElement, ParentElement, PathBuilder, SharedString,
    StatefulInteractiveElement, Styled,
};

use crate::{icon_font, theme, RootView};

type Key = (PathBuf, String);
type HistoryResult = Result<Vec<Commit>, String>;

#[derive(Default)]
pub(crate) struct History {
    key: Option<Key>,
    running: Option<(Key, Receiver<HistoryResult>)>,
    result: Option<Result<Vec<GraphRow>, String>>,
    refresh: bool,
    collapsed: bool,
}

impl History {
    pub(crate) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(crate) fn refresh(&mut self) {
        self.refresh = true;
    }

    pub(crate) fn count(&self) -> Option<usize> {
        self.result.as_ref()?.as_ref().ok().map(Vec::len)
    }

    pub(crate) fn poll(&mut self, status: Option<&GitStatus>) -> bool {
        let target = status.map(|status| (status.root.clone(), status.oid.clone()));
        let mut changed = false;
        if self.key.as_ref().map(|(root, _)| root) != target.as_ref().map(|(root, _)| root) {
            self.result = None;
            self.key = None;
            changed = true;
        }
        if let Some((key, receive)) = &self.running {
            let result = match receive.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(crate::tr_src!("git", "Git 历史查询已中断").to_owned())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                if Some(key) == target.as_ref() {
                    self.result = Some(result.map(|commits| graph(commits, &key.1)));
                    self.key = Some(key.clone());
                    changed = true;
                }
                self.running = None;
            }
        }
        if let Some(target) = target {
            if self.running.is_none() && (self.key.as_ref() != Some(&target) || self.refresh) {
                let (send, receive) = mpsc::channel();
                let key = target.clone();
                self.key = Some(target.clone());
                self.refresh = false;
                match std::thread::Builder::new()
                    .name("bosun-git-history".into())
                    .spawn(move || {
                        let _ = send.send(git_workspace::history(&key.0, &key.1));
                    }) {
                    Ok(_) => self.running = Some((target, receive)),
                    Err(error) => self.result = Some(Err(crate::tr_src_args!("git", "无法读取 Git 历史：{error}", "无法读取 Git 历史：{error}", &[("error", &(error))]))),
                }
                changed = true;
            }
        }
        changed
    }
}

struct GraphRow {
    commit: Commit,
    head: bool,
    lane: usize,
    lines: Vec<Segment>,
}

struct Segment {
    from: (usize, f32),
    to: (usize, f32),
    color: usize,
}

fn graph(commits: Vec<Commit>, head: &str) -> Vec<GraphRow> {
    let mut pending: Vec<Option<String>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    for commit in commits {
        let incoming = pending
            .iter()
            .position(|lane| lane.as_deref() == Some(commit.id.as_str()));
        let lane = incoming
            .or_else(|| pending.iter().position(Option::is_none))
            .unwrap_or(pending.len());
        let mut lines = pending
            .iter()
            .enumerate()
            .filter_map(|(index, target)| {
                target.as_ref().map(|_| Segment {
                    from: (index, 0.),
                    to: (index, if index == lane { 0.5 } else { 1. }),
                    color: index,
                })
            })
            .collect::<Vec<_>>();
        if lane == pending.len() {
            pending.push(None);
        }
        pending[lane] = None;
        for parent in &commit.parents {
            let destination = pending
                .iter()
                .position(|slot| slot.as_ref() == Some(parent))
                .unwrap_or_else(|| {
                    let slot = pending
                        .iter()
                        .position(Option::is_none)
                        .unwrap_or(pending.len());
                    if slot == pending.len() {
                        pending.push(Some(parent.clone()));
                    } else {
                        pending[slot] = Some(parent.clone());
                    }
                    slot
                });
            lines.push(Segment {
                from: (lane, 0.5),
                to: (destination, 1.),
                color: destination,
            });
        }
        while pending.last().is_some_and(Option::is_none) {
            pending.pop();
        }
        rows.push(GraphRow {
            head: commit.id == head,
            commit,
            lane,
            lines,
        });
    }
    rows
}

const ROW_HEIGHT: f32 = 26.;
const LANE_WIDTH: f32 = 10.;

fn row(entry: &GraphRow, width: f32) -> AnyElement {
    let lines = entry
        .lines
        .iter()
        .map(|line| (line.from, line.to, line.color))
        .collect::<Vec<_>>();
    let lane = entry.lane;
    let head = entry.head;
    let colors = [
        theme::accent(),
        gpui::rgb(0x8ebba4),
        gpui::rgb(0xc1a5dd),
        gpui::rgb(0xd7ae7e),
    ];
    let graph = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at = |column: usize, y: f32| {
                point(
                    bounds.origin.x + px(6. + column as f32 * LANE_WIDTH),
                    bounds.origin.y + bounds.size.height * y,
                )
            };
            for (from, to, color) in &lines {
                let mut path = PathBuilder::stroke(px(1.3));
                path.move_to(at(from.0, from.1));
                if from.0 != to.0 {
                    path.line_to(at(to.0, 0.86));
                }
                path.line_to(at(to.0, to.1));
                if let Ok(path) = path.build() {
                    window.paint_path(path, colors[*color % colors.len()]);
                }
            }
            let center = at(lane, 0.5);
            let radius = px(if head { 3.6 } else { 2.8 });
            let diameter = radius * 2.;
            window.paint_quad(gpui::quad(
                Bounds::new(
                    point(center.x - radius, center.y - radius),
                    size(diameter, diameter),
                ),
                radius,
                colors[lane % colors.len()],
                px(0.),
                gpui::transparent_black(),
                gpui::BorderStyle::Solid,
            ));
        },
    )
    .w(px(width))
    .h_full()
    .flex_shrink_0();
    let title = if entry.commit.subject.is_empty() {
        crate::tr_src!("git", "无提交说明").to_string()
    } else {
        entry.commit.subject.clone()
    };
    let mut line = div()
        .h(px(ROW_HEIGHT))
        .w_full()
        .flex()
        .items_center()
        .px(px(7.))
        .gap_1()
        .hover(|style| style.bg(theme::row_hover_background()))
        .child(graph)
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.))
                .text_color(theme::text_primary())
                .child(title),
        );
    if !entry.commit.references.is_empty() {
        line = line.child(
            div()
                .max_w(gpui::relative(0.3))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .px(px(5.))
                .rounded(px(5.))
                .bg(theme::shell_active_background())
                .text_size(px(10.))
                .text_color(theme::accent())
                .child(entry.commit.references.clone()),
        );
    } else {
        line = line.child(
            div()
                .max_w(gpui::relative(0.24))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(10.))
                .text_color(theme::text_tertiary())
                .child(entry.commit.author.clone()),
        );
    }
    line.into_any_element()
}

pub(crate) fn render(history: &History, cx: &mut Context<RootView>) -> AnyElement {
    let header = div()
        .id("git-history-header")
        .flex()
        .items_center()
        .gap_2()
        .px(px(9.))
        .h(px(30.))
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme::divider())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(|root, _, _, cx| {
            root.git_workspace.history.collapsed = !root.git_workspace.history.collapsed;
            cx.notify();
        }))
        .child(icon_font::icon(
            if history.collapsed {
                "chevron-right"
            } else {
                "chevron-down"
            },
            11.,
            theme::icon_color(),
        ))
        .child(div().text_size(px(12.)).child(crate::tr_src!("git", "提交历史")));
    if history.collapsed {
        return header.into_any_element();
    }
    let body = match history.result.as_ref() {
        Some(Ok(rows)) if !rows.is_empty() => {
            let width = rows
                .iter()
                .map(|row| {
                    row.lines
                        .iter()
                        .map(|line| line.from.0.max(line.to.0))
                        .max()
                        .unwrap_or(row.lane)
                        .max(row.lane)
                })
                .max()
                .unwrap_or(0);
            let width = 12. + width as f32 * LANE_WIDTH;
            uniform_list(
                "git-history-rows",
                rows.len(),
                cx.processor(move |root, range: std::ops::Range<usize>, _, _| {
                    let Some(Ok(rows)) = &root.git_workspace.history.result else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|index| rows.get(index).map(|entry| row(entry, width)))
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .min_h(px(0.))
            .into_any_element()
        }
        result => {
            let text = match result {
                Some(Ok(_)) => crate::tr_src!("git", "暂无提交"),
                Some(Err(error)) => error.as_str(),
                None => crate::tr_src!("git", "正在读取提交历史…"),
            };
            div()
                .px(px(12.))
                .py(px(6.))
                .text_size(px(11.))
                .text_color(theme::text_secondary())
                .child(SharedString::from(text.to_owned()))
                .into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .h(gpui::relative(0.43))
        .min_h(px(75.))
        .overflow_hidden()
        .child(header)
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_draws_both_parents_and_joins_the_common_ancestor() {
        let commit = |id: &str, parents: &[&str]| Commit {
            id: id.into(),
            parents: parents.iter().map(|id| (*id).into()).collect(),
            references: String::new(),
            subject: String::new(),
            author: String::new(),
        };
        let rows = graph(
            vec![
                commit("merge", &["main", "side"]),
                commit("main", &["base"]),
                commit("side", &["base"]),
                commit("base", &[]),
            ],
            "merge",
        );
        assert!(rows[0].head);
        assert_eq!(rows[0].lines.len(), 2);
        assert_ne!(rows[1].lane, rows[2].lane);
        assert!(rows[2]
            .lines
            .iter()
            .any(|line| line.from == (rows[2].lane, 0.5) && line.to == (rows[3].lane, 1.)));
    }
}
