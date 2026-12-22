//! Simple GitHub Releases update source.
//!
//! Downloads the published installer and verifies it against the release's
//! SHA256SUMS asset. This path is separate from the TUF-managed lab flow.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use reqwest::Client;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Channel, Outcome, Release};

const RELEASES_API: &str = "https://api.github.com/repos/Crequency/Bosun/releases?per_page=30";

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Clone, Debug)]
pub struct DownloadedUpdate {
    pub version: Version,
    pub installer: PathBuf,
    pub sha256: String,
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("无法初始化更新连接：{error}"))
}

fn client(timeout: Duration) -> Result<Client, String> {
    Client::builder()
        .user_agent(concat!("Bosun/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(8))
        .timeout(timeout)
        .build()
        .map_err(|error| format!("无法初始化更新连接：{error}"))
}

fn https_github(url: &str) -> bool {
    url.starts_with("https://github.com/Crequency/Bosun/releases/download/")
}

pub fn check(current: &str, channel: Channel) -> Result<Outcome, String> {
    let current = Version::parse(current).map_err(|_| "当前版本号无效")?;
    let client = client(Duration::from_secs(25))?;
    let releases: Vec<GhRelease> = runtime()?.block_on(async {
        let response = client
            .get(RELEASES_API)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|error| format!("无法连接 GitHub Releases：{error}"))?;
        if !response.status().is_success() {
            return Err(format!("GitHub Releases 返回 HTTP {}", response.status()));
        }
        response
            .json::<Vec<GhRelease>>()
            .await
            .map_err(|error| format!("无法解析 GitHub Releases：{error}"))
    })?;
    let mut best: Option<Release> = None;
    for release in releases {
        if release.draft || (channel == Channel::Stable && release.prerelease) {
            continue;
        }
        let Some(tag) = release.tag_name.strip_prefix('v') else {
            continue;
        };
        let Ok(version) = Version::parse(tag) else {
            continue;
        };
        if !version.cmp_precedence(&current).is_gt() {
            continue;
        }
        if best
            .as_ref()
            .is_some_and(|candidate| candidate.version.cmp_precedence(&version).is_gt())
        {
            continue;
        }
        let setup_name = format!("Bosun-{version}-win64-setup.exe");
        let checksum_name = format!("Bosun-{version}-win64-SHA256SUMS.txt");
        let Some(setup) = release.assets.iter().find(|asset| asset.name == setup_name) else {
            continue;
        };
        let Some(checksum) = release
            .assets
            .iter()
            .find(|asset| asset.name == checksum_name)
        else {
            continue;
        };
        if !https_github(&setup.browser_download_url)
            || !https_github(&checksum.browser_download_url)
        {
            continue;
        }
        best = Some(Release {
            version,
            setup_bytes: setup.size,
            summary: None,
            setup_url: Some(setup.browser_download_url.clone()),
            checksum_url: Some(checksum.browser_download_url.clone()),
        });
    }
    Ok(match best {
        Some(release) => Outcome::Available(release),
        None => Outcome::Current,
    })
}

pub fn download(
    release: &Release,
    directory: &Path,
    mut progress: impl FnMut(u64, u64),
) -> Result<DownloadedUpdate, String> {
    let setup_url = release
        .setup_url
        .as_deref()
        .ok_or("该更新没有 GitHub 安装包地址")?;
    let checksum_url = release
        .checksum_url
        .as_deref()
        .ok_or("该更新没有校验清单地址")?;
    let installer_name = format!("Bosun-{}-win64-setup.exe", release.version);
    let client = client(Duration::from_secs(300))?;
    fs::create_dir_all(directory).map_err(|error| format!("无法创建更新目录：{error}"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .map_err(|error| format!("无法创建更新临时文件：{error}"))?;
    let mut digest = Sha256::new();
    let mut received = 0u64;
    progress(received, release.setup_bytes);
    let checksum_text = runtime()?.block_on(async {
        let checksum = client
            .get(checksum_url)
            .send()
            .await
            .map_err(|error| format!("无法下载 SHA256SUMS：{error}"))?;
        if !checksum.status().is_success() {
            return Err(format!("下载 SHA256SUMS 返回 HTTP {}", checksum.status()));
        }
        let checksum_text = checksum
            .text()
            .await
            .map_err(|error| format!("无法读取 SHA256SUMS：{error}"))?;
        let mut installer = client
            .get(setup_url)
            .send()
            .await
            .map_err(|error| format!("无法下载安装包：{error}"))?;
        if !installer.status().is_success() {
            return Err(format!("下载安装包返回 HTTP {}", installer.status()));
        }
        while let Some(chunk) = installer
            .chunk()
            .await
            .map_err(|error| format!("无法读取安装包：{error}"))?
        {
            received += chunk.len() as u64;
            if received > release.setup_bytes {
                return Err("安装包超出发布清单标注的大小".into());
            }
            std::io::Write::write_all(&mut temporary, &chunk)
                .map_err(|error| format!("无法写入更新安装包：{error}"))?;
            digest.update(&chunk);
            progress(received, release.setup_bytes);
        }
        Ok::<_, String>(checksum_text)
    })?;
    if received != release.setup_bytes || received == 0 {
        return Err(format!(
            "安装包大小不匹配：期望 {}，实际 {}",
            release.setup_bytes, received
        ));
    }
    let expected = checksum_text
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?;
            (name == installer_name && hash.len() == 64).then(|| hash.to_ascii_lowercase())
        })
        .ok_or("SHA256SUMS 中没有该版本的安装包")?;
    let actual = hex::encode(digest.finalize());
    if actual != expected {
        return Err("安装包 SHA-256 校验失败".into());
    }
    let target = directory.join(&installer_name);
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("无法保存更新安装包：{error}"))?;
    temporary
        .persist(&target)
        .map_err(|error| format!("无法放置更新安装包：{}", error.error))?;
    Ok(DownloadedUpdate {
        version: release.version.clone(),
        installer: target,
        sha256: actual,
    })
}
