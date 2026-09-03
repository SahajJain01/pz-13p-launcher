//! Bound ZIP/ZIP64 allocation before ZipArchive constructs its name index.
use crate::error::{BackendError, BackendResult};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

fn invalid(message: impl std::fmt::Display) -> BackendError {
    BackendError::InvalidPath(format!("Launcher.xml directory: {message}"))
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

pub(crate) fn check(input: &mut File, limit: u64) -> BackendResult<()> {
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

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
