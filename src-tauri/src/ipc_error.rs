//! The IPC error contract (Task 5 review I-5). Every Tauri command error is one string,
//! `[E_CODE] human message`: a stable machine code in brackets, a space, then the text shown
//! to the player. The UI matches only on the code and strips the prefix for display; the
//! wording can change freely.
//!
//! The code list lives here only. `src-tauri/tests/fixtures/error-codes.json` lists the same
//! codes and is asserted both by `every_code_is_in_the_shared_fixture` below and by the
//! frontend suite against `src/native-errors.ts`, so neither side can drift.
use std::fmt;

use serde::{Serialize, Serializer};

use crate::error::BackendError;

/// Stable machine codes. Never rename a code; add a new one instead.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ErrorCode {
    /// The player cancelled (native confirmation, or Cancel during sync/verify/import).
    Cancelled,
    /// Project Zomboid runs; maintenance refuses.
    GameRunning,
    /// Project Zomboid runs; Play refuses.
    GameAlreadyRunning,
    /// The maintenance lock is held, or another pack operation runs in this launcher.
    Busy,
    /// The Steam Workshop copy still owns applied optimizations (Apply or import refused).
    WorkshopOptimized,
    /// The Steam Workshop copy is reached through a symbolic link or junction, so its
    /// optimization state cannot be checked (Apply or import refused).
    WorkshopLinked,
    /// The Steam Workshop copy holds an unfinished v0.4 Delete Everything marker (Apply or
    /// import refused).
    WorkshopDeleteInterrupted,
    /// The modpack is not installed (Play).
    NotInstalled,
    /// The import target already holds an install.
    AlreadyInstalled,
    /// An update did not finish; the next sync finishes it.
    UpdateInterrupted,
    /// The install is behind the reachable channel (Play).
    Behind,
    /// Delete Data / Delete Everything removed modpack files; Verify files repairs them.
    NeedsRepair,
    /// The update server could not be reached.
    Offline,
    /// The published release is older than the installed one (sync refuses the downgrade).
    Downgrade,
    /// Signed release data or local pack state failed verification.
    PackIntegrity,
    /// Files on disk block the release layout.
    PackConflict,
    /// A supplied path or folder is not acceptable.
    InvalidPath,
    /// The install folder holds content and cannot be used or replaced.
    RootNotEmpty,
    /// No install folder has been chosen.
    NoInstallRoot,
    /// No Steam Workshop copy was found (import).
    NoWorkshop,
    InvalidManifest,
    InvalidSettings,
    InvalidArchive,
    NotFound,
    RootMismatch,
    SourceChanged,
    DestinationChanged,
    Io,
    /// Steam or the game could not be started.
    LaunchFailed,
    /// Anything without a more specific code (a panicked worker, dialog failure, ...).
    Internal,
}

impl ErrorCode {
    /// Every code, in fixture order (the fixture test keeps it complete).
    #[cfg(test)]
    pub(crate) const ALL: [ErrorCode; 30] = [
        Self::Cancelled,
        Self::GameRunning,
        Self::GameAlreadyRunning,
        Self::Busy,
        Self::WorkshopOptimized,
        Self::WorkshopLinked,
        Self::WorkshopDeleteInterrupted,
        Self::NotInstalled,
        Self::AlreadyInstalled,
        Self::UpdateInterrupted,
        Self::Behind,
        Self::NeedsRepair,
        Self::Offline,
        Self::Downgrade,
        Self::PackIntegrity,
        Self::PackConflict,
        Self::InvalidPath,
        Self::RootNotEmpty,
        Self::NoInstallRoot,
        Self::NoWorkshop,
        Self::InvalidManifest,
        Self::InvalidSettings,
        Self::InvalidArchive,
        Self::NotFound,
        Self::RootMismatch,
        Self::SourceChanged,
        Self::DestinationChanged,
        Self::Io,
        Self::LaunchFailed,
        Self::Internal,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "E_CANCELLED",
            Self::GameRunning => "E_GAME_RUNNING",
            Self::GameAlreadyRunning => "E_GAME_ALREADY_RUNNING",
            Self::Busy => "E_BUSY",
            Self::WorkshopOptimized => "E_WORKSHOP_OPTIMIZED",
            Self::WorkshopLinked => "E_WORKSHOP_LINKED",
            Self::WorkshopDeleteInterrupted => "E_WORKSHOP_DELETE_INTERRUPTED",
            Self::NotInstalled => "E_NOT_INSTALLED",
            Self::AlreadyInstalled => "E_ALREADY_INSTALLED",
            Self::UpdateInterrupted => "E_UPDATE_INTERRUPTED",
            Self::Behind => "E_BEHIND",
            Self::NeedsRepair => "E_NEEDS_REPAIR",
            Self::Offline => "E_OFFLINE",
            Self::Downgrade => "E_DOWNGRADE",
            Self::PackIntegrity => "E_PACK_INTEGRITY",
            Self::PackConflict => "E_PACK_CONFLICT",
            Self::InvalidPath => "E_INVALID_PATH",
            Self::RootNotEmpty => "E_ROOT_NOT_EMPTY",
            Self::NoInstallRoot => "E_NO_INSTALL_ROOT",
            Self::NoWorkshop => "E_NO_WORKSHOP",
            Self::InvalidManifest => "E_INVALID_MANIFEST",
            Self::InvalidSettings => "E_INVALID_SETTINGS",
            Self::InvalidArchive => "E_INVALID_ARCHIVE",
            Self::NotFound => "E_NOT_FOUND",
            Self::RootMismatch => "E_ROOT_MISMATCH",
            Self::SourceChanged => "E_SOURCE_CHANGED",
            Self::DestinationChanged => "E_DESTINATION_CHANGED",
            Self::Io => "E_IO",
            Self::LaunchFailed => "E_LAUNCH_FAILED",
            Self::Internal => "E_INTERNAL",
        }
    }
}

