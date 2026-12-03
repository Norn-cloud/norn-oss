//! Physical key tuples come from the stored rows of the declaring lineage.

use norn_ir::PropertyId;
use norn_projections::sqlite_ddl::{ID_COLUMN, SCOPE_COLUMN, WORLD_COLUMN, quote_identifier};
use norn_projections::{ObjectTable, PropertyColumn, SubtypeKeyTable};

use crate::engine::{SqlEngine, params};
use crate::{CellError, Model};

pub(crate) struct KeyRows<'a> {
    pub(super) owner: &'a ObjectTable,
    tables: Vec<&'a ObjectTable>,
    pub(crate) from: String,
}

impl<'a> KeyRows<'a> {
    pub(crate) fn new(
        model: &'a Model,
        owner: &'a ObjectTable,
        inherited: bool,
    ) -> Result<Self, CellError> {
        let tables = if inherited {
            model.tables(owner.object_type.as_str())?
        } else {
            vec![owner]
        };
        let mut from = vec![quote_identifier(&owner.table)];
        for table in tables.iter().filter(|table| table.table != owner.table) {
            // The owner drives the scan. Even with many unrelated ancestor
            // rows, each match is one primary-key lookup.
            from.push(format!(
                " CROSS JOIN {} ON {} = {} AND {} = {}",
                quote_identifier(&table.table),
                qualified(owner, WORLD_COLUMN),
                qualified(table, WORLD_COLUMN),
                qualified(owner, ID_COLUMN),
                qualified(table, ID_COLUMN),
            ));
        }
        Ok(Self {
            owner,
            tables,
            from: from.concat(),
        })
    }

    pub(crate) fn system(&self, column: &str) -> String {
        qualified(self.owner, column)
    }

    pub(crate) fn ancestor_joins(&self, owner_ref: &str) -> String {
        let mut joins = Vec::new();
        for table in self
            .tables
            .iter()
            .filter(|table| table.table != self.owner.table)
        {
            joins.push(format!(
                " CROSS JOIN {} ON {}.{} = {} AND {}.{} = {}",
                quote_identifier(&table.table),
                owner_ref,
                quote_identifier(WORLD_COLUMN),
                qualified(table, WORLD_COLUMN),
                owner_ref,
                quote_identifier(ID_COLUMN),
                qualified(table, ID_COLUMN),
            ));
        }
        joins.concat()
    }

    pub(crate) fn property_from(
        &self,
        id: &PropertyId,
        owner_ref: &str,
    ) -> Option<(&'a PropertyColumn, String)> {
        self.tables.iter().find_map(|&table| {
            let column = table.columns.iter().find(|column| column.property == *id)?;
            let physical = column.column.as_deref()?;
            let expr = if table.table == self.owner.table {
                format!("{owner_ref}.{}", quote_identifier(physical))
            } else {
                qualified(table, physical)
            };
            Some((column, expr))
        })
    }

    pub(crate) fn property(&self, id: &PropertyId) -> Option<(&'a PropertyColumn, String)> {
        self.property_from(id, &quote_identifier(&self.owner.table))
    }

    pub(crate) fn physical_key(&self, key: &SubtypeKeyTable) -> Result<String, CellError> {
        let mut columns = [WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN]
            .into_iter()
            .map(|column| self.system(column))
            .collect::<Vec<_>>();
        for column in &key.columns {
            let (_, expression) = self.property(&column.property).ok_or_else(missing_column)?;
            columns.push(expression);
        }
        Ok(format!("SELECT {} FROM {}", columns.join(", "), self.from))
    }
}

fn qualified(table: &ObjectTable, column: &str) -> String {
    format!(
        "{}.{}",
        quote_identifier(&table.table),
        quote_identifier(column)
    )
}

pub(super) fn missing_column() -> CellError {
    CellError::Encoding("identity component has no physical column".into())
}

fn key_columns(key: &SubtypeKeyTable) -> impl Iterator<Item = &str> {
    key.columns
        .iter()
        .filter_map(|column| column.column.as_deref())
}

pub(crate) fn insert_prefix(key: &SubtypeKeyTable) -> String {
    let columns = [WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN]
        .into_iter()
        .chain(key_columns(key))
        .map(quote_identifier)
        .collect::<Vec<_>>();
    format!(
        "INSERT INTO {} ({})",
        quote_identifier(&key.table),
        columns.join(", ")
    )
}

pub(crate) fn sync<E: SqlEngine>(
    engine: &E,
    model: &Model,
    tables: &[&ObjectTable],
    world: &str,
    id: &str,
) -> Result<(), CellError> {
    for &owner in tables {
        if owner.subtype_keys.is_empty() {
            continue;
        }
        let rows = KeyRows::new(model, owner, true)?;
        for key in &owner.subtype_keys {
            let select = rows.physical_key(key)?;
            let assignments = std::iter::once(SCOPE_COLUMN)
                .chain(key_columns(key))
                .map(|name| {
                    let name = quote_identifier(name);
                    format!("{name} = excluded.{name}")
                })
                .collect::<Vec<_>>();
            // A conflict on the business-key index must abort the write.
            // Only the same object's existing key row may be overwritten.
            engine.execute(
                &format!(
                    "{} {select} WHERE {} = ?1 AND {} = ?2 ON CONFLICT ({}, {}) DO UPDATE SET {}",
                    insert_prefix(key),
                    rows.system(WORLD_COLUMN),
                    rows.system(ID_COLUMN),
                    quote_identifier(WORLD_COLUMN),
                    quote_identifier(ID_COLUMN),
                    assignments.join(", "),
                ),
                params![world, id],
            )?;
        }
    }
    Ok(())
}
