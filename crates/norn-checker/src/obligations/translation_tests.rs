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

#[test]
fn generated_translation_smt_states_the_central_obligation() {
    let queries = lowered(&fixture()).expect("in fragment");
    let net = "(+ 0 0 (* 1 s1))";
    let gross = "(+ 0 0 (* 1 s1) (* 1 s3))";
    for premise in [
        "(set-logic QF_UFLIA)",
        "(declare-const s0 Id)",
        "(declare-const s1 Int)",
        "(assert (>= s1 (- 10000)))",
        "(assert (<= s3 10000))",
        "(assert (>= (+ 0 0 (* 1 s3)) (+ 0 0 )))",
        &format!("(assert (>= {net} (+ 0 0 )))"),
    ] {
        assert!(queries.non_vacuity.contains(premise), "{premise}");
    }
    let expected = format!("\n(assert (not (and true (>= {gross} (+ 0 0 )) (= {gross} {gross}))))");
    assert_eq!(
        queries.preservation,
        format!("{}{expected}", queries.non_vacuity)
    );
}

#[test]
fn generated_translation_smt_changes_with_the_translation() {
    let original = lowered(&fixture()).expect("original");
    let mut mutant = fixture();
    assign(&mut mutant, "gross", "net");
    assert_ne!(original, lowered(&mutant).expect("mutant"));
    assign(&mut mutant, "gross", "sum");
    assert_eq!(lowered(&mutant).expect("restored"), original);
}

#[test]
fn generated_translation_smt_checks_supported_fragment() {
    let plain = lowered(&fixture()).expect("plain text copy");
    for case in [
        (None, None, "gross", "double", false),
        (None, None, "gross", "id", false),
        (None, None, "ref", "net", false),
        (None, Some("uuid"), "ref", "id", false),
        (Some("uuid"), Some("uuid"), "ref", "id", true),
        (Some("uuid"), None, "ref", "id", true),
        (Some("email"), None, "ref", "id", false),
        (Some("uri"), None, "ref", "id", false),
        (Some("uri"), None, "ref", "payer", false),
        (None, Some("email"), "ref", "id", false),
        (None, Some("uri"), "ref", "id", false),
        (None, Some("uuid"), "ref", "literal", false),
    ] {
        let (source, target, property, expression, allowed) = case;
        let mut artifacts = fixture();
        for (artifact, format) in artifacts.iter_mut().zip([source, target]) {
            if let Some(format) = format {
                artifact["payload"]["objectType"]["properties"][0]["type"]["format"] =
                    json!(format);
            }
        }
        assign(&mut artifacts, property, expression);
        let expected = allowed.then_some(&plain);
        assert_eq!(lowered(&artifacts).as_ref().ok(), expected, "{case:?}");
    }
    let [mut scale, mut kind, mut boolean, mut mixed, mut unbounded] =
        std::array::from_fn(|_| fixture());
    let target = &mut scale[1]["payload"]["objectType"];
    target["properties"][1]["type"]["scale"] = json!(3);
    for id in [0_usize, 1] {
        target["invariants"][0]["rule"]["program"]["body"]["lets"][id]["ty"] = json!({"kind":"decimal","scale":3,"lo":"-79228162514264337593543950.335","hi":"79228162514264337593543950.335"});
    }
    kind[0]["payload"]["objectType"]["properties"][1] =
        json!({"id":"payer","type":{"kind":"boolean"}});
    boolean[2]["payload"]["condition"] = json!("self.net >= 0 or self.tax >= 1");
    mixed[2]["payload"]["response"]["observation"]["source"] = snapshot("id");
    unbounded[0]["payload"]["objectType"]["properties"][2]["constraints"] = json!({});
    for artifacts in [scale, kind, boolean, mixed, unbounded] {
        assert!(lowered(&artifacts).is_err(), "{:?}", artifacts[2]);
    }
}

#[test]
fn challenge_lists_one_unknown_translation_goal() {
    let challenge = batch(&fixture()).challenge;
    let goals: Vec<_> = challenge.body()["obligations"]
        .as_array()
        .expect("obligations")
        .iter()
        .filter(|goal| goal["goal"]["kind"] == "translation_preserves")
        .collect();
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0]["goal"]["observation"], "payable");
    assert_eq!(goals[0]["assessment"], "unknown");
}

#[test]
fn translation_admission_requires_a_total_map_to_a_declared_target() {
    let check = |artifacts: &[Value]| {
        let typed: Vec<norn_ir::ArtifactEnvelope> = artifacts
            .iter()
            .map(|a| serde_json::from_value(a.clone()).expect("typed artifact"))
            .collect();
        crate::check_artifact_set(
            &typed,
            &crate::EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &[],
                tenant: None,
            },
        )
    };
    assert_eq!(check(&fixture()), vec![]);
    for (field, key) in [
        ("assignments", "gross"),
        ("observation", "source"),
        ("observation", "target"),
    ] {
        let mut law = fixture()[2]["payload"].take();
        law["response"][field][key] = json!("self.net");
        assert!(serde_json::from_value::<norn_ir::LawIR>(law).is_err());
    }
    let mut partial = fixture();
    partial[2]["payload"]["response"]["assignments"] = json!({"gross":snapshot("sum")});
    let mut unknown = fixture();
    unknown[2]["payload"]["response"]["targetType"] = json!("test.Absent");
    let mut interface = fixture();
    let mut shape = interface[1].clone();
    shape["artifactId"] = json!("test.Shape.entity");
    shape["payload"] = json!({"entityVersion":"2.0","interface":{"name":"test.Shape",
        "properties":cases()["target"]}});
    interface.push(shape);
    assert_eq!(
        check(&interface),
        vec![],
        "the interface itself is admitted"
    );
    interface[2]["payload"]["response"]["targetType"] = json!("test.Shape");
    let mut eventual = fixture();
    eventual[2]["payload"]["modality"] = json!({"kind":"eventually"});
    for (artifacts, code) in [
        (partial, "law.model.unknown_binding"),
        (unknown, "law.model.unknown_binding"),
        (interface, "law.model.unknown_binding"),
        (eventual, "law.validation.unsupported_temporal"),
    ] {
        let diagnostics = check(&artifacts);
        assert!(
            diagnostics.iter().any(|d| d.code.as_str() == code),
            "{diagnostics:?}"
        );
    }
}

#[test]
fn only_a_witnessed_unsat_is_a_proof() {
    let sat = || Answer::Sat("model".into());
    let unknown = || Answer::Unknown("timeout".into());
    assert!(matches!(
        classify(Answer::Unsat, sat()),
        TranslationStatus::ProvedUnderAssumptions { .. }
    ));
    assert!(matches!(
        classify(sat(), Answer::Unsat),
        TranslationStatus::Refuted { .. }
    ));
    for (preservation, witness) in [
        (Answer::Unsat, Answer::Unsat),
        (Answer::Unsat, unknown()),
        (unknown(), sat()),
    ] {
        assert!(matches!(
            classify(preservation, witness),
            TranslationStatus::Unsupported { .. }
        ));
    }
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

/// Runs one complete SMT-LIB script through the pinned solver and returns its output.
pub(super) fn run_z3(z3: &str, script: &str) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("norn-agreement-{}.smt2", std::process::id()));
    std::fs::write(&path, script).map_err(|error| error.to_string())?;
    let output = std::process::Command::new(z3).arg(&path).output();
    std::fs::remove_file(&path).map_err(|error| error.to_string())?;
    let output = output.map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
