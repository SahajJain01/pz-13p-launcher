//! `publish`: scan + hash the pack folder, write new packs, the manifest, then the channel.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use pack_core::limits::{FORMAT, PACK_TARGET_BYTES};
use pack_core::{
    decode_signing_key, encode_manifest, manifest_object_path, parse_channel, BlobRef, Channel,
    EncodedBlob, FileEntry, Manifest, Mode, PackRef, PackWriter, SealedPack, StreamEncoded,
};
use rayon::prelude::*;

use crate::fsutil::{self, human_bytes, write_atomic, SiteLock};
use crate::observe::{stage, ObserverHandle, Reporter};
use crate::scan::{self, Layout, Progress, ScannedFile};
use crate::site::{self, HistoryEntry, HistoryLoss, Reconciled};

/// Seed globs used when none are configured (spec "File modes").
pub const DEFAULT_SEED_GLOBS: [&str; 2] = [
    "mods/13thPandemic/Zomboid/options.ini",
    "mods/13thPandemic/Zomboid/Lua/**",
];

/// Raw bytes encoded in parallel per batch; bounds memory while zstd runs on every core.
/// Each batch's encoded blobs are held until they are appended, so this is roughly the
/// encoded data in memory at once (512 MiB peaked at 1.3 GiB RSS on a 3,000-file subset).
const ENCODE_BATCH_BYTES: u64 = 128 * 1024 * 1024;

/// Files at least this large are compressed straight from the file in chunks
/// (`pack_core::encode_blob_stream`), so their raw content is never held in memory; only the
/// zstd output (below the raw-rule limit) is. A large incompressible file is read again and
/// stored raw.
pub const STREAM_ENCODE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct PublishOptions {
    pub pack: PathBuf,
    pub site: PathBuf,
    pub signing_key: PathBuf,
    /// Pack key rotation: the previous pack public key (base64, or a path to its
    /// `pack-signing.pub`). A live channel that verifies with it (instead of the signing key)
    /// may be replaced; without it such a channel is refused.
    pub previous_public_key: Option<String>,
    /// Release id; default `YYYYMMDD-HHMMSS` (UTC).
    pub release: Option<String>,
    /// Paths matching any glob become `seed` (case-insensitive; `*` stays in one folder,
    /// `**` crosses folders).
    pub seed_globs: Vec<String>,
    pub dry_run: bool,
    /// Publish a new release even when nothing changed.
    pub force: bool,
    pub quiet: bool,
    pub pack_target_bytes: u64,
    /// Files at least this large are encoded from the file in chunks ([`STREAM_ENCODE_BYTES`];
    /// tests lower it).
    pub stream_encode_bytes: u64,
    /// Progress and notes for a GUI front end; `None` for the CLI.
    pub observer: Option<ObserverHandle>,
    /// Test hook: fail after packs and manifest are written, before the channel swap.
    #[cfg(test)]
    pub fail_before_channel: bool,
    /// Test hook: fail right after the channel swap, before the history write.
    #[cfg(test)]
    pub fail_after_channel: bool,
}

