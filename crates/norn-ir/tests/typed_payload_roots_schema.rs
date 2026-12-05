#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use std::{fs, path::Path};

use norn_ir::{
    ArtifactKind, ArtifactPayload, artifact_envelope_schema, artifact_payload_schema,
    data_quality_finding_schema, fact_change_schema, interface_def_schema, object_type_def_schema,
    object_type_extension_schema, property_type_def_schema,
};

const UPDATE_SCHEMAS_ENV: &str = "NORN_IR_UPDATE_PAYLOAD_SCHEMAS";

fn payload_root_cases() -> [(&'static str, ArtifactKind); 17] {
    [
        ("entity.schema.json", ArtifactKind::Entity),
        ("relation.schema.json", ArtifactKind::Relation),
        ("action.schema.json", ArtifactKind::Action),
        ("rule.schema.json", ArtifactKind::Rule),
        ("connector.schema.json", ArtifactKind::Connector),
        ("widget.schema.json", ArtifactKind::Widget),
        ("customization.schema.json", ArtifactKind::Customization),
        ("setting.schema.json", ArtifactKind::Setting),
        ("business_pack.schema.json", ArtifactKind::BusinessPack),
        ("policy.schema.json", ArtifactKind::Policy),
        ("derived.schema.json", ArtifactKind::Derived),
        ("source_schema.schema.json", ArtifactKind::SourceSchema),
        ("mapping.schema.json", ArtifactKind::Mapping),
        ("law.schema.json", ArtifactKind::Law),
        ("defined_concept.schema.json", ArtifactKind::DefinedConcept),
        ("labels.schema.json", ArtifactKind::Labels),
        ("model.schema.json", ArtifactKind::Model),
    ]
}

#[test]
fn payload_root_schemas_are_checked_in_and_current() {
    let schema_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema");
    let update = std::env::var_os(UPDATE_SCHEMAS_ENV).is_some();

    if update {
        fs::create_dir_all(&schema_dir).expect("schema directory should be creatable");
    }

    for (filename, kind) in payload_root_cases() {
        assert_schema_is_current(
            &schema_dir,
            filename,
            &artifact_payload_schema(&kind),
            update,
        );
    }

    assert_schema_is_current(
        &schema_dir,
        "artifact_envelope.schema.json",
        &artifact_envelope_schema(),
        update,
    );

    for (filename, schema) in [
        (
            "structured_requirement.schema.json",
            norn_ir::deontic::structured_requirement_schema(),
        ),
        (
            "requirement_view.schema.json",
            norn_ir::requirement_display::requirement_view_schema(),
        ),
        ("metric_ir.schema.json", norn_ir::metric_ir_schema()),
        ("question_ir.schema.json", norn_ir::question_ir_schema()),
    ] {
        assert_schema_is_current(&schema_dir, filename, &schema, update);
    }

    assert_schema_is_current(
        &schema_dir,
        "property_type_def.schema.json",
        &property_type_def_schema(),
        update,
    );

    assert_schema_is_current(
        &schema_dir,
        "object_type_def.schema.json",
        &object_type_def_schema(),
        update,
    );

    assert_schema_is_current(
        &schema_dir,
        "interface_def.schema.json",
        &interface_def_schema(),
        update,
    );
    assert_schema_is_current(
        &schema_dir,
        "object_type_extension.schema.json",
        &object_type_extension_schema(),
        update,
    );

    assert_schema_is_current(
        &schema_dir,
        "fact_change.schema.json",
        &fact_change_schema(),
        update,
    );

    assert_schema_is_current(
        &schema_dir,
        "data_quality_finding.schema.json",
        &data_quality_finding_schema(),
        update,
    );
}

#[expect(
    clippy::print_stdout,
    reason = "CI schema output when artifact storage is full"
)]
fn assert_schema_is_current(
    schema_dir: &Path,
    filename: &str,
    schema: &schemars::Schema,
    update: bool,
) {
    let rendered = format!(
        "{}\n",
        serde_json::to_string_pretty(&schema).expect("schema should serialize")
    );
    let path = schema_dir.join(filename);

    if update {
        if fs::read_to_string(&path).ok().as_deref() != Some(rendered.as_str()) {
            println!("---BEGIN {filename}---\n{rendered}---END {filename}---");
        }
        fs::write(&path, &rendered).expect("schema should write");
    }

    let checked_in: Option<serde_json::Value> = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let current: serde_json::Value =
        serde_json::from_str(&rendered).expect("rendered schema should parse");
    assert!(
        checked_in.as_ref() == Some(&current),
        "payload schema {} is missing or stale; regenerate with {UPDATE_SCHEMAS_ENV}=1 cargo test -p norn-ir payload_root_schemas_are_checked_in_and_current\n---BEGIN {filename}---\n{rendered}---END {filename}---",
        path.display()
    );
}

fn defined_concept_wire() -> serde_json::Value {
    serde_json::json!({
        "id": "test.HighValue", "version": "1.0.0",
        "base": { "artifactId": "test.Item.entity", "version": "1.0.0",
            "member": { "kind": "type", "typeName": "test.Item" } },
        "predicate": "self.amount > 100", "dependencies": [],
        "bounds": norn_ir::ResourceLimitProfile::norn_limits_v1()
    })
}

proptest::proptest! {
    #[test]
    fn defined_concept_kind_roundtrips_exact_identity_version_and_bounds(
        id in "[A-Za-z][A-Za-z0-9_]{0,31}", version in (0u8..10, 0u8..10, 0u8..10)
    ) {
        let mut root = defined_concept_wire();
        root["id"] = serde_json::json!(format!("test.{id}"));
        root["version"] = serde_json::json!(format!("{}.{}.{}", version.0, version.1, version.2));
        let payload = ArtifactPayload::from_kind_json(&ArtifactKind::DefinedConcept,
            serde_json::from_value(root.clone()).expect("IR JSON")).expect("payload");
        proptest::prop_assert_eq!(payload.kind(), ArtifactKind::DefinedConcept);
        let canonical = norn_canonical::canonical_json_of(&payload.to_json_value()).expect("canonical wire");
        proptest::prop_assert_eq!(&canonical, &norn_canonical::canonical_json_of(&root).expect("canonical declaration"));
        let decoded: norn_ir::DefinedConceptRoot = serde_json::from_slice(&canonical).expect("typed canonical root");
        proptest::prop_assert_eq!(decoded.bounds, norn_ir::ResourceLimitProfile::norn_limits_v1());
    }
}
