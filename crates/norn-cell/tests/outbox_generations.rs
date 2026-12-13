//! D1: immutable per-generation outbox ledger, durable reconciliation, late
//! dispatch-proof evidence attachment, and fail-closed payload divergence.

use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::engine_release::{STAMP_FORMAT, STAMP_KEY};
use norn_cell::{CellError, ClaimOutcome, HostStore, Model, SqliteCell, StoreOptions};
use norn_cell::{outbox_outcome_digest as outcome_digest, outbox_payload_digest as payload_digest};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::world::outbox::{OperationKey, OutboxState, Queue};
use norn_kernel::world::outbox_ledger::{
    ApplyStatus, DispatchProof, OperationLedger, OutboxLedgerRefusal, OutboxRecord,
    OutboxRecordKind as Kind, OutcomeEvidence, ProviderDedupContract, ReconciliationDecision,
};
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommandId, CommitError, Consumed, Effect, FreshnessPolicy,
    Generation, IdempotencyKey, LogicalTime,
};
use proptest::prelude::*;
use serde_json::json;

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;
pub(super) type Cell = SqliteCell<RuntimeValue, JsonObject, RuntimeValue>;
pub(super) const SCOPE: &str = "org_d1/dev";

pub(super) fn test_model() -> Result<Model, Box<dyn std::error::Error>> {
    let defs: Vec<ObjectTypeDef> = serde_json::from_str(
        r#"[{"name":"d1.Order","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"status","type":{"kind":"text"}}]}]"#,
    )?;
    Ok(Model::new(&norn_projections::SqliteDdlInput {
        object_types: &defs,
        property_types: &[],
    })?)
}

pub(super) fn open_cell(path: &Path) -> Result<Cell, Box<dyn std::error::Error>> {
    let mut store = HostStore::open(path, test_model()?, StoreOptions::default())?;
    store.bind("scope", SCOPE)?;
    let ok = RuntimeValue::Object(BTreeMap::from([(
        "ok".to_owned(),
        RuntimeValue::Bool(true),
    )]));
    Ok(SqliteCell::new(store, SCOPE, move |_| ok.clone())?)
}

pub(super) fn rv(value: serde_json::Value) -> Result<RuntimeValue, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(value)?)
}

pub(super) fn make_command(
    id: &str,
    generation: u64,
    amount: i64,
    dedup: Option<&str>,
) -> Result<Command<JsonObject>, Box<dyn std::error::Error>> {
    let mut payload = json!({"kind": "perform", "function": "billing.charge", "functionVersion": "1", "amount": amount});
    if let (Some(c), Some(obj)) = (dedup, payload.as_object_mut()) {
        obj.insert("dedupContract".to_owned(), json!(c));
    }
    let RuntimeValue::Object(payload) = rv(payload)? else {
        return Err("expected JSON object".into());
    };
    Ok(Command {
        id: CommandId(id.to_owned()),
        generation: Generation(generation),
        idempotency_key: IdempotencyKey(format!("{id}/{generation}")),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload,
    })
}

pub(super) fn enqueue_cmd(
    cell: &mut Cell,
    command: Command<JsonObject>,
) -> Result<(), CommitError<CellError>> {
    cell.commit(CellCommit {
        effects: vec![Effect::Perform(command)],
        ..CellCommit::empty()
    })
    .map(|_| ())
}

pub(super) fn assert_reissue_refused(res: &Result<(), CommitError<CellError>>, generation: u64) {
    assert!(matches!(
        res,
        Err(CommitError::Host(CellError::OutboxReissueRefused { generation: g, .. })) if *g == generation
    ));
}

pub(super) fn assert_ledger_refused<T>(res: &Result<T, CellError>, expected: OutboxLedgerRefusal) {
    assert!(matches!(
        res,
        Err(CellError::OutboxLedgerRefused { refusal, .. }) if *refusal == expected
    ));
}

pub(super) fn ledger_of(
    cell: &Cell,
    id: &str,
) -> Result<OperationLedger, Box<dyn std::error::Error>> {
    let l = cell.owner().read().outbox_ledger(id)?;
    Ok(l.ok_or("missing ledger")?)
}

