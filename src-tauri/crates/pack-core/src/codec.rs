//! Blob codec, pack writer/reader, and manifest encoding.
//!
//! A pack is the plain concatenation of encoded blobs; its id is the SHA-256 of its bytes. A
//! blob is either zstd (level 19) or `raw`, chosen per blob: `raw` when the zstd output is at
//! least 95 % of the raw size. Blobs are identified by the SHA-256 of their uncompressed
//! content, which is what every read verifies.

use std::io::{Read, Write};

use crate::error::{PackError, PackResult};
use crate::hash::{require_sha256_hex, sha256_hex, verify_bytes, Sha256Stream};
use crate::limits::{
    MAX_MANIFEST_JSON_BYTES, PACK_TARGET_BYTES, RAW_THRESHOLD_PERCENT, ZSTD_LEVEL, ZSTD_WINDOW_LOG,
    ZSTD_WINDOW_LOG_MAX,
};
use crate::model::{BlobRef, Codec, Manifest, ValidatedManifest, EMPTY_SHA256};
use crate::plan::FetchRange;

fn codec_error(error: impl std::fmt::Display) -> PackError {
    PackError::Codec(error.to_string())
}

/// One blob ready to be placed in a pack. Encoding is independent of placement, so callers
/// may encode in parallel and append sequentially.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedBlob {
    /// SHA-256 of the uncompressed content.
    pub sha256: String,
    /// Uncompressed size.
    pub size: u64,
    pub codec: Codec,
    /// Bytes as stored in the pack.
    pub data: Vec<u8>,
}

impl EncodedBlob {
    /// Hashes and encodes `raw` with the codec rule.
    pub fn encode(raw: &[u8]) -> PackResult<Self> {
        let (codec, data) = encode_blob_bytes(raw)?;
        Ok(Self {
            sha256: sha256_hex(raw),
            size: raw.len() as u64,
            codec,
            data,
        })
    }

    /// [`encode`](Self::encode) taking ownership: a blob stored `raw` keeps `raw` itself
    /// instead of a copy, and the zstd output never holds more than the raw-rule limit.
    pub fn encode_owned(raw: Vec<u8>) -> PackResult<Self> {
        let sha256 = sha256_hex(&raw);
        let size = raw.len() as u64;
        match compress_within_limit(&raw)? {
            Some(data) => Ok(Self {
                sha256,
                size,
                codec: Codec::Zstd,
                data,
            }),
            None => Ok(Self {
                sha256,
                size,
                codec: Codec::Raw,
                data: raw,
            }),
        }
    }

    /// A blob stored `raw` (the codec rule already decided against zstd).
    pub fn raw(raw: Vec<u8>) -> Self {
        Self {
            sha256: sha256_hex(&raw),
            size: raw.len() as u64,
            codec: Codec::Raw,
            data: raw,
        }
    }
}

/// The largest zstd output the codec rule accepts for `raw_len` input bytes: zstd is used
/// only when `compressed * 100 < raw_len * RAW_THRESHOLD_PERCENT`.
fn zstd_limit(raw_len: u64) -> u64 {
    let limit = (u128::from(raw_len) * u128::from(RAW_THRESHOLD_PERCENT)).saturating_sub(1) / 100;
    u64::try_from(limit).unwrap_or(u64::MAX)
}

fn compression_context() -> PackResult<zstd::zstd_safe::CCtx<'static>> {
    use zstd::zstd_safe::{CCtx, CParameter};
    let mut context = CCtx::try_create()
        .ok_or_else(|| PackError::Codec("cannot allocate a zstd context".to_owned()))?;
    for parameter in [
        CParameter::CompressionLevel(ZSTD_LEVEL),
        CParameter::WindowLog(ZSTD_WINDOW_LOG),
    ] {
        context
            .set_parameter(parameter)
            .map_err(|code| codec_error(zstd::zstd_safe::get_error_name(code)))?;
    }
    Ok(context)
}

