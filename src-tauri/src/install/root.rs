//! Choosing and validating the launcher-owned install root (spec "Install root and layout").
//!
//! A candidate must be an absolute path on a local fixed drive (no UNC, device or verbatim
//! form, not a drive root), with no link/junction/reparse point anywhere along its existing
//! chain, outside the Steam libraries, the Game folder, the Workshop item, Program Files, the
//! Windows folder and recognisable cloud-sync folders, and either empty, missing, already a
//! launcher install (`.pack/installed.json`), or the root already configured. Only then is it
//! created. Changing the root after an install exists is refused (spec non-goal).
use std::{
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
};

use crate::{
    discovery,
    error::{BackendError, BackendResult},
    ipc_error::ErrorCode,
    paths::{
        canonical_directory, create_dir_all_no_reparse, identities_match, is_link_or_reparse,
        reject_reparse, walk_reparse_chain, PackRoot,
    },
    sync,
};

/// Folders an install root must stay away from.
#[derive(Clone, Debug, Default)]
pub(crate) struct ForbiddenRoots {
    /// Must not overlap in either direction (Steam libraries, the Game folder, the Workshop
    /// item): Steam owns and rewrites them, and optimization refuses overlapping roots.
    pub(crate) overlap: Vec<PathBuf>,
    /// Must not contain the root (Program Files, the Windows folder, cloud-sync folders).
    pub(crate) containing: Vec<PathBuf>,
}

impl ForbiddenRoots {
    /// The folders detected on this machine.
    pub(crate) fn detect() -> Self {
        let steam_root = discovery::steam_root();
        let mut overlap: Vec<PathBuf> = discovery::parse_libraryfolders(&steam_root)
            .into_iter()
            .filter_map(|steamapps| steamapps.parent().map(Path::to_path_buf))
            .collect();
        overlap.extend(crate::roots::game_root());
        overlap.extend(crate::roots::detected_workshop());
        let containing = [
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramW6432",
            "SystemRoot",
            "windir",
            "OneDrive",
            "OneDriveConsumer",
            "OneDriveCommercial",
        ]
        .iter()
        .filter_map(std::env::var_os)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .collect();
        Self {
            overlap,
            containing,
        }
    }
}

/// Folder names of common sync clients; a root below one is refused (placeholders and
/// background uploads of a 10 GB pack break sync and fill the player's cloud quota).
fn is_cloud_sync_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("onedrive")
        || matches!(
            name.as_str(),
            "dropbox" | "google drive" | "my drive" | "iclouddrive" | "icloud drive"
        )
}

/// The user-facing form of a canonical path (`\\?\C:\x` → `C:\x`).
pub(crate) fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => text.into_owned(),
    }
}

/// True when `inner` equals `outer` or lies below it (component-wise, Windows case rules).
pub(crate) fn is_within(inner: &Path, outer: &Path) -> bool {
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

/// Best canonical form of a possibly missing path: the deepest existing ancestor is
/// canonicalized and the missing components are appended.
fn resolve(path: &Path) -> BackendResult<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing: Vec<OsString> = Vec::new();
    loop {
        match fs::symlink_metadata(&existing) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = existing.file_name().map(ToOwned::to_owned).ok_or_else(|| {
                    BackendError::Refused(
                        ErrorCode::InvalidPath,
                        format!("{} has no existing ancestor", path.display()),
                    )
                })?;
                missing.push(name);
                if !existing.pop() {
                    return Err(BackendError::Refused(
                        ErrorCode::InvalidPath,
                        path.display().to_string(),
                    ));
                }
            }
            Err(error) => return Err(BackendError::io("inspect", &existing, error)),
        }
    }
    let mut resolved = fs::canonicalize(&existing)
        .map_err(|error| BackendError::io("canonicalize", &existing, error))?;
    if !resolved.is_dir() {
        return Err(BackendError::Refused(
            ErrorCode::InvalidPath,
            format!("{} is not a folder", existing.display()),
        ));
    }
    for name in missing.into_iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

fn resolve_forbidden(path: &Path) -> Option<PathBuf> {
    resolve(path).ok().or_else(|| Some(path.to_path_buf()))
}

