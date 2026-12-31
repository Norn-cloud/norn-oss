#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "property checks over synthetic definitions"
)]

use std::collections::{BTreeMap, BTreeSet};

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::NativeEngine;
use serde_json::{Value, json};

use crate::carried_markings::{
    Failure, drop_the_asked_filter, escaped, filter, holds, kept, opened, settled,
};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::query_support::governed::commit_owned;

const MARKING: &str = "yard.private";
const EXTENSION: &str = "/payload/extensions/norn.v2~11.0.0";
const WHOLE: &str = "amount";
const ROLES: [&str; 2] = ["clerk", "auditor"];

struct Place {
    field: &'static str,
    of: &'static str,
    totalled: bool,
    stated: &'static [(&'static str, &'static str)],
}

const COUNT: usize = 7;
static PLACES: [Place; COUNT] = [
    Place {
        field: "balance",
        of: "yard.Vault",
        totalled: true,
        stated: &[(
            "yard.Vault.entity",
            "/payload/extensions/norn.v2~11.0.0/object/properties/balance",
        )],
    },
    Place {
        field: "reserve",
        of: "yard.Vault",
        totalled: true,
        stated: &[("yard.Store.entity", "/payload/objectType/properties/1")],
    },
    Place {
        field: "rate",
        of: "yard.Vault",
        totalled: true,
        stated: &[
            ("yard.rate.entity", "/payload/propertyTypes/0"),
            (
                "yard.Vault.entity",
                "/payload/extensions/norn.v2~11.0.0/object/properties/rate",
            ),
        ],
    },
    Place {
        field: "spare",
        of: "yard.Vault",
        totalled: false,
        stated: &[("yard.Vault.entity", "/payload/objectType/properties/3")],
    },
    Place {
        field: "acme__extra",
        of: "yard.Vault",
        totalled: false,
        stated: &[(
            "yard.extra.entity",
            "/payload/objectTypeExtension/properties/0",
        )],
    },
    Place {
        field: "number",
        of: "yard.Account",
        totalled: false,
        stated: &[("yard.Numbered.entity", "/payload/interface/properties/0")],
    },
    Place {
        field: "amount",
        of: "yard.Entry",
        totalled: false,
        stated: &[(
            "yard.Entry.entity",
            "/payload/extensions/norn.v2~11.0.0/object",
        )],
    },
];
fn entry_id(vault: &str, key: &str) -> Result<String, Failure> {
    let scope = (
        "yard.Vault",
        vault,
        "entries",
        format!("yard.open/{key}"),
        "1",
    );
    let digest = norn_ir::canonical::domain_hash_hex(b"norn.v2-owned-row-key.v1\0", &scope)?;
    Ok(digest.get(..32).unwrap_or(digest.as_str()).to_owned())
}

fn records(entry: &str) -> [(&'static str, &str); 4] {
    [
        ("yard.Vault", "v1"),
        ("yard.Store", "v1"),
        ("yard.Account", "a1"),
        ("yard.Entry", entry),
    ]
}

type Marked = [bool; COUNT];
type Values = [i64; COUNT];
type Answers = BTreeMap<String, Value>;

fn chosen(marked: Marked) -> impl Iterator<Item = &'static Place> {
    PLACES
        .iter()
        .zip(marked)
        .filter_map(|(place, marked)| marked.then_some(place))
}

fn found<'a>(documents: &'a mut [Value], id: &str, place: &str) -> Result<&'a mut Value, Failure> {
    documents
        .iter_mut()
        .find(|document| document["artifactId"] == json!(id))
        .and_then(|document| document.pointer_mut(place))
        .ok_or_else(|| format!("{id} has no {place}").into())
}

fn admitted(documents: &[Value]) -> Result<bool, Failure> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    Ok(norn_api::kernel_set::admit_kernel_set(&artifacts).is_ok())
}

fn documents(marked: Marked) -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/marked_places.json"))?;
    for (id, place) in chosen(marked).flat_map(|place| place.stated) {
        found(&mut documents, id, place)?["markings"] = json!([MARKING]);
    }
    let totalled = chosen(marked).any(|place| place.totalled);
    assert_eq!(admitted(&documents)?, !totalled, "{marked:?}");
    if totalled {
        found(&mut documents, "yard.Vault.entity", EXTENSION)?["views"] = json!([]);
        assert!(admitted(&documents)?, "{marked:?}");
    }
    Ok(documents)
}

