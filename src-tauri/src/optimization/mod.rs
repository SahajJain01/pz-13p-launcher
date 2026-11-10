mod integrity;
mod inventory;
mod lock;
mod model;
mod ownership;
mod store;
mod transaction;

use std::path::{Path, PathBuf};

use crate::{
    cleanup,
    error::{BackendError, BackendResult},
    paths::{canonical_directory, identities_match, root_identity, roots_overlap},
};

#[cfg(test)]
use crate::paths::optimization_source_root;

#[cfg(test)]
pub(crate) use lock::ensure_process_names_allow_maintenance;
pub(crate) use lock::{process_snapshot, MaintenanceLock};
pub(crate) use model::StatusKind;
pub(crate) use model::{ApplyResult, OptimizationStatus, RestoreResult};
use model::{ArchiveIdentity, EntryState, Manifest, ManifestEntry, MANIFEST_VERSION};

pub(crate) struct RestorePlan {
    workshop: PathBuf,
    destination: PathBuf,
    manifest: Option<Manifest>,
    recovered: u64,
}

#[cfg(test)]
pub(crate) fn apply_to_root(workshop: &Path, destination: &Path) -> BackendResult<ApplyResult> {
    let maintenance = acquire_maintenance_lock(workshop)?;
    ensure_no_interrupted_delete_locked(&maintenance)?;
    apply_from_source_locked(
        &maintenance,
        destination,
        &optimization_source_root(workshop),
        None,
    )
}

pub(crate) fn apply_archive_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
    allocation: Option<u32>,
) -> BackendResult<ApplyResult> {
    ensure_no_interrupted_delete_locked(maintenance)?;
    let allocation = allocation.ok_or_else(|| {
        BackendError::InvalidSettings("Choose a RAM allocation before Apply Optimization".into())
    })?;
    let bundle = crate::archive::Bundle::open(maintenance.workshop())?;
    let staged = bundle.stage(allocation)?;
    let mut result = apply_from_source_locked(
        maintenance,
        destination,
        staged.path(),
        Some(ArchiveIdentity {
            sha256: bundle.sha256,
            allocation_gb: allocation,
        }),
    )?;
    result.source = crate::archive::source_path(maintenance.workshop())
        .display()
        .to_string();
    Ok(result)
}

fn apply_from_source_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
    source: &Path,
    archive: Option<ArchiveIdentity>,
) -> BackendResult<ApplyResult> {
    let workshop = maintenance.workshop();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(workshop, &destination)?;
    recover_pending(workshop, &destination)?;
    let sources = inventory::inventory(source)?;
    let destination_identity = root_identity(&destination)?;

    if let Some(manifest) = store::read_manifest(workshop)? {
        validate_destination(&manifest, &destination_identity)?;
        if manifest.archive != archive || !inventory::source_matches(&manifest, &sources) {
            return Err(BackendError::SourceChanged);
        }
        if !inventory::destination_matches(&manifest, &destination)? {
            return Err(BackendError::DestinationChanged);
        }
        return Ok(ApplyResult {
            already: true,
            applied: false,
            copied: None,
            replaced: None,
            source: source.to_string_lossy().to_string(),
            dest: destination.to_string_lossy().to_string(),
        });
    }

    store::remove_pending_state(workshop)?;
    let entries = prepare_all(workshop, &destination, &sources)?;
    let copied = entries
        .iter()
        .filter(|entry| matches!(entry.state, EntryState::Created))
        .count() as u64;
    let replaced = entries.len() as u64 - copied;
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        destination_root: destination_identity,
        entries,
        archive,
    };
    if let Err(error) = store::write_pending(workshop, &manifest) {
        let cleanup = store::remove_pending_state(workshop);
        return combine_cleanup_error(error, cleanup);
    }

    for source_file in &sources {
        if let Err(error) = transaction::install(source, &destination, source_file) {
            return rollback_pending_failure(workshop, &destination, &manifest.entries, error);
        }
    }
    if let Err(error) = store::commit_pending(workshop) {
        return rollback_pending_failure(workshop, &destination, &manifest.entries, error);
    }

    Ok(ApplyResult {
        already: false,
        applied: true,
        copied: Some(copied),
        replaced: Some(replaced),
        source: source.to_string_lossy().to_string(),
        dest: destination.to_string_lossy().to_string(),
    })
}

pub(crate) fn acquire_maintenance_lock(workshop: &Path) -> BackendResult<MaintenanceLock> {
    MaintenanceLock::acquire(workshop)
}

