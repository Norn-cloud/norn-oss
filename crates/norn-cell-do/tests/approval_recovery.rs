//! APPROVAL-RECOVERY-1 (PARKED-CRASH for hosted approvals): the host
//! dies after an approval is recorded but before the approved call commits,
//! or after the call commits but before its run takes the outcome. Nothing
//! runs a call without the requester's own request: the call stays visibly
//! approved and not executed until the requester's retry runs it, exactly
//! once, under the requester's current authority, and a run takes a
//! recorded outcome from the wake or the drive without the action being
//! called again. A refusal is recorded on the ledger, with its category, and
//! stays final, also on a restored cell and after an in-place upgrade.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "dispatch correspondence"
)]

use std::path::{Path, PathBuf};

use super::approvals::{
    APPROVAL_ID, assert_approval_waiting, assert_dispatched, assert_parked, assert_status, gate,
    gate_asking, pending,
};
use super::step_cell::{
    APPROVER, Cell, DERIVES_LOSS, MELT_ACTION, NAMES, NOW, OPERATOR, REVOKED, SCOPE, call,
    call_with, cell_on, melt_body, melt_store_on, not_executed,
};
use norn_api::timers::{DueWork, next_due, run_due};
use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine,
};
use norn_cell::export::Exporter;
use norn_cell::{CellStore, MAIN_WORLD, StoreOptions};
use norn_cell_do::principal::FixturePrincipals;
use norn_kernel::LogicalTime;
use norn_testkit::hegel;
use serde_json::{Value, json};

fn file(path: &Path) -> NativeEngine {
    NativeEngine::open(path, StoreOptions::default()).unwrap()
}

/// The melt cell's store on `path`, opened alone.
fn store(path: &Path) -> CellStore<NativeEngine> {
    melt_store_on(
        file(path),
        DERIVES_LOSS,
        norn_api::action_admission::prepare_action_model,
    )
}

/// The melt object as the operator reads it: its status and document.
fn melt<E: SqlEngine>(cell: &Cell<E>) -> (u16, Value) {
    crate::step_cell::read_melt(cell, OPERATOR)
}

/// The operator's melt call with key `key` and fine input `input`.
fn melt_call<E: SqlEngine>(cell: &Cell<E>, input: &str, key: &str) -> (u16, Value) {
    call(
        cell,
        "POST",
        &format!("/v1/actions/{MELT_ACTION}"),
        OPERATOR,
        &melt_body("melt-7", input, "10", key),
    )
}

/// The requester calls again with the same key and input: what the cell
/// answers.
fn retry<E: SqlEngine>(cell: &Cell<E>) -> (u16, Value) {
    melt_call(cell, "12", "operator-1")
}

/// A gated cell on `path` with the operator's melt call parked; its
/// decision id.
fn parked(path: &Path) -> String {
    let cell = cell_on(file(path), true);
    gate(&cell, None);
    assert_parked(retry(&cell))
}

fn decide_with<E: SqlEngine>(cell: &Cell<E>, id: &str, key: &str) -> (u16, Value) {
    crate::step_cell::decide_melt(cell, APPROVER, id, "approve", key)
}

/// The approver approves `id` (or replays that approval).
fn approve<E: SqlEngine>(cell: &Cell<E>, id: &str) -> (u16, Value) {
    decide_with(cell, id, "approve-1")
}

/// Where the approved call of `id` stands, read only: the approver's decide
/// with another key answers `decision.resolved` with it, and runs nothing.
fn standing<E: SqlEngine>(cell: &Cell<E>, id: &str) -> Value {
    let resolved = assert_status(decide_with(cell, id, "look-again"), 409);
    assert_eq!(resolved["code"], json!("decision.resolved"), "{resolved}");
    resolved["resolution"]["call"].clone()
}

/// How many commits the cell on `path` holds, read from the file.
fn commit_count(path: &Path) -> usize {
    file(path)
        .query(r#"SELECT 1 FROM "_norn_receipt""#, &[])
        .unwrap()
        .len()
}

type Faulty = FaultEngine<NativeEngine>;

/// What `act` on the cell crashed at transaction `at` left on disk: whether
/// the approval of `id` is recorded, and whether the melt committed; `None`
/// once `at` lies past `act`'s last transaction.
fn crash_at(
    path: &Path,
    id: &str,
    at: u32,
    act: &dyn Fn(&Cell<Faulty>, &str),
) -> Option<(bool, bool)> {
    let faults = FaultSwitch::default();
    let cell = cell_on(FaultEngine::new(file(path), faults.clone()), false);
    faults.arm(EngineFault {
        kind: EngineFaultKind::Crash,
        transaction: at,
        at_statement: 0,
    });
    act(&cell, id);
    if !faults.disarm() {
        return None;
    }
    drop(cell);
    let reopened = cell_on(file(path), false);
    Some((resolved(path, id), melt(&reopened).0 == 200))
}

/// Whether the cell on `path` recorded the resolution of `id`.
fn resolved(path: &Path, id: &str) -> bool {
    !file(path)
        .query(
            r#"SELECT 1 FROM "_norn_decision" WHERE "world"=?1 AND "decision_id"=?2"#,
            &[MAIN_WORLD.into(), id.into()],
        )
        .unwrap()
        .is_empty()
}

/// Every crash point of `act` whose aftermath is `want` (approval recorded,
/// melt committed), each on a fresh copy of the cell `park` leaves: the
/// cell and the decision.
fn crashes_leaving(
    directory: &Path,
    want: (bool, bool),
    park: fn(&Path) -> String,
    act: &dyn Fn(&Cell<Faulty>, &str),
) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    for at in 0..64 {
        let path = directory.join(format!("cell-{at}.sqlite"));
        let id = park(&path);
        match crash_at(&path, &id, at, act) {
            Some(left) if left == want => found.push((path, id)),
            Some(_) => {}
            None => break,
        }
    }
    assert_ne!(found, [], "no crash point leaves {want:?}");
    found
}

