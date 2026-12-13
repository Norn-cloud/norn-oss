//! APPROVAL-1 through the DO fetch dispatch: while an `approval` definition
//! gates an action, a call that would commit parks as one open decision
//! (202), a call that would be refused is refused as it would be ungated and
//! parks nothing, the requester never decides their own call, and an
//! approved call commits on the requester's own retry, under the
//! requester's current authority: the decider's request never runs it
//! (APPROVAL-RECOVERY-1). A flow step's call parks exactly like a direct
//! one, and so does an MCP tool call (APPROVAL-MCP-PARKS).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "dispatch correspondence"
)]

use super::step_cell;
use super::step_cell::call_melt as convert;
use super::step_cell::{
    APPROVER, Cell, MELT_ACTION, NOW, OPERATOR, SCOPE, call, call_with, cell, melt_body,
    not_executed,
};
use norn_cell::engine::SqlEngine;
use serde_json::{Value, json};

pub(super) const APPROVAL_ID: &str = "ops.melt_approval";

/// Install the approval gating the melt action, deciders `admin`, signed by
/// the operator.
pub(super) fn gate<E: SqlEngine>(cell: &Cell<E>, expires_in_ms: Option<u64>) {
    gate_asking(cell, expires_in_ms, "Convert this melt?", None, &["admin"]);
}

/// [`gate`], asking `question` of `deciders`, replacing revision `replaces`
/// when given: installing it again with another question or other deciders
/// is a new definitions version.
pub(super) fn gate_asking<E: SqlEngine>(
    cell: &Cell<E>,
    expires_in_ms: Option<u64>,
    question: &str,
    replaces: Option<u64>,
    deciders: &[&str],
) {
    let mut payload = json!({
        "action": MELT_ACTION,
        "decider": { "roles": deciders },
        "question": question,
        "risk": "high",
    });
    if let Some(ms) = expires_in_ms {
        payload["expiresInMs"] = json!(ms);
    }
    let body = json!({ "kind": "approval", "id": APPROVAL_ID, "payload": payload });
    step_cell::admit_and_install(cell, body, replaces);
}

pub(super) fn assert_status((status, body): (u16, Value), expected: u16) -> Value {
    assert_eq!(status, expected, "{body}");
    body
}

fn decision_id(response: &Value) -> String {
    response["decision"]["id"].as_str().unwrap().to_owned()
}

pub(super) fn assert_parked(response: (u16, Value)) -> String {
    decision_id(&assert_status(response, 202))
}

pub(super) fn assert_approval_waiting(response: (u16, Value)) -> Value {
    let decided = assert_status(response, 200);
    assert_eq!(decided["call"], not_executed(), "{decided}");
    decided
}

fn melt7(key: &str) -> String {
    melt_body("melt-7", "12", "10", key)
}

pub(super) fn pending<E: SqlEngine>(cell: &Cell<E>, auth: Option<&str>) -> Value {
    let query = format!("{SCOPE}&state=pending");
    assert_status(
        call_with(cell, "GET", "/v1/decisions", &query, auth, ""),
        200,
    )
}

fn decide<E: SqlEngine>(
    cell: &Cell<E>,
    auth: Option<&str>,
    id: &str,
    choice: &str,
) -> (u16, Value) {
    crate::step_cell::decide_melt(cell, auth, id, choice, &format!("{choice}-1"))
}

fn melt_status(cell: &Cell) -> u16 {
    crate::step_cell::read_melt(cell, OPERATOR).0
}

/// The caller's own approval-gated calls (`GET /v1/decisions:requested`),
/// or with `id` that one decision.
fn requested<E: SqlEngine>(cell: &Cell<E>, auth: Option<&str>, id: Option<&str>) -> Value {
    let query = match id {
        Some(id) => format!("{SCOPE}&id={id}"),
        None => SCOPE.to_owned(),
    };
    assert_status(
        call_with(cell, "GET", "/v1/decisions:requested", &query, auth, ""),
        200,
    )
}

/// The active definitions version.
fn definitions_version(cell: &Cell) -> u64 {
    let catalog = assert_status(
        call_with(cell, "GET", "/v1/definitions", SCOPE, OPERATOR, ""),
        200,
    );
    catalog["version"].as_u64().unwrap()
}

/// [`revise`], installed at logical time `at`.
fn revise_at(cell: &Cell, set: &str, at: u64) {
    let version = cell.host.active_definitions_version().unwrap();
    let (model, input) = step_cell::action_cell::melt_install(
        set,
        norn_api::action_admission::prepare_action_model,
        at,
    );
    cell.host
        .install_definitions(model, input, version)
        .expect("the next revision installs");
    assert_ne!(cell.host.active_definitions_version().unwrap(), version);
}

