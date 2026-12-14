//! Transactional journal of the cell commits that still need object-store export.

pub(crate) mod canonical_ddl;

use std::collections::BTreeMap;
#[cfg(feature = "native")]
use std::sync::Arc;

use norn_ir::RuntimeValue as Value;
use serde::Serialize;
#[cfg(feature = "native")]
use tokio::sync::Notify;

use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::export::{EXPORT_FORMAT, ExportRecord, SourceEvidenceEntry};
#[cfg(all(test, feature = "native"))]
pub(crate) use crate::export_evidence::{
    members_valid, restore_late_source_evidence, restore_source_evidence,
};
pub(crate) use crate::export_evidence::{
    read_late_source_evidence_for_version, read_source_evidence, reprocessed_target,
    restore_late_source_evidence_with_events, restore_observation_input,
};
use crate::model::Model;
use crate::read::{HostReader, LedgerEntry, to_i64, to_u64};
use crate::store::{CommitBatch, Consumption, DefinitionInstallRecord, HostStore, Receipt};
use crate::system::{GENESIS_HASH, META};

pub(crate) const JOURNAL_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_export_journal" (
  "commit_seq" INTEGER NOT NULL,
  "hash" TEXT NOT NULL,
  "record" TEXT NOT NULL,
  PRIMARY KEY ("commit_seq")
)"#;

/// Create the local export journal table in the store's initialization transaction.
pub(crate) fn init(engine: &impl SqlEngine) -> Result<(), CellError> {
    engine.execute_batch(JOURNAL_DDL)?;
    crate::export_journal_residue::init(engine)
}

/// Read the hash-verified journal preimage without recursively verifying its
/// events. Historical event verification uses this to recover its pinned model.
pub(crate) fn read_record(
    engine: &impl SqlEngine,
    commit_seq: u64,
) -> Result<Option<ExportRecord>, CellError> {
    let row: Option<(String, String)> = engine.query_optional(
        r#"SELECT "hash", "record" FROM "_norn_export_journal" WHERE "commit_seq" = ?1"#,
        params![to_i64(commit_seq, "commit_seq")?],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let Some((stored_hash, serialized)) = row else {
        return Ok(None);
    };
    let record = crate::payload_storage::decode_export(engine, &serialized, commit_seq)?;
    if record.format != EXPORT_FORMAT
        || record.receipt.body.commit_seq != commit_seq
        || record.hash()? != stored_hash
    {
        return Err(CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: "export journal record does not verify".to_owned(),
        });
    }
    Ok(Some(record))
}

/// Capture the exact input being consumed for a commit batch, automatically
/// including superseded conflict members for v13+ dispute resolutions.
pub(crate) fn consumed_input_for_commit<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    batch: &CommitBatch,
    legacy_dispute_resolution: bool,
) -> Result<Option<Value>, CellError> {
    let include_conflict_members = !legacy_dispute_resolution
        && matches!(
            batch.consumes.as_ref(),
            Some(Consumption::Observation { observation_id })
                if crate::link_claim_frontier::dispute_supersedes_first(
                    observation_id,
                    &batch.events,
                )
        );
    consumed_input(reader, batch.consumes.as_ref(), include_conflict_members)
}