fn wake<E: SqlEngine>(cell: &Cell<E>, at: u64) -> DueWork {
    run_due(&cell.host, LogicalTime::from_millis(at)).unwrap()
}

fn committed() -> Value {
    json!({ "committed": true, "state": "committed" })
}

/// A gated cell on `path` with the operator's melt call parked and
/// approved: the approval is recorded, and nothing ran. The decision id.
fn approved(path: &Path) -> String {
    let id = parked(path);
    let cell = cell_on(file(path), false);
    assert_approval_waiting(approve(&cell, &id));
    id
}

#[derive(Clone, Copy, Debug)]
enum RecoveryMove {
    Reopen,
    Wake,
    Approver,
    Requester,
}

#[test]
fn reopened_approval_requires_the_requester_and_commits_once() {
    crate::hosted::assert_hegel(8, |tc| {
        use RecoveryMove::{Approver, Reopen, Requester, Wake};
        use hegel::generators::{sampled_from, vecs};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cell.sqlite");
        let id = approved(&path);
        let mut cell = cell_on(file(&path), false);
        let mut expected_commits = commit_count(&path);
        let mut executed = false;
        let generated =
            tc.draw(vecs(sampled_from(vec![Reopen, Wake, Approver, Requester])).max_size(8));
        let steps = [Reopen, Wake, Approver]
            .into_iter()
            .chain(generated)
            .chain([Requester, Reopen, Approver, Requester]);
        for step in steps {
            match step {
                Reopen => {
                    drop(cell);
                    cell = cell_on(file(&path), false);
                }
                Wake => {
                    assert_eq!(next_due(&cell.host).unwrap(), None);
                    assert_eq!(wake(&cell, NOW * 1000 + 1), DueWork::default());
                }
                Approver => {
                    let replayed = assert_status(approve(&cell, &id), 200);
                    assert_eq!(replayed["outcome"], "replayed");
                    assert_eq!(
                        replayed["call"],
                        if executed {
                            committed()
                        } else {
                            not_executed()
                        }
                    );
                }
                Requester => {
                    let receipt = assert_status(retry(&cell), 200);
                    assert_eq!(
                        receipt["outcome"],
                        if executed { "replayed" } else { "committed" }
                    );
                    if !executed {
                        let recorded = commit_count(&path);
                        assert!(recorded > expected_commits, "{receipt}");
                        expected_commits = recorded;
                        executed = true;
                    }
                }
            }
            assert_eq!(melt(&cell).0, if executed { 200 } else { 404 }, "{step:?}");
            assert_eq!(
                standing(&cell, &id),
                if executed {
                    committed()
                } else {
                    not_executed()
                },
                "{step:?}"
            );
            assert_eq!(commit_count(&path), expected_commits, "{step:?}");
        }
    });
}

/// The requester's melt reads, as a holder of a grant.
fn melt_as_approver<E: SqlEngine>(cell: &Cell<E>) -> u16 {
    crate::step_cell::read_melt(cell, APPROVER).0
}

/// APPROVAL-RECOVERY-REVOKED: the requester's roles are revoked after
/// the call parked. Neither the approval nor its replay runs the call with
/// the roles recorded when it parked, and the requester's own retry is
/// decided under its current authority: denied, and not recorded, so the
/// call stays approved and not executed.
#[test]
fn a_requester_revoked_after_parking_never_gets_the_call_run() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = parked(&path);
    let mut cell = cell_on(file(&path), false);
    cell.principals = FixturePrincipals::new(REVOKED, std::sync::Arc::clone(&cell.caller));
    assert_approval_waiting(approve(&cell, &id));
    assert_approval_waiting(approve(&cell, &id));
    assert_eq!(melt_as_approver(&cell), 404, "nothing ran on the old roles");
    assert_status(retry(&cell), 403);
    assert_eq!(melt_as_approver(&cell), 404);
    assert_eq!(standing(&cell, &id), not_executed());
}

/// Export every commit of the cell on `path` and restore it to `target`.
fn restore(path: &Path, target: &Path, directory: &Path) {
    let source = store(path);
    let model = source.model().clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        let export = directory.join(format!(
            "export-{}",
            target.file_stem().unwrap().to_string_lossy()
        ));
        let mut exporter = Exporter::local(&export).unwrap();
        for seq in 1..=source.export_commit_count().unwrap() {
            exporter
                .append(&source.export_record(seq).unwrap().unwrap())
                .await
                .unwrap();
        }
        let manifest = exporter.verify().await.unwrap();
        CellStore::restore_from(
            &mut exporter,
            target,
            model,
            "org_demo/dev",
            &manifest.bindings,
            StoreOptions::default(),
        )
        .await
        .unwrap();
    });
}

