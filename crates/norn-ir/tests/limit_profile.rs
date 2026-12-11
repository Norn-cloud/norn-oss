//! `norn.limits/1`: canonical bytes and golden content hash.

use norn_ir::{
    LimitProfileRef, NORN_LIMITS_V1_SHA256, ResourceLimitProfile, RuntimeValue,
    ValueBoundViolation, ValueLimits,
};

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
    assert_eq!(profile.value_limits(), ValueLimits::DEFAULT);
}

#[rustfmt::skip]
#[test]
fn value_limits_enforce_defaults_overrides_and_hard_ceilings() {
    let lim = ValueLimits::DEFAULT;
    for (exp, wc, wb) in [(None, u64::from(lim.default_string_max_chars), lim.default_string_max_bytes), (Some(32), 32, 128), (Some(100_000), 100_000, 400_000), (Some(u64::MAX), u64::from(lim.hard_string_max_chars), lim.hard_string_max_bytes)] {
        assert_eq!((lim.effective_string_max_chars(exp), lim.effective_string_max_bytes(exp)), (wc, wb));
    }
    for (exp, w) in [(None, lim.default_collection_max_items), (Some(16), 16), (Some(5_000), 5_000), (Some(u32::MAX), lim.hard_collection_max_items)] { assert_eq!(lim.effective_collection_max_items(exp), w); }
    assert!(lim.check_text(&"a".repeat(65_536), None).is_ok());
    assert!(matches!(lim.check_text(&"a".repeat(65_537), None), Err(ValueBoundViolation::StringChars { .. })));
    assert!(matches!(lim.check_text(&"é".repeat(32_769), None), Err(ValueBoundViolation::StringBytes { .. })));
    assert!(matches!(lim.check_text("abcdef", Some(4)), Err(ValueBoundViolation::StringChars { .. })));
    assert!(matches!(lim.check_runtime_value(&RuntimeValue::Array(vec![RuntimeValue::Bool(true); 1_001])), Err(ValueBoundViolation::CollectionItems { .. })));
    assert!(matches!(lim.check_runtime_value(&RuntimeValue::Array(vec![RuntimeValue::String("x".repeat(40_000)); 8])), Err(ValueBoundViolation::CollectionBytes { .. })));
    let mut custom = ResourceLimitProfile { version: 2, value: Some(ValueLimits::DEFAULT), ..ResourceLimitProfile::norn_limits_v1() };
    assert_eq!(serde_json::from_slice::<ResourceLimitProfile>(&custom.canonical_json().unwrap()).unwrap(), custom);
    custom.value = None;
    assert_eq!(custom.value_limits(), ValueLimits::DEFAULT);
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
