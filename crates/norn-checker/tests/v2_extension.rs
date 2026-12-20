use norn_testkit::hegel::generators as gs;
use serde_json::{Map, Value, json};
#[test]
fn marked_treasury_writes_require_a_reveal_grant() {
    crate::checker_fixture::hegel(256, |tc| {
        let roles = tc.draw(gs::vecs(gs::from_regex("[a-z]{1,10}")).max_size(4));
        let mut doc: Value =
            serde_json::from_str(include_str!("fixtures/v2/treasury.json")).expect("fx");
        *doc.pointer_mut("/6/payload/rules/5/allOf/0/role/anyOf")
            .expect("r") = json!(roles);
        for granted in [false, true] {
            if granted {
                let mut release = doc[6]["payload"]["rules"][5].clone();
                release["ruleId"] = json!("release_band");
                release["actions"] = json!(["norn.declassify"]);
                doc[6]["payload"]["rules"]
                    .as_array_mut()
                    .expect("rules")
                    .push(release);
            }
            let arts: Vec<norn_ir::ArtifactEnvelope> =
                serde_json::from_value(doc.clone()).expect("fx");
            let diags = norn_checker::v2_ext::check(&arts, &[]);
            assert_eq!(
                diags.iter().any(|d| d.code.as_str() == "v2.ifc.flow"),
                !granted || roles.is_empty()
            );
        }
    });
}
fn patch_hi(v: &mut Value, hi: i64) {
    match v {
        Value::Object(m) => {
            if m.get("hi").and_then(Value::as_i64) == Some(1000) {
                m.insert("hi".into(), json!(hi));
                if m.get("lo").and_then(Value::as_i64) == Some(-1000) {
                    m.insert("lo".into(), json!(hi.saturating_neg()));
                }
            }
            m.values_mut().for_each(|c| patch_hi(c, hi));
        }
        Value::Array(a) => a.iter_mut().for_each(|c| patch_hi(c, hi)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}
fn ptr_str<'a>(op: &'a Value, p: &str) -> Result<&'a str, &'static str> {
    op.pointer(p).and_then(Value::as_str).ok_or("str")
}
fn ptr_obj<'a>(d: &'a mut Value, op: &Value) -> Result<&'a mut Map<String, Value>, &'static str> {
    d.pointer_mut(ptr_str(op, "/0")?)
        .and_then(Value::as_object_mut)
        .ok_or("obj")
}
fn apply_case(
    spec: &Value,
    case: &Value,
    hi: i64,
) -> Result<Vec<norn_ir::ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let mut doc = spec.get("base").ok_or("base")?.clone();
    let arr = |k| case.get(k).and_then(Value::as_array);
    for op in arr("remove").into_iter().flatten() {
        ptr_obj(&mut doc, op)?.remove(ptr_str(op, "/1")?);
    }
    for op in arr("insert").into_iter().flatten() {
        let v = op.pointer("/2").ok_or("val")?.clone();
        ptr_obj(&mut doc, op)?.insert(ptr_str(op, "/1")?.into(), v);
    }
    for op in arr("set").into_iter().flatten() {
        *doc.pointer_mut(ptr_str(op, "/0")?).ok_or("set")? = op.pointer("/1").ok_or("v")?.clone();
    }
    if let Some(w) = case.get("pushWrite").and_then(Value::as_str) {
        let e = spec
            .get("writes")
            .and_then(|m| m.get(w))
            .ok_or("w")?
            .clone();
        doc.pointer_mut("/2/payload/extensions/norn.v2~11.0.0/action/writes")
            .and_then(Value::as_array_mut)
            .ok_or("writes")?
            .push(e);
    }
    patch_hi(&mut doc, hi);
    Ok(serde_json::from_value(doc)?)
}
#[test]
fn confidential_outcome_admits_marked_exact_arithmetic_and_refuses_public_or_untrusted_leaks() {
    let spec: Value =
        serde_json::from_str(include_str!("fixtures/v2/confidential_vault.json")).expect("s");
    let cases = spec.get("cases").and_then(Value::as_array).expect("c");
    crate::checker_fixture::hegel(32, |tc| {
        let hi = tc.draw(gs::integers::<i64>().min_value(10).max_value(100_000));
        for case in cases {
            let (name, want) = (
                case.pointer("/name").and_then(Value::as_str).expect("n"),
                case.pointer("/wantFlow")
                    .and_then(Value::as_bool)
                    .expect("w"),
            );
            let arts = apply_case(&spec, case, hi).expect("confidential vault fixture");
            let diags = norn_checker::v2_ext::check(&arts, &[]);
            let flows: Vec<_> = diags
                .iter()
                .filter(|d| d.code.as_str() == "v2.ifc.flow")
                .collect();
            assert_eq!(!flows.is_empty(), want, "case={name} hi={hi}: {diags:?}");
            if let Some(sub) = case.get("substr").and_then(Value::as_str) {
                assert!(
                    flows.iter().any(|d| d.message.contains(sub)),
                    "case={name}: {flows:?}"
                );
            }
        }
    });
}

