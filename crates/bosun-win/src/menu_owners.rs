//! Attribute static menu commands without calling optional extension methods.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::c_void,
    path::{Path, PathBuf},
};
use windows::{
    Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
    core::PCWSTR,
};
use winreg::{RegKey, enums::HKEY_CLASSES_ROOT};

use super::{MenuItem, MenuSource, shell_text};

#[derive(Clone, Debug)]
pub struct MenuOwner {
    pub name: String,
    executable: PathBuf,
    product: Option<(String, String)>,
}

impl MenuOwner {
    pub fn same_application(&self, other: &Self) -> bool {
        if self.executable == other.executable {
            return true;
        }
        // Product information can identify separate launchers. Also require
        // the same installation directory (or one of its immediate children).
        self.product.is_some()
            && self.product == other.product
            && self
                .executable
                .parent()
                .zip(other.executable.parent())
                .is_some_and(|(a, b)| compatible_directories(a, b))
    }
}

fn compatible_directories(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let one_below =
        |parent: &Path, child: &Path| parent.parent().is_some() && child.parent() == Some(parent);
    one_below(a, b) || one_below(b, a)
}

pub(super) fn attribute(source: &MenuSource, items: &mut [MenuItem]) {
    let classes = RegKey::predef(HKEY_CLASSES_ROOT);
    let mut current_labels = HashMap::new();
    for item in items.iter() {
        *current_labels
            .entry(shell_text(&item.text).0.to_lowercase())
            .or_insert(0) += 1;
    }
    let labels: HashSet<_> = current_labels
        .into_iter()
        .filter(|(label, count)| *count == 1 && !label.is_empty())
        .map(|(label, _)| label)
        .collect();
    let mut registrations = HashMap::<String, Option<PathBuf>>::new();
    for class in classes_for(&classes, source) {
        let Ok(verbs) = classes.open_subkey(format!(r"{class}\shell")) else {
            continue;
        };
        for name in verbs.enum_keys().flatten() {
            let Ok(verb) = verbs.open_subkey(&name) else {
                continue;
            };
            if ["LegacyDisable", "ProgrammaticAccessOnly", "Extended"]
                .iter()
                .any(|key| verb.get_raw_value(key).is_ok())
            {
                continue;
            }
            let label = verb
                .get_value::<String, _>("MUIVerb")
                .or_else(|_| verb.get_value::<String, _>(""))
                .unwrap_or(name);
            if label.starts_with('@') {
                continue;
            }
            let label = shell_text(&label).0.to_lowercase();
            if !labels.contains(&label) {
                continue;
            }
            let executable = registered_executable(&verb);
            registrations
                .entry(label)
                .and_modify(|previous| {
                    if *previous != executable {
                        *previous = None;
                    }
                })
                .or_insert(executable);
        }
    }
    let mut owners = HashMap::new();
    for item in items.iter_mut().filter(|item| !item.submenu) {
        let label = shell_text(&item.text).0.to_lowercase();
        if let Some(Some(executable)) = registrations.get(&label) {
            item.owner = Some(
                owners
                    .entry(executable.clone())
                    .or_insert_with(|| describe(executable.clone()))
                    .clone(),
            );
        }
    }
}

fn classes_for(classes: &RegKey, source: &MenuSource) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    match source {
        MenuSource::Background(_) => {
            result.insert(r"Directory\Background".into());
        }
        MenuSource::Selection { paths, directories } => {
            result.insert("AllFilesystemObjects".into());
            if *directories == Some(true) {
                result.extend(["Directory".into(), "Folder".into()]);
            } else if *directories == Some(false) {
                result.insert("*".into());
                let extensions: BTreeSet<_> = paths
                    .iter()
                    .map(|path| {
                        Path::new(path)
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .map(str::to_lowercase)
                    })
                    .collect();
                if let (1, Some(Some(ext))) = (extensions.len(), extensions.first()) {
                    let extension = format!(".{ext}");
                    result.insert(format!(r"SystemFileAssociations\{extension}"));
                    if let Ok(key) = classes.open_subkey(&extension) {
                        if let Ok(progid) = key.get_value::<String, _>("") {
                            if !progid.is_empty() {
                                result.insert(progid);
                            }
                        }
                        if let Ok(kind) = key.get_value::<String, _>("PerceivedType") {
                            if !kind.is_empty() {
                                result.insert(format!(r"SystemFileAssociations\{kind}"));
                            }
                        }
                    }
                }
            }
        }
    }
    result
}

fn registered_executable(verb: &RegKey) -> Option<PathBuf> {
    if verb.get_raw_value("ExplorerCommandHandler").is_ok() {
        return None;
    }
    let command = verb.open_subkey("command").ok()?;
    if command.get_raw_value("DelegateExecute").is_ok() {
        return None;
    }
    executable_from_command(&command.get_value::<String, _>("").ok()?)
}

