use norn_ir::RuntimeValue as Value;
use norn_kernel::world::outbox::Queue;
use norn_kernel::world::outbox_ledger::{
    ApplyStatus, DispatchProof, OutboxDigest, OutboxLedgerRefusal, ReconciliationDecision,
};

use crate::codec::canonical_json;
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlValue, params};
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::outbox_ledger;
use crate::read::{HostReader, to_i64, to_u64};
use crate::store::{At, CommitOutcome, EffectRow, HostStore, MAIN_WORLD, SystemWrite};
use crate::system::{META, OUTBOX, PERFORM_CLAIM, RUN};
use crate::write::Writer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestoreFence {
    Unfenced,
    FencedAt { generation: u64 },
}

impl RestoreFence {
    pub(crate) const fn from_optional(g: Option<u64>) -> Self {
        match g {
            Some(generation) => Self::FencedAt { generation },
            None => Self::Unfenced,
        }
    }
    pub(crate) const fn generation(self) -> Option<u64> {
        match self {
            Self::Unfenced => None,
            Self::FencedAt { generation } => Some(generation),
        }
    }
    pub(crate) const fn or(self, fallback: Self) -> Self {
        match self {
            Self::FencedAt { .. } => self,
            Self::Unfenced => fallback,
        }
    }
    pub(crate) const fn blocks(self, generation: u64) -> bool {
        matches!(self, Self::FencedAt { generation: f } if generation <= f)
    }
    pub(crate) fn load<E: SqlEngine>(conn: &E, command_id: &str) -> Result<Self, CellError> {
        let value = conn.query_optional(
            &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"=?1"),
            params![format!("restore:perform_fence:{command_id}")],
            |r| r.get_ref(0).cloned(),
        )?;
        match value {
            None => Ok(Self::Unfenced),
            Some(SqlValue::Text(raw)) => {
                let valid = !raw.is_empty()
                    && raw.bytes().all(|b| b.is_ascii_digit())
                    && (raw.len() == 1 || !raw.starts_with('0'));
                let generation = valid
                    .then(|| raw.parse::<u64>().ok())
                    .flatten()
                    .filter(|&g| g <= u64::try_from(MAX_SAFE_INTEGER).unwrap_or(u64::MAX))
                    .ok_or_else(|| CellError::LedgerCorrupt {
                        seq: 0,
                        reason: format!("invalid restore fence generation: {raw:?}"),
                    })?;
                Ok(Self::FencedAt { generation })
            }
            Some(SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_)) => {
                Err(CellError::LedgerCorrupt {
                    seq: 0,
                    reason: "invalid restore fence generation: non-text metadata value".to_owned(),
                })
            }
        }
    }
}

impl EffectRow {
    pub(crate) fn expiry_timer_id(&self) -> Option<&str> {
        match self {
            Self::Schedule { timer } => Some(&timer.timer_id),
            Self::CancelTimer { timer_id } => Some(timer_id),
            Self::Enqueue { .. }
            | Self::External { .. }
            | Self::ClaimPerform { .. }
            | Self::ReconcileOutbox { .. }
            | Self::RecordCompensation { .. }
            | Self::RecordLateOutcome { .. } => None,
        }
    }
}

fn check_outcome_matches(
    command_id: &str,
    generation: u64,
    outcome: &Value,
    ok: bool,
    digest: OutboxDigest,
) -> Result<(), CellError> {
    if outbox_ledger::outcome_digest(outcome)? != digest
        || outbox_ledger::outcome_is_ok(outcome) != ok
    {
        return Err(CellError::OutboxLedgerRefused {
            command_id: command_id.to_owned(),
            generation,
            refusal: OutboxLedgerRefusal::OutcomeDiverged,
        });
    }
    Ok(())
}

pub(crate) fn write_result_and_run<E: SqlEngine>(
    conn: &E,
    command_id: &str,
    generation: u64,
    outcome: &Value,
    only_if_empty: bool,
) -> Result<(), CellError> {
    let (encoded, gen_sql) = (canonical_json(outcome)?, to_i64(generation, "generation")?);
    conn.execute(
        &format!(
            "UPDATE \"{OUTBOX}\" SET \"result\"=?1 WHERE \"command_id\"=?2 AND \"generation\"=?3"
        ),
        params![encoded, command_id, gen_sql],
    )?;
    let attempts: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM \"{RUN}\" WHERE \"command_id\"=?1 AND \"generation\"=?2"),
        params![command_id, gen_sql],
        |r| r.get(0),
    )?;
    if only_if_empty && attempts != 0 {
        return Ok(());
    }
    let attempt = to_u64(attempts, "attempt")?
        .checked_add(1)
        .ok_or(CellError::OutOfRange("attempt"))?;
    conn.execute(
        &format!("INSERT INTO \"{RUN}\" (\"command_id\",\"generation\",\"attempt\",\"outcome\",\"consumed_commit_seq\") VALUES (?1,?2,?3,?4,NULL)"),
        params![command_id, gen_sql, to_i64(attempt, "attempt")?, encoded],
    )
}

