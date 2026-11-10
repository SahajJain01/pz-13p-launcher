//! Downloads planned ranges into `<root>/.pack/staging/<sha256>`.
//!
//! Each range is streamed: gap bytes are skipped, each blob is decompressed (bounded by its
//! manifest size) straight into a `.part` file while being hashed, verified and renamed to its
//! content hash. Staged blobs are not fsynced one by one (a serial flush per blob made a
//! 180k-file install take tens of minutes): staging is only trusted after re-hashing, and
//! [`Staging::flush`] makes every blob a commit will place durable, in parallel, right before
//! the commit. Nothing is held in memory beyond I/O buffers, so the real
//! pack's 350 MB file costs no more RAM than a 1 KB one (review M-5).
//!
//! Up to `concurrency` ranges download at once. A failed range is retried with exponential
//! backoff (cancellable) and resumes at the first blob not yet staged; the retry budget resets
//! whenever an attempt staged at least one blob, so a long range that keeps making progress
//! through intermittent drops is not abandoned. Staged blobs survive restarts; one left by an
//! earlier run is re-hashed before it is trusted.
//!
//! Cancellation and a failed peer worker are noticed on every read of a response body, so a
//! large blob stops within one socket read instead of streaming to the end.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Mutex,
    },
    time::Duration,
};

use pack_core::{
    limits::RANGE_MERGE_GAP_BYTES, pack_object_path, BlobFetch, Codec, FetchRange, Sha256Stream,
};

use super::{
    http::{FetchError, HttpClient, RangeBody},
    progress::{check_cancel, sleep_cancellable, SyncPhase, Tracker},
    state::read_dir_names,
};
use crate::{
    error::{BackendError, BackendResult},
    paths::{
        ensure_existing_components_safe, open_read_no_reparse_for, open_write_no_reparse,
        reject_open_handle_reparse, reject_reparse, remove_file_no_reparse, rename_file_no_reparse,
        retry_sharing_violation, set_open_reparse_point,
    },
};

/// Parallel flushes in [`Staging::flush`]. Journaling file systems batch concurrent flushes
/// into shared commits, so throughput scales with the number in flight (measured on ext4:
/// 16 threads ~2,000 files/s, 64 threads ~7,700 files/s). The threads only wait on I/O, so
/// they get small stacks.
const FLUSH_THREADS: usize = 64;
const FLUSH_STACK_BYTES: usize = 256 * 1024;

/// Largest zstd window the decoder accepts (2^25 = 32 MiB). The publisher pins a 2^23 window
/// (`pack_core::limits::ZSTD_WINDOW_LOG`); the cap bounds what an unverified response can make
/// each worker allocate before the hash check (zstd's default limit is 2^27 = 128 MiB). A
/// frame needing more is rejected as a pack-integrity failure.
pub(super) const ZSTD_WINDOW_LOG_MAX: u32 = pack_core::limits::ZSTD_WINDOW_LOG_MAX;

/// A streaming zstd decoder with the window cap applied.
pub(super) fn blob_decoder<R: Read>(
    reader: R,
) -> io::Result<zstd::stream::read::Decoder<'static, io::BufReader<R>>> {
    let mut decoder = zstd::stream::read::Decoder::new(reader)?;
    decoder.window_log_max(ZSTD_WINDOW_LOG_MAX)?;
    Ok(decoder)
}

/// Retry policy for one range: `max_retries` retries after the first attempt, waiting
/// `base_delay * 2^n` (capped at `max_delay`) in between.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RetrySettings {
    pub(crate) max_retries: u32,
    pub(crate) base_delay: Duration,
    pub(crate) max_delay: Duration,
}

impl Default for RetrySettings {
    fn default() -> Self {
        Self {
            max_retries: 5,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
        }
    }
}

impl RetrySettings {
    pub(super) fn delay(&self, retry: u32) -> Duration {
        let factor = 1_u32
            .checked_shl(retry.saturating_sub(1))
            .unwrap_or(u32::MAX);
        self.base_delay.saturating_mul(factor).min(self.max_delay)
    }
}

