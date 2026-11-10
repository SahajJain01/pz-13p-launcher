use std::{fs, path::Path};

use serde::Serialize;

use crate::{
    error::{BackendError, BackendResult},
    paths::{
        canonical_directory, ensure_existing_components_safe, reject_reparse, reject_reparse_tree,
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
