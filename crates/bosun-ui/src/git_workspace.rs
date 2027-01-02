use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use bosun_core::{location::GitDiff, Location};
use bosun_win::git_workspace::{self, Change, GitStatus};
use gpui::{
    div, px, uniform_list, AnyElement, AppContext, Context, Entity, FocusHandle,
    InteractiveElement, IntoElement, ParentElement, ScrollStrategy, SharedString,
    StatefulInteractiveElement, Styled, UniformListScrollHandle,
};
use serde_json::{json, Value};

use crate::{file_panel, git_history, icon_font, theme, RootView};
use file_panel::address_bar::Editor;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Source {
    path: PathBuf,
    preview: bool,
}

impl Source {
    pub(crate) fn for_location(location: &str) -> Option<Self> {
        match Location::parse(location).ok()? {
            Location::Fs(path) => Some(Self {
                path,
                preview: false,
            }),
            Location::Preview(path) => Some(Self {
                path,
                preview: true,
            }),
            Location::GitDiff(diff) => Some(Self {
                path: diff.root,
                preview: false,
            }),
            _ => None,
        }
    }
}

type ResultState = Result<Option<GitStatus>, String>;

enum Checked {
    SameRepository,
    Updated(ResultState),
}

struct Operation {
    root: PathBuf,
    message: Option<String>,
    receive: Receiver<Result<(), String>>,
}

pub(crate) struct Workspace {
    source: Option<Source>,
    source_since: Instant,
    resolved: Option<Source>,
    result: Option<ResultState>,
    running: Option<(Source, Receiver<Checked>)>,
    operation: Option<Operation>,
    operation_error: Option<String>,
    last_refresh: Option<Instant>,
    force_refresh: bool,
    collapsed: [bool; 2],
    scroll: UniformListScrollHandle,
    pub(crate) history: git_history::History,
    message: Entity<Editor>,
    message_focus: FocusHandle,
    message_root: Option<PathBuf>,
    drafts: BTreeMap<PathBuf, String>,
    _message_observer: gpui::Subscription,
}

impl Workspace {
    pub(crate) fn new(cx: &mut Context<RootView>) -> Self {
        let message_focus = cx.focus_handle();
        let message = cx.new(|_| Editor::text_field(message_focus.clone()));
        let observer = cx.observe(&message, |_, _, cx| cx.notify());
        Self {
            source: None,
            source_since: Instant::now(),
            resolved: None,
            result: None,
            running: None,
            operation: None,
            operation_error: None,
            last_refresh: None,
            force_refresh: false,
            collapsed: [false; 2],
            scroll: Default::default(),
            history: Default::default(),
            message,
            message_focus,
            message_root: None,
            drafts: BTreeMap::new(),
            _message_observer: observer,
        }
    }

    fn sync_message(&mut self, cx: &mut Context<RootView>) {
        let next = self.repository().map(|status| status.root.clone());
        if next == self.message_root {
            return;
        }
        if let Some(previous) = self.message_root.take() {
            if let Some(text) = self.message.read(cx).committed_search_text() {
                if !text.is_empty() {
                    self.drafts.insert(previous, text.to_owned());
                }
            }
        }
        let text = next
            .as_ref()
            .and_then(|root| self.drafts.remove(root))
            .unwrap_or_default();
        self.message.update(cx, |editor, cx| {
            editor.set_search_text(&text);
            cx.notify();
        });
        self.message_root = next;
    }
    pub(crate) fn busy(&self) -> bool {
        self.running.is_some() || self.operation.is_some() || self.history.busy()
    }

    fn repository(&self) -> Option<&GitStatus> {
        self.result.as_ref()?.as_ref().ok()?.as_ref()
    }

