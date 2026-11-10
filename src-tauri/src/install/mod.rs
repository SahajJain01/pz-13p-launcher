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
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use serde::Serialize;

use crate::{
    error::{BackendError, BackendResult},
    settings,
    sync::{self, SyncConfig, SyncMode, SyncProgress},
};

pub(crate) use import::ImportResult;
use root::{display_path, ForbiddenRoots};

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
pub(crate) struct OperationSlot {
    running: AtomicBool,
    cancel: AtomicBool,
}

static SLOT: OperationSlot = OperationSlot::new();

/// Held while an operation runs; frees the slot on drop.
pub(crate) struct OperationGuard<'a>(&'a OperationSlot);

impl Drop for OperationGuard<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::SeqCst);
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
            running: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        }
    }

    pub(crate) fn begin(&self) -> BackendResult<OperationGuard<'_>> {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(BackendError::Refused(
                "A modpack install, update, verify or import is already running".to_owned(),
            ));
        }
        self.cancel.store(false, Ordering::SeqCst);
        Ok(OperationGuard(self))
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Requests cancellation of the running operation (no-op when idle).
    pub(crate) fn cancel(&self) {
        if self.is_running() {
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
        }),
        Err(BackendError::Network(_)) => {
            let installed = root::installed_summary(configured.as_deref())?;
            Ok(PackUpdate {
                channel_release: None,
                installed_release: installed_release_name(installed.as_ref()),
                up_to_date: false,
                offline: true,
                download_bytes: 0,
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
        BackendError::Refused("Choose an install folder before installing the modpack".to_owned())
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
        BackendError::Refused("No Steam Workshop copy of the modpack was found".to_owned())
    })?;
    let configured = settings::install_root(config)?.ok_or_else(|| {
        BackendError::Refused("Choose an install folder before importing".to_owned())
    })?;
    let root = root::ensure_root(&configured, forbidden)?;
    match import::import_workshop(config, workshop, &root, report, guard.cancel_flag()) {
        Err(BackendError::Cancelled) => {
            Err(BackendError::Refused(import::IMPORT_CANCELLED.to_owned()))
        }
        other => other,
    }
}
