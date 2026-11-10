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

/// SHA-256 of empty content.
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

impl BlobRef {
    /// Exclusive end offset inside the pack (saturating; validation rejects overflow).
    pub fn end(&self) -> u64 {
        self.offset.saturating_add(self.length)
    }

    /// The one blob reference every size-0 file must carry:
    /// `{ "pack": EMPTY_SHA256, "offset": 0, "length": 0, "codec": "raw" }`.
    ///
    /// Empty content needs no pack bytes, so it is never stored in a pack, never listed in
    /// `packs`, and never fetched: the launcher creates the empty file locally. `pack` is the
    /// SHA-256 of empty content (which is also the id an empty pack would have), so the JSON
    /// shape stays the same as for every other blob.
    pub fn empty() -> Self {
        Self {
            pack: EMPTY_SHA256.to_owned(),
            offset: 0,
            length: 0,
            codec: Codec::Raw,
        }
    }

    /// True for [`BlobRef::empty`].
    pub fn is_empty_blob(&self) -> bool {
        *self == Self::empty()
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
            if pack.size == 0 {
                return Err(PackError::Invalid(format!("empty pack {}", pack.id)));
            }
            // N-1: the empty-blob sentinel is never a real pack.
            if pack.id == EMPTY_SHA256 {
                return Err(PackError::Invalid(
                    "pack id is the empty-content hash".to_owned(),
                ));
            }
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
            // Empty files: exactly the canonical empty blob, and nothing else uses length 0.
            if file.size == 0 || blob.length == 0 {
                if file.size != 0 || file.sha256 != EMPTY_SHA256 || !blob.is_empty_blob() {
                    return Err(PackError::Invalid(format!(
                        "{} empty content must use the canonical empty blob",
                        file.path
                    )));
                }
                continue_with_hash(&mut by_hash, file)?;
                continue;
            }
            // N-2: the empty-content hash is only valid with size 0.
            if file.sha256 == EMPTY_SHA256 {
                return Err(PackError::Invalid(format!(
                    "{} has the empty-content hash but size {}",
                    file.path, file.size
                )));
            }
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
            continue_with_hash(&mut by_hash, file)?;
        }
        check_path_set(self.files.iter().map(|file| file.path.as_str()))?;
        Ok(())
    }

    /// Sum of all file sizes.
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

/// Blobs are content-addressed: one hash maps to one blob and one size.
fn continue_with_hash<'m>(
    by_hash: &mut BTreeMap<&'m str, (&'m BlobRef, u64)>,
    file: &'m FileEntry,
) -> PackResult<()> {
    match by_hash.get(file.sha256.as_str()) {
        Some((existing, size)) if **existing != file.blob || *size != file.size => {
            Err(PackError::Invalid(format!(
                "hash {} maps to more than one blob or size",
                file.sha256
            )))
        }
        Some(_) => Ok(()),
        None => {
            by_hash.insert(&file.sha256, (&file.blob, file.size));
            Ok(())
        }
    }
}

/// A [`Manifest`] that has passed [`Manifest::validate`].
///
/// The field is private, so the only ways to obtain one are [`ValidatedManifest::new`] /
/// `TryFrom<Manifest>` (for a locally stored manifest such as the installed one) and
/// [`decode_manifest`](crate::codec::decode_manifest) (for a fetched one). [`plan`](crate::plan)
/// only accepts this type, so an unvalidated manifest can never drive writes or deletes.
/// It derefs to [`Manifest`] for reading and serializes transparently; it deliberately does not
/// implement `Deserialize` (parse a `Manifest`, then validate it).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ValidatedManifest(Manifest);

impl ValidatedManifest {
    /// Validates `manifest` and wraps it.
    pub fn new(manifest: Manifest) -> PackResult<Self> {
        manifest.validate()?;
        Ok(Self(manifest))
    }

    pub fn manifest(&self) -> &Manifest {
        &self.0
    }

    pub fn into_inner(self) -> Manifest {
        self.0
    }
}