pub(crate) fn restore_consumed_result<E: SqlEngine>(
    store: &mut HostStore<E>,
    record: &ExportRecord,
    row: &crate::export_journal::JournalResult,
    mismatch: &dyn Fn() -> CellError,
) -> Result<(), CellError> {
    let (position, commit_seq) = (row.position, row.commit_seq);
    let command = &row.command;
    let result = &row.result;
    let runs = row.runs.as_slice();
    let head = crate::history::replayed_result(store, position)?.ok_or_else(mismatch)?;
    if head.position != position || head.commit_seq != commit_seq || head.command != *command {
        return Err(mismatch());
    }
    let settled = match head.result.as_ref() {
        None => false,
        Some(existing) if existing == result => true,
        Some(_) => return Err(mismatch()),
    };
    let existing = store.read().runs(&command.command_id)?;
    if existing.iter().any(|r| !runs.contains(r)) {
        return Err(mismatch());
    }
    crate::history::restore_run_history(store, record, command, runs, &existing)?;
    let cur: Vec<_> = runs
        .iter()
        .filter(|r| r.generation == command.generation)
        .collect();
    let ok_1 = cur.len() == 1
        && cur.first().is_some_and(|r| {
            r.attempt == 1 && r.consumed_commit_seq.is_none() && &r.outcome == result
        });
    if !(ok_1 || settled && cur.is_empty()) {
        return Err(mismatch());
    }
    if !settled {
        store.conn.execute(
            &format!("UPDATE \"{OUTBOX}\" SET \"result\"=?1 WHERE \"command_id\"=?2 AND \"generation\"=?3"),
            params![canonical_json(result)?, command.command_id, to_i64(command.generation, "generation")?],
        )?;
    }
    outbox_ledger::restore_consumed_runs(
        &store.conn,
        &command.command_id,
        command.generation,
        runs,
        !settled,
    )
}

impl<E: SqlEngine> HostStore<E> {
    pub fn record_late_outcome(
        &mut self,
        scope: &str,
        logical_time: u64,
        command_id: &str,
        proof: DispatchProof,
        ok: bool,
        outcome: &Value,
    ) -> Result<CommitOutcome, CellError> {
        self.apply_system(
            &At {
                world: MAIN_WORLD,
                scope,
                logical_time,
            },
            SystemWrite::Effect(EffectRow::RecordLateOutcome {
                command_id: command_id.to_owned(),
                proof,
                ok,
                outcome: outcome.clone(),
            }),
        )
    }

    pub fn reconcile_outbox(
        &mut self,
        scope: &str,
        logical_time: u64,
        command_id: &str,
        generation: u64,
        decision: ReconciliationDecision,
        confirmed_outcome: Option<&Value>,
    ) -> Result<CommitOutcome, CellError> {
        let fenced_at = self.restore_fence(command_id)?.generation();
        let confirmed_outcome = match confirmed_outcome {
            Some(o) => Some(o.clone()),
            None if matches!(decision, ReconciliationDecision::ConfirmedOutcome { .. }) => self
                .read()
                .pending_command(command_id)?
                .filter(|r| r.command.generation == generation)
                .and_then(|r| r.result),
            None => None,
        };
        self.apply_system(
            &At {
                world: MAIN_WORLD,
                scope,
                logical_time,
            },
            SystemWrite::Effect(EffectRow::ReconcileOutbox {
                command_id: command_id.to_owned(),
                generation,
                decision,
                confirmed_outcome,
                fenced_at,
            }),
        )
    }

    pub fn record_outbox_compensation(
        &mut self,
        scope: &str,
        logical_time: u64,
        command_id: &str,
        generation: u64,
        ok: bool,
    ) -> Result<CommitOutcome, CellError> {
        let fenced_at = self.restore_fence(command_id)?.generation();
        self.apply_system(
            &At {
                world: MAIN_WORLD,
                scope,
                logical_time,
            },
            SystemWrite::Effect(EffectRow::RecordCompensation {
                command_id: command_id.to_owned(),
                generation,
                ok,
                fenced_at,
            }),
        )
    }

    pub(crate) fn pending_late_dispatch_proof(
        &self,
        command_id: &str,
        generation: u64,
    ) -> Result<Option<DispatchProof>, CellError> {
        outbox_ledger::pending_late_dispatch_proof(&self.conn, command_id, generation)
    }

    pub(crate) fn record_head_result(
        &self,
        command_id: &str,
        generation: u64,
        outcome: &Value,
    ) -> Result<bool, CellError> {
        self.write_tx(|| {
            if HostReader::new(&self.conn, &self.model)
                .head_command()?
                .is_none_or(|h| {
                    h.command.command_id != command_id || h.command.generation != generation
                })
            {
                return Ok(false);
            }
            self.store_result(command_id, generation, outcome)
        })
    }

    pub(crate) fn record_parked_in_tx(
        &self,
        command_id: &str,
        generation: u64,
        outcome: &Value,
    ) -> Result<bool, CellError> {
        if HostReader::new(&self.conn, &self.model)
            .pending_command(command_id)?
            .is_none_or(|r| {
                r.queue != Queue::Parked || r.command.generation != generation || r.result.is_some()
            })
        {
            return Ok(false);
        }
        self.store_result(command_id, generation, outcome)
    }

    fn store_result(
        &self,
        command_id: &str,
        generation: u64,
        outcome: &Value,
    ) -> Result<bool, CellError> {
        if outbox_ledger::record_active_outcome(&self.conn, command_id, generation, outcome)?
            != ApplyStatus::Applied
        {
            return Ok(false);
        }
        write_result_and_run(&self.conn, command_id, generation, outcome, false)?;
        Ok(true)
    }
}

