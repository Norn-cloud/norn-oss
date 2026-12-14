#![allow(clippy::arithmetic_side_effects, reason = "integration tests")]
#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, clippy::panic, reason = "integration tests")]
#![allow(missing_docs, reason = "integration tests")]

use std::collections::BTreeMap;

use norn_ir::{ActionRoot, ObjectTypeDef, PropertyTypeDef};
use norn_projections::{
    CedarAttribute as CA, CedarPrincipalAttribute as CPA, project_cedar_schema_with_catalog,
    project_cedar_schema_with_catalog_and_principal_attributes,
};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::json;

fn obj(value: serde_json::Value) -> ObjectTypeDef {
    serde_json::from_value(value).expect("object type decodes")
}
fn prop(value: serde_json::Value) -> PropertyTypeDef {
    serde_json::from_value(value).expect("property type decodes")
}
fn act(value: serde_json::Value) -> ActionRoot {
    serde_json::from_value(value).expect("action decodes")
}
fn representative_model() -> (Vec<ObjectTypeDef>, Vec<PropertyTypeDef>, Vec<ActionRoot>) {
    let types = vec![
        obj(
            json!({"name": "alpha.Root", "properties": [{"id": "code", "type": {"kind": "ref", "name": "shared.code"}}, {"id": "enabled", "type": {"kind": "boolean"}}, {"id": "count", "type": {"kind": "integer"}}, {"id": "total", "type": {"kind": "decimal", "scale": 2}}, {"id": "payload", "type": {"kind": "json-ext"}}, {"id": "scope", "type": {"kind": "text"}}, {"id": "acted_by", "type": {"kind": "text"}}], "links": [{"id": "parent", "target": "alpha.Target", "cardinality": {"to": "one", "from": "many"}, "inverse": "children", "properties": [{"id": "rank", "type": {"kind": "integer"}}]}, {"id": "thing", "target": "alpha.NamedThing", "cardinality": {"to": "many", "from": "one"}, "inverse": "things"}]}),
        ),
        obj(
            json!({"name": "alpha.Child", "extends": "alpha.Root", "properties": [{"id": "code", "type": {"kind": "enum", "values": [{"value": "A"}]}}]}),
        ),
        obj(
            json!({"name": "alpha.Target", "implements": ["alpha.NamedThing"], "properties": [{"id": "scope", "type": {"kind": "text"}}]}),
        ),
        obj(json!({"name": "alpha.SpecialTarget", "extends": "alpha.Target"})),
    ];
    let catalog = vec![
        prop(json!({"name": "shared.code", "type": {"kind": "ref", "name": "shared.code_base"}})),
        prop(
            json!({"name": "shared.code_base", "type": {"kind": "text", "format": "uuid"}, "constraints": {"maxLength": 32, "pattern": "^[A-Z]+$"}}),
        ),
    ];
    let actions = vec![act(
        json!({"actionId": "alpha.update", "scopeRequired": ["org"], "idempotent": false, "ledgered": false, "inputSchema": {}, "outputSchema": {}, "effectProgram": {"kind": "upsert_input_object", "objectIdField": "id", "objectKind": "alpha.Root", "entityArtifactId": "alpha.Root", "entityArtifactVersion": "1.0.0"}}),
    )];
    (types, catalog, actions)
}
fn rendered(attribute: CA) -> &'static str {
    match attribute {
        CA::Bool => "Bool",
        CA::Long => "Long",
        CA::String | CA::Decimal => "String",
        CA::Link { many: false } => "{ type: String, key: String }",
        CA::Link { many: true } => "Set<{ type: String, key: String }>",
    }
}
#[test]
fn principal_attribute_projection_emits_only_safe_typed_actor_fields() {
    let objs = vec![obj(json!({"name": "demo.Note"}))];
    Hegel::new(|tc| {
        let pool = "business_unit|counts|enabled|_x9|scope|represents|acted_by|in|bad-name|9lives|x }; entity Escape {";
        let kinds = [(CPA::Bool, "Bool"), (CPA::Long, "Long"), (CPA::String, "String"), (CPA::BoolSet, "Set<Bool>"), (CPA::LongSet, "Set<Long>"), (CPA::StringSet, "Set<String>")];
        let drawn: Vec<(&str, usize)> = pool.split('|').filter(|_| tc.draw(gs::booleans())).map(|name| (name, tc.draw(gs::integers::<usize>().max_value(5)))).collect();
        let attrs: BTreeMap<String, CPA> = drawn.iter().map(|(name, kind)| ((*name).to_owned(), kinds[*kind].0)).collect();
        let p = project_cedar_schema_with_catalog_and_principal_attributes(&objs, &[], &[], &[], &attrs);
        let safe = |name: &str| ["business_unit", "counts", "enabled", "_x9"].contains(&name);
        let kept: BTreeMap<String, CPA> = attrs.iter().filter(|(name, _)| safe(name)).map(|(name, kind)| (name.clone(), *kind)).collect();
        assert_eq!((&p.principal_attributes, p.losses.len()), (&kept, attrs.len() - kept.len()));
        for (name, kind) in &drawn {
            assert_eq!(p.schema.contains(&format!("{name}?: {}", kinds[*kind].1)), safe(name), "{name}");
        }
        assert!(!p.schema.contains("bad-name") && !p.schema.contains("entity Escape"));
    })
    .settings(Settings::new().test_cases(64))
    .run();
}
#[test]
fn inheritance_catalog_refs_links_and_actions_project_deterministically() {
    Hegel::new(|tc| {
        let ids = ["code", "count", "flag", "total", "blob", "label", "scope", "acted_by", "in"];
        let concrete = json!([{"kind": "text"}, {"kind": "integer"}, {"kind": "boolean"}, {"kind": "decimal", "scale": 2}, {"kind": "json-ext"}, {"kind": "enum", "values": [{"value": "A"}]}]);
        let attribute = [Some(CA::String), Some(CA::Long), Some(CA::Bool), Some(CA::Decimal), None, Some(CA::String)];
        let names = ["shared.k0", "shared.k1", "shared.k2", "shared.k3", "shared.missing"];
        let pick = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let shape = || (pick(6), pick(4));
        let json_of = |(kind, target): (usize, usize)| match concrete.get(kind) {
            Some(value) => value.clone(),
            None => json!({"kind": "ref", "name": names[target]}),
        };
        let catalog: Vec<Option<(usize, usize)>> = (0..4).map(|_| tc.draw(gs::booleans()).then(shape)).collect();
        let resolve = |(mut kind, mut target): (usize, usize), subject: &str, losses: &mut Vec<(String, &str)>| {
            let mut seen = Vec::new();
            while kind == 6 {
                let reason = if seen.contains(&target) { "chain is cyclic" } else if let Some(Some(next)) = catalog.get(target) { seen.push(target); (kind, target) = *next; continue } else { "absent from the supplied catalog" };
                losses.push((format!("{subject} -> {}", names[target]), reason));
                return None;
            }
            attribute[kind]
        };
        let props = || ids.iter().copied().filter(|_| tc.draw(gs::booleans())).map(|id| (id, shape())).collect::<Vec<_>>();
        let (root_props, child_props) = (props(), props());
        let (to_many, from_many, child, special, on_target) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()), tc.draw(gs::booleans()), tc.draw(gs::booleans()), tc.draw(gs::booleans()));
        let card = |many: bool| ["one", "many"][usize::from(many)];
        let properties = |list: &[(&str, (usize, usize))]| list.iter().map(|(id, shape)| json!({"id": id, "type": json_of(*shape)})).collect::<Vec<_>>();
        let link = json!({"id": "parent", "target": "demo.Target", "cardinality": {"to": card(to_many), "from": card(from_many)}, "inverse": "children"});
        let mut types = vec![obj(json!({"name": "demo.Root", "properties": properties(&root_props), "links": [link]})), obj(json!({"name": "demo.Target"}))];
        types.extend(child.then(|| obj(json!({"name": "demo.Child", "extends": "demo.Root", "properties": properties(&child_props)}))));
        types.extend(special.then(|| obj(json!({"name": "demo.SpecialTarget", "extends": "demo.Target"}))));
        let mut catalog_defs: Vec<PropertyTypeDef> = catalog.iter().zip(names).filter_map(|(entry, name)| entry.map(|shape| prop(json!({"name": name, "type": json_of(shape)})))).collect();
        let kind = ["demo.Root", "demo.Target"][usize::from(on_target)];
        let mut actions = vec![act(json!({"actionId": "demo.update", "scopeRequired": ["org"], "idempotent": false, "ledgered": false, "inputSchema": {}, "outputSchema": {}, "effectProgram": {"kind": "upsert_input_object", "objectIdField": "id", "objectKind": kind, "entityArtifactId": kind, "entityArtifactVersion": "1.0.0"}}))];
        let p = project_cedar_schema_with_catalog(&types, &[], &catalog_defs, &actions);
        let mut losses = Vec::new();
        let mut model = |owner: &str, lists: &[&[(&str, (usize, usize))]]| {
            let effective: BTreeMap<&str, (usize, usize)> = lists.iter().flat_map(|list| list.iter().copied()).collect();
            let mut projected: BTreeMap<String, CA> = effective.into_iter().filter_map(|(id, shape)| Some((id.to_owned(), resolve(shape, &format!("{owner}.{id}"), &mut losses)?))).filter(|(id, _)| !["scope", "acted_by", "in"].contains(&id.as_str())).collect();
            projected.insert("parent".to_owned(), CA::Link { many: to_many });
            projected
        };
        let mut expected = BTreeMap::from([("demo.Root".to_owned(), model("demo.Root", &[&root_props]))]);
        expected.extend(child.then(|| ("demo.Child".to_owned(), model("demo.Child", &[&root_props, &child_props]))));
        let targets = [Some("demo.Target"), special.then_some("demo.SpecialTarget")];
        for target in targets.into_iter().flatten() {
            expected.insert(target.to_owned(), BTreeMap::from([("children".to_owned(), CA::Link { many: from_many })]));
        }
        assert_eq!(p.attributes, expected);
        for (owner, attributes) in &expected {
            let local = owner.trim_start_matches("demo.");
            assert!(p.schema.contains(&format!("entity {local} = {{")), "{owner}");
            for (id, attribute) in attributes {
                assert!(p.schema.contains(&format!("{id}?: {}", rendered(*attribute))));
            }
        }
        for (subject, reason) in losses {
            assert!(p.losses.iter().any(|loss| loss.subject == subject && loss.reason.contains(reason)), "{subject}");
        }
        let family = [(kind, true), ("demo.Child", child && !on_target), ("demo.SpecialTarget", special && on_target)];
        let acting: BTreeMap<_, _> = family.into_iter().filter(|(_, present)| *present).map(|(name, _)| (norn_ir::ObjectTypeName(name.into()), vec!["demo.update".to_owned()])).collect();
        assert_eq!(p.resource_actions, acting);
        assert!(p.losses.windows(2).all(|pair| pair[0] < pair[1]));
        types.reverse();
        catalog_defs.reverse();
        actions.reverse();
        assert_eq!(p, project_cedar_schema_with_catalog(&types, &[], &catalog_defs, &actions));
    })
    .settings(Settings::new().test_cases(96))
    .run();
}
#[test]
fn cedar_rejects_reserved_keywords_host_collisions_and_duplicate_action_resource_actions() {
    crate::check_property(2..=6, |duplicates| {
        let (mut types, properties, actions) = representative_model();
        types.extend([
        obj(json!({"name": "Norn.Custom", "properties": [{"id": "in", "type": {"kind": "text"}}]})),
        obj(json!({"name": "norn.Ledger", "properties": [{"id": "note", "type": {"kind": "text"}}]})),
        obj(json!({"name": "alpha.KeywordTest", "properties": [{"id": "in", "type": {"kind": "text"}}, {"id": "action", "type": {"kind": "text"}}]})),
    ]);
        let dup = vec![actions[0].clone(); duplicates];
        let p = project_cedar_schema_with_catalog(&types, &[], &properties, &dup);
        assert!(!p.schema.contains("entity Custom") && !p.schema.contains("entity Ledger"));
        assert!(
            !p.attributes["alpha.KeywordTest"].contains_key("in")
                && p.attributes["alpha.KeywordTest"].contains_key("action")
        );
        assert!(p.resource_actions.is_empty());
    });
}