/// A rival call can commit under the same key or make the original action
/// inapplicable under a different key. The original approval stays refused.
#[test]
fn a_rivals_commit_cannot_be_attributed_to_the_original_approval() {
    let directory = tempfile::tempdir().unwrap();
    for rival_key in ["operator-1", "operator-other"] {
        let path = directory.path().join(format!("{rival_key}.sqlite"));
        let id = approved(&path);
        let cell = cell_on(file(&path), false);
        let other = assert_status(melt_call(&cell, "11", rival_key), 202);
        let other_id = other["decision"]["id"].as_str().unwrap();
        assert_ne!(other_id, id);
        assert_status(decide_with(&cell, other_id, "approve-other"), 200);
        assert_status(melt_call(&cell, "11", rival_key), 200);

        if rival_key == "operator-1" {
            let conflict = json!({ "committed": false, "code": "action.idempotency_conflict",
                "state": "refused" });
            assert_eq!(standing(&cell, &id), conflict);
            let before = commit_count(&path);
            let replayed = assert_status(approve(&cell, &id), 200);
            assert_eq!(replayed["call"], conflict, "{replayed}");
            assert_eq!(commit_count(&path), before);
            assert_eq!(melt(&cell).1["values"]["input_fine_g"], json!(11));
        } else {
            let (status, refused) = retry(&cell);
            assert!(status >= 400, "{refused}");
            let code = &refused["code"];
            let category = &refused["category"];
            let recorded = json!({ "committed": false, "code": code, "state": "refused" });
            let assert_refusal = |cell: &Cell| {
                assert_eq!(standing(cell, &id), recorded);
                let (got, doc) = retry(cell);
                assert_eq!(
                    (got, &doc["code"], &doc["category"]),
                    (status, code, category),
                    "{doc}"
                );
            };
            assert_refusal(&cell);
            drop(cell);
            let target = directory.path().join("restored.sqlite");
            restore(&path, &target, directory.path());
            let restored = cell_on(file(&target), false);
            assert_refusal(&restored);
            assert_eq!(melt(&restored).1["values"]["input_fine_g"], json!(11));
            assert_eq!(next_due(&restored.host).unwrap(), None);
        }
    }
}

/// The gate's next revision: the same approval, asking another question.
fn revise_gate<E: SqlEngine>(cell: &Cell<E>) {
    revise_gate_from(cell, 1);
}

/// The gate's revision after `revision`, asking a question of its own.
fn revise_gate_from<E: SqlEngine>(cell: &Cell<E>, revision: u64) {
    let question = if revision == 1 {
        "Convert this melt now?".to_owned()
    } else {
        format!("Convert this melt now ({revision})?")
    };
    gate_asking(cell, None, &question, Some(revision), &["admin"]);
}

/// APPROVAL-RECOVERY-UPGRADE: a cell whose approval was recorded
/// before approved calls were (its file has no `_norn_approved_call`) is
/// upgraded in place when it opens: the approval carries its call exactly
/// as an export restore of the same ledger rebuilds it, before and after
/// the gate's next revision, and the revision's fence still holds (the
/// requester's retry parks anew instead of running under the old approval).
#[test]
fn an_in_place_upgrade_backfills_approved_calls_as_a_restore_does() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = approved(&path);
    file(&path)
        .execute_batch(r#"DROP TABLE "_norn_approved_call""#)
        .unwrap();
    let upgraded = cell_on(file(&path), false);
    let target = directory.path().join("restored.sqlite");
    restore(&path, &target, directory.path());
    let restored = cell_on(file(&target), false);
    assert_eq!(standing(&upgraded, &id), not_executed());
    assert_eq!(standing(&restored, &id), standing(&upgraded, &id));

    revise_gate(&upgraded);
    revise_gate(&restored);
    for cell in [&upgraded, &restored] {
        assert_eq!(standing(cell, &id), not_executed());
        let again = assert_status(retry(cell), 202);
        assert_ne!(again["decision"]["id"], json!(id), "{again}");
        assert_eq!(melt(cell).0, 404, "never under the old gate revision");
    }
}

/// A gated cell on `path` whose melt run's convert step parked its call
/// (its ask approved); the call's decision id.
fn parked_step(path: &Path) -> String {
    let cell = cell_on(file(path), true);
    gate(&cell, None);
    assert_status(start(&cell), 201);
    let ask = pending_ids(&cell);
    assert_eq!(ask.len(), 1, "{ask:?}");
    let decided = assert_status(approve(&cell, &ask[0]), 200);
    assert_eq!(decided["run"]["state"], json!("awaiting_perform_convert"));
    let approval = pending_ids(&cell);
    assert_eq!(approval.len(), 1, "{approval:?}");
    approval[0].clone()
}

/// [`parked_step`] with the step's call approved: nothing ran.
fn approved_step(path: &Path) -> String {
    let id = parked_step(path);
    let cell = cell_on(file(path), false);
    let decided = assert_approval_waiting(approve(&cell, &id));
    assert_eq!(decided["run"]["state"], json!("awaiting_perform_convert"));
    id
}

/// The operator starts the melt run, or retries that start: the exact
/// retry drives the run under the starter's own authority.
fn start<E: SqlEngine>(cell: &Cell<E>) -> (u16, Value) {
    crate::step_cell::start_melt(cell, OPERATOR, "melt-run")
}