pub(crate) fn ensure_no_interrupted_delete_locked(
    maintenance: &MaintenanceLock,
) -> BackendResult<()> {
    if cleanup::read_delete_everything_state(maintenance.workshop())?.is_some() {
        Err(BackendError::InvalidManifest(
            "Delete Everything was interrupted; retry Delete Everything to finish recovery"
                .to_owned(),
        ))
    } else {
        Ok(())
    }
}

pub(crate) fn has_applied_state_locked(maintenance: &MaintenanceLock) -> BackendResult<bool> {
    store::has_state(maintenance.workshop())
}

pub(crate) fn has_pending_state_locked(maintenance: &MaintenanceLock) -> BackendResult<bool> {
    store::has_pending(maintenance.workshop())
}

#[cfg(test)]
pub(crate) fn recover_pending_at_root(workshop: &Path, destination: &Path) -> BackendResult<u64> {
    let maintenance = acquire_maintenance_lock(workshop)?;
    recover_pending_at_root_locked(&maintenance, destination)
}

pub(crate) fn recover_pending_at_root_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
) -> BackendResult<u64> {
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(maintenance.workshop(), &destination)?;
    recover_pending(maintenance.workshop(), &destination)
}

#[cfg(test)]
pub(crate) fn optimization_status_at_root(
    workshop: &Path,
    destination: &Path,
) -> BackendResult<OptimizationStatus> {
    let maintenance = acquire_maintenance_lock(workshop)?;
    optimization_status_at_root_locked(&maintenance, destination)
}

#[cfg(test)]
pub(crate) fn optimization_status_at_root_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
) -> BackendResult<OptimizationStatus> {
    let workshop = maintenance.workshop();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(workshop, &destination)?;
    recover_pending(workshop, &destination)?;
    let Some(manifest) = store::read_manifest(workshop)? else {
        return Ok(not_applied_status());
    };
    validate_destination(&manifest, &root_identity(&destination)?)?;
    let source = optimization_source_root(workshop);
    let state = match inventory::inventory(&source) {
        Ok(sources) if inventory::source_matches(&manifest, &sources) => {
            if inventory::destination_matches(&manifest, &destination)? {
                StatusKind::Applied
            } else {
                StatusKind::DestinationChanged
            }
        }
        Ok(_) | Err(BackendError::NotFound(_)) => StatusKind::SourceChanged,
        Err(error) => return Err(error),
    };
    Ok(OptimizationStatus {
        state,
        files: manifest.entries.len() as u64,
        destination_root: Some(manifest.destination_root),
        available_allocations: Vec::new(),
    })
}

pub(crate) fn archive_status_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
    allocation: Option<u32>,
) -> BackendResult<OptimizationStatus> {
    ensure_no_interrupted_delete_locked(maintenance)?;
    let workshop = maintenance.workshop();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(workshop, &destination)?;
    recover_pending(workshop, &destination)?;
    let bundle = match crate::archive::Bundle::open(workshop) {
        Ok(bundle) => Some(bundle),
        Err(BackendError::NotFound(_)) => None,
        Err(error) => return Err(error),
    };
    let available_allocations = bundle
        .as_ref()
        .map(|bundle| bundle.allocations())
        .unwrap_or_default();
    let Some(manifest) = store::read_manifest(workshop)? else {
        return Ok(OptimizationStatus {
            available_allocations,
            ..not_applied_status()
        });
    };
    validate_destination(&manifest, &root_identity(&destination)?)?;
    let matches = bundle
        .as_ref()
        .zip(manifest.archive.as_ref())
        .is_some_and(|(bundle, saved)| {
            bundle.sha256 == saved.sha256
                && Some(saved.allocation_gb) == allocation
                && available_allocations.contains(&saved.allocation_gb)
        });
    let state = if !matches {
        StatusKind::SourceChanged
    } else if inventory::destination_matches(&manifest, &destination)? {
        StatusKind::Applied
    } else {
        StatusKind::DestinationChanged
    };
    Ok(OptimizationStatus {
        state,
        files: manifest.entries.len() as u64,
        destination_root: Some(manifest.destination_root),
        available_allocations,
    })
}

#[cfg(test)]
pub(crate) fn restore_to_root(workshop: &Path, destination: &Path) -> BackendResult<RestoreResult> {
    let maintenance = acquire_maintenance_lock(workshop)?;
    let plan = prepare_restore_at_root_locked(&maintenance, destination)?;
    execute_restore_plan_locked(&maintenance, plan)
}

