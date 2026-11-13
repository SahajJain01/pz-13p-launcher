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

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use pack_core::limits::CHANNEL_NAME;
use pack_core::{
    channel_object_path, decode_manifest, manifest_object_path, pack_object_path,
    parse_channel_any, sha256_hex, validate_release_id, Channel, Manifest, ValidatedManifest,
    VerifyingKey,
};
use serde::{Deserialize, Serialize};

use crate::fsutil::{write_atomic, PUBLISHER_DIR};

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
    /// The channel verified only with the previous key (`--previous-public-key`): this
    /// publish is the key rotation that replaces it.
    pub signed_by_previous: bool,
}

/// Reads and verifies the live channel and manifest, if the site has one. The channel must
/// verify with `key` (the signing key's public half), or with `previous` when given (pack key
/// rotation: replacing a channel signed by the earlier key).
pub fn read_live(
    site: &Path,
    key: &VerifyingKey,
    previous: Option<&VerifyingKey>,
) -> Result<Option<Live>> {
    let Some((channel, signed_by_previous)) = read_live_channel(site, key, previous)? else {
        return Ok(None);
    };
    let manifest = read_manifest(site, &channel.release, Some(&channel.manifest_sha256))?;
    Ok(Some(Live {
        channel,
        manifest,
        signed_by_previous,
    }))
}

/// The verified live channel only (no manifest read), with whether only `previous`
/// verified it. Same keys and messages as [`read_live`].
pub fn read_live_channel(
    site: &Path,
    key: &VerifyingKey,
    previous: Option<&VerifyingKey>,
) -> Result<Option<(Channel, bool)>> {
    let path = channel_path(site);
    let Some(bytes) = read_optional(&path)? else {
        return Ok(None);
    };
    let keys: Vec<VerifyingKey> = std::iter::once(*key).chain(previous.copied()).collect();
    let (channel, index) = parse_channel_any(&bytes, &keys).with_context(|| {
        if previous.is_some() {
            format!(
                "{} verifies neither with this signing key nor with --previous-public-key (wrong key files, or the channel is corrupt)",
                path.display()
            )
        } else {
            format!(
                "{} does not verify with this signing key (wrong key file, or the channel is corrupt). If the live channel was signed by your previous pack key (key rotation), pass that key with --previous-public-key (docs/publishing.md, \"Changing the pack key\")",
                path.display()
            )
        }
    })?;
    Ok(Some((channel, index > 0)))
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

/// `.publisher/history.json`: every real release (one that went live), oldest first.
///
/// `incomplete` is set when the history was missing or unreadable while the site had releases:
/// only the live release could be recorded, so older real releases may be missing from the
/// list. The history is never guessed from file times (a manifest left by a failed publish
/// cannot be told apart from a real release). While it is set, prune deletes no release or
/// pack; `prune --accept-history` clears it once the owner has checked the list.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub incomplete: bool,
    /// Why the history became incomplete, for the warning printed on later runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incomplete_reason: Option<String>,
    pub releases: Vec<HistoryEntry>,
}

impl History {
    /// Case-insensitive, like NTFS: `r1` and `R1` name the same manifest file.
    pub fn contains(&self, release: &str) -> bool {
        self.releases
            .iter()
            .any(|entry| same_release(&entry.release, release))
    }

    pub fn mark_incomplete(&mut self, reason: &str) {
        if !self.incomplete {
            self.incomplete = true;
            self.incomplete_reason = Some(reason.to_owned());
        }
    }

    pub fn reason(&self) -> &str {
        self.incomplete_reason
            .as_deref()
            .unwrap_or("release history was missing")
    }
}

/// Release ids are compared case-insensitively everywhere in the publisher: the documented host
/// is NTFS, where `manifests/r1.json.zst` and `manifests/R1.json.zst` are one file. New ids
/// with upper case are refused ([`check_new_release_id`]); older ones still compare equal.
pub fn same_release(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The comparison key of a release id (see [`same_release`]).
pub fn release_key(release: &str) -> String {
    release.to_ascii_lowercase()
}

/// True when `set` holds a release id equal to `release` ignoring ASCII case.
pub fn contains_release<'a, I>(set: I, release: &str) -> bool
where
    I: IntoIterator<Item = &'a String>,
{
    set.into_iter().any(|item| same_release(item, release))
}

/// Checks an id for a new release: the pack-core rules, and no ASCII upper case (pack-core
/// still accepts upper case for compatibility; the publisher never creates such an id, so
/// `r1` and `R1` can never both be published).
pub fn check_new_release_id(release: &str) -> Result<()> {
    validate_release_id(release)?;
    if release.bytes().any(|byte| byte.is_ascii_uppercase()) {
        anyhow::bail!(
            "release id {release:?} has upper-case letters; use lower case ({:?}): release ids \
             are compared ignoring case, like file names on Windows",
            release_key(release)
        );
    }
    Ok(())
}

/// Releases that count toward `--keep`, oldest first, and the manifests not in the history.
/// Names are the on-disk spellings (used to build paths).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Ranking {
    pub ranked: Vec<String>,
    /// Manifests on disk that neither the history nor the live channel lists: orphans of failed
    /// publishes, or (while the history is incomplete) possibly real releases whose entry was
    /// lost.
    pub orphans: Vec<String>,
}

