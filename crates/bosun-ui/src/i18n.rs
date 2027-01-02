//! GPUI 主线程跟随当前工作区。后台任务可显式传递 `Locale`，避免从线程池读取界面状态。
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{cell::Cell, fmt::Display};

struct Catalog {
    tag: &'static str,
    name: &'static str,
    entries: &'static [(&'static str, &'static str)],
}

include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

impl Catalog {
    fn lookup(&self, key: &str) -> Option<&'static str> {
        self.entries
            .binary_search_by_key(&key, |&(id, _)| id)
            .ok()
            .map(|i| self.entries[i].1)
            .filter(|value| !value.trim().is_empty())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Locale(usize);

impl Default for Locale {
    fn default() -> Self {
        Self::parse("zh-CN").expect("build.rs validates default locale")
    }
}

impl Locale {
    pub fn all() -> impl Iterator<Item = Self> {
        (0..CATALOGS.len()).map(Self)
    }

    pub fn parse(tag: &str) -> Option<Self> {
        Self::all().find(|locale| locale.tag().eq_ignore_ascii_case(tag))
    }

    pub fn tag(self) -> &'static str {
        CATALOGS[self.0].tag
    }

    pub fn name(self) -> &'static str {
        CATALOGS[self.0].name
    }

    pub fn text(self, key: &str, fallback: &'static str) -> &'static str {
        CATALOGS[self.0].lookup(key).unwrap_or(fallback)
    }
}

impl Serialize for Locale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.tag())
    }
}

impl<'de> Deserialize<'de> for Locale {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let tag = Option::<String>::deserialize(d)?;
        Ok(tag.as_deref().and_then(Self::parse).unwrap_or_default())
    }
}

thread_local! {
    static ACTIVE: Cell<Locale> = Cell::new(Locale::default());
}

pub fn current() -> Locale {
    ACTIVE.get()
}

pub(crate) fn global(settings: &bosun_core::Settings) -> Locale {
    Locale::parse(&settings.text_value(bosun_core::settings::LANGUAGE)).unwrap_or_default()
}

pub(crate) fn activate(locale: Locale) -> bool {
    ACTIVE.replace(locale) != locale
}

/// 静态标签不分配字符串，兼容 GPUI 的 `&'static str` 和现有菜单、工具提示。
pub fn tr(key: &str, fallback: &'static str) -> &'static str {
    current().text(key, fallback)
}

/// `{name}` 允许调整语序；插入值中的花括号不再参与解析。
pub fn tr_args(key: &str, fallback: &'static str, args: &[(&str, &dyn Display)]) -> String {
    let template = tr(key, fallback);
    interpolate(template, args)
        .or_else(|| interpolate(fallback, args))
        .unwrap_or_else(|| fallback.to_owned())
}

fn interpolate(mut rest: &str, args: &[(&str, &dyn Display)]) -> Option<String> {
    use std::fmt::Write;
    let mut result = String::with_capacity(rest.len());
    let mut used = vec![false; args.len()];
    while let Some((before, after)) = rest.split_once('{') {
        if before.contains('}') {
            return None;
        }
        let (name, tail) = after.split_once('}')?;
        let index = args.iter().position(|(id, _)| *id == name)?;
        used[index] = true;
        result.push_str(before);
        write!(result, "{}", args[index].1).ok()?;
        rest = tail;
    }
    result.push_str(rest);
    (!rest.contains('}') && used.into_iter().all(|v| v)).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_uses_the_full_module_key_and_ignores_empty_values() {
        let catalog = Catalog {
            tag: "test",
            name: "test",
            entries: &[("a.key", "A"), ("b.key", "B"), ("c.key", " ")],
        };
        assert_eq!(catalog.lookup("a.key"), Some("A"));
        assert_eq!(catalog.lookup("b.key"), Some("B"));
        assert_eq!(catalog.lookup("key"), None);
        assert_eq!(catalog.lookup("c.key"), None);
    }

    #[test]
    fn missing_messages_keep_source_and_unknown_locales_are_safe() {
        let locale: Locale = serde_json::from_str("\"xx-XX\"").unwrap();
        assert_eq!(locale.tag(), "zh-CN");
        assert_eq!(locale.text("missing.test", "原文"), "原文");
        let english = Locale::parse("en-us").unwrap();
        assert_eq!(serde_json::to_string(&english).unwrap(), "\"en-US\"");
    }

    #[test]
    fn arguments_can_move_but_never_change_the_template() {
        let args: &[(&str, &dyn Display)] = &[("name", &"{count}"), ("count", &7)];
        assert_eq!(interpolate("{count}: {name}", args).unwrap(), "7: {count}");
        assert!(interpolate("{count}", args).is_none());
        assert!(interpolate("{other}", args).is_none());
        assert!(interpolate("{count}: {name}}", args).is_none());
    }

    #[test]
    fn first_batch_locales_have_names_and_matching_workspace_catalogs() {
        let expected = ["zh-CN", "zh-TW", "en-US", "ja-JP", "ko-KR", "de-DE",
            "es-ES", "fr-FR", "ru-RU", "it-IT", "pt-BR", "id-ID"];
        let tags: Vec<_> = Locale::all().map(|locale| locale.tag()).collect();
        for tag in expected {
            assert!(tags.contains(&tag), "missing locale {tag}");
        }
        assert_eq!(tags.len(), expected.len(), "unexpected locale count");
        let zh = CATALOGS.iter().find(|catalog| catalog.tag == "zh-CN").unwrap();
        assert_eq!(zh.entries.len(), 55);
        for catalog in CATALOGS {
            assert!(!catalog.name.trim().is_empty(), "empty name for {}", catalog.tag);
            assert_eq!(catalog.entries.len(), zh.entries.len(), "catalog size for {}", catalog.tag);
            assert!(catalog.entries.iter().all(|&(_, value)| !value.trim().is_empty()),
                "empty message for {}", catalog.tag);
            for (key, value) in catalog.entries {
                let expects_error = *key == "workspace.saveError" || *key == "workspace.saveFailed";
                assert_eq!(value.matches("{error}").count(), usize::from(expects_error),
                    "placeholder mismatch for {} {key}", catalog.tag);
            }
        }
    }
}
