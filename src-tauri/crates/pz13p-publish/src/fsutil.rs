//! Filesystem helpers: atomic writes, the site lock, link detection and UTC timestamps.
//!
//! Every object the publisher writes goes through [`write_atomic`] or [`copy_atomic`]: the bytes
//! land in a hidden temp file in the destination directory, are fsynced, and are renamed over
//! the destination. `std::fs::rename` replaces an existing file on Windows too
//! (`MoveFileExW` with `MOVEFILE_REPLACE_EXISTING`), so a web server reading the site sees
//! either the old or the new file, never a partial one.

use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};

/// Directory inside the site that holds publisher-private state (lock, history). The example
/// Caddyfile hides it.
pub const PUBLISHER_DIR: &str = ".publisher";
pub const LOCK_FILE: &str = "publish.lock";
/// Suffix of in-flight temp files (`.<name>.<pid>.<n>.tmp`); `prune` removes stale ones.
pub const TEMP_SUFFIX: &str = ".tmp";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_path_for(dest: &Path) -> Result<PathBuf> {
    let dir = dest
        .parent()
        .ok_or_else(|| anyhow!("{} has no parent directory", dest.display()))?;
    let name = dest
        .file_name()
        .ok_or_else(|| anyhow!("{} has no file name", dest.display()))?
        .to_string_lossy();
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    Ok(dir.join(format!(".{name}.{}.{n}{TEMP_SUFFIX}", std::process::id())))
}

/// Writes `bytes` to `dest` atomically (temp file in the same directory, fsync, rename).
pub fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    commit_temp(dest, |file| file.write_all(bytes))
}

/// Copies `src` to `dest` atomically; returns the number of bytes copied.
pub fn copy_atomic(src: &Path, dest: &Path) -> Result<u64> {
    let mut copied = 0;
    commit_temp(dest, |file| {
        let mut reader = File::open(src)?;
        copied = io::copy(&mut reader, file)?;
        Ok(())
    })
    .with_context(|| format!("copying {}", src.display()))?;
    Ok(copied)
}

fn commit_temp(dest: &Path, fill: impl FnOnce(&mut File) -> io::Result<()>) -> Result<()> {
    let temp = temp_path_for(dest)?;
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .with_context(|| format!("creating {}", temp.display()))?;
        fill(&mut file).with_context(|| format!("writing {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("flushing {}", temp.display()))?;
        drop(file);
        rename_replace(&temp, dest)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    sync_dir(dest.parent());
    Ok(())
}

/// Windows `ERROR_SHARING_VIOLATION`: another process has the file open without the needed
/// share mode (Caddy/Go open files without `FILE_SHARE_DELETE`).
pub const ERROR_SHARING_VIOLATION: i32 = 32;
/// Windows `ERROR_LOCK_VIOLATION`: part of the file is locked by another process.
pub const ERROR_LOCK_VIOLATION: i32 = 33;

/// Delays between retries of a rename or delete that failed because the file was in use:
/// exponential from 25 ms, capped at 1 s, 12 retries (about 6.6 s in total).
pub fn retry_delays() -> impl Iterator<Item = Duration> {
    (0..12u32).map(|n| Duration::from_millis((25u64 << n.min(6)).min(1_000)))
}

/// True for errors that mean "the file is momentarily in use" on Windows: access denied
/// (pending delete or a reader without share-delete), sharing violation or lock violation.
/// Unix has no such transient errors, so nothing is retried there.
pub fn is_transient_in_use(error: &io::Error) -> bool {
    cfg!(windows)
        && (error.kind() == io::ErrorKind::PermissionDenied
            || matches!(
                error.raw_os_error(),
                Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
            ))
}

/// Runs `op`, retrying with [`retry_delays`] while it fails with [`is_transient_in_use`].
pub fn retry_in_use<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut delays = retry_delays();
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if is_transient_in_use(&error) => match delays.next() {
                Some(delay) => std::thread::sleep(delay),
                None => return Err(error),
            },
            Err(error) => return Err(error),
        }
    }
}

/// Renames `from` over `to`, retrying briefly when the destination is momentarily in use (a
/// web server reading the old file can cause a sharing violation on Windows).
pub fn rename_replace(from: &Path, to: &Path) -> Result<()> {
    retry_in_use(|| fs::rename(from, to))
        .with_context(|| format!("replacing {} with {}", to.display(), from.display()))
}

