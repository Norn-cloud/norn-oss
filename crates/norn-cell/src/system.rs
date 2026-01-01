//! The cell store's system tables (T2-ST-2, #2541), in the admitted SQLite
//! subset (`norn_projections::sqlite_ddl::ADMITTED_SQLITE_SUBSET`).
//!
//! | table | row | written by |
//! | --- | --- | --- |
//! | `_norn_meta` | store format, engine storage-version stamp, the model's DDL hash, and the property-column layout | open |
//! | `_norn_ledger` | one event, hash-chained to the previous one | commit |
//! | `_norn_receipt` | one commit: ledger span and head, request hash, consumption, written versions, idempotency key | commit |
//! | `_norn_outbox` | one command id: its latest generation, its recorded result, and the commit that consumed it (unconsumed rows are the `perform` queue, in enqueue order), projected from `_norn_outbox_record` | commit; perform |
//! | `_norn_outbox_record` | append-only immutable outbox generation records (`Requested`, `Dispatched`, `Outcome`, `RestoreFenced`, `Reconciliation`, `Compensation`, `Consumed`) keyed by `(command_id, epoch, seq)` (D1) | commit; perform; restore |
//! | `_norn_perform_claim` | one durable claim per command generation, committed before external dispatch | commit |
//! | `_norn_timer` | one pending timer and its incarnation (the scheduling commit); the `clock` queue, whose earliest `due` is the host alarm | commit |
//! | `_norn_run` | one `perform` execution and its outcome, and the commit that consumed it | perform; commit |
//! | `_norn_flow_run` | one admitted flow run: its flow, generation, current lifecycle state and version, and its start and last-write commits (RUN-LEDGER-1, `flow_run`) | commit |
//! | `_norn_inbox` | one ingested observation (the `observe` queue) and the commit that consumed it | ingest; commit |
//! | `_norn_version` | the highest version ever assigned to an object id within its type hierarchy (keyed by root type), so versions never repeat across delete, recreate, or a change of subtype | commit |
//! | `_norn_link_version` | one link row `(link table, source, target)` ever written: its link id, its endpoint types as last written, and its version, bumped by every add or remove, so it never repeats across remove and re-add (#3013) | commit |
//! | `_norn_link_creation` | the original commit of a live link incarnation, preserved across property replacement; nullable legacy evidence is never reconstructed from ambiguous mutation receipts | commit |
//! | `_norn_definition_version` | each admitted canonical definition set, checker receipt digest, projected model/DDL identity, install time, and installing commit sequence | definition install |
//! | `_norn_definition_registry` | exact package@version selections for each retained definition version | definition install |
//! | `_norn_definition_admission_receipt` | canonical full checker receipts when available | definition install/readmission |
//! | `_norn_definition_active` | the current retained definition version | definition install |
//! | `_norn_definition_layout` | the editor-only layout snapshot and its independent revision for each retained definition version | definition install |
//!
//! Everything one commit writes is written in one SQLite transaction: the
//! consumed delivery, facts, events, receipt, outbox and timer changes are
//! atomic (ruling 2026-09-25 §5, "commit … in the same transaction as
//! enqueueing the resulting commands and timers").

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;

/// Pre-alpha format /8 binds producing receipts to exact incarnation digests.
/// Stores /2 through /7 must be recreated, never upgraded in place. Ledger
/// events name this format, so it no longer changes: later changes to what
/// an engine writes are storage versions ([`crate::engine_release`]).
pub const STORE_FORMAT: &str = "norn.cell.store/8";
/// Reverse index of pending relation intents, maintained with their records.
pub(crate) const PENDING_LINK_INDEX: &str = "_norn_pending_link";

/// The previous-hash of the first ledger entry.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Immutable engine-materialized value proofs for exact fact versions.
pub(crate) const FACT_VALUES: &str = "_norn_fact_values";

/// Ledger table.
pub(crate) const LEDGER: &str = "_norn_ledger";
/// Receipt table.
pub(crate) const RECEIPT: &str = "_norn_receipt";
/// Outbox table (projected head).
pub(crate) const OUTBOX: &str = "_norn_outbox";
/// Immutable per-generation outbox ledger table (D1, storage version 11).
pub(crate) const OUTBOX_RECORD: &str = "_norn_outbox_record";
/// Durable perform-claim table.
pub(crate) const PERFORM_CLAIM: &str = "_norn_perform_claim";
/// Timer table.
pub(crate) const TIMER: &str = "_norn_timer";
/// Run table.
pub(crate) const RUN: &str = "_norn_run";
/// Inbox table.
pub(crate) const INBOX: &str = "_norn_inbox";
pub(crate) const CLAIM_ENDPOINT: &str = "_norn_claim_endpoint";

