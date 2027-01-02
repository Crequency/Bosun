use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use bosun_core::Location;
use bosun_win::{
    batch_rename::{self, Row, Rules, Source},
    file_ops::{self, OpResult},
};
use gpui::AppContext;
use gpui::{
    App, Context, Entity, FocusHandle, Subscription, Task, UniformListScrollHandle, Window,
};

use crate::{file_panel::address_bar::Editor, RootView};

mod completion;
mod view;

static NEXT_DRAFT: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Page {
    paths: Arc<[String]>,
    sources: Arc<[Source]>,
    excluded: HashSet<PathBuf>,
    search: Entity<Editor>,
    replacement: Entity<Editor>,
    find_focus: FocusHandle,
    replace_focus: FocusHandle,
    rules: Rules,
    recursive: bool,
    changed_only: bool,
    rules_open: bool,
    tokens_open: bool,
    viewport: (f32, f32),
    seed: u64,
    rows: Vec<Row>,
    visible: Vec<usize>,
    selected: usize,
    ready: usize,
    conflicts: usize,
    scroll: UniformListScrollHandle,
    task: Option<Task<()>>,
    loading: bool,
    planning: bool,
    error: Option<String>,
    pattern_error: Option<String>,
    captures: Option<(String, Vec<Option<String>>)>,
    completion: completion::Completion,
    committed_inputs: (Option<String>, Option<String>),
    result: Option<(bool, String)>,
    pub(crate) pending: Option<u64>,
    _inputs: [Subscription; 2],
}

impl RootView {
    fn active_batch_page(&self) -> Option<Entity<Page>> {
        let Location::BatchRename(id) = Location::parse(self.active_panel().location()).ok()?
        else {
            return None;
        };
        self.batch_renames.get(&id).cloned()
    }

