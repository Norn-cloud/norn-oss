#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "property checks over synthetic definitions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{
    CommitBatch, FactWriteRow, HostStore, LinkChange, MAIN_WORLD, MarkingReveal, StoreOptions,
};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, holds, kept, opened, settled, template_db};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::query_support::governed::{Governed, commit_on};
use crate::store_answers::{a_failed_call_is_never_told_as_an_answer, faulty};

const FIRST: &str = "sample.first";
const SECOND: &str = "sample.second";
const ROLES: [&str; 3] = ["clerk", "holder", "reviewer"];
const FIELDS: [(&str, &str, &str, &str); 2] = [
    ("Scan", "Scanned", "graph", "text"),
    ("Card", "Carded", "cost", "integer"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Field,
    Form,
    Type,
    InterfaceField,
    Interface,
}

const PLACES: [Place; 5] = [
    Place::Field,
    Place::Form,
    Place::Type,
    Place::InterfaceField,
    Place::Interface,
];

type Answers = BTreeMap<String, (u16, Value)>;
type Recorded = Vec<BTreeSet<String>>;

pub(crate) fn documents(place: Option<Place>) -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/later_markings.json"))?;
    for (object, interface, field, kind) in FIELDS {
        let mut mark = |name: &str, path: &str| -> Result<(), Failure> {
            let id = json!(format!("sample.{name}.entity"));
            let part = documents
                .iter_mut()
                .find(|document| document["artifactId"] == id)
                .and_then(|document| document.pointer_mut(path))
                .ok_or_else(|| format!("{name} has no {path}"))?;
            if path.ends_with("/interface") && place == Some(Place::InterfaceField) {
                part["properties"] = json!([{"id": field, "type": {"kind": kind}}]);
                part["properties"][0]["markings"] = json!([SECOND]);
                return Ok(());
            }
            let mut held = part["markings"].as_array().cloned().unwrap_or_default();
            held.push(json!(SECOND));
            part["markings"] = json!(held);
            Ok(())
        };
        let own = "/payload/objectType/properties/0";
        let form = format!("/payload/extensions/norn.v2~11.0.0/object/properties/{field}");
        match place {
            None => {}
            Some(Place::Field) => {
                mark(object, own)?;
                mark(object, &form)?;
            }
            Some(Place::Form) => mark(object, &form)?,
            Some(Place::Type) => mark(object, "/payload/objectType")?,
            Some(Place::Interface | Place::InterfaceField) => {
                mark(interface, "/payload/interface")?;
            }
        }
    }
    Ok(documents)
}

fn evidence(amount: i64) -> String {
    let claim = |id: &str, predicate: &str, value: Value| {
        json!({
            "subjectType": "sample.Scan", "subjectId": "e1", "claimId": id,
            "predicate": predicate, "value": value,
            "sourceRef": {"system": "scanner", "record": "page 1"},
            "confidenceBps": 7800, "evidenceDigest": "page",
            "occurredOn": "2026-03-01T10:00:00Z", "recordedAt": "2026-03-01T10:02:00Z"
        })
    };
    let claims = [
        claim("ref", "reference", json!("p")),
        claim("amount", "amount_minor", json!(amount)),
    ];
    json!({ "claims": claims }).to_string()
}

fn card(cost: i64, tick: u64) -> CommitBatch {
    writes(
        demo_scope().key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick),
        vec![put_row(
            "sample.Card",
            "c1",
            [("label", "one".into()), ("cost", cost.into())],
        )],
    )
}

fn told(
    runtime: &CellRuntime<NativeEngine>,
    role: &str,
    path: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    let request = HttpRequest {
        method: body.map_or("GET", |_| "POST").to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.map_or_else(String::new, Value::to_string),
    };
    let roles = vec![role.to_owned(), "member".to_owned()];
    let actor = LocalActor::new(format!("{role}@demo"), roles);
    let answer = runtime.dispatch(&request, Some(&actor));
    let mut told = serde_json::from_str(&answer.body).unwrap_or(Value::String(answer.body));
    if let Some(fields) = told.as_object_mut() {
        let _version = fields.remove("definitionsVersion");
    }
    (answer.status, settled(told))
}

fn asked(runtime: &CellRuntime<NativeEngine>, verbs: &[&str]) -> Result<Answers, Failure> {
    let version = runtime
        .active_definitions_version()
        .map_err(|refusal| refusal.message)?;
    let review = json!({
        "definitionsVersion": version,
        "evidence": {"objectType": "sample.Scan", "key": "e1", "version": 1}
    });
    let mut answers = Answers::new();
    for role in ROLES {
        let record = told(runtime, role, "/v1/objects/sample.Scan/e1", None);
        answers.insert(format!("{role} record"), record);
        for verb in verbs {
            let path = format!("/v2/actions/sample.from_scan/{verb}");
            let answer = told(runtime, role, &path, Some(&review));
            answers.insert(format!("{role} {verb}"), answer);
        }
        let reveal = json!({"property": "cost", "purpose": "audit", "idempotencyKey": role});
        let path = "/v1/objects/sample.Card/c1/reveal";
        let answer = told(runtime, role, path, Some(&reveal));
        answers.insert(format!("{role} reveal"), answer);
    }
    Ok(answers)
}

fn recorded(stored: &Path) -> Result<Recorded, Failure> {
    let entries = kept(stored)?.read().ledger(1)?;
    Ok(entries
        .iter()
        .filter_map(|entry| MarkingReveal::from_ledger_event(&entry.event))
        .filter(|reveal| reveal.actor == "reviewer@demo" && reveal.property == "cost")
        .map(|reveal| reveal.markings.into_iter().collect())
        .collect())
}

fn answers(
    place: Place,
    all_along: bool,
    [amount, cost, next]: [i64; 3],
    saved: bool,
) -> Result<(Answers, Recorded), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let marked = documents(Some(place))?;
    let first = if all_along {
        marked.clone()
    } else {
        documents(None)?
    };
    let mut batch = card(cost, 10);
    batch.writes.extend([
        put_row("sample.Payment", "p", [("allocated", 0_i64.into())]),
        put_row("sample.Scan", "e1", [("graph", evidence(amount).into())]),
    ]);
    filled(&stored, &first, &batch)?;
    if !all_along {
        let before = asked(&opened(&stored, &[])?, &["review"])?;
        for (question, value) in [
            ("reviewer review", amount),
            ("holder reveal", cost),
            ("reviewer reveal", cost),
        ] {
            let (status, answer) = &before[question];
            assert!(holds(answer, value), "{question} {status} {answer}");
        }
        drop(opened(&stored, &marked)?);
    }
    if saved {
        filled(&stored, &[], &card(next, 20))?;
    }
    let runtime = opened(&stored, &[])?;
    let mut answers = asked(&runtime, &["review", "open-review"])?;
    let again = asked(&runtime, &["review"])?;
    answers.extend(
        again
            .into_iter()
            .map(|(question, answer)| (format!("{question} again"), answer)),
    );
    drop(runtime);
    Ok((answers, recorded(&stored)?))
}