impl PublishOptions {
    pub fn new(pack: PathBuf, site: PathBuf, signing_key: PathBuf) -> Self {
        Self {
            pack,
            site,
            signing_key,
            previous_public_key: None,
            release: None,
            seed_globs: DEFAULT_SEED_GLOBS.iter().map(|g| (*g).to_owned()).collect(),
            dry_run: false,
            force: false,
            quiet: false,
            pack_target_bytes: PACK_TARGET_BYTES,
            stream_encode_bytes: STREAM_ENCODE_BYTES,
            observer: None,
            #[cfg(test)]
            fail_before_channel: false,
            #[cfg(test)]
            fail_after_channel: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PublishSummary {
    pub release: String,
    /// False for dry runs and "nothing changed".
    pub published: bool,
    /// Nothing changed since the live release (same paths, hashes and modes, no new blobs):
    /// a real run publishes only with `force`.
    pub unchanged: bool,
    /// This run wrote a reconciled publish history (the live release was missing from it,
    /// e.g. after a LIVE BUT INCOMPLETE publish, or the history was lost). Never set by a
    /// dry run.
    pub history_repaired: bool,
    pub previous_release: Option<String>,
    pub files: usize,
    pub seed_files: usize,
    /// Size-0 files (canonical empty blob, stored in no pack).
    pub empty_files: usize,
    pub total_bytes: u64,
    pub reused_blobs: usize,
    pub new_blobs: usize,
    pub new_blob_bytes: u64,
    /// `(pack id, size)` of packs written by this run.
    pub new_packs: Vec<(String, u64)>,
    pub manifest_bytes: u64,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    /// While the history is incomplete: manifests on disk it does not list (the same list
    /// prune prints as "not in the history").
    pub unlisted_releases: Vec<String>,
    /// The resolved `mods/13thPandemic` folder and how `--pack` was laid out.
    pub pack_dir: PathBuf,
    pub layout: Option<Layout>,
    /// `mods/13thPandemic/Launcher` (launcher state) was present and skipped.
    pub skipped_launcher_state: bool,
    /// Manifest paths behind `added` / `changed` / `removed`, sorted.
    pub added_paths: Vec<String>,
    pub changed_paths: Vec<String>,
    pub removed_paths: Vec<String>,
}

/// A failure after the channel swap: the new release is live for players, but the history
/// write (or the read-back check) did not finish. `main` exits with [`LiveButIncomplete::EXIT_CODE`]
/// so scripts can tell this apart from an ordinary failure, where nothing changed for players.
#[derive(Debug)]
pub struct LiveButIncomplete {
    pub release: String,
    pub error: anyhow::Error,
}

impl LiveButIncomplete {
    pub const EXIT_CODE: u8 = 2;
}

impl std::fmt::Display for LiveButIncomplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "release {} IS LIVE; post-publish bookkeeping failed: {:#}; re-run publish or prune to reconcile",
            self.release, self.error
        )
    }
}

impl std::error::Error for LiveButIncomplete {}

fn seed_set(globs: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for glob in globs {
        let glob = GlobBuilder::new(glob.trim().trim_start_matches('/'))
            .case_insensitive(true)
            .literal_separator(true)
            .build()
            .with_context(|| format!("bad seed glob {glob:?}"))?;
        builder.add(glob);
    }
    Ok(builder.build()?)
}

struct Hashed<'a> {
    file: &'a ScannedFile,
    size: u64,
    sha256: String,
    mode: Mode,
}

/// A public key given as base64 or as a path to a `.pub` file holding it.
pub fn read_public_key(value: &str) -> Result<pack_core::VerifyingKey> {
    let text = match fs::read_to_string(value) {
        Ok(text) => text,
        Err(_) => value.to_owned(),
    };
    pack_core::decode_public_key(&text).with_context(|| format!("public key {value}"))
}