/// Capture the exact input being consumed before the commit marks it consumed.
pub(crate) fn consumed_input<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    consumed: Option<&Consumption>,
    include_conflict_members: bool,
) -> Result<Option<Value>, CellError> {
    let Some(consumed) = consumed else {
        return Ok(None);
    };

    let not_pending = || CellError::NotPending(consumed.clone());
    match consumed {
        Consumption::Observation { observation_id } => {
            let pending = reader
                .pending_observation(observation_id)?
                .ok_or_else(not_pending)?;
            let members = if observation_id.starts_with(crate::mapping_page::PAGE_PREFIX) {
                let mut members = Vec::new();
                for id in crate::mapping_page::members(&pending.observed)? {
                    members.extend(reader.pending_observation(&id)?);
                }
                members
            } else if observation_id.starts_with("mapping-bundle:") {
                reprocessed_target(&pending.observed, observation_id)
                    .map(|id| reader.pending_observation(id))
                    .transpose()?
                    .flatten()
                    .into_iter()
                    .collect()
            } else if include_conflict_members && observation_id.starts_with("mapping-conflict:") {
                pending
                    .observed
                    .get("input")
                    .and_then(|input| input.get("acceptedBundleId"))
                    .and_then(Value::as_str)
                    .filter(|id| id.starts_with("mapping-bundle:"))
                    .map(|id| reader.pending_observation(id))
                    .transpose()?
                    .flatten()
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
            let source_evidence =
                read_source_evidence(reader.conn, &pending.observation_id, &members)?;
            preimage(&ConsumedInput::Observation {
                position: pending.position,
                observation_id: pending.observation_id,
                observed: pending.observed,
                members,
                source_evidence,
            })
        }
        Consumption::Result {
            command_id,
            generation,
        } => {
            let pending = reader
                .pending_result(command_id, *generation)?
                .ok_or_else(not_pending)?;
            let runs = reader.runs(command_id)?;
            preimage(&ConsumedInput::Result {
                position: pending.position,
                commit_seq: pending.commit_seq,
                command: pending.command,
                result: pending.result,
                runs,
            })
        }
        Consumption::Timer {
            timer_id,
            incarnation,
        } => {
            let pending = reader
                .pending_timer(timer_id)?
                .filter(|row| row.commit_seq == *incarnation)
                .ok_or_else(not_pending)?;
            preimage(&ConsumedInput::Timer {
                commit_seq: pending.commit_seq,
                timer: pending.timer,
            })
        }
    }
}

/// Decode one `ConsumedInput::Observation` preimage without buffering decimals.
pub(crate) fn decode_observation_input(input: &Value) -> Result<ConsumedInput, String> {
    let row: crate::PendingObservation = norn_ir::runtime::decode(input)?;
    let members = input
        .get("members")
        .map_or_else(|| Ok(Vec::new()), norn_ir::runtime::decode)?;
    let source_evidence = input
        .get("sourceEvidence")
        .map_or_else(|| Ok(Vec::new()), norn_ir::runtime::decode)?;
    Ok(ConsumedInput::Observation {
        position: row.position,
        observation_id: row.observation_id,
        observed: row.observed,
        members,
        source_evidence,
    })
}

/// The preimage of a consumed delivery, as recorded in the export.
#[derive(Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(crate) enum ConsumedInput {
    Observation {
        position: u64,
        observation_id: String,
        observed: Value,
        /// OBS-PAGE-1: a page's members this commit consumes with it, in page
        /// order; absent for every other delivery.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        members: Vec<crate::PendingObservation>,
        /// Durable `_norn_source_evidence` attribution rows for this delivery.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        source_evidence: Vec<SourceEvidenceEntry>,
    },
    Result {
        position: u64,
        commit_seq: u64,
        command: crate::store::OutboxCommand,
        result: Option<Value>,
        runs: Vec<crate::read::RunRecord>,
    },
    Timer {
        commit_seq: u64,
        timer: crate::store::TimerEntry,
    },
}

/// `input` as an exact runtime value.
fn preimage(input: &ConsumedInput) -> Result<Option<Value>, CellError> {
    norn_ir::runtime::encode(input)
        .map(Some)
        .map_err(|reason| CellError::LedgerCorrupt {
            seq: 0,
            reason: format!("the consumed input does not encode: {reason}"),
        })
}

/// The cell's identity bindings, as its export records carry them.
fn bindings(engine: &impl SqlEngine) -> Result<BTreeMap<String, String>, CellError> {
    let mut bindings = BTreeMap::new();
    let rows = engine.query(&format!(
        "SELECT \"key\", \"value\" FROM \"{META}\" WHERE \"key\" LIKE 'binding:%' ORDER BY \"key\""
    ), &[])?;
    for values in rows {
        let row = SqlRow(values);
        let key: String = row.get(0)?;
        let value: String = row.get(1)?;
        if let Some(key) = key.strip_prefix("binding:") {
            bindings.insert(key.to_owned(), value);
        }
    }
    Ok(bindings)
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a reference to the slice reference field"
)]
const fn slice_is_empty<T>(slice: &&[T]) -> bool {
    slice.is_empty()
}

