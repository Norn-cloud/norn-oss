//! EXPORT-RESIDUE-1 (Part 2, storage version 9): the compact local
//! encoding of a steady-state main-world export record.
//!
//! An export record repeats what the same transaction already stores: its
//! receipt is the `_norn_receipt` row, its entries are the commit's
//! `_norn_ledger` span, and its store format, model hashes, DDL and bindings
//! change only with a definitions install or a binding. A residue row keeps
//! the rest (`commitSeq`, `previous`, `batch`, `storageVersion`) and names
//! that context by its content address in `_norn_export_context`, so a cell's
//! whole steady-state history typically shares one context row.
//!
//! The portable record does not change: `_norn_export_journal.hash` is still
//! the Norn1 hash of the complete record, and every reader rebuilds the
//! record and checks it against that hash. Every other record (another world,
//! the first commit's initial model, a definitions install, a quantity,
//! consumed or automation commit, or a batch carrying a `command.result`
//! event whose body the packed encoding shares) keeps the packed encoding.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use norn_ir::RuntimeValue as Value;
use norn_ir::canonical::{HashProfile, write_canonical_string};
use serde::{Deserialize, Serialize};

use crate::codec::canonical_json;
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::export::{EXPORT_FORMAT, ExportRecord};
use crate::export_journal::ExportRecordRef;
use crate::read::{LedgerEntry, to_i64, to_u64};
use crate::scrub::{RowBudget, ScrubPages};
use crate::store::{CommitBatch, MAIN_WORLD, Receipt};

/// The version prefix of a residue row's `record` text.
pub(crate) const PREFIX: &str = "norn.cell.export-residue/1:";

/// The domain of a context row's content address.
const CONTEXT_FORMAT: &str = "norn.cell.export-context/1";

/// The most rows one ledger entry may charge: its own row, its payload
/// reference and the referenced body ([`crate::payload_storage::decode_event_budgeted`]).
const ENTRY_ROWS: usize = 4;

/// `_norn_export_context`: one row per distinct context, at its Norn1 address.
pub(crate) const CONTEXT_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_export_context" (
  "hash" TEXT NOT NULL PRIMARY KEY,
  "store_format" TEXT NOT NULL,
  "ddl_hash" TEXT NOT NULL,
  "model_hash" TEXT NOT NULL,
  "ddl_sql" TEXT NOT NULL,
  "bindings" TEXT NOT NULL
)"#;

/// Create the context table; called with the export journal's own schema.
pub(crate) fn init(engine: &impl SqlEngine) -> Result<(), CellError> {
    engine.execute_batch(CONTEXT_DDL)
}

fn corrupt(seq: u64, reason: &str) -> CellError {
    CellError::LedgerCorrupt {
        seq,
        reason: format!("export residue: {reason}"),
    }
}

/// What a residue row stores of its record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Residue {
    commit_seq: u64,
    context: String,
    previous: String,
    batch: CommitBatch,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    events_from_ledger: bool,
    #[serde(
        default,
        skip_serializing_if = "crate::export::is_legacy_storage_version"
    )]
    storage_version: crate::export::ExportStorageVersion,
}

