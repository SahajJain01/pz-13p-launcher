//! Native pack sync engine (spec "Sync engine"): installs and updates the self-hosted pack
//! under a launcher-owned install root.
//!
//! Trust chain: compiled-in public keys (`SyncConfig::public_keys`; any one of them may sign
//! the channel, for gap-free key rotation) → signed channel → manifest
//! SHA-256 → per-blob SHA-256. Nothing fetched is used before it is verified, and every
//! verification failure aborts before the install tree changes (only `<root>/.pack/` holds
//! downloads until the commit).
//!
//! Layout: data under `<root>/mods/13thPandemic/...` (exactly what [`PackRoot`] derives), sync
//! state under `<root>/.pack/` (see [`state`]). Files never listed in the installed or the new
//! manifest are never touched, and nothing under `mods/13thPandemic/Launcher/` can be written
//! (pack-core refuses such manifest paths; [`PackRoot::manifest_file`] re-checks).
//!
//! Every run holds the per-root maintenance lock, refuses while Project Zomboid runs (checked
//! at lock time and again right before the commit) and refuses after an interrupted Delete
//! Everything.
//!
//! Root contract (for Task 4): `sync` never creates the install root. The caller validates the
//! folder against the configured `installRoot` (absolute, not inside the Workshop/Game roots,
//! no links) and creates it before calling `sync`; a missing root is `InvalidPath`.
//!
//! Interrupted commits: `installed.json` keeps the last complete release plus the targets
//! whose commits were interrupted (`in_progress`, and `interrupted` for earlier ones that
//! were superseded by a newer channel release). The next run plans the channel release
//! against all of them at once: a file is deleted when it is unmodified relative to *any* of
//! those manifests and absent from the target. Nothing from an abandoned release is ever
//! downloaded again (its packs may have been pruned), so a half-applied update can never
//! wedge the install.
//!
//! Tauri commands and the `pack-sync-progress` event are wired in Task 4; this module only
//! exposes the Rust API below.

mod commit;
mod estimate;
mod fetch;
mod http;
mod progress;
mod scan;
mod state;

// `pub(crate)` so the Task 4 command tests reuse the range server and fixture site.
#[cfg(test)]
pub(crate) mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::atomic::AtomicBool,
};

use pack_core::{
    channel_object_path, decode_manifest, fold_case, limits::MAX_CHANNEL_JSON_BYTES,
    limits::MAX_MANIFEST_JSON_BYTES, parse_channel_any, plan, Channel, Mode, ValidatedManifest,
    VerifyingKey,
};

pub(crate) use estimate::check_update;
pub(crate) use fetch::{flush_files, RetrySettings};
pub(crate) use http::HttpTimeouts;
// `NoProgress` and `SyncProgressReport` are for callers (tests now, Tauri commands in Task 4).
#[cfg_attr(not(test), allow(unused_imports))]
pub(crate) use progress::{NoProgress, SyncPhase, SyncProgress, SyncProgressReport};
pub(crate) use state::{InstalledState, ReleaseRef};

use self::{
    commit::{precheck, Commit, CommitJob},
    fetch::{Fetcher, Staging},
    http::{BaseUrl, HttpClient},
    progress::Tracker,
    scan::scan,
    state::StateDir,
};
use crate::{
    error::{BackendError, BackendResult},
    lock::{
        ensure_no_interrupted_delete_locked, ensure_project_zomboid_not_running, MaintenanceLock,
    },
    paths::{canonical_directory, long_path, reject_reparse, PackRoot},
};

/// `Normal` trusts the local index for files whose size and mtime are unchanged; `Verify`
/// re-hashes every file (Settings → "Verify files") and repairs whatever differs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SyncMode {
    #[default]
    Normal,
    Verify,
}