pub(super) fn proof_of(
    cell: &Cell,
    id: &str,
    generation: u64,
) -> Result<DispatchProof, Box<dyn std::error::Error>> {
    let p = cell.owner().read().dispatch_proof(id, generation)?;
    Ok(p.ok_or("missing dispatch proof")?)
}

pub(super) fn authorize_reissue(
    cell: &mut Cell,
    id: &CommandId,
    generation: u64,
    next_generation: u64,
) -> TestResult {
    let d = ReconciliationDecision::AuthorizeReissue { next_generation };
    cell.reconcile_outbox(id, Generation(generation), d, None)?;
    Ok(())
}

pub(super) fn consume_result(cell: &mut Cell, id: &CommandId, generation: u64) -> TestResult {
    let c = Consumed::Result {
        command: id.clone(),
        generation: Generation(generation),
    };
    cell.commit(CellCommit::empty().consuming(c))?;
    Ok(())
}

pub(super) fn downgrade_to_v10(path: &Path, fence: Option<(&str, &str)>) -> TestResult {
    let raw = NativeEngine::open(path, StoreOptions::default())?;
    raw.execute_batch("DROP TABLE \"_norn_outbox_record\";")?;
    let stamp = format!(r#"{{"format":"{STAMP_FORMAT}","storage":10,"writer":"v10-fixture"}}"#);
    let params = [SqlValue::Text(stamp), SqlValue::Text(STAMP_KEY.to_owned())];
    raw.execute(
        "UPDATE \"_norn_meta\" SET \"value\" = ?1 WHERE \"key\" = ?2",
        &params,
    )?;
    if let Some((key, val)) = fence {
        let p = [
            SqlValue::Text(key.to_owned()),
            SqlValue::Text(val.to_owned()),
        ];
        raw.execute(
            "INSERT INTO \"_norn_meta\" (\"key\", \"value\") VALUES (?1, ?2)",
            &p,
        )?;
    }
    Ok(())
}

fn complete_ok(cell: &mut Cell, cmd: &Command<JsonObject>, val: serde_json::Value) -> TestResult {
    assert!(cell.complete_perform(cmd, rv(val)?)?.is_some());
    Ok(())
}

#[test]
fn outbox_payload_and_proof_integrity_across_generations() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(5),
        &(-100_000i64..100_000),
        |amount| {
            let run = || -> TestResult {
                assert_same_generation_payload_divergence_fails_closed_across_active_prior_and_consumed(
                    amount,
                )?;
                assert_ambiguous_dispatch_requires_durable_reconciliation_or_idempotent_contract(
                    amount,
                )?;
                assert_late_outcome_attaches_via_dispatch_proof_without_settling_active_head(
                    amount,
                )?;
                assert_fork_cannot_reconcile_compensate_or_record_late_outcome(amount)?;
                assert_v10_store_upgrades_to_v11_with_validated_outbox_ledgers(amount)?;
                assert_v10_upgrade_preserves_prior_dispatch_proofs_and_masks_fenced_result(amount)?;
                assert_conflicting_complete_perform_on_settled_head_fails_closed(amount)?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
}

fn assert_same_generation_payload_divergence_fails_closed_across_active_prior_and_consumed(
    amount: i64,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = open_cell(&dir.path().join("cell.sqlite"))?;
    let g0 = make_command("charge-1", 0, amount.saturating_add(100), None)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    enqueue_cmd(&mut cell, g0.clone())?;
    let r = enqueue_cmd(
        &mut cell,
        make_command("charge-1", 0, amount.saturating_add(200), None)?,
    );
    assert_reissue_refused(&r, 0);
    let r = enqueue_cmd(
        &mut cell,
        make_command(
            "charge-1",
            0,
            amount.saturating_add(100),
            Some("operationKeyIdempotent"),
        )?,
    );
    assert_reissue_refused(&r, 0);

    let g1 = make_command("charge-1", 1, amount.saturating_add(150), None)?;
    enqueue_cmd(&mut cell, g1.clone())?;
    let r = enqueue_cmd(
        &mut cell,
        make_command("charge-1", 0, amount.saturating_add(999), None)?,
    );
    assert_reissue_refused(&r, 0);
    enqueue_cmd(&mut cell, g0)?;

    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));
    complete_ok(&mut cell, &g1, json!({ "ok": true }))?;
    consume_result(&mut cell, &g1.id, g1.generation.0)?;
    let r = enqueue_cmd(
        &mut cell,
        make_command("charge-1", 1, amount.saturating_add(151), None)?,
    );
    assert_reissue_refused(&r, 1);
    enqueue_cmd(&mut cell, g1)?;
    Ok(())
}

