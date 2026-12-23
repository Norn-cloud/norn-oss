#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "property checks over synthetic definitions"
)]

use std::collections::BTreeSet;

use norn_checker::carried_markings::{CarriedMarkings, MarkingContracts};
use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::v2_ext::codes::DEFINITION_UNREADABLE;
use norn_ir::ArtifactEnvelope;
use norn_ir::marking_wire::{EntityMarkings, UNREADABLE_MARKING};
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

use crate::checker_fixture::{hegel, ints};

const INTERFACES: usize = 5;
const TYPES: usize = 3;
const SHARED: usize = 3;
const FIELDS: [&str; 3] = ["amount", "note", "until"];
const MARKINGS: [&str; 3] = ["m.a", "m.b", "m.c"];

#[derive(Debug, Clone)]
struct Shared {
    markings: BTreeSet<usize>,
    uses: Option<usize>,
    record: bool,
}

#[derive(Debug, Clone)]
struct Field {
    id: usize,
    stated: BTreeSet<usize>,
    uses: Option<usize>,
    resolved: BTreeSet<usize>,
}

#[derive(Debug, Clone)]
struct Form {
    parents: BTreeSet<usize>,
    whole: BTreeSet<usize>,
    fields: Vec<Field>,
}

#[derive(Debug, Clone, Default)]
struct Declared {
    form: Option<Form>,
    parents: BTreeSet<usize>,
    base: Option<usize>,
    whole: BTreeSet<usize>,
    fields: Vec<Field>,
    added: BTreeSet<(usize, usize)>,
}

type Found = BTreeSet<(Option<usize>, usize)>;

fn name(index: usize) -> String {
    let kind = if index < INTERFACES { "I" } else { "T" };
    format!("sample.{kind}{index}")
}

fn markings(chosen: &BTreeSet<usize>) -> Vec<&'static str> {
    chosen.iter().map(|marking| MARKINGS[*marking]).collect()
}

fn shape(uses: Option<usize>, record: bool) -> Value {
    let Some(uses) = uses else {
        return json!({"kind": "text"});
    };
    let shared = json!({"kind": "ref", "name": format!("sample.shared{uses}")});
    if record {
        json!({"kind": "record", "members": [{"id": "part", "type": shared}]})
    } else {
        shared
    }
}

fn object_form(index: usize, form: &Form) -> Value {
    let parents: Vec<String> = form.parents.iter().copied().map(name).collect();
    let mut object = json!({
        "name": name(index), "implements": parents, "markings": markings(&form.whole),
        "properties": {}
    });
    for field in &form.fields {
        let mut stated = json!({"markings": markings(&field.stated)});
        if let Some(uses) = field.uses {
            stated["named"] = json!(format!("sample.shared{uses}"));
        }
        object["properties"][FIELDS[field.id]] = stated;
    }
    object
}

fn payloads(graph: &[Declared], shared: &[Shared]) -> Vec<Value> {
    let types: Vec<Value> = shared
        .iter()
        .enumerate()
        .map(|(index, shared)| {
            json!({
                "name": format!("sample.shared{index}"), "markings": markings(&shared.markings),
                "type": shape(shared.uses, shared.record)
            })
        })
        .collect();
    let mut payloads = vec![json!({"propertyTypes": types})];
    for (index, declared) in graph.iter().enumerate() {
        let properties: Vec<Value> = declared
            .fields
            .iter()
            .map(|field| {
                json!({
                    "id": FIELDS[field.id], "markings": markings(&field.stated),
                    "type": shape(field.uses, field.id == 0)
                })
            })
            .collect();
        let parents: Vec<String> = declared.parents.iter().copied().map(name).collect();
        let whole = markings(&declared.whole);
        payloads.push(if index < INTERFACES {
            json!({"interface": {
                "name": name(index), "extends": parents, "markings": whole,
                "properties": properties
            }})
        } else {
            json!({"objectType": {
                "name": name(index), "implements": parents, "markings": whole,
                "extends": declared.base.map(name), "properties": properties
            }})
        });
        if let (Some(form), Some(payload)) = (&declared.form, payloads.last_mut()) {
            payload["extensions"] = json!({(EXTENSION_KEY): {"object": object_form(index, form)}});
        }
        for (field, marking) in &declared.added {
            payloads.push(json!({"objectTypeExtension": {
                "target": name(index),
                "properties": [{"id": FIELDS[*field], "markings": [MARKINGS[*marking]]}]
            }}));
        }
    }
    payloads
}

fn contracts(graph: &[Declared], shared: &[Shared]) -> MarkingContracts {
    MarkingContracts::of_payloads(payloads(graph, shared).into_iter().map(|payload| {
        serde_json::from_value::<EntityMarkings>(payload).expect("a generated definition")
    }))
}