/// Everything a sync run needs besides the install root. Task 4 fills it from
/// `distribution.json`.
#[derive(Clone, Debug)]
pub(crate) struct SyncConfig {
    /// Site root, e.g. `https://cdn.13thpandemic.net` (plain http only for loopback).
    pub(crate) base_url: String,
    /// Channel name (`stable`).
    pub(crate) channel: String,
    /// The compiled-in pack-signing public keys (1..=4, `distribution.json`
    /// `pack_public_keys`); a channel signed by any of them is accepted.
    pub(crate) public_keys: Vec<VerifyingKey>,
    /// Accept a channel published before the installed release (review M-7).
    pub(crate) allow_downgrade: bool,
    pub(crate) mode: SyncMode,
    /// Concurrent range downloads (spec: 4).
    pub(crate) concurrency: usize,
    pub(crate) retry: RetrySettings,
    pub(crate) timeouts: HttpTimeouts,
    /// Test hook: fail the commit after this many placements.
    #[cfg(test)]
    pub(crate) fail_after_placements: Option<u64>,
    /// Test hook: fail the commit after this many deletes.
    #[cfg(test)]
    pub(crate) fail_after_deletes: Option<u64>,
    /// Test hook: process names seen by the pre-commit GameRunning re-check (in addition to
    /// the real process table), through the lock module's name check.
    #[cfg(test)]
    pub(crate) processes_before_commit: Option<Vec<String>>,
    /// Test hook: receives the commit's `copy`/`flush`/`place` operations in order.
    #[cfg(test)]
    pub(crate) commit_ops: Option<std::sync::Arc<std::sync::Mutex<Vec<String>>>>,
    /// Test hook: files (manifest path, bytes) written by "the player" after the commit has
    /// prepared its placements and before it renames any of them into place.
    #[cfg(test)]
    pub(crate) appear_before_rename: Vec<(String, Vec<u8>)>,
}

impl SyncConfig {
    pub(crate) fn new(base_url: impl Into<String>, public_key: VerifyingKey) -> Self {
        Self {
            base_url: base_url.into(),
            channel: pack_core::limits::CHANNEL_NAME.to_owned(),
            public_keys: vec![public_key],
            allow_downgrade: false,
            mode: SyncMode::Normal,
            concurrency: 4,
            retry: RetrySettings::default(),
            timeouts: HttpTimeouts::default(),
            #[cfg(test)]
            fail_after_placements: None,
            #[cfg(test)]
            fail_after_deletes: None,
            #[cfg(test)]
            processes_before_commit: None,
            #[cfg(test)]
            commit_ops: None,
            #[cfg(test)]
            appear_before_rename: Vec::new(),
        }
    }
}

/// The verified channel pointer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ChannelInfo {
    pub(crate) release: String,
    pub(crate) published_at: String,
    pub(crate) manifest_sha256: String,
}

/// What a completed sync did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SyncOutcome {
    /// The release now installed.
    pub(crate) release: String,
    pub(crate) published_at: String,
    /// An interrupted commit (to this or an earlier target) was finished first.
    pub(crate) resumed: bool,
    /// Bytes received from the server (range bodies, including merged gaps).
    pub(crate) downloaded_bytes: u64,
    pub(crate) fetched_blobs: u64,
    /// Blobs taken from staging left by an earlier (cancelled or failed) run.
    pub(crate) reused_blobs: u64,
    /// Files written (managed repairs/updates, missing seeds, empty files).
    pub(crate) placed_files: u64,
    pub(crate) deleted_files: u64,
    /// Planned deletes skipped because the file changed after the scan.
    pub(crate) kept_files: u64,
    /// Manifest files that already matched.
    pub(crate) unchanged_files: u64,
}

/// Reads the installed release without taking the lock or changing anything (works while
/// the game runs). `None` when the root or `installed.json` does not exist. A corrupt
/// `installed.json` is `Refused(StateCorrupt)` (Play names the recovery).
pub(crate) fn installed_release(root: &Path) -> BackendResult<Option<InstalledState>> {
    match state_dir(root)? {
        Some(state) => state.load_installed(),
        None => Ok(None),
    }
}