pub fn publish(options: &PublishOptions) -> Result<PublishSummary> {
    let quiet = options.quiet;
    let report = Reporter {
        quiet,
        observer: options.observer.clone(),
    };
    let site_dir = &options.site;
    let key_text = fs::read_to_string(&options.signing_key)
        .with_context(|| format!("reading signing key {}", options.signing_key.display()))?;
    let key = decode_signing_key(&key_text)
        .with_context(|| format!("signing key {}", options.signing_key.display()))?;
    let verifying = key.verifying_key();
    let previous_key = options
        .previous_public_key
        .as_deref()
        .map(read_public_key)
        .transpose()
        .context("--previous-public-key")?;
    let seeds = seed_set(&options.seed_globs)?;
    if let Some(release) = &options.release {
        site::check_new_release_id(release)?;
    }
    if !site_dir.is_dir() {
        bail!(
            "site folder {} does not exist (create the web root first)",
            site_dir.display()
        );
    }
    // The web server publishes everything in the site: the key must live elsewhere.
    fsutil::ensure_outside_site("signing key", &options.signing_key, site_dir)?;
    fsutil::ensure_site_has_no_keys(site_dir)?;
    // Everything under the pack folder goes onto every player's disk.
    fsutil::ensure_outside_pack("signing key", &options.signing_key, &options.pack)?;

    // Dry runs write nothing, not even the lock file.
    let _lock = if options.dry_run {
        None
    } else {
        Some(SiteLock::acquire(site_dir)?)
    };

    let live = site::read_live(site_dir, &verifying, previous_key.as_ref())?;
    if let Some(live) = live.as_ref().filter(|live| live.signed_by_previous) {
        report.warn(format!(
            "note: the live channel (release {}) is signed by the previous pack key; this publish {} it with a channel signed by the new key (key rotation)",
            live.channel.release,
            if options.dry_run { "would replace" } else { "replaces" }
        ));
    }
    let on_disk = site::manifests_on_disk(site_dir)?;
    let (mut history, loss) = site::load_history(site_dir)?;
    // A live release missing from the history (an earlier publish died after its channel swap)
    // goes back in before anything else, so it stays a counted release once it is replaced. A
    // lost history records only the live release and is marked incomplete (never guessed).
    // Same rule as prune (`site::history_gap`).
    let reconciled = site::reconcile_history(
        &mut history,
        loss.as_ref(),
        live.as_ref().map(|l| &l.channel),
        &on_disk,
    );
    match &reconciled {
        Reconciled::Unchanged => {}
        Reconciled::LiveAdded => report.say(format!(
            "note: the live release was missing from the publish history (an earlier publish was interrupted); {}",
            if options.dry_run { "a real publish adds it back" } else { "added it back" }
        )),
        Reconciled::Lost(reason) => report.warn(format!(
            "warning: {reason}; {} only the live release{}",
            if options.dry_run { "a real publish records" } else { "recorded" },
            live.as_ref()
                .map_or(String::new(), |l| format!(" ({})", l.channel.release))
        )),
    }
    let ranking = site::rank_releases(
        &on_disk,
        &history,
        live.as_ref().map(|l| l.channel.release.as_str()),
    );
    let unlisted = if history.incomplete {
        // The same list prune prints, so the owner sees it before `--accept-history`.
        report.warn(site::incomplete_warning(&history));
        report.warn(site::incomplete_listing(&ranking.ranked, &ranking.orphans));
        ranking.orphans
    } else {
        Vec::new()
    };
    let history_repaired = reconciled != Reconciled::Unchanged && !options.dry_run;
    if history_repaired {
        if let Some(HistoryLoss::Unreadable { bytes, .. }) = &loss {
            let kept = site::keep_unreadable_history(site_dir, bytes)?;
            report.warn(format!(
                "warning: the unreadable history was kept as {}",
                kept.display()
            ));
        }
        site::write_history(site_dir, &history)?;
    }
    // Lower-case keys: release ids compare ignoring case (`site::same_release`).
    let published: BTreeSet<String> = history
        .releases
        .iter()
        .map(|entry| site::release_key(&entry.release))
        .chain(
            live.iter()
                .map(|live| site::release_key(&live.channel.release)),
        )
        .collect();
    let release = match &options.release {
        Some(release) => {
            if published.contains(&site::release_key(release)) {
                bail!("release {release:?} was already published; choose another --release");
            }
            // A manifest is never replaced, whatever the history says: an unlisted manifest
            // may be a real release whose history entry was lost.
            if let Some(existing) = on_disk
                .iter()
                .find(|name| site::same_release(name, release))
            {
                bail!(
                    "release {release:?} already has a manifest ({}); choose another --release",
                    site::manifest_path(site_dir, existing).display()
                );
            }
            release.clone()
        }
        // The default id skips published releases and every manifest on disk.
        None => default_release(
            &published
                .iter()
                .cloned()
                .chain(on_disk.iter().map(|name| site::release_key(name)))
                .collect(),
        ),
    };
    let previous = live.as_ref().map(|live| &live.manifest);
    report.say(format!(
        "Previous release: {}",
        previous.map_or("none (first publish)", |m| m.release.as_str())
    ));

    let source = scan::locate(&options.pack)?;
    report.say(format!(
        "Pack folder: {} ({})",
        source.pack_dir.display(),
        source.layout.describe()
    ));
    let scanned = scan::scan(&source)?;
    if scanned.skipped_launcher_state {
        report.say("warning: skipped mods/13thPandemic/Launcher (launcher state, never published)");
    }
    for path in &scanned.skipped {
        report.say(format!(
            "warning: skipped {path} (link, junction or special file)"
        ));
    }
    if !scanned.invalid.is_empty() {
        let list: Vec<String> = scanned
            .invalid
            .iter()
            .map(|(path, why)| {
                if path.is_empty() {
                    format!("  {why}")
                } else {
                    format!("  {path}: {why}")
                }
            })
            .collect();
        bail!(
            "{} path(s) cannot be published; rename or remove them:\n{}",
            list.len(),
            list.join("\n")
        );
    }
    if scanned.files.is_empty() {
        bail!("no files found under {}", source.pack_dir.display());
    }
    let key_files: Vec<&str> = scanned
        .files
        .iter()
        .map(|file| file.path.as_str())
        .filter(|path| {
            path.rsplit('/')
                .next()
                .is_some_and(fsutil::is_key_file_name)
        })
        .collect();
    if !key_files.is_empty() {
        bail!(
            "{} file(s) in the pack folder look like private keys (*.key, *.pem, *.p12, *.pfx) and would be sent to every player; move them out of the pack folder and, if one is the pack signing key, treat it as leaked:\n{}",
            key_files.len(),
            key_files
                .iter()
                .map(|path| format!("  {path}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    report.say(format!("Hashing {} files...", scanned.files.len()));
    let hashes = scan::hash_files_observed(&scanned.files, quiet, options.observer.clone())?;
    let hashed: Vec<Hashed> = scanned
        .files
        .iter()
        .zip(hashes)
        .map(|(file, (size, sha256))| Hashed {
            file,
            size,
            sha256,
            mode: if seeds.is_match(&file.path) {
                Mode::Seed
            } else {
                Mode::Managed
            },
        })
        .collect();

    // Reusable blobs: everything the live manifest stores in a pack that is still on disk with
    // the listed size. Only the size is checked here (metadata, no reads), so `--dry-run` and
    // the "no changes" path never read the live packs. The full SHA-256 check runs below, only
    // when a new release is actually written, and only on the packs it will reuse.
    let mut pack_sizes: BTreeMap<String, u64> = BTreeMap::new();
    let mut known: BTreeMap<String, BlobRef> = BTreeMap::new();
    if let Some(previous) = previous {
        for pack in &previous.packs {
            if pack_has_size(&site::pack_path(site_dir, &pack.id), pack.size) {
                pack_sizes.insert(pack.id.clone(), pack.size);
            } else {
                report.say(format!(
                    "warning: pack {} is missing or damaged; its blobs will be re-stored",
                    pack.id
                ));
            }
        }
        for file in &previous.files {
            if !file.blob.is_empty_blob() && pack_sizes.contains_key(&file.blob.pack) {
                known.insert(file.sha256.clone(), file.blob.clone());
            }
        }
    }

    let mut new_blobs = plan_new_blobs(&hashed, &known);
    let mut summary = PublishSummary {
        release: release.clone(),
        previous_release: previous.map(|m| m.release.clone()),
        files: hashed.len(),
        seed_files: hashed.iter().filter(|h| h.mode == Mode::Seed).count(),
        empty_files: hashed.iter().filter(|h| h.size == 0).count(),
        total_bytes: hashed.iter().map(|h| h.size).sum(),
        unlisted_releases: unlisted,
        pack_dir: source.pack_dir.clone(),
        layout: Some(source.layout),
        skipped_launcher_state: scanned.skipped_launcher_state,
        history_repaired,
        ..PublishSummary::default()
    };
    count_blobs(&hashed, &known, &new_blobs, &mut summary);
    diff_counts(previous, &hashed, &mut summary);

    let unchanged = previous.is_some_and(|previous| {
        previous.files.len() == hashed.len()
            && previous.files.iter().zip(&hashed).all(|(old, new)| {
                old.path == new.file.path && old.sha256 == new.sha256 && old.mode == new.mode
            })
    }) && new_blobs.is_empty();
    summary.unchanged = unchanged;
    if unchanged && !options.force {
        report.say(format!(
            "No changes since release {}; nothing published (use --force to publish anyway).",
            summary.previous_release.as_deref().unwrap_or_default()
        ));
        return Ok(summary);
    }
    if options.dry_run {
        report.say(
            "Dry run: nothing written (existing packs were checked by size only; a real publish also checks their SHA-256).",
        );
        return Ok(summary);
    }

    // A new release will be written: every live pack it reuses must still hash to its id
    // (bit rot keeps the size). A damaged pack is dropped and its blobs are stored again.
    let reused_packs: BTreeSet<&str> = hashed
        .iter()
        .filter_map(|item| known.get(&item.sha256))
        .map(|blob| blob.pack.as_str())
        .collect();
    let to_check: Vec<PackRef> = reused_packs
        .iter()
        .map(|id| PackRef {
            id: (*id).to_owned(),
            size: pack_sizes[*id],
        })
        .collect();
    let damaged: Vec<String> = to_check
        .iter()
        .zip(verify_packs(site_dir, &to_check, &report))
        .filter(|(_, ok)| !ok)
        .map(|(pack, _)| pack.id.clone())
        .collect();
    if !damaged.is_empty() {
        for id in &damaged {
            report.say(format!(
                "warning: pack {id} is damaged (content does not match its id); its blobs will be re-stored"
            ));
            pack_sizes.remove(id);
        }
        known.retain(|_, blob| pack_sizes.contains_key(&blob.pack));
        new_blobs = plan_new_blobs(&hashed, &known);
        count_blobs(&hashed, &known, &new_blobs, &mut summary);
    }

    for dir in ["packs", "manifests", "channel"] {
        let dir = site_dir.join(dir);
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    }

    // Encode new blobs in parallel batches, append in a stable order, write sealed packs.
    report.say(format!(
        "Compressing {} new blob(s) ({})...",
        new_blobs.len(),
        human_bytes(summary.new_blob_bytes)
    ));
    let progress = Progress::new(
        "compressing",
        new_blobs.len() as u64,
        summary.new_blob_bytes,
        quiet,
    )
    .observed(options.observer.clone());
    progress.run(|| -> Result<()> {
        let mut writer = PackWriter::with_target_size(options.pack_target_bytes);
        for batch in batches(&new_blobs) {
            let encoded: Vec<Result<EncodedBlob>> = batch
                .par_iter()
                .map(|item| {
                    let blob = encode_file(item, options.stream_encode_bytes)?;
                    if blob.sha256 != item.sha256 {
                        return Err(changed_while_publishing(item));
                    }
                    progress.add_file();
                    progress.add_bytes(item.size);
                    Ok(blob)
                })
                .collect();
            for blob in encoded {
                for sealed in writer.append_encoded(blob?) {
                    store_pack(site_dir, sealed, &mut known, &mut pack_sizes, &mut summary)?;
                }
            }
        }
        if let Some(sealed) = writer.finish() {
            store_pack(site_dir, sealed, &mut known, &mut pack_sizes, &mut summary)?;
        }
        Ok(())
    })?;

    // Manifest.
    report.stage(stage::WRITING_MANIFEST);
    let files: Vec<FileEntry> = hashed
        .iter()
        .map(|item| {
            let blob = if item.size == 0 {
                BlobRef::empty()
            } else {
                known
                    .get(&item.sha256)
                    .cloned()
                    .ok_or_else(|| anyhow!("internal error: no blob for {}", item.file.path))?
            };
            Ok(FileEntry {
                path: item.file.path.clone(),
                size: item.size,
                sha256: item.sha256.clone(),
                mode: item.mode,
                blob,
            })
        })
        .collect::<Result<_>>()?;
    let used: BTreeSet<&str> = files
        .iter()
        .filter(|f| !f.blob.is_empty_blob())
        .map(|f| f.blob.pack.as_str())
        .collect();
    let packs: Vec<PackRef> = used
        .iter()
        .map(|id| PackRef {
            id: (*id).to_owned(),
            size: pack_sizes[*id],
        })
        .collect();
    let manifest = Manifest {
        format: FORMAT,
        release: release.clone(),
        files,
        packs,
    };
    let (manifest_bytes, manifest_sha256) = encode_manifest(&manifest)?;
    summary.manifest_bytes = manifest_bytes.len() as u64;
    let manifest_file = site::manifest_path(site_dir, &release);
    write_atomic(&manifest_file, &manifest_bytes)?;

    // Re-read what is on disk before pointing the channel at it.
    let reread = site::read_manifest(site_dir, &release, Some(&manifest_sha256))?;
    for pack in &reread.packs {
        let path = site::pack_path(site_dir, &pack.id);
        let size = fs::metadata(&path)
            .with_context(|| format!("checking {}", path.display()))?
            .len();
        if size != pack.size {
            bail!(
                "{} has {size} bytes, expected {}",
                path.display(),
                pack.size
            );
        }
    }

    #[cfg(test)]
    if options.fail_before_channel {
        bail!("injected failure before channel swap");
    }

    // Channel last: the atomic replace is the publish.
    report.stage(stage::SWITCHING_CHANNEL);
    let published_at = fsutil::rfc3339(fsutil::now_secs());
    let mut channel = Channel {
        format: FORMAT,
        release: release.clone(),
        manifest: manifest_object_path(&release),
        manifest_sha256: manifest_sha256.clone(),
        published_at: published_at.clone(),
        signature: String::new(),
    };
    channel.sign(&key);
    channel.validate()?;
    let channel_file = site::channel_path(site_dir);
    // An error here means the rename did not happen: the previous channel is still live.
    write_atomic(&channel_file, &pack_core::channel_to_json(&channel))?;

    // From here on the new release is live. Any failure is reported as such, never as a
    // plain failure ("nothing changed for players" would be false). The next publish or
    // prune adds a missing live release back to the history (`site::reconcile_history`).
    report.stage(stage::BOOKKEEPING);
    let bookkeeping = || -> Result<()> {
        #[cfg(test)]
        if options.fail_after_channel {
            bail!("injected failure after channel swap");
        }
        let check = fs::read(&channel_file)
            .with_context(|| format!("re-reading {}", channel_file.display()))?;
        parse_channel(&check, &verifying).context("re-reading the written channel")?;
        history.releases.push(HistoryEntry {
            release: release.clone(),
            manifest_sha256,
            published_at,
        });
        site::write_history(site_dir, &history)
    };
    bookkeeping().map_err(|error| LiveButIncomplete {
        release: release.clone(),
        error,
    })?;
    summary.published = true;
    Ok(summary)
}

/// Distinct non-empty blobs with no reusable copy, in first-seen order.
fn plan_new_blobs<'a>(
    hashed: &'a [Hashed<'a>],
    known: &BTreeMap<String, BlobRef>,
) -> Vec<&'a Hashed<'a>> {
    let mut seen = BTreeSet::new();
    // Empty files need no blob: they use the canonical empty reference and no pack.
    hashed
        .iter()
        .filter(|item| item.size > 0)
        .filter(|item| !known.contains_key(&item.sha256) && seen.insert(item.sha256.as_str()))
        .collect()
}

fn count_blobs(
    hashed: &[Hashed],
    known: &BTreeMap<String, BlobRef>,
    new_blobs: &[&Hashed],
    summary: &mut PublishSummary,
) {
    summary.reused_blobs = hashed
        .iter()
        .filter(|h| known.contains_key(&h.sha256))
        .map(|h| h.sha256.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    summary.new_blobs = new_blobs.len();
    summary.new_blob_bytes = new_blobs.iter().map(|h| h.size).sum();
}

/// True when `path` is a file of exactly `size` bytes (metadata only; reads nothing).
fn pack_has_size(path: &Path, size: u64) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
}

/// `taken` holds lower-case keys; the stamp is digits and `-` only, so it is lower case.
fn default_release(taken: &BTreeSet<String>) -> String {
    let base = fsutil::release_stamp(fsutil::now_secs());
    if !taken.contains(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|candidate| !taken.contains(candidate))
        .expect("unbounded candidates")
}

fn changed_while_publishing(item: &Hashed<'_>) -> anyhow::Error {
    anyhow!(
        "{} changed while publishing; finish updating the pack folder and run again",
        item.file.path
    )
}

/// Reads and encodes one file: in memory below `stream_bytes`, otherwise from the file in
/// chunks (the raw content is read whole only when it is stored raw).
fn encode_file(item: &Hashed<'_>, stream_bytes: u64) -> Result<EncodedBlob> {
    let path = &item.file.abs;
    let read = || fs::read(path).with_context(|| format!("reading {}", path.display()));
    if item.size < stream_bytes {
        return Ok(EncodedBlob::encode_owned(read()?)?);
    }
    let file = fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    match pack_core::encode_blob_stream(std::io::BufReader::new(file), item.size) {
        Ok(StreamEncoded::Encoded(blob)) => Ok(blob),
        Ok(StreamEncoded::Raw) => Ok(EncodedBlob::raw(read()?)),
        Err(pack_core::PackError::SizeMismatch { .. }) => Err(changed_while_publishing(item)),
        Err(error) => {
            Err(anyhow::Error::new(error).context(format!("encoding {}", path.display())))
        }
    }
}

fn batches<'a, 'b>(items: &'b [&'a Hashed<'a>]) -> Vec<&'b [&'a Hashed<'a>]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut bytes = 0u64;
    for (index, item) in items.iter().enumerate() {
        if index > start && bytes + item.size > ENCODE_BATCH_BYTES {
            out.push(&items[start..index]);
            start = index;
            bytes = 0;
        }
        bytes += item.size;
    }
    if start < items.len() {
        out.push(&items[start..]);
    }
    out
}

/// True when `path` exists with `size` bytes whose SHA-256 is `id`.
fn pack_is_intact(path: &Path, id: &str, size: u64) -> bool {
    if fs::metadata(path).map(|m| m.len()).ok() != Some(size) {
        return false;
    }
    fs::File::open(path)
        .and_then(|file| {
            pack_core::hash_reader(std::io::BufReader::with_capacity(256 * 1024, file))
        })
        .is_ok_and(|(len, sha)| len == size && sha == id)
}

/// Checks the given packs in parallel (size, then full SHA-256 against the id).
fn verify_packs(site_dir: &Path, packs: &[PackRef], report: &Reporter) -> Vec<bool> {
    let total: u64 = packs.iter().map(|p| p.size).sum();
    if !packs.is_empty() {
        report.say(format!(
            "Checking {} reused pack(s) ({})...",
            packs.len(),
            human_bytes(total)
        ));
    }
    let progress = Progress::new("checking packs", packs.len() as u64, total, report.quiet)
        .observed(report.observer.clone());
    progress.run(|| {
        packs
            .par_iter()
            .map(|pack| {
                let ok = pack_is_intact(&site::pack_path(site_dir, &pack.id), &pack.id, pack.size);
                progress.add_file();
                progress.add_bytes(pack.size);
                ok
            })
            .collect()
    })
}

fn store_pack(
    site_dir: &Path,
    sealed: SealedPack,
    known: &mut BTreeMap<String, BlobRef>,
    pack_sizes: &mut BTreeMap<String, u64>,
    summary: &mut PublishSummary,
) -> Result<()> {
    let size = sealed.bytes.len() as u64;
    let path = site::pack_path(site_dir, &sealed.id);
    // Packs are content-addressed: an existing file is reused only when its bytes hash to the
    // id. Anything else (missing, truncated, bit rot) is rewritten.
    if !pack_is_intact(&path, &sealed.id, size) {
        write_atomic(&path, &sealed.bytes)?;
    }
    for placed in sealed.blobs {
        known.insert(placed.sha256, placed.blob);
    }
    pack_sizes.insert(sealed.id.clone(), size);
    summary.new_packs.push((sealed.id, size));
    Ok(())
}

fn diff_counts(previous: Option<&Manifest>, hashed: &[Hashed], summary: &mut PublishSummary) {
    let Some(previous) = previous else {
        summary.added = hashed.len();
        summary.added_paths = hashed.iter().map(|h| h.file.path.clone()).collect();
        return;
    };
    let old: BTreeMap<&str, &str> = previous
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.sha256.as_str()))
        .collect();
    let new: BTreeSet<&str> = hashed.iter().map(|h| h.file.path.as_str()).collect();
    for item in hashed {
        match old.get(item.file.path.as_str()) {
            None => summary.added_paths.push(item.file.path.clone()),
            Some(sha) if *sha != item.sha256 => summary.changed_paths.push(item.file.path.clone()),
            Some(_) => {}
        }
    }
    summary.removed_paths = old
        .keys()
        .filter(|path| !new.contains(*path))
        .map(|path| (*path).to_owned())
        .collect();
    summary.added = summary.added_paths.len();
    summary.changed = summary.changed_paths.len();
    summary.removed = summary.removed_paths.len();
}

impl PublishSummary {
    /// The summary lines the CLI prints to stdout.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!(
                "{} {}",
                if self.published {
                    "Published release"
                } else {
                    "Release (not published)"
                },
                self.release
            ),
            format!(
                "  previous release: {}",
                self.previous_release.as_deref().unwrap_or("none")
            ),
            format!(
                "  files: {} ({} seed, {} empty), {}",
                self.files,
                self.seed_files,
                self.empty_files,
                human_bytes(self.total_bytes)
            ),
            format!(
                "  changes: {} added, {} changed, {} removed",
                self.added, self.changed, self.removed
            ),
            format!(
                "  blobs: {} reused, {} new ({})",
                self.reused_blobs,
                self.new_blobs,
                human_bytes(self.new_blob_bytes)
            ),
        ];
        if self.published {
            let packed: u64 = self.new_packs.iter().map(|(_, size)| size).sum();
            lines.push(format!(
                "  new packs: {} ({}), manifest {}",
                self.new_packs.len(),
                human_bytes(packed),
                human_bytes(self.manifest_bytes)
            ));
        }
        lines
    }

    pub fn print(&self) {
        for line in self.lines() {
            println!("{line}");
        }
    }
}