pub(super) struct Staging<'a> {
    pub(super) root: &'a Path,
    pub(super) dir: PathBuf,
}

impl Staging<'_> {
    pub(super) fn blob(&self, sha256: &str) -> PathBuf {
        self.dir.join(sha256)
    }

    /// Removes `.part` files from interrupted runs.
    pub(super) fn remove_partials(&self) -> BackendResult<()> {
        for name in read_dir_names(&self.dir)? {
            if name.ends_with(".part") {
                self.remove_entry(&self.dir.join(name))?;
            }
        }
        Ok(())
    }

    /// Removes everything staged (after a successful commit, or when already up to date).
    pub(super) fn purge(&self) -> BackendResult<()> {
        for name in read_dir_names(&self.dir)? {
            self.remove_entry(&self.dir.join(name))?;
        }
        Ok(())
    }

    /// Flushes the staged blobs `sha256s` to disk (in parallel) so that renaming them into the
    /// install tree can never leave a file whose data was lost in a power failure while the
    /// index vouches for it.
    pub(super) fn flush(&self, sha256s: &[&str], cancel: &AtomicBool) -> BackendResult<()> {
        let paths: Vec<PathBuf> = sha256s.iter().map(|sha256| self.blob(sha256)).collect();
        flush_files(self.root, &paths, cancel)
    }

    /// Removes one staging entry. Staging is launcher-owned, so a folder found where a blob
    /// belongs (only possible through outside interference) is removed with its contents
    /// rather than wedging every later sync; links and reparse points are still refused.
    pub(super) fn remove_entry(&self, path: &Path) -> BackendResult<()> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => {
                reject_reparse(path)?;
                crate::paths::reject_reparse_tree(path)?;
                fs::remove_dir_all(path)
                    .map_err(|error| BackendError::io("remove staging folder", path, error))
            }
            Ok(_) => remove_file_no_reparse(self.root, path).map(|_| ()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BackendError::io("inspect", path, error)),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct FetchStats {
    /// Bytes received from the server (range bodies, including merged gaps).
    pub(super) downloaded_bytes: u64,
    /// Blobs downloaded and staged in this run.
    pub(super) fetched_blobs: u64,
    /// Blobs reused from staging left by an earlier run.
    pub(super) reused_blobs: u64,
}

pub(super) struct Fetcher<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) staging: &'a Staging<'a>,
    pub(super) pack_sizes: &'a BTreeMap<String, u64>,
    pub(super) concurrency: usize,
    pub(super) retry: RetrySettings,
    pub(super) tracker: &'a Tracker<'a>,
    pub(super) cancel: &'a AtomicBool,
}

struct Shared {
    staged: Mutex<HashSet<String>>,
    downloaded: AtomicU64,
    fetched: AtomicU64,
    part_counter: AtomicU64,
}

impl Shared {
    fn is_staged(&self, sha256: &str) -> bool {
        self.staged
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains(sha256)
    }

    fn mark_staged(&self, sha256: &str) {
        self.staged
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(sha256.to_owned());
    }
}

