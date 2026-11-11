//! Choosing and validating the launcher-owned install root (spec "Install root and layout").
//!
//! A candidate must be an absolute path on a local fixed drive (`C:\x` or its verbatim form
//! `\\?\C:\x`; no UNC, device or other verbatim form, not a drive root), with no
//! link/junction/reparse point anywhere along its existing chain, outside the Steam
//! libraries, the Game folder, the Workshop item, Program Files, the Windows folder and
//! recognisable cloud-sync folders, and either empty, missing, already a launcher install
//! (`.pack/installed.json`), or the root already configured. Only then is it created.
//! Changing the root after an install exists is refused (spec non-goal).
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
        canonical_directory, identities_match, is_link_or_reparse, reject_reparse,
        walk_reparse_chain, PackRoot,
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
    normalize_verbatim(&path.to_string_lossy())
}

/// Drops the verbatim prefix `fs::canonicalize` adds on Windows: `\\?\C:\x` → `C:\x` and
/// `\\?\UNC\server\share` → `\\server\share`. Other text is returned unchanged. Paths are
/// compared in this form (review N-1), so a canonical path and the path the player typed
/// match.
pub(crate) fn normalize_verbatim(text: &str) -> String {
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        Some(rest)
            if rest
                .get(..4)
                .is_some_and(|unc| unc.eq_ignore_ascii_case(r"UNC\")) =>
        {
            format!(r"\\{}", &rest[4..])
        }
        _ => text.to_owned(),
    }
}

/// Whether two paths name the same folder, compared in normalized form with Windows case
/// rules (both should already be canonical or resolved).
fn same_identity(left: &Path, right: &Path) -> bool {
    identities_match(&display_path(left), &display_path(right))
}

/// True when `inner` equals `outer` or lies below it (component-wise, Windows case rules,
/// verbatim prefixes normalized so `\\?\C:\x` lies within `C:\`).
pub(crate) fn is_within(inner: &Path, outer: &Path) -> bool {
    let inner = PathBuf::from(display_path(inner));
    let outer = PathBuf::from(display_path(outer));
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

/// Why a path is refused as an install root (the shape rules).
const NOT_ABSOLUTE: &str = "choose an absolute folder path";
#[cfg(any(windows, test))]
const NOT_LOCAL: &str =
    "choose a folder on a local drive (network and device paths are not supported)";
const DOT_COMPONENT: &str = "the path must not contain . or .. components";
const DRIVE_ROOT: &str = "choose a folder, not the root of a drive";
#[cfg(any(windows, test))]
const EMPTY_COMPONENT: &str =
    "a \\\\?\\ path must not contain empty folder names (two separators in a row)";
#[cfg(any(windows, test))]
const BAD_NAME: &str = "folder names must not end in a dot or space, contain any of < > : \" / \\ | ? * or be a reserved device name such as CON or NUL";

#[cfg(any(windows, test))]
/// The Windows shape rules over a path string, independent of the host (review N-1: unit
/// tested on Linux with Windows inputs). Accepts `X:\…` and the verbatim disk form
/// `\\?\X:\…` that `fs::canonicalize` returns; refuses UNC (`\\server\share`,
/// `\\?\UNC\…`), device (`\\.\…`) and other verbatim forms, relative and drive-relative
/// paths (`x`, `\x`, `C:x`), `.`/`..` components, a bare drive root, and names Windows
/// would alter or reserve (trailing dot or space, `<>:"/\|?*`, control characters, `CON`,
/// `NUL`, `COM1`…). Returns the upper-case drive letter.
pub(crate) fn windows_shape(text: &str) -> Result<char, &'static str> {
    let (rest, verbatim) = match text.strip_prefix(r"\\?\") {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    let is_separator = |c: char| c == '\\' || (!verbatim && c == '/');
    if !verbatim && text.chars().take(2).all(is_separator) && text.len() >= 2 {
        return Err(NOT_LOCAL);
    }
    let drive = match rest.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => letter.to_ascii_uppercase() as char,
        _ if verbatim => return Err(NOT_LOCAL),
        _ => return Err(NOT_ABSOLUTE),
    };
    let tail = &rest[2..];
    if !tail.starts_with(is_separator) {
        return Err(NOT_ABSOLUTE);
    }
    let mut names = 0;
    let components: Vec<&str> = tail.split(is_separator).collect();
    // The verbatim form is passed to NT unchanged, so an empty component (`\\?\C:\x\\y`)
    // is not collapsed and every later file system call fails (review NB-2). The single
    // leading empty component is the separator after the drive; one trailing separator is
    // allowed.
    if verbatim {
        let inner = &components[1..components.len().saturating_sub(1).max(1)];
        if inner.iter().any(|name| name.is_empty()) {
            return Err(EMPTY_COMPONENT);
        }
    }
    for name in components.into_iter().filter(|name| !name.is_empty()) {
        if name == "." || name == ".." {
            return Err(DOT_COMPONENT);
        }
        if name.ends_with(['.', ' '])
            || name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
            || name.chars().any(char::is_control)
            || is_reserved_device_name(name)
        {
            return Err(BAD_NAME);
        }
        names += 1;
    }
    if names == 0 {
        return Err(DRIVE_ROOT);
    }
    Ok(drive)
}

#[cfg(any(windows, test))]
/// Reserved device names, with or without an extension: `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`,
/// `CONOUT$`, `COM0`–`COM9`, `LPT0`–`LPT9` and the superscript forms `COM¹`…`LPT³` (review
/// NB-1). The single rule shared with manifest paths (`pack_core::is_reserved_name`).
fn is_reserved_device_name(name: &str) -> bool {
    pack_core::is_reserved_name(name)
}

/// Absolute, on a local disk drive, plain components only, and not a drive/filesystem root.
/// On Windows this is [`windows_shape`] plus a fixed-drive check; it accepts the verbatim
/// form, so canonical paths can be validated again after creation.
fn check_shape(path: &Path) -> BackendResult<()> {
    let refuse = |why: &str| {
        Err(BackendError::Refused(
            ErrorCode::InvalidPath,
            format!(
                "{}: {why}",
                if path.as_os_str().is_empty() {
                    "(empty)".to_owned()
                } else {
                    display_path(path)
                }
            ),
        ))
    };
    #[cfg(windows)]
    {
        let drive = match windows_shape(&path.to_string_lossy()) {
            Ok(drive) => drive,
            Err(why) => return refuse(why),
        };
        if !windows_drive::is_fixed(drive) {
            return refuse("choose a folder on a local fixed drive (not removable or network)");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if path.as_os_str().is_empty() || !path.is_absolute() {
            return refuse(NOT_ABSOLUTE);
        }
        let mut normal = 0;
        for component in path.components() {
            match component {
                Component::Normal(_) => normal += 1,
                Component::Prefix(_) | Component::RootDir => {}
                Component::CurDir | Component::ParentDir => return refuse(DOT_COMPONENT),
            }
        }
        if normal == 0 {
            return refuse(DRIVE_ROOT);
        }
        Ok(())
    }
}

#[cfg(windows)]
mod windows_drive {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root_path_name: *const u16) -> u32;
    }

    const DRIVE_FIXED: u32 = 3;

    /// Whether `X:\` is a fixed drive (`drive` from [`super::windows_shape`]).
    pub(super) fn is_fixed(drive: char) -> bool {
        let mut root: Vec<u16> = format!("{drive}:\\").encode_utf16().collect();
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
                .is_some_and(|configured| same_identity(&configured, &resolved));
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
/// ancestor ([`create_missing_components`]). The player's path is then validated again in
/// full (shape, no link along the chain, empty or an install, outside forbidden roots), the
/// canonical result must pass the shape check too (review N-1: on Windows it is the verbatim
/// `\\?\C:\…` form) and must name the resolved folder, so a folder swapped in meanwhile is
/// never used.
pub(crate) fn create_root(
    candidate: &Path,
    configured: Option<&Path>,
    forbidden: &ForbiddenRoots,
) -> BackendResult<PathBuf> {
    let resolved = validate_candidate(candidate, configured, forbidden)?;
    create_missing_components(&resolved)?;
    let revalidated = validate_candidate(candidate, configured, forbidden)?;
    let canonical = canonical_directory(&resolved)?;
    check_shape(&canonical)?;
    if !same_identity(&canonical, &resolved) || !same_identity(&canonical, &revalidated) {
        return Err(BackendError::Refused(
            ErrorCode::InvalidPath,
            format!(
                "{} resolved to {} after creation",
                display_path(&resolved),
                display_path(&canonical)
            ),
        ));
    }
    Ok(canonical)
}

/// Creates the missing folders of `target` with one `create_dir` per component (review
/// N-4). The existing ancestor chain is checked for links first; after each step the new
/// component must be a plain folder (not a link, junction or reparse point) and the whole
/// chain up to it is checked again. Residual: a parent swapped for a junction between two
/// steps can still receive one empty folder at the junction target before the next check
/// refuses; nothing else is created through it.
fn create_missing_components(target: &Path) -> BackendResult<()> {
    let mut ancestor = target;
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ancestor = ancestor.parent().ok_or_else(|| {
                    BackendError::Refused(
                        ErrorCode::InvalidPath,
                        format!("{} has no existing ancestor", display_path(target)),
                    )
                })?;
            }
            Err(error) => return Err(BackendError::io("inspect", ancestor, error)),
        }
    }
    walk_reparse_chain(ancestor, reject_reparse)?;
    let missing = target
        .strip_prefix(ancestor)
        .map_err(|_| BackendError::Refused(ErrorCode::InvalidPath, display_path(target)))?;
    let mut current = ancestor.to_path_buf();
    for component in missing.components() {
        let Component::Normal(name) = component else {
            return Err(BackendError::Refused(
                ErrorCode::InvalidPath,
                format!(
                    "{}: the path must not contain . or .. components",
                    display_path(target)
                ),
            ));
        };
        current.push(name);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(BackendError::io("create directory", &current, error)),
        }
        let metadata = fs::symlink_metadata(&current)
            .map_err(|error| BackendError::io("inspect", &current, error))?;
        if is_link_or_reparse(&metadata) || !metadata.is_dir() {
            return Err(BackendError::InvalidPath(format!(
                "{} is not a plain folder",
                current.display()
            )));
        }
        walk_reparse_chain(&current, reject_reparse)?;
    }
    Ok(())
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
            .is_some_and(|(current, candidate)| same_identity(&current, &candidate));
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
        Some(root) => sync::installed_release_for_status(root),
        None => Ok(None),
    }
}
