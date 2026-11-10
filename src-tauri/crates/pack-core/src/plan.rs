//! Pure sync planning (spec "Sync engine" step 2 and "File modes").
//!
//! Inputs: what is on disk (supplied by the caller), the previously installed manifest (if
//! any) and the new manifest, both already validated. Output: which files to write (managed
//! and seed separately), which files to delete, and which byte ranges of which packs to fetch.
//!
//! Rules:
//! - `managed` entry: write unless the local file has the manifest size and SHA-256.
//! - `seed` entry: write only when the file is missing locally.
//! - Old entry absent from the new manifest (compared case-insensitively, as Windows resolves
//!   paths): delete only if it was `managed` and the local file still has the old size and
//!   SHA-256. Seed files and player-modified files are left in place.
//! - Files never listed in either manifest are not considered at all.
//! - Needed blobs (deduplicated by content hash) are grouped by pack, sorted by offset, and
//!   merged into one range when the gap to the previous blob is at most 1 MiB.

use std::collections::{BTreeMap, BTreeSet};

use crate::limits::RANGE_MERGE_GAP_BYTES;
use crate::model::{BlobRef, FileEntry, Manifest, Mode};
use crate::path::fold_case;

/// What the caller found on disk for one path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalFile {
    pub size: u64,
    pub sha256: String,
}

/// On-disk state for (at least) every path in the old or new manifest, keyed by manifest
/// path. A path with no entry is missing on disk.
pub type LocalState = BTreeMap<String, LocalFile>;

/// One blob to download and the install paths that receive its content.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobFetch {
    pub blob: BlobRef,
    pub size: u64,
    pub sha256: String,
    /// Every path (managed or seed) that is written from this blob, sorted.
    pub paths: Vec<String>,
}

/// A contiguous byte range `[start, end)` of one pack covering one or more needed blobs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FetchRange {
    pub pack: String,
    pub start: u64,
    pub end: u64,
    /// Blobs inside the range, sorted by offset.
    pub blobs: Vec<BlobFetch>,
}

impl FetchRange {
    /// Bytes to download (`end - start`).
    pub fn len(&self) -> u64 {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.end == self.start
    }

    /// HTTP `Range` header value for this range.
    pub fn http_range(&self) -> String {
        format!("bytes={}-{}", self.start, self.end.saturating_sub(1))
    }
}

/// Result of [`plan`]. All lists are sorted for deterministic output.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SyncPlan {
    /// Ranges to fetch, ordered by pack id then offset.
    pub fetch: Vec<FetchRange>,
    /// Managed files to (re)write, by path.
    pub writes: Vec<FileEntry>,
    /// Seed files missing locally, by path.
    pub seeds: Vec<FileEntry>,
    /// Paths from the old manifest to delete, by path.
    pub deletes: Vec<String>,
    /// Paths in the new manifest that need nothing.
    pub unchanged: usize,
}

impl SyncPlan {
    /// Total bytes to download across all ranges.
    pub fn download_bytes(&self) -> u64 {
        self.fetch.iter().map(FetchRange::len).sum()
    }

    /// Total uncompressed bytes to write (managed + seed).
    pub fn write_bytes(&self) -> u64 {
        self.writes
            .iter()
            .chain(&self.seeds)
            .map(|file| file.size)
            .sum()
    }

    /// True when the install already matches the new manifest.
    pub fn is_noop(&self) -> bool {
        self.fetch.is_empty()
            && self.writes.is_empty()
            && self.seeds.is_empty()
            && self.deletes.is_empty()
    }
}

fn matches(local: Option<&LocalFile>, size: u64, sha256: &str) -> bool {
    local.is_some_and(|local| local.size == size && local.sha256 == sha256)
}

