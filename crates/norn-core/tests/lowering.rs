//! The v2 conformance oracle (`fixtures/v2_conformance/manifest.json`): every suite and target names a
//! live test, v1 (ZEN) and v2 (`lower_core` on `norn-core`) agree on every parity row, v2 refuses the rest.

use std::collections::{BTreeMap, BTreeSet};

use crate::cases::env;
use crate::programs::{dec, int, opt, path};
use norn_core::{Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_expr::{EvaluationBudget, Expression, Number, Value as V1, lower_core::lower_core_source};
use norn_ir::v2::ty::CoreType;
use serde_json::{Value as Json, json};

const MANIFEST: &str = include_str!("../../../fixtures/v2_conformance/manifest.json");
#[rustfmt::skip]
fn columns() -> BTreeMap<String, CoreType> {
    BTreeMap::from([("a".to_owned(), int(-10, 10)), ("b".to_owned(), dec(2, "-100.00", "100.00", None)), ("c".to_owned(), opt(int(0, 9)))])
}
#[rustfmt::skip]
fn v2(source: &str, c: Option<i64>) -> Json {
    let core = admit_core(lower_core_source(source, "root", &columns()).unwrap().program, &env(10_000)).unwrap();
    let present = [("a", Value::Int(3)), ("b", Value::Dec(Dec::parse("1.25").unwrap()))];
    let mut reads: BTreeMap<_, _> = present.map(|(at, x)| (path("root", &[], at), x)).into();
    reads.extend(c.map(|n| (path("root", &[], "c"), Value::Int(n))));
    let inputs = ValidatedInputs::new(&core, Vec::new(), reads).unwrap();
    let EvalExit::Value(value) = eval(&core, &inputs).unwrap().exit else { panic!("{source} did not return a value") };
    assert!(core.range().contains(&value), "{source}");
    match value {
        Value::Int(n) => json!(n.to_string()),
        Value::Dec(d) => json!(d.to_string().parse::<Number>().unwrap().as_str()),
        Value::Bool(b) => json!(b),
        other => { assert_eq!(other, Value::None, "{source}"); Json::Null }
    }
}
#[rustfmt::skip]
fn v1(source: &str, c: Option<i64>) -> Json {
    let root = [("a", V1::from(3_i64)), ("b", V1::Number("1.25".parse().unwrap())), ("c", c.map_or(V1::Null, V1::from))];
    let evaluated = Expression::compile(source).unwrap().evaluate(&V1::object([("root", V1::object(root))]), EvaluationBudget::default());
    match evaluated.unwrap().into_value() {
        V1::Number(n) => json!(n.as_str()),
        V1::Bool(b) => json!(b),
        other => { assert_eq!(other, V1::Null, "{source}"); Json::Null }
    }
}
fn rows(key: &str) -> Vec<Json> {
    serde_json::from_value(serde_json::from_str::<Json>(MANIFEST).unwrap()[key].take()).unwrap()
}
#[test]
#[rustfmt::skip]
fn manifest_maps_twenty_five_live_suites_both_targets_and_shift_two() {
    let (targets, suites, acceptance) = (rows("targets"), rows("suites"), rows("acceptance"));
    let mut ids = BTreeSet::new();
    for (kind, entry) in [("target", &targets), ("suite", &suites), ("acceptance", &acceptance)].into_iter().flat_map(|(k, all)| all.iter().map(move |e| (k, e))) {
        assert!(ids.insert(entry["id"].as_str().unwrap()), "{entry}");
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../").to_owned() + entry["file"].as_str().unwrap();
        let live = std::fs::read_to_string(file).map(|s| s.contains(&format!("fn {}(", entry["test"].as_str().unwrap())));
        assert!(cfg!(target_arch = "wasm32") || live.unwrap(), "{kind}: {entry}");
    }
    assert_eq!((suites.len(), targets.iter().map(|t| t["id"].as_str().unwrap()).collect::<Vec<_>>()), (25, vec!["native", "wasm32"]));
    assert!(acceptance[0]["suites"].as_array().unwrap().iter().all(|s| ids.contains(s.as_str().unwrap())));
}
#[test]
fn v1_and_v2_agree_on_every_parity_row() {
    for row in rows("parity") {
        let (source, c) = (row["source"].as_str().unwrap(), row["c"].as_i64());
        let want = &row["want"];
        assert_eq!((&v1(source, c), &v2(source, c)), (want, want), "{source}");
    }
}
#[test]
fn constructs_outside_the_fragment_are_unsupported() {
    for row in rows("unsupported") {
        let source = row["source"].as_str().unwrap();
        let error = lower_core_source(source, "root", &columns()).unwrap_err();
        assert_eq!(error.construct, row["construct"], "{source}: {error}");
    }
}
