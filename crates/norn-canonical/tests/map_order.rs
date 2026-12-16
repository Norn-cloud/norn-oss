#![doc = " Canonical bytes and digests must match with either `serde_json` map backend."]
#![allow(clippy::expect_used, reason = "integration-test crate")]

use norn_canonical::{HashProfile, canonical_json_of, domain_hash_hex, legacy_hash_value};
use serde_json::Value;

#[cfg(not(target_arch = "wasm32"))]
fn reference_number(sign: &str, digits: &str, scale: i64) -> String {
    let lead = digits.trim_start_matches('0');
    let digits = lead.trim_end_matches('0');
    let scale = scale.saturating_add(i64::try_from(lead.len().abs_diff(digits.len())).expect("n"));
    let places = usize::try_from(scale.unsigned_abs()).expect("places");
    let padded = format!("{digits:0>width$}", width = places.saturating_add(1));
    match padded.split_at(padded.len().saturating_sub(places)) {
        _ if digits.is_empty() => "0".to_owned(),
        _ if scale >= 0 => format!("{sign}{digits}{}", "0".repeat(places)),
        (whole, part) => format!("{sign}{whole}.{part}"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn canonical_json_of_sorts_keys_regardless_of_insertion_order() {
    use norn_testkit::hegel::{Hegel, generators as gs};
    let keys = ['0', '1', '2', 'a', '\u{e000}', '\u{ff61}', '\u{10000}'];
    Hegel::new(|tc| {
        let mut entries = std::collections::BTreeMap::new();
        for _ in 0..tc.draw(gs::integers::<usize>().max_value(4)) {
            let key = tc.draw(gs::vecs(gs::integers::<usize>().max_value(6)).max_size(3));
            let key: String = key.into_iter().map(|at| keys[at]).collect();
            let sign = ["", "-"][usize::from(tc.draw(gs::booleans()))];
            let integer = tc.draw(gs::integers::<u64>()).to_string();
            let fraction = format!("{:06}", tc.draw(gs::integers::<u32>().max_value(999_999)));
            let (dot, fraction) =
                [("", ""), (".", &*fraction)][usize::from(tc.draw(gs::booleans()))];
            let exponent = tc.draw(gs::integers::<i64>().min_value(-30).max_value(30));
            let scale = exponent.saturating_sub(i64::try_from(fraction.len()).expect("width"));
            let literal = format!(r#""{key}": {sign}{integer}{dot}{fraction}e{exponent}"#);
            let number = reference_number(sign, &format!("{integer}{fraction}"), scale);
            entries.insert(key.clone(), (literal, format!(r#""{key}":{number}"#)));
        }
        let (mut literals, expected): (Vec<_>, Vec<_>) = entries.into_values().unzip();
        let sorted = format!("{{{}}}", literals.join(","));
        literals.reverse();
        let input = format!("{{ {} }}", literals.join(" , "));
        let expected = format!("{{{}}}", expected.join(","));
        let bytes = norn_canonical::canonicalize_json(&input).expect("canonical");
        assert_eq!(bytes, expected.as_bytes(), "{input}");
        let digests = |text: &str| {
            let value: Value = serde_json::from_str(text).expect("json");
            let hash = HashProfile::Norn1.hash_json(text).ok();
            let raw = serde_json::value::RawValue::from_string(text.to_owned()).expect("raw");
            let exact = norn_canonical::canonical_json_exact_of(&raw).ok();
            (
                canonical_json_of(&value).ok(),
                legacy_hash_value(&value).ok(),
                hash,
                exact,
            )
        };
        assert_eq!(digests(&input), digests(&sorted));
    })
    .run();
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
