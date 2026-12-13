#![allow(clippy::arithmetic_side_effects, reason = "fixtures")]
#![allow(clippy::expect_used, clippy::panic, reason = "fixtures")]
#![allow(clippy::indexing_slicing, clippy::pedantic, reason = "fixtures")]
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

#[test]
fn supplied_registry_refs_are_opaque_without_blocking_other_records() {
    let ifaces: [InterfaceDef; 1] = [serde_json::from_value(serde_json::json!({
        "name": "test.CurrencyBearing",
        "properties": [{ "id": "currency", "type": { "kind": "ref", "name": "iso4217.currency_code" } }]
    }))
    .unwrap()];
    let defs = norn_expr::EntityDefinitions {
        interfaces: &ifaces,
        ..Default::default()
    };
    let reg = BTreeSet::from([PropertyTypeName("iso4217.currency_code".into())]);
    crate::check_property(
        [
            ZenTypeEnv::from_artifact_set_with_registry(&defs, &reg, EnvOptions::default())
                .unwrap(),
            ZenTypeEnv::from_artifact_set_for_checking(
                &defs,
                &BTreeSet::new(),
                EnvOptions::default(),
            )
            .unwrap(),
        ],
        |env| {
            assert_eq!(
                field(&env, "test.CurrencyBearing", "currency").0,
                Type::Json
            );
        },
    );
    assert!(matches!(
        ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default()),
        Err(e) if matches!(e.first(), Some(EnvError::Unresolved { name, .. }) if name == "iso4217.currency_code")
    ));
}

fn derive(model: &Model) -> Vec<EnvError> {
    ZenTypeEnv::from_artifact_set(&model.definitions(), EnvOptions::default())
        .expect_err("derivation must fail closed")
}

#[test]
fn derivation_fails_closed() {
    type Case = (fn(&mut Model), fn(&EnvError) -> bool);
    let cases: [Case; 7] = [
        (
            |m| m.object_types[1].extends = Some(name("retail.Missing")),
            |e| matches!(e, EnvError::Unresolved { site, name } if site == "retail.BundleSku.extends" && name == "retail.Missing"),
        ),
        (
            |m| m.object_types[0].extends = Some(name("retail.BundleSku")),
            |e| matches!(e, EnvError::Cycle { .. }),
        ),
        (
            |m| {
                m.property_types[2].property_type = PropertyType::Ref {
                    name: PropertyTypeName("commerce.short_note".into()),
                    additivity: norn_ir::PropertyAdditivity::Undeclared {},
                    unit_source: Vec::new(),
                };
            },
            |e| matches!(e, EnvError::Cycle { .. }),
        ),
        (
            |m| m.object_types[3].links[0].target = name("crm.Missing"),
            |e| matches!(e, EnvError::Unresolved { site, name } if site == "commerce.SalesOrder.customer" && name == "crm.Missing"),
        ),
        (
            |m| m.object_types.push(m.object_types[2].clone()),
            |e| matches!(e, EnvError::DuplicateName { name } if name == "crm.Customer"),
        ),
        (
            |m| m.extensions[0].target = name("crm.Missing"),
            |e| matches!(e, EnvError::Unresolved { name, .. } if name == "crm.Missing"),
        ),
        (
            |m| m.object_types[3].links[0].inverse = Some(norn_ir::LinkId("email".into())),
            |e| matches!(e, EnvError::MemberCollision { record, member } if record == "crm.Customer" && member == "email"),
        ),
    ];
    crate::check_property(cases, |(mutate, expect)| {
        let mut model = Model::retail();
        mutate(&mut model);
        assert!(derive(&model).iter().any(expect));
    });
}

