#![allow(clippy::expect_used, clippy::panic, reason = "fixtures")]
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
fn core_units_is_the_exact_generated_admitted_catalog() {
    let rendered = format!(
        "{}\n",
        serde_json::to_string_pretty(&units::pack().expect("pack")).expect("serializes")
    );
    let entries = [("core.units.json", rendered)];
    norn_testkit::finite::check_oracle(entries, |(file, expected)| {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../registry/core/artifacts")
            .join(file);
        if std::env::var_os("NORN_CHECKER_UPDATE_GOLDENS").is_some() {
            std::fs::write(&path, &expected).expect("regenerate");
        }
        assert_eq!(
            std::fs::read_to_string(path).expect("generated catalog"),
            expected
        );
        Ok::<_, std::convert::Infallible>(())
    })
    .expect("generated catalog oracle");
    assert_eq!(
        norn_checker::check_property_type_defs(&catalog(), &std::collections::BTreeSet::new()),
        []
    );
}

#[test]
fn val_unit_factor_and_dimension_cannot_be_substituted() {
    crate::checker_fixture::hegel(256, |tc| {
        let last = units::UNITS.len().saturating_sub(1);
        let index = tc.draw(crate::checker_fixture::ints(0, last));
        let candidate = tc.draw(gs::integers::<i64>());
        let (code, name, dimension, numerator, denominator) =
            units::UNITS.get(index).copied().expect("bounded index");
        let constraint = property(name);
        let record = norn_ir::runtime_object! { "code" => code, "dimension" => dimension, "numerator" => numerator, "denominator" => denominator };
        let admits = |field: &str, value: RuntimeValue| {
            let mut edited = record.clone();
            edited
                .as_object_mut()
                .expect("record")
                .insert(field.to_owned(), value);
            constraint.check_runtime_value(&edited).is_ok()
        };
        assert!(constraint.check_runtime_value(&record).is_ok());
        assert_eq!(
            admits("numerator", candidate.into()),
            candidate == numerator
        );
        assert_eq!(
            admits("denominator", candidate.into()),
            candidate == denominator
        );
        assert!(!admits("dimension", RuntimeValue::from("currency")));
        let other_dimension = if dimension == "time" { "mass" } else { "time" };
        assert!(!admits("dimension", other_dimension.into()));
    });
}
#[test]
fn val_unit_admission_preserves_case_and_system() {
    crate::checker_fixture::hegel(256, |tc| {
        let code = tc.draw(unit_code());
        let ucum = tc.draw(gs::booleans());
        let system = [norn_ir::UnitSystem::Qudt, norn_ir::UnitSystem::Ucum][usize::from(ucum)];
        let member = norn_ir::RecordMember {
            id: PropertyId("amount".to_owned()),
            property_type: unit_type(&code, system),
            constraints: PropertyConstraints::default(),
        };
        let members = vec![member];
        let artifact = declaration(PropertyType::Record { members });
        let findings = unit_findings(&artifact, &[units::pack().expect("pack")]);
        let expected = ucum && units::UNITS.iter().any(|unit| unit.0 == code);
        assert_eq!(findings.is_empty(), expected);
        if !expected {
            let at = |s: &norn_checker::Span| {
                s.pointer == "/payload/propertyTypes/0/type/members/0/type/unit"
            };
            assert!(
                findings
                    .iter()
                    .any(|d| d.code == MISMATCH && d.span.as_ref().is_some_and(at))
            );
        }
    });
}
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