pub(crate) fn prepare_restore_at_root_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
) -> BackendResult<RestorePlan> {
    let workshop = maintenance.workshop();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(workshop, &destination)?;
    if store::resume_cleanup(workshop)? {
        return Ok(RestorePlan {
            workshop: workshop.to_path_buf(),
            destination,
            manifest: None,
            recovered: 0,
        });
    }
    let recovered = recover_pending(workshop, &destination)?;
    let manifest = store::read_manifest(workshop)?;
    if let Some(manifest) = &manifest {
        validate_destination(manifest, &root_identity(&destination)?)?;
        transaction::preflight_rollback(workshop, &destination, &manifest.entries)?;
    }
    Ok(RestorePlan {
        workshop: workshop.to_path_buf(),
        destination,
        manifest,
        recovered,
    })
}

pub(crate) fn execute_restore_plan_locked(
    maintenance: &MaintenanceLock,
    plan: RestorePlan,
) -> BackendResult<RestoreResult> {
    if !identities_match(
        &plan.workshop.to_string_lossy(),
        &maintenance.workshop().to_string_lossy(),
    ) {
        return Err(BackendError::InvalidPath(
            "restore plan does not belong to the held maintenance lock".to_owned(),
        ));
    }
    let Some(manifest) = plan.manifest else {
        return Ok(RestoreResult {
            restored: plan.recovered > 0,
            files: plan.recovered,
        });
    };
    transaction::rollback(&plan.workshop, &plan.destination, &manifest.entries)?;
    let files = manifest.entries.len() as u64;
    store::finalize_manifest_state(&plan.workshop)?;
    Ok(RestoreResult {
        restored: true,
        files: files + plan.recovered,
    })
}

fn recover_pending(workshop: &Path, destination: &Path) -> BackendResult<u64> {
    if store::resume_cleanup(workshop)? {
        return Ok(0);
    }
    store::repair_publication(workshop)?;
    let Some(manifest) = store::read_pending(workshop)? else {
        return Ok(0);
    };
    if store::read_manifest(workshop)?.is_some() {
        return Err(BackendError::InvalidManifest(
            "committed and pending manifests cannot coexist".to_owned(),
        ));
    }
    validate_destination(&manifest, &root_identity(destination)?)?;
    transaction::rollback(workshop, destination, &manifest.entries)?;
    let files = manifest.entries.len() as u64;
    store::finalize_pending_state(workshop)?;
    Ok(files)
}

fn prepare_all(
    workshop: &Path,
    destination: &Path,
    sources: &[model::SourceFile],
) -> BackendResult<Vec<ManifestEntry>> {
    let mut entries = Vec::with_capacity(sources.len());
    for source in sources {
        match transaction::prepare_entry(destination, workshop, source) {
            Ok(entry) => entries.push(entry),
            Err(error) => {
                let cleanup = store::remove_pending_state(workshop);
                return combine_cleanup_error(error, cleanup);
            }
        }
    }
    Ok(entries)
}

fn rollback_pending_failure<T>(
    workshop: &Path,
    destination: &Path,
    entries: &[ManifestEntry],
    error: BackendError,
) -> BackendResult<T> {
    match transaction::rollback(workshop, destination, entries) {
        Ok(()) => combine_cleanup_error(error, store::finalize_pending_state(workshop)),
        Err(rollback_error) => Err(BackendError::InvalidManifest(format!(
            "{error}; rollback also failed: {rollback_error}"
        ))),
    }
}

fn combine_cleanup_error<T>(error: BackendError, cleanup: BackendResult<()>) -> BackendResult<T> {
    match cleanup {
        Ok(()) => Err(error),
        Err(cleanup_error) => Err(BackendError::InvalidManifest(format!(
            "{error}; state cleanup also failed: {cleanup_error}"
        ))),
    }
}

/// Apply, restore, pending recovery and status all refuse a Game root that contains or is
/// contained by the Workshop root, so Apply can never overwrite launcher state (NS-10/AR-5).
/// Both inputs must already be canonical.
fn ensure_roots_disjoint(workshop: &Path, destination: &Path) -> BackendResult<()> {
    if roots_overlap(workshop, destination) {
        Err(BackendError::InvalidPath(
            "Game and Workshop roots must not overlap".into(),
        ))
    } else {
        Ok(())
    }
}

fn validate_destination(manifest: &Manifest, identity: &str) -> BackendResult<()> {
    if identities_match(&manifest.destination_root, identity) {
        Ok(())
    } else {
        Err(BackendError::RootMismatch)
    }
}

const fn not_applied_status() -> OptimizationStatus {
    OptimizationStatus {
        state: StatusKind::NotApplied,
        files: 0,
        destination_root: None,
        available_allocations: Vec::new(),
    }
}
