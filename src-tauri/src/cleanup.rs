use std::{fs, io::Write, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    error::{BackendError, BackendResult},
    paths::{
        canonical_directory, ensure_existing_components_safe, launcher_root, reject_reparse,
        reject_reparse_tree,
    },
};

#[derive(Clone, Copy)]
pub(crate) enum CleanupMode {
    PreserveUserConfig,
    Everything,
}

#[derive(Debug, Serialize)]
pub(crate) struct CleanupResult {
    pub(crate) removed: u64,
}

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
    pub(crate) removed: Option<u64>,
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

    fn validate(&self) -> BackendResult<()> {
        if self.version != 1 || self.removed.is_none() {
            return Err(BackendError::InvalidManifest(
                "invalid Delete Everything recovery state".to_owned(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn read_delete_everything_state(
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

pub(crate) fn clear_data_root(data_root: &Path, mode: CleanupMode) -> BackendResult<CleanupResult> {
    match fs::symlink_metadata(data_root) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CleanupResult { removed: 0 });
        }
        Err(error) => return Err(BackendError::io("inspect data directory", data_root, error)),
    }
    let root = canonical_directory(data_root)?;
    let entries = fs::read_dir(&root)
        .map_err(|error| BackendError::io("read data directory", &root, error))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| BackendError::io("read data entry", &root, error))?;

    for entry in &entries {
        reject_reparse_tree(&entry.path())?;
    }

    let mut removed = 0_u64;
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| BackendError::io("inspect data entry", &path, error))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if should_preserve(&name, file_type.is_dir(), mode) {
            continue;
        }
        if file_type.is_dir() {
            ensure_existing_components_safe(&root, &path)?;
            reject_reparse_tree(&path)?;
            fs::remove_dir_all(&path)
                .map_err(|error| BackendError::io("remove data directory", &path, error))?;
        } else if file_type.is_file() {
            ensure_existing_components_safe(&root, &path)?;
            reject_reparse(&path)?;
            fs::remove_file(&path)
                .map_err(|error| BackendError::io("remove data file", &path, error))?;
        } else {
            return Err(BackendError::InvalidPath(format!(
                "{} is not a regular file or directory",
                path.display()
            )));
        }
        removed += 1;
    }
    Ok(CleanupResult { removed })
}

pub(crate) fn preflight_clear_data_root(data_root: &Path, mode: CleanupMode) -> BackendResult<u64> {
    match fs::symlink_metadata(data_root) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(BackendError::io("inspect data directory", data_root, error)),
    }
    let root = canonical_directory(data_root)?;
    let entries = fs::read_dir(&root)
        .map_err(|error| BackendError::io("read data directory", &root, error))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| BackendError::io("read data entry", &root, error))?;
    let mut removed = 0_u64;
    for entry in entries {
        let path = entry.path();
        reject_reparse_tree(&path)?;
        let file_type = entry
            .file_type()
            .map_err(|error| BackendError::io("inspect data entry", &path, error))?;
        if !file_type.is_dir() && !file_type.is_file() {
            return Err(BackendError::InvalidPath(format!(
                "{} is not a regular file or directory",
                path.display()
            )));
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !should_preserve(&name, file_type.is_dir(), mode) {
            removed += 1;
        }
    }
    Ok(removed)
}

fn should_preserve(name: &str, is_directory: bool, mode: CleanupMode) -> bool {
    match mode {
        CleanupMode::Everything => false,
        CleanupMode::PreserveUserConfig => {
            (is_directory
                && (name.eq_ignore_ascii_case("Lua") || name.eq_ignore_ascii_case("Mods")))
                || (!is_directory && name.eq_ignore_ascii_case("options.ini"))
        }
    }
}
