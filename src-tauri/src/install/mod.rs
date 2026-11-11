//! The launcher-owned install root and the pack commands built on the sync engine
//! (`get_install_state`, `choose_install_root`, `check_pack_update`, `sync_pack`,
//! `verify_pack`, `cancel_sync`, `import_workshop`). `main.rs` only adapts these to Tauri
//! (config directory, default root, event emission, `spawn_blocking`).
//!
//! One pack operation (sync, verify or import) runs at a time per launcher process
//! ([`OperationSlot`]); `cancel_sync` cancels whichever is running. Across processes the
//! per-root maintenance lock serializes them (`MaintenanceBusy`).
pub(crate) mod import;
pub(crate) mod progress;
pub(crate) mod root;

#[cfg(test)]
mod tests;

use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Duration,
};

use serde::Serialize;

use crate::{
    error::{BackendError, BackendResult},
    ipc_error::ErrorCode,
    lock::{load_or_recover_delete_everything_state, MaintenanceLock},
    optimization,
    paths::{canonical_directory, identities_match, reject_reparse, walk_reparse_chain},
    settings,
    sync::{self, SyncConfig, SyncMode, SyncProgress},
};

pub(crate) use import::ImportResult;

/// Apply refusal while the Steam Workshop copy still owns applied optimizations (the same
/// wording as the import refusal, [`import::OPTIMIZATION_APPLIED`]).
pub(crate) const WORKSHOP_OPTIMIZED_APPLY: &str = "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then apply again.";
use root::{display_path, ForbiddenRoots};

/// The Delete Everything marker's file name under `Launcher/` (owned by
/// `lock::delete_marker`; a test pins that both name the same file).
pub(crate) const DELETE_EVERYTHING_MARKER: &str = "delete-everything.json";

/// Timeout for the status check's channel/manifest requests (no retries).
pub(crate) const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// `get_install_state` / `choose_install_root`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstallState {
    /// The configured install root, or `null` before the first choice.
    pub(crate) install_root: Option<String>,
    /// `%LOCALAPPDATA%\13thPandemic` (offered by the first-run UI).
    pub(crate) default_install_root: String,
    /// The last completely installed release.
    pub(crate) installed_release: Option<String>,
    /// An update was started but did not finish (`installed.json` records an in-progress or
    /// interrupted target); the next `sync_pack` finishes it. Play is refused meanwhile.
    pub(crate) in_progress: bool,
    /// The detected Steam Workshop item, if any (migration source).
    pub(crate) legacy_workshop_path: Option<String>,
    /// Delete Data or Delete Everything removed (or started removing) files from the
    /// install (`installed.json` `needsRepair`); Play refuses until Verify files finishes.
    pub(crate) needs_repair: bool,
}

/// `check_pack_update`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PackUpdate {
    /// The published release (`null` when offline).
    pub(crate) channel_release: Option<String>,
    pub(crate) installed_release: Option<String>,
    /// The installed release is complete and equals the channel release.
    pub(crate) up_to_date: bool,
    /// The channel could not be fetched (network); Play is still allowed on a complete
    /// install.
    pub(crate) offline: bool,
    /// Estimated download for the next `sync_pack` (see `sync::check_update`).
    pub(crate) download_bytes: u64,
    /// The channel release is older (`published_at`) than the installed release (a channel
    /// rollback). `upToDate` is false, `downloadBytes` is 0, `sync_pack` refuses with the
    /// downgrade error, and Play stays allowed on the installed release.
    pub(crate) channel_older: bool,
    /// Delete Data or Delete Everything removed files from the install (`installed.json`
    /// `needsRepair`). Play refuses (`E_NEEDS_REPAIR`) until `verify_pack` (or `sync_pack`)
    /// finishes.
    pub(crate) needs_repair: bool,
}

/// `sync_pack` / `verify_pack`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncResult {
    pub(crate) release: String,
    pub(crate) downloaded_bytes: u64,
    /// Files written (new, updated or repaired files and restored seeds).
    pub(crate) files: u64,
}

