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
use norn_ir::{Decimal, RuntimeValue, RuntimeValueError};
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
    crate::check_property(corpus["exact"].as_array().expect("exact cases"), |case| {
        let input = case["input"].as_str().expect("input");
        let canonical = case["canonical"].as_str().expect("canonical");
        assert_eq!(dec(input).canonical(), canonical, "{input}");
    });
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
    crate::check_property(0..=u8::MAX, |scale| {
        let expected = digits.parse::<i128>().ok();
        assert_eq!(checked_pow10(scale), expected, "scale {scale}");
        if let Some(power) = expected {
            for sign in [-1_i128, 1] {
                let coefficient = power.checked_mul(sign).expect("signed power");
                assert_eq!(canonical_parts(coefficient, scale), (sign, 0));
            }
        }
        digits.push('0');
    });
}

#[test]
fn ir_numbers_convert_by_shortest_text() {
    crate::check_property(-1000..=1000, |n| {
        let number = f64::from(n) / 10.0;
        assert_eq!(
            RuntimeValue::from_ir(&norn_ir::JsonValue::Number(number)).expect("converts"),
            RuntimeValue::Number(dec(&number.to_string()))
        );
        let wire = format!(r#"{{"a":[{n}.00],"b":{n}}}"#);
        let value = RuntimeValue::from_json_text(&wire).expect("parse");
        let bytes = canonical_json_of(&value).expect("encode");
        assert_eq!(bytes, canonicalize_json(&wire).expect("canonical"));
        assert_eq!(
            serde_json::from_slice::<RuntimeValue>(&bytes).expect("decode"),
            value
        );
    });
}

#[test]
fn an_in_memory_serde_json_value_never_silently_rounds() {
    crate::check_property(9_007_199_254_740_990_u64..=9_007_199_254_741_024, |n| {
        let exact = RuntimeValue::from_json_text(r#"{"price":0.3000000000000000000000000001}"#)
            .expect("parses");
        assert!(serde_json::to_value(&exact).is_err());
        assert_eq!(
            serde_json::to_string(&exact).expect("text"),
            r#"{"price":0.3000000000000000000000000001}"#
        );
        let short = RuntimeValue::from_json_text(r#"{"price":0.3,"big":9007199254740992}"#)
            .expect("parses");
        let value = serde_json::to_value(&short).expect("converts");
        assert_eq!(
            value["price"].as_f64().map(f64::to_bits),
            Some(0.3_f64.to_bits())
        );
        assert_eq!(
            serde_json::from_value::<RuntimeValue>(value).expect("back"),
            short
        );
        let integer = RuntimeValue::from_json_text(n.to_string()).expect("parses");
        assert_eq!(
            serde_json::to_value(&integer).expect("u64").as_u64(),
            Some(n)
        );
        let huge = RuntimeValue::from_json_text("79228162514264337593543950335").expect("parses");
        assert!(serde_json::to_value(&huge).is_err());
    });
}

#[test]
fn binary_conversion_never_reparses_through_serde_json() {
    crate::assert_hegel(64, |tc| {
        let exact = tc.draw(hegel::generators::booleans());
        let number = if exact {
            let whole = tc.draw(hegel::generators::integers::<i32>());
            let half = tc.draw(hegel::generators::sampled_from(
                &["5", "25", "125", "0625"][..],
            ));
            format!("{whole}.{half}")
        } else {
            tc.draw(hegel::generators::from_regex(
                "-?(0|[1-9][0-9]{0,11})\\.[0-9]{1,16}",
            ))
        };
        let float = number.parse::<f64>().expect("f64");
        let text = format!(r#"{{"z":{{"list":[{number}]}}}}"#);
        let value = RuntimeValue::from_json_text(&text).expect("parses");
        let bits = serde_json::to_value(&value).ok().map(|converted| {
            converted
                .pointer("/z/list/0")
                .and_then(Value::as_f64)
                .map(f64::to_bits)
        });
        assert!(bits.is_some() || !exact, "{text}");
        assert!(
            bits.is_none_or(|bits| bits == Some(float.to_bits())),
            "{text}"
        );
    });
}

#[test]
fn a_pointer_selects_an_array_item_only_by_an_rfc_6901_index() {
    use hegel::generators as gs;
    crate::assert_hegel(64, |tc| {
        let len = tc.draw(gs::integers::<usize>().max_value(12));
        let items = RuntimeValue::from_json_text(format!("{:?}", (0..len).collect::<Vec<_>>()))
            .expect("parses");
        let index = tc.draw(gs::integers::<usize>().max_value(len));
        let expected =
            (index < len).then(|| RuntimeValue::from_json_text(index.to_string()).expect("item"));
        assert_eq!(items.pointer(&format!("/{index}")).cloned(), expected);
        let refused = tc.draw(gs::sampled_from(&["/0", "/+", "/-"][..]));
        assert_eq!(items.pointer(&format!("{refused}{index}")).cloned(), None);
        let object =
            RuntimeValue::from_json_text(format!(r#"{{"0{index}":"x"}}"#)).expect("parses");
        assert_eq!(
            object.pointer(&format!("/0{index}")).cloned(),
            Some(RuntimeValue::String("x".to_owned()))
        );
    });
}
