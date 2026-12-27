use bosun_core::{extended_path, undo::BatchRenameItem};
use regex::{Captures, RegexBuilder};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    ops::Range,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use uuid::Uuid;
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{FILETIME, HANDLE, SYSTEMTIME},
        Storage::FileSystem::{
            GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            MOVE_FILE_FLAGS,
        },
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    },
};

const MAX_ITEMS: usize = 20_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    Full,
    Stem,
    Extension,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    #[default]
    Original,
    Lower,
    Upper,
    Sentence,
    Words,
}

#[derive(Clone)]
pub struct Rules {
    pub regex: bool,
    pub all: bool,
    pub sensitive: bool,
    pub files: bool,
    pub folders: bool,
    pub number: bool,
    pub random: bool,
    pub photo: bool,
    pub scope: Scope,
    pub case: Case,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            regex: false,
            all: false,
            sensitive: false,
            files: true,
            folders: true,
            number: false,
            random: false,
            photo: false,
            scope: Scope::Full,
            case: Case::Original,
        }
    }
}

pub struct Source {
    pub path: PathBuf,
    pub name: String,
    directory: bool,
    created: Option<SYSTEMTIME>,
    identity: (u32, u64, u64),
}

pub struct Row {
    pub original: String,
    pub path: PathBuf,
    pub directory: bool,
    pub renamed: Option<String>,
    pub error: Option<String>,
    pub matches: Vec<Range<usize>>,
    identity: (u32, u64, u64),
}

pub struct Preview {
    pub rows: Vec<Row>,
    pub capture_names: Vec<Option<String>>,
}

impl Row {
    pub fn change(&self) -> Option<BatchRenameItem> {
        Some(BatchRenameItem {
            path: self.path.clone(),
            name: self.renamed.clone()?,
            identity: self.identity,
        })
    }
}

impl From<&Source> for Row {
    fn from(source: &Source) -> Self {
        Self {
            original: source.name.clone(),
            path: source.path.clone(),
            directory: source.directory,
            renamed: None,
            error: None,
            matches: Vec::new(),
            identity: source.identity,
        }
    }
}

fn key(path: &Path) -> String {
    path.to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_uppercase()
}

fn long(path: &Path) -> PathBuf {
    PathBuf::from(extended_path(&path.to_string_lossy()))
}

pub fn display_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
    }
}

pub fn scan(paths: &[String], recursive: bool) -> Result<Vec<Source>, String> {
    let mut stack: Vec<PathBuf> = paths.iter().rev().map(PathBuf::from).collect();
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    while let Some(path) = stack.pop() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("无法处理路径 {}", path.display()))?;
        let parent = path
            .parent()
            .filter(|_| path.is_absolute())
            .ok_or("请选择普通文件或文件夹")?;
        // Resolve aliases in the parent while leaving the selected link itself intact.
        let parent = fs::canonicalize(long(parent))
            .map_err(|error| format!("{}：{error}", parent.display()))?;
        let path = parent.join(name);
        if !seen.insert(path.clone()) {
            continue;
        }
        if found.len() == MAX_ITEMS {
            return Err(format!("超过 {MAX_ITEMS} 项，请缩小选择范围"));
        }
        let meta =
            fs::symlink_metadata(&path).map_err(|error| format!("{}：{error}", path.display()))?;
        let directory = meta.is_dir();
        found.push(Source {
            identity: identity(&path).map_err(|error| format!("{}：{error}", path.display()))?,
            path: path.clone(),
            name: name.into(),
            directory,
            created: local_time(meta.creation_time()),
        });
        if recursive && directory && meta.file_attributes() & 0x400 == 0 {
            let mut children = fs::read_dir(&path)
                .and_then(|entries| {
                    entries
                        .map(|entry| entry.map(|entry| entry.path()))
                        .collect::<io::Result<Vec<_>>>()
                })
                .map_err(|error| format!("{}：{error}", path.display()))?;
            children.sort_unstable();
            stack.extend(children.into_iter().rev());
        }
    }
    Ok(found)
}

