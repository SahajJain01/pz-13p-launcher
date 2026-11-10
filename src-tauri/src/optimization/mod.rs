mod integrity;
mod inventory;
mod model;
mod ownership;
mod store;
mod transaction;

use std::path::{Path, PathBuf};

use crate::{
    error::{BackendError, BackendResult},
    paths::{canonical_directory, identities_match, root_identity, roots_overlap, PackRoot},
};

use crate::lock::{ensure_no_interrupted_delete_locked, MaintenanceLock};

#[cfg(test)]
use crate::lock::acquire_maintenance_lock;
pub(crate) use model::StatusKind;
pub(crate) use model::{ApplyResult, OptimizationStatus, RestoreResult};
use model::{ArchiveIdentity, EntryState, Manifest, ManifestEntry, MANIFEST_VERSION};

pub(crate) struct RestorePlan {
    pack: PackRoot,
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
        &PackRoot::from_workshop(workshop).legacy_source_root(),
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
    let bundle = crate::archive::Bundle::open(maintenance.pack().root())?;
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
    result.source = maintenance.pack().archive_path().display().to_string();
    Ok(result)
}

fn apply_from_source_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
    source: &Path,
    archive: Option<ArchiveIdentity>,
) -> BackendResult<ApplyResult> {
    let pack = maintenance.pack();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(pack.root(), &destination)?;
    recover_pending(pack, &destination)?;
    let sources = inventory::inventory(source)?;
    let destination_identity = root_identity(&destination)?;

    if let Some(manifest) = store::read_manifest(pack)? {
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

    store::remove_pending_state(pack)?;
    let entries = prepare_all(pack, &destination, &sources)?;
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
    if let Err(error) = store::write_pending(pack, &manifest) {
        let cleanup = store::remove_pending_state(pack);
        return combine_cleanup_error(error, cleanup);
    }

    for source_file in &sources {
        if let Err(error) = transaction::install(source, &destination, source_file) {
            return rollback_pending_failure(pack, &destination, &manifest.entries, error);
        }
    }
    if let Err(error) = store::commit_pending(pack) {
        return rollback_pending_failure(pack, &destination, &manifest.entries, error);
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

/// Whether a committed, pending or half-cleaned optimization exists. Not a pure read: it
/// first repairs interrupted manifest/owner publication (NS-9, see `store::repair_publication`).
pub(crate) fn recover_and_check_applied_locked(
    maintenance: &MaintenanceLock,
) -> BackendResult<bool> {
    Ok(store::recover_active_state(maintenance.pack())?.has_state())
}

/// Whether a pending (uncommitted) Apply needs rollback. Repairs publication like
/// [`recover_and_check_applied_locked`].
pub(crate) fn recover_and_check_pending_locked(
    maintenance: &MaintenanceLock,
) -> BackendResult<bool> {
    Ok(store::recover_active_state(maintenance.pack())?.has_pending())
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
    ensure_roots_disjoint(maintenance.pack().root(), &destination)?;
    recover_pending(maintenance.pack(), &destination)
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
    let pack = maintenance.pack();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(pack.root(), &destination)?;
    recover_pending(pack, &destination)?;
    let Some(manifest) = store::read_manifest(pack)? else {
        return Ok(not_applied_status());
    };
    validate_destination(&manifest, &root_identity(&destination)?)?;
    let source = pack.legacy_source_root();
    let source_matches = match inventory::inventory(&source) {
        Ok(sources) => inventory::source_matches(&manifest, &sources),
        Err(BackendError::NotFound(_)) => false,
        Err(error) => return Err(error),
    };
    applied_status(manifest, &destination, source_matches, Vec::new())
}

pub(crate) fn archive_status_locked(
    maintenance: &MaintenanceLock,
    destination: &Path,
    allocation: Option<u32>,
) -> BackendResult<OptimizationStatus> {
    ensure_no_interrupted_delete_locked(maintenance)?;
    let pack = maintenance.pack();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(pack.root(), &destination)?;
    recover_pending(pack, &destination)?;
    let bundle = match crate::archive::Bundle::open(pack.root()) {
        Ok(bundle) => Some(bundle),
        Err(BackendError::NotFound(_)) => None,
        Err(error) => return Err(error),
    };
    let available_allocations = bundle
        .as_ref()
        .map(|bundle| bundle.allocations())
        .unwrap_or_default();
    let Some(manifest) = store::read_manifest(pack)? else {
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
    applied_status(manifest, &destination, matches, available_allocations)
}

/// The status of an existing manifest, shared by production (archive) status and the
/// directory-source test double so both map states identically (TG-1). The destination is
/// hashed only when the source still matches.
fn applied_status(
    manifest: Manifest,
    destination: &Path,
    source_matches: bool,
    available_allocations: Vec<u32>,
) -> BackendResult<OptimizationStatus> {
    let state = if !source_matches {
        StatusKind::SourceChanged
    } else if inventory::destination_matches(&manifest, destination)? {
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
    let pack = maintenance.pack();
    let destination = canonical_directory(destination)?;
    ensure_roots_disjoint(pack.root(), &destination)?;
    if store::resume_cleanup(pack)? {
        return Ok(RestorePlan {
            pack: pack.clone(),
            destination,
            manifest: None,
            recovered: 0,
        });
    }
    let recovered = recover_pending(pack, &destination)?;
    let manifest = store::read_manifest(pack)?;
    if let Some(manifest) = &manifest {
        validate_destination(manifest, &root_identity(&destination)?)?;
        transaction::preflight_rollback(pack, &destination, &manifest.entries)?;
    }
    Ok(RestorePlan {
        pack: pack.clone(),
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
        &plan.pack.root().to_string_lossy(),
        &maintenance.pack().root().to_string_lossy(),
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
    transaction::rollback(&plan.pack, &plan.destination, &manifest.entries)?;
    let files = manifest.entries.len() as u64;
    store::finalize_manifest_state(&plan.pack)?;
    Ok(RestoreResult {
        restored: true,
        files: files + plan.recovered,
    })
}

fn recover_pending(pack: &PackRoot, destination: &Path) -> BackendResult<u64> {
    if store::resume_cleanup(pack)? {
        return Ok(0);
    }
    store::repair_publication(pack)?;
    let Some(manifest) = store::read_pending(pack)? else {
        return Ok(0);
    };
    if store::read_manifest(pack)?.is_some() {
        return Err(BackendError::InvalidManifest(
            "committed and pending manifests cannot coexist".to_owned(),
        ));
    }
    validate_destination(&manifest, &root_identity(destination)?)?;
    transaction::rollback(pack, destination, &manifest.entries)?;
    let files = manifest.entries.len() as u64;
    store::finalize_pending_state(pack)?;
    Ok(files)
}

fn prepare_all(
    pack: &PackRoot,
    destination: &Path,
    sources: &[model::SourceFile],
) -> BackendResult<Vec<ManifestEntry>> {
    let mut entries = Vec::with_capacity(sources.len());
    for source in sources {
        match transaction::prepare_entry(destination, pack, source) {
            Ok(entry) => entries.push(entry),
            Err(error) => {
                let cleanup = store::remove_pending_state(pack);
                return combine_cleanup_error(error, cleanup);
            }
        }
    }
    Ok(entries)
}

fn rollback_pending_failure<T>(
    pack: &PackRoot,
    destination: &Path,
    entries: &[ManifestEntry],
    error: BackendError,
) -> BackendResult<T> {
    match transaction::rollback(pack, destination, entries) {
        Ok(()) => combine_cleanup_error(error, store::finalize_pending_state(pack)),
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
fn ensure_roots_disjoint(pack_root: &Path, destination: &Path) -> BackendResult<()> {
    if roots_overlap(pack_root, destination) {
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
