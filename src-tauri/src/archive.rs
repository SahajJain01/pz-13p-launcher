//! Launcher.xml is a ZIP snapshot, never executable XML or a script.
use crate::{
    error::{BackendError, BackendResult},
    paths,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::{NamedTempFile, TempDir};

const MAX_ENTRIES: usize = 100_000;
const MAX_BYTES: u64 = 32 * 1024 * 1024 * 1024;

#[cfg(test)]
pub(crate) fn source_path(workshop: &Path) -> std::path::PathBuf {
    paths::PackRoot::from_workshop(workshop).archive_path()
}

fn invalid(message: impl std::fmt::Display) -> BackendError {
    BackendError::InvalidArchive(format!("Launcher.xml: {message}"))
}

struct Entry {
    index: usize,
    destination: String,
    allocation: Option<u32>,
    size: u64,
}

pub(crate) struct Bundle {
    snapshot: NamedTempFile,
    metadata: std::sync::Arc<zip::read::ZipArchiveMetadata>,
    entries: Vec<Entry>,
    allocations: Vec<u32>,
    pub(crate) sha256: String,
}

/// The compressed-size limit, checked from metadata before a single byte is copied into the
/// snapshot (the streaming check below is only a backstop for a file growing mid-read).
fn check_source_metadata(metadata: &fs::Metadata) -> BackendResult<()> {
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(invalid("not a regular archive within the 32 GiB limit"));
    }
    Ok(())
}