/// The link-claim endpoints of the consumed mapping bundles that `?1`
/// selects (a SQL condition on `i`): a record that clears links names its own
/// key as a source; a record's links name their `key` (source) and
/// `targetKey` (target). Only records that carry or clear links count.
pub(crate) fn claim_endpoints_of(selection: &str) -> String {
    let records = format!(
        "FROM \"{INBOX}\" i, json_each(i.\"observed\", '$.input.records') AS record WHERE i.\"observation_id\" LIKE 'mapping-bundle:%' AND i.\"consumed_commit_seq\" IS NOT NULL AND ({selection})"
    );
    format!(
        "INSERT OR IGNORE INTO \"{CLAIM_ENDPOINT}\" (\"side\", \"key\", \"commit_seq\", \"observation_id\", \"bytes\") \
         SELECT 'source', json_extract(record.value, '$.key'), i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") {records} AND json_array_length(json_extract(record.value, '$.clearedLinks')) > 0 AND json_extract(record.value, '$.key') IS NOT NULL \
         UNION ALL SELECT 'source', json_extract(link.value, '$.key'), i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") FROM \"{INBOX}\" i, json_each(i.\"observed\", '$.input.records') AS record, json_each(record.value, '$.links') AS link WHERE i.\"observation_id\" LIKE 'mapping-bundle:%' AND i.\"consumed_commit_seq\" IS NOT NULL AND ({selection}) AND json_type(link.value, '$.key') = 'text' \
         UNION ALL SELECT 'target', json_extract(link.value, '$.targetKey'), i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") FROM \"{INBOX}\" i, json_each(i.\"observed\", '$.input.records') AS record, json_each(record.value, '$.links') AS link WHERE i.\"observation_id\" LIKE 'mapping-bundle:%' AND i.\"consumed_commit_seq\" IS NOT NULL AND ({selection}) AND json_type(link.value, '$.targetKey') = 'text' \
         UNION ALL SELECT 'source:' || json_extract(record.value, '$.objectType'), json_extract(record.value, '$.key'), i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") {records} AND json_array_length(json_extract(record.value, '$.clearedLinks')) > 0 AND json_type(record.value, '$.objectType') = 'text' AND json_extract(record.value, '$.key') IS NOT NULL \
         UNION ALL SELECT 'source:' || json_extract(link.value, '$.objectType'), json_extract(link.value, '$.key'), i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") FROM \"{INBOX}\" i, json_each(i.\"observed\", '$.input.records') AS record, json_each(record.value, '$.links') AS link WHERE i.\"observation_id\" LIKE 'mapping-bundle:%' AND i.\"consumed_commit_seq\" IS NOT NULL AND ({selection}) AND json_type(link.value, '$.objectType') = 'text' AND json_type(link.value, '$.key') = 'text' \
         UNION ALL SELECT 'event:' || json_array(json_extract(i.\"observed\", '$.input.input.connectorInstance'), json_extract(i.\"observed\", '$.input.input.partition'), json_extract(i.\"observed\", '$.input.raw.source'), json_extract(i.\"observed\", '$.input.raw.source_id'), json_extract(i.\"observed\", '$.input.raw.event_id')), json_array(json_extract(record.value, '$.objectType'), json_extract(record.value, '$.key')), i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") {records} AND json_type(i.\"observed\", '$.input.input.connectorInstance') = 'text' AND json_type(i.\"observed\", '$.input.input.partition') = 'text' AND json_type(i.\"observed\", '$.input.raw.source') = 'text' AND json_type(i.\"observed\", '$.input.raw.source_id') = 'text' AND json_type(i.\"observed\", '$.input.raw.event_id') = 'text' AND json_type(record.value, '$.objectType') = 'text' AND json_type(record.value, '$.key') = 'text' \
         UNION ALL SELECT 'event:' || json_array(json_extract(i.\"observed\", '$.input.input.connectorInstance'), json_extract(i.\"observed\", '$.input.input.partition'), json_extract(i.\"observed\", '$.input.raw.source'), json_extract(i.\"observed\", '$.input.raw.source_id'), json_extract(i.\"observed\", '$.input.raw.event_id')), '', i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") FROM \"{INBOX}\" i WHERE i.\"observation_id\" LIKE 'mapping-bundle:%' AND i.\"consumed_commit_seq\" IS NOT NULL AND ({selection}) AND json_type(i.\"observed\", '$.input.input.connectorInstance') = 'text' AND json_type(i.\"observed\", '$.input.input.partition') = 'text' AND json_type(i.\"observed\", '$.input.raw.source') = 'text' AND json_type(i.\"observed\", '$.input.raw.source_id') = 'text' AND json_type(i.\"observed\", '$.input.raw.event_id') = 'text' \
         UNION ALL SELECT 'bundle', i.\"observation_id\", i.\"consumed_commit_seq\", i.\"observation_id\", octet_length(i.\"observed\") FROM \"{INBOX}\" i WHERE i.\"observation_id\" LIKE 'mapping-bundle:%' AND i.\"consumed_commit_seq\" IS NOT NULL AND ({selection}) AND json_type(i.\"observed\", '$.input.input.connectorInstance') = 'text' AND json_type(i.\"observed\", '$.input.input.partition') = 'text' AND json_type(i.\"observed\", '$.input.raw.source') = 'text' AND json_type(i.\"observed\", '$.input.raw.source_id') = 'text' AND json_type(i.\"observed\", '$.input.raw.event_id') = 'text'"
    )
}
/// Version high-water table.
pub(crate) const VERSIONS: &str = "_norn_version";
/// Link version table (#3013).
pub(crate) const LINK_VERSIONS: &str = "_norn_link_version";
/// Recorded live-link creation evidence (#3174).
pub(crate) const LINK_CREATION: &str = "_norn_link_creation";
/// Meta table.
pub(crate) const META: &str = "_norn_meta";
/// Retained admitted definition versions.
pub(crate) const DEFINITION_VERSION: &str = "_norn_definition_version";
/// Exact package@version selections for each retained definition version.
pub(crate) const DEFINITION_REGISTRY: &str = "_norn_definition_registry";
/// Canonical full admission receipts, retained by definitions version.
pub(crate) const DEFINITION_ADMISSION_RECEIPT: &str = "_norn_definition_admission_receipt";
/// The active definition version pointer.
pub(crate) const DEFINITION_ACTIVE: &str = "_norn_definition_active";
/// Editor-only layout sidecars keyed by retained definition version.
pub(crate) const DEFINITION_LAYOUT: &str = "_norn_definition_layout";
/// Cumulative current effective markings for each live object property.
pub(crate) const MARKING_CURRENT: &str = "_norn_marking_current";
/// Exact fact identities shared by all of their property marking slots.
pub(crate) const MARKING_SUBJECT: &str = "_norn_marking_subject";
/// Reserved snapshot slot for fact occurrence/version lineage, independent of
/// property values. Admitted property identifiers are nonempty.
pub(crate) const MARKING_OCCURRENCE: &str = "";
/// Immutable effective-marking snapshots for each object property version.
pub(crate) const MARKING_VERSION: &str = "_norn_marking_version";
/// Completeness markers for current and immutable marking snapshots.
pub(crate) const MARKING_SNAPSHOT: &str = "_norn_marking_snapshot";

