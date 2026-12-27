//! 环境变量后端：读 / 写 / 删除用户与系统环境变量，校验名字与取值，并广播变更通知。
//!
//! 为什么直接写注册表，而不是 `SetEnvironmentVariable` / .NET 的
//! `Environment.SetEnvironmentVariable`：
//! - .NET 的实现在写完值后会向每个顶层窗口逐个 `SendMessageTimeout(WM_SETTINGCHANGE)`，
//!   每个窗口固定等 1 秒；桌面上窗口一多，一次保存就要卡上数秒，甚至因超时抛异常。
//!   PowerToys 的 Environment Variables 正因此改为直接操作 `HKCU\Environment` 与
//!   `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`。
//! - 直接写注册表后，再用一次 `SendMessageTimeout(HWND_BROADCAST, WM_SETTINGCHANGE,
//!   "Environment", SMTO_ABORTIFHUNG, 5s)` 尽力通知即可：新进程一定会读到新值，已在运行的
//!   程序是否重读由它自己决定（这不是我们能保证的）。
//!
//! 约束：
//! - 读原始值：`REG_EXPAND_SZ` 里的 `%VAR%` 不展开（PowerToys 用
//!   `RegistryValueOptions.DoNotExpandEnvironmentNames`），展开是显示层的事。
//! - 值含 `%` 写 `REG_EXPAND_SZ`，否则写 `REG_SZ`（与 PowerToys 一致）。
//! - 写 / 删成功后才广播 `WM_SETTINGCHANGE`；广播失败不影响已经落盘的结果。
//! - 测试只碰 `HKCU\Software\Bosun\Tests\EnvironmentVariables` 下的临时子键，
//!   绝不写真实的 Environment 键（见本文件 `tests`）。

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE,
    LPARAM, WIN32_ERROR, WPARAM,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
    REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::{
    SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
};

/// 自动化验证用的沙盒根键：只有显式调用 set_test_scope(true) 时才启用。
/// 正常路径（含 release）永远不会指向这里。
const TEST_USER_KEY: &str = r"Software\Bosun\Tests\EnvironmentVariables\user";
const TEST_SYSTEM_KEY: &str = r"Software\Bosun\Tests\EnvironmentVariables\system";
static TEST_SCOPE: AtomicBool = AtomicBool::new(false);

/// 打开/关闭注册表沙盒（自动化验收用；真实环境键在沙盒下完全不可见）。
pub fn set_test_scope(enabled: bool) {
    TEST_SCOPE.store(enabled, Ordering::SeqCst);
}

pub fn is_test_scope() -> bool {
    TEST_SCOPE.load(Ordering::SeqCst)
}

/// HKCU\Environment：只对当前用户生效的用户变量。
const USER_ENV_KEY: &str = r"Environment";
/// HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment：本机系统变量。
const SYSTEM_ENV_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

/// 变量名长度上限（UTF-16 码元）。
const MAX_NAME_LEN: usize = 259;
/// `name=value` 整项长度上限（UTF-16 码元，不含结尾 NUL；Windows 的块上限是 32767）。
const MAX_ENTRY_LEN: usize = 32766;

/// 环境变量作用域。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// 当前用户：`HKCU\Environment`。
    User,
    /// 本机所有用户：`HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`。
    System,
}

impl Scope {
    fn target(self) -> (HKEY, &'static str) {
        if is_test_scope() {
            return match self {
                Scope::User => (HKEY_CURRENT_USER, TEST_USER_KEY),
                Scope::System => (HKEY_CURRENT_USER, TEST_SYSTEM_KEY),
            };
        }
        match self {
            Scope::User => (HKEY_CURRENT_USER, USER_ENV_KEY),
            Scope::System => (HKEY_LOCAL_MACHINE, SYSTEM_ENV_KEY),
        }
    }
}

/// 一条环境变量：名字与**原始**值（`REG_EXPAND_SZ` 不展开）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
}