/// [`installed_release`] for the status display: a corrupt `installed.json` reads as an
/// install with no known release that needs repair, so the UI offers Verify files/Install
/// (which rebuild it) instead of failing.
pub(crate) fn installed_release_for_status(root: &Path) -> BackendResult<Option<InstalledState>> {
    match state_dir(root)? {
        Some(state) => state.load_installed_lenient().map(|(state, _)| state),
        None => Ok(None),
    }
}

fn state_dir(root: &Path) -> BackendResult<Option<StateDir>> {
    if fs::symlink_metadata(root).is_err() {
        return Ok(None);
    }
    let root = canonical_directory(root)?;
    Ok(Some(StateDir::new(&PackRoot::from_workshop(&long_path(
        &root,
    )))))
}

/// Records `needsRepair` in `installed.json` after Delete Data / Delete Everything removed
/// files from the install. `pack` is the canonical root from the maintenance lock (held by
/// the caller). No-op when nothing is installed, and when `installed.json` is corrupt (it
/// already reads as needing repair, and the next sync/verify rebuilds it), so a damaged
/// state file never blocks the cleanup.
pub(crate) fn mark_needs_repair_locked(pack: &PackRoot) -> BackendResult<()> {
    let state = StateDir::new(&PackRoot::from_workshop(&long_path(pack.root())));
    match state.load_installed_lenient()?.0 {
        Some(mut installed) if !installed.needs_repair => {
            installed.needs_repair = true;
            state.write_installed(&installed)
        }
        _ => Ok(()),
    }
}

/// Fetches and verifies the channel only (no install-root access).
pub(crate) fn fetch_channel(config: &SyncConfig) -> BackendResult<ChannelInfo> {
    let client = HttpClient::new(BaseUrl::parse(&config.base_url)?, config.timeouts);
    let channel = fetch_channel_with(&client, config, &AtomicBool::new(false))?;
    Ok(ChannelInfo {
        release: channel.release,
        published_at: channel.published_at,
        manifest_sha256: channel.manifest_sha256,
    })
}

fn fetch_channel_with(
    client: &HttpClient,
    config: &SyncConfig,
    cancel: &AtomicBool,
) -> BackendResult<Channel> {
    let name = &config.channel;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(BackendError::Network(format!(
            "invalid channel name {name:?}"
        )));
    }
    let bytes = with_retries(config, cancel, || {
        client.get_small(&channel_object_path(name), MAX_CHANNEL_JSON_BYTES)
    })
    .map_err(http::FetchError::into_inner)?;
    parse_channel_any(&bytes, &config.public_keys)
        .map(|(channel, _)| channel)
        .map_err(|error| BackendError::PackIntegrity(format!("channel {name} rejected: {error}")))
}