fn check(place: Place, values: [i64; 3], saved: bool) -> Result<(), Failure> {
    let [amount, cost, _] = values;
    let (mut later, later_entries) = answers(place, false, values, saved)?;
    let (mut own, own_entries) = answers(place, true, values, saved)?;
    let first = BTreeSet::from([FIRST.to_owned()]);
    let all = BTreeSet::from([FIRST, SECOND].map(str::to_owned));
    assert_eq!(later_entries, [first, all.clone(), all.clone()]);
    assert_eq!(own_entries, [all.clone(), all]);
    for (question, (status, answer)) in &later {
        assert!(
            question.starts_with("reviewer") || values.iter().all(|value| !holds(answer, *value)),
            "{question} {status} {answer}"
        );
    }
    for question in ["reviewer reveal", "reviewer reveal again"] {
        let (status, answer) = &later[question];
        assert!(*status == 200 && holds(answer, cost), "{status} {answer}");
    }
    for question in [
        "reviewer record",
        "reviewer review",
        "reviewer review again",
    ] {
        let (status, answer) = &later[question];
        assert!(!holds(answer, amount), "{question} {status} {answer}");
    }
    if !matches!(place, Place::Type | Place::Interface) {
        let (status, answer) = &later["reviewer open-review"];
        assert!(*status == 200 && holds(answer, amount), "{status} {answer}");
        for (question, opened) in [("reviewer review", false), ("reviewer review again", true)] {
            let (status, answer) = &later[question];
            assert_eq!(answer["protected"]["opened"], opened, "{status} {answer}");
        }
    }
    for answers in [&mut later, &mut own] {
        answers.retain(|question, _| !question.starts_with("reviewer reveal"));
    }
    assert_eq!(later, own);
    Ok(())
}

#[hegel::test(crate::hegel_cases(16))]
fn a_later_marking_covers_reviews_and_repeated_reveals(tc: hegel::TestCase) {
    let place = tc.draw(gs::sampled_from(PLACES.to_vec()));
    let amount = tc.draw(crate::ints(20_000_i64, 40_000));
    let apart = tc.draw(crate::ints(1_000_i64, 9_000));
    let cost = amount.saturating_add(apart);
    let values = [amount, cost, cost.saturating_add(apart)];
    let saved = tc.draw(gs::booleans());
    assert_eq!(
        check(place, values, saved).map_err(|error| error.to_string()),
        Ok(()),
        "{place:?} {values:?} {saved}"
    );
}

fn card_replaced(documents: &[Value]) -> Result<Vec<Value>, Failure> {
    let given = json!(documents).to_string();
    let replaced = given.replace(r#""sample.Card""#, r#""sample.Note""#);
    assert_ne!(given, replaced);
    Ok(serde_json::from_str(&replaced)?)
}

fn card_unmarked(marked: &[Value]) -> Result<Vec<Value>, Failure> {
    let mut returned = marked.to_vec();
    for plain in documents(None)? {
        let id = plain["artifactId"].as_str().unwrap_or_default();
        if ["sample.Card.entity", "sample.Carded.entity"].contains(&id) {
            let held = returned
                .iter_mut()
                .find(|document| document["artifactId"] == plain["artifactId"])
                .ok_or("no card")?;
            *held = plain;
        }
    }
    assert_ne!(returned, marked);
    Ok(returned)
}

fn holds_second(stored: &Path, object: &str) -> Result<bool, Failure> {
    let markings = kept(stored)?.model().definition_markings(object)?;
    Ok(markings.values().flatten().any(|label| label == SECOND))
}

fn answered_for_the_card(place: Place, refused: &str, named: &str) {
    let rule = "install brings back object types with saved versions";
    let own = refused.contains(rule) && refused.contains(named);
    let other = ["removes effective marking", "sample.Scan"];
    let other = other.iter().any(|text| refused.contains(text));
    assert!(own && !other, "{place:?}: {rule} {named}: {refused}");
}

fn without_cost(documents: &[Value]) -> Result<Vec<Value>, Failure> {
    let mut left = documents.to_vec();
    let card = left
        .iter_mut()
        .find(|document| document["artifactId"] == "sample.Card.entity")
        .ok_or("no card")?;
    card.pointer_mut("/payload/objectType/properties")
        .and_then(Value::as_array_mut)
        .ok_or("no fields")?
        .retain(|field| field["id"] != "cost");
    let _cost = card
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/object/properties")
        .and_then(Value::as_object_mut)
        .ok_or("no form")?
        .remove("cost");
    Ok(left)
}

fn plain_db() -> Result<&'static [u8], Failure> {
    static DB: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    match DB.get_or_init(|| {
        template_db(|path| opened(path, &documents(None)?)).map_err(|error| error.to_string())
    }) {
        Ok(bytes) => Ok(bytes.as_slice()),
        Err(error) => Err(error.as_str().into()),
    }
}

fn gold_db() -> Result<&'static [u8], Failure> {
    static DB: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    match DB.get_or_init(|| {
        template_db(|path| opened(path, &with_gold(documents(None)?)?))
            .map_err(|error| error.to_string())
    }) {
        Ok(bytes) => Ok(bytes.as_slice()),
        Err(error) => Err(error.as_str().into()),
    }
}

fn governed(stored: &Path) -> Result<Governed<NativeEngine>, Failure> {
    Ok(Governed::new(
        kept(stored)?,
        demo_scope().key(),
        |command| command.payload.clone(),
    )?)
}

fn returned(place: Place, cost: i64, used: bool) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let marked = documents(Some(place))?;
    std::fs::write(&stored, plain_db()?)?;
    if used {
        filled(&stored, &[], &card(cost, 10))?;
    }
    drop(opened(&stored, &marked)?);
    if used {
        let removed = FactWriteRow::Delete {
            object_type: "sample.Card".to_owned(),
            key: "c1".to_owned(),
        };
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(20);
        filled(
            &stored,
            &[],
            &writes(demo_scope().key(), time, vec![removed]),
        )?;
    }
    drop(opened(&stored, &card_replaced(&marked)?)?);
    let plain = opened(&stored, &card_unmarked(&marked)?).map(drop);
    if !used {
        plain?;
        let scan = holds_second(&stored, "sample.Scan")?;
        let card = holds_second(&stored, "sample.Card")?;
        assert_eq!((scan, card), (true, false), "{place:?}");
        return Ok(());
    }
    let refused = plain
        .err()
        .ok_or("came back without its marking")?
        .to_string();
    let whole = matches!(place, Place::Type | Place::Interface);
    let at = if whole {
        "sample.Card"
    } else {
        "sample.Card.cost"
    };
    answered_for_the_card(place, &refused, &format!("`{SECOND}` on `{at}`"));
    if place != Place::InterfaceField {
        let refused = opened(&stored, &without_cost(&marked)?)
            .err()
            .ok_or("came back without its marked field")?
            .to_string();
        let named = format!("`sample.Card.cost` with `{FIRST}`");
        answered_for_the_card(place, &refused, &named);
    }
    drop(opened(&stored, &marked)?);
    assert!(holds_second(&stored, "sample.Card")?, "{place:?}");
    let held = kept(&stored)?
        .read()
        .field_and_occurrence_markings(MAIN_WORLD, "sample.Card", "c1", Some(1))?
        .ok_or("no saved version")?;
    let (fields, whole) = held;
    assert!(
        whole.contains(SECOND) || fields["cost"].iter().any(|label| label == SECOND),
        "{fields:?} {whole:?}"
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(16))]
fn a_type_comes_back_with_its_markings(tc: hegel::TestCase) {
    let place = tc.draw(gs::sampled_from(PLACES.to_vec()));
    let cost = tc.draw(crate::ints(20_000_i64, 40_000));
    let used = tc.draw(gs::booleans());
    assert_eq!(
        returned(place, cost, used).map_err(|error| error.to_string()),
        Ok(()),
        "{place:?} {cost} {used}"
    );
}

