use std::{
    fs,
    fs::{File, OpenOptions},
    path::{Component, Path, PathBuf},
};

use crate::error::{BackendError, BackendResult};

const MODPACK_DIR: &str = "13thPandemic";
const LAUNCHER_DIR: &str = "Launcher";
const SYNC_STATE_DIR: &str = ".pack";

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

    /// `<root>/mods/13thPandemic`: the tree a release manifest addresses (and the Workshop
    /// import copies).
    pub(crate) fn pack_dir(&self) -> PathBuf {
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

    /// Pack sync state (`installed.json`, `index.json`, staging, journal): `<root>/.pack`,
    /// beside `mods/` and never inside the pack tree a manifest can address.
    pub(crate) fn sync_state_root(&self) -> PathBuf {
        self.root.join(SYNC_STATE_DIR)
    }

    /// The install location of a release-manifest path (`mods/13thPandemic/...`, `/`-separated,
    /// already validated by pack-core). Components are pushed one by one, so the result keeps
    /// the root's form: under a verbatim (`\\?\`) root on Windows no `/` reaches the OS,
    /// which would not treat it as a separator there.
    pub(crate) fn manifest_file(&self, manifest_path: &str) -> BackendResult<PathBuf> {
        pack_core::validate_manifest_path(manifest_path)
            .map_err(|error| BackendError::InvalidPath(format!("{manifest_path}: {error}")))?;
        Ok(self.push_components(manifest_path))
    }

    /// The install location of a directory on the way to a manifest path (`mods`,
    /// `mods/13thPandemic`, ...). Components must be plain names.
    pub(crate) fn manifest_dir(&self, directory: &str) -> BackendResult<PathBuf> {
        let plain = directory.split('/').all(|component| {
            !component.is_empty()
                && component != "."
                && component != ".."
                && !component.contains(['\\', ':'])
        });
        if !plain {
            return Err(BackendError::InvalidPath(directory.to_owned()));
        }
        Ok(self.push_components(directory))
    }

    fn push_components(&self, relative: &str) -> PathBuf {
        let mut path = self.root.clone();
        for component in relative.split('/') {
            path.push(component);
        }
        path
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
    // A canonical path contains no links, so when it lies textually below `root` it lies
    // below `root`'s real location. Callers holding an already canonical root (the sync
    // engine, under the maintenance lock) thereby skip one canonicalize per mutation; any
    // other root is canonicalized as before.
    if canonical_existing.starts_with(root) {
        return Ok(());
    }
    let canonical_root = fs::canonicalize(root)
        .map_err(|error| BackendError::io("canonicalize trusted root", root, error))?;
    if !canonical_existing.starts_with(&canonical_root) {
        return Err(BackendError::InvalidPath(format!(
            "{} resolves outside {}",
            target.display(),
            root.display()
        )));
    }
    Ok(())
}

/// The Windows verbatim (`\\?\`) form of an absolute path, so file APIs accept paths longer
/// than `MAX_PATH` (the real pack has 201-character relative paths under `%LOCALAPPDATA%`).
/// `C:\x` becomes `\\?\C:\x`, `\\server\share\x` becomes `\\?\UNC\server\share\x`; verbatim,
/// device and relative paths are returned unchanged, and `/` is rewritten to `\` because
/// verbatim paths are not normalized by the OS. Pure string logic, testable on every platform.
pub(crate) fn verbatim_path_string(path: &str) -> String {
    if path.starts_with(r"\\?\") || path.starts_with(r"\\.\") {
        return path.to_owned();
    }
    let path = path.replace('/', "\\");
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        format!(r"\\?\{path}")
    } else if let Some(unc) = path.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        path
    }
}

/// [`verbatim_path_string`] applied on Windows; other platforms have no `MAX_PATH`.
///
/// Known residual (FR-13): the conversion goes through `to_string_lossy`, so a path holding
/// unpaired UTF-16 surrogates (not valid Unicode) would be rewritten with U+FFFD and name a
/// different, normally missing, path; operations on it then fail (not found) rather than
/// touch the player's folder. Not reachable in practice: install roots are validated and
/// canonicalized before use, and the pack's own paths are printable ASCII.
pub(crate) fn long_path(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(verbatim_path_string(&path.to_string_lossy()))
    } else {
        path.to_path_buf()
    }
}

