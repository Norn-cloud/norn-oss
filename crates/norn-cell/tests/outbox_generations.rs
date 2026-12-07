//! D1: immutable per-generation outbox ledger, durable reconciliation, late
//! dispatch-proof evidence attachment, and fail-closed payload divergence.

use std::collections::BTreeMap;

use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::engine_release::{STAMP_FORMAT, STAMP_KEY};
use norn_cell::{CellError, CellStore, ClaimOutcome, Model, SqliteCell, StoreOptions};
use norn_cell::{outbox_outcome_digest as outcome_digest, outbox_payload_digest as payload_digest};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::world::outbox::{OutboxState, Queue};
use norn_kernel::world::outbox_ledger::{
    DispatchProof, OperationLedger, OutboxLedgerRefusal, ProviderDedupContract,
    ReconciliationDecision,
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

pub(super) fn open_cell(path: &std::path::Path) -> Result<Cell, Box<dyn std::error::Error>> {
    let mut store = CellStore::open(path, test_model()?, StoreOptions::default())?;
    store.bind("scope", SCOPE)?;
    Ok(SqliteCell::new(store, SCOPE, |_cmd| {
        RuntimeValue::Object(BTreeMap::from([(
            "ok".to_owned(),
            RuntimeValue::Bool(true),
        )]))
    })?)
}

fn temp_cell() -> Result<(tempfile::TempDir, std::path::PathBuf, Cell), Box<dyn std::error::Error>>
{
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell.sqlite");
    Ok((dir, path.clone(), open_cell(&path)?))
}

fn consume_cmd(cell: &mut Cell, cmd: &Command<JsonObject>) -> Result<(), CommitError<CellError>> {
    cell.commit(CellCommit::empty().consuming(Consumed::Result {
        command: cmd.id.clone(),
        generation: cmd.generation,
    }))
    .map(|_| ())
}

pub(super) fn rv(value: serde_json::Value) -> Result<RuntimeValue, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(value)?)
}

fn json_obj(value: serde_json::Value) -> Result<JsonObject, Box<dyn std::error::Error>> {
    let RuntimeValue::Object(map) = rv(value)? else {
        return Err("expected JSON object".into());
    };
    Ok(map)
}

pub(super) fn make_command(
    id: &str,
    generation: u64,
    amount: i64,
    dedup: Option<&str>,
) -> Result<Command<JsonObject>, Box<dyn std::error::Error>> {
    let mut payload =
        json!({"kind":"perform","function":"billing.charge","functionVersion":"1","amount":amount});
    if let Some(contract) = dedup
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert(
            "dedupContract".to_owned(),
            serde_json::Value::String(contract.to_owned()),
        );
    }
    Ok(Command {
        id: CommandId(id.to_owned()),
        generation: Generation(generation),
        idempotency_key: IdempotencyKey(format!("{id}/{generation}")),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: json_obj(payload)?,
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

fn assert_reissue_refused(res: &Result<(), CommitError<CellError>>, generation: u64) {
    assert!(matches!(
        res,
        Err(CommitError::Host(CellError::OutboxReissueRefused {
            generation: g,
            ..
        })) if *g == generation
    ));
}

#[test]
fn same_generation_payload_divergence_fails_closed_across_active_prior_and_consumed() -> TestResult
{
    let (_dir, _path, mut cell) = temp_cell()?;

    let g0 = make_command("charge-1", 0, 100, None)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    enqueue_cmd(&mut cell, g0.clone())?;
    assert_reissue_refused(
        &enqueue_cmd(&mut cell, make_command("charge-1", 0, 200, None)?),
        0,
    );
    assert_reissue_refused(
        &enqueue_cmd(
            &mut cell,
            make_command("charge-1", 0, 100, Some("operationKeyIdempotent"))?,
        ),
        0,
    );

    let g1 = make_command("charge-1", 1, 150, None)?;
    enqueue_cmd(&mut cell, g1.clone())?;
    assert_reissue_refused(
        &enqueue_cmd(&mut cell, make_command("charge-1", 0, 999, None)?),
        0,
    );
    enqueue_cmd(&mut cell, g0)?;

    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));
    assert!(
        cell.complete_perform(&g1, rv(json!({ "ok": true }))?)?
            .is_some()
    );
    consume_cmd(&mut cell, &g1)?;
    assert_reissue_refused(
        &enqueue_cmd(&mut cell, make_command("charge-1", 1, 151, None)?),
        1,
    );
    enqueue_cmd(&mut cell, g1)?;
    Ok(())
}

