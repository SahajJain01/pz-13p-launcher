use std::{
    fs,
    path::{Path, PathBuf},
};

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

/// Entries of the Data root that a clear in `mode` would remove (NS-16).
///
/// Shared by [`preflight_clear_data_root`] and [`clear_data_root`]. Every entry, preserved
/// or not, must be free of reparse points; entries to remove must be plain files or
/// directories. `None` means the Data root does not exist (nothing to clear).
struct DataClearPlan {
    root: PathBuf,
    removals: Vec<(PathBuf, bool)>,
}

fn plan_data_clear(data_root: &Path, mode: CleanupMode) -> BackendResult<Option<DataClearPlan>> {
    match fs::symlink_metadata(data_root) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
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
    let mut removals = Vec::new();
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| BackendError::io("inspect data entry", &path, error))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if should_preserve(&name, file_type.is_dir(), mode) {
            continue;
        }
        if !file_type.is_dir() && !file_type.is_file() {
            return Err(BackendError::InvalidPath(format!(
                "{} is not a regular file or directory",
                path.display()
            )));
        }
        removals.push((path, file_type.is_dir()));
    }
    Ok(Some(DataClearPlan { root, removals }))
}

pub(crate) fn clear_data_root(data_root: &Path, mode: CleanupMode) -> BackendResult<CleanupResult> {
    let Some(plan) = plan_data_clear(data_root, mode)? else {
        return Ok(CleanupResult { removed: 0 });
    };
    let mut removed = 0_u64;
    for (path, is_directory) in plan.removals {
        // Re-check each entry right before removing it (TOCTOU, NS-5).
        ensure_existing_components_safe(&plan.root, &path)?;
        if is_directory {
            reject_reparse_tree(&path)?;
            fs::remove_dir_all(&path)
                .map_err(|error| BackendError::io("remove data directory", &path, error))?;
        } else {
            reject_reparse(&path)?;
            fs::remove_file(&path)
                .map_err(|error| BackendError::io("remove data file", &path, error))?;
        }
        removed += 1;
    }
    Ok(CleanupResult { removed })
}

pub(crate) fn preflight_clear_data_root(data_root: &Path, mode: CleanupMode) -> BackendResult<u64> {
    Ok(plan_data_clear(data_root, mode)?.map_or(0, |plan| plan.removals.len() as u64))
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
