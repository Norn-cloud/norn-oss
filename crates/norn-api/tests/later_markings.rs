#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "property checks over synthetic definitions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_cell::{CommitBatch, FactWriteRow, MAIN_WORLD, MarkingReveal, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, holds, kept, opened, settled};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::query_support::governed::commit_owned;

const FIRST: &str = "sample.first";
const SECOND: &str = "sample.second";
const ROLES: [&str; 3] = ["clerk", "holder", "reviewer"];
const FIELDS: [(&str, &str, &str, &str); 2] = [
    ("Scan", "Scanned", "graph", "text"),
    ("Card", "Carded", "cost", "integer"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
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

fn documents(place: Option<Place>) -> Result<Vec<Value>, Failure> {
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
    NativeEngine::open(&stored, StoreOptions::default())?.execute(
        r#"DELETE FROM "_norn_export_journal" WHERE "commit_seq" IN (SELECT "commit_seq"
            FROM "_norn_export_journal" ORDER BY "commit_seq" DESC LIMIT ?1)"#,
        &[lost.into()],
    )?;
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

fn with_gold(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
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
    documents.push(gold);
    let policy = documents
        .iter_mut()
        .find(|document| document["kind"] == "policy")
        .and_then(|policy| policy.pointer_mut("/payload/rules"))
        .and_then(Value::as_array_mut)
        .ok_or("no rules")?;
    let mut rule = policy
        .iter()
        .find(|rule| rule["resourceType"] == CARD)
        .ok_or("no card rule")?
        .clone();
    rule["resourceType"] = json!(GOLD);
    rule["ruleId"] = json!("read_Gold");
    policy.push(rule);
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

#[derive(Debug, Clone)]
enum Step {
    Save(Vec<(usize, u8, Option<i64>)>, Option<&'static str>),
    Rewrite(usize, u16),
    Remove(usize),
    Release(usize),
    Mark(Place),
}

const RECORDS: [(&str, &str); 6] = [
    (CARD, "c1"),
    (CARD, "c2"),
    (GOLD, "a1"),
    (GOLD, "g1"),
    (SCAN, "b1"),
    (SCAN, "s1"),
];

fn row(at: usize, label: u8, cost: Option<i64>) -> FactWriteRow {
    let (object_type, id) = RECORDS[at];
    let label = format!("label {label}");
    if object_type == SCAN {
        return put_row(object_type, id, [("graph", label.into())]);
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
        ),
    }
}

fn release(stored: &Path, at: usize) -> Result<bool, Failure> {
    let (object_type, id) = RECORDS[at];
    let property = if object_type == SCAN { "graph" } else { "cost" };
    let (held, version) = {
        let store = kept(stored)?;
        let reader = store.read();
        let held = reader
            .effective_markings(MAIN_WORLD, object_type, id, None)?
            .and_then(|mut markings| markings.remove(property))
            .unwrap_or_default();
        (held, reader.version(MAIN_WORLD, object_type, id)?)
    };
    if held.is_empty() {
        return Ok(false);
    }
    let held = json!(held).to_string();
    let version = i64::try_from(version)?;
    let engine = NativeEngine::open(stored, StoreOptions::default())?;
    for lifted in [
        "INSERT OR IGNORE INTO _norn_marking_subject (world, object_type, id) SELECT world, object_type, id FROM _norn_marking_snapshot WHERE world='main' AND object_type=?1 AND id=?2 AND version=?3 AND is_current=1 AND ?4<>?5",
        "INSERT INTO _norn_marking_version (world, object_type, subject, property, version, markings) SELECT world, object_type, subject, ?5, ?3, ?4 FROM _norn_marking_subject WHERE world='main' AND object_type=?1 AND id=?2 ON CONFLICT (world, object_type, subject, property, version) DO UPDATE SET markings=excluded.markings",
        "DELETE FROM _norn_marking_current WHERE world='main' AND object_type=?1 AND property=?5 AND ?3>0 AND ?4<>'' AND subject IN (SELECT subject FROM _norn_marking_subject WHERE world='main' AND object_type=?1 AND id=?2)",
        "UPDATE _norn_marking_snapshot AS s SET nonempty_slots=(SELECT COUNT(*) FROM _norn_marking_subject AS m JOIN _norn_marking_current AS c ON c.world=m.world AND c.object_type=m.object_type AND c.subject=m.subject WHERE m.world=s.world AND m.object_type=s.object_type AND m.id=s.id) WHERE s.world='main' AND s.object_type=?1 AND s.id=?2 AND s.version=?3 AND s.is_current=1 AND ?4<>?5",
        "UPDATE _norn_marking_snapshot AS s SET nonempty_slots=(SELECT COUNT(*) FROM _norn_marking_subject AS m JOIN _norn_marking_version AS v ON v.world=m.world AND v.object_type=m.object_type AND v.subject=m.subject WHERE m.world=s.world AND m.object_type=s.object_type AND m.id=s.id AND v.version=s.version) WHERE s.world='main' AND s.object_type=?1 AND s.id=?2 AND s.version=?3 AND s.is_current=0 AND ?4<>?5",
    ] {
        engine.execute(
            lifted,
            &[
                object_type.into(),
                id.into(),
                version.into(),
                held.as_str().into(),
                property.into(),
            ],
        )?;
    }
    Ok(true)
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
    NativeEngine::open(stored, StoreOptions::default())?.execute(
        "UPDATE _norn_fact_values SET hash='damaged' WHERE world='main' AND object_type=?1 AND id=?2 AND version=?3",
        &[object_type.into(), id.into(), version.into()],
    )?;
    Ok(())
}

fn listed(
    runtime: &CellRuntime<NativeEngine>,
    (role, roles): (&str, &[&str]),
    asked: &str,
) -> Result<(Vec<Value>, Option<String>), Failure> {
    let request = HttpRequest {
        method: "GET".to_owned(),
        path: "/v1/activity".to_owned(),
        query: format!("orgId=org_demo&environmentId=dev{asked}"),
        headers: BTreeMap::new(),
        body: String::new(),
    };
    let actor = LocalActor::new(
        format!("{role}@demo"),
        roles
            .iter()
            .chain(&["member"])
            .map(|role| (*role).to_owned())
            .collect(),
    );
    let answer = runtime.dispatch(&request, Some(&actor));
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

fn feeds_agree(steps: &[(u64, Step)], asked: &Asked) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("feed.sqlite");
    drop(opened(&stored, &with_gold(documents(None)?)?)?);
    let mut time = DEFAULT_LOCAL_CLOCK_MS;
    let (mut open, mut removed, mut marked) = (BTreeSet::new(), BTreeSet::new(), false);
    for (days, step) in steps {
        time = time
            .saturating_add(days.saturating_mul(DAY_MS))
            .saturating_add(1);
        let commits: Vec<Vec<FactWriteRow>> = match step {
            Step::Save(rows, by) => {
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
                vec![rows]
            }
            Step::Rewrite(at, _) if removed.contains(&RECORDS[*at]) => continue,
            Step::Rewrite(at, times) => (0..*times)
                .map(|time| vec![row(*at, u8::from(time % 2 == 0), Some(1))])
                .collect(),
            Step::Remove(at) => {
                let (object_type, id) = RECORDS[*at];
                let store = kept(&stored)?;
                let found = store.read().object(MAIN_WORLD, object_type, id)?;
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
                if release(&stored, *at)? {
                    open.insert(RECORDS[*at]);
                }
                continue;
            }
            Step::Mark(_) if marked => continue,
            Step::Mark(place) => {
                drop(opened(&stored, &with_gold(documents(Some(*place))?)?)?);
                time = time.saturating_add(5_000);
                marked = true;
                continue;
            }
        };
        let mut store = kept(&stored)?;
        for rows in commits.into_iter().filter(|rows| !rows.is_empty()) {
            open.retain(|record| rows.iter().all(|row| row.target() != *record));
            time = time.saturating_add(1);
            (store, _) = commit_owned(store, &writes(demo_scope().key(), time, rows))?;
        }
    }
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
        for only in [None, Some(CARD), Some(GOLD), Some(SCAN)] {
            let mut single = Vec::new();
            for (object_type, id) in RECORDS {
                if only.is_none_or(|only| only == object_type) {
                    let own = format!("{within}{}&objectType={object_type}&id={id}", asked.by);
                    single.extend(each_page(&runtime, reader, &own, 100)?);
                }
            }
            single.sort_by_cached_key(place_of);
            if reader.0 == "clerk" && !marked && only.is_none() {
                for (object_type, id) in &open {
                    let mut own = single
                        .iter()
                        .filter(|entry| entry["objectType"] == *object_type && entry["id"] == *id);
                    assert!(own.all(|entry| entry["change"].is_object()));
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
    let steps: Vec<(u64, Step)> = (0..tc.draw(crate::ints(2_usize, 9)))
        .map(|_| (tc.draw(crate::ints(0_u64, 1)), step(&tc)))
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