/// Builds the plan. Pure: no I/O. Manifests must already have passed `Manifest::validate`.
pub fn plan(local: &LocalState, old: Option<&Manifest>, new: &Manifest) -> SyncPlan {
    let mut result = SyncPlan::default();
    for file in &new.files {
        let on_disk = local.get(&file.path);
        let needed = match file.mode {
            Mode::Managed => !matches(on_disk, file.size, &file.sha256),
            Mode::Seed => on_disk.is_none(),
        };
        if !needed {
            result.unchanged += 1;
        } else if file.mode == Mode::Managed {
            result.writes.push(file.clone());
        } else {
            result.seeds.push(file.clone());
        }
    }
    result.writes.sort_by(|a, b| a.path.cmp(&b.path));
    result.seeds.sort_by(|a, b| a.path.cmp(&b.path));

    if let Some(old) = old {
        let kept: BTreeSet<String> = new.files.iter().map(|file| fold_case(&file.path)).collect();
        result.deletes = old
            .files
            .iter()
            .filter(|file| file.mode == Mode::Managed)
            .filter(|file| !kept.contains(&fold_case(&file.path)))
            .filter(|file| matches(local.get(&file.path), file.size, &file.sha256))
            .map(|file| file.path.clone())
            .collect();
        result.deletes.sort();
        result.deletes.dedup();
    }

    result.fetch = merge_ranges(result.writes.iter().chain(&result.seeds));
    result
}

