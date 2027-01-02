use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::ops::Bound;

use norn_ir::PropertyKind;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SCOPE_COLUMN, TYPE_COLUMN, WORLD_COLUMN, quote_identifier,
};

use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue};
use crate::error::CellError;
use crate::flow_run::GridKey;
use crate::read::{HostReader, ObjectRecord, batch_binding};
use crate::system::{
    MARKING_CURRENT, MARKING_CURRENT_NONEMPTY, MARKING_OCCURRENCE, MARKING_SUBJECT,
};

pub struct PlainColumn {
    object_type: String,
    table: String,
    column: String,
    types: String,
    one_type: bool,
    scope: String,
    places: String,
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

fn bound_at(args: &mut Vec<SqlValue>, value: impl Into<SqlValue>) -> usize {
    args.push(value.into());
    args.len()
}

fn id_range(args: &mut Vec<SqlValue>, id: &str, ends: (Option<&str>, Option<&str>)) -> String {
    let (after, until) = ends;
    [(after, ">"), (until, "<=")]
        .into_iter()
        .filter_map(|(end, side)| Some((end?, side)))
        .map(|(end, side)| format!(" AND {id} {side} ?{}", bound_at(args, end)))
        .collect::<Vec<_>>()
        .concat()
}

impl PlainColumn {
    const fn one_of_types(&self) -> &'static str {
        if self.one_type { "=" } else { "IN" }
    }

