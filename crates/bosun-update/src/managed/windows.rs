use std::{
    ffi::{c_void, OsStr, OsString},
    io,
    mem::{size_of, zeroed},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    time::Duration,
};

use semver::Version;
use sha2::{Digest, Sha256};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, HANDLE,
        WAIT_OBJECT_0,
    },
    Security::{
        Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG},
        WinTrust::*,
    },
    Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    },
    System::{JobObjects::*, Threading::*},
};

struct Handle(HANDLE);

impl Handle {
    fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // All handles in this type belong to the current process.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

pub(super) fn nonce() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    // The OS provider fills exactly the bytes supplied by the caller.
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!(
            "BCryptGenRandom returned {status:#x}"
        )));
    }
    Ok(hex::encode(bytes))
}

pub(super) fn verify_publisher(path: &Path, publisher: &[u8], sandbox: bool) -> Result<(), String> {
    let path = wide(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: if sandbox {
            WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE
        } else {
            WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
        },
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let raw = (&mut data as *mut WINTRUST_DATA).cast();
    // The trust provider owns the certificate pointers until STATEACTION_CLOSE.
    let status = unsafe { WinVerifyTrust(null_mut(), &mut action, raw) };
    let valid = if status == 0 {
        unsafe {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            if provider.is_null() {
                false
            } else {
                let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
                if let Some(signer) = signer.as_ref().filter(|signer| signer.csCertChain > 0) {
                    if let Some(cert) = signer
                        .pasCertChain
                        .as_ref()
                        .and_then(|link| link.pCert.as_ref())
                    {
                        let bytes = std::slice::from_raw_parts(
                            cert.pbCertEncoded,
                            cert.cbCertEncoded as usize,
                        );
                        Sha256::digest(bytes) == Sha256::digest(publisher)
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
        }
    } else {
        false
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        WinVerifyTrust(
            null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        )
    };
    if !valid {
        return Err(format!("无法验证 Authenticode 发布者（{status:#x}）"));
    }
    Ok(())
}

pub(super) fn file_version(path: &Path) -> io::Result<Version> {
    let path = wide(path.as_os_str());
    let query = wide(OsStr::new("\\"));
    let mut ignored = 0;
    // The version APIs write into the caller-owned resource buffer.
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), &mut ignored);
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
        let buffer = buffer.as_mut_ptr().cast::<c_void>();
        if GetFileVersionInfoW(path.as_ptr(), 0, size, buffer) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut value = null_mut();
        let mut len = 0;
        if VerQueryValueW(buffer, query.as_ptr(), &mut value, &mut len) == 0
            || value.is_null()
            || len < size_of::<VS_FIXEDFILEINFO>() as u32
        {
            return Err(io::Error::other("missing Windows version resource"));
        }
        let info = value.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        Ok(Version::new(
            (info.dwProductVersionMS >> 16).into(),
            (info.dwProductVersionMS & 0xffff).into(),
            (info.dwProductVersionLS >> 16).into(),
        ))
    }
}

pub(super) fn process_is(pid: u32, expected: &Path) -> bool {
    use std::os::windows::ffi::OsStringExt;
    // Reopen the exact process in the receipt, then confirm its executable.
    let Ok(process) = Handle::new(unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x0010_0000, 0, pid)
    }) else {
        return false;
    };
    let mut path = vec![0u16; 32_768];
    let mut length = path.len() as u32;
    if unsafe { WaitForSingleObject(process.0, 0) } == WAIT_OBJECT_0
        || unsafe { QueryFullProcessImageNameW(process.0, 0, path.as_mut_ptr(), &mut length) } == 0
    {
        return false;
    }
    let path = OsString::from_wide(&path[..length as usize]);
    super::same_exe(Path::new(&path), expected)
}

pub(super) fn wait_for_installers(job_name: &str) -> io::Result<()> {
    let name = wide(OsStr::new(job_name));
    for _ in 0..100 {
        // The named object remains present while an installer from an interrupted worker exits.
        let raw = unsafe { OpenJobObjectW(4, 0, name.as_ptr()) };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                Ok(())
            } else {
                Err(error)
            };
        }
        drop(Handle(raw));
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(io::Error::other("previous installer job is still active"))
}

pub(super) fn install(
    installer: &Path,
    destination: &Path,
    log: &Path,
    job_name: &str,
    after_launch: impl FnOnce(),
) -> io::Result<u32> {
    let name = wide(OsStr::new(job_name));
    let job = Handle::new(unsafe { CreateJobObjectW(null(), name.as_ptr()) })?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Err(io::Error::other("installer job is already active"));
    }
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let mut size = 0;
    // Put the process in the job atomically at creation. No child can outlive a worker crash
    // between CreateProcess and AssignProcessToJobObject.
    unsafe {
        if SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
    }
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
    let list = storage.as_mut_ptr().cast();
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for Attributes {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.0) };
        }
    }
    let attributes = Attributes(list);
    let mut job_list = [job.0];
    if unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            job_list.as_mut_ptr().cast(),
            size_of::<HANDLE>(),
            null_mut(),
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let exe = wide(installer.as_os_str());
    let mut command = OsString::from("\"");
    command.push(installer);
    command.push("\" /VERYSILENT /SUPPRESSMSGBOXES /SP- /CURRENTUSER /NORESTART /RESTARTEXITCODE=31 /NOCLOSEAPPLICATIONS /NORESTARTAPPLICATIONS \"/DIR=");
    command.push(destination);
    command.push("\" \"/LOG=");
    command.push(log);
    command.push("\"");
    let mut command = wide(&command);
    let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attributes.0;
    let mut process: PROCESS_INFORMATION = unsafe { zeroed() };
    if unsafe {
        CreateProcessW(
            exe.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
            null(),
            null(),
            &startup.StartupInfo,
            &mut process,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let process_handle = Handle(process.hProcess);
    let _thread = Handle(process.hThread);
    after_launch();
    if unsafe { WaitForSingleObject(process_handle.0, 120_000) } != WAIT_OBJECT_0 {
        return Err(io::Error::other("installer did not exit before timeout"));
    }
    let mut exit = 0;
    if unsafe { GetExitCodeProcess(process_handle.0, &mut exit) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(exit)
}
