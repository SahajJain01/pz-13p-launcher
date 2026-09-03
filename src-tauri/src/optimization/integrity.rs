use std::{collections::HashSet, fs, io::Write, path::Path, path::PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    error::{BackendError, BackendResult},
    paths::{
        ensure_existing_components_safe, launcher_root, optimization_backup_root, reject_reparse,
        NormalizedRelativePath,
    },
};

use super::model::{EntryState, Manifest, OWNER_FILE};

const OWNER_VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
struct OwnerProof {
    version: u32,
    manifest_sha256: String,
    manifest: Manifest,
}

pub(super) fn path(workshop: &Path) -> PathBuf {
    launcher_root(workshop).join(OWNER_FILE)
}

pub(super) fn temporary_path(workshop: &Path) -> PathBuf {
    launcher_root(workshop).join("optimizations.owner.tmp")
}

pub(super) fn validate(
    workshop: &Path,
    manifest_bytes: &[u8],
    manifest: &Manifest,
) -> BackendResult<()> {
    validate_at(workshop, &path(workshop), manifest_bytes, manifest)
}

pub(super) fn validate_temporary(
    workshop: &Path,
    manifest_bytes: &[u8],
    manifest: &Manifest,
) -> BackendResult<()> {
    validate_at(
        workshop,
        &temporary_path(workshop),
        manifest_bytes,
        manifest,
    )
}

fn validate_at(
    workshop: &Path,
    owner: &Path,
    manifest_bytes: &[u8],
    manifest: &Manifest,
) -> BackendResult<()> {
    let metadata = fs::symlink_metadata(owner).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            BackendError::InvalidManifest("ownership sidecar is missing".to_owned())
        } else {
            BackendError::io("inspect", owner, error)
        }
    })?;
    ensure_existing_components_safe(workshop, owner)?;
    if !metadata.is_file() {
        return Err(BackendError::InvalidManifest(
            "ownership sidecar is not a regular file".to_owned(),
        ));
    }
    let contents = fs::read(owner).map_err(|error| BackendError::io("read", owner, error))?;
    let proof: OwnerProof = serde_json::from_slice(&contents).map_err(|error| {
        BackendError::InvalidManifest(format!("invalid ownership sidecar: {error}"))
    })?;
    let expected_hash = format!("{:x}", Sha256::digest(manifest_bytes));
    if proof.version != OWNER_VERSION
        || proof.manifest_sha256 != expected_hash
        || proof.manifest != *manifest
    {
        return Err(BackendError::InvalidManifest(
            "ownership sidecar does not match the complete manifest".to_owned(),
        ));
    }
    validate_backup_inventory(workshop, manifest)
}

pub(super) fn write_temporary(
    workshop: &Path,
    manifest_bytes: &[u8],
    manifest: &Manifest,
) -> BackendResult<()> {
    let temporary = temporary_path(workshop);
    ensure_existing_components_safe(workshop, &temporary)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| BackendError::io("create ownership sidecar", &temporary, error))?;
    let proof = OwnerProof {
        version: OWNER_VERSION,
        manifest_sha256: format!("{:x}", Sha256::digest(manifest_bytes)),
        manifest: manifest.clone(),
    };
    let proof_bytes = serde_json::to_vec_pretty(&proof)
        .map_err(|error| BackendError::InvalidManifest(error.to_string()))?;
    file.write_all(&proof_bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| BackendError::io("write ownership sidecar", &temporary, error))?;
    Ok(())
}

pub(super) fn commit_temporary(workshop: &Path) -> BackendResult<()> {
    let temporary = temporary_path(workshop);
    let owner = path(workshop);
    ensure_existing_components_safe(workshop, &temporary)?;
    ensure_existing_components_safe(workshop, &owner)?;
    fs::rename(&temporary, &owner)
        .map_err(|error| BackendError::io("commit ownership sidecar", &owner, error))
}

fn validate_backup_inventory(workshop: &Path, manifest: &Manifest) -> BackendResult<()> {
    let expected = manifest
        .entries
        .iter()
        .filter(|entry| matches!(entry.state, EntryState::Overwritten))
        .map(|entry| normalized_identity(&entry.relative_path))
        .collect::<HashSet<_>>();
    let backup_root = optimization_backup_root(workshop);
    let metadata = match fs::symlink_metadata(&backup_root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && expected.is_empty() => {
            return Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(BackendError::InvalidManifest(
                "optimization backup set is incomplete".to_owned(),
            ))
        }
        Err(error) => return Err(BackendError::io("inspect", &backup_root, error)),
    };
    reject_reparse(&backup_root)?;
    if !metadata.is_dir() {
        return Err(BackendError::InvalidManifest(
            "optimization backup root is not a directory".to_owned(),
        ));
    }

    let mut pending = vec![backup_root.clone()];
    let mut actual = HashSet::with_capacity(expected.len());
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)
            .map_err(|error| BackendError::io("read backup directory", &directory, error))?
        {
            let entry = entry.map_err(|error| {
                BackendError::io("read backup directory entry", &directory, error)
            })?;
            let path = entry.path();
            reject_reparse(&path)?;
            let file_type = entry
                .file_type()
                .map_err(|error| BackendError::io("inspect", &path, error))?;
            if file_type.is_dir() {
                pending.push(path);
            } else if file_type.is_file() {
                let relative = path.strip_prefix(&backup_root).map_err(|_| {
                    BackendError::InvalidPath(format!(
                        "{} escapes optimization backup root",
                        path.display()
                    ))
                })?;
                let relative = NormalizedRelativePath::from_path(relative)?;
                actual.insert(normalized_identity(&relative.manifest_value()));
            } else {
                return Err(BackendError::InvalidManifest(format!(
                    "{} is not a regular backup file or directory",
                    path.display()
                )));
            }
        }
    }
    if actual == expected {
        Ok(())
    } else {
        Err(BackendError::InvalidManifest(
            "optimization backup set is incomplete or contains unowned files".to_owned(),
        ))
    }
}

fn normalized_identity(relative: &str) -> String {
    if cfg!(windows) {
        relative.to_ascii_lowercase()
    } else {
        relative.to_owned()
    }
}
