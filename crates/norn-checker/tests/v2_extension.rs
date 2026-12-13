//! `norn.v2/1.0.0` enforcement over `norn compile` envelopes of `fixtures/v2/<case>.ts`: Probe A/B, view IFC, treasury law-flow (frame, link-resolved identity)/declassification/division-trap edits, and model-check traces.
#[test]
#[rustfmt::skip]
fn v2_programs_admit_laws_read_scoped_and_refuse_undeclassified_flows_and_open_matches() -> Result<(), Box<dyn std::error::Error>> {
    use norn_checker::{law_honesty::classify_law_honesty, lint::{LintInput, lint_artifact_set}, red_team::analyze_red_team, v2_ext};
    use serde_json::{Value, json};
    let (flow, unwired, ext) = ("v2.ifc.flow", "ontology.lint.unwired_lifecycle_transition", "extensions/norn.v2~11.0.0");
    let (act, shift, begin) = (format!("/4/payload/{ext}/action"), format!("/2/payload/{ext}/object"), format!("/5/payload/{ext}/action"));
    let (never, from, top) = (json!({ "ruleId": "treasury.cash_shift.never_counting", "ruleVersion": "3", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": "shift", "objectType": "treasury.CashShift" }], "program": { "params": [], "body": { "result": 2, "lets": [{ "id": 0, "op": { "kind": "read", "path": { "alias": "shift", "property": "status" } }, "ty": { "kind": "enum", "values": ["closed", "counting", "open"] } }, { "id": 1, "op": { "kind": "const", "value": { "kind": "enum", "value": "counting" } }, "ty": { "kind": "enum", "values": ["counting"] } }, { "id": 2, "op": { "kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1 }, "ty": { "kind": "bool" } }] } } }), "from treasury.CashShift#1 [live, status=open]; 1. treasury.begin_count(shift=#1) gives treasury.CashShift#1 [", json!({ "category": "treasury", "id": "treasury.top", "label": "top", "mask": { "kind": "redacted" }, "severity": "critical" }));
    let (dec, read, bin) = (|lo: &str, hi: &str| json!({ "kind": "decimal", "scale": 2, "lo": lo, "hi": hi }), |id: u32, alias: &str, property: &str, ty: Value| json!({ "id": id, "op": { "kind": "read", "path": { "alias": alias, "property": property } }, "ty": ty }), |id: u32, fun: &str, lhs: u32, rhs: u32, ty: Value| json!({ "id": id, "op": { "kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs }, "ty": ty }));
    let law = |id: &str, (alias, object): (&str, &str), lets: Vec<Value>| json!({ "ruleId": id, "ruleVersion": "3", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": alias, "objectType": object }], "program": { "params": [], "body": { "result": lets.len() - 1, "lets": lets } } });
    let (count, boolean, variance) = (("count", "treasury.CashCount"), json!({ "kind": "bool" }), dec("-1000000.00", "1000000.00"));
    let (floor, identity, dated) = (law("treasury.cash_count.variance_floor", count, vec![read(0, "count", "variance", variance.clone()), json!({ "id": 1, "op": { "kind": "const", "value": { "kind": "decimal", "value": "-1000000.00" } }, "ty": dec("-1000000.00", "-1000000.00") }), bin(2, "ge", 0, 1, boolean.clone())]), law("treasury.cash_count.variance_identity", count, vec![read(0, "count", "variance", variance), read(1, "count", "counted", dec("0", "1000000.00")), bin(2, "add", 0, 1, dec("-1000000.00", "2000000.00")), bin(3, "sub", 2, 1, dec("-2000000.00", "2000000.00")), bin(4, "eq", 3, 0, boolean.clone())]), law("treasury.cash_shift.dated", ("shift", "treasury.CashShift"), vec![read(0, "shift", "opened_on", json!({ "kind": "date" })), json!({ "id": 1, "op": { "kind": "const", "value": { "kind": "date", "value": "2000-01-01" } }, "ty": { "kind": "date" } }), bin(2, "ge", 0, 1, boolean)]));
    let (hop, money) = (json!({ "id": 0, "op": { "kind": "read", "path": { "alias": "count", "hops": ["shift", "drawer"], "property": "expected_balance" } }, "ty": dec("0", "1000000.00") }), json!({ "alias": "shift", "hops": ["drawer"], "property": "expected_balance" }));
    let (conserve, oracle, narrow) = (|fun: &str| law("treasury.cash_count.conservation", count, vec![hop.clone(), read(1, "count", "variance", dec("-1000000.00", "1000000.00")), bin(2, fun, 0, 1, dec("-1000000.00", "2000000.00")), read(3, "count", "counted", dec("0", "1000000.00")), bin(4, "eq", 2, 3, json!({ "kind": "bool" }))]), law("treasury.cash_count.unchanged_oracle", count, vec![hop.clone(), bin(1, "eq", 0, 0, json!({ "kind": "bool" }))]), law("treasury.cash_count.narrow_conservation", count, vec![json!({ "id": 0, "op": { "kind": "read", "path": { "alias": "count", "hops": ["shift", "drawer"], "property": "expected_balance" } }, "ty": dec("500.00", "1000000.00") }), read(1, "count", "variance", dec("-1000000.00", "1000000.00")), bin(2, "add", 0, 1, dec("-1000000.00", "2000000.00")), read(3, "count", "counted", dec("0", "1000000.00")), bin(4, "eq", 2, 3, json!({ "kind": "bool" }))]));
    let opened = law("treasury.cash_shift.dated_open", ("shift", "treasury.CashShift"), vec![read(0, "shift", "opened_on", json!({ "kind": "date" })), json!({ "id": 1, "op": { "kind": "const", "value": { "kind": "date", "value": "2000-01-01" } }, "ty": { "kind": "date" } }), bin(2, "ge", 0, 1, json!({ "kind": "bool" })), read(3, "shift", "status", json!({ "kind": "enum", "values": ["closed", "counting", "open"] })), bin(4, "eq", 3, 3, json!({ "kind": "bool" })), bin(5, "and", 2, 4, json!({ "kind": "bool" }))]);
    let opening = json!({ "binding": "drawer", "objectType": "treasury.CashDrawer", "property": "expected_balance", "rule": { "ruleId": "treasury.begin_count.write.drawer.expected_balance", "ruleVersion": "3", "params": { "opening": dec("0", "1000000.00") }, "output": dec("0", "1000000.00"), "slice": [{ "key": "triggerObject", "name": "shift", "objectType": "treasury.CashShift" }], "program": { "params": [{ "name": "opening", "ty": dec("0", "1000000.00") }], "body": { "result": 0, "lets": [{ "id": 0, "op": { "kind": "param", "param": 0 }, "ty": dec("0", "1000000.00") }] } } } });
    let (invariant, view) = (|mut rule: Value| {
        let local_id = rule["ruleId"].as_str().unwrap_or_default().rsplit('.').next().unwrap_or_default().to_owned();
        let object_type = rule["slice"][0]["objectType"].clone();
        rule["ruleId"] = json!(local_id.clone());
        rule["slice"] = json!([{ "key": "triggerObject", "name": "self", "objectType": object_type }]);
        fn self_reads(value: &mut Value) {
            match value {
                Value::Object(object) => {
                    if object.get("kind").and_then(Value::as_str).is_some_and(|kind| kind == "read" || kind == "exists")
                        && let Some(path) = object.get_mut("path") { path["alias"] = json!("self"); }
                    for child in object.values_mut() { self_reads(child); }
                }
                Value::Array(items) => for child in items { self_reads(child); },
                _ => {}
            }
        }
        self_reads(&mut rule["program"]);
        ("/3/payload/objectType/invariants/-".to_owned(), json!({"id": local_id.clone(), "classification": "integrity", "rule": rule, "message": format!("invariant {local_id} failed")}))
    }, |access: Value| json!([{ "viewId": "treasury.variances", "from": "treasury.CashCount", "groupBy": ["band"], "defaultLimit": 20, "maxLimit": 200, "access": access, "filter": { "ruleId": "treasury.variances.where", "ruleVersion": "3", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": "count", "objectType": "treasury.CashCount" }], "program": { "params": [], "body": { "result": 2, "lets": [{ "id": 0, "op": { "kind": "read", "path": { "alias": "count", "property": "variance" } }, "ty": dec("-1000000.00", "1000000.00") }, { "id": 1, "op": { "kind": "const", "value": { "kind": "decimal", "value": "0.00" } }, "ty": dec("0.00", "0.00") }, { "id": 2, "op": { "kind": "bin", "fun": "ne", "lhs": 0, "rhs": 1 }, "ty": { "kind": "bool" } }] } } }, "select": [{ "name": "band", "ty": { "kind": "enum", "values": ["exact", "major", "minor"] }, "value": { "kind": "field", "path": { "property": "band" } } }, { "name": "counts", "ty": { "kind": "int", "lo": 0, "hi": 9_007_199_254_740_991_i64 }, "value": { "kind": "aggregate", "fun": "count" } }] }]));
    for (case, edits, codes, laws, trace) in [("treasury", vec![], &[][..], 4, ""), ("stock", vec![], &[], 2, ""), ("probe_a", vec![], &[flow], 4, ""), ("probe_b", vec![], &[flow, "v2.match.non_exhaustive"], 4, ""),
        ("treasury", vec![("/0/payload/markings/-".to_owned(), top), (format!("/1/payload/{ext}/object/properties/expected_balance/markings/-"), json!("treasury.top")), (format!("/3/payload/{ext}/object/properties/variance/markings/-"), json!("treasury.top"))], &[flow], 4, ""), ("treasury", vec![("/6/payload/rules/5/allOf/0/role/anyOf".to_owned(), json!([]))], &[flow], 4, ""),
        ("treasury", vec![(format!("/2/payload/{ext}/object/markings"), json!(["treasury.blind_count"])), ("/5".to_owned(), Value::Null), (format!("{act}/preconditions/0/rule/program/body/lets/0/op/path"), json!({ "alias": "count", "hops": ["shift", "drawer"], "property": "currency" }))], &[flow, unwired], 4, ""),
        ("treasury", vec![(format!("{act}/writes/1/rule/program/body/lets/2/op"), json!({ "kind": "div", "num": 0, "den": 1, "scale": 2, "rounding": "floor" }))], &[flow], 4, ""),
        ("treasury", vec![(format!("/3/payload/{ext}/object/properties/band/markings"), json!(["treasury.blind_count"]))], &[], 4, ""), ("treasury", vec![invariant(identity)], &[], 5, ""),
        ("treasury", vec![(format!("{begin}/contract/bindings/-"), json!({ "mode": "produce", "name": "drawer", "objectType": "treasury.CashDrawer" })), (format!("{begin}/writes/-"), opening)], &[], 4, ""),
        ("treasury", vec![invariant(floor)], &[flow], 5, "read by governing Norn.law treasury.cash_count.variance_floor"),
        ("treasury", vec![(format!("{shift}/properties/opened_on/markings"), json!(["treasury.blind_count"])), ("/2/payload/objectType/invariants".to_owned(), json!([invariant(dated).1]))], &[], 5, ""),
        ("treasury", vec![(format!("{shift}/properties/opened_on/markings"), json!(["treasury.blind_count"])), ("/2/payload/objectType/invariants".to_owned(), json!([invariant(opened).1]))], &[flow], 5, "read by governing Norn.law treasury.cash_shift.dated_open"),
        ("treasury", vec![invariant(conserve("add")), (format!("{act}/writes/1/rule/program/body/lets/1/op/path"), money.clone())], &[], 5, ""), ("treasury", vec![invariant(conserve("sub")), (format!("{act}/writes/1/rule/program/body/lets/1/op/path"), money.clone())], &[flow], 5, "read by governing Norn.law treasury.cash_count.conservation"), ("treasury", vec![invariant(narrow), (format!("{act}/writes/1/rule/program/body/lets/1/op/path"), money)], &[flow], 5, "read by governing Norn.law treasury.cash_count.narrow_conservation"), ("treasury", vec![invariant(oracle)], &[flow], 5, "read by governing Norn.law treasury.cash_count.unchanged_oracle"), ("treasury", vec![("/6/payload/rules/5/actions".to_owned(), json!(["norn.declassify"]))], &[], 4, ""), ("treasury", vec![("/6/payload/rules/5/actions".to_owned(), json!(["norn.declassify"])), (format!("/3/payload/{ext}/views"), view(json!("treasury.cash_office")))], &[flow], 4, ""),
        ("treasury", vec![(format!("/3/payload/{ext}/views"), view(json!("treasury.cash_office")))], &[], 4, ""), ("treasury", vec![(format!("/3/payload/{ext}/views"), view(Value::Null))], &[flow], 4, ""), ("treasury", vec![(format!("{act}/timezone"), json!("Africa/Cairo")), (format!("{shift}/timezone"), json!("Africa/Cairo"))], &[], 4, ""), ("treasury", vec![(format!("{act}/timezone"), json!("Mars/Olympus"))], &["v2.core.admit"], 4, ""), ("treasury", vec![(format!("{act}/timezone"), json!(""))], &["v2.core.admit"], 4, ""), ("treasury", vec![(format!("{act}/timezone"), json!(123))], &["v2.core.admit"], 4, ""), ("treasury", vec![(format!("{shift}/timezone"), json!("Mars/Olympus"))], &["v2.core.admit"], 4, ""),
        ("treasury", vec![("/2/payload/objectType/invariants".to_owned(), json!([invariant(never.clone()).1]))], &["v2.mc.law_violation"], 5, "never_counting: modelled steps reach a state of treasury.CashShift#1"), ("treasury", vec![("/2/payload/objectType/invariants".to_owned(), json!([{"id":"capped","classification":"integrity","message":"bad setting read","rule":{ "ruleId": "treasury.cash_shift.capped", "ruleVersion": "3", "params": {}, "output": { "kind": "bool" }, "slice": [{ "key": "triggerObject", "name": "shift", "objectType": "treasury.CashShift" }], "program": { "params": [], "body": { "result": 1, "lets": [{ "id": 0, "op": { "kind": "read-setting", "key": "treasury.minor_variance_limit" }, "ty": { "kind": "decimal", "lo": "0", "hi": "1000.00", "scale": 2 } }, { "id": 1, "op": { "kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0 }, "ty": { "kind": "bool" } }] } } }}, invariant(never).1]))], &["v2.mc.law_violation"], 6, "never_counting: modelled steps reach a state of treasury.CashShift#1"),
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

#[test]
#[rustfmt::skip]
fn assembled_lcwa_checks_connector_overlays_and_law_policies() -> Result<(), Box<dyn std::error::Error>> {
    use norn_checker::{EntityArtifactSetContext, check_artifact_set, consistency::lcwa::UNHANDLED_UNKNOWN};
    use serde_json::{Value, json};
    let domain: Vec<Value> = serde_json::from_str(include_str!("fixtures/v2/treasury.json"))?;
    let mut connector: Value = serde_json::from_str(include_str!("../../../fixtures/ir/retail-inventory.connector.json"))?;
    let mut invalid = domain.clone();
    invalid.get_mut(3).ok_or("count")?["payload"]["extensions"]["norn.v2/1.0.0"]["laws"][0]["onUnknown"] = json!("allow");
    let malformed: Vec<norn_ir::ArtifactEnvelope> = invalid.into_iter().map(serde_json::from_value).collect::<Result<_, _>>()?;
    assert!(check_artifact_set(&malformed, &EntityArtifactSetContext { registry: &std::collections::BTreeSet::new(), base: &[], tenant: None }).iter().any(|d| d.code.as_str() == "v2.core.admit"));
    let (partial, full) = (json!({"coverage":"partial"}), json!({"completeFor":{"asOf":95,"maxLagMs":5}}));
    for (source, policy, want) in [(full, None, 0), (json!({}), None, 2), (partial.clone(), None, 2), (partial.clone(), Some("refuse"), 0), (partial, Some("require_approval"), 0)] {
        let mut domain = domain.clone();
        let ext = &mut domain.get_mut(3).ok_or("count")?["payload"]["extensions"]["norn.v2/1.0.0"];
        if let Some(policy) = policy { ext["laws"][0]["onUnknown"] = json!(policy); domain.get_mut(3).ok_or("count")?["payload"]["objectType"]["invariants"][0]["rule"]["onUnknown"] = json!(policy); }
        let mapping = &mut connector["payload"]["mappings"][0];
        mapping["targetObjectKind"] = json!("treasury.CashCount");
        for key in ["coverage", "completeFor"] { mapping.as_object_mut().ok_or("mapping")?.remove(key); if let Some(value) = source.get(key) { mapping[key] = value.clone(); } }
        let laws: Vec<norn_ir::ArtifactEnvelope> = domain.into_iter().map(serde_json::from_value).collect::<Result<_, _>>()?;
        let feed = vec![serde_json::from_value(connector.clone())?];
        let together: Vec<_> = laws.iter().chain(&feed).cloned().collect();
        for (candidate, base) in [(together, vec![]), (feed.clone(), laws.clone()), (laws, feed)] {
            let found = check_artifact_set(&candidate, &EntityArtifactSetContext { registry: &std::collections::BTreeSet::new(), base: &base, tenant: None });
            assert_eq!(found.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(), vec![UNHANDLED_UNKNOWN; want], "{source} {policy:?} {found:?}");
        }
    }
    Ok(())
}