/// 打开的注册表键：离开作用域时关闭，避免错误路径漏句柄。
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn check(code: WIN32_ERROR, what: &str) -> Result<(), String> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("{what}（Windows 错误 {}）", code.0))
    }
}

fn open_key(
    root: HKEY,
    path: &str,
    access: windows::Win32::System::Registry::REG_SAM_FLAGS,
) -> Result<Key, String> {
    let path_w = wide(path);
    let mut key = HKEY(std::ptr::null_mut());
    let code = unsafe { RegOpenKeyExW(root, PCWSTR(path_w.as_ptr()), None, access, &mut key) };
    check(code, &format!("无法打开注册表键 {path}"))?;
    Ok(Key(key))
}

/// 当前进程是否以管理员（UAC 提升）令牌运行。
///
/// 看的是令牌的 elevation 状态，而不是账户是否在 Administrators 组里：
/// 管理员账户未提升时同样是 `false`，此时写 HKLM 会被系统拒绝。
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE(std::ptr::null_mut());
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// 写系统环境变量（`Scope::System`）需要管理员令牌。
fn admin_required(scope: Scope, elevated: bool) -> bool {
    scope == Scope::System && !elevated
}

fn ensure_writable(scope: Scope) -> Result<(), String> {
    if admin_required(scope, is_elevated()) {
        Err("修改系统环境变量需要管理员权限，请以管理员身份运行 Bosun 后重试。".to_string())
    } else {
        Ok(())
    }
}

/// 校验变量名：非空、首尾无空白、不含 `=`、不含控制字符、不超过 259 个 UTF-16 码元。
fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("变量名不能为空".to_string());
    }
    if name.chars().next().is_some_and(char::is_whitespace)
        || name.chars().last().is_some_and(char::is_whitespace)
    {
        return Err("变量名首尾不能有空白".to_string());
    }
    if name.contains('=') {
        return Err("变量名不能包含 '='".to_string());
    }
    if name.chars().any(char::is_control) {
        return Err("变量名不能包含控制字符".to_string());
    }
    if name.encode_utf16().count() > MAX_NAME_LEN {
        return Err(format!("变量名不能超过 {MAX_NAME_LEN} 个字符"));
    }
    Ok(())
}

/// 校验一条待写入的环境变量。
///
/// 规则（照 PowerToys）：名字非空、首尾无空白、不含 `=`、不含控制字符、<= 259 字符；
/// 值不含 NUL；`name + '=' + value` 不超过 32766 个 UTF-16 码元。
pub fn validate(name: &str, value: &str) -> Result<(), String> {
    validate_name(name)?;
    if value.contains('\0') {
        return Err("变量值不能包含 NUL 字符".to_string());
    }
    let entry_len = name.encode_utf16().count() + 1 + value.encode_utf16().count();
    if entry_len > MAX_ENTRY_LEN {
        return Err(format!(
            "变量名与变量值的总长度不能超过 {MAX_ENTRY_LEN} 个字符"
        ));
    }
    Ok(())
}

/// 这是不是一个以分号分隔的路径列表类变量（UI 用它决定要不要给「路径列表编辑器」）。
///
/// 覆盖 PATH / PATHEXT / PSModulePath / 各类 `*PATH`，以及调试工具链的 `_NT_*`；
/// 也包含编译器的 LIB / INCLUDE 这类分号列表。仅作 UI 提示，不参与读写逻辑。
pub fn is_list_variable(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    upper.starts_with("_NT_")
        || upper.ends_with("PATH")
        || matches!(upper.as_str(), "PATHEXT" | "LIB" | "INCLUDE")
}

/// 值的存储类型：含 `%` 用 `REG_EXPAND_SZ`，否则用 `REG_SZ`。
fn value_type_for(value: &str) -> REG_VALUE_TYPE {
    if value.contains('%') {
        REG_EXPAND_SZ
    } else {
        REG_SZ
    }
}

