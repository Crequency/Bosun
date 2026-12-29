//! Restart Manager 占用者诊断：只读失败时的“谁可能正占着这个文件”。
//! 不杀进程、不提权；API 无法给答案时明确 unavailable，不把失败说成“没有占用”。

use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::RestartManager::{
    RmEndSession, RmGetList, RmRegisterResources, RmStartSession, RM_PROCESS_INFO,
};

pub const MAX_OWNERS: usize = 32;
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockOwner {
    pub pid: u32,
    pub app_name: String,
    pub service_name: Option<String>,
    /// RmMainWindow / RmOtherWindow / RmService / RmExplorer / RmConsole / RmCritical
    pub app_type: u32,
    pub restartable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockReport {
    pub owners: Vec<LockOwner>,
    /// RmGetList 的列表比 MAX_OWNERS 多，当前只显示前一部分。
    pub partial: bool,
    /// 查询本身失败/超时（此时 owners 为空不表示没有占用）。
    pub unavailable: Option<String>,
    pub ms: u64,
}

impl LockReport {
    pub fn describe(&self) -> String {
        if let Some(error) = &self.unavailable {
            return format!("占用者查询不可用：{error}（这不代表没有占用）");
        }
        if self.owners.is_empty() {
            return "Restart Manager 未报告占用该文件的进程（仅表示本次查询无结果）".to_string();
        }
        let names: Vec<String> = self.owners.iter().take(4).map(|owner| {
            let label = owner.service_name.as_deref().unwrap_or(owner.app_name.as_str());
            format!("{label} (PID {})", owner.pid)
        }).collect();
        let mut text = format!("可能占用：{}", names.join("、"));
        if self.owners.len() > names.len() { text.push_str(" 等"); }
        if self.partial { text.push_str("（仅显示前 32 个）"); }
        text
    }
}

pub fn who_locks(path: &str) -> LockReport {
    let started = Instant::now();
    let mut report = match query(path) {
        Ok((owners, partial)) => LockReport { owners, partial, ..LockReport::default() },
        Err(error) => LockReport { unavailable: Some(error), ..LockReport::default() },
    };
    report.ms = started.elapsed().as_millis() as u64;
    report
}

/// UI 入口用：在后台线程调用，超过 2 秒直接给 unavailable 而不是卡住界面。
pub fn who_locks_with_timeout(path: &str, timeout: Duration) -> LockReport {
    let path = path.to_string();
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("bosun-rm-lockers".into())
        .spawn(move || {
            let report = who_locks(&path);
            let _ = tx.send(report);
        });
    if let Err(error) = spawned {
        return LockReport {
            unavailable: Some(format!("无法启动占用者查询线程：{error}")),
            ..LockReport::default()
        };
    }
    match rx.recv_timeout(timeout) {
        Ok(report) => report,
        Err(_) => LockReport {
            unavailable: Some(format!("Restart Manager 查询超过 {} ms 未返回", timeout.as_millis())),
            ..LockReport::default()
        },
    }
}

fn query(path: &str) -> Result<(Vec<LockOwner>, bool), String> {
    if path.trim().is_empty() {
        return Err("路径为空".to_string());
    }
    unsafe {
        let mut session = 0u32;
        let mut key = [0u16; 33];
        let start = RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr()));
        if start != ERROR_SUCCESS {
            return Err(format!("RmStartSession 失败 (0x{:08X})", start.0));
        }
        let guard = SessionGuard(session);
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let files = [PCWSTR(wide.as_ptr())];
        let register = RmRegisterResources(session, Some(&files), None, None);
        if register != ERROR_SUCCESS {
            return Err(format!("RmRegisterResources 失败 (0x{:08X})", register.0));
        }
        let mut needed = 0u32;
        let mut count = 0u32;
        let mut reasons = 0u32;
        let first = RmGetList(session, &mut needed, &mut count, None, &mut reasons);
        if first == ERROR_SUCCESS {
            return Ok((Vec::new(), false));
        }
        if first != ERROR_MORE_DATA {
            return Err(format!("RmGetList 失败 (0x{:08X})", first.0));
        }
        let Some(cap) = (needed as usize).checked_sub(0) else { return Ok((Vec::new(), false)); };
        if cap == 0 {
            return Ok((Vec::new(), false));
        }
        let partial = cap > MAX_OWNERS;
        let take = cap.min(MAX_OWNERS);
        let mut buffer = vec![RM_PROCESS_INFO::default(); take];
        count = take as u32;
        let second = RmGetList(session, &mut needed, &mut count, Some(buffer.as_mut_ptr()), &mut reasons);
        if second != ERROR_SUCCESS && second != ERROR_MORE_DATA {
            return Err(format!("RmGetList 失败 (0x{:08X})", second.0));
        }
        let filled = (count as usize).min(take);
        let mut owners = Vec::with_capacity(filled);
        for info in buffer.into_iter().take(filled) {
            let app_name = wide_array_to_string(&info.strAppName);
            let service_name = wide_array_to_string(&info.strServiceShortName);
            let service_name = (!service_name.is_empty()).then_some(service_name);
            if info.Process.dwProcessId == 0 && app_name.is_empty() && service_name.is_none() {
                continue;
            }
            owners.push(LockOwner {
                pid: info.Process.dwProcessId,
                app_name,
                service_name,
                app_type: info.ApplicationType.0 as u32,
                restartable: info.bRestartable.as_bool(),
            });
        }
        owners.sort_by_key(|owner| (owner.pid, owner.app_name.clone()));
        owners.dedup_by_key(|owner| (owner.pid, owner.app_name.clone(), owner.service_name.clone()));
        drop(guard);
        Ok((owners, partial))
    }
}

fn wide_array_to_string(chars: &[u16]) -> String {
    let end = chars.iter().position(|&ch| ch == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..end]).trim().to_string()
}

struct SessionGuard(u32);
impl Drop for SessionGuard {
    fn drop(&mut self) {
        unsafe { let _ = RmEndSession(self.0); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_name_stops_at_nul_and_trims() {
        let name: Vec<u16> = " 记事本  ".encode_utf16().chain([0, b'X' as u16]).collect();
        assert_eq!(wide_array_to_string(&name), "记事本");
        assert_eq!(wide_array_to_string(&[]), "");
    }

    #[test]
    fn query_on_an_open_temp_file_reports_a_process_or_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rm-held.txt");
        std::fs::write(&path, b"held").unwrap();
        let handle = std::fs::File::open(&path).unwrap();
        let report = who_locks(&path.to_string_lossy());
        // 没有可用句柄时才可能 unavailable；本机应至少报告持有它的进程（通常就是本测试进程）。
        assert!(report.unavailable.is_none(), "unexpected unavailable: {report:?}");
        assert!(report.owners.iter().any(|owner| owner.pid == std::process::id()),
            "our own open file handle should be reported: {report:?}");
        drop(handle);
    }

    #[test]
    fn report_without_owner_is_not_worded_as_no_locks() {
        let report = LockReport::default();
        let text = report.describe();
        assert!(text.contains("未报告"), "{text}");
        let failed = LockReport { unavailable: Some("timeout".into()), ..LockReport::default() };
        assert!(failed.describe().contains("不代表没有占用"), "{}", failed.describe());
    }
}