fn found(carried: &CarriedMarkings) -> Found {
    let place = |markings: &BTreeSet<norn_ir::MarkingId>, field: Option<usize>| {
        markings
            .iter()
            .map(|marking| {
                let known = MARKINGS.iter().position(|name| *name == marking.as_str());
                (field, known.expect("a declared marking"))
            })
            .collect::<Vec<_>>()
    };
    let mut found: Found = place(&carried.whole, None).into_iter().collect();
    for (property, markings) in &carried.properties {
        let field = FIELDS.iter().position(|name| name == property);
        assert!(field.is_some(), "{property}");
        found.extend(place(markings, field));
    }
    found
}

fn placed(
    whole: &BTreeSet<usize>,
    fields: &[Field],
    markings: impl Fn(&Field) -> &BTreeSet<usize>,
) -> Found {
    let whole = whole.iter().map(|marking| (None, *marking));
    let fields = fields.iter().flat_map(|field| {
        let markings = markings(field).iter();
        markings.map(move |marking| (Some(field.id), *marking))
    });
    whole.chain(fields).collect()
}

fn own(declared: &Declared) -> Found {
    let form = declared.form.iter();
    let form = form.flat_map(|form| placed(&form.whole, &form.fields, |field| &field.resolved));
    let added = declared
        .added
        .iter()
        .map(|(field, marking)| (Some(*field), *marking));
    placed(&declared.whole, &declared.fields, |field| &field.resolved)
        .into_iter()
        .chain(form)
        .chain(added)
        .collect()
}

fn reached(graph: &[Declared], start: usize) -> BTreeSet<usize> {
    let mut reached = BTreeSet::from([start]);
    for _ in graph {
        let next: Vec<usize> = reached
            .iter()
            .flat_map(|index| {
                let form = graph[*index].form.iter().flat_map(|form| &form.parents);
                let declared = graph[*index].parents.iter().chain(&graph[*index].base);
                declared.chain(form)
            })
            .copied()
            .collect();
        reached.extend(next);
    }
    reached
}

fn stated_in_each_form(declared: &Declared) -> Found {
    let stated = placed(&declared.whole, &declared.fields, |field| &field.stated);
    match &declared.form {
        None => stated,
        Some(form) => {
            let form = placed(&form.whole, &form.fields, |field| &field.stated);
            stated.intersection(&form).copied().collect()
        }
    }
}

fn drawn(tc: &TestCase) -> (Vec<Declared>, Vec<Shared>) {
    let chosen = |chance: u8| -> BTreeSet<usize> {
        (0..MARKINGS.len())
            .filter(|_| tc.draw(ints(0_u8, chance)) == 0)
            .collect()
    };
    let used = || {
        tc.draw(gs::booleans())
            .then(|| tc.draw(ints(0_usize, SHARED - 1)))
    };
    let shared: Vec<Shared> = (0..SHARED)
        .map(|_| Shared {
            markings: chosen(3),
            uses: used(),
            record: tc.draw(gs::booleans()),
        })
        .collect();
    let resolved = |stated: &BTreeSet<usize>, uses: Option<usize>| {
        let mut found = stated.clone();
        let mut next = uses;
        for _ in 0..SHARED {
            if let Some(index) = next {
                found.extend(&shared[index].markings);
                next = shared[index].uses;
            }
        }
        found
    };
    let fields = || -> Vec<Field> {
        (0..FIELDS.len())
            .filter(|_| tc.draw(gs::booleans()))
            .map(|id| {
                let (stated, uses) = (chosen(4), used());
                Field {
                    id,
                    resolved: resolved(&stated, uses),
                    stated,
                    uses,
                }
            })
            .collect()
    };
    let graph = (0..INTERFACES + TYPES)
        .map(|index| {
            let lower = index.min(INTERFACES);
            let parents = (0..lower).filter(|_| tc.draw(gs::booleans())).collect();
            let base = (index > INTERFACES && tc.draw(gs::booleans()))
                .then(|| tc.draw(ints(INTERFACES, index - 1)));
            let own: Vec<Field> = fields();
            let form = (index >= INTERFACES && tc.draw(gs::booleans())).then(|| Form {
                parents: (0..lower).filter(|_| tc.draw(gs::booleans())).collect(),
                whole: chosen(5),
                fields: if tc.draw(gs::booleans()) {
                    own.clone()
                } else {
                    fields()
                },
            });
            let added = if index >= INTERFACES {
                (0..FIELDS.len())
                    .flat_map(|field| chosen(5).into_iter().map(move |marking| (field, marking)))
                    .collect()
            } else {
                BTreeSet::new()
            };
            Declared {
                form,
                parents,
                base,
                whole: chosen(5),
                fields: own,
                added,
            }
        })
        .collect();
    (graph, shared)
}

