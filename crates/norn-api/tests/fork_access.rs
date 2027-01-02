#![cfg(not(target_arch = "wasm32"))]
#![allow(missing_docs, reason = "checks over synthetic definitions")]

use std::collections::BTreeMap;
use std::path::Path;

use norn_api::fork_access::{ForkAnswer, ForkQuestion};
use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::NativeEngine;
use norn_cell::{FactWriteRow, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, VAULT, filled, kept, opened, view};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::later_markings::installed_as_given;
use crate::query_support::governed::commit_owned;

pub(crate) const WORLD: &str = "0123456789abcdef0123456789abcdef";
const LIST: &str = "/v1/objects/treasury.Vault";
pub(crate) const SLOT: &str = "/payload/extensions/norn.v2~11.0.0";
static NOTHING: Value = Value::Null;

pub(crate) fn part<'v>(value: &'v Value, path: &str) -> &'v Value {
    value.pointer(path).unwrap_or(&NOTHING)
}

pub(crate) fn put(value: &mut Value, path: &str, next: Value) -> Result<(), Failure> {
    let (holder, name) = path.rsplit_once('/').ok_or("no path")?;
    match value
        .pointer_mut(holder)
        .ok_or_else(|| format!("no {holder}"))?
    {
        Value::Object(members) => drop(members.insert(name.to_owned(), next)),
        Value::Array(items) => {
            *items.get_mut(name.parse::<usize>()?).ok_or("no item")? = next;
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            return Err(format!("{holder} holds nothing").into());
        }
    }
    Ok(())
}

pub(crate) fn nth(documents: &mut [Value], index: usize) -> Result<&mut Value, Failure> {
    Ok(documents.get_mut(index).ok_or("no such document")?)
}

fn documents() -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let views = json!([
        view("treasury.all", &["label", "balance"]),
        view("treasury.labels", &["label"]),
    ]);
    put(nth(&mut documents, 2)?, &format!("{SLOT}/views"), views)?;
    Ok(documents)
}

fn opened_up(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
    everyone(&mut documents, &["operator", "auditor", "visitor"])?;
    Ok(documents)
}

