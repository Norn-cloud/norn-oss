//! PR-A structural admission proofs:
//! - ACTION-CLOCK-1 (`clock.nowIso` / `clock.nowMillis` in `derive`)
//! - ACTION-SLICE-DERIVE-1 (post-slice `derive` + no-cycle refusal into slice keys)
//! - TRANSITION-PATCH-1 (`fire_transition` `setFields`)
//! - ORIGIN-DATAFLOW-1 (`origin` and `immutableAfterCreate`, including subtype tightening)

use crate::ir_fixture as ir;
use std::collections::BTreeSet;

use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};

#[allow(clippy::expect_used, reason = "integration test fixture helper")]
fn envelope(kind: &str, artifact_id: &str, name: &str, payload: &Value) -> ArtifactEnvelope {
    serde_json::from_value(
        ir::Envelope::draft(artifact_id, kind, "test", name, "1.0.0")
            .scoped(ir::scope("org_test", "dev"))
            .authored(Some("test/pr_a.ts"))
            .payload(payload.clone()),
    )
    .expect("envelope decodes")
}

/// A ledgered, idempotent `test.<stem>` action (artifact `test.<stem>.action`)
/// requiring `orgId` and `environmentId`, with a closed empty output, plus `members`.
fn action(stem: &str, title: &str, members: Value) -> ArtifactEnvelope {
    let mut payload = json!({
        "actionId": format!("test.{stem}"), "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true, "ledgered": true, "outputSchema": ir::empty_schema()
    });
    if let (Some(object), Value::Object(members)) = (payload.as_object_mut(), members) {
        object.extend(members);
    }
    envelope("action", &format!("test.{stem}.action"), title, &payload)
}

fn upsert_effect(kind: &str, mode: &str) -> Value {
    json!({
        "kind": "upsert_input_object", "objectKind": kind, "objectIdField": "id",
        "entityArtifactId": format!("{kind}.entity"), "entityArtifactVersion": "1.0.0",
        "writeMode": { "kind": mode }
    })
}

fn transition_effect(kind: &str, transition: &str, extra: Value) -> Value {
    let mut obj = json!({
        "kind": "fire_transition", "objectKind": kind, "objectIdField": "id",
        "entityArtifactId": format!("{kind}.entity"), "entityArtifactVersion": "1.0.0",
        "lifecycle": "state", "transition": transition
    });
    if let (Some(map), Value::Object(extra)) = (obj.as_object_mut(), extra) {
        map.extend(extra);
    }
    obj
}

fn payout_entity() -> ArtifactEnvelope {
    envelope(
        "entity",
        "test.Payout.entity",
        "Payout",
        &ir::entity(json!({
            "name": "test.Payout",
            "properties": [
                ir::primitive_property("id", "text"),
                { "id": "payslip_id", "type": { "kind": "text" }, "immutableAfterCreate": true },
                { "id": "generation", "type": { "kind": "integer" }, "origin": "derived", "default": "1" },
                { "id": "stamped_at", "type": { "kind": "timestamp", "timezone": "utc" }, "origin": "clock" },
                { "id": "last_evidence_digest", "type": { "kind": "text" }, "origin": "receipt", "default": "" },
                { "id": "provider_tx", "type": { "kind": "text" }, "origin": "receipt", "constraints": { "nullable": true } },
                { "id": "state", "type": ir::enum_type(&["requested", "failed", "succeeded"]), "default": "requested" },
                { "id": "created_by", "type": { "kind": "text" }, "protected": true, "origin": "actor" }
            ],
            "identity": [ir::object_type("primary", json!(["id"]))],
            "lifecycles": [ir::lifecycle("state", &["requested"], &["succeeded"], json!([
                ir::transition("confirm", &["requested"], "succeeded"),
                ir::transition("fail", &["requested"], "failed"),
                ir::transition("retry", &["failed"], "requested")
            ]))]
        })),
    )
}

fn check(artifacts: &[ArtifactEnvelope]) -> Vec<String> {
    let registry = BTreeSet::<PropertyTypeName>::new();
    check_artifact_set(
        artifacts,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        },
    )
    .into_iter()
    .map(|d| format!("{}: {}", d.code.as_str(), d.message))
    .collect()
}

fn create_payout_action() -> ArtifactEnvelope {
    action(
        "payout.create",
        "Create payout",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" }, "payslip_id": { "type": "string" }, "generation": { "type": "integer" }, "stamped_at": { "type": "string" }, "created_by": { "type": "string" } }), &["id", "payslip_id", "generation", "stamped_at", "created_by"]),
            "derive": [
                { "field": "created_by", "expression": "actor.subjectId", "inputRequired": false },
                { "field": "stamped_at", "expression": "clock.nowIso", "inputRequired": false },
                { "field": "generation", "expression": "1", "inputRequired": false }
            ],
            "writes": [{ "entityKind": "test.Payout", "change": "created" }],
            "effectProgram": upsert_effect("test.Payout", "create_only")
        }),
    )
}