    pub(crate) fn poll(
        &mut self,
        source: Option<Source>,
        visible: bool,
        cx: &mut Context<RootView>,
    ) -> bool {
        let mut changed = self.source != source;
        if changed {
            self.source = source;
            self.source_since = Instant::now();
            if self.source.is_none() {
                self.resolved = None;
            }
        }
        if let Some((source, receiver)) = &self.running {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Checked::Updated(Err(crate::tr_src!("git", "Git 查询已中断").into())))
                }
            };
            if let Some(result) = result {
                if self.source.as_ref() == Some(source) {
                    self.resolved = Some(source.clone());
                    if let Checked::Updated(result) = result {
                        let old = self.repository().map(|status| &status.root);
                        let new = result
                            .as_ref()
                            .ok()
                            .and_then(Option::as_ref)
                            .map(|status| &status.root);
                        if old != new {
                            self.collapsed = [false; 2];
                            self.operation_error = None;
                            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
                        }
                        if self.result.as_ref() != Some(&result) {
                            self.result = Some(result);
                            changed = true;
                        }
                        self.last_refresh = Some(Instant::now());
                    }
                }
                self.running = None;
            }
        }
        if let Some(operation) = &self.operation {
            let result = match operation.receive.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(crate::tr_src!("git", "Git 操作已中断").into())),
            };
            if let Some(result) = result {
                if result.is_ok() {
                    if let Some(message) = &operation.message {
                        if self.message_root.as_ref() == Some(&operation.root)
                            && self.message.read(cx).committed_search_text()
                                == Some(message.as_str())
                        {
                            self.message.update(cx, |editor, cx| {
                                editor.set_search_text("");
                                cx.notify();
                            });
                        } else if self.drafts.get(&operation.root) == Some(message) {
                            self.drafts.remove(&operation.root);
                        }
                        self.history.refresh();
                    }
                }
                if self
                    .repository()
                    .is_some_and(|status| status.root == operation.root)
                {
                    self.operation_error = result.err();
                }
                self.force_refresh = true;
                self.operation = None;
                changed = true;
            }
        }
        if self.running.is_none() && self.operation.is_none() {
            if let Some(source) = self.source.clone() {
                let resolve_only = self.resolved.as_ref() != Some(&source) && !self.force_refresh;
                let due = self
                    .last_refresh
                    .is_none_or(|start| start.elapsed() >= Duration::from_secs(5));
                // Warm each stable location once. Periodic status polling is only
                // needed while the workspace is on screen.
                let settled = visible || self.source_since.elapsed() >= Duration::from_millis(400);
                if settled && (resolve_only || self.force_refresh || (visible && due)) {
                    let existing = self.repository().map(|status| status.root.clone());
                    let job = source.clone();
                    let (send, receive) = mpsc::channel();
                    self.force_refresh = false;
                    match std::thread::Builder::new()
                        .name("bosun-git-status".into())
                        .spawn(move || {
                            let result = match git_workspace::repository(&job.path, job.preview) {
                                Ok(Some(root))
                                    if resolve_only && Some(&root) == existing.as_ref() =>
                                {
                                    Checked::SameRepository
                                }
                                Ok(Some(root)) => {
                                    Checked::Updated(git_workspace::status(&root).map(Some))
                                }
                                Ok(None) => Checked::Updated(Ok(None)),
                                Err(error) => Checked::Updated(Err(error)),
                            };
                            let _ = send.send(result);
                        }) {
                        Ok(_) => self.running = Some((source, receive)),
                        Err(error) => {
                            self.resolved = Some(source);
                            self.last_refresh = Some(Instant::now());
                            self.result = Some(Err(crate::tr_src_args!("git", "无法启动 Git 查询：{error}", "无法启动 Git 查询：{error}", &[("error", &(error))])));
                        }
                    }
                    changed = true;
                }
            }
        }
        let history_source = self
            .source
            .as_ref()
            .and_then(|_| self.result.as_ref())
            .and_then(|state| state.as_ref().ok())
            .and_then(Option::as_ref);
        changed |= self.history.poll(history_source);
        self.sync_message(cx);
        changed
    }

    fn status_for(&self, source: &Option<Source>) -> Option<&ResultState> {
        source.as_ref()?;
        if self.resolved.as_ref() == source.as_ref() || self.repository().is_some() {
            self.result.as_ref()
        } else {
            None
        }
    }

    fn actionable(&self, source: Option<Source>, root: &std::path::Path) -> bool {
        source.is_some()
            && self.resolved == source
            && self.repository().is_some_and(|status| status.root == root)
    }

    fn stage(&mut self, diff: GitDiff) {
        let root = diff.root.clone();
        self.run_operation(root, None, move || git_workspace::toggle_stage(&diff));
    }

    fn run_operation(
        &mut self,
        root: PathBuf,
        message: Option<String>,
        run: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        if self.operation.is_some() {
            return;
        }
        self.operation_error = None;
        let (send, receive) = mpsc::channel();
        match std::thread::Builder::new()
            .name("bosun-git-operation".into())
            .spawn(move || {
                let _ = send.send(run());
            }) {
            Ok(_) => {
                self.operation = Some(Operation {
                    root,
                    message,
                    receive,
                })
            }
            Err(error) => self.operation_error = Some(crate::tr_src_args!("git", "无法启动 Git 操作：{error}", "无法启动 Git 操作：{error}", &[("error", &(error))])),
        }
    }

    fn can_commit(&self, cx: &Context<RootView>) -> bool {
        self.operation.is_none()
            && self
                .message
                .read(cx)
                .committed_search_text()
                .is_some_and(|text| !text.trim().is_empty())
            && self.repository().is_some_and(|status| {
                status.changes.iter().any(|change| change.index != '.')
                    && !status.changes.iter().any(|change| change.conflict)
            })
    }

    fn submit(&mut self, source: Option<Source>, cx: &mut Context<RootView>) {
        if !self.can_commit(cx) {
            return;
        }
        let Some(status) = self.repository() else {
            return;
        };
        if !self.actionable(source, &status.root) {
            return;
        }
        let root = status.root.clone();
        let message = self
            .message
            .read(cx)
            .committed_search_text()
            .unwrap_or("")
            .to_owned();
        let target = root.clone();
        let committed_message = message.clone();
        self.run_operation(root, Some(message), move || {
            git_workspace::commit(&target, &committed_message)
        });
        cx.notify();
    }

    pub(crate) fn message_key(
        &mut self,
        source: Option<Source>,
        key: &str,
        modifiers: gpui::Modifiers,
        typed: Option<&str>,
        window: &gpui::Window,
        cx: &mut Context<RootView>,
    ) -> bool {
        if source.is_none() || !self.message_focus.is_focused(window) {
            return false;
        }
        if key == "enter" && modifiers.control {
            self.submit(source, cx);
            return true;
        }
        if self.message.read(cx).has_composition() {
            return false;
        }
        self.message.update(cx, |editor, cx| {
            let handled = editor.search_key(key, modifiers, typed).unwrap_or(false);
            if handled {
                cx.notify();
            }
            handled
        })
    }

    pub(crate) fn probe(&self, source: Option<Source>) -> Value {
        match self.status_for(&source) {
            Some(Ok(Some(status))) => json!({
                "state": "repository",
                "root": status.root,
                "branch": status.branch,
                "changeCount": status.changes.len(),
                "staged": status.changes.iter().filter(|change| change.index != '.' && !change.conflict)
                    .map(|change| &change.path).collect::<Vec<_>>(),
                "unstaged": status.changes.iter().filter(|change| change.worktree != '.' || change.conflict)
                    .map(|change| &change.path).collect::<Vec<_>>(),
                "resolving": self.resolved != source,
                "collapsed": self.collapsed,
                "operationError": self.operation_error,
                "committing": self.operation.as_ref().is_some_and(|operation| operation.message.is_some()),
                "historyCount": self.history.count(),
            }),
            Some(Ok(None)) => json!({ "state": "notRepository" }),
            Some(Err(error)) => json!({ "state": "error", "error": error }),
            None if source.is_some() => json!({ "state": "loading" }),
            None => json!({ "state": "notRepository" }),
        }
    }
}

