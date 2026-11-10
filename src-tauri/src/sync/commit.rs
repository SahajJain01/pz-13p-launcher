//! Conflict pre-check and the journalled commit (review M-6).
//!
//! Order: `installed.json` records the `in_progress` target; planned deletes run (each file
//! re-checked against its scanned size/mtime, so a file the player touched since the scan is
//! kept); directories that block new files are removed once empty; staged files are moved
//! into place; the index is written; `installed.json` is rewritten last without
//! `in_progress`. Every step goes to `journal.log`.
//!
//! An interrupted commit resumes by planning again from disk against the same target (or a
//! newer one, planned against every interrupted target's manifest as well): done deletes are
//! gone, placed files already match, so replaying is idempotent. Folders emptied by deletes
//! that ran before the crash are pruned on the resumed run. Every file, including an empty
//! one, is moved into place by an atomic rename, so a crash never leaves a half-written or
//! truncated file and an existing hard link is never written through. Staged blobs are
//! renamed into their last destination only after every other path sharing that content has
//! been copied, so a blob never disappears while a path still needs it.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use pack_core::{fold_case, Mode, SyncPlan, EMPTY_SHA256};

use super::{
    fetch::{flush_files, Staging},
    progress::{SyncPhase, Tracker},
    scan::{LocalScan, Stamp},
    state::{IndexEntry, InstalledState, LocalIndex, ReleaseRef, StateDir},
};
use crate::{
    error::{BackendError, BackendResult},
    paths::{
        create_dir_all_no_reparse, open_read_no_reparse_for, open_write_no_reparse, reject_reparse,
        remove_empty_dir_no_reparse, remove_file_no_reparse, rename_file_no_reparse, PackRoot,
    },
};

/// Directories (manifest paths) to remove before placing files, found by [`precheck`].
#[derive(Debug, Default)]
pub(super) struct Conflicts {
    pub(super) blocking_dirs: Vec<String>,
}

/// Refuses, before any change, a release whose layout is blocked by things the commit may not
/// remove: a folder at a file path holding anything except planned deletes, or a file at a
/// folder path that is not itself a planned delete.
pub(super) fn precheck(
    pack: &PackRoot,
    plan: &SyncPlan,
    scan: &LocalScan,
) -> BackendResult<Conflicts> {
    let deletes: BTreeSet<String> = plan.deletes.iter().map(|path| fold_case(path)).collect();
    let mut conflicts = Conflicts::default();
    let placed: Vec<&str> = plan
        .writes
        .iter()
        .chain(&plan.seeds)
        .map(|file| file.path.as_str())
        .collect();
    for path in &placed {
        if scan.dirs_at_paths.contains(*path) {
            let directory = pack.manifest_file(path)?;
            let mut stack = vec![(directory, (*path).to_owned())];
            while let Some((location, relative)) = stack.pop() {
                for entry in fs::read_dir(&location)
                    .map_err(|error| BackendError::io("scan directory", &location, error))?
                {
                    let entry = entry.map_err(|error| {
                        BackendError::io("scan directory entry", &location, error)
                    })?;
                    let child = entry.path();
                    reject_reparse(&child)?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let child_relative = format!("{relative}/{name}");
                    let kind = entry
                        .file_type()
                        .map_err(|error| BackendError::io("inspect", &child, error))?;
                    if kind.is_dir() {
                        stack.push((child, child_relative));
                    } else if !deletes.contains(&fold_case(&child_relative)) {
                        return Err(BackendError::PackConflict(format!(
                            "the release needs a file at {path}, but that is a folder holding \
                             {child_relative}, which is not an unmodified file of the installed \
                             release; move it out of the way and retry"
                        )));
                    }
                }
            }
            conflicts.blocking_dirs.push((*path).to_owned());
        }
        for blocker in &scan.files_at_ancestors {
            let is_ancestor = path
                .strip_prefix(blocker.as_str())
                .is_some_and(|rest| rest.starts_with('/'));
            if is_ancestor && !deletes.contains(&fold_case(blocker)) {
                return Err(BackendError::PackConflict(format!(
                    "the release needs a folder at {blocker}, but that is a file that is not an \
                     unmodified file of the installed release; move it out of the way and retry"
                )));
            }
        }
    }
    Ok(conflicts)
}

#[derive(Debug, Default)]
pub(super) struct CommitStats {
    pub(super) placed_files: u64,
    pub(super) deleted_files: u64,
    pub(super) kept_files: u64,
}

pub(super) struct Commit<'a> {
    pub(super) pack: &'a PackRoot,
    pub(super) state: &'a StateDir,
    pub(super) staging: &'a Staging<'a>,
    pub(super) tracker: &'a Tracker<'a>,
    #[cfg(test)]
    pub(super) fail_after_placements: Option<u64>,
    #[cfg(test)]
    pub(super) fail_after_deletes: Option<u64>,
}