/// Borrowing view of [`ExportRecord`] with identical serde field names, order,
/// and omission rules, so commit-time canonicalization and hashing avoid
/// cloning `ddl_sql`, `batch`, and `receipt`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportRecordRef<'a> {
    pub(crate) format: &'a str,
    pub(crate) store_format: &'a str,
    pub(crate) ddl_hash: &'a str,
    pub(crate) model_hash: &'a str,
    pub(crate) ddl_sql: &'a str,
    pub(crate) bindings: &'a BTreeMap<String, String>,
    pub(crate) previous: &'a str,
    pub(crate) batch: &'a CommitBatch,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) quantity_input: Option<&'a Value>,
    pub(crate) receipt: &'a Receipt,
    pub(crate) entries: &'a [LedgerEntry],
    pub(crate) consumed_input: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) definition_install: Option<&'a DefinitionInstallRecord>,
    #[serde(skip_serializing_if = "crate::export::ExportInitialModelRef::is_none")]
    pub(crate) initial_model: crate::export::ExportInitialModelRef<'a>,
    #[serde(skip_serializing_if = "crate::export::is_legacy_storage_version")]
    pub(crate) storage_version: crate::export::ExportStorageVersion,
    #[serde(skip_serializing_if = "crate::export::ExportAutomationContinuationRef::is_none")]
    pub(crate) automation_continuation: crate::export::ExportAutomationContinuationRef<'a>,
    #[serde(skip_serializing_if = "crate::export::ExportAutomationInlineRef::is_none")]
    pub(crate) automation_inline: crate::export::ExportAutomationInlineRef<'a>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(crate) source_evidence: &'a [SourceEvidenceEntry],
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(crate) pending_observations: &'a [crate::PendingObservation],
}

/// Cached immutable cell metadata and prior export hash verified together
/// against the engine's `data_version`.
pub(crate) struct CachedExportState<'a> {
    pub(crate) previous_hash: &'a str,
    pub(crate) store_format: &'a str,
    pub(crate) bindings: &'a BTreeMap<String, String>,
}

/// Cached immutable cell metadata and pre-canonicalized commit payload for
/// steady-state commits.
pub(crate) struct ExportCommitHints<'a> {
    pub(crate) state: Option<CachedExportState<'a>>,
    pub(crate) pre: Option<&'a canonical_ddl::PreCanonicalExport<'a>>,
    pub(crate) scope_checked: bool,
}

fn resolve_previous_hash<E: SqlEngine>(
    engine: &E,
    commit_seq: u64,
    cached: Option<&str>,
) -> Result<String, CellError> {
    if let Some(prev) = cached {
        return Ok(prev.to_owned());
    }
    let prior: Option<(i64, String)> = engine.query_optional(
        r#"SELECT "commit_seq", "hash" FROM "_norn_export_journal" ORDER BY "commit_seq" DESC LIMIT 1"#,
        &[],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    match prior {
        Some((seq, hash)) if to_u64(seq, "export commit_seq")? < commit_seq => Ok(hash),
        Some((seq, _)) => Err(CellError::LedgerCorrupt {
            seq: to_u64(seq, "export commit_seq")?,
            reason: "export journal is ahead of the committed receipt".to_owned(),
        }),
        None if commit_seq == 1 => Ok(GENESIS_HASH.to_owned()),
        None => Ok(String::new()),
    }
}

/// Persist a commit's replayable export record in the same engine transaction.
///
/// INGEST-JOURNAL-MEMORY-1: `entries` are the ledger entries this commit's
/// writer just appended (`append_events`), so the record is built from memory
/// instead of reading the ledger span back. Every `created` and `modified`
/// event is still proven here, in every build, against this commit's
/// persisted receipt: the writer proved it before appending, but
/// only against its pending snapshot digests, and the exporter's own check
/// ([`read_record`]) runs after this transaction can no longer roll back.
/// Debug builds also read the span back and prove it, as the journal did
/// before, and refuse the commit if the two ever differ.
#[allow(
    clippy::too_many_arguments,
    reason = "one commit's record fields, all written in the same transaction"
)]
pub(crate) fn record<E: SqlEngine>(
    engine: &E,
    model: &Model,
    batch: &CommitBatch,
    quantity_input: Option<&Value>,
    receipt: &Receipt,
    consumed_input: Option<&Value>,
    definition_install: Option<&DefinitionInstallRecord>,
    storage_version: Option<u32>,
    automation: &crate::automation_outbox::RecordedAutomation,
    entries: &[LedgerEntry],
    hints: Option<&ExportCommitHints<'_>>,
) -> Result<(String, String, BTreeMap<String, String>), CellError> {
    let commit_seq = receipt.body.commit_seq;
    let state = hints.and_then(|h| h.state.as_ref());
    let previous = resolve_previous_hash(engine, commit_seq, state.map(|s| s.previous_hash))?;

    if u64::try_from(entries.len()).map_err(|_overflow| CellError::OutOfRange("event count"))?
        != receipt.body.event_count
        || entries
            .first()
            .is_some_and(|entry| entry.seq != receipt.body.first_event_seq)
        || entries.iter().any(|entry| entry.commit_seq != commit_seq)
    {
        return Err(CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: "export journal event span disagrees with the receipt".to_owned(),
        });
    }
    let receipts = std::cell::RefCell::default();
    let reader = HostReader::new(engine, model).with_transaction_verified_receipts(&receipts);
    for entry in entries {
        reader.verify_durable_event(&entry.world, entry.commit_seq, &entry.event)?;
    }
    let (pending_observations, source_evidence) = read_late_source_evidence_for_version(
        engine,
        commit_seq,
        storage_version,
        batch.consumes.as_ref(),
        &batch.events,
    )?;
    let bindings = match state {
        Some(cached) => cached.bindings.clone(),
        None => bindings(engine)?,
    };
    let store_format: String = match state {
        Some(cached) => cached.store_format.to_owned(),
        None => engine.query_row(
            &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"='format'"),
            &[],
            |row| row.get(0),
        )?,
    };
    let initial_model =
        (commit_seq == 1 && definition_install.is_none()).then(|| model.definitions_snapshot());
    let export = ExportRecordRef {
        format: EXPORT_FORMAT,
        store_format: &store_format,
        ddl_hash: model.ddl_hash(),
        model_hash: model.model_hash(),
        ddl_sql: model.ddl_sql(),
        bindings: &bindings,
        previous: &previous,
        batch,
        quantity_input,
        receipt,
        entries,
        consumed_input,
        definition_install,
        initial_model: crate::export::ExportInitialModelRef::from_option(initial_model.as_ref()),
        storage_version: crate::export::ExportStorageVersion::from_option(storage_version),
        automation_continuation: crate::export::ExportAutomationContinuationRef::from_option(
            automation.continuation.as_ref(),
        ),
        automation_inline: crate::export::ExportAutomationInlineRef::from_option(
            automation.inline.as_ref(),
        ),
        source_evidence: &source_evidence,
        pending_observations: &pending_observations,
    };
    let quoted_ddl = model.canonical_export_ddl();
    let pre = hints.and_then(|h| h.pre);
    let canonical = canonical_ddl::for_export(&export, quoted_ddl, pre)?;
    let hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(canonical.as_bytes());
    let serialized = if crate::export_journal_residue::eligible(&export) {
        let context = model.prepare_export_context(&export)?;
        let scope_checked = hints.is_some_and(|h| h.scope_checked);
        crate::export_journal_residue::encode(
            engine,
            &export,
            &context,
            &canonical,
            quoted_ddl,
            pre,
            scope_checked,
        )?
    } else {
        crate::payload_storage::encode_export(engine, &export, &canonical)?
    };
    engine.execute(
        r#"INSERT INTO "_norn_export_journal" ("commit_seq", "hash", "record") VALUES (?1, ?2, ?3)"#,
        params![to_i64(commit_seq, "commit_seq")?, hash, serialized],
    )?;
    Ok((hash, store_format, bindings))
}