/// Ranks the manifests on disk by the history (oldest first), live release last. All
/// comparisons ignore ASCII case (see [`same_release`]). Publish and prune both use this, so the
/// list of manifests not in the history is the same in both.
pub fn rank_releases(on_disk: &BTreeSet<String>, history: &History, live: Option<&str>) -> Ranking {
    let mut order: Vec<String> = Vec::new();
    for key in history
        .releases
        .iter()
        .map(|entry| release_key(&entry.release))
        .filter(|key| live.is_none_or(|live| !same_release(key, live)))
        .chain(live.map(release_key))
    {
        if !order.contains(&key) {
            order.push(key);
        }
    }
    let mut ranked: Vec<String> = Vec::new();
    for key in &order {
        ranked.extend(
            on_disk
                .iter()
                .filter(|name| release_key(name) == *key)
                .cloned(),
        );
    }
    let orphans = on_disk
        .iter()
        .filter(|name| !ranked.contains(name))
        .cloned()
        .collect();
    Ranking { ranked, orphans }
}

/// The two lines printed (by publish and prune alike) while the history is incomplete: the
/// releases it lists and the manifests on disk it does not list.
pub fn incomplete_listing(listed: &[String], unlisted: &[String]) -> String {
    let list = |items: &[String]| {
        if items.is_empty() {
            "none".to_owned()
        } else {
            items.join(", ")
        }
    };
    format!(
        "  Releases in the history: {}.\n  Manifests not in the history (kept): {}. They may be \
         real older releases or leftovers of failed publishes; the publisher cannot tell them \
         apart.",
        list(listed),
        list(unlisted)
    )
}

/// Earlier releases of the publisher wrote the history as a bare array.
#[derive(Deserialize)]
#[serde(untagged)]
enum HistoryFile {
    Current(History),
    Legacy(Vec<HistoryEntry>),
}

pub const HISTORY_MISSING: &str = "release history was missing";
pub const HISTORY_UNREADABLE: &str = "release history was unreadable";
pub const HISTORY_EMPTY: &str = "release history was empty";

/// Why [`load_history`] returned an empty history.
#[derive(Debug)]
pub enum HistoryLoss {
    /// No `history.json`.
    Missing,
    /// `history.json` exists but does not parse; its bytes are kept so they can be saved aside
    /// before the file is replaced.
    Unreadable { error: String, bytes: Vec<u8> },
}

fn parse_history(bytes: &[u8]) -> serde_json::Result<History> {
    Ok(match serde_json::from_slice(bytes)? {
        HistoryFile::Current(history) => history,
        HistoryFile::Legacy(releases) => History {
            releases,
            ..History::default()
        },
    })
}

/// Reads the history strictly: an unparsable file is an error (tests and tools).
pub fn read_history(site: &Path) -> Result<History> {
    let path = history_path(site);
    match read_optional(&path)? {
        None => Ok(History::default()),
        Some(bytes) => parse_history(&bytes).with_context(|| format!("parsing {}", path.display())),
    }
}

/// Reads the history; a missing or unparsable file gives an empty history and the loss.
/// Other I/O errors (permissions, a busy share) still fail: nothing is known to be lost.
pub fn load_history(site: &Path) -> Result<(History, Option<HistoryLoss>)> {
    let path = history_path(site);
    match read_optional(&path)? {
        None => Ok((History::default(), Some(HistoryLoss::Missing))),
        Some(bytes) => match parse_history(&bytes) {
            Ok(history) => Ok((history, None)),
            Err(error) => Ok((
                History::default(),
                Some(HistoryLoss::Unreadable {
                    error: error.to_string(),
                    bytes,
                }),
            )),
        },
    }
}

/// Release ids with a manifest on disk.
pub fn manifests_on_disk(site: &Path) -> Result<BTreeSet<String>> {
    let dir = site.join("manifests");
    let mut out = BTreeSet::new();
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
        out.insert(release.to_owned());
    }
    Ok(out)
}