fn assert_ambiguous_dispatch_requires_durable_reconciliation_or_idempotent_contract(
    amount: i64,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.sqlite");
    let mut cell = open_cell(&path)?;
    let g0 = make_command("pay-1", 0, amount.saturating_add(50), None)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g0.clone()));
    drop(cell);

    let mut cell = open_cell(&path)?;
    assert_eq!(
        cell.claim_perform()?,
        ClaimOutcome::OutcomeUnknown(g0.clone())
    );
    let g1 = make_command("pay-1", 1, amount.saturating_add(50), None)?;
    assert_reissue_refused(&enqueue_cmd(&mut cell, g1.clone()), 1);

    authorize_reissue(&mut cell, &g0.id, 0, 1)?;
    enqueue_cmd(&mut cell, g1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));
    complete_ok(&mut cell, &g1, json!({ "ok": true }))?;
    consume_result(&mut cell, &g1.id, g1.generation.0)?;

    let idem0 = make_command(
        "idem-1",
        0,
        amount.saturating_add(75),
        Some("operationKeyIdempotent"),
    )?;
    enqueue_cmd(&mut cell, idem0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(idem0));
    let idem1 = make_command(
        "idem-1",
        1,
        amount.saturating_add(75),
        Some("operationKeyIdempotent"),
    )?;
    enqueue_cmd(&mut cell, idem1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(idem1));
    let r = enqueue_cmd(
        &mut cell,
        make_command(
            "idem-1",
            2,
            amount.saturating_add(76),
            Some("operationKeyIdempotent"),
        )?,
    );
    assert_reissue_refused(&r, 2);
    let ledger = ledger_of(&cell, "idem-1")?;
    assert_eq!(
        (ledger.active().dedup_contract, ledger.active_generation()),
        (ProviderDedupContract::OperationKeyIdempotent, 1)
    );
    Ok(())
}

fn assert_late_outcome_attaches_via_dispatch_proof_without_settling_active_head(
    amount: i64,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = open_cell(&dir.path().join("cell.sqlite"))?;
    let g0 = make_command("wire-1", 0, amount.saturating_add(500), None)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g0.clone()));
    let proof0 = proof_of(&cell, "wire-1", 0)?;

    authorize_reissue(&mut cell, &g0.id, 0, 1)?;
    let g1 = make_command("wire-1", 1, amount.saturating_add(500), None)?;
    enqueue_cmd(&mut cell, g1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));

    let forged = DispatchProof {
        claim_commit_seq: proof0.claim_commit_seq.saturating_add(99),
        ..proof0
    };
    let outcome0 = rv(json!({ "ok": true, "providerTx": "tx-0" }))?;
    assert_ledger_refused(
        &cell.record_late_outcome(&g0.id, forged, true, &outcome0),
        OutboxLedgerRefusal::InvalidDispatchProof,
    );
    cell.record_late_outcome(&g0.id, proof0, true, &outcome0)?;
    let count = cell.owner().read().outbox_records("wire-1")?.len();
    cell.record_late_outcome(&g0.id, proof0, true, &outcome0)?;
    assert_eq!(cell.owner().read().outbox_records("wire-1")?.len(), count);
    let conflict = rv(json!({ "ok": false, "error": "timeout" }))?;
    assert_ledger_refused(
        &cell.record_late_outcome(&g0.id, proof0, false, &conflict),
        OutboxLedgerRefusal::OutcomeDiverged,
    );

    let head = cell.owner().read().head_command()?.ok_or("missing head")?;
    assert_eq!((head.command.generation, head.result), (1, None));
    let ledger = ledger_of(&cell, "wire-1")?;
    assert_eq!(
        (
            ledger.active_generation(),
            ledger.head_projection().outcome,
            ledger.prior_confirmed_successes()
        ),
        (1, None, vec![0])
    );

    complete_ok(&mut cell, &g1, json!({ "ok": true, "providerTx": "tx-1" }))?;
    consume_result(&mut cell, &g1.id, g1.generation.0)?;
    let settled = ledger_of(&cell, "wire-1")?;
    assert!(settled.is_terminal());
    assert_eq!(settled.prior_confirmed_successes(), vec![0]);
    Ok(())
}

