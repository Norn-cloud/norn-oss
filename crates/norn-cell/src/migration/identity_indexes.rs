//! Read-only uniqueness preflight and transactional subtype-key backfill.

use norn_checker::EffectiveCatalog;
use norn_projections::sqlite_ddl::{
    MAX_STATEMENT_BYTES, SCOPE_COLUMN, WORLD_COLUMN, quote_identifier,
};
use norn_projections::{ObjectTable, SubtypeKeyTable};

use crate::engine::{SqlEngine, params};
use crate::identity::subtype::{KeyRows, insert_prefix};
use crate::{CellError, Model};

use super::{
    CONTRACT_SCAN_ROW_LIMIT, MIGRATION_SCAN_BYTE_LIMIT, MIGRATION_SCAN_ROW_OVERHEAD_BYTES,
    declared_default, index_name, migration_rowid_alias, refused, sql_literal,
};

fn has_key(owner: Option<&ObjectTable>, key: &SubtypeKeyTable) -> bool {
    owner.is_some_and(|table| table.subtype_keys.iter().any(|old| old.table == key.table))
}

pub(super) fn drop_obsolete_tables<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    for owner in &previous.schema().object_tables {
        let next = candidate.schema().object_table(owner.object_type.as_str());
        for key in owner.subtype_keys.iter().filter(|key| !has_key(next, key)) {
            engine.execute_batch(&format!(
                "DROP TABLE IF EXISTS {}",
                quote_identifier(&key.table)
            ))?;
        }
    }
    Ok(())
}

pub(super) fn backfill<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    for owner in &candidate.schema().object_tables {
        let old = previous.schema().object_table(owner.object_type.as_str());
        for key in owner.subtype_keys.iter().filter(|key| !has_key(old, key)) {
            let rows = KeyRows::new(candidate, owner, true)?;
            let select = rows.physical_key(key)?;
            engine.execute(&format!("{} {select}", insert_prefix(key)), params![])?;
        }
    }
    Ok(())
}

pub(super) fn preflight<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    catalog: &EffectiveCatalog,
) -> Result<(), CellError> {
    for definition in candidate.object_types() {
        let owner = definition.name.as_str();
        let Some(old_table) = previous.schema().object_table(owner) else {
            continue;
        };
        let table = candidate.table(owner)?;
        for key in &definition.identity {
            let subtype = table
                .subtype_keys
                .iter()
                .find(|table| table.key == key.name);
            let index = if let Some(subtype) = subtype {
                format!("{}/uniq", subtype.table)
            } else {
                format!("{}/key:{}", table.table, key.name.as_str())
            };
            if old_table
                .statements
                .iter()
                .skip(1)
                .any(|statement| index_name(statement).as_deref() == Some(index.as_str()))
            {
                continue;
            }
            let rows = KeyRows::new(previous, old_table, subtype.is_some())?;
            let rowid_alias = migration_rowid_alias(&old_table.table, &old_table.columns, &[])?;
            let owner_ref = "migration_candidate_rows";
            let mut components = vec![
                format!("{owner_ref}.{}", quote_identifier(SCOPE_COLUMN)),
                format!("{owner_ref}.{}", quote_identifier(WORLD_COLUMN)),
            ];
            for property in &key.properties {
                let expression =
                    if let Some((_, expression)) = rows.property_from(property, owner_ref) {
                        expression
                    } else {
                        let column = candidate.column(owner, property.as_str())?;
                        let default = declared_default(
                            candidate,
                            catalog,
                            column.table.object_type.as_str(),
                            None,
                            column.column,
                        )?;
                        let literal = default
                            .as_ref()
                            .map(sql_literal)
                            .transpose()?
                            .unwrap_or_else(|| "NULL".to_owned());
                        // Cast supplies the affinity ALTER TABLE will apply to the default.
                        format!("CAST({literal} AS {})", column.column.encoding.sql_type())
                    };
                components.push(expression);
            }
            check_unique(
                engine,
                &index,
                &old_table.table,
                rowid_alias,
                &rows.ancestor_joins(owner_ref),
                &components,
            )?;
        }
    }
    Ok(())
}

