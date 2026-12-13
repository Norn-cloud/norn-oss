#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! exact runtime values. Decimals are the engine's 96-bit
//! decimal (scale <= 28), parsed from token text, refused rather than
//! rounded, written back as exact number tokens, and hashed as Norn1.
//! The golden corpus (`tests/golden/runtime-decimals.json`) pins canonical
//! forms and refusals; `wasm32` CI builds this crate, and the checker-wasm
//! parity lane can replay the same corpus.

use norn_ir::canonical::{canonical_json_of, canonicalize_json};
use norn_ir::{Decimal, RuntimeObject, RuntimeValue, RuntimeValueError};
use serde_json::Value;

fn dec(text: &str) -> Decimal {
    Decimal::parse(text).unwrap_or_else(|error| panic!("{text}: {error}"))
}

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/runtime-decimals.json")).expect("golden corpus")
}

#[test]
fn golden_decimals_are_exact_and_canonical() {
    type Site = (String, u64, norn_ir::Rounding, Result<String, String>);
    let corpus = golden();
    for case in corpus["exact"].as_array().expect("exact cases") {
        let input = case["input"].as_str().expect("input");
        let canonical = case["canonical"].as_str().expect("canonical");
        assert_eq!(dec(input).canonical(), canonical, "{input}");
    }
    for (kind, inexact) in [("inexact", true), ("invalid", false)] {
        for case in corpus[kind].as_array().expect(kind) {
            let input = case.as_str().expect("input");
            let parsed = Decimal::parse(input);
            let refused = if inexact {
                matches!(parsed, Err(RuntimeValueError::Inexact { .. }))
            } else {
                matches!(parsed, Err(RuntimeValueError::InvalidJson { .. }))
            };
            assert!(refused, "{input}: {parsed:?}");
        }
    }
    let sites: Vec<Site> = serde_json::from_value(corpus["quantize"].clone()).expect("sites");
    for (input, scale, mode, expected) in sites {
        let actual = dec(&input).quantize(scale, mode).map(|n| n.canonical());
        assert_eq!(actual, expected, "{input} {scale} {mode:?}");
    }
}

/// Replay `checked_pow10_correct` over the entire input domain.
/// Parsing decimal digits gives an oracle independent of multiplication.
#[test]
fn ledger_alignment_all_exponents() {
    use norn_ir::quantity_ledger::{canonical_parts, checked_pow10};
    let mut digits = String::from("1");
    for scale in 0..=u8::MAX {
        let expected = digits.parse::<i128>().ok();
        assert_eq!(checked_pow10(scale), expected, "scale {scale}");
        if let Some(power) = expected {
            for sign in [-1_i128, 1] {
                let coefficient = power.checked_mul(sign).expect("signed power");
                assert_eq!(canonical_parts(coefficient, scale), (sign, 0));
            }
        }
        digits.push('0');
    }
}

#[test]
fn equality_and_order_are_numeric() {
    assert_eq!(dec("1.50"), dec("1.5"));
    assert!(dec("2") > dec("1.99"));
    assert_eq!(dec("100").to_i64(), Some(100));
    assert_eq!(dec("1.5").to_i64(), None);
    assert_eq!(dec("12.340").scale(), 2);
    assert_eq!(Decimal::from(u64::MAX).canonical(), "18446744073709551615");
}

#[test]
fn json_text_round_trips_exactly() {
    let text = r#"{"amount":12.50,"big":9007199254740993,"list":[0.1,-0],"name":"Café","nested":{"t":true,"n":null}}"#;
    let value = RuntimeValue::from_json_text(text).expect("parses");
    let serde: RuntimeValue = serde_json::from_str(text).expect("serde parses");
    assert_eq!(value, serde);
    let written = serde_json::to_string(&value).expect("writes");
    assert_eq!(
        written,
        r#"{"amount":12.5,"big":9007199254740993,"list":[0.1,0],"name":"Café","nested":{"n":null,"t":true}}"#
    );
    let round_trip = RuntimeValue::from_json_text(&written).expect("re-parses");
    assert_eq!(round_trip, value);
    let decomposed = RuntimeValue::from_json_text("\"Cafe\u{301}\"").expect("parses");
    assert_eq!(decomposed.as_str(), Some("Cafe\u{301}"));
}

