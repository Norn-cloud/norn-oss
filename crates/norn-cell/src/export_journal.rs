//! Transactional journal of the cell commits that still need object-store export.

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
pub(crate) use crate::export_evidence::{members_valid, restore_source_evidence};
pub(crate) use crate::export_evidence::{
    read_late_source_evidence, read_source_evidence, reprocessed_target,
    restore_late_source_evidence, restore_observation_input,
};
use crate::model::Model;
use crate::read::{LedgerEntry, StoreReader, to_i64, to_u64};
use crate::store::{CellStore, CommitBatch, Consumption, DefinitionInstallRecord, Receipt};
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

/// Capture the exact input being consumed before the commit marks it consumed.
pub(crate) fn consumed_input<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    consumed: Option<&Consumption>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) initial_model: Option<&'a crate::model::ModelDefinitionSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) storage_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) automation_continuation:
        Option<&'a crate::automation_outbox::AutomationOutboxContinuation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) automation_inline: Option<&'a crate::automation_outbox::AutomationInlineEvidence>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(crate) source_evidence: &'a [SourceEvidenceEntry],
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(crate) pending_observations: &'a [crate::PendingObservation],
}

/// Persist a commit's replayable export record in the same engine transaction.
///
/// INGEST-JOURNAL-MEMORY-1: `entries` are the ledger entries this commit's
/// writer just appended (`append_events`), so the record is built from memory
/// instead of reading the ledger span back. Every `created` and `modified`
/// event is still proven here, in every build, against this commit's
/// persisted receipt (#1527 S1): the writer proved it before appending, but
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
) -> Result<(), CellError> {
    let commit_seq = receipt.body.commit_seq;
    let prior: Option<(i64, String)> = engine
        .query_optional(
            r#"SELECT "commit_seq", "hash" FROM "_norn_export_journal" ORDER BY "commit_seq" DESC LIMIT 1"#,
            &[],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
    let previous = match prior {
        Some((seq, hash)) if to_u64(seq, "export commit_seq")? < commit_seq => hash,
        Some((seq, _)) => {
            return Err(CellError::LedgerCorrupt {
                seq: to_u64(seq, "export commit_seq")?,
                reason: "export journal is ahead of the committed receipt".to_owned(),
            });
        }
        None if commit_seq == 1 => GENESIS_HASH.to_owned(),
        // A pre-export cell file has receipts but no original CommitBatch payloads.
        // Keep new writes working while leaving a visible chain gap that the exporter
        // rejects instead of presenting a partial export as complete.
        None => String::new(),
    };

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
    // Each proven event as a ledger reader decodes it, against the receipt
    // just inserted: one read-only pass, so the receipt is verified once.
    let receipts = std::cell::RefCell::default();
    let reader = StoreReader::new(engine, model).with_transaction_verified_receipts(&receipts);
    for entry in entries {
        reader.verify_durable_event(&entry.world, entry.commit_seq, &entry.event)?;
    }
    let (pending_observations, source_evidence) = read_late_source_evidence(engine, commit_seq)?;
    let bindings = bindings(engine)?;
    let store_format: String = engine.query_row(
        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"='format'"),
        &[],
        |row| row.get(0),
    )?;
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
        initial_model: initial_model.as_ref(),
        storage_version,
        automation_continuation: automation.continuation.as_ref(),
        automation_inline: automation.inline.as_ref(),
        source_evidence: &source_evidence,
        pending_observations: &pending_observations,
    };
    // The record's hash and its stored encoding both start from its canonical
    // text; canonicalize it once. A steady-state main-world record stores its
    // residue alone (EXPORT-RESIDUE-1); the hash is the full record's either way.
    let canonical = crate::codec::canonical_json(&export)?;
    let hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(canonical.as_bytes());
    let serialized = if crate::export_journal_residue::eligible(&export) {
        crate::export_journal_residue::encode(engine, &export, &canonical)?
    } else {
        crate::payload_storage::encode_export(engine, &export, &canonical)?
    };
    engine.execute(
        r#"INSERT INTO "_norn_export_journal" ("commit_seq", "hash", "record") VALUES (?1, ?2, ?3)"#,
        params![to_i64(commit_seq, "commit_seq")?, hash, serialized],
    )?;
    Ok(())
}

impl<E: SqlEngine> CellStore<E> {
    /// Return the current commit head without rechecking the complete ledger.
    ///
    /// # Errors
    ///
    /// Engine or sequence-range errors while reading the receipt head.
    pub fn export_commit_count(&self) -> Result<u64, CellError> {
        // S8 (#1551): export reads wait until the history scrub completes.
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
    /// while the history scrub is incomplete (S8); [`CellError::Fenced`] on a
    /// fenced cell; engine errors, invalid JSON, or an export record whose
    /// content hash does not verify.
    pub fn export_record(&self, commit_seq: u64) -> Result<Option<ExportRecord>, CellError> {
        // The lineage's main horizon, not this fork's base: a fork of a fork
        // inherits its parent fork's minted commits below its own base.
        if self
            .fork_pin()
            .is_some_and(|pin| commit_seq > pin.main_horizon)
        {
            return Err(CellError::ForkEvidenceForbidden);
        }
        // S8 (#1551): portable export records wait for the history scrub.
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
