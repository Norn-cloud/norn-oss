use std::collections::BTreeSet;

use norn_checker::{ArtifactValidation, EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};

#[allow(clippy::expect_used, reason = "fixture decode")]
fn envelope(kind: &str, artifact_id: &str, name: &str, payload: &Value) -> ArtifactEnvelope {
    serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": artifact_id,
        "kind": kind,
        "namespace": "test",
        "name": name,
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": { "orgId": "org_test", "environmentId": "dev" },
        "provenance": { "source": "authoring_sdk", "sourcePath": "test/interval.ts" },
        "dependencies": [],
        "payload": payload
    }))
    .expect("envelope decodes")
}

fn shift_entity() -> ArtifactEnvelope {
    envelope(
        "entity",
        "test.Shift.entity",
        "Shift",
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "test.Shift",
                "properties": [
                    { "id": "id", "type": { "kind": "text" } },
                    { "id": "label", "type": { "kind": "text" } },
                    { "id": "starts_at", "type": { "kind": "timestamp", "timezone": "offset" } },
                    { "id": "ends_at", "type": { "kind": "timestamp", "timezone": "offset" } },
                    { "id": "on_date", "type": { "kind": "date" } }
                ],
                "identity": [{ "name": "primary", "properties": ["id"] }]
            }
        }),
    )
}

fn reschedule_payload(interval: &Value) -> Value {
    json!({
        "actionId": "test.shift.reschedule",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "id": { "type": "string" },
                "label": { "type": "string" },
                "starts_at": { "type": "string" },
                "ends_at": { "type": "string" },
                "on_date": { "type": "string" }
            },
            "required": ["id", "label", "starts_at", "ends_at", "on_date"]
        },
        "outputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
        "writes": [
            { "entityKind": "test.Shift", "change": "created" },
            { "entityKind": "test.Shift", "change": "modified" }
        ],
        "effectProgram": {
            "kind": "upsert_input_object",
            "objectKind": "test.Shift",
            "objectIdField": "id",
            "entityArtifactId": "test.Shift.entity",
            "entityArtifactVersion": "1.0.0"
        },
        "interval": interval
    })
}

fn action(payload: &Value) -> ArtifactEnvelope {
    envelope(
        "action",
        "test.shift.reschedule.action",
        "Reschedule shift",
        payload,
    )
}

fn set_findings(payload: &Value) -> Vec<String> {
    let registry = BTreeSet::<PropertyTypeName>::new();
    check_artifact_set(
        &[shift_entity(), action(payload)],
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

fn bound(input: &str, property: &str) -> Value {
    json!({ "input": input, "property": property })
}

#[test]
fn a_binding_to_the_written_timestamps_is_admitted() {
    let findings = set_findings(&reschedule_payload(&json!({
        "start": bound("starts_at", "starts_at"),
        "end": bound("ends_at", "ends_at")
    })));
    assert_eq!(findings, Vec::<String>::new());
}

#[test]
fn invalid_interval_bindings_are_refused() {
    let cases = [
        (
            json!({ "start": bound("starts_at", "starts_at"), "end": bound("missing", "ends_at") }),
            "input \"missing\" must be a required string input",
        ),
        (
            json!({ "start": bound("starts_at", "starts_at"), "end": bound("ends_at", "finishes_at") }),
            "does not write property \"finishes_at\"",
        ),
        (
            json!({ "start": bound("label", "label"), "end": bound("ends_at", "ends_at") }),
            "property \"label\" must be a timestamp or a date",
        ),
        (
            json!({ "start": bound("on_date", "on_date"), "end": bound("ends_at", "ends_at") }),
            "both be timestamps or both be dates",
        ),
        (
            json!({ "start": bound("starts_at", "starts_at"), "end": bound("starts_at", "starts_at") }),
            "distinct inputs and properties",
        ),
        (
            json!({ "start": bound("id", "starts_at"), "end": bound("ends_at", "ends_at") }),
            "input \"id\" names the record",
        ),
    ];
    for (interval, reason) in cases {
        let findings = set_findings(&reschedule_payload(&interval));
        assert!(
            findings.iter().any(|finding| {
                finding.starts_with("artifact_set.action.target_not_writable: interval binding")
                    && finding.contains(reason)
            }),
            "{reason}: {findings:?}"
        );
    }
}

#[test]
fn a_binding_on_an_action_without_an_effect_is_refused() {
    let mut payload = reschedule_payload(&json!({
        "start": bound("starts_at", "starts_at"),
        "end": bound("ends_at", "ends_at")
    }));
    if let Some(fields) = payload.as_object_mut() {
        fields.remove("effectProgram");
        fields.remove("writes");
    }
    let findings = set_findings(&payload);
    assert!(
        findings
            .iter()
            .any(|finding| finding.contains("needs an effect program that writes the record")),
        "{findings:?}"
    );
}

#[test]
#[allow(clippy::expect_used, reason = "the refusal is the assertion")]
fn a_malformed_interval_member_is_an_envelope_error() {
    let artifact = action(&reschedule_payload(
        &json!({ "start": bound("starts_at", "starts_at") }),
    ));
    let diagnostics = artifact
        .validate()
        .expect_err("an incomplete interval must be refused");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.path.as_deref() == Some("payload.interval")),
        "{diagnostics:?}"
    );
}
