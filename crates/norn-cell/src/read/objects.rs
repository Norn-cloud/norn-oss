//! Point object, identity, marking, and quantity reads.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue as Value;
use norn_projections::ValueEncoding;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, ObjectTable, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN,
    WORLD_COLUMN, quote_identifier,
};
use serde::{Deserialize, Serialize};

use super::{HostReader, decode_row, query_projected, to_i64, to_u64};
use crate::codec::{DecodeContext, ValueOwner};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::system::{
    MARKING_CURRENT, MARKING_OCCURRENCE, MARKING_SNAPSHOT, MARKING_VERSION, VERSIONS,
    marking_subject,
};

pub(super) type EffectiveMarkings = BTreeMap<String, Vec<String>>;

/// One object as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRecord {
    pub object_type: String,
    pub id: String,
    pub scope: String,
    pub version: u64,
    pub values: BTreeMap<String, Value>,
}

macro_rules! quantity_reads {
    ($( $fn:ident ( $($arg:ident : $ty:ty),* ) -> $ret:ty => $target:ident ; )*) => {$(
        /// Delegate a trusted quantity read after live-store verification.
        pub fn $fn(&self, $($arg: $ty),*) -> Result<$ret, CellError> {
            self.check_live()?;
            crate::quantity::$target(self.conn, $($arg),*)
        }
    )*};
}

impl<'a, E: SqlEngine> HostReader<'a, E> {
    quantity_reads! {
        quantity_balance(world: &str, ledger: &str, key: &norn_kernel::quantity::QuantityKey) -> norn_kernel::quantity::QuantityBalance => balance;
        quantity_version(world: &str, ledger: &str) -> u64 => version;
        quantity_balance_versions(world: &str, request: &norn_ir::quantity_ledger::QuantityRequest) -> Vec<norn_ir::quantity_ledger::QuantityBalanceVersion> => balance_versions;
        clock_floor() -> u64 => clock_floor;
        quantity_reservation(world: &str, ledger: &str, id: &str) -> Option<norn_kernel::quantity::QuantityReservation> => reservation;
        quantity_posting(world: &str, ledger: &str, id: &str) -> Option<norn_kernel::quantity::QuantityPosting> => posting;
    }

