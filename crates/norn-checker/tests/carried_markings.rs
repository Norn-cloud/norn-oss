#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "property checks over synthetic definitions"
)]

use std::collections::BTreeSet;

use norn_checker::carried_markings::{CarriedMarkings, MarkingContracts};
use norn_checker::object_types::codes::LINK_PROPERTY_NEEDS_DEFAULT;
use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::v2_ext::codes::{CORE_ADMIT, DEFINITION_UNREADABLE, IFC_FLOW};
use norn_checker::v2_ext::link_fields;
use norn_checker::{
    Diagnostic, DiagnosticSeverity, EntityArtifactSetContext, ReceiptSources, Span,
    check_artifact_set_with_receipt,
};
use norn_ir::marking_wire::{EntityMarkings, UNREADABLE_MARKING};
use norn_ir::{ArtifactEnvelope, ResourceLimitProfile};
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
    names: usize,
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

fn object_form(form: &Form) -> Value {
    let parents: Vec<String> = form.parents.iter().copied().map(name).collect();
    let mut object = json!({
        "name": name(form.names), "implements": parents, "markings": markings(&form.whole),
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
            payload["extensions"] = json!({(EXTENSION_KEY): {"object": object_form(form)}});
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

fn describing(graph: &[Declared], index: usize) -> impl Iterator<Item = &Declared> {
    graph
        .iter()
        .enumerate()
        .filter(move |(own, declared)| {
            *own == index || declared.form.iter().any(|form| form.names == index)
        })
        .map(|(_, declared)| declared)
}

fn own(graph: &[Declared], index: usize) -> Found {
    let added = graph[index].added.iter();
    let added = added.map(|(field, marking)| (Some(*field), *marking));
    describing(graph, index)
        .flat_map(|declared| {
            let form = declared.form.iter();
            let form =
                form.flat_map(|form| placed(&form.whole, &form.fields, |field| &field.resolved));
            placed(&declared.whole, &declared.fields, |field| &field.resolved)
                .into_iter()
                .chain(form)
                .collect::<Found>()
        })
        .chain(added)
        .collect()
}

fn reached(graph: &[Declared], start: usize) -> BTreeSet<usize> {
    let mut reached = BTreeSet::from([start]);
    for _ in graph {
        let next: Vec<usize> = reached
            .iter()
            .flat_map(|index| describing(graph, *index))
            .flat_map(|declared| {
                let form = declared.form.iter().flat_map(|form| &form.parents);
                declared.parents.iter().chain(&declared.base).chain(form)
            })
            .copied()
            .collect();
        reached.extend(next);
    }
    reached
}

fn stated_in_each_form(graph: &[Declared], index: usize) -> Found {
    let stated: Found = describing(graph, index)
        .flat_map(|declared| placed(&declared.whole, &declared.fields, |field| &field.stated))
        .collect();
    let forms: Vec<Found> = describing(graph, index)
        .filter_map(|declared| declared.form.as_ref())
        .map(|form| placed(&form.whole, &form.fields, |field| &field.stated))
        .collect();
    if forms.is_empty() {
        return stated;
    }
    let formed: Found = forms.into_iter().flatten().collect();
    stated.intersection(&formed).copied().collect()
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
                names: if tc.draw(ints(0_u8, 3)) == 0 {
                    tc.draw(ints(INTERFACES, INTERFACES + TYPES - 1))
                } else {
                    index
                },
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
            .flat_map(|source| own(&graph, source))
            .collect();
        assert_eq!(carried, reached);
        let stated = stated_in_each_form(&graph, index);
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

fn proven(contracts: &MarkingContracts, known: &[&str], name: &str) -> CarriedMarkings {
    let known = known
        .iter()
        .map(|marking| norn_ir::MarkingId((*marking).to_owned()))
        .collect();
    contracts.proven(&known).carried_by(name)
}

fn proves_only_what_is_declared(contracts: &MarkingContracts, name: &str) {
    for known in MARKINGS {
        let proven = proven(contracts, &[known], name);
        let held = proven
            .whole
            .iter()
            .chain(proven.properties.values().flatten());
        assert!(held.into_iter().all(|marking| marking.as_str() == known));
    }
}

fn named(own: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Option<String>> {
    norn_checker::v2_ext::check(own, base)
        .into_iter()
        .filter(|finding| finding.code.as_str() == DEFINITION_UNREADABLE)
        .map(|finding| finding.artifact_id)
        .collect()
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
        json!({(name(0)): true}),
    ];
    let member = tc.draw(gs::sampled_from(vec![
        "object",
        "name",
        "implements",
        "links",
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
        "object" => {
            form = value.clone();
            false
        }
        "name" => {
            if let Some(fields) = form.as_object_mut() {
                fields.remove("name");
            }
            false
        }
        "links" => {
            let marked = json!({"markings": value});
            form["links"] = tc.draw(gs::sampled_from(vec![
                json!({"to": marked}),
                json!({"to": {"properties": {"since": marked}}}),
                json!({"to": {"properties": {"since": [marked]}}}),
                json!({"to": [marked]}),
                json!([marked]),
                value.clone(),
            ]));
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
    let contracts = read(&documents);
    let carried = contracts.carried_by(declared);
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
    assert_eq!(
        hidden(&carried.whole),
        member == "markings" || (member == "object" && !value.is_object())
    );
    if !readable {
        assert_eq!(proven(&contracts, &MARKINGS, declared), expected);
    }
    proves_only_what_is_declared(&contracts, declared);
    if member == "implements" && value != json!(7) {
        assert!(plain.carried_by(&name(0)).whole.is_subset(&carried.whole));
    }
    let artifacts: Vec<ArtifactEnvelope> = documents
        .iter()
        .enumerate()
        .map(|(index, payload)| envelope(index, payload))
        .collect();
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

type Told = (String, String, Option<(usize, usize)>);

fn a_marked_link_field_is_named(tc: &TestCase) {
    let (graph, shared) = drawn(tc);
    let mut documents = payloads(&graph, &shared);
    let empty: Vec<bool> = shared.iter().map(|_| tc.draw(gs::booleans())).collect();
    for (index, empty) in empty.iter().enumerate() {
        documents[0]["propertyTypes"][index]["constraints"] = json!({"nullable": empty});
    }
    let filled = |uses: Option<usize>, record: bool| {
        let (mut next, mut record, mut seen) = (uses, record, BTreeSet::new());
        while let Some(index) = next.filter(|_| !record) {
            if empty[index] || !seen.insert(index) {
                return false;
            }
            (next, record) = (shared[index].uses, shared[index].record);
        }
        true
    };
    let takes_text = |uses: Option<usize>, record: bool| {
        let (mut next, mut record, mut seen) = (uses, record, BTreeSet::new());
        while let Some(index) = next {
            if record || !seen.insert(index) {
                return !record;
            }
            (next, record) = (shared[index].uses, shared[index].record);
        }
        true
    };
    let read = |documents: &[Value]| {
        MarkingContracts::of_payloads(documents.iter().map(|payload| {
            serde_json::from_value::<EntityMarkings>(payload.clone()).expect("a definition")
        }))
        .carried_by_each()
    };
    let plain = read(&documents);
    let cut = tc.draw(ints(0_usize, documents.len()));
    let mut expected = BTreeSet::new();
    for (index, document) in documents.iter_mut().enumerate() {
        for form in ["objectType", "objectTypeExtension"] {
            let Some(object) = document.get_mut(form) else {
                continue;
            };
            if tc.draw(ints(0_u8, 7)) == 0 {
                let marked = json!({"markings": [MARKINGS[0]]});
                object["links"] = tc.draw(gs::sampled_from(vec![
                    json!(7),
                    json!({"to": marked}),
                    json!([7]),
                    json!([{"properties": {"since": marked}}]),
                    json!([{"properties": [marked]}]),
                ]));
                if index >= cut {
                    let artifact = format!("sample.D{index}.entity");
                    expected.insert((artifact, "/payload".to_owned(), None));
                }
                continue;
            }
            let links = (0..tc.draw(ints(0_usize, 2))).map(|link| {
                let fields = (0..tc.draw(ints(0_usize, 2))).map(|field| {
                    let stated: BTreeSet<usize> = (0..MARKINGS.len())
                        .filter(|_| tc.draw(ints(0_u8, 4)) == 0)
                        .collect();
                    let uses = tc
                        .draw(gs::booleans())
                        .then(|| tc.draw(ints(0_usize, SHARED - 1)));
                    let (record, given) = (tc.draw(gs::booleans()), tc.draw(ints(0_u8, 3)));
                    let day = tc.draw(gs::sampled_from(vec![None, None, Some(28), Some(30)]));
                    let uses = uses.filter(|_| day.is_none());
                    let mut told = Vec::new();
                    let misfit = day.map_or_else(|| !takes_text(uses, record), |day| day == 30);
                    if given > 1 && filled(uses, record) || given == 1 && misfit {
                        told.push(("", None));
                    }
                    if !stated.is_empty() {
                        told.push(("/markings", None));
                    }
                    let mut next = uses;
                    for _ in 0..SHARED {
                        if let Some(index) = next {
                            let marked = shared[index].markings.iter();
                            told.extend(marked.map(|marking| ("/type", Some((index, *marking)))));
                            next = shared[index].uses;
                        }
                    }
                    let place = format!("/payload/{form}/links/{link}/properties/{field}");
                    for (member, shared) in told {
                        if index >= cut {
                            let artifact = format!("sample.D{index}.entity");
                            expected.insert((artifact, format!("{place}{member}"), shared));
                        }
                    }
                    let mut stated = json!({
                        "id": FIELDS[field], "markings": markings(&stated),
                        "type": shape(uses, record)
                    });
                    match given {
                        0 => stated["constraints"] = json!({"nullable": true}),
                        1 => {
                            let day = day.map(|day| format!("2025-02-{day}"));
                            stated["default"] = json!(day.unwrap_or_else(|| "none".to_owned()));
                        }
                        _ => {}
                    }
                    if day.is_some() {
                        stated["type"] = json!({"kind": "date"});
                    }
                    stated
                });
                let fields: Vec<Value> = fields.collect();
                json!({"id": format!("to{link}"), "target": name(INTERFACES), "properties": fields})
            });
            object["links"] = links.collect();
        }
    }
    assert_eq!(read(&documents), plain, "a link changes what is hidden");
    let artifacts: Vec<ArtifactEnvelope> = documents
        .iter()
        .enumerate()
        .map(|(index, payload)| envelope(index, payload))
        .collect();
    let (base, own) = artifacts.split_at(cut);
    let found = link_fields::check(own, base);
    let named: BTreeSet<Told> = found
        .iter()
        .map(|finding| {
            let artifact = finding.artifact_id.clone().expect("a definition");
            let place = finding.span.as_ref().expect("a place").pointer.clone();
            let field = place.rsplit('/').next().expect("a part");
            let code = if field.parse::<usize>().is_ok() {
                LINK_PROPERTY_NEEDS_DEFAULT
            } else {
                DEFINITION_UNREADABLE
            };
            assert!(finding.is_error() && finding.code.as_str() == code);
            let shared = (0..SHARED)
                .flat_map(|index| (0..MARKINGS.len()).map(move |marking| (index, marking)))
                .filter(|(index, marking)| {
                    let (shared, marking) = (format!("sample.shared{index}"), MARKINGS[*marking]);
                    let told = format!("The type {shared} used here has the marking {marking}.");
                    finding.message.contains(&told)
                })
                .collect::<Vec<_>>();
            assert!(shared.len() <= 1, "{}", finding.message);
            (artifact, place, shared.first().copied())
        })
        .collect();
    assert_eq!(named, expected);
    assert_eq!(found.len(), named.len(), "a place is named twice");
}

#[test]
fn a_marking_on_a_link_field_is_named_once_and_hides_nothing_else() {
    hegel(200, |tc| a_marked_link_field_is_named(&tc));
}

fn only_the_same_finding_is_excused_and_only_once(tc: &TestCase) {
    let mut checked = check_artifact_set_with_receipt(
        &ReceiptSources::new(&[], &[]).expect("no sources"),
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .expect("an empty set is checked");
    let drawn = |most: usize| -> Vec<(usize, usize, usize, usize)> {
        (0..tc.draw(ints(0_usize, most)))
            .map(|_| {
                let part = |last: usize| tc.draw(ints(0_usize, last));
                (part(2), part(1), part(1), part(1))
            })
            .collect()
    };
    let codes = [IFC_FLOW, LINK_PROPERTY_NEEDS_DEFAULT, CORE_ADMIT];
    let finding = |&(code, artifact, place, text): &(usize, usize, usize, usize)| {
        let place = Span::pointer(format!("/writes/{place}"));
        let mut finding = Diagnostic::error_at(codes[code], format!("finding {text}"), place);
        finding.artifact_id = Some(format!("sample.D{artifact}.action"));
        finding
    };
    let (installed, found) = (drawn(6), drawn(6));
    checked.diagnostics = found.iter().map(finding).collect();
    let known: Vec<Diagnostic> = installed.iter().map(finding).collect();
    let checked = checked
        .over_installed(&known, |id| id == "sample.D0.action")
        .expect("a readable set");
    for (index, (found, told)) in found.iter().zip(&checked.diagnostics).enumerate() {
        let earlier = checked.diagnostics[..index]
            .iter()
            .filter(|earlier| earlier.message == told.message && earlier.span == told.span)
            .filter(|earlier| earlier.code == told.code && earlier.artifact_id == told.artifact_id)
            .count();
        let known = installed.iter().filter(|known| *known == found).count();
        let excused = found.0 < 2 && found.1 == 0 && earlier < known;
        assert_eq!(told.severity == DiagnosticSeverity::Warning, excused);
    }
    let refused = checked
        .diagnostics
        .iter()
        .any(|finding| finding.severity == DiagnosticSeverity::Error);
    assert_eq!(checked.receipt.admitted, !refused);
}

#[test]
fn a_change_is_excused_only_from_what_was_already_installed() {
    hegel(300, |tc| {
        only_the_same_finding_is_excused_and_only_once(&tc);
    });
}