#[test]
fn interface_parent_read_contracts_intersect_independently_of_parent_order() {
    crate::check_property(["b", "d", "shared"], |common| {
        let mut model: Model = serde_json::from_str(r#"{"propertyTypes":[],"extensions":[],"objectTypes":[],"interfaces":[{"name":"test.Left","properties":[{"id":"state","type":{"kind":"enum","values":[{"value":"a"},{"value":"b"}]}}]},{"name":"test.Right","properties":[{"id":"state","type":{"kind":"enum","values":[{"value":"b"},{"value":"c"}]},"constraints":{"nullable":true}}]},{"name":"test.Both","extends":["test.Left","test.Right"]}]}"#.replace("\"b\"",&format!("\"{common}\"")).as_str()).unwrap();
        let first = model.env();
        model.interfaces[2].extends.reverse();
        assert_eq!(first.record("test.Both"), model.env().record("test.Both"));
        assert_eq!(
            first.record("test.Both").unwrap().fields["state"].ty,
            Type::enumeration([common])
        );
    });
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
fn intersections_created_while_merging_inverses_get_their_own_inverse_roles() {
    crate::check_property(
        ["test.SourceA", "test.Primary", "test.Base"],
        |source_type| {
            let env = inherited_owner_model(&serde_json::from_str(r#"[{"name":"test.SourceA","links":[{"id":"to_a","target":"test.TargetA","cardinality":{"to":"one","from":"many"},"inverse":"sources"}]},{"name":"test.SourceB","links":[{"id":"to_b","target":"test.TargetB","cardinality":{"to":"one","from":"many"},"inverse":"sources"}]},{"name":"test.Note","links":[{"id":"about","target":"test.SourceA","cardinality":{"to":"one","from":"many"},"inverse":"notes"}]}]"#.replace("test.SourceA",source_type).as_str()).unwrap()).env();
            let Type::Record(owner) = &env.record("test.Both").unwrap().fields["owner"].ty else {
                panic!("required reference")
            };
            let Type::List(sources) = &env.record(owner).unwrap().fields["sources"].ty else {
                panic!("expected sources")
            };
            let Type::Record(source) = &**sources else {
                panic!("record")
            };
            assert!(env.record(source).unwrap().fields.contains_key("notes"));
            let shared: Model = serde_json::from_str(r#"{"propertyTypes":[],"extensions":[],"interfaces":[{"name":"test.Tracked","properties":[{"id":"tracked_at","type":{"kind":"text"}}]}],"objectTypes":[{"name":"test.Target"},{"name":"test.Base","properties":[{"id":"base_id","type":{"kind":"text"}}]},{"name":"test.SubA","extends":"test.Base","implements":["test.Tracked"],"links":[{"id":"t","target":"test.Target","cardinality":{"to":"one","from":"many"},"inverse":"items"}]},{"name":"test.SubB","extends":"test.Base","implements":["test.Tracked"],"links":[{"id":"t","target":"test.Target","cardinality":{"to":"one","from":"many"},"inverse":"items"}]}]}"#).unwrap();
            let se = shared.env();
            let Type::List(elem) = &se.record("test.Target").unwrap().fields["items"].ty else {
                panic!("expected shared inverse list")
            };
            let Type::Record(en) = &**elem else {
                panic!("record")
            };
            let ef = &se.record(en).unwrap().fields;
            assert!(ef.contains_key("base_id") && ef.contains_key("tracked_at"));
        },
    );
}

#[test]
fn structured_properties_inherited_from_two_parents_keep_both_parents_members() {
    let mut model: Model = serde_json::from_str(r#"{"propertyTypes":[],"extensions":[],"objectTypes":[],"interfaces":[{"name":"test.Left","properties":[{"id":"address","type":{"kind":"record","members":[{"id":"city","type":{"kind":"text"}}]}}]},{"name":"test.Right","properties":[{"id":"address","type":{"kind":"record","members":[{"id":"city","type":{"kind":"text"}},{"id":"zip","type":{"kind":"text"}}]}}]},{"name":"test.Both","extends":["test.Left","test.Right"]}]}"#).unwrap();
    let first = model.env();
    model.interfaces[2].extends.reverse();
    crate::check_property([&first, &model.env()], |env| {
        let Type::Record(addr) = &env.record("test.Both").unwrap().fields["address"].ty else {
            panic!("structured record")
        };
        let m = &env.record(addr).unwrap().fields;
        assert!(m.contains_key("city") && m.contains_key("zip"));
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

#[test]
fn val_env_schema_member_paths_do_not_alias_nested_or_array_records() {
    crate::check_property(["root", "object", "parent"], |root_id| {
        let schema: norn_ir::JsonValue = serde_json::from_str(r#"{"type":"object","properties":{"a.b":{"type":"object","properties":{},"additionalProperties":false},"a":{"type":"object","properties":{"b":{"type":"object","properties":{},"additionalProperties":false}},"additionalProperties":false}},"additionalProperties":false}"#).unwrap();
        let schema = norn_expr::schema::Schema::parse(&schema, "schema").unwrap();
        let mut records = std::collections::BTreeMap::new();
        let root = schema.expression_type(root_id, &mut records);
        assert_eq!(records.len(), 4);
        assert_eq!(root, Type::Record(root_id.into()));
    });
}

#[test]
fn decimal_binding_v1_refusal_and_v3_owner_hashing() {
    use norn_expr::env::TypeEnvVersion;
    use norn_ir::InterfaceName;

    let binding = Type::DecimalBinding {
        group: "mass".into(),
    };
    crate::check_property(
        [
            binding.clone(),
            binding.clone().optional(),
            binding.clone().list(),
            binding.clone().list().optional(),
            binding.optional().list(),
        ],
        |ty| {
            let env = ZenTypeEnv::input_only(
                BTreeMap::from([("qty".to_owned(), ty)]),
                EnvOptions::default(),
            )
            .expect("env");
            assert!(env.reference_at_version(TypeEnvVersion::V1).is_err());
            assert_eq!(
                env.reference_at_version(TypeEnvVersion::V2)
                    .expect("v2")
                    .version,
                2
            );
            assert_eq!(
                env.reference_at_version(TypeEnvVersion::V3)
                    .expect("v3")
                    .version,
                3
            );
        },
    );

    let make_iface = |name: &str, extends: &[&str], bindings: &[(&str, &str)]| -> InterfaceDef {
        let properties: Vec<_> = bindings
            .iter()
            .map(|(id, group)| {
                serde_json::json!({"id": id, "type": {"kind": "decimal-binding", "group": group}})
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "name": name,
            "extends": extends,
            "properties": properties,
        }))
        .expect("interface")
    };
    let parent = make_iface("toy.Parent", &[], &[("x", "g"), ("y", "g")]);
    let child_inherited = make_iface("toy.Child", &["toy.Parent"], &[]);
    let child_redeclared = make_iface("toy.Child", &["toy.Parent"], &[("x", "g")]);
    let build = |interfaces: &[InterfaceDef]| {
        let defs = norn_expr::EntityDefinitions {
            interfaces,
            ..Default::default()
        };
        ZenTypeEnv::from_artifact_set_for_checking(&defs, &BTreeSet::new(), EnvOptions::default())
            .expect("env")
            .bind_interface_self(&InterfaceName("toy.Child".to_owned()))
            .expect("self")
    };
    let inherited = build(&[parent.clone(), child_inherited]);
    let redeclared = build(&[parent, child_redeclared]);
    assert_eq!(inherited.reference().expect("ref").version, 3);
    assert!(inherited.reference_at_version(TypeEnvVersion::V1).is_err());
    assert_ne!(
        inherited.to_canonical_value(),
        redeclared.to_canonical_value()
    );
    assert_ne!(
        inherited.content_sha256().expect("sha"),
        redeclared.content_sha256().expect("sha")
    );
    assert_eq!(
        inherited
            .reference_at_version(TypeEnvVersion::V2)
            .expect("v2"),
        redeclared
            .reference_at_version(TypeEnvVersion::V2)
            .expect("v2")
    );
    let v2 = String::from_utf8(
        inherited
            .canonical_json_at_version(TypeEnvVersion::V2)
            .expect("v2 json"),
    )
    .expect("utf8");
    assert!(!v2.contains("decimalBindingOwners"));
}
