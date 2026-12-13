#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "registry correspondence tests"
)]

#[path = "../../../registry/core/src/units.rs"]
mod units;

use norn_checker::{ArtifactValidation, entity_instance::EffectiveProperty};
use norn_ir::Property;
use norn_ir::{
    ArtifactPayload, PropertyConstraints, PropertyId, PropertyType, PropertyTypeDef,
    PropertyTypeName, RuntimeValue,
};
use norn_testkit::hegel::generators as gs;

const MISMATCH: &str = "core.values.unit_mismatch";

pub(crate) fn admitted_catalog(pack: norn_ir::ArtifactEnvelope) -> Vec<PropertyTypeDef> {
    pack.validate().expect("ordinary entity admission");
    let ArtifactPayload::Entity(payload) = pack.payload else {
        panic!("entity catalog")
    };
    let root: norn_ir::PropertyTypeCatalogRootV2 =
        serde_json::from_str(&serde_json::to_string(&payload).expect("typed root"))
            .expect("catalog root");
    root.property_types
}
pub(crate) fn catalog_ref_property(
    id: &str,
    type_name: String,
    catalog: &[PropertyTypeDef],
) -> EffectiveProperty {
    EffectiveProperty::from_declared_property(
        &Property {
            id: PropertyId(id.to_owned()),
            description: None,
            property_type: PropertyType::Ref {
                name: PropertyTypeName(type_name),
                additivity: norn_ir::PropertyAdditivity::Undeclared {},
                unit_source: Vec::new(),
            },
            constraints: PropertyConstraints::default(),
            default: None,
            markings: Vec::new(),
            computed: None,
            protected: false,
            origin: None,
            immutable_after_create: norn_ir::PropertyUpdatePolicy::Updatable,
            currency_field: None,
            semantic_unit: None,
        },
        catalog,
    )
}
fn catalog() -> Vec<PropertyTypeDef> {
    admitted_catalog(units::pack().expect("typed unit pack"))
}

fn property(name: &str) -> EffectiveProperty {
    catalog_ref_property("unit", format!("core.units.{name}"), &catalog())
}

#[test]
fn val_unit_factor_and_dimension_cannot_be_substituted() {
    crate::checker_fixture::hegel(256, |tc| {
        let index = tc.draw(
            gs::integers()
                .min_value(0)
                .max_value(units::UNITS.len().saturating_sub(1)),
        );
        let candidate = tc.draw(gs::integers::<i64>());

        let (code, name, dimension, numerator, denominator) =
            units::UNITS.get(index).copied().expect("bounded index");
        let constraint = property(name);
        let mut record = norn_ir::runtime_object! { "code" => code, "dimension" => dimension, "numerator" => numerator, "denominator" => denominator };
        assert!(constraint.check_runtime_value(&record).is_ok());
        record
            .as_object_mut()
            .expect("record")
            .insert("numerator".to_owned(), candidate.into());
        assert_eq!(
            constraint.check_runtime_value(&record).is_ok(),
            candidate == numerator
        );
        record
            .as_object_mut()
            .expect("record")
            .insert("numerator".to_owned(), numerator.into());
        record
            .as_object_mut()
            .expect("record")
            .insert("denominator".to_owned(), candidate.into());
        assert_eq!(
            constraint.check_runtime_value(&record).is_ok(),
            candidate == denominator
        );
        record
            .as_object_mut()
            .expect("record")
            .insert("denominator".to_owned(), denominator.into());
        record
            .as_object_mut()
            .expect("record")
            .insert("dimension".to_owned(), RuntimeValue::from("currency"));
        assert!(constraint.check_runtime_value(&record).is_err());
        let other_dimension = if dimension == "time" { "mass" } else { "time" };
        record
            .as_object_mut()
            .expect("record")
            .insert("dimension".to_owned(), other_dimension.into());
        assert!(constraint.check_runtime_value(&record).is_err());
    });
}
#[test]
fn val_unit_admission_preserves_case_and_system() {
    crate::checker_fixture::hegel(256, |tc| {
        let code = tc.draw(unit_code());
        let ucum = tc.draw(gs::booleans());

        let system = if ucum {
            norn_ir::UnitSystem::Ucum
        } else {
            norn_ir::UnitSystem::Qudt
        };
        let member = norn_ir::RecordMember {
            id: PropertyId("amount".to_owned()),
            property_type: unit_type(&code, system),
            constraints: PropertyConstraints::default(),
        };
        let artifact = declaration(PropertyType::Record {
            members: vec![member],
        });
        let findings = unit_findings(&artifact, &[units::pack().expect("pack")]);
        let expected = ucum && units::UNITS.iter().any(|unit| unit.0 == code);
        assert_eq!(findings.is_empty(), expected);
        if !expected {
            assert!(findings.iter().any(|d| d.code == MISMATCH
                && d.span.as_ref().is_some_and(
                    |s| s.pointer == "/payload/propertyTypes/0/type/members/0/type/unit"
                )));
        }
    });
}

/// Real unit codes, the same codes with every letter's case flipped, and
/// arbitrary short codes: a bare regex almost never produced a real code, so
/// the admitted branch went unexercised.
fn unit_code() -> impl gs::PrintableGenerator<String> {
    let real: Vec<String> = units::UNITS.iter().map(|unit| unit.0.to_owned()).collect();
    let flipped: Vec<String> = real
        .iter()
        .map(|code| {
            code.chars()
                .map(|c| {
                    if c.is_ascii_uppercase() {
                        c.to_ascii_lowercase()
                    } else {
                        c.to_ascii_uppercase()
                    }
                })
                .collect()
        })
        .collect();
    norn_testkit::hegel::one_of![
        gs::sampled_from(real.clone()),
        gs::sampled_from(real),
        gs::sampled_from(flipped),
        gs::from_regex("[A-Za-z]{1,5}"),
    ]
}

fn unit_type(code: &str, system: norn_ir::UnitSystem) -> PropertyType {
    PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::Undeclared {},

        scale: norn_ir::WholeNumber(2),
        unit: Some(norn_ir::UnitRef {
            system,
            code: code.to_owned(),
        }),
        currency_source: None,
        per_unit: None,
        rounding: None,
        unit_source: Vec::new(),
    }
}

fn declaration(ty: PropertyType) -> norn_ir::ArtifactEnvelope {
    let mut artifact = units::pack().expect("pack");
    "demo.units".clone_into(&mut artifact.artifact_id);
    "demo".clone_into(&mut artifact.namespace);
    artifact.dependencies = vec![norn_ir::ArtifactDependency {
        artifact_id: "core.units".to_owned(),
        kind: norn_ir::ArtifactKind::Entity,
        version: Some("1.0.0".to_owned()),
        required: true,
    }];
    let mut def = catalog().into_iter().next().expect("definition");
    def.name = PropertyTypeName("demo.amount".to_owned());
    def.property_type = ty;
    let root = norn_ir::PropertyTypeCatalogRootV2 {
        entity_version: norn_ir::EntityIrVersion::V2_0,
        property_types: vec![def],
        extensions: None,
    };
    artifact.payload = ArtifactPayload::Entity(
        serde_json::from_str(&serde_json::to_string(&root).expect("typed root")).expect("payload"),
    );
    artifact
}

fn unit_findings(
    artifact: &norn_ir::ArtifactEnvelope,
    base: &[norn_ir::ArtifactEnvelope],
) -> Vec<norn_checker::Diagnostic> {
    crate::checker_fixture::check_set(std::slice::from_ref(artifact), base)
}