/// Absolute, on a local disk drive, plain components only, and not a drive/filesystem root.
fn check_shape(path: &Path) -> BackendResult<()> {
    let refuse = |why: &str| {
        Err(BackendError::Refused(
            ErrorCode::InvalidPath,
            format!(
                "{}: {why}",
                if path.as_os_str().is_empty() {
                    "(empty)".to_owned()
                } else {
                    path.display().to_string()
                }
            ),
        ))
    };
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return refuse("choose an absolute folder path");
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        match path.components().next() {
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => {}
            _ => {
                return refuse(
                    "choose a folder on a local drive (network and device paths are not supported)",
                )
            }
        }
        if !windows_drive::is_fixed(path) {
            return refuse("choose a folder on a local fixed drive (not removable or network)");
        }
    }
    let mut normal = 0;
    for component in path.components() {
        match component {
            Component::Normal(_) => normal += 1,
            Component::Prefix(_) | Component::RootDir => {}
            Component::CurDir | Component::ParentDir => {
                return refuse("the path must not contain . or .. components")
            }
        }
    }
    if normal == 0 {
        return refuse("choose a folder, not the root of a drive");
    }
    Ok(())
}

#[cfg(windows)]
mod windows_drive {
    use std::{
        os::windows::ffi::OsStrExt,
        path::{Component, Path},
    };

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root_path_name: *const u16) -> u32;
    }

    const DRIVE_FIXED: u32 = 3;

    pub(super) fn is_fixed(path: &Path) -> bool {
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let mut root: Vec<u16> = prefix.as_os_str().encode_wide().collect();
        root.extend("\\".encode_utf16());
        root.push(0);
        // SAFETY: `root` is a NUL-terminated UTF-16 string that outlives the call.
        unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
    }
}

/// Whether `root` holds launcher sync state (`.pack/installed.json`).
pub(crate) fn has_installed_state(root: &Path) -> BackendResult<bool> {
    let marker = PackRoot::from_workshop(root)
        .sync_state_root()
        .join("installed.json");
    match fs::symlink_metadata(&marker) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(BackendError::io("inspect", &marker, error)),
    }
}

/// Validates `candidate` without creating anything and returns its resolved form.
/// `configured` is the root already in the settings (accepted even when not empty).
pub(crate) fn validate_candidate(
    candidate: &Path,
    configured: Option<&Path>,
    forbidden: &ForbiddenRoots,
) -> BackendResult<PathBuf> {
    check_shape(candidate)?;
    walk_reparse_chain(candidate, reject_reparse)?;
    let resolved = resolve(candidate)?;
    for component in resolved.components() {
        if let Component::Normal(name) = component {
            if is_cloud_sync_name(&name.to_string_lossy()) {
                return Err(BackendError::Refused(
                    ErrorCode::InvalidPath,
                    format!(
                        "{}: choose a folder outside cloud-sync folders such as OneDrive",
                        candidate.display()
                    ),
                ));
            }
        }
    }
    for root in forbidden
        .overlap
        .iter()
        .filter_map(|p| resolve_forbidden(p))
    {
        if is_within(&resolved, &root) || is_within(&root, &resolved) {
            return Err(BackendError::Refused(
                ErrorCode::InvalidPath,
                format!(
                    "{} overlaps {}; choose a folder outside Steam and the game",
                    candidate.display(),
                    display_path(&root)
                ),
            ));
        }
    }
    for root in forbidden
        .containing
        .iter()
        .filter_map(|p| resolve_forbidden(p))
    {
        if is_within(&resolved, &root) {
            return Err(BackendError::Refused(
                ErrorCode::InvalidPath,
                format!(
                    "{} is inside {}; choose another folder",
                    candidate.display(),
                    display_path(&root)
                ),
            ));
        }
    }
    match fs::symlink_metadata(&resolved) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(BackendError::io("inspect", &resolved, error)),
        Ok(metadata) if !metadata.is_dir() => {
            return Err(BackendError::Refused(
                ErrorCode::InvalidPath,
                format!("{} is not a folder", candidate.display()),
            ))
        }
        Ok(_) => {
            let same_as_configured = configured
                .and_then(|configured| resolve(configured).ok())
                .is_some_and(|configured| {
                    identities_match(&configured.to_string_lossy(), &resolved.to_string_lossy())
                });
            // Empty folders and a bare maintenance lock count as empty (a root chosen
            // earlier and then replaced may be chosen again).
            let empty = !holds_content(&resolved)?;
            if !(empty || same_as_configured || has_installed_state(&resolved)?) {
                return Err(BackendError::Refused(
                    ErrorCode::RootNotEmpty,
                    format!(
                    "{} is not empty; choose an empty folder or an existing 13th Pandemic install",
                    candidate.display()
                ),
                ));
            }
        }
    }
    Ok(resolved)
}

