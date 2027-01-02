//! 环境变量编辑器（PowerToys Environment Variables 的 Bosun 内化版）。
//!
//! 组织方式照 PowerToys：用户变量 / 系统变量分开展示，变量值按注册表原始内容读取
//! （不展开 %VAR%），PATH 一类列表变量在行里按条目摘要。入口在左侧栏快速访问底部
//! 的固定 expander；编辑器本身是一个虚拟页签（env:），不写 session 草稿。
//!
//! 直接写 HKCU/HKLM 的 Environment 键，而不是 Environment API：后者每次修改会等
//! 1 秒的 WM_SETTINGCHANGE 通知；注册表写入后由 bosun-win 统一广播一次。
//! 系统变量需要管理员权限；标准用户下仍可读取，但编辑控件会被禁用。

use bosun_win::env_vars::{self, Scope, Variable};
use gpui::{
    div, prelude::*, px, AppContext, Context, FocusHandle, FontWeight, KeyDownEvent, MouseButton,
    Render, Subscription, Task, WeakEntity, Window,
};

use crate::backdrop::Backdrop;
use crate::root::RootView;

use crate::file_panel::address_bar::Editor;
use crate::icon_font::{icon, text_icon};
use crate::{file_panel::toolbar_tip, theme};

const EDITOR_WIDTH: f32 = 350.;

pub(crate) struct Page {
    root: WeakEntity<RootView>,
    scope: Scope,
    variables: Vec<Variable>,
    loading: bool,
    error: Option<String>,
    notice: Option<(bool, String)>,
    elevated: bool,
    /// 正在编辑的原变量名；None 表示新建或未选中。
    selected: Option<String>,
    new_mode: bool,
    name: gpui::Entity<Editor>,
    value: gpui::Entity<Editor>,
    name_focus: FocusHandle,
    value_focus: FocusHandle,
    focus: FocusHandle,
    pub(crate) confirm: Option<String>,
    viewport: (f32, f32),
    load_id: u64,
    task: Option<Task<()>>,
    _inputs: [Subscription; 2],
    list_editor: Option<ListEditor>,
}

/// PATH 一类列表变量的专用编辑页草稿。
struct ListEditor {
    name: String,
    original: Vec<String>,
    items: Vec<String>,
    editing: Option<usize>,
    entry: gpui::Entity<Editor>,
    entry_focus: FocusHandle,
    error: Option<String>,
}

impl ListEditor {
    fn dirty(&self) -> bool {
        self.items != self.original
    }
}

