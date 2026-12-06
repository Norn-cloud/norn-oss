//! Schema DDL, transactional commit maintenance, and contract-typed backfill
//! for `_norn_fact_time_index` and `_norn_fact_time_state`.

use std::collections::BTreeMap;

use norn_checker::entity_instance::{EffectiveKind, EffectiveObjectType};
use norn_checker::metric::compute::contribution::instant_key;
use norn_ir::{PropertyType, RuntimeValue as Value};

use super::super::{
    CellError, FACT_VALUES, FactSnapshot, SqlEngine, SqlRow, params, to_i64, to_u64,
};
use crate::codec::canonical_json;
use crate::engine::SqlValue;
use crate::model::Model;

/// Covering bitemporal candidate index over non-tombstone fact snapshots.
pub(crate) const FACT_TIME_INDEX: &str = "_norn_fact_time_index";
/// Single-row watermark tracking the highest `commit_seq` indexed in [`FACT_TIME_INDEX`].
pub(crate) const FACT_TIME_STATE: &str = "_norn_fact_time_state";

/// Additive DDL for bitemporal as-of candidate selection and frontier lookups.
pub(crate) const DDL: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS "_norn_fact_time_index" (
  "world" TEXT NOT NULL,
  "root_type" TEXT NOT NULL,
  "object_type" TEXT NOT NULL,
  "id" TEXT NOT NULL,
  "property" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  "commit_seq" INTEGER NOT NULL,
  "effective_secs" INTEGER,
  "effective_nanos" INTEGER,
  PRIMARY KEY ("world", "root_type", "id", "property", "version")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/root_effective"
  ON "_norn_fact_time_index" ("world", "root_type", "id", "property", "effective_secs", "effective_nanos", "version", "commit_seq")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/object_effective"
  ON "_norn_fact_time_index" ("world", "object_type", "id", "property", "effective_secs", "effective_nanos", "version", "commit_seq")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/root_frontier"
  ON "_norn_fact_time_index" ("world", "root_type", "id", "property", "commit_seq", "effective_secs", "effective_nanos", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/object_frontier"
  ON "_norn_fact_time_index" ("world", "object_type", "id", "property", "commit_seq", "effective_secs", "effective_nanos", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/root_effective_commit"
  ON "_norn_fact_time_index" ("world", "root_type", "id", "property", "effective_secs", "effective_nanos", "commit_seq", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_time_index/object_effective_commit"
  ON "_norn_fact_time_index" ("world", "object_type", "id", "property", "effective_secs", "effective_nanos", "commit_seq", "version")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_fact_time_state" (
  "id" INTEGER NOT NULL PRIMARY KEY CHECK ("id" = 1),
  "commit_seq" INTEGER NOT NULL
)"#,
    r#"INSERT OR IGNORE INTO "_norn_fact_time_state" ("id", "commit_seq") VALUES (1, 0)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/root_id_frontier"
  ON "_norn_fact_values" ("world", "root_type", "id", "commit_seq", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/commit_seq"
  ON "_norn_fact_values" ("commit_seq")"#,
];

const BACKFILL_PAGE_LIMIT: i64 = 512;

/// Persist one committed fact snapshot into `_norn_fact_values`, maintain
/// `_norn_fact_time_index` and `_norn_fact_time_state` atomically in the same
/// commit transaction, and return the snapshot's canonical Norn1 hash.
pub(crate) fn record_fact_snapshot<E: SqlEngine>(
    conn: &E,
    model: &Model,
    snapshot: &FactSnapshot,
    commit_seq: i64,
) -> Result<String, CellError> {
    let hash = crate::codec::hash_json(snapshot)?;
    let version = to_i64(snapshot.version, "fact version")?;
    conn.execute(
        &format!(
            "INSERT INTO \"{FACT_VALUES}\" \
             (\"world\", \"root_type\", \"object_type\", \"id\", \"version\", \"commit_seq\", \"snapshot\", \"hash\") \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
        ),
        params![
            &snapshot.world,
            &snapshot.root_type,
            &snapshot.object_type,
            &snapshot.key,
            version,
            commit_seq,
            canonical_json(snapshot)?,
            &hash
        ],
    )?;
    index_fact_times(conn, model, snapshot, commit_seq)?;
    Ok(hash)
}

/// Maintain `_norn_fact_time_index` and `_norn_fact_time_state` for one
/// committed snapshot. Tombstones (`values == None`) are intentionally omitted,
/// and the watermark advances only when no unindexed fact commits exist between
/// the previous watermark and `commit_seq`.
pub(crate) fn index_fact_times<E: SqlEngine>(
    conn: &E,
    model: &Model,
    snapshot: &FactSnapshot,
    commit_seq: i64,
) -> Result<(), CellError> {
    if let Some(values) = &snapshot.values {
        let contract = model.query_contract(&snapshot.object_type)?;
        let version = to_i64(snapshot.version, "fact version")?;
        index_contract_properties(conn, contract, snapshot, values, version, commit_seq)?;
    }
    conn.execute(
        &format!(
            "UPDATE \"{FACT_TIME_STATE}\" SET \"commit_seq\" = ?1 \
             WHERE \"id\" = 1 AND \"commit_seq\" < ?1 \
               AND NOT EXISTS ( \
                 SELECT 1 FROM \"{FACT_VALUES}\" INDEXED BY \"_norn_fact_values/commit_seq\" \
                 WHERE \"commit_seq\" > \"{FACT_TIME_STATE}\".\"commit_seq\" \
                   AND \"commit_seq\" < ?1 \
               )"
        ),
        params![commit_seq],
    )
}

fn index_contract_properties<E: SqlEngine>(
    conn: &E,
    contract: &EffectiveObjectType,
    snapshot: &FactSnapshot,
    values: &BTreeMap<String, Value>,
    version: i64,
    commit_seq: i64,
) -> Result<(), CellError> {
    for property in &contract.properties {
        let is_date = match property.kind {
            EffectiveKind::Base(PropertyType::Date {}) => true,
            EffectiveKind::Base(PropertyType::Timestamp { .. }) => false,
            EffectiveKind::Base(_) | EffectiveKind::Registry(_) | EffectiveKind::Unresolved => {
                continue;
            }
        };
        let coord = values
            .get(property.id.as_str())
            .and_then(Value::as_str)
            .and_then(|text| instant_key(text, is_date));
        insert_time_row(
            conn,
            snapshot,
            property.id.as_str(),
            version,
            commit_seq,
            coord,
        )?;
    }
    Ok(())
}

/// Backfill `_norn_fact_time_index` from `_norn_fact_values` on store open for
/// pre-existing stores or mixed-release rollbacks. O(1) when up to date.
pub(crate) fn backfill_fact_time_index<E: SqlEngine>(
    conn: &E,
    model: &Model,
) -> Result<(), CellError> {
    let indexed: i64 = conn
        .query_optional(
            &format!("SELECT \"commit_seq\" FROM \"{FACT_TIME_STATE}\" WHERE \"id\" = 1"),
            params![],
            |row| row.get(0),
        )?
        .unwrap_or(0);
    let max_commit: i64 = conn
        .query_optional(
            &format!(
                "SELECT \"commit_seq\" FROM \"{FACT_VALUES}\" \
                 INDEXED BY \"_norn_fact_values/commit_seq\" \
                 ORDER BY \"commit_seq\" DESC LIMIT 1"
            ),
            params![],
            |row| row.get(0),
        )?
        .unwrap_or(0);
    if indexed >= max_commit {
        return Ok(());
    }
    let mut historical_models: BTreeMap<String, Option<Model>> = BTreeMap::new();
    let mut after_rowid = 0_i64;
    loop {
        let rows = conn.query(
            &format!(
                "SELECT rowid, \"commit_seq\", \"snapshot\" FROM \"{FACT_VALUES}\" \
                 WHERE \"commit_seq\" > ?1 AND rowid > ?2 ORDER BY rowid ASC LIMIT ?3"
            ),
            params![indexed, after_rowid, BACKFILL_PAGE_LIMIT],
        )?;
        if rows.is_empty() {
            break;
        }
        for raw in rows {
            let row = SqlRow(raw);
            after_rowid = row.get(0)?;
            let commit_seq: i64 = row.get(1)?;
            let encoded: String = row.get(2)?;
            let Ok(snapshot) = serde_json::from_str::<FactSnapshot>(&encoded) else {
                continue;
            };
            let Some(values) = &snapshot.values else {
                continue;
            };
            let version = to_i64(snapshot.version, "fact version")?;
            let resolved_model = if snapshot.model_hash == model.model_hash() {
                model
            } else {
                historical_models
                    .entry(snapshot.model_hash.clone())
                    .or_insert_with(|| load_model_by_hash(conn, &snapshot.model_hash))
                    .as_ref()
                    .unwrap_or(model)
            };
            let Ok(contract) = resolved_model.query_contract(&snapshot.object_type) else {
                continue;
            };
            index_contract_properties(conn, contract, &snapshot, values, version, commit_seq)?;
        }
    }
    conn.execute(
        &format!(
            "UPDATE \"{FACT_TIME_STATE}\" SET \"commit_seq\" = ?1 WHERE \"id\" = 1 AND \"commit_seq\" < ?1"
        ),
        params![max_commit],
    )
}

fn load_model_by_hash<E: SqlEngine>(conn: &E, model_hash: &str) -> Option<Model> {
    let seq: i64 = conn
        .query_optional(
            &format!(
                "SELECT \"commit_seq\" FROM \"{}\" WHERE \"model_hash\" = ?1 \
                 ORDER BY \"version\" DESC LIMIT 1",
                crate::system::DEFINITION_VERSION
            ),
            params![model_hash],
            |row| row.get(0),
        )
        .ok()
        .flatten()?;
    let seq = to_u64(seq, "definition commit").ok()?;
    let record = crate::export_journal::read_record(conn, seq)
        .ok()
        .flatten()?;
    let install = record.definition_install?;
    Model::from_retained_snapshot(&install.model).ok()
}

fn insert_time_row<E: SqlEngine>(
    conn: &E,
    snapshot: &FactSnapshot,
    property: &str,
    version: i64,
    commit_seq: i64,
    coord: Option<(i64, u32)>,
) -> Result<(), CellError> {
    let (secs, nanos) = match coord {
        Some((secs, nanos)) => (SqlValue::Integer(secs), SqlValue::Integer(i64::from(nanos))),
        None => (SqlValue::Null, SqlValue::Null),
    };
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO \"{FACT_TIME_INDEX}\" \
             (\"world\", \"root_type\", \"object_type\", \"id\", \"property\", \"version\", \"commit_seq\", \"effective_secs\", \"effective_nanos\") \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
        ),
        &[
            SqlValue::from(snapshot.world.as_str()),
            SqlValue::from(snapshot.root_type.as_str()),
            SqlValue::from(snapshot.object_type.as_str()),
            SqlValue::from(snapshot.key.as_str()),
            SqlValue::from(property),
            SqlValue::Integer(version),
            SqlValue::Integer(commit_seq),
            secs,
            nanos,
        ],
    )
}
