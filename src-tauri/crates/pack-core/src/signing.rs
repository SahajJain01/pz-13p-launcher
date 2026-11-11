//! Channel signing: ed25519 over canonical JSON, base64 (standard alphabet, padded) encoded.
//!
//! Canonical JSON = serde_json compact output with every object's keys sorted by byte order
//! and no whitespace. The signed object is the channel without its `signature` field. Sorting
//! is done here explicitly, so the bytes do not depend on serde_json's `preserve_order`
//! feature (which Cargo feature unification may switch on).

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ed25519_dalek::{Signature, Signer as _};
pub use ed25519_dalek::{SigningKey, VerifyingKey};
use serde_json::Value;

use crate::error::{PackError, PackResult};
use crate::limits::MAX_CHANNEL_JSON_BYTES;
use crate::model::Channel;

/// Writes `value` as canonical JSON (sorted keys, no whitespace).
pub fn canonical_json(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_unstable_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
            out.push(b'{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_scalar(&Value::String(key.clone()), out);
                out.push(b':');
                write_canonical(item, out);
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        scalar => write_scalar(scalar, out),
    }
}

fn write_scalar(value: &Value, out: &mut Vec<u8>) {
    // Serialising a scalar `Value` into a Vec cannot fail.
    serde_json::to_writer(&mut *out, value).expect("scalar JSON serialisation");
}

impl Channel {
    /// Canonical bytes of every field except `signature`.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut value = serde_json::to_value(self).expect("channel serialises");
        if let Value::Object(map) = &mut value {
            map.remove("signature");
        }
        canonical_json(&value)
    }

    /// Sets `signature` from `key`.
    pub fn sign(&mut self, key: &SigningKey) {
        let signature = key.sign(&self.signing_bytes());
        self.signature = STANDARD.encode(signature.to_bytes());
    }

    /// Verifies `signature` with `key` (strict ed25519: rejects malleable signatures and
    /// small-order keys).
    pub fn verify(&self, key: &VerifyingKey) -> PackResult<()> {
        let bytes = STANDARD
            .decode(self.signature.as_bytes())
            .map_err(|error| PackError::Signature(format!("not base64: {error}")))?;
        let bytes: [u8; 64] = bytes
            .try_into()
            .map_err(|_| PackError::Signature("not 64 bytes".to_owned()))?;
        key.verify_strict(&self.signing_bytes(), &Signature::from_bytes(&bytes))
            .map_err(|_| PackError::Signature("does not verify".to_owned()))
    }

    /// Verifies `signature` with the first of `keys` that accepts it; returns its index.
    pub fn verify_any(&self, keys: &[VerifyingKey]) -> PackResult<usize> {
        let mut last = PackError::Signature("no public key configured".to_owned());
        for (index, key) in keys.iter().enumerate() {
            match self.verify(key) {
                Ok(()) => return Ok(index),
                Err(error) => last = error,
            }
        }
        Err(last)
    }
}

/// Parses channel JSON fetched from the site: size limit, schema, signature, then structure.
/// Nothing in the returned channel is trusted unless this returns `Ok`.
pub fn parse_channel(bytes: &[u8], key: &VerifyingKey) -> PackResult<Channel> {
    parse_channel_any(bytes, std::slice::from_ref(key)).map(|(channel, _)| channel)
}

/// [`parse_channel`] accepting a signature by any of `keys` (pack key rotation: the launcher
/// ships the current and the next key). Also returns the index of the key that verified.
/// An empty key list verifies nothing.
pub fn parse_channel_any(bytes: &[u8], keys: &[VerifyingKey]) -> PackResult<(Channel, usize)> {
    if bytes.len() as u64 > MAX_CHANNEL_JSON_BYTES {
        return Err(PackError::Limit(format!(
            "channel JSON larger than {MAX_CHANNEL_JSON_BYTES} bytes"
        )));
    }
    let channel: Channel = serde_json::from_slice(bytes)?;
    let index = channel.verify_any(keys)?;
    channel.validate()?;
    Ok((channel, index))
}