/// The decisions the approver may decide.
fn pending_ids<E: SqlEngine>(cell: &Cell<E>) -> Vec<String> {
    let page = pending(cell, APPROVER);
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

fn run_doc<E: SqlEngine>(cell: &Cell<E>) -> Value {
    assert_status(
        call_with(cell, "GET", "/v1/runs/melt-run", SCOPE, APPROVER, ""),
        200,
    )
}

fn run_state<E: SqlEngine>(cell: &Cell<E>) -> Value {
    run_doc(cell)["state"].clone()
}

/// APPROVAL-RECOVERY-STEP-BEFORE: a flow step's approved call waits for its
/// requester (the run's starter) across a restart. The wake calls nothing,
/// the approver's replay runs nothing, and the starter's retry of the run
/// runs it once and the run completes.
#[test]
fn an_approved_step_call_runs_once_on_the_starters_retry() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = approved_step(&path);
    let reopened = cell_on(file(&path), false);
    assert_eq!(run_state(&reopened), json!("awaiting_perform_convert"));
    assert_eq!(standing(&reopened, &id), not_executed());
    assert_eq!(next_due(&reopened.host).unwrap(), None);
    assert_eq!(wake(&reopened, NOW * 1000 + 1), DueWork::default());
    assert_approval_waiting(approve(&reopened, &id));
    assert_eq!(melt(&reopened).0, 404);

    let run = assert_status(start(&reopened), 200);
    assert_eq!(run["state"], json!("completed"), "{run}");
    assert_eq!(melt(&reopened).0, 200);
    assert_eq!(standing(&reopened, &id), committed());
}

/// The starter's retry, crashed: the action for [`crashes_leaving`].
fn restart_crashing(cell: &Cell<Faulty>, _id: &str) {
    let _answer = start(cell);
}

/// The crash points of the starter's retry that leave the step's call
/// committed and its run not yet past it: before the commit that records and
/// consumes the step's result (P3: one transaction, so no crash point lies
/// between recording and consuming it).
fn undelivered(directory: &Path) -> Vec<(PathBuf, String)> {
    let crashes = crashes_leaving(directory, (true, true), approved_step, &restart_crashing);
    let undelivered: Vec<_> = crashes
        .into_iter()
        .filter(|(path, _id)| run_state(&cell_on(file(path), false)) != json!("completed"))
        .collect();
    assert!(
        !undelivered.is_empty(),
        "{} crash points leave the outcome undelivered",
        undelivered.len()
    );
    undelivered
}

#[derive(Clone, Copy)]
enum OutcomeDelivery {
    Wake,
    ApprovalReplay,
}

/// Compare the two recovery turns over the same family of committed but
/// undelivered results. Each turns the run once, without re-running the call.
fn assert_committed_outcome_delivery(delivery: OutcomeDelivery) {
    let directory = tempfile::tempdir().unwrap();
    for (path, id) in undelivered(directory.path()) {
        let reopened = cell_on(file(&path), false);
        if matches!(delivery, OutcomeDelivery::Wake) {
            assert_eq!(standing(&reopened, &id), committed());
        }
        let (_status, before) = melt(&reopened);
        let due = match delivery {
            OutcomeDelivery::Wake => Some(
                next_due(&reopened.host)
                    .unwrap()
                    .expect("the outcome is due")
                    .max(NOW * 1000),
            ),
            OutcomeDelivery::ApprovalReplay => None,
        };
        let count = commit_count(&path);
        if let Some(at) = due {
            let woke = wake(&reopened, at);
            assert_eq!(woke.steps, 1, "{woke:?}");
            assert_eq!(woke.failed.len(), 0, "{woke:?}");
            assert_eq!(run_state(&reopened), json!("completed"));
        } else {
            let replayed = assert_status(approve(&reopened, &id), 200);
            assert_eq!(replayed["call"], committed(), "{replayed}");
            assert_eq!(replayed["run"]["state"], json!("completed"), "{replayed}");
        }
        assert_eq!(melt(&reopened).1, before, "the action never ran again");
        assert_eq!(
            commit_count(&path).checked_sub(count),
            Some(1),
            "one result turn"
        );
        assert_eq!(next_due(&reopened.host).unwrap(), None);
        if let Some(at) = due {
            assert_eq!(wake(&reopened, at), DueWork::default());
        }
    }
}

/// APPROVAL-RECOVERY-STEP-AFTER: wake and approval replay deliver the committed outcome.
#[test]
fn recorded_step_outcomes_survive_wake_and_approval_replay() {
    for delivery in [OutcomeDelivery::Wake, OutcomeDelivery::ApprovalReplay] {
        assert_committed_outcome_delivery(delivery);
    }
}

/// The parked step command and the approved call's idempotency key, read
/// from the cell's outbox.
fn step_and_key(path: &Path) -> ((String, u64), String) {
    let store = store(path);
    let mut step = None;
    let mut key = None;
    for pending in store.read().parked_commands().unwrap() {
        let payload = pending.command.command.get("payload").unwrap();
        if payload
            .get("function")
            .and_then(norn_ir::RuntimeValue::as_str)
            == Some(norn_cell::flow_run::ACTION_FUNCTION)
        {
            step = Some((
                pending.command.command_id.clone(),
                pending.command.generation,
            ));
        }
        if let Some(found) = payload
            .get("approval")
            .and_then(|approval| approval.get("idempotencyKey"))
            .and_then(norn_ir::RuntimeValue::as_str)
        {
            key = Some(found.to_owned());
        }
    }
    (step.unwrap(), key.unwrap())
}

