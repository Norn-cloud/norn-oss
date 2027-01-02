use norn_ir::{RuntimeValue as Value, runtime_object};
use norn_kernel::world::outbox::Queue;
use norn_kernel::world::outbox_ledger::{
    ClaimClosure, OperationLedger, OutboxLedgerRefusal, OutboxRecordKind, OutcomeEvidence,
    ReconciliationDecision,
};

use super::{
    ExternalChange, KeptReport, MAX_LEASE_MILLIS, MAX_NOTE_BYTES, MAX_REPORT_BYTES,
    ReportedOutcome, Settlement, WORK, WorkRow, is_external, operation_text,
};
use crate::codec::canonical_json;
use crate::engine::{SqlEngine, SqlValue, params};
use crate::error::CellError;
use crate::outbox_generations::RestoreFence;
use crate::outbox_ledger;
use crate::read::to_i64;
use crate::store::OutboxCommand;
use crate::system::OUTBOX;
use crate::write::Writer;

fn refused(command_id: &str, generation: u64, refusal: OutboxLedgerRefusal) -> CellError {
    CellError::OutboxLedgerRefused {
        command_id: command_id.to_owned(),
        generation,
        refusal,
    }
}

const fn refuse(reason: &'static str) -> CellError {
    CellError::ComputeRefused(reason)
}

pub(super) fn bounded_report(value: &Value) -> Result<(), CellError> {
    if canonical_json(value)?.len() > MAX_REPORT_BYTES {
        return Err(refuse("external.report_too_large"));
    }
    Ok(())
}

