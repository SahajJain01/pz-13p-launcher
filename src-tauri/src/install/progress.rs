//! The `pack-sync-progress` event: `{ phase, doneBytes, totalBytes, doneFiles, totalFiles }`,
//! throttled to at most one event per [`MIN_INTERVAL`] (10 per second) plus a final event.
//!
//! The sync engine reports every scanned file, blob and placed file (180k+ per first install);
//! [`Throttle`] forwards a report only when the interval since the last emitted one has passed
//! and keeps the newest suppressed report, which [`Throttle::finish`] emits at the end so the
//! UI always sees the final totals.
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::sync::{SyncPhase, SyncProgress, SyncProgressReport};

pub(crate) const PROGRESS_EVENT: &str = "pack-sync-progress";
pub(crate) const MIN_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProgressPhase {
    Checking,
    Scanning,
    Downloading,
    Installing,
    Done,
    /// Copying the Steam Workshop item into the install root (migration).
    Import,
}

impl From<SyncPhase> for ProgressPhase {
    fn from(phase: SyncPhase) -> Self {
        match phase {
            SyncPhase::Checking => Self::Checking,
            SyncPhase::Scanning => Self::Scanning,
            SyncPhase::Downloading => Self::Downloading,
            SyncPhase::Installing => Self::Installing,
            SyncPhase::Done => Self::Done,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProgressEvent {
    pub(crate) phase: ProgressPhase,
    pub(crate) done_bytes: u64,
    pub(crate) total_bytes: u64,
    pub(crate) done_files: u64,
    pub(crate) total_files: u64,
}

impl From<SyncProgressReport> for ProgressEvent {
    fn from(report: SyncProgressReport) -> Self {
        Self {
            phase: report.phase.into(),
            done_bytes: report.done_bytes,
            total_bytes: report.total_bytes,
            done_files: report.done_files,
            total_files: report.total_files,
        }
    }
}

struct State {
    last_emit: Option<Instant>,
    pending: Option<ProgressEvent>,
}

/// Rate-limits progress events; safe to call from several download threads.
pub(crate) struct Throttle<F: Fn(ProgressEvent) + Sync> {
    emit: F,
    interval: Duration,
    state: Mutex<State>,
}

impl<F: Fn(ProgressEvent) + Sync> Throttle<F> {
    pub(crate) fn new(emit: F) -> Self {
        Self::with_interval(emit, MIN_INTERVAL)
    }

    pub(crate) fn with_interval(emit: F, interval: Duration) -> Self {
        Self {
            emit,
            interval,
            state: Mutex::new(State {
                last_emit: None,
                pending: None,
            }),
        }
    }

    pub(crate) fn report(&self, event: ProgressEvent) {
        self.report_at(event, Instant::now());
    }

    /// [`Self::report`] with an explicit clock (tests).
    pub(crate) fn report_at(&self, event: ProgressEvent, now: Instant) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let due = state
            .last_emit
            .is_none_or(|last| now.saturating_duration_since(last) >= self.interval);
        if due {
            state.last_emit = Some(now);
            state.pending = None;
            // Emitted under the lock so events never reach the UI out of order.
            (self.emit)(event);
        } else {
            state.pending = Some(event);
        }
    }

    /// Emits the newest suppressed report, if any (the final event of a run).
    pub(crate) fn finish(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(event) = state.pending.take() {
            (self.emit)(event);
        }
    }
}

impl<F: Fn(ProgressEvent) + Sync> SyncProgress for Throttle<F> {
    fn report(&self, report: SyncProgressReport) {
        Throttle::report(self, report.into());
    }
}
