//! RFC 8785 (JCS) JSON canonicalization + content digests for Even Agent package
//! signing (S2a, `canonicalization_version = 1`).
//!
//! What the signature covers is canonicalized with JCS and hashed with SHA-256.
//! JCS requires unique object member names; `serde_json` silently keeps last-wins,
//! so we run an explicit duplicate-key rejection pass before canonicalizing.
#![allow(dead_code)]

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;

/// SHA-256 of bytes, formatted "sha256:<hex>".
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

/// Canonicalize a JSON document per RFC 8785, after rejecting duplicate object keys.
pub fn canonicalize(json: &str) -> Result<Vec<u8>, String> {
    reject_duplicate_keys(json)?;
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    serde_json_canonicalizer::to_vec(&value).map_err(|e| format!("canonicalize: {e}"))
}

/// Canonical SHA-256 digest ("sha256:<hex>") of a JSON payload string.
pub fn canonical_digest(json: &str) -> Result<String, String> {
    Ok(sha256_hex(&canonicalize(json)?))
}

/// Reject duplicate object member names anywhere in the JSON tree. JCS requires
/// uniqueness; serde_json would otherwise silently drop all but the last.
pub fn reject_duplicate_keys(json: &str) -> Result<(), String> {
    let mut de = serde_json::Deserializer::from_str(json);
    DupFree::deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())
}

/// A zero-sized type whose Deserialize impl walks the whole document and errors
/// on the first duplicate object key, without materializing the value.
struct DupFree;

impl<'de> Deserialize<'de> for DupFree {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ();
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<(), E> { Ok(()) }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<(), E> { Ok(()) }
            fn visit_i128<E: de::Error>(self, _: i128) -> Result<(), E> { Ok(()) }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<(), E> { Ok(()) }
            fn visit_u128<E: de::Error>(self, _: u128) -> Result<(), E> { Ok(()) }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<(), E> { Ok(()) }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<(), E> { Ok(()) }
            fn visit_string<E: de::Error>(self, _: String) -> Result<(), E> { Ok(()) }
            fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<(), E> { Ok(()) }
            fn visit_none<E: de::Error>(self) -> Result<(), E> { Ok(()) }
            fn visit_unit<E: de::Error>(self) -> Result<(), E> { Ok(()) }
            fn visit_some<D2>(self, d: D2) -> Result<(), D2::Error>
            where
                D2: Deserializer<'de>,
            {
                DupFree::deserialize(d).map(|_| ())
            }
            fn visit_newtype_struct<D2>(self, d: D2) -> Result<(), D2::Error>
            where
                D2: Deserializer<'de>,
            {
                DupFree::deserialize(d).map(|_| ())
            }
            fn visit_seq<A>(self, mut seq: A) -> Result<(), A::Error>
            where
                A: SeqAccess<'de>,
            {
                while seq.next_element::<DupFree>()?.is_some() {}
                Ok(())
            }
            fn visit_map<A>(self, mut map: A) -> Result<(), A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut seen: HashSet<String> = HashSet::new();
                while let Some(k) = map.next_key::<String>()? {
                    if !seen.insert(k.clone()) {
                        return Err(de::Error::custom(format!("duplicate JSON key: {k}")));
                    }
                    map.next_value::<DupFree>()?;
                }
                Ok(())
            }
        }
        d.deserialize_any(V).map(|()| DupFree)
    }
}

/// Compute the canonical digest of an Even Agent manifest payload (JSON form).
#[tauri::command]
pub fn even_agent_canonical_digest(payload_json: String) -> Result<String, String> {
    canonical_digest(&payload_json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_is_stable_across_key_order() {
        let a = r#"{"b":1,"a":2}"#;
        let b = r#"{"a":2,"b":1}"#;
        assert_eq!(canonical_digest(a).unwrap(), canonical_digest(b).unwrap());
    }

    #[test]
    fn duplicate_keys_rejected() {
        assert!(reject_duplicate_keys(r#"{"a":1,"a":2}"#).is_err());
        assert!(reject_duplicate_keys(r#"{"a":{"x":1,"x":2}}"#).is_err());
        assert!(reject_duplicate_keys(r#"{"a":1,"b":2}"#).is_ok());
    }
}