/// Retries transient failures with cancellable backoff. Keeps the classification, so callers
/// can tell "still failing after retries" (transient) from "cannot succeed" (fatal);
/// cancellation is `Fatal(Cancelled)`.
fn with_retries<T>(
    config: &SyncConfig,
    cancel: &AtomicBool,
    mut action: impl FnMut() -> Result<T, http::FetchError>,
) -> Result<T, http::FetchError> {
    let mut retries = 0;
    loop {
        progress::check_cancel(cancel).map_err(http::FetchError::Fatal)?;
        match action() {
            Ok(value) => return Ok(value),
            Err(http::FetchError::Transient(_)) if retries < config.retry.max_retries => {
                retries += 1;
                progress::sleep_cancellable(config.retry.delay(retries), &[cancel])
                    .map_err(http::FetchError::Fatal)?;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Parses the publisher's `published_at` (`YYYY-MM-DDTHH:MM:SS[.fff]Z`) into a sortable key.
fn published_key(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let shape = bytes.len() >= 20
        && digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && bytes[10] == b'T'
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19)
        && bytes.last() == Some(&b'Z');
    if !shape {
        return None;
    }
    let fraction = &value[19..value.len() - 1];
    let fraction = match fraction.strip_prefix('.') {
        Some(digits_part)
            if !digits_part.is_empty()
                && digits_part.len() <= 9
                && digits_part.bytes().all(|b| b.is_ascii_digit()) =>
        {
            digits_part
        }
        None if fraction.is_empty() => "",
        _ => return None,
    };
    Some(format!("{}{fraction:0<9}", &value[..19]))
}

/// Whether a channel published at `channel_published_at` is older than anything installed or
/// being installed (the condition [`check_downgrade`] refuses). Unreadable times prove
/// nothing and give `false`. Used by the update check and Play gating (a channel rollback is
/// reported, not treated as an update).
pub(crate) fn channel_is_older(installed: &InstalledState, channel_published_at: &str) -> bool {
    let Some(channel_key) = published_key(channel_published_at) else {
        return false;
    };
    installed
        .release
        .iter()
        .chain(&installed.in_progress)
        .chain(&installed.interrupted)
        .filter_map(|local| published_key(&local.published_at))
        .any(|local_key| channel_key < local_key)
}

/// Refuses a channel older than anything installed or being installed, unless allowed.
fn check_downgrade(
    installed: &InstalledState,
    channel: &Channel,
    allow_downgrade: bool,
) -> BackendResult<()> {
    if allow_downgrade {
        return Ok(());
    }
    let channel_key = published_key(&channel.published_at).ok_or_else(|| {
        BackendError::PackIntegrity(format!(
            "channel published_at {:?} is not an RFC 3339 UTC time",
            channel.published_at
        ))
    })?;
    for local in installed
        .release
        .iter()
        .chain(&installed.in_progress)
        .chain(&installed.interrupted)
    {
        // An unreadable local time cannot prove a downgrade; the signed channel wins.
        if let Some(local_key) = published_key(&local.published_at) {
            if channel_key < local_key {
                return Err(BackendError::PackDowngrade {
                    installed: format!("{} ({})", local.release, local.published_at),
                    channel: format!("{} ({})", channel.release, channel.published_at),
                });
            }
        }
    }
    Ok(())
}

struct Engine<'a> {
    config: &'a SyncConfig,
    /// `config.mode`, raised to `Verify` when `installed.json` was corrupt.
    mode: std::cell::Cell<SyncMode>,
    pack: PackRoot,
    state: StateDir,
    client: HttpClient,
    tracker: Tracker<'a>,
    cancel: &'a AtomicBool,
}

/// Brings the install root to the channel release: verify, plan, download into staging, then
/// commit under the maintenance lock. Resumes an interrupted commit first.
///
/// Errors: `Cancelled` (between files/blobs/ranges; staged blobs are kept for the next run,
/// the install tree is unchanged), `Network`, `PackIntegrity`, `PackDowngrade`,
/// `PackConflict`, `MaintenanceBusy`, `GameRunning`, I/O.
pub(crate) fn sync(
    root: &Path,
    config: &SyncConfig,
    progress: &dyn SyncProgress,
    cancel: &AtomicBool,
) -> BackendResult<SyncOutcome> {
    let base = BaseUrl::parse(&config.base_url)?;
    check_root(root)?;
    let lock = MaintenanceLock::acquire(root)?;
    ensure_no_interrupted_delete_locked(&lock)?;
    let pack = PackRoot::from_workshop(&long_path(lock.pack().root()));
    let state = StateDir::new(&pack);
    state.ensure_dirs()?;
    let engine = Engine {
        config,
        mode: std::cell::Cell::new(config.mode),
        state,
        pack,
        client: HttpClient::new(base, config.timeouts),
        tracker: Tracker::new(progress),
        cancel,
    };
    let outcome = engine.run();
    drop(lock);
    outcome
}

/// The install root must be an existing absolute folder that is not itself a link (see the
/// root contract in the module docs: the caller validates and creates it). Links further up
/// are refused by the lock's canonicalization.
fn check_root(root: &Path) -> BackendResult<()> {
    if !root.is_absolute() {
        return Err(BackendError::InvalidPath(format!(
            "{} is not an absolute install folder",
            root.display()
        )));
    }
    match fs::symlink_metadata(root) {
        Ok(_) => reject_reparse(root),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
            BackendError::InvalidPath(format!("install folder {} does not exist", root.display())),
        ),
        Err(error) => Err(BackendError::io("inspect", root, error)),
    }
}

/// Most interrupted targets remembered (review O-3). Each costs a manifest in memory and one
/// extra plan per sync, and `installed.json` is read with a size limit. Forgetting an older
/// one is the safe direction: files only it placed are no longer deleted, never wrongly.
pub(super) const MAX_INTERRUPTED: usize = 8;

/// The interrupted targets to plan against: `interrupted` (oldest first) then `in_progress`,
/// keeping only the newest [`MAX_INTERRUPTED`] (the oldest are dropped, with a log line).
fn newest_partials(installed: &InstalledState) -> Vec<&ReleaseRef> {
    let all: Vec<&ReleaseRef> = installed
        .interrupted
        .iter()
        .chain(&installed.in_progress)
        .collect();
    let excess = all.len().saturating_sub(MAX_INTERRUPTED);
    for dropped in &all[..excess] {
        eprintln!(
            "pack sync: forgetting interrupted release {} ({}); files only it placed are kept",
            dropped.release, dropped.manifest_sha256
        );
    }
    all[excess..].to_vec()
}

/// A release whose commit was interrupted, with its verified manifest.
struct Partial {
    release: ReleaseRef,
    manifest: ValidatedManifest,
}

impl Engine<'_> {
    fn run(&self) -> BackendResult<SyncOutcome> {
        self.tracker.start(SyncPhase::Checking, 0, 0);
        progress::check_cancel(self.cancel)?;
        let (installed, corrupt) = self.state.load_installed_lenient()?;
        let installed = installed.unwrap_or_default();
        if corrupt {
            // Rebuild from the channel: no installed manifest is known (so nothing is
            // deleted) and every file is re-hashed. The commit rewrites installed.json.
            eprintln!("pack sync: installed.json is corrupt; rebuilding it with a full verify");
            self.state.keep_corrupt_installed();
            self.mode.set(SyncMode::Verify);
        }
        let channel = fetch_channel_with(&self.client, self.config, self.cancel)?;
        let target = match check_downgrade(&installed, &channel, self.config.allow_downgrade) {
            Ok(()) => ReleaseRef {
                release: channel.release.clone(),
                published_at: channel.published_at.clone(),
                manifest_sha256: channel.manifest_sha256.clone(),
            },
            Err(error @ BackendError::PackDowngrade { .. }) => self
                .repair_target_while_rolled_back(&installed)
                .ok_or(error)?,
            Err(error) => return Err(error),
        };

        // Interrupted targets other than the channel release (and the installed one).
        let resumed = installed.in_progress.is_some() || !installed.interrupted.is_empty();
        let mut partials: Vec<Partial> = Vec::new();
        for release in newest_partials(&installed) {
            let duplicate = release.manifest_sha256 == target.manifest_sha256
                || installed.release.as_ref().map(|r| &r.manifest_sha256)
                    == Some(&release.manifest_sha256)
                || partials
                    .iter()
                    .any(|p| p.release.manifest_sha256 == release.manifest_sha256);
            if duplicate {
                continue;
            }
            if let Some(manifest) = self.partial_manifest(release)? {
                partials.push(Partial {
                    release: release.clone(),
                    manifest,
                });
            }
        }

        let manifest = self.manifest(&target)?;
        let mut outcome = self.install(&installed, &target, &manifest, &partials)?;
        outcome.resumed = resumed;
        self.tracker.start(SyncPhase::Done, 0, 0);
        Ok(outcome)
    }

    /// While the channel is older than the installed release (an owner rollback), an update
    /// is refused, but Verify files still repairs the install against the release that is
    /// installed, without changing it. Otherwise Delete Data / Delete Everything (which set
    /// `needsRepair`, refusing Play) could not be undone until the channel moved forward.
    /// Its manifest is the one `installed.json` names, verified by that hash (stored locally
    /// or fetched again). Only for a complete install: interrupted targets keep the refusal.
    fn repair_target_while_rolled_back(&self, installed: &InstalledState) -> Option<ReleaseRef> {
        let complete = installed.in_progress.is_none() && installed.interrupted.is_empty();
        match (&self.mode.get(), &installed.release) {
            (SyncMode::Verify, Some(release)) if complete => Some(release.clone()),
            _ => None,
        }
    }

    fn decode_release(
        &self,
        bytes: &[u8],
        release: &ReleaseRef,
    ) -> BackendResult<ValidatedManifest> {
        let manifest = decode_manifest(bytes, &release.manifest_sha256).map_err(|error| {
            BackendError::PackIntegrity(format!("manifest {} rejected: {error}", release.release))
        })?;
        if manifest.release != release.release {
            return Err(BackendError::PackIntegrity(format!(
                "manifest names release {:?}, channel says {:?}",
                manifest.release, release.release
            )));
        }
        Ok(manifest)
    }

    fn download_manifest(&self, release: &ReleaseRef) -> Result<Vec<u8>, http::FetchError> {
        with_retries(self.config, self.cancel, || {
            self.client.get_small(
                &pack_core::manifest_object_path(&release.release),
                MAX_MANIFEST_JSON_BYTES,
            )
        })
    }

    /// The verified manifest for `release`, from `.pack/manifests` (if it still verifies) or
    /// the server; stored for later runs.
    fn manifest(&self, release: &ReleaseRef) -> BackendResult<ValidatedManifest> {
        if let Some(bytes) = self.state.stored_manifest_bytes(&release.manifest_sha256)? {
            if let Ok(manifest) = self.decode_release(&bytes, release) {
                return Ok(manifest);
            }
        }
        let bytes = self
            .download_manifest(release)
            .map_err(http::FetchError::into_inner)?;
        let manifest = self.decode_release(&bytes, release)?;
        self.state
            .store_manifest(&release.manifest_sha256, &bytes)?;
        Ok(manifest)
    }

    /// The manifest of an interrupted (abandoned) target: normally stored locally. If it is
    /// gone and the server no longer has it (pruned, or it fails verification), the release
    /// is dropped: its leftover files are then simply not deleted (the safe direction). A
    /// transient network error fails the run instead, so a later retry still sees it.
    fn partial_manifest(&self, release: &ReleaseRef) -> BackendResult<Option<ValidatedManifest>> {
        if let Some(manifest) = self.state.load_manifest(release)? {
            return Ok(Some(manifest));
        }
        let bytes = match self.download_manifest(release) {
            Ok(bytes) => bytes,
            Err(http::FetchError::Transient(error)) => return Err(error),
            Err(http::FetchError::Fatal(BackendError::Cancelled)) => {
                return Err(BackendError::Cancelled)
            }
            Err(http::FetchError::Fatal(_)) => return Ok(None),
        };
        match self.decode_release(&bytes, release) {
            Ok(manifest) => {
                self.state
                    .store_manifest(&release.manifest_sha256, &bytes)?;
                Ok(Some(manifest))
            }
            Err(_) => Ok(None),
        }
    }

    fn install(
        &self,
        installed: &InstalledState,
        target: &ReleaseRef,
        new: &ValidatedManifest,
        partials: &[Partial],
    ) -> BackendResult<SyncOutcome> {
        // The installed manifest steers deletes, so it must re-verify; if it cannot, nothing
        // is deleted (the safe direction).
        // When the target is the installed release, its manifest was just verified: reuse it
        // instead of decoding the same 180k entries twice.
        let loaded;
        let old: Option<&ValidatedManifest> = match &installed.release {
            Some(release) if release.manifest_sha256 == target.manifest_sha256 => Some(new),
            Some(release) => {
                loaded = self.state.load_manifest(release)?;
                loaded.as_ref()
            }
            None => None,
        };
        let olds: Vec<&ValidatedManifest> = old
            .into_iter()
            .chain(partials.iter().map(|partial| &partial.manifest))
            .collect();
        let kept: BTreeSet<String> = new.files.iter().map(|file| fold_case(&file.path)).collect();
        let paths: BTreeSet<&str> = new
            .files
            .iter()
            .chain(olds.iter().flat_map(|old| old.files.iter()))
            .map(|file| file.path.as_str())
            .collect();
        // Delete candidates are always re-hashed: an index hit is good enough to skip a
        // download, never to destroy a file (a same-size edit with a preserved mtime).
        let dropped: BTreeSet<&str> = olds
            .iter()
            .flat_map(|old| old.files.iter())
            .filter(|file| file.mode == Mode::Managed && !kept.contains(&fold_case(&file.path)))
            .map(|file| file.path.as_str())
            .collect();
        let index = self.state.load_index();
        let use_index = self.mode.get() == SyncMode::Normal;
        let mut local = scan(
            &self.pack,
            &paths,
            &dropped,
            &index,
            use_index,
            &self.tracker,
            self.cancel,
        )?;
        drop(index);
        // Saved now so a failed or cancelled download does not re-hash everything next time.
        self.state.write_index(&local.index)?;
        let mut plan = plan(&local.state, old, new);
        if !partials.is_empty() {
            // A file is deletable when it is unmodified relative to any manifest that may have
            // placed it (the installed release or an interrupted target).
            for partial in partials {
                plan.deletes
                    .extend(pack_core::plan(&local.state, Some(&partial.manifest), new).deletes);
            }
            plan.deletes.sort();
            plan.deletes.dedup();
        }
        let conflicts = precheck(&self.pack, &plan, &local)?;

        let staging = Staging {
            root: self.pack.root(),
            dir: self.state.staging(),
        };
        let pack_sizes: BTreeMap<String, u64> = new
            .packs
            .iter()
            .map(|pack| (pack.id.clone(), pack.size))
            .collect();
        let fetched = Fetcher {
            client: &self.client,
            staging: &staging,
            pack_sizes: &pack_sizes,
            concurrency: self.config.concurrency,
            retry: self.config.retry,
            tracker: &self.tracker,
            cancel: self.cancel,
        }
        .fetch_all(&plan.fetch)?;
        progress::check_cancel(self.cancel)?;

        let up_to_date = plan.is_noop()
            && installed.in_progress.is_none()
            && installed.interrupted.is_empty()
            && installed.release.as_ref() == Some(target);
        let mut outcome = SyncOutcome {
            release: target.release.clone(),
            published_at: target.published_at.clone(),
            downloaded_bytes: fetched.downloaded_bytes,
            fetched_blobs: fetched.fetched_blobs,
            reused_blobs: fetched.reused_blobs,
            unchanged_files: plan.unchanged as u64,
            ..SyncOutcome::default()
        };
        if up_to_date {
            // Blobs left by a cancelled run are no longer needed.
            staging.purge()?;
            // Every file matched the release: a pending repair is done.
            if installed.needs_repair {
                self.state.write_installed(&InstalledState {
                    needs_repair: false,
                    ..installed.clone()
                })?;
            }
            return Ok(outcome);
        }

        // Make every staged blob the commit will place durable before anything moves.
        let staged: Vec<&str> = plan
            .fetch
            .iter()
            .flat_map(|range| &range.blobs)
            .map(|fetch| fetch.sha256.as_str())
            .collect();
        staging.flush(&staged, self.cancel)?;

        // The download may have taken a long time: re-check the game before mutating.
        #[cfg(test)]
        if let Some(names) = &self.config.processes_before_commit {
            crate::lock::ensure_process_names_allow_maintenance(names.iter().map(String::as_str))?;
        }
        ensure_project_zomboid_not_running()?;

        // Folders a crashed earlier commit emptied are pruned too: their deletes are done, so
        // they are no longer in this plan (dropped paths that are now missing).
        let mut prune_dirs = plan.deletes.clone();
        if installed.in_progress.is_some() || !installed.interrupted.is_empty() {
            prune_dirs.extend(
                dropped
                    .iter()
                    .filter(|path| !local.state.contains_key(**path))
                    .map(|path| (*path).to_owned()),
            );
        }
        let commit = Commit {
            pack: &self.pack,
            state: &self.state,
            staging: &staging,
            tracker: &self.tracker,
            #[cfg(test)]
            fail_after_placements: self.config.fail_after_placements,
            #[cfg(test)]
            fail_after_deletes: self.config.fail_after_deletes,
            #[cfg(test)]
            ops: self.config.commit_ops.clone(),
            #[cfg(test)]
            appear_before_rename: &self.config.appear_before_rename,
        };
        let index = std::mem::take(&mut local.index);
        let stats = commit.run(CommitJob {
            installed,
            target,
            interrupted: partials
                .iter()
                .map(|partial| partial.release.clone())
                .collect(),
            plan: &plan,
            scan: &local,
            index,
            conflicts: &conflicts,
            prune_dirs: &prune_dirs,
        })?;
        staging.purge()?;
        self.state.prune_manifests(&[&target.manifest_sha256])?;
        outcome.placed_files = stats.placed_files;
        outcome.deleted_files = stats.deleted_files;
        outcome.kept_files = stats.kept_files;
        Ok(outcome)
    }
}