/// 把 UTF-16 字节解成字符串：截到第一个 NUL 为止（注册表里的字符串带结尾 NUL）。
fn decode_utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// 读一个注册表值的类型与原始字节；值不存在返回 `Ok(None)`。
/// 单个环境变量值的解码上限。注册表值可以被别的程序写成任意大小，
/// 不能把异常长度直接交给 `vec!` 分配或切片。
const MAX_ENV_VALUE_BYTES: usize = 16 * 1024 * 1024;

fn query_value(key: HKEY, name: &str) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>, String> {
    let name_w = wide(name);
    let mut ty = REG_VALUE_TYPE(0);
    let mut len = 0u32;
    let code = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut len),
        )
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(code, &format!("读取环境变量 {name} 失败"))?;
    if len == 0 {
        return Ok(Some((ty, Vec::new())));
    }
    if len as usize > MAX_ENV_VALUE_BYTES {
        return Err(format!("环境变量 {name} 的值过大（{len} 字节）"));
    }
    let mut bytes = vec![0u8; len as usize];
    let mut actual = len;
    let code = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut ty),
            Some(bytes.as_mut_ptr()),
            Some(&mut actual),
        )
    };
    check(code, &format!("读取环境变量 {name} 失败"))?;
    if actual as usize > bytes.len() {
        return Err(format!("环境变量 {name} 返回的长度超出已分配的缓冲区"));
    }
    bytes.truncate(actual as usize);
    Ok(Some((ty, bytes)))
}

/// 在指定注册表键下列出环境变量（不展开、不排序；排序由 [`list`] 负责）。
///
/// 只收 `REG_SZ` / `REG_EXPAND_SZ`；别的类型不是合法的环境变量值，跳过。
fn list_at(root: HKEY, path: &str) -> Result<Vec<Variable>, String> {
    let key = open_key(root, path, KEY_QUERY_VALUE)?;
    let mut vars = Vec::new();
    let mut index = 0u32;
    let mut name_buf = vec![0u16; 256];
    loop {
        let mut name_len = name_buf.len() as u32;
        let code = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if code == ERROR_MORE_DATA && name_buf.len() < 16384 {
            let grown = name_buf.len() * 2;
            name_buf.resize(grown, 0);
            continue;
        }
        if code == ERROR_NO_MORE_ITEMS {
            break;
        }
        check(code, &format!("枚举注册表键 {path} 的环境变量失败"))?;
        if name_len as usize > name_buf.len() {
            return Err(format!("枚举注册表键 {path} 返回的环境变量名超出缓冲区"));
        }
        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        index += 1;
        let Some((ty, bytes)) = query_value(key.0, &name)? else {
            continue;
        };
        if ty != REG_SZ && ty != REG_EXPAND_SZ {
            continue;
        }
        vars.push(Variable {
            name,
            value: decode_utf16(&bytes),
        });
    }
    Ok(vars)
}

/// 在指定注册表键下写一个值（不校验、不通知；校验与通知在公开 API 里做）。
fn set_at(root: HKEY, path: &str, name: &str, value: &str) -> Result<(), String> {
    let key = open_key(root, path, KEY_SET_VALUE)?;
    let name_w = wide(name);
    let mut bytes = Vec::with_capacity((value.encode_utf16().count() + 1) * 2);
    for unit in value.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let code = unsafe {
        RegSetValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            None,
            value_type_for(value),
            Some(bytes.as_slice()),
        )
    };
    check(code, &format!("写入环境变量 {name} 失败"))
}

/// 在指定注册表键下删一个值；值不存在时返回明确错误。
fn delete_at(root: HKEY, path: &str, name: &str) -> Result<(), String> {
    let key = open_key(root, path, KEY_SET_VALUE)?;
    let name_w = wide(name);
    let code = unsafe { RegDeleteValueW(key.0, PCWSTR(name_w.as_ptr())) };
    if code == ERROR_FILE_NOT_FOUND {
        return Err(format!("环境变量 {name} 不存在"));
    }
    check(code, &format!("删除环境变量 {name} 失败"))
}

