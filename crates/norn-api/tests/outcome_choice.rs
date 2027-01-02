use std::collections::BTreeMap;
use std::path::Path;

use norn_api::live::{CHANGES_PROTOCOL, LiveReads, LiveSession};
use norn_api::{HttpRequest, policy::LocalActor};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_cell::{MAIN_WORLD, MarkingReveal, StoreOptions};
use norn_checker::v2_ext::codes::IFC_FLOW;
use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

use super::carried_markings::{Failure, filled, kept, opened, opened_with, received, settled};
use crate::LETTERS;
use crate::cell_fixture::{demo_scope, put_row, writes};

#[path = "outcome_sources.rs"]
mod sources;

const ACTION: &str = "/v2/actions/treasury.disburse";
const CALL: &str = "norn.ActionCall";
const REASON: &str = "Result of my own action";
const HOLDER: &str = "auditor";
const BOTH: &str = "controller";
const AUDIT: &str = "treasury.audit";
const TREASURY: &str = "treasury.balance";
const ROLES: [&str; 2] = ["operator", HOLDER];
const AMOUNTS: [(i64, bool); 2] = [(3, true), (900, false)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Unsaid,
    Closed,
    Open,
}

const CHOICES: [Choice; 3] = [Choice::Unsaid, Choice::Closed, Choice::Open];

struct Told {
    status: u16,
    body: Value,
}

fn call(key: &str, amount: i64, choice: Choice) -> Value {
    let mut body = json!({
        "ids": {"ledger": "l1", "vault": "v1"}, "input": {"amount": amount}, "idempotencyKey": key
    });
    let outcome = match choice {
        Choice::Unsaid => None,
        Choice::Closed => Some(json!("closed")),
        Choice::Open => Some(json!({"open": REASON})),
    };
    if let (Some(outcome), Some(fields)) = (outcome, body.as_object_mut()) {
        fields.insert("outcome".to_owned(), outcome);
    }
    body
}

fn asked(stored: &Path, role: &str, step: &str, body: &Value) -> Result<Told, Failure> {
    asked_with(stored, StoreOptions::default(), role, step, body)
}

fn asked_with(
    stored: &Path,
    options: StoreOptions,
    role: &str,
    step: &str,
    body: &Value,
) -> Result<Told, Failure> {
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: format!("{ACTION}{step}"),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
    let answer = opened_with(stored, &[], options)?.dispatch(&request, Some(&actor));
    Ok(Told {
        status: answer.status,
        body: serde_json::from_str(&answer.body)?,
    })
}

fn code(told: &Told) -> &str {
    ["/refusal/code", "/code"]
        .iter()
        .find_map(|at| told.body.pointer(at)?.as_str())
        .unwrap_or_default()
}

fn state(stored: &Path) -> Result<(u64, Vec<MarkingReveal>), Failure> {
    let store = kept(stored)?;
    let read = store.read();
    let entries = read.ledger_page(0, 10_000)?;
    let openings = entries
        .iter()
        .filter_map(|entry| MarkingReveal::from_ledger_event(&entry.event))
        .collect();
    Ok((read.head_commit_seq()?, openings))
}

fn vault(stored: &Path) -> Result<(), Failure> {
    vaults(stored, &marked()?)
}

fn marked() -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let markings = part(&mut documents, "treasury.markings.entity")?
        .pointer_mut("/payload/markings")
        .and_then(Value::as_array_mut)
        .ok_or("no markings")?;
    let mut audit = markings.first().cloned().ok_or("no marking")?;
    put(&mut audit, "", "id", json!(AUDIT))?;
    markings.push(audit);
    let policy = part(&mut documents, "treasury.policy.policy")?;
    let rules = policy
        .pointer_mut("/payload/rules")
        .and_then(Value::as_array_mut)
        .ok_or("no rules")?;
    let mut reveal = rules.last().cloned().ok_or("no rule")?;
    for rule in rules.iter_mut() {
        if let Some(roles) = rule.pointer_mut("/allOf/0/role/anyOf")
            && roles == &json!(ROLES)
        {
            *roles = json!(["operator", HOLDER, BOTH]);
        }
    }
    put(&mut reveal, "", "ruleId", json!("reveal_controller"))?;
    put(&mut reveal, "/allOf/0/role", "anyOf", json!([BOTH]))?;
    put(
        &mut reveal,
        "/allOf/1/marking",
        "anyOf",
        json!([AUDIT, TREASURY]),
    )?;
    rules.push(reveal);
    let access = format!("{RULES}/access");
    put(policy, &access, "roles", json!(["operator", HOLDER, BOTH]))?;
    put(
        policy,
        &format!("{access}/reveal"),
        BOTH,
        json!([AUDIT, TREASURY]),
    )?;
    Ok(documents)
}