/// S5a: a flow step's call key is the host's own identity for that step
/// attempt's call. A direct call under it (the starter's, with the step's
/// exact input, unpinned or pinned, or with another input) is refused before
/// anything parks, consumes an approval or commits, before and after the
/// step's call is approved: it never supplies the step's outcome. The step's
/// own call, run by its requester's retry of the run, does.
#[test]
fn a_direct_call_with_a_steps_key_never_supplies_the_steps_outcome() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = parked_step(&path);
    let (_step, key) = step_and_key(&path);
    let cell = cell_on(file(&path), false);
    let version = cell.host.active_definitions_version().unwrap().unwrap();
    let pinned = format!("{SCOPE}&version={version}");
    let refused_every_way = || {
        for (query, input) in [(SCOPE, "12"), (pinned.as_str(), "12"), (SCOPE, "11")] {
            let refused = assert_status(
                call_with(
                    &cell,
                    "POST",
                    &format!("/v1/actions/{MELT_ACTION}"),
                    query,
                    OPERATOR,
                    &melt_body("melt-7", input, "10", &key),
                ),
                400,
            );
            assert_eq!(refused["code"], json!("request.invalid"), "{refused}");
        }
    };
    refused_every_way();
    assert_eq!(pending_ids(&cell), vec![id.clone()], "nothing parked");
    assert_approval_waiting(approve(&cell, &id));
    refused_every_way();
    assert_eq!(melt(&cell).0, 404, "nothing committed");
    assert_eq!(standing(&cell, &id), not_executed());
    assert_eq!(wake(&cell, NOW * 1000 + 1), DueWork::default());
    assert_eq!(run_state(&cell), json!("awaiting_perform_convert"));

    let run = assert_status(start(&cell), 200);
    assert_eq!(run["state"], json!("completed"), "{run}");
    assert_eq!(standing(&cell, &id), committed());
}

/// The melt run started on an ungated cell on `path`, its ask open: the
/// ask's decision id.
fn asked(path: &Path) -> String {
    let cell = cell_on(file(path), true);
    assert_status(start(&cell), 201);
    let ask = pending_ids(&cell);
    assert_eq!(ask.len(), 1, "{ask:?}");
    ask[0].clone()
}

/// The approver approves the ask, crashed: the action for
/// [`crashes_leaving`].
fn approve_crashing(cell: &Cell<Faulty>, id: &str) {
    let _answer = approve(cell, id);
}

/// Whether the cell on `path` recorded a result for its run's action step.
fn step_result_recorded(path: &Path) -> bool {
    store(path)
        .read()
        .parked_commands()
        .unwrap()
        .into_iter()
        .find(|pending| {
            pending
                .command
                .command
                .get("payload")
                .and_then(|payload| payload.get("function"))
                .and_then(norn_ir::RuntimeValue::as_str)
                == Some(norn_cell::flow_run::ACTION_FUNCTION)
        })
        .is_some_and(|step| step.result.is_some())
}

/// The file on `path` as a host before step ownership was recorded left
/// it: no commit names the step attempt that made it, so the record under
/// the step's call key is exactly what a direct call under that key, made
/// before the key was reserved, would have left.
fn before_ownership(path: &Path) {
    file(path)
        .execute_batch(r#"DROP TABLE IF EXISTS "_norn_step_call""#)
        .unwrap();
}

/// The melt run's convert step as the approver reads it: its status.
fn convert_status<E: SqlEngine>(cell: &Cell<E>) -> Value {
    let run = run_doc(cell);
    assert_eq!(run["steps"][1]["id"], json!("convert"), "{run}");
    run["steps"][1]["status"].clone()
}

fn assert_unowned_outcome_rejected(path: &Path, recover: impl FnOnce(&Cell)) {
    before_ownership(path);
    let cell = cell_on(file(path), false);
    let (_, before) = melt(&cell);
    recover(&cell);
    assert_ne!(run_state(&cell), json!("completed"));
    assert_eq!(convert_status(&cell), json!("failed"));
    assert_eq!(melt(&cell).1, before, "the action never ran again");
}

/// S5a: a record under a step's call key is the step's outcome only when
/// that step attempt's own dispatch committed it, as the ledger records it.
/// The step's call committed and the host died before the step took the
/// outcome, in a file from before ownership was recorded, which a direct
/// call under the step's key would have left the same way. The starter's
/// retry of the run never replays that record as the step's output: the
/// step fails `Refused`, the run never completes on it, and the action
/// never runs again.
#[test]
fn a_record_under_a_steps_key_its_attempt_never_committed_is_never_replayed_as_its_outcome() {
    let directory = tempfile::tempdir().unwrap();
    let crashes = crashes_leaving(directory.path(), (true, true), asked, &approve_crashing);
    let mut tried = 0;
    for (path, _ask) in crashes {
        if run_state(&cell_on(file(&path), false)) == json!("completed")
            || step_result_recorded(&path)
        {
            continue;
        }
        tried += 1;
        assert_unowned_outcome_rejected(&path, |cell| {
            assert_status(start(cell), 200);
        });
    }
    assert!(
        tried > 0,
        "no crash point leaves the call committed and its step pending"
    );
}

/// S5a: an approved step call's commit is the step's outcome on recovery
/// only when the step attempt's own dispatch committed it. The same file
/// from before ownership was recorded: the wake delivers no output for the
/// unowned record; the step fails `Refused` and the action never runs again.
#[test]
fn an_unowned_record_under_a_steps_key_is_never_its_recovered_outcome() {
    let directory = tempfile::tempdir().unwrap();
    let mut tried = 0;
    for (path, _id) in undelivered(directory.path()) {
        if step_result_recorded(&path) {
            continue;
        }
        tried += 1;
        assert_unowned_outcome_rejected(&path, |cell| {
            let due = next_due(&cell.host).unwrap().expect("the outcome is due");
            let woke = wake(cell, due.max(NOW * 1000));
            assert_eq!(woke.steps, 1, "{woke:?}");
        });
    }
    assert!(
        tried > 0,
        "no crash point leaves the step's result unrecorded"
    );
}

/// The step call parked on `path` as a host before attempts were recorded
/// left it: its parked call carries no step attempt.
fn without_attempt(path: &Path) {
    let engine = file(path);
    engine
        .execute_batch(
            r#"UPDATE "_norn_outbox" SET "command"=json_remove("command",'$.payload.approval.attempt') WHERE json_extract("command",'$.payload.approval') IS NOT NULL"#,
        )
        .unwrap();
    let rows = engine
        .query(
            r#"SELECT json_extract("command",'$.payload.approval.attempt') IS NULL FROM "_norn_outbox" WHERE json_extract("command",'$.payload.approval') IS NOT NULL"#,
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 1, "one parked call");
    assert_eq!(
        rows[0],
        vec![norn_cell::engine::SqlValue::Integer(1)],
        "its attempt is gone"
    );
}

/// S5a: a direct call held under a step's call key before the key was
/// reserved (its parked call carries no step attempt) never commits
/// through its approval's dispatch, even as its present requester: not
/// while no step waits on the key (the refusal is recorded for the
/// approval), and not while a step does (only that step's own dispatch
/// runs it).
#[test]
fn a_held_direct_call_under_a_steps_key_never_commits_through_its_approval() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ended.sqlite");
    let id = parked_step(&path);
    let (step, _key) = step_and_key(&path);
    without_attempt(&path);
    end_attempt(&path, &step);
    let cell = cell_on(file(&path), false);
    let dispatched = approve_dispatching(&cell, &id, &|| {});
    let reserved = json!({ "committed": false, "code": "request.invalid", "state": "refused" });
    assert_eq!(dispatched, reserved);
    assert_eq!(melt(&cell).0, 404, "nothing committed");
    assert_eq!(standing(&cell, &id), reserved, "final");

    let path = directory.path().join("waiting.sqlite");
    let id = parked_step(&path);
    without_attempt(&path);
    let cell = cell_on(file(&path), false);
    let dispatched = approve_dispatching(&cell, &id, &|| {});
    assert_eq!(dispatched["committed"], json!(false), "{dispatched}");
    assert_eq!(dispatched["state"], json!("not_executed"), "{dispatched}");
    assert_eq!(melt(&cell).0, 404, "nothing committed");
    assert_eq!(standing(&cell, &id), not_executed());
}

