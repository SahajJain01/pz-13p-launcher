//! One-time migration from the Steam Workshop item (spec "Migration from Workshop").
//!
//! 1. The Workshop copy must carry no optimization state (committed, pending or half-cleaned):
//!    otherwise the import refuses and the player first undoes it on the Workshop copy with
//!    the existing restore code (`restore_optimizations`, which accepts the detected Workshop
//!    item for exactly this; the Delete commands do not, as they would clear the saves this
//!    import carries over). No safety state is ever moved.
//! 2. `mods/13thPandemic/**` is copied into the install root, except the `Launcher/` state
//!    folder. Links, junctions and reparse points are never followed: they are skipped,
//!    logged and counted (`skippedLinks`). Any other entry that cannot be inspected, or that
//!    is neither a file nor a folder, fails the import. Every destination write goes through
//!    the reparse-safe `paths` helpers below the canonical install root, and each copy keeps
//!    the source's modification time. The player's Data folder (`Zomboid/`: saves, options, Lua) is
//!    copied too. The import never writes `.pack/installed.json`: the next sync treats the
//!    copied files as local state and downloads only what differs.
//! 3. The preferences saved for the Workshop item are copied to the install root's key.
//!
//! Both maintenance locks are held for the whole copy (each refuses while Project Zomboid
//! runs). Cancellable between files and between 1 MiB chunks; files already copied are kept
//! and skipped by the next import only when size and modification time both still match the
//! source (a save the player changed meanwhile is copied again). Staging temporaries live in
//! `<root>/.pack/import/`, outside the pack tree; whatever an earlier import left there
//! (files, folders, links) is removed first without following links.
//!
//! Durability: copies are written to temporaries in batches, each batch is flushed to disk
//! (in parallel, `sync::flush_files`) and only then renamed into place. A rename can survive
//! a power loss that the data does not; since a resumed import skips any destination whose
//! size and modification time match, an unflushed copy could otherwise stay corrupt for good.
//! A cancelled import still flushes and places the copies of its current batch.
use std::{
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};

use serde::Serialize;

use super::{
    progress::{ProgressEvent, ProgressPhase},
    root::has_installed_state,
};
use crate::{
    error::{BackendError, BackendResult},
    ipc_error::ErrorCode,
    lock::{ensure_no_interrupted_delete_locked, MaintenanceLock},
    optimization,
    paths::{
        canonical_directory, create_dir_all_no_reparse, ensure_existing_components_safe,
        is_link_or_reparse, open_read_no_reparse, open_write_no_reparse, reject_reparse,
        remove_empty_dir_no_reparse, remove_file_no_reparse, rename_file_no_reparse, roots_overlap,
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
    /// Symlinks, junctions and other reparse points in the Workshop copy that were not
    /// followed (and so not copied).
    pub(crate) skipped_links: u64,
}

struct PlannedFile {
    relative: Vec<OsString>,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Default)]
struct Plan {
    directories: Vec<Vec<OsString>>,
    files: Vec<PlannedFile>,
    total_bytes: u64,
    skipped_links: u64,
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
/// top-level `Launcher` folder and (counting them) links and reparse points. An entry that
/// cannot be inspected, or that is neither a file nor a folder, fails the plan.
fn plan(source: &Path, launcher_name: &str, cancel: &AtomicBool) -> BackendResult<Plan> {
    let mut plan = Plan::default();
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
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| BackendError::io("inspect", &path, error))?;
            // Never follow links: skip symlinks, junctions and other reparse points.
            if is_link_or_reparse(&metadata) {
                eprintln!(
                    "import: not following link or reparse point {}",
                    path.display()
                );
                plan.skipped_links += 1;
                continue;
            }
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
                    modified: metadata.modified().ok(),
                });
            } else {
                return Err(BackendError::InvalidPath(format!(
                    "{} is neither a file nor a folder; the import cannot copy it",
                    path.display()
                )));
            }
        }
    }
    plan.directories.sort();
    Ok(plan)
}

