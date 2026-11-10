//! The Delete Everything phase marker (`Launcher/delete-everything.json` and its `.tmp`).
//!
//! It is maintenance-lock state, not Data-cleanup state: Apply, status, settings writes, Play
//! and Delete Data all refuse to proceed while it exists (see
//! [`super::ensure_no_interrupted_delete_locked`]). Living beside the lock keeps the
//! optimization engine independent of the cleanup and maintenance modules (AR-2).
use std::{fs, io::Write, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    error::{BackendError, BackendResult},
    paths::{ensure_existing_components_safe, launcher_root},
};

const DELETE_EVERYTHING_STATE_FILE: &str = "delete-everything.json";
const DELETE_EVERYTHING_STATE_TEMP: &str = "delete-everything.tmp";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DeleteEverythingPhase {
    ClearingData,
    DataCleared,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct DeleteEverythingState {
    version: u32,
    pub(crate) destination_root: Option<String>,
    pub(crate) phase: DeleteEverythingPhase,
    removed: Option<u64>,
}

impl DeleteEverythingState {
    pub(crate) fn clearing(destination_root: Option<String>, planned_removed: u64) -> Self {
        Self {
            version: 1,
            destination_root,
            phase: DeleteEverythingPhase::ClearingData,
            removed: Some(planned_removed),
        }
    }

    pub(crate) fn cleared(&self) -> Self {
        Self {
            version: self.version,
            destination_root: self.destination_root.clone(),
            phase: DeleteEverythingPhase::DataCleared,
            removed: self.removed,
        }
    }

    /// The Data entry count planned before clearing started (NS-17).
    ///
    /// Delete Everything reports this planned count on purpose, not the count the clear
    /// actually removed, so a retried run reports the same number as the interrupted one.
    /// `validate` guarantees the value is present on every loaded or written state.
    pub(crate) fn removed(&self) -> u64 {
        self.removed.unwrap_or_default()
    }

    fn validate(&self) -> BackendResult<()> {
        if self.version != 1 || self.removed.is_none() {
            return Err(BackendError::InvalidManifest(
                "invalid Delete Everything recovery state".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Loads the committed marker, first finishing or discarding an interrupted `.tmp`
/// publication. Despite being a "load", it can rename or delete marker files (NS-9).
pub(crate) fn load_or_recover_delete_everything_state(
    workshop: &Path,
) -> BackendResult<Option<DeleteEverythingState>> {
    let path = launcher_root(workshop).join(DELETE_EVERYTHING_STATE_FILE);
    let temporary = launcher_root(workshop).join(DELETE_EVERYTHING_STATE_TEMP);
    if fs::symlink_metadata(&temporary).is_ok() {
        let state = match read_delete_everything_state_at(workshop, &temporary) {
            Ok(Some(state)) => state,
            Ok(None) => return read_delete_everything_state_at(workshop, &path),
            Err(BackendError::InvalidManifest(_)) => {
                remove_delete_state_file(
                    workshop,
                    &temporary,
                    "discard malformed temporary Delete Everything state",
                )?;
                return read_delete_everything_state_at(workshop, &path);
            }
            Err(error) => return Err(error),
        };
        if let Some(committed) = read_delete_everything_state_at(workshop, &path)? {
            let same_operation = state.destination_root == committed.destination_root
                && state.removed == committed.removed;
            let valid_transition = matches!(
                (&committed.phase, &state.phase),
                (
                    DeleteEverythingPhase::ClearingData,
                    DeleteEverythingPhase::DataCleared
                ) | (
                    DeleteEverythingPhase::ClearingData,
                    DeleteEverythingPhase::ClearingData
                ) | (
                    DeleteEverythingPhase::DataCleared,
                    DeleteEverythingPhase::DataCleared
                )
            );
            if !same_operation || !valid_transition {
                remove_delete_state_file(
                    workshop,
                    &temporary,
                    "discard inconsistent temporary Delete Everything state",
                )?;
                return Ok(Some(committed));
            }
        }
        remove_delete_state_file(workshop, &path, "replace Delete Everything state")?;
        ensure_existing_components_safe(workshop, &temporary)?;
        ensure_existing_components_safe(workshop, &path)?;
        fs::rename(&temporary, &path)
            .map_err(|error| BackendError::io("recover Delete Everything state", &path, error))?;
        return Ok(Some(state));
    }
    read_delete_everything_state_at(workshop, &path)
}

fn read_delete_everything_state_at(
    workshop: &Path,
    path: &Path,
) -> BackendResult<Option<DeleteEverythingState>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(BackendError::InvalidManifest(
                "Delete Everything recovery state is not a regular file".to_owned(),
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(BackendError::io("inspect", path, error)),
    }
    ensure_existing_components_safe(workshop, path)?;
    let bytes = fs::read(path).map_err(|error| BackendError::io("read", path, error))?;
    let state: DeleteEverythingState = serde_json::from_slice(&bytes)
        .map_err(|error| BackendError::InvalidManifest(error.to_string()))?;
    state.validate()?;
    Ok(Some(state))
}

pub(crate) fn write_delete_everything_state(
    workshop: &Path,
    state: &DeleteEverythingState,
) -> BackendResult<()> {
    state.validate()?;
    let launcher = launcher_root(workshop);
    ensure_existing_components_safe(workshop, &launcher)?;
    fs::create_dir_all(&launcher)
        .map_err(|error| BackendError::io("create launcher directory", &launcher, error))?;
    let temporary = launcher.join(DELETE_EVERYTHING_STATE_TEMP);
    let committed = launcher.join(DELETE_EVERYTHING_STATE_FILE);
    remove_delete_state_file(workshop, &temporary, "remove stale Delete Everything state")?;
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| BackendError::InvalidManifest(error.to_string()))?;
    ensure_existing_components_safe(workshop, &temporary)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| BackendError::io("create Delete Everything state", &temporary, error))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| BackendError::io("write Delete Everything state", &temporary, error))?;
    ensure_existing_components_safe(workshop, &temporary)?;
    ensure_existing_components_safe(workshop, &committed)?;
    if committed.exists() {
        remove_delete_state_file(workshop, &committed, "replace Delete Everything state")?;
    }
    fs::rename(&temporary, &committed)
        .map_err(|error| BackendError::io("commit Delete Everything state", &committed, error))
}

pub(crate) fn finish_delete_everything(workshop: &Path) -> BackendResult<()> {
    remove_delete_state_file(
        workshop,
        &launcher_root(workshop).join(DELETE_EVERYTHING_STATE_FILE),
        "finish Delete Everything recovery",
    )?;
    remove_delete_state_file(
        workshop,
        &launcher_root(workshop).join(DELETE_EVERYTHING_STATE_TEMP),
        "finish temporary Delete Everything recovery",
    )
}

fn remove_delete_state_file(
    workshop: &Path,
    path: &Path,
    operation: &'static str,
) -> BackendResult<()> {
    ensure_existing_components_safe(workshop, path)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            ensure_existing_components_safe(workshop, path)?;
            fs::remove_file(path).map_err(|error| BackendError::io(operation, path, error))
        }
        Ok(_) => Err(BackendError::InvalidManifest(format!(
            "{} is not a regular recovery-state file",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(BackendError::io("inspect", path, error)),
    }
}