const MARKING_CURRENT_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_marking_current" (
  "world" TEXT NOT NULL,
  "object_type" TEXT NOT NULL,
  "subject" INTEGER NOT NULL,
  "property" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  "markings" TEXT NOT NULL,
  PRIMARY KEY ("world", "object_type", "subject", "property")
)"#;
const MARKING_VERSION_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_marking_version" (
  "world" TEXT NOT NULL,
  "object_type" TEXT NOT NULL,
  "subject" INTEGER NOT NULL,
  "property" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  "markings" TEXT NOT NULL,
  PRIMARY KEY ("world", "object_type", "subject", "property", "version")
)"#;
/// The partial index of the current labels that are not empty.
pub(crate) const MARKING_CURRENT_NONEMPTY: &str = "_norn_marking_current_nonempty";
const MARKING_NONEMPTY_DDL: &str = r#"CREATE INDEX IF NOT EXISTS "_norn_marking_current_nonempty" ON "_norn_marking_current" ("world", "object_type", "property") WHERE "markings" != '[]'"#;
/// The partial index of the version labels that are not empty: a cell's
/// history holds a label exactly when it has a row (a storage version of its
/// own, #1547).
pub(crate) const MARKING_VERSION_NONEMPTY: &str = "_norn_marking_version_nonempty";
const MARKING_VERSION_NONEMPTY_DDL: &str = r#"CREATE INDEX IF NOT EXISTS "_norn_marking_version_nonempty" ON "_norn_marking_version" ("world", "object_type", "property") WHERE "markings" != '[]'"#;
const MARKING_SUBJECT_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_marking_subject" (
  "subject" INTEGER NOT NULL PRIMARY KEY,
  "world" TEXT NOT NULL,
  "object_type" TEXT NOT NULL,
  "id" TEXT NOT NULL
)"#;
const MARKING_SUBJECT_INDEX_DDL: &str = r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_marking_subject/identity" ON "_norn_marking_subject" ("world", "object_type", "id")"#;

// Match the complete DDL emitted by Norn. Normalize only whitespace, keyword
// case and quotes around these known identifiers; retain every constraint
// and reject additional clauses or unknown identifiers.
fn marking_schema_signature(sql: &str) -> String {
    let mut sql = sql.to_ascii_lowercase();
    for identifier in [
        MARKING_CURRENT,
        MARKING_VERSION,
        MARKING_SUBJECT,
        "_norn_marking_subject/identity",
        MARKING_CURRENT_NONEMPTY,
        MARKING_VERSION_NONEMPTY,
        "world",
        "object_type",
        "id",
        "subject",
        "property",
        "version",
        "markings",
    ] {
        sql = sql.replace(&format!("\"{identifier}\""), identifier);
    }
    let sql = sql
        .replace('(', " ( ")
        .replace(')', " ) ")
        .replace(',', " , ");
    let sql = sql.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    // SQLite omits IF NOT EXISTS when retaining CREATE statements.
    for prefix in ["create table", "create index", "create unique index"] {
        if let Some(body) = sql.strip_prefix(&format!("{prefix} if not exists ")) {
            return format!("{prefix} {body}");
        }
    }
    sql
}

fn marking_schema<E: SqlEngine>(engine: &E, kind: &str, name: &str) -> Result<String, CellError> {
    engine.query_row(
        "SELECT sql FROM sqlite_master WHERE type = ?1 AND name = ?2",
        params![kind, name],
        |row| row.get(0),
    )
}

fn validate_marking_schema<E: SqlEngine>(
    engine: &E,
    kind: &str,
    name: &str,
    ddl: &str,
) -> Result<(), CellError> {
    if marking_schema_signature(&marking_schema(engine, kind, name)?)
        != marking_schema_signature(ddl)
    {
        return Err(CellError::Engine(format!(
            "unrecognized marking storage for {name}"
        )));
    }
    Ok(())
}

fn validate_marking_subjects<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    validate_marking_schema(engine, "table", MARKING_SUBJECT, MARKING_SUBJECT_DDL)?;
    validate_marking_schema(
        engine,
        "index",
        "_norn_marking_subject/identity",
        MARKING_SUBJECT_INDEX_DDL,
    )?;
    validate_marking_schema(
        engine,
        "index",
        MARKING_CURRENT_NONEMPTY,
        MARKING_NONEMPTY_DDL,
    )?;
    validate_marking_schema(
        engine,
        "index",
        MARKING_VERSION_NONEMPTY,
        MARKING_VERSION_NONEMPTY_DDL,
    )?;
    let unexpected: Option<i64> = engine.query_optional(
        "SELECT 1 FROM sqlite_master WHERE tbl_name IN (?1, ?2, ?3) AND (type = 'trigger' OR (type = 'index' AND sql IS NOT NULL AND name NOT IN (?4, ?5, ?6))) LIMIT 1",
        params![MARKING_CURRENT, MARKING_VERSION, MARKING_SUBJECT, "_norn_marking_subject/identity", MARKING_CURRENT_NONEMPTY, MARKING_VERSION_NONEMPTY],
        |row| row.get(0),
    )?;
    let invalid: Option<i64> = engine.query_optional(
        &format!("SELECT 1 FROM \"{MARKING_SUBJECT}\" WHERE typeof(\"subject\") != 'integer' OR \"subject\" NOT BETWEEN 1 AND {MAX_SAFE_INTEGER} OR typeof(\"world\") != 'text' OR typeof(\"object_type\") != 'text' OR typeof(\"id\") != 'text' LIMIT 1"),
        params![],
        |row| row.get(0),
    )?;
    if unexpected.is_some() || invalid.is_some() {
        return Err(CellError::Engine(
            "invalid marking subject storage".to_owned(),
        ));
    }
    Ok(())
}

fn legacy_marking_schema<E: SqlEngine>(
    engine: &E,
    table: &str,
    ddl: &str,
) -> Result<bool, CellError> {
    let schema = marking_schema_signature(&marking_schema(engine, "table", table)?);
    if schema == marking_schema_signature(ddl) {
        return Ok(false);
    }
    let legacy = ddl
        .replace("\"subject\" INTEGER NOT NULL", "\"id\" TEXT NOT NULL")
        .replace("\"subject\"", "\"id\"");
    if schema != marking_schema_signature(&legacy) {
        return Err(CellError::Engine(format!(
            "unrecognized marking storage for {table}"
        )));
    }
    Ok(true)
}

