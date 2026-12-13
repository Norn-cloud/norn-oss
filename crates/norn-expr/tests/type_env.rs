#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! The `norn.expr.env/1` type environment derived from an `EntityIR` v2
//! artifact set, its golden snapshot and content hash, and
//! the closed actor operand.

use std::collections::BTreeMap;

use super::support::{Model, name};
use norn_expr::{EnvError, EnvOptions, FieldSource, TYPE_ENV_VERSION, Type, ZenTypeEnv};

#[test]
fn derivation_is_deterministic_and_order_independent() {
    let model = Model::retail();
    crate::check_property(0..model.object_types.len(), |shift| {
        let mut reversed = Model::retail();
        reversed.object_types.rotate_left(shift);
        reversed.property_types.reverse();
        assert_eq!(
            model.env().content_sha256().unwrap(),
            reversed.env().content_sha256().unwrap()
        );
    });
}

fn field(env: &ZenTypeEnv, record: &str, member: &str) -> (Type, FieldSource) {
    let field = env
        .record(record)
        .unwrap_or_else(|| panic!("no record {record}"))
        .fields
        .get(member)
        .unwrap_or_else(|| panic!("no member {record}.{member}"));
    (field.ty.clone(), field.source.clone())
}

fn record(name: &str) -> Type {
    Type::Record(name.to_owned())
}

fn derive(model: &Model) -> Vec<EnvError> {
    ZenTypeEnv::from_artifact_set(&model.definitions(), EnvOptions::default())
        .expect_err("derivation must fail closed")
}

fn inherited_owner_model(object_types: &serde_json::Value) -> Model {
    let mut v: serde_json::Value = serde_json::from_str(r#"{"propertyTypes":[],"extensions":[],"interfaces":[{"name":"test.TargetA","properties":[{"id":"alpha","type":{"kind":"text"}}]},{"name":"test.TargetB","properties":[{"id":"beta","type":{"kind":"integer"}}]},{"name":"test.Left","links":[{"id":"owner","target":"test.TargetA","cardinality":{"to":"one","from":"many","required":true}}]},{"name":"test.Right","links":[{"id":"owner","target":"test.TargetB","cardinality":{"to":"one","from":"many","required":true}}]},{"name":"test.Both","extends":["test.Left","test.Right"]}]}"#).expect("parse");
    v["objectTypes"] = object_types.clone();
    serde_json::from_value(v).expect("inherited owner model")
}

#[test]
fn inherited_interface_link_intersections_keep_fields_and_inverses() {
    crate::check_property([false, true], |want_sources| {
        let mut types = Vec::new();
        if want_sources {
            types.push(serde_json::json!({"name":"test.Source","links":[{"id":"source_of","target":"test.TargetA","cardinality":{"to":"one","from":"many"},"inverse":"sources"}]}));
        }
        let mut model = inherited_owner_model(&serde_json::Value::Array(types));
        let first = model.env();
        model.interfaces[4].extends.reverse();
        assert_eq!(first.record("test.Both"), model.env().record("test.Both"));
        let Type::Record(target) = &first.record("test.Both").unwrap().fields["owner"].ty else {
            panic!("required reference")
        };
        let fields = &first.record(target).unwrap().fields;
        assert_eq!(
            (&fields["alpha"].ty, &fields["beta"].ty),
            (&Type::text(), &Type::Integer)
        );
        assert_eq!(fields.contains_key("sources"), want_sources);
        if want_sources {
            assert!(
                first
                    .record("test.TargetA")
                    .unwrap()
                    .fields
                    .contains_key("sources")
            );
        }
    });
}

#[test]
fn val_env_v2_binds_currency_sources_and_preserves_v1_projection() {
    use norn_expr::env::TypeEnvVersion::{V1, V2};
    let env = |property: &str| {
        ZenTypeEnv::input_only(
            BTreeMap::from([(
                "money".to_owned(),
                Type::Decimal {
                    scale: 2,
                    unit: None,
                    rounding: norn_ir::Rounding::Refuse,
                    currency_source: Some(norn_ir::metric::DimensionPath {
                        links: Vec::new(),
                        property: norn_ir::PropertyId(property.to_owned()),
                    }),
                    per_unit: None,
                },
            )]),
            EnvOptions::default(),
        )
        .unwrap()
    };
    let assert_projection = |a: &str, b: &str| {
        let (first, second) = (env(a), env(b));
        let current = first.reference().unwrap();
        assert_eq!(current.version, TYPE_ENV_VERSION);
        assert_eq!(current == second.reference().unwrap(), a == b);
        assert_eq!(
            first.reference_at_version(V1).unwrap(),
            second.reference_at_version(V1).unwrap()
        );
    };
    assert_projection("currency", "settlement_currency");
    #[cfg(not(target_arch = "wasm32"))]
    norn_testkit::hegel::Hegel::new(|tc| {
        use norn_testkit::hegel::generators::text;
        const LOWERCASE: &str = "abcdefghijklmnopqrstuvwxyz";
        let names = || text().alphabet(LOWERCASE).min_size(1).max_size(12);
        assert_projection(&tc.draw(names()), &tc.draw(names()));
    })
    .settings(norn_testkit::hegel::Settings::new().test_cases(256))
    .run();
    let first = env("currency");
    let old = first.reference_at_version(V1).unwrap();
    assert_ne!(old.sha256, first.reference_at_version(V2).unwrap().sha256);
    let bytes: serde_json::Value =
        serde_json::from_slice(&first.canonical_json().unwrap()).unwrap();
    assert_eq!(bytes["variables"]["input"]["kind"], "record");
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct LegacyDecimal {
        kind: String,
        scale: u64,
    }
    let value = &bytes["records"]["norn:Input"]["fields"]["money"]["type"];
    let error = serde_json::from_value::<LegacyDecimal>(value.clone())
        .err()
        .unwrap();
    assert!(error.to_string().contains("unknown field `currencySource`"));
    let legacy: LegacyDecimal =
        serde_json::from_value(serde_json::json!({"kind":"decimal","scale":2})).unwrap();
    assert_eq!((legacy.kind.as_str(), legacy.scale), ("decimal", 2));
}
