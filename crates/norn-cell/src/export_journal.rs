use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{FactChange, RuntimeValue as Value};
use serde::{Deserialize, Serialize};

use crate::action_sight::Sight;
use crate::codec::{canonical_json, hash_json};
use crate::commit_log::{Entry, NewEntry};
use crate::compression::PackDictionary;
use crate::engine::{SqlEngine, SqlRow, SqlValue, params_ref};
use crate::error::CellError;
use crate::export::{
    EXPORT_FORMAT, ExportInitialModel, ExportInitialModelRef, ExportRecord, ExportStorageVersion,
};
use crate::model::{Model, ModelDefinitionSnapshot};
use crate::read::{HostReader, LedgerEntry, definition_by_version};
use crate::store::{
    CommitBatch, Consumption, DefinitionInstallRecord, DefinitionReadmission, EffectRow,
    FactWriteRow, HostStore, InstalledDefinitionSet, LinkChange, MarkingDeclassification, Receipt,
    WriteRead,
};
use crate::system::META;

pub(crate) const CONTEXT_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_export_context" (
  "id" INTEGER NOT NULL PRIMARY KEY,
  "store_format" TEXT NOT NULL,
  "ddl_hash" TEXT NOT NULL,
  "model_hash" TEXT NOT NULL,
  "bindings_hash" TEXT NOT NULL,
  "ddl_sql" TEXT NOT NULL,
  "bindings" TEXT NOT NULL,
  UNIQUE ("store_format", "ddl_hash", "model_hash", "bindings_hash")
)"#;

const NORMALIZED_JOURNAL_VERSION: u8 = 2;

pub(crate) fn init(engine: &impl SqlEngine) -> Result<(), CellError> {
    engine.execute_batch(CONTEXT_DDL)
}