#[test]
fn v2_checker_admits_valid_refusal_message_and_fails_closed_on_malformed_refusals() {
    let base: Value =
        serde_json::from_str(include_str!("fixtures/v2/treasury.json")).expect("treasury");
    let mut with_valid = base.clone();
    let ptr = "/4/payload/extensions/norn.v2~11.0.0/refusals/1";
    with_valid
        .pointer_mut(ptr)
        .and_then(Value::as_object_mut)
        .expect("refusal")
        .insert(
            "message".into(),
            json!("Variance exceeds the allowed threshold for this shift."),
        );
    let conflict: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(with_valid.clone()).expect("different copies");
    assert!(
        norn_checker::v2_ext::check(&conflict, &[])
            .iter()
            .any(|d| d.message.contains("conflicting refusal declarations"))
    );
    let definition = with_valid.pointer(ptr).expect("action copy").clone();
    *with_valid
        .pointer_mut("/6/payload/extensions/norn.v2~11.0.0/refusals/2")
        .expect("policy copy") = definition;
    let arts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(with_valid).expect("valid artifacts");
    let diags = norn_checker::v2_ext::check(&arts, &[]);
    assert!(
        diags
            .iter()
            .all(|d| d.code.as_str() != norn_checker::v2_ext::codes::CORE_ADMIT),
        "{diags:?}"
    );

    let too_long = "x".repeat(norn_ir::v2::refusal::MAX_REFUSAL_MESSAGE_BYTES.saturating_add(1));
    let invalid_messages = [
        json!(null),
        json!(123),
        json!(""),
        json!("   "),
        json!(" leading"),
        json!("line1\nline2"),
        json!("bidi\u{202e}text"),
        json!("Variance {band} is too high."),
        json!(too_long),
    ];
    for bad in invalid_messages {
        let mut mutated = base.clone();
        mutated
            .pointer_mut(ptr)
            .and_then(Value::as_object_mut)
            .expect("refusal")
            .insert("message".into(), bad.clone());
        let arts: Vec<norn_ir::ArtifactEnvelope> =
            serde_json::from_value(mutated).expect("mutated artifacts");
        let diags = norn_checker::v2_ext::check(&arts, &[]);
        assert!(
            diags.iter().any(|d| {
                d.code.as_str() == norn_checker::v2_ext::codes::CORE_ADMIT
                    && d.span
                        .as_ref()
                        .is_some_and(|s| s.pointer.ends_with("/refusals/1/message"))
            }),
            "expected CORE_ADMIT for {bad:?}, got {diags:?}"
        );
    }

    let mut bad_policy = base.clone();
    bad_policy
        .pointer_mut("/6/payload/extensions/norn.v2~11.0.0/refusals/2")
        .and_then(Value::as_object_mut)
        .expect("policy refusal")
        .insert("message".into(), json!("bad {band}"));
    let arts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(bad_policy).expect("bad policy");
    let diags = norn_checker::v2_ext::check(&arts, &[]);
    assert!(
        diags
            .iter()
            .any(|d| d.code.as_str() == norn_checker::v2_ext::codes::CORE_ADMIT),
        "{diags:?}"
    );

    let mut bad_container = base.clone();
    *bad_container
        .pointer_mut("/4/payload/extensions/norn.v2~11.0.0/refusals")
        .expect("refusals") = json!("bad");
    let arts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(bad_container).expect("bad container");
    let diags = norn_checker::v2_ext::check(&arts, &[]);
    assert!(
        diags
            .iter()
            .any(|d| d.code.as_str() == norn_checker::v2_ext::codes::CORE_ADMIT),
        "{diags:?}"
    );
}
