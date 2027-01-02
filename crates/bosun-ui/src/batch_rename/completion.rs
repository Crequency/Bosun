use std::ops::Range;

use gpui::{App, Context, Modifiers, Window};

use super::Page;
use crate::file_panel::address_bar::Editor;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Find,
    Replace,
}

pub(super) struct Candidate {
    pub(super) text: String,
    pub(super) detail: &'static str,
}

#[derive(Default)]
pub(super) struct Completion {
    pub(super) selected: usize,
    explicit: Option<Field>,
    // 按 (字段, 已提交文本) 记住 Esc / 接受之后的收起状态。故意不记选区：
    // 只要文本没变，移动光标、重新聚焦都不能让候选自动弹回来。
    dismissed: Option<(Field, String)>,
}

impl Completion {
    fn is_dismissed(&self, field: Field, text: &str) -> bool {
        self.dismissed
            .as_ref()
            .is_some_and(|(previous, value)| *previous == field && value == text)
    }

    fn dismiss(&mut self, field: Field, text: &str) {
        self.dismissed = Some((field, text.to_owned()));
        self.explicit = None;
        self.selected = 0;
    }
}

const EXPRESSIONS: &[(&str, &str)] = &[
    (r"\d+", "一段数字"),
    (r"\w+", "字母、数字或下划线"),
    (r"\s+", "一段空白"),
    (r"\p{L}+", "Unicode 字母"),
    (r"\.", "字面量的点"),
    ("[0-9]+", "一段 ASCII 数字"),
    ("[A-Za-z]+", "一段英文字母"),
    ("(.+)", "捕获一段文本"),
    (r"(?P<name>\d+)", "命名捕获组"),
    ("^", "文件名开头"),
    ("$", "文件名结尾"),
    (".+", "任意非空文本"),
];

/// 一次按键在补全层的去向。抽成纯函数，便于覆盖各种修饰键/无候选/输入法边界。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyAction {
    Ignore,
    Edit,
    Explicit,
    Previous,
    Next,
    Accept,
    Dismiss,
    SwitchField,
}

fn classify_key(
    key: &str,
    mods: Modifiers,
    regex: bool,
    has_candidates: bool,
    blocked: bool,
) -> KeyAction {
    if blocked {
        return KeyAction::Ignore;
    }
    // 显式 Ctrl+Space 只在正则模式、且没有夹带其它修饰键时生效。
    if regex && key == "space" && mods.control && !mods.alt && !mods.shift && !mods.platform {
        return KeyAction::Explicit;
    }
    if !mods.modified() && has_candidates {
        return match key {
            "up" => KeyAction::Previous,
            "down" => KeyAction::Next,
            "tab" => KeyAction::Accept,
            "escape" => KeyAction::Dismiss,
            _ => KeyAction::Edit,
        };
    }
    // 没有候选可接受时 Tab 必须还能切到另一个输入框；Shift+Tab 始终切框。
    if key == "tab" && !mods.control && !mods.alt && !mods.platform {
        return KeyAction::SwitchField;
    }
    KeyAction::Edit
}

impl Page {
    pub(super) fn editor(&self, field: Field) -> &gpui::Entity<Editor> {
        match field {
            Field::Find => &self.search,
            Field::Replace => &self.replacement,
        }
    }

    pub(super) fn focused_field(&self, window: &Window) -> Option<Field> {
        if self.find_focus.is_focused(window) {
            Some(Field::Find)
        } else if self.replace_focus.is_focused(window) {
            Some(Field::Replace)
        } else {
            None
        }
    }