fn parse_list_value(value: &str) -> Vec<String> {
    value
        .split(';')
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

trait ScopeExt {
    fn label(self) -> &'static str;
    fn key(self) -> &'static str;
    fn glyph(self) -> &'static str;
}

impl ScopeExt for Scope {
    fn label(self) -> &'static str {
        match self {
            Scope::User => crate::tr_src!("envVars", "用户变量"),
            Scope::System => crate::tr_src!("envVars", "系统变量"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::System => "system",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Scope::User => "settings",
            Scope::System => "shield",
        }
    }
}

impl Page {
    pub(crate) fn new(scope: Scope, root: WeakEntity<RootView>, cx: &mut Context<Self>) -> Self {
        let name_focus = cx.focus_handle();
        let value_focus = cx.focus_handle();
        let focus = cx.focus_handle();
        let name = cx.new(|_| Editor::text_field(name_focus.clone()));
        let value = cx.new(|_| Editor::text_field(value_focus.clone()));
        let inputs = [
            cx.observe(&name, |page, _, cx| page.draft_changed(cx)),
            cx.observe(&value, |page, _, cx| page.draft_changed(cx)),
        ];
        let mut page = Self {
            root,
            scope,
            variables: Vec::new(),
            loading: true,
            error: None,
            notice: None,
            elevated: env_vars::is_elevated(),
            selected: None,
            new_mode: false,
            name,
            value,
            name_focus,
            value_focus,
            focus,
            confirm: None,
            viewport: (900., 600.),
            load_id: 0,
            task: None,
            _inputs: inputs,
            list_editor: None,
        };
        page.reload(true, cx);
        page
    }

    pub(crate) fn resize(page: &gpui::Entity<Self>, width: f32, height: f32, cx: &mut gpui::App) {
        let next = (width.round(), height.round());
        if page.read(cx).viewport != next {
            page.update(cx, |page, cx| {
                page.viewport = next;
                cx.notify();
            });
        }
    }

    pub(crate) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scope == scope && !self.loading {
            return;
        }
        self.scope = scope;
        self.selected = None;
        self.new_mode = false;
        self.confirm = None;
        self.list_editor = None;
        self.clear_draft(cx);
        self.reload(true, cx);
    }

    fn wide(&self) -> bool {
        self.viewport.0 >= 760.
    }

    fn editable(&self) -> bool {
        self.scope == Scope::User || self.elevated
    }

    fn clear_draft(&mut self, cx: &mut Context<Self>) {
        self.name.update(cx, |editor, cx| {
            editor.set_search_text("");
            cx.notify();
        });
        self.value.update(cx, |editor, cx| {
            editor.set_search_text("");
            cx.notify();
        });
    }

    fn reload(&mut self, reset_form: bool, cx: &mut Context<Self>) {
        if reset_form {
            self.selected = None;
            self.new_mode = false;
            self.clear_draft(cx);
        }
        self.load_id += 1;
        let token = self.load_id;
        let scope = self.scope;
        self.loading = true;
        self.error = None;
        self.notice = None;
        cx.notify();
        self.task = Some(cx.spawn(async move |page, cx| {
            let result = cx
                .background_spawn(async move { env_vars::list(scope) })
                .await;
            let _ = page.update(cx, |page, cx| {
                if page.load_id != token {
                    return;
                }
                page.loading = false;
                match result {
                    Ok(variables) => {
                        page.variables = variables;
                        page.error = None;
                    }
                    Err(error) => {
                        page.variables.clear();
                        page.error = Some(error);
                    }
                }
                page.reconcile(cx);
                cx.notify();
            });
        }));
    }

    fn reload_current(&mut self, cx: &mut Context<Self>) {
        self.reload(false, cx);
    }

    fn reconcile(&mut self, cx: &mut Context<Self>) {
        if let Some(name) = &self.selected {
            if !self
                .variables
                .iter()
                .any(|v| v.name.eq_ignore_ascii_case(name))
            {
                self.selected = None;
                self.new_mode = false;
                self.list_editor = None;
                self.clear_draft(cx);
            }
        }
    }

    fn draft_changed(&mut self, cx: &mut Context<Self>) {
        // 输入后旧的"已保存/失败"提示不再适用。
        self.notice = None;
        cx.notify();
    }

    fn draft(&self, cx: &gpui::App) -> (String, String, bool) {
        let name = self
            .name
            .read(cx)
            .committed_search_text()
            .unwrap_or_default()
            .to_owned();
        let value = self
            .value
            .read(cx)
            .committed_search_text()
            .unwrap_or_default()
            .to_owned();
        let composing =
            self.name.read(cx).has_composition() || self.value.read(cx).has_composition();
        (name, value, composing)
    }

    fn duplicate(&self, name: &str) -> bool {
        self.variables.iter().any(|variable| {
            variable.name.eq_ignore_ascii_case(name)
                && !self
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected.eq_ignore_ascii_case(&variable.name))
        })
    }

    fn draft_error(&self, cx: &gpui::App) -> Option<String> {
        let (name, value, composing) = self.draft(cx);
        if composing {
            return None;
        }
        if !self.new_mode && self.selected.is_none() {
            return None;
        }
        if name.is_empty() && value.is_empty() && self.new_mode {
            return None;
        }
        if let Err(error) = env_vars::validate(&name, &value) {
            return Some(error);
        }
        if self.duplicate(&name) {
            return Some(crate::tr_src!("envVars", "同一作用域里已存在同名变量").into());
        }
        if !self.editable() {
            return Some(crate::tr_src!("envVars", "系统变量需要以管理员身份运行 Bosun").into());
        }
        None
    }

    fn can_save(&self, cx: &gpui::App) -> bool {
        let (name, _, composing) = self.draft(cx);
        (self.new_mode || self.selected.is_some())
            && !name.is_empty()
            && !composing
            && !self.loading
            && self.draft_error(cx).is_none()
    }

    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            self.notice = Some((false, crate::tr_src!("envVars", "系统变量需要以管理员身份运行 Bosun").into()));
            cx.notify();
            return;
        }
        self.selected = None;
        self.new_mode = true;
        self.confirm = None;
        self.list_editor = None;
        self.clear_draft(cx);
        window.focus(&self.name_focus, cx);
        cx.notify();
    }

    fn edit_variable(
        &mut self,
        name: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(name.clone());
        self.new_mode = false;
        self.confirm = None;
        self.notice = None;
        let name_editor = self.name.clone();
        let value_editor = self.value.clone();
        name_editor.update(cx, |editor, cx| {
            editor.set_search_text_start(&name);
            cx.notify();
        });
        value_editor.update(cx, |editor, cx| {
            editor.set_search_text_start(&value);
            cx.notify();
        });
        window.focus(&self.value_focus, cx);
        cx.notify();
    }

    fn edit_or_open_variable(
        &mut self,
        name: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if env_vars::is_list_variable(&name) {
            self.open_list_editor(name, value, window, cx);
        } else {
            self.edit_variable(name, value, window, cx);
        }
    }

    fn open_list_editor(
        &mut self,
        name: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = parse_list_value(&value);
        let focus = cx.focus_handle();
        let entry = cx.new(|_| Editor::text_field(focus.clone()));
        // 返回普通编辑面板时这里必须已有名称与原始值，否则会出现“选中了变量
        // 但值是空的”的假草稿。
        self.name.update(cx, |editor, cx| {
            editor.set_search_text_start(&name);
            cx.notify();
        });
        self.value.update(cx, |editor, cx| {
            editor.set_search_text_start(&value);
            cx.notify();
        });
        self.selected = Some(name.clone());
        self.new_mode = false;
        self.confirm = None;
        self.notice = None;
        self.list_editor = Some(ListEditor {
            name,
            original: items.clone(),
            items,
            editing: None,
            entry,
            entry_focus: focus.clone(),
            error: None,
        });
        if self.editable() {
            window.focus(&focus, cx);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn close_list_editor(&mut self, cx: &mut Context<Self>) {
        self.list_editor = None;
        cx.notify();
    }

    fn clear_list_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.list_editor.as_mut() else {
            return;
        };
        editor.editing = None;
        editor.error = None;
        editor.entry.update(cx, |entry, cx| {
            entry.set_search_text_start("");
            cx.notify();
        });
        window.focus(&editor.entry_focus, cx);
        cx.notify();
    }

    fn list_add_or_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(editor) = self.list_editor.as_mut() else {
            return;
        };
        let text = editor
            .entry
            .read(cx)
            .committed_search_text()
            .unwrap_or_default()
            .to_owned();
        let value = text.trim().to_owned();
        if value.is_empty() {
            editor.error = Some(crate::tr_src!("envVars", "请输入条目内容").into());
            cx.notify();
            return;
        }
        if value.contains(';') {
            editor.error = Some(crate::tr_src!("envVars", "单个条目不能包含分号；请拆成多行添加").into());
            cx.notify();
            return;
        }
        if let Some(index) = editor.editing.take() {
            if let Some(slot) = editor.items.get_mut(index) {
                *slot = value;
            }
        } else {
            editor.items.push(value);
        }
        editor.error = None;
        editor.entry.update(cx, |entry, cx| {
            entry.set_search_text_start("");
            cx.notify();
        });
        window.focus(&editor.entry_focus, cx);
        cx.notify();
    }

    fn list_edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(editor) = self.list_editor.as_mut() else {
            return;
        };
        let Some(value) = editor.items.get(index).cloned() else {
            return;
        };
        editor.editing = Some(index);
        editor.error = None;
        editor.entry.update(cx, |entry, cx| {
            entry.set_search_text_start(&value);
            cx.notify();
        });
        window.focus(&editor.entry_focus, cx);
        cx.notify();
    }

    fn list_delete(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(editor) = self.list_editor.as_mut() else {
            return;
        };
        if index >= editor.items.len() {
            return;
        }
        editor.items.remove(index);
        editor.error = None;
        match editor.editing {
            Some(editing) if editing == index => {
                editor.editing = None;
                editor.entry.update(cx, |entry, cx| {
                    entry.set_search_text_start("");
                    cx.notify();
                });
            }
            Some(editing) if editing > index => editor.editing = Some(editing - 1),
            _ => {}
        }
        cx.notify();
    }

    fn list_move(&mut self, index: usize, up: bool, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(editor) = self.list_editor.as_mut() else {
            return;
        };
        let target = if up {
            index.checked_sub(1)
        } else {
            (index + 1 < editor.items.len()).then_some(index + 1)
        };
        let Some(target) = target else {
            return;
        };
        editor.items.swap(index, target);
        editor.editing = match editor.editing {
            Some(editing) if editing == index => Some(target),
            Some(editing) if editing == target => Some(index),
            other => other,
        };
        editor.error = None;
        cx.notify();
    }

    fn list_sort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(editor) = self.list_editor.as_mut() else {
            return;
        };
        editor.items.sort_by_key(|item| item.to_lowercase());
        editor.editing = None;
        editor.error = None;
        editor.entry.update(cx, |entry, cx| {
            entry.set_search_text_start("");
            cx.notify();
        });
        window.focus(&editor.entry_focus, cx);
        cx.notify();
    }

    fn save_list_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(editor) = self.list_editor.as_ref() else {
            return;
        };
        if !editor.dirty() {
            return;
        }
        let name = editor.name.clone();
        let joined = editor.items.join(";");
        let count = editor.items.len();
        if let Err(error) = env_vars::validate(&name, &joined) {
            if let Some(editor) = self.list_editor.as_mut() {
                editor.error = Some(error);
            }
            cx.notify();
            return;
        }
        match env_vars::set(self.scope, &name, &joined) {
            Ok(()) => {
                self.list_editor = None;
                self.reload_current(cx);
                self.edit_variable(name.clone(), joined, window, cx);
                let message = crate::tr_src_args!("envVars", "已保存 {name}（{count} 个条目）", "已保存 {name}（{count} 个条目）", &[("name", &(name)), ("count", &(count))]);
                cx.defer_in(window, move |page, _, cx| {
                    page.notice = Some((true, message));
                    cx.notify();
                });
            }
            Err(error) => {
                if let Some(editor) = self.list_editor.as_mut() {
                    editor.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.confirm = None;
        self.list_editor = None;
        self.selected = None;
        self.new_mode = false;
        self.notice = None;
        self.clear_draft(cx);
        cx.notify();
    }

    pub(crate) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_save(cx) {
            if let Some(error) = self.draft_error(cx) {
                self.notice = Some((false, error));
                cx.notify();
            }
            return;
        }
        let (name, value, _) = self.draft(cx);
        let original = self.selected.clone();
        let scope = self.scope;
        let result = if let Some(original) = original.as_ref() {
            if original != &name && !original.eq_ignore_ascii_case(&name) {
                env_vars::set(scope, &name, &value).and_then(|_| env_vars::delete(scope, original))
            } else {
                env_vars::set(scope, &name, &value)
            }
        } else {
            env_vars::set(scope, &name, &value)
        };
        match result {
            Ok(()) => {
                self.selected = Some(name.clone());
                self.new_mode = false;
                self.reload_current(cx);
                self.notice = Some((true, crate::tr_src_args!("envVars", "已保存 {}", "已保存 {arg0}", &[("arg0", &(name))])));
                window.focus(&self.focus, cx);
                cx.notify();
            }
            Err(error) => {
                self.notice = Some((false, error));
                cx.notify();
            }
        }
    }

    fn ask_delete(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            self.notice = Some((false, crate::tr_src!("envVars", "系统变量需要以管理员身份运行 Bosun").into()));
            cx.notify();
            return;
        }
        self.confirm = Some(name.clone());
        // 不要在按钮的点击监听里同步更新 RootView：RootView 正在绘制/更新
        // 这个子页面时再 update 根视图会触发 GPUI 的借用 panic。把打开弹窗
        // 推迟到本次 effect 之后，和文件菜单里 defer 到 owner 窗口的做法一致。
        let root = self.root.clone();
        let scope_label = self.scope.label();
        cx.defer_in(window, move |_page, window, cx| {
            if let Some(root) = root.upgrade() {
                root.update(cx, |root, cx| {
                    root.open_env_confirm(name, scope_label, window, cx)
                });
            }
        });
        cx.notify();
    }

    pub(crate) fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.confirm.take() else {
            return;
        };
        match env_vars::delete(self.scope, &name) {
            Ok(()) => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected == &name)
                {
                    self.selected = None;
                    self.new_mode = false;
                    self.clear_draft(cx);
                }
                self.reload(false, cx);
                self.notice = Some((true, crate::tr_src_args!("envVars", "已删除 {}", "已删除 {arg0}", &[("arg0", &(name))])));
            }
            Err(error) => {
                self.notice = Some((false, error));
                cx.notify();
            }
        }
    }

    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn scope_label(&self) -> &'static str {
        self.scope.label()
    }

    pub(crate) fn probe_reload(&mut self, cx: &mut Context<Self>) {
        self.reload_current(cx);
    }

    pub(crate) fn probe_ask_delete(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_delete(name.to_owned(), window, cx);
    }

    pub(crate) fn probe_confirm_delete(&mut self, name: &str, cx: &mut Context<Self>) {
        self.confirm = Some(name.to_owned());
        self.confirm_delete(cx);
    }

    pub(crate) fn probe_select(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(variable) = self
            .variables
            .iter()
            .find(|variable| variable.name.eq_ignore_ascii_case(name))
            .cloned()
        {
            self.selected = Some(variable.name.clone());
            self.new_mode = false;
            self.name.update(cx, |editor, cx| {
                editor.set_search_text_start(&variable.name);
                cx.notify();
            });
            self.value.update(cx, |editor, cx| {
                editor.set_search_text_start(&variable.value);
                cx.notify();
            });
            self.notice = None;
            cx.notify();
        }
    }

    pub(crate) fn probe_draft(
        &mut self,
        new: Option<bool>,
        name: Option<&str>,
        value: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        match new {
            Some(true) => {
                self.new_mode = true;
                self.selected = None;
            }
            Some(false) => self.new_mode = false,
            None => {}
        }
        if let Some(name) = name {
            self.name.update(cx, |editor, cx| {
                editor.set_search_text(name);
                cx.notify();
            });
        }
        if let Some(value) = value {
            self.value.update(cx, |editor, cx| {
                editor.set_search_text(value);
                cx.notify();
            });
        }
        self.notice = None;
        cx.notify();
    }

    fn require_list_editor(&self) -> Result<(), String> {
        if self.list_editor.is_some() {
            Ok(())
        } else {
            Err(crate::tr_src!("envVars", "列表编辑页未打开").into())
        }
    }

    pub(crate) fn probe_list(
        &mut self,
        action: &str,
        name: Option<&str>,
        index: Option<usize>,
        value: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let action_index = || index.ok_or_else(|| crate::tr_src!("envVars", "该操作需要 index").to_owned());
        match action {
            "open" => {
                let name = name.ok_or_else(|| crate::tr_src!("envVars", "envList open 需要 name").to_owned())?;
                let variable = self
                    .variables
                    .iter()
                    .find(|variable| variable.name.eq_ignore_ascii_case(name))
                    .cloned()
                    .ok_or_else(|| crate::tr_src_args!("envVars", "找不到变量 {name}", "找不到变量 {name}", &[("name", &(name))]))?;
                self.open_list_editor(variable.name, variable.value, window, cx);
                Ok(())
            }
            "entry" => {
                let editor = self
                    .list_editor
                    .as_mut()
                    .ok_or_else(|| crate::tr_src!("envVars", "列表编辑页未打开").to_owned())?;
                editor.entry.update(cx, |entry, cx| {
                    entry.set_search_text(value.unwrap_or_default());
                    cx.notify();
                });
                editor.error = None;
                cx.notify();
                Ok(())
            }
            "add" => {
                self.require_list_editor()?;
                self.list_add_or_update(window, cx);
                Ok(())
            }
            "edit" => {
                self.require_list_editor()?;
                let index = action_index()?;
                self.list_edit(index, window, cx);
                Ok(())
            }
            "delete" => {
                self.require_list_editor()?;
                let index = action_index()?;
                self.list_delete(index, cx);
                Ok(())
            }
            "up" | "down" => {
                self.require_list_editor()?;
                let index = action_index()?;
                self.list_move(index, action == "up", cx);
                Ok(())
            }
            "sort" => {
                self.require_list_editor()?;
                self.list_sort(window, cx);
                Ok(())
            }
            "cancelEdit" => {
                self.require_list_editor()?;
                self.clear_list_entry(window, cx);
                Ok(())
            }
            "save" => {
                self.require_list_editor()?;
                self.save_list_editor(window, cx);
                Ok(())
            }
            "back" => {
                self.close_list_editor(cx);
                Ok(())
            }
            other => Err(crate::tr_src_args!("envVars", "未知 envList action：{other}", "未知 envList action：{other}", &[("other", &(other))])),
        }
    }

    pub fn probe(&self, cx: &gpui::App) -> serde_json::Value {
        let (name, value, composing) = self.draft(cx);
        serde_json::json!({
            "scope": self.scope.key(),
            "loading": self.loading,
            "error": self.error,
            "elevated": self.elevated,
            "sandbox": env_vars::is_test_scope(),
            "count": self.variables.len(),
            "selected": self.selected,
            "newMode": self.new_mode,
            "draftName": name,
            "draftValue": value,
            "composing": composing,
            "canSave": self.can_save(cx),
            "draftError": self.draft_error(cx),
            "notice": self.notice,
            "confirm": self.confirm,
            "listEditor": self.list_editor.as_ref().map(|editor| serde_json::json!({
                "name": editor.name,
                "original": editor.original,
                "items": editor.items,
                "editing": editor.editing,
                "dirty": editor.dirty(),
                "error": editor.error,
            })),
            "variables": self.variables.iter().take(20).map(|variable| serde_json::json!({
                "name": variable.name, "value": variable.value,
                "list": env_vars::is_list_variable(&variable.name),
            })).collect::<Vec<_>>(),
        })
    }

    fn scope_button(&self, scope: Scope, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.scope == scope;
        div()
            .id(scope.key())
            .h(px(28.))
            .min_w(px(106.))
            .px(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(px(6.))
            .bg(if active {
                theme::accent()
            } else {
                gpui::rgba(0)
            })
            .text_color(if active {
                theme::on_accent()
            } else {
                theme::text_secondary()
            })
            .text_size(px(12.5))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .when(active, |button| {
                button.hover(|style| style.bg(theme::accent_hover()))
            })
            .when(!active, |button| {
                button.hover(|style| {
                    style
                        .bg(theme::row_hover_background())
                        .text_color(theme::text_primary())
                })
            })
            .cursor_pointer()
            .child(text_icon(scope.glyph(), 14.))
            .child(scope.label())
            .on_click(cx.listener(move |page, _, window, cx| {
                page.set_scope(scope, cx);
                window.focus(&page.focus, cx);
            }))
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let elevated = self.elevated;
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(28.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(theme::view_mode_active_background())
                            .child(icon("settings", 17., theme::accent())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text_primary())
                                    .child(crate::tr_src!("envVars", "环境变量")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::text_tertiary())
                                    .child(crate::tr_src!("envVars", "读取注册表原始值；保存后广播 WM_SETTINGCHANGE")),
                            ),
                    ),
            )
            .child(div().flex_1())
            .when(env_vars::is_test_scope(), |row| {
                row.child(
                    div()
                        .px(px(6.))
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .bg(theme::danger_background())
                        .text_size(px(10.5))
                        .text_color(theme::danger())
                        .child(crate::tr_src!("envVars", "沙盒测试键")),
                )
            })
            .child(
                div()
                    .id("env-elevation")
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(7.))
                    .h(px(24.))
                    .rounded(px(5.))
                    .bg(if elevated {
                        theme::view_mode_active_background()
                    } else {
                        theme::header_control_background()
                    })
                    .text_size(px(10.5))
                    .text_color(if elevated {
                        theme::accent()
                    } else {
                        theme::text_secondary()
                    })
                    .tooltip(toolbar_tip(if elevated {
                        crate::tr_src!("envVars", "当前进程已提升，系统变量可编辑")
                    } else {
                        crate::tr_src!("envVars", "标准用户；系统变量只读，以管理员身份运行 Bosun 后可编辑")
                    }))
                    .child(icon(
                        "shield",
                        12.,
                        if elevated {
                            theme::accent()
                        } else {
                            theme::text_secondary()
                        },
                    ))
                    .child(if elevated {
                        crate::tr_src!("envVars", "管理员")
                    } else {
                        crate::tr_src!("envVars", "标准用户")
                    }),
            )
            .child(
                ghost_button("env-refresh", "refresh", crate::tr_src!("envVars", "刷新"))
                    .on_click(cx.listener(|page, _, _, cx| page.reload_current(cx))),
            )
    }

    fn scope_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editable = self.editable();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .p(px(3.))
                    .rounded(px(8.))
                    .bg(theme::header_control_background())
                    .border_1()
                    .border_color(theme::divider())
                    .child(self.scope_button(Scope::User, cx))
                    .child(self.scope_button(Scope::System, cx)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(11.))
                    .text_color(theme::text_tertiary())
                    .child(if self.loading {
                        crate::tr_src!("envVars", "正在读取…").to_owned()
                    } else {
                        crate::tr_src_args!("envVars", "{} 项", "{arg0} 项", &[("arg0", &(self.variables.len()))])
                    }),
            )
            .child(
                custom_button("env-new", "add", crate::tr_src!("envVars", "新建变量"), editable, true)
                    .tooltip(toolbar_tip(if editable {
                        crate::tr_src!("envVars", "新建环境变量（Ctrl+N）")
                    } else {
                        crate::tr_src!("envVars", "系统变量需要管理员权限")
                    }))
                    .on_click(cx.listener(|page, _, window, cx| page.start_new(window, cx))),
            )
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.variables.len();
        let target = self.scope;
        let editable = self.editable();
        let empty = self.variables.is_empty();
        let rows = self
            .variables
            .iter()
            .enumerate()
            .map(|(index, variable)| {
                let name = variable.name.clone();
                let value = variable.value.clone();
                let list_variable = env_vars::is_list_variable(&name);
                let active = self
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected.eq_ignore_ascii_case(&name));
                let info = format!("{name}\n{value}");
                let entries: Vec<String> = value
                    .split(';')
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_owned)
                    .collect();
                let edit_name = name.clone();
                let edit_value = value.clone();
                let edit_name_2 = name.clone();
                let edit_value_2 = value.clone();
                let delete_name = name.clone();
                let mut content = div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if active {
                                        theme::text_primary()
                                    } else {
                                        theme::text_secondary()
                                    })
                                    .child(name.clone()),
                            )
                            .when(list_variable, |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(4.))
                                        .py(px(1.))
                                        .rounded(px(3.))
                                        .bg(theme::view_mode_active_background())
                                        .text_size(px(9.5))
                                        .text_color(theme::accent())
                                        .child(crate::tr_src!("envVars", "列表")),
                                )
                            }),
                    );
                if list_variable && !entries.is_empty() {
                    let total = entries.len();
                    for entry in entries.iter().take(6) {
                        content = content.child(
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(10.5))
                                .text_color(theme::text_tertiary())
                                .child(entry.clone()),
                        );
                    }
                    if total > 6 {
                        content = content.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme::text_tertiary())
                                .child(crate::tr_src_args!("envVars", "… 还有 {} 项", "… 还有 {arg0} 项", &[("arg0", &(total - 6))])),
                        );
                    }
                } else {
                    content = content.child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(10.5))
                            .text_color(theme::text_tertiary())
                            .child(if value.is_empty() {
                                crate::tr_src!("envVars", "（空）").to_owned()
                            } else {
                                value.clone()
                            }),
                    );
                }
                let mut row = div()
                    .id(("env-row", index))
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::divider())
                    .when(active, |row| row.bg(theme::settings_item(0.24)))
                    .hover(|style| style.bg(theme::row_hover_background()))
                    .cursor_pointer()
                    .tooltip(toolbar_tip(info))
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.edit_or_open_variable(
                            edit_name.clone(),
                            edit_value.clone(),
                            window,
                            cx,
                        );
                    }))
                    .child(content)
                    .child(
                        icon_button(
                            gpui::SharedString::from(format!("env-edit-{index}")),
                            "edit",
                            crate::tr_src!("envVars", "编辑"),
                        )
                        .on_click(cx.listener(
                            move |page, _, window, cx| {
                                page.edit_or_open_variable(
                                    edit_name_2.clone(),
                                    edit_value_2.clone(),
                                    window,
                                    cx,
                                );
                                cx.stop_propagation();
                            },
                        )),
                    );
                if editable {
                    row = row.child(
                        icon_button(
                            gpui::SharedString::from(format!("env-delete-{index}")),
                            "delete",
                            crate::tr_src!("envVars", "删除"),
                        )
                        .on_click(cx.listener(
                            move |page, _, window, cx| {
                                page.ask_delete(delete_name.clone(), window, cx);
                                cx.stop_propagation();
                            },
                        )),
                    );
                }
                row
            })
            .collect::<Vec<_>>();
        div()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::divider())
            .bg(theme::settings_column(true))
            .overflow_hidden()
            .child(
                div()
                    .h(px(38.))
                    .flex_shrink_0()
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .bg(theme::header_control_background())
                    .border_b_1()
                    .border_color(theme::divider())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .child(icon(target.glyph(), 14., theme::icon_color()))
                    .child(target.label())
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme::text_tertiary())
                            .child(format!("· {count}")),
                    )
                    .child(div().flex_1())
                    .when(target == Scope::System && !self.elevated, |bar| {
                        bar.child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(theme::text_tertiary())
                                .child(crate::tr_src!("envVars", "只读")),
                        )
                    }),
            )
            .when(empty, |panel| {
                panel.child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .child(icon("settings", 24., theme::text_tertiary()))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme::text_secondary())
                                .child(if self.loading {
                                    crate::tr_src!("envVars", "正在读取环境变量…")
                                } else {
                                    crate::tr_src!("envVars", "没有环境变量")
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme::text_tertiary())
                                .child(if editable {
                                    crate::tr_src!("envVars", "点击「新建变量」添加第一条")
                                } else {
                                    crate::tr_src!("envVars", "系统变量只读")
                                }),
                        ),
                )
            })
            .when(!empty, |panel| {
                panel.child(
                    div()
                        .id("env-list-scroll")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .child(div().flex().flex_col().children(rows)),
                )
            })
    }

    fn editor_panel(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.new_mode || self.selected.is_some();
        let editable = self.editable();
        let error = self.draft_error(cx);
        let can_save = self.can_save(cx);
        let scope = self.scope;
        let mut panel = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::divider())
            .bg(theme::settings_column(true))
            .when(self.wide(), |panel| panel.w(px(EDITOR_WIDTH)))
            .when(!self.wide(), |panel| panel.w_full());
        if !editing {
            panel = panel.flex_1().items_center().justify_center().child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .child(icon("edit", 24., theme::text_tertiary()))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::text_secondary())
                            .child(crate::tr_src!("envVars", "选择一个变量开始编辑")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme::text_tertiary())
                            .child(if self.scope == Scope::System && !self.elevated {
                                crate::tr_src!("envVars", "系统变量只读：以管理员身份运行 Bosun 后可编辑")
                            } else {
                                crate::tr_src!("envVars", "或点击上方「新建变量」")
                            }),
                    ),
            );
            return panel;
        }
        let title = if self.new_mode {
            crate::tr_src!("envVars", "新建变量")
        } else {
            crate::tr_src!("envVars", "编辑变量")
        };
        panel
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_primary())
                            .child(title),
                    )
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(theme::view_mode_active_background())
                            .text_size(px(10.))
                            .text_color(theme::accent())
                            .child(scope.label()),
                    ),
            )
            .when(!editable, |panel| {
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(5.))
                        .bg(theme::danger_background())
                        .text_size(px(11.))
                        .text_color(theme::danger())
                        .child(icon("shield", 13., theme::danger()))
                        .child(crate::tr_src!("envVars", "系统变量需要管理员权限；当前只读")),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(field_label(crate::tr_src!("envVars", "名称")))
                    .child(input_field(
                        "env-name",
                        &self.name,
                        &self.name_focus,
                        crate::tr_src!("envVars", "变量名，例如 JAVA_HOME"),
                        !editable,
                        window,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(field_label(crate::tr_src!("envVars", "值")))
                    .child(input_field(
                        "env-value",
                        &self.value,
                        &self.value_focus,
                        crate::tr_src!("envVars", "变量值，可用 %VAR% 引用其他变量"),
                        !editable,
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme::text_tertiary())
                            .child(if self.scope == Scope::User {
                                crate::tr_src!("envVars", "保存后立即写入 HKCU\\Environment").to_owned()
                            } else {
                                crate::tr_src!("envVars", "保存后写入 HKLM\\...\\Environment").to_owned()
                            }),
                    )
                    .when(self.is_path_like(cx), |stack| {
                        stack
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme::text_tertiary())
                                    .child(crate::tr_src_args!("envVars", "列表变量：{} 个分号分隔条目", "列表变量：{arg0} 个分号分隔条目", &[("arg0", &(self.value
                                            .read(cx)
                                            .committed_search_text()
                                            .unwrap_or_default()
                                            .split(';')
                                            .count()))])),
                            )
                            .when(!self.new_mode && self.selected.is_some(), |stack| {
                                stack.child(
                                    custom_button(
                                        "env-list-open",
                                        "sort",
                                        if editable {
                                            crate::tr_src!("envVars", "打开列表编辑")
                                        } else {
                                            crate::tr_src!("envVars", "查看列表")
                                        },
                                        true,
                                        false,
                                    )
                                    .tooltip(toolbar_tip(crate::tr_src!("envVars", "以表格逐项编辑 PATH 这类分号分隔变量")))
                                    .on_click(cx.listener(
                                        |page, _, window, cx| {
                                            if let Some(name) = page.selected.clone() {
                                                let value = page
                                                    .value
                                                    .read(cx)
                                                    .committed_search_text()
                                                    .unwrap_or_default()
                                                    .to_owned();
                                                page.open_list_editor(name, value, window, cx);
                                            }
                                        },
                                    )),
                                )
                            })
                    }),
            )
            .children(error.clone().map(|error| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(11.))
                    .text_color(theme::danger())
                    .child(icon("warning", 12., theme::danger()))
                    .child(error)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        custom_button("env-save", "check", crate::tr_src!("envVars", "保存"), can_save, true)
                            .tooltip(toolbar_tip(crate::tr_src!("envVars", "保存变量（Ctrl+S）")))
                            .on_click(cx.listener(|page, _, window, cx| page.save(window, cx))),
                    )
                    .child(
                        ghost_button("env-cancel", "close", crate::tr_src!("envVars", "取消"))
                            .on_click(cx.listener(|page, _, _, cx| page.cancel(cx))),
                    )
                    .child(div().flex_1())
                    .when(self.selected.is_some() && editable, |row| {
                        row.child(
                            ghost_button("env-delete", "delete", crate::tr_src!("envVars", "删除"))
                                .text_color(theme::danger())
                                .on_click(cx.listener(|page, _, window, cx| {
                                    if let Some(name) = page.selected.clone() {
                                        page.ask_delete(name, window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .children(self.notice.as_ref().map(|(ok, message)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(11.))
                    .text_color(if *ok {
                        theme::accent()
                    } else {
                        theme::danger()
                    })
                    .child(icon(
                        if *ok { "check" } else { "warning" },
                        12.,
                        if *ok {
                            theme::accent()
                        } else {
                            theme::danger()
                        },
                    ))
                    .child(message.clone())
            }))
    }

    fn list_editor_view(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let editable = self.editable();
        let scope = self.scope;
        let Some(editor) = self.list_editor.as_ref() else {
            return div().into_any_element();
        };
        let name = editor.name.clone();
        let items = editor.items.clone();
        let editing = editor.editing;
        let error = editor.error.clone();
        let dirty = editor.dirty();
        let count = items.len();
        let rows = items
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let mut row = div()
                    .id(("env-list-row", index))
                    .h(px(38.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .border_b_1()
                    .border_color(theme::divider())
                    .when(editing == Some(index), |row| {
                        row.bg(theme::view_mode_active_background())
                    })
                    .hover(|style| style.bg(theme::row_hover_background()))
                    .child(
                        div()
                            .w(px(28.))
                            .flex_shrink_0()
                            .text_size(px(10.5))
                            .text_color(theme::text_tertiary())
                            .child(format!("{}", index + 1)),
                    )
                    .child(
                        div()
                            .id(("env-list-value", index))
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .text_color(theme::text_primary())
                            .tooltip(toolbar_tip(value.clone()))
                            .child(value.clone()),
                    );
                if editable {
                    let mut actions = div()
                        .w(px(104.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(1.));
                    let up_id = gpui::SharedString::from(format!("env-list-up-{index}"));
                    actions = actions.child(if index > 0 {
                        icon_button(up_id, "chevron-up", crate::tr_src!("envVars", "上移")).on_click(cx.listener(
                            move |page, _, _, cx| {
                                page.list_move(index, true, cx);
                            },
                        ))
                    } else {
                        icon_button(up_id, "chevron-up", crate::tr_src!("envVars", "已经在最上面")).opacity(0.3)
                    });
                    let down_id = gpui::SharedString::from(format!("env-list-down-{index}"));
                    actions = actions.child(if index + 1 < count {
                        icon_button(down_id, "chevron-down", crate::tr_src!("envVars", "下移")).on_click(cx.listener(
                            move |page, _, _, cx| {
                                page.list_move(index, false, cx);
                            },
                        ))
                    } else {
                        icon_button(down_id, "chevron-down", crate::tr_src!("envVars", "已经在最下面")).opacity(0.3)
                    });
                    actions = actions
                        .child(
                            icon_button(
                                gpui::SharedString::from(format!("env-list-edit-{index}")),
                                "edit",
                                crate::tr_src!("envVars", "编辑条目"),
                            )
                            .on_click(cx.listener(
                                move |page, _, window, cx| {
                                    page.list_edit(index, window, cx);
                                },
                            )),
                        )
                        .child(
                            icon_button(
                                gpui::SharedString::from(format!("env-list-delete-{index}")),
                                "delete",
                                crate::tr_src!("envVars", "删除条目"),
                            )
                            .on_click(cx.listener(
                                move |page, _, _, cx| {
                                    page.list_delete(index, cx);
                                },
                            )),
                        );
                    row = row.child(actions);
                }
                row
            })
            .collect::<Vec<_>>();
        let hint = if !editable {
            crate::tr_src!("envVars", "系统变量只读：可以查看条目；以管理员身份运行 Bosun 后可编辑。").into()
        } else if let Some(index) = editing {
            crate::tr_src_args!("envVars", "正在编辑第 {} 项：修改后点「更新」替换，或点「取消编辑」保留原值。", "正在编辑第 {arg0} 项：修改后点「更新」替换，或点「取消编辑」保留原值。", &[("arg0", &(index + 1))])
        } else {
            crate::tr_src!("envVars", "每行一个条目；用右侧按钮上移、下移或删除。保存时用分号连接并写回注册表，%VAR% 保持原始文本。").into()
        };
        let add_label = if editing.is_some() {
            crate::tr_src!("envVars", "更新")
        } else {
            crate::tr_src!("envVars", "添加")
        };
        let add_glyph = if editing.is_some() { "check" } else { "add" };
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ghost_button("env-list-back", "chevron-left", crate::tr_src!("envVars", "返回"))
                            .on_click(cx.listener(|page, _, _, cx| page.close_list_editor(cx))),
                    )
                    .child(icon("sort", 17., theme::accent()))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_primary())
                            .child(crate::tr_src_args!("envVars", "编辑 {name} 列表", "编辑 {name} 列表", &[("name", &(name))])),
                    )
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(theme::view_mode_active_background())
                            .text_size(px(10.))
                            .text_color(theme::accent())
                            .child(scope.label()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme::text_tertiary())
                            .child(crate::tr_src_args!("envVars", "{count} 个条目", "{count} 个条目", &[("count", &(count))])),
                    )
                    .child(div().flex_1())
                    .child(
                        custom_button(
                            "env-list-sort",
                            "sort",
                            crate::tr_src!("envVars", "按名称排序"),
                            editable && count > 1,
                            false,
                        )
                        .tooltip(toolbar_tip(
                            crate::tr_src!("envVars", "按条目不区分大小写排序；会改变 PATH 一类变量的查找优先级"),
                        ))
                        .on_click(cx.listener(|page, _, window, cx| page.list_sort(window, cx))),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::text_tertiary())
                    .child(hint),
            )
            .when(!editable, |stack| {
                stack.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(5.))
                        .bg(theme::danger_background())
                        .text_size(px(11.))
                        .text_color(theme::danger())
                        .child(icon("shield", 13., theme::danger()))
                        .child(crate::tr_src!("envVars", "系统变量需要管理员权限；当前只读")),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().child(input_field(
                        "env-list-entry",
                        &editor.entry,
                        &editor.entry_focus,
                        crate::tr_src!("envVars", "输入目录或条目，例如 C:\\Tools\\bin"),
                        !editable,
                        window,
                        cx,
                    )))
                    .child(
                        custom_button("env-list-add", add_glyph, add_label, editable, true)
                            .on_click(cx.listener(|page, _, window, cx| {
                                page.list_add_or_update(window, cx);
                            })),
                    )
                    .when(editing.is_some(), |row| {
                        row.child(
                            ghost_button("env-list-cancel-edit", "close", crate::tr_src!("envVars", "取消编辑")).on_click(
                                cx.listener(|page, _, window, cx| {
                                    page.clear_list_entry(window, cx)
                                }),
                            ),
                        )
                    }),
            )
            .children(error.map(|error| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(11.))
                    .text_color(theme::danger())
                    .child(icon("warning", 12., theme::danger()))
                    .child(error)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme::divider())
                    .bg(theme::settings_column(true))
                    .overflow_hidden()
                    .child(
                        div()
                            .h(px(32.))
                            .flex_shrink_0()
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .bg(theme::header_control_background())
                            .border_b_1()
                            .border_color(theme::divider())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_secondary())
                            .child(div().w(px(28.)).flex_shrink_0().child("#"))
                            .child(div().flex_1().child(crate::tr_src!("envVars", "条目（从上到下按顺序生效）")))
                            .when(editable, |header| {
                                header.child(
                                    div()
                                        .w(px(104.))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .child(crate::tr_src!("envVars", "操作")),
                                )
                            }),
                    )
                    .when(items.is_empty(), |table| {
                        table.child(
                            div()
                                .flex_1()
                                .min_h(px(0.))
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .text_color(theme::text_secondary())
                                .child(icon("sort", 22., theme::text_tertiary()))
                                .child(crate::tr_src!("envVars", "列表为空"))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme::text_tertiary())
                                        .child(if editable {
                                            crate::tr_src!("envVars", "在上方输入条目并点「添加」")
                                        } else {
                                            crate::tr_src!("envVars", "这个变量没有条目")
                                        }),
                                ),
                        )
                    })
                    .when(!items.is_empty(), |table| {
                        table.child(
                            div()
                                .id("env-list-scroll")
                                .flex_1()
                                .min_h(px(0.))
                                .overflow_y_scroll()
                                .child(div().flex().flex_col().children(rows)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(if dirty {
                                theme::accent()
                            } else {
                                theme::text_tertiary()
                            })
                            .child(if dirty {
                                crate::tr_src!("envVars", "有未保存的修改")
                            } else {
                                crate::tr_src!("envVars", "尚未修改")
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        ghost_button("env-list-cancel", "close", crate::tr_src!("envVars", "取消"))
                            .on_click(cx.listener(|page, _, _, cx| page.close_list_editor(cx))),
                    )
                    .when(editable, |row| {
                        row.child(
                            custom_button("env-list-save", "check", crate::tr_src!("envVars", "保存更改"), dirty, true)
                                .tooltip(toolbar_tip(crate::tr_src!("envVars", "保存列表（Ctrl+S）")))
                                .on_click(cx.listener(|page, _, window, cx| {
                                    page.save_list_editor(window, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    fn is_path_like(&self, cx: &gpui::App) -> bool {
        self.name
            .read(cx)
            .committed_search_text()
            .is_some_and(env_vars::is_list_variable)
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if self.list_editor.is_some() {
            self.list_editor_view(window, cx).into_any_element()
        } else {
            let wide = self.wide();
            let body = div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .gap(px(10.))
                .when(!wide, |body| body.flex_col())
                .child(self.list(cx))
                .child(self.editor_panel(window, cx));
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(self.header(cx))
                .child(self.scope_bar(cx))
                .child(body)
                .into_any_element()
        };
        div()
            .id("env-vars-page")
            .track_focus(&self.focus)
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .p(px(12.))
            .gap(px(10.))
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if page.list_editor.is_some() {
                    if key.modifiers.control && key.key == "s" {
                        page.save_list_editor(window, cx);
                    } else if key.key == "escape" {
                        page.close_list_editor(cx);
                    }
                    return;
                }
                if key.modifiers.control && key.key == "s" {
                    page.save(window, cx);
                } else if key.modifiers.control && key.key == "n" {
                    page.start_new(window, cx);
                } else if key.key == "escape" {
                    page.cancel(cx);
                } else if key.key == "tab" && !key.modifiers.control && !key.modifiers.alt {
                    if page.name_focus.is_focused(window) {
                        window.focus(&page.value_focus, cx);
                    } else if page.value_focus.is_focused(window) {
                        window.focus(&page.name_focus, cx);
                    }
                }
            }))
            .child(content)
    }
}

pub(crate) struct ConfirmView {
    root: WeakEntity<RootView>,
    focus: FocusHandle,
    name: String,
    scope_label: &'static str,
    acrylic: bool,
    closing: bool,
}

impl ConfirmView {
    pub(crate) fn new(
        root: WeakEntity<RootView>,
        name: String,
        scope_label: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            root,
            focus: cx.focus_handle(),
            name,
            scope_label,
            acrylic: false,
            closing: false,
        }
    }

    pub(crate) fn set_acrylic(&mut self, acrylic: bool) {
        self.acrylic = acrylic;
    }

    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn finish(&mut self, confirmed: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        // 不能在同一次 mouse-up 的 click 监听里同步销毁弹窗并重新启用主窗口：
        // 消息循环还没结束，指针下移时后面的控件会收到这次点击（点击穿透）。
        // 等当前事件和 effect 都结束，再由主线程任务移除弹窗、恢复主窗口。
        self.closing = true;
        let root = self.root.clone();
        cx.spawn(async move |_view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(0))
                .await;
            if let Some(root) = root.upgrade() {
                let _ = root.update(cx, |root, cx| root.close_env_confirm(confirmed, cx));
            }
        })
        .detach();
        cx.notify();
    }
}

impl Render for ConfirmView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        let background = if self.acrylic {
            self.root
                .upgrade()
                .map(|root| theme::popup_background(Backdrop::Acrylic, root.read(cx).settings()))
                .unwrap_or_else(|| theme::settings_column(true))
        } else {
            theme::settings_card()
        };
        div()
            .id("env-confirm-modal")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    view.finish(false, window, cx);
                    cx.stop_propagation();
                }
            }))
            .rounded(px(10.))
            .border_1()
            .border_color(theme::divider())
            .bg(background)
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .child(icon("warning", 16., theme::danger()))
                    .child(crate::tr_src!("envVars", "删除环境变量？")),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme::text_secondary())
                    .child(crate::tr_src_args!("envVars", "将从{}中删除 {}，此操作直接写入注册表。", "将从{arg0}中删除 {arg1}，此操作直接写入注册表。", &[("arg0", &(self.scope_label)), ("arg1", &(self.name))])),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        ghost_button("env-confirm-cancel", "close", crate::tr_src!("envVars", "取消")).on_click(
                            cx.listener(|view, _, window, cx| view.finish(false, window, cx)),
                        ),
                    )
                    .child(
                        div()
                            .id("env-confirm-delete")
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .rounded(px(5.))
                            .bg(theme::danger())
                            .text_color(theme::on_accent())
                            .text_size(px(12.))
                            .cursor_pointer()
                            .hover(|style| style.opacity(0.9))
                            .child(text_icon("delete", 13.))
                            .child(crate::tr_src!("envVars", "删除"))
                            .on_click(
                                cx.listener(|view, _, window, cx| view.finish(true, window, cx)),
                            ),
                    ),
            )
    }
}
fn field_label(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_secondary())
        .child(text)
}