impl<E: SqlEngine> HostStore<E> {
    /// Return the current commit head without rechecking the complete ledger.
    ///
    /// # Errors
    ///
    /// Engine or sequence-range errors while reading the receipt head.
    pub fn export_commit_count(&self) -> Result<u64, CellError> {
        self.read().check_history("export reads")?;
        Ok(self.read().next_commit_seq()?.saturating_sub(1))
    }

    /// Return a portable record after verifying its hash, events and versioned
    /// cell identity against the owning store. Unqualified history stays local.
    ///
    /// # Errors
    ///
    /// `core.world.fork_evidence_forbidden` for a commit minted after the
    /// fork's lineage left main (FORK-EVIDENCE-1); [`CellError::Verifying`]
    /// while the history scrub is incomplete; [`CellError::Fenced`] on a
    /// fenced cell; engine errors, invalid JSON, or an export record whose
    /// content hash does not verify.
    pub fn export_record(&self, commit_seq: u64) -> Result<Option<ExportRecord>, CellError> {
        if self
            .fork_pin()
            .is_some_and(|pin| commit_seq > pin.main_horizon)
        {
            return Err(CellError::ForkEvidenceForbidden);
        }
        self.read().check_history("export reads")?;
        let Some(record) = self.local_export_record(commit_seq)? else {
            return Ok(None);
        };
        let Some(record_cell_id) = crate::cell_identity::from_bindings(&record.bindings)? else {
            return Err(CellError::BindingMismatch {
                key: crate::cell_identity::KEY.to_owned(),
                expected: "a qualified cell export".to_owned(),
                found: String::new(),
            });
        };
        self.require_cell_id(&record_cell_id)?;
        Ok(Some(record))
    }

