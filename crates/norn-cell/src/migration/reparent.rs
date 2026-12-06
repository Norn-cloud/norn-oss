//! Safe live-data migration when an existing root object type gains an
//! `extends:` supertype chain.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveCatalog;
use norn_ir::RuntimeValue;
use norn_projections::PropertyColumn;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN, WORLD_COLUMN,
    quote_identifier,
};

use crate::codec::{canonical_json, decode, encode};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::model::Model;
use crate::system::VERSIONS;

use super::column_defaults::declared_default;
use super::{
    CONTRACT_SCAN_ROW_LIMIT, MIGRATION_SCAN_BYTE_LIMIT, MIGRATION_SCAN_ROW_OVERHEAD_BYTES,
    effective_property, refused, scan_object_contract_column, table_has_rows,
};

/// Whether `object_type` was a root table in `previous` and gained a parent
/// table via `extends:` in `candidate`.
pub(super) fn is_reparented_root(previous: &Model, candidate: &Model, object_type: &str) -> bool {
    previous
        .schema()
        .object_table(object_type)
        .is_some_and(|old| old.parent.is_none())
        && candidate
            .schema()
            .object_table(object_type)
            .is_some_and(|new| new.parent.is_some())
}

/// Validates every root object type promoted under an `extends:` chain before
/// any schema write occurs: bounded live-row scans, zero `_norn_version`
/// identity collisions under the new root, compatible column encodings,
/// declared defaults for new required properties, and tightened contract checks
/// for properties promoted onto ancestor tables.
pub(super) fn preflight_reparented_roots<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    previous_catalog: Option<&EffectiveCatalog>,
    candidate_catalog: &EffectiveCatalog,
) -> Result<(), CellError> {
    let mut by_new_root = BTreeMap::<String, Vec<String>>::new();
    for old in &previous.schema().object_tables {
        let name = old.object_type.as_str();
        if !is_reparented_root(previous, candidate, name) {
            continue;
        }
        let candidate_tables = candidate.tables(name)?;
        let new_root = candidate_tables
            .first()
            .copied()
            .ok_or_else(|| refused(format!("candidate root table for `{name}` is unavailable")))?;
        check_reparent_scan_budget(engine, name, old)?;
        check_dependent_snapshot_budget(engine, previous, candidate, name)?;
        check_version_collision(engine, name, new_root.object_type.as_str())?;
        check_reparent_columns(
            engine,
            previous,
            candidate,
            previous_catalog,
            candidate_catalog,
            old,
            &candidate_tables,
        )?;
        by_new_root
            .entry(new_root.object_type.as_str().to_owned())
            .or_default()
            .push(name.to_owned());
    }
    for (new_root, promoted) in by_new_root {
        if promoted.len() > 1 {
            check_shared_root_collisions(engine, &new_root, &promoted)?;
        }
    }
    Ok(())
}

fn check_reparent_scan_budget<E: SqlEngine>(
    engine: &E,
    object_type: &str,
    old: &norn_projections::ObjectTable,
) -> Result<(), CellError> {
    let mut quoted_cols = vec![
        quote_identifier(WORLD_COLUMN),
        quote_identifier(ID_COLUMN),
        quote_identifier(TYPE_COLUMN),
    ];
    if old.has_overflow {
        quoted_cols.push(quote_identifier(OVERFLOW_COLUMN));
    }
    for col in &old.columns {
        if let Some(column) = col.column.as_deref() {
            quoted_cols.push(quote_identifier(column));
        }
    }
    let (rows, bytes) = snapshot_size(engine, &old.table, &quoted_cols)?;
    check_snapshot_size(object_type, rows, bytes)
}

fn snapshot_size<E: SqlEngine>(
    engine: &E,
    table: &str,
    quoted_cols: &[String],
) -> Result<(i64, i64), CellError> {
    let limit = i64::try_from(CONTRACT_SCAN_ROW_LIMIT.saturating_add(1)).unwrap_or(i64::MAX);
    let inner_cols = quoted_cols.join(", ");
    let byte_terms: Vec<String> = quoted_cols
        .iter()
        .map(|col| format!("COALESCE(octet_length({col}), 0)"))
        .collect();
    let sql = format!(
        "SELECT COUNT(*), COALESCE(SUM({MIGRATION_SCAN_ROW_OVERHEAD_BYTES} + {}), 0) FROM (SELECT {inner_cols} FROM {} LIMIT ?1)",
        byte_terms.join(" + "),
        quote_identifier(table),
    );
    engine.query_row(&sql, params![limit], |row| Ok((row.get(0)?, row.get(1)?)))
}

