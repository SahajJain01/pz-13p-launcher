//! `verify`: check a site the way the launcher would, end to end.
//!
//! Verifies the channel signature with the public key, the manifest hash, every pack's id
//! (SHA-256 of its bytes) and size, and decodes every blob against its file hash.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{bail, Context, Result};
use pack_core::{decode_public_key, parse_channel, read_blob, sha256_hex};

use crate::observe::ObserverHandle;
use crate::scan::Progress;
use crate::site;

#[derive(Debug, Default)]
pub struct VerifySummary {
    pub release: String,
    pub files: usize,
    pub bytes: u64,
    pub packs: usize,
    pub pack_bytes: u64,
}

/// `public_key` is the base64 key or a path to `pack-signing.pub`.
pub fn verify(site_dir: &Path, public_key: &str) -> Result<VerifySummary> {
    verify_observed(site_dir, public_key, None)
}

/// [`verify`] that reports progress (label "verifying", per pack) to `observer`.
pub fn verify_observed(
    site_dir: &Path,
    public_key: &str,
    observer: Option<ObserverHandle>,
) -> Result<VerifySummary> {
    let text = match fs::read_to_string(public_key) {
        Ok(text) => text,
        Err(_) => public_key.to_owned(),
    };
    let key = decode_public_key(&text).context("public key")?;
    let channel_path = site::channel_path(site_dir);
    let bytes =
        fs::read(&channel_path).with_context(|| format!("reading {}", channel_path.display()))?;
    let channel = parse_channel(&bytes, &key).context("channel")?;
    // Validation guarantees empty blobs carry the empty hash and size 0.
    let manifest = site::read_manifest(site_dir, &channel.release, Some(&channel.manifest_sha256))?;

    let mut by_pack: BTreeMap<&str, Vec<&pack_core::FileEntry>> = BTreeMap::new();
    for file in manifest.files.iter().filter(|f| !f.blob.is_empty_blob()) {
        by_pack.entry(&file.blob.pack).or_default().push(file);
    }
    let mut summary = VerifySummary {
        release: channel.release.clone(),
        files: manifest.files.len(),
        bytes: manifest.total_size(),
        packs: manifest.packs.len(),
        ..VerifySummary::default()
    };
    let total: u64 = manifest.packs.iter().map(|p| p.size).sum();
    let progress =
        Progress::new("verifying", manifest.packs.len() as u64, total, true).observed(observer);
    progress.run(|| -> Result<()> {
        for pack in &manifest.packs {
            let path = site::pack_path(site_dir, &pack.id);
            let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            if data.len() as u64 != pack.size || sha256_hex(&data) != pack.id {
                bail!("{} is damaged (size or hash differs)", path.display());
            }
            summary.pack_bytes += pack.size;
            for file in by_pack.get(pack.id.as_str()).into_iter().flatten() {
                read_blob(&data, 0, &file.blob, file.size, &file.sha256)
                    .with_context(|| format!("{} in {}", file.path, path.display()))?;
            }
            progress.add_file();
            progress.add_bytes(pack.size);
        }
        Ok(())
    })?;
    Ok(summary)
}
