use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::world::outbox_ledger::{OutboxRecord, OutboxRecordKind};
use norn_projections::sqlite_ddl::quote_identifier;

use super::{Rows, SplitChild, refuse};
use crate::codec::hash_json;
use crate::engine::{NativeEngine, SqlEngine, SqlRow};
use crate::outbox_ledger::{dedup_contract, load_epochs, operation_key_for_cell, payload_digest};
use crate::system::{
    DEFINITION_ACTIVE, DEFINITION_ADMISSION_RECEIPT, DEFINITION_LAYOUT, DEFINITION_REGISTRY,
    DEFINITION_VERSION, FACT_VALUES, LINK_CREATION, LINK_MARKINGS, LINK_VERSIONS, MARKING_CURRENT,
    MARKING_SNAPSHOT, MARKING_SUBJECT, MARKING_VERSION, META, RECEIPT, VERSIONS,
};
use crate::{
    CellError, CellStore, InstalledDefinitionSet, LedgerHead, MAIN_WORLD, Model, ObjectRecord,
    PendingCommand, PendingTimer,
};

/// Tables each child rebuilds by replaying the journal. Every other table
/// outside the partitioned set must be empty, so unknown state fails closed.
const REBUILT: [&str; 22] = [
    "_norn_clock",
    "_norn_ledger",
    "_norn_ledger_payload",
    "_norn_receipt",
    "_norn_payload",
    "_norn_export_journal",
    "_norn_export_payload",
    "_norn_export_context",
    "_norn_meta",
    "_norn_merkle_node",
    "_norn_merkle_frontier",
    "_norn_open_checkpoint",
    "_norn_link_claim_checkpoint",
    "_norn_fact_time_state",
    "_norn_fact_time_index",
    "_norn_definition_mapping_binding",
    "_norn_retained_automation_trigger",
    "_norn_outbox",
    "_norn_outbox_record",
    "_norn_command_origin",
    "_norn_timer",
    MARKING_SUBJECT,
];

/// Definition history every child must reproduce byte for byte.
const HISTORY: [&str; 7] = [
    DEFINITION_VERSION,
    DEFINITION_REGISTRY,
    DEFINITION_ADMISSION_RECEIPT,
    DEFINITION_ACTIVE,
    DEFINITION_LAYOUT,
    crate::retained::RETAINED_DEFINITION,
    crate::retained::RETAINED_AUTHORITY,
];

/// Identity and scope bindings; children rebind each to their own values.
const BINDINGS: [&str; 3] = [
    "binding:scope",
    "binding:cell_id",
    "binding:cell_identity_format",
];

pub(super) struct Image {
    pub(super) child: SplitChild,
    pub(super) head: LedgerHead,
    pub(super) model_hash: String,
    pub(super) logical_time: u64,
    pub(super) history: String,
    pub(super) meta: BTreeSet<String>,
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
        reject_kernel_records(store)?;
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
            tables.insert(table);
            rows.insert(table.to_owned(), marking_rows(store, table)?);
        }
        if !reader.pending_observations()?.is_empty() {
            return Err(refuse("mitosis.pending_observations"));
        }
        tables.extend(REBUILT);
        tables.extend(HISTORY);
        let names = strings(
            store,
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )?;
        reject_unpartitioned_state(store, &names, &tables)?;
        let idempotent = format!("SELECT 1 FROM \"{RECEIPT}\" WHERE idempotency_key IS NOT NULL");
        if exists(store, &idempotent)? {
            return Err(refuse("mitosis.idempotency_fence"));
        }
        let definitions = reader.installed_definitions(None)?;
        reject_cross_partition_invariants(store, &facts, definitions.as_ref())?;
        let commands = reader.pending_commands()?;
        check_pending_commands(store, &names, &cell_id, &commands)?;
        let meta = meta_keys(store)?;
        let clock = store.conn.query_row(
            "SELECT logical_time FROM \"_norn_clock\" WHERE id = 1",
            &[],
            |row| row.get::<i64>(0),
        )?;
        let history = reader.dump_filtered(|table| HISTORY.contains(&table))?;
        Ok(Self {
            child: SplitChild { cell_id, scope },
            head,
            model_hash: store.model().model_hash().to_owned(),
            logical_time: crate::read::to_u64(clock, "logical time")?,
            history: hash_json(&("norn.mitosis.definitions/1", history))?,
            meta,
            definitions,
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
        let frontier = (
            self.head.seq,
            &self.head.hash,
            self.head.commits,
            &self.model_hash,
            self.logical_time,
            &self.history,
        );
        hash_json(&(
            "norn.mitosis.state/2",
            frontier,
            &self.rows,
            commands,
            &self.timers,
        ))
    }
}