impl TryFrom<Manifest> for ValidatedManifest {
    type Error = PackError;

    fn try_from(manifest: Manifest) -> PackResult<Self> {
        Self::new(manifest)
    }
}

impl std::ops::Deref for ValidatedManifest {
    type Target = Manifest;

    fn deref(&self) -> &Manifest {
        &self.0
    }
}

impl AsRef<Manifest> for ValidatedManifest {
    fn as_ref(&self) -> &Manifest {
        &self.0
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

    fn empty_entry(path: &str) -> FileEntry {
        entry(path, b"", Mode::Managed, BlobRef::empty())
    }

    #[test]
    fn empty_files_use_the_canonical_empty_blob() {
        assert_eq!(EMPTY_SHA256, sha256_hex(b""));
        let mut ok = manifest();
        ok.files.push(empty_entry("e1"));
        ok.files.push(empty_entry("Zomboid/e2"));
        ok.validate().unwrap();
        let json = serde_json::to_value(&ok.files[2]).unwrap();
        assert_eq!(
            json["blob"],
            serde_json::json!({"pack": EMPTY_SHA256, "offset": 0, "length": 0, "codec": "raw"})
        );

        // A manifest of only empty files needs no packs at all.
        let only_empty = Manifest {
            format: 1,
            release: "r1".to_owned(),
            files: vec![empty_entry("a"), empty_entry("b")],
            packs: Vec::new(),
        };
        only_empty.validate().unwrap();

        // Every other spelling of an empty blob is refused.
        for change in [
            (|f: &mut FileEntry| f.blob = raw_blob(1, 0, 0)) as fn(&mut FileEntry),
            |f| f.blob.offset = 3,
            |f| f.blob.codec = Codec::Zstd,
            |f| f.sha256 = pack_id(1),
            |f| f.blob.length = 1,
        ] {
            let mut bad = manifest();
            let mut file = empty_entry("e");
            change(&mut file);
            bad.files.push(file);
            assert!(bad.validate().is_err(), "{:?}", bad.files[2]);
        }
        // Non-empty content cannot use a zero-length blob, raw or zstd.
        rejects(|m| m.files[0].blob = BlobRef::empty());
        rejects(|m| {
            m.files[0].blob.length = 0;
            m.files[0].blob.codec = Codec::Zstd;
        });
        // A zero-size pack is never valid.
        rejects(|m| {
            m.packs.push(PackRef {
                id: pack_id(2),
                size: 0,
            })
        });
    }

    #[test]
    fn empty_hash_is_reserved_for_size_zero_and_never_a_pack() {
        // N-1: a pack listed under the empty-content hash is refused, even unreferenced.
        let err = rejects(|m| {
            m.packs.push(PackRef {
                id: EMPTY_SHA256.to_owned(),
                size: 10,
            })
        });
        assert!(err.to_string().contains("empty-content hash"), "{err}");
        // N-2: non-empty content claiming the empty hash is refused.
        let err = rejects(|m| m.files[0].sha256 = EMPTY_SHA256.to_owned());
        assert!(err.to_string().contains("empty-content hash"), "{err}");
        // ...and size 0 still requires the empty hash (existing rule).
        let mut bad = manifest();
        let mut file = empty_entry("e");
        file.sha256 = pack_id(9);
        bad.files.push(file);
        assert!(bad.validate().is_err());
    }

    #[test]
    fn validated_manifest_is_only_built_through_validation() {
        let validated = ValidatedManifest::new(manifest()).unwrap();
        assert_eq!(validated.release, "2026-11-10.1");
        assert_eq!(
            serde_json::to_value(&validated).unwrap(),
            serde_json::to_value(manifest()).unwrap()
        );
        assert_eq!(validated.clone().into_inner(), manifest());
        let mut evil = manifest();
        evil.files[0].path = "mods/13thPandemic/Launcher/optimizations.json".to_owned();
        assert!(ValidatedManifest::new(evil.clone()).is_err());
        assert!(ValidatedManifest::try_from(evil).is_err());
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