/// S6b: a flow step's approval recorded before attempts were (its parked
/// call carries none) is bound, under the dispatch's hold, to its recorded
/// run's pending attempt that makes exactly that call: the starter's
/// ordinary retry of the run consumes it and the run completes. Recorded
/// for another run, no retry of this run consumes it.
#[test]
fn a_step_approval_from_before_attempts_is_consumed_by_its_own_runs_retry_only() {
    let directory = tempfile::tempdir().unwrap();
    for elsewhere in [false, true] {
        let path = directory.path().join(format!("cell-{elsewhere}.sqlite"));
        let id = parked_step(&path);
        without_attempt(&path);
        {
            let cell = cell_on(file(&path), false);
            let decided = assert_approval_waiting(approve(&cell, &id));
            assert_eq!(decided["run"]["id"], json!("melt-run"), "{decided}");
        }
        if elsewhere {
            file(&path)
                .execute(
                    r#"UPDATE "_norn_approved_call" SET "run_id"='melt-run-elsewhere' WHERE "decision_id"=?1"#,
                    &[id.as_str().into()],
                )
                .unwrap();
        }
        let cell = cell_on(file(&path), false);
        let run = assert_status(start(&cell), 200);
        if elsewhere {
            assert_ne!(run["state"], json!("completed"), "{run}");
            assert_eq!(melt(&cell).0, 404, "never by another run's retry");
            assert_eq!(standing(&cell, &id), not_executed());
        } else {
            assert_eq!(run["state"], json!("completed"), "{run}");
            assert_eq!(melt(&cell).0, 200);
            assert_eq!(standing(&cell, &id), committed());
        }
    }
}

/// S6b: a denial of authority is decided anew on every try, so it is never
/// the step's outcome while its approval stays executable: the starter's
/// retry under revoked roles leaves the step waiting, and the run moves once
/// the starter's authority holds again.
#[test]
fn a_denied_try_of_an_approved_step_call_leaves_the_step_pending() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = approved_step(&path);
    let mut cell = cell_on(file(&path), false);
    cell.principals = FixturePrincipals::new(REVOKED, std::sync::Arc::clone(&cell.caller));
    assert_status(start(&cell), 200);
    assert_eq!(run_state(&cell), json!("awaiting_perform_convert"));
    assert_eq!(standing(&cell, &id), not_executed());
    drop(cell);

    let cell = cell_on(file(&path), false);
    let run = assert_status(start(&cell), 200);
    assert_eq!(run["state"], json!("completed"), "{run}");
}

/// S6b: an approval runs a step's call only while that exact step attempt
/// waits on it. Once the attempt has its result (here recorded by an
/// earlier host), the approved call reads `approval.attempt_ended`, for
/// good, and nothing runs it: not the starter's retry of the run, not the
/// approver's replay.
#[test]
fn an_approved_step_call_never_runs_after_its_attempt_ended() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = parked_step(&path);
    let (step, _key) = step_and_key(&path);
    {
        let cell = cell_on(file(&path), false);
        assert_approval_waiting(approve(&cell, &id));
    }
    end_attempt(&path, &step);
    let cell = cell_on(file(&path), false);
    assert_eq!(standing(&cell, &id), attempt_ended());
    let _run = start(&cell);
    let replayed = assert_status(approve(&cell, &id), 200);
    assert_eq!(replayed["call"], attempt_ended(), "{replayed}");
    assert_eq!(melt(&cell).0, 404);
    assert_eq!(standing(&cell, &id), attempt_ended());
}

