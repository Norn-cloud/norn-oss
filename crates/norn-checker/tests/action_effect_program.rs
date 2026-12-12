#![allow(
    clippy::expect_used,
    clippy::needless_pass_by_value,
    missing_docs,
    reason = "integration-test crate"
)]

use crate::ir_fixture as ir;
use norn_checker::ArtifactValidation;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

fn action_artifact(effect_program: serde_json::Value) -> ArtifactEnvelope {
    let mut value: Value =
        serde_json::from_str(include_str!("fixtures/action_effect_program.json"))
            .expect("effect program fixture");
    *value
        .pointer_mut("/payload/effectProgram")
        .expect("effect program slot") = effect_program;
    serde_json::from_value(value).expect("Action envelope should convert to Norn IR")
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