    fn rows(&self, world: &str) -> (String, Vec<SqlValue>) {
        (
            format!(
                "{} = ?1 AND {} {} (SELECT value FROM json_each(?2)) AND {} = ?3",
                quote_identifier(WORLD_COLUMN),
                quote_identifier(TYPE_COLUMN),
                self.one_of_types(),
                quote_identifier(SCOPE_COLUMN),
            ),
            vec![
                world.into(),
                self.types.as_str().into(),
                self.scope.as_str().into(),
            ],
        )
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub fn plain_column(
        &self,
        object_type: &str,
        property: &str,
        scope: &str,
    ) -> Result<Option<PlainColumn>, CellError> {
        let model = self.model();
        let Ok(found) = model.column(object_type, property) else {
            return Ok(None);
        };
        let Some(column) = found.column.column.clone().filter(|_| {
            found.table.is_root()
                && matches!(
                    found.column.kind,
                    PropertyKind::Text
                        | PropertyKind::Enum
                        | PropertyKind::Integer
                        | PropertyKind::Boolean
                )
        }) else {
            return Ok(None);
        };
        let types = model
            .object_types()
            .map(|definition| definition.name.as_str())
            .filter(|name| model.is_a(name, object_type))
            .collect::<Vec<_>>();
        let mut places = BTreeSet::from([property.to_owned()]);
        for name in &types {
            places.extend(model.identity_properties(name)?);
        }
        let named = places.iter().map(String::as_str).collect();
        let mut marked = model.marks_any_property(object_type, &named)?;
        for name in &types {
            marked |= name.starts_with("norn.") || !model.object_markings(name)?.is_empty();
        }
        if marked || !self.quarantined_object_types(object_type)?.is_empty() {
            return Ok(None);
        }
        places.insert(MARKING_OCCURRENCE.to_owned());
        Ok(Some(PlainColumn {
            object_type: object_type.to_owned(),
            table: quote_identifier(&found.table.table),
            column: quote_identifier(&column),
            types: batch_binding(&types)?,
            one_type: types.len() == 1,
            scope: scope.to_owned(),
            places: batch_binding(&places)?,
        }))
    }

    pub fn plain_rows_within(&self, column: &PlainColumn, most: usize) -> Result<bool, CellError> {
        let spread = self
            .plain_read(
                column,
                &format!(
                    "SELECT COALESCE((SELECT max(rowid) FROM {0}) - (SELECT min(rowid) FROM {0}) + 1, 0)",
                    column.table
                ),
                &[],
            )?
            .pop()
            .map(|row| SqlRow(row).get::<i64>(0))
            .transpose()?;
        Ok(spread
            .and_then(|spread| usize::try_from(spread).ok())
            .is_some_and(|spread| spread <= most))
    }

    pub fn marked_ids(
        &self,
        world: &str,
        column: &PlainColumn,
        most: usize,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        let ids = self.plain_ids(
            column,
            &format!(
                r#"SELECT DISTINCT ms."id" FROM "{MARKING_CURRENT}" AS m INDEXED BY "{MARKING_CURRENT_NONEMPTY}"
                CROSS JOIN "{MARKING_SUBJECT}" AS ms ON ms."subject" = m."subject"
                WHERE m."world" = ?1 AND m."object_type" IN (SELECT value FROM json_each(?2))
                AND m."property" IN (SELECT value FROM json_each(?3)) AND m."markings" != '[]' LIMIT ?4"#
            ),
            &[
                world.into(),
                column.types.as_str().into(),
                column.places.as_str().into(),
                whole(most.saturating_add(1)),
            ],
        )?;
        Ok((ids.len() <= most).then(|| ids.into_iter().collect()))
    }

    fn marked_between(
        &self,
        world: &str,
        column: &PlainColumn,
        ends: (Option<&str>, Option<&str>),
        most: usize,
    ) -> Result<BTreeSet<String>, CellError> {
        let mut args = vec![
            world.into(),
            column.types.as_str().into(),
            column.places.as_str().into(),
        ];
        let between = id_range(&mut args, r#"ms."id""#, ends);
        let most = bound_at(&mut args, whole(most));
        let ids = self.plain_ids(
            column,
            &format!(
                r#"SELECT DISTINCT ms."id" FROM "{MARKING_SUBJECT}" AS ms
                WHERE ms."world" = ?1 AND ms."object_type" {} (SELECT value FROM json_each(?2)){between}
                AND EXISTS (SELECT 1 FROM "{MARKING_CURRENT}" AS m WHERE m."world" = ms."world"
                    AND m."object_type" = ms."object_type" AND m."subject" = ms."subject"
                    AND m."property" IN (SELECT value FROM json_each(?3)) AND m."markings" != '[]')
                ORDER BY ms."id" LIMIT ?{most}"#,
                column.one_of_types(),
            ),
            &args,
        )?;
        Ok(ids.into_iter().collect())
    }

    fn plain_read(
        &self,
        column: &PlainColumn,
        sql: &str,
        args: &[SqlValue],
    ) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let model = self.model();
        let root = crate::history_selection::storage_root(
            &column.object_type,
            model.chain(&column.object_type)?,
        );
        let table = root.map(|root| model.table(root)).transpose()?;
        if table.is_none_or(|table| quote_identifier(&table.table) != column.table) {
            return Err(CellError::UnknownObjectType(column.object_type.clone()));
        }
        self.conn.query(sql, args)
    }

    fn plain_ids(
        &self,
        column: &PlainColumn,
        sql: &str,
        args: &[SqlValue],
    ) -> Result<Vec<String>, CellError> {
        self.plain_read(column, sql, args)?
            .into_iter()
            .map(|row| SqlRow(row).get(0))
            .collect()
    }

    fn plain_records(
        &self,
        world: &str,
        column: &PlainColumn,
        ids: &[String],
    ) -> Result<Vec<ObjectRecord>, CellError> {
        self.governed_objects(
            world,
            &column.object_type,
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }

    pub fn plain_equal(
        &self,
        world: &str,
        (column, marked): (&PlainColumn, Option<&BTreeSet<String>>),
        (value, after): (&GridKey, Option<&str>),
        (window, most): (NonZeroUsize, NonZeroUsize),
    ) -> Result<EqualRows, CellError> {
        let id = quote_identifier(ID_COLUMN);
        let PlainColumn {
            table,
            column: compared,
            ..
        } = column;
        let mut args = vec![world.into()];
        let beyond = id_range(&mut args, &id, (after, None));
        let skipped = bound_at(&mut args, whole(window.get().saturating_sub(1)));
        let border = self
            .plain_ids(
                column,
                &format!(
                    "SELECT {id} FROM {table} WHERE {} = ?1{beyond} ORDER BY {id} LIMIT 1 OFFSET ?{skipped}",
                    quote_identifier(WORLD_COLUMN),
                ),
                &args,
            )?
            .pop();
        let aside = match marked {
            Some(marked) => marked
                .range::<str, _>((
                    after.map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                ))
                .take_while(|id| border.as_ref().is_none_or(|border| *id <= border))
                .take(most.get())
                .cloned()
                .collect(),
            None => self.marked_between(world, column, (after, border.as_deref()), most.get())?,
        };
        let until = aside
            .last()
            .filter(|_| aside.len() == most.get())
            .cloned()
            .or(border);
        let (within, mut args) = column.rows(world);
        let equal = value.bind(&mut args);
        let between = id_range(&mut args, &id, (after, until.as_deref()));
        let set_aside = bound_at(&mut args, batch_binding(&aside)?);
        let limit = bound_at(&mut args, whole(most.get()));
        let mut ids = self.plain_ids(
            column,
            &format!(
                "SELECT {id} FROM {table} WHERE {within}{between} AND CASE WHEN {id} NOT IN (SELECT value FROM json_each(?{set_aside})) THEN {compared} = {equal} END ORDER BY {id} LIMIT ?{limit}"
            ),
            &args,
        )?;
        let next = ids
            .last()
            .filter(|_| ids.len() == most.get())
            .cloned()
            .or(until);
        ids.extend(
            aside
                .into_iter()
                .filter(|id| next.as_ref().is_none_or(|next| id <= next)),
        );
        ids.sort_unstable();
        Ok(EqualRows {
            records: self.plain_records(world, column, &ids)?,
            next,
        })
    }

    pub fn plain_ordered(
        &self,
        world: &str,
        (column, marked): (&PlainColumn, &BTreeSet<String>),
        (order, after): (Order<'_>, Option<(Option<&GridKey>, &str)>),
        most: usize,
    ) -> Result<Option<OrderedRows>, CellError> {
        let id = quote_identifier(ID_COLUMN);
        let PlainColumn {
            table,
            column: compared,
            ..
        } = column;
        let (within, mut args) = column.rows(world);
        let set_aside = bound_at(&mut args, batch_binding(marked)?);
        let (present, absent) = match order.declared {
            Some(declared) => {
                let declared = bound_at(&mut args, batch_binding(&declared)?);
                let values = format!("(SELECT value FROM json_each(?{declared}))");
                (
                    format!("{compared} IN {values}"),
                    format!("({compared} IS NULL OR {compared} NOT IN {values})"),
                )
            }
            None => (
                format!("{compared} IS NOT NULL"),
                format!("{compared} IS NULL"),
            ),
        };
        let from = format!(
            "SELECT {id} FROM {table} NOT INDEXED WHERE {within} AND {id} NOT IN (SELECT value FROM json_each(?{set_aside}))"
        );
        let (direction, beyond) = if order.descending {
            ("DESC", "<")
        } else {
            ("ASC", ">")
        };
        let (seek, tail) = match after {
            None => (Some(None), None),
            Some((Some(value), after)) => (Some(Some((value, after))), None),
            Some((None, after)) => (None, Some(after)),
        };
        let mut ids = Vec::new();
        if let Some(seek) = seek {
            let mut args = args.clone();
            let seek = seek.map_or_else(String::new, |(value, after)| {
                let value = value.bind(&mut args);
                let after = bound_at(&mut args, after);
                format!(
                    " AND {compared} {beyond}= {value} AND ({compared} {beyond} {value} OR {id} > ?{after})"
                )
            });
            let limit = bound_at(&mut args, whole(most));
            ids = self.plain_ids(
                column,
                &format!(
                    "{from} AND {present}{seek} ORDER BY {compared} {direction}, {id} LIMIT ?{limit}"
                ),
                &args,
            )?;
        }
        let present = ids.len();
        if present < most {
            let beyond = id_range(&mut args, &id, (tail, None));
            let limit = bound_at(&mut args, whole(most.saturating_sub(present)));
            ids.extend(self.plain_ids(
                column,
                &format!("{from} AND {absent}{beyond} ORDER BY {id} LIMIT ?{limit}"),
                &args,
            )?);
        }
        let records = self.plain_records(world, column, &ids)?;
        Ok((records.len() == ids.len()).then_some(OrderedRows { records, present }))
    }
}
