#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use norn_expr::{Evaluation, EvaluationBudget, Expression, Value};
fn num(s: &str) -> Value {
    Value::Number(s.parse().expect("num"))
}
fn c(s: &str) -> Expression {
    Expression::compile(s).unwrap_or_else(|e| panic!("{s}: {e}"))
}
#[test]
fn exact_arithmetic_rates_temporal_ternary_and_guards() {
    crate::check_property(-32_i64..=32, |n| {
        for d in -8_i64..=8 {
            let source = format!("round(({n})/({d}),0,'half_even')");
            let expression = c(&source);
            let actual = expression
                .evaluate_metered(&Value::Null, EvaluationBudget::default())
                .result
                .map(Evaluation::into_value);
            if d == 0 {
                assert!(actual.is_err());
            } else {
                let q = n / d;
                let twice = (n % d).abs() * 2;
                let round = twice > d.abs() || (twice == d.abs() && q % 2 != 0);
                let expected = if round {
                    q + n.signum() * d.signum()
                } else {
                    q
                };
                assert_eq!(
                    actual.expect("division"),
                    num(&expected.to_string()),
                    "{source}"
                );
            }
            let branch = format!("({d}) == 0 ? 0 : {source}");
            let guarded = c(&branch)
                .evaluate_metered(&Value::Null, EvaluationBudget::default())
                .result
                .expect("guard")
                .into_value();
            assert_eq!(
                guarded,
                if d == 0 {
                    num("0")
                } else {
                    c(&source)
                        .evaluate_metered(&Value::Null, EvaluationBudget::default())
                        .result
                        .expect("division")
                        .into_value()
                }
            );
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn signed_division_matches_the_reference_program() {
    use serde_json::json;
    let int = json!({"kind":"int","lo":i64::MIN.to_string(),"hi":i64::MAX.to_string()});
    let dec = json!({"kind":"decimal","scale":0,"lo":"-1000000000000","hi":"1000000000000"});
    let operand = |id: u8, value: i64| json!({"id":id,"ty":int,"op":{"kind":"const","value":{"kind":"int","value":value}}});
    crate::check_property(-18_i64..=18, |n| {
        for d in -6_i64..=6 {
            for mode in ["half_even", "toward_zero", "half_away_from_zero"] {
                let op = json!({"kind":"div","num":0,"den":1,"scale":0,"rounding":mode});
                let req = json!({"program":{"params":[],"body":{"lets":[operand(0,n),operand(1,d),{"id":2,"ty":dec,"op":op}],"result":2}}});
                let source = format!("round(({n})/({d}),0,'{mode}')");
                let actual = c(&source)
                    .evaluate_metered(&Value::Null, EvaluationBudget::default())
                    .result
                    .map(Evaluation::into_value);
                match norn_ref::execute("eval-program", &req) {
                    Ok(v) => assert_eq!(
                        actual.expect("expression"),
                        num(v["value"].as_str().expect("decimal")),
                        "{source}"
                    ),
                    Err(error) => {
                        assert_eq!(error.code(), "div-by-zero");
                        assert_eq!(d, 0);
                        assert!(actual.is_err(), "{source}");
                    }
                }
            }
        }
    });
}