#[test]
fn nested_in_typed_data_and_in_memory_values() {
    #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
    struct Fact {
        values: RuntimeObject,
        total: Decimal,
    }
    let fact: Fact = serde_json::from_str(
        r#"{"values":{"price":0.3000000000000000000000000001},"total":100.10}"#,
    )
    .expect("decodes");
    assert_eq!(fact.total, dec("100.1"));
    assert_eq!(
        fact.values.get("price"),
        Some(&RuntimeValue::Number(dec("0.3000000000000000000000000001")))
    );
    let text = serde_json::to_string(&fact).expect("encodes");
    assert_eq!(
        serde_json::from_str::<Fact>(&text).expect("re-decodes"),
        fact
    );
    assert!(serde_json::from_str::<Fact>(r#"{"values":{},"total":1e40}"#).is_err());
    let from_value: RuntimeValue =
        serde_json::from_value(serde_json::json!({ "a": 1, "b": 0.1 })).expect("decodes");
    assert_eq!(
        from_value,
        RuntimeValue::Object(RuntimeObject::from([
            ("a".to_owned(), RuntimeValue::from(1)),
            ("b".to_owned(), RuntimeValue::Number(dec("0.1"))),
        ]))
    );
}

#[test]
fn hashing_is_norn1_over_exact_decimals() {
    let text = r#"{"b":1.50,"a":"x","c":0.3000000000000000000000000001}"#;
    let value = RuntimeValue::from_json_text(text).expect("parses");
    let canonical = value.canonical_json().expect("canonical");
    assert_eq!(
        canonical,
        br#"{"a":"x","b":1.5,"c":0.3000000000000000000000000001}"#
    );
    assert_eq!(canonical, canonicalize_json(text).expect("norn1"));
    assert_eq!(canonical, canonical_json_of(&value).expect("serde"));
    let corpus = golden();
    let value = RuntimeValue::from_json_text(include_str!("golden/runtime-decimals-document.json"))
        .expect("parses");
    let canonical = value.canonical_json().expect("canonical");
    let pinned = |key: &str| corpus["hashed"][key].as_str().expect("pinned field");
    assert_eq!(canonical, pinned("norn1Canonical").as_bytes());
    let hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&canonical);
    assert_eq!(hash, pinned("norn1Sha256"));
}

#[test]
fn ir_numbers_convert_by_shortest_text() {
    assert_eq!(
        RuntimeValue::from_ir(&norn_ir::JsonValue::Number(0.1)).expect("converts"),
        RuntimeValue::Number(dec("0.1"))
    );
    assert!(RuntimeValue::from_ir(&norn_ir::JsonValue::Number(f64::NAN)).is_err());
    assert!(RuntimeValue::from_ir(&norn_ir::JsonValue::Number(1e30)).is_err());
}

#[test]
fn an_in_memory_serde_json_value_never_silently_rounds() {
    let exact = RuntimeValue::from_json_text(r#"{"price":0.3000000000000000000000000001}"#)
        .expect("parses");
    assert!(serde_json::to_value(&exact).is_err());
    assert_eq!(
        serde_json::to_string(&exact).expect("text"),
        r#"{"price":0.3000000000000000000000000001}"#
    );
    let short =
        RuntimeValue::from_json_text(r#"{"price":0.3,"big":9007199254740992}"#).expect("parses");
    let value = serde_json::to_value(&short).expect("converts");
    assert_eq!(
        value["price"].as_f64().map(f64::to_bits),
        Some(0.3_f64.to_bits())
    );
    assert_eq!(
        serde_json::from_value::<RuntimeValue>(value).expect("back"),
        short
    );
    let integer = RuntimeValue::from_json_text("9007199254740993").expect("parses");
    assert_eq!(
        serde_json::to_value(&integer).expect("u64").as_u64(),
        Some(9_007_199_254_740_993)
    );
    let huge = RuntimeValue::from_json_text("79228162514264337593543950335").expect("parses");
    assert!(serde_json::to_value(&huge).is_err());
}

#[test]
fn binary_conversion_never_reparses_through_serde_json() {
    let value = RuntimeValue::from_json_text(
        r#"{"x":0.9999999999999999,"list":[0.9999999999999999],"nested":{"y":0.9999999999999999}}"#,
    )
    .expect("parses");
    let expected = "0.9999999999999999".parse::<f64>().expect("f64").to_bits();
    let bits = |converted: &serde_json::Value, pointer: &str| {
        converted
            .pointer(pointer)
            .and_then(serde_json::Value::as_f64)
            .map(f64::to_bits)
    };
    let converted = serde_json::to_value(&value).expect("converts");
    for pointer in ["/x", "/list/0", "/nested/y"] {
        assert_eq!(bits(&converted, pointer), Some(expected), "{pointer}");
    }
    let map: std::collections::BTreeMap<String, RuntimeValue> =
        std::collections::BTreeMap::from([("z".to_owned(), value)]);
    let converted = serde_json::to_value(&map).expect("converts");
    assert_eq!(bits(&converted, "/z/x"), Some(expected));
}

#[test]
fn a_pointer_selects_an_array_item_only_by_an_rfc_6901_index() {
    let items = RuntimeValue::from_json_text(r#"["a","b"]"#).expect("parses");
    let at = |pointer: &str| items.pointer(pointer).cloned();
    assert_eq!(at("/0"), Some(RuntimeValue::String("a".to_owned())));
    assert_eq!(at("/1"), Some(RuntimeValue::String("b".to_owned())));
    for pointer in ["/01", "/+1", "/-1", "/00", "/", "/2"] {
        assert_eq!(at(pointer), None, "{pointer}");
    }
    let object = RuntimeValue::from_json_text(r#"{"01":"x","1":"y"}"#).expect("parses");
    for (pointer, member) in [("/01", "x"), ("/1", "y")] {
        let expected = Some(RuntimeValue::String(member.to_owned()));
        assert_eq!(object.pointer(pointer).cloned(), expected, "{pointer}");
    }
}

#[test]
fn fact_changes_decode_exactly_and_refuse_foreign_members_even_when_null() {
    use norn_ir::FactChange;
    let precise = "0.3000000000000000000000000001";
    for (raw, expected) in [
        (precise, RuntimeValue::Number(dec(precise))),
        ("null", RuntimeValue::Null),
    ] {
        let text =
            format!(r#"{{"op":"set","objectType":"T","key":"1","property":"p","value":{raw}}}"#);
        let FactChange::Set { value, .. } = serde_json::from_str(&text).expect("decodes") else {
            panic!("a set");
        };
        assert_eq!(value, expected, "{text}");
    }
    for refused in [
        r#"{"op":"delete","objectType":"T","key":"1","values":null}"#,
        r#"{"op":"create","objectType":"T","key":"1"}"#,
        r#"{"op":"create","objectType":"T","key":"1","values":null}"#,
        r#"{"op":"transition","objectType":"T","key":"1","lifecycle":"s","transition":1}"#,
        r#"{"op":"teleport","objectType":"T","key":"1"}"#,
        r#"{"op":"delete","objectType":"T","key":"1","extra":1}"#,
    ] {
        assert!(
            serde_json::from_str::<FactChange>(refused).is_err(),
            "{refused}"
        );
    }
}
