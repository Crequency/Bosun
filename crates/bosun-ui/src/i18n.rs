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

/// 全局语言设置的 UI 选择：None 表示“跟随系统”；Some 是用户显式选择的受支持 locale。
pub(crate) fn global_choice(settings: &bosun_core::Settings) -> Option<Locale> {
    let tag = settings.text_value(bosun_core::settings::LANGUAGE);
    let tag = tag.trim();
    if tag.eq_ignore_ascii_case(bosun_core::settings::LANGUAGE_SYSTEM) {
        None
    } else {
        Some(Locale::parse(tag).unwrap_or_else(fallback_locale))
    }
}

pub(crate) fn global(settings: &bosun_core::Settings) -> Locale {
    global_choice(settings).unwrap_or_else(system_locale)
}

fn fallback_locale() -> Locale {
    Locale::parse("en-US").expect("build.rs includes en-US")
}

/// 把 Windows 当前用户 locale 映射到受支持 locale；不支持则回退 en-US。
pub(crate) fn resolve_system_locale(tag: &str) -> Locale {
    let normalized = tag.trim().replace('_', "-").to_ascii_lowercase();
    if normalized.is_empty() {
        return fallback_locale();
    }
    if let Some(locale) = Locale::parse(&normalized) {
        return locale;
    }
    let language = normalized.split('-').next().unwrap_or("");
    if language == "zh" {
        // Windows 可能返回 zh-Hans-CN / zh-Hant-TW 这样的脚本+地区形式。
        let traditional = normalized
            .split('-')
            .skip(1)
            .any(|part| matches!(part, "hant" | "tw" | "hk" | "mo"));
        return Locale::parse(if traditional { "zh-TW" } else { "zh-CN" }).unwrap();
    }
    // 同语言的其它地区版本（如 de-AT、en-GB）选该语言的受支持 locale。
    Locale::all()
        .find(|locale| {
            locale.tag().split('-').next().is_some_and(|code| code.eq_ignore_ascii_case(language))
        })
        .unwrap_or_else(fallback_locale)
}

/// 读取 Windows 当前用户默认 locale，并按支持列表解析（不支持回退 en-US）。
pub(crate) fn system_locale() -> Locale {
    resolve_system_locale(&bosun_win::locale::user_default_locale_name().unwrap_or_default())
}

pub(crate) fn activate(locale: Locale) -> bool {
    ACTIVE.replace(locale) != locale
}

/// 静态标签不分配字符串，兼容 GPUI 的 `&'static str` 和现有菜单、工具提示。
pub fn tr(key: &str, fallback: &'static str) -> &'static str {
    current().text(key, fallback)
}

/// 动态来源（菜单数据表里的原文）在显示边界按「模块.原文」查词；未命中返回 None。
pub fn lookup_dynamic(module: &str, text: &str) -> Option<&'static str> {
    let key = format!("{module}.{text}");
    let found = current().text(&key, "");
    (!found.is_empty()).then_some(found)
}

/// 面向已审计的 UI 原文自动迁移：模块名 + 原文作为稳定 key，原文同时是回退值。
#[macro_export]
macro_rules! tr_src {
    ($module:literal, $text:literal) => {
        $crate::i18n::tr(concat!($module, ".", $text), $text)
    };
}

/// 动态文案沿用原文作 key，fallback 是归一化后的 `{name}` 模板。
#[macro_export]
macro_rules! tr_src_args {
    ($module:literal, $key:literal, $fallback:literal, $args:expr) => {
        $crate::i18n::tr_args(concat!($module, ".", $key), $fallback, $args)
    };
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

    fn placeholder_names(text: &str) -> Vec<&str> {
        let mut names: Vec<&str> = text
            .split('{')
            .skip(1)
            .filter_map(|piece| piece.split_once('}').map(|(name, _)| name))
            .collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn first_batch_locales_have_names_and_complete_matching_catalogs() {
        let expected = ["zh-CN", "zh-TW", "en-US", "ja-JP", "ko-KR", "de-DE",
            "es-ES", "fr-FR", "ru-RU", "it-IT", "pt-BR", "id-ID"];
        let tags: Vec<_> = Locale::all().map(|locale| locale.tag()).collect();
        for tag in expected {
            assert!(tags.contains(&tag), "missing locale {tag}");
        }
        assert_eq!(tags.len(), expected.len(), "unexpected locale count");
        let zh = CATALOGS.iter().find(|catalog| catalog.tag == "zh-CN").unwrap();
        assert!(zh.entries.len() >= 55, "workspace catalog unexpectedly small");
        assert!(zh.entries.iter().any(|(key, _)| *key == "workspace.saveError"));
        for catalog in CATALOGS {
            assert!(!catalog.name.trim().is_empty(), "empty name for {}", catalog.tag);
            assert_eq!(catalog.entries.len(), zh.entries.len(), "catalog size for {}", catalog.tag);
            for (index, (key, value)) in catalog.entries.iter().enumerate() {
                let (zh_key, zh_value) = zh.entries[index];
                assert_eq!(*key, zh_key, "catalog key order for {}", catalog.tag);
                assert!(!value.trim().is_empty(), "empty message for {} {key}", catalog.tag);
                assert_eq!(placeholder_names(value), placeholder_names(zh_value),
                    "placeholder mismatch for {} {key}", catalog.tag);
            }
        }
    }


    #[test]
    fn system_locale_resolution_prefers_supported_variant_and_falls_back_to_en_us() {
        assert_eq!(resolve_system_locale("zh-CN").tag(), "zh-CN");
        assert_eq!(resolve_system_locale("zh-TW").tag(), "zh-TW");
        assert_eq!(resolve_system_locale("zh-Hans-CN").tag(), "zh-CN");
        assert_eq!(resolve_system_locale("zh-Hant-HK").tag(), "zh-TW");
        assert_eq!(resolve_system_locale("en-US").tag(), "en-US");
        assert_eq!(resolve_system_locale("en-GB").tag(), "en-US");
        assert_eq!(resolve_system_locale("de-AT").tag(), "de-DE");
        assert_eq!(resolve_system_locale("pt-PT").tag(), "pt-BR");
        assert_eq!(resolve_system_locale("ar-SA").tag(), "en-US");
        assert_eq!(resolve_system_locale("").tag(), "en-US");
    }

    #[test]
    fn global_choice_distinguishes_follow_system_from_explicit_locale() {
        let mut settings = bosun_core::Settings::defaults();
        assert_eq!(settings.text_value(bosun_core::settings::LANGUAGE), bosun_core::settings::LANGUAGE_SYSTEM);
        assert_eq!(global_choice(&settings), None);
        assert_eq!(global(&settings), system_locale());
        settings.set_clamped(bosun_core::settings::LANGUAGE, "en-US".into()).unwrap();
        assert_eq!(global_choice(&settings), Some(Locale::parse("en-US").unwrap()));
        assert_eq!(global(&settings).tag(), "en-US");
    }

}