fn vaults(stored: &Path, documents: &[Value]) -> Result<(), Failure> {
    let rows = vec![
        put_row("treasury.Ledger", "l1", [("note", "ops".into())]),
        put_row(
            "treasury.Vault",
            "v1",
            [("label", "main".into()), ("balance", 500_i64.into())],
        ),
        put_row(
            "treasury.Vault",
            "v2",
            [("label", "spare".into()), ("balance", 497_i64.into())],
        ),
    ];
    let time = norn_api::runtime::DEFAULT_LOCAL_CLOCK_MS.saturating_add(10);
    filled(stored, documents, &writes(demo_scope().key(), time, rows))
}

fn truth(told: &Told, accepted: bool, label: &str) {
    if accepted {
        assert_eq!(told.status, 200, "{label}: {}", told.body);
        let output = told.body.get("output");
        assert!(output.is_some_and(|output| !output.is_null()), "{label}");
    } else {
        assert_eq!(told.status, 422, "{label}: {}", told.body);
    }
}

#[test]
fn a_result_is_told_only_when_asked_for_and_recorded() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    let mut closed = Vec::new();
    for role in ROLES {
        for choice in CHOICES {
            for (amount, accepted) in AMOUNTS {
                let label = format!("{role} {choice:?} {amount}");
                let key = format!("{role}-{choice:?}-{amount}");
                let body = call(&key, amount, choice);
                for repeated in [false, true] {
                    let before = state(&stored)?;
                    let told = asked(&stored, role, "", &body)?;
                    let after = state(&stored)?;
                    let added = &after.1[before.1.len()..];
                    let refused = match (choice, role) {
                        (Choice::Unsaid, HOLDER) => Some((400, "action.outcome_choice_required")),
                        (Choice::Open, "operator") => Some((403, "action.outcome_withheld")),
                        _ => None,
                    };
                    if let Some(refused) = refused {
                        assert_eq!((told.status, code(&told)), refused, "{label}");
                        assert_eq!(after, before, "{label}");
                        continue;
                    }
                    if choice != Choice::Open {
                        assert_eq!(told.status, 200, "{label}: {}", told.body);
                        assert!(added.is_empty(), "{label}");
                        closed.push(settled(told.body));
                        continue;
                    }
                    truth(&told, accepted, &label);
                    let [entry] = added else {
                        return Err(format!("{label} {repeated}: {} openings", added.len()).into());
                    };
                    assert_eq!(
                        (entry.object_type.as_str(), entry.key.as_str()),
                        (CALL, format!("treasury.disburse/{key}").as_str()),
                        "{label}"
                    );
                    assert_eq!(
                        (
                            entry.version,
                            entry.property.as_str(),
                            entry.purpose.as_str()
                        ),
                        (1, "transition", REASON),
                        "{label}"
                    );
                    assert_eq!(entry.markings, ["treasury.balance"], "{label}");
                    assert_eq!(entry.actor, "auditor@demo", "{label}");
                }
            }
        }
    }
    let first = closed.first().ok_or("no closed answer")?;
    assert!(closed.iter().all(|told| told == first), "{closed:#?}");
    Ok(())
}

fn keys_are_taken_as_given(keys: &[Vec<(&str, bool)>]) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    for (at, letters) in keys.iter().enumerate() {
        let mut key = format!("key-{at}");
        for (letter, _) in letters {
            key = format!("{key}-{letter}");
        }
        let accepted = letters.iter().all(|(_, accepted)| *accepted);
        let before = state(&stored)?;
        for (step, choice) in [("/preflight", Choice::Unsaid), ("", Choice::Closed)] {
            let told = asked(&stored, HOLDER, step, &call(&key, 3, choice))?;
            let wanted = if accepted {
                (200, "")
            } else {
                (400, "action.idempotency_key")
            };
            assert_eq!((told.status, code(&told)), wanted, "{key:?} {step}");
        }
        assert_eq!(state(&stored)? == before, !accepted, "{key:?}");
    }
    Ok(())
}