#[expect(
    clippy::let_underscore_must_use,
    reason = "fmt::Write for String is infallible; its trait signature still returns Result"
)]
fn compose_residue_json(
    commit_seq: u64,
    context_hash: &str,
    previous: &str,
    batch_json: &str,
    events_from_ledger: bool,
    storage_version: crate::export::ExportStorageVersion,
) -> String {
    let mut out = String::with_capacity(
        PREFIX
            .len()
            .saturating_add(batch_json.len())
            .saturating_add(context_hash.len())
            .saturating_add(previous.len())
            .saturating_add(128),
    );
    out.push_str(PREFIX);
    out.push_str(r#"{"batch":"#);
    out.push_str(batch_json);
    let _ = write!(out, r#","commitSeq":{commit_seq},"context":"#);
    write_canonical_string(context_hash, &mut out);
    if events_from_ledger {
        out.push_str(r#","eventsFromLedger":true"#);
    }
    out.push_str(r#","previous":"#);
    write_canonical_string(previous, &mut out);
    if let Some(version) = storage_version.as_option() {
        let _ = write!(out, r#","storageVersion":{version}"#);
    }
    out.push('}');
    out
}

/// The record fields a context row holds, in their content-address preimage.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Context {
    format: String,
    store_format: String,
    ddl_hash: String,
    model_hash: String,
    ddl_sql: String,
    bindings: BTreeMap<String, String>,
}

/// Borrowing view of [`Context`] with identical serde layout.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextRef<'a> {
    format: &'a str,
    store_format: &'a str,
    ddl_hash: &'a str,
    model_hash: &'a str,
    ddl_sql: &'a str,
    bindings: &'a BTreeMap<String, String>,
}

impl<'a> ContextRef<'a> {
    const fn of(record: &ExportRecordRef<'a>) -> Self {
        Self {
            format: CONTEXT_FORMAT,
            store_format: record.store_format,
            ddl_hash: record.ddl_hash,
            model_hash: record.model_hash,
            ddl_sql: record.ddl_sql,
            bindings: record.bindings,
        }
    }
}

/// A model's context for one exact set of cell bindings.
#[derive(Debug)]
pub(crate) struct PreparedContext {
    store_format: String,
    bindings: BTreeMap<String, String>,
    canonical: String,
    hash: String,
    context: Arc<Context>,
    canonical_bindings: String,
}

impl PreparedContext {
    pub(crate) fn new(record: &ExportRecordRef<'_>) -> Result<Self, CellError> {
        let canonical = canonical_json(&ContextRef::of(record))?;
        let hash = HashProfile::Norn1.hash_canonical_bytes(canonical.as_bytes());
        let context: Context = serde_json::from_str(&canonical)?;
        let canonical_bindings = canonical_json(&context.bindings)?;
        Ok(Self {
            store_format: record.store_format.to_owned(),
            bindings: record.bindings.clone(),
            canonical,
            hash,
            context: Arc::new(context),
            canonical_bindings,
        })
    }

    pub(crate) fn matches(&self, record: &ExportRecordRef<'_>) -> bool {
        self.store_format == record.store_format && &self.bindings == record.bindings
    }

    fn columns(&self) -> [crate::engine::SqlValue; 6] {
        [
            self.hash.as_str(),
            self.context.store_format.as_str(),
            self.context.ddl_hash.as_str(),
            self.context.model_hash.as_str(),
            self.context.ddl_sql.as_str(),
            self.canonical_bindings.as_str(),
        ]
        .map(crate::engine::SqlValue::from)
    }

    /// Recheck the stored columns on every write. For an older equivalent
    /// spelling, use the full address check and preserve its refusal.
    fn load(
        &self,
        engine: &impl SqlEngine,
        commit_seq: u64,
    ) -> Result<Option<Arc<Context>>, CellError> {
        let equal: Option<i64> = engine.query_optional(
            r#"SELECT CASE WHEN "store_format" COLLATE BINARY = ?2
                AND "ddl_hash" COLLATE BINARY = ?3 AND "model_hash" COLLATE BINARY = ?4
                AND "ddl_sql" COLLATE BINARY = ?5 AND "bindings" COLLATE BINARY = ?6
                THEN 1 ELSE 0 END FROM "_norn_export_context" WHERE "hash"=?1"#,
            self.columns().as_ref(),
            |row| row.get(0),
        )?;
        match equal {
            Some(1) => Ok(Some(Arc::clone(&self.context))),
            None => Ok(None),
            Some(_) => load_context(engine, &self.hash, commit_seq).map(|row| row.map(Arc::new)),
        }
    }
}

/// Whether `record` is a steady-state main-world commit the residue
/// reconstructs exactly from its receipt, ledger span and context.
pub(crate) fn eligible(record: &ExportRecordRef<'_>) -> bool {
    record.format == EXPORT_FORMAT
        && record.batch.world == MAIN_WORLD
        && record.receipt.body.fork_pin.is_none()
        && record.quantity_input.is_none()
        && record.consumed_input.is_none()
        && record.initial_model.is_none()
        && record.definition_install.is_none()
        && record.automation_continuation.is_none()
        && record.automation_inline.is_none()
        && record.source_evidence.is_empty()
        && record.pending_observations.is_empty()
        && !record
            .batch
            .events
            .iter()
            .any(|event| event.get("type").and_then(Value::as_str) == Some("command.result"))
}

/// Write `record`'s context row (or prove the stored one equal) and return
/// its residue text. `canonical` is the record's Norn1 text: debug builds
/// rebuild the record from what was written and refuse the commit unless its
/// bytes are equal.
#[allow(
    clippy::too_many_arguments,
    reason = "reuses pre-canonicalized commit text and context during commit-time residue encoding"
)]
pub(crate) fn encode(
    engine: &impl SqlEngine,
    record: &ExportRecordRef<'_>,
    prepared: &PreparedContext,
    canonical: &str,
    quoted_ddl: &str,
    pre: Option<&crate::export_journal::canonical_ddl::PreCanonicalExport<'_>>,
    scope_already_checked: bool,
) -> Result<String, CellError> {
    let commit_seq = record.receipt.body.commit_seq;
    if !scope_already_checked {
        crate::payload_storage::check_batch_scope(engine, &record.batch.scope)?;
    }
    if let Some(stored) = prepared.load(engine, commit_seq)? {
        if !Arc::ptr_eq(&stored, &prepared.context)
            && canonical_json(&*stored)? != prepared.canonical
        {
            return Err(corrupt(
                commit_seq,
                "a context row disagrees with its address",
            ));
        }
    } else {
        engine.execute(
            r#"INSERT INTO "_norn_export_context" ("hash","store_format","ddl_hash","model_hash","ddl_sql","bindings") VALUES (?1,?2,?3,?4,?5,?6)"#,
            prepared.columns().as_ref(),
        )?;
    }
    let omit_events = !record.batch.events.is_empty()
        && record.batch.events.len() == record.entries.len()
        && record
            .batch
            .events
            .iter()
            .zip(record.entries.iter())
            .all(|(batch_event, entry)| batch_event == &entry.event);
    let owned_batch;
    let batch_json = match (omit_events, pre) {
        (true, Some(pre)) => pre.batch_without_events,
        (false, Some(pre)) => pre.batch,
        (true, None) => {
            let mut stripped = record.batch.clone();
            stripped.events.clear();
            owned_batch = canonical_json(&stripped)?;
            owned_batch.as_str()
        }
        (false, None) => {
            owned_batch = canonical_json(record.batch)?;
            owned_batch.as_str()
        }
    };
    let text = compose_residue_json(
        commit_seq,
        &prepared.hash,
        record.previous,
        batch_json,
        omit_events,
        record.storage_version,
    );
    #[cfg(debug_assertions)]
    {
        let mut cursor =
            ResidueCursor::open(text.get(PREFIX.len()..).unwrap_or_default(), commit_seq)?;
        let rebuilt = cursor
            .step_with_context(engine, &mut RowBudget::new(usize::MAX), Some(prepared))?
            .ok_or_else(|| corrupt(commit_seq, "an unbounded read yielded"))?;
        if crate::export_journal::canonical_ddl::for_rebuilt(
            &rebuilt,
            &prepared.context.ddl_sql,
            quoted_ddl,
        )? != canonical
        {
            return Err(corrupt(
                commit_seq,
                "the rebuilt record differs from the written one",
            ));
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = (canonical, quoted_ddl);
    Ok(text)
}

/// The context row at `hash`, after recomputing its address from its columns.
fn load_context(
    engine: &impl SqlEngine,
    hash: &str,
    commit_seq: u64,
) -> Result<Option<Context>, CellError> {
    let row: Option<(String, String, String, String, String)> = engine.query_optional(
        r#"SELECT "store_format","ddl_hash","model_hash","ddl_sql","bindings" FROM "_norn_export_context" WHERE "hash"=?1"#,
        params![hash],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    )?;
    let Some((store_format, ddl_hash, model_hash, ddl_sql, bindings)) = row else {
        return Ok(None);
    };
    let context = Context {
        format: CONTEXT_FORMAT.to_owned(),
        store_format,
        ddl_hash,
        model_hash,
        ddl_sql,
        bindings: serde_json::from_str(&bindings)?,
    };
    if crate::codec::hash_json(&context)? != hash {
        return Err(corrupt(
            commit_seq,
            "a context row does not hash to its address",
        ));
    }
    Ok(Some(context))
}

/// Rebuild the record of residue text `encoded` (after [`PREFIX`]) at
/// `commit_seq`. The caller checks the rebuilt record's hash against the
/// journal row's, as it does for every encoding.
pub(crate) fn decode(
    engine: &impl SqlEngine,
    encoded: &str,
    commit_seq: u64,
) -> Result<ExportRecord, CellError> {
    let mut cursor = ResidueCursor::open(encoded, commit_seq)?;
    cursor
        .step(engine, &mut RowBudget::new(usize::MAX))?
        .ok_or_else(|| corrupt(commit_seq, "an unbounded read yielded"))
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum ResidueStage {
    CheckScope,
    LoadContext,
    LoadReceipt {
        context: Arc<Context>,
    },
    ReadLedger {
        context: Arc<Context>,
        receipt: Arc<Receipt>,
        entries: ScrubPages<LedgerEntry>,
    },
    Ready {
        context: Arc<Context>,
        receipt: Arc<Receipt>,
        entries: ScrubPages<LedgerEntry>,
    },
}

/// A residue record's resumable reader under a shared [`RowBudget`]: the
/// bound scope, the context row, the receipt row, then the ledger span in
/// pages, each row charged as it is read.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct ResidueCursor {
    residue: Arc<Residue>,
    stage: ResidueStage,
}

impl ResidueCursor {
    /// Parse residue text `encoded` (after [`PREFIX`]) bound to `commit_seq`.
    pub(crate) fn open(encoded: &str, commit_seq: u64) -> Result<Self, CellError> {
        let value: Value = serde_json::from_str(encoded)?;
        let residue: Residue = norn_ir::runtime::decode(&value).map_err(CellError::Encoding)?;
        if residue.commit_seq != commit_seq {
            return Err(corrupt(commit_seq, "the residue names another commit"));
        }
        Ok(Self {
            residue: Arc::new(residue),
            stage: ResidueStage::CheckScope,
        })
    }

    /// Advance within `budget`: `Ok(Some(record))` once rebuilt, `Ok(None)`
    /// when the budget is spent first.
    pub(crate) fn step(
        &mut self,
        engine: &impl SqlEngine,
        budget: &mut RowBudget,
    ) -> Result<Option<ExportRecord>, CellError> {
        self.step_with_context(engine, budget, None)
    }

    fn step_with_context(
        &mut self,
        engine: &impl SqlEngine,
        budget: &mut RowBudget,
        prepared: Option<&PreparedContext>,
    ) -> Result<Option<ExportRecord>, CellError> {
        let commit_seq = self.residue.commit_seq;
        loop {
            match &mut self.stage {
                ResidueStage::CheckScope => {
                    if budget.exhausted() {
                        return Ok(None);
                    }
                    crate::payload_storage::check_batch_scope(engine, &self.residue.batch.scope)?;
                    budget.charge(1);
                    self.stage = ResidueStage::LoadContext;
                }
                ResidueStage::LoadContext => {
                    if budget.exhausted() {
                        return Ok(None);
                    }
                    let context = if let Some(prepared) =
                        prepared.filter(|prepared| prepared.hash == self.residue.context)
                    {
                        prepared.load(engine, commit_seq)?
                    } else {
                        load_context(engine, &self.residue.context, commit_seq)?.map(Arc::new)
                    }
                    .ok_or_else(|| corrupt(commit_seq, "the context row is missing"))?;
                    budget.charge(1);
                    self.stage = ResidueStage::LoadReceipt { context };
                }
                ResidueStage::LoadReceipt { context } => {
                    if budget.exhausted() {
                        return Ok(None);
                    }
                    let receipt = Arc::new(load_receipt(engine, commit_seq)?);
                    budget.charge(1);
                    let context = Arc::clone(context);
                    self.stage = ResidueStage::ReadLedger {
                        context,
                        receipt,
                        entries: ScrubPages::default(),
                    };
                }
                ResidueStage::ReadLedger {
                    context,
                    receipt,
                    entries,
                } => {
                    if budget.remaining() < ENTRY_ROWS {
                        return Ok(None);
                    }
                    let done = read_ledger_page(engine, commit_seq, receipt, entries, budget)?;
                    if done {
                        let context = Arc::clone(context);
                        let receipt = Arc::clone(receipt);
                        let entries = std::mem::take(entries);
                        self.stage = ResidueStage::Ready {
                            context,
                            receipt,
                            entries,
                        };
                    }
                }
                ResidueStage::Ready {
                    context,
                    receipt,
                    entries,
                } => {
                    return Ok(Some(assemble_record(
                        &self.residue,
                        context,
                        receipt,
                        entries,
                    )));
                }
            }
        }
    }
}

/// Read the next ledger page of this commit, at most as many rows as `budget`
/// can pay for at their highest cost. Returns `true` once the final page was read.
fn read_ledger_page(
    engine: &impl SqlEngine,
    commit_seq: u64,
    receipt: &Receipt,
    entries: &mut ScrubPages<LedgerEntry>,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    if receipt.body.event_count == 0 {
        return Ok(true);
    }
    let first_seq = receipt.body.first_event_seq;
    let end_seq = first_seq
        .checked_add(receipt.body.event_count)
        .ok_or_else(|| corrupt(commit_seq, "receipt event span overflow"))?;
    let start_seq = entries
        .last()
        .map_or(first_seq, |entry| entry.seq.saturating_add(1));
    if start_seq >= end_seq {
        return Ok(true);
    }
    let page = budget.remaining() / ENTRY_ROWS;
    let limit = i64::try_from(page)
        .unwrap_or(MAX_SAFE_INTEGER)
        .min(MAX_SAFE_INTEGER);
    let rows = engine.query(
        r#"SELECT "seq","commit_seq","world","event","prev_hash","hash" FROM "_norn_ledger" WHERE "seq">=?1 AND "seq"<?2 AND "commit_seq"=?3 ORDER BY "seq" LIMIT ?4"#,
        params![
            to_i64(start_seq, "seq")?,
            to_i64(end_seq, "seq")?,
            to_i64(commit_seq, "commit_seq")?,
            limit
        ],
    )?;
    let done = rows.len() < page;
    let mut batch = Vec::with_capacity(rows.len());
    for values in rows {
        budget.charge(1);
        let row = SqlRow(values);
        let seq = to_u64(row.get(0)?, "seq")?;
        let world: String = row.get(2)?;
        let event = crate::payload_storage::decode_event_budgeted(
            engine,
            seq,
            &world,
            &row.get::<String>(3)?,
            budget,
        )?;
        batch.push(LedgerEntry {
            seq,
            commit_seq: to_u64(row.get(1)?, "commit_seq")?,
            world,
            event,
            prev_hash: crate::codec::decode_ledger_hash(&row, 4)?,
            hash: crate::codec::decode_ledger_hash(&row, 5)?,
            fork_pin: None,
        });
    }
    entries.push(batch);
    Ok(done)
}

/// The complete record: the residue's own fields, its context, receipt and
/// ledger span, and every field eligibility requires absent.
fn assemble_record(
    residue: &Residue,
    context: &Context,
    receipt: &Receipt,
    entries: &ScrubPages<LedgerEntry>,
) -> ExportRecord {
    let mut batch = residue.batch.clone();
    if residue.events_from_ledger {
        batch.events = entries.iter().map(|entry| entry.event.clone()).collect();
    }
    ExportRecord {
        format: EXPORT_FORMAT.to_owned(),
        store_format: context.store_format.clone(),
        ddl_hash: context.ddl_hash.clone(),
        model_hash: context.model_hash.clone(),
        ddl_sql: context.ddl_sql.clone(),
        bindings: context.bindings.clone(),
        previous: residue.previous.clone(),
        batch,
        quantity_input: None,
        receipt: receipt.clone(),
        entries: entries.iter().cloned().collect(),
        consumed_input: None,
        definition_install: None,
        initial_model: crate::export::ExportInitialModel::None,
        storage_version: residue.storage_version,
        automation_continuation: crate::export::ExportAutomationContinuation::None,
        automation_inline: crate::export::ExportAutomationInline::None,
        source_evidence: Vec::new(),
        pending_observations: Vec::new(),
    }
}

/// Whether `commit_seq`'s journal row is a residue. A diagnosis of the
/// provable journal prefix (`restore`) ends before a residue its source rows
/// no longer rebuild, as at a lost journal row.
#[cfg(feature = "native")]
pub(crate) fn is_residue(engine: &impl SqlEngine, commit_seq: u64) -> Result<bool, CellError> {
    let residue: Option<i64> = engine.query_optional(
        r#"SELECT substr("record",1,?2)=?3 FROM "_norn_export_journal" WHERE "commit_seq"=?1"#,
        params![
            to_i64(commit_seq, "commit_seq")?,
            i64::try_from(PREFIX.len()).map_err(|_overflow| CellError::OutOfRange("prefix"))?,
            PREFIX
        ],
        |row| row.get(0),
    )?;
    Ok(residue == Some(1))
}

/// The hash-verified receipt row of `commit_seq`.
fn load_receipt(engine: &impl SqlEngine, commit_seq: u64) -> Result<Receipt, CellError> {
    let rows = engine.query(
        r#"SELECT "commit_seq","world","idempotency_key","request_hash","receipt","receipt_hash" FROM "_norn_receipt" WHERE "commit_seq"=?1"#,
        params![to_i64(commit_seq, "commit_seq")?],
    )?;
    crate::read::decode_receipts(rows)?
        .into_iter()
        .find(|receipt| receipt.body.commit_seq == commit_seq)
        .ok_or_else(|| corrupt(commit_seq, "the receipt row is missing"))
}

/// Verify every zero-write delete observation receipt in `_norn_receipt` still
/// matches its consumed `_norn_inbox` row against `_norn_export_journal`.
/// Failing closed here guarantees `_norn_inbox/source_delete` is complete for
/// absent-subject deletes without scanning zero-write receipts on every upsert.
pub(crate) fn verify_zero_write_delete_inbox<E: SqlEngine>(
    reader: &crate::read::HostReader<'_, E>,
    journal: &mut crate::link_claim_frontier_verify::JournalPass,
) -> Result<(), CellError> {
    if !journal.has_table() {
        return Err(CellError::LedgerCorrupt {
            seq: 0,
            reason: "missing export journal table during delete inbox verification".to_owned(),
        });
    }
    let conn = reader.conn;
    let rows = conn.query(
        &format!(
            "SELECT \"commit_seq\" FROM \"{}\" \
             WHERE \"world\" = ?1 \
               AND (\"receipt_kind\" & 8) != 0",
            crate::system::RECEIPT,
        ),
        params![MAIN_WORLD],
    )?;
    for raw in rows {
        let commit_seq_i64: i64 = SqlRow(raw).get(0)?;
        let commit_seq = u64::try_from(commit_seq_i64).map_err(|err| CellError::LedgerCorrupt {
            seq: 0,
            reason: format!("negative zero-write commit_seq: {err}"),
        })?;
        let Some(export) = journal.get(conn, Some(reader), commit_seq)? else {
            let Some(receipt) = reader.receipt_at(commit_seq)? else {
                return Err(CellError::LedgerCorrupt {
                    seq: commit_seq,
                    reason: "missing receipt for zero-write observation".to_owned(),
                });
            };
            let ordinary_observation = matches!(
                receipt.body.consumed,
                Some(crate::Consumption::Observation { observation_id })
                    if !observation_id.starts_with("mapping-bundle:")
                        && !observation_id.starts_with("mapping-page:")
            );
            if journal.precedes_journal(conn, Some(reader), commit_seq, ordinary_observation)? {
                continue;
            }
            return Err(CellError::LedgerCorrupt {
                seq: commit_seq,
                reason: "missing export journal record for zero-write observation".to_owned(),
            });
        };
        let Some(consumed_val) = export.consumed_input.as_ref() else {
            continue;
        };
        let crate::export_journal::ConsumedInput::Observation {
            observation_id,
            observed,
            members,
            ..
        } = crate::export_journal::decode_observation_input(consumed_val).map_err(|err| {
            CellError::LedgerCorrupt {
                seq: commit_seq,
                reason: format!("invalid zero-write consumed_input: {err}"),
            }
        })?
        else {
            continue;
        };
        let candidates: Vec<(String, Value)> = if observation_id.starts_with("mapping-bundle:") {
            vec![(observation_id, observed)]
        } else if observation_id.starts_with("mapping-page:") {
            members
                .into_iter()
                .filter(|m| m.observation_id.starts_with("mapping-bundle:"))
                .map(|m| (m.observation_id, m.observed))
                .collect()
        } else {
            continue;
        };
        for (obs_id, auth_observed) in candidates {
            verify_zero_write_delete_candidate(
                conn,
                commit_seq,
                commit_seq_i64,
                &obs_id,
                &auth_observed,
            )?;
        }
    }
    Ok(())
}

/// Exact JSON pointer paths matched by `_norn_inbox/source_delete` so the
/// zero-write delete audit enforces byte-for-byte UTF-8 equality on every
/// indexed predicate (preventing canonically equivalent non-NFC tampering).
const ZERO_WRITE_DELETE_INDEXED_POINTERS: [&str; 7] = [
    "/input/input/connectorInstance",
    "/input/input/partition",
    "/input/raw/source",
    "/input/raw/source_id",
    "/input/raw/kind",
    "/input/input/mapping",
    "/input/input/dataset",
];

fn verify_zero_write_delete_candidate<E: SqlEngine>(
    conn: &E,
    commit_seq: u64,
    commit_seq_i64: i64,
    obs_id: &str,
    auth_observed: &Value,
) -> Result<(), CellError> {
    let is_delete = auth_observed
        .pointer("/input/raw/kind")
        .and_then(Value::as_str)
        == Some("delete")
        || matches!(
            auth_observed.pointer("/input/deletes"),
            Some(Value::Array(deletes)) if !deletes.is_empty()
        );
    if !is_delete {
        return Ok(());
    }
    let Some((inbox_json, consumed_seq)) = conn.query_optional(
        &format!(
            "SELECT \"observed\", \"consumed_commit_seq\" FROM \"{}\" \
             WHERE \"observation_id\" = ?1",
            crate::system::INBOX,
        ),
        params![obs_id],
        |row| Ok((row.get::<String>(0)?, row.get::<Option<i64>>(1)?)),
    )?
    else {
        return Err(CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: format!("missing inbox row for zero-write delete {obs_id}"),
        });
    };
    let inbox_val = Value::from_json_text(&inbox_json).map_err(|err| CellError::LedgerCorrupt {
        seq: commit_seq,
        reason: format!("corrupt inbox JSON for zero-write delete {obs_id}: {err}"),
    })?;
    let indexed_fields_match = ZERO_WRITE_DELETE_INDEXED_POINTERS.iter().all(|ptr| {
        inbox_val.pointer(ptr).and_then(Value::as_str)
            == auth_observed.pointer(ptr).and_then(Value::as_str)
    });
    if consumed_seq != Some(commit_seq_i64)
        || !indexed_fields_match
        || canonical_json(&inbox_val)? != canonical_json(auth_observed)?
    {
        return Err(CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: format!("tampered inbox row for zero-write delete {obs_id}"),
        });
    }
    Ok(())
}