impl<E: SqlEngine> Writer<'_, E> {
    pub(crate) fn claim_perform(&self, command_id: &str, generation: u64) -> Result<(), CellError> {
        let (gen_sql, reader) = (
            to_i64(generation, "generation")?,
            HostReader::new(self.conn, self.model),
        );
        let not_pending = || CellError::PerformClaimNotPending {
            command_id: command_id.to_owned(),
            generation,
        };
        let row = match reader.head_command()? {
            Some(h) if h.command.command_id == command_id && h.command.generation == generation => {
                h
            }
            Some(_) | None => reader
                .pending_command(command_id)?
                .filter(|r| r.queue == Queue::Parked && r.command.generation == generation)
                .ok_or_else(not_pending)?,
        };
        let claim_seq = self.conn.query_optional(
            &format!("SELECT \"commit_seq\" FROM \"{PERFORM_CLAIM}\" WHERE \"command_id\"=?1 AND \"generation\"=?2"),
            params![command_id, gen_sql],
            |c| to_u64(c.get::<i64>(0)?, "claim commit_seq"),
        )?;
        if row.queue == Queue::Parked {
            if claim_seq.is_some() {
                return Err(CellError::LedgerCorrupt {
                    seq: row.commit_seq,
                    reason: "parked outbox generation cannot carry a perform claim".to_owned(),
                });
            }
            return Err(CellError::ParkedClaimUnsupported {
                command_id: command_id.to_owned(),
                generation,
            });
        }
        if claim_seq.is_some_and(|c| c < row.commit_seq) {
            return Err(CellError::LedgerCorrupt {
                seq: row.commit_seq,
                reason: "outbox perform claim predates command enqueue".to_owned(),
            });
        }
        if row.result.is_some() {
            return Err(not_pending());
        }
        if claim_seq.is_some() {
            return Err(CellError::PerformAlreadyClaimed {
                command_id: command_id.to_owned(),
                generation,
            });
        }
        let _ =
            outbox_ledger::record_dispatched(self.conn, command_id, generation, self.commit_seq)?;
        self.conn.execute(
            &format!("INSERT INTO \"{PERFORM_CLAIM}\" (\"command_id\",\"generation\",\"commit_seq\") VALUES (?1,?2,?3)"),
            params![command_id, gen_sql, self.commit_seq_sql()?],
        )
    }

    pub(crate) fn reconcile_outbox(
        &self,
        command_id: &str,
        generation: u64,
        decision: ReconciliationDecision,
        confirmed: Option<&Value>,
        fenced_at: Option<u64>,
    ) -> Result<(), CellError> {
        if decision == ReconciliationDecision::NotDispatched {
            return Err(CellError::OutboxLedgerRefused {
                command_id: command_id.to_owned(),
                generation,
                refusal: OutboxLedgerRefusal::QueueChanged,
            });
        }
        let mut payload = None;
        if let ReconciliationDecision::ConfirmedOutcome { ok, outcome_digest } = decision {
            if let Some(o) = confirmed {
                check_outcome_matches(command_id, generation, o, ok, outcome_digest)?;
                payload = Some(o);
            } else if let Some(pending) = HostReader::new(self.conn, self.model)
                .pending_command(command_id)?
                .filter(|r| r.command.generation == generation)
            {
                let existing =
                    pending
                        .result
                        .as_ref()
                        .ok_or_else(|| CellError::OutboxLedgerRefused {
                            command_id: command_id.to_owned(),
                            generation,
                            refusal: OutboxLedgerRefusal::NotPending,
                        })?;
                check_outcome_matches(command_id, generation, existing, ok, outcome_digest)?;
            }
        }
        if outbox_ledger::record_reconciliation(
            self.conn,
            command_id,
            generation,
            decision,
            self.commit_seq,
            RestoreFence::from_optional(fenced_at),
        )? && let Some(o) = payload
        {
            self.project_active_outcome(command_id, generation, o)?;
        }
        Ok(())
    }

    pub(crate) fn record_late_outcome(
        &self,
        command_id: &str,
        proof: DispatchProof,
        ok: bool,
        outcome: &Value,
    ) -> Result<(), CellError> {
        if outbox_ledger::record_outcome_with_proof(self.conn, command_id, proof, ok, outcome)? {
            self.project_active_outcome(command_id, proof.generation, outcome)?;
        }
        Ok(())
    }

    pub(crate) fn refuse_external(
        &self,
        command_id: &str,
        generation: u64,
    ) -> Result<(), CellError> {
        if outbox_ledger::load_active_ledger(self.conn, command_id)?
            .is_some_and(|ledger| ledger.queue() == Queue::External)
        {
            return Err(CellError::OutboxLedgerRefused {
                command_id: command_id.to_owned(),
                generation,
                refusal: OutboxLedgerRefusal::QueueChanged,
            });
        }
        Ok(())
    }

    fn project_active_outcome(
        &self,
        command_id: &str,
        generation: u64,
        outcome: &Value,
    ) -> Result<(), CellError> {
        if HostReader::new(self.conn, self.model)
            .pending_command(command_id)?
            .is_some_and(|r| r.command.generation == generation && r.result.is_none())
        {
            write_result_and_run(self.conn, command_id, generation, outcome, true)?;
        }
        Ok(())
    }

    pub(crate) fn record_compensation(
        &self,
        command_id: &str,
        generation: u64,
        ok: bool,
        fenced_at: Option<u64>,
    ) -> Result<(), CellError> {
        if outbox_ledger::record_compensation(
            self.conn,
            command_id,
            generation,
            ok,
            self.commit_seq,
            RestoreFence::from_optional(fenced_at),
        )? {
            self.conn.execute(
                &format!("UPDATE \"{OUTBOX}\" SET \"consumed_commit_seq\"=?1 WHERE \"command_id\"=?2 AND \"consumed_commit_seq\" IS NULL"),
                params![self.commit_seq_sql()?, command_id],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[cfg(feature = "native")]
mod tests {
    use norn_ir::{RuntimeValue as Value, runtime_object};
    use norn_kernel::world::outbox::Queue;
    use norn_kernel::world::outbox_ledger::{
        DispatchProof, OutboxLedgerRefusal, ReconciliationDecision,
    };
    use norn_testkit::hegel::generators as gs;
    use norn_testkit::{assert_hegel, finite};

    use super::{
        RestoreFence, check_outcome_matches, restore_consumed_result, write_result_and_run,
    };
    use crate::engine::{MAX_SAFE_INTEGER, NativeEngine, SqlEngine, params};
    use crate::error::CellError;
    use crate::export::ExportRecord;
    use crate::export_journal::JournalResult;
    use crate::model::Model;
    use crate::outbox_ledger;
    use crate::read::RunRecord;
    use crate::store::{
        At, CommitBatch, EffectRow, HostStore, MAIN_WORLD, OutboxCommand, SystemWrite, TimerEntry,
    };
    use crate::system::{META, OUTBOX, PERFORM_CLAIM, RUN};

    const SCOPE: &str = "org_demo/dev";

    #[derive(Clone, Copy)]
    enum TargetKind {
        Fifo,
        SettledFifo,
        Parked,
        Missing,
    }

    #[derive(Clone, Copy)]
    enum ClaimPosition {
        Before,
        At,
        After,
    }

    #[derive(Clone, Copy)]
    enum StoredResult {
        None,
        Same,
        Different,
    }

    #[derive(Clone, Copy)]
    enum DecisionKind {
        ConfirmedOutcome,
        AuthorizeReissue,
        RequireCompensation,
    }

    #[derive(Clone, Copy)]
    enum RestorePerturbation {
        CommitSeqChanged,
        CommandChanged,
        RunsEmptyUnsettled,
        RunAttemptNotOne,
        RunAlreadyConsumed,
        RunOutcomeDiffers,
        StoredResultDiffers,
        SettledWithBadRun,
        MissingExistingRun,
    }

    impl RestorePerturbation {
        const ALL: [Self; 9] = [
            Self::CommitSeqChanged,
            Self::CommandChanged,
            Self::RunsEmptyUnsettled,
            Self::RunAttemptNotOne,
            Self::RunAlreadyConsumed,
            Self::RunOutcomeDiffers,
            Self::StoredResultDiffers,
            Self::SettledWithBadRun,
            Self::MissingExistingRun,
        ];
    }

    fn open_empty() -> Result<HostStore<NativeEngine>, CellError> {
        HostStore::open_in_memory(Model::from_definitions(&[], &[])?)
    }

    fn make_command(command_id: &str, generation: u64, queue: Queue) -> OutboxCommand {
        let function = match queue {
            Queue::Fifo => "pay.charge",
            Queue::Parked | Queue::External => "norn.decision",
        };
        OutboxCommand {
            enqueue_position: None,
            command_id: command_id.to_owned(),
            generation,
            idempotency_key: format!("idem-{command_id}-{generation}"),
            deadline: None,
            command: runtime_object! {
                "payload" => runtime_object! {
                    "kind" => "perform",
                    "function" => function,
                    "functionVersion" => "1"
                }
            },
        }
    }

    fn enqueue(
        store: &mut HostStore<NativeEngine>,
        time: u64,
        command: OutboxCommand,
    ) -> Result<u64, CellError> {
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: SCOPE.to_owned(),
            logical_time: time,
            effects: vec![EffectRow::Enqueue { command }],
            ..CommitBatch::default()
        };
        let outcome = store.commit_probed_unchecked(&batch, &mut |_| Ok(()))?;
        Ok(outcome.receipt().body.commit_seq)
    }

    fn claim(
        store: &mut HostStore<NativeEngine>,
        time: u64,
        command_id: &str,
        generation: u64,
    ) -> Result<u64, CellError> {
        let at = At {
            world: MAIN_WORLD,
            scope: SCOPE,
            logical_time: time,
        };
        let write = SystemWrite::Effect(EffectRow::ClaimPerform {
            command_id: command_id.to_owned(),
            generation,
        });
        let outcome = store.apply_system(&at, write)?;
        Ok(outcome.receipt().body.commit_seq)
    }

    fn set_outbox_result(
        store: &HostStore<NativeEngine>,
        command_id: &str,
        value: &Value,
    ) -> Result<(), CellError> {
        let encoded = crate::codec::canonical_json(value)?;
        store.conn.execute(
            &format!(
                "UPDATE \"{OUTBOX}\" SET \"result\"=?1 WHERE \"command_id\"=?2 AND \"generation\"=0"
            ),
            params![encoded, command_id],
        )
    }

    fn seed_stored_result(
        store: &HostStore<NativeEngine>,
        command_id: &str,
        stored: StoredResult,
        same: &Value,
        different: &Value,
    ) -> Result<(), CellError> {
        match stored {
            StoredResult::None => Ok(()),
            StoredResult::Same => set_outbox_result(store, command_id, same),
            StoredResult::Different => set_outbox_result(store, command_id, different),
        }
    }

    fn canonical_safe_generation(raw: &str) -> Option<u64> {
        let max = u64::try_from(MAX_SAFE_INTEGER).unwrap_or(0);
        raw.parse::<u64>()
            .ok()
            .filter(|&n| n <= max && n.to_string() == raw)
    }

    fn check_fence_text(store: &HostStore<NativeEngine>, raw: &str) {
        let write = store.conn.execute(
            &format!("INSERT OR REPLACE INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
            params!["restore:perform_fence:prop", raw],
        );
        assert!(write.is_ok(), "meta write failed for {raw:?}");
        let loaded = RestoreFence::load(&store.conn, "prop");
        match canonical_safe_generation(raw) {
            Some(expected) => {
                let want = RestoreFence::FencedAt {
                    generation: expected,
                };
                assert!(matches!(loaded, Ok(got) if got == want), "{raw:?}");
            }
            None => assert!(
                matches!(loaded, Err(CellError::LedgerCorrupt { .. })),
                "{raw:?}"
            ),
        }
    }

    fn setup_restore_case(
        ok_val: &Value,
    ) -> Result<(HostStore<NativeEngine>, ExportRecord, JournalResult), CellError> {
        let mut store = open_empty()?;
        let seq = enqueue(&mut store, 10, make_command("r1", 0, Queue::Fifo))?;
        let head = store
            .read()
            .pending_command("r1")?
            .ok_or_else(|| CellError::Encoding("missing r1".to_owned()))?;
        let record = store
            .export_record(seq)?
            .ok_or_else(|| CellError::Encoding("missing export record".to_owned()))?;
        let run = RunRecord {
            command_id: "r1".to_owned(),
            generation: 0,
            attempt: 1,
            outcome: ok_val.clone(),
            consumed_commit_seq: None,
        };
        let row = JournalResult {
            position: head.position,
            commit_seq: head.commit_seq,
            command: head.command,
            result: ok_val.clone(),
            runs: vec![run],
        };
        Ok((store, record, row))
    }

    fn apply_perturbation(
        store: &HostStore<NativeEngine>,
        row: &mut JournalResult,
        perturbation: RestorePerturbation,
        ok_val: &Value,
        other_val: &Value,
    ) -> Result<(), CellError> {
        match perturbation {
            RestorePerturbation::CommitSeqChanged => {
                row.commit_seq = row.commit_seq.saturating_add(1);
            }
            RestorePerturbation::CommandChanged => {
                "different".clone_into(&mut row.command.idempotency_key);
            }
            RestorePerturbation::RunsEmptyUnsettled => row.runs.clear(),
            RestorePerturbation::RunAttemptNotOne => {
                if let Some(first) = row.runs.first_mut() {
                    first.attempt = 2;
                }
            }
            RestorePerturbation::RunAlreadyConsumed => {
                let encoded = crate::codec::canonical_json(ok_val)?;
                store.conn.execute(
                    &format!("INSERT INTO \"{RUN}\" (\"command_id\",\"generation\",\"attempt\",\"outcome\",\"consumed_commit_seq\") VALUES ('r1',0,1,?1,9)"),
                    params![encoded],
                )?;
                if let Some(first) = row.runs.first_mut() {
                    first.consumed_commit_seq = Some(9);
                }
            }
            RestorePerturbation::RunOutcomeDiffers => {
                if let Some(first) = row.runs.first_mut() {
                    other_val.clone_into(&mut first.outcome);
                }
            }
            RestorePerturbation::StoredResultDiffers => {
                set_outbox_result(store, "r1", other_val)?;
            }
            RestorePerturbation::SettledWithBadRun => {
                set_outbox_result(store, "r1", ok_val)?;
                if let Some(first) = row.runs.first_mut() {
                    other_val.clone_into(&mut first.outcome);
                }
            }
            RestorePerturbation::MissingExistingRun => {
                write_result_and_run(&store.conn, "r1", 0, ok_val, false)?;
                row.runs.clear();
            }
        }
        Ok(())
    }

    #[test]
    fn restore_fence_state_generation_law() {
        let fences = [
            RestoreFence::Unfenced,
            RestoreFence::FencedAt { generation: 0 },
            RestoreFence::FencedAt { generation: 1 },
            RestoreFence::FencedAt { generation: 2 },
        ];
        let domain = fences
            .into_iter()
            .flat_map(|fence| (0_u64..=3).map(move |candidate| (fence, candidate)));
        finite::check_property(domain, |(fence, candidate)| {
            let expected = match fence {
                RestoreFence::Unfenced => None,
                RestoreFence::FencedAt { generation } => Some(generation),
            };
            assert_eq!(fence.generation(), expected);
            assert_eq!(
                fence.blocks(candidate),
                expected.is_some_and(|f| candidate <= f)
            );
        });
    }

    #[test]
    fn restore_fence_text_roundtrip_property() -> Result<(), CellError> {
        let store = open_empty()?;
        assert_eq!(
            RestoreFence::load(&store.conn, "unset")?,
            RestoreFence::Unfenced
        );
        store.conn.execute(
            &format!("INSERT OR REPLACE INTO \"{META}\" (\"key\",\"value\") VALUES (?1,X'37')"),
            params!["restore:perform_fence:blobval"],
        )?;
        assert!(matches!(
            RestoreFence::load(&store.conn, "blobval"),
            Err(CellError::LedgerCorrupt { .. })
        ));

        let max = u64::try_from(MAX_SAFE_INTEGER).unwrap_or(0);
        let max_text = max.to_string();
        let over_text = max.saturating_add(1).to_string();
        for boundary in ["", "0", "00", "01", "1a", &max_text, &over_text] {
            check_fence_text(&store, boundary);
        }

        assert_hegel(64, |tc| {
            let raw = match tc.draw(gs::integers::<u8>().max_value(4)) {
                0 => tc.draw(gs::integers::<u64>().max_value(max)).to_string(),
                1 => tc
                    .draw(gs::integers::<u64>().min_value(max.saturating_add(1)))
                    .to_string(),
                2 => format!("0{}", tc.draw(gs::integers::<u64>().max_value(max))),
                3 => format!("{}a", tc.draw(gs::integers::<u64>().max_value(999))),
                _ => tc.draw(gs::text().max_size(32)),
            };
            check_fence_text(&store, &raw);
        });
        Ok(())
    }

    #[test]
    fn effect_row_expiry_timer_id_law() -> Result<(), CellError> {
        let operation = outbox_ledger::operation_key_for_cell(None, "c1")?;
        let proof = DispatchProof {
            operation,
            generation: 0,
            claim_commit_seq: 1,
        };
        let rows = [
            (
                EffectRow::Schedule {
                    timer: TimerEntry {
                        timer_id: "t-sched".to_owned(),
                        due: 100,
                        timer: runtime_object! {},
                    },
                },
                Some("t-sched"),
            ),
            (
                EffectRow::CancelTimer {
                    timer_id: "t-cancel".to_owned(),
                },
                Some("t-cancel"),
            ),
            (
                EffectRow::Enqueue {
                    command: make_command("c1", 0, Queue::Fifo),
                },
                None,
            ),
            (
                EffectRow::ClaimPerform {
                    command_id: "c1".to_owned(),
                    generation: 0,
                },
                None,
            ),
            (
                EffectRow::ReconcileOutbox {
                    command_id: "c1".to_owned(),
                    generation: 0,
                    decision: ReconciliationDecision::RequireCompensation,
                    confirmed_outcome: None,
                    fenced_at: None,
                },
                None,
            ),
            (
                EffectRow::RecordCompensation {
                    command_id: "c1".to_owned(),
                    generation: 0,
                    ok: true,
                    fenced_at: None,
                },
                None,
            ),
            (
                EffectRow::RecordLateOutcome {
                    command_id: "c1".to_owned(),
                    proof,
                    ok: true,
                    outcome: runtime_object! { "ok" => true },
                },
                None,
            ),
        ];
        finite::check_property(rows, |(row, expected)| {
            assert_eq!(row.expiry_timer_id(), expected);
        });
        Ok(())
    }

    #[test]
    fn outcome_match_property() {
        assert_hegel(32, |tc| {
            let num = tc.draw(gs::integers::<i64>());
            let note = tc.draw(gs::text().max_size(16));
            let ok_val = runtime_object! { "ok" => true, "v" => num, "n" => note.as_str() };
            let err_val = runtime_object! { "ok" => false, "v" => num, "n" => note.as_str() };
            let ok_digest = outbox_ledger::outcome_digest(&ok_val).expect("ok digest");
            let err_digest = outbox_ledger::outcome_digest(&err_val).expect("err digest");
            let domain = [false, true].into_iter().flat_map(|actual_ok| {
                [false, true].into_iter().flat_map(move |claimed_ok| {
                    [false, true]
                        .into_iter()
                        .map(move |digest_ok| (actual_ok, claimed_ok, digest_ok))
                })
            });
            finite::check_property(domain, |(actual_ok, claimed_ok, digest_ok)| {
                let value = if actual_ok { &ok_val } else { &err_val };
                let digest = if actual_ok == digest_ok {
                    ok_digest
                } else {
                    err_digest
                };
                let result = check_outcome_matches("c1", 0, value, claimed_ok, digest);
                if claimed_ok == actual_ok && digest_ok {
                    assert!(result.is_ok());
                } else {
                    assert!(matches!(
                        result,
                        Err(CellError::OutboxLedgerRefused {
                            refusal: OutboxLedgerRefusal::OutcomeDiverged,
                            ..
                        })
                    ));
                }
            });
        });
    }

    #[test]
    fn write_result_and_parked_recording_laws() -> Result<(), CellError> {
        let v1 = runtime_object! { "ok" => true, "step" => 1_i64 };
        let v2 = runtime_object! { "ok" => true, "step" => 2_i64 };

        let run_cases = [false, true].into_iter().flat_map(|seeded| {
            [false, true]
                .into_iter()
                .map(move |only_if_empty| (seeded, only_if_empty))
        });
        finite::check_oracle(
            run_cases,
            |(seeded, only_if_empty)| -> Result<(), CellError> {
                let mut store = open_empty()?;
                enqueue(&mut store, 10, make_command("f1", 0, Queue::Fifo))?;
                if seeded {
                    write_result_and_run(&store.conn, "f1", 0, &v1, false)?;
                }
                write_result_and_run(&store.conn, "f1", 0, &v2, only_if_empty)?;
                let expected = if seeded && !only_if_empty { 2 } else { 1 };
                assert_eq!(store.read().runs("f1")?.len(), expected);
                Ok(())
            },
        )?;

        let parked_cases = [Queue::Fifo, Queue::Parked].into_iter().flat_map(|queue| {
            [false, true].into_iter().flat_map(move |gen_match| {
                [false, true]
                    .into_iter()
                    .map(move |settled| (queue, gen_match, settled))
            })
        });
        finite::check_oracle(parked_cases, |(queue, gen_match, settled)| {
            let mut store = open_empty()?;
            enqueue(&mut store, 10, make_command("cmd", 0, queue))?;
            if settled {
                if queue == Queue::Parked {
                    assert!(store.record_parked_in_tx("cmd", 0, &v1)?);
                } else {
                    write_result_and_run(&store.conn, "cmd", 0, &v1, false)?;
                }
            }
            let req_gen = u64::from(!gen_match);
            let recorded = store.record_parked_in_tx("cmd", req_gen, &v2)?;
            let should_record = queue == Queue::Parked && gen_match && !settled;
            assert_eq!(recorded, should_record);
            if should_record {
                assert_eq!(
                    store.read().pending_command("cmd")?.and_then(|p| p.result),
                    Some(v2.clone())
                );
                assert_eq!(store.read().runs("cmd")?.len(), 1);
                assert!(!store.store_result("cmd", 0, &v2)?);
                assert_eq!(store.read().runs("cmd")?.len(), 1);
            }
            Ok(())
        })
    }

    #[test]
    fn claim_perform_eligibility_and_order_laws() -> Result<(), CellError> {
        let targets = [
            TargetKind::Fifo,
            TargetKind::SettledFifo,
            TargetKind::Parked,
            TargetKind::Missing,
        ];
        let settled_val = runtime_object! { "ok" => true, "v" => 1_i64 };
        let cases = targets
            .into_iter()
            .flat_map(|target| [false, true].into_iter().map(move |gm| (target, gm)));
        finite::check_oracle(cases, |(target, gen_match)| -> Result<(), CellError> {
            let mut store = open_empty()?;
            let seq_f = enqueue(&mut store, 10, make_command("f", 0, Queue::Fifo))?;
            enqueue(&mut store, 11, make_command("p", 0, Queue::Parked))?;
            if matches!(target, TargetKind::SettledFifo) {
                set_outbox_result(&store, "f", &settled_val)?;
            }
            let id = match target {
                TargetKind::Fifo | TargetKind::SettledFifo => "f",
                TargetKind::Parked => "p",
                TargetKind::Missing => "missing",
            };
            let result = claim(&mut store, 12, id, u64::from(!gen_match));
            match (target, gen_match) {
                (TargetKind::Fifo, true) => assert!(matches!(result, Ok(seq) if seq > seq_f)),
                (TargetKind::Parked, true) => {
                    assert!(matches!(
                        result,
                        Err(CellError::ParkedClaimUnsupported { .. })
                    ));
                }
                (
                    TargetKind::Fifo
                    | TargetKind::SettledFifo
                    | TargetKind::Parked
                    | TargetKind::Missing,
                    false,
                )
                | (TargetKind::SettledFifo | TargetKind::Missing, true) => {
                    assert!(matches!(
                        result,
                        Err(CellError::PerformClaimNotPending { .. })
                    ));
                }
            }
            Ok(())
        })?;

        let positions = [
            ClaimPosition::Before,
            ClaimPosition::At,
            ClaimPosition::After,
        ];
        finite::check_oracle(positions, |pos| -> Result<(), CellError> {
            let mut store = open_empty()?;
            let seq_f = enqueue(&mut store, 10, make_command("f", 0, Queue::Fifo))?;
            let claim_seq = claim(&mut store, 11, "f", 0)?;
            let stored_seq = match pos {
                ClaimPosition::Before => seq_f.saturating_sub(1),
                ClaimPosition::At => seq_f,
                ClaimPosition::After => claim_seq,
            };
            store.conn.execute(
                &format!("UPDATE \"{PERFORM_CLAIM}\" SET \"commit_seq\"=?1 WHERE \"command_id\"='f' AND \"generation\"=0"),
                params![i64::try_from(stored_seq).unwrap_or(0)],
            )?;
            let second = claim(&mut store, 12, "f", 0);
            match pos {
                ClaimPosition::Before => {
                    assert!(matches!(second, Err(CellError::LedgerCorrupt { .. })));
                }
                ClaimPosition::At | ClaimPosition::After => {
                    assert!(matches!(
                        second,
                        Err(CellError::PerformAlreadyClaimed { .. })
                    ));
                }
            }
            Ok(())
        })
    }

    #[test]
    fn restore_consumed_result_perturbation_and_idempotence_laws() -> Result<(), CellError> {
        let mismatch = || CellError::Encoding("mismatch".to_owned());
        let ok_val = runtime_object! { "ok" => true, "v" => 10_i64 };
        let other_val = runtime_object! { "ok" => true, "v" => 20_i64 };

        let (mut store, record, row) = setup_restore_case(&ok_val)?;
        restore_consumed_result(&mut store, &record, &row, &mismatch)?;
        let once_result = store.read().pending_command("r1")?.and_then(|p| p.result);
        let once_runs = store.read().runs("r1")?;
        assert_eq!(once_result, Some(ok_val.clone()));
        assert_eq!(once_runs, row.runs);
        restore_consumed_result(&mut store, &record, &row, &mismatch)?;
        assert_eq!(
            store.read().pending_command("r1")?.and_then(|p| p.result),
            once_result
        );
        assert_eq!(store.read().runs("r1")?, once_runs);

        let (mut store, record, mut settled_legacy) = setup_restore_case(&ok_val)?;
        set_outbox_result(&store, "r1", &ok_val)?;
        settled_legacy.runs.clear();
        restore_consumed_result(&mut store, &record, &settled_legacy, &mismatch)?;

        finite::check_oracle(RestorePerturbation::ALL, |perturbation| {
            let (mut store, record, mut row) = setup_restore_case(&ok_val)?;
            apply_perturbation(&store, &mut row, perturbation, &ok_val, &other_val)?;
            let result = restore_consumed_result(&mut store, &record, &row, &mismatch);
            assert!(matches!(result, Err(CellError::Encoding(msg)) if msg == "mismatch"));
            Ok(())
        })
    }

    #[test]
    fn reconcile_outbox_decision_matrix_law() -> Result<(), CellError> {
        let ok_val = runtime_object! { "ok" => true, "v" => 1_i64 };
        let other_val = runtime_object! { "ok" => true, "v" => 2_i64 };
        let ok_digest = outbox_ledger::outcome_digest(&ok_val)?;
        let decisions = [
            DecisionKind::ConfirmedOutcome,
            DecisionKind::AuthorizeReissue,
            DecisionKind::RequireCompensation,
        ];
        let stored_states = [
            StoredResult::None,
            StoredResult::Same,
            StoredResult::Different,
        ];
        let cases = decisions.into_iter().flat_map(|decision_kind| {
            stored_states.into_iter().flat_map(move |stored| {
                [false, true]
                    .into_iter()
                    .map(move |gen_match| (decision_kind, stored, gen_match))
            })
        });
        finite::check_oracle(
            cases,
            |(kind, stored, gen_match)| -> Result<(), CellError> {
                let mut store = open_empty()?;
                enqueue(&mut store, 10, make_command("c", 0, Queue::Fifo))?;
                claim(&mut store, 11, "c", 0)?;
                seed_stored_result(&store, "c", stored, &ok_val, &other_val)?;
                let decision = match kind {
                    DecisionKind::ConfirmedOutcome => ReconciliationDecision::ConfirmedOutcome {
                        ok: true,
                        outcome_digest: ok_digest,
                    },
                    DecisionKind::AuthorizeReissue => {
                        ReconciliationDecision::AuthorizeReissue { next_generation: 1 }
                    }
                    DecisionKind::RequireCompensation => {
                        ReconciliationDecision::RequireCompensation
                    }
                };
                let req_gen = u64::from(!gen_match);
                let res = store.reconcile_outbox(SCOPE, 12, "c", req_gen, decision, None);
                if !gen_match {
                    assert!(matches!(
                        res,
                        Err(CellError::OutboxLedgerRefused {
                            refusal: OutboxLedgerRefusal::UnknownGeneration,
                            ..
                        })
                    ));
                    return Ok(());
                }
                match (kind, stored) {
                    (DecisionKind::ConfirmedOutcome, StoredResult::None) => assert!(matches!(
                        res,
                        Err(CellError::OutboxLedgerRefused {
                            refusal: OutboxLedgerRefusal::NotPending,
                            ..
                        })
                    )),
                    (DecisionKind::ConfirmedOutcome, StoredResult::Different) => assert!(matches!(
                        res,
                        Err(CellError::OutboxLedgerRefused {
                            refusal: OutboxLedgerRefusal::OutcomeDiverged,
                            ..
                        })
                    )),
                    (DecisionKind::ConfirmedOutcome, StoredResult::Same) => {
                        let rec = store
                            .export_record(res?.receipt().body.commit_seq)?
                            .ok_or_else(|| CellError::Encoding("missing record".to_owned()))?;
                        assert!(matches!(
                            rec.batch.effects.first(),
                            Some(EffectRow::ReconcileOutbox {
                                confirmed_outcome: Some(val),
                                ..
                            }) if val == &ok_val
                        ));
                    }
                    (
                        DecisionKind::AuthorizeReissue | DecisionKind::RequireCompensation,
                        StoredResult::None | StoredResult::Same | StoredResult::Different,
                    ) => {
                        let rec = store
                            .export_record(res?.receipt().body.commit_seq)?
                            .ok_or_else(|| CellError::Encoding("missing record".to_owned()))?;
                        assert!(matches!(
                            rec.batch.effects.first(),
                            Some(EffectRow::ReconcileOutbox {
                                confirmed_outcome: None,
                                ..
                            })
                        ));
                    }
                }
                Ok(())
            },
        )
    }

    #[test]
    fn reconcile_outbox_direct_stored_result_law() -> Result<(), CellError> {
        let ok_val = runtime_object! { "ok" => true, "v" => 1_i64 };
        let other_val = runtime_object! { "ok" => true, "v" => 2_i64 };
        let ok_digest = outbox_ledger::outcome_digest(&ok_val)?;
        let stored_states = [
            StoredResult::None,
            StoredResult::Same,
            StoredResult::Different,
        ];
        finite::check_oracle(stored_states, |stored| -> Result<(), CellError> {
            let mut store = open_empty()?;
            enqueue(&mut store, 10, make_command("c", 0, Queue::Fifo))?;
            claim(&mut store, 11, "c", 0)?;
            seed_stored_result(&store, "c", stored, &ok_val, &other_val)?;
            let at = At {
                world: MAIN_WORLD,
                scope: SCOPE,
                logical_time: 12,
            };
            let write = SystemWrite::Effect(EffectRow::ReconcileOutbox {
                command_id: "c".to_owned(),
                generation: 0,
                decision: ReconciliationDecision::ConfirmedOutcome {
                    ok: true,
                    outcome_digest: ok_digest,
                },
                confirmed_outcome: None,
                fenced_at: None,
            });
            let res = store.apply_system(&at, write);
            match stored {
                StoredResult::Same => assert!(res.is_ok()),
                StoredResult::None => assert!(matches!(
                    res,
                    Err(CellError::OutboxLedgerRefused {
                        refusal: OutboxLedgerRefusal::NotPending,
                        ..
                    })
                )),
                StoredResult::Different => assert!(matches!(
                    res,
                    Err(CellError::OutboxLedgerRefused {
                        refusal: OutboxLedgerRefusal::OutcomeDiverged,
                        ..
                    })
                )),
            }
            Ok(())
        })
    }

    #[test]
    fn late_outcome_projection_and_compensation_laws() -> Result<(), CellError> {
        let ok_val = runtime_object! { "ok" => true, "v" => 1_i64 };
        let other_val = runtime_object! { "ok" => true, "v" => 2_i64 };

        let stored_states = [
            StoredResult::None,
            StoredResult::Same,
            StoredResult::Different,
        ];
        finite::check_oracle(stored_states, |stored| -> Result<(), CellError> {
            let mut store = open_empty()?;
            enqueue(&mut store, 10, make_command("c", 0, Queue::Fifo))?;
            claim(&mut store, 11, "c", 0)?;
            let proof = store
                .read()
                .outbox_ledger("c")?
                .and_then(|l| l.active().dispatch())
                .ok_or_else(|| CellError::Encoding("missing dispatch proof".to_owned()))?;
            seed_stored_result(&store, "c", stored, &ok_val, &other_val)?;
            let _outcome = store.record_late_outcome(SCOPE, 12, "c", proof, true, &ok_val)?;
            let (expected_result, expected_runs) = match stored {
                StoredResult::None => (Some(ok_val.clone()), 1),
                StoredResult::Same => (Some(ok_val.clone()), 0),
                StoredResult::Different => (Some(other_val.clone()), 0),
            };
            assert_eq!(
                store.read().pending_command("c")?.and_then(|p| p.result),
                expected_result
            );
            assert_eq!(store.read().runs("c")?.len(), expected_runs);
            Ok(())
        })?;

        finite::check_oracle([false, true], |ok| {
            let mut store = open_empty()?;
            enqueue(&mut store, 10, make_command("c", 0, Queue::Fifo))?;
            claim(&mut store, 11, "c", 0)?;
            let _outcome = store.reconcile_outbox(
                SCOPE,
                12,
                "c",
                0,
                ReconciliationDecision::RequireCompensation,
                None,
            )?;
            let _outcome = store.record_outbox_compensation(SCOPE, 13, "c", 0, ok)?;
            assert_eq!(store.read().pending_command("c")?.is_none(), ok);
            Ok(())
        })
    }
}