/// The single running pack operation of this process and its cancel flag. Production uses
/// the process-wide [`slot`]; tests use their own.
///
/// `running` is guarded by a mutex, and both [`begin`](Self::begin) (which resets the cancel
/// flag) and [`cancel`](Self::cancel) (which sets it only while an operation runs) act under
/// it, so a cancel aimed at an operation that is just ending can never land on the next one.
pub(crate) struct OperationSlot {
    running: Mutex<bool>,
    cancel: AtomicBool,
}

static SLOT: OperationSlot = OperationSlot::new();

/// Held while an operation runs; frees the slot on drop.
pub(crate) struct OperationGuard<'a>(&'a OperationSlot);

impl Drop for OperationGuard<'_> {
    fn drop(&mut self) {
        *self.0.lock_running() = false;
    }
}

impl OperationGuard<'_> {
    pub(crate) fn cancel_flag(&self) -> &AtomicBool {
        &self.0.cancel
    }
}

impl OperationSlot {
    pub(crate) const fn new() -> Self {
        Self {
            running: Mutex::new(false),
            cancel: AtomicBool::new(false),
        }
    }

    fn lock_running(&self) -> std::sync::MutexGuard<'_, bool> {
        // The flag stays meaningful even if a holder panicked.
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn begin(&self) -> BackendResult<OperationGuard<'_>> {
        let mut running = self.lock_running();
        if *running {
            return Err(BackendError::Refused(
                ErrorCode::Busy,
                "A modpack install, update, verify or import is already running".to_owned(),
            ));
        }
        // Reset under the lock, before the operation is visible as running.
        self.cancel.store(false, Ordering::SeqCst);
        *running = true;
        Ok(OperationGuard(self))
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        *self.lock_running()
    }

    /// Requests cancellation of the running operation (no-op when idle).
    pub(crate) fn cancel(&self) {
        let running = self.lock_running();
        if *running {
            self.cancel.store(true, Ordering::SeqCst);
        }
    }
}

pub(crate) fn slot() -> &'static OperationSlot {
    &SLOT
}

fn installed_release_name(state: Option<&sync::InstalledState>) -> Option<String> {
    state
        .and_then(|state| state.release.as_ref())
        .map(|release| release.release.clone())
}

/// `get_install_state`.
pub(crate) fn install_state(
    config: &Path,
    default_root: &Path,
    legacy_workshop: Option<&Path>,
) -> BackendResult<InstallState> {
    let configured = settings::install_root(config)?;
    let installed = root::installed_summary(configured.as_deref())?;
    Ok(InstallState {
        install_root: configured.as_deref().map(display_path),
        default_install_root: display_path(default_root),
        installed_release: installed_release_name(installed.as_ref()),
        in_progress: installed
            .as_ref()
            .is_some_and(|state| state.in_progress.is_some() || !state.interrupted.is_empty()),
        legacy_workshop_path: legacy_workshop.map(display_path),
        needs_repair: installed.as_ref().is_some_and(|state| state.needs_repair),
    })
}

/// `choose_install_root`: validates, creates and stores the root (under the settings lock),
/// then reports the new state. Refused while a pack operation runs in this launcher.
pub(crate) fn choose_install_root(
    slot: &OperationSlot,
    config: &Path,
    candidate: &Path,
    forbidden: &ForbiddenRoots,
    default_root: &Path,
    legacy_workshop: Option<&Path>,
) -> BackendResult<InstallState> {
    let _guard = slot.begin()?;
    settings::update_install_root(config, |current| {
        root::choose(candidate, current, forbidden)
    })?;
    install_state(config, default_root, legacy_workshop)
}

