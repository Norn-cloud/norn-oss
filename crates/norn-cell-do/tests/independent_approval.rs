use std::error::Error;
use std::path::Path;
use std::sync::Arc;

use super::step_cell::{
    APPROVER, Cell, MELT_ACTION, OPERATOR, REVOKED, call, cell, cell_on, melt_body,
};
use norn_api::scope::ScopeQuery;
use norn_cell::StoreOptions;
use norn_cell::engine::SqlEngine;
use norn_cell_do::policy::Caller;
use norn_cell_do::principal::{FIXTURE_ROLES, FixturePrincipals};
use norn_testkit::hegel::generators::{booleans, integers};
use serde_json::{Value, json};

type Checked = Result<(), Box<dyn Error>>;

const AT: u64 = 1_800_000_000_000;

/// Install the approval gating the melt action, deciders `admin`.
fn gate<E: SqlEngine>(cell: &Cell<E>) -> Checked {
    let payload = json!({ "action": MELT_ACTION, "decider": { "roles": ["admin"] },
        "question": "Convert this melt?", "risk": "high" });
    let body = json!({ "kind": "approval", "id": "ops.melt_approval", "payload": &payload });
    let (status, admitted) = call(
        cell,
        "POST",
        "/v1/definitions:admit",
        OPERATOR,
        &body.to_string(),
    );
    assert_eq!(status, 200, "{admitted}");
    let restatement = admitted
        .get("restatementSha256")
        .cloned()
        .ok_or("no restatement")?;
    let signed = json!({ "kind": "approval", "id": "ops.melt_approval", "payload": payload,
        "signoff": { "restatementSha256": restatement } });
    let (status, installed) = call(
        cell,
        "POST",
        "/v1/definitions:install",
        OPERATOR,
        &signed.to_string(),
    );
    assert_eq!(status, 200, "{installed}");
    Ok(())
}

/// The operator's melt call under `key`.
fn melt<E: SqlEngine>(cell: &Cell<E>, key: &str) -> (u16, Value) {
    let body = melt_body("melt-7", "12", "10", key);
    crate::step_cell::call_melt(cell, OPERATOR, &body)
}

fn decision_id(parked: &Value) -> Result<String, Box<dyn Error>> {
    let id = parked.pointer("/decision/id").and_then(Value::as_str);
    Ok(id.ok_or("no pending decision")?.to_owned())
}

/// The approver approves `id`.
fn approve<E: SqlEngine>(cell: &Cell<E>, id: &str) {
    let body = json!({ "choice": "approve", "idempotencyKey": "approve-1" }).to_string();
    let (status, decided) = call(
        cell,
        "POST",
        &format!("/v1/decisions/{id}:decide"),
        APPROVER,
        &body,
    );
    assert_eq!(status, 200, "{decided}");
}

fn melt_written<E: SqlEngine>(cell: &Cell<E>) -> bool {
    call(
        cell,
        "GET",
        "/v1/objects/constitution.Melt/melt-7",
        APPROVER,
        "",
    )
    .0 == 200
}

fn approved_on(path: &Path) -> Result<String, Box<dyn Error>> {
    let cell = cell_on(crate::storage::open(path, StoreOptions::default())?, true);
    gate(&cell)?;
    let (status, parked) = melt(&cell, "operator-1");
    assert_eq!(status, 202, "{parked}");
    let id = decision_id(&parked)?;
    approve(&cell, &id);
    Ok(id)
}

/// Rewrite the parked call's command on `path` with the SQL expression `set`.
fn rewrite_parked(path: &Path, set: &str) -> Checked {
    crate::storage::open(path, StoreOptions::default())?.execute_batch(&format!(
        r#"UPDATE "_norn_outbox" SET "command"={set} WHERE json_extract("command",'$.payload.approval') IS NOT NULL"#
    ))?;
    Ok(())
}

/// A caller for `subject` acting for `person`, as a verified token names it.
fn caller(subject: &str, kind: &'static str, person: Option<&str>) -> Caller {
    Caller {
        subject_id: subject.to_owned(),
        roles: vec!["admin".to_owned()],
        actor_kind: kind,
        role_table: FIXTURE_ROLES,
        accountable_person: person.map(str::to_owned),
        attributes: std::collections::BTreeMap::new(),
    }
}

fn scope() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}

fn granted_commit(tampered: bool, retries: usize) -> Checked {
    let directory = crate::storage::directory()?;
    let path = directory.path().join("cell.sqlite");
    approved_on(&path)?;
    if tampered {
        let other = format!("'sha256:{}'", "0".repeat(64));
        rewrite_parked(
            &path,
            &format!(r#"json_set("command",'$.payload.approval.intentDigest',{other})"#),
        )?;
    }
    let cell = cell_on(crate::storage::open(&path, StoreOptions::default())?, false);
    let refused = json!("action.approved_intent_changed");
    let model = if tampered {
        (409, Some(&refused))
    } else {
        (200, None)
    };
    for _ in 0..retries {
        let (status, answer) = melt(&cell, "operator-1");
        assert_eq!((status, answer.get("code")), model, "{answer}");
    }
    assert_eq!(melt_written(&cell), !tampered);
    if tampered {
        assert_eq!(melt(&cell, "operator-2").0, 202);
    }
    Ok(())
}

fn revoked_commit(revoked: bool) -> Checked {
    let directory = crate::storage::directory()?;
    let path = directory.path().join("cell.sqlite");
    approved_on(&path)?;
    let mut cell = cell_on(crate::storage::open(&path, StoreOptions::default())?, false);
    if revoked {
        cell.principals = FixturePrincipals::new(REVOKED, Arc::clone(&cell.caller));
    }
    assert_eq!(melt(&cell, "operator-1").0, if revoked { 403 } else { 200 });
    assert_eq!(melt_written(&cell), !revoked);
    Ok(())
}

#[test]
fn an_approval_runs_only_the_commit_it_was_granted_for() {
    crate::storage::assert_hegel(6, |case| {
        let tampered = case.draw(booleans());
        let retries = case.draw(integers::<usize>().min_value(1).max_value(3));
        let checked = granted_commit(tampered, retries);
        assert!(checked.is_ok(), "tampered={tampered}: {checked:?}");
    });
}

#[test]
fn a_requester_revoked_after_the_approval_commits_nothing() {
    crate::storage::assert_hegel(4, |case| {
        let revoked = case.draw(booleans());
        let checked = revoked_commit(revoked);
        assert!(checked.is_ok(), "revoked={revoked}: {checked:?}");
    });
}