fn everyone(documents: &mut [Value], roles: &[&str]) -> Result<(), Failure> {
    let policy = nth(documents, 4)?;
    for rule in 0..4 {
        let held = format!("/payload/rules/{rule}/allOf/0/role/anyOf");
        put(policy, &held, json!(roles))?;
    }
    put(policy, &format!("{SLOT}/access/roles"), json!(roles))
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

pub(crate) fn asked(method: &str, path: &str, query: &str, body: &Value) -> HttpRequest {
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

pub(crate) type Cell = CellRuntime<NativeEngine>;

pub(crate) fn through(main: &Cell, fork: &Cell, role: &str, request: &HttpRequest) -> (u16, Value) {
    entered(main, fork, role, request, |person, question, answer| {
        Ok(fork.dispatch_in_fork(request, Some(person), question, answer))
    })
}

pub(crate) fn entered(
    main: &Cell,
    fork: &Cell,
    role: &str,
    request: &HttpRequest,
    enter: impl FnOnce(
        &LocalActor,
        &ForkQuestion,
        ForkAnswer,
    ) -> Result<norn_api::HttpResponse, norn_api::refusal::Refusal>,
) -> (u16, Value) {
    let roles = role.split('+').map(str::to_owned).collect();
    let person = LocalActor::new(format!("{role}@demo"), roles);
    let answered = fork.ask_for_fork(request, "nonce").and_then(|question| {
        let sent = serde_json::to_string(&question).map_err(norn_api::refusal::Refusal::host)?;
        let text =
            serde_json::to_string(&main.answer_fork(&ForkQuestion::read(&sent)?, Some(&person))?)
                .map_err(norn_api::refusal::Refusal::host)?;
        let answer: ForkAnswer =
            serde_json::from_str(&text).map_err(norn_api::refusal::Refusal::host)?;
        enter(&person, &question, answer)
    });
    let response = match answered {
        Ok(response) => response,
        Err(refusal) => norn_api::HttpResponse::refusal(&refusal),
    };
    let told = serde_json::from_str(&response.body);
    (
        response.status,
        told.unwrap_or(Value::String(response.body)),
    )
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
        hidden.push("first");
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
    forked_as(stored, copied, WORLD)
}

pub(crate) fn forked_as(stored: &Path, copied: &Path, world: &str) -> Result<(), Failure> {
    kept(stored)?.backup_to_file(copied)?;
    let engine = NativeEngine::open_unsynced(copied, StoreOptions::default())?;
    let _pin = norn_cell::fork::adopt_hosted_fork(&engine, world)?;
    Ok(())
}

#[test]
fn a_person_works_in_a_fork_as_in_main_and_main_keeps_its_own() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("main.sqlite");
    let copied = directory.path().join("fork.sqlite");
    let documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/hosted_fork.json"))?;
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
    let save =
        json!({"ids": {"order": "f1"}, "input": {"note": "only here"}, "idempotencyKey": "k"});
    let orders = "/v1/objects/bench.Order";
    let steps = [
        ("GET", format!("{orders}/o2"), Value::Null),
        ("POST", "/v2/actions/bench.open".to_owned(), save),
        ("GET", format!("{orders}/f1"), Value::Null),
        ("GET", orders.to_owned(), Value::Null),
    ];
    norn_testkit::finite::check_oracle(steps, |(method, path, body)| -> Result<(), Failure> {
        let request = asked(method, &path, "", &body);
        let (status, told) = through(&main, &fork, "member+clerk", &request);
        assert_eq!(status, 200, "{method} {path}: {told}");
        let (status, told) = through(&main, &fork, "visitor", &request);
        assert_eq!(status, 403, "{method} {path} for a visitor: {told}");
        Ok(())
    })?;
    let clerk = LocalActor::new("clerk@demo", vec!["member".to_owned(), "clerk".to_owned()]);
    let home = main.dispatch(
        &asked("GET", &format!("{orders}/f1"), "", &Value::Null),
        Some(&clerk),
    );
    assert_ne!(home.status, 200, "{}", home.body);
    Ok(())
}

pub(crate) fn named(order: &Value, name: &str) -> Result<Value, Failure> {
    let entity = order
        .to_string()
        .replace("bench.Order", &format!("bench.{name}"));
    Ok(serde_json::from_str(&entity.replace(
        r#""name":"Order""#,
        &format!(r#""name":"{name}""#),
    ))?)
}

pub(crate) fn with_hidden(installed: &mut Vec<Value>) -> Result<(), Failure> {
    let hidden = named(nth(installed, 0)?, "Hidden")?;
    installed.push(hidden);
    let desk = installed
        .iter_mut()
        .find(|document| part(document, "/artifactId") == "bench.desk.policy")
        .ok_or("no desk policy")?;
    let roles = json!(["clerk", "auditor"]);
    put(desk, &format!("{SLOT}/access/roles"), roles)?;
    let mut closed = part(desk, "/payload/rules/2").clone();
    put(&mut closed, "/resourceType", json!("bench.Hidden"))?;
    put(&mut closed, "/ruleId", json!("read_Hidden"))?;
    put(&mut closed, "/allOf/0/role/anyOf", json!(["auditor"]))?;
    desk.pointer_mut("/payload/rules")
        .and_then(Value::as_array_mut)
        .ok_or("no rules")?
        .push(closed);
    Ok(())
}

#[test]
fn a_ledger_posting_in_a_fork_needs_every_record_main_has() -> Result<(), Failure> {
    let posting = json!([{"ledger": "stock", "template": "receive", "parameters": {}}]);
    norn_testkit::finite::check_oracle(0..4_u8, |case| -> Result<(), Failure> {
        let (posts, hides) = (case & 1 != 0, case & 2 != 0);
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("main.sqlite");
        let copied = directory.path().join("fork.sqlite");
        let mut documents: Vec<Value> =
            serde_json::from_str(include_str!("fixtures/hosted_fork.json"))?;
        with_hidden(&mut documents)?;
        if posts {
            let effects = format!("{SLOT}/quantityEffects");
            put(nth(&mut documents, 2)?, &effects, posting.clone())?;
        }
        let mut rows = vec![put_row(
            "bench.Order",
            "o2",
            [("note", "o2".into()), ("status", "open".into())],
        )];
        if hides {
            let held = [("note", "s1".into()), ("status", "open".into())];
            rows.push(put_row("bench.Hidden", "s1", held));
        }
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
        filled(&stored, &documents, &writes(demo_scope().key(), time, rows))?;
        forked(&stored, &copied)?;
        let (main, fork) = (opened(&stored, &[])?, opened(&copied, &[])?);
        let save = json!({"ids": {"order": "f1"}, "input": {"note": "n"}, "idempotencyKey": "k"});
        let request = asked("POST", "/v2/actions/bench.open", "", &save);
        let (status, told) = through(&main, &fork, "member+clerk", &request);
        let refused = told.to_string().contains("fork.not_permitted");
        assert_eq!(refused, posts && hides, "{posts} {hides}: {status} {told}");
        assert_eq!(status == 200, !posts, "{posts} {hides}: {status} {told}");
        Ok(())
    })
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
    installed_as_given(&copied, &opened_up(documents()?)?, 20)?;
    norn_testkit::finite::check_oracle(0..4_u8, |stage| -> Result<(), Failure> {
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
                everyone(&mut closed, &["auditor"])?;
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
        Ok(())
    })
}

#[test]
fn definitions_tried_in_a_fork_reach_main_once_and_only_when_applied() -> Result<(), Failure> {
    norn_testkit::finite::check_oracle([true, false], promoted)
}

fn promoted(lands: bool) -> Result<(), Failure> {
    const FIXTURE: &str = include_str!("fixtures/hosted_fork.json");
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("main.sqlite");
    let copied = directory.path().join("fork.sqlite");
    let order = put_row(
        "bench.Order",
        "o2",
        [("note", "o2".into()), ("status", "open".into())],
    );
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    let mut installed: Vec<Value> = serde_json::from_str(FIXTURE)?;
    let entity = nth(&mut installed, 0)?.clone();
    let (draft, mut sample) = (named(&entity, "Draft")?, named(&entity, "Sample")?);
    let under = json!("bench.Hidden");
    let typed = json!({"extends": under, "name": "bench.Sample", "properties": []});
    put(&mut sample, "/payload/objectType", typed)?;
    let object = json!({
        "extends": under, "name": "bench.Sample", "properties": {},
        "scope": ["org", "environment"], "version": "1.0.0",
    });
    put(&mut sample, &format!("{SLOT}/object"), object)?;
    with_hidden(&mut installed)?;
    filled(
        &stored,
        &installed,
        &writes(demo_scope().key(), time, vec![order]),
    )?;
    forked(&stored, &copied)?;
    let (main, fork) = (opened(&stored, &[])?, opened(&copied, &[])?);
    let wider: Vec<Value> =
        serde_json::from_str(&FIXTURE.replace(r#"["clerk"]"#, r#"["clerk","visitor"]"#))?;
    let mut desk: Vec<Value> = wider
        .into_iter()
        .filter(|document| part(document, "/artifactId") == "bench.desk.policy")
        .collect();
    let mut rules = part(nth(&mut desk, 0)?, "/payload/rules").clone();
    for name in ["Hidden", "Draft", "Sample"] {
        let mut rule = part(&rules, "/2").clone();
        put(&mut rule, "/resourceType", json!(format!("bench.{name}")))?;
        put(&mut rule, "/ruleId", json!(format!("read_{name}")))?;
        rules.as_array_mut().ok_or("no rules")?.push(rule);
    }
    put(nth(&mut desk, 0)?, "/payload/rules", rules)?;
    desk.extend([draft, sample]);
    let list = |name: &str| {
        asked(
            "GET",
            &format!("/v1/objects/bench.{name}"),
            "",
            &Value::Null,
        )
    };
    let (plan, apply, propose) = (
        "/v1/cell/definitions:plan",
        "/v1/cell/definitions:apply",
        "/v1/cell/definitions:propose",
    );
    let (order, save) = (
        asked("GET", "/v1/objects/bench.Order/o2", "", &Value::Null),
        asked(
            "POST",
            "/v2/actions/bench.open",
            "",
            &json!({"ids": {"order": "f1"}, "input": {"note": "late"}, "idempotencyKey": "k"}),
        ),
    );
    let in_fork = |role: &str, request: &HttpRequest| through(&main, &fork, role, request);
    let first = asked(
        "POST",
        "/v2/actions/bench.open",
        "",
        &json!({"ids": {"order": "f0"}, "input": {"note": "first"}, "idempotencyKey": "k0"}),
    );
    let (status, told) = in_fork("member+clerk", &first);
    assert_eq!(status, 200, "{told}");
    let planning = asked("POST", plan, "", &json!({"artifacts": desk}));
    assert_eq!(in_fork("member+clerk", &planning).0, 403);
    let (status, planned) = in_fork("admin+clerk", &planning);
    assert_eq!(status, 200, "{planned}");
    let body = json!({"artifacts": desk, "expectedVersion": part(&planned, "/baseVersion")});
    let (status, tried) = in_fork("admin+clerk", &asked("POST", apply, "", &body));
    assert_eq!(status, 200, "{tried}");
    assert_eq!(in_fork("visitor", &order).0, 403);
    for (name, expected) in [("Order", 200), ("Draft", 200), ("Hidden", 403)] {
        let (status, told) = in_fork("member+clerk", &list(name));
        assert_eq!(status, expected, "{name}: {told}");
        assert_eq!(in_fork("visitor", &list(name)).0, 403, "{name}");
    }

    let person = |roles: &str| {
        LocalActor::new(
            format!("{roles}@demo"),
            roles.split('+').map(str::to_owned).collect(),
        )
    };
    let owner = person("admin+clerk");
    let at_home = |who: &LocalActor, request: &HttpRequest| -> Result<(u16, Value), Failure> {
        let answer = main.dispatch(request, Some(who));
        Ok((answer.status, serde_json::from_str(&answer.body)?))
    };
    assert_eq!(at_home(&person("visitor"), &order)?.0, 403);
    let proposal = asked(
        "POST",
        propose,
        "",
        &json!({"operation": "p1", "world": WORLD}),
    );
    let world = main.world_to_promote(&proposal, Some(&owner));
    assert_eq!(
        world.map_err(|error| format!("{error:?}"))?.as_deref(),
        Some(WORLD)
    );
    let kept = main.keep_proposal(&proposal, Some(&owner));
    assert_eq!(kept.map_err(|error| format!("{error:?}"))?.operation, "p1");
    let settle = |held: Option<&str>| {
        main.decision_for(WORLD, held)
            .and_then(|decision| fork.settle_fork(held, &decision))
            .map_err(|error| format!("{error:?}"))
    };
    let frozen = settle(None)?.ok_or("the fork was not held still")?;
    assert_eq!(in_fork("admin+clerk", &save).0, 409);
    let probe = asked(
        "GET",
        "/v1/objects/bench.Order",
        "&filter=nope",
        &Value::Null,
    );
    let (status, told) = in_fork("visitor", &probe);
    assert_eq!(
        (status, part(&told, "/code")),
        (403, &json!("fork.not_permitted"))
    );
    let reviewed = main.review_fork(&proposal, Some(&owner), "p1", &frozen);
    assert_eq!(reviewed.status, 200, "{}", reviewed.body);
    let path = if lands {
        apply
    } else {
        "/v1/cell/definitions:abort"
    };
    let decide = asked("POST", path, "", &json!({"operation": "p1"}));
    let (status, decided) = at_home(&owner, &decide)?;
    assert_eq!(status, 200, "{decided}");
    let head = main.head_commit_seq();
    let waive = json!({"operation": "alone", "onePersonIsEnough": true});
    let (status, told) = at_home(&owner, &asked("POST", propose, "", &waive))?;
    assert_eq!(
        (status, part(&told, "/rule")),
        (200, &json!("second")),
        "{told}"
    );
    let waived = asked("POST", apply, "", &json!({"operation": "alone"}));
    let (status, told) = at_home(&owner, &waived)?;
    assert_eq!(
        (status, part(&told, "/code")),
        (409, &json!("defs.needs_approval"))
    );
    if lands {
        assert_eq!(at_home(&owner, &decide)?, (200, decided));
        assert_eq!(main.head_commit_seq(), head);
    }
    let (status, told) = at_home(&person("visitor"), &order)?;
    assert_eq!(status == 200, lands, "{told}");
    assert!(settle(Some("p1"))?.is_none());
    let (status, told) = in_fork("admin+clerk", &save);
    assert_eq!(status, if lands { 409 } else { 200 }, "{told}");
    Ok(())
}
