use std::{
    fs,
    fs::{File, OpenOptions},
    path::{Component, Path, PathBuf},
};

use crate::error::{BackendError, BackendResult};

const MODPACK_DIR: &str = "13thPandemic";
const LAUNCHER_DIR: &str = "Launcher";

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

/// The installed pack and the single source of its on-disk layout (AR-9, SEAM-1).
///
/// `root` is the trust anchor every mutation is checked from: today the Steam Workshop item
/// directory, later the launcher-owned install root, whose layout mirrors the Workshop item.
/// Every derived path is `<root>/mods/13thPandemic/...` and byte-identical to the paths the
/// launcher has always used. Construction does no I/O; callers decide when to canonicalize.
#[derive(Clone, Debug)]
pub(crate) struct PackRoot {
    root: PathBuf,
}

impl PackRoot {
    pub(crate) fn from_workshop(workshop: &Path) -> Self {
        Self {
            root: workshop.to_path_buf(),
        }
    }

    /// The trust anchor (the directory supplied as `workshopPath` over IPC).
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    fn pack_dir(&self) -> PathBuf {
        self.root.join("mods").join(MODPACK_DIR)
    }

    /// The Data folder, also passed to Project Zomboid as `-cachedir`.
    pub(crate) fn data_root(&self) -> PathBuf {
        self.pack_dir().join("Zomboid")
    }

    /// The required optimization ZIP (`Launcher.xml`), beside Data and outside cleanup.
    pub(crate) fn archive_path(&self) -> PathBuf {
        self.pack_dir().join("Launcher.xml")
    }

    /// Launcher-owned state: maintenance lock, markers, manifest, owner sidecar and backups.
    pub(crate) fn launcher_root(&self) -> PathBuf {
        self.pack_dir().join(LAUNCHER_DIR)
    }

    pub(crate) fn backup_root(&self) -> PathBuf {
        self.launcher_root().join("backup").join("ProjectZomboid")
    }

    /// The legacy directory optimization source; only the directory-source test double uses it.
    #[cfg(test)]
    pub(crate) fn legacy_source_root(&self) -> PathBuf {
        self.pack_dir().join("ProjectZomboid")
    }

    /// The key launcher preferences are stored under (AR-10): today the canonical root
    /// identity, lower-cased on Windows. Moving the pack to a launcher-owned root changes
    /// this one function (plus a one-time key migration), not the settings store.
    pub(crate) fn settings_key(&self) -> BackendResult<String> {
        let identity = root_identity(&self.root)?;
        Ok(if cfg!(windows) {
            identity.to_lowercase()
        } else {
            identity
        })
    }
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

/// Rejects `path` and every descendant that is a symlink, junction or reparse point.
///
/// The walk is iterative (heap-allocated work list) so arbitrarily deep Data trees cannot
/// overflow the stack of the blocking worker thread (NS-14).
pub(crate) fn reject_reparse_tree(path: &Path) -> BackendResult<()> {
    reject_reparse(path)?;
    let metadata = fs::metadata(path).map_err(|error| BackendError::io("inspect", path, error))?;
    if !metadata.is_dir() {
        return Ok(());
    }
    let mut pending = vec![path.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory)
            .map_err(|error| BackendError::io("scan directory", &directory, error))?;
        for entry in entries {
            let entry = entry
                .map_err(|error| BackendError::io("scan directory entry", &directory, error))?;
            let entry_path = entry.path();
            reject_reparse(&entry_path)?;
            let file_type = entry
                .file_type()
                .map_err(|error| BackendError::io("inspect", &entry_path, error))?;
            if file_type.is_dir() {
                pending.push(entry_path);
            }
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

/// True when one canonical root contains (or equals) the other, compared component by
/// component with the same case rules as [`identities_match`].
pub(crate) fn roots_overlap(left: &Path, right: &Path) -> bool {
    fn contains(outer: &Path, inner: &Path) -> bool {
        let mut inner = inner.components();
        outer.components().all(|component| {
            inner.next().is_some_and(|other| {
                identities_match(
                    &component.as_os_str().to_string_lossy(),
                    &other.as_os_str().to_string_lossy(),
                )
            })
        })
    }
    contains(left, right) || contains(right, left)
}

/// Checks that every existing component of `target` below `root` is a plain directory or
/// file and that the deepest existing ancestor resolves inside `root`.
///
/// Residual risk (NS-5): callers use an "ensure -> act -> ensure" pattern around path-based
/// mutations (`create_dir_all`, `rename`, `remove_file`, `remove_dir_all`, and
/// `open_write_no_reparse`'s `create`). A local attacker who swaps a component for a
/// junction between the first check and the operation is detected by the second check,
/// but the operation itself may already have touched the redirected location (for example
/// creating an empty file). Closing this window needs handle-relative operations
/// (`cap-std` `Dir` or `NtCreateFile` with `RootDirectory`) for the Game root.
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
    loop {
        match fs::symlink_metadata(existing) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                existing = existing.parent().ok_or_else(|| {
                    BackendError::InvalidPath(format!(
                        "{} has no trusted ancestor",
                        target.display()
                    ))
                })?;
            }
            Err(error) => return Err(BackendError::io("inspect", existing, error)),
        }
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
    open_read_no_reparse_for(root, path, "open source file")
}

pub(crate) fn open_read_no_reparse_for(
    root: &Path,
    path: &Path,
    operation: &'static str,
) -> BackendResult<File> {
    ensure_existing_components_safe(root, path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    set_open_reparse_point(&mut options);
    let file = options
        .open(path)
        .map_err(|error| BackendError::io(operation, path, error))?;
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
pub(crate) fn set_open_reparse_point(options: &mut OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
}

#[cfg(not(windows))]
pub(crate) const fn set_open_reparse_point(_options: &mut OpenOptions) {}

pub(crate) fn reject_open_handle_reparse(file: &File, path: &Path) -> BackendResult<()> {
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
