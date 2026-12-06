//! Indexed candidate selection and batched row hydration for governed reads.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::ops::Bound::{Excluded, Unbounded};

use norn_ir::PropertyKind;
use norn_projections::ValueEncoding;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, ObjectTable, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN,
    WORLD_COLUMN, quote_identifier,
};

use crate::codec::{DecodeContext, ValueOwner};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::read::{ObjectRecord, StoreReader, batch_binding, decode_row, query_projected, to_u64};
use crate::system::LEDGER;

/// SQL-compatible grid operand. Callers must establish that disclosure preserves
/// the operand's comparison semantics and still authorize every returned row.
#[derive(Clone)]
pub enum GridKey {
    /// Binary text comparison.
    Text(String),
    /// Exact SQLite integer comparison, including the full signed range.
    Integer(i64),
}

impl GridKey {
    fn bind(&self, args: &mut Vec<SqlValue>) -> String {
        match self {
            Self::Text(value) => {
                args.push(SqlValue::from(value.as_str()));
                format!("?{}", args.len())
            }
            Self::Integer(value) => {
                args.push(SqlValue::from(value.to_string()));
                format!("CAST(?{} AS INTEGER)", args.len())
            }
        }
    }
}

/// A root property index already present in the cell's projected schema.
pub struct GridIndex {
    index: String,
    column: String,
    descending: bool,
}

/// A candidate scan position. It is internal and must never be serialized
/// from a candidate that has not passed disclosure.
#[derive(Clone, Copy)]
pub enum GridSeek<'a> {
    /// Identity order, optionally restricted to one equality bucket.
    Id(Option<&'a str>),
    /// Non-null index values in index order, then ascending identity.
    Value(Option<(&'a GridKey, &'a str)>),
}

/// One read of a root property index.
#[derive(Clone, Copy)]
pub struct GridIndexPage<'a> {
    /// The approved physical index.
    pub index: &'a GridIndex,
    /// An exact equality predicate on the index's leading property.
    pub equal: Option<&'a GridKey>,
    /// The order and exclusive lower bound.
    pub seek: GridSeek<'a>,
    /// Maximum candidate rows.
    pub limit: usize,
}

fn columns(table: &ObjectTable) -> Vec<(&str, bool)> {
    let mut columns: Vec<_> = table
        .columns
        .iter()
        .filter_map(|column| {
            column
                .column
                .as_deref()
                .map(|name| (name, column.encoding == ValueEncoding::Integer))
        })
        .collect();
    if table.has_overflow {
        columns.push((OVERFLOW_COLUMN, false));
    }
    columns
}

fn decode<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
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