pub(super) fn assert_dispatched<E: SqlEngine>(
    cell: &Cell<E>,
    id: &str,
    key: &str,
    now: u64,
    role_table: Option<&'static str>,
    before: impl Fn(),
) -> norn_api::decisions::DecidedCall {
    use norn_api::decisions::{DecideCall, DecideRequest, decide};
    use norn_cell_do::{
        policy::{Caller, collection_access},
        principal::FIXTURE_ROLES,
    };
    let caller = |subject: &str, roles: Vec<String>, role_table| Caller {
        subject_id: subject.to_owned(),
        roles,
        actor_kind: "user",
        role_table,
        accountable_person: Some(subject.to_owned()),
        attributes: std::collections::BTreeMap::new(),
    };
    let approver = "approver@steps";
    cell.caller
        .record(Some(caller(approver, vec!["admin".into()], FIXTURE_ROLES)));
    let scope = norn_api::scope::ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    };
    let body = DecideRequest {
        choice: "approve".into(),
        note: None,
        idempotency_key: key.into(),
    };
    let result = decide(
        &cell.host,
        &DecideCall {
            scope: &scope,
            actor: Some(approver),
            id,
            body: &body,
            now: norn_kernel::LogicalTime::from_millis(now),
        },
        &|capability, kind| collection_access(cell.host.scope(), approver, capability, kind),
        &cell.handles,
        &|requester, dispatch| {
            before();
            let table = role_table
                .unwrap_or_else(|| Box::leak(requester.role_table.clone().into_boxed_str()));
            cell.caller.record(Some(caller(
                &requester.subject,
                requester.roles.clone(),
                table,
            )));
            Some(dispatch())
        },
    )
    .unwrap();
    cell.caller.record(None);
    result.call.expect("the approved call was dispatched")
}

/// APPROVAL-REVISION-1, the race: a revision installed after the approval is
/// recorded and before its call is dispatched (natively, between the two)
/// is caught by the dispatch's own fence, inside its definitions epoch and
/// before anything parks or writes: the call is refused, nothing commits,
/// and no new approval parks.
#[test]
fn a_revision_racing_the_approved_dispatch_is_fenced() {
    crate::hosted::assert_hegel(6, |case| {
        let races = case.draw(norn_testkit::hegel::generators::booleans());
        let delay = case.draw(norn_testkit::hegel::generators::integers::<u64>().max_value(1_000));
        let cell = cell();
        gate(&cell, None);
        let parked = assert_status(convert(&cell, OPERATOR, &melt7("race")), 202);
        let id = decision_id(&parked);
        let revised = std::cell::Cell::new(false);
        let dispatched = assert_dispatched(&cell, &id, "race-1", NOW * 1000 + 2, None, || {
            if races {
                revise_at(
                    &cell,
                    step_cell::action_cell::OMITS_LOSS,
                    NOW * 1000 + 10 + delay,
                );
                revised.set(true);
            }
        });
        assert_eq!(revised.get(), races);
        let fenced = races.then_some("approval.definition_changed");
        assert_eq!(
            (dispatched.committed, dispatched.code.as_deref()),
            (!races, fenced),
            "races={races} delay={delay}"
        );
        assert_eq!(melt_status(&cell), if races { 404 } else { 200 });
        assert_eq!(pending(&cell, APPROVER)["total"], json!(0));
    });
}

/// The native engine, counting the statements a request runs and those
/// that load a parked call's payload (an outbox row's `command`) or a
/// receipt.
struct Counted {
    inner: norn_cell::engine::NativeEngine,
    counts: std::rc::Rc<std::cell::Cell<(u64, u64)>>,
}

impl Counted {
    fn tick(&self, sql: &str) {
        let (all, payloads) = self.counts.get();
        let select = sql.split_once(" FROM ").map_or("", |(select, _)| select);
        let payload = (sql.contains(r#"FROM "_norn_outbox""#) && select.contains(r#""command""#))
            || sql.contains(r#"FROM "_norn_receipt""#);
        self.counts.set((
            all.saturating_add(1),
            payloads.saturating_add(u64::from(payload)),
        ));
    }
}

impl SqlEngine for Counted {
    fn execute(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<(), norn_cell::CellError> {
        self.tick(sql);
        self.inner.execute(sql, params)
    }
    fn query(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<Vec<Vec<norn_cell::engine::SqlValue>>, norn_cell::CellError> {
        self.tick(sql);
        self.inner.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), norn_cell::CellError> {
        self.tick(sql);
        self.inner.execute_batch(sql)
    }
    fn transaction<T, X: From<norn_cell::CellError>>(
        &self,
        f: impl FnOnce() -> Result<T, X>,
    ) -> Result<T, X> {
        self.inner.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }
    norn_cell::forward_sql_read_isolation!(inner);
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, norn_cell::CellError> {
        self.inner.read_cache_revision()
    }
    fn admitted(&self) -> Result<(), norn_cell::CellError> {
        self.inner.admitted()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, norn_cell::CellError>,
    ) -> Result<T, norn_cell::CellError> {
        self.inner.definition_writes(f)
    }
}

/// The run's starter retries its start: the exact retry drives the run, and
/// runs a step's approved call under the starter's own authority.
fn restart(cell: &Cell, run: &str) -> Value {
    assert_status(crate::step_cell::start_melt(cell, OPERATOR, run), 200)
}