fn input_field(
    id: &'static str,
    editor: &gpui::Entity<Editor>,
    focus: &FocusHandle,
    placeholder: &'static str,
    disabled: bool,
    window: &Window,
    cx: &mut Context<Page>,
) -> impl IntoElement {
    let focused = focus.is_focused(window);
    let focus = focus.clone();
    let empty = editor
        .read(cx)
        .committed_search_text()
        .is_some_and(str::is_empty);
    div()
        .id(id)
        .relative()
        .h(px(32.))
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(5.))
        .border_1()
        .border_color(if focused {
            theme::accent()
        } else {
            theme::input_border()
        })
        .bg(theme::field(focused))
        .when(disabled, |field| field.opacity(0.62))
        .when(!disabled, |field| {
            field
                .cursor(gpui::CursorStyle::IBeam)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.focus(&focus, cx)
                })
        })
        .child(icon(
            "edit",
            13.,
            if focused {
                theme::accent()
            } else {
                theme::icon_color()
            },
        ))
        .children((!disabled).then(|| editor.clone()))
        .children((!disabled && empty).then(|| {
            div()
                .absolute()
                .left(px(29.))
                .right(px(8.))
                .top(px(0.))
                .bottom(px(0.))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(11.5))
                .text_color(theme::text_hidden())
                .child(placeholder)
        }))
        .children(disabled.then(|| {
            div()
                .min_w(px(0.))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(theme::text_hidden())
                .child(
                    editor
                        .read(cx)
                        .committed_search_text()
                        .unwrap_or_default()
                        .to_owned(),
                )
        }))
}

