//! `prune --keep N`: delete manifests older than the newest N releases and every pack none of
//! the kept manifests reference. The live channel's release is always kept.
//!
//! Only real releases count toward N: those in the publish history (`.publisher/history.json`)
//! or live in the channel. A manifest that is neither is an orphan left by a publish that failed
//! before its channel swap; no player ever saw it, so it never counts and is deleted. A live
//! release missing from the history (a publish that died after its channel swap) is added back
//! first; see [`site::reconcile_history`].
//!
//! The order is never guessed from file times. When the history is incomplete (it was missing
//! or unreadable while the site had releases), prune deletes no release or pack, only leftover
//! temp files, until the owner checks the list and runs `prune --accept-history`. That clears
//! the flag and treats the listed releases as the only real ones (the rest become orphans).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use pack_core::is_sha256_hex;

use crate::fsutil::{is_temp_name, remove_file_retry, SiteLock};
use crate::site::{self, History, HistoryLoss};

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
    /// Set (with the reason) when the history is incomplete and nothing but temp files was
    /// deleted.
    pub history_incomplete: Option<String>,
    /// While the history is incomplete: manifests on disk that it does not list. Real releases
    /// that the lost history held, or orphans of failed publishes; prune cannot tell them apart.
    pub unlisted_releases: Vec<String>,
    /// `--accept-history` cleared an incomplete history in this run.
    pub accepted_history: bool,
    /// `--accept-history` was given but ignored: the history was found incomplete only in this
    /// run, so the owner has not seen the list yet. The flag is saved (unless a dry run) and
    /// nothing is deleted; the owner re-runs with `--accept-history` after checking.
    pub accept_refused: bool,
    /// The `--keep` value, for the message printed while the history is incomplete.
    pub keep: usize,
    /// Files that could not be deleted (usually in use by the web server), with the error.
    /// They are left in place; the next prune removes them.
    pub failed: Vec<(PathBuf, String)>,
}

/// Leftover temp files of interrupted writes in the published folders.
fn temp_files(site_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in ["packs", "manifests", "channel", "launcher"] {
        if let Ok(entries) = fs::read_dir(site_dir.join(dir)) {
            for entry in entries.flatten() {
                if entry.file_name().to_str().is_some_and(is_temp_name) {
                    out.push(entry.path());
                }
            }
        }
    }
    out
}

fn delete_temp_files(temp: Vec<PathBuf>, dry_run: bool, summary: &mut PruneSummary) {
    if dry_run {
        summary.deleted_temp_files = temp;
        return;
    }
    for path in temp {
        match remove_file_retry(&path) {
            Ok(()) => summary.deleted_temp_files.push(path),
            Err(error) => summary.failed.push((path, error.to_string())),
        }
    }
}

/// Writes the history (not in a dry run), first saving an unreadable one aside.
fn persist(
    site_dir: &Path,
    history: &History,
    loss: Option<&HistoryLoss>,
    dry_run: bool,
) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    if let Some(HistoryLoss::Unreadable { bytes, .. }) = loss {
        let kept = site::keep_unreadable_history(site_dir, bytes)?;
        eprintln!(
            "warning: the unreadable history was kept as {}",
            kept.display()
        );
    }
    site::write_history(site_dir, history)
}

