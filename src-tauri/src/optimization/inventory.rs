use std::{fs, io::Read, path::Path};

use sha2::{Digest, Sha256};

use crate::{
    error::{BackendError, BackendResult},
    paths::{
        canonical_directory, open_read_no_reparse_for, reject_reparse, NormalizedRelativePath,
    },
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
                let (size, sha256) = hash_file_in(&root, &path)?;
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

/// Hashes `path`, opened through the no-reparse helper so a symlink or junction swapped in
/// after the caller's component checks is rejected instead of followed (NS-6).
pub(super) fn hash_file_in(root: &Path, path: &Path) -> BackendResult<(u64, String)> {
    let mut file = open_read_no_reparse_for(root, path, "open")?;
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
        let (size, sha256) = hash_file_in(destination_root, &destination)?;
        if size != entry.source_size || sha256 != entry.source_sha256 {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::hash_file_in;

    #[test]
    fn hash_file_in_hashes_a_regular_file() {
        let temp = tempfile::TempDir::new().expect("temporary fixture should be created");
        let file = temp.path().join("a.txt");
        std::fs::write(&file, b"abc").expect("fixture should be written");

        let (size, hash) = hash_file_in(temp.path(), &file).expect("regular file should hash");

        assert_eq!(size, 3);
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hash_file_in_rejects_a_path_outside_the_root() {
        let temp = tempfile::TempDir::new().expect("temporary fixture should be created");
        let root = temp.path().join("root");
        std::fs::create_dir_all(&root).expect("root should be created");
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, b"secret").expect("fixture should be written");

        assert!(hash_file_in(&root, &outside).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn hash_file_in_rejects_a_symlinked_file_instead_of_following_it() {
        let temp = tempfile::TempDir::new().expect("temporary fixture should be created");
        let root = temp.path().join("root");
        std::fs::create_dir_all(&root).expect("root should be created");
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, b"secret").expect("fixture should be written");
        let link = root.join("link.txt");
        std::os::unix::fs::symlink(&outside, &link).expect("symlink should be created");

        assert!(hash_file_in(&root, &link).is_err());
    }
}