#[test]
fn a_key_is_answered_alike_in_a_trial_and_when_it_is_saved() {
    norn_testkit::assert_hegel(12, |tc| {
        let letters = gs::vecs(gs::sampled_from(LETTERS.to_vec())).max_size(4);
        let keys = tc.draw(gs::vecs(letters).min_size(1).max_size(4));
        let checked = keys_are_taken_as_given(&keys).map_err(|error| error.to_string());
        assert_eq!(checked, Ok(()), "{keys:?}");
    });
}

#[test]
fn a_closed_result_opens_later_and_a_trial_never_tells_it() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    for (amount, accepted) in AMOUNTS {
        let key = format!("later-{amount}");
        for role in ROLES {
            let trial = asked(
                &stored,
                role,
                "/preflight",
                &call(&key, amount, Choice::Unsaid),
            )?;
            assert_eq!(
                (trial.status, &trial.body),
                (200, &json!({"ok": true})),
                "{role}"
            );
            for choice in [Choice::Closed, Choice::Open] {
                let told = asked(&stored, role, "/preflight", &call(&key, amount, choice))?;
                assert_eq!(told.status, 400, "{role} {choice:?}");
            }
        }
        let closed = asked(&stored, HOLDER, "", &call(&key, amount, Choice::Closed))?;
        assert_eq!(closed.status, 200, "{}", closed.body);
        let before = state(&stored)?;
        assert!(before.1.iter().all(|entry| !entry.key.ends_with(&key)));
        let told = asked(&stored, HOLDER, "", &call(&key, amount, Choice::Open))?;
        truth(&told, accepted, &key);
        let after = state(&stored)?;
        assert_eq!(after.1.len(), before.1.len().saturating_add(1), "{key}");
        let again = asked(&stored, HOLDER, "", &call(&key, amount, Choice::Closed))?;
        assert_eq!(settled(again.body), settled(closed.body), "{key}");
        assert_eq!(state(&stored)?, after, "{key}");
    }
    Ok(())
}

const TABLE: &str = "\"o:treasury.Vault\"";
const BALANCE: &str = "\"p:balance\"";

fn altered(stored: &Path, change: &str) -> Result<(), Failure> {
    let engine = NativeEngine::open_unsynced(stored, StoreOptions::default())?;
    Ok(engine.execute_batch(change)?)
}

fn faulty() -> String {
    ["INSERT", "UPDATE"]
        .map(|step| {
            format!(
                "CREATE TRIGGER fault_{step} BEFORE {step} ON {TABLE} WHEN NEW.{BALANCE}=497 \
                 BEGIN SELECT RAISE(ABORT, 'fault'); END;"
            )
        })
        .concat()
}

#[test]
fn a_lasting_store_refusal_is_kept_as_the_result() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    altered(
        &stored,
        &format!("CREATE UNIQUE INDEX one_balance ON {TABLE} ({BALANCE});"),
    )?;
    let mut closed = Vec::new();
    for (amount, _) in AMOUNTS {
        for role in ROLES {
            let key = format!("{role}-{amount}");
            for _repeated in [false, true] {
                let told = asked(&stored, role, "", &call(&key, amount, Choice::Closed))?;
                assert_eq!(told.status, 200, "{key}: {}", told.body);
                closed.push(settled(told.body));
            }
        }
        let key = format!("opened-{amount}");
        for repeated in [false, true] {
            let before = state(&stored)?.1.len();
            let told = asked(&stored, HOLDER, "", &call(&key, amount, Choice::Open))?;
            let wanted = match (amount, repeated) {
                (3, false) => "action.write.unique_conflict",
                (3, true) => "commit.refused",
                _ => code(&told),
            };
            assert!(told.status >= 400, "{key}: {}", told.body);
            assert_eq!(code(&told), wanted, "{key}: {}", told.body);
            assert_eq!(state(&stored)?.1.len(), before.saturating_add(1), "{key}");
        }
    }
    let first = closed.first().ok_or("no closed answer")?;
    assert!(closed.iter().all(|told| told == first), "{closed:#?}");
    Ok(())
}