fn executable_from_command(command: &str) -> Option<PathBuf> {
    let command = command.trim_start();
    let executable = if let Some(quoted) = command.strip_prefix('"') {
        quoted.split_once('"')?.0
    } else {
        command.split_whitespace().next()?
    };
    let mut expanded = String::new();
    let mut rest = executable;
    while let Some((prefix, suffix)) = rest.split_once('%') {
        let (name, next) = suffix.split_once('%')?;
        expanded.push_str(prefix);
        expanded.push_str(&std::env::var(name).ok()?);
        rest = next;
    }
    expanded.push_str(rest);
    let expanded = expanded.replace('/', "\\");
    if !expanded
        .as_bytes()
        .get(..3)
        .is_some_and(|prefix| prefix[0].is_ascii_alphabetic() && prefix[1..] == *br":\")
    {
        return None;
    }
    let path = PathBuf::from(bosun_core::normalize_path(&expanded).to_lowercase());
    let name = path.file_name()?.to_str()?;
    if !name.ends_with(".exe")
        || matches!(
            name,
            "cmd.exe"
                | "explorer.exe"
                | "rundll32.exe"
                | "dllhost.exe"
                | "powershell.exe"
                | "pwsh.exe"
                | "wscript.exe"
                | "cscript.exe"
                | "mshta.exe"
                | "regsvr32.exe"
        )
    {
        return None;
    }
    Some(path)
}

fn describe(executable: PathBuf) -> MenuOwner {
    let version = file_product(&executable);
    let name = version
        .as_ref()
        .map(|(product, _)| product.clone())
        .unwrap_or_else(|| {
            executable
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
    let product =
        version.map(|(product, company)| (product.to_lowercase(), company.to_lowercase()));
    MenuOwner {
        name,
        executable,
        product,
    }
}

fn file_product(file: &Path) -> Option<(String, String)> {
    let file = wide(&file.to_string_lossy());
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(file.as_ptr()), None) };
    if size == 0 || size > 4 * 1024 * 1024 {
        return None;
    }
    let mut block = vec![0u32; (size as usize).div_ceil(4)];
    unsafe { GetFileVersionInfoW(PCWSTR(file.as_ptr()), None, size, block.as_mut_ptr().cast()) }
        .ok()?;
    let query = |key: &str| {
        let key = wide(key);
        let mut address: *mut c_void = std::ptr::null_mut();
        let mut length = 0;
        // The returned view refers to the version block owned by this function.
        if unsafe {
            VerQueryValueW(
                block.as_ptr().cast(),
                PCWSTR(key.as_ptr()),
                &mut address,
                &mut length,
            )
        }
        .as_bool()
            && !address.is_null()
            && length as usize <= size as usize
        {
            Some((address, length as usize))
        } else {
            None
        }
    };
    let (pairs, len) = query(r"\VarFileInfo\Translation")?;
    let bytes = unsafe { std::slice::from_raw_parts(pairs.cast::<u8>(), len) };
    for pair in bytes.chunks_exact(4) {
        let language = u16::from_le_bytes([pair[0], pair[1]]);
        let code_page = u16::from_le_bytes([pair[2], pair[3]]);
        let field = |name: &str| -> Option<String> {
            let key = format!(r"\StringFileInfo\{language:04x}{code_page:04x}\{name}");
            let (data, len) = query(&key)?;
            if len > size as usize / 2 {
                return None;
            }
            let units = unsafe { std::slice::from_raw_parts(data.cast::<u16>(), len) };
            let text = String::from_utf16_lossy(units)
                .trim_matches('\0')
                .trim()
                .to_owned();
            (!text.is_empty()).then_some(text)
        };
        if let (Some(product), Some(company)) = (field("ProductName"), field("CompanyName")) {
            return Some((product, company));
        }
    }
    None
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_attributes_direct_local_executables() {
        assert_eq!(
            executable_from_command(r#""C:\Apps\Git\git-bash.exe" --cd="%v.""#),
            Some(PathBuf::from(r"c:\apps\git\git-bash.exe"))
        );
        for command in [
            r"tool.exe %1",
            r"\\server\share\tool.exe %1",
            r"C:\Windows\System32\rundll32.exe tool.dll,Action",
            r"C:\Program Files\tool.exe %1",
        ] {
            assert!(executable_from_command(command).is_none());
        }
    }

    #[test]
    fn product_identity_also_requires_related_installation_paths() {
        let make = |path| MenuOwner {
            name: "Git".into(),
            executable: PathBuf::from(path),
            product: Some(("git".into(), "company".into())),
        };
        let first = make(r"c:\apps\git\git-bash.exe");
        assert!(first.same_application(&make(r"c:\apps\git\cmd\git-gui.exe")));
        assert!(!first.same_application(&make(r"c:\apps\other-install\git-bash.exe")));
    }
}
