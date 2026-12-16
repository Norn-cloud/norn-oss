use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{
    ActorReceipt, CellSplitHandoff, CommitmentEnvelope, CommitmentId, CommitmentState,
    EscrowAllocation, EscrowId, FederationError, OwnershipGeneration,
};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::read::{to_i64, to_u64};
use crate::{CellError, HostReader};

const EVENT: &str = "core.cell.actor/v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Lease {
    pub(super) generation: OwnershipGeneration,
    pub(super) handoff: CellSplitHandoff,
}

impl Default for Lease {
    fn default() -> Self {
        Self {
            generation: OwnershipGeneration::default(),
            handoff: CellSplitHandoff::Active,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Reservation {
    pub(super) reserve: CommitmentEnvelope,
    pub(super) state: CommitmentState,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "body",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(super) enum Mutation {
    #[default]
    None,
    Lease(Lease),
    Quota(EscrowId, EscrowAllocation),
    Reservation {
        record: Reservation,
        quota: Option<EscrowAllocation>,
        peer: Option<(super::CellId, OwnershipGeneration)>,
    },
    Acknowledge(u64),
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Decision {
    kind: String,
    pub(super) key: String,
    pub(super) input: String,
    pub(super) receipt: ActorReceipt,
    pub(super) mutation: Mutation,
}

impl Decision {
    pub(super) fn new(key: String, input: String, receipt: ActorReceipt) -> Self {
        Self {
            kind: EVENT.to_owned(),
            key,
            input,
            receipt,
            mutation: Mutation::None,
        }
    }

    pub(super) fn event(&self) -> Result<norn_ir::RuntimeValue, CellError> {
        norn_ir::runtime::encode(self).map_err(CellError::Encoding)
    }
}

pub(super) fn initialize<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<(), FederationError> {
    let sql = reader.conn;
    sql.execute_batch(
        "CREATE TABLE IF NOT EXISTS _norn_actor_meta (
             id INTEGER PRIMARY KEY CHECK(id=1), body TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS _norn_actor_peer (
             id TEXT PRIMARY KEY, generation TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS _norn_actor_quota (
             id TEXT PRIMARY KEY, body TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS _norn_actor_reservation (
             id TEXT PRIMARY KEY, pending INTEGER NOT NULL, body TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS _norn_actor_pending ON _norn_actor_reservation (pending);
         CREATE TABLE IF NOT EXISTS _norn_actor_inbox (
             id TEXT PRIMARY KEY, input TEXT NOT NULL, receipt TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS _norn_actor_outbox (
             seq INTEGER PRIMARY KEY, pending INTEGER NOT NULL, body TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS _norn_actor_unsent ON _norn_actor_outbox (pending, seq);",
    )?;
    if get_lease(sql)?.is_some() {
        return Ok(());
    }
    rebuild(reader)
}

pub(super) fn rebuild<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<(), FederationError> {
    let sql = reader.conn;
    sql.execute_batch(
        "DELETE FROM _norn_actor_peer;
         DELETE FROM _norn_actor_quota;
         DELETE FROM _norn_actor_reservation;
         DELETE FROM _norn_actor_inbox;
         DELETE FROM _norn_actor_outbox;",
    )?;
    write_lease(sql, &Lease::default())?;
    let cell = crate::cell_identity::read(sql)?;
    let mut after = 0;
    loop {
        let page = reader.ledger_page(after, 128)?;
        if page.is_empty() {
            return Ok(());
        }
        for entry in page {
            after = entry.seq;
            if let Some(decision) = decode_decision(&entry.event)? {
                validate_decision(&decision, cell.as_ref(), entry.commit_seq)?;
                apply(sql, &decision)?;
            }
        }
    }
}

pub(crate) fn verify_export_record(
    record: &crate::export::ExportRecord,
    cell: Option<&super::CellId>,
) -> Result<(), CellError> {
    let seq = record.receipt.body.commit_seq;
    for event in &record.batch.events {
        let Some(decision) = decode_decision(event)? else {
            continue;
        };
        validate_decision(&decision, cell, seq)?;
        if let Some(message) = &decision.receipt.outgoing
            && message.decided_at != record.receipt.body.logical_time
        {
            return Err(actor_corrupt(seq));
        }
    }
    Ok(())
}

fn decode_decision(event: &norn_ir::RuntimeValue) -> Result<Option<Decision>, CellError> {
    if event.get("kind").and_then(norn_ir::RuntimeValue::as_str) != Some(EVENT) {
        return Ok(None);
    }
    norn_ir::runtime::decode(event)
        .map(Some)
        .map_err(CellError::Encoding)
}

fn validate_decision(
    decision: &Decision,
    cell: Option<&super::CellId>,
    seq: u64,
) -> Result<(), CellError> {
    if Some(&decision.receipt.owner.cell) != cell || decision.receipt.commit_seq != seq {
        return Err(actor_corrupt(seq));
    }
    if let Some(message) = &decision.receipt.outgoing
        && (message.sender_commit_seq != seq
            || Some(message.sender()) != cell
            || message.sender_generation != decision.receipt.owner.generation
            || message.validate().is_err())
    {
        return Err(actor_corrupt(seq));
    }
    if let Mutation::Lease(lease) = &decision.mutation
        && lease.generation < decision.receipt.owner.generation
    {
        return Err(actor_corrupt(seq));
    }
    if let Mutation::Reservation { record, peer, .. } = &decision.mutation {
        if record.reserve.state != CommitmentState::Reserved || record.reserve.validate().is_err() {
            return Err(actor_corrupt(seq));
        }
        let incoming;
        let message = match (&decision.receipt.outgoing, peer) {
            (Some(message), None) if !decision.key.starts_with("inbox/") => message,
            (None, Some((sender, generation))) => {
                incoming = validate_incoming(decision, sender, *generation)?;
                &incoming
            }
            (Some(_), _) | (None, None) => return Err(actor_corrupt(seq)),
        };
        if message.commitment != record.reserve.commitment
            || message.state != record.state
            || message.decided_at < record.reserve.decided_at
            || (!message.state.is_terminal() && message != &record.reserve)
        {
            return Err(actor_corrupt(seq));
        }
    } else if decision.key.starts_with("inbox/") {
        return Err(actor_corrupt(seq));
    }
    Ok(())
}

#[doc = " Bind the rebuilt inbox to the same canonical bytes as a live retry."]
fn validate_incoming(
    decision: &Decision,
    sender: &super::CellId,
    generation: OwnershipGeneration,
) -> Result<CommitmentEnvelope, CellError> {
    let seq = decision.receipt.commit_seq;
    let message: CommitmentEnvelope =
        serde_json::from_str(&decision.input).map_err(|error| CellError::LedgerCorrupt {
            seq,
            reason: format!(
                "invalid actor inbox at line {}, column {}",
                error.line(),
                error.column()
            ),
        })?;
    let (key, input) = super::decision::Request::Incoming(&message).identity()?;
    if key != decision.key
        || input != decision.input
        || message.validate().is_err()
        || message.recipient() != &decision.receipt.owner.cell
        || message.sender() != sender
        || message.sender_generation != generation
    {
        return Err(actor_corrupt(seq));
    }
    Ok(message)
}

fn actor_corrupt(seq: u64) -> CellError {
    CellError::LedgerCorrupt {
        seq,
        reason: "actor ledger receipt mismatch".to_owned(),
    }
}

fn get_lease(sql: &impl SqlEngine) -> Result<Option<Lease>, CellError> {
    sql.query_optional(
        "SELECT body FROM _norn_actor_meta WHERE id=1",
        params![],
        |row| row.get::<String>(0),
    )?
    .as_deref()
    .map(decode)
    .transpose()
}

pub(super) fn lease(sql: &impl SqlEngine) -> Result<Lease, CellError> {
    get_lease(sql)?.ok_or_else(|| CellError::Encoding("missing actor ownership fence".to_owned()))
}

fn write_lease(sql: &impl SqlEngine, lease: &Lease) -> Result<(), CellError> {
    sql.execute(
        "INSERT INTO _norn_actor_meta VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET body=excluded.body",
        params![encode(lease)?],
    )?;
    Ok(())
}

pub(super) fn peer_generation(
    sql: &impl SqlEngine,
    cell: &super::CellId,
) -> Result<Option<OwnershipGeneration>, CellError> {
    sql.query_optional(
        "SELECT generation FROM _norn_actor_peer WHERE id=?1",
        params![cell.as_str()],
        |row| row.get::<String>(0),
    )?
    .as_deref()
    .map(decode)
    .transpose()
}

pub(super) fn quota(
    sql: &impl SqlEngine,
    id: &EscrowId,
) -> Result<Option<EscrowAllocation>, CellError> {
    sql.query_optional(
        "SELECT body FROM _norn_actor_quota WHERE id=?1",
        params![id.as_str()],
        |row| row.get::<String>(0),
    )?
    .as_deref()
    .map(decode)
    .transpose()
}

pub(super) fn reservation(
    sql: &impl SqlEngine,
    id: &CommitmentId,
) -> Result<Option<Reservation>, CellError> {
    sql.query_optional(
        "SELECT body FROM _norn_actor_reservation WHERE id=?1",
        params![id.to_string()],
        |row| row.get::<String>(0),
    )?
    .as_deref()
    .map(decode)
    .transpose()
}

pub(super) fn retry(
    sql: &impl SqlEngine,
    key: &str,
    input: &str,
) -> Result<Option<ActorReceipt>, FederationError> {
    let previous = sql.query_optional(
        "SELECT input, receipt FROM _norn_actor_inbox WHERE id=?1",
        params![key],
        |row| Ok((row.get::<String>(0)?, row.get::<String>(1)?)),
    )?;
    match previous {
        Some((old, receipt)) if old == input => Ok(Some(decode(&receipt)?)),
        Some(_) => Err(FederationError::ConflictingRetry),
        None => Ok(None),
    }
}

pub(super) fn pending(
    sql: &impl SqlEngine,
    after: u64,
    limit: u32,
) -> Result<Vec<CommitmentEnvelope>, CellError> {
    sql.query(
        "SELECT body FROM _norn_actor_outbox WHERE pending=1 AND seq>?1 ORDER BY seq LIMIT ?2",
        params![to_i64(after, "outbox sequence")?, i64::from(limit)],
    )?
    .into_iter()
    .map(|row| decode(&SqlRow(row).get::<String>(0)?))
    .collect()
}

pub(super) fn expiring(
    sql: &impl SqlEngine,
    target: &super::CellId,
    limit: u32,
) -> Result<Vec<CommitmentEnvelope>, CellError> {
    sql.query(
        "SELECT body FROM _norn_actor_reservation WHERE pending=1
           AND json_extract(body, '$.reserve.commitment.target')=?1
         ORDER BY json_extract(body, '$.reserve.commitment.expiresAt'), id LIMIT ?2",
        params![target.as_str(), i64::from(limit)],
    )?
    .into_iter()
    .map(|row| Ok(decode::<Reservation>(&SqlRow(row).get::<String>(0)?)?.reserve))
    .collect()
}

pub(super) fn outgoing(
    sql: &impl SqlEngine,
    seq: u64,
) -> Result<Option<CommitmentEnvelope>, CellError> {
    sql.query_optional(
        "SELECT body FROM _norn_actor_outbox WHERE seq=?1",
        params![to_i64(seq, "outbox sequence")?],
        |row| row.get::<String>(0),
    )?
    .as_deref()
    .map(decode)
    .transpose()
}

pub(super) fn outbox_exists(sql: &impl SqlEngine, seq: u64) -> Result<bool, CellError> {
    Ok(sql
        .query_optional(
            "SELECT seq FROM _norn_actor_outbox WHERE seq=?1",
            params![to_i64(seq, "outbox sequence")?],
            |row| row.get::<i64>(0),
        )?
        .is_some())
}

pub(super) fn is_drained(sql: &impl SqlEngine) -> Result<bool, CellError> {
    let pending = sql.query_row(
        "SELECT EXISTS(SELECT 1 FROM _norn_actor_reservation WHERE pending=1)
             OR EXISTS(SELECT 1 FROM _norn_actor_outbox WHERE pending=1)",
        params![],
        |row| row.get::<i64>(0),
    )?;
    Ok(pending == 0)
}

pub(super) fn apply(sql: &impl SqlEngine, decision: &Decision) -> Result<(), CellError> {
    match &decision.mutation {
        Mutation::None => {}
        Mutation::Lease(lease) => write_lease(sql, lease)?,
        Mutation::Quota(id, allocation) => write_quota(sql, id, *allocation)?,
        Mutation::Reservation {
            record,
            quota,
            peer,
        } => {
            apply_reservation(
                sql,
                decision.receipt.commit_seq,
                record,
                *quota,
                peer.as_ref(),
            )?;
        }
        Mutation::Acknowledge(seq) => {
            sql.execute(
                "UPDATE _norn_actor_outbox SET pending=0 WHERE seq=?1",
                params![to_i64(*seq, "outbox sequence")?],
            )?;
        }
    }
    if let Some(outgoing) = &decision.receipt.outgoing {
        sql.execute(
            "INSERT INTO _norn_actor_outbox VALUES (?1, 1, ?2)",
            params![
                to_i64(outgoing.sender_commit_seq, "outbox sequence")?,
                encode(outgoing)?
            ],
        )?;
    }
    sql.execute(
        "INSERT INTO _norn_actor_inbox VALUES (?1, ?2, ?3)",
        params![&decision.key, &decision.input, encode(&decision.receipt)?],
    )?;
    Ok(())
}

fn write_quota(
    sql: &impl SqlEngine,
    id: &EscrowId,
    allocation: EscrowAllocation,
) -> Result<(), CellError> {
    sql.execute(
        "INSERT INTO _norn_actor_quota VALUES (?1, ?2)
         ON CONFLICT(id) DO UPDATE SET body=excluded.body",
        params![id.as_str(), encode(&allocation)?],
    )
}

fn apply_reservation(
    sql: &impl SqlEngine,
    commit_seq: u64,
    record: &Reservation,
    quota: Option<EscrowAllocation>,
    peer: Option<&(super::CellId, OwnershipGeneration)>,
) -> Result<(), CellError> {
    if let Some((cell, generation)) = peer {
        if peer_generation(sql, cell)?.is_some_and(|existing| *generation < existing) {
            return Err(actor_corrupt(commit_seq));
        }
        sql.execute(
            "INSERT INTO _norn_actor_peer VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET generation=excluded.generation",
            params![cell.as_str(), encode(generation)?],
        )?;
    }
    if let Some(quota) = quota {
        write_quota(sql, &record.reserve.commitment.budget, quota)?;
    }
    sql.execute(
        "INSERT INTO _norn_actor_reservation VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET pending=excluded.pending, body=excluded.body",
        params![
            record.reserve.commitment.id.to_string(),
            i64::from(!record.state.is_terminal()),
            encode(record)?
        ],
    )
}

pub(super) fn head(sql: &impl SqlEngine) -> Result<u64, CellError> {
    let seq = sql.query_row(
        "SELECT commit_seq FROM _norn_clock WHERE id=1",
        params![],
        |row| row.get::<i64>(0),
    )?;
    to_u64(seq, "actor read frontier")
}

pub(super) fn encode<T: Serialize>(value: &T) -> Result<String, CellError> {
    let bytes = norn_ir::canonical::canonical_json_exact_of(value)
        .map_err(|error| CellError::Encoding(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| CellError::Encoding(error.to_string()))
}

fn decode<T: DeserializeOwned>(value: &str) -> Result<T, CellError> {
    serde_json::from_str(value).map_err(|error| CellError::Encoding(error.to_string()))
}
