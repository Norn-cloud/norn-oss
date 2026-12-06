//! Additive column planning and materialization for live rows.

use std::collections::BTreeMap;

use norn_checker::EffectiveCatalog;
use norn_ir::RuntimeValue;
use norn_projections::PropertyColumn;
use norn_projections::sqlite_ddl::{ID_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, quote_identifier};

use crate::codec::encode;
use crate::engine::{SqlEngine, SqlValue, params};
use crate::error::CellError;
use crate::model::Model;

use super::{
    ColumnDefaults, DefaultContext, MigrationMode, ObjectHierarchy, fill_overflow_defaults,
    migration_rowid_alias, refused, table_has_rows,
};

pub(super) fn reconcile_object_columns<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    effective_catalog: &EffectiveCatalog,
    mode: MigrationMode,
) -> Result<(), CellError> {
    for old in &previous.schema().object_tables {
        if super::reparent::is_reparented_root(previous, candidate, old.object_type.as_str()) {
            continue;
        }
        let Some(new) = candidate.schema().object_table(old.object_type.as_str()) else {
            continue;
        };
        let context = DefaultContext {
            model: candidate,
            catalog: effective_catalog,
            owner: old.object_type.as_str(),
            link: None,
            hierarchy: Some(ObjectHierarchy::new(candidate, new)?),
        };
        reconcile_columns(
            engine,
            &old.table,
            &context,
            &old.columns,
            &new.columns,
            OverflowTransition {
                previous: OverflowPresence::from_flag(old.has_overflow),
                candidate: OverflowPresence::from_flag(new.has_overflow),
            },
            mode,
        )?;
    }
    Ok(())
}

