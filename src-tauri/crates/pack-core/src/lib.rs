//! Release format shared by the launcher sync engine and the `pz13p-publish` CLI.
//!
//! Trust chain: compiled-in ed25519 public key → signed channel ([`parse_channel`]) → manifest
//! SHA-256 ([`decode_manifest`]) → per-file SHA-256 ([`read_blob`] / [`PackReader`]). Any error
//! means the input is untrusted and the caller must stop before mutating the install root.
//!
//! The crate does no file or network I/O of its own; it only uses `std::io::{Read, Write}`.

pub mod codec;
pub mod error;
pub mod hash;
pub mod limits;
pub mod model;
pub mod path;
pub mod plan;
pub mod signing;

pub use codec::{
    copy_hashed, decode_manifest, encode_blob_bytes, encode_blob_stream, encode_manifest,
    read_blob, EncodedBlob, PackReader, PackWriter, PlacedBlob, SealedPack, StreamEncoded,
    VerifiedBlob,
};
pub use error::{PackError, PackResult};
pub use hash::{hash_reader, is_sha256_hex, sha256_hex, verify_bytes, Sha256Stream};
pub use model::{
    channel_object_path, manifest_object_path, pack_object_path, validate_release_id, BlobRef,
    Channel, Codec, FileEntry, Manifest, Mode, PackRef, ValidatedManifest, EMPTY_SHA256,
};
pub use path::{
    check_path_set, fold_case, is_reserved_name, is_short_name_alias, validate_manifest_path,
};
pub use plan::{plan, BlobFetch, FetchRange, LocalFile, LocalState, SyncPlan};
pub use signing::{
    canonical_json, channel_to_json, decode_public_key, decode_signing_key, encode_public_key,
    encode_signing_key, generate_signing_key, parse_channel, parse_channel_any, SigningKey,
    VerifyingKey,
};