/// Bound the input by owner rowid before grouping so SQLite never sorts the
/// table prior to `LIMIT`. A separate length-only pass checks the byte budget
/// before SQLite materializes any key tuples.
fn check_unique<E: SqlEngine>(
    engine: &E,
    index: &str,
    owner_table: &str,
    rowid_alias: &str,
    ancestor_joins: &str,
    components: &[String],
) -> Result<(), CellError> {
    let table_name = quote_identifier(owner_table);
    let rowid_column = quote_identifier(rowid_alias);
    let input_limit = i64::try_from(CONTRACT_SCAN_ROW_LIMIT.saturating_add(1)).unwrap_or(i64::MAX);
    let byte_aliases = (0..components.len())
        .map(|pos| quote_identifier(&format!("_migration_key_bytes_{pos}")))
        .collect::<Vec<_>>();
    let byte_projection = components
        .iter()
        .zip(&byte_aliases)
        .map(|(component, alias)| format!("COALESCE(octet_length({component}), 0) AS {alias}"))
        .collect::<Vec<_>>();
    let order_rowid = if ancestor_joins.is_empty() {
        rowid_column.clone()
    } else {
        format!("migration_candidate_rows.{rowid_column}")
    };
    let bounded_metadata = format!(
        "SELECT {} FROM {table_name} AS migration_candidate_rows{ancestor_joins} ORDER BY {order_rowid} LIMIT ?1",
        byte_projection.join(", "),
    );
    let bounded_rowids = format!(
        "SELECT {rowid_column} AS _migration_rowid FROM {table_name} ORDER BY {rowid_column} LIMIT ?1"
    );
    let row_bytes = std::iter::once(MIGRATION_SCAN_ROW_OVERHEAD_BYTES.to_string())
        .chain(byte_aliases.iter().cloned())
        .collect::<Vec<_>>()
        .join(" + ");
    let budget_sql = format!(
        "SELECT COUNT(*), COALESCE(SUM({row_bytes}), 0) FROM ({bounded_metadata}) AS migration_metadata"
    );
    let grouped_sql = format!(
        "SELECT 1 FROM ({bounded_rowids}) AS migration_candidates JOIN {table_name} AS migration_candidate_rows ON migration_candidate_rows.{rowid_column} = migration_candidates._migration_rowid{ancestor_joins} WHERE {} GROUP BY {} HAVING COUNT(*) > 1 LIMIT 1",
        components
            .iter()
            .map(|component| format!("{component} IS NOT NULL"))
            .collect::<Vec<_>>()
            .join(" AND "),
        components.join(", "),
    );
    if budget_sql.len() > MAX_STATEMENT_BYTES || grouped_sql.len() > MAX_STATEMENT_BYTES {
        return Err(refused(
            "identity index preflight exceeds the SQLite statement byte limit",
        ));
    }
    let (scanned, bytes): (i64, i64) =
        engine.query_row(&budget_sql, params![input_limit], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    if scanned > i64::try_from(CONTRACT_SCAN_ROW_LIMIT).unwrap_or(i64::MAX) {
        return Err(refused(format!(
            "validating identity index `{index}` exceeds the 4,096-row migration scan limit; refusing an incomplete live-data check"
        )));
    }
    if bytes > i64::try_from(MIGRATION_SCAN_BYTE_LIMIT).unwrap_or(i64::MAX) {
        return Err(refused(format!(
            "validating identity index `{index}` exceeds the 8 MiB migration scan byte limit; refusing an incomplete live-data check"
        )));
    }
    if engine
        .query_optional(&grouped_sql, params![input_limit], |row| row.get::<i64>(0))?
        .is_some()
    {
        return Err(refused(format!(
            "adding identity index `{index}` would conflict with live rows"
        )));
    }
    Ok(())
}
