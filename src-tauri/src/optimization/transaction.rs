use std::{fs, io, path::Path};

use crate::{
    error::{BackendError, BackendResult},
    paths::{
        ensure_existing_components_safe, open_read_no_reparse, open_write_no_reparse,
        optimization_backup_root,
    },
};

use super::{
    inventory::hash_file_in,
    model::{EntryState, ManifestEntry, SourceFile},
    ownership::{destination_state, DestinationState},
};

pub(super) fn prepare_entry(
    destination_root: &Path,
    workshop: &Path,
    source: &SourceFile,
) -> BackendResult<ManifestEntry> {
    let destination = destination_root.join(source.relative.as_path());
    ensure_existing_components_safe(destination_root, &destination)?;

    let destination_exists = match fs::symlink_metadata(&destination) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(BackendError::io("inspect", &destination, error)),
    };
    let (state, backup_relative_path, backup_size, backup_sha256) = if destination_exists {
        let metadata = fs::symlink_metadata(&destination)
            .map_err(|error| BackendError::io("inspect", &destination, error))?;
        if !metadata.is_file() {
            return Err(BackendError::InvalidPath(format!(
                "{} is not a regular file",
                destination.display()
            )));
        }
        let backup_relative = source.relative.clone();
        let backup = optimization_backup_root(workshop).join(backup_relative.as_path());
        ensure_existing_components_safe(workshop, &backup)?;
        if let Some(parent) = backup.parent() {
            ensure_existing_components_safe(workshop, parent)?;
            fs::create_dir_all(parent)
                .map_err(|error| BackendError::io("create backup directory", parent, error))?;
        }
        ensure_existing_components_safe(destination_root, &destination)?;
        ensure_existing_components_safe(workshop, &backup)?;
        copy_file_no_reparse(destination_root, &destination, workshop, &backup, true)?;
        let (original_size, original_hash) = hash_file_in(destination_root, &destination)?;
        let (copied_size, copied_hash) = hash_file_in(workshop, &backup)?;
        if original_size != copied_size || original_hash != copied_hash {
            return Err(BackendError::InvalidManifest(format!(
                "backup verification failed for {}",
                destination.display()
            )));
        }
        (
            EntryState::Overwritten,
            Some(backup_relative.manifest_value()),
            Some(copied_size),
            Some(copied_hash),
        )
    } else {
        (EntryState::Created, None, None, None)
    };

    Ok(ManifestEntry {
        relative_path: source.relative.manifest_value(),
        source_size: source.size,
        source_sha256: source.sha256.clone(),
        state,
        backup_relative_path,
        backup_size,
        backup_sha256,
    })
}

pub(super) fn install(
    source_root: &Path,
    destination_root: &Path,
    source: &SourceFile,
) -> BackendResult<()> {
    let source_path = source_root.join(source.relative.as_path());
    let destination = destination_root.join(source.relative.as_path());
    ensure_existing_components_safe(source_root, &source_path)?;
    ensure_existing_components_safe(destination_root, &destination)?;
    if let Some(parent) = destination.parent() {
        ensure_existing_components_safe(destination_root, parent)?;
        fs::create_dir_all(parent)
            .map_err(|error| BackendError::io("create destination directory", parent, error))?;
    }
    ensure_existing_components_safe(source_root, &source_path)?;
    ensure_existing_components_safe(destination_root, &destination)?;
    copy_file_no_reparse(
        source_root,
        &source_path,
        destination_root,
        &destination,
        false,
    )?;
    let (copied_size, copied_hash) = hash_file_in(destination_root, &destination)?;
    if copied_size != source.size || copied_hash != source.sha256 {
        return Err(BackendError::InvalidManifest(format!(
            "copy verification failed for {}",
            destination.display()
        )));
    }
    Ok(())
}