#[test]
fn ambiguous_dispatch_requires_durable_reconciliation_or_idempotent_contract() -> TestResult {
    let (_dir, path, mut cell) = temp_cell()?;

    let g0 = make_command("pay-1", 0, 50, None)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g0.clone()));
    drop(cell);

    let mut cell = open_cell(&path)?;
    assert_eq!(
        cell.claim_perform()?,
        ClaimOutcome::OutcomeUnknown(g0.clone())
    );
    let g1 = make_command("pay-1", 1, 50, None)?;
    assert_reissue_refused(&enqueue_cmd(&mut cell, g1.clone()), 1);

    cell.reconcile_outbox(
        &g0.id,
        g0.generation,
        ReconciliationDecision::AuthorizeReissue { next_generation: 1 },
        None,
    )?;
    enqueue_cmd(&mut cell, g1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));
    assert!(
        cell.complete_perform(&g1, rv(json!({ "ok": true }))?)?
            .is_some()
    );
    consume_cmd(&mut cell, &g1)?;

    let idem0 = make_command("idem-1", 0, 75, Some("operationKeyIdempotent"))?;
    enqueue_cmd(&mut cell, idem0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(idem0));
    let idem1_same = make_command("idem-1", 1, 75, Some("operationKeyIdempotent"))?;
    enqueue_cmd(&mut cell, idem1_same.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(idem1_same));
    assert_reissue_refused(
        &enqueue_cmd(
            &mut cell,
            make_command("idem-1", 2, 76, Some("operationKeyIdempotent"))?,
        ),
        2,
    );
    let ledger = cell
        .store()
        .read()
        .outbox_ledger("idem-1")?
        .ok_or("missing idem-1 ledger")?;
    assert_eq!(
        ledger.active().dedup_contract,
        ProviderDedupContract::OperationKeyIdempotent
    );
    assert_eq!(ledger.active_generation(), 1);
    Ok(())
}

#[test]
fn late_outcome_attaches_via_dispatch_proof_without_settling_active_head() -> TestResult {
    let (_dir, _path, mut cell) = temp_cell()?;

    let g0 = make_command("wire-1", 0, 500, None)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g0.clone()));
    let proof0 = cell
        .store()
        .read()
        .dispatch_proof("wire-1", 0)?
        .ok_or("missing gen-0 dispatch proof")?;

    cell.reconcile_outbox(
        &g0.id,
        Generation(0),
        ReconciliationDecision::AuthorizeReissue { next_generation: 1 },
        None,
    )?;
    let g1 = make_command("wire-1", 1, 500, None)?;
    enqueue_cmd(&mut cell, g1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));

    let forged = DispatchProof {
        claim_commit_seq: proof0.claim_commit_seq.saturating_add(99),
        ..proof0
    };
    let outcome0 = rv(json!({ "ok": true, "providerTx": "tx-0" }))?;
    let err = cell.record_late_outcome(&g0.id, forged, true, &outcome0);
    assert!(matches!(
        err,
        Err(CellError::OutboxLedgerRefused {
            refusal: OutboxLedgerRefusal::InvalidDispatchProof,
            ..
        })
    ));

    cell.record_late_outcome(&g0.id, proof0, true, &outcome0)?;
    let count_after_first = cell.store().read().outbox_records("wire-1")?.len();
    cell.record_late_outcome(&g0.id, proof0, true, &outcome0)?;
    assert_eq!(
        cell.store().read().outbox_records("wire-1")?.len(),
        count_after_first
    );

    let conflict = rv(json!({ "ok": false, "error": "timeout" }))?;
    let err = cell.record_late_outcome(&g0.id, proof0, false, &conflict);
    assert!(matches!(
        err,
        Err(CellError::OutboxLedgerRefused {
            refusal: OutboxLedgerRefusal::OutcomeDiverged,
            ..
        })
    ));

    let head = cell.store().read().head_command()?.ok_or("missing head")?;
    assert_eq!(head.command.generation, 1);
    assert_eq!(head.result, None);

    let ledger = cell
        .store()
        .read()
        .outbox_ledger("wire-1")?
        .ok_or("missing wire-1 ledger")?;
    assert_eq!(ledger.active_generation(), 1);
    assert_eq!(ledger.head_projection().outcome, None);
    assert_eq!(ledger.prior_confirmed_successes(), vec![0]);

    let outcome1 = rv(json!({ "ok": true, "providerTx": "tx-1" }))?;
    assert!(cell.complete_perform(&g1, outcome1)?.is_some());
    cell.commit(CellCommit::empty().consuming(Consumed::Result {
        command: g1.id,
        generation: g1.generation,
    }))?;
    let settled = cell
        .store()
        .read()
        .outbox_ledger("wire-1")?
        .ok_or("missing settled ledger")?;
    assert!(settled.is_terminal());
    assert_eq!(settled.prior_confirmed_successes(), vec![0]);
    Ok(())
}

