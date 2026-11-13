//! Consistency check between the updater configuration in `tauri.conf.json` and the compiled-in
//! `distribution.json` (spec "Self-update"). Shared by `build.rs` (via `#[path]`, so a
//! mismatched configuration fails the build) and by the unit tests below. Dependency-free
//! apart from `serde_json`, which is also a build-dependency.
//!
//! Rules:
//! - `plugins.updater.endpoints` is exactly `["<base_url>/launcher/latest.json"]`, so the
//!   launcher updates from the same host and scheme as the pack.
//! - The endpoint uses `https://`; plain `http://` only to a loopback host and only in a debug
//!   build. (The plugin refuses a non-https endpoint in a release build when it parses its
//!   configuration, so a release build with an http endpoint would not even start.)
//! - `plugins.updater.pubkey` is a base64 minisign public key; no `dangerous*` switches.
//! - `windows` holds only `installMode`, which is `passive`; `bundle.createUpdaterArtifacts` is `true`; the NSIS
//!   `installMode` stays `currentUser`.
//! - A release build (no debug assertions) refuses the committed staging values: the staging
//!   updater public key and the staging pack public key (in `pack_public_keys` or the legacy
//!   `pack_public_key`), in addition to any plain-http/loopback base URL. A launcher shipped
//!   with a staging key would reject every production release (pack key) or could only be
//!   updated with the staging private key (updater key). Debug builds and tests accept them.

use serde_json::Value;

/// The minisign key line (base64 of `Ed` + key id + 32-byte key) of the staging updater key,
/// key id `982DF172212A042F`. Its private key lives only on the developer's staging machine.
pub const STAGING_UPDATER_KEY_LINES: &[&str] =
    &["RWQvBCohcvEtmDo594I3M2o2//xNDw8O7EE2ZOzoniifkMQ/rqgfA+Eo"];

/// Base64 of the staging pack-signing public key(s) committed in `distribution.json`.
pub const STAGING_PACK_PUBLIC_KEYS: &[&str] = &["EM7VDzLV3T3mso/dZ9DXsF3yFhjwcfyf5AqR4kqfDb0="];

/// True when `key` (base64, surrounding whitespace ignored) decodes to a staging pack key.
pub fn is_staging_pack_key(key: &str) -> bool {
    let Some(bytes) = decode_base64(key.trim()) else {
        return false;
    };
    STAGING_PACK_PUBLIC_KEYS
        .iter()
        .any(|staging| decode_base64(staging).is_some_and(|staging| staging == bytes))
}

/// True when the minisign key line decodes to a staging updater key (algorithm, key id and
/// key bytes compared).
fn is_staging_updater_key_line(line: &str) -> bool {
    let Some(bytes) = decode_base64(line.trim()) else {
        return false;
    };
    STAGING_UPDATER_KEY_LINES
        .iter()
        .any(|staging| decode_base64(staging).is_some_and(|staging| staging == bytes))
}

/// Every pack public key named in `distribution.json` (`pack_public_keys` and the legacy
/// `pack_public_key`); non-string entries are ignored here (the launcher refuses them).
fn distribution_pack_keys(dist: &Value) -> Vec<&str> {
    let list = dist
        .get("pack_public_keys")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    dist.get("pack_public_key")
        .and_then(Value::as_str)
        .into_iter()
        .chain(list)
        .collect()
}

/// The path of the updater manifest under the distribution base URL.
pub const LATEST_JSON_PATH: &str = "/launcher/latest.json";

