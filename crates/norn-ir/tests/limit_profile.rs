//! `norn.limits/1`: canonical bytes and golden content hash.

use norn_ir::{LimitProfileRef, NORN_LIMITS_V1_SHA256, ResourceLimitProfile};

#[test]
fn norn_limits_v1_hash_matches_golden() {
    let profile = ResourceLimitProfile::norn_limits_v1();
    let hash = profile.content_sha256().unwrap();
    assert_eq!(
        hash, NORN_LIMITS_V1_SHA256,
        "norn.limits/1 bytes changed: publish a new profile version instead of editing v1"
    );
    assert_eq!(
        profile.reference().unwrap(),
        LimitProfileRef::norn_limits_v1()
    );
}

/// The checked-in canonical bytes of `norn.limits/1`, so non-Rust hosts can
/// verify the same hash without this crate.
#[test]
fn norn_limits_v1_canonical_bytes_match_golden_file() {
    let golden = include_bytes!("golden/norn.limits.v1.canonical.json");
    let bytes = ResourceLimitProfile::norn_limits_v1()
        .canonical_json()
        .unwrap();
    assert_eq!(bytes.as_slice(), golden.as_slice());
    assert_eq!(norn_canonical::canonicalize_json(golden).unwrap(), bytes);
}