/// End the step attempt the parked call on `path` was made for: an earlier
/// host (an engine before P3) recorded its result apart from any consuming
/// commit.
fn end_attempt(path: &Path, (command, generation): &(String, u64)) {
    let ended = norn_ir::RuntimeValue::from_json(json!({ "_tag": "Denied" })).unwrap();
    assert!(
        store(path)
            .record_parked_apart(command, *generation, &ended)
            .unwrap()
    );
}

fn attempt_ended() -> Value {
    json!({ "committed": false, "code": "approval.attempt_ended", "state": "refused" })
}

/// S2: an approval is consumed only by its requester's own authenticated
/// principal, compared under the dispatch's hold: the same subject verified
/// from another role table is another principal, denied without anything
/// recorded, and the call stays approved for the requester.
#[test]
fn a_requester_verified_from_another_role_table_never_consumes_the_approval() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = approved(&path);
    let mut cell = cell_on(file(&path), false);
    cell.principals = FixturePrincipals::new(NAMES, std::sync::Arc::clone(&cell.caller))
        .with_role_table("fixtures/2");
    assert_status(retry(&cell), 403);
    assert_eq!(melt(&cell).0, 404, "nothing ran");
    assert_eq!(standing(&cell, &id), not_executed());
    drop(cell);

    let cell = cell_on(file(&path), false);
    assert_status(retry(&cell), 200);
    assert_eq!(standing(&cell, &id), committed());
}

/// S2, the flow's dispatch: the drive reads the step unapproved and tries
/// its call under the starter's recorded authority; an approval recorded in
/// between is judged under the dispatch's own hold, where that try carries
/// no authenticated principal. It never consumes the approval: nothing
/// runs, and the step stays pending for its requester.
#[test]
fn an_approval_recorded_while_a_step_dispatches_on_recorded_authority_is_never_consumed() {
    use norn_api::refusal::Refusal;
    use norn_cell::flow_run::RunStarter;
    use norn_cell_do::policy::Caller;
    type Dispatch<'a> = &'a mut dyn FnMut() -> Result<(), Refusal>;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = parked_step(&path);
    let cell = cell_on(file(&path), false);
    let raced = std::cell::Cell::new(false);
    let as_starter = |starter: &RunStarter, dispatch: Dispatch<'_>| {
        assert_status(approve(&cell, &id), 200);
        raced.set(true);
        cell.caller.record(Some(Caller {
            subject_id: starter.subject.clone(),
            roles: starter.roles.clone(),
            actor_kind: "user",
            role_table: norn_cell_do::principal::FIXTURE_ROLES,
            accountable_person: starter.accountable_person.clone(),
        }));
        let answer = dispatch();
        cell.caller.record(None);
        Some(answer)
    };
    let as_requester = |_requester: &RunStarter, _dispatch: Dispatch<'_>| None;
    norn_api::flow_driver::drive_run(
        &cell.host,
        "melt-run",
        &as_starter,
        &as_requester,
        &cell.handles,
        LogicalTime::from_millis(NOW * 1000 + 5),
    )
    .unwrap();
    assert!(raced.get());
    assert_eq!(melt(&cell).0, 404, "never on the starter's recorded roles");
    assert_eq!(run_state(&cell), json!("awaiting_perform_convert"));
    assert_eq!(standing(&cell, &id), not_executed());
}

/// S6b: a step's call carries its exact attempt from the moment it parks.
/// An attempt that ended before anyone decided still bounds the approval:
/// the approved call reads `approval.attempt_ended`, for good, and never
/// runs.
#[test]
fn an_attempt_that_ended_before_the_decision_never_gets_its_call_run() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = parked_step(&path);
    let (step, _key) = step_and_key(&path);
    end_attempt(&path, &step);
    let cell = cell_on(file(&path), false);
    let decided = assert_status(approve(&cell, &id), 200);
    assert_eq!(decided["call"], attempt_ended(), "{decided}");
    let _run = start(&cell);
    assert_eq!(melt(&cell).0, 404);
    assert_eq!(standing(&cell, &id), attempt_ended());
}

/// The approver approves `id` through the decide service, and `before` runs
/// after the approval is recorded and before its call dispatches as its
/// requester: what the decide answers for the call.
fn approve_dispatching<E: SqlEngine>(cell: &Cell<E>, id: &str, before: &dyn Fn()) -> Value {
    let call = assert_dispatched(
        cell,
        id,
        "race-1",
        NOW * 1000,
        Some(norn_cell_do::principal::FIXTURE_ROLES),
        before,
    );
    serde_json::to_value(call).unwrap()
}

/// The approver approves `id` through the decide service, and the gate is
/// revised after the approval is recorded and before its call dispatches as
/// its requester: the approval is refused `approval.definition_changed`.
fn approve_racing_a_revision<E: SqlEngine>(cell: &Cell<E>, id: &str) {
    let dispatched = approve_dispatching(cell, id, &|| revise_gate(cell));
    assert_eq!(
        dispatched["code"],
        json!("approval.definition_changed"),
        "{dispatched}"
    );
}