impl Fetcher<'_> {
    pub(super) fn fetch_all(&self, ranges: &[FetchRange]) -> BackendResult<FetchStats> {
        let shared = Shared {
            staged: Mutex::new(HashSet::new()),
            downloaded: AtomicU64::new(0),
            fetched: AtomicU64::new(0),
            part_counter: AtomicU64::new(0),
        };
        let mut stats = FetchStats::default();
        self.staging.remove_partials()?;

        // Blobs staged by an earlier run are trusted only after re-hashing.
        let mut total_bytes = 0;
        let mut total_files = 0;
        for fetch in ranges.iter().flat_map(|range| &range.blobs) {
            check_cancel(self.cancel)?;
            if self.verify_staged(fetch)? {
                shared.mark_staged(&fetch.sha256);
                stats.reused_blobs += 1;
            } else {
                total_bytes += fetch.blob.length;
                total_files += fetch.paths.len() as u64;
            }
        }
        self.tracker
            .start(SyncPhase::Downloading, total_bytes, total_files);

        let pending: Vec<&FetchRange> = ranges
            .iter()
            .filter(|range| {
                range
                    .blobs
                    .iter()
                    .any(|fetch| !shared.is_staged(&fetch.sha256))
            })
            .collect();
        let workers = self.concurrency.clamp(1, 16).min(pending.len());
        let next = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        let failure: Mutex<Option<BackendError>> = Mutex::new(None);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    if stop.load(Ordering::SeqCst) || self.cancel.load(Ordering::SeqCst) {
                        return;
                    }
                    let at = next.fetch_add(1, Ordering::SeqCst);
                    let Some(range) = pending.get(at) else {
                        return;
                    };
                    if let Err(error) = self.fetch_range(range, &shared, &stop) {
                        failure
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .get_or_insert(error);
                        stop.store(true, Ordering::SeqCst);
                        return;
                    }
                });
            }
        });
        let failure = failure
            .into_inner()
            .unwrap_or_else(|poison| poison.into_inner());
        match failure {
            Some(BackendError::Cancelled) | None => check_cancel(self.cancel)?,
            Some(error) => return Err(error),
        }
        stats.downloaded_bytes = shared.downloaded.load(Ordering::SeqCst);
        stats.fetched_blobs = shared.fetched.load(Ordering::SeqCst);
        Ok(stats)
    }

    /// True when `staging/<sha>` exists with the right size and hash; a bad one is removed.
    fn verify_staged(&self, fetch: &BlobFetch) -> BackendResult<bool> {
        let path = self.staging.blob(&fetch.sha256);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && metadata.len() == fetch.size => {}
            Ok(_) => {
                self.staging.remove_entry(&path)?;
                return Ok(false);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(BackendError::io("inspect", &path, error)),
        }
        let file = open_read_no_reparse_for(self.staging.root, &path, "verify staged file")?;
        let (size, sha256) = pack_core::hash_reader(io::BufReader::with_capacity(1 << 20, file))
            .map_err(|error| BackendError::io("verify staged file", &path, error))?;
        if size == fetch.size && sha256 == fetch.sha256 {
            Ok(true)
        } else {
            remove_file_no_reparse(self.staging.root, &path)?;
            Ok(false)
        }
    }

    fn fetch_range(
        &self,
        range: &FetchRange,
        shared: &Shared,
        stop: &AtomicBool,
    ) -> BackendResult<()> {
        let pack_size = *self.pack_sizes.get(&range.pack).ok_or_else(|| {
            BackendError::PackIntegrity(format!(
                "pack {} is not listed in the manifest",
                range.pack
            ))
        })?;
        let mut retries = 0;
        loop {
            check_cancel(self.cancel)?;
            let remaining: Vec<&BlobFetch> = range
                .blobs
                .iter()
                .filter(|fetch| !shared.is_staged(&fetch.sha256))
                .collect();
            let Some(span) = next_span(&remaining) else {
                return Ok(());
            };
            match self.fetch_span(&range.pack, pack_size, &span, shared, stop) {
                Ok(()) => {}
                Err(FetchError::Transient(error)) => {
                    // Progress (a blob staged by this attempt) earns a fresh retry budget.
                    if span.iter().any(|fetch| shared.is_staged(&fetch.sha256)) {
                        retries = 0;
                    }
                    retries += 1;
                    if retries > self.retry.max_retries {
                        return Err(error);
                    }
                    sleep_cancellable(self.retry.delay(retries), &[self.cancel, stop])?;
                }
                Err(FetchError::Fatal(error)) => return Err(error),
            }
        }
    }

    /// One HTTP request covering `span` (non-overlapping blobs sorted by offset).
    fn fetch_span(
        &self,
        pack: &str,
        pack_size: u64,
        span: &[&BlobFetch],
        shared: &Shared,
        stop: &AtomicBool,
    ) -> Result<(), FetchError> {
        let (Some(first), Some(last)) = (span.first(), span.last()) else {
            return Ok(());
        };
        let start = first.blob.offset;
        let end = last.blob.end();
        let object = pack_object_path(pack);
        let mut body = self.client.get_range(&object, start, end, pack_size)?;
        let mut guarded = Guarded {
            inner: &mut body,
            flags: [self.cancel, stop],
            failure: None,
        };
        let mut position = start;
        for fetch in span {
            check_cancel(self.cancel)?;
            let gap = fetch.blob.offset - position;
            let skipped = io::copy(&mut (&mut guarded).take(gap), &mut io::sink())
                .map_err(|error| guarded.classify(&object, error))?;
            shared.downloaded.fetch_add(skipped, Ordering::SeqCst);
            if skipped != gap {
                return Err(FetchError::Transient(BackendError::Network(format!(
                    "{object}: range body ended early"
                ))));
            }
            self.stage_blob(&object, &mut guarded, fetch, shared)?;
            shared
                .downloaded
                .fetch_add(fetch.blob.length, Ordering::SeqCst);
            position = fetch.blob.end();
        }
        body.finish()
    }

    fn stage_blob(
        &self,
        object: &str,
        body: &mut Guarded<'_, &mut RangeBody>,
        fetch: &BlobFetch,
        shared: &Shared,
    ) -> Result<(), FetchError> {
        let counter = shared.part_counter.fetch_add(1, Ordering::SeqCst);
        let part = self.staging.dir.join(format!(
            "{}.{}.{counter}.part",
            fetch.sha256,
            std::process::id()
        ));
        let result = self.decode_to(object, body, fetch, &part);
        if result.is_err() {
            let _ = remove_file_no_reparse(self.staging.root, &part);
            return result;
        }
        rename_file_no_reparse(self.staging.root, &part, &self.staging.blob(&fetch.sha256))
            .map_err(FetchError::Fatal)?;
        shared.mark_staged(&fetch.sha256);
        shared.fetched.fetch_add(1, Ordering::SeqCst);
        self.tracker
            .advance(fetch.blob.length, fetch.paths.len() as u64);
        Ok(())
    }

    /// Streams one blob from `body` into `part`, verifying size and SHA-256.
    fn decode_to(
        &self,
        object: &str,
        body: &mut Guarded<'_, &mut RangeBody>,
        fetch: &BlobFetch,
        part: &Path,
    ) -> Result<(), FetchError> {
        let file = open_write_no_reparse(self.staging.root, part, false)?;
        let mut sink = HashingWriter {
            // Sized to the blob: a 1 MiB buffer per tiny file costs an mmap/munmap each.
            inner: BufWriter::with_capacity(
                usize::try_from(fetch.size).map_or(1 << 20, |size| size.clamp(4096, 1 << 20)),
                file,
            ),
            hash: Sha256Stream::new(),
            failed: false,
        };
        let mut source = (&mut *body).take(fetch.blob.length);
        let copied = match fetch.blob.codec {
            Codec::Raw => io::copy(&mut source, &mut sink),
            Codec::Zstd => blob_decoder(&mut source).and_then(|decoder| {
                io::copy(&mut decoder.take(fetch.size.saturating_add(1)), &mut sink)
            }),
        };
        // Stay aligned with the range even if a zstd frame ended before the stored length.
        let drained = copied.map_err(|error| (error, sink.failed)).and_then(|_| {
            io::copy(&mut source, &mut io::sink())
                .map(|_| ())
                .map_err(|error| (error, false))
        });
        let unread = source.limit();
        if let Err((error, sink_failed)) = drained {
            return Err(if body.failure.is_some() {
                body.classify(object, error)
            } else if sink_failed {
                FetchError::Fatal(BackendError::io("write staged file", part, error))
            } else {
                FetchError::Fatal(BackendError::PackIntegrity(format!(
                    "{object}: blob {} cannot be decoded: {error}",
                    fetch.sha256
                )))
            });
        }
        if unread != 0 {
            return Err(FetchError::Transient(BackendError::Network(format!(
                "{object}: range body ended early"
            ))));
        }
        let HashingWriter { inner, hash, .. } = sink;
        let _file = inner.into_inner().map_err(|error| {
            FetchError::Fatal(BackendError::io(
                "write staged file",
                part,
                error.into_error(),
            ))
        })?;
        let (size, sha256) = hash.finish();
        if size != fetch.size || sha256 != fetch.sha256 {
            return Err(FetchError::Fatal(BackendError::PackIntegrity(format!(
                "{object}: blob content does not match the manifest (expected {} bytes {}, got {size} bytes {sha256})",
                fetch.size, fetch.sha256
            ))));
        }
        Ok(())
    }
}

