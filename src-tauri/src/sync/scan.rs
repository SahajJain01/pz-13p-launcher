//! Local state for planning: which manifest paths exist on disk and with what content.
//!
//! The index (`path -> size, mtime, sha256`) answers for files whose size and mtime are
//! unchanged; anything else is re-hashed. Verify mode ignores the index, and delete
//! candidates (`must_hash`) are always re-hashed: an index hit may skip a download, never
//! justify destroying a file. Every directory on
//! the way to a manifest path is checked: links/junctions/reparse points abort the sync, and
//! files where the release needs a directory (or directories where it needs a file) are
//! reported so the commit can resolve or refuse them before any change.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{ErrorKind, Read},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};

use pack_core::{LocalFile, LocalState, Sha256Stream};

use super::{
    progress::{check_cancel, SyncPhase, Tracker},
    state::{mtime_ns, IndexEntry, LocalIndex},
};
use crate::{
    error::{BackendError, BackendResult},
    paths::{open_read_no_reparse_for, reject_reparse, PackRoot},
};

const HASH_BUFFER: usize = 1024 * 1024;
const MAX_HASH_THREADS: usize = 8;

/// Size and mtime of a file as scanned; the commit re-checks them before deleting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Stamp {
    pub(super) size: u64,
    pub(super) mtime_ns: Option<u64>,
}

impl Stamp {
    pub(super) fn of(metadata: &fs::Metadata) -> Self {
        Self {
            size: metadata.len(),
            mtime_ns: mtime_ns(metadata),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct LocalScan {
    pub(super) state: LocalState,
    pub(super) stamps: BTreeMap<String, Stamp>,
    /// Manifest paths that are directories on disk.
    pub(super) dirs_at_paths: BTreeSet<String>,
    /// Ancestor directories of manifest paths (`/`-separated) that are files on disk.
    pub(super) files_at_ancestors: BTreeSet<String>,
    /// Fresh index entries for every scanned file.
    pub(super) index: LocalIndex,
}

fn missing(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Every proper ancestor of a manifest path, parents first.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(at, _)| &path[..at])
}

pub(super) fn scan(
    pack: &PackRoot,
    paths: &BTreeSet<&str>,
    must_hash: &BTreeSet<&str>,
    index: &LocalIndex,
    use_index: bool,
    tracker: &Tracker<'_>,
    cancel: &AtomicBool,
) -> BackendResult<LocalScan> {
    let mut scan = LocalScan::default();

    // Directories first: reject links anywhere on the way, note files blocking directories.
    let all_ancestors: BTreeSet<&str> = paths.iter().flat_map(|path| ancestors(path)).collect();
    let mut absent: BTreeSet<&str> = BTreeSet::new();
    for ancestor in &all_ancestors {
        if ancestors(ancestor).any(|parent| absent.contains(parent)) {
            absent.insert(ancestor);
            continue;
        }
        let location = pack.manifest_dir(ancestor)?;
        match fs::symlink_metadata(&location) {
            Ok(metadata) => {
                reject_reparse(&location)?;
                if !metadata.is_dir() {
                    scan.files_at_ancestors.insert((*ancestor).to_owned());
                    absent.insert(ancestor);
                }
            }
            Err(error) if missing(error.kind()) => {
                absent.insert(ancestor);
            }
            Err(error) => return Err(BackendError::io("inspect", &location, error)),
        }
    }

    let mut to_hash: Vec<(String, PathBuf)> = Vec::new();
    for path in paths {
        check_cancel(cancel)?;
        if ancestors(path).any(|parent| absent.contains(parent)) {
            continue;
        }
        let location = pack.manifest_file(path)?;
        let metadata = match fs::symlink_metadata(&location) {
            Ok(metadata) => metadata,
            Err(error) if missing(error.kind()) => continue,
            Err(error) => return Err(BackendError::io("inspect", &location, error)),
        };
        reject_reparse(&location)?;
        if metadata.is_dir() {
            scan.dirs_at_paths.insert((*path).to_owned());
            continue;
        }
        if !metadata.is_file() {
            return Err(BackendError::PackConflict(format!(
                "{} is not a regular file",
                location.display()
            )));
        }
        let stamp = Stamp::of(&metadata);
        let cached = index.files.get(*path).filter(|entry| {
            use_index
                && Some(entry.mtime_ns) == stamp.mtime_ns
                && entry.size == stamp.size
                && !must_hash.contains(path)
        });
        if let Some(entry) = cached {
            record(&mut scan, path, stamp, entry.sha256.clone());
        } else {
            to_hash.push(((*path).to_owned(), location));
        }
    }
    let hash_bytes: u64 = to_hash
        .iter()
        .filter_map(|(_, location)| fs::symlink_metadata(location).ok())
        .map(|metadata| metadata.len())
        .sum();
    tracker.start(SyncPhase::Scanning, hash_bytes, paths.len() as u64);
    tracker.advance(0, paths.len() as u64 - to_hash.len() as u64);

    for (path, stamp, sha256) in hash_files(pack, &to_hash, tracker, cancel)? {
        record(&mut scan, &path, stamp, sha256);
    }
    Ok(scan)
}

fn record(scan: &mut LocalScan, path: &str, stamp: Stamp, sha256: String) {
    if let Some(mtime_ns) = stamp.mtime_ns {
        scan.index.files.insert(
            path.to_owned(),
            IndexEntry {
                size: stamp.size,
                mtime_ns,
                sha256: sha256.clone(),
            },
        );
    }
    scan.stamps.insert(path.to_owned(), stamp);
    scan.state.insert(
        path.to_owned(),
        LocalFile {
            size: stamp.size,
            sha256,
        },
    );
}

type Hashed = (String, Stamp, String);

fn hash_files(
    pack: &PackRoot,
    files: &[(String, PathBuf)],
    tracker: &Tracker<'_>,
    cancel: &AtomicBool,
) -> BackendResult<Vec<Hashed>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .clamp(1, MAX_HASH_THREADS)
        .min(files.len());
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Hashed>> = Mutex::new(Vec::with_capacity(files.len()));
    let failure: Mutex<Option<BackendError>> = Mutex::new(None);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut buffer = vec![0_u8; HASH_BUFFER];
                loop {
                    if stop.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
                        return;
                    }
                    let at = next.fetch_add(1, Ordering::SeqCst);
                    let Some((path, location)) = files.get(at) else {
                        return;
                    };
                    match hash_one(pack, location, &mut buffer) {
                        Ok(Some((stamp, sha256))) => {
                            tracker.advance(stamp.size, 1);
                            results
                                .lock()
                                .unwrap_or_else(|poison| poison.into_inner())
                                .push((path.clone(), stamp, sha256));
                        }
                        Ok(None) => tracker.advance(0, 1),
                        Err(error) => {
                            failure
                                .lock()
                                .unwrap_or_else(|poison| poison.into_inner())
                                .get_or_insert(error);
                            stop.store(true, Ordering::SeqCst);
                            return;
                        }
                    }
                }
            });
        }
    });
    if let Some(error) = failure
        .into_inner()
        .unwrap_or_else(|poison| poison.into_inner())
    {
        return Err(error);
    }
    check_cancel(cancel)?;
    Ok(results
        .into_inner()
        .unwrap_or_else(|poison| poison.into_inner()))
}

