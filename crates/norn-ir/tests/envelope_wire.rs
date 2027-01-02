use hegel::generators as gs;
use norn_ir::{
    ArtifactDependency, ArtifactEnvelope, ArtifactProvenance, ArtifactRef, Diagnostic, ScopeRef,
};
use serde_json::{Value, json};

const ENVELOPE_FIELDS: &[&str] = &[
    "irVersion",
    "artifactId",
    "kind",
    "namespace",
    "name",
    "version",
    "lifecycle",
    "scope",
    "dependencies",
    "provenance",
    "payload",
];
const SCOPE_FIELDS: &[&str] = &[
    "orgId",
    "tenantId",
    "workspaceId",
    "environmentId",
    "businessUnitId",
];
const DEP_FIELDS: &[&str] = &["artifactId", "kind", "version", "required"];
const PROV_FIELDS: &[&str] = &["source", "sourcePath", "actorId", "createdAt"];
const REF_FIELDS: &[&str] = &["artifactId", "kind", "version"];
const DIAG_FIELDS: &[&str] = &[
    "code",
    "severity",
    "message",
    "artifactId",
    "path",
    "remediation",
];

fn valid_envelope() -> Value {
    json!({
        "irVersion": "0.1",
        "artifactId": "demo.Item.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "Item",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "dependencies": [{
            "artifactId": "demo.Base.entity",
            "kind": "entity",
            "version": "1.0.0",
            "required": true
        }],
        "provenance": {
            "source": "authoring_sdk",
            "sourcePath": "src/item.ts",
            "actorId": "user:builder",
            "createdAt": "2026-01-01T00:00:00Z"
        },
        "payload": {"entityVersion": "2.0"}
    })
}

fn valid_artifact_ref() -> Value {
    json!({
        "artifactId": "demo.Base.entity",
        "kind": "entity",
        "version": "1.0.0"
    })
}

fn valid_diagnostic() -> Value {
    json!({
        "code": "check.invalid",
        "severity": "error",
        "message": "refused",
        "artifactId": "demo.Item.entity",
        "path": "/payload",
        "remediation": "fix_definition"
    })
}

fn inject_field(mut base: Value, pointer: &str, key: &str, injected: Value) -> Option<Value> {
    let target = if pointer.is_empty() {
        base.as_object_mut()?
    } else {
        base.pointer_mut(pointer)?.as_object_mut()?
    };
    target.insert(key.to_owned(), injected);
    Some(base)
}

fn assert_smuggled_rejected<T: serde::de::DeserializeOwned>(
    base: &Value,
    pointer: &str,
    field: &str,
    value: &Value,
) {
    let mutated = inject_field(base.clone(), pointer, field, value.clone());
    assert!(
        mutated.is_some_and(|raw| serde_json::from_value::<T>(raw).is_err()),
        "smuggled `{field}` at `{pointer}` must fail"
    );
}

fn check_explicit_smuggled_cases(baseline: &Value) {
    let sample_values = [
        Value::Null,
        json!(true),
        json!(1),
        json!("admin"),
        json!({}),
        json!([]),
    ];
    for (pointer, smuggled) in [
        ("", "extra"),
        ("", "artifact_id"),
        ("", "roles"),
        ("", "bypass"),
        ("/scope", "org_id"),
        ("/scope", "role"),
        ("/dependencies/0", "artifact_id"),
        ("/dependencies/0", "extra"),
        ("/provenance", "actor_id"),
        ("/provenance", "approved"),
    ] {
        for value in &sample_values {
            assert_smuggled_rejected::<ArtifactEnvelope>(baseline, pointer, smuggled, value);
        }
    }
}

fn check_fuzzed_field(
    baseline: &Value,
    baseline_ref: &Value,
    baseline_diag: &Value,
    tc: &hegel::TestCase,
) {
    let field = tc.draw(gs::from_regex("[a-z][a-zA-Z0-9_]{0,16}"));
    let value = tc.draw(gs::sampled_from(
        &[
            Value::Null,
            json!(true),
            json!(42),
            json!("smuggled"),
            json!({"nested": true}),
            json!(["owner"]),
        ][..],
    ));
    let key = field.as_str();
    if !ENVELOPE_FIELDS.contains(&key) {
        assert_smuggled_rejected::<ArtifactEnvelope>(baseline, "", key, &value);
    }
    if !SCOPE_FIELDS.contains(&key) {
        assert_smuggled_rejected::<ArtifactEnvelope>(baseline, "/scope", key, &value);
        assert_smuggled_rejected::<ScopeRef>(&json!({"orgId": "org_demo"}), "", key, &value);
    }
    if !DEP_FIELDS.contains(&key) {
        assert_smuggled_rejected::<ArtifactEnvelope>(baseline, "/dependencies/0", key, &value);
        assert_smuggled_rejected::<ArtifactDependency>(
            &json!({"artifactId": "a", "kind": "entity", "required": true}),
            "",
            key,
            &value,
        );
    }
    if !PROV_FIELDS.contains(&key) {
        assert_smuggled_rejected::<ArtifactEnvelope>(baseline, "/provenance", key, &value);
        assert_smuggled_rejected::<ArtifactProvenance>(
            &json!({"source": "system"}),
            "",
            key,
            &value,
        );
    }
    if !REF_FIELDS.contains(&key) {
        assert_smuggled_rejected::<ArtifactRef>(baseline_ref, "", key, &value);
    }
    if !DIAG_FIELDS.contains(&key) {
        assert_smuggled_rejected::<Diagnostic>(baseline_diag, "", key, &value);
    }
}

#[test]
fn artifact_envelope_and_wire_siblings_refuse_unknown_fields()
-> Result<(), Box<dyn std::error::Error>> {
    let baseline = valid_envelope();
    let parsed: ArtifactEnvelope = serde_json::from_value(baseline.clone())?;
    let roundtripped: ArtifactEnvelope = serde_json::from_str(&serde_json::to_string(&parsed)?)?;
    assert_eq!(parsed, roundtripped);

    let baseline_ref = valid_artifact_ref();
    let parsed_ref: ArtifactRef = serde_json::from_value(baseline_ref.clone())?;
    let roundtripped_ref: ArtifactRef = serde_json::from_str(&serde_json::to_string(&parsed_ref)?)?;
    assert_eq!(parsed_ref, roundtripped_ref);

    let baseline_diag = valid_diagnostic();
    let parsed_diag: Diagnostic = serde_json::from_value(baseline_diag.clone())?;
    let roundtripped_diag: Diagnostic =
        serde_json::from_str(&serde_json::to_string(&parsed_diag)?)?;
    assert_eq!(parsed_diag, roundtripped_diag);

    check_explicit_smuggled_cases(&baseline);
    crate::assert_hegel(128, |tc| {
        check_fuzzed_field(&baseline, &baseline_ref, &baseline_diag, &tc);
    });
    Ok(())
}