    /// [`Self::export_record`] for the store's own use: verified local
    /// history without portable cell provenance, and in a fork its minted
    /// commits too.
    pub(crate) fn local_export_record(
        &self,
        commit_seq: u64,
    ) -> Result<Option<ExportRecord>, CellError> {
        let Some(record) = read_record(&self.conn, commit_seq)? else {
            return Ok(None);
        };
        for entry in &record.entries {
            self.verifier()
                .verify_durable_event(&entry.world, entry.commit_seq, &entry.event)?;
        }
        Ok(Some(record))
    }

    /// A wake-up signal for an exporter waiting for new committed records.
    #[cfg(feature = "native")]
    #[must_use]
    pub fn export_notification(&self) -> Arc<Notify> {
        Arc::clone(&self.export_notify)
    }

    /// Whether a restored command is fenced from automatic external execution.
    ///
    /// A fence is read-only here; hosts must not clear it or resend that
    /// command generation without an explicit reconciliation policy.
    ///
    /// # Errors
    ///
    /// A SQLite read or corrupt fence value failure.
    pub fn perform_is_fenced(&self, command_id: &str) -> Result<bool, CellError> {
        Ok(self.restore_fence(command_id)?.is_fenced())
    }

    /// The generation fenced by the most recent restore, when present.
    /// Hosts may authorize a later generation only after ledgered reconciliation.
    ///
    /// # Errors
    /// A store read or corrupt fence value.
    pub fn perform_fence_generation(&self, command_id: &str) -> Result<Option<u64>, CellError> {
        Ok(self.restore_fence(command_id)?.generation())
    }

    /// Closed durable restore-fence state for `command_id` (`D3`).
    pub(crate) fn restore_fence(
        &self,
        command_id: &str,
    ) -> Result<crate::outbox_generations::RestoreFence, CellError> {
        self.read().check_live()?;
        crate::outbox_generations::RestoreFence::load(&self.conn, command_id)
    }
}

fn table_exists<E: SqlEngine>(conn: &E, name: &str) -> Result<bool, CellError> {
    Ok(conn
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |_row| Ok(()),
        )?
        .is_some())
}

/// Whether `obs_id` was already exported as a pending observation by an earlier
/// commit (`<= prev_seq`). Consults the hash-verified export journal when
/// present so pre-v13 commits that omitted an unattributed first capture never
/// suppress a required v13 export.
pub(crate) fn already_exported_pending<E: SqlEngine>(
    conn: &E,
    obs_id: &str,
    prev_seq: i64,
) -> Result<bool, CellError> {
    let table = crate::source_cursor::SOURCE_EVIDENCE;
    let direct = conn.query_optional(
        &format!(
            "SELECT 1 FROM \"{table}\" \
             WHERE \"observation_id\" = ?1 \
               AND \"captured_commit_seq\" >= 0 AND \"captured_commit_seq\" < ?2 \
             LIMIT 1"
        ),
        params![obs_id, prev_seq],
        |_row| Ok(()),
    )?;
    if direct.is_some() {
        return Ok(true);
    }
    if !obs_id.starts_with("mapping-bundle:") {
        return Ok(false);
    }
    let candidates = conflict_export_candidates(conn, obs_id, prev_seq)?;
    if candidates.is_empty() {
        return Ok(false);
    }
    let mut by_seq = std::collections::BTreeMap::<u64, bool>::new();
    for (seq, fallback_exported) in candidates {
        *by_seq.entry(seq).or_insert(false) |= fallback_exported;
    }
    let has_journal = table_exists(conn, "_norn_export_journal")?;
    let has_receipt = table_exists(conn, crate::system::RECEIPT)?;
    for (seq, fallback_exported) in by_seq {
        if has_journal && let Some(rec) = read_record(conn, seq)? {
            if rec
                .pending_observations
                .iter()
                .any(|p| p.observation_id == obs_id)
            {
                return Ok(true);
            }
            continue;
        }
        if !fallback_exported {
            continue;
        }
        let committed = if has_receipt {
            let seq_i64 = to_i64(seq, "export commit_seq")?;
            conn.query_optional(
                &format!(
                    "SELECT 1 FROM \"{}\" WHERE \"commit_seq\" = ?1",
                    crate::system::RECEIPT
                ),
                params![seq_i64],
                |_row| Ok(()),
            )?
            .is_some()
        } else {
            false
        };
        if !committed {
            return Ok(true);
        }
    }
    Ok(false)
}