/// Removes one leftover entry of `<root>/.pack/import/`: a file, a folder tree (std's
/// `remove_dir_all` does not follow links inside it) or a link itself (never its target).
fn remove_scratch_entry(install: &Path, scratch: &Path, path: &Path) -> BackendResult<()> {
    // The scratch folder itself must be safe; the entry may be a link (removed, not followed).
    ensure_existing_components_safe(install, scratch)?;
    let metadata =
        fs::symlink_metadata(path).map_err(|error| BackendError::io("inspect", path, error))?;
    if is_link_or_reparse(&metadata) {
        // A file symlink is removed with `remove_file`; a directory symlink or junction on
        // Windows needs `remove_dir`. Both remove the link, not what it points to.
        fs::remove_file(path)
            .or_else(|_| fs::remove_dir(path))
            .map_err(|error| BackendError::io("remove link", path, error))?;
    } else if metadata.is_dir() {
        fs::remove_dir_all(path)
            .map_err(|error| BackendError::io("remove directory", path, error))?;
    } else {
        remove_file_no_reparse(install, path)?;
    }
    ensure_existing_components_safe(install, scratch)
}

/// Copies are flushed and placed once a batch holds this many files or bytes.
const PLACE_BATCH_FILES: usize = 256;
const PLACE_BATCH_BYTES: u64 = 256 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    /// Test seam: `copy <relative>`, `flush <count>` and `place <relative>` in order.
    pub(crate) static IMPORT_OPS: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

fn log_op(_op: impl FnOnce() -> String) {
    #[cfg(test)]
    IMPORT_OPS.with(|ops| {
        if let Some(ops) = ops.borrow_mut().as_mut() {
            ops.push(_op());
        }
    });
}

/// `a/b/c` for logs.
fn relative_text(parts: &[OsString]) -> String {
    parts
        .iter()
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Copied temporaries waiting for their flush and rename.
#[derive(Default)]
struct Batch {
    entries: Vec<(PathBuf, PathBuf, String)>,
    bytes: u64,
}

impl Batch {
    fn is_full(&self) -> bool {
        self.entries.len() >= PLACE_BATCH_FILES || self.bytes >= PLACE_BATCH_BYTES
    }

    /// Flushes every temporary to disk, then renames each into place.
    fn place(&mut self, install_root: &Path, cancel: &AtomicBool) -> BackendResult<()> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let temporaries: Vec<PathBuf> = self
            .entries
            .iter()
            .map(|(temporary, _, _)| temporary.clone())
            .collect();
        crate::sync::flush_files(install_root, &temporaries, cancel)?;
        log_op(|| format!("flush {}", temporaries.len()));
        for (temporary, destination, relative) in self.entries.drain(..) {
            rename_file_no_reparse(install_root, &temporary, &destination)?;
            log_op(|| format!("place {relative}"));
        }
        self.bytes = 0;
        Ok(())
    }
}

