#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use norn_ir::{ArtifactKind, ArtifactPayload};

#[test]
fn payload_root_schemas_are_checked_in_and_current() {
    use ArtifactKind as Kind;
    use norn_ir::deontic::structured_requirement_schema as requirement;
    use norn_ir::requirement_display::requirement_view_schema as view;
    use norn_ir::{
        artifact_envelope_schema, artifact_payload_schema, data_quality_finding_schema,
        fact_change_schema, interface_def_schema, object_type_def_schema,
        object_type_extension_schema, property_type_def_schema,
    };
    let payload = |kind| artifact_payload_schema(&kind);
    let schemas = [
        ("entity.schema.json", payload(Kind::Entity)),
        ("relation.schema.json", payload(Kind::Relation)),
        ("action.schema.json", payload(Kind::Action)),
        ("rule.schema.json", payload(Kind::Rule)),
        ("connector.schema.json", payload(Kind::Connector)),
        ("widget.schema.json", payload(Kind::Widget)),
        ("customization.schema.json", payload(Kind::Customization)),
        ("setting.schema.json", payload(Kind::Setting)),
        ("business_pack.schema.json", payload(Kind::BusinessPack)),
        ("policy.schema.json", payload(Kind::Policy)),
        ("derived.schema.json", payload(Kind::Derived)),
        ("source_schema.schema.json", payload(Kind::SourceSchema)),
        ("mapping.schema.json", payload(Kind::Mapping)),
        ("law.schema.json", payload(Kind::Law)),
        ("defined_concept.schema.json", payload(Kind::DefinedConcept)),
        ("labels.schema.json", payload(Kind::Labels)),
        ("model.schema.json", payload(Kind::Model)),
        ("artifact_envelope.schema.json", artifact_envelope_schema()),
        ("structured_requirement.schema.json", requirement()),
        ("requirement_view.schema.json", view()),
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
    ];
    super::support::assert_schemas_current(
        schemas,
        "payload_root_schemas_are_checked_in_and_current",
    );
}

#[test]
fn defined_concept_kind_roundtrips_exact_identity_version_and_bounds() {
    use hegel::generators as gs;
    let raw = include_str!("../../../fixtures/ir/defined-concept-test-programs.json");
    let fixtures: serde_json::Value = serde_json::from_str(raw).expect("programs");
    crate::assert_hegel(256, |tc| {
        let id = tc.draw(gs::from_regex("[A-Za-z][A-Za-z0-9_]{0,31}").fullmatch(true));
        let p = || tc.draw(gs::integers::<u8>().max_value(9));
        let root = serde_json::json!({
            "id": format!("test.{id}"), "version": format!("{}.{}.{}", p(), p(), p()),
            "base": {"artifactId":"test.Item.entity","version":"1.0.0","member":{"kind":"type","typeName":"test.Item"}},
            "predicate": fixtures["programs"]["amount-gt-100"], "dependencies": [],
            "bounds": norn_ir::ResourceLimitProfile::norn_limits_v1()
        });
        let ir = serde_json::from_value(root.clone()).expect("IR");
        let payload =
            ArtifactPayload::from_kind_json(&ArtifactKind::DefinedConcept, ir).expect("p");
        assert_eq!(payload.kind(), ArtifactKind::DefinedConcept);
        let canon = norn_canonical::canonical_json_of(&payload.to_json_value()).expect("wire");
        assert_eq!(
            canon,
            norn_canonical::canonical_json_of(&root).expect("decl")
        );
        let decoded: norn_ir::DefinedConceptRoot = serde_json::from_slice(&canon).expect("typed");
        let mut legacy = root;
        legacy["predicate"] = serde_json::json!("self.amount > 100");
        assert!(serde_json::from_value::<norn_ir::DefinedConceptRoot>(legacy).is_err());
        assert_eq!(
            decoded.bounds,
            norn_ir::ResourceLimitProfile::norn_limits_v1()
        );
    });
}
