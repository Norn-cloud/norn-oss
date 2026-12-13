#![allow(clippy::expect_used, missing_docs, reason = "integration-test crate")]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use std::collections::BTreeSet;

use crate::checker_fixture::code_pointers;
use norn_checker::{EntityContext, EntityModel, check_entity_model, effective_object_types};
use norn_ir::{
    ExtensionNamespace, InterfaceDef, ObjectTypeDef, ObjectTypeExtension, PropertyTypeDef,
    PropertyTypeName,
};
use norn_testkit::hegel;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Layer {
    interfaces: Vec<InterfaceDef>,
    object_types: Vec<ObjectTypeDef>,
    extensions: Vec<ObjectTypeExtension>,
}

impl Layer {
    fn model(&self) -> EntityModel<'_> {
        EntityModel {
            interfaces: &self.interfaces,
            object_types: &self.object_types,
            extensions: &self.extensions,
        }
    }
}

fn layer(json: Value) -> Layer {
    serde_json::from_value(json).expect("layer decodes")
}

macro_rules! fixtures {
    ($directory:literal; $($name:literal),+ $(,)?) => {
        vec![$(serde_json::from_str(include_str!(concat!(
            "../../../fixtures/ir/entity-v2/", $directory, "/", $name, ".json"
        ))).expect("fixture decodes")),+]
    };
}

fn base() -> Layer {
    Layer {
        interfaces: fixtures!("interfaces"; "party.interface", "order.interface"),
        object_types: fixtures!("object-types"; "customer.object-type", "employee.object-type",
            "key-account.object-type", "sales-order.object-type", "billing-profile.object-type",
            "project.object-type", "meta-table.object-type"),
        ..Layer::default()
    }
}

fn registry() -> BTreeSet<PropertyTypeName> {
    BTreeSet::from([PropertyTypeName("iso4217.currency_code".to_owned())])
}

fn catalog() -> Vec<PropertyTypeDef> {
    fixtures!("property-types"; "text.property-type", "boolean.property-type", "ref.property-type", "decimal.property-type")
}

fn run(candidate: &Layer, base: &Layer, tenant: Option<&str>) -> Vec<(String, String)> {
    let tenant = tenant.map(|name| ExtensionNamespace(name.to_owned()));
    code_pointers(check_entity_model(
        &candidate.model(),
        &EntityContext {
            base: base.model(),
            tenant: tenant.as_ref(),
            catalog: &catalog(),
            registry: &registry(),
        },
    ))
}

#[test]
fn inheritance_models() {
    use hegel::generators::integers;

    hegel::Hegel::new(|tc| {
        let size = usize::from(tc.draw(integers::<u8>().min_value(1).max_value(10)));
        let flags = (0..size).map(|_| tc.draw(integers::<u8>().min_value(0).max_value(1)) == 1).collect::<Vec<_>>();
        let mut previous = None;
        let definitions = flags.iter().enumerate().map(|(index, protected)| {
            let name = format!("test.Level{index}");
            let mut def = json!({"name":name,"properties":[{"id":"system","type":{"kind":"integer"},"protected":protected}]});
            if let Some(parent) = previous.replace(name) {
                def["extends"] = json!(parent);
            }
            def
        }).collect::<Vec<_>>();
        let candidate = layer(json!({"objectTypes":definitions}));
        let context = EntityContext {base: EntityModel::EMPTY, tenant: None, catalog: &[], registry: &BTreeSet::new()};
        assert_eq!(check_entity_model(&candidate.model(), &context), []);
        let effective = effective_object_types(&candidate.model(), &context).expect("effective views");
        let mut protected = false;
        for (index, flag) in flags.into_iter().enumerate() {
            protected |= flag;
            let (view, _) = effective.get(&index).expect("type view");
            assert_eq!(view.property("system").expect("property").protected(), protected);
        }

        let mut expected = Vec::new();
        let mut interfaces = Vec::new();
        for index in 0..size {
            let mask = tc.draw(integers::<u16>());
            let declared = match tc.draw(integers::<u8>().min_value(0).max_value(2)) {
                0 => None, 1 => Some(false), _ => Some(true),
            };
            let parents = (0..index).filter(|parent| mask & (1 << parent) != 0).collect::<Vec<_>>();
            let mut def = json!({"name":format!("test.Node{index}"),"extends":parents.iter().map(|parent| format!("test.Node{parent}")).collect::<Vec<_>>()});
            if let Some(happening) = declared {
                def["role"] = json!(if happening {"happening"} else {"thing"});
            }
            let roles = parents.iter().map(|parent| expected.get(*parent).copied().flatten().and_then(Result::ok)).collect::<Option<BTreeSet<_>>>();
            expected.push(roles.map(|roles| {
                if roles.len() > 1 {
                    Err("core.graph.role_conflict")
                } else if let Some(inherited) = roles.first() {
                    if declared.is_some_and(|role| role != *inherited) { Err("core.graph.role_mismatch") } else { Ok(*inherited) }
                } else {
                    Ok(declared.unwrap_or(false))
                }
            }));
            interfaces.push(def);
        }
        let doc = json!({"interfaces":interfaces});
        let found = run(&layer(doc.clone()), &Layer::default(), None);
        assert!(found.iter().all(|(_, ptr)| doc.pointer(ptr).is_some()));
        assert_eq!(found.iter().map(|(code, _)| code.as_str()).collect::<Vec<_>>(),
            expected.into_iter().flatten().filter_map(Result::err).collect::<Vec<_>>());
    }).settings(hegel::Settings::new().test_cases(64).derandomize(true).database(None)).run();
}
