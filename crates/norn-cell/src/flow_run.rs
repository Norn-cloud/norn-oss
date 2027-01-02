use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use norn_ir::PropertyKind;
use norn_projections::ValueEncoding;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, ObjectTable, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN,
    WORLD_COLUMN, quote_identifier,
};
use serde::{Deserialize, Serialize};

use crate::codec::{DecodeContext, ValueOwner};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::read::{
    HostReader, IdPage, ObjectRecord, bounded_binding, decode_row, query_projected, to_u64,
};

macro_rules! grid_dto {
    ($( $(#[derive($($d:path),+)])? $(#[serde($($s:meta),+)])? pub struct $n:ident $(<$lt:lifetime>)? { $( $(#[$fm:meta])* $vis:vis $f:ident : $t:ty ),* $(,)? } )*) => {$(
        $(#[derive($($d),+)])?
        $(#[serde($($s),+)])?
        pub struct $n $(<$lt>)? { $( $(#[$fm])* $vis $f: $t ),* }
    )*};
}

grid_dto! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct RunStarter {
        pub subject: String, pub actor_kind: String, pub roles: Vec<String>, pub role_table: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub accountable_person: Option<String>,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RunQuestionSource { pub source_type: String, pub requires_sources: bool }
    pub struct GridIndex { index: String, column: String, descending: bool }
    #[derive(Clone, Copy)]
    pub struct GridIndexPage<'a> { pub index: &'a GridIndex, pub equal: Option<&'a GridKey>, pub seek: GridSeek<'a>, pub limit: usize }
}

#[derive(Clone)]
pub enum GridKey {
    Text(String),
    Integer(i64),
}

impl GridKey {
    fn bind(&self, args: &mut Vec<SqlValue>) -> String {
        match self {
            Self::Text(v) => {
                args.push(SqlValue::from(v.as_str()));
                format!("?{}", args.len())
            }
            Self::Integer(v) => {
                args.push(SqlValue::from(v.to_string()));
                format!("CAST(?{} AS INTEGER)", args.len())
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum GridSeek<'a> {
    Id(Option<&'a str>),
    Value(Option<(&'a GridKey, &'a str)>),
}

fn columns(table: &ObjectTable) -> Vec<(&str, bool)> {
    let mut cols: Vec<_> = table
        .columns
        .iter()
        .filter_map(|c| {
            c.column
                .as_deref()
                .map(|n| (n, c.encoding == ValueEncoding::Integer))
        })
        .collect();
    if table.has_overflow {
        cols.push((OVERFLOW_COLUMN, false));
    }
    cols
}

fn decode<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    table: &ObjectTable,
    object_type: &str,
    row: &SqlRow,
    offset: usize,
) -> Result<BTreeMap<String, norn_ir::RuntimeValue>, CellError> {
    decode_row(
        DecodeContext {
            model: reader.model(),
            owner: ValueOwner::Object { object_type },
        },
        &table.table,
        &table.columns,
        table.has_overflow,
        row,
        offset,
    )
}

fn limit_value(limit: usize) -> i64 {
    i64::try_from(limit)
        .unwrap_or(MAX_SAFE_INTEGER)
        .min(MAX_SAFE_INTEGER)
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub fn governed_objects(
        &self,
        world: &str,
        object_type: &str,
        ids: &[&str],
    ) -> Result<Vec<ObjectRecord>, CellError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.model().table(self.root_type(object_type)?)?;
        let Some(binding) = bounded_binding(&ids)? else {
            let (left, right) = ids.split_at(ids.len() / 2);
            if left.is_empty() {
                return Err(CellError::OutOfRange("governed object binding"));
            }
            let mut rows = self.governed_objects(world, object_type, left)?;
            rows.extend(self.governed_objects(world, object_type, right)?);
            return Ok(rows);
        };
        let mut proj = vec![
            (ID_COLUMN, false),
            (TYPE_COLUMN, false),
            (SCOPE_COLUMN, false),
            (VERSION_COLUMN, false),
        ];
        proj.extend(columns(root));
        let suffix = |tbl: &str| {
            format!(
                "FROM {} WHERE {}=?1 AND {} IN (SELECT value FROM json_each(?2)) ORDER BY {}",
                quote_identifier(tbl),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(ID_COLUMN),
                quote_identifier(ID_COLUMN),
            )
        };
        let (mut records, mut subtypes) = (BTreeMap::new(), BTreeMap::<_, Vec<String>>::new());
        for row in query_projected(
            self.conn,
            &root.table,
            &proj,
            &suffix(&root.table),
            params![world, binding],
        )?
        .into_iter()
        .map(SqlRow)
        {
            let (id, concrete): (String, String) = (row.get(0)?, row.get(1)?);
            if self.model().is_a(&concrete, object_type) {
                for table in self.model().tables(&concrete)?.into_iter().skip(1) {
                    subtypes.entry(&table.table).or_default().push(id.clone());
                }
                let values = decode(self, root, &concrete, &row, 4)?;
                records.insert(
                    id.clone(),
                    ObjectRecord {
                        object_type: concrete,
                        id,
                        scope: row.get(2)?,
                        version: to_u64(row.get(3)?, "version")?,
                        values,
                    },
                );
            }
        }
        for table in &self.model().schema().object_tables {
            if let Some(keys) = subtypes.remove(&table.table) {
                let mut sub_proj = vec![(ID_COLUMN, false)];
                sub_proj.extend(columns(table));
                let sub_bind = serde_json::to_string(&keys)?;
                for row in query_projected(
                    self.conn,
                    &table.table,
                    &sub_proj,
                    &suffix(&table.table),
                    params![world, sub_bind],
                )?
                .into_iter()
                .map(SqlRow)
                {
                    let id: String = row.get(0)?;
                    let rec = records
                        .get_mut(&id)
                        .ok_or(CellError::OutOfRange("governed object identity"))?;
                    rec.values
                        .extend(decode(self, table, &rec.object_type, &row, 1)?);
                }
            }
        }
        Ok(ids.iter().filter_map(|id| records.remove(*id)).collect())
    }

    pub fn governed_objects_by_text_key(
        &self,
        world: &str,
        scope: &str,
        object_type: &str,
        fields: &BTreeMap<String, String>,
        (after, limit): (Option<&str>, usize),
    ) -> Result<Option<Vec<ObjectRecord>>, CellError> {
        if fields.is_empty() {
            return Ok(None);
        }
        for owner in self.model().chain(object_type)? {
            let Some(key) = self.model().def(owner)?.identity.iter().find(|key| {
                key.rule.is_none()
                    && key.properties.len() == fields.len()
                    && key
                        .properties
                        .iter()
                        .all(|p| fields.contains_key(p.as_str()))
            }) else {
                continue;
            };
            let table = self.model().table(owner)?;
            let (name, columns, _) = table.identity_storage(&key.name);
            let (listed, from) =
                crate::stored_keys::rows_of_key(self.conn, self.model(), table, &key.name)?;
            let mut args = vec![SqlValue::from(scope), SqlValue::from(world)];
            let mut sql = format!(
                "{listed}SELECT {} FROM {from} WHERE {}=?1 AND {}=?2",
                quote_identifier(ID_COLUMN),
                quote_identifier(SCOPE_COLUMN),
                quote_identifier(WORLD_COLUMN),
            );
            for (field, value) in fields {
                let Some(column) = columns.iter().find(|c| c.property.as_str() == field) else {
                    return Ok(None);
                };
                let Some(physical) = column.column.as_deref() else {
                    return Ok(None);
                };
                if column.nullable
                    || !matches!(column.kind, PropertyKind::Text | PropertyKind::Enum)
                {
                    return Ok(None);
                }
                args.push(SqlValue::from(value.as_str()));
                let _written = write!(sql, " AND {}=?{}", quote_identifier(physical), args.len());
            }
            let id = quote_identifier(ID_COLUMN);
            if owner != object_type {
                let root =
                    crate::history_selection::storage_root(owner, self.model().chain(owner)?)
                        .ok_or(CellError::OutOfRange("governed key root"))?;
                let root = self.model().table(root)?;
                let mut kinds = Vec::new();
                for kind in self.model().object_types() {
                    let kind = kind.name.as_str();
                    if self.model().is_a(kind, object_type) {
                        args.push(SqlValue::from(kind));
                        kinds.push(format!("?{}", args.len()));
                    }
                }
                let _own = write!(
                    sql,
                    " AND EXISTS (SELECT 1 FROM {} AS kind WHERE kind.{}=?2 AND kind.{id}={}.{id} AND kind.{} IN ({}))",
                    quote_identifier(&root.table),
                    quote_identifier(WORLD_COLUMN),
                    quote_identifier(name),
                    quote_identifier(TYPE_COLUMN),
                    kinds.join(", "),
                );
            }
            if let Some(after) = after {
                args.push(SqlValue::from(after));
                let _paged = write!(sql, " AND {id}>?{}", args.len());
            }
            let _paged = write!(sql, " ORDER BY {id} LIMIT {limit}");
            let found = self.conn.query(&sql, &args)?;
            let ids: Vec<&str> = found
                .iter()
                .filter_map(|row| match row.as_slice() {
                    [SqlValue::Text(id)] => Some(id.as_str()),
                    _ => None,
                })
                .collect();
            let rows = self.governed_objects(world, object_type, &ids)?;
            if !rows.iter().all(|row| {
                row.scope == scope
                    && fields.iter().all(|(field, value)| {
                        row.values
                            .get(field)
                            .and_then(norn_ir::RuntimeValue::as_str)
                            == Some(value.as_str())
                    })
            }) {
                return Err(CellError::OutOfRange("governed key projection"));
            }
            return Ok(Some(rows));
        }
        Ok(None)
    }

    pub fn governed_objects_after(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        self.shared_page(world, (object_type, after, limit), || {
            let ids = self.type_ids_after(world, object_type, IdPage::After(after, limit))?;
            self.governed_objects(
                world,
                object_type,
                &ids.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        })
    }

    #[must_use]
    pub fn governed_grid_index(
        &self,
        object_type: &str,
        property: &str,
        descending: bool,
    ) -> Option<GridIndex> {
        let col = self.model().column(object_type, property).ok()?;
        if !col.table.is_root()
            || !matches!(
                col.column.kind,
                PropertyKind::Text
                    | PropertyKind::Enum
                    | PropertyKind::Integer
                    | PropertyKind::Boolean
            )
        {
            return None;
        }
        let physical = col.column.column.as_ref()?;
        let index = format!(
            "{}/binding-property/{property}/{}",
            col.table.table,
            if descending { "desc" } else { "asc" }
        );
        let marker = format!(
            "CREATE INDEX IF NOT EXISTS {} ON ",
            quote_identifier(&index)
        );
        col.table
            .statements
            .iter()
            .any(|s| s.starts_with(&marker))
            .then(|| GridIndex {
                index,
                column: physical.clone(),
                descending,
            })
    }

    pub fn governed_grid_candidates(
        &self,
        world: &str,
        object_type: &str,
        page: GridIndexPage<'_>,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        let root = self.model().table(self.root_type(object_type)?)?;
        let (id, col, table, index, w, ty) = (
            quote_identifier(ID_COLUMN),
            quote_identifier(&page.index.column),
            quote_identifier(&root.table),
            quote_identifier(&page.index.index),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(TYPE_COLUMN),
        );
        let names: Vec<_> = self
            .model()
            .object_types()
            .filter(|d| self.model().is_a(d.name.as_str(), object_type))
            .map(|d| d.name.as_str())
            .collect();
        let mut args = vec![
            SqlValue::from(world),
            SqlValue::from(serde_json::to_string(&names)?),
            SqlValue::from(limit_value(page.limit)),
        ];
        let mut pred = format!("{w}=?1 AND {ty} IN (SELECT value FROM json_each(?2))");
        if let Some(eq) = page.equal {
            let v = eq.bind(&mut args);
            let _written = write!(pred, " AND {col}={v}");
        }
        let dir = if page.index.descending { "DESC" } else { "ASC" };
        let fetch_ids = |sql: &str, args: &[SqlValue]| {
            self.conn
                .query(sql, args)?
                .into_iter()
                .map(|r| SqlRow(r).get::<String>(0))
                .collect::<Result<Vec<_>, _>>()
        };
        let ids = match page.seek {
            GridSeek::Value(Some((value, after))) => {
                let v = value.bind(&mut args);
                args.push(SqlValue::from(after));
                let mut ids = fetch_ids(
                    &format!(
                        "SELECT {id} FROM {table} INDEXED BY {index} WHERE {pred} AND {col}={v} AND {id}>?{} ORDER BY {id} LIMIT ?3",
                        args.len()
                    ),
                    &args,
                )?;
                if ids.len() < page.limit {
                    let _ = args.pop();
                    if let Some(lim) = args.get_mut(2) {
                        *lim = SqlValue::from(limit_value(page.limit.saturating_sub(ids.len())));
                    }
                    let op = if page.index.descending { '<' } else { '>' };
                    ids.extend(fetch_ids(&format!("SELECT {id} FROM {table} INDEXED BY {index} WHERE {pred} AND {col}{op}{v} ORDER BY {col} {dir},{id} LIMIT ?3"), &args)?);
                }
                ids
            }
            GridSeek::Id(after) => {
                if let Some(a) = after {
                    args.push(SqlValue::from(a));
                    let _written = write!(pred, " AND {id}>?{}", args.len());
                }
                fetch_ids(
                    &format!(
                        "SELECT {id} FROM {table} INDEXED BY {index} WHERE {pred} ORDER BY {id} LIMIT ?3"
                    ),
                    &args,
                )?
            }
            GridSeek::Value(None) => {
                let _written = write!(pred, " AND {col} IS NOT NULL");
                fetch_ids(
                    &format!(
                        "SELECT {id} FROM {table} INDEXED BY {index} WHERE {pred} ORDER BY {col} {dir},{id} LIMIT ?3"
                    ),
                    &args,
                )?
            }
        };
        self.governed_objects(
            world,
            object_type,
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }

    pub fn grid_quality_keys_after(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: usize,
    ) -> Result<BTreeSet<String>, CellError> {
        Ok(BTreeSet::new())
    }

    pub fn run_question_source_types(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<Vec<RunQuestionSource>, CellError> {
        self.check_live()?;
        Ok(Vec::new())
    }

    pub fn run_question_sources_batch(
        &self,
        _: &str,
        rows: Vec<ObjectRecord>,
    ) -> Result<Vec<(ObjectRecord, Vec<RunQuestionSource>)>, CellError> {
        self.check_live()?;
        Ok(rows.into_iter().map(|row| (row, Vec::new())).collect())
    }
}
