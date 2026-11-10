//! Hard limits applied while parsing untrusted release data (spec "Sync engine" step 1).

/// The only release format this crate reads and writes.
pub const FORMAT: u32 = 1;
/// The channel name used by the launcher and publisher.
pub const CHANNEL_NAME: &str = "stable";
/// Maximum number of files in one manifest.
pub const MAX_FILES: usize = 1_000_000;
/// Maximum decompressed manifest JSON size.
pub const MAX_MANIFEST_JSON_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum sum of all file sizes in one manifest.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024 * 1024;
/// Maximum channel JSON size (the channel is a handful of short fields).
pub const MAX_CHANNEL_JSON_BYTES: u64 = 64 * 1024;
/// Maximum length of one manifest path, in bytes.
pub const MAX_PATH_BYTES: usize = 1024;
/// Maximum length of one path component, in bytes (paths are ASCII, so this is the NTFS limit
/// of 255 UTF-16 units).
pub const MAX_COMPONENT_BYTES: usize = 255;
/// Maximum length of a release id, in bytes.
pub const MAX_RELEASE_ID_BYTES: usize = 128;
/// Target pack size: the pack writer seals a pack once it reaches this size.
pub const PACK_TARGET_BYTES: u64 = 32 * 1024 * 1024;
/// Ranges in the same pack are merged when the gap between them is at most this.
pub const RANGE_MERGE_GAP_BYTES: u64 = 1024 * 1024;
/// zstd level used for blobs and manifests.
pub const ZSTD_LEVEL: i32 = 19;
/// zstd window log the publisher sets explicitly for blobs and manifests (2^23 = 8 MiB, the
/// level-19 default, pinned so a library or level change cannot raise it).
pub const ZSTD_WINDOW_LOG: u32 = 23;
/// Largest zstd window log a reader accepts (2^25 = 32 MiB). Bounds what an unverified frame
/// can make the decoder allocate (zstd's own default is 2^27). Must stay >= [`ZSTD_WINDOW_LOG`].
pub const ZSTD_WINDOW_LOG_MAX: u32 = 25;
/// A blob is stored `raw` when its zstd output is at least this percentage of the raw size.
pub const RAW_THRESHOLD_PERCENT: u64 = 95;