fn assert_fork_cannot_reconcile_compensate_or_record_late_outcome(amount: i64) -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = open_cell(&dir.path().join("cell.sqlite"))?;
    let cmd = make_command("fork-cmd", 0, amount.saturating_add(10), None)?;
    enqueue_cmd(&mut cell, cmd.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(cmd));
    let proof = proof_of(&cell, "fork-cmd", 0)?;

    let head = cell.owner().verified_head()?;
    let mut fork = cell.owner().fork("what-if", &head)?;
    let dec = ReconciliationDecision::AuthorizeReissue { next_generation: 1 };
    let r1 = fork.reconcile_outbox(SCOPE, 10, "fork-cmd", 0, dec, None);
    let r2 = fork.record_outbox_compensation(SCOPE, 11, "fork-cmd", 0, true);
    let r3 = fork.record_late_outcome(
        SCOPE,
        12,
        "fork-cmd",
        proof,
        true,
        &rv(json!({"ok": true}))?,
    );
    assert!(matches!(r1, Err(CellError::WorldPerformForbidden)));
    assert!(matches!(r2, Err(CellError::WorldPerformForbidden)));
    assert!(matches!(r3, Err(CellError::WorldPerformForbidden)));
    Ok(())
}

fn assert_v10_store_upgrades_to_v11_with_validated_outbox_ledgers(amount: i64) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("upgrade-v10.sqlite");
    let mut cell = open_cell(&path)?;
    let (consumed, claimed, pending) = (
        make_command("done-1", 0, amount.saturating_add(10), None)?,
        make_command("claim-1", 0, amount.saturating_add(20), None)?,
        make_command("wait-1", 0, amount.saturating_add(30), None)?,
    );
    enqueue_cmd(&mut cell, consumed.clone())?;
    enqueue_cmd(&mut cell, claimed.clone())?;
    enqueue_cmd(&mut cell, pending)?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(consumed.clone()));
    complete_ok(&mut cell, &consumed, json!({ "ok": true }))?;
    consume_result(&mut cell, &consumed.id, 0)?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(claimed.clone()));
    drop(cell);

    downgrade_to_v10(&path, Some(("restore:perform_fence:wait-1", "0")))?;
    let mut upgraded = open_cell(&path)?;
    assert!(ledger_of(&upgraded, "done-1")?.is_terminal());
    assert!(
        ledger_of(&upgraded, "claim-1")?
            .active()
            .is_ambiguous_dispatch()
    );
    assert_eq!(
        upgraded.claim_perform()?,
        ClaimOutcome::OutcomeUnknown(claimed)
    );
    assert_eq!(
        ledger_of(&upgraded, "wait-1")?.head_projection().state,
        OutboxState::ReconciliationRequired { fenced_at: 0 }
    );
    let r = enqueue_cmd(
        &mut upgraded,
        make_command("claim-1", 1, amount.saturating_add(20), None)?,
    );
    assert_reissue_refused(&r, 1);
    Ok(())
}