fn merge_ranges<'a>(files: impl Iterator<Item = &'a FileEntry>) -> Vec<FetchRange> {
    // Deduplicate by content hash: one download serves every path with that content.
    let mut by_hash: BTreeMap<&str, BlobFetch> = BTreeMap::new();
    for file in files {
        by_hash
            .entry(&file.sha256)
            .or_insert_with(|| BlobFetch {
                blob: file.blob.clone(),
                size: file.size,
                sha256: file.sha256.clone(),
                paths: Vec::new(),
            })
            .paths
            .push(file.path.clone());
    }

    let mut by_pack: BTreeMap<String, Vec<BlobFetch>> = BTreeMap::new();
    for mut fetch in by_hash.into_values() {
        fetch.paths.sort();
        by_pack
            .entry(fetch.blob.pack.clone())
            .or_default()
            .push(fetch);
    }

    let mut ranges = Vec::new();
    for (pack, mut blobs) in by_pack {
        blobs.sort_by_key(|fetch| (fetch.blob.offset, fetch.blob.end(), fetch.sha256.clone()));
        let mut current: Option<FetchRange> = None;
        for fetch in blobs {
            let (start, end) = (fetch.blob.offset, fetch.blob.end());
            match &mut current {
                Some(range) if start <= range.end.saturating_add(RANGE_MERGE_GAP_BYTES) => {
                    range.end = range.end.max(end);
                    range.blobs.push(fetch);
                }
                _ => {
                    ranges.extend(current.take());
                    current = Some(FetchRange {
                        pack: pack.clone(),
                        start,
                        end,
                        blobs: vec![fetch],
                    });
                }
            }
        }
        ranges.extend(current);
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{PackReader, PackWriter};
    use crate::hash::sha256_hex;
    use crate::model::{Codec, PackRef};

    const MIB: u64 = 1024 * 1024;

    fn pack(n: u8) -> String {
        sha256_hex(&[n])
    }

    fn file(path: &str, content: &str, mode: Mode, pack_n: u8, offset: u64) -> FileEntry {
        FileEntry {
            path: format!("mods/13thPandemic/{path}"),
            size: content.len() as u64,
            sha256: sha256_hex(content.as_bytes()),
            mode,
            blob: BlobRef {
                pack: pack(pack_n),
                offset,
                length: content.len() as u64,
                codec: Codec::Raw,
            },
        }
    }

    fn manifest(release: &str, files: Vec<FileEntry>) -> Manifest {
        let mut sizes: BTreeMap<String, u64> = BTreeMap::new();
        for file in &files {
            let size = sizes.entry(file.blob.pack.clone()).or_default();
            *size = (*size).max(file.blob.end());
        }
        let manifest = Manifest {
            format: 1,
            release: release.to_owned(),
            files,
            packs: sizes
                .into_iter()
                .map(|(id, size)| PackRef { id, size })
                .collect(),
        };
        manifest.validate().unwrap();
        manifest
    }

    fn local(entries: &[(&str, &str)]) -> LocalState {
        entries
            .iter()
            .map(|(path, content)| {
                (
                    format!("mods/13thPandemic/{path}"),
                    LocalFile {
                        size: content.len() as u64,
                        sha256: sha256_hex(content.as_bytes()),
                    },
                )
            })
            .collect()
    }

    fn paths(files: &[FileEntry]) -> Vec<&str> {
        files
            .iter()
            .map(|file| &file.path["mods/13thPandemic/".len()..])
            .collect()
    }

    fn short(paths: &[String]) -> Vec<&str> {
        paths
            .iter()
            .map(|path| &path["mods/13thPandemic/".len()..])
            .collect()
    }

    #[test]
    fn fresh_install_fetches_everything() {
        let new = manifest(
            "r1",
            vec![
                file("a", "aaa", Mode::Managed, 1, 0),
                file("Zomboid/options.ini", "opt", Mode::Seed, 1, 3),
            ],
        );
        let plan = plan(&LocalState::new(), None, &new);
        assert_eq!(paths(&plan.writes), ["a"]);
        assert_eq!(paths(&plan.seeds), ["Zomboid/options.ini"]);
        assert!(plan.deletes.is_empty());
        assert_eq!(plan.fetch.len(), 1);
        assert_eq!((plan.fetch[0].start, plan.fetch[0].end), (0, 6));
        assert_eq!(plan.download_bytes(), 6);
        assert_eq!(plan.write_bytes(), 6);
        assert_eq!(plan.fetch[0].http_range(), "bytes=0-5");
    }

    #[test]
    fn up_to_date_install_is_noop() {
        let new = manifest("r1", vec![file("a", "aaa", Mode::Managed, 1, 0)]);
        let plan = plan(&local(&[("a", "aaa")]), Some(&new), &new);
        assert!(plan.is_noop());
        assert_eq!(plan.unchanged, 1);
    }

    #[test]
    fn managed_files_are_repaired_when_modified_or_wrong_size() {
        let new = manifest(
            "r1",
            vec![
                file("modified", "new", Mode::Managed, 1, 0),
                file("missing", "abc", Mode::Managed, 1, 3),
                file("ok", "xyz", Mode::Managed, 1, 6),
            ],
        );
        let mut state = local(&[("modified", "old"), ("ok", "xyz")]);
        // Same hash text but different size must still be rewritten.
        let mut lying = state["mods/13thPandemic/ok"].clone();
        lying.size = 99;
        state.insert("mods/13thPandemic/ok".to_owned(), lying);
        let plan = plan(&state, None, &new);
        assert_eq!(paths(&plan.writes), ["missing", "modified", "ok"]);
    }

    #[test]
    fn seed_files_are_written_only_when_missing_and_never_deleted() {
        let old = manifest(
            "r1",
            vec![
                file("Zomboid/options.ini", "v1", Mode::Seed, 1, 0),
                file("Zomboid/Lua/old.lua", "v1", Mode::Seed, 1, 0),
            ],
        );
        let new = manifest(
            "r2",
            vec![
                file("Zomboid/options.ini", "v2", Mode::Seed, 2, 0),
                file("Zomboid/Lua/new.lua", "n", Mode::Seed, 2, 2),
            ],
        );
        // Player-edited seed and pristine old seed: neither is overwritten nor deleted.
        let state = local(&[
            ("Zomboid/options.ini", "player"),
            ("Zomboid/Lua/old.lua", "v1"),
        ]);
        let plan = plan(&state, Some(&old), &new);
        assert!(plan.writes.is_empty());
        assert_eq!(paths(&plan.seeds), ["Zomboid/Lua/new.lua"]);
        assert!(plan.deletes.is_empty());
        assert_eq!(plan.unchanged, 1);
    }

    #[test]
    fn deletes_only_unmodified_managed_files() {
        let old = manifest(
            "r1",
            vec![
                file("pristine", "p", Mode::Managed, 1, 0),
                file("edited", "e", Mode::Managed, 1, 1),
                file("gone", "g", Mode::Managed, 1, 2),
                file("kept", "k", Mode::Managed, 1, 3),
            ],
        );
        let new = manifest("r2", vec![file("kept", "k", Mode::Managed, 1, 3)]);
        let state = local(&[
            ("pristine", "p"),
            ("edited", "player change"),
            ("kept", "k"),
            ("unlisted", "u"),
        ]);
        let plan = plan(&state, Some(&old), &new);
        assert_eq!(short(&plan.deletes), ["pristine"]);
        assert!(plan.fetch.is_empty());
    }

    #[test]
    fn case_only_rename_is_not_deleted() {
        let old = manifest("r1", vec![file("Dir/File.txt", "x", Mode::Managed, 1, 0)]);
        let new = manifest("r2", vec![file("dir/file.txt", "x", Mode::Managed, 1, 0)]);
        let state = local(&[("Dir/File.txt", "x")]);
        let plan = plan(&state, Some(&old), &new);
        assert!(plan.deletes.is_empty());
        // The new spelling is not in the caller's state, so it is (re)written.
        assert_eq!(paths(&plan.writes), ["dir/file.txt"]);
    }

    #[test]
    fn managed_to_seed_switch_keeps_existing_file() {
        let old = manifest("r1", vec![file("cfg", "v1", Mode::Managed, 1, 0)]);
        let new = manifest("r2", vec![file("cfg", "v2", Mode::Seed, 2, 0)]);
        let plan = plan(&local(&[("cfg", "v1")]), Some(&old), &new);
        assert!(plan.is_noop());
    }

    #[test]
    fn duplicate_content_is_fetched_once() {
        let new = manifest(
            "r1",
            vec![
                file("a", "same", Mode::Managed, 1, 0),
                file("b", "same", Mode::Managed, 1, 0),
                file("c", "same", Mode::Seed, 1, 0),
            ],
        );
        let plan = plan(&LocalState::new(), None, &new);
        assert_eq!(plan.fetch.len(), 1);
        assert_eq!(plan.fetch[0].blobs.len(), 1);
        assert_eq!(short(&plan.fetch[0].blobs[0].paths), ["a", "b", "c"]);
        assert_eq!(plan.download_bytes(), 4);
    }

    fn sized(path: &str, pack_n: u8, offset: u64, length: u64) -> FileEntry {
        FileEntry {
            path: format!("mods/13thPandemic/{path}"),
            size: length + 1,
            sha256: sha256_hex(path.as_bytes()),
            mode: Mode::Managed,
            blob: BlobRef {
                pack: pack(pack_n),
                offset,
                length,
                codec: Codec::Zstd,
            },
        }
    }

    #[test]
    fn ranges_merge_within_one_mib_gap_per_pack() {
        let new = manifest(
            "r1",
            vec![
                // Pack 1: gap exactly 1 MiB merges; gap 1 MiB + 1 splits.
                sized("p1c", 1, 10 * MIB, 10),
                sized("p1a", 1, 0, 100),
                sized("p1b", 1, 100 + MIB, 50),
                sized("p1d", 1, 10 * MIB + 10 + MIB + 1, 5),
                // Pack 2: adjacent blobs merge.
                sized("p2a", 2, 0, 10),
                sized("p2b", 2, 10, 10),
            ],
        );
        let plan = plan(&LocalState::new(), None, &new);
        let shape: Vec<(String, u64, u64, usize)> = plan
            .fetch
            .iter()
            .map(|range| {
                (
                    range.pack.clone(),
                    range.start,
                    range.end,
                    range.blobs.len(),
                )
            })
            .collect();
        let mut expected = vec![
            (pack(1), 0, 100 + MIB + 50, 2),
            (pack(1), 10 * MIB, 10 * MIB + 10, 1),
            (pack(1), 10 * MIB + 10 + MIB + 1, 10 * MIB + 10 + MIB + 6, 1),
            (pack(2), 0, 20, 2),
        ];
        expected.sort();
        let mut actual = shape.clone();
        actual.sort();
        assert_eq!(actual, expected);
        assert_eq!(shape, {
            // Output order is pack id then offset.
            let mut ordered = shape.clone();
            ordered.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
            ordered
        });
        for range in &plan.fetch {
            let offsets: Vec<u64> = range.blobs.iter().map(|b| b.blob.offset).collect();
            let mut sorted = offsets.clone();
            sorted.sort_unstable();
            assert_eq!(offsets, sorted);
        }
    }

    #[test]
    fn plan_only_fetches_changed_blobs_from_a_shared_pack() {
        let old = manifest("r1", vec![sized("a", 1, 0, 10), sized("b", 1, 5 * MIB, 10)]);
        let mut changed = sized("b", 2, 0, 20);
        changed.sha256 = sha256_hex(b"b v2");
        let new = manifest("r2", vec![sized("a", 1, 0, 10), changed]);
        let mut state = LocalState::new();
        for file in &old.files {
            state.insert(
                file.path.clone(),
                LocalFile {
                    size: file.size,
                    sha256: file.sha256.clone(),
                },
            );
        }
        let plan = plan(&state, Some(&old), &new);
        assert_eq!(paths(&plan.writes), ["b"]);
        assert_eq!(plan.fetch.len(), 1);
        assert_eq!(plan.fetch[0].pack, pack(2));
        assert_eq!(plan.download_bytes(), 20);
        assert!(plan.deletes.is_empty());
    }

    #[test]
    fn plan_ranges_feed_pack_reader_end_to_end() {
        let contents: Vec<Vec<u8>> = (0..5u8)
            .map(|n| {
                format!("file {n} ")
                    .repeat(200 * usize::from(n) + 1)
                    .into_bytes()
            })
            .collect();
        let mut writer = PackWriter::new();
        for content in &contents {
            assert!(writer.append(content).unwrap().is_empty());
        }
        let sealed = writer.finish().unwrap();
        let files: Vec<FileEntry> = sealed
            .blobs
            .iter()
            .enumerate()
            .map(|(n, placed)| FileEntry {
                path: format!("mods/13thPandemic/f{n}"),
                size: placed.size,
                sha256: placed.sha256.clone(),
                mode: Mode::Managed,
                blob: placed.blob.clone(),
            })
            .collect();
        let new = Manifest {
            format: 1,
            release: "r1".to_owned(),
            files,
            packs: vec![PackRef {
                id: sealed.id.clone(),
                size: sealed.bytes.len() as u64,
            }],
        };
        new.validate().unwrap();
        // f0 and f3 already present.
        let mut state = LocalState::new();
        for n in [0, 3] {
            state.insert(
                format!("mods/13thPandemic/f{n}"),
                LocalFile {
                    size: contents[n].len() as u64,
                    sha256: sha256_hex(&contents[n]),
                },
            );
        }
        let plan = plan(&state, None, &new);
        assert_eq!(plan.fetch.len(), 1);
        let range = &plan.fetch[0];
        let bytes = &sealed.bytes[range.start as usize..range.end as usize];
        let reader = PackReader::new(range.start, bytes);
        let mut got = BTreeMap::new();
        for blob in reader.read_range(range).unwrap() {
            let blob = blob.unwrap();
            got.insert(blob.paths[0].clone(), blob.content);
        }
        assert_eq!(got.len(), 3);
        for n in [1, 2, 4] {
            assert_eq!(got[&format!("mods/13thPandemic/f{n}")], contents[n]);
        }

        // Wrong span or tampered bytes are refused.
        assert!(PackReader::new(range.start + 1, bytes)
            .read_range(range)
            .is_err());
        assert!(PackReader::new(range.start, &bytes[1..])
            .read_range(range)
            .is_err());
        let mut tampered = bytes.to_vec();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x55;
        let results: Vec<_> = PackReader::new(range.start, &tampered)
            .read_range(range)
            .unwrap()
            .collect();
        assert!(results.iter().any(Result::is_err));
    }
}
