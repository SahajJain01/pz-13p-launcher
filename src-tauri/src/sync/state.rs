//! Sync state under `<root>/.pack/`: `installed.json`, `index.json`, stored manifests and the
//! commit journal.
//!
//! - `installed.json` names the fully installed release (with its `published_at`, for
//!   downgrade protection) and, during a commit, the `in_progress` target plus any earlier
//!   `interrupted` targets that commit superseded. It is written before the first mutation
//!   of a commit and rewritten last (with neither) when the commit finishes.
//! - `manifests/<manifest_sha256>.json.zst` holds the verified manifest bytes of the
//!   installed, in-progress and interrupted releases. They are re-verified on every load
//!   (`decode_manifest` hashes, bounds and validates them).
//! - `index.json` caches `path -> (size, mtime, sha256)` so unchanged files are not re-hashed
//!   on every start. It is only a cache: unreadable means empty.
//! - `journal.log` lists each completed commit step. Resuming does not depend on it (the
//!   commit is re-planned from disk against the in-progress target, which is idempotent); it
//!   records what an interrupted commit had done for diagnosis.

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use pack_core::{decode_manifest, limits::MAX_MANIFEST_JSON_BYTES, ValidatedManifest};
use serde::{Deserialize, Serialize};

use crate::{
    error::{BackendError, BackendResult},
    ipc_error::ErrorCode,
    paths::{
        create_dir_all_no_reparse, ensure_existing_components_safe, open_read_no_reparse_for,
        open_write_no_reparse, reject_open_handle_reparse, remove_file_no_reparse,
        rename_file_no_reparse, set_open_reparse_point, PackRoot,
    },
};

const STATE_FORMAT: u32 = 1;
const INSTALLED_FILE: &str = "installed.json";
const INDEX_FILE: &str = "index.json";
const JOURNAL_FILE: &str = "journal.log";
const MANIFESTS_DIR: &str = "manifests";
const STAGING_DIR: &str = "staging";
const MAX_INSTALLED_JSON_BYTES: u64 = 64 * 1024;
const MAX_INDEX_JSON_BYTES: u64 = 512 * 1024 * 1024;

/// A release as recorded locally.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReleaseRef {
    pub(crate) release: String,
    pub(crate) published_at: String,
    pub(crate) manifest_sha256: String,
}

/// `<root>/.pack/installed.json`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstalledState {
    pub(crate) format: u32,
    /// The last fully installed release, if any.
    pub(crate) release: Option<ReleaseRef>,
    /// The release a commit is moving to; set before the first mutation, cleared last.
    pub(crate) in_progress: Option<ReleaseRef>,
    /// Earlier targets whose commits were interrupted and then superseded by a newer channel
    /// release before finishing. Their files may be on disk, so the next commit plans
    /// against their manifests too (they are never downloaded again). Usually empty; capped
    /// at the newest `MAX_INTERRUPTED` (older ones are forgotten, so their files are kept).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) interrupted: Vec<ReleaseRef>,
    /// Delete Data or Delete Everything removed files from the install since the last
    /// successful sync or verify. Play refuses until a sync or verify finishes (which writes
    /// the state without it). Absent means false, so older states read unchanged.
    #[serde(
        default,
        rename = "needsRepair",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(crate) needs_repair: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IndexEntry {
    pub(super) size: u64,
    pub(super) mtime_ns: u64,
    pub(super) sha256: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LocalIndex {
    pub(super) format: u32,
    pub(super) files: BTreeMap<String, IndexEntry>,
}

/// File modification time in nanoseconds since the Unix epoch (`None` if unavailable).
pub(super) fn mtime_ns(metadata: &fs::Metadata) -> Option<u64> {
    let since = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_nanos()).ok()
}

/// The player-facing refusal for an unreadable `installed.json`.
fn state_corrupt(path: &Path, detail: &str) -> BackendError {
    BackendError::Refused(
        ErrorCode::StateCorrupt,
        format!(
            "The modpack's install state file {} is damaged ({detail}). Run Verify files in Settings (or Install) to rebuild it: every file is checked against the published release and your own files are kept. If that does not work, rename or delete that file, then run Verify files.",
            path.display()
        ),
    )
}

/// Paths and file I/O for `<root>/.pack/`. `pack` must be the canonical root from the
/// maintenance lock for anything that writes.
pub(super) struct StateDir {
    root: PathBuf,
    dir: PathBuf,
}

impl StateDir {
    pub(super) fn new(pack: &PackRoot) -> Self {
        Self {
            root: pack.root().to_path_buf(),
            dir: pack.sync_state_root(),
        }
    }

    pub(super) fn staging(&self) -> PathBuf {
        self.dir.join(STAGING_DIR)
    }

    pub(super) fn ensure_dirs(&self) -> BackendResult<()> {
        create_dir_all_no_reparse(&self.root, &self.staging())?;
        create_dir_all_no_reparse(&self.root, &self.dir.join(MANIFESTS_DIR))
    }

