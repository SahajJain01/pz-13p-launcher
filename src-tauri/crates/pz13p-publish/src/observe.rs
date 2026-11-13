//! Optional progress and message hooks for front ends other than the CLI (the Distributor
//! app). The CLI passes none: its output (stderr progress lines and notes) is unchanged; an
//! observer receives the same notes and counters in addition.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// One progress sample of a running phase (`label` as the CLI prints it: "hashing",
/// "checking packs", "compressing", "verifying").
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProgressUpdate {
    pub label: &'static str,
    pub files: u64,
    pub total_files: u64,
    pub bytes: u64,
    pub total_bytes: u64,
    pub elapsed: Duration,
}

/// Steps of a real publish with no counters, reported through [`Observer::stage`].
pub mod stage {
    /// Writing the new manifest (after the packs).
    pub const WRITING_MANIFEST: &str = "writing manifest";
    /// About to replace `channel/stable.json` (the publish itself).
    pub const SWITCHING_CHANNEL: &str = "switching channel";
    /// The channel was replaced: the release is live; history and read-back follow.
    pub const BOOKKEEPING: &str = "bookkeeping";
}

/// Receives progress and notes. Called from worker threads; implementations must be cheap.
pub trait Observer: Send + Sync {
    /// About every 100 ms while a counted phase runs, and once when it ends.
    fn progress(&self, _update: &ProgressUpdate) {}
    /// A line the CLI prints to stderr (notes and warnings), without the trailing newline.
    fn note(&self, _text: &str) {}
    /// A step with no counters (see [`stage`]).
    fn stage(&self, _stage: &'static str) {}
}

/// A shareable observer that keeps option structs `Clone + Debug`.
#[derive(Clone)]
pub struct ObserverHandle(pub Arc<dyn Observer>);

impl ObserverHandle {
    pub fn new(observer: impl Observer + 'static) -> Self {
        Self(Arc::new(observer))
    }
}

impl fmt::Debug for ObserverHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ObserverHandle")
    }
}

/// CLI-style reporting: `say` prints unless quiet, `warn` always prints; both reach the
/// observer.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reporter {
    pub quiet: bool,
    pub observer: Option<ObserverHandle>,
}

impl Reporter {
    pub fn say(&self, text: impl AsRef<str>) {
        let text = text.as_ref();
        if !self.quiet {
            eprintln!("{text}");
        }
        self.forward(text);
    }

    pub fn warn(&self, text: impl AsRef<str>) {
        let text = text.as_ref();
        eprintln!("{text}");
        self.forward(text);
    }

    pub fn stage(&self, stage: &'static str) {
        if let Some(observer) = &self.observer {
            observer.0.stage(stage);
        }
    }

    fn forward(&self, text: &str) {
        if let Some(observer) = &self.observer {
            observer.0.note(text);
        }
    }
}