fn every_marking_reached_is_carried(tc: &TestCase) {
    let (graph, shared) = drawn(tc);
    let contracts = contracts(&graph, &shared);
    for index in INTERFACES..graph.len() {
        let carried = found(&contracts.carried_by(&name(index)));
        let reached: Found = reached(&graph, index)
            .into_iter()
            .flat_map(|source| own(&graph[source]))
            .collect();
        assert_eq!(carried, reached);
        let stated = stated_in_each_form(&graph[index]);
        assert!(stated.is_subset(&carried), "{stated:?} {carried:?}");
        let named: Found = contracts
            .stated_elsewhere(&name(index))
            .into_iter()
            .flat_map(|inherited| {
                let mut single = CarriedMarkings::default();
                match inherited.property {
                    Some(property) => {
                        single
                            .properties
                            .insert(property, BTreeSet::from([inherited.marking]));
                    }
                    None => {
                        single.whole.insert(inherited.marking);
                    }
                }
                found(&single)
            })
            .collect();
        let whole = |marking: usize| stated.contains(&(None, marking));
        let expected: Found = carried
            .iter()
            .filter(|(place, marking)| !stated.contains(&(*place, *marking)) && !whole(*marking))
            .copied()
            .collect();
        assert_eq!(named, expected, "the check names another marking");
    }
}

#[test]
fn a_type_carries_every_marking_it_reaches_and_loses_none() {
    hegel(300, |tc| every_marking_reached_is_carried(&tc));
}

fn envelope(index: usize, payload: &Value) -> ArtifactEnvelope {
    let mut payload = payload.clone();
    payload["entityVersion"] = json!("2.0");
    serde_json::from_value(json!({
        "irVersion": "0.1", "artifactId": format!("sample.D{index}.entity"), "kind": "entity",
        "namespace": "sample", "name": format!("D{index}"), "version": "1.0.0",
        "lifecycle": "draft", "scope": {}, "dependencies": [],
        "provenance": {"source": "authoring_sdk"}, "payload": payload
    }))
    .expect("a generated artifact")
}

fn an_unreadable_form_hides_and_is_named(tc: &TestCase) {
    let (graph, shared) = drawn(tc);
    let mut documents = payloads(&graph, &shared);
    let place = |payload: &Value| payload.pointer("/objectType/name").is_some();
    let types: Vec<usize> = (0..documents.len())
        .filter(|index| place(&documents[*index]))
        .collect();
    let index = tc.draw(gs::sampled_from(types));
    let declared = documents[index]["objectType"]["name"].clone();
    let odd = [
        json!(7),
        json!({"of": name(0)}),
        json!(name(0)),
        json!([name(0), 7]),
    ];
    let member = tc.draw(gs::sampled_from(vec![
        "name",
        "implements",
        "markings",
        "named",
    ]));
    let value = tc.draw(gs::sampled_from(odd.to_vec()));
    let mut form = json!({"name": declared, "properties": {"amount": {}}});
    let readable = match member {
        "named" => {
            form["properties"]["amount"]["named"] = value.clone();
            value.is_string()
        }
        "name" => {
            if let Some(fields) = form.as_object_mut() {
                fields.remove("name");
            }
            false
        }
        _ => {
            form[member] = value.clone();
            false
        }
    };
    documents[index]["extensions"] = json!({(EXTENSION_KEY): {"object": form}});
    let read = |documents: &[Value]| {
        MarkingContracts::of_payloads(documents.iter().map(|payload| {
            serde_json::from_value::<EntityMarkings>(payload.clone()).expect("a definition")
        }))
    };
    let declared = declared.as_str().expect("a name");
    let carried = read(&documents).carried_by(declared);
    let mut without = documents.clone();
    if let Some(payload) = without[index].as_object_mut() {
        payload.remove("extensions");
    }
    let plain = read(&without);
    let expected = plain.carried_by(declared);
    assert!(expected.whole.is_subset(&carried.whole));
    for (property, markings) in &expected.properties {
        assert!(
            markings
                .iter()
                .all(|held| carried.property(property).any(|own| own == held))
        );
    }
    let hidden = |markings: &BTreeSet<norn_ir::MarkingId>| {
        markings
            .iter()
            .any(|marking| marking.as_str() == UNREADABLE_MARKING)
    };
    assert_eq!(hidden(&carried.whole), member == "markings");
    if member == "implements" && value != json!(7) {
        assert!(plain.carried_by(&name(0)).whole.is_subset(&carried.whole));
    }
    let artifacts: Vec<ArtifactEnvelope> = documents
        .iter()
        .enumerate()
        .map(|(index, payload)| envelope(index, payload))
        .collect();
    let named = |own: &[ArtifactEnvelope], base: &[ArtifactEnvelope]| -> Vec<Option<String>> {
        norn_checker::v2_ext::check(own, base)
            .into_iter()
            .filter(|finding| finding.code.as_str() == DEFINITION_UNREADABLE)
            .map(|finding| finding.artifact_id)
            .collect()
    };
    let expected: Vec<Option<String>> = (!readable)
        .then(|| Some(format!("sample.D{index}.entity")))
        .into_iter()
        .collect();
    assert_eq!(named(&artifacts, &[]), expected);
    let (base, own) = artifacts.split_at(index + 1);
    assert_eq!(
        named(own, base),
        Vec::new(),
        "an installed base blocks a change"
    );
}

#[test]
fn an_unreadable_form_never_shows_more_and_only_its_own_change_is_refused() {
    hegel(200, |tc| an_unreadable_form_hides_and_is_named(&tc));
}