fn retry_payout_action() -> ArtifactEnvelope {
    action(
        "payout.retry",
        "Retry failed payout",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" }, "next_generation": { "type": "integer" } }), &["id", "next_generation"]),
            "slice": [{ "name": "instruction", "objectType": "test.Payout", "key": { "property": { "from": "input", "property": "id" } } }],
            "derive": [{ "field": "next_generation", "expression": "slice.instruction.generation + 1", "inputRequired": false }],
            "preconditions": ["input.next_generation > 1"],
            "writes": [{ "entityKind": "test.Payout", "change": "modified" }],
            "effectProgram": transition_effect("test.Payout", "retry", json!({ "setFields": { "generation": "next_generation" } }))
        }),
    )
}

fn confirm_payout_action() -> ArtifactEnvelope {
    action(
        "payout.confirm",
        "Confirm payout",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" }, "receipt": { "type": "string" } }), &["id", "receipt"]),
            "writes": [{ "entityKind": "test.Payout", "change": "modified" }],
            "effectProgram": transition_effect("test.Payout", "confirm", json!({
                "acceptReceipt": { "referenceField": "receipt", "manifestDigest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "digestProperty": "last_evidence_digest", "resultBindings": { "provider_tx": "tx_id" } }
            }))
        }),
    )
}

#[test]
fn admits_clock_origin_post_slice_derive_and_transition_set_fields() {
    assert_eq!(
        check(&[
            payout_entity(),
            create_payout_action(),
            retry_payout_action(),
            confirm_payout_action(),
        ]),
        Vec::<String>::new()
    );
}

#[test]
fn refuses_origin_violations_and_immutable_updates() {
    let bad_upsert = action(
        "payout.bad_update",
        "Bad update",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" }, "payslip_id": { "type": "string" }, "generation": { "type": "integer" }, "stamped_at": { "type": "string" }, "last_evidence_digest": { "type": "string" } }), &["id", "payslip_id", "generation", "stamped_at", "last_evidence_digest"]),
            "writes": [{ "entityKind": "test.Payout", "change": "modified" }],
            "effectProgram": upsert_effect("test.Payout", "update_only")
        }),
    );
    let errs = check(&[payout_entity(), bad_upsert]);
    for needle in [
        "immutableAfterCreate",
        "origin `clock`",
        "origin `derived`",
        "origin `receipt`",
    ] {
        assert!(errs.iter().any(|e| e.contains(needle)), "{errs:?}");
    }
}

#[test]
fn refuses_slice_key_cycles_in_post_slice_derive() {
    let cyclic = action(
        "payout.cyclic",
        "Cyclic slice derive",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" } }), &["id"]),
            "slice": [{ "name": "instruction", "objectType": "test.Payout", "key": { "property": { "from": "input", "property": "id" } } }],
            "derive": [{ "field": "id", "expression": "slice.instruction.payslip_id", "inputRequired": true }],
            "writes": [{ "entityKind": "test.Payout", "change": "modified" }],
            "effectProgram": transition_effect("test.Payout", "retry", json!({}))
        }),
    );
    let cycle_errs = check(&[payout_entity(), cyclic]);
    assert!(
        cycle_errs
            .iter()
            .any(|e| e.contains("post-slice derivation cannot write input field")),
        "{cycle_errs:?}"
    );
}

#[test]
fn enforces_subtype_origin_inheritance_and_caller_taint() {
    let wire_subtype = envelope(
        "entity",
        "test.WirePayout.entity",
        "WirePayout",
        &ir::entity(json!({
            "name": "test.WirePayout", "extends": "test.Payout",
            "properties": [
                { "id": "payslip_id", "type": { "kind": "text" }, "constraints": { "minLength": 1 } },
                { "id": "stamped_at", "type": { "kind": "timestamp", "timezone": "utc" } }
            ]
        })),
    );
    let subtype_spoof = action(
        "wire.spoof",
        "Subtype spoof",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" }, "payslip_id": { "type": "string" }, "stamped_at": { "type": "string" } }), &["id", "payslip_id", "stamped_at"]),
            "writes": [{ "entityKind": "test.WirePayout", "change": "modified" }],
            "effectProgram": upsert_effect("test.WirePayout", "update_only")
        }),
    );
    let subtype_errs = check(&[payout_entity(), wire_subtype, subtype_spoof]);
    for needle in ["immutableAfterCreate", "origin `clock`"] {
        assert!(
            subtype_errs.iter().any(|e| e.contains(needle)),
            "{subtype_errs:?}"
        );
    }
}

