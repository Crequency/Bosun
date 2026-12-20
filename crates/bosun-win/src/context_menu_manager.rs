//! Explorer menu registrations. Changes are per-user markers; registrations and
//! existing Windows/application disable flags are left intact.

use std::{collections::BTreeMap, io, sync::Mutex};

use windows::{
    Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHLoadIndirectString},
    core::PCWSTR,
};
use winreg::{RegKey, enums::*};

const CLASSES: &str = r"Software\Classes";
const BLOCKED: &str = r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";
const FILE_EXTS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
const MARKER: &str = "Disabled by Bosun (context menu manager)";
const LEGACY_DISABLE: &str = "LegacyDisable";
static WRITE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    File,
    Folder,
    FileAndFolder,
    Background,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Self::File => "文件",
            Self::Folder => "文件夹",
            Self::FileAndFolder => "文件 / 文件夹",
            Self::Background => "目录背景",
        }
    }

    pub fn includes(self, filter: Self) -> bool {
        self == filter || self == Self::FileAndFolder && matches!(filter, Self::File | Self::Folder)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Enabled,
    DisabledByBosun,
    DisabledExternally,
    Unavailable,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Enabled => "已启用",
            Self::DisabledByBosun => "已停用",
            Self::DisabledExternally => "外部已停用",
            Self::Unavailable => "仅查看",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Change {
    Disable,
    Enable,
    Restore,
}

impl Change {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disable => "停用",
            Self::Enable => "启用",
            Self::Restore => "恢复默认",
        }
    }

    pub fn allowed(self, state: State) -> bool {
        matches!(
            (self, state),
            (Self::Disable, State::Enabled)
                | (Self::Enable | Self::Restore, State::DisabledByBosun)
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    path: String,
    pub name: String,
    pub scope: Scope,
    pub source: &'static str,
    pub state: State,
    handler: bool,
    clsid: Option<String>,
}

impl Entry {
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn is_handler(&self) -> bool {
        self.handler
    }

    pub fn clsid(&self) -> Option<&str> {
        self.clsid.as_deref()
    }
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn open(root: &RegKey, path: &str) -> io::Result<Option<RegKey>> {
    optional(root.open_subkey_with_flags(path, KEY_READ))
}

fn has(key: Option<&RegKey>, value: &str) -> io::Result<bool> {
    key.map_or(Ok(false), |key| {
        optional(key.get_raw_value(value)).map(|value| value.is_some())
    })
}

fn marker_state(key: Option<&RegKey>, value: &str) -> io::Result<State> {
    Ok(if !has(key, value)? {
        State::Enabled
    } else if key
        .and_then(|key| key.get_value::<String, _>(value).ok())
        .as_deref()
        == Some(MARKER)
    {
        State::DisabledByBosun
    } else {
        State::DisabledExternally
    })
}

fn text(key: &RegKey, value: &str) -> Option<String> {
    key.get_value::<String, _>(value)
        .ok()
        .filter(|text| !text.trim().is_empty())
}

fn menu_name(value: String) -> Option<String> {
    if !value.starts_with('@') {
        return Some(value);
    }
    // Resolve Windows resource labels without opening third-party or network
    // paths just to populate the list.
    let lower = value.to_ascii_lowercase();
    let rest = lower.strip_prefix(r"@%systemroot%\system32\")?;
    let (file, _) = rest.rsplit_once(',')?;
    if file.contains(['\\', '/', ':']) {
        return None;
    }
    let wide: Vec<_> = value.encode_utf16().chain(Some(0)).collect();
    let mut result = [0; 512];
    unsafe { SHLoadIndirectString(PCWSTR(wide.as_ptr()), &mut result, None) }.ok()?;
    let end = result.iter().position(|unit| *unit == 0)?;
    (end != 0).then(|| String::from_utf16_lossy(&result[..end]))
}

fn remove_menu_accelerators(label: &str) -> String {
    let mut chars = label.chars().peekable();
    let mut name = String::with_capacity(label.len());
    while let Some(ch) = chars.next() {
        if ch != '&' || chars.next_if_eq(&'&').is_some() || chars.peek().is_none() {
            name.push(ch);
        }
    }
    name
}

struct Registrations {
    effective: RegKey,
    user: RegKey,
    machine: RegKey,
    user_blocked: Option<RegKey>,
    machine_blocked: Option<RegKey>,
}

impl Registrations {
    fn load() -> io::Result<Self> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
        Ok(Self {
            effective: RegKey::predef(HKEY_CLASSES_ROOT),
            user_blocked: open(&user, BLOCKED)?,
            machine_blocked: open(&machine, BLOCKED)?,
            user,
            machine,
        })
    }

    fn entry(&self, path: String, scope: Scope, handler: bool) -> io::Result<Option<Entry>> {
        let Some(effective) = open(&self.effective, &path)? else {
            return Ok(None);
        };
        let full_path = format!(r"{CLASSES}\{path}");
        let user = open(&self.user, &full_path)?;
        let machine = open(&self.machine, &full_path)?;
        let user_registration =
            if let Some(key) = user.as_ref().filter(|_| !handler && machine.is_some()) {
                let info = key.query_info()?;
                let only_marker = info.values == 1
                    && marker_state(Some(key), LEGACY_DISABLE)? == State::DisabledByBosun;
                info.sub_keys != 0 || info.values != 0 && !only_marker
            } else {
                user.is_some()
            };
        let source = match (user_registration, machine.is_some()) {
            (true, true) => "当前用户 / 本机",
            (true, false) => "当前用户",
            _ => "本机",
        };
        let registry_name = path.rsplit('\\').next().unwrap_or(&path);
        let clsid = handler
            .then(|| {
                let value = text(&effective, "").unwrap_or_else(|| registry_name.to_owned());
                uuid::Uuid::parse_str(value.trim())
                    .ok()
                    .map(|id| id.braced().to_string().to_uppercase())
            })
            .flatten();
        let (name, mut state) = if handler {
            if let Some(clsid) = &clsid {
                let friendly = open(&self.effective, &format!(r"CLSID\{clsid}"))?
                    .as_ref()
                    .and_then(|key| text(key, ""))
                    .and_then(menu_name);
                let local = marker_state(self.user_blocked.as_ref(), clsid)?;
                let state = if local != State::DisabledByBosun
                    && has(self.machine_blocked.as_ref(), clsid)?
                {
                    State::DisabledExternally
                } else {
                    local
                };
                (friendly, state)
            } else {
                (None, State::Unavailable)
            }
        } else {
            let local = marker_state(user.as_ref(), LEGACY_DISABLE)?;
            let external = has(Some(&effective), "ProgrammaticAccessOnly")?
                || has(Some(&effective), LEGACY_DISABLE)?;
            let state = if local != State::DisabledByBosun && external {
                State::DisabledExternally
            } else {
                local
            };
            let name = text(&effective, "MUIVerb")
                .and_then(menu_name)
                .or_else(|| text(&effective, "").and_then(menu_name))
                .map(|label| remove_menu_accelerators(&label));
            (name, state)
        };
        if user.is_none() && machine.is_none() {
            state = State::Unavailable;
        }
        Ok(Some(Entry {
            name: name.unwrap_or_else(|| registry_name.to_owned()),
            path,
            scope,
            state,
            source,
            handler,
            clsid,
        }))
    }

    fn classes(&self) -> io::Result<BTreeMap<String, Scope>> {
        let mut classes = BTreeMap::from([
            ("*".into(), Scope::File),
            ("AllFilesystemObjects".into(), Scope::FileAndFolder),
            ("Directory".into(), Scope::Folder),
            ("Folder".into(), Scope::Folder),
            (r"Directory\Background".into(), Scope::Background),
        ]);
        for extension in self
            .effective
            .enum_keys()
            .filter_map(Result::ok)
            .filter(|key| key.starts_with('.'))
        {
            let Some(key) = open(&self.effective, &extension)? else {
                continue;
            };
            let choice = open(&self.user, &format!(r"{FILE_EXTS}\{extension}\UserChoice"))?;
            if let Some(prog_id) = choice
                .as_ref()
                .and_then(|key| text(key, "ProgId"))
                .or_else(|| text(&key, ""))
                .filter(|id| !id.contains('\\'))
            {
                classes.entry(prog_id).or_insert(Scope::File);
            }
            classes.entry(extension).or_insert(Scope::File);
        }
        if let Some(associations) = open(&self.effective, "SystemFileAssociations")? {
            for class in associations.enum_keys().filter_map(Result::ok) {
                classes.insert(format!(r"SystemFileAssociations\{class}"), Scope::File);
            }
        }
        // ProgIDs may appear in several associations with different casing.
        let mut seen = std::collections::BTreeSet::new();
        classes.retain(|class, _| seen.insert(class.to_lowercase()));
        Ok(classes)
    }

    fn entries(&self) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for (class, scope) in self.classes()? {
            for (branch, handler) in [("shell", false), (r"shellex\ContextMenuHandlers", true)] {
                let path = format!(r"{class}\{branch}");
                if let Some(branch) = open(&self.effective, &path)? {
                    for name in branch.enum_keys() {
                        if let Some(entry) =
                            self.entry(format!(r"{path}\{}", name?), scope, handler)?
                        {
                            entries.push(entry);
                        }
                    }
                }
            }
        }
        entries.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.path.to_lowercase()));
        Ok(entries)
    }
}