#[test]
fn fork_cannot_reconcile_compensate_or_record_late_outcome() -> TestResult {
    let (_dir, _path, mut cell) = temp_cell()?;
    let cmd = make_command("fork-cmd", 0, 10, None)?;
    enqueue_cmd(&mut cell, cmd.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(cmd));
    let proof = cell
        .store()
        .read()
        .dispatch_proof("fork-cmd", 0)?
        .ok_or("missing proof")?;

    let head = cell.store().verified_head()?;
    let mut fork = cell.store().fork("what-if", &head)?;
    assert!(matches!(
        fork.reconcile_outbox(
            SCOPE,
            10,
            "fork-cmd",
            0,
            ReconciliationDecision::AuthorizeReissue { next_generation: 1 },
            None,
        ),
        Err(CellError::WorldPerformForbidden)
    ));
    assert!(matches!(
        fork.record_outbox_compensation(SCOPE, 11, "fork-cmd", 0, true),
        Err(CellError::WorldPerformForbidden)
    ));
    assert!(matches!(
        fork.record_late_outcome(
            SCOPE,
            12,
            "fork-cmd",
            proof,
            true,
            &rv(json!({ "ok": true }))?,
        ),
        Err(CellError::WorldPerformForbidden)
    ));
    Ok(())
}

#[test]
fn v10_store_upgrades_to_v11_with_validated_outbox_ledgers() -> TestResult {
    let (_dir, path, mut cell) = temp_cell()?;
    let consumed = make_command("done-1", 0, 10, None)?;
    let claimed = make_command("claim-1", 0, 20, None)?;
    let pending = make_command("wait-1", 0, 30, None)?;
    enqueue_cmd(&mut cell, consumed.clone())?;
    enqueue_cmd(&mut cell, claimed.clone())?;
    enqueue_cmd(&mut cell, pending)?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(consumed.clone()));
    assert!(
        cell.complete_perform(&consumed, rv(json!({ "ok": true }))?)?
            .is_some()
    );
    cell.commit(CellCommit::empty().consuming(Consumed::Result {
        command: consumed.id,
        generation: Generation(0),
    }))?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(claimed.clone()));
    drop(cell);

    let raw = NativeEngine::open(&path, StoreOptions::default())?;
    raw.execute_batch("DROP TABLE \"_norn_outbox_record\";")?;
    raw.execute(
        "UPDATE \"_norn_meta\" SET \"value\" = ?1 WHERE \"key\" = ?2",
        &[
            norn_cell::engine::SqlValue::Text(format!(
                r#"{{"format":"{STAMP_FORMAT}","storage":10,"writer":"v10-fixture"}}"#
            )),
            norn_cell::engine::SqlValue::Text(STAMP_KEY.to_owned()),
        ],
    )?;
    raw.execute(
        "INSERT INTO \"_norn_meta\" (\"key\", \"value\") VALUES ('restore:perform_fence:wait-1', '0')",
        &[],
    )?;
    drop(raw);

    let mut upgraded = open_cell(&path)?;
    let done_ledger = upgraded
        .store()
        .read()
        .outbox_ledger("done-1")?
        .ok_or("missing done-1 ledger")?;
    assert!(done_ledger.is_terminal());

    let claim_ledger = upgraded
        .store()
        .read()
        .outbox_ledger("claim-1")?
        .ok_or("missing claim-1 ledger")?;
    assert!(claim_ledger.active().is_ambiguous_dispatch());
    assert_eq!(
        upgraded.claim_perform()?,
        ClaimOutcome::OutcomeUnknown(claimed)
    );

    let wait_ledger = upgraded
        .store()
        .read()
        .outbox_ledger("wait-1")?
        .ok_or("missing wait-1 ledger")?;
    assert_eq!(
        wait_ledger.head_projection().state,
        OutboxState::ReconciliationRequired { fenced_at: 0 }
    );
    let err = enqueue_cmd(&mut upgraded, make_command("claim-1", 1, 20, None)?);
    assert!(matches!(
        err,
        Err(CommitError::Host(CellError::OutboxReissueRefused {
            generation: 1,
            ..
        }))
    ));
    Ok(())
}

