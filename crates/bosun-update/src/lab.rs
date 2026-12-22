//! Installer acquisition and offline re-verification for the Windows Sandbox lab.

use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

use futures::TryStreamExt;
use serde::Serialize;
use tough::{FilesystemTransport, Repository, TargetName};

use super::*;

const ORIGIN: &str = "https://localhost:8443/";

#[derive(Serialize)]
pub struct Packages {
    pub current: String,
    pub candidate: String,
}

#[cfg(feature = "update-lab")]
pub async fn stage(
    root: &[u8],
    ca: &[u8],
    cache: &Path,
    output: &Path,
    current: &Version,
) -> Result<Packages, String> {
    stage_with_progress(root, ca, cache, output, current, |_, _| {}).await
}

pub(crate) async fn stage_with_progress(
    root: &[u8],
    ca: &[u8],
    cache: &Path,
    output: &Path,
    current: &Version,
    mut progress: impl FnMut(u64, u64),
) -> Result<Packages, String> {
    fs::create_dir_all(cache).map_err(io_error)?;
    let origin = Url::parse(ORIGIN).expect("valid lab origin");
    let base = origin.join("metadata/").expect("valid lab metadata path");
    let targets = origin.join("targets/").expect("valid lab targets path");
    let client = reqwest::Client::builder()
        .tls_certs_only([reqwest::Certificate::from_pem(ca).map_err(io_error)?])
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(io_error)?;
    let transport = Https {
        client,
        base: base.clone(),
        targets: Some(targets.clone()),
    };
    let repository = load_repository(
        root,
        base,
        targets,
        transport,
        cache,
        ExpirationEnforcement::Safe,
    )
    .await?;
    let Outcome::Available(release) = select(
        &repository.targets().signed.targets,
        current,
        Channel::Stable,
        17763,
    )?
    else {
        return Err("Windows Sandbox feed has no compatible newer stable release".into());
    };
    let packages = package_names(current, &release.version)?;
    let parent = output.parent().ok_or("staging directory has no parent")?;
    let staging = tempfile::tempdir_in(parent).map_err(io_error)?;
    let total =
        target(&repository, &packages.current)?.1 + target(&repository, &packages.candidate)?.1;
    let mut received = 0;
    progress(received, total);
    for name in [&packages.current, &packages.candidate] {
        let (target_name, length, _) = target(&repository, name)?;
        let stream = repository
            .read_target(&target_name)
            .await
            .map_err(io_error)?
            .ok_or("installer missing from signed metadata")?;
        let mut stream = std::pin::pin!(stream);
        let mut file = File::create_new(staging.path().join(name)).map_err(io_error)?;
        while let Some(chunk) = stream.try_next().await.map_err(io_error)? {
            file.write_all(&chunk).map_err(io_error)?;
            received += chunk.len() as u64;
            progress(received, total);
        }
        if file.metadata().map_err(io_error)?.len() != length {
            return Err(format!("incorrect installer length: {name}"));
        }
        file.sync_all().map_err(io_error)?;
    }
    repository
        .cache_metadata(staging.path().join("metadata"), false)
        .await
        .map_err(io_error)?;
    fs::rename(staging.path(), output).map_err(io_error)?;
    Ok(packages)
}

pub async fn verify(
    root: &[u8],
    cache: &Path,
    staged: &Path,
    current: &Version,
    candidate: &Version,
    rollback_only: bool,
) -> Result<Packages, String> {
    let packages = package_names(current, candidate)?;
    let metadata =
        Url::from_directory_path(staged.join("metadata")).map_err(|_| "invalid metadata path")?;
    let targets = Url::from_directory_path(staged).map_err(|_| "invalid staging path")?;
    // Only the previous version of an interrupted transaction can use the
    // cached repository after its timestamp expires. Signatures and hashes still apply.
    let expiration = if rollback_only {
        ExpirationEnforcement::Unsafe
    } else {
        ExpirationEnforcement::Safe
    };
    let repository = load_repository(
        root,
        metadata,
        targets,
        FilesystemTransport,
        cache,
        expiration,
    )
    .await?;
    let names = [&packages.current, &packages.candidate];
    let names = if rollback_only {
        &names[..1]
    } else {
        names.as_slice()
    };
    for name in names {
        let (_, length, digest) = target(&repository, name)?;
        let mut file = File::open(staged.join(name)).map_err(io_error)?;
        if file.metadata().map_err(io_error)?.len() != length {
            return Err(format!("incorrect staged installer length: {name}"));
        }
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer).map_err(io_error)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        if hash.finalize().as_slice() != digest {
            return Err(format!("staged installer hash mismatch: {name}"));
        }
    }
    Ok(packages)
}

pub(crate) fn package_names(current: &Version, candidate: &Version) -> Result<Packages, String> {
    if !candidate.cmp_precedence(current).is_gt()
        || [current, candidate]
            .iter()
            .any(|v| !v.pre.is_empty() || !v.build.is_empty())
    {
        return Err("lab requires an upgrade between stable versions".into());
    }
    Ok(Packages {
        current: format!("Bosun-{current}-win64-setup.exe"),
        candidate: format!("Bosun-{candidate}-win64-setup.exe"),
    })
}

fn target<'a>(
    repository: &'a Repository,
    name: &str,
) -> Result<(TargetName, u64, &'a [u8]), String> {
    let target_name = TargetName::new(name).map_err(io_error)?;
    let target = repository
        .targets()
        .signed
        .targets
        .get(&target_name)
        .ok_or_else(|| format!("no signed installer for {name}"))?;
    if target.length == 0 || target.length > MAX_INSTALLER as u64 {
        return Err(format!("installer size out of range: {name}"));
    }
    Ok((target_name, target.length, target.hashes.sha256.as_ref()))
}

fn io_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}
