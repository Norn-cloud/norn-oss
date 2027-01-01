use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue as Value;
use norn_projections::ValueEncoding;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, ObjectTable, SCOPE_COLUMN, TYPE_COLUMN, VERSION_COLUMN,
    WORLD_COLUMN, quote_identifier,
};
use serde::{Deserialize, Serialize};

use super::late_markings::SlotMarkings;
use super::{HostReader, decode_row, query_projected, to_i64, to_u64};
use crate::codec::{DecodeContext, ValueOwner};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params, params_ref};
use crate::error::CellError;
use crate::marking_evidence::{EvidenceKey, Snapshot, same_slot};
use crate::system::{
    MARKING_ADOPTION_META, MARKING_CURRENT, MARKING_OCCURRENCE, MARKING_SNAPSHOT, MARKING_SUBJECT,
    MARKING_VERSION, VERSIONS, marking_subject,
};

pub(super) type EffectiveMarkings = BTreeMap<String, Vec<String>>;

pub(super) const SLOT_COLUMNS: [&str; 8] = [
    "m.property",
    "m.version",
    "m.markings",
    "m.world",
    "m.object_type",
    "ms.id",
    "ms.subject",
    "m.subject",
];

pub(crate) const HEADER_COLUMNS: [&str; 9] = [
    "fv.world",
    "fv.object_type",
    "fv.id",
    "fv.version",
    "s.world",
    "s.object_type",
    "s.id",
    "s.version",
    "s.nonempty_slots",
];

pub(super) fn evidence_key(columns: &[SqlValue]) -> Option<EvidenceKey<'_>> {
    let [
        SqlValue::Text(world),
        SqlValue::Text(object_type),
        SqlValue::Text(id),
        SqlValue::Integer(version),
    ] = columns
    else {
        return None;
    };
    Some(EvidenceKey {
        world,
        object_type,
        id,
        version: *version,
    })
}

