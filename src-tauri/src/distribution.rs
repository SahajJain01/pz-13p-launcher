//! Where the pack comes from: `src-tauri/distribution.json`, compiled in (spec "Self-update",
//! global constraints). `{ base_url, channel, pack_public_keys }`; staging values point at a
//! local test server and production values are filled in at handover. Private keys never
//! enter the repository.
//!
//! `pack_public_keys` lists 1 to 4 pack-signing public keys; a channel signed by any of them
//! is accepted, so the pack key can be rotated without an outage (ship a launcher listing
//! `[old, new]`, wait for players to update, publish with the new key, later drop the old
//! one; docs/publishing.md). The legacy single `pack_public_key` field is still read; a file
//! may not set both.
//!
//! A release build refuses a plain `http://` base URL outright and the committed staging pack
//! key (`updater_config::STAGING_PACK_PUBLIC_KEYS`); a debug build accepts `http://` only for
//! a loopback host (local staging). `build.rs` fails a release build with either (it runs the
//! same checks through `updater_config::check`).
use std::time::Duration;

use pack_core::VerifyingKey;
use serde::Deserialize;

use crate::{
    error::{BackendError, BackendResult},
    sync::{HttpTimeouts, RetrySettings, SyncConfig},
};

const DISTRIBUTION_JSON: &str = include_str!("../distribution.json");

/// Most pack public keys a launcher may trust at once.
pub(crate) const MAX_PACK_PUBLIC_KEYS: usize = 4;

/// The file as written (both key spellings accepted on input).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DistributionFile {
    base_url: String,
    channel: String,
    #[serde(default)]
    pack_public_key: Option<String>,
    #[serde(default)]
    pack_public_keys: Option<Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Distribution {
    pub(crate) base_url: String,
    pub(crate) channel: String,
    /// 1..=[`MAX_PACK_PUBLIC_KEYS`] base64 keys, validated and distinct.
    pub(crate) pack_public_keys: Vec<String>,
}

/// Parses and validates the compiled-in distribution for this build profile.
pub(crate) fn load() -> BackendResult<Distribution> {
    parse(DISTRIBUTION_JSON, cfg!(debug_assertions))
}

pub(crate) fn parse(text: &str, debug_build: bool) -> BackendResult<Distribution> {
    let file: DistributionFile = serde_json::from_str(text).map_err(|error| {
        BackendError::InvalidSettings(format!("invalid distribution.json: {error}"))
    })?;
    check_base_url(&file.base_url, debug_build)?;
    if !is_valid_channel_name(&file.channel) {
        return Err(BackendError::InvalidSettings(format!(
            "distribution.json channel must be 1-32 characters of a-z, 0-9 and -: {:?}",
            file.channel
        )));
    }
    let keys = match (file.pack_public_key, file.pack_public_keys) {
        (Some(key), None) => vec![key],
        (None, Some(keys)) => keys,
        (Some(_), Some(_)) => {
            return Err(BackendError::InvalidSettings(
                "distribution.json sets both pack_public_key and pack_public_keys; keep only pack_public_keys".to_owned(),
            ))
        }
        (None, None) => {
            return Err(BackendError::InvalidSettings(
                "distribution.json has no pack_public_keys".to_owned(),
            ))
        }
    };
    if keys.is_empty() || keys.len() > MAX_PACK_PUBLIC_KEYS {
        return Err(BackendError::InvalidSettings(format!(
            "distribution.json pack_public_keys must list 1 to {MAX_PACK_PUBLIC_KEYS} keys, found {}",
            keys.len()
        )));
    }
    let mut decoded: Vec<VerifyingKey> = Vec::with_capacity(keys.len());
    for key in &keys {
        let value = decode_key(key)?;
        if decoded.contains(&value) {
            return Err(BackendError::InvalidSettings(format!(
                "distribution.json pack_public_keys lists {key} twice"
            )));
        }
        if !debug_build && crate::updater_config::is_staging_pack_key(key) {
            return Err(BackendError::InvalidSettings(
                "distribution.json lists the committed staging pack public key; a release build needs the production keys".to_owned(),
            ));
        }
        decoded.push(value);
    }
    Ok(Distribution {
        base_url: file.base_url,
        channel: file.channel,
        pack_public_keys: keys,
    })
}