pub(crate) fn without_target_marking(documents: &mut [Value]) -> Result<(), Failure> {
    let payment = documents
        .iter_mut()
        .find(|document| document["artifactId"] == "sample.Payment.entity")
        .ok_or("no payment")?;
    for path in [
        "/payload/objectType/properties/0",
        "/payload/extensions/norn.v2~11.0.0/object/properties/allocated",
    ] {
        let _markings = payment
            .pointer_mut(path)
            .and_then(Value::as_object_mut)
            .ok_or("no field")?
            .remove("markings");
    }
    Ok(())
}

fn copied(place: Place, saved: bool, stated: bool) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let (mut first, mut marked) = (documents(None)?, documents(Some(place))?);
    if !stated {
        without_target_marking(&mut first)?;
        without_target_marking(&mut marked)?;
    }
    let mut batch = card(1, 10);
    if saved {
        let scan = [("graph", evidence(20_000).into())];
        batch.writes.push(put_row("sample.Scan", "e1", scan));
    }
    filled(&stored, &first, &batch)?;
    let runtime = opened(&stored, &[])?;
    let change = json!({ "artifacts": marked });
    let path = "/v1/cell/definitions:plan";
    let (status, answer) = told(&runtime, "admin", path, Some(&change));
    assert_eq!(status, 200, "{answer}");
    let whole = matches!(place, Place::Type | Place::Interface);
    let from = if whole { "" } else { ".graph" };
    let named = settled(json!(format!(
        "sample.Payment may hold values copied from, calculated from or compared with values this marks: allocated from sample.Scan{from} ({SECOND}). State the marking on these fields too if they need it"
    )));
    let code = settled(json!("defs.marking_on_copied_values"));
    let found: Vec<&Value> = answer["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|found| found["code"] == code)
        .map(|found| &found["message"])
        .collect();
    let expected = if saved && !stated { 2 } else { 0 };
    assert_eq!(found.len(), expected, "{answer}");
    assert_eq!(found.first().copied(), (expected > 0).then_some(&named));
    Ok(())
}

#[hegel::test(crate::hegel_cases(16))]
fn a_plan_names_the_fields_that_may_hold_marked_values(tc: hegel::TestCase) {
    let place = tc.draw(gs::sampled_from(PLACES.to_vec()));
    let saved = tc.draw(gs::booleans());
    let stated = tc.draw(gs::booleans());
    assert_eq!(
        copied(place, saved, stated).map_err(|error| error.to_string()),
        Ok(()),
        "{place:?} {saved} {stated}"
    );
}

#[cfg(feature = "native")]
fn forget(stored: &Path, lost: i64) -> Result<(), Failure> {
    NativeEngine::open_unsynced(stored, StoreOptions::default())?.execute(
        r#"DELETE FROM "_norn_commit_log" WHERE "commit_seq" IN (SELECT "commit_seq"
            FROM "_norn_commit_log" ORDER BY "commit_seq" DESC LIMIT ?1)"#,
        &[lost.into()],
    )?;
    Ok(())
}

#[cfg(feature = "native")]
fn counted(saves: i64, lost: i64) -> Result<Value, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let mut given = documents(None)?;
    for save in 1..=saves {
        let tick = u64::try_from(save)?.saturating_mul(10);
        filled(&stored, &given, &card(save, tick))?;
        given.clear();
    }
    forget(&stored, lost)?;
    let told = norn_api::cell_restore::diagnose_cell(&stored)?;
    let links = told.pointer("/newlyMarkedWithLinks");
    links.cloned().ok_or_else(|| "no links".into())
}

#[cfg(feature = "native")]
#[hegel::test(crate::hegel_cases(12))]
fn links_are_counted_only_in_a_history_that_is_proven_in_full(tc: hegel::TestCase) {
    let saves = tc.draw(crate::ints(1_i64, 3));
    let lost = tc.draw(crate::ints(0_i64, saves));
    let expected = if lost == 0 {
        json!([])
    } else {
        json!({"unreadable":
            "only a part of the cell's history can be proven, so no links are counted"})
    };
    assert_eq!(
        counted(saves, lost).map_err(|error| error.to_string()),
        Ok(expected),
        "{saves} {lost}"
    );
}

#[cfg(feature = "native")]
fn only_in_form(documents: &[Value], undeclared: &BTreeSet<&str>) -> Result<Vec<Value>, Failure> {
    let mut left = documents.to_vec();
    let card = left
        .iter_mut()
        .find(|document| document["artifactId"] == "sample.Card.entity")
        .ok_or("no card")?;
    for (own, form) in [
        (
            "/payload/objectType",
            "/payload/extensions/norn.v2~11.0.0/object",
        ),
        (
            "/payload/objectType/properties/0",
            "/payload/extensions/norn.v2~11.0.0/object/properties/cost",
        ),
    ] {
        let mut held: BTreeSet<String> = BTreeSet::new();
        for path in [own, form] {
            let part = card.pointer_mut(path).and_then(Value::as_object_mut);
            if let Some(markings) = part.ok_or("no part")?.remove("markings") {
                held.extend(serde_json::from_value::<Vec<String>>(markings)?);
            }
        }
        if !held.is_empty() {
            card.pointer_mut(form).ok_or("no form")?["markings"] = json!(held);
        }
    }
    left.iter_mut()
        .find(|document| document["artifactId"] == "sample.markings.entity")
        .and_then(|document| document.pointer_mut("/payload/markings"))
        .and_then(Value::as_array_mut)
        .ok_or("no markings")?
        .retain(|marking| {
            marking["id"]
                .as_str()
                .is_none_or(|id| !undeclared.contains(id))
        });
    left.retain(|document| document.pointer("/payload/markings") != Some(&json!([])));
    Ok(left)
}

#[cfg(feature = "native")]
pub(crate) fn installed_as_given(
    stored: &Path,
    documents: &[Value],
    tick: u64,
) -> Result<(), Failure> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    let model = norn_api::kernel_set::serving_model(&artifacts)?;
    let canonical = norn_ir::RuntimeValue::from_json(json!(documents))?.canonical_json()?;
    let input = crate::cell_fixture::retained(
        String::from_utf8(canonical)?,
        "as-given",
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick),
    );
    let mut store = kept(stored)?;
    let version = store.read().active_definitions_version()?;
    let _installed = store.install_definitions(model, input, version, &demo_scope().key())?;
    Ok(())
}

#[cfg(feature = "native")]
fn listed_again(
    place: Option<Place>,
    undeclared: &BTreeSet<&str>,
    [saved, lost]: [bool; 2],
) -> Result<usize, Failure> {
    use norn_cell::DroppedMarking;

    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let first = documents(place)?;
    if saved {
        filled(&stored, &first, &card(1, 10))?;
    } else {
        drop(opened(&stored, &first)?);
    }
    installed_as_given(&stored, &only_in_form(&first, undeclared)?, 20)?;
    if lost {
        forget(&stored, 1)?;
    }
    let told = norn_api::cell_restore::diagnose_cell(&stored)?;
    let told = told.pointer("/markingsToStateAgain").ok_or("not told")?;
    let found = HostStore::diagnose_store(&stored, None)?.markings_to_state_again;
    if lost {
        assert!(found.is_none(), "{found:?}");
        let reason =
            "only a part of the cell's history can be proven, so no earlier markings are compared";
        assert_eq!(told, &json!({"unreadable": reason}));
        return Ok(0);
    }
    let found = found.ok_or("the history isn't proven")??;
    let stated = [
        (FIRST, Some("cost")),
        (SECOND, (place != Some(Place::Type)).then_some("cost")),
    ];
    let expected: BTreeSet<DroppedMarking> = stated
        .into_iter()
        .filter(|(marking, _)| saved && undeclared.contains(marking))
        .filter(|(marking, _)| *marking == FIRST || place.is_some())
        .map(|(marking, property)| DroppedMarking {
            object_type: "sample.Card".to_owned(),
            property: property.map(str::to_owned),
            marking: marking.to_owned(),
        })
        .collect();
    assert_eq!(found, expected, "{place:?} {undeclared:?} {saved}");
    let listed: Value = found
        .iter()
        .map(|entry| {
            json!({
                "objectType": entry.object_type,
                "property": entry.property,
                "marking": entry.marking,
            })
        })
        .collect();
    assert_eq!(told, &listed, "{place:?} {undeclared:?} {saved}");
    Ok(found.len())
}