/// Serialises a signed channel for publishing (pretty-printed; the signature covers the
/// canonical form, not these bytes).
pub fn channel_to_json(channel: &Channel) -> Vec<u8> {
    serde_json::to_vec_pretty(channel).expect("channel serialises")
}

/// New random signing key from the OS RNG.
pub fn generate_signing_key() -> SigningKey {
    SigningKey::generate(&mut rand_core::OsRng)
}

/// Base64 of the 32-byte public key (an entry of `pack_public_keys` in `distribution.json`).
pub fn encode_public_key(key: &VerifyingKey) -> String {
    STANDARD.encode(key.as_bytes())
}

pub fn decode_public_key(text: &str) -> PackResult<VerifyingKey> {
    let bytes = decode_32(text, "public key")?;
    let key = VerifyingKey::from_bytes(&bytes)
        .map_err(|_| PackError::Key("public key is not a curve point".to_owned()))?;
    if key.is_weak() {
        return Err(PackError::Key("public key has small order".to_owned()));
    }
    Ok(key)
}

/// Base64 of the 32-byte secret seed (the private key file content).
pub fn encode_signing_key(key: &SigningKey) -> String {
    STANDARD.encode(key.to_bytes())
}

pub fn decode_signing_key(text: &str) -> PackResult<SigningKey> {
    Ok(SigningKey::from_bytes(&decode_32(text, "signing key")?))
}