/// Validates, creates and re-checks `candidate`; returns its canonical form.
///
/// Missing folders are created one component at a time below the deepest existing
/// ancestor, refusing links before and after each step. The created root is then validated
/// again in full (no link along the chain, empty or an install, outside forbidden roots) and
/// must canonicalize to the resolved path, so a folder swapped in meanwhile is never used.
pub(crate) fn create_root(
    candidate: &Path,
    configured: Option<&Path>,
    forbidden: &ForbiddenRoots,
) -> BackendResult<PathBuf> {
    let resolved = validate_candidate(candidate, configured, forbidden)?;
    let mut ancestor = resolved.as_path();
    while fs::symlink_metadata(ancestor).is_err() {
        ancestor = ancestor.parent().ok_or_else(|| {
            BackendError::Refused(
                ErrorCode::InvalidPath,
                format!("{} has no existing ancestor", resolved.display()),
            )
        })?;
    }
    create_dir_all_no_reparse(ancestor, &resolved)?;
    let revalidated = validate_candidate(&resolved, configured, forbidden)?;
    walk_reparse_chain(&resolved, reject_reparse)?;
    let canonical = canonical_directory(&resolved)?;
    if !identities_match(&canonical.to_string_lossy(), &resolved.to_string_lossy())
        || !identities_match(&canonical.to_string_lossy(), &revalidated.to_string_lossy())
    {
        return Err(BackendError::Refused(
            ErrorCode::InvalidPath,
            format!(
                "{} resolved to {} after creation",
                resolved.display(),
                canonical.display()
            ),
        ));
    }
    Ok(canonical)
}

/// Whether `root` (an existing plain folder) holds anything beyond empty folders and the
/// maintenance lock file (`mods/13thPandemic/Launcher/maintenance.lock`, created by any
/// command that merely looked at the root). Links count as content. Stops at the first hit.
fn holds_content(root: &Path) -> BackendResult<bool> {
    let lock_file = PackRoot::from_workshop(root)
        .launcher_root()
        .join(crate::lock::LOCK_FILE);
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)
            .map_err(|error| BackendError::io("scan directory", &directory, error))?
        {
            let path = entry
                .map_err(|error| BackendError::io("scan directory", &directory, error))?
                .path();
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| BackendError::io("inspect", &path, error))?;
            if is_link_or_reparse(&metadata) {
                return Ok(true);
            }
            if metadata.is_dir() {
                pending.push(path);
            } else if !(metadata.is_file() && path == lock_file) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Review I-1: the configured root may be replaced only while it is missing or empty
/// (see [`holds_content`]). Anything else (`.pack/` sync state, imported or downloaded pack
/// files, saves, optimization manifests, backups, pending or Delete Everything markers,
/// links) would become unreachable from the launcher once the trust anchor moves.
pub(crate) fn ensure_replaceable(current: &Path) -> BackendResult<()> {
    let refuse = || {
        Err(BackendError::Refused(
            ErrorCode::RootNotEmpty,
            format!(
            "The install folder {} is not empty (it holds modpack files, saves or launcher state); the install folder can only be changed while the current one is empty or missing",
            current.display()
        )))
    };
    let metadata = match fs::symlink_metadata(current) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(BackendError::io("inspect", current, error)),
        Ok(metadata) => metadata,
    };
    if is_link_or_reparse(&metadata) || !metadata.is_dir() || holds_content(current)? {
        return refuse();
    }
    Ok(())
}

/// `choose_install_root`: refuses to replace a configured root that is not empty (see
/// [`ensure_replaceable`]), then validates and creates the new root. Returns the path to
/// store (user-facing canonical form).
pub(crate) fn choose(
    candidate: &Path,
    configured: Option<&Path>,
    forbidden: &ForbiddenRoots,
) -> BackendResult<PathBuf> {
    if let Some(current) = configured {
        let same = resolve(current)
            .ok()
            .zip(resolve(candidate).ok())
            .is_some_and(|(current, candidate)| {
                identities_match(&current.to_string_lossy(), &candidate.to_string_lossy())
            });
        if !same {
            ensure_replaceable(current)?;
        }
    }
    let canonical = create_root(candidate, configured, forbidden)?;
    Ok(PathBuf::from(display_path(&canonical)))
}

/// The configured root, ready for `sync`: created again (after full validation) if the
/// player deleted it; otherwise checked for links and canonicalized.
pub(crate) fn ensure_root(configured: &Path, forbidden: &ForbiddenRoots) -> BackendResult<PathBuf> {
    match fs::symlink_metadata(configured) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            create_root(configured, Some(configured), forbidden)
        }
        Err(error) => Err(BackendError::io("inspect", configured, error)),
        Ok(_) => {
            walk_reparse_chain(configured, reject_reparse)?;
            canonical_directory(configured)
        }
    }
}

/// Installed release summary for status display (no lock; works while the game runs).
pub(crate) fn installed_summary(
    root: Option<&Path>,
) -> BackendResult<Option<sync::InstalledState>> {
    match root {
        Some(root) => sync::installed_release(root),
        None => Ok(None),
    }
}
