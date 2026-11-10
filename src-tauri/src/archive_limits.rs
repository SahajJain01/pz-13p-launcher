//! Bound ZIP/ZIP64 allocation before ZipArchive constructs its name index.
use crate::error::{BackendError, BackendResult};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

fn invalid(message: impl std::fmt::Display) -> BackendError {
    BackendError::InvalidArchive(format!("Launcher.xml directory: {message}"))
}
fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

pub(crate) fn open(mut input: File, limit: u64) -> BackendResult<zip::ZipArchive<File>> {
    let records = check(&mut input, limit)?;
    // zip 8.6.0 seeks to each candidate magic before parsing its fields. Deny
    // every candidate other than the preflighted records, including fallback.
    let guarded = DirectoryReader {
        input,
        records,
        poisoned: false,
    };
    let parsed = zip::ZipArchive::with_config(
        zip::read::Config {
            archive_offset: zip::read::ArchiveOffset::Known(0),
        },
        guarded,
    )
    .map_err(invalid)?;
    if parsed.central_directory_start() != records.directory || parsed.len() as u64 != records.count
    {
        return Err(invalid(
            "parser selected a different directory or duplicate entries",
        ));
    }
    let metadata = parsed.metadata();
    let input = parsed.into_inner().input;
    // SAFETY: this is the exact same immutable snapshot descriptor. The guard
    // only rejected seeks, never transformed bytes. Do not reparse during staging.
    Ok(unsafe { zip::ZipArchive::unsafe_new_with_metadata(input, metadata) })
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct EndRecords {
    end: u64,
    end64: Option<u64>,
    directory: u64,
    count: u64,
}

struct DirectoryReader {
    input: File,
    records: EndRecords,
    poisoned: bool,
}

impl Read for DirectoryReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.poisoned {
            return Err(io::Error::other("Rejected ZIP end record"));
        }
        self.input.read(buffer)
    }
}

impl Seek for DirectoryReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        if self.poisoned {
            return Err(io::Error::other("Rejected ZIP end record"));
        }
        let offset = match self.input.seek(position) {
            Ok(offset) => offset,
            Err(error) => {
                self.poisoned = true;
                return Err(error);
            }
        };
        let mut magic = [0; 4];
        let probe = self.input.read_exact(&mut magic);
        if let Err(error) = self.input.seek(SeekFrom::Start(offset)) {
            self.poisoned = true;
            return Err(error);
        }
        let complete = match probe {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => false,
            Err(error) => {
                self.poisoned = true;
                return Err(error);
            }
        };
        if complete
            && ((magic == [0x50, 0x4b, 0x05, 0x06] && offset != self.records.end)
                || (magic == [0x50, 0x4b, 0x06, 0x06] && Some(offset) != self.records.end64))
        {
            self.poisoned = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unchecked ZIP end-record fallback",
            ));
        }
        Ok(offset)
    }
}