    pub(super) fn suggestions(
        &self,
        field: Field,
        cx: &App,
    ) -> Option<(Range<usize>, Vec<Candidate>)> {
        if !self.rules.regex || self.pending.is_some() || self.result.is_some() {
            return None;
        }
        // 输入法组合期间 completion_input() 返回 None：既不弹候选，也不把
        // 预编辑串当成已提交的正则/替换模板。
        let (text, selection) = self.editor(field).read(cx).completion_input()?;
        if self.completion.is_dismissed(field, text) {
            return None;
        }
        let explicit = self.completion.explicit == Some(field);
        let range = if selection.is_empty() {
            token_at(field, text, selection.start)
                .or_else(|| explicit.then(|| selection.clone()))?
        } else if explicit {
            selection.clone()
        } else {
            return None;
        };
        // 只按光标前的文本过滤；光标后的部分属于同一个 token，接受时一并替换。
        let prefix = if selection.is_empty() {
            &text[range.start..selection.start]
        } else {
            ""
        };
        let token = &text[range.clone()];
        let at_token_end = selection.is_empty() && selection.start == range.end;
        let candidates: Vec<_> = match field {
            Field::Find => find_candidates(prefix, token, at_token_end),
            Field::Replace => {
                let (pattern, groups) = self.captures.as_ref()?;
                if self.search.read(cx).committed_search_text()? != pattern {
                    return None;
                }
                reference_candidates(prefix, token, at_token_end, groups)
            }
        };
        (!candidates.is_empty()).then_some((range, candidates))
    }

    fn dismiss_suggestions(&mut self, field: Field, cx: &mut Context<Self>) {
        let text = self
            .editor(field)
            .read(cx)
            .completion_input()
            .map(|(text, _)| text.to_owned());
        match text {
            Some(text) => self.completion.dismiss(field, &text),
            None => {
                self.completion.dismissed = None;
                self.completion.explicit = None;
                self.completion.selected = 0;
            }
        }
        cx.notify();
    }

    pub(super) fn accept_suggestion(
        &mut self,
        field: Field,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((range, candidates)) = self.suggestions(field, cx) else {
            return;
        };
        let Some(candidate) = candidates.get(index) else {
            return;
        };
        self.editor(field).update(cx, |editor, cx| {
            editor.replace_completion(range, &candidate.text);
            cx.notify();
        });
        let focus = match field {
            Field::Find => &self.find_focus,
            Field::Replace => &self.replace_focus,
        };
        window.focus(focus, cx);
        window.notify_text_input_changed(focus);
        self.dismiss_suggestions(field, cx);
    }

    pub(super) fn field_key(
        &mut self,
        key: &str,
        mods: Modifiers,
        typed: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(field) = self.focused_field(window) else {
            return false;
        };
        let editor = self.editor(field).clone();
        let blocked =
            editor.read(cx).has_composition() || self.pending.is_some() || self.result.is_some();
        let suggestions = if blocked {
            None
        } else {
            self.suggestions(field, cx)
        };
        let action = classify_key(key, mods, self.rules.regex, suggestions.is_some(), blocked);
        match action {
            KeyAction::Ignore => false,
            KeyAction::Explicit => {
                self.completion = Completion {
                    explicit: Some(field),
                    ..Default::default()
                };
                cx.notify();
                true
            }
            KeyAction::Previous | KeyAction::Next | KeyAction::Accept | KeyAction::Dismiss => {
                let Some((_, candidates)) = suggestions else {
                    return false;
                };
                if candidates.is_empty() {
                    return false;
                }
                let index = self.completion.selected.min(candidates.len() - 1);
                match action {
                    KeyAction::Previous => {
                        self.completion.selected = (index + candidates.len() - 1) % candidates.len()
                    }
                    KeyAction::Next => self.completion.selected = (index + 1) % candidates.len(),
                    KeyAction::Accept => self.accept_suggestion(field, index, window, cx),
                    KeyAction::Dismiss => self.dismiss_suggestions(field, cx),
                    _ => return false,
                }
                cx.notify();
                true
            }
            KeyAction::SwitchField => {
                // 只收起补全状态，保留 dismissed：Esc 收起后即使 Tab 往返输入框也不自动弹回。
                self.completion.explicit = None;
                self.completion.selected = 0;
                self.tab_focus(window, cx)
            }
            KeyAction::Edit => self.edit_field(&editor, key, mods, typed, window, cx),
        }
    }