#[test]
fn v10_upgrade_preserves_prior_dispatch_proofs_and_masks_fenced_result() -> TestResult {
    let (_dir, path, mut cell) = temp_cell()?;
    let g0 = make_command("multi-1", 0, 40, None)?;
    let g1 = make_command("multi-1", 1, 99, Some("operationKeyIdempotent"))?;
    let expected_g0_digest = payload_digest(&norn_ir::runtime::encode(&g0)?)?;
    enqueue_cmd(&mut cell, g0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g0.clone()));
    cell.reconcile_outbox(
        &g0.id,
        Generation(0),
        ReconciliationDecision::AuthorizeReissue { next_generation: 1 },
        None,
    )?;
    enqueue_cmd(&mut cell, g1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(g1.clone()));
    let saved = rv(json!({ "ok": true, "saved": 1 }))?;
    assert!(cell.complete_perform(&g1, saved.clone())?.is_some());
    drop(cell);

    let raw = NativeEngine::open(&path, StoreOptions::default())?;
    raw.execute_batch("DROP TABLE \"_norn_outbox_record\";")?;
    raw.execute(
        "UPDATE \"_norn_meta\" SET \"value\" = ?1 WHERE \"key\" = ?2",
        &[
            norn_cell::engine::SqlValue::Text(format!(
                r#"{{"format":"{STAMP_FORMAT}","storage":10,"writer":"v10-fixture"}}"#
            )),
            norn_cell::engine::SqlValue::Text(STAMP_KEY.to_owned()),
        ],
    )?;
    raw.execute(
        "INSERT INTO \"_norn_meta\" (\"key\", \"value\") VALUES ('restore:perform_fence:multi-1', '1')",
        &[],
    )?;
    drop(raw);

    let mut upgraded = open_cell(&path)?;
    let ledger = upgraded
        .store()
        .read()
        .outbox_ledger("multi-1")?
        .ok_or("missing upgraded multi-1")?;
    let gen0 = ledger.generation(0).ok_or("missing upgraded gen 0")?;
    assert_eq!(gen0.payload_digest, expected_g0_digest);
    assert_eq!(gen0.dedup_contract, ProviderDedupContract::None);
    assert_ne!(gen0.payload_digest, ledger.active().payload_digest);
    assert!(
        upgraded
            .store()
            .read()
            .pending_result("multi-1", 1)?
            .is_none()
    );
    let proof0 = upgraded
        .store()
        .read()
        .dispatch_proof("multi-1", 0)?
        .ok_or("missing upgraded gen-0 proof")?;
    upgraded.record_late_outcome(&g0.id, proof0, true, &rv(json!({ "ok": true, "late": 0 }))?)?;
    assert_eq!(
        upgraded
            .store()
            .read()
            .outbox_ledger("multi-1")?
            .ok_or("missing multi-1")?
            .prior_confirmed_successes(),
        vec![0]
    );
    let digest = outcome_digest(&saved)?;
    upgraded.reconcile_outbox(
        &g1.id,
        Generation(1),
        ReconciliationDecision::ConfirmedOutcome {
            ok: true,
            outcome_digest: digest,
        },
        None,
    )?;
    assert!(
        upgraded
            .store()
            .read()
            .pending_result("multi-1", 1)?
            .is_some()
    );
    Ok(())
}

#[test]
fn conflicting_complete_perform_on_settled_head_fails_closed() -> TestResult {
    let (_dir, _path, mut cell) = temp_cell()?;
    let cmd = make_command("op-conflict", 0, 10, None)?;
    enqueue_cmd(&mut cell, cmd.clone())?;
    let first = rv(json!({ "ok": false, "tag": 0 }))?;
    assert!(cell.complete_perform(&cmd, first.clone())?.is_some());
    assert!(cell.complete_perform(&cmd, first)?.is_none());
    let err = cell
        .complete_perform(&cmd, rv(json!({ "ok": false, "tag": 1 }))?)
        .unwrap_err();
    assert!(matches!(
        err,
        CellError::OutboxLedgerRefused {
            refusal: OutboxLedgerRefusal::OutcomeDiverged,
            ..
        }
    ));
    Ok(())
}

#[derive(Debug, Clone)]
enum Step {
    Enqueue {
        generation: u64,
        amount: i64,
        idempotent: bool,
    },
    Claim,
    CompleteActive {
        ok: bool,
        tag: u8,
    },
    AuthorizeNext,
    AttachLate {
        generation: u64,
        ok: bool,
        tag: u8,
    },
    ConsumeActive,
    Reopen,
}

