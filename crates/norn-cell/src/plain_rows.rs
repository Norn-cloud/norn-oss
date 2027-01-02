use std::num::NonZeroUsize;

use norn_ir::PropertyKind;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SCOPE_COLUMN, TYPE_COLUMN, WORLD_COLUMN, quote_identifier,
};

use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue};
use crate::error::CellError;
use crate::flow_run::GridKey;
use crate::read::{HostReader, ObjectRecord};
use crate::system::{MARKING_CURRENT, MARKING_SUBJECT};

pub struct PlainColumn {
    table: String,
    column: String,
    property: String,
}

pub struct PlainRows<'a> {
    pub object_type: &'a str,
    pub scope: &'a str,
    pub column: &'a PlainColumn,
}

pub struct OrderedRows {
    pub records: Vec<ObjectRecord>,
    pub present: usize,
}

pub struct EqualRows {
    pub records: Vec<ObjectRecord>,
    pub next: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Order<'a> {
    pub descending: bool,
    pub declared: Option<&'a [String]>,
}

fn whole(count: usize) -> SqlValue {
    SqlValue::from(
        i64::try_from(count)
            .unwrap_or(MAX_SAFE_INTEGER)
            .min(MAX_SAFE_INTEGER),
    )
}

fn marked() -> String {
    format!(
        r#"SELECT ms."id" FROM "{MARKING_CURRENT}" AS m JOIN "{MARKING_SUBJECT}" AS ms ON ms."subject" = m."subject" WHERE m."world" = ?1 AND m."object_type" IN (SELECT value FROM json_each(?2)) AND m."property" = ?4 AND m."markings" != '[]'"#
    )
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[must_use]
    pub fn plain_column(&self, object_type: &str, property: &str) -> Option<PlainColumn> {
        let found = self.model().column(object_type, property).ok()?;
        let kind = found.column.kind;
        if !found.table.is_root()
            || !matches!(
                kind,
                PropertyKind::Text
                    | PropertyKind::Enum
                    | PropertyKind::Integer
                    | PropertyKind::Boolean
            )
        {
            return None;
        }
        Some(PlainColumn {
            table: found.table.table.clone(),
            column: found.column.column.clone()?,
            property: property.to_owned(),
        })
    }

    pub fn plain_rows_within(&self, column: &PlainColumn, most: usize) -> Result<bool, CellError> {
        let highest = self.conn.query_optional(
            &format!(
                "SELECT COALESCE(max(rowid), 0) FROM {}",
                quote_identifier(&column.table)
            ),
            &[],
            |row| row.get::<i64>(0),
        )?;
        Ok(highest
            .and_then(|highest| usize::try_from(highest).ok())
            .is_some_and(|highest| highest <= most))
    }

    fn plain_scope(
        &self,
        world: &str,
        rows: &PlainRows<'_>,
    ) -> Result<(String, Vec<SqlValue>), CellError> {
        let names = self
            .model()
            .object_types()
            .map(|definition| definition.name.as_str())
            .filter(|name| self.model().is_a(name, rows.object_type))
            .collect::<Vec<_>>();
        let within = format!(
            "{} {} (SELECT value FROM json_each(?2)) AND {} = ?3",
            quote_identifier(TYPE_COLUMN),
            if names.len() == 1 { "=" } else { "IN" },
            quote_identifier(SCOPE_COLUMN),
        );
        let args = vec![
            SqlValue::from(world),
            SqlValue::from(serde_json::to_string(&names)?),
            SqlValue::from(rows.scope),
            SqlValue::from(rows.column.property.as_str()),
        ];
        Ok((within, args))
    }

    fn named_records(
        &self,
        world: &str,
        object_type: &str,
        ids: &[String],
    ) -> Result<Vec<ObjectRecord>, CellError> {
        self.governed_objects(
            world,
            object_type,
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }

    fn plain_ids(&self, sql: &str, args: &[SqlValue]) -> Result<Vec<String>, CellError> {
        self.conn
            .query(sql, args)?
            .into_iter()
            .map(|row| SqlRow(row).get(0))
            .collect()
    }

    pub fn plain_equal(
        &self,
        world: &str,
        rows: &PlainRows<'_>,
        (value, after): (&GridKey, Option<&str>),
        (window, most): (NonZeroUsize, NonZeroUsize),
    ) -> Result<EqualRows, CellError> {
        let id = quote_identifier(ID_COLUMN);
        let table = quote_identifier(&rows.column.table);
        let in_world = format!("{} = ?1", quote_identifier(WORLD_COLUMN));
        let after = after.unwrap_or_default();
        let border = self
            .plain_ids(
                &format!(
                    "SELECT {id} FROM {table} WHERE {in_world} AND {id} > ?2 ORDER BY {id} LIMIT 1 OFFSET ?3"
                ),
                &[world.into(), after.into(), whole(window.get().saturating_sub(1))],
            )?
            .pop();
        let (within, mut args) = self.plain_scope(world, rows)?;
        let equal = value.bind(&mut args);
        args.extend([SqlValue::from(after), whole(most.get())]);
        let (from, most_at) = (args.len().saturating_sub(1), args.len());
        let until = border.as_deref().map_or_else(String::new, |border| {
            args.push(SqlValue::from(border));
            format!(" AND {id} <= ?{}", args.len())
        });
        let ids = self.plain_ids(
            &format!(
                "SELECT {id} FROM {table} WHERE {in_world} AND {within} AND {id} > ?{from}{until} AND {} = {equal} AND {id} NOT IN ({}) ORDER BY {id} LIMIT ?{most_at}",
                quote_identifier(&rows.column.column),
                marked(),
            ),
            &args,
        )?;
        let next = if ids.len() == most.get() {
            ids.last().cloned()
        } else {
            border
        };
        Ok(EqualRows {
            records: self.named_records(world, rows.object_type, &ids)?,
            next,
        })
    }

    pub fn plain_ordered(
        &self,
        world: &str,
        rows: &PlainRows<'_>,
        (order, after): (Order<'_>, Option<(Option<&GridKey>, &str)>),
        most: usize,
    ) -> Result<OrderedRows, CellError> {
        let (within, mut args) = self.plain_scope(world, rows)?;
        let id = quote_identifier(ID_COLUMN);
        let column = quote_identifier(&rows.column.column);
        let declared = order.declared.map(serde_json::to_string).transpose()?;
        args.push(declared.map_or(SqlValue::Null, SqlValue::from));
        let (undeclared, stated) = if order.declared.is_some() {
            let values = "(SELECT value FROM json_each(?5))";
            (
                format!(" OR {column} NOT IN {values}"),
                format!(" AND {column} IN {values}"),
            )
        } else {
            (String::new(), String::new())
        };
        let absent = format!("({column} IS NULL{undeclared} OR {id} IN ({}))", marked());
        let present = format!(
            "{column} IS NOT NULL{stated} AND {id} NOT IN ({})",
            marked()
        );
        let from = format!(
            "SELECT {id} FROM {} NOT INDEXED WHERE {} = ?1 AND {within}",
            quote_identifier(&rows.column.table),
            quote_identifier(WORLD_COLUMN),
        );
        let (direction, beyond) = if order.descending {
            ("DESC", "<")
        } else {
            ("ASC", ">")
        };
        let mut ids = Vec::new();
        if !matches!(after, Some((None, _))) {
            let mut args = args.clone();
            let seek = after
                .and_then(|(value, after)| value.map(|value| (value, after)))
                .map_or_else(String::new, |(value, after)| {
                    args.push(SqlValue::from(after));
                    let after = args.len();
                    let value = value.bind(&mut args);
                    format!(
                        " AND {column} {beyond}= {value} AND ({column} {beyond} {value} OR {id} > ?{after})"
                    )
                });
            args.push(whole(most));
            ids = self.plain_ids(
                &format!(
                    "{from} AND {present}{seek} ORDER BY {column} {direction}, {id} LIMIT ?{}",
                    args.len()
                ),
                &args,
            )?;
        }
        let present = ids.len();
        if present < most {
            let after = match after {
                Some((None, after)) => after,
                Some((Some(_), _)) | None => "",
            };
            args.extend([SqlValue::from(after), whole(most.saturating_sub(present))]);
            ids.extend(self.plain_ids(
                &format!("{from} AND {absent} AND {id} > ?6 ORDER BY {id} LIMIT ?7"),
                &args,
            )?);
        }
        let records = self.named_records(world, rows.object_type, &ids)?;
        if records.len() != ids.len() {
            return Err(CellError::OutOfRange("ordered plain rows"));
        }
        Ok(OrderedRows { records, present })
    }
}