impl Bundle {
    pub(crate) fn open(workshop: &Path) -> BackendResult<Self> {
        let workshop = paths::canonical_directory(workshop)?;
        let source = paths::PackRoot::from_workshop(&workshop).archive_path();
        paths::ensure_existing_components_safe(&workshop, &source)?;
        let metadata = fs::symlink_metadata(&source).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                BackendError::NotFound(format!(
                    "Required ZIP archive missing: {}",
                    source.display()
                ))
            } else {
                BackendError::io("inspect archive", &source, error)
            }
        })?;
        check_source_metadata(&metadata)?;
        let mut input = paths::open_read_no_reparse(&workshop, &source)?;
        let mut snapshot = NamedTempFile::new().map_err(invalid)?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        let mut total = 0u64;
        loop {
            let count = input.read(&mut buffer).map_err(invalid)?;
            if count == 0 {
                break;
            }
            total += count as u64;
            if total > MAX_BYTES {
                return Err(invalid("archive exceeds 32 GiB"));
            }
            hash.update(&buffer[..count]);
            snapshot.write_all(&buffer[..count]).map_err(invalid)?;
        }
        snapshot.as_file().sync_all().map_err(invalid)?;
        snapshot.seek(SeekFrom::Start(0)).map_err(invalid)?;
        let mut zip =
            crate::archive_limits::open(snapshot.reopen().map_err(invalid)?, MAX_ENTRIES as u64)?;
        validate_central_directory(&snapshot, zip.central_directory_start(), zip.len())?;
        if zip.has_overlapping_files().map_err(invalid)? {
            return Err(invalid("overlapping entries"));
        }
        if zip.len() > MAX_ENTRIES {
            return Err(invalid("too many entries"));
        }
        let mut archive_paths = BTreeMap::new();
        let mut destinations = BTreeMap::new();
        let mut presets = BTreeSet::new();
        let mut preset_directories = BTreeSet::new();
        let mut entries = Vec::new();
        let mut expanded = 0u64;
        for index in 0..zip.len() {
            let file = zip.by_index(index).map_err(invalid)?;
            if file.enclosed_name().is_none() || file.is_symlink() {
                return Err(invalid("unsafe entry path or link"));
            }
            let name = std::str::from_utf8(file.name_raw()).map_err(invalid)?;
            let directory = file.is_dir();
            let kind = file.unix_mode().unwrap_or(0) & 0o170000;
            if kind != 0 && kind != if directory { 0o040000 } else { 0o100000 } {
                return Err(invalid("non-regular entry"));
            }
            let name = validate_name(name, directory)?;
            record_path(&mut archive_paths, &name, directory)?;
            let parts = name.split('/').collect::<Vec<_>>();
            if parts[0] != "Launcher" {
                return Err(invalid("every entry must be inside Launcher/"));
            }
            if parts.len() == 1 {
                if !directory {
                    return Err(invalid("Launcher must be a directory"));
                }
                continue;
            }
            let mut allocation = None;
            let destination = match parts[1] {
                "Allocation" => {
                    if parts.len() == 2 && directory {
                        continue;
                    }
                    let gb = parts
                        .get(2)
                        .and_then(|value| value.strip_suffix("GB"))
                        .and_then(|value| {
                            value
                                .parse::<u32>()
                                .ok()
                                .filter(|gb| *gb > 0 && gb.to_string() == value)
                        })
                        .ok_or_else(|| {
                            invalid("allocation folders must be canonical positive <N>GB values")
                        })?;
                    if parts.len() == 3 && directory {
                        preset_directories.insert(gb);
                        continue;
                    }
                    if parts.len() != 4 || parts[3] != "ProjectZomboid64.json" || directory {
                        return Err(invalid(
                            "each preset must contain only ProjectZomboid64.json",
                        ));
                    }
                    if !presets.insert(gb) {
                        return Err(invalid("duplicate preset"));
                    }
                    allocation = Some(gb);
                    "ProjectZomboid64.json".to_owned()
                }
                "ProjectZomboid" => {
                    if parts.len() == 2 && directory {
                        continue;
                    }
                    if parts.len() < 3 {
                        return Err(invalid("ProjectZomboid must be a directory"));
                    }
                    parts[2..].join("/")
                }
                _ => parts[1..].join("/"),
            };
            if allocation.is_none() {
                record_path(&mut destinations, &destination, directory)?;
            }
            if !directory {
                expanded = expanded
                    .checked_add(file.size())
                    .ok_or_else(|| invalid("expanded size overflow"))?;
                if expanded > MAX_BYTES {
                    return Err(invalid("expanded contents exceed 32 GiB"));
                }
                entries.push(Entry {
                    index,
                    destination,
                    allocation,
                    size: file.size(),
                });
            }
        }
        if presets.is_empty() || !preset_directories.is_subset(&presets) {
            return Err(invalid("missing RAM preset file"));
        }
        // All presets occupy the same destination, but none may collide with common files.
        record_path(&mut destinations, "ProjectZomboid64.json", false)?;
        validate_tree(&archive_paths)?;
        validate_tree(&destinations)?;
        Ok(Self {
            metadata: zip.metadata(),
            snapshot,
            entries,
            allocations: presets.into_iter().collect(),
            sha256: format!("{:x}", hash.finalize()),
        })
    }

    pub(crate) fn allocations(&self) -> Vec<u32> {
        self.allocations.clone()
    }

    pub(crate) fn stage(&self, allocation: u32) -> BackendResult<TempDir> {
        if !self.allocations.contains(&allocation) {
            return Err(invalid("choose an available RAM allocation before Apply"));
        }
        let staging = TempDir::new().map_err(invalid)?;
        let root = paths::canonical_directory(staging.path())?;
        // SAFETY: metadata was validated from this same private, immutable snapshot.
        // Reusing it prevents a second parser pass from selecting any other directory.
        let mut zip = unsafe {
            zip::ZipArchive::unsafe_new_with_metadata(
                self.snapshot.reopen().map_err(invalid)?,
                self.metadata.clone(),
            )
        };
        for entry in &self.entries {
            // Read every regular entry to verify CRC/decompression, including unselected presets.
            let mut input = zip.by_index(entry.index).map_err(invalid)?;
            let selected = entry.allocation.is_none_or(|gb| gb == allocation);
            let mut output = if selected {
                let destination = root.join(&entry.destination);
                paths::ensure_existing_components_safe(&root, &destination)?;
                fs::create_dir_all(destination.parent().unwrap()).map_err(invalid)?;
                Some(paths::open_write_no_reparse(&root, &destination, true)?)
            } else {
                None
            };
            let mut count = 0u64;
            let mut buffer = [0; 64 * 1024];
            loop {
                let read = input.read(&mut buffer).map_err(invalid)?;
                if read == 0 {
                    break;
                }
                count += read as u64;
                if count > entry.size {
                    return Err(invalid("entry exceeds declared size"));
                }
                if let Some(file) = output.as_mut() {
                    file.write_all(&buffer[..read]).map_err(invalid)?;
                }
            }
            if count != entry.size {
                return Err(invalid("entry size mismatch"));
            }
            if let Some(file) = output {
                file.sync_all().map_err(invalid)?;
            }
        }
        Ok(staging)
    }
}