pub fn list() -> io::Result<Vec<Entry>> {
    Registrations::load()?.entries()
}

fn write_marker(root: &RegKey, path: &str, value: &str, change: Change) -> io::Result<()> {
    let stale = || io::Error::other("此项的停用状态已变化，请刷新列表后重试");
    match change {
        Change::Disable => {
            let (key, _) = root.create_subkey_with_flags(path, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
            if marker_state(Some(&key), value)? != State::Enabled {
                return Err(stale());
            }
            key.set_value(value, &MARKER)
        }
        Change::Enable | Change::Restore => {
            let key = root.open_subkey_with_flags(path, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
            if marker_state(Some(&key), value)? != State::DisabledByBosun {
                return Err(stale());
            }
            key.delete_value(value)
        }
    }
}

pub fn apply(entry: &Entry, change: Change) -> io::Result<()> {
    let _guard = WRITE
        .lock()
        .map_err(|_| io::Error::other("无法锁定右键菜单管理状态"))?;
    let registrations = Registrations::load()?;
    let current = registrations.entry(entry.path.clone(), entry.scope, entry.handler)?;
    if current.as_ref() != Some(entry) || !change.allowed(entry.state) {
        return Err(io::Error::other("菜单登记已变化或无法修改，请刷新列表"));
    }
    if let Some(clsid) = entry.clsid() {
        write_marker(&registrations.user, BLOCKED, clsid, change)?;
    } else {
        write_marker(
            &registrations.user,
            &format!(r"{CLASSES}\{}", entry.path),
            LEGACY_DISABLE,
            change,
        )?;
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels_keep_escaped_ampersands() {
        assert_eq!(remove_menu_accelerators("&Copy && &Paste"), "Copy & Paste");
        assert_eq!(remove_menu_accelerators("保存(&S)"), "保存(S)");
    }

    #[test]
    fn only_bosun_markers_are_reversible() {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let path = format!(
            r"Software\Bosun\Tests\ContextMenuManager\{}",
            uuid::Uuid::new_v4()
        );
        let (key, _) = user.create_subkey(&path).unwrap();
        key.set_value("MUIVerb", &"Original name").unwrap();
        key.set_value(LEGACY_DISABLE, &"external").unwrap();
        assert!(write_marker(&user, &path, LEGACY_DISABLE, Change::Disable).is_err());
        assert!(write_marker(&user, &path, LEGACY_DISABLE, Change::Enable).is_err());
        assert_eq!(text(&key, LEGACY_DISABLE).as_deref(), Some("external"));
        key.delete_value(LEGACY_DISABLE).unwrap();

        write_marker(&user, &path, LEGACY_DISABLE, Change::Disable).unwrap();
        assert_eq!(
            marker_state(Some(&key), LEGACY_DISABLE).unwrap(),
            State::DisabledByBosun
        );
        write_marker(&user, &path, LEGACY_DISABLE, Change::Restore).unwrap();
        assert_eq!(
            marker_state(Some(&key), LEGACY_DISABLE).unwrap(),
            State::Enabled
        );
        assert_eq!(text(&key, "MUIVerb").as_deref(), Some("Original name"));
        drop(key);
        user.delete_subkey(&path).unwrap();
    }
}
