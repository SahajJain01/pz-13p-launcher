//! The Distributor's command layer, free of Tauri so it is tested directly. Every operation
//! calls the publisher library (`pz13p-publish`): format, scanning, signing, site lock,
//! history and refusals are the CLI's own.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{anyhow, Context, Result};
use pack_core::limits::PACK_TARGET_BYTES;
use pack_core::{decode_signing_key, encode_public_key, VerifyingKey};
use pz13p_publish::config::PublishConfig;
use pz13p_publish::fsutil::{self, human_bytes};
use pz13p_publish::observe::ObserverHandle;
use pz13p_publish::prune::{self, Stream};
use pz13p_publish::publish::{
    publish, read_public_key, LiveButIncomplete, PublishOptions, PublishSummary,
};
use pz13p_publish::{scan, site, verify};
use serde::Serialize;

use crate::config::{self, ConfigView};

/// Each changed-path list is capped at this many entries (the UI says "and N more").
pub const LIST_CAP: usize = 5_000;
/// Entries walked under `Launcher/` for the "newer than Launcher.xml" check.
const LAUNCHER_WALK_CAP: usize = 100_000;

pub const LAUNCHER_XML_MISSING: &str = "mods/13thPandemic/Launcher.xml is missing from the pack folder: Optimize stays disabled for players.";

// ---------------------------------------------------------------------------------------
// Status

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    /// "notSet" | "missing" | "invalid" | "ok"
    pub state: &'static str,
    pub message: Option<String>,
}