fn decode_key(key: &str) -> BackendResult<VerifyingKey> {
    pack_core::decode_public_key(key).map_err(|error| {
        BackendError::InvalidSettings(format!("distribution.json pack_public_keys: {error}"))
    })
}

/// `[a-z0-9-]{1,32}`. Checked at load, so a misconfigured channel is a configuration error
/// rather than an endless "offline" state at fetch time.
pub(crate) fn is_valid_channel_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `https://` always; `http://` only to a loopback host and only in a debug build.
pub(crate) fn check_base_url(url: &str, debug_build: bool) -> BackendResult<()> {
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("https://") {
        if host_of(rest).is_empty() {
            return Err(invalid_url(url));
        }
        return Ok(());
    }
    if let Some(rest) = lower.strip_prefix("http://") {
        let host = host_of(rest);
        let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
        if debug_build && loopback {
            return Ok(());
        }
        return Err(BackendError::InvalidSettings(format!(
            "distribution.json base_url must use https:// (plain http is accepted only for a loopback host in debug builds): {url}"
        )));
    }
    Err(invalid_url(url))
}

fn host_of(rest: &str) -> &str {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or_default();
    if authority.starts_with('[') {
        return authority
            .find(']')
            .map_or(authority, |end| &authority[..=end]);
    }
    authority.split(':').next().unwrap_or_default()
}

fn invalid_url(url: &str) -> BackendError {
    BackendError::InvalidSettings(format!("distribution.json base_url is not a URL: {url}"))
}

impl Distribution {
    /// A sync configuration for real runs (spec defaults: 4 workers, retries with backoff).
    pub(crate) fn sync_config(&self) -> BackendResult<SyncConfig> {
        let keys = self
            .pack_public_keys
            .iter()
            .map(|key| decode_key(key))
            .collect::<BackendResult<Vec<_>>>()?;
        let (first, _) = keys.split_first().ok_or_else(|| {
            BackendError::InvalidSettings("distribution.json has no pack_public_keys".to_owned())
        })?;
        let mut config = SyncConfig::new(self.base_url.clone(), *first);
        config.public_keys = keys;
        config.channel = self.channel.clone();
        Ok(config)
    }

