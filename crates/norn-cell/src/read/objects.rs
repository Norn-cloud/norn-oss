//! Point object, identity, marking, and quantity reads.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue as Value;
use norn_projections::ValueEncoding;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, ObjectTable, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN,
    WORLD_COLUMN, quote_identifier,
};
use serde::{Deserialize, Serialize};

use super::{StoreReader, decode_row, query_projected, to_i64, to_u64};
use crate::codec::{DecodeContext, ValueOwner};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::system::{
    MARKING_CURRENT, MARKING_OCCURRENCE, MARKING_SNAPSHOT, MARKING_SUBJECT, MARKING_VERSION,
    VERSIONS, marking_subject,
};

pub(super) type EffectiveMarkings = BTreeMap<String, Vec<String>>;

const MAX_MARKING_SUMMARY_VARIANTS: usize = 4_096;
/// Bound on historical fact versions scanned per concrete type to prove
/// classification completeness; exceeding this bound fails closed.
const MAX_HISTORY_COMPLETENESS_SCAN: i64 = 10_000;

/// One grouped or filtered question path that holds (or cannot be proved free
/// of) a marking label in the evaluated world (PRIVACY-4, S2 /#1559).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkedQuestionPath {
    /// A historical question reads retained versions where at least one
    /// current, past or deleted version of this path's property holds a label.
    History {
        /// JSON pointer into the question or metric definition.
        pointer: String,
    },
    /// A live row of this path's property holds a label, or its marking
    /// summary could not be proved complete (fail closed).
    Live {
        /// JSON pointer into the question or metric definition.
        pointer: String,
    },
}

/// One object as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRecord {
    /// The concrete object type.
    pub object_type: String,
    /// The object id.
    pub id: String,
    /// The tenant scope.
    pub scope: String,
    /// The owner version (`+1` per write; a recreate continues after the
    /// highest version the id ever had).
    pub version: u64,
    /// Every stored property (inherited ones included), by property id.
    pub values: BTreeMap<String, Value>,
}

/// Count the objects of one concrete type in `root_table` whose current version
/// has a verified `_norn_marking_snapshot` marker whose `nonempty_slots` pin
/// matches the exact count of non-empty current rows at that version (and zero
/// stale-version rows for that subject). Streams in PK order: no correlated
/// subquery and no temp B-tree.
pub(super) fn marking_snapshot_rows_sql(root_table: &str) -> String {
    format!(
        "SELECT COUNT(*) FROM ( \
           SELECT o.{id} FROM {root} AS o \
           JOIN \"{MARKING_SNAPSHOT}\" AS s \
             ON s.\"world\" = o.{world} AND s.\"object_type\" = o.{ty} AND s.\"id\" = o.{id} \
            AND s.\"version\" = o.{version} AND s.\"is_current\" = 1 \
           LEFT JOIN \"{MARKING_SUBJECT}\" AS ms \
             ON ms.\"world\" = s.\"world\" AND ms.\"object_type\" = s.\"object_type\" AND ms.\"id\" = s.\"id\" \
           LEFT JOIN \"{MARKING_CURRENT}\" AS m \
             ON m.\"world\" = s.\"world\" AND m.\"object_type\" = s.\"object_type\" AND m.\"subject\" = ms.\"subject\" \
           WHERE o.{world} = ?1 AND o.{ty} = ?2 \
           GROUP BY o.{id}, s.\"version\", s.\"nonempty_slots\" \
           HAVING typeof(s.\"nonempty_slots\") = 'integer' AND s.\"nonempty_slots\" >= 0 \
              AND SUM(CASE WHEN m.\"property\" IS NOT NULL AND m.\"version\" != s.\"version\" THEN 1 ELSE 0 END) = 0 \
              AND SUM(CASE WHEN m.\"property\" IS NOT NULL AND m.\"version\" = s.\"version\" AND m.\"markings\" != '[]' THEN 1 ELSE 0 END) = s.\"nonempty_slots\" \
         )",
        root = quote_identifier(root_table),
        world = quote_identifier(WORLD_COLUMN),
        ty = quote_identifier(TYPE_COLUMN),
        id = quote_identifier(ID_COLUMN),
        version = quote_identifier(VERSION_COLUMN),
    )
}