fn message(text: impl Into<SharedString>) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(9.))
        .text_size(px(12.))
        .text_color(theme::text_secondary())
        .child(text.into())
        .into_any_element()
}

pub(crate) fn render(root: &RootView, cx: &mut Context<RootView>) -> AnyElement {
    let source = root.git_source();
    let status = match root.git_workspace.status_for(&source) {
        Some(Ok(Some(status))) => status,
        Some(Err(error)) => return message(error.clone()),
        Some(Ok(None)) => return message(crate::tr_src!("git", "当前标签页不在 Git 仓库中")),
        None if source.is_none() => return message(crate::tr_src!("git", "当前标签页不在 Git 仓库中")),
        None => return message(crate::tr_src!("git", "正在读取 Git 工作区…")),
    };
    let branch = if status.branch == "(detached)" {
        crate::tr_src_args!("git", "分离 HEAD · {}", "分离 HEAD · {arg0}", &[("arg0", &(status.oid.chars().take(8).collect::<String>()))])
    } else if status.oid == "(initial)" {
        crate::tr_src_args!("git", "{} · 尚无提交", "{arg0} · 尚无提交", &[("arg0", &(status.branch))])
    } else {
        status.branch.clone()
    };
    let path = status.root.to_string_lossy().into_owned();
    let name = status
        .root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());
    let branch_row = div()
        .flex()
        .items_center()
        .gap_2()
        .child(icon_font::icon("git-branch", 15., theme::accent()))
        .child(
            div()
                .min_w(px(0.))
                .text_ellipsis()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_color(theme::text_primary())
                .child(branch),
        );
    let refresh = div()
        .id("git-refresh")
        .w(px(26.))
        .h(px(26.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .tooltip(file_panel::toolbar_tip(crate::tr_src!("git", "刷新 Git 工作区")))
        .on_click(cx.listener(|root, _, _, cx| {
            root.git_workspace.force_refresh = true;
            let source = root.git_source();
            root.git_workspace.history.refresh();
            root.git_workspace.poll(source, true, cx);
            cx.notify();
        }))
        .child(icon_font::icon("refresh", 14., theme::icon_color()));
    let mut summary = div()
        .flex()
        .flex_col()
        .gap_1()
        .px(px(12.))
        .py(px(8.))
        .border_b_1()
        .border_color(theme::divider())
        .text_size(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(name),
                )
                .child(refresh),
        )
        .child(
            div()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(theme::text_tertiary())
                .child(path),
        )
        .child(branch_row);
    if let Some(upstream) = &status.upstream {
        let mut tracking = upstream.clone();
        if let Some((ahead, behind)) = status.divergence {
            tracking.push_str(&format!("  ↑{ahead} ↓{behind}"));
        }
        summary = summary.child(div().text_color(theme::text_secondary()).child(tracking));
    }
    summary = summary.child(commit_form(root, cx));
    if let Some(error) = &root.git_workspace.operation_error {
        summary = summary.child(div().text_color(theme::danger()).child(error.clone()));
    }
    let body = if status.changes.is_empty() {
        message(crate::tr_src!("git", "工作区干净"))
    } else {
        let mut rows = Vec::new();
        for staged in [true, false] {
            let items = status
                .changes
                .iter()
                .enumerate()
                .filter(|(_, change)| {
                    if staged {
                        change.index != '.' && !change.conflict
                    } else {
                        change.worktree != '.' || change.conflict
                    }
                })
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            let collapsed = root.git_workspace.collapsed[usize::from(!staged)];
            rows.push(Row::Header {
                staged,
                count: items.len(),
                collapsed,
            });
            if !collapsed {
                rows.extend(items.into_iter().map(|index| Row::Change { index, staged }));
            }
        }
        let count = rows.len();
        uniform_list(
            "git-changes",
            count,
            cx.processor(move |root, range: std::ops::Range<usize>, _, cx| {
                let Some(status) = root.git_workspace.repository() else {
                    return Vec::new();
                };
                let can_stage = root.git_workspace.operation.is_none();
                range
                    .filter_map(|index| match rows.get(index)? {
                        Row::Header {
                            staged,
                            count,
                            collapsed,
                        } => Some(group_header(*staged, *count, *collapsed, cx)),
                        Row::Change { index, staged } => status
                            .changes
                            .get(*index)
                            .map(|change| change_row(change, &status.root, *staged, can_stage, cx)),
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&root.git_workspace.scroll)
        .flex_1()
        .min_h(px(0.))
        .into_any_element()
    };
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .child(summary)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(body),
        )
        .child(git_history::render(&root.git_workspace.history, cx))
        .into_any_element()
}

fn commit_form(root: &RootView, cx: &mut Context<RootView>) -> AnyElement {
    let workspace = &root.git_workspace;
    let enabled = workspace.can_commit(cx);
    let focus_on_click = workspace.message_focus.clone();
    let empty = workspace.message.read(cx).committed_search_text() == Some("");
    let committing = workspace
        .operation
        .as_ref()
        .is_some_and(|operation| operation.message.is_some());
    let input = div()
        .id("git-commit-message")
        .relative()
        .h(px(30.))
        .mt(px(3.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::input_border())
        .bg(theme::settings_card())
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            window.focus(&focus_on_click, cx)
        })
        .on_key_down(
            cx.listener(move |root, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let source = root.git_source();
                if root
                    .git_workspace
                    .message_key(source, &key.key, key.modifiers, None, window, cx)
                {
                    cx.stop_propagation();
                }
            }),
        )
        .children(empty.then(|| {
            div()
                .absolute()
                .left(px(8.))
                .text_color(theme::text_tertiary())
                .child(crate::tr_src!("git", "提交说明 (Ctrl+Enter)"))
        }))
        .child(workspace.message.clone());
    let mut button = div()
        .id("git-commit")
        .h(px(27.))
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .rounded(px(4.))
        .bg(theme::shell_active_background())
        .text_color(if enabled {
            theme::accent()
        } else {
            theme::text_tertiary()
        })
        .child(icon_font::icon(
            "check",
            13.,
            if enabled {
                theme::accent()
            } else {
                theme::icon_disabled_color()
            },
        ))
        .child(if committing {
            crate::tr_src!("git", "正在提交…")
        } else {
            crate::tr_src!("git", "提交已暂存变更")
        });
    if enabled {
        button = button
            .cursor_pointer()
            .hover(|style| style.bg(theme::row_hover_background()))
            .on_click(cx.listener(|root, _, _, cx| {
                let source = root.git_source();
                root.git_workspace.submit(source, cx);
            }));
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(input)
        .child(button)
        .into_any_element()
}

enum Row {
    Header {
        staged: bool,
        count: usize,
        collapsed: bool,
    },
    Change {
        index: usize,
        staged: bool,
    },
}

fn group_header(
    staged: bool,
    count: usize,
    collapsed: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    div()
        .id(if staged { "git-staged" } else { "git-unstaged" })
        .h(px(30.))
        .w_full()
        .px(px(9.))
        .flex()
        .items_center()
        .gap_2()
        .border_b_1()
        .border_color(theme::divider())
        .cursor_pointer()
        .hover(|style| style.bg(theme::row_hover_background()))
        .on_click(cx.listener(move |root, _, _, cx| {
            let group = usize::from(!staged);
            root.git_workspace.collapsed[group] = !root.git_workspace.collapsed[group];
            cx.notify();
        }))
        .child(icon_font::icon(
            if collapsed {
                "chevron-right"
            } else {
                "chevron-down"
            },
            11.,
            theme::icon_color(),
        ))
        .child(div().flex_1().text_size(px(12.)).child(if staged {
            crate::tr_src!("git", "已暂存")
        } else {
            crate::tr_src!("git", "未暂存")
        }))
        .child(
            div()
                .rounded_full()
                .px(px(6.))
                .text_size(px(11.))
                .bg(theme::shell_active_background())
                .text_color(theme::accent())
                .child(count.to_string()),
        )
        .into_any_element()
}

fn change_row(
    change: &Change,
    repo: &std::path::Path,
    staged: bool,
    can_stage: bool,
    cx: &mut Context<RootView>,
) -> AnyElement {
    let code = if staged {
        change.index
    } else {
        change.worktree
    };
    let diff = GitDiff {
        root: repo.to_path_buf(),
        path: change.path.clone(),
        previous_path: if matches!(code, 'R' | 'C') {
            change.previous_path.clone()
        } else {
            None
        },
        staged,
    };
    let mut operation = diff.clone();
    if code == 'C' {
        operation.previous_path = None;
    }
    let status = if change.conflict {
        crate::tr_src!("git", "冲突")
    } else {
        match code {
            '?' => crate::tr_src!("git", "未跟踪"),
            'A' => crate::tr_src!("git", "新增"),
            'D' => crate::tr_src!("git", "删除"),
            'R' => crate::tr_src!("git", "重命名"),
            'C' => crate::tr_src!("git", "复制"),
            'T' => crate::tr_src!("git", "类型变更"),
            _ => crate::tr_src!("git", "修改"),
        }
    };
    let directory = change
        .path
        .rsplit_once('/')
        .map_or("", |(directory, _)| directory);
    let file = diff.file_name().to_owned();
    let action = if staged { crate::tr_src!("git", "取消暂存") } else { crate::tr_src!("git", "暂存") };
    let mut button = div()
        .id("index-action")
        .w(px(24.))
        .h(px(23.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .tooltip(file_panel::toolbar_tip(action))
        .child(icon_font::icon(
            if staged { "min" } else { "add" },
            13.,
            if can_stage {
                theme::icon_color()
            } else {
                theme::icon_disabled_color()
            },
        ));
    if can_stage {
        button = button
            .cursor_pointer()
            .hover(|style| style.bg(theme::shell_active_background()))
            .on_click(cx.listener(move |root, _, _, cx| {
                cx.stop_propagation();
                if root
                    .git_workspace
                    .actionable(root.git_source(), &operation.root)
                {
                    root.git_workspace.stage(operation.clone());
                    cx.notify();
                }
            }));
    }
    let mut row = div()
        .id(SharedString::from(format!(
            "git-{}:{}",
            staged, change.path
        )))
        .h(px(30.))
        .w_full()
        .px(px(8.))
        .pl(px(15.))
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(4.))
        .hover(|style| style.bg(theme::row_hover_background()));
    row = row
        .cursor_pointer()
        .on_click(cx.listener(move |root, _, window, cx| {
            if root.git_workspace.actionable(root.git_source(), &diff.root) {
                root.open_viewer(Location::GitDiff(diff.clone()), cx);
                root.focus_active_list(window, cx);
            }
        }));
    row.child(icon_font::icon("document", 14., theme::text_secondary()))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap_1()
                .overflow_hidden()
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(gpui::relative(0.8))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .child(file),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(10.))
                        .text_color(theme::text_tertiary())
                        .child(directory.to_owned()),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(10.))
                .text_color(if change.conflict {
                    theme::danger()
                } else {
                    theme::text_secondary()
                })
                .child(status),
        )
        .child(button)
        .into_any_element()
}
