//! Canonical bytes and digests must match with either `serde_json` map backend.
#![allow(clippy::expect_used, reason = "integration-test crate")]

use norn_canonical::{canonical_json_of, domain_hash_hex, legacy_hash_value};
use serde_json::Value;

/// Keys inserted in reverse order at every level: under `preserve_order` a raw
/// `serde_json::to_vec` would emit `b` before `a`.
fn reversed() -> Value {
    serde_json::from_str(r#"{"b":0.5,"a":{"z":[true,"x"],"y":1}}"#).expect("reversed")
}

#[test]
fn shared_norn1_bytes() {
    let suite = include_str!("../../../fixtures/canonical/norn1-vectors.json");
    let vectors: Vec<(String, String)> = serde_json::from_str(suite).expect("vectors");
    for (input, expected) in vectors {
        let bytes = norn_canonical::canonicalize_json(&input).expect("canonical");
        assert_eq!(bytes, expected.as_bytes(), "{input}");
    }
}

const CANONICAL: &str = r#"{"a":{"y":1,"z":[true,"x"]},"b":0.5}"#;

#[test]
fn canonical_json_of_sorts_keys_regardless_of_insertion_order() {
    let bytes = canonical_json_of(&reversed()).expect("canonical");
    assert_eq!(String::from_utf8(bytes).expect("utf-8"), CANONICAL);
}

#[test]
fn domain_hash_is_pinned() {
    assert_eq!(
        domain_hash_hex(b"norn.test.v1\0", &reversed()).expect("hash"),
        "3ccb10ae78f45fa2830fa812a51640d3f4086555db35644d2ea8027a025bf6f0"
    );
}

#[test]
fn legacy_hash_is_insertion_order_independent() {
    let parsed: Value = serde_json::from_str(CANONICAL).expect("parses");
    assert_eq!(
        legacy_hash_value(&reversed()).expect("hash"),
        legacy_hash_value(&parsed).expect("hash")
    );
}