impl<'a, E: SqlEngine> StoreReader<'a, E> {
    /// Read one exact current quantity head from this trusted store boundary.
    ///
    /// # Errors
    /// SQL or stored-value errors.
    pub fn quantity_balance(
        &self,
        world: &str,
        ledger: &str,
        key: &norn_kernel::quantity::QuantityKey,
    ) -> Result<norn_kernel::quantity::QuantityBalance, CellError> {
        self.check_live()?;
        crate::quantity::balance(self.conn, world, ledger, key)
    }

    /// Read the ledger ordering revision, independent of balance CAS.
    ///
    /// # Errors
    /// SQL or stored-version errors.
    pub fn quantity_version(&self, world: &str, ledger: &str) -> Result<u64, CellError> {
        self.check_live()?;
        crate::quantity::version(self.conn, world, ledger)
    }

    /// Read the complete balance CAS set for a quantity intent.
    ///
    /// # Errors
    /// Invalid intent, missing state or storage errors.
    pub fn quantity_balance_versions(
        &self,
        world: &str,
        request: &norn_ir::quantity_ledger::QuantityRequest,
    ) -> Result<Vec<norn_ir::quantity_ledger::QuantityBalanceVersion>, CellError> {
        self.check_live()?;
        crate::quantity::balance_versions(self.conn, world, request)
    }

    /// Verified persisted cell clock, including ordinary and definition commits.
    ///
    /// # Errors
    /// Corruption or storage errors.
    pub fn clock_floor(&self) -> Result<u64, CellError> {
        self.check_live()?;
        crate::quantity::clock_floor(self.conn)
    }

    /// Read one complete, pinned reservation and its status.
    ///
    /// # Errors
    /// SQL or decoding errors.
    pub fn quantity_reservation(
        &self,
        world: &str,
        ledger: &str,
        id: &str,
    ) -> Result<Option<norn_kernel::quantity::QuantityReservation>, CellError> {
        self.check_live()?;
        crate::quantity::reservation(self.conn, world, ledger, id)
    }

    /// Read an append-only posting and its linked reversal identity.
    ///
    /// # Errors
    /// SQL or decoding errors.
    pub fn quantity_posting(
        &self,
        world: &str,
        ledger: &str,
        id: &str,
    ) -> Result<Option<norn_kernel::quantity::QuantityPosting>, CellError> {
        self.check_live()?;
        crate::quantity::posting(self.conn, world, ledger, id)
    }