    /// A configuration for quick reachability checks (status display, Play gating): no
    /// retries and short timeouts, so an offline launcher answers within a few seconds.
    pub(crate) fn quick_check_config(&self, timeout: Duration) -> BackendResult<SyncConfig> {
        let mut config = self.sync_config()?;
        config.retry = RetrySettings {
            max_retries: 0,
            ..RetrySettings::default()
        };
        config.timeouts = HttpTimeouts {
            connect: timeout,
            response: timeout,
            read: timeout,
            ..HttpTimeouts::default()
        };
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::{check_base_url, parse, DISTRIBUTION_JSON};

    #[test]
    fn release_builds_refuse_plain_http_and_debug_builds_allow_only_loopback() {
        for url in [
            "http://127.0.0.1:8787",
            "http://localhost:8787/x",
            "http://[::1]:80",
        ] {
            assert!(check_base_url(url, true).is_ok(), "{url}");
            assert!(check_base_url(url, false).is_err(), "{url}");
        }
        for url in [
            "http://cdn.13thpandemic.net",
            "http://127.0.0.1.evil.example",
            "http://localhost@evil.example",
            "ftp://cdn.example",
            "cdn.example",
            "https://",
        ] {
            assert!(check_base_url(url, true).is_err(), "{url}");
            assert!(check_base_url(url, false).is_err(), "{url}");
        }
        assert!(check_base_url("https://cdn.13thpandemic.net", false).is_ok());
        assert!(check_base_url("HTTPS://cdn.13thpandemic.net/pack", true).is_ok());
    }

    #[test]
    fn the_compiled_in_distribution_is_valid_for_this_build() {
        let distribution = parse(DISTRIBUTION_JSON, cfg!(debug_assertions)).unwrap();
        assert_eq!(distribution.channel, "stable");
        assert!(distribution.sync_config().is_ok());
        // The staging file must never reach a release build unchanged.
        if distribution.base_url.starts_with("http://") {
            assert!(parse(DISTRIBUTION_JSON, false).is_err());
        }
    }

    fn new_key() -> String {
        pack_core::encode_public_key(&pack_core::generate_signing_key().verifying_key())
    }

    #[test]
    fn a_list_of_one_to_four_distinct_pack_keys_is_accepted() {
        let keys: Vec<String> = (0..5).map(|_| new_key()).collect();
        let file = |keys: &[String]| {
            serde_json::json!({
                "base_url": "https://x.example",
                "channel": "stable",
                "pack_public_keys": keys,
            })
            .to_string()
        };
        for count in 1..=4 {
            let parsed = parse(&file(&keys[..count]), false).unwrap();
            assert_eq!(parsed.pack_public_keys, keys[..count]);
            assert_eq!(parsed.sync_config().unwrap().public_keys.len(), count);
        }
        assert!(parse(&file(&keys), false).is_err());
        assert!(parse(&file(&[]), false).is_err());
        assert!(parse(&file(&[keys[0].clone(), keys[0].clone()]), false).is_err());
        assert!(parse(&file(&[keys[0].clone(), "not-a-key".to_owned()]), false).is_err());
        // Legacy single key still reads; both spellings at once are refused; none is refused.
        let legacy = format!(
            r#"{{"base_url":"https://x.example","channel":"stable","pack_public_key":"{}"}}"#,
            keys[0]
        );
        assert_eq!(
            parse(&legacy, false).unwrap().pack_public_keys,
            [keys[0].clone()]
        );
        let both = legacy.replace('}', &format!(r#","pack_public_keys":["{}"]}}"#, keys[1]));
        assert!(parse(&both, false).is_err());
        assert!(parse(
            r#"{"base_url":"https://x.example","channel":"stable"}"#,
            false
        )
        .is_err());
    }

    #[test]
    fn release_builds_refuse_the_staging_pack_key_and_debug_builds_accept_it() {
        let staging = crate::updater_config::STAGING_PACK_PUBLIC_KEYS[0];
        for text in [
            format!(
                r#"{{"base_url":"https://x.example","channel":"stable","pack_public_keys":["{staging}"]}}"#
            ),
            format!(
                r#"{{"base_url":"https://x.example","channel":"stable","pack_public_keys":["{}","{staging}"]}}"#,
                new_key()
            ),
            format!(
                r#"{{"base_url":"https://x.example","channel":"stable","pack_public_key":"{staging}"}}"#
            ),
        ] {
            assert!(parse(&text, false).is_err(), "{text}");
            assert!(parse(&text, true).is_ok(), "{text}");
        }
        // The committed staging file never passes a release build (key and loopback http).
        if DISTRIBUTION_JSON.contains(staging) {
            assert!(parse(DISTRIBUTION_JSON, false).is_err());
            assert!(parse(DISTRIBUTION_JSON, true).is_ok());
        }
    }

    #[test]
    fn malformed_distribution_files_are_refused() {
        let key = new_key();
        let key = key.as_str();
        let good = format!(
            r#"{{"base_url":"https://x.example","channel":"stable","pack_public_key":"{key}"}}"#
        );
        assert!(parse(&good, false).is_ok());
        assert!(parse(&good.replace(key, "not-a-key"), false).is_err());
        assert!(parse(&good.replace("\"stable\"", "\"\""), false).is_err());
        assert!(parse(&good.replace('}', r#","extra":1}"#), false).is_err());
        // Channel names: [a-z0-9-]{1,32}.
        for channel in ["beta-2", "0", "a".repeat(32).as_str()] {
            let text = good.replace("\"stable\"", &format!("{channel:?}"));
            assert!(parse(&text, false).is_ok(), "{channel}");
        }
        for channel in [
            "Stable",
            "st_able",
            "st/able",
            "stable ",
            "é",
            "a".repeat(33).as_str(),
        ] {
            let text = good.replace("\"stable\"", &format!("{channel:?}"));
            assert!(parse(&text, false).is_err(), "{channel}");
        }
    }
}