fn validate_marking_rows<E: SqlEngine>(
    engine: &E,
    table: &str,
    legacy: bool,
) -> Result<(), CellError> {
    let (identity, kind) = if legacy {
        ("id", "text")
    } else {
        ("subject", "integer")
    };
    let invalid: Option<i64> = engine.query_optional(
        &format!("SELECT 1 FROM \"{table}\" WHERE typeof(\"world\") != 'text' OR typeof(\"object_type\") != 'text' OR typeof(\"{identity}\") != '{kind}' OR typeof(\"property\") != 'text' OR typeof(\"version\") != 'integer' OR \"version\" NOT BETWEEN 1 AND {MAX_SAFE_INTEGER} OR typeof(\"markings\") != 'text' LIMIT 1"),
        params![],
        |row| row.get(0),
    )?;
    if invalid.is_some() {
        return Err(CellError::Engine(format!(
            "invalid marking rows for {table}"
        )));
    }
    if !legacy {
        let orphan: Option<i64> = engine.query_optional(
            &format!("SELECT 1 FROM \"{table}\" AS m LEFT JOIN \"{MARKING_SUBJECT}\" AS s ON s.\"subject\" = m.\"subject\" AND s.\"world\" = m.\"world\" AND s.\"object_type\" = m.\"object_type\" WHERE s.\"subject\" IS NULL LIMIT 1"),
            params![],
            |row| row.get(0),
        )?;
        if orphan.is_some() {
            return Err(CellError::Engine(format!(
                "unknown marking subject in {table}"
            )));
        }
    }
    // Keep malformed payload checks bounded even for a large existing cell.
    let mut after = None;
    loop {
        let filter = if after.is_some() {
            " WHERE rowid > ?1"
        } else {
            ""
        };
        let bindings: Vec<SqlValue> = after.into_iter().map(SqlValue::Integer).collect();
        let rows = engine.query(
            &format!("SELECT rowid, \"markings\" FROM \"{table}\"{filter} ORDER BY rowid LIMIT 32"),
            &bindings,
        )?;
        if rows.is_empty() {
            return Ok(());
        }
        for values in rows {
            let row = SqlRow(values);
            after = Some(row.get::<i64>(0)?);
            let labels: String = row.get(1)?;
            let _labels = serde_json::from_str::<Vec<String>>(&labels).map_err(CellError::Json)?;
        }
    }
}

fn verify_marking_copy<E: SqlEngine>(
    engine: &E,
    previous: &str,
    table: &str,
) -> Result<(), CellError> {
    let original = format!(
        "SELECT \"world\", \"object_type\", \"id\", \"property\", \"version\", \"markings\" FROM \"{previous}\""
    );
    let copied = format!(
        "SELECT m.\"world\", m.\"object_type\", s.\"id\", m.\"property\", m.\"version\", m.\"markings\" FROM \"{table}\" AS m JOIN \"{MARKING_SUBJECT}\" AS s ON s.\"subject\" = m.\"subject\" AND s.\"world\" = m.\"world\" AND s.\"object_type\" = m.\"object_type\""
    );
    let preserved: i64 = engine.query_row(
        &format!("SELECT (SELECT COUNT(*) FROM \"{previous}\") = (SELECT COUNT(*) FROM \"{table}\") AND NOT EXISTS ({original} EXCEPT {copied}) AND NOT EXISTS ({copied} EXCEPT {original})"),
        params![],
        |row| row.get(0),
    )?;
    if preserved != 1 {
        return Err(CellError::Engine(format!(
            "marking conversion lost rows from {previous}"
        )));
    }
    Ok(())
}

/// Look up an exact identity, without allocating a subject on read paths.
pub(crate) fn marking_subject<E: SqlEngine>(
    engine: &E,
    world: &str,
    object_type: &str,
    id: &str,
) -> Result<Option<i64>, CellError> {
    engine.query_optional(
        &format!("SELECT \"subject\" FROM \"{MARKING_SUBJECT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3"),
        params![world, object_type, id],
        |row| row.get(0),
    )
}

/// Intern the full identity inside the caller's commit transaction. SQLite's
/// integer primary key supplies the locator; equality never relies on a hash.
pub(crate) fn ensure_marking_subject<E: SqlEngine>(
    engine: &E,
    world: &str,
    object_type: &str,
    id: &str,
) -> Result<i64, CellError> {
    engine.execute(
        &format!("INSERT INTO \"{MARKING_SUBJECT}\" (\"world\", \"object_type\", \"id\") VALUES (?1, ?2, ?3) ON CONFLICT (\"world\", \"object_type\", \"id\") DO NOTHING"),
        params![world, object_type, id],
    )?;
    marking_subject(engine, world, object_type, id)?
        .ok_or_else(|| CellError::Engine("marking subject was not retained".to_owned()))
}

/// Key for one sparse marking slot in `_norn_marking_current` or
/// `_norn_marking_version`.
pub(crate) struct MarkingSlot<'a> {
    pub(crate) world: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) subject: i64,
    pub(crate) property: &'a str,
    pub(crate) version: i64,
}

/// Whether `_norn_marking_snapshot` holds the completeness marker for this
/// exact fact version (current when `current == true`, immutable history when
/// `current == false`).
pub(crate) fn has_marking_snapshot<E: SqlEngine>(
    engine: &E,
    world: &str,
    object_type: &str,
    id: &str,
    version: i64,
    current: bool,
) -> Result<bool, CellError> {
    let found: Option<i64> = engine.query_optional(
        &format!(
            "SELECT 1 FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"version\" = ?4 AND \"is_current\" = ?5"
        ),
        params![world, object_type, id, version, i64::from(current)],
        |row| row.get(0),
    )?;
    Ok(found.is_some())
}

