use hkdf::Hkdf;
use norn_ir::RuntimeValue as Value;
use norn_kernel::world::outbox::{OutboxState, Queue};
use norn_kernel::world::outbox_ledger::{
    GenerationRecord, OperationLedger, OutboxRecord, OutboxRecordKind,
};
use serde::Serialize;
use transparency_sha2::{Digest as _, Sha256};

use super::{
    ExternalChange, KeptReport, MAX_LEASE_MILLIS, ReportedOutcome, Settlement, WorkRow,
    is_external, operation_text, record::bounded_report,
};
use crate::codec::canonical_json;
use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::host::SqliteCell;
use crate::read::{HostReader, PendingCommand, to_i64};
use crate::store::{At, CommitOutcome, HostStore, MAIN_WORLD, SystemWrite};
use crate::system::OUTBOX;

const TOKEN_DOMAIN: &[u8] = b"norn.external.claim/1";
const TOKEN_DIGEST_DOMAIN: &[u8] = b"norn.external.token/1";
const REQUEST_DOMAIN: &[u8] = b"norn.external.request/1";
const REVISION_DOMAIN: &[u8] = b"norn.external.revision/1";

macro_rules! desk_types {
    ($( pub struct $name:ident { $( pub $field:ident : $type:ty ),* $(,)? } )*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name { $( pub $field: $type ),* }
    )*};
}

