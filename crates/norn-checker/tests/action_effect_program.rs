#![allow(
    clippy::expect_used,
    clippy::needless_pass_by_value,
    missing_docs,
    reason = "integration-test crate"
)]

use crate::ir_fixture as ir;
use norn_checker::ArtifactValidation;
use norn_ir::{
    ArtifactEnvelope, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance, ProvenanceSource,
    SUPPORTED_IR_VERSION, ScopeRef,
};
use serde_json::json;

fn action_artifact(effect_program: serde_json::Value) -> ArtifactEnvelope {
    ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.to_string(),
        artifact_id: "custom.record.upsert".to_string(),
        namespace: "custom".to_string(),
        name: "UpsertCustomRecord".to_string(),
        version: "1.0.0".to_string(),
        lifecycle: ArtifactLifecycle::Proposed,
        scope: ScopeRef {
            org_id: Some("org_demo".to_string()),
            tenant_id: None,
            workspace_id: Some("workspace_demo".to_string()),
            environment_id: Some("test".to_string()),
            business_unit_id: None,
        },
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: None,
            actor_id: Some("author_1".to_string()),
            created_at: None,
        },
        payload: ArtifactPayload::Action(
            serde_json::from_value(serde_json::json!({
                "actionId": "custom.record.upsert",
                "scopeRequired": ["orgId", "workspaceId", "environmentId"],
                "idempotent": true,
                "ledgered": true,
                "inputSchema": ir::closed_schema(json!({
                        "objectId": { "type": "string" },
                        "value": { "type": "integer" }
                    }), &["objectId", "value"]),
                "outputSchema": ir::empty_schema(),
                "effectProgram": effect_program
            }))
            .expect("Action payload should convert to Norn JSON"),
        ),
    }
}

#[test]
fn effect_program_rejects_unknown_operations_fields_and_unbound_object_id() {
    let unknown_operation = action_artifact(serde_json::json!({
        "kind": "run_sql",
        "objectIdField": "missingId",
        "objectKind": "custom.Record",
        "entityArtifactId": "custom.entity.record",
        "entityArtifactVersion": "1.0.0",
        "sql": "UPDATE authority"
    }));
    let diagnostics = unknown_operation
        .validate()
        .expect_err("unknown authority operations must fail closed");

    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "action.validation.invalid_effect_program"
            && diagnostic.path.as_deref() == Some("payload.effectProgram.sql")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "action.validation.invalid_effect_program"
            && diagnostic.path.as_deref() == Some("payload.effectProgram.objectIdField")
    }));
}

fn upsert() -> serde_json::Value {
    serde_json::json!({
        "kind": "upsert_input_object",
        "objectIdField": "objectId",
        "objectKind": "custom.Record",
        "entityArtifactId": "custom.entity.record",
        "entityArtifactVersion": "1.0.0"
    })
}

/// `upsert` with `member` set to `value`.
#[allow(clippy::indexing_slicing, reason = "test-only fixture edit")]
fn upsert_with(member: &str, value: serde_json::Value) -> serde_json::Value {
    let mut program = upsert();
    program[member] = value;
    program
}

/// Labels are display-only. The parsed input type, which every
/// behaviour-defining check and identity derives from, is the same with or
/// without them.
#[test]
fn a_relabelled_input_parses_to_the_same_type() {
    let plain: norn_ir::JsonValue = serde_json::from_value(ir::closed_schema(
        json!({ "kind": { "type": "string", "enum": ["a", "b"] } }),
        &["kind"],
    ))
    .expect("schema");
    let labelled: norn_ir::JsonValue = serde_json::from_value(serde_json::json!({
        "type": "object", "required": ["kind"], "additionalProperties": false,
        "title": "Choice", "x-norn": { "groups": [{ "id": "g", "title": "G", "fields": ["/kind"] }] },
        "properties": { "kind": { "type": "string", "enum": ["a", "b"], "title": "Kind", "description": "Which one" } } }))
    .expect("schema");
    assert_eq!(
        norn_expr::schema::Schema::parse_action(&plain, "input"),
        norn_expr::schema::Schema::parse_action(&labelled, "input")
    );
    assert!(norn_expr::schema::Schema::parse_action(&labelled, "input").is_ok());
}