/// `check_pack_update` against the configured root (or a fresh install when none).
pub(crate) fn check_pack_update(
    config: &Path,
    sync_config: &SyncConfig,
) -> BackendResult<PackUpdate> {
    let configured = settings::install_root(config)?;
    match sync::check_update(configured.as_deref(), sync_config) {
        Ok(check) => Ok(PackUpdate {
            channel_release: Some(check.channel.release),
            installed_release: installed_release_name(check.installed.as_ref()),
            up_to_date: check.up_to_date,
            offline: false,
            download_bytes: check.download_bytes,
            channel_older: check.channel_older,
            needs_repair: check
                .installed
                .as_ref()
                .is_some_and(|state| state.needs_repair),
        }),
        Err(BackendError::Network(_)) => {
            let installed = root::installed_summary(configured.as_deref())?;
            Ok(PackUpdate {
                channel_release: None,
                installed_release: installed_release_name(installed.as_ref()),
                up_to_date: false,
                offline: true,
                download_bytes: 0,
                channel_older: false,
                needs_repair: installed.as_ref().is_some_and(|state| state.needs_repair),
            })
        }
        Err(error) => Err(error),
    }
}

/// `sync_pack` (`SyncMode::Normal`) and `verify_pack` (`SyncMode::Verify`): ensures the
/// configured root exists (validated again and created if the player removed it), then runs
/// the engine with throttled progress.
pub(crate) fn run_sync(
    slot: &OperationSlot,
    config: &Path,
    sync_config: &SyncConfig,
    mode: SyncMode,
    forbidden: &ForbiddenRoots,
    progress: &dyn SyncProgress,
) -> BackendResult<SyncResult> {
    let guard = slot.begin()?;
    let configured = settings::install_root(config)?.ok_or_else(|| {
        BackendError::Refused(
            ErrorCode::NoInstallRoot,
            "Choose an install folder before installing the modpack".to_owned(),
        )
    })?;
    let root = root::ensure_root(&configured, forbidden)?;
    let mut sync_config = sync_config.clone();
    sync_config.mode = mode;
    let outcome = sync::sync(&root, &sync_config, progress, guard.cancel_flag())?;
    Ok(SyncResult {
        release: outcome.release,
        downloaded_bytes: outcome.downloaded_bytes,
        files: outcome.placed_files,
    })
}

/// `import_workshop`: requires a detected Workshop item and a configured root without
/// installed state. See [`import`].
pub(crate) fn run_import(
    slot: &OperationSlot,
    config: &Path,
    workshop: Option<&Path>,
    forbidden: &ForbiddenRoots,
    report: &dyn Fn(progress::ProgressEvent),
) -> BackendResult<ImportResult> {
    let guard = slot.begin()?;
    let workshop = workshop.ok_or_else(|| {
        BackendError::Refused(
            ErrorCode::NoWorkshop,
            "No Steam Workshop copy of the modpack was found".to_owned(),
        )
    })?;
    let configured = settings::install_root(config)?.ok_or_else(|| {
        BackendError::Refused(
            ErrorCode::NoInstallRoot,
            "Choose an install folder before importing".to_owned(),
        )
    })?;
    let root = root::ensure_root(&configured, forbidden)?;
    match import::import_workshop(config, workshop, &root, report, guard.cancel_flag()) {
        Err(BackendError::Cancelled) => Err(BackendError::Refused(
            ErrorCode::Cancelled,
            import::IMPORT_CANCELLED.to_owned(),
        )),
        other => other,
    }
}