/// Deletes a file, retrying while it is momentarily in use. A file that is already gone counts
/// as deleted.
pub fn remove_file_retry(path: &Path) -> io::Result<()> {
    match retry_in_use(|| fs::remove_file(path)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Absolute, canonical form of `path`. Missing trailing components (a folder `keygen` will
/// create) are resolved through their deepest existing ancestor and appended as given.
pub fn canonical_lenient(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("reading the current folder")?
            .join(path)
    };
    let mut existing = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(existing) {
            Ok(mut resolved) => {
                for part in missing.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(_) => {
                let (Some(name), Some(parent)) = (existing.file_name(), existing.parent()) else {
                    bail!("cannot resolve {}", path.display());
                };
                missing.push(name.to_owned());
                existing = parent;
            }
        }
    }
}

/// Case folding for path comparison: Windows paths are case-insensitive.
fn fold_case(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path
    }
}

/// True when `path` is `dir` or anywhere inside it, after canonicalising both (symlinks,
/// junctions, `..`, drive-letter case) and, on Windows, ignoring case.
pub fn is_within(path: &Path, dir: &Path) -> Result<bool> {
    let path = fold_case(canonical_lenient(path)?);
    let dir = fold_case(canonical_lenient(dir)?);
    Ok(path.starts_with(&dir))
}

/// Refuses `path` (a signing key or key folder) when it lies inside the served `site`.
pub fn ensure_outside_site(what: &str, path: &Path, site: &Path) -> Result<()> {
    if is_within(path, site)? {
        bail!(
            "{what} {} is inside the site folder {}, which the web server publishes; keep keys outside it (for example C:\\pz13p\\keys)",
            path.display(),
            site.display()
        );
    }
    Ok(())
}

/// Refuses a key located inside the pack source folder: everything there is published.
pub fn ensure_outside_pack(what: &str, path: &Path, pack: &Path) -> Result<()> {
    if is_within(path, pack)? {
        bail!(
            "{what} {} is inside the pack folder {}, whose files are sent to every player; keep keys outside it (for example C:\\pz13p\\keys) and, if it was ever published, treat it as leaked",
            path.display(),
            pack.display()
        );
    }
    Ok(())
}

/// True for file names that look like private key material (`*.key`, `*.pem`, `*.p12`,
/// `*.pfx`, any case).
pub fn is_key_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".key", ".pem", ".p12", ".pfx"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// Refuses a site that contains key files anywhere (walks without following links): a key in
/// the web root can be downloaded by anyone.
pub fn ensure_site_has_no_keys(site: &Path) -> Result<()> {
    let mut found = Vec::new();
    let mut stack = vec![site.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
        };
        for entry in entries {
            let entry = entry.with_context(|| format!("reading {}", dir.display()))?;
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.is_dir() && !is_link_or_reparse(&meta) {
                stack.push(entry.path());
            } else if entry.file_name().to_str().is_some_and(is_key_file_name) {
                found.push(entry.path());
            }
        }
    }
    if !found.is_empty() {
        found.sort();
        let list: Vec<String> = found.iter().map(|p| format!("  {}", p.display())).collect();
        bail!(
            "the site folder {} contains key files that the web server would publish; move them out of the site and, if one is the pack signing key, treat it as leaked:\n{}",
            site.display(),
            list.join("\n")
        );
    }
    Ok(())
}

/// Flushes directory metadata (the rename) where the platform supports it. Best effort.
fn sync_dir(dir: Option<&Path>) {
    #[cfg(unix)]
    if let Some(dir) = dir {
        if let Ok(handle) = File::open(dir) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// True when `name` looks like one of our temp files.
pub fn is_temp_name(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(TEMP_SUFFIX)
}

/// Exclusive per-site lock held for the whole publish/prune/launcher run. The OS releases it
/// when the process exits, so a crash never leaves a stale lock.
pub struct SiteLock {
    _file: File,
}

impl SiteLock {
    pub fn acquire(site: &Path) -> Result<Self> {
        let dir = site.join(PUBLISHER_DIR);
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join(LOCK_FILE);
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => bail!(
                "another pz13p-publish run is using this site ({} is locked); wait for it to finish",
                path.display()
            ),
            Err(TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("locking {}", path.display()))
            }
        }
    }
}

/// True for symlinks and, on Windows, any reparse point (junctions, mount points, cloud
/// placeholders). The publisher never follows these.
pub fn is_link_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Seconds since the Unix epoch, UTC.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// UTC civil date/time for `secs` since the epoch: (year, month, day, hour, minute, second).
pub fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        (rem / 3_600) as u32,
        (rem % 3_600 / 60) as u32,
        (rem % 60) as u32,
    )
}

