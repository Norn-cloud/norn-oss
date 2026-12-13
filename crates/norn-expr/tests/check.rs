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
    use norn_expr::{EnvOptions, Type, ZenTypeEnv};
    use norn_ir::Rounding;
    use std::collections::BTreeMap;
    let nm = Type::Number;
    let bmap = |fields: &[(&str, Type)]| {
        fields
            .iter()
            .map(|(k, t)| ((*k).to_owned(), t.clone()))
            .collect::<BTreeMap<String, Type>>()
    };
    let csrc = || {
        let property = norn_ir::PropertyId("currency".into());
        Some(norn_ir::metric::DimensionPath {
            links: vec![],
            property,
        })
    };
    let mk_rate = |cur: &str, dn: &str| {
        let u = |k: &str| norn_ir::UnitRef {
            system: norn_ir::UnitSystem::Ucum,
            code: k.into(),
        };
        let d = |s, unit, cs, pu| Type::Decimal {
            scale: s,
            unit,
            rounding: Rounding::Refuse,
            currency_source: cs,
            per_unit: pu,
        };
        let (r, g) = (
            d(3, None, csrc(), Some(u(dn))),
            d(3, Some(u("g")), None, None),
        );
        let mut m = bmap(&[("rate", r), ("grams", g), ("scalar", nm.clone())]);
        m.insert("currency".into(), Type::enumeration([cur]));
        let e = ZenTypeEnv::input_only(m, EnvOptions::default()).expect("e");
        (e, d(2, None, csrc(), None))
    };

    crate::check_property(["USD", "EUR", "EGP"], |currency| {
        for denominator in ["g", "mg", "kg"] {
            let (env, amount) = mk_rate(currency, denominator);
            let expression = c("input.rate * input.grams");
            assert!(expression.check_typed(&env, &nm).is_err());
            assert_eq!(
                expression.check_typed(&env, &amount).is_ok(),
                denominator == "g"
            );
            if denominator == "g" {
                for rate in -4..=4 {
                    for weight in 0..=8 {
                        let input = Value::object([
                            ("currency", Value::from(currency)),
                            ("rate", num(&rate.to_string())),
                            ("grams", num(&weight.to_string())),
                        ]);
                        let result = expression
                            .evaluate_typed_metered(
                                &Value::object([("input", input)]),
                                EvaluationBudget::default(),
                                &env,
                                &amount,
                            )
                            .result
                            .expect("typed rate");
                        assert_eq!(result.into_value(), num(&(rate * weight).to_string()));
                    }
                }
            }
        }
    });
    crate::check_property(0..=59, |s| {
        let ts = "timestamp('2026-03-01T00:00:00Z')";
        let source = format!("seconds_between({ts},add_seconds({ts},{s}))");
        assert_eq!(
            c(&source)
                .evaluate_metered(&Value::Null, EvaluationBudget::default())
                .result
                .expect("elapsed")
                .into_value(),
            num(&s.to_string())
        );
    });
    crate::check_property(-32_i64..=32, |n| {
        for d in -8_i64..=8 {
            let source = format!("round(({n})/({d}),0,'half_even')");
            let expression = c(&source);
            let actual = expression
                .evaluate_exact_metered(&Value::Null, EvaluationBudget::default(), None)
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
                .evaluate_exact_metered(&Value::Null, EvaluationBudget::default(), None)
                .result
                .expect("guard")
                .into_value();
            assert_eq!(
                guarded,
                if d == 0 {
                    num("0")
                } else {
                    c(&source)
                        .evaluate_exact_metered(&Value::Null, EvaluationBudget::default(), None)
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
    use std::io::Write;
    use std::process::{Command, Stdio};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/norn-ref");
    let build = Command::new(env!("CARGO"))
        .current_dir(&root)
        .args([
            "build",
            "--locked",
            "--bin",
            "norn-ref",
            "--message-format=json",
        ])
        .output()
        .expect("build reference interpreter");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let binary = build
        .stdout
        .split(|byte| *byte == b'\n')
        .find_map(|line| {
            let msg = serde_json::from_slice::<serde_json::Value>(line).ok()?;
            msg["executable"].as_str().map(str::to_owned)
        })
        .expect("reference binary");
    let reference = |req: &serde_json::Value| {
        let mut child = Command::new(&binary)
            .arg("eval-program")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("reference evaluator");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(req.to_string().as_bytes())
            .expect("send program");
        let result = child.wait_with_output().expect("reference output");
        if result.status.success() {
            Ok(serde_json::from_slice::<serde_json::Value>(&result.stdout)
                .expect("reference result"))
        } else {
            Err(serde_json::from_slice::<serde_json::Value>(&result.stderr)
                .expect("reference refusal"))
        }
    };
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
                    .evaluate_exact_metered(&Value::Null, EvaluationBudget::default(), None)
                    .result
                    .map(Evaluation::into_value);
                match reference(&req) {
                    Ok(v) => assert_eq!(
                        actual.expect("expression"),
                        num(v["value"].as_str().expect("decimal")),
                        "{source}"
                    ),
                    Err(error) => {
                        assert_eq!(error["trap"], "div-by-zero");
                        assert_eq!(d, 0);
                        assert!(actual.is_err(), "{source}");
                    }
                }
            }
        }
    });
}