pub(crate) fn check(input: &mut File, limit: u64) -> BackendResult<EndRecords> {
    let length = input.metadata().map_err(invalid)?.len();
    let tail_len = length.min(65_557) as usize;
    if tail_len < 22 {
        return Err(invalid("missing end record"));
    }
    input
        .seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(invalid)?;
    let mut tail = vec![0; tail_len];
    input.read_exact(&mut tail).map_err(invalid)?;
    let index = (0..=tail_len - 22)
        .rev()
        .find(|&index| {
            tail[index..index + 4] == [0x50, 0x4b, 0x05, 0x06]
                && index + 22 + u16_at(&tail, index + 20) as usize == tail_len
        })
        .ok_or_else(|| invalid("missing or inconsistent end record"))?;
    let end = &tail[index..];
    let end_offset = length - tail_len as u64 + index as u64;
    if u16_at(end, 4) != 0 || u16_at(end, 6) != 0 {
        return Err(invalid("multi-disk archives are unsupported"));
    }
    let mut count = u16_at(end, 10) as u64;
    let mut size = u32_at(end, 12) as u64;
    let mut offset = u32_at(end, 16) as u64;
    let mut directory_end = end_offset;
    let mut end64 = None;
    let mut locator_signature = [0u8; 4];
    let has_locator = if end_offset >= 20 {
        input
            .seek(SeekFrom::Start(end_offset - 20))
            .map_err(invalid)?;
        input.read_exact(&mut locator_signature).map_err(invalid)?;
        locator_signature == [0x50, 0x4b, 0x06, 0x07]
    } else {
        false
    };
    if has_locator
        || count == u16::MAX as u64
        || size == u32::MAX as u64
        || offset == u32::MAX as u64
    {
        let locator_offset = end_offset
            .checked_sub(20)
            .ok_or_else(|| invalid("missing ZIP64 locator"))?;
        input
            .seek(SeekFrom::Start(locator_offset))
            .map_err(invalid)?;
        let mut locator = [0; 20];
        input.read_exact(&mut locator).map_err(invalid)?;
        if locator[..4] != [0x50, 0x4b, 0x06, 0x07]
            || u32_at(&locator, 4) != 0
            || u32_at(&locator, 16) != 1
        {
            return Err(invalid("invalid ZIP64 locator"));
        }
        directory_end = u64_at(&locator, 8);
        end64 = Some(directory_end);
        if directory_end
            .checked_add(56)
            .is_none_or(|value| value > locator_offset)
        {
            return Err(invalid("invalid ZIP64 end offset"));
        }
        input
            .seek(SeekFrom::Start(directory_end))
            .map_err(invalid)?;
        let mut record = [0; 56];
        input.read_exact(&mut record).map_err(invalid)?;
        if u64_at(&record, 4) > 44 + 65_536 {
            return Err(invalid("ZIP64 extension exceeds 64 KiB"));
        }
        if record[..4] != [0x50, 0x4b, 0x06, 0x06]
            || u64_at(&record, 4) < 44
            || directory_end
                .checked_add(12)
                .and_then(|n| n.checked_add(u64_at(&record, 4)))
                != Some(locator_offset)
            || u32_at(&record, 16) != 0
            || u32_at(&record, 20) != 0
            || u64_at(&record, 24) != u64_at(&record, 32)
        {
            return Err(invalid("inconsistent ZIP64 end record"));
        }
        count = u64_at(&record, 32);
        size = u64_at(&record, 40);
        offset = u64_at(&record, 48);
    } else if u16_at(end, 8) as u64 != count {
        return Err(invalid("inconsistent entry counts"));
    }
    if count > limit {
        return Err(invalid("declared entry limit exceeded"));
    }
    if size > 64 * 1024 * 1024 {
        return Err(invalid("central directory exceeds 64 MiB"));
    }
    if offset.checked_add(size) != Some(directory_end) || count > size / 46 {
        return Err(invalid("inconsistent directory bounds"));
    }
    input.seek(SeekFrom::Start(offset)).map_err(invalid)?;
    let mut position = offset;
    let mut actual = 0;
    while position < directory_end {
        if directory_end - position < 46 {
            return Err(invalid("truncated central header"));
        }
        let mut header = [0; 46];
        input.read_exact(&mut header).map_err(invalid)?;
        if header[..4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(invalid("invalid central header"));
        }
        actual += 1;
        if actual > limit {
            return Err(invalid("actual entry limit exceeded"));
        }
        let variable =
            u16_at(&header, 28) as u64 + u16_at(&header, 30) as u64 + u16_at(&header, 32) as u64;
        position = position
            .checked_add(46 + variable)
            .ok_or_else(|| invalid("directory offset overflow"))?;
        if position > directory_end {
            return Err(invalid("entry escapes central directory"));
        }
        input.seek(SeekFrom::Start(position)).map_err(invalid)?;
    }
    if actual != count {
        return Err(invalid("declared/actual entry count mismatch"));
    }
    Ok(EndRecords {
        end: end_offset,
        end64,
        directory: offset,
        count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn regular_zip() -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file("a", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"payload").unwrap();
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn guarded_parser_accepts_valid_zip32_and_zip64_payloads() {
        let regular = regular_zip();
        let end_offset = regular.len() - 22;
        let mut extended = regular[..end_offset].to_vec();
        let mut end64 = [0u8; 56];
        end64[..4].copy_from_slice(&[0x50, 0x4b, 0x06, 0x06]);
        end64[4..12].copy_from_slice(&44u64.to_le_bytes());
        end64[24..32].copy_from_slice(&1u64.to_le_bytes());
        end64[32..40].copy_from_slice(&1u64.to_le_bytes());
        end64[40..48].copy_from_slice(&(u32_at(&regular, end_offset + 12) as u64).to_le_bytes());
        end64[48..56].copy_from_slice(&(u32_at(&regular, end_offset + 16) as u64).to_le_bytes());
        extended.extend(end64);
        let mut locator = [0u8; 20];
        locator[..4].copy_from_slice(&[0x50, 0x4b, 0x06, 0x07]);
        locator[8..16].copy_from_slice(&(end_offset as u64).to_le_bytes());
        locator[16..20].copy_from_slice(&1u32.to_le_bytes());
        extended.extend(locator);
        let mut end = regular[end_offset..].to_vec();
        end[8..20].fill(0xff);
        extended.extend(end);
        for bytes in [regular, extended] {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(&bytes).unwrap();
            let mut zip = open(file.reopen().unwrap(), 1).unwrap();
            let mut payload = String::new();
            zip.by_index(0)
                .unwrap()
                .read_to_string(&mut payload)
                .unwrap();
            assert_eq!(payload, "payload");
        }
    }

    #[test]
    fn guarded_parser_rejects_an_alternative_end_record_inside_comment() {
        let mut bytes = regular_zip();
        let end = bytes.len() - 22;
        bytes[end + 20..end + 22].copy_from_slice(&25u16.to_le_bytes());
        let mut alternative = [0u8; 22];
        alternative[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        bytes.extend(alternative);
        bytes.extend(b"end");
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        assert_eq!(
            check(&mut file.reopen().unwrap(), 1).unwrap().end,
            end as u64
        );
        assert!(open(file.reopen().unwrap(), 1).is_err());
    }

    #[test]
    fn alternative_zip64_seek_permanently_poisons_parser_reader() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&[0x50, 0x4b, 0x06, 0x06, 0, 0, 0, 0])
            .unwrap();
        let mut guarded = DirectoryReader {
            input: file.reopen().unwrap(),
            records: EndRecords {
                end: 100,
                end64: Some(50),
                directory: 0,
                count: 1,
            },
            poisoned: false,
        };
        assert!(guarded.seek(SeekFrom::Start(0)).is_err());
        assert!(guarded.seek(SeekFrom::Start(4)).is_err());
        assert!(guarded.read(&mut [0; 4]).is_err());
    }

    #[test]
    fn guard_probes_preserve_near_eof_and_failed_read_cursors() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"abcd").unwrap();
        let records = EndRecords {
            end: 100,
            end64: None,
            directory: 0,
            count: 1,
        };
        let mut guarded = DirectoryReader {
            input: file.reopen().unwrap(),
            records,
            poisoned: false,
        };
        assert_eq!(guarded.seek(SeekFrom::End(-3)).unwrap(), 1);
        let mut tail = [0; 3];
        guarded.read_exact(&mut tail).unwrap();
        assert_eq!(&tail, b"bcd");
        assert_eq!(guarded.seek(SeekFrom::End(0)).unwrap(), 4);
        assert_eq!(guarded.read(&mut tail).unwrap(), 0);
        let write_only = std::fs::OpenOptions::new()
            .write(true)
            .open(file.path())
            .unwrap();
        let mut failing = DirectoryReader {
            input: write_only,
            records,
            poisoned: false,
        };
        assert!(failing.seek(SeekFrom::Start(2)).is_err());
        assert_eq!(failing.input.stream_position().unwrap(), 2);
        assert!(failing.poisoned);
    }

    #[test]
    fn excessive_zip64_extension_is_rejected_before_allocation() {
        for extension in [65_536usize, 65_537] {
            let original = zip64(1, 1);
            let mut bytes = std::fs::read(original.path()).unwrap();
            // Keep the record and locator boundaries consistent. Without the cap,
            // both fixtures must pass all structural preflight checks.
            bytes[50..58].copy_from_slice(&(44u64 + extension as u64).to_le_bytes());
            bytes.splice(102..102, std::iter::repeat_n(0, extension));
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(&bytes).unwrap();
            let result = check(&mut file.reopen().unwrap(), 1);
            if extension == 65_536 {
                assert!(result.is_ok());
            } else {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("extension exceeds 64 KiB"));
            }
        }
    }

    #[test]
    fn parser_cannot_fall_back_to_an_unchecked_earlier_directory() {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in ["a", "b"] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(b"data").unwrap();
        }
        let mut bytes = writer.finish().unwrap().into_inner();
        let previous_end = bytes.len() - 22;
        let old_directory = u32_at(&bytes, previous_end + 16) as usize;
        let mut header = bytes[old_directory..old_directory + 46].to_vec();
        header[28..30].copy_from_slice(&1u16.to_le_bytes());
        header[30..32].copy_from_slice(&2u16.to_le_bytes());
        header[32..34].fill(0);
        let directory = bytes.len() as u32;
        bytes.extend(header);
        bytes.extend(b"c\x01\x00"); // Truncated ZIP64 extra-field header.
        let mut end = [0; 22];
        end[..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        end[8..10].copy_from_slice(&1u16.to_le_bytes());
        end[10..12].copy_from_slice(&1u16.to_le_bytes());
        end[12..16].copy_from_slice(&49u32.to_le_bytes());
        end[16..20].copy_from_slice(&directory.to_le_bytes());
        bytes.extend(end);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        check(&mut file.reopen().unwrap(), 1).unwrap();
        // Demonstrate the dependency fallback safely, without a large allocation.
        assert_eq!(
            zip::ZipArchive::new(file.reopen().unwrap()).unwrap().len(),
            2
        );
        assert!(open(file.reopen().unwrap(), 1).is_err());
    }

    fn zip64(declared: u64, actual: usize) -> tempfile::NamedTempFile {
        let mut data = Vec::new();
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
        end[8..12].fill(0xff);
        end[12..20].fill(0xff);
        data.extend(end);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&data).unwrap();
        file
    }

    #[test]
    fn zip64_inflated_declared_count_rejects_before_parser_allocation() {
        let file = zip64(u64::MAX, 1);
        let error = check(&mut file.reopen().unwrap(), 100_000).unwrap_err();
        assert!(error.to_string().contains("declared entry limit"));
    }

    #[test]
    fn zip64_excess_actual_count_rejects_before_parser_allocation() {
        let file = zip64(1, 2);
        let error = check(&mut file.reopen().unwrap(), 1).unwrap_err();
        assert!(error.to_string().contains("actual entry limit"));
    }

    #[test]
    fn zip64_bounded_directory_is_accepted_by_preflight() {
        let file = zip64(1, 1);
        check(&mut file.reopen().unwrap(), 1).unwrap();
    }

    #[test]
    fn zip64_optional_locator_with_classic_counts_is_supported() {
        let mut file = zip64(1, 1);
        file.seek(SeekFrom::End(-14)).unwrap();
        file.write_all(&1u16.to_le_bytes()).unwrap();
        file.write_all(&1u16.to_le_bytes()).unwrap();
        file.write_all(&46u32.to_le_bytes()).unwrap();
        file.write_all(&0u32.to_le_bytes()).unwrap();
        check(&mut file.reopen().unwrap(), 1).unwrap();
    }
}
