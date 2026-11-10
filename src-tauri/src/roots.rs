//! The only place that decides which roots an IPC call may touch (AR-3, SEAM-2).
//!
//! Every command and `play` resolve the supplied `workshopPath` through [`trusted_pack_root`],
//! and discover the Game root through [`game_root`] / [`discovered_game_root`]. Today the
//! trust anchor is the detected Steam Workshop item; the self-hosted pack swaps it for the
//! configured install root here without touching the callers.
use std::path::{Path, PathBuf};

use crate::{
    discovery,
    error::{BackendError, BackendResult},
    paths::{canonical_directory, identities_match, PackRoot},
};

const WORKSHOP_UNAVAILABLE: &str = "Detected Steam Workshop item is unavailable";

/// Validates a non-empty IPC `workshopPath` against the detected Workshop item and returns
/// the pack rooted at its canonical form.
pub(crate) fn trusted_pack_root(workshop_path: &str) -> Result<PackRoot, String> {
    if workshop_path.is_empty() {
        return Err("Workshop path is empty".to_owned());
    }
    let detected = detected_workshop()?;
    validate_workshop_path(Path::new(workshop_path), &detected)
        .map(|workshop| PackRoot::from_workshop(&workshop))
        .map_err(|error| error.to_string())
}

fn detected_workshop() -> Result<PathBuf, String> {
    let workshop_id =
        discovery::WorkshopId::parse(discovery::WORKSHOP_ID).map_err(|error| error.to_string())?;
    discovery::find_workshop_item(&discovery::steam_root(), workshop_id)
        .ok_or_else(|| WORKSHOP_UNAVAILABLE.to_owned())
}

pub(crate) fn validate_workshop_path(supplied: &Path, detected: &Path) -> BackendResult<PathBuf> {
    let supplied = canonical_directory(supplied)?;
    let detected = canonical_directory(detected)?;
    if identities_match(&supplied.to_string_lossy(), &detected.to_string_lossy()) {
        Ok(supplied)
    } else {
        Err(BackendError::InvalidPath(
            "supplied Workshop path does not match the detected Steam Workshop item".to_owned(),
        ))
    }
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
pub(crate) fn discovered_game_root() -> Result<PathBuf, String> {
    game_root().ok_or_else(|| "Could not locate ProjectZomboid install directory".to_owned())
}

/// Resolves an `open_path` request against the detected Game, Workshop and Data roots.
pub(crate) fn trusted_open_path(path: &str) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err("Empty path".to_owned());
    }
    let workshop = detected_workshop()?;
    let game = game_root().ok_or_else(|| "Project Zomboid install not found".to_owned())?;
    trusted_open_path_from_roots(Path::new(path), &game, &workshop)
        .map_err(|error| error.to_string())
}

pub(crate) fn trusted_open_path_from_roots(
    supplied: &Path,
    game: &Path,
    workshop: &Path,
) -> BackendResult<PathBuf> {
    let supplied = canonical_directory(supplied)?;
    let mut allowed = vec![canonical_directory(game)?, canonical_directory(workshop)?];
    // The Data root is created by the first Play; before that it is simply not offered (NS-21).
    let data = PackRoot::from_workshop(workshop).data_root();
    match std::fs::symlink_metadata(&data) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => allowed.push(canonical_directory(&data)?),
    }
    if allowed
        .iter()
        .any(|root| identities_match(&supplied.to_string_lossy(), &root.to_string_lossy()))
    {
        Ok(supplied)
    } else {
        Err(BackendError::InvalidPath(
            "open_path accepts only the detected Game, Workshop, or Data root".to_owned(),
        ))
    }
}