impl<E: SqlEngine> Writer<'_, E> {
    pub(crate) fn track_external(
        &self,
        command: &OutboxCommand,
        position: Option<i64>,
    ) -> Result<(), CellError> {
        let payload = command.command.get("payload");
        let text = |name: &str| {
            payload
                .and_then(|payload| payload.get(name))
                .and_then(Value::as_str)
        };
        let connector = text("connector").ok_or_else(|| refuse("external.connector_missing"))?;
        let position = match position {
            Some(position) => position,
            None => self.conn.query_row(
                &format!("SELECT \"position\" FROM \"{OUTBOX}\" WHERE \"command_id\"=?1"),
                params![command.command_id],
                |row| row.get(0),
            )?,
        };
        self.conn.execute(
            &format!("UPDATE \"{WORK}\" SET \"left_commit\"=?1 WHERE \"command_id\"=?2 AND \"left_commit\" IS NULL"),
            params![self.commit_seq_sql()?, command.command_id],
        )?;
        self.conn.execute(
            &format!("INSERT INTO \"{WORK}\" (\"command_id\",\"generation\",\"operation\",\"connector\",\"target\",\"position\",\"changed_commit\") VALUES (?1,?2,?3,?4,?5,?6,?7)"),
            params![
                command.command_id,
                to_i64(command.generation, "generation")?,
                operation_text(self.conn, &command.command_id)?,
                connector,
                text("name").map(ToOwned::to_owned),
                position,
                self.commit_seq_sql()?
            ],
        )
    }

    pub(crate) fn apply_external(&self, change: &ExternalChange) -> Result<(), CellError> {
        self.change_external(change)?;
        match change {
            ExternalChange::Claim {
                command_id,
                generation,
                ..
            }
            | ExternalChange::Report {
                command_id,
                generation,
                ..
            }
            | ExternalChange::KeepEvidence {
                command_id,
                generation,
                ..
            }
            | ExternalChange::Settle {
                command_id,
                generation,
                ..
            } => self.conn.execute(
                &format!("UPDATE \"{WORK}\" SET \"changed_commit\"=?1 WHERE \"command_id\"=?2 AND \"generation\"=?3"),
                params![self.commit_seq_sql()?, command_id, to_i64(*generation, "generation")?],
            ),
            ExternalChange::Expire { .. } | ExternalChange::FenceAll { .. } => Ok(()),
        }
    }

    fn change_external(&self, change: &ExternalChange) -> Result<(), CellError> {
        match change {
            ExternalChange::Claim {
                command_id,
                generation,
                connector,
                service,
                responsible,
                request,
                nonce,
                token,
                expires_at,
            } => self.claim_external(
                (command_id, *generation),
                (connector, service, responsible),
                (request, nonce, token),
                *expires_at,
            ),
            ExternalChange::Expire {
                command_id,
                generation,
            } => {
                let row = self.work(command_id, *generation)?;
                if !row.unanswered() || row.running_at(self.now()) {
                    return Err(refused(
                        command_id,
                        *generation,
                        OutboxLedgerRefusal::ClaimOpen,
                    ));
                }
                self.close(&row, ClaimClosure::Expired)
            }
            ExternalChange::Report {
                command_id,
                generation,
                service,
                outcome,
                value,
            } => self.report_external(
                &self.owned(command_id, *generation, service)?,
                *outcome,
                value,
            ),
            ExternalChange::KeepEvidence {
                command_id,
                generation,
                service,
                outcome,
                value,
            } => {
                let row = self.owned(command_id, *generation, service)?;
                if !row.learns_from(*outcome) {
                    return Err(refuse("external.evidence_kept"));
                }
                self.keep(&row, "evidence", *outcome, value)?;
                self.set_work(
                    &row,
                    "evidence_commit",
                    &SqlValue::from(&self.commit_seq_sql()?),
                )
            }
            ExternalChange::Settle {
                command_id,
                generation,
                actor,
                decision,
                note,
                fenced_at,
                ..
            } => {
                if note.trim().is_empty() || note.len() > MAX_NOTE_BYTES {
                    return Err(refuse("external.settlement_note"));
                }
                if self.reader().claimed_by(command_id, actor)? {
                    return Err(refuse("external.settled_by_its_service"));
                }
                self.settle_external(
                    command_id,
                    *generation,
                    decision,
                    RestoreFence::from_optional(*fenced_at),
                )
            }
            ExternalChange::FenceAll { .. } => {
                for row in self.reader().waiting_external()? {
                    self.external_record(
                        &row.command_id,
                        row.generation,
                        RestoreFence::Unfenced,
                        |_| OutboxRecordKind::RestoreFenced {
                            commit_seq: self.commit_seq,
                        },
                    )?;
                }
                Ok(())
            }
        }
    }

    const fn now(&self) -> u64 {
        self.batch().logical_time
    }

    fn work(&self, command_id: &str, generation: u64) -> Result<WorkRow, CellError> {
        self.reader()
            .external_work(command_id, generation)?
            .ok_or_else(|| {
                refused(
                    command_id,
                    generation,
                    OutboxLedgerRefusal::UnknownGeneration,
                )
            })
    }

    fn owned(
        &self,
        command_id: &str,
        generation: u64,
        service: &str,
    ) -> Result<WorkRow, CellError> {
        let row = self.work(command_id, generation)?;
        if row.service.as_deref() != Some(service) {
            return Err(refused(
                command_id,
                generation,
                OutboxLedgerRefusal::InvalidDispatchProof,
            ));
        }
        Ok(row)
    }

    fn external_record(
        &self,
        command_id: &str,
        generation: u64,
        recorded_fence: RestoreFence,
        kind: impl FnOnce(&OperationLedger) -> OutboxRecordKind,
    ) -> Result<OperationLedger, CellError> {
        outbox_ledger::record_external(self.conn, command_id, generation, recorded_fence, kind)
    }

    fn set_work(&self, row: &WorkRow, column: &str, value: &SqlValue) -> Result<(), CellError> {
        self.conn.execute(
            &format!("UPDATE \"{WORK}\" SET \"{column}\"=?1 WHERE \"command_id\"=?2 AND \"generation\"=?3"),
            &[
                value.clone(),
                SqlValue::from(&row.command_id),
                SqlValue::from(&to_i64(row.generation, "generation")?),
            ],
        )
    }

    fn leave(&self, command_id: &str) -> Result<(), CellError> {
        self.conn.execute(
            &format!("UPDATE \"{WORK}\" SET \"left_commit\"=?1 WHERE \"command_id\"=?2 AND \"left_commit\" IS NULL"),
            params![self.commit_seq_sql()?, command_id],
        )
    }

    fn keep(
        &self,
        row: &WorkRow,
        column: &str,
        outcome: ReportedOutcome,
        value: &Value,
    ) -> Result<(), CellError> {
        bounded_report(value)?;
        let kept = canonical_json(&KeptReport {
            outcome,
            value: value.clone(),
            at: self.now(),
        })?;
        self.set_work(row, column, &SqlValue::Text(kept))
    }

    fn claim_external(
        &self,
        (command_id, generation): (&str, u64),
        (connector, service, responsible): (&str, &str, &str),
        (request, nonce, token): (&str, &str, &str),
        expires_at: u64,
    ) -> Result<(), CellError> {
        let head = self
            .reader()
            .lane_head(connector)?
            .filter(|head| head.command_id == command_id && head.generation == generation)
            .ok_or_else(|| CellError::PerformClaimNotPending {
                command_id: command_id.to_owned(),
                generation,
            })?;
        if expires_at
            .checked_sub(self.now())
            .is_none_or(|lease| lease == 0 || lease > MAX_LEASE_MILLIS)
        {
            return Err(refuse("external.lease_length"));
        }
        let _proof =
            outbox_ledger::record_dispatched(self.conn, command_id, generation, self.commit_seq)?;
        self.conn.execute(
            &format!("UPDATE \"{WORK}\" SET \"service\"=?1,\"request\"=?2,\"token\"=?3,\"expires_at\"=?4,\"responsible\"=?5,\"nonce\"=?6 WHERE \"command_id\"=?7 AND \"generation\"=?8"),
            params![service, request, token, to_i64(expires_at, "claim expiry")?, responsible, nonce, head.command_id, to_i64(generation, "generation")?],
        )
    }

    fn close(&self, row: &WorkRow, reason: ClaimClosure) -> Result<(), CellError> {
        self.external_record(
            &row.command_id,
            row.generation,
            RestoreFence::Unfenced,
            |_| OutboxRecordKind::ClaimClosed {
                reason,
                commit_seq: self.commit_seq,
            },
        )?;
        self.set_work(row, "closed", &SqlValue::from(&1_i64))
    }

    fn report_external(
        &self,
        row: &WorkRow,
        outcome: ReportedOutcome,
        value: &Value,
    ) -> Result<(), CellError> {
        if !row.running_at(self.now()) {
            return Err(refused(
                &row.command_id,
                row.generation,
                OutboxLedgerRefusal::ClaimClosed,
            ));
        }
        self.keep(row, "report", outcome, value)?;
        match outcome.settles() {
            Err(reason) => self.close(row, reason),
            Ok(ok) => {
                let recorded = runtime_object! {"ok" => ok, "value" => value};
                let digest = outbox_ledger::outcome_digest(&recorded)?;
                self.external_record(
                    &row.command_id,
                    row.generation,
                    RestoreFence::Unfenced,
                    |ledger| OutboxRecordKind::Outcome {
                        evidence: ledger
                            .active()
                            .dispatch()
                            .map_or(OutcomeEvidence::Resolved, |proof| {
                                OutcomeEvidence::DispatchProof { proof }
                            }),
                        ok,
                        outcome_digest: digest,
                        commit_seq: self.commit_seq,
                    },
                )?;
                self.finish(&row.command_id, row.generation, &recorded)
            }
        }
    }

    fn finish(&self, command_id: &str, generation: u64, outcome: &Value) -> Result<(), CellError> {
        crate::outbox_generations::write_result_and_run(
            self.conn, command_id, generation, outcome, false,
        )?;
        self.consume_result(command_id, generation)?;
        self.leave(command_id)
    }

    fn settle_external(
        &self,
        command_id: &str,
        generation: u64,
        decision: &Settlement,
        fence: RestoreFence,
    ) -> Result<(), CellError> {
        let pending = self
            .reader()
            .pending_command(command_id)?
            .filter(|row| is_external(&row.command.command))
            .ok_or_else(|| refused(command_id, generation, OutboxLedgerRefusal::Terminal))?;
        let fits = match decision {
            Settlement::NotDispatched => true,
            Settlement::Confirm { .. } => {
                pending.queue == Queue::External
                    || RestoreFence::load(self.conn, command_id)?
                        .or(fence)
                        .generation()
                        .is_some_and(|fenced_at| generation <= fenced_at)
            }
            Settlement::Reissue
            | Settlement::RequireCompensation
            | Settlement::Compensated { .. } => pending.queue == Queue::External,
        };
        if !fits {
            return Err(refused(
                command_id,
                generation,
                OutboxLedgerRefusal::QueueChanged,
            ));
        }
        let decide = |decision: ReconciliationDecision| {
            self.external_record(command_id, generation, fence, |_| {
                OutboxRecordKind::Reconciliation {
                    decision,
                    commit_seq: self.commit_seq,
                }
            })
        };
        match decision {
            Settlement::Confirm { ok, value } => {
                bounded_report(value)?;
                let recorded = runtime_object! {"ok" => *ok, "value" => value};
                let ledger = decide(ReconciliationDecision::ConfirmedOutcome {
                    ok: *ok,
                    outcome_digest: outbox_ledger::outcome_digest(&recorded)?,
                })?;
                if ledger.active_generation() == generation {
                    self.finish(command_id, generation, &recorded)?;
                }
                Ok(())
            }
            Settlement::Reissue => {
                let next = generation
                    .checked_add(1)
                    .ok_or(CellError::OutOfRange("generation"))?;
                decide(ReconciliationDecision::AuthorizeReissue {
                    next_generation: next,
                })?;
                let mut command = pending.command;
                command.generation = next;
                let Value::Object(fields) = &mut command.command else {
                    return Err(refuse("external.command_shape"));
                };
                fields.insert(
                    "generation".to_owned(),
                    norn_ir::runtime::encode(&next).map_err(CellError::Encoding)?,
                );
                self.enqueue(&command)
            }
            Settlement::RequireCompensation => {
                decide(ReconciliationDecision::RequireCompensation)?;
                self.leave(command_id)
            }
            Settlement::Compensated { ok } => {
                if outbox_ledger::load_active_ledger(self.conn, command_id)?
                    .is_none_or(|ledger| ledger.compensation().is_none())
                {
                    return Err(refused(
                        command_id,
                        generation,
                        OutboxLedgerRefusal::NotPending,
                    ));
                }
                self.record_compensation(command_id, generation, *ok, fence.generation())
            }
            Settlement::NotDispatched => {
                decide(ReconciliationDecision::NotDispatched)?;
                self.conn.execute(
                    &format!(
                        "UPDATE \"{OUTBOX}\" SET \"consumed_commit_seq\"=?1 WHERE \"command_id\"=?2"
                    ),
                    params![self.commit_seq_sql()?, command_id],
                )?;
                self.leave(command_id)
            }
        }
    }
}