#[cfg(feature = "native")]
#[test]
fn a_diagnosis_lists_the_markings_to_state_again() -> Result<(), Failure> {
    let places = [
        None,
        Some(Place::Field),
        Some(Place::Form),
        Some(Place::Type),
    ];
    let mut cases = Vec::new();
    for place in places {
        for undeclared in [&[][..], &[FIRST], &[SECOND], &[FIRST, SECOND]] {
            cases.extend([true, false].map(|saved| (place, undeclared, [saved, false])));
        }
    }
    let both = &[FIRST, SECOND][..];
    cases.extend([true, false].map(|saved| (Some(Place::Field), both, [saved, true])));
    let mut with_entries = 0_usize;
    for (place, undeclared, [saved, lost]) in cases {
        let undeclared: BTreeSet<&str> = undeclared.iter().copied().collect();
        let listed = listed_again(place, &undeclared, [saved, lost])
            .map_err(|error| format!("{place:?} {undeclared:?} {saved} {lost}: {error}"))?;
        with_entries = with_entries.saturating_add(usize::from(listed > 0));
    }
    assert_eq!(with_entries, 11);
    Ok(())
}

const DAY_MS: u64 = 86_400_000;
const READERS: [(&str, &[&str]); 4] = [
    ("clerk", &["clerk"]),
    ("holder", &["holder"]),
    ("reviewer", &["reviewer"]),
    ("auditor", &["clerk", "auditor"]),
];
const GOLD: &str = "sample.Gold";
const CARD: &str = "sample.Card";
const SCAN: &str = "sample.Scan";
const NOTE: &str = "sample.Note";

fn with_gold(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
    let action = documents
        .iter()
        .find(|document| document["artifactId"] == "sample.from_scan.action")
        .ok_or("no action")?
        .to_string();
    for by in ["kim", "lee"] {
        documents.push(serde_json::from_str(&action.replace("from_scan", by))?);
    }
    documents
        .iter_mut()
        .find(|document| document["kind"] == "policy")
        .and_then(|policy| policy.pointer_mut("/payload/rules/0/actions"))
        .and_then(Value::as_array_mut)
        .ok_or("no grant")?
        .extend([json!("sample.kim"), json!("sample.lee")]);
    for (id, path) in [
        ("sample.Card.entity", "/payload/objectType/properties/0"),
        ("sample.Carded.entity", "/payload/interface/properties/0"),
    ] {
        let field = documents
            .iter_mut()
            .find(|document| document["artifactId"] == id)
            .and_then(|document| document.pointer_mut(path));
        if let Some(field) = field {
            field["constraints"]["nullable"] = json!(true);
        }
    }
    let scan = documents
        .iter_mut()
        .find(|document| document["artifactId"] == "sample.Scan.entity")
        .ok_or("no scan")?;
    scan.pointer_mut("/payload/objectType/properties")
        .and_then(Value::as_array_mut)
        .ok_or("no fields")?
        .push(json!({"id": "label", "type": {"kind": "text"}}));
    let form = scan
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/object/properties")
        .ok_or("no form")?;
    form["label"] = json!({"type": {"kind": "text", "maxBytes": 32}});
    let mut note = scan.clone();
    note["artifactId"] = json!("sample.Note.entity");
    note["name"] = json!("Note");
    note["payload"]["objectType"]["name"] = json!(NOTE);
    note["payload"]["extensions"]["norn.v2/1.0.0"]["object"]["name"] = json!(NOTE);
    let cardinality = json!({"from": "many", "required": false, "to": "one"});
    note["payload"]["objectType"]["links"] =
        json!([{"id": "card", "target": CARD, "cardinality": cardinality}]);
    note["payload"]["extensions"]["norn.v2/1.0.0"]["object"]["links"] =
        json!({"card": {"target": CARD, "cardinality": cardinality}});
    let card = documents
        .iter_mut()
        .find(|document| document["artifactId"] == "sample.Card.entity")
        .ok_or("no card")?;
    let kind = card
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/object/properties/cost/type")
        .ok_or("no cost")?;
    *kind = json!({"kind": "option", "inner": kind.take()});
    let mut gold = card.clone();
    gold["artifactId"] = json!("sample.Gold.entity");
    gold["name"] = json!("Gold");
    gold["payload"]["objectType"] = json!({"name": GOLD, "extends": CARD, "properties": []});
    gold["payload"]["extensions"] = json!({"norn.v2/1.0.0": {"object": {
        "name": GOLD, "extends": CARD, "properties": {},
        "scope": ["org", "environment"], "version": "1.0.0"
    }}});
    documents.extend([gold, note]);
    let policy = documents
        .iter_mut()
        .find(|document| document["kind"] == "policy")
        .and_then(|policy| policy.pointer_mut("/payload/rules"))
        .and_then(Value::as_array_mut)
        .ok_or("no rules")?;
    for (copied, object_type, rule_id) in [(CARD, GOLD, "read_Gold"), (SCAN, NOTE, "read_Note")] {
        let mut rule = policy
            .iter()
            .find(|rule| rule["resourceType"] == copied)
            .ok_or("no rule")?
            .clone();
        rule["resourceType"] = json!(object_type);
        rule["ruleId"] = json!(rule_id);
        policy.push(rule);
    }
    let mut audit = documents
        .iter()
        .find(|document| document["kind"] == "policy")
        .ok_or("no policy")?
        .clone();
    audit["artifactId"] = json!("sample.audit.policy");
    audit["name"] = json!("audit");
    audit["payload"] = json!({
        "accessVersion": "0.1", "policyId": "sample.audit",
        "rules": [{
            "ruleId": "audit", "actions": ["norn.audit"], "resourceType": "norn.Activity",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": ["auditor"]}}]
        }]
    });
    documents.push(audit);
    Ok(documents)
}

#[derive(Debug, Clone, Copy, Default)]
struct Beside {
    label: Option<&'static str>,
    link: bool,
}