desk_types! {
    pub struct ExternalClaim {
        pub token: String,
        pub operation_key: String,
        pub connector: String,
        pub operation: Value,
        pub doctype: Value,
        pub name: Value,
        pub fields: Value,
        pub expires_at: u64,
    }
    pub struct ExternalEntry {
        pub operation_key: String,
        pub generation: u64,
        pub revision: String,
        pub connector: String,
        pub target: Option<String>,
        pub stage: ExternalStage,
        pub service: Option<String>,
        pub expires_at: Option<u64>,
        pub report: Option<KeptReport>,
        pub evidence: Option<KeptReport>,
        pub attempts: Vec<ExternalAttempt>,
    }
    pub struct ExternalList {
        pub work: Vec<ExternalEntry>,
        pub compensating: Vec<ExternalEntry>,
        pub earlier: Vec<ExternalEntry>,
    }
    pub struct ExternalAttempt {
        pub generation: u64,
        pub service: Option<String>,
        pub report: Option<KeptReport>,
        pub evidence: Option<KeptReport>,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalStage {
    Waiting,
    Claimed,
    NeedsSettlement,
    NeedsCompensation,
    NotServed,
}

#[derive(Debug, Clone, Copy)]
pub struct ClaimRequest<'a> {
    pub connector: &'a str,
    pub service: &'a str,
    pub responsible: &'a str,
    pub nonce: [u8; 16],
    pub request_key: &'a str,
    pub lease_millis: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClaimAnswer {
    Claimed(Box<ExternalClaim>),
    Empty,
    Busy { until: u64 },
    NeedsSettlement,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportAnswer {
    Recorded { at: u64, repeated: bool },
    Differs,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettleAnswer {
    Settled { at: u64 },
    Unknown,
}

#[derive(Debug, Clone, Copy)]
pub struct Settling<'a> {
    pub connector: &'a str,
    pub operation_key: &'a str,
    pub generation: u64,
    pub revision: &'a str,
    pub actor: &'a str,
    pub decision: &'a Settlement,
    pub note: &'a str,
}

fn digest(domain: &[u8], parts: &[&str]) -> Result<String, CellError> {
    let mut hash = Sha256::new();
    hash.update(domain);
    for part in parts {
        let length =
            u64::try_from(part.len()).map_err(|_overflow| CellError::OutOfRange("digest part"))?;
        hash.update(length.to_be_bytes());
        hash.update(part.as_bytes());
    }
    Ok(hex::encode(hash.finalize()))
}

fn token_digest(token: &str) -> Result<String, CellError> {
    digest(TOKEN_DIGEST_DOMAIN, &[token])
}

fn token(
    key: &[u8; 32],
    row: &WorkRow,
    (service, request, nonce): (&str, &str, &str),
) -> Result<String, CellError> {
    let claimed = digest(
        TOKEN_DOMAIN,
        &[
            &row.operation,
            &row.generation.to_string(),
            &row.connector,
            service,
            request,
            nonce,
        ],
    )?;
    let mut out = [0_u8; 32];
    Hkdf::<Sha256>::new(None, key)
        .expand_multi_info(&[TOKEN_DOMAIN, claimed.as_bytes()], &mut out)
        .map_err(|_length| CellError::Encoding("external claim token length".to_owned()))?;
    Ok(hex::encode(out))
}

fn describe(token: String, row: &WorkRow, command: &Value, expires_at: u64) -> ExternalClaim {
    let field = |name: &str| {
        command
            .get("payload")
            .and_then(|payload| payload.get(name))
            .cloned()
            .unwrap_or_default()
    };
    ExternalClaim {
        token,
        operation_key: row.operation.clone(),
        connector: row.connector.clone(),
        operation: field("operation"),
        doctype: field("doctype"),
        name: field("name"),
        fields: field("fields"),
        expires_at,
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn external_stage(&self, row: &WorkRow, now: u64) -> Result<ExternalStage, CellError> {
        let Some(mut ledger) = self.outbox_ledger(&row.command_id)? else {
            return Ok(ExternalStage::NeedsSettlement);
        };
        let claim = OutboxRecord {
            operation: ledger.operation(),
            generation: row.generation,
            kind: OutboxRecordKind::Dispatched {
                claim_commit_seq: u64::MAX,
            },
        };
        let state = ledger.head_projection().state;
        Ok(match state {
            OutboxState::CompensationPending { .. } => ExternalStage::NeedsCompensation,
            OutboxState::Dispatched { generation }
                if generation == row.generation && row.running_at(now) =>
            {
                ExternalStage::Claimed
            }
            OutboxState::Requested
                if ledger.apply(&claim).is_ok() && !self.late_success(row, &ledger)? =>
            {
                ExternalStage::Waiting
            }
            OutboxState::Requested
            | OutboxState::Dispatched { .. }
            | OutboxState::Succeeded
            | OutboxState::Failed
            | OutboxState::OutcomeUnknown { .. }
            | OutboxState::ReconciliationRequired { .. }
            | OutboxState::Compensated
            | OutboxState::Withdrawn { .. }
            | OutboxState::Consumed { .. } => ExternalStage::NeedsSettlement,
        })
    }

    fn late_success(&self, row: &WorkRow, ledger: &OperationLedger) -> Result<bool, CellError> {
        let issued = ledger.active().enqueue_commit_seq;
        Ok(self.earlier_attempts(row)?.into_iter().any(|earlier| {
            earlier.evidence_commit.is_some_and(|kept| kept > issued)
                && earlier
                    .evidence
                    .is_some_and(|told| told.outcome == ReportedOutcome::Succeeded)
                && ledger
                    .generation(earlier.generation)
                    .is_some_and(|round| round.outcome().is_none())
        }))
    }

    fn external_revision(&self, command_id: &str, now: u64) -> Result<String, CellError> {
        let ledger = self.outbox_ledger(command_id)?;
        let fenced = ledger
            .as_ref()
            .and_then(|ledger| ledger.active().fenced_commit_seq());
        let issued = ledger
            .as_ref()
            .map(|ledger| ledger.active().enqueue_commit_seq);
        let compensation = ledger.as_ref().and_then(OperationLedger::compensation);
        let mut seen = vec![canonical_json(&(fenced, compensation))?];
        let rows = self.external_rows(
            "\"command_id\"=?1 ORDER BY \"generation\"",
            params![command_id],
        )?;
        if rows.is_empty() {
            if let Some(ledger) = ledger.as_ref() {
                for generation in ledger.prior_generations().values().chain([ledger.active()]) {
                    seen.push(canonical_json(&(
                        generation.generation,
                        generation.lifecycle,
                    ))?);
                }
            }
        } else {
            for row in rows {
                let known = ledger
                    .as_ref()
                    .and_then(|ledger| ledger.generation(row.generation))
                    .and_then(GenerationRecord::outcome)
                    .map(|outcome| (outcome.ok, outcome.outcome_digest));
                let late = row.evidence_commit.zip(issued).map(|(kept, at)| kept > at);
                let closed = row.closed || (row.unanswered() && !row.running_at(now));
                seen.push(canonical_json(&(
                    row.generation,
                    row.token,
                    closed,
                    row.report,
                    (row.evidence, late),
                    known,
                ))?);
            }
        }
        let seen = seen.iter().map(String::as_str).collect::<Vec<_>>();
        digest(REVISION_DOMAIN, &seen)
    }

    pub fn external_list(
        &self,
        connector: &str,
        now: u64,
        limit: u64,
    ) -> Result<ExternalList, CellError> {
        self.conn.read_snapshot(|| {
            Ok(ExternalList {
                work: self.external_entries("IS NULL", (connector, now, limit))?,
                compensating: self.external_entries("IS NOT NULL", (connector, now, limit))?,
                earlier: self.earlier_external_entries(connector, now)?,
            })
        })
    }

    fn external_entries(
        &self,
        left: &str,
        (connector, now, limit): (&str, u64, u64),
    ) -> Result<Vec<ExternalEntry>, CellError> {
        let rows = self.external_rows(
                &format!("\"connector\"=?1 AND \"left_commit\" {left} AND (\"command_id\",\"generation\") IN (SELECT \"command_id\",\"generation\" FROM \"{OUTBOX}\" WHERE \"queue\"='parked' AND \"consumed_commit_seq\" IS NULL) ORDER BY \"position\" LIMIT ?2"),
                params![connector, to_i64(limit, "external work limit")?],
            )?;
        let mut entries = Vec::with_capacity(rows.len());
        for row in rows {
            let attempts = self
                .earlier_attempts(&row)?
                .into_iter()
                .map(|earlier| ExternalAttempt {
                    generation: earlier.generation,
                    service: earlier.service,
                    report: earlier.report,
                    evidence: earlier.evidence,
                })
                .collect();
            entries.push(ExternalEntry {
                stage: self.external_stage(&row, now)?,
                revision: self.external_revision(&row.command_id, now)?,
                operation_key: row.operation,
                generation: row.generation,
                connector: row.connector,
                target: row.target,
                service: row.service,
                expires_at: row.expires_at,
                report: row.report,
                evidence: row.evidence,
                attempts,
            });
        }
        Ok(entries)
    }

    fn earlier_connector_commands(
        &self,
        connector: &str,
    ) -> Result<Vec<(String, PendingCommand)>, CellError> {
        self.pending_commands()?
            .into_iter()
            .filter(|row| {
                row.queue == Queue::Fifo
                    && is_external(&row.command.command)
                    && row
                        .command
                        .command
                        .get("payload")
                        .and_then(|payload| payload.get("connector"))
                        .and_then(Value::as_str)
                        == Some(connector)
            })
            .map(|row| Ok((operation_text(self.conn, &row.command.command_id)?, row)))
            .collect()
    }

    fn earlier_external_entries(
        &self,
        connector: &str,
        now: u64,
    ) -> Result<Vec<ExternalEntry>, CellError> {
        self.earlier_connector_commands(connector)?
            .into_iter()
            .map(|(operation_key, row)| {
                Ok(ExternalEntry {
                    operation_key,
                    generation: row.command.generation,
                    revision: self.external_revision(&row.command.command_id, now)?,
                    connector: connector.to_owned(),
                    target: None,
                    stage: ExternalStage::NotServed,
                    service: None,
                    expires_at: None,
                    report: None,
                    evidence: None,
                    attempts: Vec::new(),
                })
            })
            .collect()
    }

    fn external_command_id(
        &self,
        connector: &str,
        operation: &str,
    ) -> Result<Option<String>, CellError> {
        if let Some(row) = self.external_row(
            "\"operation\"=?1 AND \"connector\"=?2 ORDER BY \"generation\" DESC LIMIT 1",
            params![operation, connector],
        )? {
            return Ok(Some(row.command_id));
        }
        Ok(self
            .earlier_connector_commands(connector)?
            .into_iter()
            .find_map(|(key, row)| (key == operation).then_some(row.command.command_id)))
    }
}

impl<E: SqlEngine> HostStore<E> {
    fn external_now(&self, now: u64) -> Result<u64, CellError> {
        Ok(now.max(crate::quantity::clock_floor(&self.conn)?))
    }

    fn commit_external(
        &mut self,
        scope: &str,
        logical_time: u64,
        changes: Vec<ExternalChange>,
    ) -> Result<CommitOutcome, CellError> {
        self.apply_system(
            &At {
                world: MAIN_WORLD,
                scope,
                logical_time,
            },
            SystemWrite::External(changes),
        )
    }

    fn expiry(row: &WorkRow, now: u64) -> Option<ExternalChange> {
        (row.unanswered() && !row.running_at(now)).then(|| ExternalChange::Expire {
            command_id: row.command_id.clone(),
            generation: row.generation,
        })
    }

    fn close_expired(&mut self, scope: &str, now: u64, connector: &str) -> Result<(), CellError> {
        let Some(head) = self.read().lane_head(connector)? else {
            return Ok(());
        };
        let claimed = self
            .read()
            .outbox_ledger(&head.command_id)?
            .is_some_and(|ledger| {
                matches!(
                    ledger.head_projection().state,
                    OutboxState::Dispatched { .. }
                )
            });
        if let Some(change) = Self::expiry(&head, now).filter(|_| claimed) {
            self.commit_external(scope, now, vec![change])?;
        }
        Ok(())
    }

    pub fn claim_external(
        &mut self,
        scope: &str,
        now: u64,
        key: &[u8; 32],
        asked: &ClaimRequest<'_>,
    ) -> Result<ClaimAnswer, CellError> {
        self.refuse_perform_in_fork()?;
        if asked.lease_millis == 0 || asked.request_key.is_empty() {
            return Err(CellError::ComputeRefused("external.claim_request"));
        }
        let now = self.external_now(now)?;
        self.close_expired(scope, now, asked.connector)?;
        let request = digest(
            REQUEST_DOMAIN,
            &[asked.service, asked.connector, asked.request_key],
        )?;
        let reader = self.read();
        if let Some(row) = reader.external_row("\"request\"=?1", params![request])? {
            return self.repeated_claim(now, key, asked.service, &request, &row);
        }
        let Some(head) = reader.lane_head(asked.connector)? else {
            return Ok(ClaimAnswer::Empty);
        };
        match reader.external_stage(&head, now)? {
            ExternalStage::Waiting => {}
            ExternalStage::Claimed => {
                return Ok(ClaimAnswer::Busy {
                    until: head.expires_at.unwrap_or(now),
                });
            }
            ExternalStage::NeedsSettlement
            | ExternalStage::NeedsCompensation
            | ExternalStage::NotServed => return Ok(ClaimAnswer::NeedsSettlement),
        }
        let Some(command) = reader.pending_command(&head.command_id)? else {
            return Ok(ClaimAnswer::NeedsSettlement);
        };
        let expires_at = now
            .checked_add(asked.lease_millis.min(MAX_LEASE_MILLIS))
            .ok_or(CellError::OutOfRange("claim expiry"))?;
        let nonce = hex::encode(asked.nonce);
        let token = token(key, &head, (asked.service, &request, &nonce))?;
        self.apply_system_guarded(
            &At {
                world: MAIN_WORLD,
                scope,
                logical_time: now,
            },
            SystemWrite::External(vec![ExternalChange::Claim {
                command_id: head.command_id.clone(),
                generation: head.generation,
                connector: head.connector.clone(),
                service: asked.service.to_owned(),
                responsible: asked.responsible.to_owned(),
                request,
                nonce,
                token: token_digest(&token)?,
                expires_at,
            }]),
            |reader| {
                if reader.external_stage(&head, now)? == ExternalStage::Waiting {
                    Ok(())
                } else {
                    Err(CellError::PerformClaimNotPending {
                        command_id: head.command_id.clone(),
                        generation: head.generation,
                    })
                }
            },
            &mut |_| Ok(()),
        )?;
        Ok(ClaimAnswer::Claimed(Box::new(describe(
            token,
            &head,
            &command.command.command,
            expires_at,
        ))))
    }

    fn repeated_claim(
        &self,
        now: u64,
        key: &[u8; 32],
        service: &str,
        request: &str,
        row: &WorkRow,
    ) -> Result<ClaimAnswer, CellError> {
        let reader = self.read();
        if reader.external_stage(row, now)? != ExternalStage::Claimed {
            return Ok(ClaimAnswer::Ended);
        }
        let nonce = row.nonce.as_deref().unwrap_or_default();
        let token = token(key, row, (service, request, nonce))?;
        let same = row.token.as_deref() == Some(token_digest(&token)?.as_str());
        let command = reader
            .pending_command(&row.command_id)?
            .filter(|pending| pending.command.generation == row.generation);
        Ok(match (same, command, row.expires_at) {
            (true, Some(command), Some(expires_at)) => ClaimAnswer::Claimed(Box::new(describe(
                token,
                row,
                &command.command.command,
                expires_at,
            ))),
            _ => ClaimAnswer::Ended,
        })
    }

    pub fn report_external(
        &mut self,
        scope: &str,
        now: u64,
        (connector, service): (&str, &str),
        token: &str,
        (outcome, value): (ReportedOutcome, &Value),
    ) -> Result<ReportAnswer, CellError> {
        self.refuse_perform_in_fork()?;
        bounded_report(value)?;
        let now = self.external_now(now)?;
        let Some(row) = self
            .read()
            .external_row("\"token\"=?1", params![token_digest(token)?])?
            .filter(|row| row.connector == connector && row.service.as_deref() == Some(service))
        else {
            return Ok(ReportAnswer::Refused);
        };
        if let Some(report) = &row.report
            && report.says(outcome, value)
        {
            return Ok(ReportAnswer::Recorded {
                at: report.at,
                repeated: true,
            });
        }
        let stage = self.read().external_stage(&row, now)?;
        if row.report.is_none() && stage == ExternalStage::Claimed {
            self.commit_external(
                scope,
                now,
                vec![ExternalChange::Report {
                    command_id: row.command_id,
                    generation: row.generation,
                    service: service.to_owned(),
                    outcome,
                    value: value.clone(),
                }],
            )?;
            return Ok(ReportAnswer::Recorded {
                at: now,
                repeated: false,
            });
        }
        let differs = row.report.is_some();
        if row.learns_from(outcome) {
            self.close_expired(scope, now, connector)?;
            self.commit_external(
                scope,
                now,
                vec![ExternalChange::KeepEvidence {
                    command_id: row.command_id,
                    generation: row.generation,
                    service: service.to_owned(),
                    outcome,
                    value: value.clone(),
                }],
            )?;
        }
        Ok(if differs {
            ReportAnswer::Differs
        } else {
            ReportAnswer::Refused
        })
    }

    pub fn settle_external(
        &mut self,
        scope: &str,
        now: u64,
        settling: &Settling<'_>,
    ) -> Result<SettleAnswer, CellError> {
        self.refuse_perform_in_fork()?;
        let now = self.external_now(now)?;
        let Some(command_id) = self
            .read()
            .external_command_id(settling.connector, settling.operation_key)?
        else {
            return Ok(SettleAnswer::Unknown);
        };
        self.close_expired(scope, now, settling.connector)?;
        let fenced_at = self.restore_fence(&command_id)?.generation();
        self.apply_system_guarded(
            &At {
                world: MAIN_WORLD,
                scope,
                logical_time: now,
            },
            SystemWrite::External(vec![ExternalChange::Settle {
                command_id: command_id.clone(),
                generation: settling.generation,
                revision: settling.revision.to_owned(),
                actor: settling.actor.to_owned(),
                decision: settling.decision.clone(),
                note: settling.note.to_owned(),
                fenced_at,
            }]),
            |reader| {
                if reader.external_revision(&command_id, now)? == settling.revision {
                    Ok(())
                } else {
                    Err(CellError::ComputeRefused("external.work_changed"))
                }
            },
            &mut |_| Ok(()),
        )?;
        Ok(SettleAnswer::Settled { at: now })
    }

    pub fn fence_external(&mut self, scope: &str, now: u64, actor: &str) -> Result<u64, CellError> {
        self.refuse_perform_in_fork()?;
        let waiting = self.read().fenceable_commands()?.len();
        if waiting == 0 {
            return Ok(0);
        }
        let now = self.external_now(now)?;
        self.commit_external(
            scope,
            now,
            vec![ExternalChange::FenceAll {
                actor: actor.to_owned(),
            }],
        )?;
        u64::try_from(waiting).map_err(|_overflow| CellError::OutOfRange("external work"))
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn claim_external(
        &mut self,
        key: &[u8; 32],
        asked: &ClaimRequest<'_>,
    ) -> Result<ClaimAnswer, CellError> {
        let now = self.now().as_millis();
        self.store.claim_external(&self.scope, now, key, asked)
    }

    pub fn report_external(
        &mut self,
        worker: (&str, &str),
        token: &str,
        reported: (ReportedOutcome, &Value),
    ) -> Result<ReportAnswer, CellError> {
        let now = self.now().as_millis();
        self.store
            .report_external(&self.scope, now, worker, token, reported)
    }

    pub fn settle_external(&mut self, settling: &Settling<'_>) -> Result<SettleAnswer, CellError> {
        let now = self.now().as_millis();
        self.store.settle_external(&self.scope, now, settling)
    }

    pub fn fence_external(&mut self, actor: &str) -> Result<u64, CellError> {
        let now = self.now().as_millis();
        self.store.fence_external(&self.scope, now, actor)
    }
}