impl<E: SqlEngine> StoreReader<'_, E> {
    /// Object hydration grouped by physical table, with a bounded JSON
    /// binding per batch. Results follow the caller's candidate order.
    ///
    /// # Errors
    /// SQL or stored-value errors.
    pub fn governed_objects(
        &self,
        world: &str,
        object_type: &str,
        ids: &[&str],
    ) -> Result<Vec<ObjectRecord>, CellError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.check_live()?;
        let root = self.model().table(self.root_type(object_type)?)?;
        let Some(binding) = batch_binding(&ids)? else {
            let (left, right) = ids.split_at(ids.len() / 2);
            if left.is_empty() {
                return Err(CellError::OutOfRange("governed object binding"));
            }
            let mut rows = self.governed_objects(world, object_type, left)?;
            rows.extend(self.governed_objects(world, object_type, right)?);
            return Ok(rows);
        };
        let mut projection = vec![
            (ID_COLUMN, false),
            (TYPE_COLUMN, false),
            (SCOPE_COLUMN, false),
            (VERSION_COLUMN, false),
        ];
        projection.extend(columns(root));
        let suffix = format!(
            "FROM {} WHERE {} = ?1 AND {} IN (SELECT value FROM json_each(?2)) ORDER BY {}",
            quote_identifier(&root.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        let mut records = BTreeMap::new();
        let mut subtypes = BTreeMap::<_, Vec<String>>::new();
        for row in query_projected(
            self.conn,
            &root.table,
            &projection,
            &suffix,
            params![world, binding],
        )?
        .into_iter()
        .map(SqlRow)
        {
            let id: String = row.get(0)?;
            let concrete: String = row.get(1)?;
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
                self.hydrate_governed_subtype(world, table, &keys, &mut records)?;
            }
        }
        Ok(ids.iter().filter_map(|id| records.remove(*id)).collect())
    }

    fn hydrate_governed_subtype(
        &self,
        world: &str,
        table: &ObjectTable,
        keys: &[String],
        records: &mut BTreeMap<String, ObjectRecord>,
    ) -> Result<(), CellError> {
        let mut projection = vec![(ID_COLUMN, false)];
        projection.extend(columns(table));
        let sql = format!(
            "FROM {} WHERE {} = ?1 AND {} IN (SELECT value FROM json_each(?2)) ORDER BY {}",
            quote_identifier(&table.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        let binding = serde_json::to_string(keys)?;
        for row in query_projected(
            self.conn,
            &table.table,
            &projection,
            &sql,
            params![world, binding],
        )?
        .into_iter()
        .map(SqlRow)
        {
            let id: String = row.get(0)?;
            let record = records
                .get_mut(&id)
                .ok_or(CellError::OutOfRange("governed object identity"))?;
            record
                .values
                .extend(decode(self, table, &record.object_type, &row, 1)?);
        }
        Ok(())
    }

    /// The primary-key read plan followed by batched object hydration.
    ///
    /// # Errors
    /// SQL or stored-value errors.
    pub fn governed_objects_after(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        let ids = self.type_ids_after(world, object_type, after, limit)?;
        self.governed_objects(
            world,
            object_type,
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }

    /// Find a compatible existing root binding index. Other encodings and
    /// subtype-owned properties require projection before comparison.
    #[must_use]
    pub fn governed_grid_index(
        &self,
        object_type: &str,
        property: &str,
        descending: bool,
    ) -> Option<GridIndex> {
        let column = self.model().column(object_type, property).ok()?;
        if !column.table.is_root()
            || !matches!(
                column.column.kind,
                PropertyKind::Text
                    | PropertyKind::Enum
                    | PropertyKind::Integer
                    | PropertyKind::Boolean
            )
        {
            return None;
        }
        let physical = column.column.column.as_ref()?;
        let direction = if descending { "desc" } else { "asc" };
        let index = format!(
            "{}/binding-property/{property}/{direction}",
            column.table.table
        );
        let marker = format!(
            "CREATE INDEX IF NOT EXISTS {} ON ",
            quote_identifier(&index)
        );
        column
            .table
            .statements
            .iter()
            .any(|statement| statement.starts_with(&marker))
            .then(|| GridIndex {
                index,
                column: physical.clone(),
                descending,
            })
    }

    /// Keyset candidate range on an existing property index. Rows still
    /// require the host's disclosure and quality gates.
    ///
    /// # Errors
    /// SQL or stored-value errors.
    pub fn governed_grid_candidates(
        &self,
        world: &str,
        object_type: &str,
        page: GridIndexPage<'_>,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        self.check_live()?;
        let root = self.model().table(self.root_type(object_type)?)?;
        let id = quote_identifier(ID_COLUMN);
        let column = quote_identifier(&page.index.column);
        let table = quote_identifier(&root.table);
        let index = quote_identifier(&page.index.index);
        let world_col = quote_identifier(WORLD_COLUMN);
        let ty = quote_identifier(TYPE_COLUMN);
        let names: Vec<_> = self
            .model()
            .object_types()
            .filter(|definition| self.model().is_a(definition.name.as_str(), object_type))
            .map(|definition| definition.name.as_str())
            .collect();
        let types = serde_json::to_string(&names)?;
        let mut args = vec![
            SqlValue::from(world),
            SqlValue::from(types),
            SqlValue::from(limit_value(page.limit)),
        ];
        let mut predicate =
            format!("{world_col} = ?1 AND {ty} IN (SELECT value FROM json_each(?2))");
        if let Some(equal) = page.equal {
            let value = equal.bind(&mut args);
            let _written = write!(predicate, " AND {column} = {value}");
        }
        let direction = if page.index.descending { "DESC" } else { "ASC" };
        let (after, order) = match page.seek {
            GridSeek::Id(after) => (after, id.clone()),
            GridSeek::Value(None) => {
                let _written = write!(predicate, " AND {column} IS NOT NULL");
                (None, format!("{column} {direction}, {id}"))
            }
            GridSeek::Value(Some((value, after))) => {
                let value = value.bind(&mut args);
                args.push(SqlValue::from(after));
                let place = args.len();
                let same = format!("{predicate} AND {column} = {value} AND {id} > ?{place}");
                let ids = self.grid_ids(&format!("SELECT {id} FROM {table} INDEXED BY {index} WHERE {same} ORDER BY {id} LIMIT ?3"), &args)?;
                if ids.len() == page.limit {
                    return self.governed_objects(
                        world,
                        object_type,
                        &ids.iter().map(String::as_str).collect::<Vec<_>>(),
                    );
                }
                let _ = args.pop();
                if let Some(limit) = args.get_mut(2) {
                    *limit = SqlValue::from(limit_value(page.limit.saturating_sub(ids.len())));
                }
                let op = if page.index.descending { '<' } else { '>' };
                let mut ids = ids;
                ids.extend(self.grid_ids(
                    &format!("SELECT {id} FROM {table} INDEXED BY {index} WHERE {predicate} AND {column} {op} {value} ORDER BY {column} {direction}, {id} LIMIT ?3"),
                    &args,
                )?);
                return self.governed_objects(
                    world,
                    object_type,
                    &ids.iter().map(String::as_str).collect::<Vec<_>>(),
                );
            }
        };
        if let Some(after) = after {
            args.push(SqlValue::from(after));
            let _written = write!(predicate, " AND {id} > ?{}", args.len());
        }
        let ids = self.grid_ids(
            &format!("SELECT {id} FROM {table} INDEXED BY {index} WHERE {predicate} ORDER BY {order} LIMIT ?3"),
            &args,
        )?;
        self.governed_objects(
            world,
            object_type,
            &ids.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }

    fn grid_ids(&self, sql: &str, args: &[SqlValue]) -> Result<Vec<String>, CellError> {
        self.conn
            .query(sql, args)?
            .into_iter()
            .map(|row| SqlRow(row).get(0))
            .collect()
    }

    /// Candidate identities for quarantine accounting. Only the indexed
    /// finding and source-dispute populations contribute keys, and the caller
    /// must still authenticate the current rows and decide their disclosure.
    ///
    /// # Errors
    /// SQL or evidence-verification errors.
    pub fn grid_quality_keys_after(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<BTreeSet<String>, CellError> {
        self.check_history("observation quality findings")?;
        let root = self.root_type(object_type)?;
        let lower = after.map_or(Unbounded, Excluded);
        let mut keys = self.with_source_dispute_index(|index| {
            index
                .subjects
                .get(root)
                .into_iter()
                .flat_map(|by_key| by_key.range::<str, _>((lower, Unbounded)))
                .take(limit)
                .map(|(key, _)| key.clone())
                .collect::<BTreeSet<_>>()
        })?;
        let key = "json_extract(event, '$.fact.subjects[0].key')";
        let seek = if after.is_some() {
            format!(" AND {key} > ?4")
        } else {
            String::new()
        };
        let sql = format!(
            r#"SELECT DISTINCT {key} FROM {LEDGER} INDEXED BY "_norn_ledger/finding_subject" WHERE world = ?1
            AND json_extract(event, '$.op') = 'data_quality_finding'
            AND json_extract(event, '$.fact.subjects[0].objectType') = ?2
            AND seq > 0 AND {key} IS NOT NULL{seek} ORDER BY {key} LIMIT ?3"#
        );
        for ty in self.type_and_descendants(root) {
            let mut args = vec![
                SqlValue::from(world),
                SqlValue::from(ty),
                SqlValue::from(limit_value(limit)),
            ];
            args.extend(after.map(SqlValue::from));
            for id in self.grid_ids(&sql, &args)? {
                keys.insert(id);
                if keys.len() > limit {
                    let _excess = keys.pop_last();
                }
            }
        }
        Ok(keys)
    }
}