/// RFC 3339 UTC timestamp, e.g. `2026-11-11T08:30:00Z`.
pub fn rfc3339(secs: u64) -> String {
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Default release id, `YYYYMMDD-HHMMSS` in UTC.
pub fn release_stamp(secs: u64) -> String {
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// `1.5 GiB`-style size for progress and summaries.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_match_known_values() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_794_385_845), "2026-11-11T08:30:45Z");
        assert_eq!(release_stamp(1_794_385_845), "20261111-083045");
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.json");
        write_atomic(&dest, b"one").unwrap();
        write_atomic(&dest, b"two").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"two");
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn in_use_errors_are_retried_only_on_windows_and_with_bounded_backoff() {
        let sharing = io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION);
        let lock = io::Error::from_raw_os_error(ERROR_LOCK_VIOLATION);
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        let missing = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(is_transient_in_use(&sharing), cfg!(windows));
        assert_eq!(is_transient_in_use(&lock), cfg!(windows));
        assert_eq!(is_transient_in_use(&denied), cfg!(windows));
        assert!(!is_transient_in_use(&missing));

        let delays: Vec<Duration> = retry_delays().collect();
        assert_eq!(delays.len(), 12);
        assert_eq!(delays[0], Duration::from_millis(25));
        assert!(delays.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(*delays.last().unwrap(), Duration::from_secs(1));
        assert!(delays.iter().sum::<Duration>() < Duration::from_secs(8));

        // A non-transient error is returned at once; success after transient failures (on
        // Windows) returns the value.
        let mut calls = 0;
        let result: io::Result<()> = retry_in_use(|| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
        if cfg!(windows) {
            let mut calls = 0;
            let value = retry_in_use(|| {
                calls += 1;
                if calls < 3 {
                    Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION))
                } else {
                    Ok(7)
                }
            })
            .unwrap();
            assert_eq!((value, calls), (7, 3));
        }
    }

    #[test]
    fn remove_file_retry_treats_missing_as_done() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x");
        fs::write(&path, b"x").unwrap();
        remove_file_retry(&path).unwrap();
        remove_file_retry(&path).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn containment_is_canonical_and_handles_missing_folders() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("site");
        fs::create_dir_all(site.join("sub")).unwrap();
        assert!(is_within(&site.join("keys/new/pack.key"), &site).unwrap());
        assert!(is_within(&site, &site).unwrap());
        assert!(is_within(&dir.path().join("site/sub/../x.key"), &site).unwrap());
        assert!(!is_within(&dir.path().join("keys/pack.key"), &site).unwrap());
        // A sibling whose name merely starts with the site's name is outside.
        assert!(!is_within(&dir.path().join("site2/pack.key"), &site).unwrap());
        #[cfg(unix)]
        {
            // A link to the site is the site.
            std::os::unix::fs::symlink(&site, dir.path().join("alias")).unwrap();
            assert!(is_within(&dir.path().join("alias/k/pack.key"), &site).unwrap());
        }
        #[cfg(windows)]
        {
            let upper = PathBuf::from(site.to_string_lossy().to_uppercase());
            assert!(is_within(&upper.join("KEYS"), &site).unwrap());
        }
        let error = ensure_outside_site("signing key", &site.join("a.key"), &site)
            .unwrap_err()
            .to_string();
        assert!(error.contains("inside the site folder"), "{error}");
    }

    #[test]
    fn key_files_in_the_site_are_found_anywhere() {
        let dir = tempfile::tempdir().unwrap();
        ensure_site_has_no_keys(dir.path()).unwrap();
        fs::create_dir_all(dir.path().join("launcher/0.5.0")).unwrap();
        fs::write(dir.path().join("launcher/0.5.0/x-setup.exe"), b"x").unwrap();
        ensure_site_has_no_keys(dir.path()).unwrap();
        fs::write(dir.path().join("launcher/0.5.0/Pack-Signing.KEY"), b"k").unwrap();
        let error = ensure_site_has_no_keys(dir.path()).unwrap_err().to_string();
        assert!(error.contains("Pack-Signing.KEY"), "{error}");
        assert!(is_key_file_name("a.pem") && !is_key_file_name("a.keys"));
    }

    #[test]
    fn site_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let first = SiteLock::acquire(dir.path()).unwrap();
        let error = SiteLock::acquire(dir.path()).err().unwrap();
        assert!(error.to_string().contains("another pz13p-publish run"));
        drop(first);
        SiteLock::acquire(dir.path()).unwrap();
    }
}