/// zstd output of `raw` if the codec rule picks zstd, written into a buffer of exactly the
/// rule's limit (so nothing larger is ever allocated), or `None` for `raw`.
fn compress_within_limit(raw: &[u8]) -> PackResult<Option<Vec<u8>>> {
    use zstd::zstd_safe::zstd_sys::ZSTD_ErrorCode;
    let limit = usize::try_from(zstd_limit(raw.len() as u64)).unwrap_or(usize::MAX);
    if limit == 0 {
        return Ok(None);
    }
    let mut context = compression_context()?;
    let mut out = Vec::with_capacity(limit);
    let too_small = 0usize.wrapping_sub(ZSTD_ErrorCode::ZSTD_error_dstSize_tooSmall as usize);
    match context.compress2(&mut out, raw) {
        Ok(_) => {
            out.shrink_to_fit();
            Ok(Some(out))
        }
        Err(code) if code == too_small => Ok(None),
        Err(code) => Err(codec_error(zstd::zstd_safe::get_error_name(code))),
    }
}

/// The result of [`encode_blob_stream`].
#[derive(Debug)]
pub enum StreamEncoded {
    /// The codec rule picked zstd; the blob is complete.
    Encoded(EncodedBlob),
    /// The zstd output reached the raw-rule limit: store the content `raw` (the caller
    /// reads it again; nothing of it was kept).
    Raw,
}

/// A `Vec` writer that refuses to grow past `limit` bytes.
struct LimitedVec {
    data: Vec<u8>,
    limit: usize,
}

impl Write for LimitedVec {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.data.len().saturating_add(bytes.len()) > self.limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                OVER_LIMIT,
            ));
        }
        self.data.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const OVER_LIMIT: &str = "zstd output reached the raw limit";

fn over_limit(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WriteZero && error.to_string() == OVER_LIMIT
}

/// Encodes a blob of `size` bytes read from `reader` in 1 MiB chunks, with the same codec
/// rule, level and window as [`EncodedBlob::encode`], without ever holding the raw content:
/// memory is the zstd context plus at most the raw-rule limit of output. Used by the
/// publisher for large files. A reader yielding other than `size` bytes is a
/// [`PackError::SizeMismatch`] (the file changed).
pub fn encode_blob_stream<R: Read>(mut reader: R, size: u64) -> PackResult<StreamEncoded> {
    let limit = usize::try_from(zstd_limit(size)).unwrap_or(usize::MAX);
    let mut encoder = zstd::stream::write::Encoder::new(
        LimitedVec {
            data: Vec::new(),
            limit,
        },
        ZSTD_LEVEL,
    )
    .map_err(codec_error)?;
    encoder.include_contentsize(true).map_err(codec_error)?;
    encoder
        .set_pledged_src_size(Some(size))
        .map_err(codec_error)?;
    encoder.window_log(ZSTD_WINDOW_LOG).map_err(codec_error)?;
    let mut hasher = Sha256Stream::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut total = 0u64;
    let mut raw = limit == 0;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(codec_error(error)),
        };
        total += read as u64;
        if total > size {
            break;
        }
        hasher.update(&buffer[..read]);
        if !raw {
            match encoder.write_all(&buffer[..read]) {
                Ok(()) => {}
                Err(error) if over_limit(&error) => raw = true,
                Err(error) => return Err(codec_error(error)),
            }
        }
    }
    if total != size {
        return Err(PackError::SizeMismatch {
            expected: size,
            actual: total,
        });
    }
    if raw {
        return Ok(StreamEncoded::Raw);
    }
    let data = match encoder.finish() {
        Ok(out) => out.data,
        Err(error) if over_limit(&error) => return Ok(StreamEncoded::Raw),
        Err(error) => return Err(codec_error(error)),
    };
    Ok(StreamEncoded::Encoded(EncodedBlob {
        sha256: hasher.finish().1,
        size,
        codec: Codec::Zstd,
        data,
    }))
}

/// zstd level 19 with the window pinned to 2^[`ZSTD_WINDOW_LOG`], so every frame decodes
/// under the readers' 2^[`ZSTD_WINDOW_LOG_MAX`] cap. zstd still shrinks the window for small
/// inputs (the content size is known), so the bytes equal plain level-19 output.
fn compress(raw: &[u8]) -> PackResult<Vec<u8>> {
    let mut compressor = zstd::bulk::Compressor::new(ZSTD_LEVEL).map_err(codec_error)?;
    compressor
        .set_parameter(zstd::zstd_safe::CParameter::WindowLog(ZSTD_WINDOW_LOG))
        .map_err(codec_error)?;
    compressor.compress(raw).map_err(codec_error)
}