    /// The root row of object `id` through `object_type`'s root table:
    /// concrete type, scope, version.
    pub(crate) fn root_row(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<(String, String, u64)>, CellError> {
        self.check_live()?;
        let tables = self.model.tables(object_type)?;
        let Some(root) = tables.first() else {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        };
        let sql = format!(
            "SELECT {}, {}, {} FROM {} WHERE {} = ?1 AND {} = ?2",
            quote_identifier(TYPE_COLUMN),
            quote_identifier(SCOPE_COLUMN),
            quote_identifier(VERSION_COLUMN),
            quote_identifier(&root.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        let row: Option<(String, String, i64)> =
            self.conn.query_optional(&sql, params![world, id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        row.map(|(concrete, scope, version)| Ok((concrete, scope, to_u64(version, "version")?)))
            .transpose()
    }

    /// The stored properties of one table's row of object `id`.
    pub(crate) fn read_row(
        &self,
        table: &ObjectTable,
        world: &str,
        id: &str,
        owner: ValueOwner<'_>,
    ) -> Result<BTreeMap<String, Value>, CellError> {
        let mut columns: Vec<(&str, bool)> = table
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
        if columns.is_empty() {
            return Ok(BTreeMap::new());
        }
        let suffix = format!(
            "FROM {} WHERE {} = ?1 AND {} = ?2",
            quote_identifier(&table.table),
            quote_identifier(WORLD_COLUMN),
            quote_identifier(ID_COLUMN),
        );
        match query_projected(
            self.conn,
            &table.table,
            &columns,
            &suffix,
            params![world, id],
        )?
        .into_iter()
        .next()
        {
            Some(values) => {
                let row = SqlRow(values);
                decode_row(
                    DecodeContext {
                        model: self.model,
                        owner,
                    },
                    &table.table,
                    &table.columns,
                    table.has_overflow,
                    &row,
                    0,
                )
            }
            None => Err(CellError::CorruptValue {
                table: table.table.clone(),
                column: ID_COLUMN.to_owned(),
            }),
        }
    }

    /// The root type of `object_type`'s hierarchy.
    pub(crate) fn root_type(&self, object_type: &str) -> Result<&'a str, CellError> {
        self.check_live()?;
        self.model
            .chain(object_type)?
            .first()
            .map(String::as_str)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))
    }

    /// Resolve interface identities in the requested world; missing identities
    /// require a conservative lookup across verified indexed roots for that key.
    pub(crate) fn source_dispute_roots(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
    ) -> Result<Option<Vec<String>>, CellError> {
        match self.root_type(object_type) {
            Ok(root) => return Ok(Some(vec![root.to_owned()])),
            Err(CellError::UnknownObjectType(_))
                if self
                    .model
                    .interfaces()
                    .any(|interface| interface.name.as_str() == object_type) => {}
            Err(error) => return Err(error),
        }
        let candidates = self
            .model
            .object_types()
            .filter(|definition| self.model.is_a(definition.name.as_str(), object_type))
            .map(|definition| self.root_type(definition.name.as_str()).map(str::to_owned))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let mut roots = Vec::new();
        for root in candidates {
            if self
                .root_row(world, &root, key)?
                .is_some_and(|(concrete, _scope, _version)| self.model.is_a(&concrete, object_type))
            {
                roots.push(root);
            }
        }
        Ok((!roots.is_empty()).then_some(roots))
    }

    /// The highest version ever assigned to `id` in `object_type`'s
    /// hierarchy (`0` if none).
    pub(crate) fn high_water(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<u64, CellError> {
        self.check_live()?;
        let version: Option<i64> = self.conn.query_optional(
            &format!(
                "SELECT \"version\" FROM \"{VERSIONS}\" WHERE \"world\" = ?1 AND \"root_type\" = ?2 AND \"id\" = ?3"
            ),
            params![world, self.root_type(object_type)?, id],
            |row| row.get(0),
        )?;
        version.map_or(Ok(0), |version| to_u64(version, "version"))
    }

    /// Locate the retained high-water row for an object identity in `world`.
    ///
    /// The rowid is an opaque, cell-local locator for short-lived references.
    /// Cell commits preserve it across version updates, deletion, and
    /// recreation. Callers should verify the resolved identity before using
    /// a retained locator. An object's high-water row remains after deletion.
    ///
    /// # Errors
    /// Unknown object type; SQL engine errors; rowids outside the portable
    /// integer range.
    pub fn identity_locator(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<u64>, CellError> {
        self.check_live()?;
        let rowid: Option<i64> = self.conn.query_optional(
            &format!(
                "SELECT rowid FROM \"{VERSIONS}\" WHERE \"world\" = ?1 AND \"root_type\" = ?2 AND \"id\" = ?3"
            ),
            params![world, self.root_type(object_type)?, id],
            |row| row.get(0),
        )?;
        rowid
            .map(|rowid| to_u64(rowid, "identity rowid"))
            .transpose()
    }

    /// Resolve a cell-local high-water row locator to its identity key.
    ///
    /// # Errors
    /// Unknown object type; SQL engine errors; locators outside the portable
    /// integer range.
    pub fn identity_at_locator(
        &self,
        world: &str,
        object_type: &str,
        locator: u64,
    ) -> Result<Option<String>, CellError> {
        self.check_live()?;
        let locator = to_i64(locator, "identity rowid")?;
        self.conn.query_optional(
            &format!(
                "SELECT \"id\" FROM \"{VERSIONS}\" WHERE rowid = ?1 AND \"world\" = ?2 AND \"root_type\" = ?3"
            ),
            params![locator, world, self.root_type(object_type)?],
            |row| row.get(0),
        )
    }

    /// The compare-and-swap version of object `id` as `object_type`: the
    /// highest version ever assigned to `id` in the type hierarchy, `0` if
    /// never written. Every write allocates one past it, so it is monotonic
    /// per `(object_type, id)` across deletes, recreates, and subtype changes
    /// (a write elsewhere in the hierarchy may advance it, never lower it).
    ///
    /// # Errors
    ///
    /// Unknown type; SQL engine errors.
    pub fn version(&self, world: &str, object_type: &str, id: &str) -> Result<u64, CellError> {
        self.high_water(world, object_type, id)
    }

    /// The object `id` of `object_type` (or of a subtype) in `world`.
    ///
    /// # Errors
    ///
    /// Unknown type; SQL engine or decode errors.
    pub fn object(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<ObjectRecord>, CellError> {
        self.conn
            .read_snapshot(|| self.object_in_snapshot(world, object_type, id))
    }

    fn object_in_snapshot(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<ObjectRecord>, CellError> {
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
    }

    /// Durable effective markings for one current object (`version=None`)
    /// or one immutable fact-version snapshot (`Some(version)`). A missing
    /// or incomplete snapshot returns `None`; API projections must fail
    /// closed instead of treating it as unmarked.
    ///
    /// # Errors
    /// Unknown object type, malformed stored JSON, or a SQL-engine error.
    pub fn effective_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        self.conn
            .read_snapshot(|| self.effective_markings_in_snapshot(world, object_type, id, version))
    }

    fn effective_markings_in_snapshot(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        self.check_live()?;
        let current = version.is_none();
        let version = match version {
            Some(version) => version,
            None => self.version(world, object_type, id)?,
        };
        if version == 0 {
            return Ok(None);
        }
        let version_sql = to_i64(version, "marking snapshot version")?;
        let marked_snapshot: Option<(i64, i64)> = if current {
            self.conn.query_optional(
                &format!(
                    "SELECT \"version\", \"nonempty_slots\" FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"is_current\" = 1"
                ),
                params![world, object_type, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        } else {
            self.conn.query_optional(
                &format!(
                    "SELECT \"version\", \"nonempty_slots\" FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"id\" = ?3 AND \"version\" = ?4 AND \"is_current\" = 0"
                ),
                params![world, object_type, id, version_sql],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        };
        let Some((marked_version, expected_slots)) = marked_snapshot else {
            return Ok(None);
        };
        let Ok(expected_slots) = usize::try_from(expected_slots) else {
            return Ok(None);
        };
        if marked_version != version_sql {
            return Ok(None);
        }
        let rows = if let Some(subject) = marking_subject(self.conn, world, object_type, id)? {
            if current {
                let sql = format!(
                    "SELECT \"property\", \"version\", \"markings\" FROM \"{MARKING_CURRENT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 ORDER BY \"property\""
                );
                self.conn
                    .query(&sql, params![world, object_type, subject])?
            } else {
                let sql = format!(
                    "SELECT \"property\", \"version\", \"markings\" FROM \"{MARKING_VERSION}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 AND \"version\" = ?4 ORDER BY \"property\""
                );
                self.conn
                    .query(&sql, params![world, object_type, subject, version_sql])?
            }
        } else {
            Vec::new()
        };
        self.decode_marking_slots(
            object_type,
            version_sql,
            expected_slots,
            rows.into_iter().map(SqlRow),
        )
    }

    pub(super) fn decode_marking_slots(
        &self,
        object_type: &str,
        version: i64,
        expected_slots: usize,
        rows: impl Iterator<Item = SqlRow>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        // A matching sparse snapshot pin proves that omitted slots are empty.
        let mut result: EffectiveMarkings = self
            .model
            .effective_property_markings(object_type)?
            .into_keys()
            .map(|property| (property, Vec::new()))
            .collect();
        let mut nonempty_observed = 0_usize;
        for row in rows {
            let property: String = row.get(0)?;
            if row.get::<i64>(1)? != version {
                return Ok(None);
            }
            let encoded: String = row.get(2)?;
            let markings: Vec<String> = serde_json::from_str(&encoded).map_err(CellError::Json)?;
            if !markings.is_empty() {
                nonempty_observed = nonempty_observed.saturating_add(1);
            }
            if property != MARKING_OCCURRENCE {
                result.insert(property, markings);
            }
        }
        Ok((nonempty_observed == expected_slots).then_some(result))
    }

    /// Durable classifications of the occurrence/version of one fact,
    /// independent of its unchanged property values. Missing snapshot markers
    /// return `None` and must fail closed; under sparse markings, a
    /// verified snapshot with no stored occurrence row represents the empty set.
    ///
    /// # Errors
    /// Unknown type, malformed marking JSON, or a SQL-engine error.
    pub fn fact_occurrence_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        self.conn.read_snapshot(|| {
            self.fact_occurrence_markings_in_snapshot(world, object_type, id, version)
        })
    }

    fn fact_occurrence_markings_in_snapshot(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        if self
            .effective_markings(world, object_type, id, version)?
            .is_none()
        {
            return Ok(None);
        }
        let table = if version.is_some() {
            MARKING_VERSION
        } else {
            MARKING_CURRENT
        };
        let version = match version {
            Some(version) => version,
            None => self.version(world, object_type, id)?,
        };
        let Some(subject) = marking_subject(self.conn, world, object_type, id)? else {
            return Ok(Some(BTreeSet::new()));
        };
        let encoded: Option<String> = self.conn.query_optional(
            &format!(
                "SELECT \"markings\" FROM \"{table}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"subject\" = ?3 AND \"property\" = ?4 AND \"version\" = ?5"
            ),
            params![world, object_type, subject, MARKING_OCCURRENCE, to_i64(version, "marking snapshot version")?],
            |row| row.get(0),
        )?;
        match encoded {
            Some(encoded) => Ok(Some(
                serde_json::from_str(&encoded).map_err(CellError::Json)?,
            )),
            None => Ok(Some(BTreeSet::new())),
        }
    }

    /// Union markings over every live row of one property in an object
    /// hierarchy. Returns `None` if any current fact lacks a complete
    /// snapshot or if the summary exceeds its bound, so callers can refuse a
    /// filter/sort that would otherwise inspect raw classified values.
    ///
    /// # Errors
    /// Unknown type, malformed marking JSON, or a SQL-engine error.
    pub fn property_marking_summary(
        &self,
        world: &str,
        object_type: &str,
        property: &str,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        self.check_live()?;
        let tables = self.model.tables(object_type)?;
        let Some(root) = tables.first() else {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        };
        let concrete_types = self
            .model
            .object_types()
            .filter(|definition| self.model.is_a(definition.name.as_str(), object_type))
            .map(|definition| definition.name.as_str().to_owned())
            .collect::<Vec<_>>();
        let mut labels = BTreeSet::new();
        for concrete_type in concrete_types {
            let actual: i64 = self
                .conn
                .query_optional(
                    &format!(
                        "SELECT COUNT(*) FROM {} WHERE {} = ?1 AND {} = ?2",
                        quote_identifier(&root.table),
                        quote_identifier(WORLD_COLUMN),
                        quote_identifier(TYPE_COLUMN),
                    ),
                    params![world, concrete_type],
                    |row| row.get(0),
                )?
                .ok_or_else(|| {
                    CellError::Engine("object count query returned no row".to_owned())
                })?;
            let snapshots: i64 = self
                .conn
                .query_optional(
                    &marking_snapshot_rows_sql(&root.table),
                    params![world, concrete_type],
                    |row| row.get(0),
                )?
                .ok_or_else(|| {
                    CellError::Engine("marking snapshot count query returned no row".to_owned())
                })?;
            if actual != snapshots
                || (actual > 0
                    && !self
                        .model
                        .effective_property_markings(&concrete_type)?
                        .contains_key(property))
            {
                return Ok(None);
            }
            let variants = self.conn.query(
                &format!(
                    "SELECT DISTINCT \"markings\" FROM \"{MARKING_CURRENT}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"property\" = ?3 AND \"markings\" != '[]' LIMIT ?4"
                ),
                params![
                    world,
                    concrete_type,
                    property,
                    i64::try_from(MAX_MARKING_SUMMARY_VARIANTS + 1)
                        .map_err(|_conversion_error| {
                            CellError::OutOfRange("marking summary variant limit")
                        })?,
                ],
            )?;
            if variants.len() > MAX_MARKING_SUMMARY_VARIANTS {
                return Ok(None);
            }
            for variant in variants {
                let encoded: String = SqlRow(variant).get(0)?;
                labels.extend(
                    serde_json::from_str::<Vec<String>>(&encoded).map_err(CellError::Json)?,
                );
            }
        }
        Ok(Some(labels))
    }

    /// Whether any version, current, past or deleted, of `object_type` or a
    /// subtype in `world` holds a label on `property`. A question
    /// that reads history groups or filters on retained values, which the
    /// live [`Self::property_marking_summary`] does not see once a row is
    /// deleted or relabelled. One seek of the partial nonempty version index
    /// per concrete type, which `INDEXED BY` holds to: a plan that could not
    /// use it fails, never scans.
    ///
    /// # Errors
    /// Unknown type or a SQL-engine error.
    pub fn property_history_marked(
        &self,
        world: &str,
        object_type: &str,
        property: &str,
    ) -> Result<bool, CellError> {
        self.check_live()?;
        if self.model.tables(object_type)?.is_empty() {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        }
        for definition in self.model.object_types() {
            let concrete_type = definition.name.as_str();
            if !self.model.is_a(concrete_type, object_type) {
                continue;
            }
            let held: Option<i64> = self.conn.query_optional(
                &format!(
                    "SELECT 1 FROM \"{MARKING_VERSION}\" INDEXED BY \"{}\" WHERE \"world\" = ?1 AND \"object_type\" = ?2 AND \"property\" = ?3 AND \"markings\" != '[]' LIMIT 1",
                    crate::system::MARKING_VERSION_NONEMPTY
                ),
                params![world, concrete_type, property],
                |row| row.get(0),
            )?;
            if held.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Effective identity properties of the requested object type. These
    /// components can be embedded directly in the opaque public key.
    ///
    /// # Errors
    /// The object type is not in the model.
    pub fn identity_properties(&self, object_type: &str) -> Result<BTreeSet<String>, CellError> {
        self.model.identity_properties(object_type)
    }

    /// Names of all effective properties used to fail closed when an older
    /// or incomplete marking snapshot cannot prove their classification.
    ///
    /// # Errors
    /// The object type is not in the model.
    pub fn marking_property_names(&self, object_type: &str) -> Result<BTreeSet<String>, CellError> {
        Ok(self
            .model
            .effective_property_markings(object_type)?
            .into_keys()
            .collect())
    }

    /// Whether any object version, current or past, holds a marking label.
    /// A cell that holds none serves every field as itself whatever its
    /// catalog; one that holds any projects them, and a label its catalog
    /// does not resolve withholds its field (S2, S3). A declassified
    /// current label leaves the labels of the versions before it, so both
    /// tables count. One probe of each partial nonempty index, which
    /// `INDEXED BY` holds to: a plan that could not use it fails, never scans.
    ///
    /// # Errors
    /// SQL errors.
    pub fn stores_markings(&self) -> Result<bool, CellError> {
        self.check_live()?;
        for (table, index) in [
            (MARKING_CURRENT, crate::system::MARKING_CURRENT_NONEMPTY),
            (MARKING_VERSION, crate::system::MARKING_VERSION_NONEMPTY),
        ] {
            let held: Option<i64> = self.conn.query_optional(
                &format!(
                    "SELECT 1 FROM \"{table}\" INDEXED BY \"{index}\" WHERE \"markings\" != '[]' LIMIT 1"
                ),
                params![],
                |row| row.get(0),
            )?;
            if held.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Read the cell's snapshot version `(head_commit_seq, database_revision)`.
    /// Fails closed if a [`crate::engine::ReadIsolation::Revisioned`] engine
    /// cannot supply a database revision.
    ///
    /// # Errors
    /// Backend revision-read failures or an unavailable snapshot revision.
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

    /// Whether any object type in the active model declares a property marking.
    pub(super) fn model_declares_markings(&self) -> bool {
        self.model.object_types().any(|definition| {
            self.model
                .effective_property_markings(definition.name.as_str())
                .is_ok_and(|markings| markings.values().any(|labels| !labels.is_empty()))
        })
    }

    /// Whether the active retained definition set declares any marking in its
    /// catalog (independently of `Model` property declarations). Strictly
    /// decodes every retained entity payload so malformed marking catalogs fail
    /// closed rather than falling through to the fast path.
    pub(super) fn has_retained_marking_catalog(&self) -> Result<bool, CellError> {
        let version = self.active_definitions_version()?;
        let Some(set) = self.installed_definitions(version)? else {
            return Ok(false);
        };
        let norn_ir::RuntimeValue::Array(sources) =
            norn_ir::RuntimeValue::from_json_text(&set.canonical_set)
                .map_err(|error| CellError::Engine(format!("retained definitions: {error}")))?
        else {
            return Err(CellError::Engine(
                "retained definitions must be an artifact array".to_owned(),
            ));
        };
        let artifacts = sources
            .iter()
            .map(norn_ir::runtime::decode::<norn_ir::ArtifactEnvelope>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| CellError::Engine(format!("retained definitions: {error}")))?;
        let mut found = false;
        for artifact in artifacts
            .iter()
            .filter(|artifact| artifact.kind() == norn_ir::ArtifactKind::Entity)
        {
            let root: norn_ir::EntityRoot = serde_json::to_value(artifact.payload.to_json_value())
                .and_then(serde_json::from_value)
                .map_err(|error| {
                    CellError::Engine(format!(
                        "retained entity payload {}: {error}",
                        artifact.artifact_id
                    ))
                })?;
            if let norn_ir::EntityRoot::V2Markings(catalog) = root
                && !catalog.markings.is_empty()
            {
                found = true;
            }
        }
        Ok(found)
    }

    /// Whether any non-tombstone historical version of `object_type` (or a
    /// subtype) in `world` lacks an immutable marking snapshot or a property
    /// marking row for `property` (fail closed when historical classification
    /// evidence is missing or the indexed root range exceeds the history
    /// completeness scan bound, c).
    ///
    /// # Errors
    /// Unknown type or a SQL-engine error.
    pub fn property_history_unclassified(
        &self,
        world: &str,
        object_type: &str,
        property: &str,
    ) -> Result<bool, CellError> {
        self.check_live()?;
        if self.model.tables(object_type)?.is_empty() {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        }
        // Bound the entire indexed `(world, root_type)` primary-key range so
        // sibling subtypes cannot force an unbounded scan before LIMIT triggers.
        let bound_sql = format!(
            "SELECT COUNT(*) FROM ( \
               SELECT 1 FROM \"{fv}\" \
               WHERE \"world\" = ?1 AND \"root_type\" = ?2 \
               LIMIT ?3 \
             )",
            fv = crate::system::FACT_VALUES,
        );
        let sql = format!(
            "SELECT 1 FROM \"{fv}\" AS fv \
             LEFT JOIN \"{snap}\" AS s \
               ON s.\"world\" = fv.\"world\" AND s.\"object_type\" = fv.\"object_type\" \
              AND s.\"id\" = fv.\"id\" AND s.\"version\" = fv.\"version\" AND s.\"is_current\" = 0 \
             LEFT JOIN \"{subj}\" AS ms \
               ON ms.\"world\" = s.\"world\" AND ms.\"object_type\" = s.\"object_type\" AND ms.\"id\" = s.\"id\" \
             LEFT JOIN ( \
               SELECT mv.\"subject\" AS \"subject\", mv.\"version\" AS \"version\", COUNT(*) AS \"cnt\" \
               FROM \"{ver}\" AS mv INDEXED BY \"{ver_idx}\" \
               WHERE mv.\"world\" = ?1 AND mv.\"object_type\" = ?3 AND mv.\"markings\" != '[]' \
               GROUP BY mv.\"subject\", mv.\"version\" \
             ) AS c \
               ON c.\"subject\" = ms.\"subject\" AND c.\"version\" = s.\"version\" \
             WHERE fv.\"world\" = ?1 AND fv.\"root_type\" = ?2 AND fv.\"object_type\" = ?3 \
               AND json_type(fv.\"snapshot\", '$.values') = 'object' \
               AND ( \
                 s.\"nonempty_slots\" IS NULL \
                 OR typeof(s.\"nonempty_slots\") != 'integer' \
                 OR s.\"nonempty_slots\" < 0 \
                 OR COALESCE(c.\"cnt\", 0) != s.\"nonempty_slots\" \
               ) \
             LIMIT 1",
            fv = crate::system::FACT_VALUES,
            snap = MARKING_SNAPSHOT,
            subj = MARKING_SUBJECT,
            ver = MARKING_VERSION,
            ver_idx = crate::system::MARKING_VERSION_NONEMPTY,
        );
        let any_history_sql = format!(
            "SELECT 1 FROM \"{fv}\" AS fv \
             WHERE fv.\"world\" = ?1 AND fv.\"root_type\" = ?2 AND fv.\"object_type\" = ?3 \
               AND json_type(fv.\"snapshot\", '$.values') = 'object' \
             LIMIT 1",
            fv = crate::system::FACT_VALUES,
        );
        let mut checked_roots = BTreeSet::new();
        for definition in self.model.object_types() {
            let concrete_type = definition.name.as_str();
            if !self.model.is_a(concrete_type, object_type) {
                continue;
            }
            let root = self.root_type(concrete_type)?;
            if checked_roots.insert(root.to_owned()) {
                let observed: i64 = self
                    .conn
                    .query_optional(
                        &bound_sql,
                        params![world, root, MAX_HISTORY_COMPLETENESS_SCAN.saturating_add(1)],
                        |row| row.get(0),
                    )?
                    .ok_or_else(|| {
                        CellError::Engine(
                            "history completeness bound query returned no row".to_owned(),
                        )
                    })?;
                if observed > MAX_HISTORY_COMPLETENESS_SCAN {
                    return Ok(true);
                }
            }
            let query = if self
                .model
                .effective_property_markings(concrete_type)?
                .contains_key(property)
            {
                &sql
            } else {
                &any_history_sql
            };
            let missing: Option<i64> =
                self.conn
                    .query_optional(query, params![world, root, concrete_type], |row| row.get(0))?;
            if missing.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