pub fn preview(
    sources: &[Source],
    search: &str,
    replacement: &str,
    rules: &Rules,
    seed: u64,
    excluded: &HashSet<PathBuf>,
) -> Result<Preview, String> {
    let regex = if search.is_empty() {
        None
    } else {
        let pattern = if rules.regex {
            search.to_owned()
        } else {
            regex::escape(search)
        };
        Some(
            RegexBuilder::new(&pattern)
                .case_insensitive(!rules.sensitive)
                .build()
                .map_err(|error| error.to_string())?,
        )
    };
    let mut index = 0_i64;
    let mut rows = Vec::with_capacity(sources.len());
    for source in sources {
        let mut row = Row::from(source);
        if !excluded.contains(&source.path)
            && if source.directory {
                rules.folders
            } else {
                rules.files
            }
        {
            let full = source.name.as_str();
            let extension = (!source.directory)
                .then(|| Path::new(full).extension().and_then(|part| part.to_str()))
                .flatten();
            let (stem, suffix) =
                extension.map_or((full, ""), |ext| full.split_at(full.len() - ext.len() - 1));
            let input = match rules.scope {
                Scope::Full => Some((full, 0)),
                Scope::Stem => Some((stem, 0)),
                Scope::Extension => extension
                    .filter(|ext| !ext.is_empty())
                    .map(|ext| (ext, stem.len() + 1)),
            };
            if let Some((input, offset)) = input {
                let matched = regex.as_ref().is_some_and(|regex| regex.is_match(input));
                if matched || (search.is_empty() && rules.case != Case::Original) {
                    let output = if let Some(regex) = &regex {
                        let (template, missing) =
                            expand_tokens(replacement, source, index, rules, seed);
                        if let Some(token) = missing {
                            row.error = Some(format!("缺少照片元数据 {token}"));
                        }
                        // `matches` carries byte ranges into the row's original name. Each
                        // scope decides where `input` is sliced from, so every hit is shifted by
                        // `offset` to stay in the same coordinate space as the full name. A
                        // zero-width hit is still replaced (anchors are useful for prefixes and
                        // suffixes) but cannot be drawn, so it never becomes a highlight.
                        regex
                            .replacen(input, usize::from(!rules.all), |caps: &Captures<'_>| {
                                if let Some(hit) =
                                    caps.get(0).filter(|hit| hit.start() != hit.end())
                                {
                                    row.matches.push(offset + hit.start()..offset + hit.end());
                                }
                                if rules.regex {
                                    let mut expanded = String::new();
                                    caps.expand(&template, &mut expanded);
                                    expanded
                                } else {
                                    template.clone()
                                }
                            })
                            .into_owned()
                    } else {
                        input.to_owned()
                    };
                    let output = format_case(output, rules.case);
                    let output = match rules.scope {
                        Scope::Full => output,
                        Scope::Stem => format!("{output}{suffix}"),
                        Scope::Extension if output.is_empty() => stem.to_owned(),
                        Scope::Extension => format!("{stem}.{output}"),
                    };
                    if output != full {
                        if row.error.is_none() {
                            row.error = validate_name(&output).err().map(str::to_owned);
                        }
                        row.renamed = Some(output);
                        index += 1;
                    }
                }
            }
        }
        rows.push(row);
    }
    let changes: Vec<_> = rows
        .iter()
        .filter(|row| row.error.is_none())
        .filter_map(Row::change)
        .collect();
    let mut errors = conflicts(&changes);
    for row in &mut rows {
        if row.error.is_none() {
            row.error = errors.remove(&row.path);
        }
    }
    let capture_names = regex
        .filter(|_| rules.regex)
        .map(|regex| {
            regex
                .capture_names()
                .map(|name| name.map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok(Preview {
        rows,
        capture_names,
    })
}

fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.encode_utf16().count() > 255
        || name.chars().any(|c| c < ' ' || "\\/:*?\"<>|".contains(c))
    {
        return Err("无效的 Windows 文件名");
    }
    let first = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let numbered = first
        .strip_prefix("COM")
        .or_else(|| first.strip_prefix("LPT"));
    if matches!(
        first.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered.is_some_and(|n| {
        matches!(
            n,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    }) {
        return Err("Windows 保留名称");
    }
    Ok(())
}

fn conflicts(items: &[BatchRenameItem]) -> HashMap<PathBuf, String> {
    let sources: HashMap<_, _> = items
        .iter()
        .map(|item| (key(&item.path), item.identity))
        .collect();
    let mut destinations = HashMap::<String, &Path>::new();
    let mut errors = HashMap::new();
    for item in items {
        let target = item.path.with_file_name(&item.name);
        let target_key = key(&target);
        if let Some(other) = destinations.insert(target_key.clone(), &item.path) {
            errors.insert(other.to_owned(), "同一目录中有重复的目标名称".into());
            errors.insert(item.path.clone(), "同一目录中有重复的目标名称".into());
        } else {
            match fs::symlink_metadata(&target) {
                Ok(_)
                    if sources
                        .get(&target_key)
                        .is_some_and(|old| identity(&target).ok().as_ref() == Some(old)) => {}
                Ok(_) => {
                    errors.insert(item.path.clone(), "目标名称已被占用".into());
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    errors.insert(item.path.clone(), format!("无法核对目标：{error}"));
                }
            }
        }
    }
    errors
}

fn format_case(text: String, case: Case) -> String {
    match case {
        Case::Original => text,
        Case::Lower => text.to_lowercase(),
        Case::Upper => text.to_uppercase(),
        Case::Sentence | Case::Words => {
            let mut first = true;
            let mut result = String::new();
            for c in text.chars() {
                if c.is_alphabetic() {
                    if first {
                        result.extend(c.to_uppercase());
                    } else {
                        result.extend(c.to_lowercase());
                    }
                    first = false;
                } else {
                    result.push(c);
                    if case == Case::Words && !c.is_alphanumeric() {
                        first = true;
                    }
                }
            }
            result
        }
    }
}

fn expand_tokens(
    template: &str,
    source: &Source,
    index: i64,
    rules: &Rules,
    seed: u64,
) -> (String, Option<String>) {
    let mut rest = template;
    let mut result = String::new();
    let mut photo = None;
    let mut missing = None;
    while let Some(offset) = rest.find('$') {
        result.push_str(&rest[..offset]);
        rest = &rest[offset..];
        let position = template.len() - rest.len();
        if rest.starts_with("$$") {
            result.push_str(if rules.regex { "$$" } else { "$" });
            rest = &rest[2..];
            continue;
        }
        if let Some((token, tail)) = rest
            .strip_prefix("${")
            .and_then(|text| text.split_once('}'))
        {
            // `${...}` is one of our variables only when it parses as a counter or a
            // random token; anything else is left for the regex expander as a named
            // capture reference.
            if variable_syntax(token) {
                let value = rules
                    .random
                    .then(|| random_token(token, position, &source.path, seed))
                    .flatten()
                    .or_else(|| rules.number.then(|| counter(token, index)).flatten());
                match value {
                    Some(value) => result.push_str(&value),
                    // A disabled or malformed variable stays visible. In regex mode an
                    // unresolved `$name` would otherwise be swallowed by `Captures::expand`.
                    None => result.push_str(&literal(&rest[..token.len() + 3], rules.regex)),
                }
                rest = tail;
                continue;
            }
        }
        if let Some(token) = date_token_name(rest) {
            let value = source
                .created
                .as_ref()
                .and_then(|date| date_value(token, date));
            match value {
                Some(value) => result.push_str(&value),
                // No creation time (or a field out of range): keep the token literal.
                None => result.push_str(&literal(&rest[..token.len()], rules.regex)),
            }
            rest = &rest[token.len()..];
            continue;
        }
        if let Some((token, property)) = photo_property(rest) {
            if rules.photo {
                let reader = photo.get_or_insert_with(|| PhotoProperties::open(&source.path));
                if let Some(value) = reader
                    .as_ref()
                    .and_then(|reader| reader.value(property, token))
                {
                    // Property handlers can format fractions and dates with filename separators.
                    let value = value.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
                    if rules.regex {
                        result.push_str(&value.replace('$', "$$"));
                    } else {
                        result.push_str(&value);
                    }
                } else {
                    missing = Some(token.to_owned());
                    result.push_str(&literal(token, rules.regex));
                }
            } else {
                // Photo variables are off: the token is plain text, not a capture reference.
                result.push_str(&literal(token, rules.regex));
            }
            rest = &rest[token.len()..];
            continue;
        }
        if rules.regex {
            if let Some(tail) = rest.strip_prefix("$&") {
                result.push_str("${0}");
                rest = tail;
                continue;
            }
            let digits = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                result.push_str("${");
                result.push_str(&rest[1..=digits]);
                result.push('}');
                rest = &rest[digits + 1..];
                continue;
            }
        }
        result.push('$');
        rest = &rest[1..];
    }
    result.push_str(rest);
    (result, missing)
}

/// Keeps a token the user typed visible when it cannot be expanded. In regex mode the
/// replacement text goes through `Captures::expand`, which drops unresolved `$name`
/// references; escaping the `$` makes the literal survive instead of disappearing.
fn literal(text: &str, regex: bool) -> String {
    if regex {
        text.replace('$', "$$")
    } else {
        text.to_owned()
    }
}

/// Whether `${...}` is one of our variables rather than a named capture reference.
fn variable_syntax(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token == "ruuidv4"
        || token.split_once('=').is_some_and(|(kind, _)| {
            matches!(kind, "rstringalnum" | "rstringalpha" | "rstringdigit")
        })
    {
        return true;
    }
    let mut parts = token.split(';').filter(|part| !part.is_empty()).peekable();
    parts.peek().is_some()
        && parts.all(|part| {
            part.split_once('=')
                .is_some_and(|(name, _)| matches!(name, "start" | "increment" | "padding"))
        })
}

fn photo_property(text: &str) -> Option<(&str, &'static str)> {
    if let Some(fragment) = text.strip_prefix("$DATE_TAKEN_") {
        let len = fragment.bytes().take_while(u8::is_ascii_alphabetic).count();
        if matches!(
            &fragment[..len],
            "YYYY" | "YY" | "MM" | "DD" | "HH" | "mm" | "SS"
        ) {
            return Some((&text[..12 + len], "System.Photo.DateTaken"));
        }
    }
    [
        ("$CAMERA_MAKE", "System.Photo.CameraManufacturer"),
        ("$CAMERA_MODEL", "System.Photo.CameraModel"),
        ("$LENS", "System.Photo.LensModel"),
        ("$ISO", "System.Photo.ISOSpeed"),
        ("$APERTURE", "System.Photo.FNumber"),
        ("$SHUTTER", "System.Photo.ExposureTime"),
        ("$FOCAL", "System.Photo.FocalLength"),
        ("$FLASH", "System.Photo.Flash"),
        ("$WIDTH", "System.Image.HorizontalSize"),
        ("$HEIGHT", "System.Image.VerticalSize"),
        ("$AUTHOR", "System.Author"),
        ("$COPYRIGHT", "System.Copyright"),
        ("$LATITUDE", "System.GPS.Latitude"),
        ("$LONGITUDE", "System.GPS.Longitude"),
        ("$ALTITUDE", "System.GPS.Altitude"),
        ("$EXPOSURE_BIAS", "System.Photo.ExposureBias"),
        ("$ORIENTATION", "System.Photo.Orientation"),
        ("$COLOR_SPACE", "System.Image.ColorSpace"),
    ]
    .into_iter()
    .find(|(token, _)| {
        text.strip_prefix(token)
            .is_some_and(|tail| !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    })
}

struct PhotoProperties {
    store: Option<windows_photo::Win32::UI::Shell::PropertiesSystem::IPropertyStore>,
    uninitialize: bool,
}

impl PhotoProperties {
    fn open(path: &Path) -> Option<Self> {
        use windows_photo::Win32::{
            System::Com::{CoInitializeEx, COINIT_MULTITHREADED},
            UI::Shell::PropertiesSystem::{SHGetPropertyStoreFromParsingName, GPS_DEFAULT},
        };
        let path = display_path(path);
        let wide: Vec<_> = std::ffi::OsStr::new(&path)
            .encode_wide()
            .chain([0])
            .collect();
        let mut reader = Self {
            store: None,
            uninitialize: unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok(),
        };
        reader.store = Some(
            unsafe {
                SHGetPropertyStoreFromParsingName(
                    windows_photo::core::PCWSTR(wide.as_ptr()),
                    None,
                    GPS_DEFAULT,
                )
            }
            .ok()?,
        );
        Some(reader)
    }

    fn value(&self, property: &str, token: &str) -> Option<String> {
        use windows_photo::Win32::{
            Foundation::PROPERTYKEY,
            System::Com::{
                CoTaskMemFree,
                StructuredStorage::{
                    PropVariantClear, PropVariantToFileTime, PropVariantToStringAlloc,
                },
            },
            UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName,
        };
        let wide: Vec<_> = property.encode_utf16().chain([0]).collect();
        let mut key = PROPERTYKEY::default();
        unsafe {
            PSGetPropertyKeyFromName(windows_photo::core::PCWSTR(wide.as_ptr()), &mut key).ok()?;
            let mut value = self.store.as_ref()?.GetValue(&key).ok()?;
            let result = if let Some(suffix) = token.strip_prefix("$DATE_TAKEN_") {
                PropVariantToFileTime(&value, Default::default())
                    .ok()
                    .and_then(|stamp| {
                        let date = local_time(
                            (u64::from(stamp.dwHighDateTime) << 32)
                                | u64::from(stamp.dwLowDateTime),
                        )?;
                        let field = match suffix {
                            "HH" => "$hh",
                            "SS" => "$ss",
                            _ => {
                                return date_token(&format!("${suffix}"), &date)
                                    .map(|(_, value)| value)
                            }
                        };
                        date_token(field, &date).map(|(_, value)| value)
                    })
            } else {
                PropVariantToStringAlloc(&value).ok().and_then(|text| {
                    let result = text.to_string().ok();
                    CoTaskMemFree(Some(text.0.cast()));
                    result.filter(|value| !value.is_empty())
                })
            };
            let _ = PropVariantClear(&mut value);
            result
        }
    }
}

impl Drop for PhotoProperties {
    fn drop(&mut self) {
        drop(self.store.take());
        if self.uninitialize {
            unsafe { windows_photo::Win32::System::Com::CoUninitialize() };
        }
    }
}

fn counter(token: &str, index: i64) -> Option<String> {
    let (mut start, mut increment, mut padding) = (0_i64, 1_i64, 0);
    for part in token.split(';').filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=')?;
        match name {
            "start" => start = value.parse().ok()?,
            "increment" => increment = value.parse().ok()?,
            "padding" => padding = value.parse::<usize>().ok()?.min(32),
            _ => return None,
        }
    }
    let number = start.saturating_add(increment.saturating_mul(index));
    Some(format!("{number:0padding$}"))
}

fn random_token(token: &str, offset: usize, path: &Path, seed: u64) -> Option<String> {
    let hash = |index| {
        let mut hasher = DefaultHasher::new();
        (seed, path, offset, index).hash(&mut hasher);
        hasher.finish()
    };
    if token == "ruuidv4" {
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&hash(0).to_le_bytes());
        bytes[8..].copy_from_slice(&hash(1).to_le_bytes());
        return Some(
            uuid::Builder::from_random_bytes(bytes)
                .into_uuid()
                .to_string(),
        );
    }
    let (kind, len) = token.split_once('=')?;
    let alphabet: &[u8] = match kind {
        "rstringalnum" => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
        "rstringalpha" => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
        "rstringdigit" => b"0123456789",
        _ => return None,
    };
    let len = len.parse::<usize>().ok()?.min(255);
    Some(
        (0..len)
            .map(|i| alphabet[hash(i) as usize % alphabet.len()] as char)
            .collect(),
    )
}

fn local_time(stamp: u64) -> Option<SYSTEMTIME> {
    let time = FILETIME {
        dwLowDateTime: stamp as u32,
        dwHighDateTime: (stamp >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(local)
}

fn date_token(text: &str, date: &SYSTEMTIME) -> Option<(usize, String)> {
    let token = date_token_name(text)?;
    Some((token.len(), date_value(token, date)?))
}

/// Recognizes a date token without needing a timestamp, so a disabled or unavailable
/// token can be kept as literal text instead of being dropped.
fn date_token_name(text: &str) -> Option<&'static str> {
    [
        "$YYYY", "$MMMM", "$DDDD", "$MMM", "$DDD", "$fff", "$YY", "$MM", "$DD", "$hh", "$mm",
        "$ss", "$ff", "$Y", "$M", "$D", "$h", "$m", "$s", "$f",
    ]
    .into_iter()
    .find(|token| {
        text.starts_with(token)
            && !text[token.len()..].starts_with(|c: char| c.is_ascii_alphabetic())
    })
}

fn date_value(token: &str, date: &SYSTEMTIME) -> Option<String> {
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let weekdays = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let month = months.get(date.wMonth.checked_sub(1)? as usize)?;
    let day = weekdays.get(date.wDayOfWeek as usize)?;
    Some(match token {
        "$YYYY" => format!("{:04}", date.wYear),
        "$YY" => format!("{:02}", date.wYear % 100),
        "$Y" => (date.wYear % 10).to_string(),
        "$MMMM" => month.to_string(),
        "$MMM" => month[..3].to_string(),
        "$MM" => format!("{:02}", date.wMonth),
        "$M" => date.wMonth.to_string(),
        "$DDDD" => day.to_string(),
        "$DDD" => day[..3].to_string(),
        "$DD" => format!("{:02}", date.wDay),
        "$D" => date.wDay.to_string(),
        "$hh" => format!("{:02}", date.wHour),
        "$h" => date.wHour.to_string(),
        "$mm" => format!("{:02}", date.wMinute),
        "$m" => date.wMinute.to_string(),
        "$ss" => format!("{:02}", date.wSecond),
        "$s" => date.wSecond.to_string(),
        "$fff" => format!("{:03}", date.wMilliseconds),
        "$ff" => format!("{:02}", date.wMilliseconds / 10),
        "$f" => (date.wMilliseconds / 100).to_string(),
        _ => return None,
    })
}

fn identity(path: &Path) -> io::Result<(u32, u64, u64)> {
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let mut data = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut data) }
        .map_err(|error| io::Error::other(error.to_string()))?;
    let combine = |high, low| (u64::from(high) << 32) | u64::from(low);
    Ok((
        data.dwVolumeSerialNumber,
        combine(data.nFileIndexHigh, data.nFileIndexLow),
        // The creation time stays out of the identity on purpose: NTFS file system
        // tunneling rewrites the creation time of the name a file is renamed onto (that is
        // how Explorer keeps "created" stable across rename+recreate), so a batch that
        // swaps two names changes creation times mid-batch. Undo items are captured before
        // the rename and would then look like replaced sources. Volume serial + file index
        // is the identity Windows itself exposes (FILE_ID_INFO) and survives renames.
        0,
    ))
}

