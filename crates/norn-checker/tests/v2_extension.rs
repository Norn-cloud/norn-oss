mod ancestor;
mod links;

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

#[derive(Clone, Copy)]
enum NonPropertyEffects {
    LinkOnly,
    LinkAndReceipt,
    ReceiptOnly,
}

fn vault_law(rule_id: &str, body: &Value) -> Value {
    json!({
        "ruleId": rule_id,
        "ruleVersion": "3",
        "params": {},
        "output": {"kind": "bool"},
        "slice": [{"key": "triggerObject", "name": "vault", "objectType": "treasury.Vault"}],
        "program": {"params": [], "body": body}
    })
}

fn balance_non_negative_law(rule_id: &str, hops: &[&str]) -> Value {
    let path = norn_ir::v2::core::ReadPath {
        alias: "vault".to_owned(),
        hops: hops
            .iter()
            .map(|&name| norn_ir::entity_v2::link::LinkId(name.to_owned()))
            .collect(),
        property: norn_ir::entity_v2::object::PropertyId("balance".to_owned()),
    };
    vault_law(
        rule_id,
        &json!({
            "lets": [
                {"id": 0, "ty": {"kind": "int", "lo": 0, "hi": 1000}, "op": {"kind": "read", "path": path}},
                {"id": 1, "ty": {"kind": "int", "lo": 0, "hi": 0}, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}},
                {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}
            ],
            "result": 2
        }),
    )
}

fn receipt_balance_guard_law() -> Value {
    vault_law(
        "treasury.Vault.receipt_balance_guard",
        &json!({
            "lets": [
                {"id": 0, "ty": {"kind": "text", "maxBytes": 64}, "op": {"kind": "read", "path": {"alias": "vault", "property": "receipt_digest"}}},
                {"id": 1, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0}},
                {"id": 2, "ty": {"kind": "int", "lo": 0, "hi": 1000}, "op": {"kind": "read", "path": {"alias": "vault", "property": "balance"}}},
                {"id": 3, "ty": {"kind": "int", "lo": 0, "hi": 0}, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}},
                {"id": 4, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 2, "rhs": 3}},
                {"id": 5, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "and", "lhs": 1, "rhs": 4}}
            ],
            "result": 5
        }),
    )
}

fn non_property_writer_fixture(
    base: &Value,
    law: &Value,
    effects: NonPropertyEffects,
    outcome: Option<&[&str]>,
) -> Result<Vec<norn_ir::ArtifactEnvelope>, Box<dyn std::error::Error>> {
    let mut doc = base.clone();
    doc.pointer_mut("/1/payload/objectType/properties")
        .and_then(Value::as_array_mut)
        .ok_or("objectType properties")?
        .push(json!({"id": "receipt_digest", "type": {"kind": "text"}}));
    doc.pointer_mut("/1/payload/extensions/norn.v2~11.0.0/object/properties")
        .and_then(Value::as_object_mut)
        .ok_or("v2 properties")?
        .insert(
            "receipt_digest".to_owned(),
            json!({"type": {"kind": "text", "maxBytes": 64}}),
        );
    doc.pointer_mut("/1/payload/extensions/norn.v2~11.0.0/object")
        .and_then(Value::as_object_mut)
        .ok_or("v2 object")?
        .insert(
            "links".to_owned(),
            json!({"peer": {"target": "treasury.Vault"}}),
        );
    doc.pointer_mut("/1/payload/extensions/norn.v2~11.0.0")
        .and_then(Value::as_object_mut)
        .ok_or("v2 ext")?
        .insert("laws".to_owned(), json!([law]));
    let action = doc
        .pointer_mut("/2/payload/extensions/norn.v2~11.0.0/action")
        .and_then(Value::as_object_mut)
        .ok_or("v2 action")?;
    action.insert("writes".to_owned(), json!([]));
    action.insert("preconditions".to_owned(), json!([]));
    action.insert(
        "inputSchema".to_owned(),
        json!({"receipt": {"kind": "text", "maxBytes": 128}}),
    );
    if matches!(
        effects,
        NonPropertyEffects::LinkOnly | NonPropertyEffects::LinkAndReceipt
    ) {
        action.insert(
            "linkWrites".to_owned(),
            json!([{
                "alias": "vault",
                "objectType": "treasury.Vault",
                "link": "peer",
                "targetType": "treasury.Vault",
                "targetBinding": "vault"
            }]),
        );
    }
    if matches!(
        effects,
        NonPropertyEffects::LinkAndReceipt | NonPropertyEffects::ReceiptOnly
    ) {
        action.insert(
            "acceptReceipt".to_owned(),
            json!({
                "binding": "vault",
                "referenceField": "receipt",
                "manifestDigest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                "digestProperty": "receipt_digest",
                "resultBindings": {}
            }),
        );
    }
    match outcome {
        Some(markings) => {
            action.insert("confidentialOutcome".to_owned(), json!(markings));
        }
        None => {
            action.remove("confidentialOutcome");
        }
    }
    Ok(serde_json::from_value(doc)?)
}

