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
    time::{Duration, Instant},
};
use tauri::Manager;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LauncherSettings {
    pub(crate) use_agent: bool,
    pub(crate) allocation_gb: Option<u32>,
}

/// `launcher-settings.json`. Version 1 (v0.4.x) has only `installations`; version 2 adds the
/// global `installRoot` (the launcher-owned pack root, v0.5.0). A version 1 file is upgraded
/// in memory and written back as version 2 on the next save; any other version, unknown
/// field or malformed value fails closed.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    version: u32,
    #[serde(
        rename = "installRoot",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    install_root: Option<String>,
    installations: BTreeMap<String, LauncherSettings>,
}

const SETTINGS_VERSION: u32 = 2;

pub(crate) fn config_root(app: &tauri::AppHandle) -> BackendResult<PathBuf> {
    app.path()
        .app_config_dir()
        .map_err(|error| BackendError::InvalidPath(error.to_string()))
}

/// Preferences are keyed by [`paths::PackRoot::settings_key`] (AR-10).
fn key(root: &Path) -> BackendResult<String> {
    paths::PackRoot::from_workshop(root).settings_key()
}

/// How long a settings access waits for another holder of `launcher-settings.lock` before
/// reporting `MaintenanceBusy`. Every holder only reads or rewrites one small file (and
/// `choose_install_root` validates and creates one folder), so contention between
/// concurrent commands resolves well within this bound.
pub(crate) const SETTINGS_LOCK_WAIT: Duration = Duration::from_secs(5);
const SETTINGS_LOCK_POLL: Duration = Duration::from_millis(20);

fn with_file<T>(
    root: &Path,
    action: impl FnOnce(&Path, &mut SettingsFile) -> BackendResult<T>,
) -> BackendResult<T> {
    with_file_waiting(root, SETTINGS_LOCK_WAIT, action)
}

/// Takes `launcher-settings.lock`, waiting up to `wait` for another holder (polling
/// `try_lock`, so the wait is bounded), then runs `action` on the parsed file.
fn with_file_waiting<T>(
    root: &Path,
    wait: Duration,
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
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(SETTINGS_LOCK_POLL);
            }
            Err(fs::TryLockError::WouldBlock) => return Err(BackendError::MaintenanceBusy),
            Err(fs::TryLockError::Error(error)) => {
                return Err(BackendError::io("lock config state", &lock_path, error))
            }
        }
    }
    let path = root.join("launcher-settings.json");
    paths::ensure_existing_components_safe(&root, &path)?;
    let mut settings = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => SettingsFile {
            version: SETTINGS_VERSION,
            install_root: None,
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
    let supported = match settings.version {
        1 => settings.install_root.is_none(),
        SETTINGS_VERSION => settings
            .install_root
            .as_deref()
            .is_none_or(|root| !root.is_empty() && Path::new(root).is_absolute()),
        _ => false,
    };
    if !supported
        || settings
            .installations
            .values()
            .any(|value| value.allocation_gb == Some(0))
    {
        return Err(BackendError::InvalidSettings(
            "Unsupported or invalid preferences".into(),
        ));
    }
    settings.version = SETTINGS_VERSION;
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
    let key = key(workshop)?;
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
    let key = key(workshop)?;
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
    let key = key(workshop)?;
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

/// The configured install root (`installRoot`), if one was chosen.
pub(crate) fn install_root(config: &Path) -> BackendResult<Option<PathBuf>> {
    with_file(config, |_, file| {
        Ok(file.install_root.as_ref().map(PathBuf::from))
    })
}

/// [`install_root`] with an explicit lock wait (tests of the bounded wait).
#[cfg(test)]
pub(crate) fn install_root_waiting(
    config: &Path,
    wait: Duration,
) -> BackendResult<Option<PathBuf>> {
    with_file_waiting(config, wait, |_, file| {
        Ok(file.install_root.as_ref().map(PathBuf::from))
    })
}

/// Replaces `installRoot` while holding the settings lock: `choose` receives the current
/// value, validates/creates the new root and returns it, and only then is the file written.
/// Any error leaves the file unchanged.
pub(crate) fn update_install_root(
    config: &Path,
    choose: impl FnOnce(Option<&Path>) -> BackendResult<PathBuf>,
) -> BackendResult<PathBuf> {
    with_file(config, |root, file| {
        let current = file.install_root.as_ref().map(PathBuf::from);
        let chosen = choose(current.as_deref())?;
        file.install_root = Some(chosen.to_string_lossy().into_owned());
        persist(root, file)?;
        Ok(chosen)
    })
}

/// Migration (spec step 3): copies the preferences saved for `from` (the Workshop item) to
/// `to` (the install root) unless `to` already has its own. Returns whether anything moved.
pub(crate) fn copy_preferences(config: &Path, from: &Path, to: &Path) -> BackendResult<bool> {
    let from = key(from)?;
    let to = key(to)?;
    with_file(config, |root, file| {
        if from == to || file.installations.contains_key(&to) {
            return Ok(false);
        }
        let Some(value) = file.installations.get(&from).cloned() else {
            return Ok(false);
        };
        file.installations.insert(to, value);
        persist(root, file)?;
        Ok(true)
    })
}