/// Applies the codec rule: zstd level 19, unless the result is ≥ 95 % of the raw size.
pub fn encode_blob_bytes(raw: &[u8]) -> PackResult<(Codec, Vec<u8>)> {
    match compress_within_limit(raw)? {
        Some(compressed) => Ok((Codec::Zstd, compressed)),
        None => Ok((Codec::Raw, raw.to_vec())),
    }
}

/// A finished pack: write `bytes` to `packs/<id>.pack`. `blobs` lists where each appended
/// blob ended up, in append order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SealedPack {
    pub id: String,
    pub bytes: Vec<u8>,
    pub blobs: Vec<PlacedBlob>,
}

/// An appended blob and its final location.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlacedBlob {
    pub sha256: String,
    pub size: u64,
    pub blob: BlobRef,
}

impl PlacedBlob {
    /// Placement of empty content: no pack bytes, [`BlobRef::empty`].
    pub fn empty() -> Self {
        Self {
            sha256: EMPTY_SHA256.to_owned(),
            size: 0,
            blob: BlobRef::empty(),
        }
    }
}

struct PendingBlob {
    sha256: String,
    size: u64,
    offset: u64,
    length: u64,
    codec: Codec,
}

/// Appends encoded blobs into packs of about [`PACK_TARGET_BYTES`].
///
/// Rolling rule: a blob that would push a non-empty pack past the target starts a new pack,
/// and a pack is sealed as soon as it reaches the target. A single blob larger than the target
/// gets a pack of its own. The writer does not deduplicate; callers skip hashes they already
/// have.
///
/// Empty content (`size == 0`) is never stored: appending it is a no-op that seals nothing
/// and is not listed in any [`SealedPack::blobs`]. Size-0 files use [`BlobRef::empty`] (see
/// [`PlacedBlob::empty`]), so a pack never holds only empty blobs and no 0-byte pack exists.
pub struct PackWriter {
    target: u64,
    current: Vec<u8>,
    pending: Vec<PendingBlob>,
}

impl Default for PackWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl PackWriter {
    pub fn new() -> Self {
        Self::with_target_size(PACK_TARGET_BYTES)
    }

    /// Custom roll size (tests use small targets).
    pub fn with_target_size(target: u64) -> Self {
        Self {
            target: target.max(1),
            current: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// Encodes and appends `raw`; returns any packs sealed by this call (zero, one or two).
    pub fn append(&mut self, raw: &[u8]) -> PackResult<Vec<SealedPack>> {
        Ok(self.append_encoded(EncodedBlob::encode(raw)?))
    }

    /// Appends an already-encoded blob; returns any packs sealed by this call. Empty content
    /// (`size == 0`) is skipped; see the type docs.
    pub fn append_encoded(&mut self, blob: EncodedBlob) -> Vec<SealedPack> {
        let mut sealed = Vec::new();
        if blob.size == 0 {
            return sealed;
        }
        let length = blob.data.len() as u64;
        if !self.pending.is_empty() && self.current.len() as u64 + length > self.target {
            sealed.extend(self.seal());
        }
        self.pending.push(PendingBlob {
            sha256: blob.sha256,
            size: blob.size,
            offset: self.current.len() as u64,
            length,
            codec: blob.codec,
        });
        self.current.extend_from_slice(&blob.data);
        if self.current.len() as u64 >= self.target {
            sealed.extend(self.seal());
        }
        sealed
    }

    /// Bytes in the open (unsealed) pack.
    pub fn pending_bytes(&self) -> u64 {
        self.current.len() as u64
    }

    /// Seals the open pack, if it holds any blob.
    pub fn finish(mut self) -> Option<SealedPack> {
        self.seal()
    }

    fn seal(&mut self) -> Option<SealedPack> {
        if self.pending.is_empty() {
            return None;
        }
        let bytes = std::mem::take(&mut self.current);
        let id = sha256_hex(&bytes);
        let blobs = std::mem::take(&mut self.pending)
            .into_iter()
            .map(|pending| PlacedBlob {
                sha256: pending.sha256,
                size: pending.size,
                blob: BlobRef {
                    pack: id.clone(),
                    offset: pending.offset,
                    length: pending.length,
                    codec: pending.codec,
                },
            })
            .collect();
        Some(SealedPack { id, bytes, blobs })
    }
}

/// Decodes one blob out of fetched range bytes and verifies size and SHA-256.
///
/// `range` holds the pack bytes starting at pack offset `range_start`; `blob` must lie inside
/// it. Decompression is bounded by `size`, so a hostile blob cannot expand without limit.
pub fn read_blob(
    range: &[u8],
    range_start: u64,
    blob: &BlobRef,
    size: u64,
    sha256: &str,
) -> PackResult<Vec<u8>> {
    require_sha256_hex(sha256, "expected sha256")?;
    let stored = slice_blob(range, range_start, blob)?;
    let content = match blob.codec {
        Codec::Raw => stored.to_vec(),
        Codec::Zstd => decompress_bounded(stored, size)?,
    };
    verify_bytes(&content, size, sha256)?;
    Ok(content)
}

fn slice_blob<'a>(range: &'a [u8], range_start: u64, blob: &BlobRef) -> PackResult<&'a [u8]> {
    let out_of_range = || {
        PackError::OutOfRange(format!(
            "blob {}+{} not inside range {}+{}",
            blob.offset,
            blob.length,
            range_start,
            range.len()
        ))
    };
    let start = blob
        .offset
        .checked_sub(range_start)
        .ok_or_else(out_of_range)?;
    let end = start.checked_add(blob.length).ok_or_else(out_of_range)?;
    if end > range.len() as u64 {
        return Err(out_of_range());
    }
    Ok(&range[start as usize..end as usize])
}

