//! Release format types (spec "Release format") and their structural validation.
//!
//! All types reject unknown JSON fields, so nothing unsigned or unvalidated can ride along.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{PackError, PackResult};
use crate::hash::require_sha256_hex;
use crate::limits::{FORMAT, MAX_FILES, MAX_RELEASE_ID_BYTES, MAX_TOTAL_BYTES};
use crate::path::check_path_set;

/// How the launcher treats a file on disk (spec "File modes").
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Must match the manifest hash; replaced when different.
    Managed,
    /// Written only when missing; player edits survive; never deleted.
    Seed,
}

/// How a blob is stored inside its pack.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    Zstd,
    Raw,
}

/// Location of one stored blob: `length` bytes at `offset` in `packs/<pack>.pack`.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobRef {
    pub pack: String,
    pub offset: u64,
    pub length: u64,
    pub codec: Codec,
}

impl BlobRef {
    /// Exclusive end offset inside the pack (saturating; validation rejects overflow).
    pub fn end(&self) -> u64 {
        self.offset.saturating_add(self.length)
    }
}

/// One installed file. `size`/`sha256` describe the uncompressed content.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub mode: Mode,
    pub blob: BlobRef,
}

/// One immutable pack: `packs/<id>.pack`, where `id` is the SHA-256 of the pack bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackRef {
    pub id: String,
    pub size: u64,
}

/// `manifests/<release>.json.zst`, decompressed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub release: String,
    pub files: Vec<FileEntry>,
    pub packs: Vec<PackRef>,
}

/// `channel/<name>.json`, the only mutable object. `signature` is base64 ed25519 over
/// [`Channel::signing_bytes`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub format: u32,
    pub release: String,
    pub manifest: String,
    pub manifest_sha256: String,
    pub published_at: String,
    pub signature: String,
}

/// Release ids are 1..=128 bytes of `[A-Za-z0-9._-]`, not starting with `.` (they become file
/// names on the server).
pub fn validate_release_id(release: &str) -> PackResult<()> {
    let valid = !release.is_empty()
        && release.len() <= MAX_RELEASE_ID_BYTES
        && !release.starts_with('.')
        && release
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(PackError::Invalid(format!("bad release id {release:?}")))
    }
}

/// Site-relative object path of a release's manifest.
pub fn manifest_object_path(release: &str) -> String {
    format!("manifests/{release}.json.zst")
}

/// Site-relative object path of a pack.
pub fn pack_object_path(pack_id: &str) -> String {
    format!("packs/{pack_id}.pack")
}

/// Site-relative object path of a channel.
pub fn channel_object_path(name: &str) -> String {
    format!("channel/{name}.json")
}

fn check_format(format: u32) -> PackResult<()> {
    if format == FORMAT {
        Ok(())
    } else {
        Err(PackError::Format(format))
    }
}

impl Channel {
    /// Structural checks (no signature check): format, release id, manifest path derived from
    /// the release id, hash shape.
    pub fn validate(&self) -> PackResult<()> {
        check_format(self.format)?;
        validate_release_id(&self.release)?;
        if self.manifest != manifest_object_path(&self.release) {
            return Err(PackError::Invalid(format!(
                "channel manifest {:?} does not match release {:?}",
                self.manifest, self.release
            )));
        }
        require_sha256_hex(&self.manifest_sha256, "manifest_sha256")?;
        if self.published_at.is_empty() || self.published_at.len() > 64 {
            return Err(PackError::Invalid("bad published_at".to_owned()));
        }
        Ok(())
    }
}