/// Flushes the regular files `paths` (below `root`) to disk, [`FLUSH_THREADS`] at a time.
pub(super) fn flush_files(
    root: &Path,
    paths: &[PathBuf],
    cancel: &AtomicBool,
) -> BackendResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let next = AtomicUsize::new(0);
    let failure: Mutex<Option<BackendError>> = Mutex::new(None);
    let stop = AtomicBool::new(false);
    let spawned = std::thread::scope(|scope| {
        for _ in 0..FLUSH_THREADS.min(paths.len()) {
            std::thread::Builder::new()
                .stack_size(FLUSH_STACK_BYTES)
                .spawn_scoped(scope, || loop {
                    if stop.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
                        return;
                    }
                    let Some(path) = paths.get(next.fetch_add(1, Ordering::SeqCst)) else {
                        return;
                    };
                    if let Err(error) = flush_one(root, path) {
                        failure
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .get_or_insert(error);
                        stop.store(true, Ordering::SeqCst);
                        return;
                    }
                })?;
        }
        Ok::<(), io::Error>(())
    });
    // If a thread could not be spawned, the ones that did have finished: flush whatever is
    // left on this thread.
    if spawned.is_err() && !stop.load(Ordering::SeqCst) {
        while let Some(path) = paths.get(next.fetch_add(1, Ordering::SeqCst)) {
            check_cancel(cancel)?;
            flush_one(root, path)?;
        }
    }
    if let Some(error) = failure
        .into_inner()
        .unwrap_or_else(|poison| poison.into_inner())
    {
        return Err(error);
    }
    check_cancel(cancel)
}