/// `prepare_self_update` (Task 6 review I-1): the native refusal the frontend asks for
/// immediately before the launcher self-update's `install()`, which exits the process at
/// once. The UI's own guard is lost on a webview reload, so this re-checks the native state:
///
/// - a pack operation running in this launcher (the [`OperationSlot`]): `E_BUSY`;
/// - the maintenance locks, in the usual order (detected Steam Workshop copy, then the
///   configured install root): held by a sync, verify, import, Apply, maintenance command or
///   a Play session lease (in this or another launcher) gives `E_BUSY`, worded
///   [`SELF_UPDATE_DURING_PLAY`] when this launcher's own Play session holds the install
///   root; acquiring either refuses with `E_GAME_RUNNING` while Project Zomboid runs;
/// - corrupt preferences (`InvalidSettings`) never block the update: the default install
///   root is probed instead of the configured one;
/// - with no lock to take (no configured root on disk, no usable Workshop copy), Project
///   Zomboid running still refuses with `E_GAME_RUNNING`.
///
/// Everything is released before returning, so the probe never blocks the install itself.
/// A missing install root is not created (only an existing one gets its lock file, as with
/// any other command). A Workshop copy behind a link is skipped: Apply and import refuse it,
/// so no launcher operation can hold its lock.
pub(crate) fn prepare_self_update(
    slot: &OperationSlot,
    config: &Path,
    default_root: &Path,
    workshop: Option<&Path>,
) -> BackendResult<()> {
    let _guard = slot.begin()?;
    // Corrupt preferences must not block a launcher update (the update may be the fix): probe
    // the default install root instead, the same fallback cleanup uses. A busy settings lock
    // or an I/O error is still reported.
    let configured = match settings::install_root(config) {
        Ok(configured) => configured,
        Err(BackendError::InvalidSettings(_)) => Some(default_root.to_path_buf()),
        Err(error) => return Err(error),
    };
    let install_root = configured
        .as_deref()
        .filter(|root| fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir()))
        .map(canonical_directory)
        .transpose()?;
    let workshop = match workshop {
        Some(workshop)
            if fs::symlink_metadata(workshop).is_ok()
                && walk_reparse_chain(workshop, reject_reparse).is_ok() =>
        {
            let workshop = canonical_directory(workshop)?;
            let same_as_root = install_root.as_ref().is_some_and(|root| {
                identities_match(&workshop.to_string_lossy(), &root.to_string_lossy())
            });
            (!same_as_root).then_some(workshop)
        }
        _ => None,
    };
    let workshop_lock = workshop
        .as_deref()
        .map(MaintenanceLock::acquire)
        .transpose()?;
    let install_lock = match install_root.as_deref().map(MaintenanceLock::acquire) {
        Some(Err(BackendError::MaintenanceBusy))
            if install_root
                .as_deref()
                .is_some_and(crate::launch::play_session_holds) =>
        {
            return Err(BackendError::Refused(
                ErrorCode::Busy,
                SELF_UPDATE_DURING_PLAY.to_owned(),
            ))
        }
        other => other.transpose()?,
    };
    if workshop_lock.is_none() && install_lock.is_none() {
        crate::lock::ensure_project_zomboid_not_running()?;
    }
    Ok(())
}

/// `prepare_self_update` while this launcher's own Play session holds the install root's lock.
pub(crate) const SELF_UPDATE_DURING_PLAY: &str = "A game session started by this launcher is still active. Close Project Zomboid (if the game never started, wait until the launcher stops waiting for it, or restart the launcher), then update the launcher.";

/// Review N-2: the Steam Workshop copy is reached through a symbolic link or junction (a
/// Steam library behind a link), so its optimization state cannot be checked safely.
pub(crate) fn workshop_linked_message(workshop: &Path) -> String {
    format!(
        "The Steam Workshop copy of the modpack ({}) is in a Steam library reached through a linked folder (a symbolic link or junction), so the launcher cannot check it for optimizations still applied to the game folder. To continue, add that Steam library in Steam under its real folder instead of the link, or, if you no longer need the Workshop copy, unsubscribe from the 13th Pandemic Workshop item in Steam (Steam then removes that copy, which deletes the saves and settings kept in its Zomboid folder, so import or back them up first); then try again.",
        display_path(workshop)
    )
}

/// Review N-2: an interrupted Delete Everything from launcher v0.4.x on the Workshop copy,
/// which this launcher no longer runs there.
pub(crate) fn workshop_delete_marker_message(marker: &Path) -> String {
    format!(
        "The Steam Workshop copy of the modpack has an unfinished Delete Everything from launcher v0.4. This launcher no longer runs Delete Everything on the Workshop copy. Finish it with launcher v0.4.x (Settings, Delete Everything), or delete the marker file {} (optimizations still applied from that copy are then reported so you can restore them); then try again.",
        display_path(marker)
    )
}