#[test]
fn a_store_fault_is_no_result_and_a_repeat_can_succeed() -> Result<(), Failure> {
    for (role, choice) in [
        ("operator", Choice::Closed),
        (HOLDER, Choice::Closed),
        (HOLDER, Choice::Open),
    ] {
        for (amount, accepted) in AMOUNTS {
            let label = format!("{role} {choice:?} {amount}");
            let directory = tempfile::tempdir()?;
            let stored = directory.path().join("vault.sqlite");
            vault(&stored)?;
            altered(&stored, &faulty())?;
            let before = state(&stored)?;
            let body = call("once", amount, choice);
            let told = asked(&stored, role, "", &body)?;
            if accepted {
                assert!(told.status >= 500, "{label}: {}", told.body);
                assert_eq!(
                    code(&told) == "action.save_unconfirmed",
                    choice == Choice::Closed,
                    "{label}: {}",
                    told.body
                );
                assert_eq!(state(&stored)?, before, "{label}");
            }
            altered(
                &stored,
                "DROP TRIGGER fault_INSERT; DROP TRIGGER fault_UPDATE;",
            )?;
            let told = asked(&stored, role, "", &body)?;
            if choice == Choice::Open {
                truth(&told, accepted, &label);
            } else {
                assert_eq!(told.status, 200, "{label}: {}", told.body);
            }
        }
    }
    Ok(())
}

const HISTORY: [(&str, &str); 5] = [
    ("/v1/objects/treasury.Vault", ""),
    ("/v1/objects/treasury.Vault/v1", ""),
    ("/v1/objects/treasury.Vault/v1/lineage", ""),
    ("/v1/activity", ""),
    ("/v1/activity", "&objectType=treasury.Vault&id=v1"),
];

fn shown_later(role: &str, amount: i64) -> Result<Vec<Value>, Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    let actor = LocalActor::new(format!("{role}@demo"), vec![role.to_owned()]);
    let runtime = opened(&stored, &[])?;
    let ask = |method: &str, path: &str, query: &str, body: String| {
        let request = HttpRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            query: format!("orgId=org_demo&environmentId=dev{query}"),
            headers: BTreeMap::new(),
            body,
        };
        let answer = runtime.dispatch(&request, Some(&actor));
        let told: Value = serde_json::from_str(&answer.body)?;
        Ok::<_, Failure>((answer.status, told))
    };
    let reads = LiveReads::default();
    let mut screen = LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor.clone()), &runtime)
        .map_err(|refusal| refusal.message)?;
    let mut found = Vec::new();
    for (step, (path, query)) in HISTORY.iter().enumerate() {
        let path = format!("{path}?orgId=org_demo&environmentId=dev{query}");
        let message = json!({"type": "subscribe", "id": format!("s{step}"), "path": path});
        found.push(received(screen.receive(
            &reads,
            &runtime,
            &message.to_string(),
        )));
    }
    let (status, saved) = ask(
        "POST",
        ACTION,
        "",
        call("later", amount, Choice::Closed).to_string(),
    )?;
    assert_eq!(status, 200, "{role} {amount}: {saved}");
    reads.committed(&runtime, None);
    let heard = received(screen.refresh(&reads, &runtime));
    assert!(
        heard.as_array().is_some_and(|heard| !heard.is_empty()),
        "{role} {amount}: nothing was heard"
    );
    found.extend([settled(saved), heard]);
    for (path, query) in HISTORY {
        let (status, told) = ask("GET", path, query, String::new())?;
        assert_eq!(status, 200, "{role} {path}{query}: {told}");
        found.push(settled(told));
    }
    let snapshot = format!("{ACTION}/snapshot");
    let question = call("later", amount, Choice::Unsaid).to_string();
    let (status, told) = ask("POST", &snapshot, "", question)?;
    assert_eq!(status, 200, "{role}: {told}");
    assert_eq!(told.get("rows"), Some(&json!([])), "{role}: {told}");
    found.push(settled(told));
    assert!(state(&stored)?.1.is_empty(), "{role} {amount}");
    Ok(found)
}

