//! `norn.limits/1`: canonical bytes and golden content hash.

use norn_ir::{
    LimitProfileRef, NORN_LIMITS_V1_SHA256, ResourceLimitProfile, RuntimeValue,
    ValueBoundViolation, ValueLimits,
};

#[rustfmt::skip]
#[test]
fn value_limits_enforce_defaults_overrides_and_hard_ceilings() {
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

    let golden = include_bytes!("golden/norn.limits.v1.canonical.json");
    let bytes = ResourceLimitProfile::norn_limits_v1()
        .canonical_json()
        .unwrap();
    assert_eq!(bytes.as_slice(), golden.as_slice());
    assert_eq!(norn_canonical::canonicalize_json(golden).unwrap(), bytes);

    let lim = ValueLimits::DEFAULT;
    crate::check_property((0..32).map(|shift|Some(1u32<<shift)).chain([Some(u32::MAX),None]), |size| {
        let exp=size.map(u64::from);
        let wc=u64::from(size.unwrap_or(lim.default_string_max_chars).min(lim.hard_string_max_chars));
        let wb=if exp.is_none(){lim.default_string_max_bytes}else{(4*wc).min(lim.hard_string_max_bytes)};
        assert_eq!((lim.effective_string_max_chars(exp), lim.effective_string_max_bytes(exp)), (wc, wb));
        assert_eq!(lim.effective_collection_max_items(size),size.unwrap_or(lim.default_collection_max_items).min(lim.hard_collection_max_items));
    });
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