fn check_snapshot_size(object_type: &str, rows: i64, bytes: i64) -> Result<(), CellError> {
    if rows > i64::try_from(CONTRACT_SCAN_ROW_LIMIT).unwrap_or(i64::MAX) {
        return Err(refused(format!(
            "reparenting `{object_type}` exceeds the 4,096-row migration scan limit"
        )));
    }
    if bytes > i64::try_from(MIGRATION_SCAN_BYTE_LIMIT).unwrap_or(i64::MAX) {
        return Err(refused(format!(
            "reparenting `{object_type}` exceeds the 8 MiB migration scan byte limit"
        )));
    }
    Ok(())
}

fn check_version_collision<E: SqlEngine>(
    engine: &E,
    old_root: &str,
    new_root: &str,
) -> Result<(), CellError> {
    let sql = format!(
        "SELECT 1 FROM \"{VERSIONS}\" AS a JOIN \"{VERSIONS}\" AS b ON a.\"world\" = b.\"world\" AND a.\"id\" = b.\"id\" WHERE a.\"root_type\" = ?1 AND b.\"root_type\" = ?2 LIMIT 1"
    );
    if engine
        .query_optional(&sql, params![old_root, new_root], |row| row.get::<i64>(0))?
        .is_some()
    {
        return Err(refused(format!(
            "reparenting `{old_root}` under `{new_root}` would collide with an existing identity under `{new_root}`"
        )));
    }
    Ok(())
}

fn check_shared_root_collisions<E: SqlEngine>(
    engine: &E,
    new_root: &str,
    promoted: &[String],
) -> Result<(), CellError> {
    let placeholders = (1..=promoted.len())
        .map(|idx| format!("?{idx}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT 1 FROM \"{VERSIONS}\" WHERE \"root_type\" IN ({placeholders}) GROUP BY \"world\", \"id\" HAVING COUNT(*) > 1 LIMIT 1"
    );
    let bindings: Vec<SqlValue> = promoted
        .iter()
        .map(|name| SqlValue::from(name.as_str()))
        .collect();
    if engine
        .query_optional(&sql, &bindings, |row| row.get::<i64>(0))?
        .is_some()
    {
        return Err(refused(format!(
            "reparenting multiple root types under `{new_root}` would collide on an existing identity"
        )));
    }
    Ok(())
}

fn check_reparent_columns<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    previous_catalog: Option<&EffectiveCatalog>,
    candidate_catalog: &EffectiveCatalog,
    old: &norn_projections::ObjectTable,
    candidate_tables: &[&norn_projections::ObjectTable],
) -> Result<(), CellError> {
    let name = old.object_type.as_str();
    let has_rows = table_has_rows(engine, &old.table)?;
    let old_names: BTreeSet<&str> = old
        .columns
        .iter()
        .map(|col| col.property.as_str())
        .collect();
    for old_col in &old.columns {
        let property = old_col.property.as_str();
        let Ok(new_col) = candidate.column(name, property) else {
            continue;
        };
        if old_col.encoding != new_col.column.encoding
            || (old_col.nullable && !new_col.column.nullable)
        {
            return Err(refused(format!(
                "changing the stored representation of `{name}.{property}` is not additive"
            )));
        }
        if new_col.table.table != old.table {
            check_promoted_column_contract(
                engine,
                previous,
                previous_catalog,
                candidate_catalog,
                old,
                old_col,
            )?;
        }
    }
    if has_rows {
        for table in candidate_tables {
            for col in &table.columns {
                if old_names.contains(col.property.as_str()) || col.nullable {
                    continue;
                }
                if declared_default(candidate, candidate_catalog, name, None, col)?.is_none() {
                    return Err(refused(format!(
                        "new required property `{name}.{}` has live rows and no declared default",
                        col.property.as_str()
                    )));
                }
            }
        }
    }
    Ok(())
}

fn check_promoted_column_contract<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    previous_catalog: Option<&EffectiveCatalog>,
    candidate_catalog: &EffectiveCatalog,
    old: &norn_projections::ObjectTable,
    old_col: &PropertyColumn,
) -> Result<(), CellError> {
    let owner = old.object_type.as_str();
    let property = old_col.property.as_str();
    let mut affected = Vec::new();
    for ty in previous.object_types() {
        let ty_name = ty.name.as_str();
        if !previous.is_a(ty_name, owner) {
            continue;
        }
        let Some(prev_cat) = previous_catalog else {
            affected.push(ty_name.to_owned());
            continue;
        };
        let Some(old_prop) = effective_property(prev_cat, ty_name, property)? else {
            continue;
        };
        let Some(new_prop) = effective_property(candidate_catalog, ty_name, property)? else {
            return Err(refused(format!(
                "candidate effective contract for `{ty_name}.{property}` is missing"
            )));
        };
        if !new_prop.narrowing_reasons_from(old_prop).is_empty() {
            affected.push(ty_name.to_owned());
        }
    }
    if !affected.is_empty() {
        let prev = previous_catalog.unwrap_or(candidate_catalog);
        scan_object_contract_column(
            engine,
            &old.table,
            &old.table,
            old_col,
            &affected,
            prev,
            candidate_catalog,
        )?;
    }
    Ok(())
}

