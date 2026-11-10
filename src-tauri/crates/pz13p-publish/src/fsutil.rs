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

/// Renames `from` over `to`, retrying briefly when the destination is momentarily in use (a
/// web server reading the old file can cause a sharing violation on Windows).
pub fn rename_replace(from: &Path, to: &Path) -> Result<()> {
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && attempt < 20 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("replacing {} with {}", to.display(), from.display()))
            }
        }
    }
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
    fn site_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let first = SiteLock::acquire(dir.path()).unwrap();
        let error = SiteLock::acquire(dir.path()).err().unwrap();
        assert!(error.to_string().contains("another pz13p-publish run"));
        drop(first);
        SiteLock::acquire(dir.path()).unwrap();
    }
}