    pub fn batch_rename_probe(&self, window: &Window, cx: &App) -> serde_json::Value {
        let Some(page) = self.active_batch_page() else {
            return serde_json::Value::Null;
        };
        let page = page.read(cx);
        let field = page.focused_field(window);
        let suggestions = field
            .and_then(|field| page.suggestions(field, cx))
            .map(|(_, items)| items.into_iter().map(|item| item.text).collect::<Vec<_>>());
        serde_json::json!({
            "loaded": !page.loading, "planning": page.planning, "canApply": page.can_apply(),
            "entries": page.rows.len(), "ready": page.ready, "conflicts": page.conflicts,
            "error": page.error, "pending": page.pending, "result": page.result,
            "layout": if page.wide() { "two-column" } else { "stacked" },
            "rulesOpen": page.rules_open, "filterChanges": page.changed_only,
            "selected": page.selected_count(), "visible": page.visible.len(),
            "patternError": page.pattern_error,
            "rules": {
                "regex": page.rules.regex, "all": page.rules.all,
                "sensitive": page.rules.sensitive,
                "scope": match page.rules.scope {
                    bosun_win::batch_rename::Scope::Full => "full",
                    bosun_win::batch_rename::Scope::Stem => "stem",
                    bosun_win::batch_rename::Scope::Extension => "extension",
                },
                "case": match page.rules.case {
                    bosun_win::batch_rename::Case::Original => "original",
                    bosun_win::batch_rename::Case::Lower => "lower",
                    bosun_win::batch_rename::Case::Upper => "upper",
                    bosun_win::batch_rename::Case::Sentence => "sentence",
                    bosun_win::batch_rename::Case::Words => "words",
                },
                "files": page.rules.files, "folders": page.rules.folders,
                "recursive": page.recursive, "tokensOpen": page.tokens_open,
            },
            "find": page.search.read(cx).committed_search_text(),
            "replacement": page.replacement.read(cx).committed_search_text(),
            "focusedField": field.map(|field| match field {
                completion::Field::Find => "find",
                completion::Field::Replace => "replace",
            }),
            "suggestions": suggestions, "suggestionIndex": page.completion.selected,
            "rows": page.rows.iter().take(8).map(|row| serde_json::json!({
                "original": row.original, "renamed": row.renamed,
                "matches": row.matches.iter().filter_map(|region| row.original.get(region.clone())).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn probe_batch_key(
        &mut self,
        key: &str,
        mods: gpui::Modifiers,
        typed: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.active_batch_page().is_some_and(|page| {
            page.update(cx, |page, cx| page.field_key(key, mods, typed, window, cx))
        })
    }

    pub fn open_batch_rename(
        &mut self,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if paths.len() < 2 {
            return Err(crate::tr_src!("batchRename", "请至少选择两个文件或文件夹").into());
        }
        let id = NEXT_DRAFT.fetch_add(1, Ordering::Relaxed);
        self.open_location_tab(&Location::BatchRename(id).to_uri(), false, cx)?;
        let page = cx.new(|cx| Page::new(paths, cx));
        let focus = page.read(cx).find_focus.clone();
        self.batch_renames.insert(id, page);
        window.focus(&focus, cx);
        cx.notify();
        Ok(())
    }
}

impl RootView {
    /// 调试入口：直接写入查找/替换文本，绕开 IME 通道（自动化验收用）。
    pub fn probe_batch_inputs(
        &mut self,
        find: Option<&str>,
        replace: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.active_batch_page() else {
            return Err(crate::tr_src!("batchRename", "当前不是批量重命名页面").into());
        };
        page.update(cx, |page, cx| {
            if let Some(find) = find {
                page.search.update(cx, |editor, cx| {
                    editor.set_search_text(find);
                    cx.notify();
                });
            }
            if let Some(replace) = replace {
                page.replacement.update(cx, |editor, cx| {
                    editor.set_search_text(replace);
                    cx.notify();
                });
            }
            page.input_changed(cx);
        });
        Ok(serde_json::json!({ "ok": true }))
    }

    /// 调试入口：设置规则区展开状态（窄分栏折叠验收用）。
    pub fn probe_batch_rules(
        &mut self,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.active_batch_page() else {
            return Err(crate::tr_src!("batchRename", "当前不是批量重命名页面").into());
        };
        page.update(cx, |page, cx| {
            page.rules_open = open;
            cx.notify();
        });
        Ok(serde_json::json!({ "open": open }))
    }

    /// 调试入口：设置匹配选项（自动化验收用）。
    pub fn probe_batch_options(
        &mut self,
        regex: Option<bool>,
        all: Option<bool>,
        sensitive: Option<bool>,
        scope: Option<&str>,
        case: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.active_batch_page() else {
            return Err(crate::tr_src!("batchRename", "当前不是批量重命名页面").into());
        };
        let scope = scope
            .map(|scope| match scope {
                "full" => Ok(batch_rename::Scope::Full),
                "stem" => Ok(batch_rename::Scope::Stem),
                "extension" => Ok(batch_rename::Scope::Extension),
                other => Err(crate::tr_src_args!("batchRename", "未知范围：{other}", "未知范围：{other}", &[("other", &(other))])),
            })
            .transpose()?;
        let case = case
            .map(|case| match case {
                "original" => Ok(batch_rename::Case::Original),
                "lower" => Ok(batch_rename::Case::Lower),
                "upper" => Ok(batch_rename::Case::Upper),
                "sentence" => Ok(batch_rename::Case::Sentence),
                "words" => Ok(batch_rename::Case::Words),
                other => Err(crate::tr_src_args!("batchRename", "未知文本格式：{other}", "未知文本格式：{other}", &[("other", &(other))])),
            })
            .transpose()?;
        page.update(cx, |page, cx| {
            if let Some(regex) = regex {
                page.rules.regex = regex;
            }
            if let Some(all) = all {
                page.rules.all = all;
            }
            if let Some(sensitive) = sensitive {
                page.rules.sensitive = sensitive;
            }
            if let Some(scope) = scope {
                page.rules.scope = scope;
            }
            if let Some(case) = case {
                page.rules.case = case;
            }
            if !page.rules.regex {
                page.completion = Default::default();
            }
            page.plan(cx);
            cx.notify();
        });
        Ok(serde_json::json!({ "ok": true }))
    }

    /// 调试入口：走与页脚按钮相同的 apply 路径。
    pub fn probe_batch_apply(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let Some(page) = self.active_batch_page() else {
            return Err(crate::tr_src!("batchRename", "当前不是批量重命名页面").into());
        };
        let can_apply = page.read(cx).can_apply();
        if can_apply {
            page.update(cx, |page, cx| page.apply(cx));
        }
        Ok(serde_json::json!({ "canApply": can_apply }))
    }
}

impl Page {
    pub(crate) fn resize(page: &Entity<Self>, width: f32, height: f32, cx: &mut App) {
        let next = (width.round(), height.round());
        if page.read(cx).viewport != next {
            page.update(cx, |page, cx| {
                page.viewport = next;
                cx.notify();
            });
        }
    }

    fn wide(&self) -> bool {
        self.viewport.0 >= 700.
    }

    fn selected_count(&self) -> usize {
        self.selected
    }

    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.rows.is_empty() || self.pending.is_some() || self.result.is_some() {
            return;
        }
        if self.selected_count() == self.rows.len() {
            self.excluded
                .extend(self.rows.iter().map(|row| row.path.clone()));
            self.selected = 0;
        } else {
            for row in &self.rows {
                self.excluded.remove(&row.path);
            }
            self.selected = self.rows.len();
        }
        self.plan(cx);
    }

    fn tab_focus(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.find_focus.is_focused(window) {
            window.focus(&self.replace_focus, cx);
        } else if self.replace_focus.is_focused(window) {
            window.focus(&self.find_focus, cx);
        } else {
            return false;
        }
        true
    }
    fn new(paths: Vec<String>, cx: &mut Context<Self>) -> Self {
        let find_focus = cx.focus_handle();
        let replace_focus = cx.focus_handle();
        let search = cx.new(|_| Editor::text_field(find_focus.clone()));
        let replacement = cx.new(|_| Editor::text_field(replace_focus.clone()));
        let inputs = [
            cx.observe(&search, |page, _, cx| page.input_changed(cx)),
            cx.observe(&replacement, |page, _, cx| page.input_changed(cx)),
        ];
        let mut page = Self {
            paths: paths.into(),
            sources: Arc::from([]),
            excluded: HashSet::new(),
            search,
            replacement,
            find_focus,
            replace_focus,
            rules: Rules::default(),
            recursive: false,
            changed_only: false,
            rules_open: true,
            tokens_open: false,
            viewport: (0., 0.),
            seed: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64,
            rows: Vec::new(),
            visible: Vec::new(),
            selected: 0,
            ready: 0,
            conflicts: 0,
            scroll: UniformListScrollHandle::new(),
            task: None,
            loading: false,
            planning: false,
            error: None,
            pattern_error: None,
            captures: None,
            completion: Default::default(),
            committed_inputs: (Some(String::new()), Some(String::new())),
            result: None,
            pending: None,
            _inputs: inputs,
        };
        page.scan(cx);
        page
    }

    fn input_changed(&mut self, cx: &mut Context<Self>) {
        self.completion.selected = 0;
        let inputs = (
            self.search
                .read(cx)
                .committed_search_text()
                .map(str::to_owned),
            self.replacement
                .read(cx)
                .committed_search_text()
                .map(str::to_owned),
        );
        if inputs != self.committed_inputs {
            self.committed_inputs = inputs;
            self.plan(cx);
        }
        cx.notify();
    }

    fn update_rows(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        self.selected = self
            .rows
            .iter()
            .filter(|row| !self.excluded.contains(&row.path))
            .count();
        self.ready = self
            .rows
            .iter()
            .filter(|row| row.renamed.is_some() && row.error.is_none())
            .count();
        self.conflicts = self.rows.iter().filter(|row| row.error.is_some()).count();
        self.update_visibility();
    }

    fn update_visibility(&mut self) {
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| !self.changed_only || row.renamed.is_some() || row.error.is_some())
            .map(|(index, _)| index)
            .collect();
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.pattern_error = None;
        self.loading = true;
        self.planning = false;
        let paths = self.paths.clone();
        let recursive = self.recursive;
        self.task = Some(cx.spawn(async move |page, cx| {
            let result = cx
                .background_spawn(async move { batch_rename::scan(&paths, recursive) })
                .await;
            let _ = page.update(cx, |page, cx| {
                page.loading = false;
                match result {
                    Ok(sources) => {
                        page.sources = sources.into();
                        page.plan(cx);
                    }
                    Err(error) => {
                        page.sources = Arc::from([]);
                        page.update_rows(Vec::new());
                        page.error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn plan(&mut self, cx: &mut Context<Self>) {
        if self.loading
            || self.pending.is_some()
            || self.result.is_some()
            || self.sources.is_empty()
        {
            return;
        }
        let (Some(search), Some(replacement)) = (
            self.search.read(cx).committed_search_text(),
            self.replacement.read(cx).committed_search_text(),
        ) else {
            self.task = None;
            self.planning = true;
            cx.notify();
            return;
        };
        let (search, replacement) = (search.to_owned(), replacement.to_owned());
        let pattern = search.clone();
        let sources = self.sources.clone();
        let rules = self.rules.clone();
        let excluded = self.excluded.clone();
        let seed = self.seed;
        self.planning = true;
        self.error = None;
        self.pattern_error = None;
        self.task = Some(cx.spawn(async move |page, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let result = cx
                .background_spawn(async move {
                    batch_rename::preview(&sources, &search, &replacement, &rules, seed, &excluded)
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                page.planning = false;
                match result {
                    Ok(preview) => {
                        page.captures = Some((pattern, preview.capture_names));
                        page.update_rows(preview.rows);
                    }
                    Err(error) => {
                        page.pattern_error = Some(error);
                        page.captures = None;
                        page.update_rows(page.sources.iter().map(Row::from).collect());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn can_apply(&self) -> bool {
        self.ready > 0
            && self.conflicts == 0
            && self.error.is_none()
            && self.pattern_error.is_none()
            && !self.loading
            && !self.planning
            && self.pending.is_none()
            && self.result.is_none()
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if !self.can_apply() {
            return;
        }
        match file_ops::submit_batch_rename(
            self.rows.iter().filter_map(Row::change).collect(),
            true,
        ) {
            Ok(id) => self.pending = Some(id),
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    pub(crate) fn complete(&mut self, results: &[OpResult], cx: &mut Context<Self>) {
        let Some(result) = results
            .iter()
            .find(|result| Some(result.op_id) == self.pending)
        else {
            return;
        };
        self.pending = None;
        let message = if result.ok {
            crate::tr_src_args!("batchRename", "已重命名 {} 项。可用 Ctrl+Z 撤销这一批。", "已重命名 {arg0} 项。可用 Ctrl+Z 撤销这一批。", &[("arg0", &(result.completed))])
        } else {
            result
                .error
                .clone()
                .unwrap_or_else(|| crate::tr_src!("batchRename", "批量重命名未完成").into())
        };
        self.result = Some((result.ok, message));
        cx.notify();
    }

    fn toggle_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.result.is_some() {
            return;
        }
        if let Some(row) = self.rows.get(index) {
            if self.excluded.remove(&row.path) {
                self.selected += 1;
            } else {
                self.excluded.insert(row.path.clone());
                self.selected = self.selected.saturating_sub(1);
            }
            self.plan(cx);
        }
    }
}
