//! `prune --keep N`: delete manifests older than the newest N releases and every pack none of
//! the kept manifests reference. The live channel's release is always kept.
//!
//! Only real releases count toward N: those in the publish history (`.publisher/history.json`)
//! or live in the channel. A manifest that is neither is an orphan left by a publish that failed
//! before its channel swap; no player ever saw it, so it never counts and is deleted. Without
//! any history (lost, or a site copied without `.publisher/`) the order falls back to manifest
//! modification times.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{bail, Context, Result};
use pack_core::{is_sha256_hex, validate_release_id};

use crate::fsutil::{is_temp_name, remove_file_retry, SiteLock};
use crate::site::{self, HistoryEntry};

#[derive(Clone, Debug, Default)]
pub struct PruneSummary {
    pub kept_releases: Vec<String>,
    /// Every manifest deleted (or, in a dry run, to be deleted), including orphans.
    pub deleted_releases: Vec<String>,
    /// The subset of `deleted_releases` that were orphans (never published to the channel).
    pub orphan_releases: Vec<String>,
    pub kept_packs: usize,
    pub deleted_packs: Vec<String>,
    pub freed_bytes: u64,
    pub deleted_temp_files: Vec<PathBuf>,
    /// True when there was no publish history and releases were ordered by file time.
    pub history_missing: bool,
    /// Files that could not be deleted (usually in use by the web server), with the error.
    /// They are left in place; the next prune removes them.
    pub failed: Vec<(PathBuf, String)>,
}

/// Release ids with a manifest on disk, with the manifest's modification time.
fn manifests_on_disk(site_dir: &Path) -> Result<BTreeMap<String, SystemTime>> {
    let dir = site_dir.join("manifests");
    let mut out = BTreeMap::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(out),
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
        let modified = entry
            .metadata()?
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH);
        out.insert(release.to_owned(), modified);
    }
    Ok(out)
}

/// Releases that count toward `--keep`, oldest first, and the orphan manifests.
struct Ranking {
    ranked: Vec<String>,
    orphans: Vec<String>,
    history_missing: bool,
}

fn rank(
    on_disk: &BTreeMap<String, SystemTime>,
    history: &[HistoryEntry],
    live: Option<&str>,
) -> Ranking {
    if history.is_empty() {
        let mut by_time: Vec<(&SystemTime, &String)> = on_disk
            .iter()
            .map(|(release, time)| (time, release))
            .collect();
        by_time.sort();
        let mut ranked: Vec<String> = by_time
            .into_iter()
            .map(|(_, release)| release.clone())
            .filter(|release| Some(release.as_str()) != live)
            .collect();
        // The live release is the newest whatever its file time says.
        if let Some(live) = live.filter(|live| on_disk.contains_key(*live)) {
            ranked.push(live.to_owned());
        }
        return Ranking {
            ranked,
            orphans: Vec::new(),
            history_missing: true,
        };
    }
    let mut seen = BTreeSet::new();
    let mut ranked: Vec<String> = history
        .iter()
        .map(|entry| entry.release.as_str())
        .filter(|release| Some(*release) != live && on_disk.contains_key(*release))
        .filter(|release| seen.insert(*release))
        .map(str::to_owned)
        .collect();
    if let Some(live) = live.filter(|live| on_disk.contains_key(*live)) {
        ranked.push(live.to_owned());
    }
    let orphans = on_disk
        .keys()
        .filter(|release| !ranked.contains(release))
        .cloned()
        .collect();
    Ranking {
        ranked,
        orphans,
        history_missing: false,
    }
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
    let live = channel.as_ref().map(|c| c.release.as_str());
    let history = site::read_history(site_dir)?;
    let on_disk = manifests_on_disk(site_dir)?;
    let ranking = rank(&on_disk, &history, live);

    let mut keep_set: BTreeSet<String> = ranking.ranked.iter().rev().take(keep).cloned().collect();
    if let Some(live) = live {
        keep_set.insert(live.to_owned());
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
        kept_releases: ranking
            .ranked
            .iter()
            .filter(|r| keep_set.contains(*r))
            .cloned()
            .collect(),
        orphan_releases: ranking.orphans.clone(),
        history_missing: ranking.history_missing,
        ..PruneSummary::default()
    };
    summary.deleted_releases = ranking
        .ranked
        .iter()
        .filter(|r| !keep_set.contains(*r))
        .chain(&ranking.orphans)
        .cloned()
        .collect();

    let packs_dir = site_dir.join("packs");
    let mut doomed_packs: Vec<(String, PathBuf, u64)> = Vec::new();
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
                doomed_packs.push((id.to_owned(), entry.path(), entry.metadata()?.len()));
            }
        }
    }
    doomed_packs.sort();

    let mut temp_files = Vec::new();
    for dir in ["packs", "manifests", "channel", "launcher"] {
        if let Ok(entries) = fs::read_dir(site_dir.join(dir)) {
            for entry in entries.flatten() {
                if entry.file_name().to_str().is_some_and(is_temp_name) {
                    temp_files.push(entry.path());
                }
            }
        }
    }

    if dry_run {
        summary.deleted_packs = doomed_packs.iter().map(|(id, _, _)| id.clone()).collect();
        summary.freed_bytes = doomed_packs.iter().map(|(_, _, size)| size).sum();
        summary.deleted_temp_files = temp_files;
        return Ok(summary);
    }

    // Manifests first (so no remaining manifest points at a deleted pack), then packs. A file
    // that cannot be deleted (in use by the web server) is skipped and reported; the rest
    // continues and the next prune finishes the job.
    let planned = std::mem::take(&mut summary.deleted_releases);
    let mut packs_blocked = false;
    for release in planned {
        let path = site::manifest_path(site_dir, &release);
        match remove_file_retry(&path) {
            Ok(()) => summary.deleted_releases.push(release),
            Err(error) => {
                summary.failed.push((path, error.to_string()));
                summary.orphan_releases.retain(|r| r != &release);
                // The manifest stays, so its packs must stay too.
                match site::read_manifest(site_dir, &release, None) {
                    Ok(manifest) => needed_packs.extend(manifest.packs.into_iter().map(|p| p.id)),
                    Err(_) => packs_blocked = true,
                }
            }
        }
    }
    if !packs_blocked {
        for (id, path, size) in &doomed_packs {
            if needed_packs.contains(id) {
                summary.kept_packs += 1;
                continue;
            }
            match remove_file_retry(path) {
                Ok(()) => {
                    summary.deleted_packs.push(id.clone());
                    summary.freed_bytes += size;
                }
                Err(error) => summary.failed.push((path.clone(), error.to_string())),
            }
        }
    }
    for path in temp_files {
        match remove_file_retry(&path) {
            Ok(()) => summary.deleted_temp_files.push(path),
            Err(error) => summary.failed.push((path, error.to_string())),
        }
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
        if !self.orphan_releases.is_empty() {
            println!(
                "  of which never published (left by a failed publish): {}",
                self.orphan_releases.join(", ")
            );
        }
        println!(
            "{verb} {} pack(s) ({}), kept {}",
            self.deleted_packs.len(),
            crate::fsutil::human_bytes(self.freed_bytes),
            self.kept_packs
        );
        if self.history_missing {
            println!(
                "note: no publish history (.publisher/history.json); releases were ordered by file time"
            );
        }
        if !self.deleted_temp_files.is_empty() {
            println!(
                "{verb} {} leftover temp file(s)",
                self.deleted_temp_files.len()
            );
        }
        for (path, error) in &self.failed {
            eprintln!(
                "warning: could not delete {} ({error}); it is probably in use, the next prune removes it",
                path.display()
            );
        }
    }
}
