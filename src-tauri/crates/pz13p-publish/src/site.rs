//! Reading and writing the site (web root) layout.
//!
//! ```text
//! <site>/channel/stable.json           signed channel (replaced last)
//! <site>/manifests/<release>.json.zst  immutable manifests
//! <site>/packs/<sha256>.pack           immutable packs
//! <site>/launcher/latest.json          Tauri updater manifest
//! <site>/launcher/<version>/...        installers + .sig
//! <site>/.publisher/                   lock + history (not needed by clients; hidden by Caddy)
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use pack_core::limits::CHANNEL_NAME;
use pack_core::{
    channel_object_path, decode_manifest, manifest_object_path, pack_object_path, parse_channel,
    sha256_hex, validate_release_id, Channel, Manifest, ValidatedManifest, VerifyingKey,
};
use serde::{Deserialize, Serialize};

use crate::fsutil::{rfc3339, write_atomic, PUBLISHER_DIR};

pub const HISTORY_FILE: &str = "history.json";

/// Absolute path of a site-relative object path (`a/b/c`).
pub fn object(site: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(site.to_path_buf(), |path, part| path.join(part))
}

pub fn channel_path(site: &Path) -> PathBuf {
    object(site, &channel_object_path(CHANNEL_NAME))
}

pub fn manifest_path(site: &Path, release: &str) -> PathBuf {
    object(site, &manifest_object_path(release))
}

pub fn pack_path(site: &Path, id: &str) -> PathBuf {
    object(site, &pack_object_path(id))
}

pub fn history_path(site: &Path) -> PathBuf {
    site.join(PUBLISHER_DIR).join(HISTORY_FILE)
}

/// Reads a file, mapping "not found" to `None`.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// The live release: verified channel plus its decoded manifest.
pub struct Live {
    pub channel: Channel,
    pub manifest: Manifest,
}

/// Reads and verifies the live channel and manifest, if the site has one.
pub fn read_live(site: &Path, key: &VerifyingKey) -> Result<Option<Live>> {
    let path = channel_path(site);
    let Some(bytes) = read_optional(&path)? else {
        return Ok(None);
    };
    let channel = parse_channel(&bytes, key).with_context(|| {
        format!(
            "{} does not verify with this signing key (wrong key file, or the channel is corrupt)",
            path.display()
        )
    })?;
    let manifest = read_manifest(site, &channel.release, Some(&channel.manifest_sha256))?;
    Ok(Some(Live { channel, manifest }))
}

/// Reads the channel without verifying its signature (prune does not need the private key).
pub fn read_channel_unverified(site: &Path) -> Result<Option<Channel>> {
    let path = channel_path(site);
    let Some(bytes) = read_optional(&path)? else {
        return Ok(None);
    };
    let channel: Channel =
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    channel
        .validate()
        .with_context(|| format!("checking {}", path.display()))?;
    Ok(Some(channel))
}

/// Reads and validates `manifests/<release>.json.zst`; checks the hash when given.
pub fn read_manifest(site: &Path, release: &str, sha256: Option<&str>) -> Result<Manifest> {
    let path = manifest_path(site, release);
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let expected = sha256.map_or_else(|| sha256_hex(&bytes), str::to_owned);
    decode_manifest(&bytes, &expected)
        .map(ValidatedManifest::into_inner)
        .with_context(|| format!("decoding {}", path.display()))
}

/// One published release, newest last in the history file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub release: String,
    pub manifest_sha256: String,
    pub published_at: String,
}

pub fn read_history(site: &Path) -> Result<Vec<HistoryEntry>> {
    let path = history_path(site);
    match read_optional(&path)? {
        None => Ok(Vec::new()),
        Some(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
        }
    }
}

/// Release ids with a manifest on disk, with the manifest's modification time.
pub fn manifests_on_disk(site: &Path) -> Result<BTreeMap<String, SystemTime>> {
    let dir = site.join("manifests");
    let mut out = BTreeMap::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(release) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json.zst"))
        else {
            continue;
        };
        if validate_release_id(release).is_err() {
            continue;
        }
        let modified = entry
            .metadata()?
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH);
        out.insert(release.to_owned(), modified);
    }
    Ok(out)
}

/// Brings the history in line with the live channel; returns true when it changed.
///
/// A publish that dies (crash, kill, disk full) after its channel swap but before its history
/// write leaves a live release missing from the history. Without this, the next publish would
/// push it out of the channel and prune would then treat it as a never-published orphan and
/// delete it while players may still be updating from it. The missing live release is
/// appended (it is the newest publish), with the channel's hash and publish time.
///
/// An empty history with a live channel (history lost, or a site copied without `.publisher/`)
/// is not given just the live entry, which would turn every other release into an orphan.
/// Instead it is rebuilt from the manifests on disk, oldest file time first, live last: the
/// same order prune falls back to without a history.
pub fn reconcile_history(
    site: &Path,
    history: &mut Vec<HistoryEntry>,
    live: Option<&Channel>,
) -> Result<bool> {
    let Some(live) = live else {
        return Ok(false);
    };
    if history.iter().any(|entry| entry.release == live.release) {
        return Ok(false);
    }
    if history.is_empty() {
        let mut by_time: Vec<(SystemTime, String)> = manifests_on_disk(site)?
            .into_iter()
            .filter(|(release, _)| *release != live.release)
            .map(|(release, time)| (time, release))
            .collect();
        by_time.sort();
        for (time, release) in by_time {
            let path = manifest_path(site, &release);
            // The hash is informational; an unreadable manifest is still a release to rank.
            let manifest_sha256 = fs::read(&path).map(|b| sha256_hex(&b)).unwrap_or_default();
            let secs = time
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs());
            history.push(HistoryEntry {
                release,
                manifest_sha256,
                published_at: rfc3339(secs),
            });
        }
    }
    history.push(HistoryEntry {
        release: live.release.clone(),
        manifest_sha256: live.manifest_sha256.clone(),
        published_at: live.published_at.clone(),
    });
    Ok(true)
}

pub fn write_history(site: &Path, history: &[HistoryEntry]) -> Result<()> {
    let dir = site.join(PUBLISHER_DIR);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let bytes = serde_json::to_vec_pretty(history)?;
    write_atomic(&history_path(site), &bytes)
}
