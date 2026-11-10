use crate::{
    error::{BackendError, BackendResult},
    paths,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tauri::Manager;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LauncherSettings {
    pub(crate) use_agent: bool,
    pub(crate) allocation_gb: Option<u32>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    version: u32,
    installations: BTreeMap<String, LauncherSettings>,
}

pub(crate) fn config_root(app: &tauri::AppHandle) -> BackendResult<PathBuf> {
    app.path()
        .app_config_dir()
        .map_err(|error| BackendError::InvalidPath(error.to_string()))
}

fn identity(workshop: &Path) -> BackendResult<String> {
    let identity = paths::root_identity(workshop)?;
    Ok(if cfg!(windows) {
        identity.to_lowercase()
    } else {
        identity
    })
}

fn with_file<T>(
    root: &Path,
    action: impl FnOnce(&Path, &mut SettingsFile) -> BackendResult<T>,
) -> BackendResult<T> {
    paths::walk_reparse_chain(root, paths::reject_reparse)?;
    fs::create_dir_all(root)
        .map_err(|error| BackendError::io("create config directory", root, error))?;
    let root = paths::canonical_directory(root)?;
    let lock_path = root.join("launcher-settings.lock");
    paths::ensure_existing_components_safe(&root, &lock_path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    paths::set_open_reparse_point(&mut options);
    let lock = options
        .open(&lock_path)
        .map_err(|error| BackendError::io("open config lock", &lock_path, error))?;
    paths::reject_open_handle_reparse(&lock, &lock_path)?;
    paths::reject_reparse(&lock_path)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Err(BackendError::MaintenanceBusy),
        Err(fs::TryLockError::Error(error)) => {
            return Err(BackendError::io("lock config state", &lock_path, error))
        }
    }
    let path = root.join("launcher-settings.json");
    paths::ensure_existing_components_safe(&root, &path)?;
    let mut settings = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => SettingsFile {
            version: 1,
            installations: BTreeMap::new(),
        },
        Err(error) => return Err(BackendError::io("inspect preferences", &path, error)),
        Ok(metadata) => {
            if !metadata.is_file() || metadata.len() > 1024 * 1024 {
                return Err(BackendError::InvalidSettings(
                    "Invalid preferences file".into(),
                ));
            }
            let mut data = Vec::new();
            paths::open_read_no_reparse(&root, &path)?
                .take(1024 * 1024 + 1)
                .read_to_end(&mut data)
                .map_err(|error| BackendError::io("read preferences", &path, error))?;
            serde_json::from_slice::<SettingsFile>(&data).map_err(|error| {
                BackendError::InvalidSettings(format!("Invalid preferences: {error}"))
            })?
        }
    };
    if settings.version != 1
        || settings
            .installations
            .values()
            .any(|value| value.allocation_gb == Some(0))
    {
        return Err(BackendError::InvalidSettings(
            "Unsupported or invalid preferences".into(),
        ));
    }
    action(&root, &mut settings)
}

fn persist(root: &Path, settings: &SettingsFile) -> BackendResult<()> {
    let path = root.join("launcher-settings.json");
    paths::ensure_existing_components_safe(root, &path)?;
    let mut temporary = tempfile::NamedTempFile::new_in(root)
        .map_err(|error| BackendError::io("stage preferences", root, error))?;
    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(|error| BackendError::InvalidSettings(error.to_string()))?;
    temporary
        .write_all(&bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| BackendError::io("save preferences", &path, error))?;
    paths::ensure_existing_components_safe(root, &path)?;
    temporary
        .persist(&path)
        .map_err(|error| BackendError::io("commit preferences", &path, error.error))?;
    Ok(())
}

pub(crate) fn read_at(config: &Path, workshop: &Path) -> BackendResult<LauncherSettings> {
    let key = identity(workshop)?;
    with_file(config, |_, file| {
        Ok(file.installations.get(&key).cloned().unwrap_or_default())
    })
}

/// Optimization is optional. Archive errors are reported by status/Apply, not by
/// launch preference loading; an unavailable inventory invalidates only RAM selection.
pub(crate) fn read_for_workshop(config: &Path, workshop: &Path) -> BackendResult<LauncherSettings> {
    let available = crate::archive::available(workshop).unwrap_or_default();
    reconcile_at(config, workshop, &available)
}

pub(crate) fn save_for_workshop(
    config: &Path,
    workshop: &Path,
    mut value: LauncherSettings,
) -> BackendResult<LauncherSettings> {
    let current = read_at(config, workshop)?;
    let available = crate::archive::available(workshop).unwrap_or_default();
    // An agent-only update may carry a now-stale unchanged RAM value. Clear it;
    // never silently accept an explicitly requested, unavailable allocation.
    if value.allocation_gb == current.allocation_gb
        && value
            .allocation_gb
            .is_some_and(|gb| !available.contains(&gb))
    {
        value.allocation_gb = None;
    }
    save_at(config, workshop, value, &available)
}

pub(crate) fn save_at(
    config: &Path,
    workshop: &Path,
    value: LauncherSettings,
    available: &[u32],
) -> BackendResult<LauncherSettings> {
    if value
        .allocation_gb
        .is_some_and(|gb| !available.contains(&gb))
    {
        return Err(BackendError::InvalidSettings(
            "Select an available RAM allocation".into(),
        ));
    }
    let key = identity(workshop)?;
    with_file(config, |root, file| {
        file.installations.insert(key, value.clone());
        persist(root, file)?;
        Ok(value)
    })
}

pub(crate) fn reconcile_at(
    config: &Path,
    workshop: &Path,
    available: &[u32],
) -> BackendResult<LauncherSettings> {
    let key = identity(workshop)?;
    with_file(config, |root, file| {
        let mut value = file.installations.get(&key).cloned().unwrap_or_default();
        if value
            .allocation_gb
            .is_some_and(|gb| !available.contains(&gb))
        {
            value.allocation_gb = None;
            file.installations.insert(key, value.clone());
            persist(root, file)?;
        }
        Ok(value)
    })
}
