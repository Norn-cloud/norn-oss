use std::collections::BTreeSet;

use norn_kernel::world::outbox_ledger::{OutboxRecord, OutboxRecordKind};
use norn_projections::sqlite_ddl::quote_identifier;

use super::{Rows, SplitChild, refuse};
use crate::codec::hash_json;
use crate::engine::{NativeEngine, SqlEngine, SqlRow};
use crate::outbox_ledger::{dedup_contract, load_epochs, operation_key_for_cell, payload_digest};
use crate::system::{
    FACT_VALUES, LINK_CREATION, LINK_MARKINGS, LINK_VERSIONS, MARKING_CURRENT, MARKING_SNAPSHOT,
    MARKING_SUBJECT, MARKING_VERSION, PENDING_LINK_INDEX, VERSIONS,
};
use crate::{
    CellError, CellStore, InstalledDefinitionSet, LedgerHead, MAIN_WORLD, ObjectRecord,
    PendingCommand, PendingTimer,
};

pub(super) struct Image {
    pub(super) child: SplitChild,
    pub(super) head: LedgerHead,
    pub(super) model_hash: String,
    pub(super) definitions: Option<InstalledDefinitionSet>,
    pub(super) facts: Vec<ObjectRecord>,
    pub(super) rows: Rows,
    pub(super) commands: Vec<PendingCommand>,
    pub(super) timers: Vec<PendingTimer>,
}

impl Image {
    pub(super) fn read(store: &CellStore<NativeEngine>) -> Result<Self, CellError> {
        if store.fork_pin().is_some() {
            return Err(refuse("mitosis.fork_world"));
        }
        let reader = store.read();
        let head = reader.verify_ledger()?;
        let cell_id = store
            .cell_id()?
            .ok_or_else(|| refuse("mitosis.unbound_cell"))?;
        let scope = crate::definition_scope::bound_scope(&store.conn)?
            .ok_or_else(|| refuse("mitosis.unbound_scope"))?;
        let schema = store.model().schema();
        let mut tables = BTreeSet::from([
            FACT_VALUES,
            VERSIONS,
            MARKING_SNAPSHOT,
            LINK_CREATION,
            LINK_MARKINGS,
            LINK_VERSIONS,
        ]);
        let mut facts = Vec::new();
        for table in &schema.object_tables {
            tables.insert(table.table.as_str());
            tables.extend(table.subtype_keys.iter().map(|key| key.table.as_str()));
            if table.is_root() {
                let name = quote_identifier(&table.table);
                for values in store.conn.query(
                    &format!("SELECT _world, _id FROM {name} ORDER BY _world, _id"),
                    &[],
                )? {
                    let row = SqlRow(values);
                    let world: String = row.get(0)?;
                    let id: String = row.get(1)?;
                    if world != MAIN_WORLD {
                        return Err(refuse("mitosis.foreign_world"));
                    }
                    facts.push(
                        reader
                            .object(&world, table.object_type.as_str(), &id)?
                            .ok_or_else(|| refuse("mitosis.missing_fact"))?,
                    );
                }
            }
        }
        tables.extend(schema.link_tables.iter().map(|link| link.table.as_str()));
        let mut rows: Rows = reader
            .dump_filtered(|table| tables.contains(table))?
            .into_iter()
            .map(|(table, rows)| (table, rows.into_iter().collect()))
            .collect();
        for table in [MARKING_CURRENT, MARKING_VERSION] {
            let values = store.conn.query(&format!(
                "SELECT m.world,m.object_type,s.id,m.property,m.version,m.markings FROM \"{table}\" m
                 JOIN \"{MARKING_SUBJECT}\" s USING (subject,world,object_type)"
            ), &[])?;
            let markings = values
                .into_iter()
                .map(|values| {
                    let row = SqlRow(values);
                    serde_json::to_string(&(
                        row.get::<String>(0)?,
                        row.get::<String>(1)?,
                        row.get::<String>(2)?,
                        row.get::<String>(3)?,
                        row.get::<i64>(4)?,
                        row.get::<String>(5)?,
                    ))
                    .map_err(CellError::from)
                })
                .collect::<Result<_, _>>()?;
            rows.insert(table.to_owned(), markings);
        }
        if !reader.pending_observations()?.is_empty() {
            return Err(refuse("mitosis.pending_observations"));
        }
        reject_unpartitioned_state(store)?;
        let commands = reader.pending_commands()?;
        check_pending_commands(store, &cell_id, &commands)?;
        Ok(Self {
            child: SplitChild { cell_id, scope },
            head,
            model_hash: store.model().model_hash().to_owned(),
            definitions: reader.installed_definitions(None)?,
            facts,
            rows,
            commands,
            timers: reader.pending_timers()?,
        })
    }

    pub(super) fn checksum(&self) -> Result<String, CellError> {
        let commands: Vec<_> = self
            .commands
            .iter()
            .map(|row| (row, row.queue.as_str()))
            .collect();
        hash_json(&("norn.mitosis.state/1", &self.rows, commands, &self.timers))
    }
}

fn reject_unpartitioned_state(store: &CellStore<NativeEngine>) -> Result<(), CellError> {
    for table in [
        PENDING_LINK_INDEX,
        "_norn_flow_run",
        "_norn_decision",
        "_norn_approved_call",
        "_norn_step_call",
        "_norn_due_retry",
        "_norn_automation_outbox",
        "_norn_automation_outbox_continuation",
    ] {
        let exists = store.conn.query_optional(
            &format!("SELECT 1 FROM {} LIMIT 1", quote_identifier(table)),
            &[],
            |_| Ok(()),
        )?;
        if exists.is_some() {
            return Err(refuse("mitosis.unsupported_cell_state"));
        }
    }
    Ok(())
}

fn check_pending_commands(
    store: &CellStore<NativeEngine>,
    cell_id: &crate::cell_identity::CellId,
    rows: &[PendingCommand],
) -> Result<(), CellError> {
    for row in rows {
        let command = &row.command;
        let id = &command.command_id;
        let requested = OutboxRecord {
            operation: operation_key_for_cell(Some(cell_id), id)?,
            generation: command.generation,
            kind: OutboxRecordKind::Requested {
                queue: row.queue,
                payload_digest: payload_digest(&command.command)?,
                dedup_contract: dedup_contract(&command.command)?,
                commit_seq: row.commit_seq,
            },
        };
        let epochs = load_epochs(&store.conn, id)?;
        if row.result.is_some()
            || store.perform_is_fenced(id)?
            || store.read().perform_claimed(id, command.generation)?
            || !matches!(epochs.as_slice(), [(0, records)] if records.as_slice() == [requested])
        {
            return Err(refuse("mitosis.unresolved_command_history"));
        }
    }
    Ok(())
}
