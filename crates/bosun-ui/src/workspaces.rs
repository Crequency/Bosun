use std::{
    io,
    path::{Path, PathBuf},
};

use bosun_core::Session;
use serde::{Deserialize, Serialize};

use crate::theme;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Workspaces {
    pub active: usize,
    pub entries: Vec<Workspace>,
    #[serde(default)]
    pub recent: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Workspace {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<crate::i18n::Locale>,
    pub session: Session,
    #[serde(default, skip_serializing_if = "WorkspaceAppearance::is_default")]
    pub appearance: WorkspaceAppearance,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WorkspaceAppearance {
    pub icon: WorkspaceIcon,
    pub icon_color: Option<u32>,
    pub theme: WorkspaceTheme,
    pub material: WorkspaceMaterial,
}

impl WorkspaceAppearance {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn icon_color(self, fallback: gpui::Rgba) -> gpui::Rgba {
        self.icon_color.map_or(fallback, gpui::rgb)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkspaceIcon {
    Folder,
    Project,
    Terminal,
    Document,
    Media,
    Archive,
    Star,
    Cloud,
    #[default]
    #[serde(other)]
    Workspace,
}

impl WorkspaceIcon {
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Workspace => "split-side-by-side",
            Self::Folder => "folder",
            Self::Project => "git-branch",
            Self::Terminal => "terminal",
            Self::Document => "document",
            Self::Media => "eye",
            Self::Archive => "archive",
            Self::Star => "star",
            Self::Cloud => "cloud",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkspaceTheme {
    System,
    Light,
    Dark,
    #[default]
    #[serde(other)]
    Inherit,
}

impl WorkspaceTheme {
    pub fn resolve(self, inherited: Option<bool>) -> Option<bool> {
        match self {
            Self::Inherit => inherited,
            Self::System => None,
            Self::Light => Some(false),
            Self::Dark => Some(true),
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Inherit | Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkspaceMaterial {
    Mica,
    Acrylic,
    Glow,
    Solid,
    #[default]
    #[serde(other)]
    Inherit,
}

impl WorkspaceMaterial {
    pub fn resolve(self, settings: &bosun_core::Settings) -> crate::backdrop::Backdrop {
        use crate::backdrop::Backdrop;
        match self {
            Self::Inherit => Backdrop::requested(settings),
            Self::Mica => Backdrop::Mica,
            Self::Acrylic => Backdrop::Acrylic,
            Self::Glow => Backdrop::Glow,
            Self::Solid => Backdrop::Solid,
        }
    }
}

impl Workspaces {
    fn path(session_file: &Path) -> PathBuf {
        session_file.with_file_name("workspaces.json")
    }

    pub fn load(session_file: Option<&Path>, legacy: &Session) -> (Self, bool) {
        if let Some(path) = session_file {
            match std::fs::read_to_string(Self::path(path)) {
                Ok(text) => match serde_json::from_str::<Self>(&text) {
                    Ok(mut book) if !book.entries.is_empty() => {
                        if book.active >= book.entries.len() {
                            book.active = 0;
                        }
                        book.normalize_recent();
                        return (book, true);
                    }
                    _ => eprintln!("[bosun] invalid workspaces file; using legacy session"),
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => eprintln!("[bosun] workspaces load failed: {error}"),
            }
        }
        (
            Self {
                active: 0,
                recent: vec![0],
                closed: Vec::new(),
                entries: vec![Workspace {
                    name: crate::tr_src!("workspaces", "默认工作区").into(),
                    locale: Default::default(),
                    session: legacy.clone(),
                    appearance: WorkspaceAppearance::default(),
                }],
            },
            false,
        )
    }

    fn normalize_recent(&mut self) {
        let mut seen = vec![false; self.entries.len()];
        self.closed
            .retain(|&index| index < self.entries.len() && index != self.active);
        for &index in &self.closed {
            seen[index] = true;
        }
        seen[self.active] = true;
        self.recent.retain(|&index| {
            seen.get_mut(index)
                .is_some_and(|entry| !std::mem::replace(entry, true))
        });
        self.recent.insert(0, self.active);
        self.recent.extend(
            seen.iter()
                .enumerate()
                .filter_map(|(index, &seen)| (!seen).then_some(index)),
        );
    }

    pub fn activate(&mut self, index: usize) {
        self.active = index;
        self.closed.retain(|&closed| closed != index);
        self.recent.retain(|&recent| recent != index);
        self.recent.insert(0, index);
    }

    pub fn close(&mut self, index: usize) -> bool {
        if !self.recent.contains(&index) || self.recent.len() <= 1 {
            return false;
        }
        self.recent.retain(|&recent| recent != index);
        self.closed.push(index);
        if self.active == index {
            self.activate(self.recent[0]);
        }
        true
    }

    pub fn current(&self) -> &Workspace {
        &self.entries[self.active]
    }

    /// 只对已加载或已保存的工作区调用。切换和编辑时的草稿不能改变当前语言。
    pub fn apply_locale(&self, settings: &bosun_core::Settings) -> bool {
        crate::i18n::activate(self.current().locale.unwrap_or_else(|| crate::i18n::global(settings)))
    }

    pub fn save(&self, session_file: Option<&Path>) -> io::Result<()> {
        let Some(session_file) = session_file else {
            return Ok(());
        };
        let path = Self::path(session_file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let bytes = if self.entries.iter().any(|entry| entry.session.has_batch_rename_drafts()) {
            let mut persistent = self.clone();
            for entry in &mut persistent.entries {
                entry.session.drop_batch_rename_drafts();
            }
            serde_json::to_vec_pretty(&persistent)?
        } else {
            serde_json::to_vec_pretty(self)?
        };
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }

    pub fn validate_name(&self, raw: &str, except: Option<usize>) -> Result<String, String> {
        let name = raw.trim();
        if name.is_empty() || name.chars().count() > 48 || name.chars().any(char::is_control) {
            return Err(crate::i18n::tr("workspace.nameRule", "工作区名称需为 1–48 个字符，且不能包含控制字符").to_owned());
        }
        let folded = name.to_lowercase();
        if self.entries.iter().enumerate().any(|(index, workspace)| {
            Some(index) != except && workspace.name.to_lowercase() == folded
        }) {
            return Err(crate::i18n::tr("workspace.nameExists", "已经有同名工作区").to_owned());
        }
        Ok(name.to_owned())
    }
}

pub(crate) fn restored_session(saved: &Session) -> Session {
    let mut session = saved.normalized();
    // Core 的会话兼容层沿用旧右栏宽度区间，工作区快照使用当前 UI 区间。
    if saved.shell.right.width.is_finite() {
        session.shell.right.width = saved.shell.right.width.clamp(
            f64::from(theme::RIGHT_CONTENT_MIN),
            f64::from(theme::RIGHT_CONTENT_MAX),
        );
    }
    session
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_languages_survive_save_close_and_reopen() {
        use crate::i18n::{current, Locale};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let legacy = Session::default();
        let (mut book, _) = Workspaces::load(None, &legacy);
        let mut second = book.current().clone();
        second.name = "B".into();
        second.locale = Locale::parse("en-US");
        book.entries.push(second);
        book.activate(1);
        book.save(Some(&path)).unwrap();
        let (mut restored, loaded) = Workspaces::load(Some(&path), &legacy);
        assert!(loaded);
        let mut settings = bosun_core::Settings::default();
        settings.set_clamped(bosun_core::settings::LANGUAGE, "zh-CN".into()).unwrap();
        restored.apply_locale(&settings);
        assert_eq!(current().tag(), "en-US");
        let mut draft = restored.clone();
        draft.activate(0);
        assert_eq!(current().tag(), "en-US");
        assert!(draft.apply_locale(&settings));
        assert_eq!(current().tag(), "zh-CN");
        assert!(restored.apply_locale(&settings));
        assert!(restored.close(1));
        assert!(restored.apply_locale(&settings));
        assert_eq!(current().tag(), "zh-CN");
        restored.activate(1);
        assert!(restored.apply_locale(&settings));
        assert_eq!(current().tag(), "en-US");
        assert!(!restored.apply_locale(&settings));

        let mut old = serde_json::to_value(&book).unwrap();
        old["entries"][0].as_object_mut().unwrap().remove("locale");
        let migrated: Workspaces = serde_json::from_value(old).unwrap();
        assert_eq!(migrated.entries[0].locale, None);
        book.activate(0);
        settings.set_clamped(bosun_core::settings::LANGUAGE, "en-US".into()).unwrap();
        book.apply_locale(&settings);
        assert_eq!(current().tag(), "en-US");
        settings.reset_to_defaults();
        assert_eq!(settings.text_value(bosun_core::settings::LANGUAGE), bosun_core::settings::LANGUAGE_SYSTEM);
        book.apply_locale(&settings);
        assert_eq!(current().tag(), crate::i18n::system_locale().tag());
    }

    #[test]
    fn combined_zoom_is_local_to_each_workspace_and_tab() {
        let (mut book, _) = Workspaces::load(None, &Session::default());
        book.entries.push(book.current().clone());
        for (i, entry) in book.entries.iter_mut().enumerate() {
            let pane = &mut entry.session.panes[0];
            pane.normalize();
            let tab = pane.active_tab_mut();
            tab.set_view_mode("combined");
            tab.combined_top_zoom = i as i32 + 2;
            tab.file_zoom_level = Some(i as i32 - 2);
            let mut second = tab.clone();
            second.combined_top_zoom = 5;
            second.file_zoom_level = Some(0);
            pane.tabs.push(second);
            pane.sync_active_tab();
        }
        let bytes = serde_json::to_vec(&book).unwrap();
        let mut restored: Workspaces = serde_json::from_slice(&bytes).unwrap();
        for i in [1, 0, 1] {
            restored.activate(i);
            let session = restored_session(&restored.current().session);
            let pane = &session.panes[0];
            assert_eq!(pane.view_mode(), "combined");
            assert_eq!(pane.file_zoom_level, i as i32 - 2);
            assert_eq!(pane.active_tab().combined_top_zoom, i as i32 + 2);
            assert_eq!(pane.active_tab().combined_bottom_zoom, i as i32 - 2);
            assert_eq!(pane.tabs[1].combined_top_zoom, 5);
            assert_eq!(pane.tabs[1].combined_bottom_zoom, 0);
        }
    }
}