impl Manifest {
    /// Full structural validation: format, release id, limits, path rules (including
    /// case-insensitive collisions), hash shapes, pack list and every blob reference.
    pub fn validate(&self) -> PackResult<()> {
        check_format(self.format)?;
        validate_release_id(&self.release)?;
        if self.files.len() > MAX_FILES {
            return Err(PackError::Limit(format!(
                "{} files (limit {MAX_FILES})",
                self.files.len()
            )));
        }

        let mut packs = BTreeMap::new();
        for pack in &self.packs {
            require_sha256_hex(&pack.id, "pack id")?;
            if packs.insert(pack.id.as_str(), pack.size).is_some() {
                return Err(PackError::Invalid(format!("duplicate pack {}", pack.id)));
            }
        }

        let mut total: u64 = 0;
        let mut by_hash: BTreeMap<&str, (&BlobRef, u64)> = BTreeMap::new();
        for file in &self.files {
            require_sha256_hex(&file.sha256, "file sha256")?;
            total = total
                .checked_add(file.size)
                .filter(|total| *total <= MAX_TOTAL_BYTES)
                .ok_or_else(|| {
                    PackError::Limit(format!("total size exceeds {MAX_TOTAL_BYTES} bytes"))
                })?;
            let blob = &file.blob;
            let Some(pack_size) = packs.get(blob.pack.as_str()) else {
                return Err(PackError::Invalid(format!(
                    "{} references unknown pack {}",
                    file.path, blob.pack
                )));
            };
            let end = blob.offset.checked_add(blob.length);
            if end.is_none_or(|end| end > *pack_size) {
                return Err(PackError::Invalid(format!(
                    "{} blob lies outside pack {}",
                    file.path, blob.pack
                )));
            }
            if blob.codec == Codec::Raw && blob.length != file.size {
                return Err(PackError::Invalid(format!(
                    "{} raw blob length differs from file size",
                    file.path
                )));
            }
            // Blobs are content-addressed: one hash, one blob, one size.
            match by_hash.get(file.sha256.as_str()) {
                Some((existing, size)) if *existing != blob || *size != file.size => {
                    return Err(PackError::Invalid(format!(
                        "hash {} maps to more than one blob or size",
                        file.sha256
                    )));
                }
                Some(_) => {}
                None => {
                    by_hash.insert(&file.sha256, (blob, file.size));
                }
            }
        }
        check_path_set(self.files.iter().map(|file| file.path.as_str()))?;
        Ok(())
    }

    /// Sum of all file sizes.
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::hash::sha256_hex;

    pub(crate) fn pack_id(n: u8) -> String {
        sha256_hex(&[n])
    }

    pub(crate) fn entry(path: &str, content: &[u8], mode: Mode, blob: BlobRef) -> FileEntry {
        FileEntry {
            path: format!("mods/13thPandemic/{path}"),
            size: content.len() as u64,
            sha256: sha256_hex(content),
            mode,
            blob,
        }
    }

    fn raw_blob(pack: u8, offset: u64, length: u64) -> BlobRef {
        BlobRef {
            pack: pack_id(pack),
            offset,
            length,
            codec: Codec::Raw,
        }
    }

    fn manifest() -> Manifest {
        Manifest {
            format: 1,
            release: "2026-11-10.1".to_owned(),
            files: vec![
                entry("a.txt", b"abc", Mode::Managed, raw_blob(1, 0, 3)),
                entry("Zomboid/options.ini", b"x=1", Mode::Seed, raw_blob(1, 3, 3)),
            ],
            packs: vec![PackRef {
                id: pack_id(1),
                size: 6,
            }],
        }
    }

    #[test]
    fn valid_manifest_round_trips_with_exact_field_names() {
        let manifest = manifest();
        manifest.validate().unwrap();
        let json = serde_json::to_value(&manifest).unwrap();
        let file = &json["files"][1];
        assert_eq!(file["mode"], "seed");
        assert_eq!(file["blob"]["codec"], "raw");
        let mut keys: Vec<&str> = file
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["blob", "mode", "path", "sha256", "size"]);
        let mut blob_keys: Vec<&str> = file["blob"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        blob_keys.sort_unstable();
        assert_eq!(blob_keys, ["codec", "length", "offset", "pack"]);
        let back: Manifest = serde_json::from_value(json).unwrap();
        assert_eq!(back, manifest);
        assert_eq!(manifest.total_size(), 6);
    }

