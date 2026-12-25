#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeSet;

use hegel::generators as gs;
use norn_api::kernel_set::project_marked_links;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

use crate::carried_markings::Failure;

const TYPES: [&str; 4] = ["yard.Box", "yard.Crate", "yard.Bay", "yard.Cold"];
const PARENTS: [Option<usize>; 4] = [None, Some(0), None, Some(2)];
const MARK: &str = "yard.private";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stated {
    Type,
    TypeAndForm,
    Extension,
}

impl Stated {
    const fn id(self) -> &'static str {
        match self {
            Self::Type | Self::TypeAndForm => "held",
            Self::Extension => "more__held",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Type {
    marked: bool,
    in_form: bool,
    link: Option<usize>,
    link_in: Stated,
}

fn line(mut kind: usize) -> BTreeSet<usize> {
    let mut found = BTreeSet::from([kind]);
    while let Some(parent) = PARENTS.get(kind).copied().flatten() {
        found.insert(parent);
        kind = parent;
    }
    found
}

fn put(place: &mut Value, key: &str, value: Value) {
    place[key] = value;
}

fn documents(types: &[Type]) -> Vec<Value> {
    let marking = json!({"id": MARK, "label": MARK, "severity": "high",
        "category": "restricted", "mask": {"kind": "redacted"}});
    let mut payloads = vec![json!({"entityVersion": "2.0", "markings": [marking]})];
    for ((name, parent), ty) in TYPES.iter().zip(PARENTS).zip(types) {
        let mut object = json!({"name": name, "properties": []});
        let mut form = json!({"name": name, "properties": {}});
        if let Some(parent) = parent.and_then(|parent| TYPES.get(parent)) {
            put(&mut object, "extends", json!(parent));
            put(&mut form, "extends", json!(parent));
        }
        if ty.marked {
            let place = if ty.in_form { &mut form } else { &mut object };
            put(place, "markings", json!([MARK]));
        }
        if let Some(target) = ty.link.and_then(|target| TYPES.get(target)) {
            let cardinality = json!({"from": "many", "required": false, "to": "one"});
            let link = json!({"target": target, "cardinality": cardinality});
            if ty.link_in == Stated::TypeAndForm {
                put(&mut form, "links", json!({"held": link}));
            }
            let mut listed = link;
            put(&mut listed, "id", json!(ty.link_in.id()));
            if ty.link_in == Stated::Extension {
                payloads.push(json!({"entityVersion": "2.0", "objectTypeExtension":
                    {"namespace": "more", "target": name, "links": [listed]}}));
            } else {
                put(&mut object, "links", json!([listed]));
            }
        }
        payloads.push(json!({"entityVersion": "2.0", "objectType": object,
            "extensions": {"norn.v2/1.0.0": {"object": form}}}));
    }
    let envelope = |(index, payload): (usize, &Value)| {
        json!({"irVersion": "0.1", "artifactId": format!("yard.part{index}.entity"),
            "kind": "entity", "namespace": "yard", "name": format!("part{index}"),
            "version": "1.0.0", "lifecycle": "draft", "dependencies": [],
            "scope": {"orgId": "org_demo", "environmentId": "dev"},
            "provenance": {"source": "authoring_sdk"}, "payload": payload})
    };
    payloads.iter().enumerate().map(envelope).collect()
}

fn expected(types: &[Type]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (kind, name) in TYPES.iter().enumerate() {
        let line = line(kind);
        let marked = types
            .iter()
            .enumerate()
            .any(|(owner, ty)| ty.marked && line.contains(&owner));
        let links: Vec<String> = types
            .iter()
            .zip(TYPES)
            .enumerate()
            .filter(|(owner, (ty, _))| {
                ty.link
                    .is_some_and(|target| line.contains(owner) || line.contains(&target))
            })
            .map(|(_, (ty, owner))| format!("{owner}.{}", ty.link_in.id()))
            .collect();
        if marked && !links.is_empty() {
            let links = links.into_iter().collect::<BTreeSet<_>>();
            let listed = links.into_iter().collect::<Vec<_>>().join(", ");
            found.insert(format!(
                "{name} is marked {MARK} as a whole and has links: {listed}. "
            ));
        }
    }
    found
}

fn check(types: &[Type]) -> Result<(), Failure> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents(types)))?;
    let told = project_marked_links(&artifacts, &[])?;
    let expected = expected(types);
    assert_eq!(told.len(), expected.len(), "{told:?} {expected:?}");
    for (told, expected) in told.iter().zip(&expected) {
        assert!(told.starts_with(expected), "{told} {expected}");
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(64))]
fn a_marked_type_is_named_with_every_link_it_can_have(tc: hegel::TestCase) {
    let types: Vec<Type> = TYPES
        .iter()
        .map(|_| Type {
            marked: tc.draw(gs::booleans()),
            in_form: tc.draw(gs::booleans()),
            link: tc
                .draw(gs::booleans())
                .then(|| tc.draw(crate::ints(0_usize, 3))),
            link_in: tc.draw(gs::sampled_from(vec![
                Stated::Type,
                Stated::TypeAndForm,
                Stated::Extension,
            ])),
        })
        .collect();
    assert_eq!(
        check(&types).map_err(|error| error.to_string()),
        Ok(()),
        "{types:?}"
    );
}
