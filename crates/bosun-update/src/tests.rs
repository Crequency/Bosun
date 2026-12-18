use std::{collections::BTreeMap, future::ready, path::Path};

use serde_json::Value;

use super::*;

// Signed test metadata. The fixture has no installer bytes or private keys.
fn fixture() -> Value {
    serde_json::from_str(include_str!("../tests/fixtures/feed.json")).unwrap()
}

#[test]
fn build_configuration_is_valid_offline() {
    validate_configuration().unwrap();
}

#[derive(Clone, Debug)]
struct Feed {
    metadata: BTreeMap<String, String>,
    unavailable: Option<&'static str>,
}

impl Feed {
    fn from(fixture: &Value, name: &str) -> Self {
        Self {
            metadata: serde_json::from_value(fixture[name].clone()).unwrap(),
            unavailable: None,
        }
    }
}

#[async_trait::async_trait]
impl Transport for Feed {
    async fn fetch(&self, url: Url) -> Result<TransportStream, TransportError> {
        let file = url.path().strip_prefix("/metadata/").unwrap();
        assert!(file.ends_with(".json"), "unexpected target fetch: {url}");
        if Some(file) == self.unavailable {
            return Err(TransportError::new(TransportErrorKind::Other, &url));
        }
        let bytes = self
            .metadata
            .get(file)
            .ok_or_else(|| TransportError::new(TransportErrorKind::FileNotFound, &url))?;
        Ok(Box::pin(futures::stream::once(ready(Ok(bytes
            .clone()
            .into())))))
    }
}

fn run(
    fixture: &Value,
    feed: Feed,
    cache: &Path,
    version: &str,
    channel: Channel,
) -> Result<Outcome, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(verified_check(
            fixture["root"].as_str().unwrap().as_bytes(),
            Url::parse("https://bosun.test/metadata/").unwrap(),
            feed,
            cache,
            &Version::parse(version).unwrap(),
            channel,
            19045,
        ))
}

#[test]
fn chooses_compatible_release_by_channel_and_never_downgrades() {
    let fixture = fixture();
    let cache = tempfile::tempdir().unwrap();
    let check = |version, channel| {
        run(
            &fixture,
            Feed::from(&fixture, "initial"),
            cache.path(),
            version,
            channel,
        )
        .unwrap()
    };
    let Outcome::Available(stable) = check("1.1.2", Channel::Stable) else {
        panic!("expected stable update")
    };
    assert_eq!(stable.version.to_string(), "1.2.0");
    assert_eq!(
        stable.notes_url(),
        "https://github.com/Crequency/Bosun/releases/tag/v1.2.0"
    );
    let Outcome::Available(preview) = check("1.1.2", Channel::Preview) else {
        panic!("expected preview update")
    };
    assert_eq!(preview.version.to_string(), "1.3.0-beta.1");
    assert_eq!(
        check("1.3.0-beta.1", Channel::Stable),
        Outcome::Incompatible
    );
    assert_eq!(check("1.5.0", Channel::Preview), Outcome::Current);
}

#[test]
fn rejects_tampered_expired_and_replayed_metadata() {
    let fixture = fixture();
    let cache = tempfile::tempdir().unwrap();
    let check = |feed| run(&fixture, feed, cache.path(), "1.1.2", Channel::Stable);
    let mut tampered = Feed::from(&fixture, "initial");
    let timestamp = tampered.metadata.get_mut("timestamp.json").unwrap();
    *timestamp = timestamp.replace("2099-", "2098-");
    assert!(check(tampered).is_err());
    assert!(check(Feed::from(&fixture, "expired")).is_err());
    assert!(check(Feed::from(&fixture, "newer")).is_ok());
    assert!(check(Feed::from(&fixture, "initial")).is_err());
}

#[test]
fn retains_verified_rotation_when_timestamp_fails() {
    let fixture = fixture();
    let cache = tempfile::tempdir().unwrap();
    let check = |feed| run(&fixture, feed, cache.path(), "1.1.2", Channel::Stable);
    assert!(check(Feed::from(&fixture, "initial")).is_ok());

    let mut rotated = Feed::from(&fixture, "rotated");
    rotated.unavailable = Some("timestamp.json");
    assert!(check(rotated.clone()).is_err());
    assert!(cache.path().join("trusted-roots/2.root.json").is_file());
    assert!(check(Feed::from(&fixture, "initial")).is_err());

    rotated.unavailable = None;
    rotated.metadata.remove("2.root.json");
    assert!(check(rotated).is_ok());
}

#[test]
fn rejects_uncertified_roots_and_rotation_transport_failures() {
    let fixture = fixture();
    let cache = tempfile::tempdir().unwrap();
    let check = |feed| run(&fixture, feed, cache.path(), "1.1.2", Channel::Stable);
    let mut feed = Feed::from(&fixture, "initial");
    feed.unavailable = Some("2.root.json");
    assert!(check(feed.clone()).is_err());

    let untrusted = fixture["untrustedRoot"].as_str().unwrap();
    feed.unavailable = None;
    feed.metadata.insert("2.root.json".into(), untrusted.into());
    assert!(check(feed).is_err());
    let cached_root = cache.path().join("trusted-roots/2.root.json");
    assert!(!cached_root.exists());
    fs::write(cached_root, untrusted).unwrap();
    assert!(check(Feed::from(&fixture, "initial")).is_err());
}
