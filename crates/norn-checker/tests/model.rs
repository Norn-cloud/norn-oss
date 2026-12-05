//! `ModelIR`: a model is admitted only when its payload is well-formed, its
//! trust is backed by contracts that fit its outputs, and its input type,
//! features, and optional predictions type (M4) resolve in the set or base.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration scenarios"
)]

use std::collections::BTreeSet;

use crate::ir_fixture as ir;
use norn_checker::check_artifact;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

fn j(raw: &str) -> Value {
    serde_json::from_str(raw).expect(raw)
}

fn envelope(id: &str, kind: &str, payload: &Value) -> ArtifactEnvelope {
    let (ns, name) = id.split_once('.').expect("qualified id");
    serde_json::from_value(
        ir::Envelope::draft(id, kind, ns, name, "1.0.0").payload(payload.clone()),
    )
    .expect("envelope")
}

fn entity(id: &str, object_type: &Value) -> ArtifactEnvelope {
    envelope(id, "entity", &ir::entity(object_type.clone()))
}

fn account() -> ArtifactEnvelope {
    entity(
        "sales.Account.entity",
        &j(r#"{"name":"sales.Account","properties":[{"id":"code","type":{"kind":"text"}}]}"#),
    )
}

fn customer() -> ArtifactEnvelope {
    entity(
        "sales.Customer.entity",
        &j(
            r#"{"name":"sales.Customer","properties":[{"id":"tenure_months","type":{"kind":"integer"}},{"id":"monthly_spend","type":{"kind":"decimal","scale":2}},{"id":"plan","type":{"kind":"enum","values":[{"value":"basic"},{"value":"pro"}]}},{"id":"region","type":{"kind":"text"}},{"id":"churned","type":{"kind":"boolean"}},{"id":"signed_up","type":{"kind":"timestamp","timezone":"utc"}}],"links":[{"id":"account","target":"sales.Account","cardinality":{"to":"one","from":"many"}}]}"#,
        ),
    )
}

fn churn_payload() -> Value {
    j(
        r#"{"modelId":"sales.churn_model","title":"Churn risk","version":"1.0.0","input":{"kind":"objectType","objectType":"sales.Customer"},"features":["tenure_months","monthly_spend","plan","region"],"target":"churned","outputs":[{"id":"churn_probability","type":{"kind":"decimal","scale":4},"nullable":false},{"id":"risk_band","type":{"kind":"enum","values":[{"value":"low"},{"value":"high"}]},"nullable":true},{"id":"will_churn","type":{"kind":"boolean"},"nullable":false}],"trust":"contract_checked","contracts":[{"id":"probability","output":"churn_probability","rule":{"kind":"range","min":"0","max":"1"}},{"id":"finite","output":"churn_probability","rule":{"kind":"finite"}},{"id":"band","output":"risk_band","rule":{"kind":"oneOf","values":["low","high"]}},{"id":"decided","output":"will_churn","rule":{"kind":"notNull"}}],"method":{"label":"logistic regression","version":"sklearn 1.6"}}"#,
    )
}

fn model(payload: &Value) -> ArtifactEnvelope {
    envelope("sales.churn_model.model", "model", payload)
}

fn with(ptr: &str, value: Value) -> Value {
    let mut p = churn_payload();
    *p.pointer_mut(ptr).expect("member") = value;
    p
}

fn codes(findings: &[norn_checker::Diagnostic]) -> BTreeSet<String> {
    findings
        .iter()
        .filter(|f| f.is_error())
        .map(|f| f.code.as_str().to_owned())
        .collect()
}

fn local_codes(payload: &Value) -> BTreeSet<String> {
    codes(&check_artifact(&model(payload)))
}

fn set_codes(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> BTreeSet<String> {
    codes(&crate::checker_fixture::check_set(candidates, base))
}

fn model_set_codes(candidates: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> BTreeSet<String> {
    set_codes(candidates, base)
        .into_iter()
        .filter(|c| c.starts_with("model."))
        .collect()
}

fn one(code: &str) -> BTreeSet<String> {
    BTreeSet::from([code.to_owned()])
}

fn churn_prediction(prop: Option<(&str, Value)>) -> ArtifactEnvelope {
    let mut props = vec![
        ir::primitive_property("prediction_id", "text"),
        ir::primitive_property("subject", "text"),
        ir::primitive_property("model_version", "text"),
        j(r#"{"id":"churn_probability","type":{"kind":"decimal","scale":4}}"#),
        j(
            r#"{"id":"risk_band","type":{"kind":"enum","values":[{"value":"low"},{"value":"medium"},{"value":"high"}]},"constraints":{"nullable":true}}"#,
        ),
        ir::primitive_property("will_churn", "boolean"),
    ];
    if let Some((id, value)) = prop {
        props.retain(|p| p["id"] != id);
        if !value.is_null() {
            props.push(value);
        }
    }
    entity(
        "sales.ChurnPrediction.entity",
        &json!({"name": "sales.ChurnPrediction", "properties": props}),
    )
}

fn predicting_to(predictions: Value) -> Value {
    let mut p = churn_payload();
    p["predictions"] = predictions;
    p
}

fn markings(mask: &Value) -> ArtifactEnvelope {
    envelope(
        "sales.markings.entity",
        "entity",
        &json!({"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"high","category":"pii.contact","mask":mask},{"id":"finance.internal","label":"Internal","severity":"low","category":"finance","mask":{"kind":"redacted"}}]}),
    )
}

fn marked_customer(marking: &str) -> ArtifactEnvelope {
    let mut p: Value = serde_json::to_value(customer().payload.to_json_value()).expect("payload");
    p["objectType"]["properties"][3]["markings"] = json!([marking]);
    entity("sales.Customer.entity", &p["objectType"])
}

fn refusal(candidates: &[ArtifactEnvelope]) -> Option<String> {
    crate::checker_fixture::check_set(candidates, &[])
        .into_iter()
        .find(|f| f.code.as_str() == "model.law.personal_data_never_trains")
        .map(|f| f.message)
}

fn check_mapped(source: ArtifactEnvelope, mapping_payload: &Value) -> Option<String> {
    let mapping = envelope("crm.contacts.mapping", "mapping", mapping_payload);
    refusal(&[
        account(),
        customer(),
        markings(&json!({"kind": "redacted"})),
        source,
        mapping,
        model(&churn_payload()),
    ])
}

#[test]
fn a_contract_checked_model_over_its_type_is_admitted() {
    assert_eq!(local_codes(&churn_payload()), BTreeSet::new());
    assert_eq!(
        set_codes(&[account(), customer(), model(&churn_payload())], &[]),
        BTreeSet::new()
    );
}

#[test]
fn an_installed_input_type_resolves_and_an_opaque_model_needs_no_contract() {
    let mut p = with("/trust", json!("opaque"));
    let obj = p.as_object_mut().expect("obj");
    obj.remove("contracts");
    obj.remove("target");
    assert_eq!(local_codes(&p), BTreeSet::new());
    assert_eq!(
        set_codes(&[model(&p)], &[account(), customer()]),
        BTreeSet::new()
    );
}

#[test]
fn inherited_extension_and_shared_ref_properties_are_features() {
    let base = entity(
        "sales.Party.entity",
        &j(r#"{"name":"sales.Party","properties":[{"id":"score","type":{"kind":"integer"}}]}"#),
    );
    let lead = entity(
        "sales.Lead.entity",
        &j(
            r#"{"name":"sales.Lead","extends":"sales.Party","properties":[{"id":"grade","type":{"kind":"ref","name":"sales.grade"}}]}"#,
        ),
    );
    let grades = envelope(
        "sales.grades.entity",
        "entity",
        &j(
            r#"{"entityVersion":"2.0","propertyTypes":[{"name":"sales.grade","type":{"kind":"enum","values":[{"value":"a"},{"value":"b"}]}}]}"#,
        ),
    );
    let payload = j(
        r#"{"modelId":"sales.lead_model","title":"Lead","version":"0.1.0","input":{"kind":"objectType","objectType":"sales.Lead"},"features":["score","grade"],"outputs":[{"id":"won","type":{"kind":"boolean"},"nullable":false}],"trust":"opaque","method":{"label":"rules"}}"#,
    );
    assert_eq!(
        model_set_codes(&[lead, model(&payload)], &[base, grades]),
        BTreeSet::new()
    );
}

#[test]
fn an_unknown_input_type_is_refused() {
    let p = with(
        "/input",
        json!({"kind": "objectType", "objectType": "sales.Prospect"}),
    );
    assert_eq!(
        model_set_codes(&[account(), customer(), model(&p)], &[]),
        one("model.admission.unknown_input")
    );
}

#[test]
fn an_unknown_feature_or_target_is_refused() {
    for (ptr, val) in [("/features/3", "lifetime_value"), ("/target", "cancelled")] {
        assert_eq!(
            model_set_codes(&[account(), customer(), model(&with(ptr, json!(val)))], &[]),
            one("model.admission.unknown_feature")
        );
    }
}

#[test]
fn a_link_a_timestamp_or_a_text_target_is_not_an_admitted_kind() {
    for (ptr, val) in [
        ("/features/3", "account"),
        ("/features/3", "signed_up"),
        ("/target", "region"),
    ] {
        let mut p = with(ptr, json!(val));
        if ptr == "/target" {
            p["features"] = json!(["tenure_months", "monthly_spend", "plan"]);
        }
        assert_eq!(
            model_set_codes(&[account(), customer(), model(&p)], &[]),
            one("model.admission.feature_kind"),
            "{ptr}"
        );
    }
}

#[test]
fn the_target_is_never_a_feature() {
    assert_eq!(
        local_codes(&with("/features/3", json!("churned"))),
        one("model.validation.target_in_features")
    );
}

#[test]
fn a_contract_must_fit_its_output() {
    for rule in [
        json!({"kind":"range","min":"0"}),
        json!({"kind":"finite"}),
        json!({"kind":"oneOf","values":["true"]}),
    ] {
        let p = with(
            "/contracts/3",
            json!({"id": "decided", "output": "will_churn", "rule": rule}),
        );
        assert_eq!(
            local_codes(&p),
            one("model.validation.invalid_contract"),
            "{rule}"
        );
    }
    for (ptr, val) in [
        ("/contracts/0/rule", json!({"kind": "range"})),
        (
            "/contracts/0/rule",
            json!({"kind": "range", "min": "2", "max": "1"}),
        ),
        (
            "/contracts/2/rule",
            json!({"kind": "oneOf", "values": ["medium"]}),
        ),
        ("/contracts/2/output", json!("segment")),
    ] {
        assert_eq!(
            local_codes(&with(ptr, val)),
            one("model.validation.invalid_contract"),
            "{ptr}"
        );
    }
}

#[test]
fn contract_checked_trust_needs_a_contract_and_native_trust_is_refused() {
    let mut p = churn_payload();
    p.as_object_mut().expect("obj").remove("contracts");
    assert_eq!(
        local_codes(&p),
        one("model.validation.trust_without_contract")
    );
    for trust in ["native", "proven"] {
        assert_eq!(
            local_codes(&with("/trust", json!(trust))),
            one("model.validation.unsupported_trust")
        );
    }
}

#[test]
fn ids_are_unique_and_well_formed() {
    assert!(
        local_codes(&with(
            "/outputs/2",
            j(r#"{"id":"churn_probability","type":{"kind":"boolean"},"nullable":false}"#)
        ))
        .contains("model.validation.duplicate_id")
    );
    assert_eq!(
        local_codes(&with("/features/1", json!("tenure_months"))),
        one("model.validation.duplicate_id")
    );
    assert_eq!(
        local_codes(&with("/modelId", json!("churn"))),
        one("model.validation.invalid_id")
    );
    assert_eq!(
        local_codes(&with("/features", json!([]))),
        one("model.validation.invalid_payload")
    );
}

#[test]
fn an_output_is_an_inline_scalar_column() {
    for val in [
        json!({"kind": "timestamp", "timezone": "utc"}),
        json!({"kind": "ref", "name": "sales.grade"}),
        json!({"kind": "decimal", "scale": 2, "unitSource": ["unit"]}),
    ] {
        let mut p = with("/outputs/0/type", val.clone());
        p["trust"] = json!("opaque");
        p.as_object_mut().expect("obj").remove("contracts");
        assert_eq!(
            local_codes(&p),
            one("model.validation.invalid_output"),
            "{val}"
        );
    }
}

#[test]
fn an_unknown_member_or_a_free_expression_is_refused() {
    let mut p = churn_payload();
    p.as_object_mut()
        .expect("obj")
        .insert("script".into(), json!("return 1"));
    assert_eq!(local_codes(&p), one("model.validation.invalid_payload"));
    assert_eq!(
        local_codes(&with(
            "/contracts/0/rule",
            json!({"kind": "expression", "source": "x > 0"})
        )),
        one("model.validation.invalid_payload")
    );
}

#[test]
fn a_predictions_type_with_every_output_is_admitted() {
    let p = predicting_to(json!({"objectType": "sales.ChurnPrediction"}));
    assert_eq!(local_codes(&p), BTreeSet::new());
    assert_eq!(
        set_codes(
            &[account(), customer(), churn_prediction(None), model(&p)],
            &[]
        ),
        BTreeSet::new()
    );
    assert_eq!(
        model_set_codes(
            &[model(&p)],
            &[account(), customer(), churn_prediction(None)]
        ),
        BTreeSet::new()
    );
}

#[test]
fn a_predictions_type_that_does_not_fit_the_outputs_is_refused() {
    let pred = predicting_to(json!({"objectType": "sales.ChurnPrediction"}));
    for (prop, val) in [
        ("subject", Value::Null),
        (
            "model_version",
            ir::primitive_property("model_version", "integer"),
        ),
        ("will_churn", Value::Null),
        (
            "churn_probability",
            j(r#"{"id":"churn_probability","type":{"kind":"decimal","scale":2}}"#),
        ),
        (
            "churn_probability",
            ir::primitive_property("churn_probability", "integer"),
        ),
        (
            "risk_band",
            j(
                r#"{"id":"risk_band","type":{"kind":"enum","values":[{"value":"low"}]},"constraints":{"nullable":true}}"#,
            ),
        ),
        (
            "risk_band",
            j(
                r#"{"id":"risk_band","type":{"kind":"enum","values":[{"value":"low"},{"value":"high"}]}}"#,
            ),
        ),
        (
            "will_churn",
            j(r#"{"id":"will_churn","type":{"kind":"boolean"},"constraints":{"nullable":true}}"#),
        ),
    ] {
        assert_eq!(
            model_set_codes(
                &[
                    account(),
                    customer(),
                    churn_prediction(Some((prop, val.clone()))),
                    model(&pred)
                ],
                &[]
            ),
            one("model.admission.prediction_type_mismatch"),
            "{prop}: {val}"
        );
    }
}

#[test]
fn an_unknown_or_malformed_predictions_type_is_refused() {
    assert_eq!(
        model_set_codes(
            &[
                account(),
                customer(),
                model(&predicting_to(json!({"objectType": "sales.Forecast"})))
            ],
            &[]
        ),
        one("model.admission.prediction_type_mismatch")
    );
    assert_eq!(
        local_codes(&predicting_to(json!({"objectType": "forecast"}))),
        one("model.validation.invalid_id")
    );
    assert_eq!(
        local_codes(&predicting_to(
            json!({"objectType": "sales.ChurnPrediction", "writer": "x"})
        )),
        one("model.validation.invalid_payload")
    );
}

#[test]
fn personal_data_never_trains_a_model_unless_pseudonymized_or_dropped() {
    let redacted = json!({"kind": "redacted"});
    let msg = refusal(&[
        account(),
        marked_customer("pii.contact"),
        markings(&redacted),
        model(&churn_payload()),
    ])
    .expect("refused");
    assert!(
        msg.contains("sales.Customer.region")
            && msg.contains("`pii.contact` via sales.Customer.region")
            && msg.contains("pseudonym")
            && msg.contains("dropped"),
        "{msg}"
    );
    assert_eq!(
        refusal(&[
            account(),
            marked_customer("pii.contact"),
            markings(&json!({"kind": "pseudonym", "subject": "Customer"})),
            model(&churn_payload())
        ]),
        None
    );
    let dropped = with(
        "/features",
        json!(["tenure_months", "monthly_spend", "plan"]),
    );
    assert_eq!(
        refusal(&[
            account(),
            marked_customer("pii.contact"),
            markings(&redacted),
            model(&dropped)
        ]),
        None
    );
    assert_eq!(
        refusal(&[
            account(),
            marked_customer("finance.internal"),
            markings(&redacted),
            model(&churn_payload())
        ]),
        None
    );
}

#[test]
fn the_refusal_follows_mapping_lineage_from_a_classified_source_field() {
    let src = envelope(
        "crm.source.source",
        "source_schema",
        &j(
            r#"{"fields":[{"dataset":"contacts","name":"postal_region","ordinal":0,"nativeType":"varchar","typeCandidate":{"type":"string","origin":"declared"},"markings":["pii.contact"]}]}"#,
        ),
    );
    let msg = check_mapped(src, &j(r#"{"format":"norn.mapping/1","maps":[{"id":"customer","source":{"dataset":"contacts"},"target":{"entity":"sales.Customer.entity"},"properties":[{"property":"region","value":"lower(input.postal_region)"}]}]}"#)).expect("lineage refused");
    assert!(msg.contains("crm.source.source: contacts.postal_region → mapping crm.contacts.mapping → sales.Customer.region"), "{msg}");
}

#[test]
fn privacy_3_follows_supertype_and_transitive_interface_inheritance() {
    let redacted = json!({"kind": "redacted"});
    let base_iface = envelope(
        "sales.BaseContact.entity",
        "entity",
        &ir::interface(j(
            r#"{"name":"sales.BaseContact","properties":[{"id":"region","type":{"kind":"text"},"markings":["pii.contact"]}]}"#,
        )),
    );
    let child_iface = envelope(
        "sales.ExtendedContact.entity",
        "entity",
        &ir::interface(j(
            r#"{"name":"sales.ExtendedContact","extends":["sales.BaseContact"],"properties":[]}"#,
        )),
    );
    let iface_cust = entity(
        "sales.Customer.entity",
        &j(
            r#"{"name":"sales.Customer","implements":["sales.ExtendedContact"],"properties":[{"id":"tenure_months","type":{"kind":"integer"}},{"id":"monthly_spend","type":{"kind":"decimal","scale":2}},{"id":"plan","type":{"kind":"enum","values":[{"value":"basic"},{"value":"pro"}]}},{"id":"region","type":{"kind":"text"}},{"id":"churned","type":{"kind":"boolean"}}]}"#,
        ),
    );
    let iface_msg = refusal(&[
        base_iface,
        child_iface,
        iface_cust,
        markings(&redacted),
        model(&churn_payload()),
    ])
    .expect("iface refused");
    assert!(
        iface_msg.contains("sales.BaseContact.region"),
        "{iface_msg}"
    );

    let person = entity(
        "sales.Person.entity",
        &j(
            r#"{"name":"sales.Person","properties":[{"id":"region","type":{"kind":"text"},"markings":["pii.contact"]}]}"#,
        ),
    );
    let sub_cust = entity(
        "sales.Customer.entity",
        &j(
            r#"{"name":"sales.Customer","extends":"sales.Person","properties":[{"id":"tenure_months","type":{"kind":"integer"}},{"id":"monthly_spend","type":{"kind":"decimal","scale":2}},{"id":"plan","type":{"kind":"enum","values":[{"value":"basic"},{"value":"pro"}]}},{"id":"churned","type":{"kind":"boolean"}}]}"#,
        ),
    );
    let super_msg = refusal(&[
        person,
        sub_cust,
        markings(&redacted),
        model(&churn_payload()),
    ])
    .expect("super refused");
    assert!(super_msg.contains("sales.Person.region"), "{super_msg}");
}

#[test]
fn privacy_3_follows_bracket_dynamic_and_when_mapping_reads() {
    let src = envelope(
        "crm.source.source",
        "source_schema",
        &j(
            r#"{"fields":[{"dataset":"contacts","name":"postal_region","ordinal":0,"nativeType":"varchar","typeCandidate":{"type":"string","origin":"declared"},"markings":["pii.contact"]},{"dataset":"contacts","name":"tier","ordinal":1,"nativeType":"varchar","typeCandidate":{"type":"string","origin":"declared"}}]}"#,
        ),
    );
    for expr in ["input['postal_region']", "input[tier]"] {
        let msg = check_mapped(src.clone(), &json!({"format":"norn.mapping/1","maps":[{"id":"customer","source":{"dataset":"contacts"},"target":{"entity":"sales.Customer.entity"},"properties":[{"property":"region","value":expr}]}]})).expect("refused");
        assert!(msg.contains("contacts.postal_region"), "{msg}");
    }
    let when_msg = check_mapped(src.clone(), &j(r#"{"format":"norn.mapping/1","maps":[{"id":"customer","source":{"dataset":"contacts"},"target":{"entity":"sales.Customer.entity"},"when":"input['postal_region'] != ''","properties":[{"property":"region","value":"input.tier"}]}]}"#)).expect("when refused");
    assert!(when_msg.contains("contacts.postal_region"), "{when_msg}");
    assert_eq!(
        check_mapped(
            src,
            &j(
                r#"{"format":"norn.mapping/1","maps":[{"id":"customer","source":{"dataset":"contacts"},"target":{"entity":"sales.Customer.entity"},"subject":"input.postal_region","sourceRecord":"input.postal_region","properties":[{"property":"region","value":"input.tier"}]}]}"#
            )
        ),
        None
    );
}

#[test]
fn privacy_3_follows_nested_property_dataset_where_and_parent_field() {
    let src = envelope(
        "crm.source.source",
        "source_schema",
        &j(
            r#"{"fields":[{"dataset":"contacts","name":"phones","ordinal":0,"nativeType":"json","typeCandidate":{"type":"json","origin":"declared"}},{"dataset":"contact_phones","name":"number","ordinal":0,"nativeType":"varchar","typeCandidate":{"type":"string","origin":"declared"},"markings":["pii.contact"]},{"dataset":"contact_phones","name":"kind","ordinal":1,"nativeType":"varchar","typeCandidate":{"type":"string","origin":"declared"}}]}"#,
        ),
    );
    for (val, cond) in [
        ("input.number", "input.kind == 'mobile'"),
        ("input.kind", "input.number != ''"),
    ] {
        let msg = check_mapped(src.clone(), &json!({"format":"norn.mapping/1","maps":[{"id":"customer","source":{"dataset":"contacts"},"target":{"entity":"sales.Customer.entity"},"properties":[{"property":"region","value":val,"nested":{"dataset":"contact_phones","field":"phones","where":cond}}]}]})).expect("nested refused");
        assert!(msg.contains("contact_phones.number"), "{msg}");
    }
}
