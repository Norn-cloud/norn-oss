use hegel::generators as gs;
use norn_ir::{
    LimitProfileRef, NORN_LIMITS_V1_SHA256, ResourceLimitProfile, RuntimeValue,
    ValueBoundViolation as Violation, ValueLimits,
};

#[test]
fn value_limits_enforce_defaults_overrides_and_hard_ceilings() {
    let golden = include_bytes!("golden/norn.limits.v1.canonical.json");
    let wire: serde_json::Value = serde_json::from_slice(golden).unwrap();
    let lim = ValueLimits::DEFAULT;
    crate::assert_hegel(64, |tc| {
        let seed = tc.draw(gs::integers::<u64>());
        let text = super::support::reordered_json(&wire, seed);
        let profile: ResourceLimitProfile = serde_json::from_str(&text).unwrap();
        assert_eq!(profile, ResourceLimitProfile::norn_limits_v1());
        assert_eq!(profile.content_sha256().unwrap(), NORN_LIMITS_V1_SHA256);
        assert_eq!(profile.canonical_json().unwrap(), golden.as_slice());
        let reference = profile.reference().unwrap();
        assert_eq!(reference, LimitProfileRef::norn_limits_v1());
        assert_eq!(profile.value_limits(), lim);

        let size = tc.draw(gs::optional(gs::integers::<u32>()));
        let exp = size.map(u64::from);
        let chars = size.unwrap_or(lim.default_string_max_chars);
        let wc = u64::from(chars.min(lim.hard_string_max_chars));
        let wb = match exp {
            None => lim.default_string_max_bytes,
            Some(_) => wc.saturating_mul(4).min(lim.hard_string_max_bytes),
        };
        let effective = (
            lim.effective_string_max_chars(exp),
            lim.effective_string_max_bytes(exp),
        );
        assert_eq!(effective, (wc, wb));
        let items = size.unwrap_or(lim.default_collection_max_items);
        let want = items.min(lim.hard_collection_max_items);
        assert_eq!(lim.effective_collection_max_items(size), want);

        let cap = tc.draw(gs::integers::<u64>().max_value(64));
        let sample = tc.draw(gs::text().max_size(80));
        let count = u64::try_from(sample.chars().count()).unwrap();
        let checked = lim.check_text(&sample, Some(cap));
        let over = matches!(checked, Err(Violation::StringChars { .. }));
        assert_eq!(over, count > cap);

        let delta = tc.draw(gs::integers::<u64>().max_value(2));
        let at =
            |bound: u64| usize::try_from(bound.saturating_sub(1).saturating_add(delta)).unwrap();
        let ascii = "a".repeat(at(u64::from(lim.default_string_max_chars)));
        let ascii = lim.check_text(&ascii, None);
        assert_eq!(ascii.is_ok(), delta < 2);
        let wide = "é".repeat(at(lim.default_string_max_bytes.saturating_div(2)));
        let wide = matches!(
            lim.check_text(&wide, None),
            Err(Violation::StringBytes { .. })
        );
        assert_eq!(wide, delta == 2);
        let flags = vec![RuntimeValue::Bool(true); at(u64::from(lim.default_collection_max_items))];
        let flags = lim.check_runtime_value(&RuntimeValue::Array(flags));
        assert_eq!(
            matches!(flags, Err(Violation::CollectionItems { .. })),
            delta == 2
        );

        let strings = usize::from(tc.draw(gs::integers::<u8>().min_value(1).max_value(8)));
        let array = RuntimeValue::Array(vec![RuntimeValue::String("x".repeat(40_000)); strings]);
        let bytes = u64::try_from(array.canonical_json().unwrap().len()).unwrap();
        let heavy = lim.check_runtime_value(&array);
        let heavy = matches!(heavy, Err(Violation::CollectionBytes { .. }));
        assert_eq!(heavy, bytes > lim.default_collection_max_canonical_bytes);

        let version = tc.draw(gs::integers::<u32>().min_value(2));
        let custom = ResourceLimitProfile {
            version,
            value: Some(ValueLimits::DEFAULT),
            ..ResourceLimitProfile::norn_limits_v1()
        };
        let encoded = custom.canonical_json().unwrap();
        let decoded: ResourceLimitProfile = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, custom);
        assert_eq!(
            ResourceLimitProfile {
                value: None,
                ..custom
            }
            .value_limits(),
            lim
        );
    });
}
