//! Signed update discovery. Only the isolated lab feature downloads installers.

use std::{
    fs::{self, OpenOptions},
    path::Path,
    time::{Duration, SystemTime},
};

use reqwest::{StatusCode, Url};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tough::{
    ExpirationEnforcement, Limits, RepositoryLoader, Transport, TransportError, TransportErrorKind,
    TransportStream,
};

#[cfg(feature = "update-lab")]
pub mod lab;
#[cfg(not(feature = "update-lab"))]
mod lab;
pub mod github;
pub mod managed;
#[cfg(test)]
mod tests;
mod trusted_root;

pub const RELEASES_URL: &str = "https://github.com/Crequency/Bosun/releases";
pub const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
pub const BACKOFF: Duration = Duration::from_secs(60 * 60);
const MAX_RESPONSE: usize = 1024 * 1024;
const PROTOCOL: u32 = 1;
const ROOT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/update-root.json"));

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Preview,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Release {
    pub version: Version,
    pub setup_bytes: u64,
    pub summary: Option<String>,
    /// GitHub asset URLs used by the simple production updater; TUF targets leave these empty.
    pub setup_url: Option<String>,
    pub checksum_url: Option<String>,
}

impl Release {
    pub fn notes_url(&self) -> String {
        format!("{RELEASES_URL}/tag/v{}", self.version)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Outcome {
    Current,
    Available(Release),
    Incompatible,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    version: Version,
    channel: Channel,
    commit: String,
    min_windows_build: u32,
    min_updater_protocol: u32,
    summary: Option<String>,
}

pub fn configured() -> bool {
    !ROOT.is_empty()
}

/// Verify the build-time trust anchor without contacting the repository.
pub fn validate_configuration() -> Result<(), String> {
    if configured() {
        let _ = metadata_base()?;
        trusted_root::parse_embedded(ROOT)
            .map_err(|err| format!("无法验证内嵌更新信任根：{err}"))?;
    }
    Ok(())
}

fn metadata_base() -> Result<Url, String> {
    let base = option_env!("BOSUN_EMBEDDED_UPDATE_URL").ok_or("此构建未配置可信更新源")?;
    let base = Url::parse(base).map_err(|_| "更新源地址无效")?;
    if base.scheme() != "https"
        || base.host_str().is_none()
        || !base.path().ends_with('/')
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err("更新源必须为 HTTPS 目录地址".into());
    }
    Ok(base)
}

/// Returns `None` when an automatic check is not due yet. Manual checks bypass
/// cadence, but still serialize access to TUF's persistent rollback state.
pub fn check(
    cache: &Path,
    version: &str,
    channel: Channel,
    automatic: bool,
) -> Result<Option<Outcome>, String> {
    let base = metadata_base()?;
    let current = Version::parse(version).map_err(|_| "当前版本号无效")?;
    let windows_build = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or("无法识别 Windows 版本")?;
    let cache = cache.join(hex::encode(Sha256::digest(base.as_str())));
    fs::create_dir_all(&cache).map_err(|err| format!("无法创建更新缓存：{err}"))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(cache.join("check.lock"))
        .map_err(|err| format!("无法访问更新缓存：{err}"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) if automatic => return Ok(None),
        Err(std::fs::TryLockError::WouldBlock) => return Err("另一个 Bosun 正在检查更新".into()),
        Err(err) => return Err(format!("无法锁定更新缓存：{err}")),
    }
    let channel_suffix = match channel {
        Channel::Stable => "stable",
        Channel::Preview => "preview",
    };
    let last_check = cache.join(format!("last-check-{channel_suffix}"));
    let last_attempt = cache.join(format!("last-attempt-{channel_suffix}"));
    if automatic && elapsed_since_write(&last_check).is_some_and(|elapsed| elapsed < DAILY) {
        return Ok(None);
    }
    if automatic && elapsed_since_write(&last_attempt).is_some_and(|elapsed| elapsed < BACKOFF) {
        return Ok(None);
    }
    fs::write(last_attempt, []).map_err(|err| format!("无法保存更新检查时间：{err}"))?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .user_agent(concat!("Bosun/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "无法初始化 HTTPS 更新连接")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("无法初始化更新检查：{err}"))?;
    let transport = Https {
        client,
        base: base.clone(),
        targets: None,
    };
    let result = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(30),
            verified_check(
                ROOT,
                base,
                transport,
                &cache,
                &current,
                channel,
                windows_build,
            ),
        )
        .await
        .map_err(|_| "更新检查超时".to_owned())?
    })?;
    fs::write(last_check, []).map_err(|err| format!("无法保存更新检查时间：{err}"))?;
    Ok(Some(result))
}

fn elapsed_since_write(path: &Path) -> Option<Duration> {
    SystemTime::now()
        .duration_since(path.metadata().ok()?.modified().ok()?)
        .ok()
}