struct MigratedRootRow {
    world: String,
    id: String,
    concrete_type: String,
    scope: String,
    version: i64,
    values: BTreeMap<String, RuntimeValue>,
}

struct TableSnapshot {
    table: String,
    columns: Vec<String>,
    rows: Vec<Vec<SqlValue>>,
}

/// Promotes live rows of every reparented root object type into its new
/// ancestor tables, rebuilds its child table with exact candidate DDL,
/// preserves all descendant and link rows across foreign-key cascades, and
/// updates `_norn_version.root_type`.
pub(super) fn apply_reparented_roots<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    candidate_catalog: &EffectiveCatalog,
) -> Result<(), CellError> {
    let mut promoted: Vec<(usize, &norn_projections::ObjectTable)> = Vec::new();
    for old in &previous.schema().object_tables {
        let name = old.object_type.as_str();
        if is_reparented_root(previous, candidate, name) {
            promoted.push((candidate.tables(name)?.len(), old));
        }
    }
    promoted.sort_by(|left, right| {
        left.0.cmp(&right.0).then_with(|| {
            left.1
                .object_type
                .as_str()
                .cmp(right.1.object_type.as_str())
        })
    });
    for (_, old) in promoted {
        let name = old.object_type.as_str();
        let new_table = candidate.table(name)?;
        let candidate_tables = candidate.tables(name)?;
        let new_root = candidate_tables
            .first()
            .copied()
            .ok_or_else(|| refused(format!("candidate root table for `{name}` is unavailable")))?;
        let ancestors = candidate_tables
            .get(..candidate_tables.len().saturating_sub(1))
            .unwrap_or(&[]);
        let rows = read_root_rows(engine, candidate, candidate_catalog, old)?;
        let (descendants, links) = snapshot_dependents(engine, previous, candidate, name)?;
        for ancestor in ancestors {
            insert_migrated_rows(engine, ancestor, ancestor.parent.is_none(), &rows)?;
        }
        engine.execute_batch(&format!("DROP TABLE {}", quote_identifier(&old.table)))?;
        let create_stmt = new_table
            .statements
            .first()
            .ok_or_else(|| refused(format!("candidate DDL for `{name}` is missing")))?;
        engine.execute_batch(create_stmt)?;
        insert_migrated_rows(engine, new_table, false, &rows)?;
        restore_snapshots(engine, &descendants)?;
        restore_snapshots(engine, &links)?;
        engine.execute(
            &format!("UPDATE \"{VERSIONS}\" SET \"root_type\" = ?1 WHERE \"root_type\" = ?2"),
            params![new_root.object_type.as_str(), name],
        )?;
    }
    Ok(())
}