/// 在指定注册表键下列出环境变量并按名称不区分大小写排序。
fn list_sorted_at(root: HKEY, path: &str) -> Result<Vec<Variable>, String> {
    let mut vars = list_at(root, path)?;
    vars.sort_by_cached_key(|item| item.name.to_uppercase());
    Ok(vars)
}

/// 列出某个作用域的全部环境变量：原始值、按名称不区分大小写排序。
pub fn list(scope: Scope) -> Result<Vec<Variable>, String> {
    let (root, path) = scope.target();
    list_sorted_at(root, path)
}

/// 写一个环境变量（不存在则新建，存在则覆盖）。成功后广播 `WM_SETTINGCHANGE`。
///
/// 非管理员写 `Scope::System` 会在碰注册表之前就返回明确的权限错误。
pub fn set(scope: Scope, name: &str, value: &str) -> Result<(), String> {
    validate(name, value)?;
    ensure_writable(scope)?;
    let (root, path) = scope.target();
    set_at(root, path, name, value)?;
    if !is_test_scope() {
        notify_change();
    }
    Ok(())
}

/// 删除一个环境变量。成功后广播 `WM_SETTINGCHANGE`。
pub fn delete(scope: Scope, name: &str) -> Result<(), String> {
    validate_name(name)?;
    ensure_writable(scope)?;
    let (root, path) = scope.target();
    delete_at(root, path, name)?;
    if !is_test_scope() {
        notify_change();
    }
    Ok(())
}