/// Read the raw JSON markings payload for one slot, if stored. Under sparse
/// markings (#1533), an absent row alongside a `_norn_marking_snapshot` marker
/// represents the empty set `∅`.
pub(crate) fn query_marking_slot<E: SqlEngine>(
    engine: &E,
    current: bool,
    slot: &MarkingSlot<'_>,
) -> Result<Option<String>, CellError> {
    let table = if current {
        MARKING_CURRENT
    } else {
        MARKING_VERSION
    };
    engine.query_optional(
        &format!(
            "SELECT \"markings\" FROM \"{table}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 AND \"property\" = ?4 AND \"version\" = ?5"
        ),
        params![
            slot.world,
            slot.object_type,
            slot.subject,
            slot.property,
            slot.version
        ],
        |row| row.get(0),
    )
}

/// Upsert one non-empty marking slot into `_norn_marking_current` or
/// `_norn_marking_version`. Callers never persist empty `'[]'` slots.
fn upsert_marking_slot<E: SqlEngine>(
    engine: &E,
    current: bool,
    slot: &MarkingSlot<'_>,
    encoded: &str,
) -> Result<(), CellError> {
    let sql = if current {
        format!(
            "INSERT INTO \"{MARKING_CURRENT}\" (\"world\", \"object_type\", \"subject\", \"property\", \"version\", \"markings\") VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (\"world\", \"object_type\", \"subject\", \"property\") DO UPDATE SET \"version\" = excluded.\"version\", \"markings\" = excluded.\"markings\""
        )
    } else {
        format!(
            "INSERT INTO \"{MARKING_VERSION}\" (\"world\", \"object_type\", \"subject\", \"property\", \"version\", \"markings\") VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (\"world\", \"object_type\", \"subject\", \"property\", \"version\") DO UPDATE SET \"markings\" = excluded.\"markings\""
        )
    };
    engine.execute(
        &sql,
        params![
            slot.world,
            slot.object_type,
            slot.subject,
            slot.property,
            slot.version,
            encoded
        ],
    )
}

/// Delete one current property marking slot when its effective markings become
/// empty (declassification or clearing a legacy `'[]'` row).
fn delete_marking_current_slot<E: SqlEngine>(
    engine: &E,
    world: &str,
    object_type: &str,
    subject: i64,
    property: &str,
) -> Result<(), CellError> {
    engine.execute(
        &format!(
            "DELETE FROM \"{MARKING_CURRENT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 AND \"property\" = ?4"
        ),
        params![world, object_type, subject, property],
    )
}

/// Fact version identity for sparse marking storage operations.
pub(crate) struct MarkingTarget<'a> {
    pub(crate) world: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) key: &'a str,
    pub(crate) version: i64,
}

/// Adjust `_norn_marking_snapshot.nonempty_slots` by `delta` (`+1` when a
/// slot transitions from absent/empty to non-empty; `-1` when declassification
/// clears a current slot to empty).
fn adjust_snapshot_nonempty_slots<E: SqlEngine>(
    engine: &E,
    target: &MarkingTarget<'_>,
    current: bool,
    delta: i64,
) -> Result<(), CellError> {
    engine.execute(
        &format!(
            "UPDATE \"{MARKING_SNAPSHOT}\" SET \"nonempty_slots\" = \"nonempty_slots\" + ?1 WHERE \"world\" = ?2 AND \"object_type\" = ?3 AND \"id\" = ?4 AND \"version\" = ?5 AND \"is_current\" = ?6"
        ),
        params![
            delta,
            target.world,
            target.object_type,
            target.key,
            target.version,
            i64::from(current),
        ],
    )
}

/// Upsert one guaranteed non-empty marking slot and increment
/// `_norn_marking_snapshot.nonempty_slots` when the slot transitions from
/// absent or legacy `'[]'` to non-empty.
pub(crate) fn write_nonempty_marking_slot<E: SqlEngine>(
    engine: &E,
    current: bool,
    target: &MarkingTarget<'_>,
    subject: i64,
    property: &str,
    encoded: &str,
) -> Result<(), CellError> {
    let slot = MarkingSlot {
        world: target.world,
        object_type: target.object_type,
        subject,
        property,
        version: target.version,
    };
    let was_nonempty = query_marking_slot(engine, current, &slot)?.is_some_and(|raw| raw != "[]");
    upsert_marking_slot(engine, current, &slot, encoded)?;
    if !was_nonempty {
        adjust_snapshot_nonempty_slots(engine, target, current, 1)?;
    }
    Ok(())
}

