use serde_json::{Value, json};

use super::decode_artifact_json;
use crate::envelope::validate_artifact;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn setting_envelope(value_type: &str, value: Value, extensions: Option<Value>) -> Value {
    let mut payload = json!({
        "settingVersion": "0.1",
        "settingKey": "demo.limit",
        "valueType": value_type,
        "effectiveFrom": "2026-01-01T00:00:00Z",
        "review": { "state": "draft" },
        "scopeRequired": ["orgId", "environmentId"]
    });
    if let Some(object) = payload.as_object_mut() {
        object.insert("value".to_owned(), value);
        if let Some(ext) = extensions {
            object.insert("extensions".to_owned(), ext);
        }
    }
    json!({
        "irVersion": "0.1",
        "artifactId": "demo.limit",
        "kind": "setting",
        "namespace": "demo",
        "name": "limit",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": payload
    })
}

fn typed_setting(ty: &Value, value_type: &str, value: Value) -> Value {
    setting_envelope(
        value_type,
        value,
        Some(json!({ "norn.v2/1.0.0": { "type": ty } })),
    )
}

fn validate_raw(doc: &Value) -> Result<(), Vec<norn_ir::Diagnostic>> {
    let envelope = decode_artifact_json(doc)?;
    validate_artifact(&envelope)
}

fn assert_invalid(doc: &Value, expected_path: &str) {
    let result = validate_raw(doc);
    assert!(result.is_err(), "expected validation failure for {doc}");
    if let Err(diagnostics) = result {
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "setting.validation.invalid_payload"
                    && diagnostic.path.as_deref() == Some(expected_path)
            }),
            "expected setting.validation.invalid_payload at {expected_path}, got {diagnostics:?}"
        );
    }
}

#[test]
fn valid_v2_scalar_settings_pass_validation() -> TestResult {
    let cases = [
        (json!({ "kind": "bool" }), "boolean", json!(true)),
        (
            json!({ "kind": "int", "lo": 1, "hi": 100 }),
            "number",
            json!("50"),
        ),
        (
            json!({ "kind": "decimal", "scale": 2, "lo": "0", "hi": "1000.00" }),
            "number",
            json!("50.00"),
        ),
        (
            json!({ "kind": "decimal", "scale": 2, "lo": "0", "hi": "1000.00" }),
            "number",
            json!("50"),
        ),
        (
            json!({ "kind": "enum", "values": ["draft", "approved"] }),
            "text",
            json!("approved"),
        ),
        (
            json!({ "kind": "text", "maxBytes": 12 }),
            "text",
            json!("hello"),
        ),
        (json!({ "kind": "currency" }), "text", json!("USD")),
        (json!({ "kind": "date" }), "text", json!("2026-06-15")),
        (
            json!({ "kind": "instant" }),
            "text",
            json!("2026-06-15T12:30:00Z"),
        ),
        (
            json!({ "kind": "instant" }),
            "text",
            json!("2026-06-15T12:30:00.123456789+02:00"),
        ),
        (json!({ "kind": "duration" }), "text", json!("PT30M")),
        (json!({ "kind": "duration" }), "text", json!("PT1H2M3.5S")),
        (json!({ "kind": "duration" }), "text", json!("-PT5S")),
        (json!({ "kind": "duration" }), "text", json!("1000000000")),
    ];
    for (ty, value_type, value) in cases {
        let doc = typed_setting(&ty, value_type, value);
        validate_raw(&doc).map_err(|diagnostics| format!("unexpected failure: {diagnostics:?}"))?;
    }
    Ok(())
}

#[test]
fn malformed_time_v2_settings_fail_validation() {
    for bad_date in [
        "2026-02-29",
        "2026-13-01",
        "not-a-date",
        "2026-06-15T00:00:00Z",
    ] {
        assert_invalid(
            &typed_setting(&json!({ "kind": "date" }), "text", json!(bad_date)),
            "payload.value",
        );
    }
    for bad_instant in [
        "not-an-instant",
        "2026-06-15",
        "2026-06-15T12:30:00",
        "2026-06-15T25:00:00Z",
        "2026-02-30T00:00:00Z",
        "2026-06-15T12:30:00.1234567890Z",
        "2026-06-15T12:30:00-00:00",
        "0001-01-01T00:00:00+05:00",
        "9999-12-31T23:59:59-05:00",
    ] {
        assert_invalid(
            &typed_setting(&json!({ "kind": "instant" }), "text", json!(bad_instant)),
            "payload.value",
        );
    }
    for bad_duration in [
        "not-a-duration",
        "PT",
        "P1D",
        "PT1.1234567890S",
        "PT-5S",
        "PT1M2H",
    ] {
        assert_invalid(
            &typed_setting(&json!({ "kind": "duration" }), "text", json!(bad_duration)),
            "payload.value",
        );
    }
}

