//! 看门狗是真子进程的集成测试：不依赖真实崩溃（子进程用退出码伪装），
//! 覆盖正常退出、异常退出、expected_exit、协议 hello/heartbeat、报告生成与重启限流。
//! 所有临时数据只写入 D:\Temp\Bosun-Test\watchdog-it（或 CI 的 temp）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use bosun_watchdog::client;
use bosun_watchdog::report::MAX_REPORT_BYTES;
use bosun_watchdog::{protocol, util};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let root = std::env::var_os("BOSUN_WATCHDOG_TEST_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let preferred = PathBuf::from(r"D:\Temp\Bosun-Test\watchdog-it");
                if preferred.parent().is_some_and(|parent| parent.exists()) {
                    preferred
                } else {
                    std::env::temp_dir().join("Bosun-Watchdog-IT")
                }
            });
        let dir = root.join(format!("{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&dir).expect("create integration-test scratch dir");
        Self { dir }
    }

    fn crashes(&self) -> PathBuf { self.dir.join("crashes") }
    fn logs(&self) -> PathBuf { self.dir.join("logs") }

    fn crash_reports(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.crashes()) else { return Vec::new() };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                name.starts_with("crash-") && name.ends_with(".json")
            })
            .collect();
        paths.sort();
        paths
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn watchdog_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_bosun-watchdog"))
}

