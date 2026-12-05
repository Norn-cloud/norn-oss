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

use std::collections::{BTreeMap, BTreeSet};

use super::support::{Model, name};
use norn_expr::{EnvError, EnvOptions, FieldSource, TYPE_ENV_VERSION, Type, ZenTypeEnv};
use norn_ir::{InterfaceDef, PropertyType, PropertyTypeName};

#[test]
fn derivation_is_deterministic_and_order_independent() {
    let model = Model::retail();
    let mut reversed = Model::retail();
    reversed.object_types.reverse();
    reversed.property_types.reverse();
    assert_eq!(
        model.env().content_sha256().unwrap(),
        reversed.env().content_sha256().unwrap()
    );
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

#[test]
fn supplied_registry_refs_are_opaque_without_blocking_other_records() {
    let interfaces: [InterfaceDef; 1] = [serde_json::from_value(serde_json::json!({
        "name": "test.CurrencyBearing",
        "properties": [{ "id": "currency", "type": { "kind": "ref", "name": "iso4217.currency_code" } }]
    }))
    .unwrap()];
    let definitions = norn_expr::EntityDefinitions {
        interfaces: &interfaces,
        ..norn_expr::EntityDefinitions::default()
    };
    let registry = BTreeSet::from([PropertyTypeName("iso4217.currency_code".to_owned())]);
    let env =
        ZenTypeEnv::from_artifact_set_with_registry(&definitions, &registry, EnvOptions::default())
            .unwrap();
    assert_eq!(
        field(&env, "test.CurrencyBearing", "currency").0,
        Type::Json
    );
    assert!(matches!(
        ZenTypeEnv::from_artifact_set(&definitions, EnvOptions::default()),
        Err(errors) if matches!(errors.first(), Some(EnvError::Unresolved { name, .. }) if name == "iso4217.currency_code")
    ));
    let checking_env = ZenTypeEnv::from_artifact_set_for_checking(
        &definitions,
        &BTreeSet::new(),
        EnvOptions::default(),
    )
    .unwrap();
    assert_eq!(
        field(&checking_env, "test.CurrencyBearing", "currency").0,
        Type::Json
    );
}

fn derive(model: &Model) -> Vec<EnvError> {
    ZenTypeEnv::from_artifact_set(&model.definitions(), EnvOptions::default())
        .expect_err("derivation must fail closed")
}

#[test]
fn derivation_fails_closed() {
    let mut model = Model::retail();
    model.object_types[1].extends = Some(name("retail.Missing"));
    assert!(derive(&model).contains(&EnvError::Unresolved {
        site: "retail.BundleSku.extends".into(),
        name: "retail.Missing".into()
    }));

    let mut model = Model::retail();
    model.object_types[0].extends = Some(name("retail.BundleSku"));
    assert!(
        derive(&model)
            .iter()
            .any(|e| matches!(e, EnvError::Cycle { .. }))
    );

    let mut model = Model::retail();
    model.property_types[2].property_type = PropertyType::Ref {
        name: norn_ir::PropertyTypeName("commerce.short_note".into()),
        additivity: norn_ir::PropertyAdditivity::Undeclared {},
        unit_source: Vec::new(),
    };
    assert!(
        derive(&model)
            .iter()
            .any(|e| matches!(e, EnvError::Cycle { .. }))
    );

    let mut model = Model::retail();
    model.object_types[3].links[0].target = name("crm.Missing");
    assert!(derive(&model).contains(&EnvError::Unresolved {
        site: "commerce.SalesOrder.customer".into(),
        name: "crm.Missing".into()
    }));

    let mut model = Model::retail();
    let duplicate = model.object_types[2].clone();
    model.object_types.push(duplicate);
    assert!(derive(&model).contains(&EnvError::DuplicateName {
        name: "crm.Customer".into()
    }));

    let mut model = Model::retail();
    model.extensions[0].target = name("crm.Missing");
    assert!(
        derive(&model)
            .iter()
            .any(|e| matches!(e, EnvError::Unresolved { name, .. } if name == "crm.Missing"))
    );

    let mut model = Model::retail();
    model.object_types[3].links[0].inverse = Some(norn_ir::LinkId("email".into()));
    assert!(derive(&model).contains(&EnvError::MemberCollision {
        record: "crm.Customer".into(),
        member: "email".into()
    }));
}

#[test]
fn interface_parent_read_contracts_intersect_independently_of_parent_order() {
    let mut model: Model = serde_json::from_value(serde_json::json!({"propertyTypes":[],"extensions":[],"objectTypes":[],"interfaces":[{"name":"test.Left","properties":[{"id":"state","type":{"kind":"enum","values":[{"value":"a"},{"value":"b"}]}}]},{"name":"test.Right","properties":[{"id":"state","type":{"kind":"enum","values":[{"value":"b"},{"value":"c"}]},"constraints":{"nullable":true}}]},{"name":"test.Both","extends":["test.Left","test.Right"]}]})).unwrap();
    let first = model.env();
    model.interfaces[2].extends.reverse();
    let second = model.env();
    assert_eq!(first.record("test.Both"), second.record("test.Both"));
    assert_eq!(
        first.record("test.Both").unwrap().fields["state"].ty,
        Type::enumeration(["b"])
    );
}

#[test]
fn inherited_interface_link_intersections_keep_every_guaranteed_target_field() {
    let mut model: Model = serde_json::from_value(serde_json::json!({
        "propertyTypes":[],"extensions":[],"objectTypes":[],
        "interfaces":[
            {"name":"test.TargetA","properties":[{"id":"alpha","type":{"kind":"text"}}]},
            {"name":"test.TargetB","properties":[{"id":"beta","type":{"kind":"integer"}}]},
            {"name":"test.Left","links":[{"id":"owner","target":"test.TargetA","cardinality":{"to":"one","from":"many","required":true}}]},
            {"name":"test.Right","links":[{"id":"owner","target":"test.TargetB","cardinality":{"to":"one","from":"many","required":true}}]},
            {"name":"test.Both","extends":["test.Left","test.Right"]}
        ]
    })).unwrap();
    let first = model.env();
    model.interfaces[4].extends.reverse();
    let second = model.env();
    assert_eq!(first.record("test.Both"), second.record("test.Both"));
    let Type::Record(target) = &first.record("test.Both").unwrap().fields["owner"].ty else {
        panic!("required reference")
    };
    let fields = &first.record(target).unwrap().fields;
    assert_eq!(fields["alpha"].ty, Type::text());
    assert_eq!(fields["beta"].ty, Type::Integer);
}

#[test]
fn an_intersection_of_inherited_link_targets_keeps_their_inverse_roles() {
    let model: Model = serde_json::from_value(serde_json::json!({
        "propertyTypes":[],"extensions":[],
        "interfaces":[
            {"name":"test.TargetA","properties":[{"id":"alpha","type":{"kind":"text"}}]},
            {"name":"test.TargetB","properties":[{"id":"beta","type":{"kind":"integer"}}]},
            {"name":"test.Left","links":[{"id":"owner","target":"test.TargetA","cardinality":{"to":"one","from":"many","required":true}}]},
            {"name":"test.Right","links":[{"id":"owner","target":"test.TargetB","cardinality":{"to":"one","from":"many","required":true}}]},
            {"name":"test.Both","extends":["test.Left","test.Right"]}
        ],
        "objectTypes":[{"name":"test.Source","links":[{"id":"source_of","target":"test.TargetA",
            "cardinality":{"to":"one","from":"many"},"inverse":"sources"}]}]
    }))
    .unwrap();
    let env = model.env();
    assert!(
        env.record("test.TargetA")
            .unwrap()
            .fields
            .contains_key("sources")
    );
    let Type::Record(target) = &env.record("test.Both").unwrap().fields["owner"].ty else {
        panic!("required reference")
    };
    let fields = &env.record(target).unwrap().fields;
    assert!(fields.contains_key("alpha") && fields.contains_key("beta"));
    assert!(
        fields.contains_key("sources"),
        "every combined target satisfies test.TargetA, so its inverse role is readable: {fields:?}"
    );
}

#[test]
fn intersections_created_while_merging_inverses_get_their_own_inverse_roles() {
    let model: Model = serde_json::from_value(serde_json::json!({
        "propertyTypes":[],"extensions":[],
        "interfaces":[
            {"name":"test.TargetA","properties":[{"id":"alpha","type":{"kind":"text"}}]},
            {"name":"test.TargetB","properties":[{"id":"beta","type":{"kind":"integer"}}]},
            {"name":"test.Left","links":[{"id":"owner","target":"test.TargetA","cardinality":{"to":"one","from":"many","required":true}}]},
            {"name":"test.Right","links":[{"id":"owner","target":"test.TargetB","cardinality":{"to":"one","from":"many","required":true}}]},
            {"name":"test.Both","extends":["test.Left","test.Right"]}
        ],
        "objectTypes":[
            {"name":"test.SourceA","links":[{"id":"to_a","target":"test.TargetA","cardinality":{"to":"one","from":"many"},"inverse":"sources"}]},
            {"name":"test.SourceB","links":[{"id":"to_b","target":"test.TargetB","cardinality":{"to":"one","from":"many"},"inverse":"sources"}]},
            {"name":"test.Note","links":[{"id":"about","target":"test.SourceA","cardinality":{"to":"one","from":"many"},"inverse":"notes"}]}
        ]
    }))
    .unwrap();
    let env = model.env();
    let Type::Record(owner) = &env.record("test.Both").unwrap().fields["owner"].ty else {
        panic!("required reference")
    };
    let Type::List(sources) = &env.record(owner).unwrap().fields["sources"].ty else {
        panic!("both targets expose a to-many inverse named sources")
    };
    let Type::Record(source) = &**sources else {
        panic!("inverse elements are records")
    };
    let fields = &env.record(source).unwrap().fields;
    assert!(
        fields.contains_key("notes"),
        "every combined source is a test.SourceA, so its inverse role is readable: {fields:?}"
    );
}

#[test]
fn structured_properties_inherited_from_two_parents_keep_both_parents_members() {
    let mut model: Model = serde_json::from_value(serde_json::json!({
        "propertyTypes":[],"extensions":[],"objectTypes":[],
        "interfaces":[
            {"name":"test.Left","properties":[{"id":"address","type":{"kind":"record","members":[
                {"id":"city","type":{"kind":"text"}}]}}]},
            {"name":"test.Right","properties":[{"id":"address","type":{"kind":"record","members":[
                {"id":"city","type":{"kind":"text"}},{"id":"zip","type":{"kind":"text"}}]}}]},
            {"name":"test.Both","extends":["test.Left","test.Right"]}
        ]
    }))
    .unwrap();
    let first = model.env();
    model.interfaces[2].extends.reverse();
    let second = model.env();
    for env in [&first, &second] {
        let Type::Record(address) = &env.record("test.Both").unwrap().fields["address"].ty else {
            panic!("a structured property is a record")
        };
        let members = &env.record(address).unwrap().fields;
        assert!(
            members.contains_key("city") && members.contains_key("zip"),
            "both parents' members are guaranteed: {members:?}"
        );
    }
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

#[test]
fn val_env_schema_member_paths_do_not_alias_nested_or_array_records() {
    let schema: norn_ir::JsonValue = serde_json::from_str(r#"{"type":"object","properties":{"a.b":{"type":"object","properties":{},"additionalProperties":false},"a":{"type":"object","properties":{"b":{"type":"object","properties":{},"additionalProperties":false}},"additionalProperties":false}},"additionalProperties":false}"#).unwrap();
    let schema = norn_expr::schema::Schema::parse(&schema, "schema").unwrap();
    let mut records = std::collections::BTreeMap::new();
    let root = schema.expression_type("root", &mut records);
    assert_eq!(records.len(), 4);
    assert_eq!(root, Type::Record("root".into()));
}