#[derive(Debug, Clone)]
enum Step {
    Save(Vec<(usize, u8, Option<i64>)>, Option<&'static str>, Beside),
    Rewrite(usize, u16),
    Remove(usize),
    Release(usize),
    Mark(Place),
}

type Name = (&'static str, &'static str);

const LINKED: ((&str, &str), (&str, &str)) = ((NOTE, "b1"), (CARD, "c1"));
const RECORDS: [(&str, &str); 7] = [
    (CARD, "c1"),
    (CARD, "c2"),
    (GOLD, "a1"),
    (GOLD, "g1"),
    (NOTE, "b1"),
    (NOTE, "s1"),
    (SCAN, "e1"),
];

fn row(at: usize, label: u8, cost: Option<i64>) -> FactWriteRow {
    let (object_type, id) = RECORDS[at];
    let label = format!("label {label}");
    if matches!(object_type, NOTE | SCAN) {
        let graph = format!("page {}", cost.unwrap_or_default());
        return put_row(
            object_type,
            id,
            [("graph", graph.into()), ("label", label.into())],
        );
    }
    match cost {
        Some(cost) => put_row(
            object_type,
            id,
            [("label", label.into()), ("cost", cost.into())],
        ),
        None => put_row(object_type, id, [("label", label.into())]),
    }
}

fn step(tc: &hegel::TestCase) -> Step {
    let at = tc.draw(crate::ints(0_usize, RECORDS.len().saturating_sub(1)));
    match tc.draw(crate::ints(0_u8, 11)) {
        0 => Step::Remove(at),
        1 | 2 => Step::Release(at),
        3 => Step::Mark(tc.draw(gs::sampled_from(PLACES.to_vec()))),
        4 => Step::Rewrite(at, tc.draw(crate::ints(2_u16, 300))),
        _ => Step::Save(
            (0..tc.draw(crate::ints(1_usize, 5)))
                .map(|_| {
                    let at = tc.draw(crate::ints(0_usize, RECORDS.len().saturating_sub(1)));
                    let cost = tc.draw(gs::booleans()).then(|| tc.draw(crate::ints(1, 3)));
                    (at, tc.draw(crate::ints(0_u8, 2)), cost)
                })
                .collect(),
            tc.draw(gs::sampled_from(vec![None, Some("kim"), Some("lee")])),
            Beside {
                label: tc.draw(gs::sampled_from(vec![None, Some(FIRST), Some(SECOND)])),
                link: tc.draw(crate::ints(0_u8, 2)) == 0,
            },
        ),
    }
}

fn marked_fields(
    store: &HostStore<NativeEngine>,
    (object_type, id): (&str, &str),
) -> Result<BTreeMap<String, Vec<String>>, Failure> {
    let found = store
        .read()
        .field_and_occurrence_markings(MAIN_WORLD, object_type, id, None)?;
    let mut fields = found.map_or_default(|(fields, _whole)| fields);
    fields.retain(|_field, labels| !labels.is_empty());
    Ok(fields)
}

fn unmarked(
    store: &HostStore<NativeEngine>,
    records: impl Iterator<Item = Name>,
) -> Result<Records, Failure> {
    let mut free = Records::new();
    for (object_type, id) in records {
        let (fields, whole) = store
            .read()
            .field_and_occurrence_markings(MAIN_WORLD, object_type, id, None)?
            .ok_or("no saved record")?;
        if whole.is_empty() && fields.values().all(Vec::is_empty) {
            free.insert((object_type, id));
        }
    }
    Ok(free)
}

fn release(
    store: &HostStore<NativeEngine>,
    stored: &Path,
    at: usize,
    later: bool,
) -> Result<bool, Failure> {
    let (object_type, id) = RECORDS[at];
    let usual = if matches!(object_type, NOTE | SCAN) {
        "graph"
    } else {
        "cost"
    };
    let fields = marked_fields(store, RECORDS[at])?;
    let Some((property, held)) = fields
        .get_key_value(usual)
        .or_else(|| fields.first_key_value())
    else {
        return Ok(false);
    };
    let version = store.read().version(MAIN_WORLD, object_type, id)?;
    let held = json!(held).to_string();
    let version = i64::try_from(version)?;
    let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
    for lifted in include_str!("fixtures/release_marking.sql").split(';') {
        engine.execute(
            lifted,
            &[
                object_type.into(),
                id.into(),
                version.into(),
                held.as_str().into(),
                property.as_str().into(),
            ],
        )?;
    }
    let left = marked_fields(store, RECORDS[at])?;
    assert!(
        later || !left.contains_key(property),
        "{object_type} {id} {left:?}"
    );
    Ok(property == usual)
}

fn call(actor: &str, at: usize, turn: u64) -> Result<FactWriteRow, Failure> {
    let (object_type, id) = RECORDS[at];
    let call: norn_kernel::ActionCallRecord = serde_json::from_value(json!({
        "actionId": format!("sample.{actor}"), "object": {"objectType": object_type, "key": id},
        "input": {}, "actor": actor, "turn": turn.to_string(),
        "transition": "", "from": "", "to": ""
    }))?;
    Ok(FactWriteRow::Put {
        object_type: norn_kernel::ACTION_CALL_TYPE.to_owned(),
        key: format!("sample.{actor}/{turn}"),
        values: call.to_values(),
    })
}

fn damage(stored: &Path, (at, version): (usize, u64)) -> Result<(), Failure> {
    let (object_type, id) = RECORDS[at];
    let version = i64::try_from(version)?;
    NativeEngine::open_unsynced(stored, StoreOptions::default())?.execute(
        "UPDATE _norn_saved_row SET rest=CASE version % 2 WHEN 0 THEN 'damaged' ELSE x'00' END WHERE version=?3 AND kind IN (SELECT id FROM _norn_saved_kind WHERE object_type=?1) AND subject IN (SELECT subject FROM _norn_version WHERE world='main' AND id=?2)",
        &[object_type.into(), id.into(), version.into()],
    )?;
    Ok(())
}

fn person(role: &str, roles: &[&str]) -> LocalActor {
    let roles = roles.iter().chain(&["member"]);
    LocalActor::new(
        format!("{role}@demo"),
        roles.map(|role| (*role).to_owned()).collect(),
    )
}

fn asks(path: &str, asked: &str) -> HttpRequest {
    HttpRequest {
        method: "GET".to_owned(),
        path: path.to_owned(),
        query: format!("orgId=org_demo&environmentId=dev{asked}"),
        headers: BTreeMap::new(),
        body: String::new(),
    }
}

fn feed(asked: &str) -> HttpRequest {
    asks("/v1/activity", asked)
}

fn listed<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    (role, roles): (&str, &[&str]),
    asked: &str,
) -> Result<(Vec<Value>, Option<String>), Failure> {
    let answer = runtime.dispatch(&feed(asked), Some(&person(role, roles)));
    if answer.status == 404 {
        return Ok((Vec::new(), None));
    }
    let page: Value = serde_json::from_str(&answer.body)?;
    let entries = page["entries"]
        .as_array()
        .ok_or_else(|| format!("{asked}: {page}"))?;
    let next = page["nextCursor"].as_str().map(str::to_owned);
    Ok((entries.clone(), next))
}

fn place_of(entry: &Value) -> impl Ord + use<> {
    let text = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
    let commit = entry.pointer("/change/commit").and_then(Value::as_u64);
    (
        std::cmp::Reverse(text("day")),
        commit.is_none(),
        std::cmp::Reverse(commit),
        text("objectType"),
        text("id"),
    )
}

fn each_page(
    runtime: &CellRuntime<NativeEngine>,
    reader: (&str, &[&str]),
    asked: &str,
    limit: usize,
) -> Result<Vec<Value>, Failure> {
    let (mut joined, mut next) = (Vec::new(), Some(String::new()));
    while let Some(cursor) = next {
        let asked = format!("{asked}&limit={limit}{cursor}");
        let (entries, more) = listed(runtime, reader, &asked)?;
        assert!(more.is_none() || entries.len() == limit);
        joined.extend(entries);
        next = more.map(|cursor| format!("&cursor={cursor}"));
    }
    Ok(joined)
}

struct Asked {
    limit: usize,
    bounds: [Option<u64>; 2],
    by: &'static str,
    damaged: Option<(usize, u64)>,
}