fn ghost_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(7.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(5.))
        .text_size(px(11.5))
        .font_weight(FontWeight::NORMAL)
        .text_color(theme::text_secondary())
        .cursor_pointer()
        .hover(|style| {
            style
                .bg(theme::row_hover_background())
                .text_color(theme::text_primary())
        })
        .child(text_icon(glyph, 13.))
        .child(label)
}

fn icon_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static str,
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(24.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_color(theme::text_tertiary())
        .cursor_pointer()
        .tooltip(toolbar_tip(label.to_owned()))
        .hover(|style| {
            style
                .bg(theme::row_hover_background())
                .text_color(theme::text_primary())
        })
        .child(text_icon(glyph, 13.))
}

fn custom_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    enabled: bool,
    primary: bool,
) -> gpui::Stateful<gpui::Div> {
    let ink = if !enabled {
        theme::text_hidden()
    } else if primary {
        theme::on_accent()
    } else {
        theme::text_secondary()
    };
    div()
        .id(id)
        .h(px(28.))
        .px(px(9.))
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(5.))
        .bg(if !enabled {
            theme::header_control_background()
        } else if primary {
            theme::accent()
        } else {
            theme::header_control_background()
        })
        .text_color(ink)
        .text_size(px(11.5))
        .font_weight(FontWeight::NORMAL)
        .when(enabled, |button| {
            button.cursor_pointer().hover(|style| {
                style
                    .bg(if primary {
                        theme::accent_hover()
                    } else {
                        theme::row_hover_background()
                    })
                    .text_color(if primary {
                        theme::on_accent()
                    } else {
                        theme::text_primary()
                    })
            })
        })
        .child(text_icon(glyph, 13.))
        .child(label)
}
