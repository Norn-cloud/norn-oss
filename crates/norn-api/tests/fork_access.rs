#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::indexing_slicing,
    missing_docs,
    reason = "checks over synthetic definitions"
)]

use std::collections::BTreeMap;
use std::path::Path;

use norn_api::fork_access::{ForkAnswer, ForkQuestion};
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::NativeEngine;
use norn_cell::{FactWriteRow, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{EXTENSION, Failure, VAULT, filled, kept, opened, view};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::later_markings::installed_as_given;
use crate::query_support::governed::commit_owned;

const WORLD: &str = "0123456789abcdef0123456789abcdef";
const LIST: &str = "/v1/objects/treasury.Vault";

fn documents() -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    documents[2]["payload"]["extensions"][EXTENSION]["views"] = json!([
        view("treasury.all", &["label", "balance"]),
        view("treasury.labels", &["label"]),
    ]);
    Ok(documents)
}

fn opened_up(mut documents: Vec<Value>) -> Vec<Value> {
    everyone(&mut documents, &["operator", "auditor", "visitor"]);
    documents
}

fn everyone(documents: &mut [Value], roles: &[&str]) {
    for rule in 0..4 {
        documents[4]["payload"]["rules"][rule]["allOf"][0]["role"]["anyOf"] = json!(roles);
    }
    documents[4]["payload"]["extensions"][EXTENSION]["access"]["roles"] = json!(roles);
}

fn vault(id: &str, label: &str, balance: i64) -> FactWriteRow {
    put_row(
        VAULT,
        id,
        [("label", label.into()), ("balance", balance.into())],
    )
}

fn changed(stored: &Path, tick: u64, rows: Vec<FactWriteRow>) -> Result<(), Failure> {
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
    drop(commit_owned(
        kept(stored)?,
        &writes(demo_scope().key(), time, rows),
    )?);
    Ok(())
}

fn asked(method: &str, path: &str, query: &str, body: &Value) -> HttpRequest {
    HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: format!("orgId=org_demo&environmentId=dev{query}"),
        headers: BTreeMap::new(),
        body: if body.is_null() {
            String::new()
        } else {
            body.to_string()
        },
    }
}

type Cell = CellRuntime<NativeEngine>;

fn through(main: &Cell, fork: &Cell, role: &str, request: &HttpRequest) -> (u16, Value) {
    let roles = role.split('+').map(str::to_owned).collect();
    let person = LocalActor::new(format!("{role}@demo"), roles);
    let answered = fork.ask_for_fork(request, "nonce").and_then(|question| {
        let sent = serde_json::to_string(&question).map_err(norn_api::refusal::Refusal::host)?;
        let text = serde_json::to_string(
            &main.answer_fork(&ForkQuestion::read(&sent)?, Some(&person))?,
        )
            .map_err(norn_api::refusal::Refusal::host)?;
        let answer: ForkAnswer =
            serde_json::from_str(&text).map_err(norn_api::refusal::Refusal::host)?;
        Ok(fork.dispatch_in_fork(request, Some(&person), &question, answer))
    });
    match answered {
        Ok(response) => (
            response.status,
            serde_json::from_str(&response.body).unwrap_or(Value::String(response.body)),
        ),
        Err(refusal) => (refusal.status, json!(format!("{refusal:?}"))),
    }
}

fn requests() -> Vec<HttpRequest> {
    let call = json!({
        "ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": 1}, "idempotencyKey": "k"
    });
    let reveal = json!({"property": "balance", "purpose": "audit", "idempotencyKey": "seen"});
    vec![
        asked("GET", LIST, "", &Value::Null),
        asked("GET", LIST, "&limit=1", &Value::Null),
        asked("GET", &format!("{LIST}/v1"), "", &Value::Null),
        asked("GET", &format!("{LIST}/v2"), "", &Value::Null),
        asked("GET", &format!("{LIST}/v3"), "", &Value::Null),
        asked("GET", &format!("{LIST}/v1/lineage"), "", &Value::Null),
        asked("GET", "/v1/activity", "", &Value::Null),
        asked("GET", "/v1/views/treasury.all", "", &Value::Null),
        asked("GET", "/v1/views/treasury.labels", "", &Value::Null),
        asked("POST", &format!("{LIST}/v1/reveal"), "", &reveal),
        asked("POST", "/v2/actions/treasury.disburse", "", &call),
        asked("GET", LIST, "", &Value::Null),
    ]
}