fn decode_32(text: &str, what: &str) -> PackResult<[u8; 32]> {
    let bytes = STANDARD
        .decode(text.trim().as_bytes())
        .map_err(|_| PackError::Key(format!("{what} is not base64")))?;
    bytes
        .try_into()
        .map_err(|_| PackError::Key(format!("{what} is not 32 bytes")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn channel() -> Channel {
        Channel {
            format: 1,
            release: "r1".to_owned(),
            manifest: "manifests/r1.json.zst".to_owned(),
            manifest_sha256: crate::hash::sha256_hex(b"m"),
            published_at: "2026-11-10T12:00:00Z".to_owned(),
            signature: String::new(),
        }
    }

    #[test]
    fn canonical_bytes_are_sorted_compact_and_exclude_signature() {
        let mut channel = channel();
        channel.signature = "ignored".to_owned();
        let expected = format!(
            "{{\"format\":1,\"manifest\":\"manifests/r1.json.zst\",\"manifest_sha256\":\"{}\",\
             \"published_at\":\"2026-11-10T12:00:00Z\",\"release\":\"r1\"}}",
            channel.manifest_sha256
        );
        assert_eq!(
            String::from_utf8(channel.signing_bytes()).unwrap(),
            expected
        );
    }

    #[test]
    fn canonical_json_sorts_nested_objects_and_escapes() {
        let value: Value =
            serde_json::from_str(r#"{ "b": [ {"z":1,"a":"\u00e9\n"} ], "a": null }"#).unwrap();
        assert_eq!(
            String::from_utf8(canonical_json(&value)).unwrap(),
            "{\"a\":null,\"b\":[{\"a\":\"\u{e9}\\n\",\"z\":1}]}"
        );
    }

    #[test]
    fn signed_channel_round_trips_through_json() {
        let signing = key(7);
        let mut channel = channel();
        channel.sign(&signing);
        let json = channel_to_json(&channel);
        let parsed = parse_channel(&json, &signing.verifying_key()).unwrap();
        assert_eq!(parsed, channel);
        // Field order in the transported JSON does not matter.
        let reordered = format!(
            "{{\"signature\":\"{}\",\"release\":\"r1\",\"published_at\":\"{}\",\"manifest_sha256\":\"{}\",\"manifest\":\"{}\",\"format\":1}}",
            channel.signature, channel.published_at, channel.manifest_sha256, channel.manifest
        );
        parse_channel(reordered.as_bytes(), &signing.verifying_key()).unwrap();
    }

    #[test]
    fn tampered_fields_fail_verification() {
        let signing = key(7);
        let mut signed = channel();
        signed.sign(&signing);
        let tamperings: [fn(&mut Channel); 5] = [
            |c| c.release = "r2".to_owned(),
            |c| c.manifest = "manifests/r2.json.zst".to_owned(),
            |c| c.manifest_sha256 = crate::hash::sha256_hex(b"other"),
            |c| c.published_at = "2027-01-01T00:00:00Z".to_owned(),
            |c| c.format = 2,
        ];
        for tamper in tamperings {
            let mut channel = signed.clone();
            tamper(&mut channel);
            assert!(matches!(
                channel.verify(&signing.verifying_key()),
                Err(PackError::Signature(_))
            ));
        }
    }

    #[test]
    fn wrong_key_and_malformed_signatures_fail() {
        let mut channel = channel();
        channel.sign(&key(7));
        assert!(channel.verify(&key(8).verifying_key()).is_err());

        let mut flipped = STANDARD.decode(&channel.signature).unwrap();
        flipped[10] ^= 1;
        let mut bad = channel.clone();
        bad.signature = STANDARD.encode(&flipped);
        assert!(bad.verify(&key(7).verifying_key()).is_err());

        for signature in ["", "not base64!", &STANDARD.encode([0u8; 63])] {
            let mut bad = channel.clone();
            bad.signature = signature.to_owned();
            assert!(matches!(
                bad.verify(&key(7).verifying_key()),
                Err(PackError::Signature(_))
            ));
        }
    }

    #[test]
    fn parse_channel_rejects_unknown_fields_oversize_and_bad_structure() {
        let signing = key(7);
        let mut channel = channel();
        channel.sign(&signing);
        let mut value = serde_json::to_value(&channel).unwrap();
        value["extra"] = "unsigned".into();
        assert!(matches!(
            parse_channel(
                &serde_json::to_vec(&value).unwrap(),
                &signing.verifying_key()
            ),
            Err(PackError::Json(_))
        ));
        let big = vec![b' '; MAX_CHANNEL_JSON_BYTES as usize + 1];
        assert!(matches!(
            parse_channel(&big, &signing.verifying_key()),
            Err(PackError::Limit(_))
        ));
        // Correctly signed but structurally wrong channels are still refused.
        let mut wrong = channel.clone();
        wrong.manifest = "manifests/other.json.zst".to_owned();
        wrong.sign(&signing);
        assert!(matches!(
            parse_channel(&channel_to_json(&wrong), &signing.verifying_key()),
            Err(PackError::Invalid(_))
        ));
    }

    #[test]
    fn a_channel_signed_by_any_listed_key_is_accepted() {
        let mut channel = channel();
        channel.sign(&key(8));
        let json = channel_to_json(&channel);
        let old_and_new = [key(7).verifying_key(), key(8).verifying_key()];
        let (parsed, index) = parse_channel_any(&json, &old_and_new).unwrap();
        assert_eq!((parsed, index), (channel.clone(), 1));
        assert!(matches!(
            parse_channel_any(&json, &[key(7).verifying_key(), key(9).verifying_key()]),
            Err(PackError::Signature(_))
        ));
        assert!(matches!(
            parse_channel_any(&json, &[]),
            Err(PackError::Signature(_))
        ));
        assert!(parse_channel(&json, &key(8).verifying_key()).is_ok());
    }

    #[test]
    fn key_encoding_round_trips_and_rejects_garbage() {
        let signing = generate_signing_key();
        let public = encode_public_key(&signing.verifying_key());
        assert_eq!(decode_public_key(&public).unwrap(), signing.verifying_key());
        let secret = encode_signing_key(&signing);
        assert_eq!(
            decode_signing_key(&format!("{secret}\n"))
                .unwrap()
                .to_bytes(),
            signing.to_bytes()
        );
        assert!(decode_public_key("AAAA").is_err());
        assert!(decode_public_key("@@@").is_err());
        // The identity point is a valid encoding but has small order.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert!(decode_public_key(&STANDARD.encode(identity)).is_err());
        assert_ne!(
            generate_signing_key().to_bytes(),
            generate_signing_key().to_bytes()
        );
    }
}