/// Everything one commit needs.
pub(super) struct CommitJob<'a> {
    pub(super) installed: &'a InstalledState,
    pub(super) target: &'a ReleaseRef,
    /// Interrupted earlier targets (other than `target`) still on disk; recorded so a crash
    /// in this commit does not forget them.
    pub(super) interrupted: Vec<ReleaseRef>,
    pub(super) plan: &'a SyncPlan,
    pub(super) scan: &'a LocalScan,
    /// The scan's fresh index (moved in, updated with placements, written at the end).
    pub(super) index: LocalIndex,
    pub(super) conflicts: &'a Conflicts,
    /// Manifest paths whose emptied ancestor folders are pruned after the deletes.
    pub(super) prune_dirs: &'a [String],
}

impl Commit<'_> {
    pub(super) fn run(&self, job: CommitJob<'_>) -> BackendResult<CommitStats> {
        let CommitJob {
            installed,
            target,
            interrupted,
            plan,
            scan,
            mut index,
            conflicts,
            prune_dirs,
        } = job;
        let root = self.pack.root();
        let mut stats = CommitStats::default();
        let journalled = InstalledState {
            format: installed.format,
            release: installed.release.clone(),
            in_progress: Some(target.clone()),
            interrupted,
        };
        self.state.write_installed(&journalled)?;
        let mut journal = self.state.open_journal()?;
        journal.record("begin", &target.release)?;

        let placements = placements(plan);
        let total_files = plan.deletes.len() as u64
            + placements.iter().map(|p| p.paths.len() as u64).sum::<u64>();
        self.tracker
            .start(SyncPhase::Installing, plan.write_bytes(), total_files);

        // 1. Deletes (and directories blocking new files) before anything moves in.
        for path in &plan.deletes {
            let location = self.pack.manifest_file(path)?;
            let unchanged = fs::symlink_metadata(&location)
                .ok()
                .is_some_and(|metadata| Some(&Stamp::of(&metadata)) == scan.stamps.get(path));
            if unchanged {
                remove_file_no_reparse(root, &location)?;
                journal.record("delete", path)?;
                stats.deleted_files += 1;
            } else {
                journal.record("keep-changed", path)?;
                stats.kept_files += 1;
            }
            index.files.remove(path);
            self.tracker.advance(0, 1);
            #[cfg(test)]
            if self.fail_after_deletes == Some(stats.deleted_files + stats.kept_files) {
                journal.sync()?;
                return Err(BackendError::InvalidPath(
                    "injected commit failure during deletes".to_owned(),
                ));
            }
        }
        prune_emptied_dirs(self.pack, prune_dirs);
        for directory in &conflicts.blocking_dirs {
            remove_empty_tree(root, &self.pack.manifest_file(directory)?)?;
            journal.record("remove-dir", directory)?;
        }
        journal.sync()?;

        // 2. Move staged content into place.
        #[cfg(test)]
        let mut placed_count = 0_u64;
        // Parent folders already created and checked in this commit; the rename itself still
        // re-checks every component of its destination.
        let mut ensured: HashSet<PathBuf> = HashSet::new();
        // Copies of shared content (not flushed one by one; see below).
        let mut copied: Vec<PathBuf> = Vec::new();
        for placement in &placements {
            let targets: Vec<&(String, Mode)> = placement
                .paths
                .iter()
                .filter(|(path, mode)| *mode == Mode::Managed || !self.exists(path))
                .collect();
            let skipped = placement.paths.len() - targets.len();
            self.tracker.advance(0, skipped as u64);
            for (at, (path, _)) in targets.iter().enumerate() {
                #[cfg(test)]
                {
                    if self.fail_after_placements == Some(placed_count) {
                        return Err(BackendError::InvalidPath(
                            "injected commit failure".to_owned(),
                        ));
                    }
                    placed_count += 1;
                }
                let destination = self.pack.manifest_file(path)?;
                if let Some(parent) = destination.parent() {
                    if !ensured.contains(parent) {
                        create_dir_all_no_reparse(root, parent)?;
                        ensured.insert(parent.to_path_buf());
                    }
                }
                if placement.size == 0 {
                    self.place_empty(&destination)?;
                } else {
                    let staged = self.staging.blob(&placement.sha256);
                    if at + 1 == targets.len() {
                        rename_file_no_reparse(root, &staged, &destination)?;
                    } else {
                        self.copy_into_place(&staged, &destination, &placement.sha256)?;
                        copied.push(destination.clone());
                    }
                }
                journal.record("place", path)?;
                stats.placed_files += 1;
                let metadata = fs::symlink_metadata(&destination)
                    .map_err(|error| BackendError::io("inspect", &destination, error))?;
                let stamp = Stamp::of(&metadata);
                if let Some(mtime_ns) = stamp.mtime_ns {
                    index.files.insert(
                        path.clone(),
                        IndexEntry {
                            size: stamp.size,
                            mtime_ns,
                            sha256: placement.sha256.clone(),
                        },
                    );
                }
                self.tracker.advance(placement.size, 1);
            }
        }
        journal.record("placed", &target.release)?;
        journal.sync()?;
        // Staged blobs were flushed before the commit; copies are flushed here, in parallel,
        // before the index vouches for them.
        flush_files(root, &copied, &std::sync::atomic::AtomicBool::new(false))?;

        // 3. Index, then installed.json last.
        self.state.write_index(&index)?;
        let finished = InstalledState {
            format: 1,
            release: Some(target.clone()),
            in_progress: None,
            interrupted: Vec::new(),
        };
        self.state.write_installed(&finished)?;
        drop(journal);
        self.state.remove_journal()?;
        Ok(stats)
    }

    /// Creates an empty file in staging and renames it into place (atomic, and never
    /// truncates through a hard link the way an in-place truncate would). There is no data
    /// to flush.
    fn place_empty(&self, destination: &Path) -> BackendResult<()> {
        let root = self.pack.root();
        let temp = self
            .staging
            .dir
            .join(format!("{EMPTY_SHA256}.empty.{}.part", std::process::id()));
        drop(open_write_no_reparse(root, &temp, false)?);
        rename_file_no_reparse(root, &temp, destination)
    }

    fn exists(&self, path: &str) -> bool {
        self.pack
            .manifest_file(path)
            .ok()
            .is_some_and(|location| fs::symlink_metadata(location).is_ok())
    }

    fn copy_into_place(
        &self,
        staged: &Path,
        destination: &Path,
        sha256: &str,
    ) -> BackendResult<()> {
        let root = self.pack.root();
        let temp: PathBuf = self
            .staging
            .dir
            .join(format!("{sha256}.copy.{}.part", std::process::id()));
        let mut source = open_read_no_reparse_for(root, staged, "read staged file")?;
        let mut target = open_write_no_reparse(root, &temp, false)?;
        io::copy(&mut source, &mut target)
            .map_err(|error| BackendError::io("copy staged file", &temp, error))?;
        drop(target);
        rename_file_no_reparse(root, &temp, destination)
    }
}

