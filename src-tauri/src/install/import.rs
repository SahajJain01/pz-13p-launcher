//! One-time migration from the Steam Workshop item (spec "Migration from Workshop").
//!
//! 1. The Workshop copy must carry no optimization state (committed, pending or half-cleaned):
//!    otherwise the import refuses and the player first undoes it on the Workshop copy with
//!    the existing restore code (`restore_optimizations` / Delete Everything, which accept the
//!    detected Workshop item for exactly this). No safety state is ever moved.
//! 2. `mods/13thPandemic/**` is copied into the install root, except the `Launcher/` state
//!    folder. Links, junctions and reparse points are never followed (they are skipped), and
//!    every destination write goes through the reparse-safe `paths` helpers below the
//!    canonical install root. The player's Data folder (`Zomboid/`: saves, options, Lua) is
//!    copied too. The import never writes `.pack/installed.json`: the next sync treats the
//!    copied files as local state and downloads only what differs.
//! 3. The preferences saved for the Workshop item are copied to the install root's key.
//!
//! Both maintenance locks are held for the whole copy (each refuses while Project Zomboid
//! runs). Cancellable between files and between 1 MiB chunks; files already copied are kept
//! and skipped by the next import (same size), and staging temporaries live in
//! `<root>/.pack/import/`, outside the pack tree.
use std::{
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use serde::Serialize;

use super::{
    progress::{ProgressEvent, ProgressPhase},
    root::has_installed_state,
};
use crate::{
    error::{BackendError, BackendResult},
    lock::{ensure_no_interrupted_delete_locked, MaintenanceLock},
    optimization,
    paths::{
        canonical_directory, create_dir_all_no_reparse, open_read_no_reparse,
        open_write_no_reparse, reject_reparse, remove_empty_dir_no_reparse, remove_file_no_reparse,
        rename_file_no_reparse, roots_overlap,
    },
    settings,
};

pub(crate) const OPTIMIZATION_APPLIED: &str = "The Steam Workshop copy still has optimizations applied to the game folder. Restore the original game files from the Workshop copy first, then import again.";
pub(crate) const ALREADY_INSTALLED: &str = "The modpack is already installed in the install folder; importing from Steam Workshop is only possible into a new install folder.";
pub(crate) const IMPORT_CANCELLED: &str = "Import cancelled. Files copied so far stay in the install folder and are reused by the next import or install.";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportResult {
    pub(crate) copied_files: u64,
    pub(crate) copied_bytes: u64,
}

struct PlannedFile {
    relative: Vec<OsString>,
    size: u64,
}

struct Plan {
    directories: Vec<Vec<OsString>>,
    files: Vec<PlannedFile>,
    total_bytes: u64,
}

fn check_cancel(cancel: &AtomicBool) -> BackendResult<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(BackendError::Cancelled)
    } else {
        Ok(())
    }
}

fn join(base: &Path, relative: &[OsString]) -> PathBuf {
    let mut path = base.to_path_buf();
    for component in relative {
        path.push(component);
    }
    path
}

/// Lists what to copy below `source` (the Workshop `mods/13thPandemic`), skipping the
/// top-level `Launcher` folder and anything that is a link or reparse point.
fn plan(source: &Path, launcher_name: &str, cancel: &AtomicBool) -> BackendResult<Plan> {
    let mut plan = Plan {
        directories: Vec::new(),
        files: Vec::new(),
        total_bytes: 0,
    };
    let mut pending: Vec<Vec<OsString>> = vec![Vec::new()];
    while let Some(relative) = pending.pop() {
        let directory = join(source, &relative);
        let mut entries: Vec<fs::DirEntry> = fs::read_dir(&directory)
            .map_err(|error| BackendError::io("scan directory", &directory, error))?
            .collect::<Result<_, _>>()
            .map_err(|error| BackendError::io("scan directory entry", &directory, error))?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            check_cancel(cancel)?;
            let path = entry.path();
            let name = entry.file_name();
            // Never follow links: skip symlinks, junctions and other reparse points.
            if reject_reparse(&path).is_err() {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| BackendError::io("inspect", &path, error))?;
            let mut child = relative.clone();
            child.push(name.clone());
            if metadata.is_dir() {
                if relative.is_empty() && name.to_string_lossy().eq_ignore_ascii_case(launcher_name)
                {
                    continue;
                }
                plan.directories.push(child.clone());
                pending.push(child);
            } else if metadata.is_file() {
                plan.total_bytes = plan.total_bytes.saturating_add(metadata.len());
                plan.files.push(PlannedFile {
                    relative: child,
                    size: metadata.len(),
                });
            }
        }
    }
    plan.directories.sort();
    Ok(plan)
}