/// Checks `tauri.conf.json` against `distribution.json`. `debug_build` allows a loopback
/// `http://` base URL (local staging).
pub fn check(tauri_conf: &str, distribution: &str, debug_build: bool) -> Result<(), String> {
    let conf: Value =
        serde_json::from_str(tauri_conf).map_err(|e| format!("tauri.conf.json: {e}"))?;
    let dist: Value =
        serde_json::from_str(distribution).map_err(|e| format!("distribution.json: {e}"))?;
    let base_url = dist
        .get("base_url")
        .and_then(Value::as_str)
        .ok_or("distribution.json has no base_url")?;
    let expected = expected_endpoint(base_url);

    if conf.pointer("/bundle/createUpdaterArtifacts") != Some(&Value::Bool(true)) {
        return Err("tauri.conf.json bundle.createUpdaterArtifacts must be true".into());
    }
    if conf
        .pointer("/bundle/windows/nsis/installMode")
        .and_then(Value::as_str)
        != Some("currentUser")
    {
        return Err("tauri.conf.json bundle.windows.nsis.installMode must stay currentUser".into());
    }
    let updater = conf
        .pointer("/plugins/updater")
        .and_then(Value::as_object)
        .ok_or("tauri.conf.json has no plugins.updater")?;
    for key in updater.keys() {
        if !matches!(key.as_str(), "pubkey" | "endpoints" | "windows") {
            return Err(format!(
                "tauri.conf.json plugins.updater.{key} is not allowed (only pubkey, endpoints, windows)"
            ));
        }
    }
    let endpoints: Vec<&str> = updater
        .get("endpoints")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if endpoints != [expected.as_str()] {
        return Err(format!(
            "tauri.conf.json plugins.updater.endpoints must be exactly [\"{expected}\"] (distribution.json base_url + {LATEST_JSON_PATH}), found {endpoints:?}"
        ));
    }
    check_transport(&expected, debug_build)?;
    let pubkey = updater
        .get("pubkey")
        .and_then(Value::as_str)
        .ok_or("tauri.conf.json plugins.updater.pubkey is missing")?;
    check_pubkey(pubkey)?;
    if !debug_build {
        if updater_key_line(pubkey).is_some_and(|line| is_staging_updater_key_line(&line)) {
            return Err("tauri.conf.json plugins.updater.pubkey is the committed staging updater key; a release build needs the production key (docs/publishing.md handover table)".into());
        }
        if distribution_pack_keys(&dist)
            .into_iter()
            .any(is_staging_pack_key)
        {
            return Err("distribution.json lists the committed staging pack public key; a release build needs the production pack_public_keys (docs/publishing.md handover table)".into());
        }
    }
    let windows = updater.get("windows").and_then(Value::as_object);
    // Only `installMode`: anything else (e.g. `installerArgs`) reaches the NSIS command line.
    if let Some(key) = windows
        .into_iter()
        .flat_map(|windows| windows.keys())
        .find(|key| key.as_str() != "installMode")
    {
        return Err(format!(
            "tauri.conf.json plugins.updater.windows.{key} is not allowed (only installMode)"
        ));
    }
    let install_mode = windows
        .and_then(|windows| windows.get("installMode"))
        .and_then(Value::as_str);
    if install_mode != Some("passive") {
        return Err("tauri.conf.json plugins.updater.windows.installMode must be passive".into());
    }
    Ok(())
}

/// `<base_url>/launcher/latest.json`, tolerating one trailing `/` on the base URL.
pub fn expected_endpoint(base_url: &str) -> String {
    format!("{}{LATEST_JSON_PATH}", base_url.trim_end_matches('/'))
}

/// `https://<host>` always; `http://` only to `127.0.0.1`, `localhost` or `[::1]` in a debug
/// build. Userinfo (`user@host`) is refused outright.
pub fn check_transport(url: &str, debug_build: bool) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    let (secure, rest) = if let Some(rest) = lower.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = lower.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(format!("updater endpoint is not an http(s) URL: {url}"));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(format!(
            "updater endpoint must not contain user info: {url}"
        ));
    }
    let host = if authority.starts_with('[') {
        authority
            .find(']')
            .map_or(authority, |end| &authority[..=end])
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        return Err(format!("updater endpoint has no host: {url}"));
    }
    if secure {
        return Ok(());
    }
    if debug_build && matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
        return Ok(());
    }
    Err(format!(
        "updater endpoint must use https:// (plain http is accepted only for a loopback host in debug builds; a release build with it would fail to start): {url}"
    ))
}

/// The second line (the key line) of the base64 minisign public key file.
fn updater_key_line(pubkey: &str) -> Option<String> {
    let text = String::from_utf8(decode_base64(pubkey.trim())?).ok()?;
    text.lines().nth(1).map(str::to_owned)
}

