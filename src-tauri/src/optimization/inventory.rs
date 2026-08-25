use std::{fs, io::Read, path::Path};

use sha2::{Digest, Sha256};

use crate::{
    error::{BackendError, BackendResult},
    paths::{canonical_directory, reject_reparse, NormalizedRelativePath},
};

use super::model::{Manifest, SourceFile};

pub(super) fn inventory(source_root: &Path) -> BackendResult<Vec<SourceFile>> {
    match fs::symlink_metadata(source_root) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(BackendError::NotFound(format!(
                "Optimization source not found: {}",
                source_root.display()
            )));
        }
        Err(error) => return Err(BackendError::io("inspect source", source_root, error)),
    }
    let root = canonical_directory(source_root)?;
    let mut pending = vec![root.clone()];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        reject_reparse(&directory)?;
        let entries = fs::read_dir(&directory)
            .map_err(|error| BackendError::io("read directory", &directory, error))?;
        for entry in entries {
            let entry = entry
                .map_err(|error| BackendError::io("read directory entry", &directory, error))?;
            let path = entry.path();
            reject_reparse(&path)?;
            let file_type = entry
                .file_type()
                .map_err(|error| BackendError::io("inspect", &path, error))?;
            if file_type.is_dir() {
                pending.push(path);
            } else if file_type.is_file() {
                let relative_path = path.strip_prefix(&root).map_err(|_| {
                    BackendError::InvalidPath(format!("{} escapes source root", path.display()))
                })?;
                let relative = NormalizedRelativePath::from_path(relative_path)?;
                let (size, sha256) = hash_file(&path)?;
                files.push(SourceFile {
                    relative,
                    size,
                    sha256,
                });
            } else {
                return Err(BackendError::InvalidPath(format!(
                    "{} is not a regular file or directory",
                    path.display()
                )));
            }
        }
    }
    files.sort_by(|left, right| {
        left.relative
            .manifest_value()
            .cmp(&right.relative.manifest_value())
    });
    if files.is_empty() {
        return Err(BackendError::NotFound(format!(
            "No optimization files found in {}",
            source_root.display()
        )));
    }
    Ok(files)
}

pub(super) fn hash_file(path: &Path) -> BackendResult<(u64, String)> {
    let mut file = fs::File::open(path).map_err(|error| BackendError::io("open", path, error))?;
    let size = file
        .metadata()
        .map_err(|error| BackendError::io("inspect", path, error))?
        .len();
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| BackendError::io("hash", path, error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok((size, format!("{:x}", hasher.finalize())))
}

pub(super) fn source_matches(manifest: &Manifest, files: &[SourceFile]) -> bool {
    manifest.entries.len() == files.len()
        && manifest.entries.iter().zip(files).all(|(entry, source)| {
            entry.relative_path == source.relative.manifest_value()
                && entry.source_size == source.size
                && entry.source_sha256 == source.sha256
        })
}

pub(super) fn destination_matches(
    manifest: &Manifest,
    destination_root: &Path,
) -> BackendResult<bool> {
    for entry in &manifest.entries {
        let relative = entry.relative()?;
        let destination = destination_root.join(relative.as_path());
        crate::paths::ensure_existing_components_safe(destination_root, &destination)?;
        if !destination.is_file() {
            return Ok(false);
        }
        let (size, sha256) = hash_file(&destination)?;
        if size != entry.source_size || sha256 != entry.source_sha256 {
            return Ok(false);
        }
    }
    Ok(true)
}