fn validate_name(name: &str, directory: bool) -> BackendResult<String> {
    let value = if directory {
        name.strip_suffix('/').unwrap_or(name)
    } else {
        name
    };
    if value.is_empty() {
        return Err(invalid("empty name"));
    }
    for part in value.split('/') {
        let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|c| c.is_control() || "\\:<>\"|?*".contains(c))
            || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&base.as_str())
            || ["COM", "LPT"].iter().any(|prefix| {
                base.strip_prefix(prefix).is_some_and(|n| {
                    ["1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³"].contains(&n)
                })
            })
        {
            return Err(invalid(format!("unsafe Windows name: {value}")));
        }
    }
    Ok(value.to_owned())
}

// ZipArchive indexes names and collapses exact duplicates. Inspect every raw central
// record as well, so a hidden duplicate or Windows reparse attribute cannot escape validation.
fn validate_central_directory(
    snapshot: &NamedTempFile,
    offset: u64,
    expected: usize,
) -> BackendResult<()> {
    let mut input = snapshot.reopen().map_err(invalid)?;
    input.seek(SeekFrom::Start(offset)).map_err(invalid)?;
    let mut seen = BTreeMap::new();
    let mut count = 0;
    loop {
        let mut header = [0u8; 46];
        input.read_exact(&mut header[..4]).map_err(invalid)?;
        if header[..4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        input.read_exact(&mut header[4..]).map_err(invalid)?;
        count += 1;
        if count > MAX_ENTRIES {
            return Err(invalid("too many central directory entries"));
        }
        let attributes = u32::from_le_bytes(header[38..42].try_into().unwrap());
        let kind = (attributes >> 16) & 0o170000;
        if attributes & 0x400 != 0 || (kind != 0 && kind != 0o100000 && kind != 0o040000) {
            return Err(invalid(
                "links, reparse points, and special files are forbidden",
            ));
        }
        let name_len = u16::from_le_bytes(header[28..30].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(header[30..32].try_into().unwrap()) as i64;
        let comment_len = u16::from_le_bytes(header[32..34].try_into().unwrap()) as i64;
        let mut name = vec![0; name_len];
        input.read_exact(&mut name).map_err(invalid)?;
        let name = std::str::from_utf8(&name).map_err(invalid)?;
        let directory = name.ends_with('/');
        let name = validate_name(name, directory)?;
        record_path(&mut seen, &name, directory)?;
        input
            .seek(SeekFrom::Current(extra_len + comment_len))
            .map_err(invalid)?;
    }
    if count != expected {
        return Err(invalid(
            "duplicate or inconsistent central directory entries",
        ));
    }
    Ok(())
}

fn record_path(
    paths: &mut BTreeMap<String, bool>,
    name: &str,
    directory: bool,
) -> BackendResult<()> {
    if paths.insert(name.to_lowercase(), directory).is_some() {
        return Err(invalid(format!("duplicate path: {name}")));
    }
    Ok(())
}

fn validate_tree(paths: &BTreeMap<String, bool>) -> BackendResult<()> {
    for name in paths.keys() {
        let mut prefix = name.as_str();
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            if paths.get(parent) == Some(&false) {
                return Err(invalid(format!("file/directory conflict: {parent}")));
            }
            prefix = parent;
        }
    }
    Ok(())
}

pub(crate) fn available(workshop: &Path) -> BackendResult<Vec<u32>> {
    match Bundle::open(workshop) {
        Ok(bundle) => Ok(bundle.allocations()),
        Err(BackendError::NotFound(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

// TG-2: the documented resource limits, proven at their boundaries with the production
// constants. Entry counts use synthetic central directories; byte limits use declared sizes
// (or a sparse file), so no test writes gigabytes.
#[cfg(test)]
mod limit_tests {
    use super::*;
    use std::fs::File;

    fn pack(workshop: &Path) -> std::path::PathBuf {
        let path = source_path(workshop);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    /// A ZIP64 directory with `actual` blank central headers that declares `declared` entries.
    fn zip64_directory(declared: u64, actual: usize) -> Vec<u8> {
        let mut data = Vec::with_capacity(actual * 46 + 98);
        for _ in 0..actual {
            let mut header = [0u8; 46];
            header[..4].copy_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            data.extend(header);
        }
        let directory_size = data.len() as u64;
        let mut end64 = [0u8; 56];
        end64[..4].copy_from_slice(&[0x50, 0x4b, 0x06, 0x06]);
        end64[4..12].copy_from_slice(&44u64.to_le_bytes());
        end64[24..32].copy_from_slice(&declared.to_le_bytes());
        end64[32..40].copy_from_slice(&declared.to_le_bytes());
        end64[40..48].copy_from_slice(&directory_size.to_le_bytes());
        data.extend(end64);
        let mut locator = [0u8; 20];
        locator[..4].copy_from_slice(&[0x50, 0x4b, 0x06, 0x07]);
        locator[8..16].copy_from_slice(&directory_size.to_le_bytes());
        locator[16..20].copy_from_slice(&1u32.to_le_bytes());
        data.extend(locator);
        let mut end = [0u8; 22];
        end[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        end[8..20].fill(0xff);
        data.extend(end);
        data
    }

    fn check(bytes: &[u8]) -> BackendResult<crate::archive_limits::EndRecords> {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        crate::archive_limits::check(&mut file, MAX_ENTRIES as u64)
    }

    #[test]
    fn entry_limit_accepts_exactly_max_entries_and_rejects_one_more() {
        let max = MAX_ENTRIES as u64;
        check(&zip64_directory(max, MAX_ENTRIES)).expect("exactly MAX_ENTRIES is within the limit");
        let declared = check(&zip64_directory(max + 1, MAX_ENTRIES + 1)).unwrap_err();
        assert!(
            declared.to_string().contains("declared entry limit"),
            "{declared}"
        );
        let actual = check(&zip64_directory(max, MAX_ENTRIES + 1)).unwrap_err();
        assert!(
            actual.to_string().contains("actual entry limit"),
            "{actual}"
        );
    }

    #[test]
    fn bundle_open_rejects_an_archive_declaring_more_than_max_entries() {
        let temp = tempfile::TempDir::new().unwrap();
        fs::write(
            pack(temp.path()),
            zip64_directory(MAX_ENTRIES as u64 + 1, 1),
        )
        .unwrap();
        let error = Bundle::open(temp.path()).err().unwrap();
        assert!(matches!(error, BackendError::InvalidArchive(_)));
        assert!(
            error.to_string().contains("declared entry limit"),
            "{error}"
        );
    }

    /// Stored entries whose central-directory uncompressed sizes are rewritten to `sizes`.
    /// The preset comes first so its one real byte counts towards the expanded total.
    fn declared_size_archive(workshop: &Path, sizes: &[u32]) {
        let path = pack(workshop);
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("Launcher/Allocation/8GB/ProjectZomboid64.json", stored)
            .unwrap();
        zip.write_all(b"8").unwrap();
        for index in 0..sizes.len() {
            zip.start_file(format!("Launcher/ProjectZomboid/big{index}"), stored)
                .unwrap();
        }
        zip.finish().unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let mut remaining = sizes.iter();
        let mut offset = 0;
        while let Some(found) = bytes[offset..]
            .windows(4)
            .position(|value| value == [0x50, 0x4b, 0x01, 0x02])
        {
            let header = offset + found;
            let name_len = u16::from_le_bytes([bytes[header + 28], bytes[header + 29]]) as usize;
            let name = &bytes[header + 46..header + 46 + name_len];
            if name.starts_with(b"Launcher/ProjectZomboid/big") {
                let size = remaining.next().unwrap();
                bytes[header + 24..header + 28].copy_from_slice(&size.to_le_bytes());
            }
            offset = header + 46;
        }
        assert!(remaining.next().is_none());
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn expanded_limit_accepts_exactly_32_gib_and_rejects_one_more_byte() {
        // 8 x 0xF000_0000 + 0x7FFF_FFFF + the preset's 1 byte == 32 GiB exactly.
        let mut sizes = vec![0xF000_0000u32; 8];
        sizes.push(0x7FFF_FFFF);
        let total = sizes.iter().map(|size| *size as u64).sum::<u64>() + 1;
        assert_eq!(total, MAX_BYTES);

        let at_limit = tempfile::TempDir::new().unwrap();
        declared_size_archive(at_limit.path(), &sizes);
        let bundle = Bundle::open(at_limit.path()).expect("exactly 32 GiB is within the limit");
        // The declared sizes are fiction, so staging must still fail closed, and specifically on
        // the per-entry size verification rather than on some unrelated error (FR-8b).
        let staged = bundle
            .stage(8)
            .expect_err("staging fictional sizes must fail");
        assert!(
            matches!(
                &staged,
                BackendError::InvalidArchive(message) if message.ends_with("entry size mismatch")
            ),
            "{staged:?}"
        );

        *sizes.last_mut().unwrap() += 1;
        let over = tempfile::TempDir::new().unwrap();
        declared_size_archive(over.path(), &sizes);
        let error = Bundle::open(over.path()).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("expanded contents exceed 32 GiB"),
            "{error}"
        );
    }

    // A sparse file costs no disk on Unix filesystems; NTFS would allocate it, so the
    // Windows run relies on the same code path being exercised here.
    //
    // Fail-fast guard (FR-8c/FN-7): if the metadata pre-check regressed, `Bundle::open` would
    // stream 32 GiB of zeros into a real temp file. So the pre-check is asserted on its own
    // first, and the archive is made unreadable: a regressed `open` then fails at once on the
    // read (wrong message) instead of filling TMPDIR. Where permissions cannot block reads
    // (running as root), the end-to-end call is skipped and only the pre-check is asserted.
    #[cfg(unix)]
    #[test]
    fn compressed_limit_rejects_an_archive_larger_than_32_gib_before_reading_it() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::TempDir::new().unwrap();
        let archive = pack(temp.path());
        File::create(&archive)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        let metadata = fs::symlink_metadata(&archive).unwrap();
        let precheck = check_source_metadata(&metadata).err().unwrap();
        assert!(precheck.to_string().contains("32 GiB limit"), "{precheck}");

        fs::set_permissions(&archive, fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&archive).is_ok() {
            eprintln!("skipping end-to-end compressed-limit check: permissions do not block reads");
            return;
        }
        let error = Bundle::open(temp.path()).err().unwrap();
        assert!(error.to_string().contains("32 GiB limit"), "{error}");
    }
}
