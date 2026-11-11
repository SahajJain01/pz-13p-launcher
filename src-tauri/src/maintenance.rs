//! Delete Data, Delete Everything and full-restore orchestration (AR-1).
//!
//! `main.rs` only shows the native confirmation dialog and hands the resulting
//! [`Confirmed`] token to the `*_at_path` entry points here. Everything after confirmation —
//! root trust, the maintenance lock, pending recovery, the Delete Everything phase marker,
//! Data clearing and the Game-folder restore — lives in this module.
use std::path::{Path, PathBuf};

use crate::{
    cleanup::{self, CleanupMode, CleanupResult},
    error::{BackendError, BackendResult},
    lock::{self, DeleteEverythingPhase, DeleteEverythingState, MaintenanceLock},
    optimization::{self, RestoreResult},
    paths, roots, sync,
};

const GAME_ROOT_MISSING: &str = "Could not locate ProjectZomboid install directory";

/// Proof that the user approved a destructive action in the native dialog (AR-4).
///
/// Every destructive entry point requires one, and production code obtains it only from
/// [`confirm`] applied to `require_confirmation`'s native dialog answer in `main.rs`. That is
/// a convention enforced by review, not by the compiler: `confirm(bool)` is `pub(crate)`, so
/// any crate code could call `confirm(true)`. The token makes skipping the dialog explicit
/// and greppable (`confirm(` has exactly one production caller), not impossible. The gated
/// entry points are the three `*_at_path` commands and [`delete_data_resolving_game_root`].
///
/// Deliberately ungated: the lower-level primitives they compose. Those either need a
/// [`MaintenanceLock`] that only these entry points (and `play`'s session preparation, which
/// only performs the automatic pending-Apply rollback) acquire for IPC callers —
/// `delete_everything_locked_with_hook`, `optimization::recover_pending_at_root_locked`,
/// `optimization::prepare_restore_at_root_locked` / `execute_restore_plan_locked` — or take an
/// already-resolved Data root and are only reachable through them — `cleanup::clear_data_root`.
/// The `#[cfg(test)]` `*_at_root(s)` helpers bypass the dialog on temporary fixtures only.
pub(crate) struct Confirmed(());

impl Confirmed {
    #[cfg(test)]
    pub(crate) const fn for_test() -> Self {
        Self(())
    }
}

/// Turns the native dialog answer into a [`Confirmed`] token, or `Cancelled`.
pub(crate) fn confirm(answer: bool) -> BackendResult<Confirmed> {
    execute_if_confirmed(answer, || Ok(Confirmed(())))
}

pub(crate) fn execute_if_confirmed<T>(
    confirmed: bool,
    operation: impl FnOnce() -> BackendResult<T>,
) -> BackendResult<T> {
    if confirmed {
        operation()
    } else {
        Err(BackendError::Cancelled)
    }
}

pub(crate) fn restore_optimizations_at_path(
    _confirmed: &Confirmed,
    anchors: &roots::Anchors<'_>,
    workshop_path: &str,
) -> BackendResult<RestoreResult> {
    // The legacy Workshop copy is accepted too (migration step 1: undo its optimizations).
    let pack = roots::trusted_maintenance_root(anchors, workshop_path)?;
    let maintenance = lock::acquire_maintenance_lock(pack.root())?;
    lock::ensure_no_interrupted_delete_locked(&maintenance)?;
    if !optimization::recover_and_check_applied_locked(&maintenance)? {
        return Ok(RestoreResult {
            restored: false,
            files: 0,
        });
    }
    let game_root = roots::discovered_game_root()?;
    let plan = optimization::prepare_restore_at_root_locked(&maintenance, &game_root)?;
    optimization::execute_restore_plan_locked(&maintenance, plan)
}

pub(crate) fn delete_data_at_path(
    confirmed: &Confirmed,
    anchors: &roots::Anchors<'_>,
    workshop_path: &str,
) -> BackendResult<CleanupResult> {
    let pack = roots::trusted_cleanup_root(anchors, workshop_path)?;
    delete_data_resolving_game_root(confirmed, pack.root(), roots::game_root)
}

#[cfg(test)]
pub(crate) fn delete_data_at_root(workshop: &Path) -> BackendResult<CleanupResult> {
    delete_data_at_roots(workshop, None)
}

#[cfg(test)]
pub(crate) fn delete_data_at_roots(
    workshop: &Path,
    game_root: Option<&Path>,
) -> BackendResult<CleanupResult> {
    delete_data_resolving_game_root(&Confirmed::for_test(), workshop, || {
        game_root.map(Path::to_path_buf)
    })
}