fn read_root_rows<E: SqlEngine>(
    engine: &E,
    candidate: &Model,
    candidate_catalog: &EffectiveCatalog,
    old: &norn_projections::ObjectTable,
) -> Result<Vec<MigratedRootRow>, CellError> {
    let mut select_cols = vec![
        quote_identifier(WORLD_COLUMN),
        quote_identifier(ID_COLUMN),
        quote_identifier(TYPE_COLUMN),
        quote_identifier(SCOPE_COLUMN),
        quote_identifier(VERSION_COLUMN),
    ];
    let direct_cols: Vec<&PropertyColumn> = old
        .columns
        .iter()
        .filter(|col| col.column.is_some())
        .collect();
    for col in &direct_cols {
        if let Some(physical) = &col.column {
            select_cols.push(quote_identifier(physical));
        }
    }
    if old.has_overflow {
        select_cols.push(quote_identifier(OVERFLOW_COLUMN));
    }
    let sql = format!(
        "SELECT {} FROM {}",
        select_cols.join(", "),
        quote_identifier(&old.table),
    );
    let raw_rows = engine.query(&sql, params![])?;
    let mut out = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let row = SqlRow(raw);
        let world: String = row.get(0)?;
        let id: String = row.get(1)?;
        let concrete_type: String = row.get(2)?;
        let scope: String = row.get(3)?;
        let version: i64 = row.get(4)?;
        let mut values = BTreeMap::new();
        for (idx, col) in direct_cols.iter().enumerate() {
            let slot = idx.saturating_add(5);
            let sql_val = row.0.get(slot).cloned().unwrap_or(SqlValue::Null);
            let decoded = decode(&old.table, col, &sql_val)?;
            values.insert(col.property.as_str().to_owned(), decoded);
        }
        if old.has_overflow {
            let overflow_slot = direct_cols.len().saturating_add(5);
            let raw_overflow: String = row.get(overflow_slot)?;
            let parsed: BTreeMap<String, RuntimeValue> = serde_json::from_str(&raw_overflow)?;
            for (k, v) in parsed {
                values.entry(k).or_insert(v);
            }
        }
        for col_ref in candidate.columns(&concrete_type)? {
            let prop = col_ref.column.property.as_str();
            if values.contains_key(prop) {
                continue;
            }
            let default_val = declared_default(
                candidate,
                candidate_catalog,
                &concrete_type,
                None,
                col_ref.column,
            )?
            .map(|encoded| decode(&col_ref.table.table, col_ref.column, &encoded))
            .transpose()?
            .unwrap_or(RuntimeValue::Null);
            values.insert(prop.to_owned(), default_val);
        }
        out.push(MigratedRootRow {
            world,
            id,
            concrete_type,
            scope,
            version,
            values,
        });
    }
    Ok(out)
}

fn insert_migrated_rows<E: SqlEngine>(
    engine: &E,
    table: &norn_projections::ObjectTable,
    is_root: bool,
    rows: &[MigratedRootRow],
) -> Result<(), CellError> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut col_names = if is_root {
        vec![
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
            quote_identifier(TYPE_COLUMN),
            quote_identifier(SCOPE_COLUMN),
            quote_identifier(VERSION_COLUMN),
        ]
    } else {
        vec![
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
            quote_identifier(SCOPE_COLUMN),
        ]
    };
    let direct_cols: Vec<&PropertyColumn> = table
        .columns
        .iter()
        .filter(|col| col.column.is_some())
        .collect();
    let overflow_cols: Vec<&PropertyColumn> = table
        .columns
        .iter()
        .filter(|col| col.column.is_none())
        .collect();
    for col in &direct_cols {
        if let Some(physical) = &col.column {
            col_names.push(quote_identifier(physical));
        }
    }
    if table.has_overflow {
        col_names.push(quote_identifier(OVERFLOW_COLUMN));
    }
    let placeholders = (1..=col_names.len())
        .map(|idx| format!("?{idx}"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({placeholders})",
        quote_identifier(&table.table),
        col_names.join(", "),
    );
    for row in rows {
        let mut bindings = Vec::with_capacity(col_names.len());
        bindings.push(SqlValue::from(row.world.as_str()));
        bindings.push(SqlValue::from(row.id.as_str()));
        if is_root {
            bindings.push(SqlValue::from(row.concrete_type.as_str()));
        }
        bindings.push(SqlValue::from(row.scope.as_str()));
        if is_root {
            bindings.push(SqlValue::from(row.version));
        }
        for col in &direct_cols {
            let value = row
                .values
                .get(col.property.as_str())
                .cloned()
                .unwrap_or(RuntimeValue::Null);
            bindings.push(encode(&table.table, col, &value)?);
        }
        if table.has_overflow {
            let mut overflow = BTreeMap::new();
            for col in &overflow_cols {
                if let Some(value) = row.values.get(col.property.as_str())
                    && !matches!(value, RuntimeValue::Null)
                {
                    overflow.insert(col.property.as_str().to_owned(), value.clone());
                }
            }
            let encoded = canonical_json(&RuntimeValue::Object(overflow))?;
            bindings.push(SqlValue::from(encoded));
        }
        engine.execute(&sql, &bindings)?;
    }
    Ok(())
}

type DependentTables = (Vec<(usize, String)>, Vec<String>, Vec<String>);