impl Check {
    fn new(state: &'static str, message: impl Into<Option<String>>) -> Self {
        Self {
            state,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRelease {
    pub release: String,
    pub published_at: String,
    /// Verified with the configured key (or the previous key during a rotation). False when
    /// the key is unusable and the channel was only read.
    pub verified: bool,
    pub signed_by_previous: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub config: ConfigView,
    pub pack: Check,
    pub site: Check,
    pub key: Check,
    pub live: Option<LiveRelease>,
    pub live_error: Option<String>,
    pub free_bytes: Option<u64>,
}

fn path_check(path: Option<&PathBuf>, is_pack: bool) -> Check {
    let Some(path) = path else {
        return Check::new("notSet", None);
    };
    if !path.exists() {
        return Check::new("missing", format!("{} does not exist", path.display()));
    }
    if is_pack {
        return match scan::locate(path) {
            Ok(source) => Check::new("ok", source.layout.describe().to_owned()),
            Err(error) => Check::new("invalid", format!("{error:#}")),
        };
    }
    if path.is_dir() {
        Check::new("ok", None)
    } else {
        Check::new("invalid", format!("{} is not a folder", path.display()))
    }
}

/// Reads the signing key's public half; refuses a key inside the site or the pack, like
/// the publisher.
fn key_check(config: &PublishConfig) -> (Check, Option<VerifyingKey>) {
    let Some(path) = &config.signing_key else {
        return (Check::new("notSet", None), None);
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (
                Check::new("missing", format!("{} does not exist", path.display())),
                None,
            )
        }
        Err(error) => {
            return (
                Check::new(
                    "invalid",
                    format!("{} cannot be read: {error}", path.display()),
                ),
                None,
            )
        }
    };
    let key = match decode_signing_key(&text) {
        Ok(key) => key,
        Err(error) => {
            return (
                Check::new(
                    "invalid",
                    format!("{} is not a pack signing key: {error}", path.display()),
                ),
                None,
            )
        }
    };
    let placement = (|| -> Result<()> {
        if let Some(site) = &config.site {
            fsutil::ensure_outside_site("signing key", path, site)?;
        }
        if let Some(pack) = &config.pack {
            fsutil::ensure_outside_pack("signing key", path, pack)?;
        }
        Ok(())
    })();
    let verifying = key.verifying_key();
    match placement {
        Ok(()) => (Check::new("ok", None), Some(verifying)),
        Err(error) => (Check::new("invalid", format!("{error:#}")), Some(verifying)),
    }
}

fn previous_key(config: &PublishConfig) -> Result<Option<VerifyingKey>> {
    config
        .previous_public_key
        .as_deref()
        .map(read_public_key)
        .transpose()
        .context("previous_public_key in publish.toml")
}

pub fn status(config_path: &Path) -> Status {
    let (config, view) = config::load(config_path);
    let mut status = Status {
        config: view,
        ..Status::default()
    };
    let Some(config) = config else {
        // A publish.toml that cannot be used makes every path unusable: say so per row
        // (never an empty state).
        let unusable = Check::new("invalid", "publish.toml cannot be used".to_owned());
        status.pack = unusable.clone();
        status.site = unusable.clone();
        status.key = unusable;
        return status;
    };
    status.pack = path_check(config.pack.as_ref(), true);
    status.site = path_check(config.site.as_ref(), false);
    let (key, verifying) = key_check(&config);
    status.key = key;
    let Some(site_dir) = config.site.as_ref().filter(|_| status.site.state == "ok") else {
        return status;
    };
    status.free_bytes = free_bytes(site_dir);
    match verifying {
        Some(verifying) => {
            let live = previous_key(&config).and_then(|previous| {
                site::read_live_channel(site_dir, &verifying, previous.as_ref())
            });
            match live {
                Ok(Some((channel, signed_by_previous))) => {
                    status.live = Some(LiveRelease {
                        release: channel.release,
                        published_at: channel.published_at,
                        verified: true,
                        signed_by_previous,
                    })
                }
                Ok(None) => {}
                Err(error) => status.live_error = Some(format!("{error:#}")),
            }
        }
        // No usable key: show what the channel claims, marked unverified.
        None => match site::read_channel_unverified(site_dir) {
            Ok(Some(channel)) => {
                status.live = Some(LiveRelease {
                    release: channel.release,
                    published_at: channel.published_at,
                    verified: false,
                    signed_by_previous: false,
                })
            }
            Ok(None) => {}
            Err(error) => status.live_error = Some(format!("{error:#}")),
        },
    }
    status
}

/// Saves one path into publish.toml. A signing key inside the site or the pack is refused
/// (the publisher would refuse to publish with it).
pub fn set_path(config_path: &Path, field: config::Field, value: &Path) -> Result<Status> {
    if let (Some(config), _) = config::load(config_path) {
        let mut next = config;
        match field {
            config::Field::Pack => next.pack = Some(value.to_path_buf()),
            config::Field::Site => next.site = Some(value.to_path_buf()),
            config::Field::SigningKey => next.signing_key = Some(value.to_path_buf()),
        }
        if let Some(key) = &next.signing_key {
            if let Some(site) = &next.site {
                fsutil::ensure_outside_site("signing key", key, site)?;
            }
            if let Some(pack) = &next.pack {
                fsutil::ensure_outside_pack("signing key", key, pack)?;
            }
        }
    }
    config::save_field(config_path, field, value)?;
    Ok(status(config_path))
}

// ---------------------------------------------------------------------------------------
// Scan / publish

fn load_existing(config_path: &Path) -> Result<PublishConfig> {
    if !config_path.exists() {
        anyhow::bail!(
            "{} does not exist yet: choose the pack folder, the site folder and the signing key first",
            config_path.display()
        );
    }
    PublishConfig::load(config_path)
}

/// Publish options from publish.toml, exactly as `publish --config publish.toml` builds them.
pub fn options(config_path: &Path) -> Result<PublishOptions> {
    let config = load_existing(config_path)?;
    let pack = config
        .pack
        .context("choose the pack folder first (`pack` in publish.toml)")?;
    let site = config
        .site
        .context("choose the site folder first (`site` in publish.toml)")?;
    let signing_key = config
        .signing_key
        .context("choose the signing key first (`signing_key` in publish.toml)")?;
    let mut options = PublishOptions::new(pack, site, signing_key);
    options.previous_public_key = config.previous_public_key;
    if let Some(globs) = config.seed_globs {
        options.seed_globs = globs;
    }
    options.quiet = true;
    Ok(options)
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathList {
    pub paths: Vec<String>,
    /// Entries beyond [`LIST_CAP`] not listed.
    pub more: usize,
}

fn capped(mut paths: Vec<String>) -> PathList {
    let more = paths.len().saturating_sub(LIST_CAP);
    paths.truncate(LIST_CAP);
    PathList { paths, more }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    /// The id a publish right now would use (informational; a later run picks a fresh one).
    pub release: String,
    pub previous_release: Option<String>,
    pub has_changes: bool,
    /// The CLI's "Pack folder: <dir> (<layout>)" line.
    pub layout_line: String,
    pub files: usize,
    pub seed_files: usize,
    pub empty_files: usize,
    pub total_bytes: u64,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub reused_blobs: usize,
    pub new_blobs: usize,
    pub new_blob_bytes: u64,
    /// Upper bound: new blob bytes before compression over the pack target size.
    pub estimated_new_packs: u64,
    pub added_paths: PathList,
    pub changed_paths: PathList,
    pub removed_paths: PathList,
    /// Launcher.xml warnings (never block publishing).
    pub warnings: Vec<String>,
    /// The CLI's summary lines.
    pub lines: Vec<String>,
}

fn layout_line(summary: &PublishSummary) -> String {
    format!(
        "Pack folder: {} ({})",
        summary.pack_dir.display(),
        summary
            .layout
            .map_or("unknown layout", scan::Layout::describe)
    )
}

pub fn scan_report(summary: PublishSummary) -> ScanReport {
    let warnings = launcher_xml_warnings(&summary.pack_dir);
    ScanReport {
        layout_line: layout_line(&summary),
        has_changes: !summary.unchanged,
        estimated_new_packs: summary.new_blob_bytes.div_ceil(PACK_TARGET_BYTES),
        lines: summary.lines(),
        release: summary.release,
        previous_release: summary.previous_release,
        files: summary.files,
        seed_files: summary.seed_files,
        empty_files: summary.empty_files,
        total_bytes: summary.total_bytes,
        added: summary.added,
        changed: summary.changed,
        removed: summary.removed,
        reused_blobs: summary.reused_blobs,
        new_blobs: summary.new_blobs,
        new_blob_bytes: summary.new_blob_bytes,
        added_paths: capped(summary.added_paths),
        changed_paths: capped(summary.changed_paths),
        removed_paths: capped(summary.removed_paths),
        warnings,
    }
}

/// `publish --dry-run`: hashes everything, writes nothing (not even the lock).
pub fn scan(config_path: &Path, observer: Option<ObserverHandle>) -> Result<ScanReport> {
    let mut options = options(config_path)?;
    options.dry_run = true;
    options.observer = observer;
    Ok(scan_report(publish(&options)?))
}

/// The CLI's three endings (exit 0 / 2 / 1), plus "nothing changed" (exit 0, not published).
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PublishOutcome {
    #[serde(rename_all = "camelCase")]
    Published {
        release: String,
        previous_release: Option<String>,
        new_packs: usize,
        new_pack_bytes: u64,
        lines: Vec<String>,
    },
    /// `history_repaired`: this run recorded a live release that was missing from the
    /// publish history (the bookkeeping a LIVE BUT INCOMPLETE publish left undone).
    #[serde(rename_all = "camelCase")]
    NothingChanged {
        previous_release: Option<String>,
        history_repaired: bool,
    },
    /// Exit 2: the channel was switched (players get the release) but bookkeeping failed.
    #[serde(rename_all = "camelCase")]
    LiveIncomplete { release: String, error: String },
    /// Exit 1: nothing changed for players.
    #[serde(rename_all = "camelCase")]
    Failed { error: String },
}

pub fn classify(result: Result<PublishSummary>) -> PublishOutcome {
    match result {
        Ok(summary) if summary.published => PublishOutcome::Published {
            new_packs: summary.new_packs.len(),
            new_pack_bytes: summary.new_packs.iter().map(|(_, size)| size).sum(),
            lines: summary.lines(),
            release: summary.release,
            previous_release: summary.previous_release,
        },
        Ok(summary) => PublishOutcome::NothingChanged {
            previous_release: summary.previous_release,
            history_repaired: summary.history_repaired,
        },
        Err(error) => match error.downcast_ref::<LiveButIncomplete>() {
            Some(live) => PublishOutcome::LiveIncomplete {
                release: live.release.clone(),
                error: format!("{error:#}"),
            },
            None => PublishOutcome::Failed {
                error: format!("{error:#}"),
            },
        },
    }
}

/// A real publish. Configuration problems (no publish.toml path set) are errors; every
/// publisher outcome, including its refusals, is a [`PublishOutcome`].
pub fn publish_release(
    config_path: &Path,
    force: bool,
    observer: Option<ObserverHandle>,
) -> Result<PublishOutcome> {
    let mut options = options(config_path)?;
    options.force = force;
    options.observer = observer;
    Ok(classify(publish(&options)))
}

// ---------------------------------------------------------------------------------------
// Verify / prune

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub release: String,
    pub files: usize,
    pub bytes: u64,
    pub packs: usize,
    pub pack_bytes: u64,
    /// The CLI's result line.
    pub line: String,
}

/// `verify` of the live release with the key that signed it: the configured key, or the
/// previous key while a rotation's first publish is still pending.
pub fn verify_live(config_path: &Path, observer: Option<ObserverHandle>) -> Result<VerifyReport> {
    let options = options(config_path)?;
    let key_text = fs::read_to_string(&options.signing_key)
        .with_context(|| format!("reading signing key {}", options.signing_key.display()))?;
    let verifying = decode_signing_key(&key_text)
        .with_context(|| format!("signing key {}", options.signing_key.display()))?
        .verifying_key();
    let previous = options
        .previous_public_key
        .as_deref()
        .map(read_public_key)
        .transpose()
        .context("previous_public_key in publish.toml")?;
    let (_, by_previous) = site::read_live_channel(&options.site, &verifying, previous.as_ref())?
        .ok_or_else(|| {
        anyhow!(
            "{} does not exist: nothing is published yet",
            site::channel_path(&options.site).display()
        )
    })?;
    let key = match (by_previous, previous) {
        (true, Some(previous)) => previous,
        _ => verifying,
    };
    let summary = verify::verify_observed(&options.site, &encode_public_key(&key), observer)?;
    let line = format!(
        "Release {} verified: {} files ({}), {} packs ({})",
        summary.release,
        summary.files,
        human_bytes(summary.bytes),
        summary.packs,
        human_bytes(summary.pack_bytes)
    );
    Ok(VerifyReport {
        release: summary.release,
        files: summary.files,
        bytes: summary.bytes,
        packs: summary.packs,
        pack_bytes: summary.pack_bytes,
        line,
    })
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportLine {
    pub warning: bool,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PruneReport {
    pub dry_run: bool,
    pub keep: usize,
    pub kept_releases: Vec<String>,
    pub deleted_releases: Vec<String>,
    pub orphan_releases: Vec<String>,
    pub deleted_packs: usize,
    pub freed_bytes: u64,
    pub history_incomplete: Option<String>,
    pub unlisted_releases: Vec<String>,
    pub accept_refused: bool,
    pub accepted_history: bool,
    /// The CLI's report, line for line.
    pub lines: Vec<ReportLine>,
    /// The CLI's closing error when some files could not be deleted.
    pub error: Option<String>,
}

pub fn prune_site(
    config_path: &Path,
    keep: usize,
    dry_run: bool,
    accept_history: bool,
) -> Result<PruneReport> {
    let config = load_existing(config_path)?;
    let site_dir = config
        .site
        .context("choose the site folder first (`site` in publish.toml)")?;
    let summary = prune::prune(&site_dir, keep, dry_run, accept_history)?;
    let lines = summary
        .report(dry_run)
        .into_iter()
        .map(|(stream, text)| ReportLine {
            warning: stream == Stream::Stderr,
            text,
        })
        .collect();
    let error = (!summary.failed.is_empty()).then(|| {
        format!(
            "{} file(s) could not be deleted (in use?); everything else was pruned. Run prune again later",
            summary.failed.len()
        )
    });
    Ok(PruneReport {
        dry_run,
        keep,
        kept_releases: summary.kept_releases,
        deleted_releases: summary.deleted_releases,
        orphan_releases: summary.orphan_releases,
        deleted_packs: summary.deleted_packs.len(),
        freed_bytes: summary.freed_bytes,
        history_incomplete: summary.history_incomplete,
        unlisted_releases: summary.unlisted_releases,
        accept_refused: summary.accept_refused,
        accepted_history: summary.accepted_history,
        lines,
        error,
    })
}

// ---------------------------------------------------------------------------------------
// Launcher.xml checks

/// Launcher state the player launcher keeps under `Launcher\` (AGENTS.md "reserved launcher
/// state"); never the owner's source files.
fn is_launcher_state(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "maintenance.lock"
        || lower == "backup"
        || lower.starts_with("optimizations.")
        || lower.starts_with("delete-everything.")
        || fsutil::is_temp_name(name)
}

/// Newest modification time of a regular file under `dir` (links not followed, launcher
/// state skipped at the top level, at most [`LAUNCHER_WALK_CAP`] entries).
fn newest_file_time(dir: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    let mut stack = vec![(dir.to_path_buf(), true)];
    let mut seen = 0usize;
    while let Some((current, top)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > LAUNCHER_WALK_CAP {
                return newest;
            }
            let name = entry.file_name();
            if top && name.to_str().is_some_and(is_launcher_state) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if fsutil::is_link_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push((entry.path(), false));
            } else if meta.is_file() {
                if let Ok(time) = meta.modified() {
                    newest = Some(newest.map_or(time, |n| n.max(time)));
                }
            }
        }
    }
    newest
}

/// Warnings about `mods/13thPandemic/Launcher.xml` (the Optimize archive): missing, or
/// older than files in a `Launcher/` folder next to it (that folder is never published).
pub fn launcher_xml_warnings(pack_dir: &Path) -> Vec<String> {
    let xml = pack_dir.join("Launcher.xml");
    let xml_meta = match fs::metadata(&xml) {
        Ok(meta) if meta.is_file() => meta,
        _ => return vec![LAUNCHER_XML_MISSING.to_owned()],
    };
    let folder = pack_dir.join("Launcher");
    let is_dir = fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir());
    if !is_dir {
        return Vec::new();
    }
    match (newest_file_time(&folder), xml_meta.modified()) {
        (Some(folder_time), Ok(xml_time)) if folder_time > xml_time => vec![
            "mods/13thPandemic/Launcher/ has files newer than Launcher.xml. That folder is never published; players only get Launcher.xml. If you changed the optimizations, rebuild Launcher.xml first."
                .to_owned(),
        ],
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------
// Free space

#[cfg(windows)]
pub fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }
    let mut wide = with_trailing_backslash(path.as_os_str().encode_wide().collect());
    wide.push(0);
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; the out pointers are valid or
    // null, as the API allows.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

/// `GetDiskFreeSpaceExW` wants a trailing backslash on a UNC share root
/// (`\\server\share\`); a trailing separator is harmless for any other folder.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn with_trailing_backslash(mut wide: Vec<u16>) -> Vec<u16> {
    let (slash, backslash) = (u16::from(b'/'), u16::from(b'\\'));
    if !matches!(wide.last(), Some(&c) if c == slash || c == backslash) {
        wide.push(backslash);
    }
    wide
}

#[cfg(not(windows))]
pub fn free_bytes(path: &Path) -> Option<u64> {
    let path = fs::canonicalize(path).ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(sysinfo::Disk::available_space)
}
