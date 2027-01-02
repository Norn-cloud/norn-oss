#![allow(
    dead_code,
    unreachable_pub,
    clippy::similar_names,
    clippy::wildcard_enum_match_arm,
    reason = "each suite keeps the visibility and lint posture it had as its own test binary"
)]

#[path = "artifact_governance.rs"]
mod artifact_governance;
#[path = "envelope_wire.rs"]
mod envelope_wire;
#[path = "limit_profile.rs"]
mod limit_profile;
#[path = "membership.rs"]
mod membership;
#[path = "osi.rs"]
mod osi;
#[path = "runtime_values.rs"]
mod runtime_values;
mod typed_payload_roots_schema {
    #[test]
    fn envelope_labels_match_the_typed_catalog() -> Result<(), Box<dyn std::error::Error>> {
        let mut envelope: serde_json::Value =
            serde_json::from_str(include_str!("../schema/artifact_envelope.schema.json"))?;
        let catalog = serde_json::to_value(schemars::schema_for!(norn_ir::LabelEntry))?;
        let path = "/$defs/LabelTarget";
        let target = catalog
            .pointer(path)
            .ok_or("missing label target in catalog")?;
        envelope
            .pointer_mut(path)
            .ok_or("missing label target in artifact envelope")?
            .clone_from(target);
        crate::support::assert_oracle(
            [("artifact_envelope.schema.json", envelope)],
            "typed_payload_roots_schema::envelope_labels_match_the_typed_catalog",
        );
        Ok(())
    }

    #[test]
    fn envelope_wire_objects_are_closed_in_schema() -> Result<(), Box<dyn std::error::Error>> {
        let mut envelope: serde_json::Value =
            serde_json::from_str(include_str!("../schema/artifact_envelope.schema.json"))?;
        let generated = serde_json::to_value(schemars::schema_for!(norn_ir::ArtifactEnvelope))?;
        let root_additional = generated
            .get("additionalProperties")
            .ok_or("missing root additionalProperties in generated envelope schema")?
            .clone();
        envelope
            .as_object_mut()
            .ok_or("envelope schema root must be object")?
            .insert("additionalProperties".to_owned(), root_additional);
        let mut missing: Option<&'static str> = None;
        crate::check_property(
            [
                "/$defs/ScopeRef",
                "/$defs/ArtifactDependency",
                "/$defs/ArtifactProvenance",
            ],
            |path| {
                if missing.is_some() {
                    return;
                }
                let Some(expected) = generated.pointer(path) else {
                    missing = Some("missing wire definition in generated envelope schema");
                    return;
                };
                let Some(slot) = envelope.pointer_mut(path) else {
                    missing = Some("missing wire definition in checked-in envelope schema");
                    return;
                };
                slot.clone_from(expected);
            },
        );
        if let Some(error) = missing {
            return Err(error.into());
        }
        crate::support::assert_oracle(
            [("artifact_envelope.schema.json", envelope)],
            "typed_payload_roots_schema::envelope_wire_objects_are_closed_in_schema",
        );
        Ok(())
    }

    #[test]
    fn payload_root_schemas_are_checked_in_and_current() {
        crate::support::assert_oracle(
            [
                ("interface_def.schema.json", norn_ir::interface_def_schema()),
                (
                    "object_type_def.schema.json",
                    norn_ir::object_type_def_schema(),
                ),
                (
                    "object_type_extension.schema.json",
                    norn_ir::object_type_extension_schema(),
                ),
            ],
            "typed_payload_roots_schema::payload_root_schemas_are_checked_in_and_current",
        );
    }
}

#[path = "v2_contracts.rs"]
mod v2_contracts;

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test fixture decoding reports the source failure"
)]
mod support;

fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}

fn assert_hegel(cases: u64, property: impl FnMut(hegel::TestCase)) {
    let settings = hegel::Settings::new()
        .test_cases(cases)
        .derandomize(true)
        .database(hegel::Database::Disabled)
        .suppress_health_check([hegel::HealthCheck::TooSlow]);
    hegel::Hegel::new(property).settings(settings).run();
}