    fn edit_field(
        &mut self,
        editor: &gpui::Entity<Editor>,
        key: &str,
        mods: Modifiers,
        typed: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let handled = editor.update(cx, |editor, cx| {
            let handled = editor.search_key(key, mods, typed).unwrap_or(false);
            if handled {
                cx.notify();
            }
            handled
        });
        if handled {
            if let Some(field) = self.focused_field(window) {
                let focus = if field == Field::Find {
                    &self.find_focus
                } else {
                    &self.replace_focus
                };
                window.notify_text_input_changed(focus);
            }
        }
        handled
    }
}

fn find_candidates(prefix: &str, token: &str, at_token_end: bool) -> Vec<Candidate> {
    EXPRESSIONS
        .iter()
        .filter(|(candidate, _)| {
            candidate.starts_with(prefix) && !(at_token_end && *candidate == token)
        })
        .map(|&(text, detail)| Candidate {
            text: text.into(),
            detail: crate::i18n::lookup_dynamic("batchRename", detail).unwrap_or(detail),
        })
        .collect()
}

fn reference_candidates(
    prefix: &str,
    token: &str,
    at_token_end: bool,
    groups: &[Option<String>],
) -> Vec<Candidate> {
    let prefix = reference(prefix);
    groups
        .iter()
        .enumerate()
        .flat_map(|(index, name)| {
            let numeric = Candidate {
                text: format!("${index}"),
                detail: if index == 0 {
                    crate::tr_src!("batchRename", "完整匹配")
                } else {
                    crate::tr_src!("batchRename", "编号捕获组")
                },
            };
            let named = name.as_ref().map(|name| Candidate {
                text: format!("${{{name}}}"),
                detail: crate::tr_src!("batchRename", "命名捕获组"),
            });
            std::iter::once(numeric).chain(named)
        })
        .filter(|candidate| {
            reference(&candidate.text).starts_with(prefix)
                && !(at_token_end && candidate.text.as_str() == token)
        })
        .take(12)
        .collect()
}

fn reference(text: &str) -> &str {
    text.trim_start_matches('$')
        .trim_start_matches('{')
        .trim_end_matches('}')
}

fn token_at(field: Field, text: &str, cursor: usize) -> Option<Range<usize>> {
    // 光标来自编辑器缓冲区，正常一定落在字符边界内；这里仍然兜底，
    // 避免边界情况（测试或未来调用方）把 &text[..cursor] 切成 panic。
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    match field {
        Field::Find => find_token(text, cursor),
        Field::Replace => reference_token(text, cursor),
    }
}

/// 查找框：光标所在的正则片段必须能匹配补全表里某一项的前缀。
fn find_token(text: &str, cursor: usize) -> Option<Range<usize>> {
    let before = &text[..cursor];
    let start = before.rfind(['\\', '[', '(', '^', '$', '.'])?;
    let escaped = before[..start]
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'\\')
        .count()
        % 2
        != 0;
    if escaped {
        return None;
    }
    // `\\` 的前半个反斜杠不是转义类起点；光标夹在两个反斜杠之间时不弹补全。
    if start + 1 == cursor && text[start..].starts_with("\\\\") {
        return None;
    }
    let prefix = &before[start..];
    if !EXPRESSIONS
        .iter()
        .any(|(candidate, _)| candidate.starts_with(prefix))
    {
        return None;
    }
    // Only consume a suffix that belongs to a supported expression; never eat
    // ordinary regex text following the caret.
    let after = &text[cursor..];
    let end = EXPRESSIONS
        .iter()
        .filter_map(|(candidate, _)| {
            let suffix = candidate.strip_prefix(prefix)?;
            after.starts_with(suffix).then_some(cursor + suffix.len())
        })
        .max()
        .unwrap_or(cursor);
    Some(start..end)
}

