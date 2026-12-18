use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use futures::TryStreamExt;
use reqwest::Url;
use tough::{
    Transport, TransportError, TransportErrorKind, TransportStream,
    schema::{Root, Signed},
};

use crate::MAX_RESPONSE;

pub(super) const MAX_ROOT_UPDATES: u64 = 32;

type SignedRoot = Signed<Root>;
type VerifyError = Box<dyn std::error::Error + Send + Sync>;

pub(super) fn parse_embedded(bytes: &[u8]) -> Result<SignedRoot, VerifyError> {
    let root: SignedRoot = serde_json::from_slice(bytes)?;
    next_version(&root)?;
    root.signed.verify_role(&root)?;
    Ok(root)
}

#[derive(Clone, Debug)]
pub(super) struct PersistentRoots<T> {
    upstream: T,
    dir: PathBuf,
    trusted: Arc<Mutex<SignedRoot>>,
}

pub(super) fn with_cache<T: Transport + Clone>(
    embedded: &[u8],
    cache: &Path,
    upstream: T,
) -> Result<(Vec<u8>, PersistentRoots<T>), VerifyError> {
    let dir = cache.join("trusted-roots");
    fs::create_dir_all(&dir)?;
    let mut bytes = embedded.to_vec();
    let mut trusted = parse_embedded(&bytes)?;
    loop {
        let version = next_version(&trusted)?;
        let file = match File::open(dir.join(format!("{version}.root.json"))) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        };
        bytes.clear();
        file.take(MAX_RESPONSE as u64 + 1).read_to_end(&mut bytes)?;
        trusted = verify_rotation(&trusted, &bytes)?;
    }
    Ok((
        bytes,
        PersistentRoots {
            upstream,
            dir,
            trusted: Arc::new(Mutex::new(trusted)),
        },
    ))
}

fn next_version(trusted: &SignedRoot) -> io::Result<u64> {
    let version = trusted.signed.version.get();
    if version > u64::MAX - MAX_ROOT_UPDATES {
        return Err(io::Error::other("TUF root version is out of range"));
    }
    Ok(version + 1)
}

fn verify_rotation(trusted: &SignedRoot, bytes: &[u8]) -> Result<SignedRoot, VerifyError> {
    if bytes.len() > MAX_RESPONSE {
        return Err(io::Error::other("TUF root exceeds size limit").into());
    }
    let candidate: SignedRoot = serde_json::from_slice(bytes)?;
    if candidate.signed.version.get() != next_version(trusted)? {
        return Err(io::Error::other("unexpected TUF root version").into());
    }
    next_version(&candidate)?;
    trusted.signed.verify_role(&candidate)?;
    candidate.signed.verify_role(&candidate)?;
    Ok(candidate)
}

#[async_trait::async_trait]
impl<T: Transport + Clone> Transport for PersistentRoots<T> {
    async fn fetch(&self, url: Url) -> Result<TransportStream, TransportError> {
        let filename = url.path().rsplit('/').next().unwrap_or_default();
        if !filename.ends_with(".root.json") {
            return self.upstream.fetch(url).await;
        }

        // tough treats an error opening a root stream as a missing root. Deliver errors
        // through the stream so only an explicit 404 ends the root rotation normally.
        let result = self.fetch_root(&url, filename).await;
        Ok(Box::pin(futures::stream::once(std::future::ready(
            result.map(Into::into),
        ))))
    }
}

impl<T: Transport> PersistentRoots<T> {
    async fn fetch_root(&self, url: &Url, filename: &str) -> Result<Vec<u8>, TransportError> {
        let fail = |cause: VerifyError| {
            TransportError::new_with_cause(TransportErrorKind::Other, url, cause)
        };
        let bytes = self
            .upstream
            .fetch(url.clone())
            .await?
            .try_fold(Vec::new(), |mut bytes, chunk| async move {
                if chunk.len() > MAX_RESPONSE - bytes.len() {
                    return Err(fail(io::Error::other("TUF root exceeds size limit").into()));
                }
                bytes.extend_from_slice(&chunk);
                Ok(bytes)
            })
            .await?;
        let mut trusted = self
            .trusted
            .lock()
            .map_err(|_| fail(io::Error::other("TUF root state lock poisoned").into()))?;
        let version = next_version(&trusted).map_err(|err| fail(err.into()))?;
        let expected = format!("{version}.root.json");
        if filename != expected {
            return Err(fail(
                io::Error::other("unexpected TUF root filename").into(),
            ));
        }
        let candidate = verify_rotation(&trusted, &bytes).map_err(fail)?;

        // Keep the exact signed bytes and persist each verified rotation before reading
        // timestamp metadata. A later network failure must not undo a root rotation.
        let mut file =
            tempfile::NamedTempFile::new_in(&self.dir).map_err(|err| fail(err.into()))?;
        file.write_all(&bytes).map_err(|err| fail(err.into()))?;
        file.as_file().sync_all().map_err(|err| fail(err.into()))?;
        file.persist_noclobber(self.dir.join(expected))
            .map_err(|err| fail(err.into()))?;
        *trusted = candidate;
        Ok(bytes)
    }
}
