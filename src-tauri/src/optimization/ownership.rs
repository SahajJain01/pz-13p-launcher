use std::{fs, path::Path};

use crate::{
    error::{BackendError, BackendResult},
    paths::ensure_existing_components_safe,
};

use super::{
    inventory::hash_file_in,
    model::{EntryState, ManifestEntry},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DestinationState {
    Missing,
    Optimized,
    Restored,
    Drifted,
}

pub(super) fn destination_state(
    destination_root: &Path,
    destination: &Path,
    entry: &ManifestEntry,
) -> BackendResult<DestinationState> {
    ensure_existing_components_safe(destination_root, destination)?;
    let metadata = match fs::symlink_metadata(destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DestinationState::Missing);
        }
        Err(error) => {
            return Err(BackendError::io(
                "inspect restore destination",
                destination,
                error,
            ));
        }
    };
    if !metadata.is_file() {
        return Err(BackendError::InvalidPath(format!(
            "{} is not a regular file",
            destination.display()
        )));
    }
    let (size, hash) = hash_file_in(destination_root, destination)?;
    if matches!(entry.state, EntryState::Overwritten)
        && Some(size) == entry.backup_size
        && entry.backup_sha256.as_deref() == Some(hash.as_str())
    {
        return Ok(DestinationState::Restored);
    }
    if size == entry.source_size && hash == entry.source_sha256 {
        return Ok(DestinationState::Optimized);
    }
    Ok(DestinationState::Drifted)
}
