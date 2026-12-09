//! `norn.v2/1.0.0` enforcement over `norn compile` envelopes of `fixtures/v2/<case>.ts`. Probe A releases the band undeclassified; Probe B's open
//! match traps on the marked variance. Treasury edits: a critical marking laundered via `treasury.blind_count/…`, a role-less reveal, a read through a
//! marked intermediate object (`begin_count` dropped: `counting` unwired, `closed` wired), a division trapping on a marked operand in a marked write, a law reading a marked band (the flow names it).
//! Model-check edits, each with its replayed trace: `CashShift` may never be `counting` (also beside a setting-reading law the model skips); a linear shift nothing consumes; a guardless `begin_count` consuming its shift.

#[test]
#[rustfmt::skip]
fn v2_programs_admit_laws_read_scoped_and_refuse_undeclassified_flows_and_open_matches() -> Result<(), Box<dyn std::error::Error>> {
    use norn_checker::{law_honesty::classify_law_honesty, lint::{LintInput, lint_artifact_set}, red_team::analyze_red_team, v2_ext};
    use serde_json::{Value, json};
    let (flow, unwired, ext) = ("v2.ifc.flow", "ontology.lint.unwired_lifecycle_transition", "extensions/norn.v2~11.0.0");
    let (act, shift, begin) = (format!("/4/payload/{ext}/action"), format!("/2/payload/{ext}/object"), format!("/5/payload/{ext}/action"));
    let (never, from) = (json!({ "ruleId": "treasury.cash_shift.never_counting", "ruleVersion": "3", "body": "(slice.shift.status != \"counting\")", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": "shift", "objectType": "treasury.CashShift" }], "program": { "params": [], "body": { "result": 2, "lets": [{ "id": 0, "op": { "kind": "read", "path": { "alias": "shift", "property": "status" } }, "ty": { "kind": "enum", "values": ["closed", "counting", "open"] } }, { "id": 1, "op": { "kind": "const", "value": { "kind": "enum", "value": "counting" } }, "ty": { "kind": "enum", "values": ["counting"] } }, { "id": 2, "op": { "kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1 }, "ty": { "kind": "bool" } }] } } }), "from treasury.CashShift#1 [live, status=open]; 1. treasury.begin_count(shift=#1) gives treasury.CashShift#1 [");
    let top = json!({ "category": "treasury", "id": "treasury.top", "label": "top", "mask": { "kind": "redacted" }, "severity": "critical" });
    for (case, edits, codes, laws, trace) in [("treasury", vec![], &[][..], 4, ""), ("stock", vec![], &[], 2, ""), ("probe_a", vec![], &[flow], 4, ""), ("probe_b", vec![], &[flow, "v2.match.non_exhaustive"], 4, ""),
        ("treasury", vec![("/0/payload/markings/-".to_owned(), top), (format!("/1/payload/{ext}/object/properties/expected_balance/markings/-"), json!("treasury.top")), (format!("/3/payload/{ext}/object/properties/variance/markings/-"), json!("treasury.top"))], &[flow], 4, ""), ("treasury", vec![("/6/payload/rules/5/allOf/0/role/anyOf".to_owned(), json!([]))], &[flow], 4, ""),
        ("treasury", vec![(format!("/2/payload/{ext}/object/markings"), json!(["treasury.blind_count"])), ("/5".to_owned(), Value::Null), (format!("{act}/preconditions/0/rule/program/body/lets/0/op/path"), json!({ "alias": "count", "hops": ["shift", "drawer"], "property": "currency" }))], &[flow, unwired], 4, ""),
        ("treasury", vec![(format!("{act}/writes/1/rule/program/body/lets/2/op"), json!({ "kind": "div", "num": 0, "den": 1, "scale": 2, "rounding": "floor" }))], &[flow], 4, ""),
        ("treasury", vec![(format!("/3/payload/{ext}/object/properties/band/markings"), json!(["treasury.blind_count"]))], &[flow], 4, "read by governing Norn.law treasury.no_major_variance"),
        ("treasury", vec![(format!("{shift}/invariants"), json!([never]))], &["v2.mc.law_violation"], 5, "treasury.cash_shift.never_counting: modelled steps reach a state of treasury.CashShift#1"), ("treasury", vec![(format!("{shift}/invariants"), json!([json!({ "ruleId": "treasury.cash_shift.capped", "ruleVersion": "3", "body": "(settings.limit == settings.limit)", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": "shift", "objectType": "treasury.CashShift" }], "program": { "params": [], "body": { "result": 1, "lets": [{ "id": 0, "op": { "kind": "read-setting", "key": "treasury.minor_variance_limit" }, "ty": { "kind": "decimal", "lo": "0", "hi": "1000.00", "scale": 2 } }, { "id": 1, "op": { "kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0 }, "ty": { "kind": "bool" } }] } } }), never]))], &["v2.mc.law_violation"], 6, "treasury.cash_shift.never_counting: modelled steps reach a state of treasury.CashShift#1"),
        ("treasury", vec![(format!("{shift}/consumption"), json!("linear")), ("/4".to_owned(), Value::Null)], &["v2.mc.stranded_linear", unwired], 4, "live, status=counting]"), ("treasury", vec![(format!("{shift}/consumption"), json!("linear"))], &[], 4, ""),
        ("treasury", vec![(format!("{begin}/contract/bindings/0/mode"), json!("consume")), (format!("{begin}/writes"), json!([])), (format!("{begin}/preconditions"), json!([]))], &["v2.mc.claim_fault", unwired], 4, "(double consume); move the object to a terminal state when consuming it or refuse the step: {from}consumed, status=open]; 2. treasury.begin_count(shift=#1) faults")] {
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/v2/{case}.json", env!("CARGO_MANIFEST_DIR")))?)?; let edited = format!("{case} {edits:?}");
        for (pointer, value) in edits {
            let (parent, key) = pointer.rsplit_once('/').ok_or("pointer")?;
            match doc.pointer_mut(parent).ok_or("parent")? { Value::Array(items) if key == "-" => items.push(value), Value::Object(members) => { members.insert(key.to_owned(), value); } slot @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_)) => slot[key.parse::<usize>()?] = value }
        }
        let artifacts: Vec<norn_ir::ArtifactEnvelope> = doc.as_array().into_iter().flatten().filter(|e| !e.is_null()).map(|e| serde_json::from_value(e.clone())).collect::<Result<_, _>>()?; let lint = lint_artifact_set(&LintInput { artifacts: &artifacts, base: &[], coverage: &[] });
        let diagnostics = v2_ext::check(&artifacts, &[]); assert!(diagnostics.iter().filter(|d| d.code.as_str().starts_with("v2.mc.")).all(|d| d.severity == norn_ir::DiagnosticSeverity::Error && d.message.contains(&trace.replace("{from}", from)) && d.message.contains(from)) && (trace.is_empty() || diagnostics.iter().any(|d| d.message.contains(&trace.replace("{from}", from)))), "{edited}: {diagnostics:?}");
        let found: std::collections::BTreeSet<String> = diagnostics.iter().chain(lint.iter().filter(|f| f.code == unwired)).map(|f| f.code.as_str().to_owned()).collect();
        assert_eq!(found, codes.iter().map(|code| (*code).to_owned()).collect(), "{edited}");
        assert_eq!(v2_ext::v2_laws(&artifacts).iter().filter(|law| law.refusal.is_none()).count(), laws, "{case}");
        assert!(classify_law_honesty(&artifacts).len() >= laws && analyze_red_team(&artifacts).missing_read_policies.is_empty(), "{case}");
    }
    Ok(())
}