pub(super) fn rollback(
    workshop: &Path,
    destination_root: &Path,
    entries: &[ManifestEntry],
) -> BackendResult<()> {
    let mut failures = Vec::new();
    for entry in entries.iter().rev() {
        if let Err(error) = restore_entry(workshop, destination_root, entry) {
            failures.push(format!("{}: {error}", entry.relative_path));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(BackendError::InvalidManifest(format!(
            "rollback failed for {}",
            failures.join("; ")
        )))
    }
}

pub(super) fn preflight_rollback(
    workshop: &Path,
    destination_root: &Path,
    entries: &[ManifestEntry],
) -> BackendResult<()> {
    let mut failures = Vec::new();
    for entry in entries.iter().rev() {
        if let Err(error) = preflight_entry(workshop, destination_root, entry) {
            failures.push(format!("{}: {error}", entry.relative_path));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(BackendError::InvalidManifest(format!(
            "restore preflight failed for {}",
            failures.join("; ")
        )))
    }
}

pub(super) fn restore_entry(
    workshop: &Path,
    destination_root: &Path,
    entry: &ManifestEntry,
) -> BackendResult<()> {
    preflight_entry(workshop, destination_root, entry)?;
    let relative = entry.relative()?;
    let destination = destination_root.join(relative.as_path());
    ensure_existing_components_safe(destination_root, &destination)?;
    let current_state = destination_state(destination_root, &destination, entry)?;
    match entry.state {
        EntryState::Created => {
            if !matches!(current_state, DestinationState::Missing) {
                ensure_existing_components_safe(destination_root, &destination)?;
                if matches!(
                    destination_state(destination_root, &destination, entry)?,
                    DestinationState::Missing
                ) {
                    return Ok(());
                }
                ensure_existing_components_safe(destination_root, &destination)?;
                fs::remove_file(&destination).map_err(|error| {
                    BackendError::io("remove created file", &destination, error)
                })?;
            }
        }
        EntryState::Overwritten => {
            let backup_relative = entry
                .backup_relative()?
                .ok_or_else(|| BackendError::InvalidManifest("missing backup path".to_owned()))?;
            let backup = optimization_backup_root(workshop).join(backup_relative.as_path());
            ensure_existing_components_safe(workshop, &backup)?;
            let (size, hash) = hash_file_in(workshop, &backup)?;
            if Some(size) != entry.backup_size || Some(hash) != entry.backup_sha256 {
                return Err(BackendError::InvalidManifest(format!(
                    "backup changed for {}",
                    destination.display()
                )));
            }
            if let Some(parent) = destination.parent() {
                ensure_existing_components_safe(destination_root, parent)?;
                fs::create_dir_all(parent)
                    .map_err(|error| BackendError::io("create restore directory", parent, error))?;
            }
            ensure_existing_components_safe(workshop, &backup)?;
            ensure_existing_components_safe(destination_root, &destination)?;
            if !matches!(current_state, DestinationState::Restored) {
                if matches!(
                    destination_state(destination_root, &destination, entry)?,
                    DestinationState::Restored
                ) {
                    return Ok(());
                }
                ensure_existing_components_safe(workshop, &backup)?;
                ensure_existing_components_safe(destination_root, &destination)?;
                copy_file_no_reparse(workshop, &backup, destination_root, &destination, false)?;
            }
        }
    }
    Ok(())
}

fn copy_file_no_reparse(
    source_root: &Path,
    source: &Path,
    destination_root: &Path,
    destination: &Path,
    create_new: bool,
) -> BackendResult<()> {
    let mut input = open_read_no_reparse(source_root, source)?;
    let mut output = open_write_no_reparse(destination_root, destination, create_new)?;
    io::copy(&mut input, &mut output)
        .and_then(|_| output.sync_all())
        .map_err(|error| BackendError::io("copy file", destination, error))?;
    ensure_existing_components_safe(source_root, source)?;
    ensure_existing_components_safe(destination_root, destination)
}

fn preflight_entry(
    workshop: &Path,
    destination_root: &Path,
    entry: &ManifestEntry,
) -> BackendResult<()> {
    let relative = entry.relative()?;
    let destination = destination_root.join(relative.as_path());
    ensure_existing_components_safe(destination_root, &destination)?;
    destination_state(destination_root, &destination, entry)?;
    if matches!(entry.state, EntryState::Overwritten) {
        let backup_relative = entry
            .backup_relative()?
            .ok_or_else(|| BackendError::InvalidManifest("missing backup path".to_owned()))?;
        let backup = optimization_backup_root(workshop).join(backup_relative.as_path());
        ensure_existing_components_safe(workshop, &backup)?;
        let (size, hash) = hash_file_in(workshop, &backup)?;
        if Some(size) != entry.backup_size || Some(hash) != entry.backup_sha256 {
            return Err(BackendError::InvalidManifest(format!(
                "backup changed for {}",
                destination.display()
            )));
        }
    }
    Ok(())
}