#[test]
fn a_closed_result_reads_the_same_everywhere_later() -> Result<(), Failure> {
    for role in ROLES {
        let [accepted, refused] = AMOUNTS.map(|(amount, _)| shown_later(role, amount));
        assert_eq!(accepted?, refused?, "{role}");
    }
    let listed = shown_later(HOLDER, 3)?;
    let changes = |told: &Value| {
        let versions = told.get("versions")?.as_array()?;
        Some(versions.first()?.get("changedProperties")?.clone())
    };
    assert!(
        listed.iter().any(|told| changes(told) == Some(json!([]))),
        "{listed:#?}"
    );
    Ok(())
}

fn wider() -> String {
    ["_norn_marking_current", "_norn_marking_version"]
        .map(|table| {
            format!(
                "UPDATE \"{table}\" SET \"markings\"='[\"{AUDIT}\",\"{TREASURY}\"]' \
                 WHERE \"object_type\"='{CALL}' AND \"property\"='';"
            )
        })
        .concat()
}

fn closed_calls(stored: &Path) -> Result<Vec<Value>, Failure> {
    let mut closed = Vec::new();
    for role in [HOLDER, BOTH] {
        for (amount, _) in AMOUNTS {
            let body = call(&format!("{role}-{amount}"), amount, Choice::Closed);
            let told = asked(stored, role, "", &body)?;
            assert_eq!(told.status, 200, "{role} {amount}: {}", told.body);
            closed.push(settled(told.body));
        }
    }
    Ok(closed)
}

fn opened_by_both(stored: &Path, key: &str, amount: (i64, bool)) -> Result<(), Failure> {
    let before = state(stored)?.1.len();
    let told = asked(stored, BOTH, "", &call(key, amount.0, Choice::Open))?;
    truth(&told, amount.1, key);
    let after = state(stored)?.1;
    let Some([entry]) = after.get(before..) else {
        return Err(format!("{key}: {} openings", after.len().saturating_sub(before)).into());
    };
    assert_eq!(entry.markings, [AUDIT, TREASURY], "{key}");
    assert_eq!(entry.actor, "controller@demo", "{key}");
    Ok(())
}

#[test]
fn a_result_with_two_markings_opens_for_a_holder_of_both() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    closed_calls(&stored)?;
    for role in [HOLDER, BOTH] {
        for (amount, _) in AMOUNTS {
            let key = format!("treasury.disburse/{role}-{amount}");
            let store = kept(&stored)?;
            let marks = store
                .read()
                .fact_occurrence_markings(MAIN_WORLD, CALL, &key, Some(1))?
                .ok_or("the call is not saved")?;
            assert!(marks.contains(TREASURY), "{key}");
        }
    }
    altered(&stored, &wider())?;
    for amount in AMOUNTS {
        let body = call(&format!("{HOLDER}-{}", amount.0), amount.0, Choice::Open);
        let told = asked(&stored, HOLDER, "", &body)?;
        assert_eq!(told.status, 503, "{}", told.body);
        assert_eq!(code(&told), "action.outcome_unopened");
        opened_by_both(&stored, &format!("{BOTH}-{}", amount.0), amount)?;
    }
    Ok(())
}

#[test]
fn a_result_from_before_another_marking_stays_closed() -> Result<(), Failure> {
    let mut later = marked()?;
    let both = json!([AUDIT, TREASURY]);
    let form = format!("{RULES}/object/properties/balance");
    let vault_type = part(&mut later, VAULT)?;
    for place in ["/payload/objectType/properties/1", form.as_str()] {
        put(vault_type, place, "markings", both.clone())?;
    }
    let action = part(&mut later, "treasury.disburse.action")?;
    put(
        action,
        &format!("{RULES}/action"),
        "confidentialOutcome",
        both,
    )?;
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    let closed = closed_calls(&stored)?;
    drop(opened(&stored, &later)?);
    let before = state(&stored)?;
    for (role, refused) in [
        (HOLDER, (403, "action.outcome_withheld")),
        (BOTH, (503, "action.outcome_unopened")),
    ] {
        let mut answers = Vec::new();
        for (amount, _) in AMOUNTS {
            let body = call(&format!("{role}-{amount}"), amount, Choice::Open);
            let told = asked(&stored, role, "", &body)?;
            assert_eq!((told.status, code(&told)), refused, "{role} {amount}");
            answers.push(settled(told.body));
        }
        assert!(answers.iter().all(|told| Some(told) == answers.first()));
    }
    let again = closed_calls(&stored)?;
    let first = closed.first().ok_or("no closed answer")?;
    assert!(closed.iter().chain(&again).all(|told| told == first));
    assert_eq!(state(&stored)?, before);
    for amount in AMOUNTS {
        opened_by_both(&stored, &format!("new-{}", amount.0), amount)?;
    }
    Ok(())
}