impl BackendError {
    /// The IPC code of this error kind (the one place kinds map to codes).
    pub(crate) fn code(&self) -> ErrorCode {
        match self {
            Self::InvalidPath(_) => ErrorCode::InvalidPath,
            Self::InvalidManifest(_) => ErrorCode::InvalidManifest,
            Self::InvalidSettings(_) => ErrorCode::InvalidSettings,
            Self::InvalidArchive(_) => ErrorCode::InvalidArchive,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::RootMismatch => ErrorCode::RootMismatch,
            Self::SourceChanged => ErrorCode::SourceChanged,
            Self::DestinationChanged => ErrorCode::DestinationChanged,
            Self::MaintenanceBusy => ErrorCode::Busy,
            Self::GameRunning => ErrorCode::GameRunning,
            Self::GameAlreadyRunning => ErrorCode::GameAlreadyRunning,
            Self::Cancelled => ErrorCode::Cancelled,
            Self::Network(_) => ErrorCode::Offline,
            Self::PackIntegrity(_) => ErrorCode::PackIntegrity,
            Self::PackDowngrade { .. } => ErrorCode::Downgrade,
            Self::PackConflict(_) => ErrorCode::PackConflict,
            Self::Refused(code, _) => *code,
            Self::Io { .. } => ErrorCode::Io,
        }
    }
}

/// A command error: serialized to the UI as `[E_CODE] message`.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct CommandError {
    code: ErrorCode,
    message: String,
}

pub(crate) type CommandResult<T> = Result<T, CommandError>;

impl CommandError {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn internal(message: impl fmt::Display) -> Self {
        Self::new(ErrorCode::Internal, message.to_string())
    }
}

impl From<BackendError> for CommandError {
    fn from(error: BackendError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "[{}] {}", self.code.as_str(), self.message)
    }
}

impl Serialize for CommandError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandError, ErrorCode};
    use crate::error::BackendError;

    const FIXTURE: &str = include_str!("../tests/fixtures/error-codes.json");

    #[test]
    fn every_code_is_in_the_shared_fixture() {
        let fixture: Vec<String> = serde_json::from_str(FIXTURE).unwrap();
        let codes: Vec<&str> = ErrorCode::ALL.iter().map(|code| code.as_str()).collect();
        assert_eq!(fixture, codes);
        let mut unique = codes.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), codes.len(), "codes must be unique");
        for code in codes {
            assert!(code.starts_with("E_"), "{code}");
            assert!(
                code[2..]
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_'),
                "{code}"
            );
        }
    }

    #[test]
    fn command_errors_serialize_as_code_prefixed_strings() {
        let error = CommandError::from(BackendError::Cancelled);
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            serde_json::json!("[E_CANCELLED] Operation cancelled; no files were changed")
        );
        assert_eq!(
            CommandError::from(BackendError::GameAlreadyRunning).to_string(),
            "[E_GAME_ALREADY_RUNNING] Project Zomboid is already running. Close it before launching again."
        );
        assert_eq!(
            CommandError::from(BackendError::Refused(
                ErrorCode::NeedsRepair,
                "repair first".to_owned()
            ))
            .to_string(),
            "[E_NEEDS_REPAIR] repair first"
        );
        assert_eq!(
            CommandError::internal("boom").to_string(),
            "[E_INTERNAL] boom"
        );
    }

    #[test]
    fn backend_kinds_map_to_their_codes() {
        let cases = [
            (BackendError::MaintenanceBusy, "E_BUSY"),
            (BackendError::GameRunning, "E_GAME_RUNNING"),
            (BackendError::GameAlreadyRunning, "E_GAME_ALREADY_RUNNING"),
            (BackendError::Cancelled, "E_CANCELLED"),
            (BackendError::Network("x".into()), "E_OFFLINE"),
            (BackendError::InvalidPath("x".into()), "E_INVALID_PATH"),
            (BackendError::PackIntegrity("x".into()), "E_PACK_INTEGRITY"),
            (
                BackendError::PackDowngrade {
                    installed: "a".into(),
                    channel: "b".into(),
                },
                "E_DOWNGRADE",
            ),
            (BackendError::SourceChanged, "E_SOURCE_CHANGED"),
        ];
        for (error, code) in cases {
            assert_eq!(error.code().as_str(), code, "{error}");
        }
    }
}
