//! Per-user Inno update transactions and the out-of-install worker.
//!
//! A release build has no managed installation policy. The Sandbox build supplies
//! a separate trust policy and accepts only the lab's registered installation.

mod windows;

use std::{
    env,
    fs::{self, File, OpenOptions},
    io::Write,
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use semver::Version;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{A96E2602-81FD-404D-8E9C-60D9F990A89F}_is1";
const WORKER_ARG: &str = "--managed-update-worker";
const HEALTH_ENV: &str = "BOSUN_MANAGED_HEALTH";
const CHILD_TIMEOUT: Duration = Duration::from_secs(40);
const RECOVERY_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const RECOVERY_NAME: &str = "!BosunManagedUpdate";

#[derive(Clone)]
pub struct Policy {
    home: PathBuf,
    install: PathBuf,
    root: &'static [u8],
    tls_ca: &'static [u8],
    publisher: &'static [u8],
    sandbox: bool,
    version: Version,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Prepared,
    WaitingForExit,
    Installing,
    CheckingCandidate,
    Restoring,
    CheckingRollback,
    Confirmed,
    Restored,
}

impl Phase {
    fn needs_worker(self) -> bool {
        !matches!(self, Self::Prepared | Self::Confirmed | Self::Restored)
    }
}

#[derive(Deserialize, Serialize)]
struct Transaction {
    id: String,
    old: Version,
    candidate: Version,
    phase: Phase,
    health: Option<String>,
    child: Option<u32>,
    error: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    nonce: String,
    pid: u32,
    version: Version,
}

pub struct Admission {
    pub policy: Policy,
    pub health: Option<Health>,
    _lease: File,
}

pub enum Startup {
    Unmanaged,
    Exit,
    Run(Admission),
}

#[derive(Clone)]
pub struct Health {
    receipt: PathBuf,
    nonce: String,
    version: Version,
}

impl Health {
    pub fn ready(self) -> Result<(), String> {
        atomic_write(
            &self.receipt,
            &Receipt {
                nonce: self.nonce,
                pid: std::process::id(),
                version: self.version,
            },
        )
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub phase: Phase,
    pub version: String,
    pub error: Option<String>,
}

pub fn is_worker_argument(value: &str) -> bool {
    value == WORKER_ARG
}

fn policy(version: &str) -> Option<Policy> {
    #[cfg(feature = "managed-lab")]
    {
        let root = include_bytes!(concat!(env!("OUT_DIR"), "/managed-root.json"));
        let tls_ca = include_bytes!(concat!(env!("OUT_DIR"), "/managed-ca.pem"));
        let publisher = include_bytes!(concat!(env!("OUT_DIR"), "/managed-signer.cer"));
        if root.is_empty()
            || tls_ca.is_empty()
            || publisher.is_empty()
            || env::var("USERNAME").as_deref() != Ok("WDAGUtilityAccount")
        {
            return None;
        }
        let home = PathBuf::from(env::var_os("LOCALAPPDATA")?).join("BosunManagedLab");
        Some(Policy {
            home,
            install: PathBuf::from(r"C:\Bosun-Update-Lab\app"),
            root,
            tls_ca,
            publisher,
            sandbox: true,
            version: Version::parse(version).ok()?,
        })
    }
    #[cfg(not(feature = "managed-lab"))]
    {
        let _ = version;
        None
    }
}

pub fn startup(version: &str) -> Result<Startup, String> {
    let Some(policy) = policy(version) else {
        return Ok(Startup::Unmanaged);
    };
    let executable = env::current_exe().map_err(detail)?;
    if !same_exe(&executable, &policy.executable()) {
        return Ok(Startup::Unmanaged);
    }
    let transaction = policy.read()?;
    let health = match &transaction {
        Some(tx) if tx.phase.needs_worker() => {
            if let Some(receipt) = policy.health_invitation(tx) {
                Some(receipt)
            } else {
                policy.spawn_worker()?;
                return Ok(Startup::Exit);
            }
        }
        _ => None,
    };
    policy.check_installation(&policy.version)?;
    let lease = policy.lock_file("running.lock")?;
    lease.try_lock_shared().map_err(detail)?;
    // Re-read under the running lease so a regular startup cannot race an installer.
    if health.is_none() && policy.read()?.is_some_and(|tx| tx.phase.needs_worker()) {
        drop(lease);
        policy.spawn_worker()?;
        return Ok(Startup::Exit);
    }
    Ok(Startup::Run(Admission {
        policy,
        health,
        _lease: lease,
    }))
}

pub fn worker(version: &str) -> Result<(), String> {
    let policy = policy(version).ok_or("此构建未启用受管理更新")?;
    if !same_exe(&env::current_exe().map_err(detail)?, &policy.worker_path()) {
        return Err("更新助手必须在独立的更新目录中启动".into());
    }
    let _guard = policy.lock_file("transaction.lock")?;
    let start = Instant::now();
    loop {
        match _guard.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            Err(err) => return Err(detail(err)),
        }
    }
    let mut tx = policy.read()?.ok_or("缺少更新事务")?;
    if !tx.phase.needs_worker() {
        policy.clear_recovery();
        return Ok(());
    }
    let result = policy.drive(&mut tx);
    if let Err(error) = &result {
        let restart_old = tx.phase == Phase::WaitingForExit;
        if restart_old {
            tx.phase = Phase::Prepared;
        }
        tx.error = Some(error.clone());
        policy.write(&tx)?;
        if restart_old && policy.check_installation(&tx.old).is_ok() {
            policy.clear_recovery();
            let _ = policy.launch_app();
        }
    }
    if !tx.phase.needs_worker() {
        policy.clear_recovery();
    }
    result
}

impl Policy {
    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn status(&self) -> Result<Option<Status>, String> {
        Ok(self.read()?.map(|tx| Status {
            phase: tx.phase,
            version: tx.candidate.to_string(),
            error: tx.error,
        }))
    }

    pub fn download(&self, progress: impl FnMut(u64, u64)) -> Result<(), String> {
        let _guard = self.lock_file("transaction.lock")?;
        _guard.try_lock().map_err(detail)?;
        self.check_installation(&self.version)?;
        if let Some(tx) = self.read()? {
            if tx.phase == Phase::Prepared {
                return Ok(());
            }
            if tx.phase.needs_worker() {
                return Err("已有更新事务正在等待恢复".into());
            }
        }
        let id = windows::nonce().map_err(detail)?;
        let dir = self.home.join(&id);
        fs::create_dir(&dir).map_err(detail)?;
        let packages = runtime()?.block_on(crate::lab::stage_with_progress(
            self.root,
            self.tls_ca,
            &self.home.join("tuf"),
            &dir.join("packages"),
            &self.version,
            progress,
        ))?;
        let candidate = packages
            .candidate
            .strip_prefix("Bosun-")
            .and_then(|name| name.strip_suffix("-win64-setup.exe"))
            .ok_or("更新安装包名称无效")?;
        let tx = Transaction {
            id,
            old: self.version.clone(),
            candidate: Version::parse(candidate).map_err(detail)?,
            phase: Phase::Prepared,
            health: None,
            child: None,
            error: None,
        };
        let _ = self.verified_installers(&tx, false)?;
        self.write(&tx)
    }

    pub fn arm(&self) -> Result<(), String> {
        let _guard = self.lock_file("transaction.lock")?;
        _guard.try_lock().map_err(detail)?;
        let mut tx = self.read()?.ok_or("更新还未下载")?;
        if tx.phase != Phase::Prepared || tx.old != self.version {
            return Err("更新已在处理或与当前版本不匹配".into());
        }
        self.check_installation(&tx.old)?;
        windows::verify_publisher(&self.executable(), self.publisher, self.sandbox)?;
        let mut copied = tempfile::NamedTempFile::new_in(&self.home).map_err(detail)?;
        std::io::copy(
            &mut File::open(self.executable()).map_err(detail)?,
            &mut copied,
        )
        .map_err(detail)?;
        copied.as_file().sync_all().map_err(detail)?;
        copied.persist(self.worker_path()).map_err(detail)?;
        self.register_recovery()?;
        tx.phase = Phase::WaitingForExit;
        tx.error = None;
        self.write(&tx)?;
        match self.spawn_worker() {
            Ok(()) => Ok(()),
            Err(error) => {
                tx.phase = Phase::Prepared;
                self.write(&tx)?;
                self.clear_recovery();
                Err(error)
            }
        }
    }

    fn spawn_worker(&self) -> Result<(), String> {
        let helper = self.worker_path();
        windows::verify_publisher(&helper, self.publisher, self.sandbox)?;
        Command::new(helper)
            .arg(WORKER_ARG)
            .current_dir(&self.home)
            .env_remove(HEALTH_ENV)
            .creation_flags(0x0800_0000)
            .spawn()
            .map(|_| ())
            .map_err(detail)
    }

    fn register_recovery(&self) -> Result<(), String> {
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(RECOVERY_KEY)
            .map_err(detail)?;
        let command = format!("\"{}\" {WORKER_ARG}", self.worker_path().display());
        key.set_value(RECOVERY_NAME, &command).map_err(detail)
    }

    fn clear_recovery(&self) {
        if let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RECOVERY_KEY) {
            let _ = key.delete_value(RECOVERY_NAME);
        }
    }

    fn drive(&self, tx: &mut Transaction) -> Result<(), String> {
        if tx.phase == Phase::WaitingForExit {
            let lease = match self.wait_for_exit() {
                Ok(lease) => lease,
                Err(error) => {
                    tx.phase = Phase::Prepared;
                    return Err(error);
                }
            };
            self.check_installation(&tx.old)?;
            let installers = self.verified_installers(tx, false)?;
            tx.phase = Phase::Installing;
            self.write(tx)?;
            let installed = self.invoke_installer(tx, &installers.candidate, &tx.candidate, false);
            drop(lease);
            match installed.and_then(|_| self.launch_and_confirm(tx, false)) {
                Ok(()) => return Ok(()),
                Err(error) => tx.error = Some(error),
            }
        } else if matches!(tx.phase, Phase::CheckingCandidate | Phase::CheckingRollback)
            && self.accept_receipt(tx)?
        {
            return Ok(());
        }
        let lease = self.wait_for_exit()?;
        self.check_destination()?;
        let installers = self.verified_installers(tx, true)?;
        tx.phase = Phase::Restoring;
        tx.health = None;
        tx.child = None;
        self.write(tx)?;
        self.invoke_installer(tx, &installers.current, &tx.old, true)?;
        drop(lease);
        self.launch_and_confirm(tx, true)
    }

    fn wait_for_exit(&self) -> Result<File, String> {
        let lease = self.lock_file("running.lock")?;
        for _ in 0..150 {
            match lease.try_lock() {
                Ok(()) => return Ok(lease),
                Err(std::fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(err) => return Err(detail(err)),
            }
        }
        Err("Bosun 仍在运行，安装或恢复已暂停".into())
    }

    fn invoke_installer(
        &self,
        tx: &Transaction,
        package: &Path,
        version: &Version,
        rollback: bool,
    ) -> Result<(), String> {
        let job_name = format!("Local\\BosunUpdate-{}", tx.id);
        windows::wait_for_installers(&job_name).map_err(detail)?;
        let log = self.home.join(&tx.id).join(if rollback {
            "restore.log"
        } else {
            "install.log"
        });
        let exit = windows::install(package, &self.install, &log, &job_name, || {
            if !rollback {
                failpoint(self.sandbox, "installer");
            }
        })
        .map_err(detail)?;
        if exit != 0 {
            return Err(format!("安装程序退出码 {exit}"));
        }
        if !rollback {
            failpoint(self.sandbox, "installed");
        }
        self.check_installation(version)?;
        windows::verify_publisher(&self.executable(), self.publisher, self.sandbox)
    }

    fn launch_and_confirm(&self, tx: &mut Transaction, rollback: bool) -> Result<(), String> {
        let nonce = windows::nonce().map_err(detail)?;
        let directory = self.home.join(&tx.id);
        let old_receipt = directory.join("ready.json");
        if old_receipt.exists() {
            fs::remove_file(&old_receipt).map_err(detail)?;
        }
        tx.phase = if rollback {
            Phase::CheckingRollback
        } else {
            Phase::CheckingCandidate
        };
        tx.health = Some(nonce.clone());
        tx.child = None;
        self.write(tx)?;
        let mut command = self.app_command();
        command.env(HEALTH_ENV, nonce);
        let mut child = command.spawn().map_err(detail)?;
        tx.child = Some(child.id());
        self.write(tx)?;
        let start = Instant::now();
        while start.elapsed() < CHILD_TIMEOUT {
            if child.try_wait().map_err(detail)?.is_some() {
                return Err("Bosun 在首帧确认前退出".into());
            }
            if self.accept_receipt(tx)? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Bosun 未能在限时内确认首帧".into())
    }

    fn app_command(&self) -> Command {
        let mut command = Command::new(self.executable());
        // A Sandbox-only pipe lets the test driver observe the relaunched GUI.
        if self.sandbox {
            command.args(["--debug-pipe", "bosun-managed-lab"]);
        }
        command
    }

    fn launch_app(&self) -> Result<(), String> {
        self.app_command()
            .env_remove(HEALTH_ENV)
            .spawn()
            .map(|_| ())
            .map_err(detail)
    }

    fn accept_receipt(&self, tx: &mut Transaction) -> Result<bool, String> {
        let receipt: Option<Receipt> = read_json(&self.home.join(&tx.id).join("ready.json"))?;
        let Some(receipt) = receipt else {
            return Ok(false);
        };
        let rollback = tx.phase == Phase::CheckingRollback;
        let version = if rollback { &tx.old } else { &tx.candidate };
        if tx.health.as_ref() != Some(&receipt.nonce)
            || tx.child != Some(receipt.pid)
            || &receipt.version != version
            || !windows::process_is(receipt.pid, &self.executable())
        {
            return Ok(false);
        }
        self.check_installation(version)?;
        tx.phase = if rollback {
            Phase::Restored
        } else {
            Phase::Confirmed
        };
        tx.health = None;
        tx.child = None;
        self.write(tx)?;
        Ok(true)
    }

    fn health_invitation(&self, tx: &Transaction) -> Option<Health> {
        let expected = match tx.phase {
            Phase::CheckingCandidate => &tx.candidate,
            Phase::CheckingRollback => &tx.old,
            _ => return None,
        };
        let nonce = env::var(HEALTH_ENV).ok()?;
        if &self.version != expected || tx.health.as_ref() != Some(&nonce) {
            return None;
        }
        Some(Health {
            receipt: self.home.join(&tx.id).join("ready.json"),
            nonce,
            version: self.version.clone(),
        })
    }

    fn verified_installers(&self, tx: &Transaction, rollback: bool) -> Result<Installers, String> {
        let staged = self.home.join(&tx.id).join("packages");
        let packages = crate::lab::package_names(&tx.old, &tx.candidate)?;
        let current = staged.join(packages.current);
        let candidate = staged.join(packages.candidate);
        let old = protect(&current)?;
        let new = if rollback {
            None
        } else {
            Some(protect(&candidate)?)
        };
        let _ = runtime()?.block_on(crate::lab::verify(
            self.root,
            &self.home.join("tuf"),
            &staged,
            &tx.old,
            &tx.candidate,
            rollback,
        ))?;
        windows::verify_publisher(&current, self.publisher, self.sandbox)?;
        if new.is_some() {
            windows::verify_publisher(&candidate, self.publisher, self.sandbox)?;
        }
        Ok(Installers {
            current,
            candidate,
            _old: old,
            _new: new,
        })
    }

    fn lock_file(&self, name: &str) -> Result<File, String> {
        fs::create_dir_all(&self.home).map_err(detail)?;
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.home.join(name))
            .map_err(detail)
    }

    fn check_destination(&self) -> Result<(), String> {
        let entry = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY);
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(detail(error)),
        };
        let location: String = entry.get_value("InstallLocation").map_err(detail)?;
        if !same_exe(Path::new(&location), &self.install) {
            return Err("安装位置与用户级卸载登记不一致".into());
        }
        Ok(())
    }

    fn check_installation(&self, version: &Version) -> Result<(), String> {
        self.check_destination()?;
        let entry = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(UNINSTALL_KEY)
            .map_err(detail)?;
        let registered: String = entry.get_value("DisplayVersion").map_err(detail)?;
        let executable = self.executable();
        if Version::parse(&registered).map_err(detail)? != *version
            || windows::file_version(&executable).map_err(detail)? != *version
        {
            return Err(format!("安装版本与期望版本 {version} 不一致"));
        }
        Ok(())
    }

    fn read(&self) -> Result<Option<Transaction>, String> {
        let tx: Option<Transaction> = read_json(&self.home.join("transaction.json"))?;
        if tx.as_ref().is_some_and(|tx| {
            tx.id.len() != 32
                || !tx.id.bytes().all(|b| b.is_ascii_hexdigit())
                || tx.candidate <= tx.old
        }) {
            return Err("更新事务记录无效".into());
        }
        Ok(tx)
    }

    fn write(&self, tx: &Transaction) -> Result<(), String> {
        atomic_write(&self.home.join("transaction.json"), tx)
    }

    fn worker_path(&self) -> PathBuf {
        self.home.join("worker.exe")
    }

    fn executable(&self) -> PathBuf {
        self.install.join("bosun.exe")
    }
}

struct Installers {
    current: PathBuf,
    candidate: PathBuf,
    _old: File,
    _new: Option<File>,
}

fn protect(path: &Path) -> Result<File, String> {
    // Keep a read handle that denies write and delete sharing through process creation.
    OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .map_err(detail)
}

fn atomic_write(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let parent = path.parent().ok_or("缺少更新记录目录")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(detail)?;
    serde_json::to_writer(&mut temporary, value).map_err(detail)?;
    temporary.flush().map_err(detail)?;
    temporary.as_file().sync_all().map_err(detail)?;
    temporary.persist(path).map(|_| ()).map_err(detail)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(file).map(Some).map_err(detail),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(detail(error)),
    }
}

fn same_exe(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy()),
        _ => false,
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(detail)
}

fn detail(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn failpoint(sandbox: bool, checkpoint: &str) {
    if sandbox
        && cfg!(feature = "managed-lab")
        && env::var("BOSUN_MANAGED_LAB_INTERRUPT").as_deref() == Ok(checkpoint)
    {
        if checkpoint == "installer" {
            std::thread::sleep(Duration::from_millis(350));
        }
        std::process::exit(87);
    }
}
