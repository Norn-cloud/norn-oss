#![doc = " Outbox-generation lifecycle orchestration on [`HostStore`] and [`Writer`]."]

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
use crate::store::{
    At, CommitOutcome, EffectRow, HostStore, MAIN_WORLD, OutboxCommand, SystemWrite,
};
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

fn write_result_and_run<E: SqlEngine>(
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

#[allow(
    clippy::too_many_arguments,
    reason = "replays ConsumedInput::Result fields from restore_input"
)]
pub(crate) fn restore_consumed_result<E: SqlEngine>(
    store: &mut HostStore<E>,
    record: &ExportRecord,
    position: u64,
    commit_seq: u64,
    command: &OutboxCommand,
    result: Option<&Value>,
    runs: &[crate::RunRecord],
    mismatch: &dyn Fn() -> CellError,
) -> Result<(), CellError> {
    let (head, result) = (
        crate::history::replayed_result(store, position)?.ok_or_else(mismatch)?,
        result.ok_or_else(mismatch)?,
    );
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
    #[doc = " Durably attach an external outcome verified by `proof` (`D1`)."]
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

    #[doc = " Durably record an outbox reconciliation decision (`D1`)."]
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

    #[doc = " Durably record a compensation attempt outcome (`D1`)."]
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