struct Placement {
    sha256: String,
    size: u64,
    paths: Vec<(String, Mode)>,
}

/// Groups planned writes and seeds by content.
fn placements(plan: &SyncPlan) -> Vec<Placement> {
    let mut by_hash: BTreeMap<&str, Placement> = BTreeMap::new();
    for file in plan.writes.iter().chain(&plan.seeds) {
        by_hash
            .entry(file.sha256.as_str())
            .or_insert_with(|| Placement {
                sha256: file.sha256.clone(),
                size: file.size,
                paths: Vec::new(),
            })
            .paths
            .push((file.path.clone(), file.mode));
    }
    let mut placements: Vec<Placement> = by_hash.into_values().collect();
    for placement in &mut placements {
        placement.paths.sort();
        debug_assert!(placement.size > 0 || placement.sha256 == EMPTY_SHA256);
    }
    placements
}

/// Removes folders left empty by deletes (a mod dropped from the release), walking up from
/// each deleted file and stopping at the first non-empty folder or at `mods/13thPandemic`.
/// Best effort: a folder that cannot be removed is simply left behind.
fn prune_emptied_dirs(pack: &PackRoot, deletes: &[String]) {
    let mut candidates: BTreeSet<&str> = BTreeSet::new();
    for path in deletes {
        let mut current = path.as_str();
        while let Some((parent, _)) = current.rsplit_once('/') {
            if parent.matches('/').count() < 2 {
                break;
            }
            candidates.insert(parent);
            current = parent;
        }
    }
    // Deepest first, so a parent is tried after its emptied children.
    let mut ordered: Vec<&str> = candidates.into_iter().collect();
    ordered.sort_by_key(|path| std::cmp::Reverse(path.matches('/').count()));
    for directory in ordered {
        let Ok(location) = pack.manifest_dir(directory) else {
            continue;
        };
        let empty = fs::read_dir(&location).is_ok_and(|mut entries| entries.next().is_none());
        if empty {
            let _ = remove_empty_dir_no_reparse(pack.root(), &location);
        }
    }
}

/// Removes a directory tree that holds only (empty) directories, deepest first.
fn remove_empty_tree(root: &Path, directory: &Path) -> BackendResult<()> {
    if fs::symlink_metadata(directory).is_err() {
        return Ok(());
    }
    let mut order = Vec::new();
    let mut stack = vec![directory.to_path_buf()];
    while let Some(current) = stack.pop() {
        reject_reparse(&current)?;
        for entry in fs::read_dir(&current)
            .map_err(|error| BackendError::io("scan directory", &current, error))?
        {
            let entry =
                entry.map_err(|error| BackendError::io("scan directory entry", &current, error))?;
            let kind = entry
                .file_type()
                .map_err(|error| BackendError::io("inspect", &entry.path(), error))?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else {
                return Err(BackendError::PackConflict(format!(
                    "{} still holds {}",
                    directory.display(),
                    entry.path().display()
                )));
            }
        }
        order.push(current);
    }
    for current in order.iter().rev() {
        remove_empty_dir_no_reparse(root, current)?;
    }
    Ok(())
}