/// Refuses when two manifests on disk name the same release id ignoring case (possible only on
/// a case-sensitive file system, e.g. `r3.json.zst` next to `R3.json.zst`). Every other
/// comparison treats them as one release, so prune could keep one spelling and delete the
/// other's packs; the owner must remove one by hand first.
pub fn refuse_case_duplicate_manifests(on_disk: &BTreeSet<String>) -> Result<()> {
    let mut seen = std::collections::BTreeMap::<String, &str>::new();
    for release in on_disk {
        if let Some(other) = seen.insert(release_key(release), release) {
            bail!(
                "manifests/{other}.json.zst and manifests/{release}.json.zst differ only in case; \
                 they are the same release id. Remove the one that is not live (the channel names \
                 the live spelling) and run prune again; nothing was deleted"
            );
        }
    }
    Ok(())
}

/// What [`reconcile_history`] changed.
#[derive(Debug, Eq, PartialEq)]
pub enum Reconciled {
    Unchanged,
    /// The live release was missing from an intact history (a publish died after its channel
    /// swap) and was appended.
    LiveAdded,
    /// The history was lost (missing or unreadable); it now holds only the live release (if
    /// any) and is marked incomplete with this reason.
    Lost(String),
}

/// Decides whether the history as read can be trusted as complete. The single rule for
/// publish and prune: returns the reason it cannot, or `None` when it can.
///
/// - an unreadable file is a loss;
/// - a history that lists no release (no file, a legacy `[]`, or `"releases": []`) while
///   manifests exist on disk cannot say which of them are real, with or without a live
///   channel, so it is a loss too. An empty history never describes a site with releases.
///
/// A history already marked incomplete stays so ([`History::mark_incomplete`] keeps the first
/// reason); that is not decided here.
pub fn history_gap(
    history: &History,
    loss: Option<&HistoryLoss>,
    on_disk: &BTreeSet<String>,
) -> Option<String> {
    match loss {
        Some(HistoryLoss::Unreadable { error, .. }) => {
            Some(format!("{HISTORY_UNREADABLE} ({error})"))
        }
        _ if history.releases.is_empty() && !on_disk.is_empty() => Some(
            if matches!(loss, Some(HistoryLoss::Missing)) {
                HISTORY_MISSING
            } else {
                HISTORY_EMPTY
            }
            .to_owned(),
        ),
        _ => None,
    }
}

/// Brings the history in line with the live channel.
///
/// A publish that dies after its channel swap but before its history write leaves a live
/// release missing from the history. Without this, the next publish would push it out of the
/// channel and prune would then delete it as a never-published orphan. The missing live release
/// is appended (it is the newest publish) with the channel's hash and publish time.
///
/// A lost history (see [`history_gap`]: unreadable, or listing no release while manifests are
/// on disk) is never rebuilt from the manifests on disk: only the live release is recorded and
/// the history is marked incomplete, so prune deletes nothing until the owner runs
/// `prune --accept-history`. Publish and prune both call this, so they agree.
pub fn reconcile_history(
    history: &mut History,
    loss: Option<&HistoryLoss>,
    live: Option<&Channel>,
    on_disk: &BTreeSet<String>,
) -> Reconciled {
    let lost = history_gap(history, loss, on_disk);
    if let Some(reason) = &lost {
        history.mark_incomplete(reason);
    }
    let mut added = false;
    if let Some(live) = live {
        if !history.contains(&live.release) {
            history.releases.push(HistoryEntry {
                release: live.release.clone(),
                manifest_sha256: live.manifest_sha256.clone(),
                published_at: live.published_at.clone(),
            });
            added = true;
        }
    }
    match lost {
        Some(reason) => Reconciled::Lost(reason),
        None if added => Reconciled::LiveAdded,
        None => Reconciled::Unchanged,
    }
}

/// Saves an unreadable history next to it (never overwriting) before it is replaced, so the
/// owner can recover the release list by hand. Returns the path written.
pub fn keep_unreadable_history(site: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let dir = site.join(PUBLISHER_DIR);
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    for attempt in 0u32.. {
        let name = if attempt == 0 {
            format!("history.unreadable-{secs}.json")
        } else {
            format!("history.unreadable-{secs}-{attempt}.json")
        };
        let path = dir.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .with_context(|| format!("writing {}", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", path.display()))
            }
        }
    }
    unreachable!("u32 range exhausted")
}

/// The warning printed while the history is incomplete.
pub fn incomplete_warning(history: &History) -> String {
    format!(
        "warning: the publish history is incomplete ({}): only the releases listed in \
         .publisher/history.json are known; older real releases may be missing from it. prune \
         deletes no release or pack until you check the list of manifests not in the history \
         (printed below, and by prune) and run `prune --keep N --accept-history`",
        history.reason()
    )
}

pub fn write_history(site: &Path, history: &History) -> Result<()> {
    let dir = site.join(PUBLISHER_DIR);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let bytes = serde_json::to_vec_pretty(history)?;
    write_atomic(&history_path(site), &bytes)
}