fn open_body(values: Values, vault: &str, account: &str, entry: &str) -> Value {
    let [balance, reserve, rate, spare, _extra, number, amount] = values;
    json!({
        "ids": {"vault": vault, "account": account},
        "input": {
            "label": vault,
            "balance": balance,
            "reserve": reserve,
            "rate": rate,
            "spare": spare,
            "number": number,
            "entries": [{"memo": entry, "amount": amount}],
        },
        "idempotencyKey": format!("open-{vault}"),
    })
}

fn vault_row(values: Values, vault: &str) -> norn_cell::FactWriteRow {
    let [balance, reserve, rate, spare, extra, _number, _amount] = values;
    put_row(
        "yard.Vault",
        vault,
        [
            ("label", vault.into()),
            ("balance", balance.into()),
            ("reserve", reserve.into()),
            ("rate", rate.into()),
            ("spare", spare.into()),
            ("acme__extra", extra.into()),
            ("seen", 0_i64.into()),
        ],
    )
}

fn questions(asked: Values, entry: &str) -> Vec<(String, String)> {
    let mut questions = vec![
        ("/v1/activity".to_owned(), String::new()),
        ("/v1/views/yard.totals".to_owned(), String::new()),
    ];
    for (kind, id) in records(entry) {
        let list = format!("/v1/objects/{kind}");
        questions.extend([
            (list.clone(), String::new()),
            (list.clone(), "&limit=1".to_owned()),
            (format!("{list}/{id}"), String::new()),
            (format!("{list}/{id}/lineage"), String::new()),
            (
                "/v1/activity".to_owned(),
                format!("&objectType={kind}&id={id}"),
            ),
        ]);
        let fields = PLACES.iter().zip(asked).filter(|(place, _)| {
            place.of == kind || (kind == "yard.Store" && place.field == "reserve")
        });
        for (Place { field, .. }, value) in fields {
            for order in ["asc", "desc"] {
                questions.push((list.clone(), format!("&limit=1&sort={field}:{order}")));
            }
            let value = value.to_string();
            for (op, value) in [
                ("eq", Some(value.as_str())),
                ("gte", Some(value.as_str())),
                ("present", None),
                ("empty", None),
            ] {
                questions.push((list.clone(), filter(field, op, value)));
            }
        }
    }
    questions
}

fn told(
    runtime: &CellRuntime<NativeEngine>,
    role: &str,
    (path, query): (&str, &str),
    body: &Value,
) -> (u16, Value) {
    let request = HttpRequest {
        method: if body.is_null() { "GET" } else { "POST" }.to_owned(),
        path: path.to_owned(),
        query: format!("orgId=org_demo&environmentId=dev{query}"),
        headers: BTreeMap::new(),
        body: if body.is_null() {
            String::new()
        } else {
            body.to_string()
        },
    };
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
    let answer = runtime.dispatch(&request, Some(&actor));
    let told = serde_json::from_str(&answer.body).unwrap_or(Value::String(answer.body));
    (answer.status, told)
}

fn pages(
    runtime: &CellRuntime<NativeEngine>,
    role: &str,
    (path, query): (&str, &str),
) -> Vec<(u16, Value)> {
    let mut pages = vec![told(runtime, role, (path, query), &Value::Null)];
    while pages.len() < 6
        && query.contains("limit=1")
        && let Some(next) = pages
            .last()
            .and_then(|(_, page)| page["next"].as_str())
            .map(escaped)
    {
        let query = format!("{query}&after={next}");
        pages.push(told(runtime, role, (path, &query), &Value::Null));
    }
    pages
}

