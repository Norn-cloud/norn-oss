#![cfg(test)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "kernel proof assertions"
)]
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionRoot, RuntimeValue};
use serde_json::json;

use crate::cell_host::{
    CellCommit, FactExpectation, FactKey, FactMutation, FactVersion, FactWrite, JsonObject,
    LinkKey, LinkReadExpectation, LinkReadTarget, PredicateQuery, PredicateReadExpectation,
    PredicateReadMember,
};
use crate::decision_commit::{DecisionTurn, TypeCatalog};
use crate::observations::{LogicalTime, World};

use super::approval::{PreparedCommit, bind_approved_intent};
use super::{
    ACTION_CALL_TYPE, ActionCall, ActionParameterPin, ActionReferenceReads, ActionRefusal,
};

#[test]
fn exact_action_decimal_wire_matches_the_integer_reference() {
    use norn_testkit::hegel::{Hegel, Settings, generators as gs};
    Hegel::new(|tc| {
        let coefficient = tc.draw(gs::integers::<i64>());
        let fraction = tc.draw(gs::integers::<u8>().max_value(99));
        let text = format!("{coefficient}.{fraction:02}");
        let wire =
            serde_json::from_str(r#"{"type":"number","nornType":{"kind":"decimal","scale":2}}"#)
                .unwrap();
        let schema = norn_expr::schema::Schema::parse_action(&wire, "amount").unwrap();
        let decoded = schema
            .decode_action_input(RuntimeValue::String(text.clone()), "amount")
            .unwrap();
        let expected = if fraction == 0 {
            coefficient.to_string()
        } else {
            text.trim_end_matches('0').to_owned()
        };
        assert_eq!(decoded.as_decimal().unwrap().canonical(), expected);
    })
    .settings(Settings::new().test_cases(64).database(None))
    .run();
}

#[test]
#[rustfmt::skip]
fn reference_proof_rejects_changed_outputs_and_keeps_added_guards_full() {

norn_testkit::finite::check_property(["a", "actor-42", "tenant:other", "é"], |customer| {
        let reference = FactExpectation { key: FactKey::new("example.Customer", customer), expected: FactVersion(1) };
    let commit = CellCommit::<(), (), ()> {
        reads: vec![reference.clone()],
        writes: vec![FactWrite { key: FactKey::new("example.Order", "order"), expected: FactVersion(0), mutation: FactMutation::Put { values: JsonObject::new() } }],
        ..CellCommit::empty()
    };
    let proof = || ActionReferenceReads {
        reads: commit.reads.clone(), references: commit.reads.clone(),
        property_reads: vec![(reference.clone(), vec!["contact".to_owned()])],
        lineage: None, writes: commit.writes.clone(), links: Vec::new(), link_reads: Vec::new(),
        predicate_reads: Vec::new(), event_count: 0, effect_count: 0,
        laws_digest: ActionReferenceReads::governing_laws_digest(&[]).expect("digest"),
        cleared_link_markings: BTreeSet::new(),
    };
    let mut changed = commit.clone();
    changed.writes[0].mutation = FactMutation::Put { values: BTreeMap::from([("copiedContact".to_owned(), RuntimeValue::String("private".to_owned()))]) };
    assert!(!proof().validates(&changed));
    changed = commit.clone();
    changed.reads[0].expected = FactVersion(2);
    assert!(!proof().validates(&changed));
    let mut guarded = commit.clone();
    let guarded_proof = proof().with_read_guards(&mut guarded, std::slice::from_ref(&reference)).expect("additional full guard");
    assert!((guarded_proof.reference_reads().is_empty(), guarded_proof.property_reads().is_empty(), guarded_proof.validates(&guarded)) == (true, true, true));
    let mismatch = FactExpectation { key: commit.reads[0].key.clone(), expected: FactVersion(3) };
    assert!(proof().with_read_guards(&mut commit.clone(), &[mismatch]).is_none());
    });
}

#[test]
fn receipt_pins_merge_with_writes_by_canonical_identity() -> Result<(), serde_json::Error> {
    let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([
        {"name":"receipt.Base"},{"name":"receipt.Child","extends":"receipt.Base"}
    ]))?;
    let catalog = TypeCatalog::new(&types);
    let writes = [FactWrite {
        key: FactKey::new("receipt.Child", "k"),
        expected: FactVersion(3),
        mutation: FactMutation::Put {
            values: JsonObject::new(),
        },
    }];
    norn_testkit::finite::check_property(0..=6, |version| {
        for id in ["k", "other"] {
            let result = if id != "k" {
                Some(true)
            } else if version == 3 {
                Some(false)
            } else {
                None
            };
            let pin = FactExpectation {
                key: FactKey::new("receipt.Base", id),
                expected: FactVersion(version),
            };
            let mut reads = Vec::new();
            let merged = super::receipt::merge_receipt_pins::<()>(
                &catalog,
                std::slice::from_ref(&pin),
                &writes,
                &mut reads,
            );
            match result {
                Some(added) => {
                    assert!(merged.is_ok());
                    assert_eq!(reads, if added { vec![pin] } else { Vec::new() });
                }
                None => {
                    assert!(
                        matches!(merged,Err(ActionRefusal::StalePreconditionRead { key,link:None }) if key == pin.key)
                    );
                    assert_eq!(reads, []);
                }
            }
        }
    });
    Ok(())
}

