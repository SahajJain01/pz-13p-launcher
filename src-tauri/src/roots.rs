//! The only place that decides which roots an IPC call may touch (AR-3, SEAM-2).
//!
//! Every command and `play` resolve the supplied `workshopPath` through [`trusted_pack_root`]:
//! since v0.5.0 the trust anchor is the configured install root (`installRoot` in the
//! launcher settings, compared by canonical identity). The IPC field keeps its name and now
//! carries the install root. The detected Steam Workshop item is trusted only for the
//! one-time migration: [`trusted_maintenance_root`] (optimization status and restore, so
//! applied optimization state on the old copy can be undone with the existing code before
//! importing) and the import itself; never for Delete Data or Delete Everything, which would
//! clear the saves the import carries over. When the settings cannot be parsed, the cleanup
//! commands ([`trusted_cleanup_root`]: Delete Data, Delete Everything, and restore through
//! [`trusted_maintenance_root`]) still accept the default install root if it holds an
//! install, so corrupt preferences never block cleanup of the usual install. The Game root
//! comes from [`game_root`] / [`discovered_game_root`].
use std::path::{Path, PathBuf};

use crate::{
    discovery,
    error::{BackendError, BackendResult},
    ipc_error::ErrorCode,
    paths::{canonical_directory, identities_match, PackRoot},
    settings,
};

const NO_INSTALL_ROOT: &str = "No install folder has been chosen yet";

/// Validates a non-empty IPC `workshopPath` against the configured install root and returns
/// the pack rooted at its canonical form.
pub(crate) fn trusted_pack_root(config: &Path, supplied: &str) -> BackendResult<PackRoot> {
    reject_empty(supplied)?;
    let configured = configured_install_root(config)?;
    validate_install_path(Path::new(supplied), &configured)
        .map(|root| PackRoot::from_workshop(&root))
}

fn reject_empty(supplied: &str) -> BackendResult<()> {
    if supplied.is_empty() {
        Err(BackendError::Refused(
            ErrorCode::InvalidPath,
            "Workshop path is empty".to_owned(),
        ))
    } else {
        Ok(())
    }
}

/// What the cleanup and restore commands resolve `workshopPath` against.
pub(crate) struct Anchors<'a> {
    /// The app config directory (settings with `installRoot`).
    pub(crate) config: &'a Path,
    /// `defaultInstallRoot`. Trusted only while the settings file is corrupt (malformed or an
    /// unknown version: `InvalidSettings`), and only when it holds a launcher install
    /// (`.pack/installed.json`), so corrupt preferences never block cleanup of the usual
    /// install. A busy settings lock, an I/O error or a link in the config folder is
    /// reported as is (review N-3).
    pub(crate) default_root: &'a Path,
    /// The detected Steam Workshop item. Trusted only by [`trusted_maintenance_root`]
    /// (optimization status and restore).
    pub(crate) workshop: Option<&'a Path>,
}

/// Root for Delete Data and Delete Everything: the configured install root; when the
/// settings file is corrupt, the default install root if it holds an install (see
/// [`Anchors::default_root`]). Never the Steam Workshop copy (its Data folder holds the
/// saves the import carries over).
pub(crate) fn trusted_cleanup_root(
    anchors: &Anchors<'_>,
    supplied: &str,
) -> BackendResult<PackRoot> {
    reject_empty(supplied)?;
    let supplied = Path::new(supplied);
    match settings::install_root(anchors.config) {
        Ok(Some(configured)) => {
            validate_install_path(supplied, &configured).map(|root| PackRoot::from_workshop(&root))
        }
        Ok(None) => Err(no_install_root()),
        Err(settings_error @ BackendError::InvalidSettings(_)) => {
            let installed =
                crate::install::root::has_installed_state(anchors.default_root).unwrap_or(false);
            match validate_install_path(supplied, anchors.default_root) {
                Ok(root) if installed => Ok(PackRoot::from_workshop(&root)),
                _ => Err(BackendError::Refused(
                    settings_error.code(),
                    format!(
                        "{settings_error}; while the preferences cannot be read only the default install folder is accepted"
                    ),
                )),
            }
        }
        Err(error) => Err(error),
    }
}

/// [`trusted_cleanup_root`], or the detected Steam Workshop item (legacy copy, migration
/// only). Used by optimization status and restore only; never by Apply, Play, sync,
/// preference writes or the Delete commands, so no new state is created on the Workshop copy
/// and its saves are never cleared.
pub(crate) fn trusted_maintenance_root(
    anchors: &Anchors<'_>,
    supplied: &str,
) -> BackendResult<PackRoot> {
    let install_error = match trusted_cleanup_root(anchors, supplied) {
        Ok(pack) => return Ok(pack),
        Err(error) => error,
    };
    if let Some(workshop) = anchors.workshop {
        if let Ok(root) = validate_workshop_path(Path::new(supplied), workshop) {
            return Ok(PackRoot::from_workshop(&root));
        }
    }
    Err(install_error)
}

