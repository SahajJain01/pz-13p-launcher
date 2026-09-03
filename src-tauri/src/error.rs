use std::{fmt, io, path::Path};

#[derive(Debug)]
pub(crate) enum BackendError {
    InvalidPath(String),
    InvalidManifest(String),
    NotFound(String),
    RootMismatch,
    SourceChanged,
    DestinationChanged,
    MaintenanceBusy,
    Cancelled,
    Io {
        operation: &'static str,
        path: String,
        source: io::Error,
    },
}

impl BackendError {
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
            Self::Cancelled => formatter.write_str("Operation cancelled; no files were changed"),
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
            | Self::NotFound(_)
            | Self::RootMismatch
            | Self::SourceChanged
            | Self::DestinationChanged
            | Self::MaintenanceBusy => None,
            Self::Cancelled => None,
        }
    }
}

pub(crate) type BackendResult<T> = Result<T, BackendError>;
