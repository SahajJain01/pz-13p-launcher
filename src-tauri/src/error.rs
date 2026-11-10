use std::{fmt, io, path::Path};

#[derive(Debug)]
pub(crate) enum BackendError {
    InvalidPath(String),
    InvalidManifest(String),
    InvalidSettings(String),
    InvalidArchive(String),
    NotFound(String),
    RootMismatch,
    SourceChanged,
    DestinationChanged,
    MaintenanceBusy,
    GameRunning,
    /// `GameRunning` as seen by Play: the same condition, worded for a launch (FN-3).
    GameAlreadyRunning,
    Cancelled,
    /// The pack server could not be reached or answered outside the HTTP contract
    /// (status, length, range, redirect). Nothing in the install root was changed.
    Network(String),
    /// Signed release data failed verification (signature, manifest or content hash, size,
    /// format). Nothing in the install root was changed.
    PackIntegrity(String),
    /// The channel points at a release older than the installed one (review M-7).
    PackDowngrade {
        installed: String,
        channel: String,
    },
    /// Files on disk block the release layout (a folder where a file goes, or a player file
    /// where a folder goes). Detected before any change.
    PackConflict(String),
    /// A pack-state refusal worded for the player, shown as is: Play while the pack is not
    /// installed, an update was interrupted or the install is behind the reachable channel;
    /// a Workshop import that cannot run.
    Refused(crate::ipc_error::ErrorCode, String),
    Io {
        operation: &'static str,
        path: String,
        source: io::Error,
    },
}

impl BackendError {
    /// Play reaches the shared lock/process guard too; reword its refusal so it does not
    /// talk about optimization or maintenance state.
    pub(crate) fn for_play(self) -> Self {
        match self {
            Self::GameRunning => Self::GameAlreadyRunning,
            other => other,
        }
    }

    pub(crate) fn io(operation: &'static str, path: &Path, source: io::Error) -> Self {
        Self::Io {
            operation,
            path: path.display().to_string(),
            source,
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(message) => write!(formatter, "Unsafe path: {message}"),
            Self::InvalidManifest(message) => {
                write!(formatter, "Invalid optimization manifest: {message}")
            }
            Self::InvalidSettings(message) => {
                write!(formatter, "Invalid launcher settings: {message}")
            }
            Self::InvalidArchive(message) => {
                write!(formatter, "Invalid optimization archive: {message}")
            }
            Self::NotFound(message) => formatter.write_str(message),
            Self::RootMismatch => formatter.write_str(
                "The optimization manifest belongs to a different Project Zomboid installation",
            ),
            Self::SourceChanged => formatter.write_str(
                "Optimization source or allocation changed; use Delete Everything to restore originals before applying again",
            ),
            Self::DestinationChanged => formatter.write_str(
                "Managed Project Zomboid files changed; use Delete Everything to restore originals before applying again",
            ),
            Self::MaintenanceBusy => formatter.write_str(
                "Another launcher instance is using optimization or maintenance state; retry after it finishes",
            ),
            Self::GameRunning => formatter.write_str(
                "Project Zomboid is running; close the game before changing optimization or maintenance state",
            ),
            Self::GameAlreadyRunning => formatter.write_str(
                "Project Zomboid is already running. Close it before launching again.",
            ),
            Self::Cancelled => formatter.write_str("Operation cancelled; no files were changed"),
            Self::Network(message) => write!(formatter, "Could not download the pack: {message}"),
            Self::PackIntegrity(message) => {
                write!(formatter, "Pack verification failed: {message}")
            }
            Self::PackDowngrade { installed, channel } => write!(
                formatter,
                "The published pack ({channel}) is older than the installed pack ({installed}); refusing to downgrade"
            ),
            Self::PackConflict(message) => write!(formatter, "Pack files are blocked: {message}"),
            Self::Refused(_, message) => formatter.write_str(message),
            Self::Io {
                operation,
                path,
                source,
            } => write!(formatter, "Failed to {operation} {path}: {source}"),
        }
    }
}

impl std::error::Error for BackendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::InvalidPath(_)
            | Self::InvalidManifest(_)
            | Self::InvalidSettings(_)
            | Self::InvalidArchive(_)
            | Self::NotFound(_)
            | Self::RootMismatch
            | Self::SourceChanged
            | Self::DestinationChanged
            | Self::MaintenanceBusy
            | Self::GameRunning
            | Self::GameAlreadyRunning
            | Self::Cancelled
            | Self::Network(_)
            | Self::PackIntegrity(_)
            | Self::PackDowngrade { .. }
            | Self::PackConflict(_)
            | Self::Refused(..) => None,
        }
    }
}

pub(crate) type BackendResult<T> = Result<T, BackendError>;

#[cfg(test)]
mod tests {
    use super::BackendError;

    #[test]
    fn display_labels_match_the_error_kind() {
        assert_eq!(
            BackendError::InvalidSettings("Invalid preferences file".into()).to_string(),
            "Invalid launcher settings: Invalid preferences file"
        );
        assert_eq!(
            BackendError::InvalidArchive("Launcher.xml: too many entries".into()).to_string(),
            "Invalid optimization archive: Launcher.xml: too many entries"
        );
        assert_eq!(
            BackendError::InvalidPath("x".into()).to_string(),
            "Unsafe path: x"
        );
        assert!(BackendError::GameRunning
            .to_string()
            .starts_with("Project Zomboid is running"));
        assert!(BackendError::MaintenanceBusy
            .to_string()
            .starts_with("Another launcher instance"));
        assert_eq!(
            BackendError::GameAlreadyRunning.to_string(),
            "Project Zomboid is already running. Close it before launching again."
        );
        assert_eq!(
            BackendError::Cancelled.to_string(),
            "Operation cancelled; no files were changed"
        );
    }

    // FN-3: Play shares the lock/process guard with maintenance but must not tell the user
    // to stop changing "optimization or maintenance state"; maintenance keeps its wording.
    #[test]
    fn play_rewords_only_the_game_running_refusal() {
        let play = BackendError::GameRunning.for_play().to_string();
        assert_eq!(
            play,
            "Project Zomboid is already running. Close it before launching again."
        );
        assert!(!play.contains("maintenance"));
        assert!(BackendError::GameRunning
            .to_string()
            .contains("optimization or maintenance state"));
        assert!(matches!(
            BackendError::MaintenanceBusy.for_play(),
            BackendError::MaintenanceBusy
        ));
    }
}