    pub(crate) fn root_row(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<(String, String, u64)>, CellError> {
        self.check_live()?;
        let root = self
            .model
            .tables(object_type)?
            .into_iter()
            .next()
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
        let sql = format!(
            "SELECT {}, {}, {} FROM {} WHERE {} = ?1 AND {} = ?2",
            quote_identifier(TYPE_COLUMN),
            quote_identifier(SCOPE_COLUMN),
            quote_identifier(VERSION_COLUMN),
            quote_identifier(&root.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        self.conn
            .query_optional(&sql, params![world, id], |r| {
                Ok((r.get::<String>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?))
            })?
            .map(|(concrete, scope, version)| Ok((concrete, scope, to_u64(version, "version")?)))
            .transpose()
    }

    pub(crate) fn read_row(
        &self,
        table: &ObjectTable,
        world: &str,
        id: &str,
        owner: ValueOwner<'_>,
    ) -> Result<BTreeMap<String, Value>, CellError> {
        let mut cols: Vec<(&str, bool)> = table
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
        if cols.is_empty() {
            return Ok(BTreeMap::new());
        }
        let suffix = format!(
            "FROM {} WHERE {} = ?1 AND {} = ?2",
            quote_identifier(&table.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        let Some(values) =
            query_projected(self.conn, &table.table, &cols, &suffix, params![world, id])?
                .into_iter()
                .next()
        else {
            return Err(CellError::CorruptValue {
                table: table.table.clone(),
                column: ID_COLUMN.to_owned(),
            });
        };
        decode_row(
            DecodeContext {
                model: self.model,
                owner,
            },
            &table.table,
            &table.columns,
            table.has_overflow,
            &SqlRow(values),
            0,
        )
    }

    pub(crate) fn root_type(&self, object_type: &str) -> Result<&'a str, CellError> {
        self.check_live()?;
        self.model
            .chain(object_type)?
            .first()
            .map(String::as_str)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))
    }

    pub(crate) fn high_water(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<u64, CellError> {
        self.check_live()?;
        let version: Option<i64> = self.conn.query_optional(
            &format!("SELECT \"version\" FROM \"{VERSIONS}\" WHERE \"world\" = ?1 AND \"root_type\" = ?2 AND \"id\" = ?3"),
            params![world, self.root_type(object_type)?, id],
            |row| row.get(0),
        )?;
        version.map_or(Ok(0), |v| to_u64(v, "version"))
    }

    /// The compare-and-swap version of object `id` as `object_type`.
    pub fn version(&self, world: &str, object_type: &str, id: &str) -> Result<u64, CellError> {
        self.high_water(world, object_type, id)
    }

    /// The object `id` of `object_type` (or of a subtype) in `world`.
    pub fn object(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<ObjectRecord>, CellError> {
        self.conn.read_snapshot(|| {
            let Some((concrete, scope, version)) = self.root_row(world, object_type, id)? else {
                return Ok(None);
            };
            if !self.model.is_a(&concrete, object_type) {
                return Ok(None);
            }
            let mut values = BTreeMap::new();
            let owner = ValueOwner::Object {
                object_type: &concrete,
            };
            for table in self.model.tables(&concrete)? {
                values.extend(self.read_row(table, world, id, owner)?);
            }
            Ok(Some(ObjectRecord {
                object_type: concrete,
                id: id.to_owned(),
                scope,
                version,
                values,
            }))
        })
    }

    /// Durable effective markings for one current (`version=None`) or historical object.
    pub fn effective_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        self.conn.read_snapshot(|| {
            self.check_live()?;
            let current = version.is_none();
            let version = match version { Some(v) => v, None => self.version(world, object_type, id)? };
            if version == 0 {
                return Ok(None);
            }
            let v_sql = to_i64(version, "marking snapshot version")?;
            let (snap_sql, snap_args): (String, Vec<SqlValue>) = if current {
                (format!("SELECT \"version\", \"nonempty_slots\" FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"is_current\" = 1"), vec![world.into(), object_type.into(), id.into()])
            } else {
                (format!("SELECT \"version\", \"nonempty_slots\" FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"version\" = ?4 AND \"is_current\" = 0"), vec![world.into(), object_type.into(), id.into(), v_sql.into()])
            };
            let Some((marked_v, expected_slots)) = self.conn.query_optional(&snap_sql, &snap_args, |r| Ok((r.get::<i64>(0)?, r.get::<i64>(1)?)))? else {
                return Ok(None);
            };
            let Ok(expected_slots) = usize::try_from(expected_slots) else { return Ok(None); };
            if marked_v != v_sql {
                return Ok(None);
            }
            let rows = match marking_subject(self.conn, world, object_type, id)? {
                Some(subj) if current => self.conn.query(
                    &format!("SELECT \"property\", \"version\", \"markings\" FROM \"{MARKING_CURRENT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 ORDER BY \"property\""),
                    params![world, object_type, subj],
                )?,
                Some(subj) => self.conn.query(
                    &format!("SELECT \"property\", \"version\", \"markings\" FROM \"{MARKING_VERSION}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 AND \"version\" = ?4 ORDER BY \"property\""),
                    params![world, object_type, subj, v_sql],
                )?,
                None => Vec::new(),
            };
            self.decode_marking_slots(object_type, v_sql, expected_slots, rows.into_iter().map(SqlRow))
        })
    }

    pub(super) fn decode_marking_slots(
        &self,
        object_type: &str,
        version: i64,
        expected_slots: usize,
        rows: impl Iterator<Item = SqlRow>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        let mut result: EffectiveMarkings = self
            .model
            .effective_property_markings(object_type)?
            .into_keys()
            .map(|p| (p, Vec::new()))
            .collect();
        let mut nonempty = 0_usize;
        for row in rows {
            let property: String = row.get(0)?;
            if row.get::<i64>(1)? != version {
                return Ok(None);
            }
            let markings: Vec<String> = serde_json::from_str(&row.get::<String>(2)?)?;
            if !markings.is_empty() {
                nonempty = nonempty.saturating_add(1);
            }
            if property != MARKING_OCCURRENCE {
                result.insert(property, markings);
            }
        }
        Ok((nonempty == expected_slots).then_some(result))
    }

    /// Durable classifications of the occurrence/version of one fact.
    pub fn fact_occurrence_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        self.conn.read_snapshot(|| {
            if self.effective_markings(world, object_type, id, version)?.is_none() {
                return Ok(None);
            }
            let table = if version.is_some() { MARKING_VERSION } else { MARKING_CURRENT };
            let version = match version { Some(v) => v, None => self.version(world, object_type, id)? };
            let Some(subject) = marking_subject(self.conn, world, object_type, id)? else {
                return Ok(Some(BTreeSet::new()));
            };
            let encoded: Option<String> = self.conn.query_optional(
                &format!("SELECT \"markings\" FROM \"{table}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 AND \"property\" = ?4 AND \"version\" = ?5"),
                params![world, object_type, subject, MARKING_OCCURRENCE, to_i64(version, "marking snapshot version")?],
                |row| row.get(0),
            )?;
            Ok(Some(match encoded { Some(t) => serde_json::from_str(&t)?, None => BTreeSet::new() }))
        })
    }

    /// Effective identity properties of the requested object type.
    pub fn identity_properties(&self, object_type: &str) -> Result<BTreeSet<String>, CellError> {
        self.model.identity_properties(object_type)
    }

    /// Whether any object version holds a marking label.
    pub fn stores_markings(&self) -> Result<bool, CellError> {
        self.check_live()?;
        for (table, index) in [
            (MARKING_CURRENT, crate::system::MARKING_CURRENT_NONEMPTY),
            (MARKING_VERSION, crate::system::MARKING_VERSION_NONEMPTY),
        ] {
            if self.conn.query_optional(&format!("SELECT 1 FROM \"{table}\" INDEXED BY \"{index}\" WHERE \"markings\" != '[]' LIMIT 1"), params![], |r| r.get::<i64>(0))?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Read the cell's snapshot version `(head_commit_seq, database_revision)`.
    pub fn snapshot_version(&self) -> Result<(u64, Option<(u64, u64)>), CellError> {
        self.check_live()?;
        let revision = match self.read_isolation() {
            crate::engine::ReadIsolation::Revisioned => Some(
                self.database_revision()?
                    .ok_or(CellError::ComputeRefused("object.snapshot_unavailable"))?,
            ),
            crate::engine::ReadIsolation::ExclusiveSynchronous => None,
        };
        Ok((self.head_commit_seq()?, revision))
    }

    /// Read one object as authoritative (current live state).
    pub fn authoritative_object(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<ObjectRecord>, CellError> {
        self.object(world, object_type, id)
    }

    /// The first `limit` objects after `after` of `object_type` (and its subtypes) in key order.
    pub fn list_after(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        let ids = self.type_ids_after(world, object_type, after, limit)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(record) = self.object(world, object_type, &id)? {
                out.push(record);
            }
        }
        Ok(out)
    }

    pub(crate) fn type_ids_after(
        &self,
        world: &str,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<BTreeSet<String>, CellError> {
        self.check_live()?;
        let root = self
            .model
            .tables(object_type)?
            .into_iter()
            .next()
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
        if limit == 0 {
            return Ok(BTreeSet::new());
        }
        let fetch = i64::try_from(limit)
            .unwrap_or(MAX_SAFE_INTEGER)
            .min(MAX_SAFE_INTEGER);
        let types_json = serde_json::to_string(
            &self
                .model
                .object_types()
                .filter(|d| self.model.is_a(d.name.as_str(), object_type))
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
        )?;
        let id_col = quote_identifier(ID_COLUMN);
        let (extra, args): (&str, Vec<SqlValue>) = if let Some(after) = after {
            (
                " AND {id} > ?3 ORDER BY {id} LIMIT ?4",
                vec![world.into(), types_json.into(), after.into(), fetch.into()],
            )
        } else {
            (
                " ORDER BY {id} LIMIT ?3",
                vec![world.into(), types_json.into(), fetch.into()],
            )
        };
        let sql = format!(
            "SELECT {id_col} FROM {} WHERE {} = ?1 AND {} IN (SELECT value FROM json_each(?2)){}",
            quote_identifier(&root.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(TYPE_COLUMN),
            extra.replace("{id}", &id_col),
        );
        self.conn
            .query(&sql, &args)?
            .into_iter()
            .map(|v| SqlRow(v).get(0))
            .collect()
    }
}
