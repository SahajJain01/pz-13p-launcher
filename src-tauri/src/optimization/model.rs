use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::{
    error::{BackendError, BackendResult},
    paths::NormalizedRelativePath,
};

pub(super) const MANIFEST_VERSION: u32 = 1;
pub(super) const MANIFEST_FILE: &str = "optimizations.json";
pub(super) const PENDING_FILE: &str = "optimizations.pending.json";
pub(super) const PENDING_TEMP_FILE: &str = "optimizations.pending.tmp";
pub(super) const CLEANUP_FILE: &str = "optimizations.cleanup.json";
pub(super) const OWNER_FILE: &str = "optimizations.owner";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum EntryState {
    Created,
    Overwritten,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ManifestEntry {
    pub(super) relative_path: String,
    pub(super) source_size: u64,
    pub(super) source_sha256: String,
    pub(super) state: EntryState,
    pub(super) backup_relative_path: Option<String>,
    pub(super) backup_size: Option<u64>,
    pub(super) backup_sha256: Option<String>,
}

impl ManifestEntry {
    pub(super) fn relative(&self) -> BackendResult<NormalizedRelativePath> {
        NormalizedRelativePath::parse(&self.relative_path)
    }

    pub(super) fn backup_relative(&self) -> BackendResult<Option<NormalizedRelativePath>> {
        self.backup_relative_path
            .as_deref()
            .map(NormalizedRelativePath::parse)
            .transpose()
    }

    pub(super) fn validate(&self) -> BackendResult<NormalizedRelativePath> {
        let relative = self.relative()?;
        if relative.manifest_value() != self.relative_path {
            return Err(BackendError::InvalidManifest(format!(
                "relative path is not normalized: {}",
                self.relative_path
            )));
        }
        match self.state {
            EntryState::Created => {
                if self.backup_relative_path.is_some()
                    || self.backup_size.is_some()
                    || self.backup_sha256.is_some()
                {
                    return Err(BackendError::InvalidManifest(
                        "created files must not have backups".to_owned(),
                    ));
                }
            }
            EntryState::Overwritten => {
                if self.backup_relative_path.as_deref() != Some(self.relative_path.as_str())
                    || self.backup_size.is_none()
                    || self.backup_sha256.is_none()
                {
                    return Err(BackendError::InvalidManifest(
                        "overwritten files require their exact launcher backup path".to_owned(),
                    ));
                }
            }
        }
        Ok(relative)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ArchiveIdentity {
    pub(super) sha256: String,
    pub(super) allocation_gb: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Manifest {
    pub(super) version: u32,
    pub(super) destination_root: String,
    pub(super) entries: Vec<ManifestEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) archive: Option<ArchiveIdentity>,
}

impl Manifest {
    pub(super) fn validate(&self) -> BackendResult<()> {
        if self.version != MANIFEST_VERSION {
            return Err(BackendError::InvalidManifest(format!(
                "unsupported version {}",
                self.version
            )));
        }
        if self.destination_root.is_empty() || self.entries.is_empty() {
            return Err(BackendError::InvalidManifest(
                "destination root and entries are required".to_owned(),
            ));
        }
        if self.archive.as_ref().is_some_and(|archive| {
            archive.allocation_gb == 0
                || archive.sha256.len() != 64
                || !archive.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            return Err(BackendError::InvalidManifest(
                "invalid archive identity".into(),
            ));
        }
        let mut relative_paths = HashSet::with_capacity(self.entries.len());
        for entry in &self.entries {
            let relative = entry.validate()?;
            let normalized = relative.manifest_value();
            let identity = if cfg!(windows) {
                normalized.to_ascii_lowercase()
            } else {
                normalized
            };
            if !relative_paths.insert(identity) {
                return Err(BackendError::InvalidManifest(
                    "duplicate destination paths are not allowed".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(super) struct SourceFile {
    pub(super) relative: NormalizedRelativePath,
    pub(super) size: u64,
    pub(super) sha256: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct ApplyResult {
    pub(crate) already: bool,
    pub(crate) applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) copied: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) replaced: Option<u64>,
    pub(crate) source: String,
    pub(crate) dest: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StatusKind {
    NotApplied,
    Applied,
    SourceChanged,
    DestinationChanged,
}

#[derive(Debug, Serialize)]
pub(crate) struct OptimizationStatus {
    pub(crate) state: StatusKind,
    pub(crate) files: u64,
    pub(crate) destination_root: Option<String>,
    pub(crate) available_allocations: Vec<u32>,
}

#[derive(Debug, Serialize)]
pub(crate) struct RestoreResult {
    pub(crate) restored: bool,
    pub(crate) files: u64,
}