/// Hashes one file. Returns `None` if it vanished. A file that changed while being hashed
/// gets no mtime, so the index will not vouch for it next time.
fn hash_one(
    pack: &PackRoot,
    location: &std::path::Path,
    buffer: &mut [u8],
) -> BackendResult<Option<(Stamp, String)>> {
    let mut file = match open_read_no_reparse_for(pack.root(), location, "hash pack file") {
        Ok(file) => file,
        Err(BackendError::Io { source, .. }) if missing(source.kind()) => return Ok(None),
        Err(error) => return Err(error),
    };
    let before = file
        .metadata()
        .map_err(|error| BackendError::io("inspect", location, error))?;
    let mut stream = Sha256Stream::new();
    loop {
        let read = file
            .read(buffer)
            .map_err(|error| BackendError::io("hash pack file", location, error))?;
        if read == 0 {
            break;
        }
        stream.update(&buffer[..read]);
    }
    let after = file
        .metadata()
        .map_err(|error| BackendError::io("inspect", location, error))?;
    let (size, sha256) = stream.finish();
    let mut stamp = Stamp::of(&after);
    if Stamp::of(&before) != stamp || stamp.size != size {
        stamp.mtime_ns = None;
        stamp.size = size;
    }
    Ok(Some((stamp, sha256)))
}

#[cfg(test)]
mod tests {
    use super::ancestors;

    #[test]
    fn ancestors_are_listed_parents_first() {
        assert_eq!(
            ancestors("mods/13thPandemic/a/b.txt").collect::<Vec<_>>(),
            ["mods", "mods/13thPandemic", "mods/13thPandemic/a"]
        );
        assert_eq!(ancestors("x").count(), 0);
    }
}
