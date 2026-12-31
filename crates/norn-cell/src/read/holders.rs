use std::collections::BTreeSet;

use norn_ir::{PropertyId, RuntimeObject};
use norn_projections::sqlite_ddl::{ID_COLUMN, WORLD_COLUMN, quote_identifier};

use super::HostReader;
use super::objects::ObjectRecord;
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::model::ColumnRef;
use crate::store::{CommitBatch, FactWriteRow, MAIN_WORLD};
use crate::system::{FACT_VALUES, VERSIONS};
use crate::write::Writer;

const PAGE: usize = 256;

pub fn day_in(millis: u64, timezone: &str) -> Result<String, CellError> {
    let date = i64::try_from(millis)
        .ok()
        .and_then(|millis| norn_kernel::naming_series_date_at(millis, timezone).ok())
        .ok_or(CellError::OutOfRange("the day in the declared time zone"))?;
    Ok(format!(
        "{:04}-{:02}-{:02}",
        date.year, date.month, date.day
    ))
}

fn looked_up(columns: &[ColumnRef<'_>], row: &SqlRow) -> Option<RuntimeObject> {
    let (values, joined) = row.0.get(1..)?.split_at_checked(columns.len())?;
    if joined.contains(&SqlValue::Null) {
        return None;
    }
    columns
        .iter()
        .zip(values)
        .map(|(held, value)| {
            let value = crate::codec::decode(&held.table.table, held.column, value).ok()?;
            Some((held.column.property.as_str().to_owned(), value))
        })
        .collect()
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub fn any_holding(
        &self,
        world: &str,
        object_type: &str,
        (property, text): (&str, &str),
        judged: &[&str],
        mut accepts: impl FnMut(&RuntimeObject) -> bool,
    ) -> Result<bool, CellError> {
        self.check_live()?;
        let held = self.model().column(object_type, property)?;
        let column = held
            .column
            .column
            .as_deref()
            .ok_or(CellError::OutOfRange("a lookup needs a physical column"))?;
        let table = &held.table.table;
        let columns = judged
            .iter()
            .map(|name| self.model().column(object_type, name))
            .collect::<Result<Vec<_>, _>>()?;
        let (world_column, id) = (quote_identifier(WORLD_COLUMN), quote_identifier(ID_COLUMN));
        let own = quote_identifier(table);
        let mut selected = vec![format!("{own}.{id}")];
        let mut joined = BTreeSet::new();
        for (of, column) in columns
            .iter()
            .filter_map(|held| Some((&held.table.table, held.column.column.as_deref()?)))
        {
            let from = quote_identifier(of);
            selected.push(format!("{from}.{}", quote_identifier(column)));
            if of != table {
                joined.insert(from);
            }
        }
        let complete = selected.len() > columns.len();
        selected.extend(joined.iter().map(|from| format!("{from}.{id}")));
        let joins = joined
            .iter()
            .map(|from| {
                format!(
                    " LEFT JOIN {from} ON {from}.{world_column}={own}.{world_column} AND {from}.{id}={own}.{id}"
                )
            })
            .collect::<Vec<_>>()
            .concat();
        let sql = format!(
            "SELECT {} FROM {own} INDEXED BY {}{joins} WHERE {own}.{world_column}=?1 AND {own}.{}=?2 ORDER BY {own}.{id}",
            selected.join(", "),
            quote_identifier(&format!("{table}/binding-property/{property}/asc")),
            quote_identifier(column),
        );
        self.conn.read_snapshot(|| {
            for row in self.conn.query(&sql, params![world, text])? {
                let row = SqlRow(row);
                if complete && looked_up(&columns, &row).is_some_and(|values| !accepts(&values)) {
                    continue;
                }
                let id: String = row.get(0)?;
                let Some(record) = self.authoritative_object(world, object_type, &id)? else {
                    continue;
                };
                let of_type = crate::review_subjects::model_is_a(
                    self.model().chain(&record.object_type)?,
                    &self.model().interface_aliases(&record.object_type),
                    object_type,
                );
                if of_type && accepts(&record.values) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    pub fn any_stored(
        &self,
        world: &str,
        object_type: &str,
        (property, text): (&str, &str),
    ) -> Result<bool, CellError> {
        self.check_live()?;
        let Some(held) = self
            .model()
            .columns(object_type)?
            .into_iter()
            .find(|held| held.column.property.as_str() == property)
        else {
            return Ok(false);
        };
        let column = held
            .column
            .column
            .as_deref()
            .ok_or(CellError::OutOfRange("a lookup needs a physical column"))?;
        let id = quote_identifier(ID_COLUMN);
        let sql = format!(
            "SELECT {id} FROM {} WHERE {}=?1 AND {}=?2 ORDER BY {id}",
            quote_identifier(&held.table.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(column),
        );
        self.conn.read_snapshot(|| {
            for row in self.conn.query(&sql, params![world, text])? {
                let id: String = SqlRow(row).get(0)?;
                let Some((stored_as, _scope, _version)) = self.root_row(world, object_type, &id)?
                else {
                    return Ok(true);
                };
                if !self.model().has_type(&stored_as)
                    || crate::review_subjects::model_is_a(
                        self.model().chain(&stored_as)?,
                        &self.model().interface_aliases(&stored_as),
                        object_type,
                    )
                {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    pub fn any_of_type(
        &self,
        world: &str,
        object_type: &str,
        mut accepts: impl FnMut(&ObjectRecord) -> bool,
    ) -> Result<bool, CellError> {
        let mut after = None;
        loop {
            let ids = self.type_ids_after(world, object_type, after.as_deref(), PAGE)?;
            for id in &ids {
                if self
                    .authoritative_object(world, object_type, id)?
                    .is_some_and(|record| accepts(&record))
                {
                    return Ok(true);
                }
            }
            if ids.len() < PAGE {
                return Ok(false);
            }
            after = ids.into_iter().next_back();
        }
    }

    pub fn has_had_members(&self) -> Result<bool, CellError> {
        self.model().membership().map_or(Ok(false), |root| {
            self.ever_held(MAIN_WORLD, root.object_type.as_str())
        })
    }

    pub(crate) fn keep_a_keeper(
        &self,
        batch: &CommitBatch,
        (installing, had_members): (bool, bool),
    ) -> Result<(), CellError> {
        let Some(root) = self
            .model()
            .membership()
            .filter(|_root| batch.world == MAIN_WORLD)
        else {
            return Ok(());
        };
        let object_type = root.object_type.as_str();
        let model = self.model();
        let touched = batch
            .writes
            .iter()
            .map(FactWriteRow::target)
            .chain(batch.facts.iter().map(Writer::<E>::fact_target))
            .any(|(changed, _key)| {
                model.is_a(changed, object_type) || model.is_a(object_type, changed)
            });
        if !(installing || touched) || !(had_members || self.ever_held(MAIN_WORLD, object_type)?) {
            return Ok(());
        }
        let today = day_in(batch.logical_time, &root.timezone)?;
        let keeps = |values: &RuntimeObject| root.keeps(values, &today);
        if installing {
            return if self.any_of_type(MAIN_WORLD, object_type, |record| keeps(&record.values))? {
                Ok(())
            } else {
                Err(CellError::LastKeeper)
            };
        }
        let judged: Vec<&str> = root.properties().map(PropertyId::as_str).collect();
        for value in &root.keepers.any_of {
            let held = (root.keepers.property.as_str(), value.as_str());
            if self.any_holding(MAIN_WORLD, object_type, held, &judged, keeps)? {
                return Ok(());
            }
        }
        Err(CellError::LastKeeper)
    }

    pub fn ever_held(&self, world: &str, object_type: &str) -> Result<bool, CellError> {
        self.check_live()?;
        let model = self.model();
        let root = crate::history_selection::storage_root(object_type, model.chain(object_type)?)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
        let others: Vec<&str> = model
            .object_types()
            .map(|def| def.name.as_str())
            .filter(|name| model.is_a(name, root) && !model.is_a(name, object_type))
            .collect();
        Ok(self
            .conn
            .query_optional(
                &format!(
                    "SELECT 1 WHERE EXISTS (SELECT 1 FROM {} WHERE {}=?1) OR EXISTS (SELECT 1 FROM \"{VERSIONS}\" AS held WHERE held.\"world\"=?1 AND held.\"root_type\"=?2 AND (SELECT count(*) FROM \"{FACT_VALUES}\" AS kept WHERE kept.\"world\"=held.\"world\" AND kept.\"root_type\"=held.\"root_type\" AND kept.\"id\"=held.\"id\" AND kept.\"version\">=1 AND kept.\"version\"<=held.\"version\" AND kept.\"object_type\" IN (SELECT value FROM json_each(?3))) < held.\"version\")",
                    quote_identifier(&model.table(object_type)?.table),
                    quote_identifier(WORLD_COLUMN),
                ),
                params![world, root, serde_json::to_string(&others)?],
                |row| row.get::<i64>(0),
            )?
            .is_some())
    }
}