/// Copies one file through a temporary in `<root>/.pack/import/`, then renames it into place.
fn copy_file(
    workshop_root: &Path,
    source: &Path,
    install_root: &Path,
    temporary: &Path,
    destination: &Path,
    cancel: &AtomicBool,
    mut copied: impl FnMut(u64),
) -> BackendResult<()> {
    let mut input = open_read_no_reparse(workshop_root, source)?;
    let mut output = open_write_no_reparse(install_root, temporary, false)?;
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        if let Err(error) = check_cancel(cancel) {
            drop(output);
            remove_file_no_reparse(install_root, temporary)?;
            return Err(error);
        }
        let read = input
            .read(&mut buffer)
            .map_err(|error| BackendError::io("read Workshop file", source, error))?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| BackendError::io("write imported file", temporary, error))?;
        copied(read as u64);
    }
    output
        .flush()
        .map_err(|error| BackendError::io("write imported file", temporary, error))?;
    drop(output);
    rename_file_no_reparse(install_root, temporary, destination)
}

/// Runs the import (see the module docs). `workshop` is the detected Workshop item and
/// `install_root` the configured, existing install root.
pub(crate) fn import_workshop(
    config: &Path,
    workshop: &Path,
    install_root: &Path,
    report: &dyn Fn(ProgressEvent),
    cancel: &AtomicBool,
) -> BackendResult<ImportResult> {
    let workshop = canonical_directory(workshop)?;
    let install_root = canonical_directory(install_root)?;
    if roots_overlap(&workshop, &install_root) {
        return Err(BackendError::InvalidPath(
            "the install folder overlaps the Steam Workshop item".to_owned(),
        ));
    }
    if has_installed_state(&install_root)? {
        return Err(BackendError::Refused(ALREADY_INSTALLED.to_owned()));
    }

    // Step 1: the Workshop copy must carry no optimization state (existing recovery code).
    let workshop_lock = MaintenanceLock::acquire(&workshop)?;
    ensure_no_interrupted_delete_locked(&workshop_lock)?;
    if optimization::recover_and_check_applied_locked(&workshop_lock)? {
        return Err(BackendError::Refused(OPTIMIZATION_APPLIED.to_owned()));
    }
    let install_lock = MaintenanceLock::acquire(&install_root)?;
    ensure_no_interrupted_delete_locked(&install_lock)?;
    // Re-checked under the install lock (sync commits only under it).
    if has_installed_state(&install_root)? {
        return Err(BackendError::Refused(ALREADY_INSTALLED.to_owned()));
    }

    // Step 2: copy `mods/13thPandemic/**` except `Launcher/`.
    let source_pack = workshop_lock.pack();
    let target_pack = install_lock.pack();
    let source = source_pack.pack_dir();
    let target = target_pack.pack_dir();
    let launcher_name = source_pack
        .launcher_root()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut event = ProgressEvent {
        phase: ProgressPhase::Import,
        done_bytes: 0,
        total_bytes: 0,
        done_files: 0,
        total_files: 0,
    };
    report(event);
    let plan = match fs::symlink_metadata(&source) {
        Ok(_) => {
            reject_reparse(&source)?;
            plan(&source, &launcher_name, cancel)?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Plan {
            directories: Vec::new(),
            files: Vec::new(),
            total_bytes: 0,
        },
        Err(error) => return Err(BackendError::io("inspect", &source, error)),
    };
    event.total_bytes = plan.total_bytes;
    event.total_files = plan.files.len() as u64;
    report(event);

    let install = target_pack.root();
    create_dir_all_no_reparse(install, &target)?;
    for directory in &plan.directories {
        check_cancel(cancel)?;
        create_dir_all_no_reparse(install, &join(&target, directory))?;
    }
    let scratch = target_pack.sync_state_root().join("import");
    create_dir_all_no_reparse(install, &scratch)?;
    // Temporaries left by an import that crashed or failed mid-file.
    for entry in fs::read_dir(&scratch)
        .map_err(|error| BackendError::io("scan directory", &scratch, error))?
    {
        let entry = entry.map_err(|error| BackendError::io("scan directory", &scratch, error))?;
        remove_file_no_reparse(install, &entry.path())?;
    }
    let temporary = scratch.join(format!("{}.part", std::process::id()));
    let mut result = ImportResult::default();
    for file in &plan.files {
        check_cancel(cancel)?;
        let from = join(&source, &file.relative);
        let to = join(&target, &file.relative);
        let existing = match fs::symlink_metadata(&to) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(BackendError::io("inspect", &to, error)),
        };
        // A complete copy from an earlier (cancelled) import: keep it.
        if existing
            .as_ref()
            .is_some_and(|metadata| metadata.is_file() && metadata.len() == file.size)
        {
            reject_reparse(&to)?;
            event.done_bytes = event.done_bytes.saturating_add(file.size);
        } else {
            let base = event;
            let mut written = 0_u64;
            copy_file(
                &workshop,
                &from,
                install,
                &temporary,
                &to,
                cancel,
                |bytes| {
                    written += bytes;
                    report(ProgressEvent {
                        done_bytes: base.done_bytes.saturating_add(written),
                        ..base
                    });
                },
            )?;
            event.done_bytes = base.done_bytes.saturating_add(written);
            result.copied_files += 1;
            result.copied_bytes = result.copied_bytes.saturating_add(written);
        }
        event.done_files += 1;
        report(event);
    }
    remove_empty_dir_no_reparse(install, &scratch)?;

    // Step 3: carry the Workshop item's preferences over to the install root's key.
    settings::copy_preferences(config, &workshop, &install_root)?;
    drop(install_lock);
    drop(workshop_lock);
    Ok(result)
}