async fn verified_check(
    root: &[u8],
    base: Url,
    transport: impl Transport + Clone + 'static,
    cache: &Path,
    current: &Version,
    channel: Channel,
    windows_build: u32,
) -> Result<Outcome, String> {
    let repository = load_repository(
        root,
        base.clone(),
        base,
        transport,
        cache,
        ExpirationEnforcement::Safe,
    )
    .await?;
    select(
        &repository.targets().signed.targets,
        current,
        channel,
        windows_build,
    )
}

async fn load_repository(
    root: &[u8],
    base: Url,
    targets: Url,
    transport: impl Transport + Clone + 'static,
    cache: &Path,
    expiration: ExpirationEnforcement,
) -> Result<tough::Repository, String> {
    let limits = Limits {
        max_root_updates: trusted_root::MAX_ROOT_UPDATES,
        max_root_size: MAX_RESPONSE as u64,
        ..Limits::default()
    };
    let (root, transport) = trusted_root::with_cache(root, cache, transport)
        .map_err(|err| format!("无法验证更新信任根：{err}"))?;
    RepositoryLoader::new(&root, base, targets)
        .transport(transport)
        .expiration_enforcement(expiration)
        .datastore(cache)
        .limits(limits)
        .load()
        .await
        .map_err(|err| format!("无法获取或验证更新元数据：{err}"))
}

fn select(
    targets: &std::collections::HashMap<tough::TargetName, tough::schema::Target>,
    current: &Version,
    channel: Channel,
    windows_build: u32,
) -> Result<Outcome, String> {
    let mut best: Option<Release> = None;
    let mut incompatible = false;
    let mut recognized = false;
    for (name, target) in targets {
        let Some(version) = name
            .raw()
            .strip_prefix("Bosun-")
            .and_then(|name| name.strip_suffix("-win64-setup.exe"))
        else {
            continue;
        };
        let invalid = || format!("更新发布条目无效：{}", name.raw());
        let metadata: Metadata =
            serde_json::from_value(target.custom.get("bosun").cloned().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
        if metadata.version.to_string() != version
            || !metadata.version.build.is_empty()
            || target.length == 0
            || metadata.commit.len() != 40
            || !metadata.commit.bytes().all(|byte| byte.is_ascii_hexdigit())
            || (metadata.channel == Channel::Stable) != metadata.version.pre.is_empty()
        {
            return Err(invalid());
        }
        if metadata.channel == Channel::Preview && channel == Channel::Stable {
            continue;
        }
        recognized = true;
        if !metadata.version.cmp_precedence(current).is_gt() {
            continue;
        }
        if windows_build < metadata.min_windows_build || PROTOCOL < metadata.min_updater_protocol {
            incompatible = true;
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|candidate| metadata.version.cmp_precedence(&candidate.version).is_gt())
        {
            best = Some(Release {
                version: metadata.version,
                setup_bytes: target.length,
                summary: metadata
                    .summary
                    .map(|text| text.chars().take(320).collect()),
                setup_url: None,
                checksum_url: None,
            });
        }
    }
    if !recognized {
        return Err("更新源没有为当前通道提供 Windows x64 发布记录".into());
    }
    Ok(match best {
        Some(release) => Outcome::Available(release),
        None if incompatible => Outcome::Incompatible,
        None => Outcome::Current,
    })
}

#[derive(Clone, Debug)]
struct Https {
    client: reqwest::Client,
    base: Url,
    targets: Option<Url>,
}

const MAX_INSTALLER: usize = 512 * 1024 * 1024;

#[async_trait::async_trait]
impl Transport for Https {
    async fn fetch(&self, url: Url) -> Result<TransportStream, TransportError> {
        let failure = || TransportError::new(TransportErrorKind::Other, &url);
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(failure());
        }
        let matches =
            |base: &Url| url.origin() == base.origin() && url.path().starts_with(base.path());
        let limit = if matches(&self.base) {
            MAX_RESPONSE
        } else if self.targets.as_ref().is_some_and(matches) {
            MAX_INSTALLER
        } else {
            return Err(failure());
        };
        let response =
            self.client.get(url.clone()).send().await.map_err(|err| {
                TransportError::new_with_cause(TransportErrorKind::Other, &url, err)
            })?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(TransportError::new(TransportErrorKind::FileNotFound, &url));
        }
        if response.status() != StatusCode::OK {
            let error = std::io::Error::other(format!("HTTP {}", response.status()));
            return Err(TransportError::new_with_cause(
                TransportErrorKind::Other,
                &url,
                error,
            ));
        }
        if response
            .content_length()
            .is_some_and(|length| length > limit as u64)
        {
            return Err(failure());
        }
        Ok(Box::pin(futures::stream::try_unfold(
            (response, limit, url),
            |(mut response, remaining, url)| async move {
                let chunk = response.chunk().await.map_err(|err| {
                    TransportError::new_with_cause(TransportErrorKind::Other, &url, err)
                })?;
                if chunk.as_ref().is_some_and(|chunk| chunk.len() > remaining) {
                    return Err(TransportError::new(TransportErrorKind::Other, &url));
                }
                Ok(chunk.map(|chunk| {
                    let remaining = remaining - chunk.len();
                    (chunk, (response, remaining, url))
                }))
            },
        )))
    }
}
