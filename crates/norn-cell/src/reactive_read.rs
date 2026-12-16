#![doc = " Candidate byte-length preflight before fetching and decoding SQLite values."]

use std::collections::BTreeMap;

use crate::definition_scope::OBSERVED_TOMBSTONE_TYPE;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, SCOPE_COLUMN, TYPE_COLUMN, WORLD_COLUMN, quote_identifier,
};

use crate::codec::{DecodeContext, ValueOwner, decode_stored_value};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::reactive::{BudgetedIdentityRead, BudgetedRead, DecodeBudget, Dependency};
use crate::read::{HostReader, ObjectRecord, query_expressions, read_projection, to_u64};

const IDENTITY_QUERY_BYTES: u64 = 48;
const IDENTITY_ROW_BYTES: u64 = 64;
type ObjectHeader = Option<(String, String, u64)>;

fn col_overhead<'a>(cols: impl IntoIterator<Item = &'a norn_projections::PropertyColumn>) -> u64 {
    cols.into_iter().fold(0_u64, |t, c| {
        t.saturating_add(u64::try_from(c.property.as_str().len()).unwrap_or(u64::MAX))
            .saturating_add(32)
    })
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = " Read one object's concrete type and key without decoding properties."]
    pub fn object_identity_with_budget(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        budget: &mut DecodeBudget,
    ) -> Result<BudgetedIdentityRead, CellError> {
        budget.depend(Dependency::Object {
            object_type: object_type.to_owned(),
            key: id.to_owned(),
        })?;
        let table = self.model().table(self.root_type(object_type)?)?;
        let (qt, ty, w, k) = (
            quote_identifier(&table.table),
            quote_identifier(TYPE_COLUMN),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        let id_bytes = u64::try_from(id.len()).unwrap_or(u64::MAX);
        if !budget.charge(IDENTITY_QUERY_BYTES.saturating_add(id_bytes)) || !budget.charge_rows(1) {
            return Ok(BudgetedIdentityRead::Exhausted);
        }
        let Some(len): Option<i64> = self.conn.query_optional(
            &format!("SELECT octet_length({ty}) FROM {qt} WHERE {w}=?1 AND {k}=?2"),
            params![world, id],
            |r| r.get(0),
        )?
        else {
            return Ok(BudgetedIdentityRead::Missing);
        };
        if !budget.charge(
            IDENTITY_ROW_BYTES
                .saturating_add(id_bytes)
                .saturating_add(to_u64(len, "concrete type length")?),
        ) {
            return Ok(BudgetedIdentityRead::Exhausted);
        }
        let Some(concrete): Option<String> = self.conn.query_optional(
            &format!("SELECT {ty} FROM {qt} WHERE {w}=?1 AND {k}=?2"),
            params![world, id],
            |r| r.get(0),
        )?
        else {
            return Ok(BudgetedIdentityRead::Missing);
        };
        Ok(if self.model().is_a(&concrete, object_type) {
            BudgetedIdentityRead::Found {
                object_type: concrete,
                id: id.to_owned(),
            }
        } else {
            BudgetedIdentityRead::Missing
        })
    }

    #[doc = " Current commit cursor, read without decoding receipt history."]
    pub fn head_commit_seq(&self) -> Result<u64, CellError> {
        self.check_live()?;
        Ok(self.next_commit_seq()?.saturating_sub(1))
    }

    #[doc = " Database revision (`SqlEngine::read_cache_revision`), or `None` if unsupported."]
    pub fn database_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.check_live()?;
        self.conn.read_cache_revision()
    }

    #[must_use]
    pub fn read_isolation(&self) -> crate::engine::ReadIsolation {
        self.conn.read_isolation()
    }

    #[doc = " Scan metadata lengths and charge bytes before fetching owned IDs/types."]
    pub fn root_rows_with_budget(
        &self,
        world: &str,
        object_type: &str,
        max_rows: usize,
        budget: &mut DecodeBudget,
    ) -> Result<(Vec<(String, String)>, bool), CellError> {
        self.root_rows_inner(world, object_type, max_rows, budget, false)
    }

    #[doc = " Scan a bounded key-ordered root stream, excluding observed tombstones."]
    pub fn untombstoned_root_rows_with_budget(
        &self,
        world: &str,
        object_type: &str,
        max_rows: usize,
        budget: &mut DecodeBudget,
    ) -> Result<(Vec<(String, String)>, bool), CellError> {
        self.root_rows_inner(world, object_type, max_rows, budget, true)
    }

    fn root_rows_inner(
        &self,
        world: &str,
        object_type: &str,
        max_rows: usize,
        budget: &mut DecodeBudget,
        exclude_tombstones: bool,
    ) -> Result<(Vec<(String, String)>, bool), CellError> {
        let table = self.model().table(self.root_type(object_type)?)?;
        let (id, concrete, headers) = (
            format!("r.{}", quote_identifier(ID_COLUMN)),
            format!("r.{}", quote_identifier(TYPE_COLUMN)),
            std::mem::size_of::<(String, String)>(),
        );
        let mut extra = String::new();
        if exclude_tombstones {
            let tombs: Vec<_> = self
                .model()
                .object_types()
                .filter(|d| self.model().is_a(d.name.as_str(), OBSERVED_TOMBSTONE_TYPE))
                .map(|d| format!("'{}'", d.name.as_str().replace('\'', "''")))
                .collect();
            if !tombs.is_empty() {
                let tt = self
                    .model()
                    .table(self.root_type(OBSERVED_TOMBSTONE_TYPE)?)?;
                extra = format!(
                    " AND NOT EXISTS (SELECT 1 FROM {} AS t WHERE t.{w}=r.{w} AND t.{k}=(r.{ty}||'/'||r.{k}) AND t.{ty} IN ({}))",
                    quote_identifier(&tt.table),
                    tombs.join(", "),
                    w = quote_identifier(WORLD_COLUMN),
                    k = quote_identifier(ID_COLUMN),
                    ty = quote_identifier(TYPE_COLUMN),
                );
            }
        }
        let from = format!(
            "FROM {} AS r WHERE r.{}=?1{extra} ORDER BY {id} LIMIT ?2",
            quote_identifier(&table.table),
            quote_identifier(WORLD_COLUMN)
        );
        let cap = max_rows.min(budget.rows).min(
            usize::try_from(MAX_SAFE_INTEGER)
                .unwrap_or(usize::MAX)
                .saturating_sub(1),
        );
        if cap == 0 || budget.remaining_bytes() < u64::try_from(headers).unwrap_or(u64::MAX) {
            return Ok((Vec::new(), false));
        }
        let fetch = i64::try_from(cap.saturating_add(1)).unwrap_or(MAX_SAFE_INTEGER);
        let (mut admitted, mut complete) = (0_usize, true);
        for values in self.conn.query(
            &format!("SELECT octet_length({id})+octet_length({concrete})+{headers} {from}"),
            params![world, fetch],
        )? {
            if admitted >= cap {
                complete = false;
                break;
            }
            budget.rows = budget.rows.saturating_sub(1);
            if !budget.charge(to_u64(
                SqlRow(values).get::<i64>(0)?,
                "scan metadata bytes",
            )?) {
                complete = false;
                break;
            }
            admitted = admitted.saturating_add(1);
        }
        let out = self
            .conn
            .query(
                &format!("SELECT {id},{concrete} {from}"),
                &[
                    SqlValue::from(world),
                    SqlValue::from(i64::try_from(admitted).unwrap_or(MAX_SAFE_INTEGER)),
                ],
            )?
            .into_iter()
            .map(|v| {
                let r = SqlRow(v);
                Ok((r.get(0)?, r.get(1)?))
            })
            .collect::<Result<Vec<_>, CellError>>()?;
        Ok((out, complete))
    }

    fn charge_object_header(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        charge_row: bool,
        budget: &mut DecodeBudget,
    ) -> Result<Option<ObjectHeader>, CellError> {
        budget.depend(Dependency::Object {
            object_type: object_type.to_owned(),
            key: id.to_owned(),
        })?;
        let table = self.model().table(self.root_type(object_type)?)?;
        let Some((ty_b, sc_b)): Option<(i64, i64)> = self.conn.query_optional(
            &format!(
                "SELECT octet_length({}),octet_length({}) FROM {} WHERE {}=?1 AND {}=?2",
                quote_identifier(TYPE_COLUMN),
                quote_identifier(SCOPE_COLUMN),
                quote_identifier(&table.table),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(ID_COLUMN),
            ),
            params![world, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        else {
            return Ok(Some(None));
        };
        let meta = u64::try_from(id.len())
            .unwrap_or(u64::MAX)
            .saturating_add(to_u64(ty_b, "concrete type bytes")?)
            .saturating_add(to_u64(sc_b, "scope bytes")?)
            .saturating_add(64);
        if !budget.charge(meta) || (charge_row && !budget.charge_rows(1)) {
            return Ok(None);
        }
        let Some((concrete, scope, version)) = self.root_row(world, object_type, id)? else {
            return Ok(Some(None));
        };
        Ok(Some(
            self.model()
                .is_a(&concrete, object_type)
                .then_some((concrete, scope, version)),
        ))
    }

    fn charge_table_columns(
        &self,
        table: &str,
        world: &str,
        id: &str,
        col_names: &[&str],
        overhead: u64,
        budget: &mut DecodeBudget,
    ) -> Result<bool, CellError> {
        if !budget.charge(overhead) {
            return Ok(false);
        }
        if col_names.is_empty() {
            return Ok(true);
        }
        let exprs: Vec<_> = col_names
            .iter()
            .map(|c| format!("COALESCE(octet_length({}),8)", quote_identifier(c)))
            .collect();
        let suffix = format!(
            "FROM {} WHERE {}=?1 AND {}=?2",
            quote_identifier(table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN)
        );
        let row = query_expressions(self.conn, table, &exprs, &suffix, params![world, id])?
            .into_iter()
            .next()
            .map(SqlRow)
            .ok_or_else(|| CellError::Engine("query returned no rows".to_owned()))?;
        let mut size = 0_u64;
        for idx in 0..col_names.len() {
            size = size.saturating_add(to_u64(row.get::<i64>(idx)?, "column length")?);
        }
        Ok(budget.charge(size))
    }

    #[doc = " Read a candidate only while its stored input fits `budget`."]
    pub fn object_with_budget(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        budget: &mut DecodeBudget,
    ) -> Result<BudgetedRead, CellError> {
        let Some(found) = self.charge_object_header(world, object_type, id, false, budget)? else {
            return Ok(BudgetedRead::Exhausted);
        };
        let Some((concrete, scope, version)) = found else {
            return Ok(BudgetedRead::Missing);
        };
        let mut values = BTreeMap::new();
        for table in self.model().tables(&concrete)? {
            let mut cols: Vec<&str> = table
                .columns
                .iter()
                .filter_map(|c| c.column.as_deref())
                .collect();
            if table.has_overflow {
                cols.push(OVERFLOW_COLUMN);
            }
            if !self.charge_table_columns(
                &table.table,
                world,
                id,
                &cols,
                col_overhead(&table.columns),
                budget,
            )? {
                return Ok(BudgetedRead::Exhausted);
            }
            if !cols.is_empty() {
                values.extend(self.read_row(
                    table,
                    world,
                    id,
                    ValueOwner::Object {
                        object_type: &concrete,
                    },
                )?);
            }
        }
        Ok(BudgetedRead::Found(ObjectRecord {
            object_type: concrete,
            id: id.to_owned(),
            scope,
            version,
            values,
        }))
    }

    #[doc = " List objects after genesis while charging every candidate to `budget`."]
    pub fn list_after_with_budget(
        &self,
        world: &str,
        object_type: &str,
        limit: usize,
        budget: &mut DecodeBudget,
    ) -> Result<Option<Vec<ObjectRecord>>, CellError> {
        let ids = self.type_ids_after(world, object_type, None, limit)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            match self.object_with_budget(world, object_type, &id, budget)? {
                BudgetedRead::Found(r) => out.push(r),
                BudgetedRead::Missing => {}
                BudgetedRead::Exhausted => return Ok(None),
            }
        }
        Ok(Some(out))
    }

    #[doc = " Read only selected physical properties of one object within `budget`."]
    pub fn object_properties_with_budget(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        properties: &[&str],
        budget: &mut DecodeBudget,
    ) -> Result<BudgetedRead, CellError> {
        let Some(found) = self.charge_object_header(world, object_type, id, true, budget)? else {
            return Ok(BudgetedRead::Exhausted);
        };
        let Some((concrete, scope, version)) = found else {
            return Ok(BudgetedRead::Missing);
        };
        let mut values = BTreeMap::new();
        for table in self.model().tables(&concrete)? {
            let selected: Vec<_> = table
                .columns
                .iter()
                .filter(|c| properties.contains(&c.property.as_str()))
                .collect();
            if selected.is_empty() {
                continue;
            }
            let cols: Vec<(&str, bool)> = selected
                .iter()
                .map(|c| {
                    let name = c.column.as_deref().ok_or_else(|| CellError::CorruptValue {
                        table: table.table.clone(),
                        column: c.property.as_str().to_owned(),
                    })?;
                    Ok((name, c.encoding == norn_projections::ValueEncoding::Integer))
                })
                .collect::<Result<_, CellError>>()?;
            let col_names: Vec<&str> = cols.iter().map(|(n, _)| *n).collect();
            if !self.charge_table_columns(
                &table.table,
                world,
                id,
                &col_names,
                col_overhead(selected.iter().copied()),
                budget,
            )? {
                return Ok(BudgetedRead::Exhausted);
            }
            let suffix = format!(
                "FROM {} WHERE {}=?1 AND {}=?2",
                quote_identifier(&table.table),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(ID_COLUMN)
            );
            let row = query_expressions(
                self.conn,
                &table.table,
                &read_projection(&cols),
                &suffix,
                params![world, id],
            )?
            .into_iter()
            .next()
            .map(SqlRow)
            .ok_or_else(|| CellError::Engine("query returned no rows".to_owned()))?;
            for (idx, col) in selected.iter().enumerate() {
                values.insert(
                    col.property.as_str().to_owned(),
                    decode_stored_value(
                        DecodeContext {
                            model: self.model(),
                            owner: ValueOwner::Object {
                                object_type: &concrete,
                            },
                        },
                        &table.table,
                        col,
                        row.get_ref(idx)?,
                    )?,
                );
            }
        }
        for prop in properties {
            if !values.contains_key(*prop) {
                return Err(CellError::UnknownProperty {
                    object_type: object_type.to_owned(),
                    property: (*prop).to_owned(),
                });
            }
        }
        Ok(BudgetedRead::Found(ObjectRecord {
            object_type: concrete,
            id: id.to_owned(),
            scope,
            version,
            values,
        }))
    }
}