#[derive(Debug, Clone)]
pub(crate) struct ExportContext {
    pub(crate) store_format: String,
    pub(crate) ddl_hash: String,
    pub(crate) model_hash: String,
    pub(crate) ddl_sql: String,
    pub(crate) bindings: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompactBatch {
    scope: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    writes: Vec<FactWriteRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_reads: Vec<norn_kernel::FactExpectation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_reference_reads: Vec<norn_kernel::FactExpectation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_property_reads: Vec<(norn_kernel::FactExpectation, Vec<String>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_write_reads: Vec<WriteRead>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_predicate_reads: Vec<(norn_ir::ObjectTypeName, Vec<String>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_historical_reads: Vec<norn_kernel::FactExpectation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_derived_properties: Vec<(norn_kernel::FactKey, Vec<String>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_value_reads: Vec<norn_kernel::FactExpectation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_events: Vec<u64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    marking_action_call_labels: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result_sources: Option<norn_kernel::action_commit::v2_exec::ResultSources>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    facts: Vec<FactChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    marking_declassifications: Vec<MarkingDeclassification>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    links: Vec<LinkChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    effects: Vec<EffectRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    events_override: Option<Vec<Value>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompactDefinitionInstall {
    version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<String>,
    #[serde(default, skip_serializing_if = "crate::store::is_zero")]
    layout_revision: u64,
    model: ModelDefinitionSnapshot,
    diff: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    readmission: Option<DefinitionReadmission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retained: Option<crate::retained::RetainedDefinitionChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    riding: Vec<crate::retained::RetainedDefinitionChange>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormalizedEnvelope {
    norn_export_journal: u8,
    context_id: i64,
    batch: CompactBatch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quantity_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consumed_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    definition_install: Option<CompactDefinitionInstall>,
    #[serde(default, skip_serializing_if = "ExportInitialModel::is_none")]
    initial_model: ExportInitialModel,
    #[serde(
        default,
        skip_serializing_if = "crate::export::is_legacy_storage_version"
    )]
    storage_version: ExportStorageVersion,
}

pub(crate) type Contexts = BTreeMap<i64, ExportContext>;

fn load_context(
    engine: &impl SqlEngine,
    context_id: i64,
    commit_seq: u64,
    contexts: &mut Contexts,
    decode: impl FnOnce(&SqlValue) -> Result<String, CellError>,
) -> Result<ExportContext, CellError> {
    if let Some(cached) = contexts.get(&context_id) {
        return Ok(cached.clone());
    }
    let ctx = engine
        .query_optional_ref(
            r#"SELECT "store_format", "ddl_hash", "model_hash", "ddl_sql", "bindings" FROM "_norn_export_context" WHERE "id" = ?1"#,
            params_ref![context_id],
            |row| {
                let ddl_sql = decode(row.get_ref(3)?)?;
                let bindings_raw: String = row.get(4)?;
                let bindings: BTreeMap<String, String> = serde_json::from_str(&bindings_raw)?;
                Ok(ExportContext {
                    store_format: row.get(0)?,
                    ddl_hash: row.get(1)?,
                    model_hash: row.get(2)?,
                    ddl_sql,
                    bindings,
                })
            },
        )?
        .ok_or_else(|| CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: "export journal context row is missing".to_owned(),
        })?;
    contexts.insert(context_id, ctx.clone());
    Ok(ctx)
}

fn intern_context(
    engine: &impl SqlEngine,
    store_format: &str,
    ddl_hash: &str,
    model_hash: &str,
    ddl_sql: &str,
    bindings: &BTreeMap<String, String>,
) -> Result<i64, CellError> {
    let bindings_json = canonical_json(bindings)?;
    let bindings_hash = hash_json(&bindings_json)?;
    if let Some(existing) = engine.query_optional_ref(
        r#"SELECT "id" FROM "_norn_export_context" WHERE "store_format" = ?1 AND "ddl_hash" = ?2 AND "model_hash" = ?3 AND "bindings_hash" = ?4"#,
        params_ref![store_format, ddl_hash, model_hash, bindings_hash],
        |r| r.get::<i64>(0),
    )? {
        return Ok(existing);
    }
    let stored_ddl = crate::compression::encode_payload_with_conn(engine, ddl_sql, None)?;
    engine.execute_ref(
        r#"INSERT OR IGNORE INTO "_norn_export_context" ("store_format", "ddl_hash", "model_hash", "bindings_hash", "ddl_sql", "bindings") VALUES (?1, ?2, ?3, ?4, ?5, ?6)"#,
        params_ref![
            store_format,
            ddl_hash,
            model_hash,
            bindings_hash,
            stored_ddl,
            bindings_json
        ],
    )?;
    engine
        .query_optional_ref(
            r#"SELECT "id" FROM "_norn_export_context" WHERE "store_format" = ?1 AND "ddl_hash" = ?2 AND "model_hash" = ?3 AND "bindings_hash" = ?4"#,
            params_ref![store_format, ddl_hash, model_hash, bindings_hash],
            |r| r.get::<i64>(0),
        )?
        .ok_or_else(|| CellError::Engine("export context was not retained".to_owned()))
}

fn batch_of(kept: CompactBatch, receipt: &Receipt, entries: &[LedgerEntry]) -> CommitBatch {
    let events = match kept.events_override {
        Some(ev) => ev,
        None => entries.iter().map(|e| e.event.clone()).collect(),
    };
    CommitBatch {
        world: receipt.body.world.clone(),
        scope: kept.scope,
        logical_time: receipt.body.logical_time,
        idempotency_key: receipt.body.idempotency_key.clone(),
        consumes: receipt.body.consumed.clone(),
        quantity: receipt.body.quantity.as_ref().cloned(),
        quantity_intent: receipt.body.quantity_intent.clone(),
        writes: kept.writes,
        marking_reads: kept.marking_reads,
        marking_reference_reads: kept.marking_reference_reads,
        marking_property_reads: kept.marking_property_reads,
        marking_write_reads: kept.marking_write_reads,
        marking_predicate_reads: kept.marking_predicate_reads,
        marking_historical_reads: kept.marking_historical_reads,
        marking_derived_properties: kept.marking_derived_properties,
        marking_value_reads: kept.marking_value_reads,
        marking_events: kept.marking_events,
        marking_action_call_labels: kept.marking_action_call_labels,
        result_sources: kept.result_sources,
        facts: kept.facts,
        marking_declassifications: kept.marking_declassifications,
        links: kept.links,
        events,
        effects: kept.effects,
    }
}

pub(crate) fn saved_as_written(
    engine: &impl SqlEngine,
    model: &Model,
    entry: &Entry,
    (written, hash): (&ExportRecordRef<'_>, &str),
) -> Result<(), CellError> {
    if entry.head.export != hash {
        return Err(unverified(entry.commit_seq));
    }
    let env: NormalizedEnvelope = serde_json::from_str(entry.journal())?;
    if written.definition_install.is_some() || !written.initial_model.is_none() {
        return record_of_entry(engine, entry, &mut Contexts::new()).map(|_record| ());
    }
    let context = load_context(
        engine,
        env.context_id,
        entry.commit_seq,
        &mut Contexts::new(),
        |ddl| model.decode_ddl(engine, ddl),
    )?;
    let same = env.norn_export_journal == NORMALIZED_JOURNAL_VERSION
        && env.definition_install.is_none()
        && env.initial_model.is_none()
        && env.storage_version == written.storage_version
        && context.store_format == written.store_format
        && context.ddl_hash == written.ddl_hash
        && context.model_hash == written.model_hash
        && context.ddl_sql == written.ddl_sql
        && canonical_json(&context.bindings)? == canonical_json(written.bindings)?
        && entry.receipt.hash == written.receipt.hash
        && entry.previous_hashes()?.0 == written.previous
        && canonical_json(&env.quantity_input)? == canonical_json(&written.quantity_input)?
        && canonical_json(&env.consumed_input)? == canonical_json(&written.consumed_input)?;
    let batch = batch_of(env.batch, &entry.receipt, &entry.ledger_entries()?);
    if !same || hash_json(&batch)? != entry.receipt.body.request_hash {
        return Err(unverified(entry.commit_seq));
    }
    Ok(())
}

pub(crate) struct Around {
    pub(crate) receipt: Receipt,
    pub(crate) entries: Vec<LedgerEntry>,
    pub(crate) previous: String,
}

pub(crate) fn record_of_journal(
    engine: &impl SqlEngine,
    journal: &str,
    around: Around,
    contexts: &mut Contexts,
) -> Result<ExportRecord, CellError> {
    let Around {
        receipt,
        entries,
        previous,
    } = around;
    let commit_seq = receipt.body.commit_seq;
    let env: NormalizedEnvelope =
        serde_json::from_str(journal).map_err(|_err| unverified(commit_seq))?;
    if env.norn_export_journal != NORMALIZED_JOURNAL_VERSION {
        return Err(CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: "unsupported normalized export journal version".to_owned(),
        });
    }
    let ctx = load_context(engine, env.context_id, commit_seq, contexts, |ddl| {
        crate::compression::decode_payload(engine, ddl)
    })?;
    let batch = batch_of(env.batch, &receipt, &entries);
    let definition_install = env
        .definition_install
        .map(|di| -> Result<DefinitionInstallRecord, CellError> {
            let mut installed: InstalledDefinitionSet = definition_by_version(engine, di.version)?
                .ok_or_else(|| CellError::LedgerCorrupt {
                    seq: commit_seq,
                    reason: "retained definition version row is missing".to_owned(),
                })?;
            installed.layout = di.layout;
            installed.layout_revision = di.layout_revision;
            Ok(DefinitionInstallRecord {
                installed,
                model: di.model,
                diff: di.diff,
                readmission: di.readmission,
                retained: di.retained,
                riding: di.riding,
            })
        })
        .transpose()?;
    Ok(ExportRecord {
        format: EXPORT_FORMAT.to_owned(),
        store_format: ctx.store_format,
        ddl_hash: ctx.ddl_hash,
        model_hash: ctx.model_hash,
        ddl_sql: ctx.ddl_sql,
        bindings: ctx.bindings,
        previous,
        batch,
        quantity_input: env.quantity_input,
        receipt,
        entries,
        consumed_input: env.consumed_input,
        definition_install,
        initial_model: env.initial_model,
        storage_version: env.storage_version,
    })
}

fn unverified(commit_seq: u64) -> CellError {
    CellError::LedgerCorrupt {
        seq: commit_seq,
        reason: "export journal record does not verify".to_owned(),
    }
}

pub(crate) fn record_of_entry(
    engine: &impl SqlEngine,
    entry: &Entry,
    contexts: &mut Contexts,
) -> Result<ExportRecord, CellError> {
    let around = Around {
        receipt: entry.receipt.clone(),
        entries: entry.ledger_entries()?,
        previous: entry.previous_hashes()?.0,
    };
    let record = record_of_journal(engine, entry.journal(), around, contexts)?;
    if record.format != EXPORT_FORMAT || record.hash()? != entry.head.export {
        return Err(unverified(entry.commit_seq));
    }
    Ok(record)
}

pub(crate) fn read_record(
    engine: &impl SqlEngine,
    commit_seq: u64,
) -> Result<Option<ExportRecord>, CellError> {
    let Some(entry) = crate::commit_log::entry_at(engine, commit_seq)? else {
        crate::commit_log::check_end(engine, commit_seq.saturating_sub(1))?;
        return Ok(None);
    };
    record_of_entry(engine, &entry, &mut Contexts::new()).map(Some)
}

pub(crate) fn initial_model(
    engine: &impl SqlEngine,
) -> Result<(String, crate::model::ModelDefinitionSnapshot), CellError> {
    if let Some(record) = read_record(engine, 1)?
        && let ExportInitialModel::Snapshot(initial) = record.initial_model
    {
        return Ok((record.ddl_hash, initial));
    }
    Err(CellError::LedgerCorrupt {
        seq: 1,
        reason: "first export record has no typed initial model".to_owned(),
    })
}

pub(crate) fn head_hash(engine: &impl SqlEngine) -> Result<Option<(u64, String)>, CellError> {
    let newest = crate::commit_log::newest_commit(engine)?;
    Ok(crate::commit_log::head_at(engine, newest)?.map(|head| (newest, head.export)))
}

pub(crate) fn consumed_input<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    consumed: Option<&Consumption>,
) -> Result<Option<Value>, CellError> {
    let Some(consumed) = consumed else {
        return Ok(None);
    };
    let not_pending = || CellError::NotPending(consumed.clone());
    let input = match consumed {
        Consumption::Observation { observation_id } => {
            let p = reader
                .pending_observation(observation_id)?
                .ok_or_else(not_pending)?;
            ConsumedInput::Observation(JournalObservation {
                position: p.position,
                observation_id: p.observation_id,
                observed: p.observed,
            })
        }
        Consumption::Result {
            command_id,
            generation,
        } => {
            let p = reader
                .pending_command(command_id)?
                .filter(|p| p.command.generation == *generation)
                .ok_or_else(not_pending)?;
            ConsumedInput::Result(JournalResult {
                position: p.position,
                commit_seq: p.commit_seq,
                command: p.command,
                result: p.result.ok_or_else(not_pending)?,
                runs: reader.runs(command_id)?,
            })
        }
        Consumption::Timer {
            timer_id,
            incarnation,
        } => {
            let p = reader
                .pending_timer(timer_id)?
                .filter(|p| p.commit_seq == *incarnation)
                .ok_or_else(not_pending)?;
            ConsumedInput::Timer(JournalTimer {
                commit_seq: p.commit_seq,
                timer: p.timer,
            })
        }
    };
    norn_ir::runtime::encode(&input)
        .map(Some)
        .map_err(|reason| CellError::LedgerCorrupt {
            seq: 0,
            reason: format!("the consumed input does not encode: {reason}"),
        })
}

macro_rules! journal_dto {
    (enum $e:ident { $( $v:ident ($tag:literal) => $row:ident { $( $f:ident : $t:ty ),* $(,)? } ),* $(,)? }
     struct $s:ident<$lt:lifetime> { $( $(#[$fm:meta])* $sf:ident : $st:ty ),* $(,)? }) => {
        $(
            #[derive(Debug, Clone, Serialize, Deserialize)]
            pub(crate) struct $row { $(pub(crate) $f: $t),* }
        )*
        #[derive(Debug, Clone, Serialize)]
        #[serde(tag = "kind")]
        pub(crate) enum $e { $( #[serde(rename = $tag)] $v($row) ),* }
        impl $e {
            pub(crate) fn decode(input: &Value) -> Option<Self> {
                let row = match input.get("kind")?.as_str()? {
                    $($tag => Self::$v(norn_ir::runtime::decode::<$row>(input).ok()?),)*
                    _ => return None,
                };
                (norn_ir::runtime::encode(&row).ok()?.eq(input)).then_some(row)
            }
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        pub(crate) struct $s<$lt> { $( $(#[$fm])* pub(crate) $sf: $st ),* }
    };
}

journal_dto! {
    enum ConsumedInput {
        Observation("observation") => JournalObservation { position: u64, observation_id: String, observed: Value },
        Result("result") => JournalResult { position: u64, commit_seq: u64, command: crate::store::OutboxCommand, result: Value, runs: Vec<crate::read::RunRecord> },
        Timer("timer") => JournalTimer { commit_seq: u64, timer: crate::store::TimerEntry },
    }
    struct ExportRecordRef<'a> {
        format: &'a str, store_format: &'a str, ddl_hash: &'a str, model_hash: &'a str, ddl_sql: &'a str,
        bindings: &'a BTreeMap<String, String>, previous: &'a str, batch: &'a CommitBatch,
        #[serde(skip_serializing_if = "Option::is_none")] quantity_input: Option<&'a Value>,
        receipt: &'a Receipt, entries: &'a [LedgerEntry], consumed_input: Option<&'a Value>,
        #[serde(skip_serializing_if = "Option::is_none")] definition_install: Option<&'a DefinitionInstallRecord>,
        #[serde(skip_serializing_if = "ExportInitialModelRef::is_none")] initial_model: ExportInitialModelRef<'a>,
        #[serde(skip_serializing_if = "crate::export::is_legacy_storage_version")] storage_version: ExportStorageVersion,
    }
}

fn bindings(engine: &impl SqlEngine) -> Result<BTreeMap<String, String>, CellError> {
    let mut map = BTreeMap::new();
    for values in engine.query(&format!("SELECT \"key\", \"value\" FROM \"{META}\" WHERE \"key\" LIKE 'binding:%' ORDER BY \"key\""), &[])? {
        let row = SqlRow(values);
        let key: String = row.get(0)?;
        if let Some(stripped) = key.strip_prefix("binding:") {
            map.insert(stripped.to_owned(), row.get(1)?);
        }
    }
    Ok(map)
}

#[allow(
    clippy::too_many_arguments,
    reason = "one commit's record fields, all written in the same transaction"
)]
pub(crate) fn record<E: SqlEngine>(
    engine: &E,
    model: &Model,
    store_format: &str,
    batch: &CommitBatch,
    quantity_input: Option<&Value>,
    (receipt, charge): (&Receipt, u32),
    consumed_input: Option<&Value>,
    definition_install: Option<&DefinitionInstallRecord>,
    storage_version: Option<u32>,
    entries: &[LedgerEntry],
    sight: &Sight,
) -> Result<(String, Entry), CellError> {
    let commit_seq = receipt.body.commit_seq;
    let previous = crate::commit_log::hashes_before(engine, commit_seq)?.0;
    let bindings = bindings(engine)?;
    let initial_snapshot =
        (commit_seq == 1 && definition_install.is_none()).then(|| model.definitions_snapshot());
    let export = ExportRecordRef {
        format: EXPORT_FORMAT,
        store_format,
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
        initial_model: ExportInitialModelRef::from_option(initial_snapshot.as_ref()),
        storage_version: ExportStorageVersion::from_option(storage_version),
    };
    let export_hash = hash_json(&export)?;
    let dictionary = Some(model.journal_dictionary());
    keep(engine, dictionary, &export, (&export_hash, charge, sight))?;
    let entry =
        crate::commit_log::entry_at(engine, commit_seq)?.ok_or_else(|| unverified(commit_seq))?;
    saved_as_written(engine, model, &entry, (&export, &export_hash))?;
    Ok((export_hash, entry))
}

#[cfg(feature = "native")]
pub(crate) fn written(record: &ExportRecord) -> ExportRecordRef<'_> {
    ExportRecordRef {
        format: &record.format,
        store_format: &record.store_format,
        ddl_hash: &record.ddl_hash,
        model_hash: &record.model_hash,
        ddl_sql: &record.ddl_sql,
        bindings: &record.bindings,
        previous: &record.previous,
        batch: &record.batch,
        quantity_input: record.quantity_input.as_ref(),
        receipt: &record.receipt,
        entries: &record.entries,
        consumed_input: record.consumed_input.as_ref(),
        definition_install: record.definition_install.as_ref(),
        initial_model: ExportInitialModelRef::from_option(record.initial_model.as_ref()),
        storage_version: record.storage_version,
    }
}

#[cfg(feature = "native")]
pub(crate) fn keep_record(
    engine: &impl SqlEngine,
    dictionary: Option<&PackDictionary>,
    record: &ExportRecord,
    kept: (&str, u32, &Sight),
) -> Result<(), CellError> {
    keep(engine, dictionary, &written(record), kept)
}

fn keep<E: SqlEngine>(
    engine: &E,
    dictionary: Option<&PackDictionary>,
    export: &ExportRecordRef<'_>,
    (export_hash, charge, sight): (&str, u32, &Sight),
) -> Result<(), CellError> {
    let (batch, entries) = (export.batch, export.entries);
    let context_id = intern_context(
        engine,
        export.store_format,
        export.ddl_hash,
        export.model_hash,
        export.ddl_sql,
        export.bindings,
    )?;
    let events_match = batch.events.len() == entries.len()
        && batch
            .events
            .iter()
            .zip(entries)
            .all(|(ev, entry)| ev == &entry.event);
    let compact_batch = CompactBatch {
        scope: batch.scope.clone(),
        writes: batch.writes.clone(),
        marking_reads: batch.marking_reads.clone(),
        marking_reference_reads: batch.marking_reference_reads.clone(),
        marking_property_reads: batch.marking_property_reads.clone(),
        marking_write_reads: batch.marking_write_reads.clone(),
        marking_predicate_reads: batch.marking_predicate_reads.clone(),
        marking_historical_reads: batch.marking_historical_reads.clone(),
        marking_derived_properties: batch.marking_derived_properties.clone(),
        marking_value_reads: batch.marking_value_reads.clone(),
        marking_events: batch.marking_events.clone(),
        marking_action_call_labels: batch.marking_action_call_labels.clone(),
        result_sources: batch.result_sources.clone(),
        facts: batch.facts.clone(),
        marking_declassifications: batch.marking_declassifications.clone(),
        links: batch.links.clone(),
        effects: batch.effects.clone(),
        events_override: (!events_match).then(|| batch.events.clone()),
    };
    let compact_install = export
        .definition_install
        .map(|di| CompactDefinitionInstall {
            version: di.installed.version,
            layout: di.installed.layout.clone(),
            layout_revision: di.installed.layout_revision,
            model: di.model.clone(),
            diff: di.diff.clone(),
            readmission: di.readmission.clone(),
            retained: di.retained.clone(),
            riding: di.riding.clone(),
        });
    let envelope = NormalizedEnvelope {
        norn_export_journal: NORMALIZED_JOURNAL_VERSION,
        context_id,
        batch: compact_batch,
        quantity_input: export.quantity_input.cloned(),
        consumed_input: export.consumed_input.cloned(),
        definition_install: compact_install,
        initial_model: export.initial_model.kept(),
        storage_version: export.storage_version,
    };
    crate::commit_log::append(
        engine,
        NewEntry {
            export_hash,
            journal: canonical_json(&envelope)?,
            receipt: export.receipt,
            charge,
            entries,
            sight,
        },
        dictionary,
    )
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub fn result_sources(
        &self,
        commit_seq: u64,
    ) -> Result<Option<norn_kernel::action_commit::v2_exec::ResultSources>, CellError> {
        Ok(read_record(self.conn, commit_seq)?.and_then(|record| record.batch.result_sources))
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub fn export_commit_count(&self) -> Result<u64, CellError> {
        self.read().check_history("export reads")?;
        Ok(self.read().next_commit_seq()?.saturating_sub(1))
    }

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

    pub(crate) fn restore_fence(
        &self,
        command_id: &str,
    ) -> Result<crate::outbox_generations::RestoreFence, CellError> {
        self.read().check_live()?;
        crate::outbox_generations::RestoreFence::load(&self.conn, command_id)
    }
}

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod tests {
    use super::{BTreeMap, CONTEXT_DDL, SqlEngine, intern_context};
    use crate::hegel_support::{assert_hegel, draw};
    use crate::{PayloadLimit, StoreOptions, engine::NativeEngine};

    #[test]
    fn a_table_description_is_kept_exactly_when_it_is_within_the_limit() {
        assert_hegel(48, |tc| {
            let limit = draw(&tc, 0..4_000_usize);
            let length = match draw(&tc, 0..3_u8) {
                0 => limit,
                1 => limit.saturating_add(1),
                _ => draw(&tc, 0..8_000_usize),
            };
            let folder = tempfile::tempdir().unwrap();
            let options = StoreOptions {
                payload_limit: PayloadLimit::at_most(limit),
                ..StoreOptions::default()
            };
            let engine =
                NativeEngine::open_unsynced(&folder.path().join("cell.sqlite"), options).unwrap();
            engine.execute_batch(CONTEXT_DDL).unwrap();
            let tables = "t".repeat(length);
            let kept = intern_context(&engine, "1", "ddl", "model", &tables, &BTreeMap::new());
            let rows = engine
                .query(r#"SELECT "id" FROM "_norn_export_context""#, &[])
                .unwrap();
            match kept {
                Ok(_) => assert!(length <= limit && rows.len() == 1),
                Err(error) => {
                    assert!(length > limit && rows.is_empty());
                    assert_eq!(error.payload_limit(), Some(limit));
                }
            }
        });
    }
}