/// 替换框：识别 `$1`、`$name`、`${name}` 形式的组引用；`$$` 是字面量 `$`。
fn reference_token(text: &str, cursor: usize) -> Option<Range<usize>> {
    let before = &text[..cursor];
    let start = before.rfind('$')?;
    let dollars = before[..=start]
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'$')
        .count();
    if dollars % 2 == 0 {
        return None;
    }
    let rest = &text[start + 1..];
    // 当前 `$` 后面紧跟另一个 `$`：这是一对字面量 `$$`，光标落在其中
    // （或刚敲下第一个 `$`）时不能把它当组引用展开。
    if rest.starts_with('$') {
        return None;
    }
    if let Some(after_brace) = rest.strip_prefix('{') {
        let body_start = text.len() - after_brace.len();
        if let Some(close) = after_brace.find('}') {
            let end = body_start + close + 1;
            return (cursor <= end).then_some(start..end);
        }
        // 还没输入 `}`：只吞合法捕获组名字符，遇到非法字符就结束 token。
        let mut end = body_start;
        for (offset, ch) in after_brace.char_indices() {
            if !is_braced_name_char(ch) {
                break;
            }
            end = body_start + offset + ch.len_utf8();
        }
        return (cursor <= end).then_some(start..end);
    }
    let mut end = start + 1;
    for (offset, ch) in rest.char_indices() {
        if !(ch.is_ascii_alphanumeric() || ch == '_') {
            break;
        }
        end = start + 1 + offset + ch.len_utf8();
    }
    (cursor <= end).then_some(start..end)
}