/// The pubkey is the base64 of a minisign public key file, as written by
/// `tauri signer generate` (`untrusted comment: ...\n<key line>`).
fn check_pubkey(pubkey: &str) -> Result<(), String> {
    let decoded = decode_base64(pubkey.trim())
        .ok_or("tauri.conf.json plugins.updater.pubkey is not base64")?;
    let text = String::from_utf8(decoded)
        .map_err(|_| "tauri.conf.json plugins.updater.pubkey is not a minisign key")?;
    let mut lines = text.lines();
    let comment_ok = lines
        .next()
        .is_some_and(|line| line.starts_with("untrusted comment:"));
    // A minisign public key line is base64 of 42 bytes ("Ed" + key id + 32-byte key).
    let key_ok = lines
        .next()
        .and_then(|line| decode_base64(line.trim()))
        .is_some_and(|key| key.len() == 42 && key.starts_with(b"Ed"));
    if comment_ok && key_ok {
        Ok(())
    } else {
        Err("tauri.conf.json plugins.updater.pubkey is not a minisign public key".into())
    }
}

/// Standard base64 with `=` padding; None on any other character.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    let body = text.trim_end_matches('=');
    if !text.len().is_multiple_of(4) || text.len() - body.len() > 2 {
        return None;
    }
    for byte in body.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{check, check_transport, expected_endpoint};

    const TAURI_CONF: &str = include_str!("../tauri.conf.json");
    const DISTRIBUTION: &str = include_str!("../distribution.json");
    const CAPABILITIES: &str = include_str!("../capabilities/default.json");

    fn conf_with(edit: impl FnOnce(&mut serde_json::Value)) -> String {
        let mut conf: serde_json::Value = serde_json::from_str(TAURI_CONF).unwrap();
        edit(&mut conf);
        conf.to_string()
    }

    fn distribution(base_url: &str) -> String {
        let mut dist: serde_json::Value = serde_json::from_str(DISTRIBUTION).unwrap();
        dist["base_url"] = base_url.into();
        dist["pack_public_keys"] = serde_json::json!([OTHER_PACK_KEY]);
        dist.to_string()
    }

    #[test]
    fn the_shipped_updater_config_matches_the_distribution_for_this_build() {
        check(TAURI_CONF, DISTRIBUTION, cfg!(debug_assertions)).unwrap();
        // The staging (loopback http) values must never pass for a release build.
        let dist: serde_json::Value = serde_json::from_str(DISTRIBUTION).unwrap();
        if dist["base_url"].as_str().unwrap().starts_with("http://") {
            assert!(check(TAURI_CONF, DISTRIBUTION, false).is_err());
        }
    }

    #[test]
    fn the_endpoint_must_be_the_distribution_host_and_path() {
        let https = "https://cdn.13thpandemic.net";
        let set = |url: &str| {
            let url = url.to_owned();
            conf_with(move |conf| {
                conf["plugins"]["updater"]["endpoints"] = serde_json::json!([url]);
                // A non-staging key: release builds refuse the committed staging key.
                conf["plugins"]["updater"]["pubkey"] = base64(&format!(
                    "untrusted comment: minisign public key: 0000000000000000\n{OTHER_UPDATER_LINE}\n"
                ))
                .into();
            })
        };
        let good = set(&expected_endpoint(https));
        assert!(check(&good, &distribution(https), false).is_ok());
        assert!(check(&good, &distribution(&format!("{https}/")), false).is_ok());
        for wrong in [
            "https://evil.example/launcher/latest.json",
            "https://cdn.13thpandemic.net/latest.json",
            "https://cdn.13thpandemic.net.evil.example/launcher/latest.json",
            "http://cdn.13thpandemic.net/launcher/latest.json",
        ] {
            assert!(
                check(&set(wrong), &distribution(https), false).is_err(),
                "{wrong}"
            );
            assert!(
                check(&set(wrong), &distribution(https), true).is_err(),
                "{wrong}"
            );
        }
        // Two endpoints (a fallback host) are refused too.
        let two = conf_with(|conf| {
            conf["plugins"]["updater"]["endpoints"] = serde_json::json!([
                "https://cdn.13thpandemic.net/launcher/latest.json",
                "https://other.example/launcher/latest.json"
            ])
        });
        assert!(check(&two, &distribution(https), false).is_err());
    }

    #[test]
    fn plain_http_is_loopback_and_debug_only() {
        for url in [
            "http://127.0.0.1:8787/launcher/latest.json",
            "http://localhost/launcher/latest.json",
            "http://[::1]:80/launcher/latest.json",
        ] {
            assert!(check_transport(url, true).is_ok(), "{url}");
            assert!(check_transport(url, false).is_err(), "{url}");
        }
        for url in [
            "http://cdn.13thpandemic.net/launcher/latest.json",
            "http://127.0.0.1.evil.example/launcher/latest.json",
            "http://localhost@evil.example/launcher/latest.json",
            "https://user@cdn.13thpandemic.net/launcher/latest.json",
            "ftp://cdn.13thpandemic.net/launcher/latest.json",
            "https:///launcher/latest.json",
        ] {
            assert!(check_transport(url, true).is_err(), "{url}");
            assert!(check_transport(url, false).is_err(), "{url}");
        }
        assert!(
            check_transport("https://cdn.13thpandemic.net/launcher/latest.json", false).is_ok()
        );
    }

    #[test]
    fn pubkey_install_modes_artifacts_and_dangerous_switches_are_checked() {
        let dist = DISTRIBUTION;
        let bad = [
            conf_with(|c| c["plugins"]["updater"]["pubkey"] = "".into()),
            conf_with(|c| c["plugins"]["updater"]["pubkey"] = "bm90IGEga2V5".into()),
            conf_with(|c| c["plugins"]["updater"]["windows"]["installMode"] = "quiet".into()),
            conf_with(|c| {
                c["plugins"]["updater"]["windows"]["installerArgs"] = serde_json::json!(["/D=x"])
            }),
            conf_with(|c| {
                c["plugins"]["updater"]["dangerousInsecureTransportProtocol"] = true.into()
            }),
            conf_with(|c| c["plugins"]["updater"]["dangerousAcceptInvalidCerts"] = true.into()),
            conf_with(|c| c["bundle"]["createUpdaterArtifacts"] = "v1Compatible".into()),
            conf_with(|c| c["bundle"]["windows"]["nsis"]["installMode"] = "perMachine".into()),
            conf_with(|c| {
                c["plugins"].as_object_mut().unwrap().remove("updater");
            }),
        ];
        for conf in &bad {
            assert!(check(conf, dist, true).is_err(), "{conf}");
        }
    }

    /// A production-looking distribution (https, a non-staging pack key) and the matching
    /// endpoint, with the updater key line replaced.
    fn production_pair(updater_key_line: &str, pack_keys: serde_json::Value) -> (String, String) {
        let https = "https://cdn.13thpandemic.net";
        let pubkey = base64(&format!(
            "untrusted comment: minisign public key: 0000000000000000\n{updater_key_line}\n"
        ));
        let conf = conf_with(|conf| {
            conf["plugins"]["updater"]["endpoints"] = serde_json::json!([expected_endpoint(https)]);
            conf["plugins"]["updater"]["pubkey"] = pubkey.into();
        });
        let dist = serde_json::json!({
            "base_url": https,
            "channel": "stable",
            "pack_public_keys": pack_keys,
        });
        (conf, dist.to_string())
    }

    fn base64(text: &str) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bytes = text.as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    // An unrelated, well-formed minisign key line and pack key (not the staging ones).
    const OTHER_UPDATER_LINE: &str = "RWQBAgMEBQYHCAoLDA0ODxAREhMUFRYXGBkaGxwdHh8gISIjJCUmJygp";
    const OTHER_PACK_KEY: &str = "O2onvM62pC1io6jQKm8Nc2UyFXcd4kOmOsBIoYtZ2ik=";

    // The staging values committed on the work branch (`feat/self-hosted-pack`); release
    // branches replace them with production values in the committed files.
    const STAGING_BASE_URL: &str = "http://127.0.0.1:8787";
    const STAGING_DISTRIBUTION: &str = r#"{
  "base_url": "http://127.0.0.1:8787",
  "channel": "stable",
  "pack_public_keys": ["EM7VDzLV3T3mso/dZ9DXsF3yFhjwcfyf5AqR4kqfDb0="]
}"#;
    const STAGING_UPDATER_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDk4MkRGMTcyMjEyQTA0MkYKUldRdkJDb2hjdkV0bURvNTk0STNNMm8yLy94TkR3OE83RUUyWk96b25paWZrTVEvcnFnZkErRW8K";

    #[test]
    fn release_builds_refuse_the_committed_staging_keys() {
        use super::{STAGING_PACK_PUBLIC_KEYS, STAGING_UPDATER_KEY_LINES};
        let staging_line = STAGING_UPDATER_KEY_LINES[0];
        let staging_pack = STAGING_PACK_PUBLIC_KEYS[0];
        // The staging fixtures (the values committed on the work branch) carry exactly the
        // denylisted keys, so the denylist is not stale. Asserted against the fixtures rather
        // than the committed files, which hold production values on a release branch.
        let staging_dist: serde_json::Value = serde_json::from_str(STAGING_DISTRIBUTION).unwrap();
        assert_eq!(
            staging_dist["pack_public_keys"],
            serde_json::json!([staging_pack])
        );
        assert_eq!(
            super::updater_key_line(STAGING_UPDATER_PUBKEY).as_deref(),
            Some(staging_line)
        );
        let staging_conf = conf_with(|conf| {
            conf["plugins"]["updater"]["endpoints"] =
                serde_json::json!([expected_endpoint(STAGING_BASE_URL)]);
            conf["plugins"]["updater"]["pubkey"] = STAGING_UPDATER_PUBKEY.into();
        });
        check(&staging_conf, STAGING_DISTRIBUTION, true).unwrap();
        assert!(check(&staging_conf, STAGING_DISTRIBUTION, false).is_err());
        // When the committed files hold the staging values (work branch), they are exactly
        // the fixtures; on a release branch they must hold none of the staging keys.
        let committed: serde_json::Value = serde_json::from_str(DISTRIBUTION).unwrap();
        let committed_conf: serde_json::Value = serde_json::from_str(TAURI_CONF).unwrap();
        let committed_pubkey = committed_conf["plugins"]["updater"]["pubkey"]
            .as_str()
            .unwrap();
        if committed["base_url"] == STAGING_BASE_URL {
            assert_eq!(committed, staging_dist);
            assert_eq!(committed_pubkey, STAGING_UPDATER_PUBKEY);
        } else {
            assert!(!DISTRIBUTION.contains(staging_pack));
            assert_ne!(
                super::updater_key_line(committed_pubkey).as_deref(),
                Some(staging_line)
            );
        }

        let (conf, dist) = production_pair(OTHER_UPDATER_LINE, serde_json::json!([OTHER_PACK_KEY]));
        check(&conf, &dist, false).unwrap();

        let (conf, dist) = production_pair(staging_line, serde_json::json!([OTHER_PACK_KEY]));
        let error = check(&conf, &dist, false).unwrap_err();
        assert!(error.contains("staging updater key"), "{error}");
        check(&conf, &dist, true).unwrap();

        for keys in [
            serde_json::json!([staging_pack]),
            serde_json::json!([OTHER_PACK_KEY, staging_pack]),
            serde_json::json!([format!(" {staging_pack}\n")]),
        ] {
            let (conf, dist) = production_pair(OTHER_UPDATER_LINE, keys.clone());
            let error = check(&conf, &dist, false).unwrap_err();
            assert!(error.contains("staging pack public key"), "{keys}: {error}");
            check(&conf, &dist, true).unwrap();
        }
        // The legacy single-key field is checked too.
        let (conf, dist) = production_pair(OTHER_UPDATER_LINE, serde_json::json!([OTHER_PACK_KEY]));
        let mut legacy: serde_json::Value = serde_json::from_str(&dist).unwrap();
        legacy.as_object_mut().unwrap().remove("pack_public_keys");
        legacy["pack_public_key"] = staging_pack.into();
        assert!(check(&conf, &legacy.to_string(), false).is_err());
        assert!(check(&conf, &legacy.to_string(), true).is_ok());
    }

    #[test]
    fn capabilities_grant_only_the_check_install_and_restart_permissions() {
        let caps: serde_json::Value = serde_json::from_str(CAPABILITIES).unwrap();
        let permissions: Vec<&str> = caps["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap())
            .collect();
        assert_eq!(
            permissions,
            [
                "core:default",
                "dialog:allow-open",
                "dialog:allow-confirm",
                "updater:default",
                "process:allow-restart"
            ]
        );
    }

    #[test]
    fn the_csp_is_unchanged_by_the_updater() {
        // The updater talks to the host natively; the webview gains no network origin.
        let conf: serde_json::Value = serde_json::from_str(TAURI_CONF).unwrap();
        assert_eq!(
            conf["app"]["security"]["csp"]["connect-src"],
            "ipc: http://ipc.localhost"
        );
    }
}
