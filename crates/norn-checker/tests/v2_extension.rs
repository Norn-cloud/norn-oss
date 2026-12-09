//! `norn.v2/1.0.0` enforcement over `norn compile` envelopes of `fixtures/v2/<case>.ts`. Probe A releases the band undeclassified; Probe B's open
//! match traps on the marked variance. Treasury edits: a critical marking laundered via `treasury.blind_count/…`, a role-less reveal, a read through a
//! marked intermediate object (`begin_count` dropped: `counting` unwired, `closed` wired), a division trapping on a marked operand in a marked write, a law reading a marked band.

#[test]
#[rustfmt::skip]
fn v2_programs_admit_laws_read_scoped_and_refuse_undeclassified_flows_and_open_matches() -> Result<(), Box<dyn std::error::Error>> {
    use norn_checker::{law_honesty::classify_law_honesty, lint::{LintInput, lint_artifact_set}, red_team::analyze_red_team, v2_ext};
    use serde_json::{Value, json};
    let (flow, unwired, ext) = ("v2.ifc.flow", "ontology.lint.unwired_lifecycle_transition", "extensions/norn.v2~11.0.0");
    let act = format!("/4/payload/{ext}/action");
    let top = json!({ "category": "treasury", "id": "treasury.top", "label": "top", "mask": { "kind": "redacted" }, "severity": "critical" });
    for (case, edits, codes, laws) in [("treasury", vec![], &[][..], 4), ("stock", vec![], &[], 2), ("probe_a", vec![], &[flow], 4), ("probe_b", vec![], &[flow, "v2.match.non_exhaustive"], 4),
        ("treasury", vec![("/0/payload/markings/-".to_owned(), top), (format!("/1/payload/{ext}/object/properties/expected_balance/markings/-"), json!("treasury.top")), (format!("/3/payload/{ext}/object/properties/variance/markings/-"), json!("treasury.top"))], &[flow], 4),
        ("treasury", vec![("/6/payload/rules/5/allOf/0/role/anyOf".to_owned(), json!([]))], &[flow], 4),
        ("treasury", vec![(format!("/2/payload/{ext}/object/markings"), json!(["treasury.blind_count"])), ("/5".to_owned(), Value::Null),
            (format!("{act}/preconditions/0/rule/program/body/lets/0/op/path"), json!({ "alias": "count", "hops": ["shift", "drawer"], "property": "currency" }))], &[flow, unwired], 4),
        ("treasury", vec![(format!("{act}/writes/1/rule/program/body/lets/2/op"), json!({ "kind": "div", "num": 0, "den": 1, "scale": 2, "rounding": "floor" }))], &[flow], 4),
        ("treasury", vec![(format!("/3/payload/{ext}/object/properties/band/markings"), json!(["treasury.blind_count"]))], &[flow], 4)] {
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/v2/{case}.json", env!("CARGO_MANIFEST_DIR")))?)?;
        let edited = format!("{case} {edits:?}");
        for (pointer, value) in edits {
            let (parent, key) = pointer.rsplit_once('/').ok_or("pointer")?;
            match doc.pointer_mut(parent).ok_or("parent")? { Value::Array(items) if key == "-" => items.push(value), Value::Object(members) => { members.insert(key.to_owned(), value); } slot => slot[key.parse::<usize>()?] = value }
        }
        let artifacts: Vec<norn_ir::ArtifactEnvelope> = doc.as_array().into_iter().flatten().filter(|e| !e.is_null()).map(|e| serde_json::from_value(e.clone())).collect::<Result<_, _>>()?;
        let lint = lint_artifact_set(&LintInput { artifacts: &artifacts, base: &[], coverage: &[] });
        let found: std::collections::BTreeSet<String> = v2_ext::check(&artifacts, &[]).iter().chain(lint.iter().filter(|f| f.code == unwired)).map(|f| f.code.as_str().to_owned()).collect();
        assert_eq!(found, codes.iter().map(|code| (*code).to_owned()).collect(), "{edited}");
        assert_eq!(v2_ext::v2_laws(&artifacts).iter().filter(|law| law.refusal.is_none()).count(), laws, "{case}");
        assert!(classify_law_honesty(&artifacts).len() >= laws && analyze_red_team(&artifacts).missing_read_policies.is_empty(), "{case}");
    }
    Ok(())
}