/// Persist sparse non-empty marking rows for `target`, remove any stale or
/// legacy empty rows from `_norn_marking_current`, and update the
/// `_norn_marking_snapshot` completeness markers and `nonempty_slots` counts
/// for both current and immutable history.
pub(crate) fn persist_sparse_marking_rows<E: SqlEngine>(
    engine: &E,
    target: &MarkingTarget<'_>,
    existing_subject: Option<i64>,
    existing_current: &BTreeSet<String>,
    markings: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), CellError> {
    if let Some(subject) = existing_subject {
        for property in existing_current {
            if !markings.contains_key(property) {
                delete_marking_current_slot(
                    engine,
                    target.world,
                    target.object_type,
                    subject,
                    property,
                )?;
            }
        }
    }
    if !markings.is_empty() {
        let subject = match existing_subject {
            Some(subject) => subject,
            None => ensure_marking_subject(engine, target.world, target.object_type, target.key)?,
        };
        for (property, labels) in markings {
            let encoded = serde_json::to_string(labels).map_err(CellError::Json)?;
            let slot = MarkingSlot {
                world: target.world,
                object_type: target.object_type,
                subject,
                property,
                version: target.version,
            };
            upsert_marking_slot(engine, true, &slot, &encoded)?;
            upsert_marking_slot(engine, false, &slot, &encoded)?;
        }
    }
    let nonempty_slots = i64::try_from(markings.len())
        .map_err(|_err| CellError::OutOfRange("marking slot count"))?;
    engine.execute(
        &format!(
            "DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"is_current\" = 1"
        ),
        params![target.world, target.object_type, target.key],
    )?;
    for is_current in [1_i64, 0_i64] {
        engine.execute(
            &format!(
                "INSERT INTO \"{MARKING_SNAPSHOT}\" (\"world\", \"object_type\", \"id\", \"version\", \"is_current\", \"nonempty_slots\") VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            ),
            params![
                target.world,
                target.object_type,
                target.key,
                target.version,
                is_current,
                nonempty_slots
            ],
        )?;
    }
    Ok(())
}

/// Remove `remove` markings from the current sparse slot of `(target, property)`.
/// Deletes the `_norn_marking_current` row and decrements
/// `_norn_marking_snapshot.nonempty_slots` when the resulting label set is empty,
/// leaving `_norn_marking_version` immutable for historical `as_of` queries.
pub(crate) fn apply_sparse_declassification<E: SqlEngine>(
    engine: &E,
    target: &MarkingTarget<'_>,
    property: &str,
    remove: &[String],
) -> Result<(), CellError> {
    let subject = marking_subject(engine, target.world, target.object_type, target.key)?;
    let mut labels: BTreeSet<String> = match subject {
        Some(subject) => {
            let slot = MarkingSlot {
                world: target.world,
                object_type: target.object_type,
                subject,
                property,
                version: target.version,
            };
            query_marking_slot(engine, true, &slot)?
                .map(|encoded| serde_json::from_str(&encoded).map_err(CellError::Json))
                .transpose()?
                .unwrap_or_default()
        }
        None => BTreeSet::new(),
    };
    let distinct: BTreeSet<_> = remove.iter().collect();
    if distinct.len() != remove.len() || remove.iter().any(|marking| !labels.contains(marking)) {
        return Err(CellError::MarkingDeclassificationInvalid(
            "a requested marking is duplicated or is not effective on the property".to_owned(),
        ));
    }
    let Some(subject) = subject else {
        return Err(CellError::MarkingDeclassificationInvalid(
            "a requested marking is duplicated or is not effective on the property".to_owned(),
        ));
    };
    for marking in remove {
        labels.remove(marking);
    }
    if labels.is_empty() {
        delete_marking_current_slot(engine, target.world, target.object_type, subject, property)?;
        adjust_snapshot_nonempty_slots(engine, target, true, -1)?;
    } else {
        let encoded = serde_json::to_string(&labels).map_err(CellError::Json)?;
        let slot = MarkingSlot {
            world: target.world,
            object_type: target.object_type,
            subject,
            property,
            version: target.version,
        };
        upsert_marking_slot(engine, true, &slot, &encoded)?;
    }
    Ok(())
}

/// Convert the former per-property text identities atomically during store
/// initialization. Markers, slots (including empty sets), and versions remain
/// exact; the ledger and export format do not depend on physical locators.
pub(crate) fn intern_marking_subjects<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    validate_marking_subjects(engine)?;
    let current_legacy = legacy_marking_schema(engine, MARKING_CURRENT, MARKING_CURRENT_DDL)?;
    let version_legacy = legacy_marking_schema(engine, MARKING_VERSION, MARKING_VERSION_DDL)?;
    validate_marking_rows(engine, MARKING_CURRENT, current_legacy)?;
    validate_marking_rows(engine, MARKING_VERSION, version_legacy)?;
    for (table, ddl, legacy) in [
        (MARKING_CURRENT, MARKING_CURRENT_DDL, current_legacy),
        (MARKING_VERSION, MARKING_VERSION_DDL, version_legacy),
    ] {
        if !legacy {
            continue;
        }
        engine.execute_batch(&format!(
            "INSERT INTO \"{MARKING_SUBJECT}\" (\"world\", \"object_type\", \"id\") SELECT DISTINCT \"world\", \"object_type\", \"id\" FROM \"{table}\" WHERE 1 ORDER BY \"world\", \"object_type\", \"id\" ON CONFLICT (\"world\", \"object_type\", \"id\") DO NOTHING"
        ))?;
        engine.execute_batch("DROP INDEX IF EXISTS \"_norn_marking_current_nonempty\"")?;
        engine.execute_batch("DROP INDEX IF EXISTS \"_norn_marking_version_nonempty\"")?;
        let previous = format!("{table}_uninterned");
        engine.execute_batch(&format!("ALTER TABLE \"{table}\" RENAME TO \"{previous}\""))?;
        engine.execute_batch(ddl)?;
        engine.execute_batch(&format!(
            "INSERT INTO \"{table}\" (\"world\", \"object_type\", \"subject\", \"property\", \"version\", \"markings\") SELECT m.\"world\", m.\"object_type\", s.\"subject\", m.\"property\", m.\"version\", m.\"markings\" FROM \"{previous}\" AS m JOIN \"{MARKING_SUBJECT}\" AS s ON s.\"world\" = m.\"world\" AND s.\"object_type\" = m.\"object_type\" AND s.\"id\" = m.\"id\""
        ))?;
        verify_marking_copy(engine, &previous, table)?;
        engine.execute_batch(&format!("DROP TABLE \"{previous}\""))?;
    }
    engine.execute_batch(MARKING_NONEMPTY_DDL)?;
    engine.execute_batch(MARKING_VERSION_NONEMPTY_DDL)
}

