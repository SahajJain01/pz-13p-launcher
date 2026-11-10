//! `prune --keep N`: delete manifests older than the newest N releases and every pack none of
//! the kept manifests reference. The live channel's release is always kept.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use pack_core::{is_sha256_hex, validate_release_id};

use crate::fsutil::{is_temp_name, rfc3339, SiteLock};
use crate::site::{self, HistoryEntry};

#[derive(Clone, Debug, Default)]
pub struct PruneSummary {
    pub kept_releases: Vec<String>,
    pub deleted_releases: Vec<String>,
    pub kept_packs: usize,
    pub deleted_packs: Vec<String>,
    pub freed_bytes: u64,
    pub deleted_temp_files: Vec<PathBuf>,
}

/// Every release with a manifest on disk, oldest first. Order comes from the publish history;
/// manifests missing from it (history lost, or a publish that never reached the channel) sort
/// by file modification time.
fn releases_oldest_first(site_dir: &Path, history: &[HistoryEntry]) -> Result<Vec<String>> {
    let dir = site_dir.join("manifests");
    let mut releases: Vec<(String, usize, String)> = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(release) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json.zst"))
        else {
            continue;
        };
        if validate_release_id(release).is_err() {
            continue;
        }
        let key = match history.iter().find(|h| h.release == release) {
            Some(entry) => entry.published_at.clone(),
            None => {
                let modified = entry.metadata()?.modified()?;
                let secs = modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                rfc3339(secs)
            }
        };
        let order = history
            .iter()
            .position(|h| h.release == release)
            .unwrap_or(usize::MAX);
        releases.push((key, order, release.to_owned()));
    }
    releases.sort();
    Ok(releases
        .into_iter()
        .map(|(_, _, release)| release)
        .collect())
}

pub fn prune(site_dir: &Path, keep: usize, dry_run: bool) -> Result<PruneSummary> {
    if keep == 0 {
        bail!("--keep must be at least 1");
    }
    if !site_dir.is_dir() {
        bail!("site folder {} does not exist", site_dir.display());
    }
    let _lock = if dry_run {
        None
    } else {
        Some(SiteLock::acquire(site_dir)?)
    };
    let channel = site::read_channel_unverified(site_dir)?;
    let history = site::read_history(site_dir)?;
    let releases = releases_oldest_first(site_dir, &history)?;

    let mut keep_set: BTreeSet<String> = releases.iter().rev().take(keep).cloned().collect();
    if let Some(channel) = &channel {
        keep_set.insert(channel.release.clone());
    }

    // Every kept manifest must decode, or nothing is deleted.
    let mut needed_packs = BTreeSet::new();
    for release in &keep_set {
        let expected = channel
            .as_ref()
            .filter(|c| &c.release == release)
            .map(|c| c.manifest_sha256.as_str());
        let manifest = site::read_manifest(site_dir, release, expected)
            .with_context(|| format!("release {release} is kept but unreadable; nothing pruned"))?;
        needed_packs.extend(manifest.packs.into_iter().map(|p| p.id));
    }

    let mut summary = PruneSummary {
        kept_releases: releases
            .iter()
            .filter(|r| keep_set.contains(*r))
            .cloned()
            .collect(),
        ..PruneSummary::default()
    };
    for release in &releases {
        if !keep_set.contains(release) {
            summary.deleted_releases.push(release.clone());
        }
    }

    let packs_dir = site_dir.join("packs");
    let mut doomed_packs = Vec::new();
    if let Ok(entries) = fs::read_dir(&packs_dir) {
        for entry in entries {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Some(id) = name.strip_suffix(".pack") else {
                continue;
            };
            if !is_sha256_hex(id) {
                continue;
            }
            if needed_packs.contains(id) {
                summary.kept_packs += 1;
            } else {
                summary.freed_bytes += entry.metadata()?.len();
                summary.deleted_packs.push(id.to_owned());
                doomed_packs.push(entry.path());
            }
        }
    }
    summary.deleted_packs.sort();

    for dir in ["packs", "manifests", "channel", "launcher"] {
        if let Ok(entries) = fs::read_dir(site_dir.join(dir)) {
            for entry in entries.flatten() {
                if entry.file_name().to_str().is_some_and(is_temp_name) {
                    summary.deleted_temp_files.push(entry.path());
                }
            }
        }
    }

    if dry_run {
        return Ok(summary);
    }
    // Manifests first (so no remaining manifest points at a deleted pack), then packs.
    for release in &summary.deleted_releases {
        let path = site::manifest_path(site_dir, release);
        fs::remove_file(&path).with_context(|| format!("deleting {}", path.display()))?;
    }
    for path in doomed_packs.iter().chain(&summary.deleted_temp_files) {
        fs::remove_file(path).with_context(|| format!("deleting {}", path.display()))?;
    }
    let remaining: Vec<HistoryEntry> = history
        .into_iter()
        .filter(|h| !summary.deleted_releases.contains(&h.release))
        .collect();
    site::write_history(site_dir, &remaining)?;
    Ok(summary)
}

impl PruneSummary {
    pub fn print(&self, dry_run: bool) {
        let verb = if dry_run { "would delete" } else { "deleted" };
        println!("Kept releases: {}", self.kept_releases.join(", "));
        println!(
            "{verb} {} release(s){}",
            self.deleted_releases.len(),
            if self.deleted_releases.is_empty() {
                String::new()
            } else {
                format!(": {}", self.deleted_releases.join(", "))
            }
        );
        println!(
            "{verb} {} pack(s) ({}), kept {}",
            self.deleted_packs.len(),
            crate::fsutil::human_bytes(self.freed_bytes),
            self.kept_packs
        );
        if !self.deleted_temp_files.is_empty() {
            println!(
                "{verb} {} leftover temp file(s)",
                self.deleted_temp_files.len()
            );
        }
    }
}