fn conflict_export_candidates<E: SqlEngine>(
    conn: &E,
    obs_id: &str,
    prev_seq: i64,
) -> Result<Vec<(u64, bool)>, CellError> {
    let table = crate::source_cursor::SOURCE_EVIDENCE;
    let inbox = crate::system::INBOX;
    let res_table = crate::link_claim_frontier::DISPUTE_RESOLUTION;
    let has_journal = conn
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_norn_export_journal'",
            params![],
            |_row| Ok(()),
        )?
        .is_some();
    let mut candidates = Vec::new();
    let dep_filter = if has_journal {
        ""
    } else {
        " AND json_extract(c.\"observed\", '$.input.acceptedBundleId') = ?2"
    };
    let ev_sql = format!(
        "SELECT e.\"captured_commit_seq\", c.\"consumed_commit_seq\", \
                CASE WHEN json_extract(c.\"observed\", '$.input.acceptedBundleId') = ?2 \
                     THEN 1 ELSE 0 END \
         FROM \"{inbox}\" c \
         JOIN \"{table}\" e ON e.\"observation_id\" = c.\"observation_id\" \
         WHERE substr(c.\"observation_id\", 1, 17) = 'mapping-conflict:' \
           AND e.\"captured_commit_seq\" >= 0 AND e.\"captured_commit_seq\" < ?1{dep_filter}"
    );
    let ev_rows = conn.query(&ev_sql, params![prev_seq, obs_id])?;
    for raw in ev_rows {
        let row = SqlRow(raw);
        let export_seq = to_u64(row.get(0)?, "captured_commit_seq")?.saturating_add(1);
        let consumed: Option<i64> = row.get(1)?;
        let dep_matches = row.get::<i64>(2)? != 0;
        let pending_at_export =
            dep_matches && consumed.is_none_or(|c| u64::try_from(c).ok() > Some(export_seq));
        candidates.push((export_seq, pending_at_export));
    }
    let cons_sql = format!(
        "SELECT c.\"consumed_commit_seq\", \
                EXISTS (SELECT 1 FROM \"{res_table}\" r \
                        WHERE r.\"dispute_id\" = c.\"observation_id\" \
                          AND r.\"commit_seq\" = c.\"consumed_commit_seq\"), \
                CASE WHEN json_extract(c.\"observed\", '$.input.acceptedBundleId') = ?2 \
                     THEN 1 ELSE 0 END \
         FROM \"{inbox}\" c \
         WHERE substr(c.\"observation_id\", 1, 17) = 'mapping-conflict:' \
           AND c.\"consumed_commit_seq\" IS NOT NULL \
           AND c.\"consumed_commit_seq\" <= ?1{dep_filter}"
    );
    let cons_rows = conn.query(&cons_sql, params![prev_seq, obs_id])?;
    for raw in cons_rows {
        let row = SqlRow(raw);
        let seq = to_u64(row.get(0)?, "consumed_commit_seq")?;
        let resolved: i64 = row.get(1)?;
        let dep_matches = row.get::<i64>(2)? != 0;
        candidates.push((seq, dep_matches && resolved != 0));
    }
    let res_rows = if has_journal {
        conn.query(
            &format!(
                "SELECT r.\"commit_seq\", \
                        CASE WHEN json_extract(c.\"observed\", '$.input.acceptedBundleId') = ?2 \
                             THEN 1 ELSE 0 END \
                 FROM \"{res_table}\" r \
                 LEFT JOIN \"{inbox}\" c ON c.\"observation_id\" = r.\"dispute_id\" \
                 WHERE substr(r.\"dispute_id\", 1, 17) = 'mapping-conflict:' \
                   AND r.\"commit_seq\" <= ?1"
            ),
            params![prev_seq, obs_id],
        )?
    } else {
        conn.query(
            &format!(
                "SELECT r.\"commit_seq\", 1 FROM \"{res_table}\" r \
                 JOIN \"{inbox}\" c ON c.\"observation_id\" = r.\"dispute_id\" \
                 WHERE substr(c.\"observation_id\", 1, 17) = 'mapping-conflict:' \
                   AND json_extract(c.\"observed\", '$.input.acceptedBundleId') = ?1 \
                   AND r.\"commit_seq\" <= ?2"
            ),
            params![obs_id, prev_seq],
        )?
    };
    for raw in res_rows {
        let row = SqlRow(raw);
        let seq = to_u64(row.get(0)?, "dispute resolution commit_seq")?;
        let dep_matches = row.get::<i64>(1)? != 0;
        candidates.push((seq, dep_matches));
    }
    Ok(candidates)
}

