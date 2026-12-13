//! D1: immutable per-generation outbox ledger, durable reconciliation, late
//! dispatch-proof evidence attachment, and fail-closed payload divergence.

use crate::hegel_support::{TestCase, VecOf, With, assert_hegel, draw, gs};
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
    assert_hegel(5, |tc| {
        let amount = draw(&tc, -100_000i64..100_000);
        let run = || -> TestResult {
            assert_same_generation_payload_divergence_fails_closed_across_active_prior_and_consumed(
                amount,
            )?;
            assert_ambiguous_dispatch_requires_durable_reconciliation_or_idempotent_contract(
                amount,
            )?;
            assert_late_outcome_attaches_via_dispatch_proof_without_settling_active_head(amount)?;
            assert_fork_cannot_reconcile_compensate_or_record_late_outcome(amount)?;
            assert_v10_store_upgrades_to_v11_with_validated_outbox_ledgers(amount)?;
            assert_v10_upgrade_preserves_prior_dispatch_proofs_and_masks_fenced_result(amount)?;
            assert_conflicting_complete_perform_on_settled_head_fails_closed(amount)?;
            Ok(())
        };
        run().unwrap_or_else(|error| panic!("{error}"));
    });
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

#[derive(Debug, Clone, Copy)]
enum Step {
    Enqueue(u64, i64, bool),
    Claim,
    CompleteActive(bool, u8),
    AuthorizeNext,
    AttachLate(u64, bool, u8),
    ConsumeActive,
    Reopen,
}

fn step_strategy() -> With<fn(&TestCase) -> Step> {
    With(|tc| match draw(tc, 0_u8..14) {
        0..=2 => Step::Enqueue(
            draw(tc, 0_u64..4),
            draw(tc, 1_i64..4),
            tc.draw(gs::booleans()),
        ),
        3..=4 => Step::Claim,
        5..=6 => Step::CompleteActive(tc.draw(gs::booleans()), tc.draw(gs::integers::<u8>())),
        7..=8 => Step::AuthorizeNext,
        9..=10 => Step::AttachLate(
            draw(tc, 0_u64..4),
            tc.draw(gs::booleans()),
            tc.draw(gs::integers::<u8>()),
        ),
        11..=12 => Step::ConsumeActive,
        _ => Step::Reopen,
    })
}

fn check_projection_parity(
    cell: &Cell,
    command_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let r = cell.owner().read();
    let records = r.outbox_records(command_id)?;
    let Some(ledger) = r.outbox_ledger(command_id)? else {
        let none = r.outbox_entry(command_id)?.is_none();
        assert!(records.is_empty() && none);
        return Ok(());
    };
    let entry = r.outbox_entry(command_id)?.ok_or("no row")?;
    let head = ledger.head_projection();
    assert_eq!(
        (entry.command.generation, entry.queue),
        (head.generation, Queue::Fifo)
    );
    assert_eq!(entry.queue, head.queue);
    assert_eq!(payload_digest(&entry.command.command)?, head.payload_digest);
    assert_eq!(entry.result.is_some(), head.outcome.is_some());
    assert_eq!(
        r.pending_command(command_id)?.is_none(),
        ledger.is_terminal()
    );
    if !ledger.is_terminal()
        && !records
            .iter()
            .any(|x| matches!(x.kind, Kind::Consumed { .. }))
    {
        assert_eq!(OperationLedger::replay(&records)?, ledger);
    }
    Ok(())
}

fn apply_record(
    ledger: &mut OperationLedger,
    operation: OperationKey,
    generation: u64,
    kind: Kind,
) -> Option<ApplyStatus> {
    let mut probe = ledger.clone();
    let status = probe
        .apply(&OutboxRecord {
            operation,
            generation,
            kind,
        })
        .ok()?;
    *ledger = probe;
    Some(status)
}

const CLOSED: &str = "replay cell is closed";

struct Replay {
    path: std::path::PathBuf,
    cell: Option<Cell>,
    cmd_id: CommandId,
    model: Option<OperationLedger>,
    epochs: Vec<OperationLedger>,
    op_key: Option<OperationKey>,
    proofs: BTreeMap<u64, DispatchProof>,
    seq: u64,
}

