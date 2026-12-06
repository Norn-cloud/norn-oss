#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "registry correspondence tests"
)]

#[path = "../../../registry/core/src/time.rs"]
mod time;

use std::collections::BTreeSet;

use norn_checker::{ArtifactValidation, entity_instance::EffectiveProperty};
use norn_ir::{
    ArtifactPayload, Property, PropertyConstraints, PropertyId, PropertyType, PropertyTypeDef,
    PropertyTypeName, RuntimeValue,
};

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
    admitted_catalog(time::pack().expect("typed core.time pack"))
}

fn property(name: &str) -> EffectiveProperty {
    catalog_ref_property("value", format!("core.time.{name}"), &catalog())
}

#[test]
fn core_time_is_the_exact_generated_admitted_catalog() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../registry/core/artifacts/core.time.json");
    let exact =
        RuntimeValue::from_json(serde_json::to_value(time::pack().expect("pack")).expect("wire"))
            .expect("exact runtime value");
    let rendered = format!(
        "{}\n",
        serde_json::to_string_pretty(&exact).expect("serializes")
    );
    if std::env::var_os("NORN_CHECKER_UPDATE_GOLDENS").is_some() {
        std::fs::write(&path, &rendered).expect("regenerate");
    }
    assert_eq!(
        std::fs::read_to_string(path).expect("generated catalog"),
        rendered
    );
    assert_eq!(
        norn_checker::check_property_type_defs(&catalog(), &BTreeSet::new()),
        []
    );
}

#[test]
fn core_time_declares_all_seven_value_types_and_validates_scalars_and_intervals() {
    let names: BTreeSet<String> = catalog().into_iter().map(|def| def.name.0).collect();
    let expected: BTreeSet<String> = [
        "core.time.instant",
        "core.time.date",
        "core.time.duration",
        "core.time.iana_timezone",
        "core.time.dst_policy",
        "core.time.proper_interval",
        "core.time.date_interval",
    ]
    .into_iter()
    .map(ToOwned::to_owned)
    .collect();
    assert_eq!(names, expected);

    for (name, value, admitted) in [
        ("instant", "2025-03-09T14:00:00Z", true),
        ("instant", "2025-03-09", false),
        ("date", "2025-03-09", true),
        ("date", "2025-03-09T00:00:00Z", false),
        ("iana_timezone", "UTC", true),
        ("iana_timezone", "America/New_York", true),
        ("iana_timezone", "Europe/London", true),
        ("iana_timezone", "America/Argentina/Buenos_Aires", true),
        ("iana_timezone", "Etc/GMT+5", true),
        ("iana_timezone", "", false),
        ("iana_timezone", "America/New York", false),
        ("iana_timezone", "/UTC", false),
        ("iana_timezone", "UTC/", false),
        ("dst_policy", "shift", false),
        ("dst_policy", "compatible", false),
        ("dst_policy", "REJECT", false),
        ("dst_policy", "", false),
    ] {
        assert_eq!(
            property(name)
                .check_runtime_value(&RuntimeValue::from(value))
                .is_ok(),
            admitted,
            "core.time.{name} {value:?}"
        );
    }
    let policy = property("dst_policy");
    for valid in time::DST_POLICIES {
        assert!(
            policy
                .check_runtime_value(&RuntimeValue::from(valid))
                .is_ok(),
            "core.time.dst_policy {valid:?}"
        );
    }

    for (name, starts_at, ends_at, admitted) in [
        (
            "proper_interval",
            "2025-03-09T14:00:00Z",
            "2025-03-09T22:00:00Z",
            true,
        ),
        ("proper_interval", "2025-03-09", "2025-03-10", false),
        ("date_interval", "2025-03-09", "2025-03-10", true),
        (
            "date_interval",
            "2025-03-09T00:00:00Z",
            "2025-03-10T00:00:00Z",
            false,
        ),
    ] {
        let record = norn_ir::runtime_object! { "starts_at" => starts_at, "ends_at" => ends_at };
        assert_eq!(
            property(name).check_runtime_value(&record).is_ok(),
            admitted,
            "core.time.{name} {starts_at:?}..{ends_at:?}"
        );
    }
}
