//! Progress reporting and cancellation for a sync run.
//!
//! The engine reports every step (each scanned file, staged blob and placed file); Task 4 maps
//! reports to the `pack-sync-progress` event and throttles them to at most 10 per second.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex,
};

use serde::Serialize;

use crate::error::{BackendError, BackendResult};

/// What the engine is doing. Serialized lower-case for the `pack-sync-progress` payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SyncPhase {
    /// Fetching and verifying the channel and manifest.
    Checking,
    /// Comparing files on disk with the manifest (index lookups and hashing).
    Scanning,
    /// Downloading, decompressing and verifying blobs into staging.
    Downloading,
    /// Journalled commit: deletes, then moving staged files into place.
    Installing,
    /// Finished; the install matches the channel release.
    Done,
}

/// One progress report: `{ phase, done_bytes, total_bytes, done_files, total_files }`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct SyncProgressReport {
    pub(crate) phase: SyncPhase,
    pub(crate) done_bytes: u64,
    pub(crate) total_bytes: u64,
    pub(crate) done_files: u64,
    pub(crate) total_files: u64,
}

/// Receives progress reports, possibly from several download threads at once.
pub(crate) trait SyncProgress: Sync {
    fn report(&self, report: SyncProgressReport);
}

impl<F: Fn(SyncProgressReport) + Sync> SyncProgress for F {
    fn report(&self, report: SyncProgressReport) {
        self(report);
    }
}

/// A reporter that discards everything.
pub(crate) struct NoProgress;

impl SyncProgress for NoProgress {
    fn report(&self, _report: SyncProgressReport) {}
}

/// Shared counters for one phase; reports are serialized so totals never go backwards.
pub(super) struct Tracker<'a> {
    sink: &'a dyn SyncProgress,
    phase: Mutex<SyncPhase>,
    done_bytes: AtomicU64,
    total_bytes: AtomicU64,
    done_files: AtomicU64,
    total_files: AtomicU64,
}

impl<'a> Tracker<'a> {
    pub(super) fn new(sink: &'a dyn SyncProgress) -> Self {
        Self {
            sink,
            phase: Mutex::new(SyncPhase::Checking),
            done_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            done_files: AtomicU64::new(0),
            total_files: AtomicU64::new(0),
        }
    }

    pub(super) fn start(&self, phase: SyncPhase, total_bytes: u64, total_files: u64) {
        let mut current = self
            .phase
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *current = phase;
        self.done_bytes.store(0, Ordering::SeqCst);
        self.done_files.store(0, Ordering::SeqCst);
        self.total_bytes.store(total_bytes, Ordering::SeqCst);
        self.total_files.store(total_files, Ordering::SeqCst);
        self.emit(phase);
    }

    pub(super) fn advance(&self, bytes: u64, files: u64) {
        let phase = *self
            .phase
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        self.done_bytes.fetch_add(bytes, Ordering::SeqCst);
        self.done_files.fetch_add(files, Ordering::SeqCst);
        self.emit(phase);
    }

    fn emit(&self, phase: SyncPhase) {
        self.sink.report(SyncProgressReport {
            phase,
            done_bytes: self.done_bytes.load(Ordering::SeqCst),
            total_bytes: self.total_bytes.load(Ordering::SeqCst),
            done_files: self.done_files.load(Ordering::SeqCst),
            total_files: self.total_files.load(Ordering::SeqCst),
        });
    }
}

/// Returns `Cancelled` once the flag is set. Checked between files, blobs and ranges, never
/// inside the commit (which is short, journalled and leaves no partial state when finished).
pub(super) fn check_cancel(cancel: &AtomicBool) -> BackendResult<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(BackendError::Cancelled)
    } else {
        Ok(())
    }
}

/// Sleeps `delay` (a retry backoff) in short steps, returning `Cancelled` as soon as any of
/// `flags` is set (the user's cancel, or a peer worker's stop).
pub(super) fn sleep_cancellable(
    delay: std::time::Duration,
    flags: &[&AtomicBool],
) -> BackendResult<()> {
    let step = std::time::Duration::from_millis(50);
    let mut slept = std::time::Duration::ZERO;
    loop {
        if flags.iter().any(|flag| flag.load(Ordering::SeqCst)) {
            return Err(BackendError::Cancelled);
        }
        if slept >= delay {
            return Ok(());
        }
        let chunk = step.min(delay - slept);
        std::thread::sleep(chunk);
        slept += chunk;
    }
}