fn dependent_tables(
    previous: &Model,
    candidate: &Model,
    root_name: &str,
) -> Result<DependentTables, CellError> {
    let mut subtree_types = BTreeSet::new();
    subtree_types.insert(root_name.to_owned());
    let mut descendants = Vec::new();
    let mut keys = Vec::new();
    for table in &previous.schema().object_tables {
        let ty = table.object_type.as_str();
        if ty != root_name
            && previous.is_a(ty, root_name)
            && candidate.schema().object_table(ty).is_some()
        {
            subtree_types.insert(ty.to_owned());
            descendants.push((previous.tables(ty)?.len(), table.table.clone()));
            let next = candidate.table(ty)?;
            let retained: BTreeSet<&str> = next
                .subtype_keys
                .iter()
                .map(|key| key.table.as_str())
                .collect();
            for key in &table.subtype_keys {
                if BTreeSet::contains(&retained, key.table.as_str()) {
                    keys.push(key.table.clone());
                }
            }
        }
    }
    let mut links = Vec::new();
    for link in &previous.schema().link_tables {
        if candidate
            .schema()
            .link_table(link.source.as_str(), link.link.as_str())
            .is_none()
        {
            continue;
        }
        if BTreeSet::contains(&subtree_types, link.source.as_str())
            || BTreeSet::contains(&subtree_types, link.target.as_str())
        {
            links.push(link.table.clone());
        }
    }
    descendants.sort_by_key(|(depth, _)| *depth);
    Ok((descendants, keys, links))
}

fn snapshot_dependents<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    root_name: &str,
) -> Result<(Vec<TableSnapshot>, Vec<TableSnapshot>), CellError> {
    let (desc_tables, key_tables, link_tables) = dependent_tables(previous, candidate, root_name)?;
    let mut budget = (0_i64, 0_i64);
    let mut descendants = Vec::with_capacity(desc_tables.len().saturating_add(key_tables.len()));
    for (_, table) in desc_tables {
        descendants.push(snapshot_table(engine, &table, &mut budget)?);
    }
    for table in key_tables {
        descendants.push(snapshot_table(engine, &table, &mut budget)?);
    }
    let mut links = Vec::with_capacity(link_tables.len());
    for table in link_tables {
        links.push(snapshot_table(engine, &table, &mut budget)?);
    }
    Ok((descendants, links))
}

fn check_dependent_snapshot_budget<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    root_name: &str,
) -> Result<(), CellError> {
    let (desc_tables, key_tables, link_tables) = dependent_tables(previous, candidate, root_name)?;
    let mut budget = (0_i64, 0_i64);
    for table in desc_tables
        .into_iter()
        .map(|(_, table)| table)
        .chain(key_tables)
        .chain(link_tables)
    {
        let _ = table_snapshot_columns(engine, &table, &mut budget)?;
    }
    Ok(())
}

fn table_snapshot_columns<E: SqlEngine>(
    engine: &E,
    table: &str,
    budget: &mut (i64, i64),
) -> Result<(Vec<String>, Vec<String>), CellError> {
    let columns: Vec<String> = engine
        .query("SELECT \"name\" FROM pragma_table_info(?1)", params![table])?
        .into_iter()
        .map(|row| SqlRow(row).get::<String>(0))
        .collect::<Result<_, _>>()?;
    if columns.is_empty() {
        return Ok((columns, Vec::new()));
    }
    let quoted = columns
        .iter()
        .map(|col| quote_identifier(col))
        .collect::<Vec<_>>();
    let (rows, bytes) = snapshot_size(engine, table, &quoted)?;
    budget.0 = budget.0.saturating_add(rows);
    budget.1 = budget.1.saturating_add(bytes);
    check_snapshot_size(table, budget.0, budget.1)?;
    Ok((columns, quoted))
}

fn snapshot_table<E: SqlEngine>(
    engine: &E,
    table: &str,
    budget: &mut (i64, i64),
) -> Result<TableSnapshot, CellError> {
    let (columns, quoted) = table_snapshot_columns(engine, table, budget)?;
    if columns.is_empty() {
        return Ok(TableSnapshot {
            table: table.to_owned(),
            columns,
            rows: Vec::new(),
        });
    }
    let quoted = quoted.join(", ");
    let rows = engine.query(
        &format!("SELECT {quoted} FROM {}", quote_identifier(table)),
        params![],
    )?;
    Ok(TableSnapshot {
        table: table.to_owned(),
        columns,
        rows,
    })
}

fn restore_snapshots<E: SqlEngine>(
    engine: &E,
    snapshots: &[TableSnapshot],
) -> Result<(), CellError> {
    for snap in snapshots {
        if snap.rows.is_empty() || snap.columns.is_empty() {
            continue;
        }
        let quoted = snap
            .columns
            .iter()
            .map(|col| quote_identifier(col))
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = (1..=snap.columns.len())
            .map(|idx| format!("?{idx}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "INSERT INTO {} ({quoted}) VALUES ({placeholders})",
            quote_identifier(&snap.table),
        );
        for row in &snap.rows {
            engine.execute(&sql, row)?;
        }
    }
    Ok(())
}