/// Load the authenticated `Observed` payload for a committed link claim's
/// `observation_id` at `commit_seq` from `_norn_export_journal` (bound to
/// `_norn_receipt` when `reader` is present), so frontier rebuild and drift
/// verification never trust mutable `_norn_inbox.observed` for `source_version`
/// or `event_keys`. Falls back to `_norn_inbox` only when `commit_seq` has not
/// yet been journaled (live in-tx write before `export_journal::record`, or a
/// pre-export cell).
pub(crate) fn authenticated_claim_observed<E: SqlEngine>(
    conn: &E,
    reader: Option<&HostReader<'_, E>>,
    commit_seq: u64,
    claim_id: Option<&str>,
    observation_id: &str,
    committed: bool,
    journal: &mut crate::link_claim_frontier_verify::JournalPass,
) -> Result<Option<Value>, CellError> {
    let corrupt = |msg: &str| CellError::LedgerCorrupt {
        seq: commit_seq,
        reason: format!("unverified claim metadata for {observation_id}: {msg}"),
    };
    if let Some(export) = journal.get(conn, reader, commit_seq)? {
        if let Some(cid) = claim_id
            && !export.receipt.body.written.iter().any(|w| {
                w.object_type == norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE && w.key == cid
            })
        {
            return Err(corrupt("receipt did not write this link claim"));
        }
        if let Some(consumed_val) = export.consumed_input.as_ref() {
            let ConsumedInput::Observation {
                observation_id: ci_id,
                observed,
                members,
                ..
            } = decode_observation_input(consumed_val)
                .map_err(|err| corrupt(&format!("invalid consumed_input: {err}")))?
            else {
                return Ok(None);
            };
            if ci_id == observation_id {
                return Ok(Some(observed));
            }
            if let Some(member) = members
                .into_iter()
                .find(|m| m.observation_id == observation_id)
            {
                return Ok(Some(member.observed));
            }
            return Err(corrupt(
                "claim observation_id missing from consuming commit consumed_input",
            ));
        }
        return authenticated_legacy_claim_observed(conn, reader, observation_id, &corrupt);
    }
    if committed {
        return Err(corrupt("missing export journal record for committed claim"));
    }
    let Some((consumed_seq, encoded)) = conn.query_optional(
        &format!(
            "SELECT \"consumed_commit_seq\", \"observed\" FROM \"{}\" WHERE \"observation_id\" = ?1",
            crate::system::INBOX
        ),
        params![observation_id],
        |row| Ok((row.get::<Option<i64>>(0)?, row.get::<String>(1)?)),
    )?
    else {
        return Ok(None);
    };
    if journal.has_table()
        && let Some(prev_i64) = consumed_seq
        && let Ok(prev_seq) = u64::try_from(prev_i64)
        && prev_seq < commit_seq
        && let Some(reader) = reader
    {
        return reader
            .authenticated_prior_consumed_observed(observation_id, prev_seq)
            .map(Some);
    }
    Ok(Value::from_json_text(&encoded).ok())
}

fn authenticated_legacy_claim_observed<E: SqlEngine>(
    conn: &E,
    reader: Option<&HostReader<'_, E>>,
    observation_id: &str,
    corrupt: &dyn Fn(&str) -> CellError,
) -> Result<Option<Value>, CellError> {
    if observation_id.starts_with("mapping-bundle:") {
        return Err(corrupt("mapping-bundle claim missing consumed_input"));
    }
    let is_dispute = observation_id.starts_with("mapping-conflict:")
        || observation_id.starts_with("mapping-identity:");
    let Some(prev_i64) = conn
        .query_optional(
            &format!(
                "SELECT \"consumed_commit_seq\" FROM \"{}\" WHERE \"observation_id\" = ?1",
                crate::system::INBOX
            ),
            params![observation_id],
            |row| row.get::<Option<i64>>(0),
        )?
        .flatten()
    else {
        if is_dispute {
            return Err(corrupt(
                "missing prior consumed_commit_seq for legacy dispute claim",
            ));
        }
        return Ok(None);
    };
    let prev_seq = u64::try_from(prev_i64)
        .map_err(|err| corrupt(&format!("negative prior consumed_commit_seq: {err}")))?;
    if let Some(reader) = reader {
        return reader
            .authenticated_prior_consumed_observed(observation_id, prev_seq)
            .map(Some);
    }
    let Some(prior_export) = read_record(conn, prev_seq)? else {
        return Err(corrupt("missing prior consuming export journal record"));
    };
    let Some(prior_consumed) = prior_export.consumed_input.as_ref() else {
        return Err(corrupt("prior consuming journal missing consumed_input"));
    };
    let ConsumedInput::Observation {
        observation_id: ci_id,
        observed,
        ..
    } = decode_observation_input(prior_consumed)
        .map_err(|err| corrupt(&format!("invalid prior consumed_input: {err}")))?
    else {
        return Err(corrupt("prior consuming journal is not an observation"));
    };
    if ci_id != observation_id {
        return Err(corrupt("prior consumed observation id mismatch"));
    }
    Ok(Some(observed))
}

