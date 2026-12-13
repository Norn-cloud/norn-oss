//! Canonical bytes and digests must match with either `serde_json` map backend.
#![allow(clippy::expect_used, reason = "integration-test crate")]

use norn_canonical::{canonical_json_of, domain_hash_hex, legacy_hash_value};
use serde_json::Value;

#[test]
fn shared_norn1_bytes() {
    let suite = include_str!("../../../fixtures/canonical/norn1-vectors.json");
    let vectors: Vec<(String, String)> = serde_json::from_str(suite).expect("vectors");
    crate::check_property(vectors, |(input, expected)| {
        let bytes = norn_canonical::canonicalize_json(&input).expect("canonical");
        assert_eq!(bytes, expected.as_bytes());
        assert_eq!(
            norn_canonical::canonicalize_json(&bytes).expect("idempotent"),
            bytes
        );
    });
}

#[test]
fn canonical_json_of_sorts_keys_regardless_of_insertion_order() {
    crate::check_property(-32..=32, |n| {
        let left: Value =
            serde_json::from_str(&format!(r#"{{"b":0.5,"a":{{"z":[true,"x"],"y":{n}}}}}"#))
                .expect("json");
        let sorted = format!(r#"{{"a":{{"y":{n},"z":[true,"x"]}},"b":0.5}}"#);
        let right: Value = serde_json::from_str(&sorted).expect("json");
        assert_eq!(
            canonical_json_of(&left).expect("canonical"),
            sorted.as_bytes()
        );
        assert_eq!(
            legacy_hash_value(&left).expect("hash"),
            legacy_hash_value(&right).expect("hash")
        );
    });
}
#[test]
fn domain_hash_is_pinned() {
    use sha2::{Digest, Sha256};
    let domain = b"norn.test.v1\0";
    crate::check_property(-32..=32, |i| {
        let value = serde_json::json!({"b":0.5,"a":{"z":[true,"x"],"y":i}});
        let bytes = format!(r#"{{"a":{{"y":{i},"z":[true,"x"]}},"b":0.5}}"#);
        let hash = Sha256::new()
            .chain_update(domain)
            .chain_update(bytes)
            .finalize();
        assert_eq!(
            domain_hash_hex(domain, &value).expect("hash"),
            format!("{hash:x}")
        );
    });
}