/// 广播 `WM_SETTINGCHANGE`（`lParam = "Environment"`），让资源管理器等已运行的窗口重读环境。
///
/// 用 `SendMessageTimeoutW` + `SMTO_ABORTIFHUNG` + 5 秒上界（同 PowerToys）：无响应的窗口
/// 不会把我们拖住。这只是尽力通知（Explorer 会随之更新自己的环境块，新进程本来就直接
/// 读注册表）；失败或超时不回报，也不该让已经写成功的修改变成“失败”。
pub fn notify_change() {
    let area = wide("Environment");
    let mut result = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(area.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            5000,
            Some(&mut result),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{
        RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegQueryInfoKeyW, KEY_READ, KEY_WRITE,
        REG_OPTION_NON_VOLATILE,
    };

    /// 测试专用根键：真实的环境键一个字节都不碰。
    const TEST_ROOT: &str = r"Software\Bosun\Tests\EnvironmentVariables";

    /// 每个测试在 TEST_ROOT 下独占一个子键；Drop 时删除子键并顺手收掉空掉的父键。
    struct TestKey {
        path: String,
    }

    impl TestKey {
        fn new(case: &str) -> Self {
            let path = format!("{TEST_ROOT}\\{case}");
            let path_w = wide(&path);
            // 清掉上次失败/中断留下的同名子键，保证从空键开始。
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path_w.as_ptr()));
            }
            let mut key = HKEY(std::ptr::null_mut());
            let code = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(path_w.as_ptr()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_READ | KEY_WRITE,
                    None,
                    &mut key,
                    None,
                )
            };
            assert_eq!(
                code, ERROR_SUCCESS,
                "创建临时测试键失败：Windows 错误 {}",
                code.0
            );
            unsafe {
                let _ = RegCloseKey(key);
            }
            Self { path }
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let path_w = wide(&self.path);
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path_w.as_ptr()));
            }
            // 兄弟测试的子键还在时删不掉，正好留给最后一个测试删；只有真为空才删。
            for ancestor in [TEST_ROOT, r"Software\Bosun\Tests", r"Software\Bosun"] {
                let Ok(key) = open_key(HKEY_CURRENT_USER, ancestor, KEY_READ) else {
                    continue;
                };
                let mut subkeys = 0u32;
                let mut values = 0u32;
                let code = unsafe {
                    RegQueryInfoKeyW(
                        key.0,
                        None,
                        None,
                        None,
                        Some(&mut subkeys),
                        None,
                        None,
                        Some(&mut values),
                        None,
                        None,
                        None,
                        None,
                    )
                };
                drop(key);
                if code == ERROR_SUCCESS && subkeys == 0 && values == 0 {
                    let ancestor_w = wide(ancestor);
                    unsafe {
                        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(ancestor_w.as_ptr()));
                    }
                }
            }
        }
    }

    #[test]
    fn validate_name_rules_and_total_length() {
        assert!(validate("BOSUN_OK", "").is_ok());
        assert!(validate("", "x").is_err());
        assert!(validate(" lead", "x").is_err());
        assert!(validate("trail ", "x").is_err());
        assert!(validate("A=B", "x").is_err());
        assert!(validate("A\u{1}B", "x").is_err());
        assert!(validate("A\nB", "x").is_err());
        assert!(validate(&"N".repeat(MAX_NAME_LEN), "v").is_ok());
        assert!(validate(&"N".repeat(MAX_NAME_LEN + 1), "v").is_err());
        assert!(validate("BOSUN", "a\0b").is_err());

        let name = "BOSUN";
        let prefix = name.len() + 1; // name + '='
        let at_limit = "v".repeat(MAX_ENTRY_LEN - prefix);
        assert!(validate(name, &at_limit).is_ok());
        let one_over = "v".repeat(MAX_ENTRY_LEN - prefix + 1);
        assert!(validate(name, &one_over).is_err());
    }

    #[test]
    fn list_variable_classification() {
        for list_name in [
            "PATH",
            "Path",
            "PathExt",
            "PSModulePath",
            "PYTHONPATH",
            "NODE_PATH",
            "CLASSPATH",
            "_NT_SYMBOL_PATH",
            "_nt_alt_symbol_path",
            "LIB",
            "INCLUDE",
        ] {
            assert!(is_list_variable(list_name), "{list_name} 应视为列表变量");
        }
        for scalar in ["TEMP", "USERPROFILE", "", "PATHS", "BOSUN_TEST"] {
            assert!(!is_list_variable(scalar), "{scalar} 不应视为列表变量");
        }
    }

    #[test]
    fn value_type_follows_percent_presence() {
        assert_eq!(value_type_for("plain"), REG_SZ);
        assert_eq!(value_type_for(""), REG_SZ);
        assert_eq!(value_type_for(r"%SystemRoot%\System32"), REG_EXPAND_SZ);
        assert_eq!(value_type_for("100%"), REG_EXPAND_SZ);
    }

    #[test]
    fn system_scope_requires_elevation() {
        assert!(!admin_required(Scope::User, false));
        assert!(!admin_required(Scope::User, true));
        assert!(!admin_required(Scope::System, true));
        assert!(admin_required(Scope::System, false));
        // 当前会话未提升时，公开 API 必须在碰注册表之前就拒绝，给的是“管理员”错误。
        if !is_elevated() {
            let err = set(Scope::System, "BOSUN_ENV_VARS_MUST_NOT_WRITE", "x").unwrap_err();
            assert!(err.contains("管理员"), "{err}");
            let err = delete(Scope::System, "BOSUN_ENV_VARS_MUST_NOT_DELETE").unwrap_err();
            assert!(err.contains("管理员"), "{err}");
        }
    }

    #[test]
    fn registry_roundtrip_on_temp_key() {
        let key = TestKey::new("roundtrip");
        let path = key.path.as_str();
        let before = list(Scope::User).ok();

        assert_eq!(
            list_at(HKEY_CURRENT_USER, path).unwrap(),
            Vec::<Variable>::new()
        );

        set_at(HKEY_CURRENT_USER, path, "PATH", r"%SystemRoot%\System32").unwrap();
        set_at(HKEY_CURRENT_USER, path, "alpha", "one").unwrap();
        set_at(HKEY_CURRENT_USER, path, "Beta", "").unwrap();

        // 排序：按名称不区分大小写（alpha < Beta < PATH），与注册表枚举顺序无关。
        let listed = list_sorted_at(HKEY_CURRENT_USER, path).unwrap();
        assert_eq!(
            listed,
            vec![
                Variable {
                    name: "alpha".into(),
                    value: "one".into()
                },
                Variable {
                    name: "Beta".into(),
                    value: String::new()
                },
                Variable {
                    name: "PATH".into(),
                    value: r"%SystemRoot%\System32".into()
                },
            ]
        );

        // 写进去的类型：含 % 是 REG_EXPAND_SZ，不含是 REG_SZ；原始值不被展开。
        let handle = open_key(HKEY_CURRENT_USER, path, KEY_QUERY_VALUE).unwrap();
        let (ty, bytes) = query_value(handle.0, "PATH").unwrap().unwrap();
        assert_eq!(ty, REG_EXPAND_SZ);
        assert_eq!(decode_utf16(&bytes), r"%SystemRoot%\System32");
        let (ty, bytes) = query_value(handle.0, "alpha").unwrap().unwrap();
        assert_eq!(ty, REG_SZ);
        assert_eq!(decode_utf16(&bytes), "one");
        assert!(query_value(handle.0, "missing").unwrap().is_none());
        drop(handle);

        // 覆盖：去掉 % 后类型回到 REG_SZ；大小写不敏感地命中同一个值。
        set_at(HKEY_CURRENT_USER, path, "PATH", r"C:\Windows").unwrap();
        set_at(HKEY_CURRENT_USER, path, "ALPHA", "updated").unwrap();
        let handle = open_key(HKEY_CURRENT_USER, path, KEY_QUERY_VALUE).unwrap();
        assert_eq!(query_value(handle.0, "PATH").unwrap().unwrap().0, REG_SZ);
        drop(handle);

        let listed = list_at(HKEY_CURRENT_USER, path).unwrap();
        assert_eq!(listed.len(), 3);
        let alpha = listed
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case("alpha"))
            .unwrap();
        assert_eq!(alpha.value, "updated");
        let path_var = listed
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case("path"))
            .unwrap();
        assert_eq!(path_var.value, r"C:\Windows");

        // 删除：大小写不敏感；删不存在给明确错误。
        delete_at(HKEY_CURRENT_USER, path, "Path").unwrap();
        let err = delete_at(HKEY_CURRENT_USER, path, "PATH").unwrap_err();
        assert!(err.contains("不存在"), "{err}");
        let names: Vec<String> = list_at(HKEY_CURRENT_USER, path)
            .unwrap()
            .into_iter()
            .map(|v| v.name)
            .collect();
        assert!(!names.iter().any(|n| n.eq_ignore_ascii_case("path")));
        assert_eq!(names.len(), 2);

        // 真实 HKCU\Environment 在测试前后应完全一致（测试只碰临时键）。
        let after = list(Scope::User).ok();
        if let (Some(before), Some(after)) = (before, after) {
            assert_eq!(before, after, "测试期间真实用户环境变量发生了变化");
        }
    }

    #[test]
    fn real_scopes_are_readable_and_sorted() {
        // 只读：验证两个真实键都能读，且公开 list 按名称不区分大小写排序。
        for scope in [Scope::User, Scope::System] {
            let vars =
                list(scope).unwrap_or_else(|err| panic!("读取 {scope:?} 环境变量失败：{err}"));
            let keys: Vec<String> = vars.iter().map(|v| v.name.to_uppercase()).collect();
            let mut sorted = keys.clone();
            sorted.sort();
            assert_eq!(keys, sorted, "{scope:?} 的列表应按名称不区分大小写排序");
            assert!(vars.iter().all(|v| !v.name.is_empty()));
        }
    }
}