/// Copies one file into a temporary in `<root>/.pack/import/` (placed later by [`Batch`]).
fn copy_file(
    workshop_root: &Path,
    source: &Path,
    install_root: &Path,
    temporary: &Path,
    cancel: &AtomicBool,
    mut copied: impl FnMut(u64),
) -> BackendResult<()> {
    let mut input = open_read_no_reparse(workshop_root, source)?;
    let modified = input
        .metadata()
        .and_then(|metadata| metadata.modified())
        .map_err(|error| BackendError::io("inspect Workshop file", source, error))?;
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
    // Keep the source's modification time: a resumed import compares it (with the size) to
    // decide whether this copy is still current.
    output
        .set_modified(modified)
        .map_err(|error| BackendError::io("set modification time", temporary, error))?;
    drop(output);
    Ok(())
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
    super::ensure_workshop_not_linked(workshop)?;
    let workshop = canonical_directory(workshop)?;
    let install_root = canonical_directory(install_root)?;
    if roots_overlap(&workshop, &install_root) {
        return Err(BackendError::InvalidPath(
            "the install folder overlaps the Steam Workshop item".to_owned(),
        ));
    }
    if has_installed_state(&install_root)? {
        return Err(BackendError::Refused(
            ErrorCode::AlreadyInstalled,
            ALREADY_INSTALLED.to_owned(),
        ));
    }

    // Step 1: the Workshop copy must carry no optimization state (existing recovery code).
    let workshop_lock = MaintenanceLock::acquire(&workshop)?;
    super::ensure_no_workshop_delete_marker(&workshop_lock)?;
    if optimization::recover_and_check_applied_locked(&workshop_lock)? {
        return Err(BackendError::Refused(
            ErrorCode::WorkshopOptimized,
            OPTIMIZATION_APPLIED.to_owned(),
        ));
    }
    let install_lock = MaintenanceLock::acquire(&install_root)?;
    ensure_no_interrupted_delete_locked(&install_lock)?;
    // Re-checked under the install lock (sync commits only under it).
    if has_installed_state(&install_root)? {
        return Err(BackendError::Refused(
            ErrorCode::AlreadyInstalled,
            ALREADY_INSTALLED.to_owned(),
        ));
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
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Plan::default(),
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
        remove_scratch_entry(install, &scratch, &entry.path())?;
    }
    let mut result = ImportResult {
        skipped_links: plan.skipped_links,
        ..ImportResult::default()
    };
    let mut batch = Batch::default();
    let copied = copy_files(
        &plan,
        &CopyContext {
            workshop: &workshop,
            source: &source,
            target: &target,
            install,
            scratch: &scratch,
            report,
            cancel,
        },
        &mut event,
        &mut result,
        &mut batch,
    )
    .and_then(|()| batch.place(install, cancel));
    if let Err(error) = copied {
        // Keep the promise of the cancel message: copies finished so far are placed (flushed
        // first). Best effort; the original error is what the player sees.
        let _ = batch.place(install, &AtomicBool::new(false));
        return Err(error);
    }
    remove_empty_dir_no_reparse(install, &scratch)?;

    // Step 3: carry the Workshop item's preferences over to the install root's key.
    settings::copy_preferences(config, &workshop, &install_root)?;
    drop(install_lock);
    drop(workshop_lock);
    Ok(result)
}

struct CopyContext<'a> {
    workshop: &'a Path,
    source: &'a Path,
    target: &'a Path,
    install: &'a Path,
    scratch: &'a Path,
    report: &'a dyn Fn(ProgressEvent),
    cancel: &'a AtomicBool,
}

/// Step 2's copy loop: skips current copies, copies the rest into batched temporaries and
/// places each full batch.
fn copy_files(
    plan: &Plan,
    context: &CopyContext<'_>,
    event: &mut ProgressEvent,
    result: &mut ImportResult,
    batch: &mut Batch,
) -> BackendResult<()> {
    let CopyContext {
        workshop,
        source,
        target,
        install,
        scratch,
        report,
        cancel,
    } = *context;
    let mut counter = 0_u64;
    for file in &plan.files {
        check_cancel(cancel)?;
        let from = join(&source, &file.relative);
        let to = join(&target, &file.relative);
        let existing = match fs::symlink_metadata(&to) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(BackendError::io("inspect", &to, error)),
        };
        // A complete copy from an earlier (cancelled) import that still matches the source
        // (same size and modification time; copies keep the source's time): keep it.
        if existing.as_ref().is_some_and(|metadata| {
            metadata.is_file()
                && metadata.len() == file.size
                && file.modified.is_some()
                && metadata.modified().ok() == file.modified
        }) {
            reject_reparse(&to)?;
            event.done_bytes = event.done_bytes.saturating_add(file.size);
        } else {
            let base = *event;
            let mut written = 0_u64;
            let temporary = scratch.join(format!("{}-{counter}.part", std::process::id()));
            counter += 1;
            copy_file(workshop, &from, install, &temporary, cancel, |bytes| {
                written += bytes;
                report(ProgressEvent {
                    done_bytes: base.done_bytes.saturating_add(written),
                    ..base
                });
            })?;
            let relative = relative_text(&file.relative);
            log_op(|| format!("copy {relative}"));
            batch.entries.push((temporary, to, relative));
            batch.bytes = batch.bytes.saturating_add(written);
            event.done_bytes = base.done_bytes.saturating_add(written);
            result.copied_files += 1;
            result.copied_bytes = result.copied_bytes.saturating_add(written);
            if batch.is_full() {
                batch.place(install, cancel)?;
            }
        }
        event.done_files += 1;
        report(*event);
    }
    Ok(())
}