    #[test]
    fn unknown_fields_and_values_are_rejected() {
        let mut json = serde_json::to_value(manifest()).unwrap();
        json["extra"] = 1.into();
        assert!(serde_json::from_value::<Manifest>(json).is_err());
        let mut json = serde_json::to_value(manifest()).unwrap();
        json["files"][0]["mode"] = "executable".into();
        assert!(serde_json::from_value::<Manifest>(json).is_err());
        let mut json = serde_json::to_value(manifest()).unwrap();
        json["files"][0]["blob"]["codec"] = "gzip".into();
        assert!(serde_json::from_value::<Manifest>(json).is_err());
    }

    fn rejects(change: impl FnOnce(&mut Manifest)) -> PackError {
        let mut manifest = manifest();
        change(&mut manifest);
        manifest.validate().unwrap_err()
    }

    #[test]
    fn structural_violations_are_rejected() {
        assert!(matches!(rejects(|m| m.format = 2), PackError::Format(2)));
        rejects(|m| m.release = "../x".to_owned());
        rejects(|m| m.release = String::new());
        rejects(|m| m.files[0].sha256 = "ABC".to_owned());
        rejects(|m| m.files[0].blob.pack = pack_id(9));
        rejects(|m| m.files[0].blob.offset = 4);
        rejects(|m| m.files[0].blob.offset = u64::MAX);
        rejects(|m| m.files[0].blob.length = 2);
        rejects(|m| m.packs.push(m.packs[0].clone()));
        rejects(|m| m.packs[0].id = "nothex".to_owned());
        assert!(matches!(
            rejects(|m| m.files[1].path = "mods/13thPandemic/A.TXT".to_owned()),
            PackError::PathCollision { .. }
        ));
        assert!(matches!(
            rejects(|m| m.files[0].path = "mods/13thPandemic/Launcher/x".to_owned()),
            PackError::Path { .. }
        ));
    }

    #[test]
    fn same_hash_must_share_one_blob() {
        rejects(|m| {
            let mut copy = m.files[0].clone();
            copy.path = "mods/13thPandemic/b.txt".to_owned();
            copy.blob.offset = 3;
            m.files.push(copy);
        });
        let mut ok = manifest();
        let mut copy = ok.files[0].clone();
        copy.path = "mods/13thPandemic/b.txt".to_owned();
        ok.files.push(copy);
        ok.validate().unwrap();
    }

    #[test]
    fn total_size_limit_is_enforced() {
        let error = rejects(|m| {
            m.files[0].size = MAX_TOTAL_BYTES;
            m.files[0].blob.codec = Codec::Zstd;
        });
        assert!(matches!(error, PackError::Limit(_)));
    }

    #[test]
    fn channel_validation() {
        let mut channel = Channel {
            format: 1,
            release: "r1".to_owned(),
            manifest: "manifests/r1.json.zst".to_owned(),
            manifest_sha256: pack_id(0),
            published_at: "2026-11-10T00:00:00Z".to_owned(),
            signature: String::new(),
        };
        channel.validate().unwrap();
        channel.manifest = "manifests/r2.json.zst".to_owned();
        assert!(channel.validate().is_err());
        channel.manifest = "manifests/r1.json.zst".to_owned();
        channel.format = 0;
        assert!(matches!(channel.validate(), Err(PackError::Format(0))));
        assert_eq!(channel_object_path("stable"), "channel/stable.json");
        assert_eq!(pack_object_path("ab"), "packs/ab.pack");
    }

    #[test]
    fn release_ids() {
        for good in ["r1", "2026-11-10.1", "a_b"] {
            validate_release_id(good).unwrap();
        }
        for bad in ["", ".x", "a/b", "a b", "ä", &"x".repeat(129)] {
            assert!(validate_release_id(bad).is_err(), "{bad}");
        }
    }
}