#[rustfmt::skip]
#[test]
fn approved_intent_binds_each_piece_of_decision_evidence() {
    let action: ActionRoot = serde_json::from_str(
        r#"{"actionId":"test.bind","scopeRequired":[],"idempotent":true,"ledgered":true,
          "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
          "outputSchema":{"type":"object","properties":{},"additionalProperties":false}}"#,
    )
    .expect("action");
    let call = ActionCall {
        action: &action, action_artifact_id: "test.bind.action", action_version: "1.0.0",
        scope: BTreeMap::new(), actor: "operator".into(), approved_intent: None,
        input: JsonObject::new(), idempotency_key: "bind-1".into(), object_type: None, trace: None,
        turn: DecisionTurn { id: "turn-bind".into(), now: LogicalTime::from_millis(1000), world: World::Main, consumes: None },
    };
    let setting = FactKey::new("test.Setting", "S-1");
    let target = FactKey::new("test.Order", "O-1");
    let record = FactKey::new(ACTION_CALL_TYPE, "test.bind/bind-1");
    let base = PreparedCommit { target: &target, effective_input: &call.input, record: &record, consumes: None, parameter_pins: &[], reads: &[], link_reads: &[], predicate_reads: &[], writes: &[], links: &[], effects: &[], quantity: None };
    let fixtures = [None, Some(0), Some(1), Some(2), Some(3)].map(|changed| {
        let v = |i| 1 + u64::from(changed == Some(i));
        let parameter = [ActionParameterPin { entry: "rate".into(), setting_key: "test.rate".into(), effective_at: "2026-06-30T00:00:00Z".into(), setting: setting.clone(), version: v(0), digest: format!("sha256:{}", "0".repeat(64)) }];
        let fact = [FactExpectation { key: setting.clone(), expected: FactVersion(v(1)) }];
        let link = [LinkReadExpectation { source: setting.clone(), link: "owner".into(), targets: vec![LinkReadTarget { key: LinkKey::new(setting.clone(), "owner", FactKey::new("test.Owner", "W-1")), version: FactVersion(v(2)) }] }];
        let predicate = [PredicateReadExpectation { predicate: PredicateQuery { object_type: setting.object_type.clone(), filter: BTreeMap::new(), window: None }, members: vec![PredicateReadMember { key: setting.clone(), version: FactVersion(v(3)) }] }];
        (parameter, fact, link, predicate)
    });
    let preparations = fixtures.each_ref().map(|(pins, reads, links, predicates)| PreparedCommit { parameter_pins: pins, reads, link_reads: links, predicate_reads: predicates, ..base });
    let digests: Vec<String> = preparations.iter().map(|decided| {
        let mut slot = None;
        assert!(matches!(bind_approved_intent::<()>(&call, decided, Some(&mut slot)), Err(ActionRefusal::TargetNotFound)));
        slot.map(|intent| intent.digest).expect("captured")
    }).collect();
    assert_eq!(digests.iter().collect::<BTreeSet<_>>().len(), preparations.len());
    let approved = ActionCall { approved_intent: digests.first().cloned(), ..call.clone() };
    norn_testkit::finite::check_property(preparations.iter().enumerate(), |(index, decided)| {
        let bound = bind_approved_intent::<()>(&approved, decided, None);
        if index == 0 { assert!(bound.is_ok(), "{bound:?}"); } else { assert!(matches!(bound, Err(ActionRefusal::ApprovedIntentChanged)), "{index}: {bound:?}"); }
    });
}