fn flush_one(root: &Path, path: &Path) -> BackendResult<()> {
    // Write access (no create, no truncate): Windows' FlushFileBuffers requires it. A file
    // just written is often briefly held by antivirus or the indexer with deny-write
    // sharing, so the open is retried like renames and removes are.
    ensure_existing_components_safe(root, path)?;
    let mut options = fs::OpenOptions::new();
    options.write(true);
    set_open_reparse_point(&mut options);
    let file = retry_sharing_violation(|| options.open(path))
        .map_err(|error| BackendError::io("open file to flush", path, error))?;
    reject_open_handle_reparse(&file, path)?;
    file.sync_all()
        .map_err(|error| BackendError::io("flush file", path, error))
}

fn transient(object: &str, error: io::Error) -> FetchError {
    FetchError::Transient(BackendError::Network(format!("{object}: {error}")))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReadFailure {
    /// The network side failed (connection, timeout, stall watchdog, short body).
    Network,
    /// The user cancelled or another worker failed; stop without retrying.
    Aborted,
}

/// A response body that checks the cancel and stop flags before every read and remembers
/// whether an error came from the network side (as opposed to decoding or writing).
struct Guarded<'a, R: Read> {
    inner: R,
    flags: [&'a AtomicBool; 2],
    failure: Option<ReadFailure>,
}

impl<R: Read> Guarded<'_, R> {
    fn classify(&self, object: &str, error: io::Error) -> FetchError {
        match self.failure {
            // `Cancelled` from a stopped peer never wins: the peer's own error is recorded
            // first (see `fetch_all`).
            Some(ReadFailure::Aborted) => FetchError::Fatal(BackendError::Cancelled),
            _ => transient(object, error),
        }
    }
}

