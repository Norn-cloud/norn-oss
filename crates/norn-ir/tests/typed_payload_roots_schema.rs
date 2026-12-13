#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use norn_ir::{
    ArtifactKind, ArtifactPayload, artifact_envelope_schema, artifact_payload_schema,
    data_quality_finding_schema, fact_change_schema, interface_def_schema, object_type_def_schema,
    object_type_extension_schema, property_type_def_schema,
};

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
    super::support::assert_schemas_current(
        payload_root_cases().map(|(filename, kind)| (filename, artifact_payload_schema(&kind))),
        "payload_root_schemas_are_checked_in_and_current",
    );
    super::support::assert_schemas_current(
        [
            ("artifact_envelope.schema.json", artifact_envelope_schema()),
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
            ("property_type_def.schema.json", property_type_def_schema()),
            ("object_type_def.schema.json", object_type_def_schema()),
            ("interface_def.schema.json", interface_def_schema()),
            (
                "object_type_extension.schema.json",
                object_type_extension_schema(),
            ),
            ("fact_change.schema.json", fact_change_schema()),
            (
                "data_quality_finding.schema.json",
                data_quality_finding_schema(),
            ),
        ],
        "payload_root_schemas_are_checked_in_and_current",
    );
}

proptest::proptest! {
    #[test]
    fn defined_concept_kind_roundtrips_exact_identity_version_and_bounds(
        id in "[A-Za-z][A-Za-z0-9_]{0,31}", version in (0u8..10, 0u8..10, 0u8..10)
    ) {
        let fixtures: serde_json::Value = serde_json::from_str(include_str!("../../../fixtures/ir/defined-concept-test-programs.json")).expect("programs");
        let root = serde_json::json!({
            "id":format!("test.{id}"), "version":format!("{}.{}.{}", version.0, version.1, version.2),
            "base":{"artifactId":"test.Item.entity","version":"1.0.0","member":{"kind":"type","typeName":"test.Item"}},
            "predicate": fixtures["programs"]["amount-gt-100"], "dependencies":[],
            "bounds":norn_ir::ResourceLimitProfile::norn_limits_v1()
        });
        let payload = ArtifactPayload::from_kind_json(&ArtifactKind::DefinedConcept,
            serde_json::from_value(root.clone()).expect("IR JSON")).expect("payload");
        proptest::prop_assert_eq!(payload.kind(), ArtifactKind::DefinedConcept);
        let canonical = norn_canonical::canonical_json_of(&payload.to_json_value()).expect("canonical wire");
        proptest::prop_assert_eq!(&canonical, &norn_canonical::canonical_json_of(&root).expect("canonical declaration"));
        let decoded: norn_ir::DefinedConceptRoot = serde_json::from_slice(&canonical).expect("typed canonical root");
        let mut legacy = root.clone();
        legacy["predicate"] = serde_json::json!("self.amount > 100");
        proptest::prop_assert!(serde_json::from_value::<norn_ir::DefinedConceptRoot>(legacy).is_err());
        proptest::prop_assert_eq!(decoded.bounds, norn_ir::ResourceLimitProfile::norn_limits_v1());
    }
}