#[rustfmt::skip]
#[test]
fn create_slice_property_reads_fail_closed_for_opaque_dependencies() {

norn_testkit::finite::check_property(["a", "actor-42", "tenant:other", "é"], |leave| {
        let types: Vec<norn_ir::ObjectTypeDef> = serde_json::from_value(json!([
        {"name":"hr.Person","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"national_id","type":{"kind":"text"}}]},
        {"name":"hr.Employee","extends":"hr.Person","properties":[{"id":"summary","type":{"kind":"text"},"constraints":{"maxLength":350000},"computed":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":350000},"op":{"kind":"read","path":{"alias":"self","property":"national_id"}}}],"result":0}}}]},
        {"name":"hr.LeaveRequest","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"days","type":{"kind":"integer"}}],"links":[{"id":"employee","target":"hr.Person","inverse":"leave_requests","cardinality":{"to":"one","from":"many"}}]}
    ])).expect("types");
    let provenance = json!({"source":"system","sourcePath":"test"});
    let law = serde_json::from_value(json!({
        "artifactId":"hr.person_leave_cap.law","version":"1.0.0","kind":"law","name":"cap","namespace":"hr","irVersion":"0.1","lifecycle":"draft","dependencies":[],"scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":provenance,
        "payload":{"id":"person_leave_cap","lawVersion":"0.1","modality":{"kind":"always"},"owner":"hr","provenance":provenance,"rationale":"cap","response":{"kind":"predicate","expression":"sum(map(self.leave_requests, #.days)) <= 30"},"scope":{"objectTypes":["hr.Person"],"root":{"kind":"entity","id":"hr.Person"}},"severity":"error","subject":"hr.Person"}
    })).expect("law");
    let mut scoped_link = json!({"link":"employee","targetType":"hr.Employee","targetIdField":"employee_id"});
    scoped_link["source"] = json!({"objectType":"hr.LeaveRequest","idField":"id"});
    let target = FactKey::new("hr.LeaveRequest", leave);
    for (guard, ty, links, laws) in [
        (Some("slice.emp != null"), "hr.Employee", json!([]), &[][..]),
        (Some("slice.emp.summary != ''"), "hr.Employee", json!([]), &[][..]),
        (None, "hr.Employee", json!([scoped_link]), &[][..]),
        (None, "hr.Person", json!([{"link":"employee","targetType":"hr.Person","targetIdField":"employee_id"}]), std::slice::from_ref(&law)),
    ] {
        let catalog = TypeCatalog::new(&types).with_governing_laws(laws);
        let guards: Vec<_> = guard.into_iter().collect();
        let action = serde_json::from_value(json!({
            "actionId":"hr.submit_leave","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
            "inputSchema":{"type":"object","additionalProperties":false,"required":["id","employee_id","days"],"properties":{"id":{"type":"string"},"employee_id":{"type":"string"},"days":{"type":"integer"}}},
            "outputSchema":{"type":"object","additionalProperties":false,"properties":{}},
            "slice":[{"name":"emp","objectType":ty,"key":{"property":{"from":"input","property":"employee_id"}}}],"preconditions":guards,"createLinks":links,
            "effectProgram":{"kind":"upsert_input_object","objectIdField":"id","objectKind":"hr.LeaveRequest","entityArtifactId":"hr.LeaveRequest.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}}
        })).expect("action");
        assert!(super::receipt::create_slice_property_reads(&catalog, &action, &target).is_none());
    }
    });
}
