//! The v2 conformance oracle (`fixtures/v2_conformance/manifest.json`): typed programs must
//! reproduce the fixed parity results.

use std::collections::BTreeMap;

use norn_core::{CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_ir::v2::core::{ReadSource, RulePayloadV3};
use serde_json::{Value as Json, json};

use crate::programs::path;

const MANIFEST: &str = include_str!("../../../fixtures/v2_conformance/manifest.json");

fn v2(row: &Json) -> Json {
    let env = CoreEnv {
        aliases: BTreeMap::from([("root".to_owned(), ReadSource::Snapshot)]),
        budget: 10_000,
    };
    let prog = serde_json::from_value(row["program"].clone()).unwrap();
    let core = admit_core(prog, &env).unwrap();
    let prefetch = &core.footprints().prefetch;
    assert!(prefetch.whole_aliases.is_empty());
    let b = Value::Dec(Dec::parse("1.25").unwrap());
    let mut reads = BTreeMap::from([
        (path("root", &[], "a"), Value::Int(3)),
        (path("root", &[], "b"), b),
    ]);
    if let Some(num) = row["c"].as_i64() {
        reads.insert(path("root", &[], "c"), Value::Int(num));
    }
    let snap = prefetch.by_source.get(&ReadSource::Snapshot);
    reads.retain(|key, _| snap.is_some_and(|fp| fp.reads.contains(key) || fp.exists.contains(key)));
    let inputs = ValidatedInputs::new(&core, Vec::new(), reads).unwrap();
    let EvalExit::Value(value) = eval(&core, &inputs).unwrap().exit else {
        panic!("{row} did not return a value");
    };
    assert!(core.range().contains(&value), "{row}");
    match value {
        Value::Int(num) => json!(num.to_string()),
        Value::Dec(d) => {
            let wire = norn_ir::Decimal::parse_wire(&d.to_string()).unwrap();
            json!(wire.canonical())
        }
        Value::Bool(flag) => json!(flag),
        other => {
            assert_eq!(other, Value::None, "{row}");
            Json::Null
        }
    }
}

#[test]
fn typed_programs_and_refused_text_table() {
    let manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    crate::check_property(manifest["parity"].as_array().unwrap(), |row| {
        assert_eq!(v2(row), row["want"], "{row}");
    });
    for version in ["1.0", "2.0", "3"] {
        for row in manifest["unsupported"].as_array().unwrap() {
            let wire = json!({
                "ruleId": "test", "ruleVersion": version,
                "params": {}, "output": { "kind": "bool" }, "body": row["source"]
            });
            assert!(RulePayloadV3::decode(wire).is_err(), "{version}: {row}");
        }
    }
}
