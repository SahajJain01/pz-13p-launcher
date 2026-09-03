use std::{
    fs,
    fs::{File, OpenOptions},
    path::{Component, Path, PathBuf},
};

use crate::error::{BackendError, BackendResult};

pub(crate) const MODPACK_DIR: &str = "13thPandemic";
pub(crate) const LAUNCHER_DIR: &str = "Launcher";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct NormalizedRelativePath(PathBuf);

impl NormalizedRelativePath {
    pub(crate) fn parse(value: &str) -> BackendResult<Self> {
        let path = Path::new(value);
        let mut normalized = PathBuf::new();
        if value.is_empty() || path.is_absolute() {
            return Err(BackendError::InvalidPath(value.to_owned()));
        }
        for component in path.components() {
            match component {
                Component::Normal(part) => normalized.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(BackendError::InvalidPath(value.to_owned()));
                }
            }
        }
        if normalized.as_os_str().is_empty() {
            return Err(BackendError::InvalidPath(value.to_owned()));
        }
        Ok(Self(normalized))
    }

    pub(crate) fn from_path(path: &Path) -> BackendResult<Self> {
        Self::parse(&path.to_string_lossy())
    }

    pub(crate) fn as_path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn manifest_value(&self) -> String {
        self.0.to_string_lossy().replace('\\', "/")
    }
}

pub(crate) fn workshop_zomboid_root(workshop: &Path) -> PathBuf {
    workshop.join("mods").join(MODPACK_DIR).join("Zomboid")
}

#[cfg(test)]
pub(crate) fn optimization_source_root(workshop: &Path) -> PathBuf {
    workshop
        .join("mods")
        .join(MODPACK_DIR)
        .join("ProjectZomboid")
}

pub(crate) fn launcher_root(workshop: &Path) -> PathBuf {
    workshop.join("mods").join(MODPACK_DIR).join(LAUNCHER_DIR)
}

pub(crate) fn optimization_backup_root(workshop: &Path) -> PathBuf {
    launcher_root(workshop)
        .join("backup")
        .join("ProjectZomboid")
}

pub(crate) fn canonical_directory(path: &Path) -> BackendResult<PathBuf> {
    reject_reparse_chain(path)?;
    let canonical =
        fs::canonicalize(path).map_err(|error| BackendError::io("canonicalize", path, error))?;
    let metadata =
        fs::metadata(&canonical).map_err(|error| BackendError::io("inspect", &canonical, error))?;
    if !metadata.is_dir() {
        return Err(BackendError::InvalidPath(format!(
            "{} is not a directory",
            path.display()
        )));
    }
    Ok(canonical)
}

pub(crate) fn reject_reparse_tree(path: &Path) -> BackendResult<()> {
    reject_reparse(path)?;
    let metadata = fs::metadata(path).map_err(|error| BackendError::io("inspect", path, error))?;
    if metadata.is_dir() {
        let entries =
            fs::read_dir(path).map_err(|error| BackendError::io("scan directory", path, error))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| BackendError::io("scan directory entry", path, error))?;
            reject_reparse_tree(&entry.path())?;
        }
    }
    Ok(())
}

fn reject_reparse_chain(path: &Path) -> BackendResult<()> {
    walk_reparse_chain(path, reject_reparse)
}

pub(crate) fn walk_reparse_chain(
    path: &Path,
    mut inspect: impl FnMut(&Path) -> BackendResult<()>,
) -> BackendResult<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            other => {
                current.push(other.as_os_str());
                inspect(&current)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn root_identity(path: &Path) -> BackendResult<String> {
    Ok(canonical_directory(path)?
        .to_string_lossy()
        .replace('/', "\\"))
}

pub(crate) fn identities_match(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

pub(crate) fn ensure_existing_components_safe(root: &Path, target: &Path) -> BackendResult<()> {
    let relative = target.strip_prefix(root).map_err(|_| {
        BackendError::InvalidPath(format!("{} escapes {}", target.display(), root.display()))
    })?;
    let mut current = root.to_path_buf();
    reject_reparse(&current)?;
    for component in relative.components() {
        match component {
            Component::Normal(part) => current.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(BackendError::InvalidPath(target.display().to_string()));
            }
        }
        match fs::symlink_metadata(&current) {
            Ok(_) => reject_reparse(&current)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(BackendError::io("inspect", &current, error)),
        }
    }
    let canonical_root = fs::canonicalize(root)
        .map_err(|error| BackendError::io("canonicalize trusted root", root, error))?;
    let mut existing = target;
    while fs::symlink_metadata(existing).is_err() {
        existing = existing.parent().ok_or_else(|| {
            BackendError::InvalidPath(format!("{} has no trusted ancestor", target.display()))
        })?;
    }
    let canonical_existing = fs::canonicalize(existing)
        .map_err(|error| BackendError::io("canonicalize mutation ancestor", existing, error))?;
    if !canonical_existing.starts_with(&canonical_root) {
        return Err(BackendError::InvalidPath(format!(
            "{} resolves outside {}",
            target.display(),
            root.display()
        )));
    }
    Ok(())
}

pub(crate) fn open_read_no_reparse(root: &Path, path: &Path) -> BackendResult<File> {
    ensure_existing_components_safe(root, path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    set_open_reparse_point(&mut options);
    let file = options
        .open(path)
        .map_err(|error| BackendError::io("open source file", path, error))?;
    reject_open_handle_reparse(&file, path)?;
    ensure_existing_components_safe(root, path)?;
    Ok(file)
}

pub(crate) fn open_write_no_reparse(
    root: &Path,
    path: &Path,
    create_new: bool,
) -> BackendResult<File> {
    ensure_existing_components_safe(root, path)?;
    let mut options = OpenOptions::new();
    options.write(true);
    if create_new {
        options.create_new(true);
    } else {
        options.create(true);
    }
    set_open_reparse_point(&mut options);
    let file = options
        .open(path)
        .map_err(|error| BackendError::io("open destination file", path, error))?;
    reject_open_handle_reparse(&file, path)?;
    ensure_existing_components_safe(root, path)?;
    if !create_new {
        file.set_len(0)
            .map_err(|error| BackendError::io("truncate destination file", path, error))?;
    }
    Ok(file)
}

#[cfg(windows)]
fn set_open_reparse_point(options: &mut OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
}

#[cfg(not(windows))]
const fn set_open_reparse_point(_options: &mut OpenOptions) {}

fn reject_open_handle_reparse(file: &File, path: &Path) -> BackendResult<()> {
    let metadata = file
        .metadata()
        .map_err(|error| BackendError::io("inspect open file", path, error))?;
    if has_windows_reparse_attribute(&metadata) {
        Err(BackendError::InvalidPath(format!(
            "{} opened as a reparse point",
            path.display()
        )))
    } else {
        Ok(())
    }
}

pub(crate) fn reject_reparse(path: &Path) -> BackendResult<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(BackendError::io("inspect", path, error)),
    };
    if metadata.file_type().is_symlink() || has_windows_reparse_attribute(&metadata) {
        return Err(BackendError::InvalidPath(format!(
            "{} is a symbolic link, junction, or reparse point",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn has_windows_reparse_attribute(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
const fn has_windows_reparse_attribute(_metadata: &fs::Metadata) -> bool {
    false
}