/// Delete Data needs the Game root only to recover a pending optimization transaction, so
/// it is discovered lazily and a missing PZ install does not block clearing Data (NS-4).
/// It mutates Data, so it requires the same [`Confirmed`] proof as the commands.
pub(crate) fn delete_data_resolving_game_root(
    _confirmed: &Confirmed,
    workshop: &Path,
    resolve_game_root: impl FnOnce() -> Option<PathBuf>,
) -> BackendResult<CleanupResult> {
    let maintenance = lock::acquire_maintenance_lock(workshop)?;
    lock::ensure_no_interrupted_delete_locked(&maintenance)?;
    if optimization::recover_and_check_pending_locked(&maintenance)? {
        let destination = resolve_game_root().ok_or_else(|| {
            BackendError::NotFound(
                "Game root is required to recover pending optimizations before deleting Data"
                    .to_owned(),
            )
        })?;
        optimization::recover_pending_at_root_locked(&maintenance, &destination)?;
    }
    // The Data folder holds modpack files too: Play refuses until Verify files repairs them.
    // Recorded before anything is deleted, so a crash part-way still leaves the flag set.
    sync::mark_needs_repair_locked(maintenance.pack())?;
    cleanup::clear_data_root(
        &maintenance.pack().data_root(),
        CleanupMode::PreserveUserConfig,
    )
}

pub(crate) fn delete_everything_at_path(
    _confirmed: &Confirmed,
    anchors: &roots::Anchors<'_>,
    workshop_path: &str,
) -> BackendResult<CleanupResult> {
    // Never the Steam Workshop copy: its Data folder holds the saves the import carries over.
    let pack = roots::trusted_cleanup_root(anchors, workshop_path)?;
    let maintenance = lock::acquire_maintenance_lock(pack.root())?;
    delete_everything_locked_with_hook(&maintenance, roots::game_root, || Ok(()))
}

#[cfg(test)]
pub(crate) fn delete_everything_at_roots(
    workshop: &Path,
    game_root: Option<&Path>,
) -> BackendResult<CleanupResult> {
    let maintenance = lock::acquire_maintenance_lock(workshop)?;
    delete_everything_locked_with_hook(&maintenance, || game_root.map(Path::to_path_buf), || Ok(()))
}

#[cfg(test)]
pub(crate) fn delete_everything_at_roots_with_post_clear_failure(
    workshop: &Path,
    game_root: Option<&Path>,
) -> BackendResult<CleanupResult> {
    let maintenance = lock::acquire_maintenance_lock(workshop)?;
    delete_everything_locked_with_hook(
        &maintenance,
        || game_root.map(Path::to_path_buf),
        || {
            Err(BackendError::InvalidManifest(
                "injected post-clear restore failure".to_owned(),
            ))
        },
    )
}

/// Clears all Data contents, then undoes every manifest-owned Game-folder change.
///
/// The phase marker and optimization state are each loaded (and, where needed, recovered)
/// exactly once (NS-9). The Game root is resolved only when there is something to restore
/// or an interrupted run recorded one, so a missing PZ install does not block clearing Data.
fn delete_everything_locked_with_hook(
    maintenance: &MaintenanceLock,
    resolve_game_root: impl FnOnce() -> Option<PathBuf>,
    after_data_clear: impl FnOnce() -> BackendResult<()>,
) -> BackendResult<CleanupResult> {
    let existing_state = lock::load_or_recover_delete_everything_state(maintenance.pack())?;
    let applied = optimization::recover_and_check_applied_locked(maintenance)?;
    let interrupted_destination = existing_state
        .as_ref()
        .is_some_and(|state| state.destination_root.is_some());
    let game_root = if applied || interrupted_destination {
        Some(
            resolve_game_root()
                .ok_or_else(|| BackendError::NotFound(GAME_ROOT_MISSING.to_owned()))?,
        )
    } else {
        None
    };
    let restore_plan = match (&game_root, applied) {
        (Some(destination), true) => Some(optimization::prepare_restore_at_root_locked(
            maintenance,
            destination,
        )?),
        _ => None,
    };
    let destination_identity = game_root.as_deref().map(paths::root_identity).transpose()?;
    // Recorded before anything is deleted (crash-safe); see `delete_data_resolving_game_root`.
    // Also before the phase marker is written: a failure here (an unreadable install state
    // reads as already needing repair, so only I/O errors remain) must not leave a marker
    // that blocks every other command.
    sync::mark_needs_repair_locked(maintenance.pack())?;
    let state = match existing_state {
        Some(state) if state.destination_root == destination_identity => state,
        Some(_) => {
            return Err(BackendError::InvalidManifest(
                "Delete Everything recovery belongs to a different Game root".to_owned(),
            ))
        }
        None => {
            let planned_removed = cleanup::preflight_clear_data_root(
                &maintenance.pack().data_root(),
                CleanupMode::Everything,
            )?;
            let state = DeleteEverythingState::clearing(destination_identity, planned_removed);
            lock::write_delete_everything_state(maintenance.pack(), &state)?;
            state
        }
    };
    if matches!(state.phase, DeleteEverythingPhase::ClearingData) {
        cleanup::clear_data_root(&maintenance.pack().data_root(), CleanupMode::Everything)?;
        lock::write_delete_everything_state(maintenance.pack(), &state.cleared())?;
    }
    after_data_clear()?;
    if let Some(plan) = restore_plan {
        optimization::execute_restore_plan_locked(maintenance, plan)?;
    }
    lock::finish_delete_everything(maintenance.pack())?;
    Ok(CleanupResult {
        removed: state.removed(),
    })
}