#[test]
fn refuses_caller_passthrough_reserved_clock_and_bad_set_fields_type() {
    let passthrough_derived = action(
        "payout.passthrough",
        "Passthrough derived",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" }, "caller_gen": { "type": "integer" }, "generation": { "type": "integer" } }), &["id", "caller_gen", "generation"]),
            "derive": [{ "field": "generation", "expression": "input.caller_gen", "inputRequired": false }],
            "writes": [{ "entityKind": "test.Payout", "change": "created" }],
            "effectProgram": upsert_effect("test.Payout", "create_only")
        }),
    );
    let passthrough_errs = check(&[payout_entity(), passthrough_derived]);
    assert!(
        passthrough_errs
            .iter()
            .any(|e| e.contains("origin `derived`")),
        "{passthrough_errs:?}"
    );

    let bad_clock_and_patch = action(
        "payout.bad_patch",
        "Bad clock and patch",
        json!({
            "inputSchema": ir::closed_schema(json!({ "id": { "type": "string" }, "clock": { "type": "string" }, "wrong_type": { "type": "string" } }), &["id", "wrong_type"]),
            "writes": [{ "entityKind": "test.Payout", "change": "modified" }],
            "effectProgram": transition_effect("test.Payout", "retry", json!({ "setFields": { "generation": "wrong_type" } }))
        }),
    );
    let patch_errs = check(&[payout_entity(), bad_clock_and_patch]);
    for needle in [
        "reserves actor, approved, and clock",
        "incompatible with the target property",
    ] {
        assert!(
            patch_errs.iter().any(|e| e.contains(needle)),
            "{patch_errs:?}"
        );
    }
}

#[test]
fn refuses_base_action_writing_subtype_tightened_member() {
    for (label, stem, sub, field, base_property, sub_property, input, expected) in [
        (
            "subtype-tightened clock origin",
            "Doc",
            "AuditedDoc",
            "stamped_at",
            json!({ "id": "stamped_at", "type": { "kind": "timestamp", "timezone": "utc" } }),
            json!({ "id": "stamped_at", "type": { "kind": "timestamp", "timezone": "utc" }, "origin": "clock" }),
            "caller_ts",
            "origin `clock`",
        ),
        (
            "subtype-tightened protected property",
            "Note",
            "SealedNote",
            "memo",
            ir::primitive_property("memo", "text"),
            json!({ "id": "memo", "type": { "kind": "text" }, "protected": true }),
            "memo_in",
            "protected property",
        ),
    ] {
        let lower = stem.to_lowercase();
        let base_kind = format!("test.Base{stem}");
        let base = envelope(
            "entity",
            &format!("{base_kind}.entity"),
            &format!("Base{stem}"),
            &ir::entity(json!({
                "name": base_kind,
                "properties": [ir::primitive_property("id", "text"), base_property, { "id": "state", "type": ir::enum_type(&["open", "closed"]), "default": "open" }],
                "identity": [ir::object_type("primary", json!(["id"]))],
                "lifecycles": [ir::lifecycle("state", &["open"], &["closed"], json!([ir::transition("close", &["open"], "closed")]))]
            })),
        );
        let subtype = envelope(
            "entity",
            &format!("test.{sub}.entity"),
            sub,
            &ir::entity(
                json!({ "name": format!("test.{sub}"), "extends": base_kind, "properties": [sub_property] }),
            ),
        );
        let base_close = action(
            &format!("base_{lower}.close"),
            &format!("Close base {lower}"),
            json!({
                "inputSchema": { "type": "object", "additionalProperties": false, "properties": { "id": { "type": "string" }, input: { "type": "string" } }, "required": ["id", input] },
                "writes": [{ "entityKind": base_kind, "change": "modified" }],
                "effectProgram": transition_effect(&base_kind, "close", json!({ "setFields": { field: input } }))
            }),
        );
        let errs = check(&[base, subtype, base_close]);
        let subtype_name = format!("test.{sub}");
        assert!(
            errs.iter()
                .any(|e| e.contains(expected) && e.contains(subtype_name.as_str())),
            "{label}: base action writing a {label} must fail closed: {errs:?}"
        );
    }
}

#[test]
fn refuses_approval_policy_gating_clock_deriving_action() {
    let approval = envelope(
        "policy",
        "test.payout.approval.policy",
        "Payout approval",
        &json!({ "policyId": "test.payout.approval", "appliesTo": "test.payout.create", "reviewRequiredWhen": "always", "approvalRoles": ["finance_approver"] }),
    );
    let errs = check(&[payout_entity(), create_payout_action(), approval]);
    assert!(
        errs.iter().any(|e| e.contains("derives from `clock`")),
        "approval policy gating a clock-deriving action must be refused at admission: {errs:?}"
    );
}