pub(crate) fn marking_header(
    columns: &[SqlValue],
) -> Option<(EvidenceKey<'_>, EvidenceKey<'_>, usize)> {
    let [_, _, _, _, _, _, _, _, SqlValue::Integer(count)] = columns else {
        return None;
    };
    Some((
        evidence_key(columns.get(..4)?)?,
        evidence_key(columns.get(4..8)?)?,
        usize::try_from(*count).ok()?,
    ))
}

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
        crate::history_selection::storage_root(object_type, self.model.chain(object_type)?)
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
        crate::history_selection::decode_high_water(version, MAX_SAFE_INTEGER)
            .ok_or(CellError::OutOfRange("version"))
    }

    pub fn version(&self, world: &str, object_type: &str, id: &str) -> Result<u64, CellError> {
        self.high_water(world, object_type, id)
    }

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

    fn unmarked_fact_exists(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: u64,
        current: bool,
    ) -> Result<bool, CellError> {
        let v_sql = to_i64(version, "marking snapshot version")?;
        let mut has_marking_slots = false;
        if let Some(subj) = marking_subject(self.conn, world, object_type, id)? {
            let has_any = if current {
                self.conn
                    .query_optional_ref(
                        &format!("SELECT 1 FROM \"{MARKING_CURRENT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"subject\"=?3 LIMIT 1"),
                        params_ref![world, object_type, subj],
                        |r| r.get::<i64>(0),
                    )?
                    .is_some()
            } else {
                self.conn
                    .query_optional_ref(
                        &format!("SELECT 1 FROM \"{MARKING_VERSION}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"subject\"=?3 AND \"version\"=?4 LIMIT 1"),
                        params_ref![world, object_type, subj, v_sql],
                        |r| r.get::<i64>(0),
                    )?
                    .is_some()
            };
            has_marking_slots = has_any;
        }
        let root = self.root_type(object_type)?;
        let persisted_state = self.conn.query_optional_ref(
            &crate::saved_versions::marking_state(),
            params_ref![world, root, id, v_sql, MARKING_ADOPTION_META],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<i64>(1)?,
                    r.get::<Option<String>>(2)?,
                    r.get::<i64>(3)?,
                ))
            },
        )?;
        if let Some((stored_type, commit_seq, Some(adopted_through), current_seq)) = persisted_state
            && let Ok(adopted_through) = adopted_through.parse::<i64>()
        {
            return Ok(stored_type == object_type
                && crate::marking_evidence::legacy_sparse_allowed(
                    commit_seq,
                    adopted_through,
                    current_seq,
                    has_marking_slots,
                ));
        }
        Ok(false)
    }

    pub(crate) fn effective_and_occurrence_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<(SlotMarkings, BTreeSet<String>)>, CellError> {
        self.conn.read_snapshot(|| {
            self.check_live()?;
            let current = version.is_none();
            let version = if let Some(version) = version {
                version
            } else {
                let Some((concrete, _, live_version)) = self.root_row(world, object_type, id)? else {
                    return Ok(None);
                };
                if concrete != object_type || self.version(world, object_type, id)? != live_version {
                    return Ok(None);
                }
                live_version
            };
            if version == 0 {
                return Ok(None);
            }
            let v_sql = to_i64(version, "marking snapshot version")?;
            let requested = EvidenceKey { world, object_type, id, version: v_sql };
            let root = self.root_type(object_type)?;
            let headers = self.conn.query_ref(
                &format!(
                    r#"SELECT {} FROM "{MARKING_SNAPSHOT}" AS s
                       {}
                       WHERE s.world = ?1 AND s.object_type = ?2 AND s.id = ?3
                            AND s.is_current = ?5 AND (?5 = 1 OR s.version = ?4)
                       LIMIT 2"#,
                    HEADER_COLUMNS.join(", "),
                    crate::saved_versions::joined(["s.world", "?6", "s.id", "?4"])
                ),
                params_ref![world, object_type, id, v_sql, i64::from(current), root],
            )?;
            if headers.is_empty() {
                if !self.unmarked_fact_exists(world, object_type, id, version, current)? {
                    return Ok(None);
                }
                let empty: EffectiveMarkings = self
                    .model
                    .effective_property_markings(object_type)?
                    .into_keys()
                    .map(|p| (p, Vec::new()))
                    .collect();
                return Ok(Some((SlotMarkings::new(empty), BTreeSet::new())));
            }
            let [header] = headers.as_slice() else {
                return Ok(None);
            };
            let Some((fact, marked, expected_slots)) = marking_header(header) else {
                return Ok(None);
            };
            let Some(snapshot) = Snapshot::bind_snapshot(requested, fact, marked, expected_slots) else {
                return Ok(None);
            };
            let (table, historical) = if current {
                (MARKING_CURRENT, "")
            } else {
                (
                    MARKING_VERSION,
                    " AND m.version = ?4 AND m.property IN (SELECT value FROM json_each(?5))",
                )
            };
            let sql = format!(
                r#"SELECT {} FROM "{MARKING_SUBJECT}" AS ms
                   JOIN "{table}" AS m ON m.world = ms.world AND m.object_type = ms.object_type AND m.subject = ms.subject
                   WHERE ms.world = ?1 AND ms.object_type = ?2 AND ms.id = ?3{historical}
                   ORDER BY m.property"#,
                SLOT_COLUMNS.join(", ")
            );
            let slots = if current { None } else { Some(self.slot_names(object_type)?) };
            let parameters: &[_] = if current {
                params_ref![world, object_type, id]
            } else {
                params_ref![world, object_type, id, v_sql, slots]
            };
            let rows = self.conn.query_ref(&sql, parameters)?;
            self.decode_marking_slots_with_occurrence(
                requested,
                snapshot,
                rows.into_iter().map(SqlRow),
            )
        })
    }

    fn slot_names(&self, object_type: &str) -> Result<String, CellError> {
        let contract = self.model.query_contract(object_type)?;
        let properties = contract
            .properties
            .iter()
            .map(|property| property.id.as_str());
        let names: Vec<&str> = properties.chain([MARKING_OCCURRENCE]).collect();
        super::batch::bounded_binding(&names)?.ok_or(CellError::OutOfRange("marking slot names"))
    }

    pub fn effective_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<EffectiveMarkings>, CellError> {
        Ok(self
            .field_and_occurrence_markings(world, object_type, id, version)?
            .map(|(fields, _occurrence)| fields))
    }

    pub fn field_and_occurrence_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<(EffectiveMarkings, BTreeSet<String>)>, CellError> {
        self.conn.read_snapshot(|| {
            self.joined_markings(world, object_type, id, version)?
                .map(|(stored, occurrence)| {
                    self.protected_markings(world, object_type, id, version, stored)
                        .map(|fields| (fields, occurrence))
                })
                .transpose()
        })
    }

    pub(super) fn decode_marking_slots_with_occurrence(
        &self,
        requested: EvidenceKey<'_>,
        mut snapshot: Snapshot,
        rows: impl Iterator<Item = SqlRow>,
    ) -> Result<Option<(SlotMarkings, BTreeSet<String>)>, CellError> {
        let declared = self
            .model
            .effective_property_markings(requested.object_type)?;
        let mut result: EffectiveMarkings =
            declared.keys().cloned().map(|p| (p, Vec::new())).collect();
        let mut occ = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for row in rows {
            let property: String = row.get(0)?;
            let [
                _,
                SqlValue::Integer(version),
                _,
                SqlValue::Text(world),
                SqlValue::Text(object_type),
                SqlValue::Text(id),
                SqlValue::Integer(subject),
                SqlValue::Integer(slot_subject),
                ..,
            ] = row.0.as_slice()
            else {
                return Ok(None);
            };
            let stored = EvidenceKey {
                world,
                object_type,
                id,
                version: *version,
            };
            if !same_slot(requested, stored, *subject, *slot_subject)
                || !seen.insert(property.clone())
                || (property != MARKING_OCCURRENCE && !declared.contains_key(&property))
            {
                return Ok(None);
            }
            let markings: Vec<String> = serde_json::from_str(&row.get::<String>(2)?)?;
            let Some(next) = snapshot.accept_slot(row.get::<i64>(1)?, !markings.is_empty()) else {
                return Ok(None);
            };
            snapshot = next;
            if property == MARKING_OCCURRENCE {
                occ.extend(markings);
            } else {
                result.insert(property, markings);
            }
        }
        let result = SlotMarkings::new(result);
        Ok(snapshot.is_complete().then_some((result, occ)))
    }

    pub fn fact_occurrence_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        Ok(self
            .joined_markings(world, object_type, id, version)?
            .map(|(_, occ)| occ))
    }

    pub fn identity_properties(&self, object_type: &str) -> Result<BTreeSet<String>, CellError> {
        self.model.identity_properties(object_type)
    }

    pub fn applies_markings(&self) -> Result<bool, CellError> {
        Ok(self.model.declares_markings() || self.stores_markings()?)
    }

    fn stores_markings(&self) -> Result<bool, CellError> {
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

    pub fn authoritative_object(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Option<ObjectRecord>, CellError> {
        let Some(row) = self.object(world, object_type, id)? else {
            return Ok(None);
        };
        Ok((!self.observation_is_quarantined(world, &row)?).then_some(row))
    }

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
        let fetch = i64::try_from(limit)
            .unwrap_or(MAX_SAFE_INTEGER)
            .min(MAX_SAFE_INTEGER);
        let (extra, more): (&str, Vec<SqlValue>) = match after {
            _ if limit == 0 => return Ok(BTreeSet::new()),
            Some(after) => (
                " AND {id} > ?3 ORDER BY {id} LIMIT ?4",
                vec![after.into(), fetch.into()],
            ),
            None => (" ORDER BY {id} LIMIT ?3", vec![fetch.into()]),
        };
        self.type_ids(world, object_type, extra, more)
    }

    pub(crate) fn last_type_id(
        &self,
        world: &str,
        object_type: &str,
    ) -> Result<Option<String>, CellError> {
        let last = " ORDER BY {id} DESC LIMIT 1";
        let ids: BTreeSet<String> = self.type_ids(world, object_type, last, Vec::new())?;
        Ok(ids.into_iter().next())
    }

    fn type_ids(
        &self,
        world: &str,
        object_type: &str,
        extra: &str,
        more: Vec<SqlValue>,
    ) -> Result<BTreeSet<String>, CellError> {
        self.check_live()?;
        let root = self
            .model
            .tables(object_type)?
            .into_iter()
            .next()
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
        let types_json = serde_json::to_string(
            &self
                .model
                .object_types()
                .filter(|d| self.model.is_a(d.name.as_str(), object_type))
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
        )?;
        let id_col = quote_identifier(ID_COLUMN);
        let args: Vec<SqlValue> = [world.into(), types_json.into()]
            .into_iter()
            .chain(more)
            .collect();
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
