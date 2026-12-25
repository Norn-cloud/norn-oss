#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "property checks over synthetic definitions"
)]

use std::collections::BTreeMap;

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::CommitBatch;
use norn_cell::engine::NativeEngine;
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, holds, opened, settled};
use crate::cell_fixture::{demo_scope, put_row, writes};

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

fn answers(
    place: Place,
    all_along: bool,
    [amount, cost, next]: [i64; 3],
    saved: bool,
) -> Result<Answers, Failure> {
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
            ("clerk record", amount),
            ("holder record", amount),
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
    Ok(answers)
}

fn check(place: Place, values: [i64; 3], saved: bool) -> Result<(), Failure> {
    let [amount, cost, _] = values;
    let mut later = answers(place, false, values, saved)?;
    let mut own = answers(place, true, values, saved)?;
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