/// The system DDL, in application order.
pub const SYSTEM_DDL: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS "_norn_clock" ("id" INTEGER NOT NULL PRIMARY KEY CHECK ("id"=1), "logical_time" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "receipt_hash" TEXT NOT NULL)"#,
    r#"INSERT OR IGNORE INTO "_norn_clock" ("id","logical_time","commit_seq","receipt_hash") VALUES (1,0,0,'')"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_ledger" (
      "world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "version" INTEGER NOT NULL,
      "pack" TEXT NOT NULL, "unrestricted" TEXT NOT NULL,
      "defined_at" INTEGER NOT NULL,
      PRIMARY KEY ("world", "ledger")
    )"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_balance" (
      "world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "account" TEXT NOT NULL,
      "unit" TEXT NOT NULL, "layer" TEXT NOT NULL, "posted" TEXT NOT NULL,
      "held" TEXT NOT NULL, "version" INTEGER NOT NULL,
      PRIMARY KEY ("world", "ledger", "account", "unit", "layer")
    )"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_history" (
      "world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "account" TEXT NOT NULL,
      "unit" TEXT NOT NULL, "layer" TEXT NOT NULL, "posted" TEXT NOT NULL,
      "held" TEXT NOT NULL, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL,
      PRIMARY KEY ("world", "ledger", "account", "unit", "layer", "version")
    )"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_quantity_history/commit_seq"
      ON "_norn_quantity_history" ("commit_seq", "world", "ledger", "account", "unit", "layer", "version")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_reservation" (
      "world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "id" TEXT NOT NULL,
      "record" TEXT NOT NULL, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL,
      "created_at" INTEGER NOT NULL,
      PRIMARY KEY ("world", "ledger", "id")
    )"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_posting" (
      "world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "id" TEXT NOT NULL,
      "record" TEXT NOT NULL, "reverses" TEXT, "version" INTEGER NOT NULL,
      "commit_seq" INTEGER NOT NULL, PRIMARY KEY ("world", "ledger", "id")
    )"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_quantity_posting/reversal"
      ON "_norn_quantity_posting" ("world", "ledger", "reverses")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_quantity_posting/commit_seq"
      ON "_norn_quantity_posting" ("commit_seq", "world", "ledger", "id")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_meta" (
  "key" TEXT NOT NULL,
  "value" TEXT NOT NULL,
  PRIMARY KEY ("key")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_pending_link" (
  "world" TEXT NOT NULL,
  "source_type" TEXT NOT NULL,
  "source_key" TEXT NOT NULL,
  "record_key" TEXT NOT NULL,
  "target_type" TEXT NOT NULL,
  "target_key" TEXT NOT NULL,
  PRIMARY KEY ("world", "source_type", "source_key", "record_key")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_pending_link/target" ON "_norn_pending_link" ("world", "target_type", "target_key", "record_key")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_pending_link/record" ON "_norn_pending_link" ("world", "record_key")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_ledger" (
  "seq" INTEGER NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  "world" TEXT NOT NULL,
  "event" TEXT NOT NULL,
  "prev_hash" TEXT NOT NULL,
  "hash" TEXT NOT NULL,
  PRIMARY KEY ("seq")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/commit" ON "_norn_ledger" ("commit_seq")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/finding_sequence" ON "_norn_ledger" ("world", json_extract("event", '$.fact.id'), "seq", "commit_seq") WHERE json_extract("event", '$.op') = 'data_quality_finding'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/finding_subject" ON "_norn_ledger" ("world", json_extract("event", '$.fact.subjects[0].objectType'), json_extract("event", '$.fact.subjects[0].key')) WHERE json_extract("event", '$.op') = 'data_quality_finding'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/quantity_latest" ON "_norn_ledger"
      ("world", json_extract("event", '$.request.ledgerId'), "seq" DESC)
      WHERE json_extract("event", '$.type')='quantity.transition'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/quantity_reversal" ON "_norn_ledger"
      ("world", json_extract("event", '$.request.ledgerId'), json_extract("event", '$.request.operation.original_id'))
      WHERE json_extract("event", '$.type')='quantity.transition'
        AND json_extract("event", '$.request.operation.kind')='reverse'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/dataset_manifest" ON "_norn_ledger" ("world", json_extract("event", '$.objectType'), "seq" DESC) WHERE json_extract("event", '$.type') = 'dataset.manifest'"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_receipt" (
  "commit_seq" INTEGER NOT NULL,
  "world" TEXT NOT NULL,
  "idempotency_key" TEXT,
  "request_hash" TEXT NOT NULL,
  "receipt" TEXT NOT NULL,
  "receipt_hash" TEXT NOT NULL,
  PRIMARY KEY ("commit_seq")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_receipt/quantity_boundary" ON "_norn_receipt"
      (json_extract("receipt", '$.firstEventSeq'))
      WHERE json_extract("receipt", '$.quantity.version')='norn.quantity.commit/2'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_receipt/quantity_group_boundary" ON "_norn_receipt"
      (json_extract("receipt", '$.firstEventSeq'))
      WHERE json_type("receipt", '$.quantity')='array'"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_receipt/idempotency" ON "_norn_receipt" ("world", "idempotency_key")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_outbox" (
  "command_id" TEXT NOT NULL,
  "position" INTEGER NOT NULL,
  "generation" INTEGER NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  "idempotency_key" TEXT NOT NULL,
  "deadline" INTEGER,
  "command" TEXT NOT NULL,
  "result" TEXT,
  "consumed_commit_seq" INTEGER, "queue" TEXT NOT NULL DEFAULT 'fifo' CHECK ("queue" IN ('fifo', 'parked')),
  PRIMARY KEY ("command_id")
)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_outbox/position" ON "_norn_outbox" ("position")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_outbox/queue" ON "_norn_outbox" ("queue", "position") WHERE "consumed_commit_seq" IS NULL"#,
    // D1: immutable per-generation outbox ledger, storage version 11.
    crate::outbox_ledger::DDL,
    r#"CREATE TABLE IF NOT EXISTS "_norn_perform_claim" (
  "command_id" TEXT NOT NULL,
  "generation" INTEGER NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  PRIMARY KEY ("command_id", "generation")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_timer" (
  "timer_id" TEXT NOT NULL,
  "due" INTEGER NOT NULL,
  "timer" TEXT NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  PRIMARY KEY ("timer_id")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_timer/due" ON "_norn_timer" ("due", "timer_id")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_timer/quantity_due" ON "_norn_timer" ("due", "timer_id")
      WHERE "timer_id">='norn.quantity.expiry/' AND "timer_id"<'norn.quantity.expiry0'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_timer/ordinary_due" ON "_norn_timer" ("due", "timer_id")
      WHERE "timer_id"<'norn.quantity.expiry/' OR "timer_id">='norn.quantity.expiry0'"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_run" (
  "command_id" TEXT NOT NULL,
  "generation" INTEGER NOT NULL,
  "attempt" INTEGER NOT NULL,
  "outcome" TEXT NOT NULL,
  "consumed_commit_seq" INTEGER,
  PRIMARY KEY ("command_id", "generation", "attempt")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_inbox" (
  "position" INTEGER NOT NULL,
  "observation_id" TEXT NOT NULL,
  "observed" TEXT NOT NULL,
  "consumed_commit_seq" INTEGER,
  PRIMARY KEY ("position")
)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_inbox/id" ON "_norn_inbox" ("observation_id")"#,
    // Link-claim endpoints of consumed mapping bundles, one row per (side,
    // key, bundle), written when a bundle is consumed (`CLAIM_ENDPOINTS_OF`):
    // a plan finds the bundles touching its keys by lookup, not by scanning.
    r#"CREATE TABLE IF NOT EXISTS "_norn_claim_endpoint" (
  "side" TEXT NOT NULL,
  "key" TEXT NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  "observation_id" TEXT NOT NULL,
  "bytes" INTEGER NOT NULL,
  PRIMARY KEY ("side", "key", "observation_id")
)"#,
    // The source event a mapping bundle captures (`source_event_mapping_bundles`):
    // looked up on every mapping, so an index, not a scan of every bundle.
    r#"CREATE INDEX IF NOT EXISTS "_norn_inbox/source_event" ON "_norn_inbox" (json_extract("observed", '$.input.input.connectorInstance'), json_extract("observed", '$.input.input.partition'), json_extract("observed", '$.input.raw.source'), json_extract("observed", '$.input.raw.source_id'), json_extract("observed", '$.input.raw.event_id')) WHERE "observation_id" LIKE 'mapping-bundle:%'"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_version" (
  "world" TEXT NOT NULL,
  "root_type" TEXT NOT NULL,
  "id" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  PRIMARY KEY ("world", "root_type", "id")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_link_version" (
  "world" TEXT NOT NULL,
  "link_table" TEXT NOT NULL,
  "source" TEXT NOT NULL,
  "target" TEXT NOT NULL,
  "link" TEXT NOT NULL,
  "source_type" TEXT NOT NULL,
  "target_type" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  PRIMARY KEY ("world", "link_table", "source", "target")
)"#,
    // #1533 Part 1: `_norn_link_version/source` (`world, source`) and
    // `_norn_link_version/target` (`world, target`) were exact strict prefixes
    // of `source_order` and `target_order` below and are dropped in storage
    // version 8. The four covering ordered indexes are pinned via `INDEXED BY`
    // in `read::links` and `link_guard`.
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/source_order" ON "_norn_link_version" ("world", "source", "link_table", "target", "link", "source_type", "target_type")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/target_order" ON "_norn_link_version" ("world", "target", "link_table", "source", "link", "source_type", "target_type")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/source_link_order" ON "_norn_link_version" ("world", "source", "link", "link_table", "target", "source_type", "target_type")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/target_link_order" ON "_norn_link_version" ("world", "target", "link", "link_table", "source", "source_type", "target_type")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_link_creation" (
  "world" TEXT NOT NULL,
  "link_table" TEXT NOT NULL,
  "source" TEXT NOT NULL,
  "target" TEXT NOT NULL,
  "created_commit" INTEGER,
  "creation_version" INTEGER,
  PRIMARY KEY ("world", "link_table", "source", "target")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_version" (
  "version" INTEGER NOT NULL,
  "receipt_sha256" TEXT NOT NULL,
  "canonical_set" TEXT NOT NULL,
  "model_hash" TEXT NOT NULL,
  "ddl_hash" TEXT NOT NULL,
  "installed_at" INTEGER NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  PRIMARY KEY ("version")
)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_definition_version/commit" ON "_norn_definition_version" ("commit_seq")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_registry" (
  "version" INTEGER NOT NULL,
  "registry" TEXT NOT NULL,
  PRIMARY KEY ("version")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_admission_receipt" (
  "version" INTEGER NOT NULL,
  "receipt" TEXT NOT NULL,
  PRIMARY KEY ("version")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_active" (
  "id" INTEGER NOT NULL,
  "version" INTEGER NOT NULL,
  PRIMARY KEY ("id")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_layout" (
  "version" INTEGER NOT NULL,
  "layout_revision" INTEGER NOT NULL,
  "sidecar" TEXT NOT NULL,
  PRIMARY KEY ("version")
)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_fact_values" (
  "world" TEXT NOT NULL,
  "root_type" TEXT NOT NULL,
  "object_type" TEXT NOT NULL,
  "id" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  "snapshot" TEXT NOT NULL,
  "hash" TEXT NOT NULL,
  PRIMARY KEY ("world", "root_type", "id", "version")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/commit" ON "_norn_fact_values" ("world", "commit_seq", "root_type", "id", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/key_frontier" ON "_norn_fact_values" ("world", "id", "commit_seq", "root_type", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/root_frontier" ON "_norn_fact_values" ("world", "root_type", "commit_seq", "id", "version")"#,
    MARKING_SUBJECT_DDL,
    MARKING_SUBJECT_INDEX_DDL,
    MARKING_CURRENT_DDL,
    MARKING_VERSION_DDL,
    r#"CREATE TABLE IF NOT EXISTS "_norn_marking_snapshot" (
  "world" TEXT NOT NULL,
  "object_type" TEXT NOT NULL,
  "id" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  "is_current" INTEGER NOT NULL,
  "nonempty_slots" INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY ("world", "object_type", "id", "version", "is_current")
)"#,
    MARKING_NONEMPTY_DDL,
    MARKING_VERSION_NONEMPTY_DDL,
    // OPEN-CHECKPOINT-1 (#1533), storage version 6.
    crate::open_checkpoint::DDL,
];

/// Ensure every core, flow, decision-ledger, due-retry, automation-outbox and
/// retained Function receipt system table exists (idempotent DDL).
pub(crate) fn init_core_tables<E: crate::engine::SqlEngine>(
    conn: &E,
) -> Result<(), crate::CellError> {
    for statement in SYSTEM_DDL
        .iter()
        .chain(&crate::flow_run::DDL)
        .chain(&crate::decision_ledger::DDL)
        .chain(&crate::due_retry::DDL)
        .chain(&crate::automation_outbox::DDL)
        .chain(&crate::function_receipt::DDL)
        .chain(&crate::source_cursor::DDL)
    {
        conn.execute_batch(statement)?;
    }
    conn.execute_batch(crate::decision_ledger::BACKFILL_APPROVED_CALLS)?;
    Ok(())
}