fn rename(from: &Path, to: &Path) -> Result<(), String> {
    let from_wide: Vec<_> = from.as_os_str().encode_wide().chain([0]).collect();
    let to_wide: Vec<_> = to.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        MoveFileExW(
            PCWSTR(from_wide.as_ptr()),
            PCWSTR(to_wide.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(|error| format!("{} → {}：{error}", from.display(), to.display()))
}

pub(crate) fn execute(
    items: &[BatchRenameItem],
    mut cancelled: impl FnMut() -> bool,
) -> Result<Vec<BatchRenameItem>, String> {
    let mut groups = BTreeMap::<PathBuf, Vec<&BatchRenameItem>>::new();
    let mut mapping = HashMap::new();
    for item in items {
        validate_name(&item.name)?;
        if item.path.file_name().is_none() {
            return Err(format!("无效的重命名路径：{}", item.path.display()));
        }
        if identity(&item.path).ok() != Some(item.identity) {
            return Err(format!("源已变化：{}", item.path.display()));
        }
        let parent = item.path.parent().ok_or("无法重命名根目录")?;
        if mapping
            .insert(item.path.as_path(), item.name.as_str())
            .is_some()
        {
            return Err("同一个源出现多次".into());
        }
        groups.entry(parent.to_owned()).or_default().push(item);
    }
    if let Some((path, error)) = conflicts(items).into_iter().next() {
        return Err(format!("{}：{error}", path.display()));
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    let mut journal = Vec::<(PathBuf, PathBuf, (u32, u64, u64))>::new();
    let result = (|| {
        for (parent, group) in groups {
            if cancelled() {
                return Err("已取消".into());
            }
            let mut staged = Vec::with_capacity(group.len());
            for item in group {
                if cancelled() {
                    return Err("已取消".into());
                }
                if identity(&item.path).ok() != Some(item.identity) {
                    return Err(format!("源已变化：{}", item.path.display()));
                }
                let temporary = parent.join(format!(".bosun-rename-{}", Uuid::new_v4()));
                rename(&item.path, &temporary)?;
                staged.push((temporary.clone(), parent.join(&item.name), item.identity));
                journal.push((item.path.clone(), temporary, item.identity));
            }
            for (temporary, target, fingerprint) in staged {
                if cancelled() {
                    return Err("已取消".into());
                }
                rename(&temporary, &target)?;
                journal.push((temporary, target, fingerprint));
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut recovery = Vec::new();
        for (from, to, fingerprint) in journal.into_iter().rev() {
            if identity(&to).ok() != Some(fingerprint) {
                recovery.push(format!("{} 已变化或已移动", to.display()));
            } else if let Err(error) = rename(&to, &from) {
                recovery.push(error);
            }
        }
        return if recovery.is_empty() {
            Err(error)
        } else {
            Err(format!("{error}。未能恢复的路径：{}", recovery.join("；")))
        };
    }
    Ok(items
        .iter()
        .map(|item| {
            // Translate ancestors from the original path, including renamed parents.
            let mut path = PathBuf::new();
            for ancestor in item.path.ancestors().collect::<Vec<_>>().into_iter().rev() {
                if let Some(name) = mapping.get(ancestor) {
                    path.push(name);
                } else if let Some(name) = ancestor.file_name() {
                    path.push(name);
                } else {
                    path = ancestor.to_owned();
                }
            }
            BatchRenameItem {
                path,
                name: item
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| item.name.clone()),
                identity: item.identity,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn item(path: &Path, name: &str) -> BatchRenameItem {
        let path = long(path);
        BatchRenameItem {
            identity: identity(&path).unwrap(),
            path,
            name: name.into(),
        }
    }

    #[test]
    fn previews_captures_numbering_scope_and_conflicts() {
        let dir = temp();
        let first = dir.path().join("Cat-01.txt");
        let second = dir.path().join("Cat-02.txt");
        fs::write(&first, []).unwrap();
        fs::write(&second, []).unwrap();
        fs::write(dir.path().join("dog_02_005.txt"), []).unwrap();
        let paths = [first, second].map(|path| path.to_string_lossy().into_owned());
        let sources = scan(&paths, false).unwrap();
        let rules = Rules {
            regex: true,
            scope: Scope::Stem,
            number: true,
            ..Default::default()
        };
        let rows = preview(
            &sources,
            r"cat-(\d+)",
            "dog_$1_${start=4;padding=3}",
            &rules,
            0,
            &HashSet::new(),
        )
        .unwrap()
        .rows;
        assert_eq!(rows[0].renamed.as_deref(), Some("dog_01_004.txt"));
        assert_eq!(rows[0].matches, vec![0..6]);
        assert_eq!(rows[1].renamed.as_deref(), Some("dog_02_005.txt"));
        assert!(rows[0].error.is_none());
        assert!(rows[1].error.is_some());
        assert!(validate_name("COM¹.log").is_err());
        assert!(validate_name("../x").is_err());
    }

    #[test]
    fn highlights_only_the_matches_used_by_the_rename() {
        let dir = temp();
        let file = dir.path().join("猫-A-a.Aa");
        fs::write(&file, []).unwrap();
        let sources = scan(&[file.to_string_lossy().into_owned()], false).unwrap();
        let mut rules = Rules {
            regex: true,
            scope: Scope::Stem,
            ..Rules::default()
        };
        let plan = |rules: &Rules| {
            preview(&sources, "(?P<letter>a)", "x", rules, 0, &HashSet::new()).unwrap()
        };
        let first = plan(&rules);
        assert_eq!(first.capture_names, vec![None, Some("letter".into())]);
        assert_eq!(first.rows[0].matches, vec![4..5]);
        assert_eq!(first.rows[0].renamed.as_deref(), Some("猫-x-a.Aa"));
        rules.all = true;
        let all = plan(&rules);
        assert_eq!(all.rows[0].matches, vec![4..5, 6..7]);
        assert_eq!(all.rows[0].renamed.as_deref(), Some("猫-x-x.Aa"));
        rules.scope = Scope::Extension;
        rules.sensitive = true;
        let extension = plan(&rules);
        assert_eq!(extension.rows[0].matches, vec![9..10]);
        assert_eq!(extension.rows[0].renamed.as_deref(), Some("猫-A-a.Ax"));
    }

    #[test]
    fn reads_image_dimensions_from_windows_photo_properties() {
        let dir = temp();
        let original = dir.path().join("picture.png");
        image::RgbImage::new(5, 3).save(&original).unwrap();
        let sources = scan(&[original.to_string_lossy().into_owned()], false).unwrap();
        let rules = Rules {
            photo: true,
            scope: Scope::Stem,
            ..Default::default()
        };
        let rows = preview(
            &sources,
            "picture",
            "$WIDTH-$HEIGHT",
            &rules,
            0,
            &HashSet::new(),
        )
        .unwrap()
        .rows;
        assert_eq!(rows[0].error, None);
        assert_eq!(rows[0].renamed.as_deref(), Some("5-3.png"));
    }

    #[test]
    fn swaps_names_and_undoes_nested_directory_renames() {
        let dir = temp();
        let folder = dir.path().join("Before");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("A"), b"first").unwrap();
        fs::write(folder.join("B"), b"second").unwrap();
        let changes = [
            item(&folder, "before-renamed"),
            item(&folder.join("A"), "B"),
            item(&folder.join("B"), "A"),
        ];
        let undo = execute(&changes, || false).unwrap();
        let after = dir.path().join("before-renamed");
        assert_eq!(fs::read(after.join("B")).unwrap(), b"first");
        assert_eq!(fs::read(after.join("A")).unwrap(), b"second");
        execute(&undo, || false).unwrap();
        assert_eq!(fs::read(folder.join("A")).unwrap(), b"first");
        assert_eq!(fs::read(folder.join("B")).unwrap(), b"second");
    }

    #[test]
    fn cancel_restores_staged_names_and_undo_refuses_replaced_objects() {
        let dir = temp();
        let before = dir.path().join("before.txt");
        fs::write(&before, b"original").unwrap();
        let change = item(&before, "Before.txt");
        let mut checkpoints = 0;
        assert!(execute(std::slice::from_ref(&change), || {
            checkpoints += 1;
            checkpoints >= 3
        })
        .is_err());
        assert_eq!(
            fs::read_dir(dir.path())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .file_name(),
            "before.txt"
        );
        let undo = execute(&[change], || false).unwrap();
        let after = dir.path().join("Before.txt");
        fs::rename(&after, dir.path().join("untouched.txt")).unwrap();
        fs::write(&after, b"replacement").unwrap();
        assert!(execute(&undo, || false).is_err());
        assert_eq!(fs::read(after).unwrap(), b"replacement");
    }

    // Preview-only sources: these tests never touch the file system, so the fake parent
    // only has to be somewhere no target name can already exist.
    fn source(name: &str, directory: bool) -> Source {
        Source {
            // Preview-only sources never touch the file system; keep the fake parent
            // machine-independent so the unit tests also run in CI.
            path: std::env::temp_dir().join("bosun-preview-only").join(name),
            name: name.into(),
            directory,
            created: None,
            identity: (0, 0, 0),
        }
    }

    fn plan(name: &str, directory: bool, search: &str, replacement: &str, rules: Rules) -> Preview {
        preview(
            &[source(name, directory)],
            search,
            replacement,
            &rules,
            0,
            &HashSet::new(),
        )
        .unwrap()
    }

    fn plan_row(name: &str, directory: bool, search: &str, replacement: &str, rules: Rules) -> Row {
        plan(name, directory, search, replacement, rules)
            .rows
            .remove(0)
    }

    #[test]
    fn literal_search_ignores_regex_metacharacters_and_honours_case() {
        let rules = Rules {
            all: true,
            ..Rules::default()
        };
        let row = plan_row("Report.(final).TXT", false, "(FINAL)", "x", rules.clone());
        assert_eq!(row.renamed.as_deref(), Some("Report.x.TXT"));
        assert_eq!(row.matches, vec![7..14]);
        assert!(row.error.is_none());

        let sensitive = Rules {
            sensitive: true,
            ..rules
        };
        let row = plan_row("Report.(final).TXT", false, "(FINAL)", "x", sensitive);
        assert_eq!(row.renamed, None);
        assert!(row.matches.is_empty());

        let row = plan_row("key(1).txt", false, "(", "_", Rules::default());
        assert_eq!(row.renamed.as_deref(), Some("key_1).txt"));
        assert_eq!(row.matches, vec![3..4]);
    }

    #[test]
    fn scope_offsets_point_into_the_original_name() {
        let name = "猫-A-a.Aa";
        let base = Rules {
            all: true,
            sensitive: true,
            ..Rules::default()
        };
        let full = plan_row(
            name,
            false,
            "a",
            "x",
            Rules {
                scope: Scope::Full,
                ..base.clone()
            },
        );
        assert_eq!(full.matches, vec![6..7, 9..10]);
        assert_eq!(full.renamed.as_deref(), Some("猫-A-x.Ax"));

        let stem = plan_row(
            name,
            false,
            "a",
            "x",
            Rules {
                scope: Scope::Stem,
                ..base.clone()
            },
        );
        assert_eq!(stem.matches, vec![6..7]);
        assert_eq!(stem.renamed.as_deref(), Some("猫-A-x.Aa"));

        let extension = plan_row(
            name,
            false,
            "a",
            "x",
            Rules {
                scope: Scope::Extension,
                ..base.clone()
            },
        );
        assert_eq!(extension.matches, vec![9..10]);
        assert_eq!(extension.renamed.as_deref(), Some("猫-A-a.Ax"));

        let anywhere = plan_row(
            name,
            false,
            "a",
            "x",
            Rules {
                scope: Scope::Extension,
                sensitive: false,
                ..base
            },
        );
        assert_eq!(anywhere.matches, vec![8..9, 9..10]);
        assert_eq!(anywhere.renamed.as_deref(), Some("猫-A-a.xx"));

        // The UI probe and `StyledText` slice `row.original` with these ranges, so they
        // must stay inside the name and land on character boundaries.
        for planned in [&full, &stem, &extension, &anywhere] {
            assert!(planned.matches.iter().all(|range| {
                range.end <= planned.original.len()
                    && planned.original.is_char_boundary(range.start)
                    && planned.original.is_char_boundary(range.end)
            }));
        }
    }

    #[test]
    fn all_toggle_limits_both_replacement_and_highlights() {
        let once = plan_row("aaaa.txt", false, "a", "b", Rules::default());
        assert_eq!(once.renamed.as_deref(), Some("baaa.txt"));
        assert_eq!(once.matches, vec![0..1]);

        let all = plan_row(
            "aaaa.txt",
            false,
            "a",
            "b",
            Rules {
                all: true,
                ..Rules::default()
            },
        );
        assert_eq!(all.renamed.as_deref(), Some("bbbb.txt"));
        assert_eq!(all.matches, vec![0..1, 1..2, 2..3, 3..4]);
    }

    #[test]
    fn zero_width_matches_rename_without_a_highlight() {
        let regex = Rules {
            regex: true,
            ..Rules::default()
        };
        let start = plan_row("note.txt", false, "^", "x", regex.clone());
        assert_eq!(start.renamed.as_deref(), Some("xnote.txt"));
        assert!(start.matches.is_empty());

        let end = plan_row("note.txt", false, "$", "_", regex);
        assert_eq!(end.renamed.as_deref(), Some("note.txt_"));
        assert!(end.matches.is_empty());
    }

    #[test]
    fn invalid_pattern_reports_the_regex_error() {
        let error = preview(
            &[source("a.txt", false)],
            "(",
            "",
            &Rules {
                regex: true,
                ..Rules::default()
            },
            0,
            &HashSet::new(),
        )
        .err()
        .unwrap();
        assert!(error.contains("regex"), "{error}");
        assert!(error.contains("unclosed group"), "{error}");
    }

    #[test]
    fn captures_names_are_listed_only_for_regex_patterns() {
        let regex = plan(
            "a1.txt",
            false,
            r"(?P<letter>a)(\d)",
            "x",
            Rules {
                regex: true,
                ..Rules::default()
            },
        );
        assert_eq!(regex.capture_names, vec![None, Some("letter".into()), None]);

        let literal = plan("a1.txt", false, "a", "x", Rules::default());
        assert!(literal.capture_names.is_empty());
    }

    #[test]
    fn extension_scope_handles_multi_dot_names_and_ignores_folders() {
        let row = plan_row(
            "archive.tar.gz",
            false,
            "gz",
            "zip",
            Rules {
                scope: Scope::Extension,
                ..Rules::default()
            },
        );
        assert_eq!(row.renamed.as_deref(), Some("archive.tar.zip"));
        assert_eq!(row.matches, vec![12..14]);

        let folder = plan_row(
            "folder.v1",
            true,
            "v1",
            "v2",
            Rules {
                scope: Scope::Extension,
                ..Rules::default()
            },
        );
        assert_eq!(folder.renamed, None);
        assert!(folder.matches.is_empty());

        let stem = plan_row(
            "folder.v1",
            true,
            "v1",
            "v2",
            Rules {
                scope: Scope::Stem,
                ..Rules::default()
            },
        );
        assert_eq!(stem.renamed.as_deref(), Some("folder.v2"));
        assert_eq!(stem.matches, vec![7..9]);
    }

    #[test]
    fn case_conversion_leaves_the_extension_alone_for_stem_scope() {
        let rules = |scope: Scope, case: Case| Rules {
            scope,
            case,
            ..Rules::default()
        };
        let stem = plan_row("MiXeD.TXT", false, "", "", rules(Scope::Stem, Case::Lower));
        assert_eq!(stem.renamed.as_deref(), Some("mixed.TXT"));
        assert!(stem.matches.is_empty());

        let upper = plan_row("MiXeD.TXT", false, "", "", rules(Scope::Stem, Case::Upper));
        assert_eq!(upper.renamed.as_deref(), Some("MIXED.TXT"));

        let full = plan_row("MiXeD.TXT", false, "", "", rules(Scope::Full, Case::Lower));
        assert_eq!(full.renamed.as_deref(), Some("mixed.txt"));

        let extension = plan_row(
            "MiXeD.TXT",
            false,
            "",
            "",
            rules(Scope::Extension, Case::Lower),
        );
        assert_eq!(extension.renamed.as_deref(), Some("MiXeD.txt"));
    }

    #[test]
    fn disabled_variables_stay_literal_in_both_modes() {
        let template = "$WIDTH-${start=5;padding=2}";
        let expected = "$WIDTH-${start=5;padding=2}bc.txt";
        let regex = plan_row(
            "abc.txt",
            false,
            "a",
            template,
            Rules {
                regex: true,
                ..Rules::default()
            },
        );
        assert_eq!(regex.renamed.as_deref(), Some(expected));
        assert!(regex.error.is_none());

        let literal = plan_row("abc.txt", false, "a", template, Rules::default());
        assert_eq!(literal.renamed.as_deref(), Some(expected));

        // No creation time on the fake source: date tokens must survive too.
        let date = plan_row(
            "abc.txt",
            false,
            "a",
            "$YYYY-$MM",
            Rules {
                regex: true,
                ..Rules::default()
            },
        );
        assert_eq!(date.renamed.as_deref(), Some("$YYYY-$MMbc.txt"));
    }

    #[test]
    fn enabled_variables_expand_where_they_stand() {
        let counter = plan_row(
            "abc.txt",
            false,
            "abc",
            "${start=5;padding=2}",
            Rules {
                regex: true,
                number: true,
                ..Rules::default()
            },
        );
        assert_eq!(counter.renamed.as_deref(), Some("05.txt"));
        assert_eq!(counter.matches, vec![0..3]);
        assert!(counter.error.is_none());

        let uuid = plan_row(
            "abc.txt",
            false,
            "abc",
            "${ruuidv4}",
            Rules {
                regex: true,
                random: true,
                ..Rules::default()
            },
        );
        assert_eq!(uuid.renamed.as_deref().map(str::len), Some(40));
        assert!(uuid.error.is_none());
    }

    #[test]
    fn capture_references_still_expand_in_regex_mode() {
        let numbered = plan_row(
            "abc.txt",
            false,
            "(b)",
            "[$1]",
            Rules {
                regex: true,
                ..Rules::default()
            },
        );
        assert_eq!(numbered.renamed.as_deref(), Some("a[b]c.txt"));
        assert_eq!(numbered.matches, vec![1..2]);

        let whole = plan_row(
            "abc.txt",
            false,
            "b",
            "<$&>",
            Rules {
                regex: true,
                ..Rules::default()
            },
        );
        assert_eq!(whole.renamed.as_deref(), Some("a<b>c.txt"));
    }

    #[test]
    fn missing_photo_metadata_keeps_the_token_visible() {
        let dir = temp();
        let file = dir.path().join("cat.txt");
        fs::write(&file, []).unwrap();
        let sources = scan(&[file.to_string_lossy().into_owned()], false).unwrap();
        let rules = Rules {
            photo: true,
            scope: Scope::Stem,
            ..Default::default()
        };
        let row = preview(&sources, "cat", "$CAMERA_MODEL", &rules, 0, &HashSet::new())
            .unwrap()
            .rows
            .remove(0);
        assert_eq!(row.renamed.as_deref(), Some("$CAMERA_MODEL.txt"));
        assert!(row
            .error
            .as_deref()
            .is_some_and(|error| error.contains("$CAMERA_MODEL")));
    }

    #[test]
    fn excluded_and_unmatched_entries_keep_their_name() {
        let sources = [source("a.txt", false), source("b.txt", false)];
        let mut excluded = HashSet::new();
        excluded.insert(sources[1].path.clone());
        let rows = preview(&sources, "txt", "md", &Rules::default(), 0, &excluded)
            .unwrap()
            .rows;
        assert_eq!(rows[0].renamed.as_deref(), Some("a.md"));
        assert_eq!(rows[0].matches, vec![2..5]);
        assert_eq!(rows[1].renamed, None);
        assert!(rows[1].matches.is_empty());

        let file = plan_row(
            "c.txt",
            false,
            "txt",
            "md",
            Rules {
                files: false,
                ..Rules::default()
            },
        );
        assert_eq!(file.renamed, None);
        assert!(file.matches.is_empty());
    }
}