fn hidden(stage: u8, role: &str) -> Vec<&'static str> {
    let mut hidden = vec![];
    if role != "auditor" {
        hidden.extend(["701", "702", "703", "801"]);
    }
    if stage >= 1 {
        hidden.extend(["first", "701"]);
    }
    if stage >= 2 {
        hidden.extend(["second", "702"]);
    }
    hidden
}

fn admitted(stage: u8, role: &str) -> bool {
    match role {
        "auditor" => true,
        "operator" => stage < 3,
        _ => false,
    }
}

fn forked(stored: &Path, copied: &Path) -> Result<(), Failure> {
    kept(stored)?.backup_to_file(copied)?;
    let engine = NativeEngine::open_unsynced(copied, StoreOptions::default())?;
    let _pin = norn_cell::fork::adopt_hosted_fork(&engine, WORLD)?;
    Ok(())
}

#[test]
fn a_person_works_in_a_fork_as_in_main_and_main_keeps_its_own() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("main.sqlite");
    let copied = directory.path().join("fork.sqlite");
    let documents: Vec<Value> = serde_json::from_str(include_str!(
        "../../norn-cell-rivet/tests/fixtures/hosted_fork.json"
    ))?;
    let order = put_row(
        "bench.Order",
        "o2",
        [("note", "o2".into()), ("status", "open".into())],
    );
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(
        &stored,
        &documents,
        &writes(demo_scope().key(), time, vec![order]),
    )?;
    forked(&stored, &copied)?;
    let (main, fork) = (opened(&stored, &[])?, opened(&copied, &[])?);
    let save = json!({"ids": {"order": "f1"}, "input": {"note": "only here"}, "idempotencyKey": "k"});
    let orders = "/v1/objects/bench.Order";
    let steps = [
        ("GET", format!("{orders}/o2"), Value::Null),
        ("POST", "/v2/actions/bench.open".to_owned(), save),
        ("GET", format!("{orders}/f1"), Value::Null),
        ("GET", orders.to_owned(), Value::Null),
    ];
    for (method, path, body) in &steps {
        let request = asked(method, path, "", body);
        let (status, told) = through(&main, &fork, "member+clerk", &request);
        assert_eq!(status, 200, "{method} {path}: {told}");
        let (status, told) = through(&main, &fork, "visitor", &request);
        assert_eq!(status, 403, "{method} {path} for a visitor: {told}");
    }
    let clerk = LocalActor::new("clerk@demo", vec!["member".to_owned(), "clerk".to_owned()]);
    let home = main.dispatch(
        &asked("GET", &format!("{orders}/f1"), "", &Value::Null),
        Some(&clerk),
    );
    assert_ne!(home.status, 200, "{}", home.body);
    Ok(())
}

#[test]
fn a_fork_never_shows_more_than_main_allows_now() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("main.sqlite");
    let copied = directory.path().join("fork.sqlite");
    let rows = vec![
        put_row("treasury.Ledger", "l1", [("note", "ops".into())]),
        vault("v1", "first", 701),
        vault("v2", "second", 702),
        vault("v3", "third", 703),
    ];
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(
        &stored,
        &documents()?,
        &writes(demo_scope().key(), time, rows),
    )?;
    forked(&stored, &copied)?;
    installed_as_given(&copied, &opened_up(documents()?), 20)?;
    for stage in 0..4_u8 {
        match stage {
            1 => changed(&stored, 30, vec![vault("v1", "changed", 801)])?,
            2 => changed(
                &stored,
                40,
                vec![FactWriteRow::Delete {
                    object_type: VAULT.into(),
                    key: "v2".into(),
                }],
            )?,
            3 => {
                let mut closed = documents()?;
                everyone(&mut closed, &["auditor"]);
                installed_as_given(&stored, &closed, 50)?;
            }
            _ => {}
        }
        let main = opened(&stored, &[])?;
        let fork = opened(&copied, &[])?;
        for role in ["operator", "auditor", "visitor"] {
            for request in requests() {
                let (status, told) = through(&main, &fork, role, &request);
                let (told, what) = (
                    told.to_string(),
                    format!("{stage} {role} {} {}", request.method, request.path),
                );
                println!(
                    "{what} => {status} {}",
                    told.chars().take(420).collect::<String>()
                );
                for secret in hidden(stage, role) {
                    assert!(!told.contains(secret), "{what} shows {secret}: {told}");
                }
                if !admitted(stage, role) {
                    assert_eq!(status, 403, "{what}: {told}");
                }
                if request.path == format!("{LIST}/v3") {
                    assert_eq!(status == 200, admitted(stage, role), "{what}: {told}");
                }
            }
        }
    }
    Ok(())
}
