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
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

const MAX_ENTRIES: usize = 100_000;
const MAX_BYTES: u64 = 32 * 1024 * 1024 * 1024;

pub(crate) fn source_path(workshop: &Path) -> PathBuf {
    paths::workshop_zomboid_root(workshop)
        .join("Workshop/13thPandemic/Contents/mods/13thPandemic/Launcher.xml")
}

fn invalid(message: impl std::fmt::Display) -> BackendError {
    BackendError::InvalidPath(format!("Launcher.xml: {message}"))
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

impl Bundle {
    pub(crate) fn open(workshop: &Path) -> BackendResult<Self> {
        let workshop = paths::canonical_directory(workshop)?;
        let source = source_path(&workshop);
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
        if !metadata.is_file() || metadata.len() > MAX_BYTES {
            return Err(invalid("not a regular archive within the 32 GiB limit"));
        }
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