fn assert_v10_upgrade_preserves_prior_dispatch_proofs_and_masks_fenced_result(
    amount: i64,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("upgrade-prior.sqlite");
    let mut cell = open_cell(&path)?;
    let g0 = make_command("multi-1", 0, amount.saturating_add(40), None)?;
    let g1 = make_command(
        "multi-1",
        1,
        amount.saturating_add(99),
        Some("operationKeyIdempotent"),
    )?;
    let expected_g0_digest = payload_digest(&norn_ir::runtime::encode(&g0)?)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g0.clone()));
    authorize_reissue(&mut cell, &g0.id, 0, 1)?;
    enqueue_cmd(&mut cell, g1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));
    let saved = rv(json!({ "ok": true, "saved": 1 }))?;
    assert!(cell.complete_perform(&g1, saved.clone())?.is_some());
    drop(cell);

    downgrade_to_v10(&path, Some(("restore:perform_fence:multi-1", "1")))?;
    let mut upgraded = open_cell(&path)?;
    let ledger = ledger_of(&upgraded, "multi-1")?;
    let gen0 = ledger.generation(0).ok_or("missing upgraded gen 0")?;
    assert_eq!(
        (gen0.payload_digest, gen0.dedup_contract),
        (expected_g0_digest, ProviderDedupContract::None)
    );
    assert_ne!(gen0.payload_digest, ledger.active().payload_digest);
    assert!(
        upgraded
            .owner()
            .read()
            .pending_result("multi-1", 1)?
            .is_none()
    );
    let proof0 = proof_of(&upgraded, "multi-1", 0)?;
    upgraded.record_late_outcome(&g0.id, proof0, true, &rv(json!({ "ok": true, "late": 0 }))?)?;
    assert_eq!(
        ledger_of(&upgraded, "multi-1")?.prior_confirmed_successes(),
        vec![0]
    );
    let dec = ReconciliationDecision::ConfirmedOutcome {
        ok: true,
        outcome_digest: outcome_digest(&saved)?,
    };
    upgraded.reconcile_outbox(&g1.id, Generation(1), dec, None)?;
    assert!(
        upgraded
            .owner()
            .read()
            .pending_result("multi-1", 1)?
            .is_some()
    );
    Ok(())
}

fn assert_conflicting_complete_perform_on_settled_head_fails_closed(amount: i64) -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = open_cell(&dir.path().join("cell.sqlite"))?;
    let cmd = make_command("op-conflict", 0, amount.saturating_add(10), None)?;
    enqueue_cmd(&mut cell, cmd.clone())?;
    let first = rv(json!({ "ok": false, "tag": 0 }))?;
    assert!(cell.complete_perform(&cmd, first.clone())?.is_some());
    assert!(cell.complete_perform(&cmd, first)?.is_none());
    assert_ledger_refused(
        &cell.complete_perform(&cmd, rv(json!({ "ok": false, "tag": 1 }))?),
        OutboxLedgerRefusal::OutcomeDiverged,
    );
    Ok(())
}

#[derive(Debug, Clone)]
enum Step {
    Enqueue(u64, i64, bool),
    Claim,
    CompleteActive(bool, u8),
    AuthorizeNext,
    AttachLate(u64, bool, u8),
    ConsumeActive,
    Reopen,
}

fn step_strategy() -> BoxedStrategy<Step> {
    prop_oneof![
        3 => (0_u64..4, 1_i64..4, any::<bool>()).prop_map(|(g, a, i)| Step::Enqueue(g, a, i)),
        2 => Just(Step::Claim),
        2 => (any::<bool>(), any::<u8>()).prop_map(|(ok, tag)| Step::CompleteActive(ok, tag)),
        2 => Just(Step::AuthorizeNext),
        2 => (0_u64..4, any::<bool>(), any::<u8>()).prop_map(|(g, o, t)| Step::AttachLate(g, o, t)),
        2 => Just(Step::ConsumeActive),
        1 => Just(Step::Reopen),
    ]
    .boxed()
}