fn step_strategy() -> BoxedStrategy<Step> {
    prop_oneof![
        3 => (0_u64..4, 1_i64..4, any::<bool>()).prop_map(|(generation, amount, idempotent)| Step::Enqueue { generation, amount, idempotent }),
        2 => Just(Step::Claim),
        2 => (any::<bool>(), any::<u8>()).prop_map(|(ok, tag)| Step::CompleteActive { ok, tag }),
        2 => Just(Step::AuthorizeNext),
        2 => (0_u64..4, any::<bool>(), any::<u8>()).prop_map(|(generation, ok, tag)| Step::AttachLate { generation, ok, tag }),
        2 => Just(Step::ConsumeActive),
        1 => Just(Step::Reopen),
    ].boxed()
}

fn check_projection_parity(cell: &Cell, command_id: &str) -> Result<(), TestCaseError> {
    let f = |m| TestCaseError::fail(m);
    let r = cell.store().read();
    let records = r.outbox_records(command_id).map_err(|_err| f("records"))?;
    let Some(ledger) = r.outbox_ledger(command_id).map_err(|_err| f("ledger"))? else {
        prop_assert!(
            records.is_empty()
                && r.outbox_entry(command_id)
                    .map_err(|_err| f("entry"))?
                    .is_none()
        );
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
    let pending = r.pending_command(command_id).map_err(|_err| f("p"))?;
    prop_assert_eq!(pending.is_none(), ledger.is_terminal());
    if !ledger.is_terminal()
        && !records.iter().any(|x| {
            matches!(
                x.kind,
                norn_kernel::world::outbox_ledger::OutboxRecordKind::Consumed { .. }
            )
        })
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
        use norn_kernel::world::outbox::OperationKey;
        use norn_kernel::world::outbox_ledger::{
            ApplyStatus, OutcomeEvidence, OutboxRecord, OutboxRecordKind as Kind,
        };
        let (_dir, path, mut cell) = temp_cell().map_err(|_err| TestCaseError::fail("temp_cell"))?;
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
                Step::Enqueue { generation, amount, idempotent } => {
                    let dedup = idempotent.then_some("operationKeyIdempotent");
                    let dc = if idempotent { ProviderDedupContract::OperationKeyIdempotent } else { ProviderDedupContract::None };
                    let cmd = make_command(&cmd_id.0, generation, amount, dedup).map_err(|_err| TestCaseError::fail("cmd"))?;
                    let pd = payload_digest(&RuntimeValue::Object(cmd.payload.clone())).map_err(|_err| TestCaseError::fail("pd"))?;
                    let host_res = enqueue_cmd(&mut cell, cmd);
                    let kind = Kind::Requested { queue: Queue::Fifo, payload_digest: pd, dedup_contract: dc, commit_seq: seq };
                    let model_ok = match &mut model {
                        None => {
                            if host_res.is_ok() {
                                let hl = cell.store().read().outbox_ledger(&cmd_id.0).ok().flatten().ok_or_else(|| TestCaseError::fail("hl"))?;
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
                        && let Ok(Some(p)) = cell.store().read().dispatch_proof(&cmd.id.0, cmd.generation.0)
                    { proofs.insert(cmd.generation.0, p); p.claim_commit_seq } else { seq };
                    let mok = model.as_mut().is_some_and(|m| apply(m, op_key.expect("op"), m.active_generation(), Kind::Dispatched { claim_commit_seq: cseq }).is_ok());
                    prop_assert_eq!(matches!(hc, Ok(ClaimOutcome::Fresh(_))), mok, "claim {}", idx);
                }
                Step::CompleteActive { ok, tag } => {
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
                    let hr = cell.reconcile_outbox(&cmd_id, Generation(g), decision, None);
                    prop_assert_eq!(hr.is_ok(), apply(m, op_key.expect("op"), g, Kind::Reconciliation { decision, commit_seq: seq }).is_ok(), "auth {}", idx);
                },
                Step::AttachLate { generation, ok, tag } => if let (Some(m), Some(proof)) = (&mut model, proofs.get(&generation).copied())
                    && let Ok(val) = rv(json!({ "ok": ok, "lateTag": tag }))
                    && let Ok(od) = outcome_digest(&val)
                {
                    let hr = cell.record_late_outcome(&cmd_id, proof, ok, &val);
                    prop_assert_eq!(hr.is_ok(), apply(m, op_key.expect("op"), generation, Kind::Outcome { evidence: OutcomeEvidence::DispatchProof { proof }, ok, outcome_digest: od, commit_seq: seq }).is_ok(), "late {}", idx);
                },
                Step::ConsumeActive => if let Some(m) = &mut model {
                    let g = m.active_generation();
                    let hr = cell.commit(CellCommit::empty().consuming(Consumed::Result { command: cmd_id.clone(), generation: Generation(g) }));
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
                let hl = cell.store().read().outbox_ledger(&cmd_id.0).ok().flatten().ok_or_else(|| TestCaseError::fail("hl"))?;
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