/// The configured install root (as stored; it may not exist yet).
pub(crate) fn configured_install_root(config: &Path) -> BackendResult<PathBuf> {
    settings::install_root(config)?.ok_or_else(no_install_root)
}

fn no_install_root() -> BackendError {
    BackendError::Refused(ErrorCode::NoInstallRoot, NO_INSTALL_ROOT.to_owned())
}

/// The detected Steam Workshop item of the release's Workshop id (migration source).
pub(crate) fn detected_workshop() -> Option<PathBuf> {
    let workshop_id = discovery::WorkshopId::parse(discovery::WORKSHOP_ID).ok()?;
    discovery::find_workshop_item(&discovery::steam_root(), workshop_id)
}

fn match_root(supplied: &Path, trusted: &Path, what: &str) -> BackendResult<PathBuf> {
    let supplied = canonical_directory(supplied)?;
    let trusted = canonical_directory(trusted)?;
    if identities_match(&supplied.to_string_lossy(), &trusted.to_string_lossy()) {
        Ok(supplied)
    } else {
        Err(BackendError::InvalidPath(format!(
            "supplied path does not match {what}"
        )))
    }
}

pub(crate) fn validate_install_path(supplied: &Path, configured: &Path) -> BackendResult<PathBuf> {
    match_root(supplied, configured, "the configured install folder")
}

pub(crate) fn validate_workshop_path(supplied: &Path, detected: &Path) -> BackendResult<PathBuf> {
    match_root(supplied, detected, "the detected Steam Workshop item")
}

/// Accepts only the release's Workshop item id from IPC.
pub(crate) fn trusted_workshop_id(workshop_id: &str) -> BackendResult<discovery::WorkshopId<'_>> {
    let workshop_id = discovery::WorkshopId::parse(workshop_id)?;
    if workshop_id.as_str() == discovery::WORKSHOP_ID {
        Ok(workshop_id)
    } else {
        Err(BackendError::InvalidPath(format!(
            "Unsupported Workshop id: {}",
            workshop_id.as_str()
        )))
    }
}

#[cfg(test)]
pub(crate) fn validate_workshop_id(workshop_id: &str) -> BackendResult<&str> {
    trusted_workshop_id(workshop_id).map(|id| id.as_str())
}

/// The installed Project Zomboid directory, if Steam reports one.
pub(crate) fn game_root() -> Option<PathBuf> {
    discovery::pz_install_dir(&discovery::steam_root())
}

/// [`game_root`] for maintenance paths, with their established error text.
pub(crate) fn discovered_game_root() -> BackendResult<PathBuf> {
    game_root().ok_or_else(|| {
        BackendError::NotFound("Could not locate ProjectZomboid install directory".to_owned())
    })
}

/// Resolves an `open_path` request against the Game root, the configured install root and
/// its Data root (whichever exist).
pub(crate) fn trusted_open_path(config: &Path, path: &str) -> BackendResult<PathBuf> {
    if path.is_empty() {
        return Err(BackendError::Refused(
            ErrorCode::InvalidPath,
            "Empty path".to_owned(),
        ));
    }
    let install = settings::install_root(config)?;
    let game = game_root();
    trusted_open_path_from_roots(Path::new(path), game.as_deref(), install.as_deref())
}

pub(crate) fn trusted_open_path_from_roots(
    supplied: &Path,
    game: Option<&Path>,
    install: Option<&Path>,
) -> BackendResult<PathBuf> {
    let supplied = canonical_directory(supplied)?;
    let mut allowed = Vec::new();
    if let Some(game) = game {
        allowed.push(canonical_directory(game)?);
    }
    if let Some(install) = install {
        // A configured root that is gone (or not created yet) is simply not offered.
        if std::fs::symlink_metadata(install).is_ok() {
            allowed.push(canonical_directory(install)?);
            // The Data root is created by the first sync or Play; before that it is not
            // offered (NS-21).
            let data = PackRoot::from_workshop(install).data_root();
            match std::fs::symlink_metadata(&data) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => allowed.push(canonical_directory(&data)?),
            }
        }
    }
    if allowed
        .iter()
        .any(|root| identities_match(&supplied.to_string_lossy(), &root.to_string_lossy()))
    {
        Ok(supplied)
    } else {
        Err(BackendError::InvalidPath(
            "open_path accepts only the Game, install, or Data root".to_owned(),
        ))
    }
}
