//! The IPC error contract (Task 5 review I-5). Every Tauri command error is one string,
//! `[E_CODE] human message`: a stable machine code in brackets, a space, then the text shown
//! to the player. The UI matches only on the code and strips the prefix for display; the
//! wording can change freely.
//!
//! The code list lives here only, in the single [`error_codes!`] invocation that generates
//! the enum, its strings and `ErrorCode::ALL`. `src-tauri/tests/fixtures/error-codes.json` lists the same
//! codes and is asserted both by `every_code_is_in_the_shared_fixture` below and by the
//! frontend suite against `src/native-errors.ts`, so neither side can drift.
use std::fmt;

use serde::{Serialize, Serializer};

use crate::error::BackendError;

/// Declares [`ErrorCode`], [`ErrorCode::as_str`] and [`ErrorCode::ALL`] from one list, so a
/// code can never be missing from `ALL` or lack its string (Task 8 item 7). The order is the
/// fixture order.
macro_rules! error_codes {
    ($($(#[$doc:meta])* $variant:ident => $code:literal,)+) => {
        /// Stable machine codes. Never rename a code; add a new one instead.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum ErrorCode {
            $($(#[$doc])* $variant,)+
        }

        impl ErrorCode {
            /// Every code, in fixture order.
            #[cfg_attr(not(test), allow(dead_code))]
            pub(crate) const ALL: &'static [ErrorCode] = &[$(Self::$variant,)+];

            pub(crate) const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }
        }
    };
}

error_codes! {
    /// The player cancelled (native confirmation, or Cancel during sync/verify/import).
    Cancelled => "E_CANCELLED",
    /// Project Zomboid runs; maintenance refuses.
    GameRunning => "E_GAME_RUNNING",
    /// Project Zomboid runs; Play refuses.
    GameAlreadyRunning => "E_GAME_ALREADY_RUNNING",
    /// The maintenance lock is held, or another pack operation runs in this launcher.
    Busy => "E_BUSY",
    /// The Steam Workshop copy still owns applied optimizations (Apply or import refused).
    WorkshopOptimized => "E_WORKSHOP_OPTIMIZED",
    /// The Steam Workshop copy is reached through a symbolic link or junction, so its
    /// optimization state cannot be checked (Apply or import refused).
    WorkshopLinked => "E_WORKSHOP_LINKED",
    /// The Steam Workshop copy holds an unfinished v0.4 Delete Everything marker (Apply or
    /// import refused).
    WorkshopDeleteInterrupted => "E_WORKSHOP_DELETE_INTERRUPTED",
    /// The modpack is not installed (Play).
    NotInstalled => "E_NOT_INSTALLED",
    /// The import target already holds an install.
    AlreadyInstalled => "E_ALREADY_INSTALLED",
    /// An update did not finish; the next sync finishes it.
    UpdateInterrupted => "E_UPDATE_INTERRUPTED",
    /// The install is behind the reachable channel (Play).
    Behind => "E_BEHIND",
    /// Delete Data / Delete Everything removed modpack files; Verify files repairs them.
    NeedsRepair => "E_NEEDS_REPAIR",
    /// `<root>/.pack/installed.json` is unreadable (disk damage or a manual edit). Verify
    /// files (or Install) rebuilds it; Play refuses meanwhile.
    StateCorrupt => "E_STATE_CORRUPT",
    /// The update server could not be reached.
    Offline => "E_OFFLINE",
    /// The published release is older than the installed one (sync refuses the downgrade).
    Downgrade => "E_DOWNGRADE",
    /// Signed release data or local pack state failed verification.
    PackIntegrity => "E_PACK_INTEGRITY",
    /// Files on disk block the release layout.
    PackConflict => "E_PACK_CONFLICT",
    /// A supplied path or folder is not acceptable.
    InvalidPath => "E_INVALID_PATH",
    /// The install folder holds content and cannot be used or replaced.
    RootNotEmpty => "E_ROOT_NOT_EMPTY",
    /// No install folder has been chosen.
    NoInstallRoot => "E_NO_INSTALL_ROOT",
    /// No Steam Workshop copy was found (import).
    NoWorkshop => "E_NO_WORKSHOP",
    InvalidManifest => "E_INVALID_MANIFEST",
    InvalidSettings => "E_INVALID_SETTINGS",
    InvalidArchive => "E_INVALID_ARCHIVE",
    NotFound => "E_NOT_FOUND",
    RootMismatch => "E_ROOT_MISMATCH",
    SourceChanged => "E_SOURCE_CHANGED",
    DestinationChanged => "E_DESTINATION_CHANGED",
    Io => "E_IO",
    /// Steam or the game could not be started.
    LaunchFailed => "E_LAUNCH_FAILED",
    /// Anything without a more specific code (a panicked worker, dialog failure, ...).
    Internal => "E_INTERNAL",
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
    fn all_lists_every_variant_once_with_its_own_string() {
        // `as_str` is an exhaustive match generated from the same list as `ALL`, so a variant
        // missing from `ALL` cannot compile; this pins that each entry maps to a distinct code
        // derived from its variant name.
        for code in ErrorCode::ALL {
            let name = format!("{code:?}");
            let mut expected = String::from("E");
            for c in name.chars() {
                if c.is_ascii_uppercase() {
                    expected.push('_');
                }
                expected.push(c.to_ascii_uppercase());
            }
            assert_eq!(code.as_str(), expected, "{name}");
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