/// Decompresses a zstd frame, failing if the output would exceed `limit` bytes or the frame
/// needs a window above 2^[`ZSTD_WINDOW_LOG_MAX`].
fn decompress_bounded(stored: &[u8], limit: u64) -> PackResult<Vec<u8>> {
    let mut decoder = zstd::stream::read::Decoder::with_buffer(stored).map_err(codec_error)?;
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(codec_error)?;
    let mut out = Vec::new();
    decoder
        .take(limit.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(codec_error)?;
    if out.len() as u64 > limit {
        return Err(PackError::SizeMismatch {
            expected: limit,
            actual: out.len() as u64,
        });
    }
    Ok(out)
}

/// One verified file content produced by [`PackReader`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedBlob<'p> {
    pub sha256: &'p str,
    /// Install paths that receive this content.
    pub paths: &'p [String],
    pub content: Vec<u8>,
}

/// Reads every blob of one merged [`FetchRange`] from the bytes fetched for it.
pub struct PackReader<'a> {
    range_start: u64,
    bytes: &'a [u8],
}

impl<'a> PackReader<'a> {
    /// `bytes` are pack bytes starting at pack offset `range_start`.
    pub fn new(range_start: u64, bytes: &'a [u8]) -> Self {
        Self { range_start, bytes }
    }

    /// Checks that `bytes` are exactly the planned range, then yields each blob decoded and
    /// verified. Iteration stops at the first error; the caller must discard the whole range.
    pub fn read_range<'p>(
        &self,
        range: &'p FetchRange,
    ) -> PackResult<impl Iterator<Item = PackResult<VerifiedBlob<'p>>> + 'p>
    where
        'a: 'p,
    {
        if range.start != self.range_start || range.len() != self.bytes.len() as u64 {
            return Err(PackError::OutOfRange(format!(
                "got {} bytes at {}, planned {}..{}",
                self.bytes.len(),
                self.range_start,
                range.start,
                range.end
            )));
        }
        let bytes = self.bytes;
        let start = self.range_start;
        Ok(range.blobs.iter().map(move |fetch| {
            let content = read_blob(bytes, start, &fetch.blob, fetch.size, &fetch.sha256)?;
            Ok(VerifiedBlob {
                sha256: &fetch.sha256,
                paths: &fetch.paths,
                content,
            })
        }))
    }
}

/// Encodes a manifest for `manifests/<release>.json.zst`: compact JSON, zstd level 19.
/// Returns `(bytes, sha256 of bytes)`; the hash goes into the channel's `manifest_sha256`.
pub fn encode_manifest(manifest: &Manifest) -> PackResult<(Vec<u8>, String)> {
    manifest.validate()?;
    let json = serde_json::to_vec(manifest)?;
    if json.len() as u64 > MAX_MANIFEST_JSON_BYTES {
        return Err(PackError::Limit("manifest JSON too large".to_owned()));
    }
    let bytes = compress(&json)?;
    let sha256 = sha256_hex(&bytes);
    Ok((bytes, sha256))
}