#[test]
fn a_result_that_cannot_be_opened_is_answered_alike() -> Result<(), Failure> {
    let wider = wider();
    let unwritten = "CREATE TRIGGER unwritten BEFORE INSERT ON \"_norn_ledger\" \
                     BEGIN SELECT RAISE(ABORT, 'fault'); END;";
    let mut answers = Vec::new();
    let mut closed = Vec::new();
    for change in [wider.as_str(), unwritten] {
        for (amount, _) in AMOUNTS {
            let directory = tempfile::tempdir()?;
            let stored = directory.path().join("vault.sqlite");
            vault(&stored)?;
            let first = asked(&stored, HOLDER, "", &call("once", amount, Choice::Closed))?;
            assert_eq!(first.status, 200, "{amount}: {}", first.body);
            altered(&stored, change)?;
            let before = state(&stored)?;
            for _repeated in [false, true] {
                let told = asked(&stored, HOLDER, "", &call("once", amount, Choice::Open))?;
                assert_eq!(told.status, 503, "{amount}: {}", told.body);
                assert_eq!(code(&told), "action.outcome_unopened", "{amount}");
                answers.push(settled(told.body));
            }
            let told = asked(&stored, HOLDER, "", &call("once", amount, Choice::Closed))?;
            assert_eq!(told.status, 200, "{amount}: {}", told.body);
            closed.extend([settled(first.body), settled(told.body)]);
            assert_eq!(state(&stored)?, before, "{amount}");
        }
    }
    for alike in [answers, closed] {
        let first = alike.first().ok_or("no answer")?;
        assert!(alike.iter().all(|told| told == first), "{alike:#?}");
    }
    Ok(())
}

pub(crate) fn strip_outcome(mut documents: Vec<Value>) -> Result<Vec<Value>, Failure> {
    let document = part(&mut documents, "treasury.disburse.action")?;
    let action = format!("{RULES}/action");
    let filled = json!({
        "lets": [{
            "id": 0, "ty": {"kind": "int", "lo": 1, "hi": 1000},
            "op": {"kind": "param", "param": 0}
        }],
        "result": 0
    });
    let program = format!("{action}/writes/0/rule/program");
    put(document, &program, "body", filled)?;
    for (at, key) in [
        (action.as_str(), "preconditions"),
        (action.as_str(), "refusals"),
        (RULES, "refusals"),
    ] {
        put(document, at, key, json!([]))?;
    }
    document
        .pointer_mut(&action)
        .and_then(Value::as_object_mut)
        .ok_or("no action")?
        .remove("confidentialOutcome");
    Ok(documents)
}

fn without_outcome() -> Result<Vec<Value>, Failure> {
    strip_outcome(marked()?)
}

#[test]
fn a_closed_result_stays_closed_when_the_action_changes() -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("vault.sqlite");
    vault(&stored)?;
    let mut closed = Vec::new();
    for role in ROLES {
        for (amount, _) in AMOUNTS {
            let body = call(&format!("{role}-{amount}"), amount, Choice::Closed);
            let told = asked(&stored, role, "", &body)?;
            assert_eq!(told.status, 200, "{role} {amount}: {}", told.body);
            closed.push(settled(told.body));
        }
    }
    drop(opened(&stored, &without_outcome()?)?);
    let before = state(&stored)?;
    let mut snapshots = Vec::new();
    for role in ROLES {
        for (amount, _) in AMOUNTS {
            let body = call(&format!("{role}-{amount}"), amount, Choice::Unsaid);
            let told = asked(&stored, role, "", &body)?;
            assert_eq!(told.status, 200, "{role} {amount}: {}", told.body);
            closed.push(settled(told.body));
            let told = asked(&stored, role, "/snapshot", &body)?;
            assert_eq!(told.status, 200, "{role} {amount}: {}", told.body);
            assert_eq!(told.body.get("rows"), Some(&json!([])), "{role} {amount}");
            snapshots.push((role, settled(told.body)));
        }
    }
    let first = closed.first().ok_or("no closed answer")?;
    assert!(closed.iter().all(|told| told == first), "{closed:#?}");
    for pair in snapshots.chunks(AMOUNTS.len()) {
        assert!(pair.iter().all(|told| Some(told) == pair.first()));
    }
    assert_eq!(state(&stored)?, before);
    let told = asked(&stored, HOLDER, "", &call("new", 7, Choice::Unsaid))?;
    truth(&told, true, "new");
    Ok(())
}