/// `create_dir_all` for a directory below `root`, refusing reparse points before and after.
pub(crate) fn create_dir_all_no_reparse(root: &Path, directory: &Path) -> BackendResult<()> {
    ensure_existing_components_safe(root, directory)?;
    fs::create_dir_all(directory)
        .map_err(|error| BackendError::io("create directory", directory, error))?;
    ensure_existing_components_safe(root, directory)?;
    let metadata = fs::symlink_metadata(directory)
        .map_err(|error| BackendError::io("inspect", directory, error))?;
    if !metadata.is_dir() {
        return Err(BackendError::InvalidPath(format!(
            "{} is not a directory",
            directory.display()
        )));
    }
    Ok(())
}

/// Atomically renames the regular file `from` to `to` (both below `root`), replacing an
/// existing regular file at `to`. Refuses when either is a link/reparse point or a directory.
/// A read-only destination (Workshop copies can carry the attribute) is made writable first.
pub(crate) fn rename_file_no_reparse(root: &Path, from: &Path, to: &Path) -> BackendResult<()> {
    ensure_existing_components_safe(root, from)?;
    ensure_existing_components_safe(root, to)?;
    require_regular_file(from)?;
    match fs::symlink_metadata(to) {
        Ok(metadata) => {
            reject_reparse(to)?;
            if !metadata.is_file() {
                return Err(BackendError::InvalidPath(format!(
                    "{} is not a regular file",
                    to.display()
                )));
            }
            if metadata.permissions().readonly() {
                make_writable(to, metadata)?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(BackendError::io("inspect", to, error)),
    }
    retry_sharing_violation(|| fs::rename(from, to))
        .map_err(|error| BackendError::io("move file into place", to, error))?;
    ensure_existing_components_safe(root, to)?;
    require_regular_file(to)
}

/// Windows fails a rename/remove of a file briefly held open by another process (antivirus
/// scanning a file that was just written, the search indexer) with `ERROR_ACCESS_DENIED` (5),
/// `ERROR_SHARING_VIOLATION` (32) or `ERROR_LOCK_VIOLATION` (33). Only 5 maps to
/// `PermissionDenied`; std reports 32 and 33 as an uncategorized kind, so the raw codes are
/// matched. Retries for up to ~2 s.
pub(crate) fn retry_sharing_violation<T>(
    mut operation: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut attempts = 0;
    loop {
        match operation() {
            Err(error) if cfg!(windows) && is_sharing_violation(&error) && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// Windows error codes worth retrying (see [`retry_sharing_violation`]). Pure, so it is
/// tested on every platform; only Windows acts on it.
fn is_sharing_violation(error: &std::io::Error) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    error.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(
            error.raw_os_error(),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        )
}

/// Removes the regular file `path` below `root`. A missing file is not an error (idempotent
/// replays); a directory, link or reparse point is refused.
pub(crate) fn remove_file_no_reparse(root: &Path, path: &Path) -> BackendResult<bool> {
    ensure_existing_components_safe(root, path)?;
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(BackendError::io("inspect", path, error)),
    };
    reject_reparse(path)?;
    if !metadata.is_file() {
        return Err(BackendError::InvalidPath(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    if metadata.permissions().readonly() {
        make_writable(path, metadata)?;
    }
    retry_sharing_violation(|| fs::remove_file(path))
        .map_err(|error| BackendError::io("remove file", path, error))?;
    ensure_existing_components_safe(root, path)?;
    Ok(true)
}

/// Removes the empty directory `path` below `root` (`remove_dir` fails on a non-empty one).
pub(crate) fn remove_empty_dir_no_reparse(root: &Path, path: &Path) -> BackendResult<()> {
    ensure_existing_components_safe(root, path)?;
    reject_reparse(path)?;
    fs::remove_dir(path)
        .map_err(|error| BackendError::io("remove empty directory", path, error))?;
    ensure_existing_components_safe(root, path)
}

fn require_regular_file(path: &Path) -> BackendResult<()> {
    reject_reparse(path)?;
    let metadata =
        fs::symlink_metadata(path).map_err(|error| BackendError::io("inspect", path, error))?;
    if metadata.is_file() {
        Ok(())
    } else {
        Err(BackendError::InvalidPath(format!(
            "{} is not a regular file",
            path.display()
        )))
    }
}

#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(path: &Path, metadata: fs::Metadata) -> BackendResult<()> {
    // Only reached for a verified regular file (never a link), so this cannot redirect.
    let mut permissions = metadata.permissions();
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions)
        .map_err(|error| BackendError::io("clear read-only attribute", path, error))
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

/// Whether `metadata` (from `symlink_metadata`) describes a symlink, junction or other
/// reparse point.
pub(crate) fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink() || has_windows_reparse_attribute(metadata)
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

#[cfg(test)]
mod long_path_tests {
    use std::path::Path;

    use super::{is_sharing_violation, verbatim_path_string, PackRoot};

    #[test]
    fn sharing_violation_codes_are_retryable() {
        for code in [5, 32, 33] {
            assert!(is_sharing_violation(&std::io::Error::from_raw_os_error(
                code
            )));
        }
        assert!(is_sharing_violation(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
        assert!(!is_sharing_violation(&std::io::Error::from(
            std::io::ErrorKind::NotFound
        )));
        assert!(!is_sharing_violation(&std::io::Error::from_raw_os_error(2)));
    }

    #[test]
    fn verbatim_form_covers_drive_unc_and_existing_prefixes() {
        assert_eq!(
            verbatim_path_string(r"C:\Users\p\AppData\Local\13thPandemic"),
            r"\\?\C:\Users\p\AppData\Local\13thPandemic"
        );
        assert_eq!(verbatim_path_string("C:/a/b"), r"\\?\C:\a\b");
        assert_eq!(
            verbatim_path_string(r"\\server\share\pz"),
            r"\\?\UNC\server\share\pz"
        );
        assert_eq!(verbatim_path_string(r"\\?\C:\x"), r"\\?\C:\x");
        assert_eq!(verbatim_path_string(r"\\.\pipe\x"), r"\\.\pipe\x");
        assert_eq!(verbatim_path_string(r"relative\x"), r"relative\x");
    }

    // The real pack's longest relative path is 201 characters; under a verbatim root every
    // component must be pushed separately because `/` is not a separator there.
    #[test]
    fn manifest_paths_are_built_component_by_component() {
        let long_name = format!("{}.lua", "x".repeat(150));
        let relative = format!("mods/13thPandemic/Zomboid/Mods/SomeMod/media/lua/{long_name}");
        assert!(relative.len() > 200);
        let root = PackRoot::from_workshop(Path::new("/install/root"));
        let built = root.manifest_file(&relative).unwrap();
        assert_eq!(built.components().count(), 3 + relative.split('/').count());
        assert!(built.ends_with(&relative));
        assert!(root
            .manifest_file("mods/13thPandemic/Launcher/optimizations.json")
            .is_err());
        assert!(root.manifest_file("mods/13thPandemic/../x").is_err());
        assert!(root.manifest_dir("mods/13thPandemic").is_ok());
        assert!(root.manifest_dir("mods/../x").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_long_paths_use_backslashes_only() {
        let root = PackRoot::from_workshop(&super::long_path(Path::new(
            r"C:\Users\player\AppData\Local\13thPandemic",
        )));
        let built = root
            .manifest_file(&format!("mods/13thPandemic/Zomboid/{}", "y".repeat(240)))
            .unwrap();
        let text = built.to_string_lossy();
        assert!(text.starts_with(r"\\?\C:\"));
        assert!(!text.contains('/'));
    }
}