impl<R: Read> Read for Guarded<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.flags.iter().any(|flag| flag.load(Ordering::SeqCst)) {
            self.failure = Some(ReadFailure::Aborted);
            return Err(io::Error::other("download aborted"));
        }
        self.inner
            .read(buffer)
            .inspect_err(|_| self.failure = Some(ReadFailure::Network))
    }
}

/// The leading run of `remaining` blobs one request should cover: non-overlapping, sorted by
/// offset, gaps of at most [`RANGE_MERGE_GAP_BYTES`]. For a fresh range this is exactly the
/// planned range (pack-core merges with the same rule), so no extra bytes are requested.
fn next_span<'a>(remaining: &[&'a BlobFetch]) -> Option<Vec<&'a BlobFetch>> {
    let first = *remaining.first()?;
    let mut span = vec![first];
    let mut end = first.blob.end();
    for fetch in &remaining[1..] {
        if fetch.blob.offset < end {
            // Overlapping blobs (never written by the publisher) go to a later request.
            continue;
        }
        if fetch.blob.offset > end.saturating_add(RANGE_MERGE_GAP_BYTES) {
            break;
        }
        span.push(fetch);
        end = fetch.blob.end();
    }
    Some(span)
}

struct HashingWriter<W: Write> {
    inner: W,
    hash: Sha256Stream,
    failed: bool,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self.inner.write(buffer) {
            Ok(written) => {
                self.hash.update(&buffer[..written]);
                Ok(written)
            }
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush().inspect_err(|_| self.failed = true)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pack_core::{BlobFetch, BlobRef, Codec};

    use std::io::{Read, Write};

    use super::{blob_decoder, next_span, RetrySettings, ZSTD_WINDOW_LOG_MAX};

    fn decode(frame: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        blob_decoder(frame)?.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn zstd_windows_above_the_cap_are_refused() {
        let data: Vec<u8> = (0..200_000_u32).map(|n| (n % 251) as u8).collect();
        // The publisher's codec (level 19, size known) stays within the cap.
        let published = zstd::bulk::compress(&data, 19).unwrap();
        assert_eq!(decode(&published).unwrap(), data);
        // A frame declaring a larger window (no content size) is rejected before allocation.
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
        encoder.include_contentsize(false).unwrap();
        encoder.window_log(ZSTD_WINDOW_LOG_MAX + 1).unwrap();
        encoder.write_all(&data).unwrap();
        let oversized = encoder.finish().unwrap();
        assert!(decode(&oversized).is_err());
    }

    fn blob(offset: u64, length: u64) -> BlobFetch {
        BlobFetch {
            blob: BlobRef {
                pack: "p".into(),
                offset,
                length,
                codec: Codec::Raw,
            },
            size: length,
            sha256: format!("{offset}"),
            paths: vec![],
        }
    }

    #[test]
    fn spans_merge_small_gaps_and_skip_overlaps() {
        let a = blob(0, 10);
        let b = blob(5, 10);
        let c = blob(20, 10);
        let d = blob(20 + 10 + (1 << 20) + 1, 5);
        let remaining = [&a, &b, &c, &d];
        let span = next_span(&remaining).unwrap();
        assert_eq!(
            span.iter().map(|f| f.blob.offset).collect::<Vec<_>>(),
            [0, 20]
        );
        assert!(next_span(&[]).is_none());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let retry = RetrySettings {
            max_retries: 5,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_millis(1000),
        };
        assert_eq!(retry.delay(1), Duration::from_millis(100));
        assert_eq!(retry.delay(2), Duration::from_millis(200));
        assert_eq!(retry.delay(4), Duration::from_millis(800));
        assert_eq!(retry.delay(5), Duration::from_millis(1000));
        assert_eq!(retry.delay(40), Duration::from_millis(1000));
    }
}