fn answers(marked: Marked, values: Values, asked: Values) -> Result<Answers, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("yard.sqlite");
    let linkable = std::array::from_fn(|at| marked[at] && PLACES[at].field != WHOLE);
    let seed = opened(&stored, &documents(linkable)?)?;
    for (vault, account, entry, vals) in [
        ("v1", "a1", "e1", values),
        ("v2", "a2", "e2", [3, 5, 7, 11, 13, 17, 19]),
    ] {
        let opened = told(
            &seed,
            "clerk",
            ("/v2/actions/yard.open", ""),
            &open_body(vals, vault, account, entry),
        );
        assert_eq!(opened.0, 200, "yard.open {vault}: {}", opened.1);
    }
    drop(seed);
    let extra_batch = writes(
        demo_scope().key(),
        DEFAULT_LOCAL_CLOCK_MS.saturating_add(10),
        vec![
            vault_row(values, "v1"),
            vault_row([3, 5, 7, 11, 13, 17, 19], "v2"),
        ],
    );
    drop(commit_owned(kept(&stored)?, &extra_batch)?);
    let marked_later = if linkable == marked {
        Vec::new()
    } else {
        documents(marked)?
    };
    let runtime = opened(&stored, &marked_later)?;
    let mut answers = Answers::new();
    let mut keep = |question: String, told: Vec<(u16, Value)>| {
        let told = told.into_iter().map(|(status, mut told)| {
            drop_the_asked_filter(&mut told);
            json!([status, settled(told)])
        });
        answers.insert(question, told.collect());
    };
    let entry = entry_id("v1", "open-v1")?;
    let records = records(&entry);
    let questions = questions(asked, &entry);
    let followed = chosen(marked).any(|place| place.field == "number");
    let look = json!({"ids": {"vault": "v1"}, "input": {}, "idempotencyKey": "look"});
    for round in ["first", "after"] {
        for role in ROLES {
            for (path, query) in &questions {
                let pages = pages(&runtime, role, (path, query));
                keep(format!("{role} {path}{query} {round}"), pages);
            }
        }
        for step in ["/capability", "/snapshot", "/preflight", "", ""] {
            let path = format!("/v2/actions/yard.look{step}");
            let told = told(&runtime, "clerk", (&path, ""), &look);
            assert!(told.0 == 200 || followed, "{path} {}", told.1);
            keep(format!("clerk {path} {round}"), vec![told]);
        }
        for (role, place) in ROLES
            .into_iter()
            .flat_map(|role| PLACES.iter().map(move |place| (role, place)))
        {
            let (kind, field) = (place.of, place.field);
            let id = records
                .iter()
                .find_map(|(known, id)| (*known == kind).then_some(*id))
                .ok_or("no such record")?;
            let path = format!("/v1/objects/{kind}/{id}/reveal");
            let body = json!({
                "property": field, "purpose": "audit", "idempotencyKey": format!("{role}-{field}")
            });
            let told = told(&runtime, role, (&path, ""), &body);
            keep(format!("{role} reveal {field} {round}"), vec![told]);
        }
    }
    Ok(answers)
}

fn check(marked: Marked, values: Values, others: Values) -> Result<(), Failure> {
    let mut changed = values;
    for ((held, other), marked) in changed.iter_mut().zip(others).zip(marked) {
        if marked {
            *held = other;
        }
    }
    let given = answers(marked, values, values)?;
    let with_others = answers(marked, changed, values)?;
    let mut wrong = Vec::new();
    for ((place, value), marked) in PLACES.iter().zip(values).zip(marked) {
        let telling: BTreeSet<&String> = given
            .iter()
            .filter(|(question, answer)| question.starts_with("clerk ") && holds(answer, value))
            .map(|(question, _)| question)
            .collect();
        for op in ["eq", "gte"] {
            let asked = filter(place.field, op, Some(&value.to_string()));
            let found = &given[&format!("clerk /v1/objects/{}{asked} first", place.of)];
            assert_ne!(found[0][1]["code"], json!("query invalid"), "{asked}");
            assert!(marked || holds(&found[0][1], value), "{asked} {found}");
        }
        if marked {
            wrong.extend(telling.iter().map(|told| format!("{told} tells {value}")));
            let revealed = &given[&format!("auditor reveal {} first", place.field)];
            assert!(holds(revealed, value), "{revealed}");
        } else {
            assert!(!telling.is_empty(), "nobody reads {}", place.field);
        }
    }
    if !chosen(marked).any(|place| place.totalled) {
        let totals = &given["clerk /v1/views/yard.totals first"];
        assert_eq!(totals[0][0], json!(200), "{totals}");
    }
    assert_eq!(given.len(), with_others.len());
    wrong.extend(
        given
            .iter()
            .filter(|(question, answer)| {
                question.starts_with("clerk ") && with_others.get(*question) != Some(answer)
            })
            .map(|(question, answer)| format!("{question} answers {answer} only sometimes")),
    );
    assert!(wrong.is_empty(), "{marked:?}\n{}", wrong.join("\n"));
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn a_marked_value_changes_no_answer_for_a_reader_without_it(tc: hegel::TestCase) {
    let marked = std::array::from_fn(|_| tc.draw(gs::booleans()));
    let base = tc.draw(crate::ints(20_000_i64, 40_000));
    let apart = tc.draw(crate::ints(1_000_i64, 9_000));
    let mut next = base;
    let values = std::array::from_fn(|_| {
        next = next.saturating_add(11);
        next
    });
    let others = values.map(|value| value.saturating_add(apart));
    assert_eq!(
        check(marked, values, others).map_err(|error| error.to_string()),
        Ok(())
    );
}