fn linked(present: bool) -> LinkChange {
    let ((object_type, source), (target_type, target)) = LINKED;
    let (object_type, source) = (object_type.to_owned(), source.to_owned());
    let (link, target) = ("card".to_owned(), target.to_owned());
    let target_type = Some(target_type.to_owned());
    if present {
        LinkChange::Add {
            object_type,
            link,
            source,
            target,
            values: BTreeMap::new(),
            target_type,
        }
    } else {
        LinkChange::Remove {
            object_type,
            link,
            source,
            target,
            target_type,
        }
    }
}

fn reads_a_marking(store: &HostStore<NativeEngine>, batch: &CommitBatch) -> Result<bool, Failure> {
    let reader = store.read();
    let marked = |(object_type, id): (&str, &str), whole: bool| -> Result<bool, Failure> {
        let version = reader.version(MAIN_WORLD, object_type, id)?;
        if version == 0 {
            return Ok(false);
        }
        for version in [None, Some(version)] {
            let (fields, own) = reader
                .field_and_occurrence_markings(MAIN_WORLD, object_type, id, version)?
                .ok_or("no saved version")?;
            if !own.is_empty()
                || whole && version.is_none() && fields.values().any(|labels| !labels.is_empty())
            {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let written: Vec<_> = batch.writes.iter().map(FactWriteRow::target).collect();
    let acts = written
        .iter()
        .any(|(object_type, _)| *object_type == norn_kernel::ACTION_CALL_TYPE);
    for end in [LINKED.0, LINKED.1] {
        if marked(end, false)? {
            return Ok(true);
        }
    }
    for record in written {
        if acts && marked(record, true)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn link_is_open(
    cell: &mut Governed<NativeEngine>,
    batch: &mut CommitBatch,
    present: bool,
) -> Result<bool, Failure> {
    batch.links = vec![linked(present)];
    if !reads_a_marking(cell.owner(), batch)? {
        return Ok(true);
    }
    let refused = commit_on(cell, batch)
        .err()
        .ok_or("a link was saved from marked data")?
        .to_string();
    assert!(refused.ends_with(": ClassifiedLinkMutation"), "{refused}");
    batch.links.clear();
    Ok(false)
}

fn mark_the_action(
    store: &HostStore<NativeEngine>,
    stored: &Path,
    batch: &CommitBatch,
    label: &str,
) -> Result<(), Failure> {
    let call = norn_kernel::ACTION_CALL_TYPE;
    let mut written = batch.writes.iter().map(FactWriteRow::target);
    let Some((_, key)) = written.find(|(object_type, _)| *object_type == call) else {
        return Ok(());
    };
    let labels = || -> Result<BTreeSet<String>, Failure> {
        let found = store
            .read()
            .fact_occurrence_markings(MAIN_WORLD, call, key, Some(1))?;
        Ok(found.ok_or("the action is not saved")?)
    };
    let mut held = labels()?;
    let first = i64::from(held.is_empty());
    held.insert(label.to_owned());
    let all = json!(held).to_string();
    let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
    for (sql, value) in [
        (
            "INSERT OR IGNORE INTO _norn_marking_subject (world, object_type, id) SELECT world, object_type, id FROM _norn_marking_snapshot WHERE object_type=?1 AND id=?2 AND is_current=1 AND ?3<>''",
            all.as_str().into(),
        ),
        (
            "INSERT INTO _norn_marking_current (world, object_type, subject, property, version, markings) SELECT s.world, s.object_type, m.subject, '', s.version, ?3 FROM _norn_marking_snapshot AS s JOIN _norn_marking_subject AS m ON m.world=s.world AND m.object_type=s.object_type AND m.id=s.id WHERE s.object_type=?1 AND s.id=?2 AND s.is_current=1 ON CONFLICT (world, object_type, subject, property) DO UPDATE SET markings=excluded.markings",
            all.as_str().into(),
        ),
        (
            "INSERT INTO _norn_marking_version (world, object_type, subject, property, version, markings) SELECT s.world, s.object_type, m.subject, '', s.version, ?3 FROM _norn_marking_snapshot AS s JOIN _norn_marking_subject AS m ON m.world=s.world AND m.object_type=s.object_type AND m.id=s.id WHERE s.object_type=?1 AND s.id=?2 AND s.is_current=0 ON CONFLICT (world, object_type, subject, property, version) DO UPDATE SET markings=excluded.markings",
            all.as_str().into(),
        ),
        (
            "UPDATE _norn_marking_snapshot SET nonempty_slots=nonempty_slots+?3 WHERE object_type=?1 AND id=?2",
            first.into(),
        ),
    ] {
        engine.execute(sql, &[call.into(), key.into(), value])?;
    }
    assert_eq!(labels()?, held);
    Ok(())
}

type Records = BTreeSet<Name>;

struct Lived {
    released: Records,
    removed: Records,
    saved: Records,
    plain: Records,
    open: Records,
    marked: Option<Place>,
    beside: BTreeMap<u64, Beside>,
}

fn save_rows(
    rows: &[(usize, u8, Option<i64>)],
    by: Option<&str>,
    removed: &Records,
    time: u64,
) -> Result<Vec<FactWriteRow>, Failure> {
    let rows: BTreeMap<usize, FactWriteRow> = rows
        .iter()
        .filter(|(at, ..)| !removed.contains(&RECORDS[*at]))
        .map(|(at, label, cost)| (*at, row(*at, *label, *cost)))
        .collect();
    let first = rows.keys().next().copied();
    let mut rows: Vec<FactWriteRow> = rows.into_values().collect();
    if let (Some(by), Some(first)) = (by, first) {
        rows.push(call(by, first, time)?);
    }
    Ok(rows)
}

fn lived(stored: &Path, steps: &[(u64, bool, Step)], labelled: bool) -> Result<Lived, Failure> {
    std::fs::write(stored, gold_db()?)?;
    let mut cell = governed(stored)?;
    let mut time = DEFAULT_LOCAL_CLOCK_MS;
    let (mut released, mut removed, mut marked) = (BTreeSet::new(), BTreeSet::new(), None);
    let (mut saved, mut plain) = (BTreeSet::new(), BTreeSet::new());
    let (mut joined, mut told) = (false, BTreeMap::new());
    for (days, reopen, step) in steps {
        if *reopen {
            drop(cell);
            cell = governed(stored)?;
        }
        time = time
            .saturating_add(days.saturating_mul(DAY_MS))
            .saturating_add(1);
        let mut beside = Beside::default();
        let commits: Vec<Vec<FactWriteRow>> = match step {
            Step::Save(rows, by, others) => {
                beside = *others;
                vec![save_rows(rows, *by, &removed, time)?]
            }
            Step::Rewrite(at, _) if removed.contains(&RECORDS[*at]) => continue,
            Step::Rewrite(at, times) => (0..*times)
                .map(|time| vec![row(*at, u8::from(time % 2 == 0), Some(1))])
                .collect(),
            Step::Remove(at) if joined && [LINKED.0, LINKED.1].contains(&RECORDS[*at]) => continue,
            Step::Remove(at) => {
                let (object_type, id) = RECORDS[*at];
                let found = cell.owner().read().object(MAIN_WORLD, object_type, id)?;
                if found.is_none() {
                    continue;
                }
                removed.insert(RECORDS[*at]);
                vec![vec![FactWriteRow::Delete {
                    object_type: object_type.to_owned(),
                    key: id.to_owned(),
                }]]
            }
            Step::Release(at) => {
                if release(cell.owner(), stored, *at, marked.is_some())? {
                    released.insert(RECORDS[*at]);
                }
                continue;
            }
            Step::Mark(_) if marked.is_some() => continue,
            Step::Mark(place) => {
                drop(cell);
                drop(opened(stored, &with_gold(documents(Some(*place))?)?)?);
                cell = governed(stored)?;
                time = time.saturating_add(5_000);
                marked = Some(*place);
                continue;
            }
        };
        for rows in commits.into_iter().filter(|rows| !rows.is_empty()) {
            released.retain(|record| rows.iter().all(|row| row.target() != *record));
            beside.link &= [LINKED.0, LINKED.1]
                .iter()
                .all(|end| saved.contains(end) && !removed.contains(end));
            let mut written = RECORDS.to_vec();
            written.retain(|record| rows.iter().any(|row| row.target() == *record));
            let unmarked = marked.is_none()
                && written.iter().all(|record| {
                    record.0 == NOTE && (plain.contains(record) || !saved.contains(record))
                });
            for record in written {
                saved.insert(record);
                if unmarked {
                    plain.insert(record);
                } else {
                    plain.remove(&record);
                }
            }
            time = time.saturating_add(1);
            let mut batch = writes(demo_scope().key(), time, rows);
            beside.link = beside.link && link_is_open(&mut cell, &mut batch, !joined)?;
            joined ^= beside.link;
            told.insert(time, beside);
            commit_on(&mut cell, &batch)?;
            if let Some(label) = beside.label.filter(|_label| labelled) {
                mark_the_action(cell.owner(), stored, &batch, label)?;
            }
        }
    }
    drop(cell.owner().read().receipts()?);
    let open = unmarked(cell.owner(), saved.difference(&removed).copied())?;
    Ok(Lived {
        released,
        removed,
        saved,
        plain,
        open,
        marked,
        beside: told,
    })
}

fn feeds_agree(steps: &[(u64, bool, Step)], asked: &Asked) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("feed.sqlite");
    let Lived {
        released,
        removed,
        saved,
        plain,
        open,
        marked,
        ..
    } = lived(&stored, steps, true)?;
    let mut costly = open
        .iter()
        .filter(|record| [CARD, GOLD].contains(&record.0));
    assert!(
        marked.is_some() || costly.all(|record| released.contains(record)),
        "{open:?} {released:?}"
    );
    let runtime = opened(&stored, &[])?;
    let within: String = ["from", "to"]
        .iter()
        .zip(asked.bounds)
        .filter_map(|(name, at)| {
            let at = DEFAULT_LOCAL_CLOCK_MS.saturating_add(at?);
            Some(format!("&{name}={at}"))
        })
        .collect();
    let shape = |entry: &Value| {
        let named = ["day", "objectType", "id", "changedProperties"].map(|name| &entry[name]);
        json!([named, entry.pointer("/change/commit")])
    };
    let mut whole = Vec::new();
    for reader in READERS {
        for only in [None, Some(CARD), Some(GOLD), Some(NOTE), Some(SCAN)] {
            let mut single = Vec::new();
            for (object_type, id) in RECORDS {
                if only.is_none_or(|only| only == object_type) {
                    let own = format!("{within}{}&objectType={object_type}&id={id}", asked.by);
                    single.extend(each_page(&runtime, reader, &own, 100)?);
                }
            }
            single.sort_by_cached_key(place_of);
            if only.is_none() && asked.by.is_empty() && asked.bounds == [None; 2] {
                let found: BTreeSet<(&str, &str)> = single
                    .iter()
                    .filter_map(|entry| {
                        Some((entry["objectType"].as_str()?, entry["id"].as_str()?))
                    })
                    .collect();
                assert!(found.iter().all(|(object_type, _id)| *object_type != SCAN));
                if !matches!(marked, Some(Place::Type | Place::Interface)) {
                    let mut wanted = plain.difference(&removed);
                    assert!(
                        wanted.all(|record| found.contains(record)),
                        "{reader:?} {found:?}"
                    );
                }
                if reader.0 == "reviewer" {
                    let left = saved.difference(&removed).copied();
                    assert_eq!(found, left.filter(|record| record.0 != SCAN).collect());
                }
            }
            if reader.0 == "clerk" && marked.is_none() && only.is_none() {
                for entry in &single {
                    let free = open.iter().any(|(object_type, id)| {
                        entry["objectType"] == *object_type && entry["id"] == *id
                    });
                    assert_eq!(entry["change"].is_object(), free, "{entry}");
                }
            }
            let only = only.map_or_else(String::new, |only| format!("&objectType={only}"));
            let feed = format!("{within}{}{only}", asked.by);
            let joined = each_page(&runtime, reader, &feed, asked.limit)?;
            assert_eq!(joined, single, "{reader:?}{feed}");
            whole.push((reader, feed, joined));
        }
    }
    if let Some(damaged) = asked.damaged.filter(|_damaged| asked.by.is_empty()) {
        damage(&stored, damaged)?;
        let (object_type, id) = RECORDS[damaged.0];
        let hurt = |entry: &&Value| entry["objectType"] == object_type && entry["id"] == id;
        for (reader, feed, before) in whole {
            let after = each_page(&runtime, reader, &feed, asked.limit)?;
            let others = |entries: &[Value]| -> Vec<Value> {
                let others = entries.iter().filter(|entry| !hurt(entry));
                others.map(shape).collect()
            };
            assert_eq!(others(&after), others(&before), "{reader:?}{feed}");
            let known: Vec<Value> = before.iter().filter(hurt).map(shape).collect();
            let mut left = after.iter().filter(hurt).map(shape);
            assert!(left.all(|entry| known.contains(&entry)), "{reader:?}{feed}");
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(48))]
fn the_feed_is_the_feeds_of_its_records_put_together(tc: hegel::TestCase) {
    let steps: Vec<(u64, bool, Step)> = (0..tc.draw(crate::ints(2_usize, 9)))
        .map(|_| {
            (
                tc.draw(crate::ints(0_u64, 1)),
                tc.draw(gs::booleans()),
                step(&tc),
            )
        })
        .collect();
    let bounds = [(); 2].map(|()| {
        let bounded = tc.draw(crate::ints(0_u8, 3)) == 0;
        bounded.then(|| tc.draw(crate::ints(0_u64, DAY_MS.saturating_mul(6))))
    });
    let asked = Asked {
        limit: tc.draw(crate::ints(1_usize, 5)),
        bounds,
        by: tc.draw(gs::sampled_from(vec![
            "",
            "",
            "&actor=kim",
            "&actionId=sample.lee",
        ])),
        damaged: tc.draw(gs::booleans()).then(|| {
            let at = tc.draw(crate::ints(0_usize, RECORDS.len().saturating_sub(1)));
            (at, tc.draw(crate::ints(1_u64, 4)))
        }),
    };
    assert_eq!(
        feeds_agree(&steps, &asked).map_err(|error| error.to_string()),
        Ok(()),
        "{steps:?}"
    );
}

fn unnamed(entry: &Value, beside: &BTreeMap<u64, Beside>, reader: &str) -> Result<bool, Failure> {
    let Some(at) = entry.pointer("/change/at").and_then(Value::as_u64) else {
        return Ok(false);
    };
    let beside = beside.get(&at).ok_or("never saved")?;
    let sees = match reader {
        "reviewer" => beside.label.is_some(),
        "holder" => beside.label == Some(FIRST),
        _ => false,
    };
    let hidden = beside.label.is_some() && !sees;
    Ok(hidden && (reader != "auditor" || beside.link))
}

fn only_hidden_names_are_missing(
    (steps, opening): (&[(u64, bool, Step)], bool),
    limit: usize,
) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let [plain, labelled] = ["plain", "labelled"].map(|name| directory.path().join(name));
    let beside = lived(&plain, steps, false)?.beside;
    let both = |save: &Beside| save.link && save.label.is_some();
    assert!(!opening || beside.values().any(both), "no marked link");
    drop(lived(&labelled, steps, true)?);
    let (plain, labelled) = (opened(&plain, &[])?, opened(&labelled, &[])?);
    for reader in READERS {
        for by in ["", "&actor=kim", "&actionId=sample.lee"] {
            let mut expected = Vec::new();
            for mut entry in each_page(&plain, reader, by, limit)? {
                if unnamed(&entry, &beside, reader.0)? {
                    if !by.is_empty() {
                        continue;
                    }
                    let change = &mut entry["change"];
                    if change["attribution"] == "recorded" {
                        change["attribution"] = json!("unclear");
                        change["actions"] = json!([]);
                    }
                }
                expected.push(entry);
            }
            let found = each_page(&labelled, reader, by, limit)?;
            assert_eq!(found, expected, "{reader:?}{by}");
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(48))]
fn a_marked_action_record_hides_only_its_name_from_those_it_is_closed_to(tc: hegel::TestCase) {
    let mut steps = Vec::new();
    let opening = tc.draw(crate::ints(0_u8, 3)) > 0;
    if opening {
        let end = |record: (&str, &str)| {
            let at = RECORDS.iter().position(|known| *known == record);
            (at.unwrap_or_default(), tc.draw(crate::ints(0_u8, 2)), None)
        };
        let beside = Beside {
            label: Some(tc.draw(gs::sampled_from(vec![FIRST, SECOND]))),
            link: true,
        };
        let by = tc.draw(gs::sampled_from(vec!["kim", "lee"]));
        let ends = vec![end(LINKED.0), end(LINKED.1)];
        steps.push((
            0,
            tc.draw(gs::booleans()),
            Step::Save(ends, None, Beside::default()),
        ));
        steps.push((
            0,
            tc.draw(gs::booleans()),
            Step::Save(vec![end(LINKED.0)], Some(by), beside),
        ));
    }
    for _ in 0..tc.draw(crate::ints(2_usize, 7)) {
        steps.push((
            tc.draw(crate::ints(0_u64, 1)),
            tc.draw(gs::booleans()),
            step(&tc),
        ));
    }
    let limit = tc.draw(crate::ints(1_usize, 5));
    assert_eq!(
        only_hidden_names_are_missing((&steps, opening), limit).map_err(|error| error.to_string()),
        Ok(()),
        "{limit} {steps:?}"
    );
}

fn a_failed_read_refuses_the_page(steps: &[(u64, bool, Step)]) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("feed.sqlite");
    let saves = lived(&stored, steps, true)?.beside;
    assert_eq!(saves.len(), steps.len());
    let mut taken = BTreeMap::new();
    for (at, (_days, _reopen, step)) in saves.into_keys().zip(steps) {
        let Step::Save(rows, by, _beside) = step else {
            return Err("only saves".into());
        };
        let open = rows.iter().all(|(at, ..)| RECORDS[*at].0 != SCAN);
        taken.insert(at, by.filter(|_by| open));
    }
    let reader = READERS[2];
    let (whole, _) = listed(&opened(&stored, &[])?, reader, "&limit=100")?;
    let whole = (200, whole);
    assert_ne!(whole.1, Vec::<Value>::new());
    for entry in &whole.1 {
        let at = entry.pointer("/change/at").and_then(Value::as_u64);
        let by = *at.and_then(|at| taken.get(&at)).ok_or("never saved")?;
        let named = by.map(|by| json!({"actionId": format!("sample.{by}"), "actor": by}));
        let named: Vec<Value> = named.into_iter().collect();
        assert_eq!(entry["change"]["actions"], json!(named), "{entry}");
    }
    let (role, roles) = reader;
    let (runtime, faults) = faulty(&stored)?;
    let request = feed("&limit=100");
    let ask = || -> Result<(u16, Vec<Value>), Failure> {
        let answer = runtime.dispatch(&request, Some(&person(role, roles)));
        let page: Value = serde_json::from_str(&answer.body)?;
        let entries = page["entries"].as_array().cloned();
        Ok((answer.status, entries.unwrap_or_default()))
    };
    for step in 0..1_000 {
        faults.action_markings.set(Some(step));
        let found = ask()?;
        if faults.action_markings.take().is_some() {
            assert_eq!(found, whole);
            assert!(step > 0, "no action record was read");
            return Ok(());
        }
        assert_eq!(found, (500, Vec::new()), "{step}");
        assert_eq!(ask()?, whole, "{step}");
    }
    Err("more than 1,000 reads".into())
}

#[hegel::test(crate::hegel_cases(16))]
fn a_failed_read_of_an_action_record_is_not_remembered(tc: hegel::TestCase) {
    let steps: Vec<(u64, bool, Step)> = (0..tc.draw(crate::ints(1_usize, 3)))
        .map(|_| {
            let first = tc.draw(crate::ints(0_usize, 4));
            let more = tc.draw(crate::ints(1_usize, 2));
            let rows = (first..=first.saturating_add(more))
                .map(|at| (at, tc.draw(crate::ints(0_u8, 2)), Some(1)))
                .collect();
            let beside = Beside {
                label: tc.draw(gs::sampled_from(vec![None, Some(FIRST), Some(SECOND)])),
                link: false,
            };
            let by = tc.draw(gs::sampled_from(vec!["kim", "lee"]));
            let days = tc.draw(crate::ints(0_u64, 1));
            let reopen = tc.draw(gs::booleans());
            (days, reopen, Step::Save(rows, Some(by), beside))
        })
        .collect();
    assert_eq!(
        a_failed_read_refuses_the_page(&steps).map_err(|error| error.to_string()),
        Ok(()),
        "{steps:?}"
    );
}

#[test]
fn a_failed_call_never_changes_what_a_history_shows() -> Result<(), Failure> {
    let end = |record: (&str, &str), label: u8| {
        let at = RECORDS.iter().position(|known| *known == record);
        (at.unwrap_or_default(), label, None)
    };
    let steps = [
        Step::Save(
            vec![end(LINKED.0, 0), end(LINKED.1, 0)],
            None,
            Beside::default(),
        ),
        Step::Save(
            vec![end(LINKED.0, 1)],
            Some("kim"),
            Beside {
                label: Some(FIRST),
                link: true,
            },
        ),
        Step::Save(
            vec![end(LINKED.1, 2), (2, 1, None)],
            Some("lee"),
            Beside::default(),
        ),
        Step::Remove(2),
    ]
    .map(|step| (0, false, step));
    let of_note = format!("&objectType={}&id={}", LINKED.0.0, LINKED.0.1);
    let lineage = format!("/v1/objects/{}/{}/lineage", LINKED.0.0, LINKED.0.1);
    let requests = [
        asks(&lineage, ""),
        feed(""),
        feed("&actor=kim"),
        feed(&of_note),
    ];
    let cases = READERS.map(|reader| requests.each_ref().map(|request| (reader, request)));
    norn_testkit::finite::check_oracle(
        cases.into_iter().flatten(),
        |((role, roles), request)| -> Result<(), Failure> {
            let directory = tempfile::tempdir()?;
            let stored = directory.path().join("feed.sqlite");
            drop(lived(&stored, &steps, true)?);
            let actor = person(role, roles);
            a_failed_call_is_never_told_as_an_answer(
                &stored,
                &actor,
                request,
                (&[true, false], false),
                |told| told,
            )
        },
    )
}