#[test]
fn out_of_bounds_and_mismatched_v2_settings_fail_validation() {
    let cases = [
        (
            json!({ "kind": "int", "lo": 1, "hi": 100 }),
            "number",
            json!("0"),
        ),
        (
            json!({ "kind": "int", "lo": 1, "hi": 100 }),
            "number",
            json!("101"),
        ),
        (
            json!({ "kind": "int", "lo": 1, "hi": 100 }),
            "number",
            json!("50.0"),
        ),
        (
            json!({ "kind": "int", "lo": 1, "hi": 100 }),
            "text",
            json!("50"),
        ),
        (
            json!({ "kind": "decimal", "scale": 2, "lo": "0", "hi": "1000.00" }),
            "number",
            json!("-0.01"),
        ),
        (
            json!({ "kind": "decimal", "scale": 2, "lo": "0", "hi": "1000.00" }),
            "number",
            json!("1000.01"),
        ),
        (
            json!({ "kind": "decimal", "scale": 2, "lo": "0", "hi": "1000.00" }),
            "number",
            json!("50.001"),
        ),
        (
            json!({ "kind": "text", "maxBytes": 5 }),
            "text",
            json!("hello!"),
        ),
        (
            json!({ "kind": "text", "maxBytes": 5 }),
            "text",
            json!("ééé"),
        ),
        (
            json!({ "kind": "enum", "values": ["draft", "approved"] }),
            "text",
            json!("rejected"),
        ),
        (json!({ "kind": "currency" }), "text", json!("ZZZ")),
        (json!({ "kind": "currency" }), "text", json!("usd")),
        (json!({ "kind": "bool" }), "text", json!("true")),
        (json!({ "kind": "bool" }), "json", json!(true)),
        (
            json!({ "kind": "text", "maxBytes": 12 }),
            "number",
            json!("50"),
        ),
        (json!({ "kind": "duration" }), "number", json!("60")),
        (
            json!({ "kind": "decimal", "scale": 2, "lo": "0", "hi": "1000.00" }),
            "text",
            json!("10.00"),
        ),
    ];
    for (ty, value_type, value) in cases {
        assert_invalid(&typed_setting(&ty, value_type, value), "payload.value");
    }
}

#[test]
fn invalid_v2_setting_declared_types_fail_validation() {
    for bad_type in [
        json!({ "kind": "unknown" }),
        json!(null),
        json!("int"),
        json!({ "kind": "int", "lo": 10, "hi": 1 }),
        json!({ "kind": "enum", "values": [] }),
        json!({ "kind": "decimal", "scale": 2, "lo": "10.00", "hi": "5.00" }),
        json!({ "kind": "decimal", "scale": 29, "lo": "0", "hi": "1" }),
    ] {
        assert_invalid(
            &typed_setting(&bad_type, "text", json!("anything")),
            "payload.extensions.norn.v2/1.0.0.type",
        );
    }
}

#[test]
fn typed_setting_ranges_need_at_least_one_utc_day() -> TestResult {
    for (from, to) in [
        ("2026-01-01T22:00:00Z", "2026-01-01T23:59:59Z"),
        ("2026-01-02T00:00:00Z", "2026-01-01T01:00:00Z"),
        ("2026-02-29T00:00:00Z", "2026-03-01T00:00:00Z"),
        ("2026-01-01T00:00:00Z", "2026-01-02T01:00:00+02:00"),
    ] {
        let mut doc = typed_setting(&json!({"kind":"bool"}), "boolean", json!(true));
        let payload = doc
            .get_mut("payload")
            .and_then(Value::as_object_mut)
            .ok_or("payload")?;
        payload.insert("effectiveFrom".to_owned(), json!(from));
        payload.insert("effectiveTo".to_owned(), json!(to));
        assert_invalid(
            &doc,
            if from.starts_with("2026-02-29") {
                "payload.effectiveFrom"
            } else {
                "payload.effectiveTo"
            },
        );
    }
    Ok(())
}

#[test]
fn malformed_setting_extensions_are_refused() {
    for bad in [Value::Null, json!("bad"), json!([])] {
        let doc = setting_envelope("boolean", json!(true), Some(json!({"norn.v2/1.0.0": bad})));
        assert_invalid(&doc, "payload.extensions.norn.v2/1.0.0");
    }
}

#[test]
fn non_v2_settings_remain_valid() -> TestResult {
    let cases = [
        setting_envelope("text", json!("not-a-timestamp"), None),
        setting_envelope("number", json!("42.5"), None),
        setting_envelope("boolean", json!(true), None),
        setting_envelope("json", json!({ "nested": [1, 2] }), None),
        setting_envelope(
            "text",
            json!("freeform"),
            Some(json!({ "other.ext/1.0.0": { "type": "not-a-core-type" } })),
        ),
        setting_envelope(
            "text",
            json!("freeform"),
            Some(json!({ "norn.v2/1.0.0": { "note": "untyped" } })),
        ),
    ];
    for doc in cases {
        validate_raw(&doc).map_err(|diagnostics| format!("unexpected failure: {diagnostics:?}"))?;
    }
    Ok(())
}