fn check_projection_parity(cell: &Cell, command_id: &str) -> Result<(), TestCaseError> {
    let f = TestCaseError::fail;
    let r = cell.owner().read();
    let records = r.outbox_records(command_id).map_err(|_err| f("records"))?;
    let Some(ledger) = r.outbox_ledger(command_id).map_err(|_err| f("ledger"))? else {
        let none = r
            .outbox_entry(command_id)
            .map_err(|_err| f("entry"))?
            .is_none();
        prop_assert!(records.is_empty() && none);
        return Ok(());
    };
    let entry = r
        .outbox_entry(command_id)
        .map_err(|_err| f("entry"))?
        .ok_or_else(|| f("no row"))?;
    let head = ledger.head_projection();
    prop_assert_eq!(
        (entry.command.generation, entry.queue),
        (head.generation, Queue::Fifo)
    );
    prop_assert_eq!(entry.queue, head.queue);
    prop_assert_eq!(
        payload_digest(&entry.command.command).map_err(|_err| f("pd"))?,
        head.payload_digest
    );
    prop_assert_eq!(entry.result.is_some(), head.outcome.is_some());
    prop_assert_eq!(
        r.pending_command(command_id)
            .map_err(|_err| f("p"))?
            .is_none(),
        ledger.is_terminal()
    );
    if !ledger.is_terminal()
        && !records
            .iter()
            .any(|x| matches!(x.kind, Kind::Consumed { .. }))
    {
        prop_assert_eq!(
            OperationLedger::replay(&records).map_err(|_err| f("replay"))?,
            ledger
        );
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn proptest_outbox_record_log_replay_equals_projected_head(
        steps in proptest::collection::vec(step_strategy(), 1..20)
    ) {
        let dir = tempfile::tempdir().map_err(|_err| TestCaseError::fail("tempdir"))?;
        let path = dir.path().join("prop.sqlite");
        let mut cell = open_cell(&path).map_err(|_err| TestCaseError::fail("open_cell"))?;
        let cmd_id = CommandId("op-prop".to_owned());
        let (mut model, mut epochs, mut op_key): (Option<OperationLedger>, Vec<OperationLedger>, Option<OperationKey>) = (None, Vec::new(), None);
        let (mut proofs, mut seq): (BTreeMap<u64, DispatchProof>, u64) = (BTreeMap::new(), 1);
        let apply = |m: &mut OperationLedger, op, generation, kind| -> Result<ApplyStatus, _> {
            let mut probe = m.clone();
            let res = probe.apply(&OutboxRecord { operation: op, generation, kind });
            if res.is_ok() { *m = probe; }
            res
        };
        for (idx, step) in steps.into_iter().enumerate() {
            seq = seq.saturating_add(1);
            match step {
                Step::Enqueue(generation, amount, idempotent) => {
                    let dedup = idempotent.then_some("operationKeyIdempotent");
                    let dc = if idempotent { ProviderDedupContract::OperationKeyIdempotent } else { ProviderDedupContract::None };
                    let cmd = make_command(&cmd_id.0, generation, amount, dedup).map_err(|_err| TestCaseError::fail("cmd"))?;
                    let pd = payload_digest(&RuntimeValue::Object(cmd.payload.clone())).map_err(|_err| TestCaseError::fail("pd"))?;
                    let host_res = enqueue_cmd(&mut cell, cmd);
                    let kind = Kind::Requested { queue: Queue::Fifo, payload_digest: pd, dedup_contract: dc, commit_seq: seq };
                    let model_ok = match &mut model {
                        None => {
                            if host_res.is_ok() {
                                let hl = cell.owner().read().outbox_ledger(&cmd_id.0).ok().flatten().ok_or_else(|| TestCaseError::fail("hl"))?;
                                let key = hl.operation();
                                op_key = Some(key);
                                model = Some(OperationLedger::start(&OutboxRecord { operation: key, generation, kind }).map_err(|_err| TestCaseError::fail("start"))?);
                            }
                            true
                        }
                        Some(m) => {
                            let op = op_key.expect("op");
                            if let Some(prev) = epochs.iter_mut().find(|e| e.generation(generation).is_some()) {
                                apply(prev, op, generation, kind).is_ok()
                            } else if m.generation(generation).is_none() && generation < m.active_generation() {
                                true
                            } else if m.generation(generation).is_none() && m.active().consumed_commit_seq().is_some() && m.compensation().is_none() {
                                epochs.push(m.clone());
                                *m = OperationLedger::start(&OutboxRecord { operation: op, generation, kind }).map_err(|_err| TestCaseError::fail("epoch"))?;
                                true
                            } else {
                                apply(m, op, generation, kind).is_ok()
                            }
                        }
                    };
                    prop_assert_eq!(host_res.is_ok(), model_ok, "enqueue {}", idx);
                }
                Step::Claim => {
                    let hc = cell.claim_perform();
                    let cseq = if let Ok(ClaimOutcome::Fresh(cmd)) = &hc
                        && let Ok(Some(p)) = cell.owner().read().dispatch_proof(&cmd.id.0, cmd.generation.0)
                    { proofs.insert(cmd.generation.0, p); p.claim_commit_seq } else { seq };
                    let mok = model.as_mut().is_some_and(|m| apply(m, op_key.expect("op"), m.active_generation(), Kind::Dispatched { claim_commit_seq: cseq }).is_ok());
                    prop_assert_eq!(matches!(hc, Ok(ClaimOutcome::Fresh(_))), mok, "claim {}", idx);
                }
                Step::CompleteActive(ok, tag) => {
                    if let Some(m) = &mut model
                        && let Ok(cmd) = make_command(&cmd_id.0, m.active_generation(), 1, None)
                        && let Ok(val) = rv(json!({ "ok": ok, "tag": tag }))
                        && let Ok(od) = outcome_digest(&val)
                    {
                        let g = m.active_generation();
                        let hr = cell.complete_perform(&cmd, val);
                        let ev = proofs.get(&g).copied().map_or(OutcomeEvidence::Resolved, |proof| OutcomeEvidence::DispatchProof { proof });
                        match apply(m, op_key.expect("op"), g, Kind::Outcome { evidence: ev, ok, outcome_digest: od, commit_seq: seq }) {
                            Ok(ApplyStatus::Applied) => prop_assert!(matches!(hr, Ok(Some(_))), "applied {}", idx),
                            Ok(ApplyStatus::IdempotentDuplicate) => prop_assert!(matches!(hr, Ok(None)), "dup {}", idx),
                            Err(_) if m.is_terminal() => prop_assert!(matches!(hr, Ok(None)), "term {}", idx),
                            Err(_) => prop_assert!(hr.is_err(), "conflict {}: {:?}", idx, hr),
                        }
                    }
                }
                Step::AuthorizeNext => if let Some(m) = &mut model {
                    let g = m.active_generation();
                    let decision = ReconciliationDecision::AuthorizeReissue { next_generation: g.saturating_add(1) };
                    let hr = authorize_reissue(&mut cell, &cmd_id, g, g.saturating_add(1));
                    prop_assert_eq!(hr.is_ok(), apply(m, op_key.expect("op"), g, Kind::Reconciliation { decision, commit_seq: seq }).is_ok(), "auth {}", idx);
                },
                Step::AttachLate(generation, ok, tag) => if let (Some(m), Some(proof)) = (&mut model, proofs.get(&generation).copied())
                    && let Ok(val) = rv(json!({ "ok": ok, "lateTag": tag }))
                    && let Ok(od) = outcome_digest(&val)
                {
                    let hr = cell.record_late_outcome(&cmd_id, proof, ok, &val);
                    prop_assert_eq!(hr.is_ok(), apply(m, op_key.expect("op"), generation, Kind::Outcome { evidence: OutcomeEvidence::DispatchProof { proof }, ok, outcome_digest: od, commit_seq: seq }).is_ok(), "late {}", idx);
                },
                Step::ConsumeActive => if let Some(m) = &mut model {
                    let g = m.active_generation();
                    let hr = consume_result(&mut cell, &cmd_id, g);
                    prop_assert_eq!(hr.is_ok(), apply(m, op_key.expect("op"), g, Kind::Consumed { commit_seq: seq }).is_ok(), "consume {}", idx);
                },
                Step::Reopen => {
                    cell.advance_to(LogicalTime::from_millis(10));
                    drop(cell);
                    cell = open_cell(&path).map_err(|_err| TestCaseError::fail("reopen"))?;
                }
            }
            check_projection_parity(&cell, &cmd_id.0)?;
            if let Some(m) = &model {
                let hl = cell.owner().read().outbox_ledger(&cmd_id.0).ok().flatten().ok_or_else(|| TestCaseError::fail("hl"))?;
                let norm = |st: OutboxState| if matches!(st, OutboxState::Consumed { .. }) { OutboxState::Consumed { commit_seq: 0 } } else { st };
                prop_assert_eq!(norm(hl.head_projection().state), norm(m.head_projection().state));
                prop_assert_eq!(hl.active_generation(), m.active_generation());
            }
        }
        cell.advance_to(LogicalTime::from_millis(10));
        drop(cell);
        check_projection_parity(&open_cell(&path).map_err(|_err| TestCaseError::fail("reopen"))?, &cmd_id.0)?;
    }
}