fn pipe_name(tag: &str) -> String {
    format!("bosun-wdtest-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// 用 cmd + ping 让“被测进程”存活 `pings` 次 ping（约 pings-1 秒）后以 `code` 退出。
/// 这正是一个不依赖真实崩溃的子进程：退出码非 0 就等价于看门狗眼里的异常退出。
fn spawn_fake_parent(pings: u32, code: i32) -> Child {
    let script = format!("ping -n {pings} 127.0.0.1 >nul & exit {code}");
    Command::new("cmd.exe")
        .args(["/C", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fake parent cmd")
}

fn spawn_watchdog(scratch: &Scratch, parent_pid: u32, pipe: &str, extra: &[&str]) -> Child {
    let mut command = Command::new(watchdog_bin());
    command.args([
        "--parent", &parent_pid.to_string(),
        "--pipe", pipe,
        "--data-dir", &scratch.dir.to_string_lossy(),
        "--version", "1.2.3",
        "--retention-days", "7",
        "--test-mode",
        "--no-dialog",
    ]);
    command.args(extra);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bosun-watchdog")
}

fn wait_timeout(child: &mut Child, timeout: Duration) -> ExitStatus {
    let start = Instant::now();
    loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => return status,
            None if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("watchdog did not exit within {timeout:?}");
            }
            None => thread::sleep(Duration::from_millis(25)),
        }
    }
}

fn wait_child(mut child: Child) -> i32 {
    child.wait().expect("wait fake parent").code().expect("exit code")
}

fn read_reports(scratch: &Scratch) -> Vec<serde_json::Value> {
    scratch
        .crash_reports()
        .iter()
        .map(|path| {
            let text = fs::read_to_string(path).expect("read crash report");
            serde_json::from_str(&text).expect("crash report is valid JSON")
        })
        .collect()
}

#[test]
fn unexpected_exit_writes_bounded_report_without_pipe() {
    let scratch = Scratch::new("crash-nopipe");
    let parent = spawn_fake_parent(2, 7);
    let parent_pid = parent.id();
    let pipe = pipe_name("absent");
    let mut watchdog = spawn_watchdog(&scratch, parent_pid, &pipe, &[]);
    let status = wait_timeout(&mut watchdog, Duration::from_secs(20));
    assert!(status.success(), "watchdog exit: {status:?}");
    assert_eq!(wait_child(parent), 7);

    let reports = read_reports(&scratch);
    assert_eq!(reports.len(), 1, "one unexpected exit → one crash report");
    let report = &reports[0];
    assert_eq!(report["schema"], 1);
    assert_eq!(report["source"], "watchdog");
    assert_eq!(report["kind"], "unexpected-exit");
    assert_eq!(report["exitCode"], 7);
    assert_eq!(report["exitCodeHex"], "0x00000007");
    assert_eq!(report["pid"], parent_pid);
    assert_eq!(report["version"], "1.2.3");
    assert_eq!(report["helloReceived"], false);
    assert_eq!(report["restartBlocked"], false);
    assert_eq!(report["restartAttemptsInWindow"], 0);
    assert!(report["logTail"].is_array());
    for path in scratch.crash_reports() {
        let size = fs::metadata(&path).unwrap().len() as usize;
        assert!(size <= MAX_REPORT_BYTES, "{path:?} = {size} bytes");
    }
    let no_temp = fs::read_dir(scratch.crashes())
        .unwrap()
        .flatten()
        .all(|entry| !entry.file_name().to_string_lossy().ends_with(".tmp"));
    assert!(no_temp, "no temp file may remain after atomic rename");
    // 没点重启就不会写限流状态。
    assert!(!scratch.crashes().join("watchdog-restarts.json").exists());
    let log = fs::read_to_string(scratch.logs().join("watchdog.log")).expect("watchdog.log");
    assert!(log.contains("watchdog started"), "{log}");
    assert!(log.contains("unexpected exit"), "{log}");
}

#[test]
fn zero_exit_is_normal_and_silent() {
    let scratch = Scratch::new("normal-exit");
    let parent = spawn_fake_parent(2, 0);
    let parent_pid = parent.id();
    let pipe = pipe_name("absent");
    let mut watchdog = spawn_watchdog(&scratch, parent_pid, &pipe, &[]);
    let status = wait_timeout(&mut watchdog, Duration::from_secs(20));
    assert!(status.success(), "watchdog exit: {status:?}");
    assert_eq!(wait_child(parent), 0);
    assert!(read_reports(&scratch).is_empty(), "normal exit must not write a crash report");
    assert!(!scratch.crashes().join("watchdog-restarts.json").exists());
}

#[test]
fn expected_exit_update_suppresses_crash_and_restart_even_with_nonzero_code() {
    let scratch = Scratch::new("expected-update");
    let pipe = pipe_name("expected");
    let mut server = client::test_pipe_server(&pipe).expect("create current-user pipe server");
    let parent = spawn_fake_parent(6, 7);
    let parent_pid = parent.id();
    let mut watchdog = spawn_watchdog(&scratch, parent_pid, &pipe, &[]);
    server.accept().expect("watchdog connects to the pipe");
    server.send(&protocol::hello(parent_pid, "1.2.3"));
    server.send(&protocol::heartbeat(1));
    server.send(&protocol::heartbeat(2));
    server.send(&protocol::expected_exit("update"));
    // 更新安装器可能在 clean_exit 送达前就杀掉进程：这里模拟“只发了 expected_exit 就被终止”。
    drop(server);
    let status = wait_timeout(&mut watchdog, Duration::from_secs(25));
    assert!(status.success(), "watchdog exit: {status:?}");
    assert_eq!(wait_child(parent), 7);
    assert!(read_reports(&scratch).is_empty(), "expected exit (update) must never raise a crash dialog/report");
    assert!(!scratch.crashes().join("watchdog-restarts.json").exists(), "expected exit must not restart/record an attempt");
    let log = fs::read_to_string(scratch.logs().join("watchdog.log")).unwrap();
    assert!(log.contains("expected exit"), "{log}");
    assert!(log.contains("no dialog, no restart"), "{log}");
}

#[test]
fn hello_and_heartbeats_reach_the_crash_report() {
    let scratch = Scratch::new("protocol-hello");
    let pipe = pipe_name("hello");
    let mut server = client::test_pipe_server(&pipe).expect("create pipe server");
    let parent = spawn_fake_parent(4, 9);
    let parent_pid = parent.id();
    let mut watchdog = spawn_watchdog(&scratch, parent_pid, &pipe, &[]);
    server.accept().expect("watchdog connects");
    server.send(&protocol::hello(parent_pid, "1.2.3"));
    server.send(&protocol::heartbeat(1));
    server.send(&protocol::heartbeat(2));
    drop(server);
    let status = wait_timeout(&mut watchdog, Duration::from_secs(25));
    assert!(status.success(), "watchdog exit: {status:?}");
    assert_eq!(wait_child(parent), 9);
    let reports = read_reports(&scratch);
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(report["exitCode"], 9);
    assert_eq!(report["helloReceived"], true);
    assert_eq!(report["helloVersion"], "1.2.3");
    assert_eq!(report["heartbeats"], 2);
}

#[test]
fn restart_window_blocks_auto_restart_after_recent_attempts() {
    let scratch = Scratch::new("restart-window");
    fs::create_dir_all(scratch.crashes()).unwrap();
    let now = util::unix_ms();
    let recent = [now - 30_000, now - 20_000, now - 10_000];
    fs::write(
        scratch.crashes().join("watchdog-restarts.json"),
        serde_json::to_vec(&serde_json::json!({ "restarts": recent, "schema": 1 })).unwrap(),
    )
    .unwrap();
    let parent = spawn_fake_parent(2, 3);
    let parent_pid = parent.id();
    let pipe = pipe_name("blocked");
    let mut watchdog = spawn_watchdog(
        &scratch,
        parent_pid,
        &pipe,
        &["--auto-restart", "--restart-limit", "3", "--restart-window", "600"],
    );
    let status = wait_timeout(&mut watchdog, Duration::from_secs(20));
    assert!(status.success(), "watchdog exit: {status:?}");
    assert_eq!(wait_child(parent), 3);
    let reports = read_reports(&scratch);
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert_eq!(report["restartBlocked"], true);
    assert_eq!(report["restartAttemptsInWindow"], 3);
    assert_eq!(report["restartLimit"], 3);
    assert_eq!(report["restartWindowSecs"], 600);
    // 被限流后不能写新的尝试（仍是原来的三条）。
    let state: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(scratch.crashes().join("watchdog-restarts.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(state["restarts"].as_array().unwrap().len(), 3);
    let _ = Path::new("");
}