pub fn prune(
    site_dir: &Path,
    keep: usize,
    dry_run: bool,
    accept_history: bool,
) -> Result<PruneSummary> {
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
    let (mut history, loss) = site::load_history(site_dir)?;
    // `--accept-history` only counts once an earlier run saved the incomplete flag (and so
    // printed the list the owner is accepting).
    let flag_was_saved = history.incomplete;
    let on_disk = site::manifests_on_disk(site_dir)?;
    site::refuse_case_duplicate_manifests(&on_disk)?;
    // A live release missing from the history (publish died after its channel swap) is a real
    // release: put it back before ranking, or it would be taken for an orphan once it is no
    // longer live. A lost history keeps only the live release and is marked incomplete.
    site::reconcile_history(&mut history, loss.as_ref(), channel.as_ref(), &on_disk);
    let ranking = site::rank_releases(&on_disk, &history, live);
    let temp = temp_files(site_dir);
    let mut summary = PruneSummary {
        keep,
        ..PruneSummary::default()
    };

    let accept_refused = history.incomplete && accept_history && !flag_was_saved;
    if history.incomplete && (!accept_history || accept_refused) {
        // Delete no release or pack: an unlisted manifest may be a real release whose history
        // entry was lost. Only temp leftovers go (and nothing at all when `--accept-history`
        // is refused). The reconciled history is persisted.
        summary.history_incomplete = Some(history.reason().to_owned());
        summary.kept_releases = ranking.ranked;
        summary.unlisted_releases = ranking.orphans;
        summary.accept_refused = accept_refused;
        if !accept_refused {
            delete_temp_files(temp, dry_run, &mut summary);
        }
        persist(site_dir, &history, loss.as_ref(), dry_run)?;
        return Ok(summary);
    }
    if history.incomplete {
        history.incomplete = false;
        history.incomplete_reason = None;
        summary.accepted_history = true;
    }

    let mut keep_set: BTreeSet<String> = ranking.ranked.iter().rev().take(keep).cloned().collect();
    if let Some(live) = live {
        if !site::contains_release(&keep_set, live) {
            keep_set.insert(live.to_owned());
        }
    }

    // Every kept manifest must decode, or nothing is deleted.
    let mut needed_packs = BTreeSet::new();
    for release in &keep_set {
        let expected = channel
            .as_ref()
            .filter(|c| site::same_release(&c.release, release))
            .map(|c| c.manifest_sha256.as_str());
        let manifest = site::read_manifest(site_dir, release, expected)
            .with_context(|| format!("release {release} is kept but unreadable; nothing pruned"))?;
        needed_packs.extend(manifest.packs.into_iter().map(|p| p.id));
    }

    summary.kept_releases = ranking
        .ranked
        .iter()
        .filter(|r| keep_set.contains(*r))
        .cloned()
        .collect();
    summary.orphan_releases = ranking.orphans.clone();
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

    if dry_run {
        summary.deleted_packs = doomed_packs.iter().map(|(id, _, _)| id.clone()).collect();
        summary.freed_bytes = doomed_packs.iter().map(|(_, _, size)| size).sum();
        delete_temp_files(temp, dry_run, &mut summary);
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
    delete_temp_files(temp, dry_run, &mut summary);
    history
        .releases
        .retain(|h| !site::contains_release(&summary.deleted_releases, &h.release));
    persist(site_dir, &history, loss.as_ref(), dry_run)?;
    Ok(summary)
}

/// Where the CLI prints a report line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stream {
    Stdout,
    Stderr,
}

impl PruneSummary {
    /// The report the CLI prints (stdout lines and stderr warnings), in order.
    pub fn report(&self, dry_run: bool) -> Vec<(Stream, String)> {
        use Stream::{Stderr, Stdout};
        let mut out = Vec::new();
        let verb = if dry_run { "would delete" } else { "deleted" };
        out.push((
            Stdout,
            format!("Kept releases: {}", self.kept_releases.join(", ")),
        ));
        out.push((
            Stdout,
            format!(
                "{verb} {} release(s){}",
                self.deleted_releases.len(),
                if self.deleted_releases.is_empty() {
                    String::new()
                } else {
                    format!(": {}", self.deleted_releases.join(", "))
                }
            ),
        ));
        if !self.orphan_releases.is_empty() {
            out.push((
                Stdout,
                format!(
                    "  of which never published (left by a failed publish): {}",
                    self.orphan_releases.join(", ")
                ),
            ));
        }
        out.push((
            Stdout,
            format!(
                "{verb} {} pack(s) ({}), kept {}",
                self.deleted_packs.len(),
                crate::fsutil::human_bytes(self.freed_bytes),
                self.kept_packs
            ),
        ));
        if let Some(reason) = &self.history_incomplete {
            out.push((
                Stderr,
                format!(
                    "warning: the publish history is incomplete ({reason}); no release or pack was {}.",
                    if dry_run {
                        "considered for deletion"
                    } else {
                        "deleted"
                    }
                ),
            ));
            out.push((
                Stderr,
                site::incomplete_listing(&self.kept_releases, &self.unlisted_releases),
            ));
            if self.accept_refused {
                out.push((
                    Stderr,
                    format!(
                        "  --accept-history was ignored: the history was found incomplete only in \
                         this run, so nothing was deleted. {}Check the list above, then re-run: \
                         prune --keep {} --accept-history",
                        if dry_run {
                            "Run prune once without --dry-run to record this, then check the list. "
                        } else {
                            "The incomplete mark is now saved. "
                        },
                        self.keep
                    ),
                ));
            } else {
                out.push((
                    Stderr,
                    format!(
                        "  If none of them is a real release players may still need (or after \
                         restoring history.json from a backup), run: prune --keep {} --accept-history",
                        self.keep
                    ),
                ));
            }
        }
        if self.accepted_history {
            out.push((
                Stdout,
                format!(
                    "{} the publish history as complete; releases not in it were treated as never published",
                    if dry_run { "would accept" } else { "accepted" }
                ),
            ));
        }
        if !self.deleted_temp_files.is_empty() {
            out.push((
                Stdout,
                format!(
                    "{verb} {} leftover temp file(s)",
                    self.deleted_temp_files.len()
                ),
            ));
        }
        for (path, error) in &self.failed {
            out.push((
                Stderr,
                format!(
                    "warning: could not delete {} ({error}); it is probably in use, the next prune removes it",
                    path.display()
                ),
            ));
        }
        out
    }

    pub fn print(&self, dry_run: bool) {
        for (stream, line) in self.report(dry_run) {
            match stream {
                Stream::Stdout => println!("{line}"),
                Stream::Stderr => eprintln!("{line}"),
            }
        }
    }
}