const VAULT: &str = "treasury.Vault.entity";
const RULES: &str = "/payload/extensions/norn.v2~11.0.0";

fn is(document: &Value, id: &str) -> bool {
    document.get("artifactId").and_then(Value::as_str) == Some(id)
}

fn put(document: &mut Value, at: &str, key: &str, value: Value) -> Result<(), Failure> {
    document
        .pointer_mut(at)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("no {at}"))?
        .insert(key.to_owned(), value);
    Ok(())
}

fn part<'a>(documents: &'a mut [Value], id: &str) -> Result<&'a mut Value, Failure> {
    documents
        .iter_mut()
        .find(|document| is(document, id))
        .ok_or_else(|| format!("no {id}").into())
}

fn inherited(documents: &mut Vec<Value>, clash: &Value) -> Result<(), Failure> {
    let form = "/payload/objectType";
    let object = format!("{RULES}/object");
    let mut parent = part(documents, VAULT)?.clone();
    let text = json!({"label": {"type": {"kind": "text", "maxBytes": 32}}});
    for (at, key, value) in [
        ("", "artifactId", json!("treasury.Box.entity")),
        ("", "name", json!("Box")),
        (form, "name", json!("treasury.Box")),
        (
            form,
            "properties",
            json!([{"id": "label", "type": {"kind": "text"}}]),
        ),
        (&object, "name", json!("treasury.Box")),
        (&object, "properties", text),
        (RULES, "noOverlap", json!([clash])),
    ] {
        put(&mut parent, at, key, value)?;
    }
    let vault = part(documents, VAULT)?;
    put(vault, form, "extends", json!("treasury.Box"))?;
    put(vault, &object, "extends", json!("treasury.Box"))?;
    vault
        .pointer_mut(&format!("{form}/properties"))
        .and_then(Value::as_array_mut)
        .ok_or("no properties")?
        .retain(|property| property.get("id").and_then(Value::as_str) != Some("label"));
    vault
        .pointer_mut(&format!("{object}/properties"))
        .and_then(Value::as_object_mut)
        .ok_or("no properties")?
        .remove("label");
    documents.push(parent);
    Ok(())
}

fn named(documents: &[Value]) -> Result<bool, Failure> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    let found = norn_checker::v2_ext::check(&artifacts, &[]);
    Ok(found.iter().any(|finding| {
        finding.code.as_str() == IFC_FLOW && finding.message.contains("reads other records")
    }))
}

pub(crate) const COMPARED: [&str; 3] = ["own type", "parent type", "action"];

pub(crate) fn comparing(place: &str) -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    let clash = json!({"id": "no_clash", "start": "label", "end": "label"});
    match place {
        "own type" => {
            let vault = part(&mut documents, VAULT)?;
            put(vault, RULES, "noOverlap", json!([clash]))?;
        }
        "parent type" => inherited(&mut documents, &clash)?,
        "action" => {
            let action = part(&mut documents, "treasury.disburse.action")?;
            let unique = json!([{"binding": "vault", "fields": ["label"]}]);
            put(action, RULES, "unique", unique)?;
        }
        other => return Err(format!("no rule on {other}").into()),
    }
    Ok(documents)
}

#[test]
fn a_rule_that_reads_other_records_is_not_installed() -> Result<(), Failure> {
    let plain: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json"))?;
    assert!(!named(&plain)?);
    for place in COMPARED {
        let documents = comparing(place)?;
        assert!(named(&documents)?, "{place}");
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("vault.sqlite");
        vaults(&stored, &plain)?;
        let before = state(&stored)?;
        let refused = opened(&stored, &documents)
            .err()
            .ok_or_else(|| format!("{place} was installed"))?
            .to_string();
        assert!(
            refused.contains("reads other records"),
            "{place}: {refused}"
        );
        assert_eq!(state(&stored)?, before, "{place}");
    }
    Ok(())
}
