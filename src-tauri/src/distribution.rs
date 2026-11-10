//! Where the pack comes from: `src-tauri/distribution.json`, compiled in (spec "Self-update",
//! global constraints). `{ base_url, channel, pack_public_key }`; staging values point at a
//! local test server and production values are filled in at handover. Private keys never
//! enter the repository.
//!
//! A release build refuses a plain `http://` base URL outright; a debug build accepts
//! `http://` only for a loopback host (local staging). `build.rs` additionally warns when a
//! release profile is built with an `http://` base URL.
use std::time::Duration;

use serde::Deserialize;

use crate::{
    error::{BackendError, BackendResult},
    sync::{HttpTimeouts, RetrySettings, SyncConfig},
};

const DISTRIBUTION_JSON: &str = include_str!("../distribution.json");

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Distribution {
    pub(crate) base_url: String,
    pub(crate) channel: String,
    pub(crate) pack_public_key: String,
}

/// Parses and validates the compiled-in distribution for this build profile.
pub(crate) fn load() -> BackendResult<Distribution> {
    parse(DISTRIBUTION_JSON, cfg!(debug_assertions))
}

pub(crate) fn parse(text: &str, debug_build: bool) -> BackendResult<Distribution> {
    let distribution: Distribution = serde_json::from_str(text).map_err(|error| {
        BackendError::InvalidSettings(format!("invalid distribution.json: {error}"))
    })?;
    check_base_url(&distribution.base_url, debug_build)?;
    if !is_valid_channel_name(&distribution.channel) {
        return Err(BackendError::InvalidSettings(format!(
            "distribution.json channel must be 1-32 characters of a-z, 0-9 and -: {:?}",
            distribution.channel
        )));
    }
    pack_core::decode_public_key(&distribution.pack_public_key).map_err(|error| {
        BackendError::InvalidSettings(format!("distribution.json pack_public_key: {error}"))
    })?;
    Ok(distribution)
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
        let key = pack_core::decode_public_key(&self.pack_public_key).map_err(|error| {
            BackendError::InvalidSettings(format!("distribution.json pack_public_key: {error}"))
        })?;
        let mut config = SyncConfig::new(self.base_url.clone(), key);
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

    #[test]
    fn malformed_distribution_files_are_refused() {
        let key = "EM7VDzLV3T3mso/dZ9DXsF3yFhjwcfyf5AqR4kqfDb0=";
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