/// Marking rows keyed by stable fact id rather than the cell-local subject.
fn marking_rows(
    store: &CellStore<NativeEngine>,
    table: &str,
) -> Result<BTreeSet<String>, CellError> {
    let values = store.conn.query(
        &format!(
            "SELECT m.world,m.object_type,s.id,m.property,m.version,m.markings FROM \"{table}\" m
         JOIN \"{MARKING_SUBJECT}\" s USING (subject,world,object_type)"
        ),
        &[],
    )?;
    values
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
        .collect()
}

/// Kernel records (action calls, owned rows, function commands, observed
/// tombstones) fence retries across the whole cell, so no child may own them.
fn reject_kernel_records(store: &CellStore<NativeEngine>) -> Result<(), CellError> {
    let by_type: BTreeMap<&str, &str> = store
        .model()
        .schema()
        .object_tables
        .iter()
        .map(|table| (table.object_type.as_str(), table.table.as_str()))
        .collect();
    for def in crate::kernel_record_types() {
        if let Some(table) = by_type.get(def.name.as_str())
            && has_rows(store, table)?
        {
            return Err(refuse("mitosis.idempotency_fence"));
        }
    }
    Ok(())
}

fn exists(store: &CellStore<NativeEngine>, sql: &str) -> Result<bool, CellError> {
    Ok(store
        .conn
        .query_optional(&format!("{sql} LIMIT 1"), &[], |_| Ok(()))?
        .is_some())
}

fn has_rows(store: &CellStore<NativeEngine>, table: &str) -> Result<bool, CellError> {
    exists(store, &format!("SELECT 1 FROM {}", quote_identifier(table)))
}

fn strings(store: &CellStore<NativeEngine>, sql: &str) -> Result<BTreeSet<String>, CellError> {
    store
        .conn
        .query(sql, &[])?
        .into_iter()
        .map(|values| SqlRow(values).get::<String>(0))
        .collect()
}

/// Every table outside the partitioned and rebuilt sets must be empty.
fn reject_unpartitioned_state(
    store: &CellStore<NativeEngine>,
    names: &BTreeSet<String>,
    known: &BTreeSet<&str>,
) -> Result<(), CellError> {
    let names: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    for name in names.difference(known) {
        if has_rows(store, name)? {
            return Err(refuse("mitosis.unsupported_cell_state"));
        }
    }
    Ok(())
}

/// Meta keys a child must also carry. Bindings other than identity and
/// scope have no partition owner and fail closed.
fn meta_keys(store: &CellStore<NativeEngine>) -> Result<BTreeSet<String>, CellError> {
    let mut keys = strings(store, &format!("SELECT key FROM \"{META}\""))?;
    if keys
        .iter()
        .any(|key| key.starts_with("binding:") && !BINDINGS.contains(&key.as_str()))
    {
        return Err(refuse("mitosis.unsupported_binding"));
    }
    keys.retain(|key| !key.starts_with("binding:"));
    Ok(keys)
}

/// Identity keys, governing laws, path equations, accounting legs and v2
/// write laws relate rows across the cell. No child can check them alone.
fn reject_cross_partition_invariants(
    store: &CellStore<NativeEngine>,
    facts: &[ObjectRecord],
    definitions: Option<&InstalledDefinitionSet>,
) -> Result<(), CellError> {
    let model = store.model();
    let mut live = BTreeSet::new();
    for fact in facts {
        live.extend(model.chain(&fact.object_type)?.iter().map(String::as_str));
    }
    if live.is_empty() {
        return Ok(());
    }
    let policy = definitions
        .map(|set| Model::v2_write_laws(&set.canonical_set))
        .transpose()?
        .unwrap_or_default();
    let governed = |ty: &str| live.contains(ty);
    if !model.law_artifacts().is_empty()
        || !model.path_equations().is_empty()
        || model.object_types().any(|def| {
            governed(def.name.as_str())
                && (!def.identity.is_empty() || def.accounting_leg.is_some())
        })
        || policy
            .laws
            .iter()
            .any(|(ty, laws)| governed(ty.as_str()) && !laws.is_empty())
        || policy
            .no_overlap
            .iter()
            .any(|(ty, rules)| governed(ty.as_str()) && !rules.is_empty())
    {
        return Err(refuse("mitosis.cross_partition_invariant"));
    }
    Ok(())
}

fn check_pending_commands(
    store: &CellStore<NativeEngine>,
    names: &BTreeSet<String>,
    cell_id: &crate::cell_identity::CellId,
    rows: &[PendingCommand],
) -> Result<(), CellError> {
    let pending: BTreeSet<String> = rows
        .iter()
        .map(|row| row.command.command_id.clone())
        .collect();
    let ledgers = BTreeSet::from([
        "_norn_outbox",
        "_norn_outbox_record",
        "_norn_command_origin",
    ]);
    let names: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    for table in names.intersection(&ledgers) {
        let ids = strings(store, &format!("SELECT command_id FROM \"{table}\""))?;
        if !ids.is_subset(&pending) {
            return Err(refuse("mitosis.unresolved_command_history"));
        }
    }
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