fn is_braced_name_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '.' | '[' | ']')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(candidates: Vec<Candidate>) -> Vec<String> {
        candidates
            .into_iter()
            .map(|candidate| candidate.text)
            .collect()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn plain() -> Modifiers {
        Modifiers::default()
    }

    #[test]
    fn completion_replaces_the_token_at_the_caret_only() {
        assert_eq!(
            token_at(Field::Find, r"前缀\dx", "前缀\\d".len()),
            Some(6..8)
        );
        assert_eq!(token_at(Field::Find, r"\\d", 3), None);
        assert_eq!(
            token_at(Field::Replace, "前缀${编号}后缀", "前缀${编".len()),
            Some(6..15),
        );
        assert_eq!(token_at(Field::Replace, "x$$", 3), None);
    }

    #[test]
    fn find_tokens_cover_classes_groups_anchors_and_escapes() {
        assert_eq!(token_at(Field::Find, r"\d", 2), Some(0..2));
        assert_eq!(token_at(Field::Find, r"\d+", 1), Some(0..3));
        assert_eq!(token_at(Field::Find, "[0-9", 4), Some(0..4));
        assert_eq!(token_at(Field::Find, "[0-9]", 5), Some(0..5));
        assert_eq!(token_at(Field::Find, "[0-9]+", 4), Some(0..6));
        assert_eq!(token_at(Field::Find, "(", 1), Some(0..1));
        assert_eq!(token_at(Field::Find, "(?P<name>", 9), Some(0..9));
        assert_eq!(token_at(Field::Find, "a^", 2), Some(1..2));
        assert_eq!(token_at(Field::Find, "a$", 2), Some(1..2));
        // 被反斜杠转义的特殊字符不是补全起点。
        assert_eq!(token_at(Field::Find, r"\.", 2), None);
        assert_eq!(token_at(Field::Find, r"\\d", 3), None);
        // 光标夹在 `\\` 两个反斜杠之间时，第一个反斜杠是转义符。
        assert_eq!(token_at(Field::Find, r"\\d", 1), None);
        assert_eq!(token_at(Field::Find, r"\\", 1), None);
        // 偶数个反斜杠之后的点仍然是正则元字符。
        assert_eq!(token_at(Field::Find, r"\\.", 3), Some(2..3));
        // 奇数个（3 个）反斜杠之后的 \d 仍可识别。
        assert_eq!(token_at(Field::Find, r"\\\d", 4), Some(2..4));
        // 光标在 \d+x 的 \d 后：token 到头包含后面的 +。
        assert_eq!(token_at(Field::Find, r"\d+x", 2), Some(0..3));
    }

    #[test]
    fn replace_tokens_cover_numbered_braced_and_escaped_dollars() {
        assert_eq!(token_at(Field::Replace, "$1", 2), Some(0..2));
        assert_eq!(token_at(Field::Replace, "$1", 1), Some(0..2));
        assert_eq!(token_at(Field::Replace, "$12", 2), Some(0..3));
        assert_eq!(token_at(Field::Replace, "$name", 3), Some(0..5));
        assert_eq!(token_at(Field::Replace, "${name}", 7), Some(0..7));
        assert_eq!(token_at(Field::Replace, "${name}", 4), Some(0..7));
        assert_eq!(token_at(Field::Replace, "${na", 4), Some(0..4));
        assert_eq!(token_at(Field::Replace, "${", 1), Some(0..2));
        assert_eq!(token_at(Field::Replace, "$", 1), Some(0..1));
        // `$$` 是字面量 `$`；光标夹在中间或紧跟其后都不应被当成组引用。
        assert_eq!(token_at(Field::Replace, "$$", 1), None);
        assert_eq!(token_at(Field::Replace, "$$", 2), None);
        assert_eq!(token_at(Field::Replace, "a$$b", 2), None);
        assert_eq!(token_at(Field::Replace, "$$1", 1), None);
        // 三个 `$`：前两个是字面量，第三个才是引用起点。
        assert_eq!(token_at(Field::Replace, "$$$", 3), Some(2..3));
        assert_eq!(token_at(Field::Replace, "$$$", 2), None);
        // 引用后面的空格结束 token。
        assert_eq!(token_at(Field::Replace, "$1 ", 3), None);
        assert_eq!(token_at(Field::Replace, "a${name}b", 9), None);
        assert_eq!(token_at(Field::Replace, "a${name}b", 8), Some(1..8));
    }

    #[test]
    fn candidates_follow_the_caret_prefix_not_the_whole_token() {
        // `\d+x` 光标在 `\d` 后：按光标前的 `\d` 过滤，`\d+` 必须仍然可见。
        assert_eq!(
            texts(find_candidates(r"\d", r"\d+", false)),
            strings(&[r"\d+"])
        );
        // 同一 token，光标已到末尾时已经在输入完整的 `\d+`，不再重复推荐它。
        assert!(find_candidates(r"\d+", r"\d+", true).is_empty());
        assert_eq!(
            texts(find_candidates(r"\d+", r"\d+", false)),
            strings(&[r"\d+"])
        );
        assert_eq!(
            texts(find_candidates("[0", "[0", false)),
            strings(&["[0-9]+"])
        );
        assert_eq!(
            texts(find_candidates("(", "(", true)),
            strings(&["(.+)", r"(?P<name>\d+)"])
        );
        assert!(find_candidates("^", "^", true).is_empty());
        // Ctrl+Space 在无 token 时以空前缀展示全部表达式。
        assert_eq!(find_candidates("", "", true).len(), EXPRESSIONS.len());
    }

    #[test]
    fn reference_candidates_filter_by_caret_and_keep_named_form() {
        let groups = [
            None,
            Some("name".to_string()),
            None,
            Some("other".to_string()),
        ];
        assert_eq!(
            texts(reference_candidates("", "$", true, &groups)),
            strings(&["$0", "$1", "${name}", "$2", "$3", "${other}"])
        );
        assert_eq!(
            texts(reference_candidates("na", "${na", true, &groups)),
            strings(&["${name}"])
        );
        assert_eq!(
            texts(reference_candidates("na", "${name}", false, &groups)),
            strings(&["${name}"])
        );
        assert!(reference_candidates("name", "${name}", true, &groups).is_empty());
        let all = reference_candidates("", "$", true, &groups);
        assert_eq!(all[0].detail, "完整匹配");
        assert_eq!(all[1].detail, "编号捕获组");
        assert_eq!(all[2].detail, "命名捕获组");
        // 数字引用也按光标前缀过滤：输入 `$1` 时 `$1` 自己收起，只留 `$10`、`$11`。
        let groups: Vec<Option<String>> = vec![None; 12];
        assert_eq!(
            texts(reference_candidates("1", "$1", true, &groups)),
            strings(&["$10", "$11"])
        );
        // 光标在 token 中间时，已完整出现的 `$12` 仍可回退选 `$1` 等前缀匹配项。
        assert!(texts(reference_candidates("1", "$12", false, &groups)).contains(&"$1".to_string()));
    }

    #[test]
    fn escape_dismissal_sticks_until_the_text_or_explicit_request_changes() {
        let mut completion = Completion::default();
        completion.selected = 3;
        completion.explicit = Some(Field::Find);
        completion.dismiss(Field::Find, r"\d");
        assert!(completion.is_dismissed(Field::Find, r"\d"));
        assert!(!completion.is_dismissed(Field::Find, r"\d+"));
        assert!(!completion.is_dismissed(Field::Replace, r"\d"));
        assert!(completion.explicit.is_none());
        assert_eq!(completion.selected, 0);
        // 只有文本变化（或 Ctrl+Space 重建 Completion）才会重新给候选机会；
        // dismissed 不记录选区，所以移动光标不会自动弹回。
        let reopened = Completion {
            explicit: Some(Field::Find),
            ..Default::default()
        };
        assert!(!reopened.is_dismissed(Field::Find, r"\d"));
    }

    #[test]
    fn ctrl_space_is_an_explicit_request_only_in_regex_mode() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            classify_key("space", ctrl, true, false, false),
            KeyAction::Explicit
        );
        // 正则关闭时 Ctrl+Space 不拦截，交回编辑器/上层处理。
        assert_eq!(
            classify_key("space", ctrl, false, false, false),
            KeyAction::Edit
        );
        // 组合期间（blocked）任何补全按键都不生效。
        assert_eq!(
            classify_key("space", ctrl, true, false, true),
            KeyAction::Ignore
        );
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            classify_key("space", ctrl_shift, true, false, false),
            KeyAction::Edit
        );
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            classify_key("space", ctrl_alt, true, false, false),
            KeyAction::Edit
        );
        assert_eq!(
            classify_key("space", plain(), true, true, false),
            KeyAction::Edit
        );
    }

    #[test]
    fn tab_accepts_only_when_a_candidate_is_visible_otherwise_switches_field() {
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            classify_key("tab", plain(), true, true, false),
            KeyAction::Accept
        );
        assert_eq!(
            classify_key("tab", plain(), true, false, false),
            KeyAction::SwitchField
        );
        assert_eq!(
            classify_key("tab", plain(), false, false, false),
            KeyAction::SwitchField
        );
        // Shift+Tab 始终切框，不把 Tab 当成接受候选。
        assert_eq!(
            classify_key("tab", shift, true, true, false),
            KeyAction::SwitchField
        );
        // Ctrl+Tab 留给编辑器/上层，不是切框也不是接受。
        assert_eq!(
            classify_key("tab", ctrl, true, false, false),
            KeyAction::Edit
        );
    }

    #[test]
    fn ime_composition_blocks_candidate_keys_and_escape_dismisses_visible_list() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        for key in ["tab", "up", "down", "escape", "space", "a"] {
            let mods = if key == "space" { ctrl } else { plain() };
            assert_eq!(classify_key(key, mods, true, true, true), KeyAction::Ignore);
        }
        assert_eq!(
            classify_key("escape", plain(), true, true, false),
            KeyAction::Dismiss
        );
        assert_eq!(
            classify_key("up", plain(), true, true, false),
            KeyAction::Previous
        );
        assert_eq!(
            classify_key("down", plain(), true, true, false),
            KeyAction::Next
        );
        // 列表收起后 Esc 交回编辑器，不重复消费。
        assert_eq!(
            classify_key("escape", plain(), true, false, false),
            KeyAction::Edit
        );
    }
}
