//! Streaming SHA-256 with lowercase-hex output (the only hash encoding in the release format).

use std::io::{self, Read, Write};

use sha2::{Digest, Sha256};

use crate::error::{PackError, PackResult};

/// Incremental SHA-256 that also counts bytes. Implements [`Write`] so it can sit behind
/// `io::copy`.
#[derive(Clone, Default)]
pub struct Sha256Stream {
    hasher: Sha256,
    len: u64,
}

impl Sha256Stream {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
        self.len += bytes.len() as u64;
    }

    /// Bytes hashed so far.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns `(size, lowercase hex SHA-256)`.
    pub fn finish(self) -> (u64, String) {
        (self.len, hex::encode(self.hasher.finalize()))
    }
}

impl Write for Sha256Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Lowercase hex SHA-256 of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Hashes a reader to its end; returns `(size, lowercase hex SHA-256)`.
pub fn hash_reader<R: Read>(mut reader: R) -> io::Result<(u64, String)> {
    let mut stream = Sha256Stream::new();
    io::copy(&mut reader, &mut stream)?;
    Ok(stream.finish())
}

/// True when `value` is exactly 64 lowercase hex digits.
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn require_sha256_hex(value: &str, what: &str) -> PackResult<()> {
    if is_sha256_hex(value) {
        Ok(())
    } else {
        Err(PackError::Invalid(format!(
            "{what} is not a lowercase hex SHA-256: {value:?}"
        )))
    }
}

/// Fails with [`PackError::SizeMismatch`] / [`PackError::HashMismatch`] unless `bytes` match.
pub fn verify_bytes(bytes: &[u8], size: u64, sha256: &str) -> PackResult<()> {
    if bytes.len() as u64 != size {
        return Err(PackError::SizeMismatch {
            expected: size,
            actual: bytes.len() as u64,
        });
    }
    let actual = sha256_hex(bytes);
    if actual != sha256 {
        return Err(PackError::HashMismatch {
            expected: sha256.to_owned(),
            actual,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn known_vectors() {
        assert_eq!(sha256_hex(b""), EMPTY);
        assert_eq!(sha256_hex(b"abc"), ABC);
    }

    #[test]
    fn streaming_matches_one_shot_and_counts_bytes() {
        let mut stream = Sha256Stream::new();
        stream.update(b"a");
        stream.write_all(b"bc").unwrap();
        assert_eq!(stream.len(), 3);
        assert_eq!(stream.finish(), (3, ABC.to_owned()));
        assert_eq!(hash_reader(&b"abc"[..]).unwrap(), (3, ABC.to_owned()));
    }

    #[test]
    fn hex_shape_is_strict() {
        assert!(is_sha256_hex(ABC));
        assert!(!is_sha256_hex(&ABC.to_uppercase()));
        assert!(!is_sha256_hex(&ABC[1..]));
        assert!(!is_sha256_hex(&format!("{}g", &ABC[1..])));
    }

    #[test]
    fn verify_bytes_reports_size_then_hash() {
        verify_bytes(b"abc", 3, ABC).unwrap();
        assert!(matches!(
            verify_bytes(b"abc", 4, ABC),
            Err(PackError::SizeMismatch { .. })
        ));
        assert!(matches!(
            verify_bytes(b"abd", 3, ABC),
            Err(PackError::HashMismatch { .. })
        ));
    }
}