impl Replay {
    fn open(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            path: path.to_path_buf(),
            cell: Some(open_cell(path)?),
            cmd_id: CommandId("op-prop".to_owned()),
            model: None,
            epochs: Vec::new(),
            op_key: None,
            proofs: BTreeMap::new(),
            seq: 1,
        })
    }

    fn step(&mut self, idx: usize, step: Step) -> TestResult {
        self.seq = self.seq.saturating_add(1);
        match step {
            Step::Enqueue(generation, amount, idempotent) => {
                self.enqueue(idx, generation, amount, idempotent)?;
            }
            Step::Claim => self.claim(idx)?,
            Step::CompleteActive(ok, tag) => self.complete_active(idx, ok, tag)?,
            Step::AuthorizeNext => self.authorize_next(idx)?,
            Step::AttachLate(generation, ok, tag) => self.attach_late(idx, generation, ok, tag)?,
            Step::ConsumeActive => self.consume_active(idx)?,
            Step::Reopen => self.reopen()?,
        }
        check_projection_parity(self.cell.as_ref().ok_or(CLOSED)?, &self.cmd_id.0)?;
        self.check_head()
    }

    fn enqueue(
        &mut self,
        idx: usize,
        generation: u64,
        amount: i64,
        idempotent: bool,
    ) -> TestResult {
        let dedup = idempotent.then_some("operationKeyIdempotent");
        let dedup_contract = if idempotent {
            ProviderDedupContract::OperationKeyIdempotent
        } else {
            ProviderDedupContract::None
        };
        let cmd = make_command(&self.cmd_id.0, generation, amount, dedup)?;
        let digest = payload_digest(&RuntimeValue::Object(cmd.payload.clone()))?;
        let host_res = enqueue_cmd(self.cell.as_mut().ok_or(CLOSED)?, cmd);
        let kind = Kind::Requested {
            queue: Queue::Fifo,
            payload_digest: digest,
            dedup_contract,
            commit_seq: self.seq,
        };
        let model_ok = match &mut self.model {
            None => {
                if host_res.is_ok() {
                    let head = self
                        .cell
                        .as_ref()
                        .ok_or(CLOSED)?
                        .owner()
                        .read()
                        .outbox_ledger(&self.cmd_id.0)?
                        .ok_or("host ledger")?;
                    let operation = head.operation();
                    self.op_key = Some(operation);
                    self.model = Some(OperationLedger::start(&OutboxRecord {
                        operation,
                        generation,
                        kind,
                    })?);
                }
                true
            }
            Some(model) => {
                let operation = self.op_key.ok_or("operation key")?;
                if let Some(prev) = self
                    .epochs
                    .iter_mut()
                    .find(|epoch| epoch.generation(generation).is_some())
                {
                    apply_record(prev, operation, generation, kind).is_some()
                } else if model.generation(generation).is_none()
                    && generation < model.active_generation()
                {
                    true
                } else if model.generation(generation).is_none()
                    && model.active().consumed_commit_seq().is_some()
                    && model.compensation().is_none()
                {
                    self.epochs.push(model.clone());
                    *model = OperationLedger::start(&OutboxRecord {
                        operation,
                        generation,
                        kind,
                    })?;
                    true
                } else {
                    apply_record(model, operation, generation, kind).is_some()
                }
            }
        };
        assert_eq!(host_res.is_ok(), model_ok, "enqueue {idx}");
        Ok(())
    }

    fn claim(&mut self, idx: usize) -> TestResult {
        let claimed = self.cell.as_mut().ok_or(CLOSED)?.claim_perform();
        let claim_seq = if let Ok(ClaimOutcome::Fresh(cmd)) = &claimed
            && let Ok(Some(proof)) = self
                .cell
                .as_ref()
                .ok_or(CLOSED)?
                .owner()
                .read()
                .dispatch_proof(&cmd.id.0, cmd.generation.0)
        {
            self.proofs.insert(cmd.generation.0, proof);
            proof.claim_commit_seq
        } else {
            self.seq
        };
        let operation = self.op_key;
        let model_ok = match (&mut self.model, operation) {
            (Some(model), Some(operation)) => {
                let generation = model.active_generation();
                let kind = Kind::Dispatched {
                    claim_commit_seq: claim_seq,
                };
                apply_record(model, operation, generation, kind).is_some()
            }
            _ => false,
        };
        assert_eq!(
            matches!(claimed, Ok(ClaimOutcome::Fresh(_))),
            model_ok,
            "claim {idx}"
        );
        Ok(())
    }

    fn complete_active(&mut self, idx: usize, ok: bool, tag: u8) -> TestResult {
        let Some(model) = &mut self.model else {
            return Ok(());
        };
        let generation = model.active_generation();
        let cmd = make_command(&self.cmd_id.0, generation, 1, None)?;
        let value = rv(json!({ "ok": ok, "tag": tag }))?;
        let digest = outcome_digest(&value)?;
        let host = self
            .cell
            .as_mut()
            .ok_or(CLOSED)?
            .complete_perform(&cmd, value);
        let evidence = self
            .proofs
            .get(&generation)
            .copied()
            .map_or(OutcomeEvidence::Resolved, |proof| {
                OutcomeEvidence::DispatchProof { proof }
            });
        let kind = Kind::Outcome {
            evidence,
            ok,
            outcome_digest: digest,
            commit_seq: self.seq,
        };
        let operation = self.op_key.ok_or("operation key")?;
        match apply_record(model, operation, generation, kind) {
            Some(ApplyStatus::Applied) => assert!(matches!(host, Ok(Some(_))), "applied {idx}"),
            Some(ApplyStatus::IdempotentDuplicate) => {
                assert!(matches!(host, Ok(None)), "dup {idx}");
            }
            None if model.is_terminal() => assert!(matches!(host, Ok(None)), "term {idx}"),
            None => assert!(host.is_err(), "conflict {idx}: {host:?}"),
        }
        Ok(())
    }

    fn authorize_next(&mut self, idx: usize) -> TestResult {
        let Some(model) = &mut self.model else {
            return Ok(());
        };
        let generation = model.active_generation();
        let next_generation = generation.saturating_add(1);
        let host = authorize_reissue(
            self.cell.as_mut().ok_or(CLOSED)?,
            &self.cmd_id,
            generation,
            next_generation,
        );
        let kind = Kind::Reconciliation {
            decision: ReconciliationDecision::AuthorizeReissue { next_generation },
            commit_seq: self.seq,
        };
        let operation = self.op_key.ok_or("operation key")?;
        let model_ok = apply_record(model, operation, generation, kind).is_some();
        assert_eq!(host.is_ok(), model_ok, "auth {idx}");
        Ok(())
    }

    fn attach_late(&mut self, idx: usize, generation: u64, ok: bool, tag: u8) -> TestResult {
        let (Some(model), Some(proof)) = (&mut self.model, self.proofs.get(&generation).copied())
        else {
            return Ok(());
        };
        let value = rv(json!({ "ok": ok, "lateTag": tag }))?;
        let digest = outcome_digest(&value)?;
        let host =
            self.cell
                .as_mut()
                .ok_or(CLOSED)?
                .record_late_outcome(&self.cmd_id, proof, ok, &value);
        let kind = Kind::Outcome {
            evidence: OutcomeEvidence::DispatchProof { proof },
            ok,
            outcome_digest: digest,
            commit_seq: self.seq,
        };
        let operation = self.op_key.ok_or("operation key")?;
        let model_ok = apply_record(model, operation, generation, kind).is_some();
        assert_eq!(host.is_ok(), model_ok, "late {idx}");
        Ok(())
    }

    fn consume_active(&mut self, idx: usize) -> TestResult {
        let Some(model) = &mut self.model else {
            return Ok(());
        };
        let generation = model.active_generation();
        let host = consume_result(self.cell.as_mut().ok_or(CLOSED)?, &self.cmd_id, generation);
        let kind = Kind::Consumed {
            commit_seq: self.seq,
        };
        let operation = self.op_key.ok_or("operation key")?;
        let model_ok = apply_record(model, operation, generation, kind).is_some();
        assert_eq!(host.is_ok(), model_ok, "consume {idx}");
        Ok(())
    }

    fn reopen(&mut self) -> TestResult {
        let mut cell = self.cell.take().ok_or(CLOSED)?;
        cell.advance_to(LogicalTime::from_millis(10));
        drop(cell);
        self.cell = Some(open_cell(&self.path)?);
        Ok(())
    }

    fn check_head(&self) -> TestResult {
        let Some(model) = &self.model else {
            return Ok(());
        };
        let host = self
            .cell
            .as_ref()
            .ok_or(CLOSED)?
            .owner()
            .read()
            .outbox_ledger(&self.cmd_id.0)?
            .ok_or("host ledger")?;
        let normal = |state: OutboxState| {
            if matches!(state, OutboxState::Consumed { .. }) {
                OutboxState::Consumed { commit_seq: 0 }
            } else {
                state
            }
        };
        assert_eq!(
            normal(host.head_projection().state),
            normal(model.head_projection().state)
        );
        assert_eq!(host.active_generation(), model.active_generation());
        Ok(())
    }

    fn finish(mut self) -> TestResult {
        let mut cell = self.cell.take().ok_or(CLOSED)?;
        cell.advance_to(LogicalTime::from_millis(10));
        drop(cell);
        check_projection_parity(&open_cell(&self.path)?, &self.cmd_id.0)
    }
}

#[test]
fn outbox_record_log_replay_equals_projected_head() {
    assert_hegel(48, |tc| {
        let steps = draw(&tc, VecOf(step_strategy(), 1..20));
        let dir = tempfile::tempdir().expect("tempdir");
        let mut replay = Replay::open(&dir.path().join("prop.sqlite")).expect("open_cell");
        for (idx, step) in steps.into_iter().enumerate() {
            replay.step(idx, step).expect("replay step");
        }
        replay.finish().expect("projection parity after reopen");
    });
}