#[cfg(test)]
mod unit_tests {
    use super::{newest_partials, published_key, InstalledState, ReleaseRef, MAX_INTERRUPTED};

    fn release(n: usize) -> ReleaseRef {
        ReleaseRef {
            release: format!("r{n}"),
            published_at: "2026-11-10T12:00:00Z".to_owned(),
            manifest_sha256: format!("{n:064x}"),
        }
    }

    #[test]
    fn interrupted_targets_are_capped_to_the_newest() {
        let installed = InstalledState {
            format: 1,
            release: None,
            interrupted: (0..11).map(release).collect(),
            in_progress: Some(release(11)),
            needs_repair: false,
        };
        let kept: Vec<&str> = newest_partials(&installed)
            .into_iter()
            .map(|r| r.release.as_str())
            .collect();
        assert_eq!(kept.len(), MAX_INTERRUPTED);
        assert_eq!(kept, ["r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11"]);
        let few = InstalledState {
            format: 1,
            release: None,
            interrupted: vec![release(0)],
            in_progress: Some(release(1)),
            needs_repair: false,
        };
        assert_eq!(newest_partials(&few).len(), 2);
    }

    #[test]
    fn published_at_keys_sort_chronologically() {
        let a = published_key("2026-11-10T12:00:00Z").unwrap();
        let b = published_key("2026-11-10T12:00:00.5Z").unwrap();
        let c = published_key("2026-11-10T12:00:01Z").unwrap();
        assert!(a < b && b < c);
        assert!(published_key("2026-11-10 12:00:00Z").is_none());
        assert!(published_key("2026-11-10T12:00:00+01:00").is_none());
        assert!(published_key("2026-11-10T12:00:00.Z").is_none());
        assert!(published_key("").is_none());
    }
}