/// Verifies the `.json.zst` bytes against the channel's `manifest_sha256` before touching
/// them, decompresses within [`MAX_MANIFEST_JSON_BYTES`], parses and fully validates.
pub fn decode_manifest(bytes: &[u8], expected_sha256: &str) -> PackResult<ValidatedManifest> {
    let actual = sha256_hex(bytes);
    if actual != expected_sha256 {
        return Err(PackError::HashMismatch {
            expected: expected_sha256.to_owned(),
            actual,
        });
    }
    let json = decompress_bounded(bytes, MAX_MANIFEST_JSON_BYTES).map_err(|error| match error {
        PackError::SizeMismatch { .. } => PackError::Limit(format!(
            "manifest JSON larger than {MAX_MANIFEST_JSON_BYTES} bytes"
        )),
        other => other,
    })?;
    let manifest: Manifest = serde_json::from_slice(&json)?;
    ValidatedManifest::new(manifest)
}

/// Copies `reader` to `writer` while hashing; returns `(size, sha256)`. Convenience for
/// callers that stream files into staging.
pub fn copy_hashed<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
) -> std::io::Result<(u64, String)> {
    let mut hasher = Sha256Stream::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        writer.write_all(&buffer[..read])?;
    }
    writer.flush()?;
    Ok(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileEntry, Mode, PackRef};

    fn compressible(n: usize) -> Vec<u8> {
        b"zombies ".iter().copied().cycle().take(n).collect()
    }

    /// Deterministic incompressible bytes (xorshift).
    fn noise(n: usize, seed: u64) -> Vec<u8> {
        let mut state = seed | 1;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    /// Decodes with the launcher's settings (`sync::fetch::blob_decoder`: a streaming decoder
    /// capped at 2^`window_log_max`).
    fn capped_decode(stored: &[u8], window_log_max: u32) -> std::io::Result<Vec<u8>> {
        let mut decoder = zstd::stream::read::Decoder::new(stored)?;
        decoder.window_log_max(window_log_max)?;
        let mut out = Vec::new();
        decoder.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn published_frames_fit_the_readers_window_cap() {
        const { assert!(ZSTD_WINDOW_LOG <= ZSTD_WINDOW_LOG_MAX) };
        // 9 MiB of compressible but non-periodic text: larger than a 2^23 window, so a frame
        // compressed without the pinned window would declare a 2^24 window.
        let mut raw = Vec::with_capacity(9 << 20);
        let mut state = 7_u64;
        while raw.len() < 9 << 20 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            raw.extend_from_slice(format!("zombie {} ", state % 64).as_bytes());
        }
        let (codec, stored) = encode_blob_bytes(&raw).unwrap();
        assert_eq!(codec, Codec::Zstd);
        // The launcher's capped decoder reads it, and so does one capped at the publisher's own
        // window (the stronger guarantee).
        assert_eq!(capped_decode(&stored, ZSTD_WINDOW_LOG_MAX).unwrap(), raw);
        assert_eq!(capped_decode(&stored, ZSTD_WINDOW_LOG).unwrap(), raw);
        assert_eq!(decompress_bounded(&stored, raw.len() as u64).unwrap(), raw);

        // The check is sensitive: the same input with a 2^24 window is refused by a decoder
        // capped at 2^23, and a frame above the readers' cap is refused by pack-core's reader.
        let wide = |log: u32| {
            let mut compressor = zstd::bulk::Compressor::new(1).unwrap();
            compressor
                .set_parameter(zstd::zstd_safe::CParameter::WindowLog(log))
                .unwrap();
            compressor.compress(&raw).unwrap()
        };
        assert!(capped_decode(&wide(24), ZSTD_WINDOW_LOG).is_err());
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
        encoder.include_contentsize(false).unwrap();
        encoder.window_log(ZSTD_WINDOW_LOG_MAX + 1).unwrap();
        encoder.write_all(&raw).unwrap();
        let oversized = encoder.finish().unwrap();
        assert!(decompress_bounded(&oversized, raw.len() as u64).is_err());
    }

    #[test]
    fn the_raw_limit_matches_the_95_percent_rule() {
        for raw_len in [0_u64, 1, 19, 20, 21, 100, 1000, 12_345] {
            let limit = zstd_limit(raw_len);
            // `limit` is accepted, `limit + 1` is not.
            assert!(raw_len == 0 || limit * 100 < raw_len * RAW_THRESHOLD_PERCENT);
            assert!((limit + 1) * 100 >= raw_len * RAW_THRESHOLD_PERCENT);
        }
    }

    #[test]
    fn owned_and_streamed_encoding_follow_the_codec_rule() {
        let text = compressible(300_000);
        let random = noise(300_000, 9);
        for raw in [&text, &random] {
            let borrowed = EncodedBlob::encode(raw).unwrap();
            let owned = EncodedBlob::encode_owned(raw.clone()).unwrap();
            assert_eq!(owned, borrowed);
            assert_eq!(
                owned.data.capacity(),
                owned.data.len(),
                "no oversized buffer kept"
            );
        }
        // Streamed: compressible content is complete and decodes under the readers' cap.
        let streamed = match encode_blob_stream(&text[..], text.len() as u64).unwrap() {
            StreamEncoded::Encoded(blob) => blob,
            StreamEncoded::Raw => panic!("text compresses"),
        };
        assert_eq!(streamed.codec, Codec::Zstd);
        assert_eq!(streamed.sha256, sha256_hex(&text));
        assert_eq!(streamed.size, text.len() as u64);
        assert!(streamed.data.len() < text.len() / 10);
        assert_eq!(
            capped_decode(&streamed.data, ZSTD_WINDOW_LOG_MAX).unwrap(),
            text
        );
        assert_eq!(
            read_blob(
                &streamed.data,
                0,
                &BlobRef {
                    pack: "p".into(),
                    offset: 0,
                    length: streamed.data.len() as u64,
                    codec: Codec::Zstd,
                },
                streamed.size,
                &streamed.sha256,
            )
            .unwrap(),
            text
        );
        // Incompressible content stops at the raw limit and is reported as raw.
        assert!(matches!(
            encode_blob_stream(&random[..], random.len() as u64).unwrap(),
            StreamEncoded::Raw
        ));
        assert!(matches!(
            encode_blob_stream(&b"x"[..], 1).unwrap(),
            StreamEncoded::Raw
        ));
        // A reader that yields other than the expected size (the file changed) fails.
        for size in [text.len() as u64 - 1, text.len() as u64 + 1] {
            assert!(matches!(
                encode_blob_stream(&text[..], size),
                Err(PackError::SizeMismatch { .. })
            ));
        }
    }

    #[test]
    fn codec_rule_picks_zstd_or_raw() {
        let (codec, data) = encode_blob_bytes(&compressible(10_000)).unwrap();
        assert_eq!(codec, Codec::Zstd);
        assert!(data.len() < 1000);
        let random = noise(10_000, 3);
        assert_eq!(encode_blob_bytes(&random).unwrap(), (Codec::Raw, random));
        assert_eq!(encode_blob_bytes(b"").unwrap(), (Codec::Raw, Vec::new()));
        assert_eq!(encode_blob_bytes(b"x").unwrap().0, Codec::Raw);
    }

    #[test]
    fn writer_rolls_at_target_and_reader_round_trips() {
        let contents = [
            compressible(5000),
            noise(400, 1),
            noise(700, 2),
            noise(300, 4),
            b"".to_vec(),
            noise(2000, 5),
        ];
        let mut writer = PackWriter::with_target_size(1000);
        let mut packs = Vec::new();
        for content in &contents {
            packs.extend(writer.append(content).unwrap());
        }
        packs.extend(writer.finish());
        assert!(
            packs.len() >= 3,
            "expected rolling, got {} packs",
            packs.len()
        );

        for pack in &packs {
            assert_eq!(pack.id, sha256_hex(&pack.bytes));
            for placed in &pack.blobs {
                assert_eq!(placed.blob.pack, pack.id);
            }
        }
        // Sizes: [zstd(5000) ~small + 400 + ...] — every sealed pack but the last reaches the
        // target unless the next blob would have overflowed it; none exceeds it except a
        // single oversized blob.
        for pack in &packs {
            assert!(
                pack.bytes.len() <= 1000 || pack.blobs.len() == 1,
                "{}",
                pack.bytes.len()
            );
        }
        let placed: Vec<&PlacedBlob> = packs.iter().flat_map(|pack| &pack.blobs).collect();
        // The empty content is not stored in any pack.
        let stored: Vec<&Vec<u8>> = contents.iter().filter(|c| !c.is_empty()).collect();
        assert_eq!(placed.len(), stored.len());
        for (content, placed) in stored.into_iter().zip(placed) {
            let pack = packs
                .iter()
                .find(|pack| pack.id == placed.blob.pack)
                .unwrap();
            let decoded =
                read_blob(&pack.bytes, 0, &placed.blob, placed.size, &placed.sha256).unwrap();
            assert_eq!(&decoded, content);
            assert_eq!(placed.sha256, sha256_hex(content));
        }
        // The 2000-byte random blob is alone in its own pack.
        let big = packs.iter().find(|pack| pack.bytes.len() == 2000).unwrap();
        assert_eq!(big.blobs.len(), 1);
    }

    #[test]
    fn empty_blobs_are_never_stored_in_packs() {
        let mut writer = PackWriter::with_target_size(1000);
        for _ in 0..3 {
            assert!(writer.append(b"").unwrap().is_empty());
        }
        assert_eq!(writer.pending_bytes(), 0);
        assert!(
            writer.finish().is_none(),
            "a pack of only empty blobs was sealed"
        );

        // Empty content between real blobs leaves no trace in the pack.
        let mut writer = PackWriter::new();
        writer.append(b"one").unwrap();
        writer.append(b"").unwrap();
        writer.append(b"two").unwrap();
        let pack = writer.finish().unwrap();
        assert_eq!(pack.bytes, b"onetwo");
        assert_eq!(pack.blobs.len(), 2);
        assert!(pack.blobs.iter().all(|placed| placed.size > 0));

        let empty = PlacedBlob::empty();
        assert_eq!(empty.sha256, sha256_hex(b""));
        assert_eq!(empty.blob, BlobRef::empty());
    }

    #[test]
    fn default_target_is_32_mib() {
        let mut writer = PackWriter::new();
        let chunk = noise(8 * 1024 * 1024, 9);
        for _ in 0..3 {
            assert!(writer.append_encoded(raw_encoded(&chunk)).is_empty());
        }
        let sealed = writer.append_encoded(raw_encoded(&chunk));
        assert_eq!(sealed.len(), 1);
        assert_eq!(sealed[0].bytes.len(), 32 * 1024 * 1024);
        assert_eq!(writer.pending_bytes(), 0);
        assert!(writer.finish().is_none());
    }

    fn raw_encoded(raw: &[u8]) -> EncodedBlob {
        EncodedBlob {
            sha256: sha256_hex(raw),
            size: raw.len() as u64,
            codec: Codec::Raw,
            data: raw.to_vec(),
        }
    }

    #[test]
    fn read_blob_rejects_wrong_hash_size_and_corruption() {
        let content = compressible(4000);
        let mut writer = PackWriter::new();
        writer.append(b"prefix").unwrap();
        writer.append(&content).unwrap();
        let pack = writer.finish().unwrap();
        let placed = &pack.blobs[1];
        assert_eq!(placed.blob.codec, Codec::Zstd);

        let ok = read_blob(&pack.bytes, 0, &placed.blob, 4000, &placed.sha256).unwrap();
        assert_eq!(ok, content);
        assert!(matches!(
            read_blob(&pack.bytes, 0, &placed.blob, 4000, &sha256_hex(b"other")),
            Err(PackError::HashMismatch { .. })
        ));
        // Claimed size too small: bounded decompression refuses to inflate past it.
        assert!(matches!(
            read_blob(&pack.bytes, 0, &placed.blob, 100, &placed.sha256),
            Err(PackError::SizeMismatch { .. })
        ));
        assert!(matches!(
            read_blob(&pack.bytes, 0, &placed.blob, 5000, &placed.sha256),
            Err(PackError::SizeMismatch { .. })
        ));
        // Corrupted stored bytes never yield content.
        let mut corrupt = pack.bytes.clone();
        let middle = (placed.blob.offset + placed.blob.length / 2) as usize;
        corrupt[middle] ^= 0xff;
        assert!(read_blob(&corrupt, 0, &placed.blob, 4000, &placed.sha256).is_err());
        // Raw blob with one flipped byte.
        let raw = &pack.blobs[0];
        let mut corrupt = pack.bytes.clone();
        corrupt[0] ^= 1;
        assert!(matches!(
            read_blob(&corrupt, 0, &raw.blob, raw.size, &raw.sha256),
            Err(PackError::HashMismatch { .. })
        ));
        assert!(read_blob(&pack.bytes, 0, &raw.blob, raw.size, "XYZ").is_err());
    }

    #[test]
    fn read_blob_checks_range_bounds() {
        let blob = BlobRef {
            pack: sha256_hex(b"p"),
            offset: 100,
            length: 10,
            codec: Codec::Raw,
        };
        let sha = sha256_hex(&[7u8; 10]);
        let range = [7u8; 10];
        read_blob(&range, 100, &blob, 10, &sha).unwrap();
        for (bytes, start) in [(&range[..], 101u64), (&range[..9], 100), (&range[..], 0)] {
            assert!(matches!(
                read_blob(bytes, start, &blob, 10, &sha),
                Err(PackError::OutOfRange(_))
            ));
        }
        let overflow = BlobRef {
            offset: u64::MAX,
            ..blob
        };
        assert!(matches!(
            read_blob(&range, 1, &overflow, 10, &sha),
            Err(PackError::OutOfRange(_))
        ));
    }

    fn manifest_for(pack: &SealedPack, paths: &[&str]) -> Manifest {
        Manifest {
            format: 1,
            release: "r1".to_owned(),
            files: pack
                .blobs
                .iter()
                .zip(paths)
                .map(|(placed, path)| FileEntry {
                    path: format!("mods/13thPandemic/{path}"),
                    size: placed.size,
                    sha256: placed.sha256.clone(),
                    mode: Mode::Managed,
                    blob: placed.blob.clone(),
                })
                .collect(),
            packs: vec![PackRef {
                id: pack.id.clone(),
                size: pack.bytes.len() as u64,
            }],
        }
    }

    #[test]
    fn manifest_round_trip_and_hash_gate() {
        let mut writer = PackWriter::new();
        writer.append(b"one").unwrap();
        writer.append(&compressible(3000)).unwrap();
        let pack = writer.finish().unwrap();
        let manifest = manifest_for(&pack, &["a", "b/c"]);
        let (bytes, sha) = encode_manifest(&manifest).unwrap();
        assert_eq!(sha, sha256_hex(&bytes));
        assert_eq!(decode_manifest(&bytes, &sha).unwrap().manifest(), &manifest);

        assert!(matches!(
            decode_manifest(&bytes, &sha256_hex(b"other")),
            Err(PackError::HashMismatch { .. })
        ));
        let mut tampered = bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(matches!(
            decode_manifest(&tampered, &sha),
            Err(PackError::HashMismatch { .. })
        ));
        // Correct hash over bytes that are not a valid manifest is still refused.
        let garbage = zstd::bulk::compress(b"{\"format\":1}", 3).unwrap();
        assert!(decode_manifest(&garbage, &sha256_hex(&garbage)).is_err());
        let not_zstd = b"plain".to_vec();
        assert!(matches!(
            decode_manifest(&not_zstd, &sha256_hex(&not_zstd)),
            Err(PackError::Codec(_))
        ));
        // Validation runs on decode: an attack path signed into a manifest is refused.
        let mut evil = manifest.clone();
        evil.files[0].path = "mods/13thPandemic/../../evil.dll".to_owned();
        let json = serde_json::to_vec(&evil).unwrap();
        let evil_bytes = zstd::bulk::compress(&json, 3).unwrap();
        assert!(matches!(
            decode_manifest(&evil_bytes, &sha256_hex(&evil_bytes)),
            Err(PackError::Path { .. })
        ));
        assert!(encode_manifest(&evil).is_err());
    }

    #[test]
    fn manifest_decompression_is_bounded() {
        // A zstd bomb larger than the JSON limit (zeros compress ~ 30000:1).
        let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
        let zeros = vec![0u8; 1024 * 1024];
        for _ in 0..=(MAX_MANIFEST_JSON_BYTES / zeros.len() as u64) {
            encoder.write_all(&zeros).unwrap();
        }
        let bomb = encoder.finish().unwrap();
        assert!(matches!(
            decode_manifest(&bomb, &sha256_hex(&bomb)),
            Err(PackError::Limit(_))
        ));
    }

    #[test]
    fn copy_hashed_streams() {
        let mut out = Vec::new();
        let (size, sha) = copy_hashed(&b"abc"[..], &mut out).unwrap();
        assert_eq!(
            (size, sha.as_str(), out.as_slice()),
            (3, sha256_hex(b"abc").as_str(), &b"abc"[..])
        );
    }
}