/// S5c: of two approvals of a step's exact call, the one the ledger
/// committed last binds the step, whatever their decision ids. The first
/// approval was superseded (the gate changed under its dispatch); the
/// starter's retry of the run parks the step's call anew, and the second
/// approval, recorded later at the same logical time, has an id that sorts
/// first: its commit, run by the starter's next retry, is the step's outcome.
#[test]
fn of_two_approvals_of_a_steps_call_the_later_commit_binds() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let first = parked_step(&path);
    let cell = cell_on(file(&path), false);
    approve_racing_a_revision(&cell, &first);
    let mut seen = vec![first.clone()];
    let mut later = None;
    for revision in 2..=17 {
        assert_status(start(&cell), 200);
        let parked: Vec<String> = pending_ids(&cell)
            .into_iter()
            .filter(|id| !seen.contains(id))
            .collect();
        assert_eq!(parked.len(), 1, "{parked:?}");
        let id = parked[0].clone();
        if id < first {
            later = Some(id);
            break;
        }
        seen.push(id);
        revise_gate_from(&cell, revision);
    }
    let later = later.expect("a revision whose call id sorts first");
    assert_approval_waiting(decide_with(&cell, &later, "approve-later"));
    let run = assert_status(start(&cell), 200);
    assert_eq!(run["state"], json!("completed"), "{run}");
    assert_eq!(standing(&cell, &later), committed());
}

/// S6c: each commit is attributed to the approval it consumed. A refusal
/// recorded for one approval (the gate changed under its dispatch) stays
/// final when the same call later commits under the revised gate's own
/// approval.
#[test]
fn a_recorded_refusal_stays_final_when_the_call_commits_under_another_approval() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = parked(&path);
    let cell = cell_on(file(&path), false);
    approve_racing_a_revision(&cell, &id);
    let changed = json!({ "committed": false, "code": "approval.definition_changed",
        "state": "refused" });
    assert_eq!(standing(&cell, &id), changed);

    let other = assert_parked(retry(&cell));
    assert_ne!(other, id);
    assert_status(decide_with(&cell, &other, "approve-other"), 200);
    assert_status(retry(&cell), 200);
    assert_eq!(standing(&cell, &other), committed());
    assert_eq!(standing(&cell, &id), changed, "final");
}

/// Retire the gate (its first revision): the melt action is ungated.
fn retire_gate<E: SqlEngine>(cell: &Cell<E>) {
    assert_status(
        call(
            cell,
            "POST",
            &format!("/v1/definitions/{APPROVAL_ID}:retire"),
            OPERATOR,
            &json!({ "expectedVersion": 1 }).to_string(),
        ),
        200,
    );
}

/// S6c: whether an approved call committed is read from the ledger alone,
/// the same on every path. The gate is retired and the requester's exact
/// call commits ungated, so its commit consumes no approval, as a commit
/// made before consumption was recorded does; the file is then opened as a
/// host before APPROVAL-RECOVERY-1 left it (no `_norn_approved_call`). The
/// opened file and a restore of its export answer alike: committed, and the
/// approver's replay runs nothing on either.
#[test]
fn an_opened_file_and_its_restored_export_attribute_a_commit_alike() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = approved(&path);
    {
        let cell = cell_on(file(&path), false);
        retire_gate(&cell);
        assert_status(retry(&cell), 200);
    }
    file(&path)
        .execute_batch(r#"DROP TABLE "_norn_approved_call""#)
        .unwrap();
    let opened = cell_on(file(&path), false);
    let target = directory.path().join("restored.sqlite");
    restore(&path, &target, directory.path());
    let restored = cell_on(file(&target), false);
    assert_eq!(standing(&opened, &id), committed());
    assert_eq!(standing(&restored, &id), standing(&opened, &id));
    for (cell, at) in [(&opened, &path), (&restored, &target)] {
        let before = commit_count(at);
        let replayed = assert_status(approve(cell, &id), 200);
        assert_eq!(replayed["call"], committed(), "{replayed}");
        assert_eq!(commit_count(at), before, "nothing ran");
    }
}

/// S7: a stale drive of a step (it read the step before its call was
/// approved) tries the call on the starter's recorded authority. Meanwhile
/// the call is approved and its requester's own request commits it, and
/// nothing has delivered that outcome yet. The stale try is denied and goes
/// last: under the one cell hold it records under, the step takes the
/// committed outcome, never the denial.
#[test]
fn a_stale_drive_denied_after_the_requesters_commit_delivers_the_commit() {
    use norn_api::refusal::Refusal;
    use norn_cell::flow_run::RunStarter;
    use norn_cell_do::policy::Caller;
    type Dispatch<'a> = &'a mut dyn FnMut() -> Result<(), Refusal>;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let id = parked_step(&path);
    let cell = cell_on(file(&path), false);
    let raced = std::cell::Cell::new(false);
    let as_starter = |starter: &RunStarter, dispatch: Dispatch<'_>| {
        let decided = approve_dispatching(&cell, &id, &|| {});
        assert_eq!(decided, committed(), "{decided}");
        assert_eq!(run_state(&cell), json!("awaiting_perform_convert"));
        raced.set(true);
        cell.caller.record(Some(Caller {
            subject_id: starter.subject.clone(),
            roles: starter.roles.clone(),
            actor_kind: "user",
            role_table: norn_cell_do::principal::FIXTURE_ROLES,
            accountable_person: starter.accountable_person.clone(),
        }));
        let answer = dispatch();
        cell.caller.record(None);
        assert!(
            matches!(&answer, Err(refused) if refused.status == 403),
            "the stale try is denied: {answer:?}"
        );
        Some(answer)
    };
    let as_requester = |_requester: &RunStarter, _dispatch: Dispatch<'_>| None;
    norn_api::flow_driver::drive_run(
        &cell.host,
        "melt-run",
        &as_starter,
        &as_requester,
        &cell.handles,
        LogicalTime::from_millis(NOW * 1000 + 5),
    )
    .unwrap();
    assert!(raced.get());
    assert_eq!(run_state(&cell), json!("completed"));
    assert_eq!(melt(&cell).0, 200);
    assert_eq!(standing(&cell, &id), committed());
}
