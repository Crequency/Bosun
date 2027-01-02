//! 读取当前 Windows 用户的默认 locale（BCP 47），供 i18n “跟随系统”使用。
use windows::Win32::Globalization::GetUserDefaultLocaleName;

/// 返回用户默认 locale 名称（例如 `zh-CN`）；API 失败返回 `None`。
pub fn user_default_locale_name() -> Option<String> {
    // LOCALE_NAME_MAX_LENGTH = 85；留一些余量。
    let mut buffer = [0u16; 128];
    let count = unsafe { GetUserDefaultLocaleName(&mut buffer) };
    if count <= 1 {
        return None;
    }
    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_default_locale_name_is_a_nonempty_language_tag() {
        let name = user_default_locale_name().expect("Windows user locale");
        assert!(!name.is_empty());
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }
}