/// A v0.4 Delete Everything marker on the Workshop copy that cannot be read (damaged or
/// truncated): the recovery hint names the file to delete.
pub(crate) fn workshop_delete_marker_damaged_message(marker: &Path) -> String {
    format!(
        "The Steam Workshop copy of the modpack has a damaged Delete Everything marker from launcher v0.4 ({}). This launcher no longer runs Delete Everything on the Workshop copy. Finish it with launcher v0.4.x (Settings, Delete Everything), or delete that marker file (optimizations still applied from that copy are then reported so you can restore them); then try again.",
        display_path(marker)
    )
}

/// Refuses a Workshop copy reached through a link with [`workshop_linked_message`].
pub(crate) fn ensure_workshop_not_linked(workshop: &Path) -> BackendResult<()> {
    match walk_reparse_chain(workshop, reject_reparse) {
        Err(BackendError::InvalidPath(_)) => Err(BackendError::Refused(
            ErrorCode::WorkshopLinked,
            workshop_linked_message(workshop),
        )),
        other => other,
    }
}

/// The interrupted-Delete-Everything guard for the Workshop copy (held `lock`), worded for
/// it with [`workshop_delete_marker_message`].
pub(crate) fn ensure_no_workshop_delete_marker(lock: &MaintenanceLock) -> BackendResult<()> {
    let marker = lock.pack().launcher_root().join(DELETE_EVERYTHING_MARKER);
    let state = match load_or_recover_delete_everything_state(lock.pack()) {
        Err(BackendError::InvalidManifest(_)) => {
            return Err(BackendError::Refused(
                ErrorCode::WorkshopDeleteInterrupted,
                workshop_delete_marker_damaged_message(&marker),
            ))
        }
        other => other?,
    };
    if state.is_some() {
        Err(BackendError::Refused(
            ErrorCode::WorkshopDeleteInterrupted,
            workshop_delete_marker_message(&marker),
        ))
    } else {
        Ok(())
    }
}

/// Migration safety across roots (review I-2): while the detected Steam Workshop copy still
/// owns applied, pending or half-cleaned optimization state (or an interrupted Delete
/// Everything), new optimization state must not be created on the install root, or two
/// manifests would own the same Game files and the new backups would hold optimized bytes.
///
/// Returns the Workshop copy's maintenance lock, to be held while the caller acts on
/// `install_root` (lock order: Workshop copy, then install root, as in the import). `None`
/// when there is no Workshop copy or it is the install root itself. A Workshop copy behind
/// a link or with a v0.4 Delete Everything marker is refused with a Workshop-specific
/// message (review N-2).
pub(crate) fn ensure_workshop_unoptimized(
    workshop: Option<&Path>,
    install_root: &Path,
    refusal: &str,
) -> BackendResult<Option<MaintenanceLock>> {
    let Some(workshop) = workshop else {
        return Ok(None);
    };
    // Gone since detection (unsubscribed): nothing left to protect.
    if std::fs::symlink_metadata(workshop).is_err() {
        return Ok(None);
    }
    ensure_workshop_not_linked(workshop)?;
    let workshop = canonical_directory(workshop)?;
    let install_root = canonical_directory(install_root)?;
    if identities_match(&workshop.to_string_lossy(), &install_root.to_string_lossy()) {
        return Ok(None);
    }
    let lock = MaintenanceLock::acquire(&workshop)?;
    ensure_no_workshop_delete_marker(&lock)?;
    if optimization::recover_and_check_applied_locked(&lock)? {
        return Err(BackendError::Refused(
            ErrorCode::WorkshopOptimized,
            refusal.to_owned(),
        ));
    }
    Ok(Some(lock))
}
