//! The per-root maintenance lock and the persistent state it guards.
//!
//! This is the bottom layer shared by `optimization`, `maintenance` and `launch`: it depends
//! only on `paths` and `error`, so no higher module needs to import another to check for an
//! interrupted Delete Everything (AR-2).
mod delete_marker;

pub(crate) use delete_marker::{
    finish_delete_everything, load_or_recover_delete_everything_state,
    write_delete_everything_state, DeleteEverythingPhase, DeleteEverythingState,
};

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::Path,
};

use crate::{
    error::{BackendError, BackendResult},
    paths::{
        canonical_directory, ensure_existing_components_safe, reject_open_handle_reparse,
        reject_reparse, set_open_reparse_point, PackRoot,
    },
};
use sysinfo::System;

pub(crate) const LOCK_FILE: &str = "maintenance.lock";

/// Holds the per-Workshop OS lock until dropped; the OS also releases it on process termination.
pub(crate) struct MaintenanceLock {
    _file: File,
    pack: PackRoot,
}

impl MaintenanceLock {
    pub(crate) fn acquire(workshop: &Path) -> BackendResult<Self> {
        let workshop = canonical_directory(workshop)?;
        let pack = PackRoot::from_workshop(&workshop);
        let launcher = pack.launcher_root();
        ensure_existing_components_safe(&workshop, &launcher)?;
        fs::create_dir_all(&launcher)
            .map_err(|error| BackendError::io("create launcher directory", &launcher, error))?;
        ensure_existing_components_safe(&workshop, &launcher)?;

        let path = launcher.join(LOCK_FILE);
        ensure_existing_components_safe(&workshop, &path)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        set_open_reparse_point(&mut options);
        let file = options
            .open(&path)
            .map_err(|error| BackendError::io("open maintenance lock", &path, error))?;
        reject_open_handle_reparse(&file, &path)?;
        reject_reparse(&path)?;
        match file.try_lock() {
            Ok(()) => {
                ensure_project_zomboid_not_running()?;
                Ok(Self { _file: file, pack })
            }
            Err(TryLockError::WouldBlock) => Err(BackendError::MaintenanceBusy),
            Err(TryLockError::Error(error)) => {
                Err(BackendError::io("lock maintenance state", &path, error))
            }
        }
    }

    /// The canonical pack root this lock guards; all maintenance paths derive from it.
    pub(crate) fn pack(&self) -> &PackRoot {
        &self.pack
    }
}

pub(crate) fn acquire_maintenance_lock(workshop: &Path) -> BackendResult<MaintenanceLock> {
    MaintenanceLock::acquire(workshop)
}

/// The single interrupted-Delete-Everything guard used by every maintenance entry point and by
/// Play. It may finish publishing a half-written marker (see
/// [`load_or_recover_delete_everything_state`]), so call it only while holding the lock.
pub(crate) fn ensure_no_interrupted_delete_locked(
    maintenance: &MaintenanceLock,
) -> BackendResult<()> {
    if load_or_recover_delete_everything_state(maintenance.pack())?.is_some() {
        Err(BackendError::InvalidManifest(
            "Delete Everything was interrupted; retry Delete Everything to finish recovery"
                .to_owned(),
        ))
    } else {
        Ok(())
    }
}

/// A process-table snapshot. Only processes are refreshed; `System::new_all()` would also
/// enumerate disks, networks and components on every maintenance call (NS-13).
pub(crate) fn process_snapshot() -> System {
    let mut system = System::new();
    system.refresh_processes();
    system
}

pub(crate) fn ensure_project_zomboid_not_running() -> BackendResult<()> {
    let system = process_snapshot();
    ensure_process_names_allow_maintenance(
        system.processes().values().map(|process| process.name()),
    )
}

pub(crate) fn ensure_process_names_allow_maintenance<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> BackendResult<()> {
    if names
        .into_iter()
        .any(|name| name.eq_ignore_ascii_case("ProjectZomboid64.exe"))
    {
        Err(BackendError::GameRunning)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::process_snapshot;

    #[test]
    fn process_snapshot_lists_the_current_process_by_name() {
        let system = process_snapshot();
        let current = sysinfo::get_current_pid().expect("current pid should be available");
        let process = system
            .process(current)
            .expect("current process should be in the snapshot");
        assert!(!process.name().is_empty());
    }
}
