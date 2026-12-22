use windows::{
    core::{PCWSTR, PWSTR},
    Win32::Security::Credentials::*,
};

pub enum Action<'a> {
    Load,
    Save(&'a str),
    Forget,
}

#[cfg(test)]
#[test]
fn temporary_credential_roundtrip() {
    let path = std::path::PathBuf::from(r"D:\Temp\Bosun-Test\_tmp").join(format!(
        "credential-test-{}-{:?}.7z",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let sample = "临时验证-value";
    password(&path, Action::Save(sample)).unwrap();
    let read = password(&path, Action::Load);
    password(&path, Action::Forget).unwrap();
    assert_eq!(read.unwrap().as_deref(), Some(sample));
    assert!(password(&path, Action::Load).is_err());
}

pub fn password(path: &std::path::Path, action: Action<'_>) -> Result<Option<String>, String> {
    if !path.is_absolute() {
        return Err("请先指定压缩包绝对路径".into());
    }
    let mut target: Vec<_> = format!("Bosun/Archive/{}", path.display())
        .encode_utf16()
        .collect();
    if target.contains(&0) {
        return Err("路径无效".into());
    }
    target.push(0);
    let name = PCWSTR(target.as_ptr());
    let error = |e: windows::core::Error| format!("Windows 凭据管理器：{e}");
    unsafe {
        match action {
            Action::Forget => CredDeleteW(name, CRED_TYPE_GENERIC, None).map_err(error)?,
            Action::Save(secret) => {
                if secret.is_empty() || secret.len() > 2560 {
                    return Err("密码为空或超出凭据长度限制".into());
                }
                let record = CREDENTIALW {
                    Type: CRED_TYPE_GENERIC,
                    TargetName: PWSTR(target.as_mut_ptr()),
                    CredentialBlobSize: secret.len() as u32,
                    CredentialBlob: secret.as_ptr().cast_mut(),
                    Persist: CRED_PERSIST_LOCAL_MACHINE,
                    ..Default::default()
                };
                CredWriteW(&record, 0).map_err(error)?;
            }
            Action::Load => {
                let mut raw = std::ptr::null_mut();
                CredReadW(name, CRED_TYPE_GENERIC, None, &mut raw).map_err(error)?;
                let record = &*raw;
                let result = if record.CredentialBlob.is_null() || record.CredentialBlobSize == 0 {
                    Err("凭据为空".to_owned())
                } else {
                    std::str::from_utf8(std::slice::from_raw_parts(
                        record.CredentialBlob,
                        record.CredentialBlobSize as usize,
                    ))
                    .map(|v| Some(v.to_owned()))
                    .map_err(|_| "凭据格式无效".to_owned())
                };
                CredFree(raw.cast());
                return result;
            }
        }
    }
    Ok(None)
}
