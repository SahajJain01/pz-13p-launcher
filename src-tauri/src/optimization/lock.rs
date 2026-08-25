use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
};

use crate::{
    error::{BackendError, BackendResult},
    paths::{canonical_directory, ensure_existing_components_safe, launcher_root, reject_reparse},
};
use sysinfo::System;

const LOCK_FILE: &str = "maintenance.lock";

/// Holds the per-Workshop OS lock until dropped; the OS also releases it on process termination.
pub(crate) struct MaintenanceLock {
    _file: File,
    workshop: PathBuf,
}

impl MaintenanceLock {
    pub(crate) fn acquire(workshop: &Path) -> BackendResult<Self> {
        let workshop = canonical_directory(workshop)?;
        let launcher = launcher_root(&workshop);
        ensure_existing_components_safe(&workshop, &launcher)?;
        fs::create_dir_all(&launcher)
            .map_err(|error| BackendError::io("create launcher directory", &launcher, error))?;
        ensure_existing_components_safe(&workshop, &launcher)?;

        let path = launcher.join(LOCK_FILE);
        ensure_existing_components_safe(&workshop, &path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| BackendError::io("open maintenance lock", &path, error))?;
        reject_reparse(&path)?;
        match file.try_lock() {
            Ok(()) => {
                ensure_project_zomboid_not_running()?;
                Ok(Self {
                    _file: file,
                    workshop,
                })
            }
            Err(TryLockError::WouldBlock) => Err(BackendError::MaintenanceBusy),
            Err(TryLockError::Error(error)) => {
                Err(BackendError::io("lock maintenance state", &path, error))
            }
        }
    }

    pub(crate) fn workshop(&self) -> &Path {
        &self.workshop
    }
}

fn ensure_project_zomboid_not_running() -> BackendResult<()> {
    let mut system = System::new_all();
    system.refresh_processes();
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
        Err(BackendError::MaintenanceBusy)
    } else {
        Ok(())
    }
}
