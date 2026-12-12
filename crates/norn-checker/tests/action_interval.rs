use crate::{checker_fixture::check_set, ir_fixture as ir};

use norn_checker::ArtifactValidation;
use norn_ir::ArtifactEnvelope;
use serde::Deserialize;
use serde_json::{Value, json};

#[allow(clippy::expect_used, reason = "fixture decode")]
fn decode<T>(input: serde_json::Result<T>) -> T {
    input.expect("typed interval fixture")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    entity: ArtifactEnvelope,
    action_payload: serde_json::Map<String, Value>,
}

fn fixture() -> Fixture {
    decode(serde_json::from_str(include_str!(
        "fixtures/action_interval.json"
    )))
}

fn reschedule_payload(interval: &Value) -> Value {
    let mut fields = fixture().action_payload;
    fields.insert("interval".into(), interval.clone());
    Value::Object(fields)
}

fn action(payload: &Value) -> ArtifactEnvelope {
    let id = "test.shift.reschedule.action";
    decode(serde_json::from_value(
        ir::Envelope::draft(id, "action", "test", "Reschedule shift", "1.0.0")
            .scoped(ir::scope("org_test", "dev"))
            .authored(Some("test/interval.ts"))
            .payload(payload.clone()),
    ))
}

fn set_findings(payload: &Value) -> Vec<String> {
    check_set(&[fixture().entity, action(payload)], &[])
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

#[rustfmt::skip]
#[test]
fn invalid_interval_bindings_are_refused() {
    let cases = [
        (json!({ "start": bound("starts_at", "starts_at"), "end": bound("missing", "ends_at") }), "input \"missing\" must be a required string input"),
        (json!({ "start": bound("starts_at", "starts_at"), "end": bound("ends_at", "finishes_at") }), "does not write property \"finishes_at\""),
        (json!({ "start": bound("label", "label"), "end": bound("ends_at", "ends_at") }), "property \"label\" must be a timestamp or a date"),
        (json!({ "start": bound("on_date", "on_date"), "end": bound("ends_at", "ends_at") }), "both be timestamps or both be dates"),
        (json!({ "start": bound("starts_at", "starts_at"), "end": bound("starts_at", "starts_at") }), "distinct inputs and properties"),
        (json!({ "start": bound("id", "starts_at"), "end": bound("ends_at", "ends_at") }), "input \"id\" names the record"),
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
