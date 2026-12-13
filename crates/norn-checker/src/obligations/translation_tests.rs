//! Declaration lowering correspondence; solver answers come only from `*_with_z3` tests.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_in_result,
    clippy::disallowed_methods,
    reason = "bounded test fixtures; the `*_with_z3` tests run the pinned solver"
)]
use super::translation::*;
use super::*;
use norn_ir::verification::translation::TranslationStatus;

fn entity(name: &str, properties: &Value, field: &str) -> Value {
    let mut rule: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/law-ir/decimal-floor.json"
    ))
    .expect("floor");
    rule["program"]["body"]["lets"][0]["op"]["path"]["property"] = json!(field);
    json!({"irVersion":"0.1","artifactId":format!("{name}.entity"),"kind":"entity",
        "namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":name,"properties":properties,
            "invariants":[{"id":"floor","classification":"integrity","rule":rule,"message":"refused"}]}}})
}

fn cases() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/translation-values.json"))
        .expect("translation cases")
}

fn snapshot(field: &str) -> Value {
    cases()["programs"][field].clone()
}

fn fixture() -> Vec<Value> {
    let source = entity("test.Source", &cases()["source"], "tax");
    let target = entity("test.Target", &cases()["target"], "gross");
    let pin = |id: &str| json!({"artifactId":id,"kind":"entity","required":true,"version":"0.1.0"});
    let mut cond_rule: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/law-ir/decimal-floor.json"
    ))
    .expect("floor");
    cond_rule["program"]["body"]["lets"][0]["op"]["path"]["property"] = json!("net");
    let law = json!({"irVersion":"0.1","artifactId":"test.Payable.law","kind":"law",
        "namespace":"test","name":"law","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[pin("test.Source.entity"),pin("test.Target.entity")],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"lawVersion":"0.1","id":"test.payable","owner":"test.controls","severity":"error",
            "rationale":"Translation keeps the payable amount.","provenance":{"source":"authoring_sdk"},
            "scope":{"root":{"kind":"app","id":"test"},"objectTypes":["test.Source"]},
            "subject":"test.Source","condition":cond_rule["program"],"modality":{"kind":"always"},
            "response":{"kind":"translation_preserves","targetType":"test.Target",
                "assignments":{"ref":snapshot("id"),"gross":snapshot("sum")},
                "observation":{"id":"payable","source":snapshot("sum"),"target":snapshot("gross")}}}});
    vec![source, target, law]
}

fn batch(artifacts: &[Value]) -> Batch {
    let source = DefinitionSource::parse(&serde_json::to_string(artifacts).expect("json"), "[]")
        .expect("source");
    let registry = BTreeSet::new();
    let authority = ApprovedContract::approve(
        &source,
        &registry,
        json!({"expr":"core"}),
        json!({"store":"empty"}),
        json!({"level":"smt"}),
    )
    .expect("admitted");
    authority.translation(&source, &registry).expect("lowered")
}

fn lowered(artifacts: &[Value]) -> Result<Queries, String> {
    let batch = batch(artifacts);
    assert_eq!(batch.goals.len(), 1);
    assert_eq!(batch.goals[0].0, "test.Payable.law");
    batch.goals.into_iter().next().expect("goal").1
}

fn assign(artifacts: &mut [Value], property: &str, expression: &str) {
    artifacts[2]["payload"]["response"]["assignments"][property] = snapshot(expression);
}

fn solve(z3: &str, query: &str) -> Answer {
    let path = std::env::temp_dir().join(format!("norn-translation-{}.smt2", std::process::id()));
    std::fs::write(&path, format!("{query}\n(check-sat)\n")).expect("query");
    let output = std::process::Command::new(z3)
        .arg(&path)
        .output()
        .expect("z3");
    std::fs::remove_file(&path).expect("cleanup");
    match String::from_utf8_lossy(&output.stdout).trim() {
        "sat" => Answer::Sat(String::new()),
        "unsat" => Answer::Unsat,
        other => Answer::Unknown(other.to_owned()),
    }
}

/// Set `NORN_Z3` to the Z3 binary bundled with pinned Verus to exercise
/// solver-backed cases. Without it these cases skip the solver.
pub(super) fn pinned_z3() -> Option<String> {
    std::env::var("NORN_Z3")
        .ok()
        .filter(|path| !path.is_empty())
}

/// `NORN_Z3=<pinned z3> cargo test -p norn-checker generated_translation_smt_solves_with_z3`
#[test]
fn generated_translation_smt_solves_with_z3() {
    let Some(z3) = pinned_z3() else {
        return;
    };
    let status = |artifacts: &[Value]| {
        let queries = lowered(artifacts).expect("in fragment");
        classify(
            solve(&z3, &queries.preservation),
            solve(&z3, &queries.non_vacuity),
        )
    };
    let proved = |artifacts: &[Value]| {
        matches!(
            status(artifacts),
            TranslationStatus::ProvedUnderAssumptions { .. }
        )
    };
    let refuted =
        |artifacts: &[Value]| matches!(status(artifacts), TranslationStatus::Refuted { .. });
    assert!(proved(&fixture()));
    let mut dropped = fixture();
    assign(&mut dropped, "gross", "net");
    assert!(refuted(&dropped), "the observation changes");
    let mut unadmitted = fixture();
    unadmitted[2]["payload"]
        .as_object_mut()
        .expect("law")
        .remove("condition");
    assert!(refuted(&unadmitted), "target validity needs admission");
    let mut identity = fixture();
    identity[2]["payload"]["response"]["observation"] =
        json!({"id":"party","source":snapshot("id"),"target":snapshot("ref")});
    assert!(proved(&identity));
    assign(&mut identity, "ref", "payer");
    assert!(refuted(&identity), "identities are not interchangeable");
    let mut vacuous = fixture();
    vacuous[2]["payload"]["condition"] = json!("self.net >= 1 and self.net < 1");
    assert!(matches!(
        status(&vacuous),
        TranslationStatus::Unsupported { .. }
    ));
}

pub(super) fn run_z3(z3: &str, script: &str) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("norn-agreement-{}.smt2", std::process::id()));
    std::fs::write(&path, script).map_err(|error| error.to_string())?;
    let output = std::process::Command::new(z3).arg(&path).output();
    std::fs::remove_file(&path).map_err(|error| error.to_string())?;
    let output = output.map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