/// Resolve a `mapping-conflict:` row's `acceptedBundleId` for commit
/// `commit_seq`. For legacy generically-consumed disputes
/// (`consumed_commit_seq < commit_seq`), reads `acceptedBundleId` exclusively
/// from the prior consuming commit's hash-verified `_norn_export_journal`
/// `consumed_input` (bound to its pre-v13 receipt consuming `dispute_id`)
/// rather than mutable `_norn_inbox.observed`. Shared by both retirement and
/// export dependency capture so they can never disagree.
pub(crate) fn conflict_accepted_bundle_id_for_commit<E: SqlEngine>(
    conn: &E,
    commit_seq: i64,
    dispute_id: &str,
) -> Result<Option<String>, CellError> {
    let Some((consumed_seq, inbox_obs)) = conn.query_optional(
        &format!(
            "SELECT \"consumed_commit_seq\", \"observed\" FROM \"{}\" WHERE \"observation_id\" = ?1",
            crate::system::INBOX
        ),
        params![dispute_id],
        |row| Ok((row.get::<Option<i64>>(0)?, row.get::<String>(1)?)),
    )?
    else {
        return Ok(None);
    };
    let observed_val = if let Some(prev_i64) = consumed_seq
        && prev_i64 < commit_seq
    {
        let prev_seq = u64::try_from(prev_i64).map_err(|err| CellError::LedgerCorrupt {
            seq: 0,
            reason: format!("negative prior consumed_commit_seq for {dispute_id}: {err}"),
        })?;
        let corrupt = |msg: &str| CellError::LedgerCorrupt {
            seq: prev_seq,
            reason: format!("unverified prior consumption for {dispute_id}: {msg}"),
        };
        let Some(prior_export) = read_record(conn, prev_seq)? else {
            return Err(corrupt("missing prior consuming export journal record"));
        };
        let expected_consumed = Consumption::Observation {
            observation_id: dispute_id.to_owned(),
        };
        if prior_export.receipt.body.world != crate::MAIN_WORLD
            || prior_export.receipt.body.consumed.as_ref() != Some(&expected_consumed)
            || prior_export.storage_version.unwrap_or(1)
                >= crate::link_claim_frontier::FRONTIER_STORAGE_VERSION
        {
            return Err(corrupt(
                "prior consuming export journal disagrees with pre-v13 receipt",
            ));
        }
        let Some(prior_consumed) = prior_export.consumed_input.as_ref() else {
            return Err(corrupt("prior consuming journal missing consumed_input"));
        };
        let ConsumedInput::Observation {
            observation_id,
            observed,
            ..
        } = decode_observation_input(prior_consumed)
            .map_err(|err| corrupt(&format!("invalid prior consumed input: {err}")))?
        else {
            return Err(corrupt("prior consuming journal is not an observation"));
        };
        if observation_id != dispute_id {
            return Err(corrupt("prior consumed observation id mismatch"));
        }
        observed
    } else {
        Value::from_json_text(&inbox_obs).map_err(|err| {
            CellError::Encoding(format!("invalid dispute JSON for {dispute_id}: {err}"))
        })?
    };
    Ok(observed_val
        .pointer("/input/acceptedBundleId")
        .and_then(Value::as_str)
        .map(str::to_owned))
}

/// Retire a superseded pending first capture (`acceptedBundleId`) when a
/// `mapping-conflict:` row resolves via `accept-second-as-correction` or
/// `reject`.
pub(crate) fn retire_superseded_conflict_bundle<E: SqlEngine>(
    conn: &E,
    commit_seq: i64,
    dispute_id: &str,
) -> Result<(), CellError> {
    let Some(accepted_id) = conflict_accepted_bundle_id_for_commit(conn, commit_seq, dispute_id)?
    else {
        return Ok(());
    };
    conn.execute(
        &format!(
            "UPDATE \"{}\" SET \"consumed_commit_seq\" = ?1 \
             WHERE \"consumed_commit_seq\" IS NULL AND \"observation_id\" = ?2",
            crate::system::INBOX
        ),
        params![commit_seq, accepted_id],
    )?;
    Ok(())
}