#[test]
fn governing_marked_law_persists_for_link_and_receipt_writers_without_property_writes()
-> Result<(), Box<dyn std::error::Error>> {
    let spec: Value = serde_json::from_str(include_str!("fixtures/v2/confidential_vault.json"))?;
    let base = spec.get("base").ok_or("missing base")?;
    let action_ptr = "/payload/extensions/norn.v2~11.0.0/action";
    let peer_law = balance_non_negative_law("treasury.Vault.peer_balance_non_negative", &["peer"]);
    let receipt_law = receipt_balance_guard_law();
    let framed_law = balance_non_negative_law("treasury.Vault.balance_non_negative", &[]);
    let narrow = ["treasury.other"];
    let expected_flows = [
        (
            "link_only",
            &peer_law,
            NonPropertyEffects::LinkOnly,
            None,
            "treasury.Vault.peer_balance_non_negative",
            "whether it commits or refuses depends on",
        ),
        (
            "link_and_receipt",
            &peer_law,
            NonPropertyEffects::LinkAndReceipt,
            None,
            "treasury.Vault.peer_balance_non_negative",
            "whether it commits or refuses depends on",
        ),
        (
            "link_and_receipt_narrow_outcome",
            &peer_law,
            NonPropertyEffects::LinkAndReceipt,
            Some(narrow.as_slice()),
            "treasury.Vault.peer_balance_non_negative",
            "exceeds confidentialOutcome",
        ),
        (
            "receipt_only",
            &receipt_law,
            NonPropertyEffects::ReceiptOnly,
            None,
            "treasury.Vault.receipt_balance_guard",
            "whether it commits or refuses depends on",
        ),
    ];
    for (name, law, effects, outcome, law_id, phrase) in expected_flows {
        let arts = non_property_writer_fixture(base, law, effects, outcome)?;
        let diags = norn_checker::v2_ext::check(&arts, &[]);
        assert!(
            !diags
                .iter()
                .any(|d| d.code.as_str() == norn_checker::v2_ext::codes::CORE_ADMIT),
            "case={name}: unexpected core admission diagnostic: {diags:?}"
        );
        assert!(
            diags.iter().any(|d| {
                d.code.as_str() == norn_checker::v2_ext::codes::IFC_FLOW
                    && d.span
                        .as_ref()
                        .is_some_and(|span| span.pointer == action_ptr)
                    && d.message.contains(law_id)
                    && d.message.contains(phrase)
            }),
            "case={name}: missing governing confidentiality diagnostic: {diags:?}"
        );
    }
    let framed_arts =
        non_property_writer_fixture(base, &framed_law, NonPropertyEffects::ReceiptOnly, None)?;
    let framed_diags = norn_checker::v2_ext::check(&framed_arts, &[]);
    assert!(
        !framed_diags.iter().any(|d| {
            d.code.as_str() == norn_checker::v2_ext::codes::CORE_ADMIT
                || d.code.as_str() == norn_checker::v2_ext::codes::IFC_FLOW
        }),
        "framed receipt writer must not emit core admit or IFC flow diagnostics: {framed_diags:?}"
    );
    Ok(())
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

    let mut bad_container = base;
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