    fn manifest_path(&self, sha256: &str) -> PathBuf {
        self.dir
            .join(MANIFESTS_DIR)
            .join(format!("{sha256}.json.zst"))
    }

    /// Reads `installed.json`; `None` when absent (never installed). A file that cannot be
    /// parsed (or has another format) is `Refused(StateCorrupt)` naming the recovery.
    pub(super) fn load_installed(&self) -> BackendResult<Option<InstalledState>> {
        let path = self.dir.join(INSTALLED_FILE);
        let bytes = match self.read_optional(&path, MAX_INSTALLED_JSON_BYTES) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(None),
            // Over the size limit: as damaged as unparsable.
            Err(BackendError::PackIntegrity(detail)) => return Err(state_corrupt(&path, &detail)),
            Err(error) => return Err(error),
        };
        let state: InstalledState = serde_json::from_slice(&bytes)
            .map_err(|error| state_corrupt(&path, &format!("malformed: {error}")))?;
        if state.format != STATE_FORMAT {
            return Err(state_corrupt(
                &path,
                &format!("unsupported format {}", state.format),
            ));
        }
        Ok(Some(state))
    }

    /// [`load_installed`](Self::load_installed) for status and repair: a corrupt file reads
    /// as an install with no known release that needs repair (`needsRepair`), so the UI
    /// offers Verify files / Install, and a sync or verify rebuilds the state from the
    /// channel (a full re-hash; no deletes, as no installed manifest is known). The second
    /// value is true when the file was corrupt. Other errors (I/O) still fail.
    pub(super) fn load_installed_lenient(&self) -> BackendResult<(Option<InstalledState>, bool)> {
        match self.load_installed() {
            Err(BackendError::Refused(ErrorCode::StateCorrupt, _)) => Ok((
                Some(InstalledState {
                    needs_repair: true,
                    ..InstalledState::default()
                }),
                true,
            )),
            other => other.map(|state| (state, false)),
        }
    }

    /// Keeps a copy of a corrupt `installed.json` as `installed.json.corrupt` (for
    /// diagnosis) before a sync rebuilds it. Best effort.
    pub(super) fn keep_corrupt_installed(&self) {
        let path = self.dir.join(INSTALLED_FILE);
        if let Ok(Some(bytes)) = self.read_optional(&path, MAX_INSTALLED_JSON_BYTES) {
            let _ = self.write_atomic(&format!("{INSTALLED_FILE}.corrupt"), &bytes);
        }
    }

    pub(super) fn write_installed(&self, state: &InstalledState) -> BackendResult<()> {
        let mut state = state.clone();
        state.format = STATE_FORMAT;
        let bytes = serde_json::to_vec_pretty(&state).map_err(|error| {
            BackendError::PackIntegrity(format!("cannot serialize installed state: {error}"))
        })?;
        // Never write what `load_installed` would refuse to read back (that would wedge
        // every later sync); the interrupted list is capped well below this.
        if bytes.len() as u64 > MAX_INSTALLED_JSON_BYTES {
            return Err(BackendError::PackIntegrity(format!(
                "installed state would be {} bytes, over the {MAX_INSTALLED_JSON_BYTES}-byte limit",
                bytes.len()
            )));
        }
        self.write_atomic(INSTALLED_FILE, &bytes)
    }

    /// Stores verified manifest bytes (already checked by `decode_manifest`). A stored copy
    /// is kept only when it holds exactly these bytes; a corrupt or different one is replaced
    /// atomically (otherwise every run would re-download it and, once the release is
    /// installed, the next update would plan without it and orphan its dropped files).
    pub(super) fn store_manifest(&self, sha256: &str, bytes: &[u8]) -> BackendResult<()> {
        let name = format!("{MANIFESTS_DIR}/{sha256}.json.zst");
        let current = self
            .read_optional(&self.manifest_path(sha256), MAX_MANIFEST_JSON_BYTES)
            .ok()
            .flatten();
        if current.as_deref() == Some(bytes) {
            return Ok(());
        }
        self.write_atomic(&name, bytes)
    }

    /// Loads and fully re-verifies a stored manifest; `None` when missing or no longer valid
    /// (the caller then treats the release as unknown, which never deletes anything).
    pub(super) fn load_manifest(
        &self,
        release: &ReleaseRef,
    ) -> BackendResult<Option<ValidatedManifest>> {
        let path = self.manifest_path(&release.manifest_sha256);
        let Some(bytes) = self.read_optional(&path, MAX_MANIFEST_JSON_BYTES)? else {
            return Ok(None);
        };
        match decode_manifest(&bytes, &release.manifest_sha256) {
            Ok(manifest) if manifest.release == release.release => Ok(Some(manifest)),
            _ => Ok(None),
        }
    }

    /// Raw stored manifest bytes, if present (used to avoid re-downloading).
    pub(super) fn stored_manifest_bytes(&self, sha256: &str) -> BackendResult<Option<Vec<u8>>> {
        self.read_optional(&self.manifest_path(sha256), MAX_MANIFEST_JSON_BYTES)
    }

    /// Deletes stored manifests other than `keep`.
    pub(super) fn prune_manifests(&self, keep: &[&str]) -> BackendResult<()> {
        let dir = self.dir.join(MANIFESTS_DIR);
        for entry in read_dir_names(&dir)? {
            let wanted = keep.iter().any(|sha| entry == format!("{sha}.json.zst"));
            if !wanted {
                remove_file_no_reparse(&self.root, &dir.join(&entry))?;
            }
        }
        Ok(())
    }

    /// The local index; empty when missing or unreadable (it is only a cache).
    pub(super) fn load_index(&self) -> LocalIndex {
        let path = self.dir.join(INDEX_FILE);
        match self.read_optional(&path, MAX_INDEX_JSON_BYTES) {
            Ok(Some(bytes)) => match serde_json::from_slice::<LocalIndex>(&bytes) {
                Ok(index) if index.format == STATE_FORMAT => index,
                _ => LocalIndex::default(),
            },
            _ => LocalIndex::default(),
        }
    }

    pub(super) fn write_index(&self, index: &LocalIndex) -> BackendResult<()> {
        // Serialized by reference: the index can hold 180k entries.
        #[derive(Serialize)]
        struct IndexRef<'a> {
            format: u32,
            files: &'a BTreeMap<String, IndexEntry>,
        }
        let bytes = serde_json::to_vec(&IndexRef {
            format: STATE_FORMAT,
            files: &index.files,
        })
        .map_err(|error| BackendError::PackIntegrity(format!("cannot serialize index: {error}")))?;
        self.write_atomic(INDEX_FILE, &bytes)
    }

    /// Opens the commit journal for appending (created if missing).
    pub(super) fn open_journal(&self) -> BackendResult<Journal> {
        let path = self.dir.join(JOURNAL_FILE);
        ensure_existing_components_safe(&self.root, &path)?;
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        set_open_reparse_point(&mut options);
        let file = options
            .open(&path)
            .map_err(|error| BackendError::io("open sync journal", &path, error))?;
        reject_open_handle_reparse(&file, &path)?;
        ensure_existing_components_safe(&self.root, &path)?;
        Ok(Journal { file, path })
    }

    pub(super) fn remove_journal(&self) -> BackendResult<()> {
        remove_file_no_reparse(&self.root, &self.dir.join(JOURNAL_FILE)).map(|_| ())
    }

    fn read_optional(&self, path: &Path, limit: u64) -> BackendResult<Option<Vec<u8>>> {
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(BackendError::io("inspect", path, error)),
        }
        let file = open_read_no_reparse_for(&self.root, path, "read sync state")?;
        read_limited(file, limit, path).map(Some)
    }

    /// Temp file + fsync + atomic rename, all inside `.pack`.
    fn write_atomic(&self, name: &str, bytes: &[u8]) -> BackendResult<()> {
        let mut target = self.dir.clone();
        for component in name.split('/') {
            target.push(component);
        }
        let parent = target.parent().unwrap_or(&self.dir).to_path_buf();
        create_dir_all_no_reparse(&self.root, &parent)?;
        let file_name = target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let temp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
        let mut file = open_write_no_reparse(&self.root, &temp, false)?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| BackendError::io("write sync state", &temp, error))?;
        drop(file);
        rename_file_no_reparse(&self.root, &temp, &target)?;
        sync_directory(&parent);
        Ok(())
    }
}

/// Append-only commit step log.
pub(super) struct Journal {
    file: File,
    path: PathBuf,
}

impl Journal {
    pub(super) fn record(&mut self, step: &str, path: &str) -> BackendResult<()> {
        writeln!(self.file, "{step} {path}")
            .map_err(|error| BackendError::io("append sync journal", &self.path, error))
    }

    pub(super) fn sync(&mut self) -> BackendResult<()> {
        self.file
            .sync_data()
            .map_err(|error| BackendError::io("flush sync journal", &self.path, error))
    }
}

pub(super) fn read_dir_names(dir: &Path) -> BackendResult<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(BackendError::io("scan directory", dir, error)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| BackendError::io("scan directory entry", dir, error))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

fn read_limited(file: File, limit: u64, path: &Path) -> BackendResult<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| BackendError::io("read sync state", path, error))?;
    if bytes.len() as u64 > limit {
        return Err(BackendError::PackIntegrity(format!(
            "{} is larger than {limit} bytes",
            path.display()
        )));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn sync_directory(dir: &Path) {
    // Best effort: makes the rename durable on Unix; Windows has no directory handle fsync.
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_directory(_dir: &Path) {}
