//! Transactional journal of cell commits for canonical export and restore.

use std::collections::BTreeMap;

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};

use crate::codec::{canonical_json, hash_json};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::export::{EXPORT_FORMAT, ExportInitialModelRef, ExportRecord, ExportStorageVersion};
use crate::model::Model;
use crate::read::{HostReader, LedgerEntry, to_i64};
use crate::store::{CommitBatch, Consumption, DefinitionInstallRecord, HostStore, Receipt};
use crate::system::{GENESIS_HASH, META};

pub(crate) const JOURNAL_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_export_journal" (
  "commit_seq" INTEGER NOT NULL PRIMARY KEY, "hash" TEXT NOT NULL, "record" TEXT NOT NULL
)"#;

pub(crate) fn init(engine: &impl SqlEngine) -> Result<(), CellError> {
    engine.execute_batch(JOURNAL_DDL)
}

pub(crate) fn read_record(
    engine: &impl SqlEngine,
    commit_seq: u64,
) -> Result<Option<ExportRecord>, CellError> {
    let Some((stored_hash, serialized)): Option<(String, String)> = engine.query_optional(
        r#"SELECT "hash", "record" FROM "_norn_export_journal" WHERE "commit_seq" = ?1"#,
        params![to_i64(commit_seq, "commit_seq")?],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?
    else {
        return Ok(None);
    };
    let record: ExportRecord = serde_json::from_str(&serialized)?;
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
            ConsumedInput::Observation {
                position: p.position,
                observation_id: p.observation_id,
                observed: p.observed,
            }
        }
        Consumption::Result {
            command_id,
            generation,
        } => {
            let p = reader
                .pending_command(command_id)?
                .filter(|p| p.command.generation == *generation)
                .ok_or_else(not_pending)?;
            ConsumedInput::Result {
                position: p.position,
                commit_seq: p.commit_seq,
                command: p.command,
                result: p.result,
                runs: reader.runs(command_id)?,
            }
        }
        Consumption::Timer {
            timer_id,
            incarnation,
        } => {
            let p = reader
                .pending_timer(timer_id)?
                .filter(|p| p.commit_seq == *incarnation)
                .ok_or_else(not_pending)?;
            ConsumedInput::Timer {
                commit_seq: p.commit_seq,
                timer: p.timer,
            }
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
    (enum $e:ident { $( $v:ident { $( $f:ident : $t:ty ),* $(,)? } ),* $(,)? }
     struct $s:ident<$lt:lifetime> { $( $(#[$fm:meta])* $sf:ident : $st:ty ),* $(,)? }) => {
        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        pub(crate) enum $e { $( $v { $( $f: $t ),* } ),* }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        pub(crate) struct $s<$lt> { $( $(#[$fm])* pub(crate) $sf: $st ),* }
    };
}

journal_dto! {
    enum ConsumedInput {
        Observation { position: u64, observation_id: String, observed: Value },
        Result { position: u64, commit_seq: u64, command: crate::store::OutboxCommand, result: Option<Value>, runs: Vec<crate::read::RunRecord> },
        Timer { commit_seq: u64, timer: crate::store::TimerEntry },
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
    batch: &CommitBatch,
    quantity_input: Option<&Value>,
    receipt: &Receipt,
    consumed_input: Option<&Value>,
    definition_install: Option<&DefinitionInstallRecord>,
    storage_version: Option<u32>,
    entries: &[LedgerEntry],
) -> Result<(), CellError> {
    let commit_seq = receipt.body.commit_seq;
    let previous = if commit_seq <= 1 {
        GENESIS_HASH.to_owned()
    } else {
        engine
            .query_optional(
                r#"SELECT "hash" FROM "_norn_export_journal" WHERE "commit_seq" = ?1"#,
                params![to_i64(commit_seq.saturating_sub(1), "previous commit_seq")?],
                |row| row.get::<String>(0),
            )?
            .unwrap_or_else(|| GENESIS_HASH.to_owned())
    };
    let bindings = bindings(engine)?;
    let initial_snapshot =
        (commit_seq == 1 && definition_install.is_none()).then(|| model.definitions_snapshot());
    let export = ExportRecordRef {
        format: EXPORT_FORMAT,
        store_format: crate::system::STORE_FORMAT,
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
    engine.execute(
        r#"INSERT INTO "_norn_export_journal" ("commit_seq", "hash", "record") VALUES (?1, ?2, ?3)"#,
        params![to_i64(commit_seq, "commit_seq")?, hash_json(&export)?, canonical_json(&export)?],
    )
}

impl<E: SqlEngine> HostStore<E> {
    /// Total commits present in the store's export journal.
    pub fn export_commit_count(&self) -> Result<u64, CellError> {
        self.read().check_history("export reads")?;
        Ok(self.read().next_commit_seq()?.saturating_sub(1))
    }

    /// Return a portable export record after verifying its hash, events, and cell identity.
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