pub(super) fn reconcile_link_columns<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    effective_catalog: &EffectiveCatalog,
    mode: MigrationMode,
) -> Result<(), CellError> {
    for old in &previous.schema().link_tables {
        let Some(new) = candidate
            .schema()
            .link_table(old.source.as_str(), old.link.as_str())
        else {
            continue;
        };
        let context = DefaultContext {
            model: candidate,
            catalog: effective_catalog,
            owner: &format!("{}.{}", old.source.as_str(), old.link.as_str()),
            link: Some((new.source.as_str(), new.link.as_str())),
            hierarchy: None,
        };
        reconcile_columns(
            engine,
            &old.table,
            &context,
            &old.columns,
            &new.columns,
            OverflowTransition {
                previous: OverflowPresence::from_flag(old.has_overflow),
                candidate: OverflowPresence::from_flag(new.has_overflow),
            },
            mode,
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum OverflowPresence {
    Absent,
    Present,
}

impl OverflowPresence {
    const fn from_flag(present: bool) -> Self {
        if present { Self::Present } else { Self::Absent }
    }
}

#[derive(Clone, Copy)]
struct OverflowTransition {
    previous: OverflowPresence,
    candidate: OverflowPresence,
}

#[allow(
    clippy::too_many_arguments,
    reason = "the column migration operates on one projected table delta"
)]
fn reconcile_columns<E: SqlEngine>(
    engine: &E,
    table_name: &str,
    context: &DefaultContext<'_>,
    previous: &[PropertyColumn],
    candidate_columns: &[PropertyColumn],
    overflow: OverflowTransition,
    mode: MigrationMode,
) -> Result<(), CellError> {
    let owner = context.owner;
    let old_by_name: BTreeMap<&str, &PropertyColumn> = previous
        .iter()
        .map(|column| (column.property.as_str(), column))
        .collect();
    let new_by_name: BTreeMap<&str, &PropertyColumn> = candidate_columns
        .iter()
        .map(|column| (column.property.as_str(), column))
        .collect();
    for old in previous {
        match new_by_name.get(old.property.as_str()) {
            None => {
                if mode == MigrationMode::Apply
                    && let Some(column) = &old.column
                {
                    engine.execute_batch(&format!(
                        "ALTER TABLE {} DROP COLUMN {}",
                        quote_identifier(table_name),
                        quote_identifier(column)
                    ))?;
                }
            }
            Some(new) if old.encoding != new.encoding || old.nullable != new.nullable => {
                return Err(refused(format!(
                    "changing the stored representation of `{owner}.{}` is not additive",
                    old.property.as_str()
                )));
            }
            Some(_) => {}
        }
    }
    let added_overflow: Vec<&PropertyColumn> = candidate_columns
        .iter()
        .filter(|column| !old_by_name.contains_key(column.property.as_str()))
        .filter(|column| column.column.is_none())
        .collect();
    for column in &added_overflow {
        if matches!(overflow.candidate, OverflowPresence::Absent) {
            return Err(refused(format!(
                "property `{}` cannot be migrated through a missing overflow column",
                column.property.as_str()
            )));
        }
    }
    for column in candidate_columns {
        if !old_by_name.contains_key(column.property.as_str()) && column.column.is_some() {
            add_column(engine, table_name, context, column, mode)?;
        }
    }
    if !added_overflow.is_empty() {
        let rowid_alias = migration_rowid_alias(table_name, previous, candidate_columns)?;
        let keys = if context.link.is_some() {
            vec![SOURCE_COLUMN, TARGET_COLUMN]
        } else {
            vec![ID_COLUMN]
        };
        fill_overflow_defaults(
            engine,
            table_name,
            rowid_alias,
            &keys,
            &added_overflow,
            context,
            matches!(overflow.previous, OverflowPresence::Present) || mode == MigrationMode::Apply,
            mode,
        )?;
    }
    Ok(())
}

fn add_column<E: SqlEngine>(
    engine: &E,
    table_name: &str,
    context: &DefaultContext<'_>,
    column: &PropertyColumn,
    mode: MigrationMode,
) -> Result<(), CellError> {
    let owner = context.owner;
    let property = column.property.as_str();
    let name = quote_identifier(
        column
            .column
            .as_deref()
            .ok_or_else(|| refused("overflow property is not a SQL column"))?,
    );
    let table = quote_identifier(table_name);
    let defaults = context.for_column(column)?;
    let default = match &defaults {
        ColumnDefaults::Uniform(value) => {
            if !column.nullable && value.is_none() && table_has_rows(engine, table_name)? {
                return Err(refused(format!(
                    "new required property `{owner}.{property}` has live rows and no declared default"
                )));
            }
            value.as_ref()
        }
        ColumnDefaults::ByType(hierarchy, by_type) if !column.nullable => {
            let concrete_type = hierarchy.concrete_type_sql(&table);
            let missing_sql = format!("SELECT 1 FROM {table} WHERE {concrete_type} = ?1 LIMIT 1");
            for (concrete, value) in by_type {
                if value.is_none()
                    && engine
                        .query_optional(&missing_sql, params![*concrete], |row| row.get::<i64>(0))?
                        .is_some()
                {
                    return Err(refused(format!(
                        "new required property `{concrete}.{property}` has live rows and no declared default"
                    )));
                }
            }
            by_type.iter().find_map(|(_, value)| value.as_ref())
        }
        ColumnDefaults::ByType(..) => None,
    };
    if !column.nullable && default.is_none() {
        return Err(refused(format!(
            "new required property `{owner}.{property}` needs a declared default for ALTER TABLE"
        )));
    }
    let default_sql = default
        .map(sql_literal)
        .transpose()?
        .map_or_default(|value| format!(" DEFAULT {value}"));
    let not_null = if column.nullable { "" } else { " NOT NULL" };
    let sql = format!(
        "ALTER TABLE {table} ADD COLUMN {name} {}{not_null}{default_sql}",
        column.encoding.sql_type()
    );
    if sql.len() > norn_projections::sqlite_ddl::MAX_STATEMENT_BYTES {
        return Err(refused(
            "projected column migration exceeds the SQLite statement limit",
        ));
    }
    if mode == MigrationMode::Apply {
        engine.execute_batch(&sql)?;
        if let ColumnDefaults::ByType(hierarchy, by_type) = &defaults {
            let concrete_type = hierarchy.concrete_type_sql(&table);
            let update = format!("UPDATE {table} SET {name} = ?1 WHERE {concrete_type} = ?2");
            for (concrete, value) in by_type {
                if value.as_ref() != default && (column.nullable || value.is_some()) {
                    engine.execute(
                        &update,
                        &[
                            value.clone().unwrap_or(SqlValue::Null),
                            SqlValue::from(*concrete),
                        ],
                    )?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn declared_default(
    model: &Model,
    effective_catalog: &EffectiveCatalog,
    owner: &str,
    link: Option<(&str, &str)>,
    column: &PropertyColumn,
) -> Result<Option<SqlValue>, CellError> {
    let effective_property = if let Some((source, link_id)) = link {
        effective_catalog
            .links_for_object_type(source)
            .and_then(|links| {
                links
                    .iter()
                    .find(|effective| effective.id.as_str() == link_id)
            })
            .and_then(|effective| {
                effective
                    .properties
                    .iter()
                    .find(|property| property.id == column.property)
            })
    } else {
        match effective_catalog.object_type_named(owner) {
            Some(Ok(object_type)) => object_type.property(column.property.as_str()),
            Some(Err(finding)) => {
                return Err(refused(format!(
                    "candidate property `{owner}.{}` is unavailable: {}",
                    column.property.as_str(),
                    finding.message
                )));
            }
            None => None,
        }
    };
    let declared = if let Some(property) = effective_property {
        property.default()
    } else if let Some((source, link_id)) = link {
        model
            .link(source, link_id)?
            .0
            .properties
            .iter()
            .find(|property| property.id == column.property)
            .and_then(|property| property.default.as_ref())
    } else {
        model
            .declaration(owner, column.property.as_str())?
            .and_then(|property| property.default.as_ref())
    };
    let Some(default) = declared else {
        return Ok(None);
    };
    let mut value = if let Some(property) = effective_property {
        property.runtime_default_literal(&default.0)?
    } else if column.kind == norn_ir::PropertyKind::Record {
        return Err(refused(
            "record defaults require an effective typed contract",
        ));
    } else {
        RuntimeValue::from_ir(&default.0)?
    };
    if let Some(property) = effective_property {
        value = property.canonical_runtime_value(&value);
    }
    encode(owner, column, &value).map(Some)
}

pub(super) fn sql_literal(value: &SqlValue) -> Result<String, CellError> {
    match value {
        SqlValue::Null => Ok("NULL".to_owned()),
        SqlValue::Integer(value) => Ok(value.to_string()),
        SqlValue::Text(value) => Ok(format!("'{}'", value.replace('\'', "''"))),
        SqlValue::Real(_) | SqlValue::Blob(_) => Err(refused(
            "projected property default has an unsupported SQLite storage class",
        )),
    }
}
