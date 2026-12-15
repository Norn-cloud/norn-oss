//! ID-UNIQUE-1: bounded normalized-key equality and subtype key sync in the shared store transaction.

use std::collections::BTreeMap;

use norn_checker::{EffectiveKey, EffectiveKind, EffectiveObjectType};
use norn_ir::{PropertyId, PropertyType};
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SCOPE_COLUMN, ValueEncoding, WORLD_COLUMN, quote_identifier,
};
use norn_projections::{ObjectTable, PropertyColumn, SubtypeKeyTable};

use crate::codec::decode;
use crate::engine::{SqlEngine, SqlValue, params};
use crate::read::read_projection;
use crate::{CellError, HostReader, Model};

const MAX_ROWS: usize = 4096;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_STEPS: usize = 16;

pub(crate) mod subtype {
    use super::{
        CellError, ID_COLUMN, Model, ObjectTable, PropertyColumn, PropertyId, SCOPE_COLUMN,
        SqlEngine, SubtypeKeyTable, WORLD_COLUMN, params, quote_identifier,
    };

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
            for t in tables.iter().filter(|t| t.table != owner.table) {
                from.push(format!(
                    " CROSS JOIN {} ON {} = {} AND {} = {}",
                    quote_identifier(&t.table),
                    qualified(owner, WORLD_COLUMN),
                    qualified(t, WORLD_COLUMN),
                    qualified(owner, ID_COLUMN),
                    qualified(t, ID_COLUMN),
                ));
            }
            Ok(Self {
                owner,
                tables,
                from: from.concat(),
            })
        }

        pub(crate) fn system(&self, col: &str) -> String {
            qualified(self.owner, col)
        }

        pub(crate) fn property_from(
            &self,
            id: &PropertyId,
            owner_ref: &str,
        ) -> Option<(&'a PropertyColumn, String)> {
            self.tables.iter().find_map(|&t| {
                let col = t.columns.iter().find(|c| c.property == *id)?;
                let phys = col.column.as_deref()?;
                let expr = if t.table == self.owner.table {
                    format!("{owner_ref}.{}", quote_identifier(phys))
                } else {
                    qualified(t, phys)
                };
                Some((col, expr))
            })
        }

        pub(crate) fn property(&self, id: &PropertyId) -> Option<(&'a PropertyColumn, String)> {
            self.property_from(id, &quote_identifier(&self.owner.table))
        }

        pub(crate) fn physical_key(&self, key: &SubtypeKeyTable) -> Result<String, CellError> {
            let mut cols: Vec<_> = [WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN]
                .into_iter()
                .map(|c| self.system(c))
                .collect();
            for col in &key.columns {
                cols.push(self.property(&col.property).ok_or_else(missing_column)?.1);
            }
            Ok(format!("SELECT {} FROM {}", cols.join(", "), self.from))
        }
    }

    fn qualified(t: &ObjectTable, col: &str) -> String {
        format!("{}.{}", quote_identifier(&t.table), quote_identifier(col))
    }

    pub(super) fn missing_column() -> CellError {
        CellError::Encoding("identity component has no physical column".into())
    }

    fn key_cols(key: &SubtypeKeyTable) -> impl Iterator<Item = &str> {
        key.columns.iter().filter_map(|c| c.column.as_deref())
    }

    pub(crate) fn insert_prefix(key: &SubtypeKeyTable) -> String {
        let cols: Vec<_> = [WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN]
            .into_iter()
            .chain(key_cols(key))
            .map(quote_identifier)
            .collect();
        format!(
            "INSERT INTO {} ({})",
            quote_identifier(&key.table),
            cols.join(", ")
        )
    }

    pub(crate) fn sync<E: SqlEngine>(
        e: &E,
        model: &Model,
        tables: &[&ObjectTable],
        world: &str,
        id: &str,
    ) -> Result<(), CellError> {
        for &owner in tables.iter().filter(|t| !t.subtype_keys.is_empty()) {
            let rows = KeyRows::new(model, owner, true)?;
            for key in &owner.subtype_keys {
                let assigns: Vec<_> = std::iter::once(SCOPE_COLUMN)
                    .chain(key_cols(key))
                    .map(|n| {
                        let q = quote_identifier(n);
                        format!("{q} = excluded.{q}")
                    })
                    .collect();
                e.execute(
                    &format!(
                        "{} {} WHERE {} = ?1 AND {} = ?2 ON CONFLICT ({}, {}) DO UPDATE SET {}",
                        insert_prefix(key),
                        rows.physical_key(key)?,
                        rows.system(WORLD_COLUMN),
                        rows.system(ID_COLUMN),
                        quote_identifier(WORLD_COLUMN),
                        quote_identifier(ID_COLUMN),
                        assigns.join(", "),
                    ),
                    params![world, id],
                )?;
            }
        }
        Ok(())
    }
}

use self::subtype::{KeyRows, missing_column};

pub(crate) fn validate_model<'a>(
    objects: &BTreeMap<String, EffectiveObjectType>,
    definitions: impl IntoIterator<Item = &'a norn_ir::ObjectTypeDef>,
) -> Result<(), CellError> {
    for def in definitions {
        if def
            .identity
            .iter()
            .any(|k| k.rule.as_ref().is_some_and(|r| !r.normalize.is_empty()))
            && !objects.contains_key(def.name.as_str())
        {
            return Err(CellError::Encoding(
                "normalized identity has no resolved effective contract".into(),
            ));
        }
    }
    for obj in objects.values() {
        for key in obj.keys.iter().filter(|k| !k.normalize.is_empty()) {
            for comp in &key.components {
                let ok = obj.property(comp.as_str()).is_some_and(|p| {
                    matches!(
                        p.kind,
                        EffectiveKind::Base(
                            PropertyType::Text { .. }
                                | PropertyType::Enum { .. }
                                | PropertyType::Integer { .. }
                                | PropertyType::Boolean {}
                        )
                    )
                });
                if !ok || key.normalize.get(comp).is_some_and(|s| s.len() > MAX_STEPS) {
                    return Err(CellError::Encoding("normalized identity requires text, enum, integer or boolean components and at most 16 steps per component".into()));
                }
            }
        }
    }
    Ok(())
}

fn keys(object: &EffectiveObjectType) -> impl Iterator<Item = &EffectiveKey> {
    object
        .keys
        .iter()
        .filter(|k| k.declared_by == object.name && !k.normalize.is_empty())
}

fn scan_keys<E: SqlEngine>(
    engine: &E,
    data_model: &Model,
    target_model: &Model,
    allow_added: bool,
) -> Result<(), CellError> {
    let (mut rows, mut keys_left, mut bytes) = (MAX_ROWS, MAX_ROWS, MAX_BYTES);
    for object in target_model.identity_objects() {
        let data_table = if allow_added {
            data_model.schema().object_table(object.name.as_str())
        } else {
            Some(data_model.table(object.name.as_str())?)
        };
        for key in keys(object) {
            keys_left = keys_left
                .checked_sub(1)
                .ok_or(CellError::OutOfRange("normalized identity scan keys"))?;
            let Some(table) = data_table else { continue };
            let owner = target_model.table(key.declared_by.as_str())?;
            let inherited = owner.subtype_keys.iter().any(|t| t.key == key.name);
            let source = KeyRows::new(data_model, table, inherited)?;
            if allow_added && key.components.iter().any(|c| source.property(c).is_none()) {
                let occupied = engine
                    .query_optional(
                        &format!("SELECT 1 FROM {} LIMIT 1", quote_identifier(&table.table)),
                        params![],
                        |row| row.get::<i64>(0),
                    )?
                    .is_some();
                if occupied {
                    return Err(CellError::DefinitionMigrationRefused("normalized keys over added live columns require backfill-aware identity admission".into()));
                }
                continue;
            }
            check_key(engine, &source, object, key, &mut rows, &mut bytes)?;
        }
    }
    Ok(())
}

pub(crate) fn validate<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<(), CellError> {
    scan_keys(reader.conn, reader.model(), reader.model(), false)
}

pub(crate) fn preflight<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    candidate.validate_identity_profile()?;
    scan_keys(engine, previous, candidate, true)
}

fn check_key<E: SqlEngine>(
    engine: &E,
    source: &KeyRows<'_>,
    object: &EffectiveObjectType,
    key: &EffectiveKey,
    rows_left: &mut usize,
    bytes_left: &mut usize,
) -> Result<(), CellError> {
    let mut cols = Vec::new();
    let mut selected: Vec<_> = [WORLD_COLUMN, SCOPE_COLUMN, ID_COLUMN]
        .into_iter()
        .map(|c| format!("{} AS {}", source.system(c), quote_identifier(c)))
        .collect();
    for comp in &key.components {
        let (col, expr) = source.property(comp).ok_or_else(missing_column)?;
        let phys = col.column.as_deref().ok_or_else(missing_column)?;
        selected.push(format!("{expr} AS {}", quote_identifier(phys)));
        cols.push((col, phys));
    }
    let table = format!("(SELECT {} FROM {})", selected.join(", "), source.from);
    let names: Vec<_> = [WORLD_COLUMN, SCOPE_COLUMN, ID_COLUMN]
        .into_iter()
        .chain(cols.iter().map(|(_, n)| *n))
        .map(quote_identifier)
        .collect();
    let count = scan_count(engine, &table, &names, rows_left, bytes_left)?;
    let proj = read_projection(
        &[
            (WORLD_COLUMN, false),
            (SCOPE_COLUMN, false),
            (ID_COLUMN, false),
        ]
        .into_iter()
        .chain(
            cols.iter()
                .map(|(c, n)| (*n, c.encoding == ValueEncoding::Integer)),
        )
        .collect::<Vec<_>>(),
    );
    let mut seen = BTreeMap::new();
    for raw in engine.query(
        &format!("SELECT {} FROM {table} LIMIT {count}", proj.join(", ")),
        params![],
    )? {
        let (Some(SqlValue::Text(world)), Some(SqlValue::Text(scope)), Some(SqlValue::Text(id))) =
            (raw.first(), raw.get(1), raw.get(2))
        else {
            return Err(CellError::Encoding(
                "invalid identity world, scope, or row ID".into(),
            ));
        };
        let mut payload = serde_json::Map::new();
        for (i, (col, _)) in cols.iter().enumerate() {
            let value = raw
                .get(
                    i.checked_add(3)
                        .ok_or(CellError::OutOfRange("identity columns"))?,
                )
                .ok_or_else(|| CellError::Encoding("missing identity column".into()))?;
            payload.insert(
                col.property.as_str().to_owned(),
                serde_json::to_value(decode(&source.owner.table, col, value)?)?,
            );
        }
        let tuple = key
            .value(object, &payload)
            .ok_or_else(|| CellError::Encoding("unsupported normalized identity value".into()))?;
        for v in &tuple {
            let sz = match v {
                norn_checker::KeyComponent::Text(t) => t.len(),
                norn_checker::KeyComponent::Integer(_) => std::mem::size_of::<i128>(),
                norn_checker::KeyComponent::Boolean(_) => 1,
            };
            *bytes_left = bytes_left
                .checked_sub(sz)
                .ok_or(CellError::OutOfRange("normalized identity scan bytes"))?;
        }
        if let Some(prev) = seen.insert((world.clone(), scope.clone(), tuple), id.clone()) {
            return Err(CellError::IdentityCollision {
                owner: key.declared_by.as_str().to_owned(),
                key: key.name.as_str().to_owned(),
                conflicts: [prev, id.clone()],
            });
        }
    }
    Ok(())
}

fn scan_count<E: SqlEngine>(
    engine: &E,
    table: &str,
    cols: &[String],
    rows_left: &mut usize,
    bytes_left: &mut usize,
) -> Result<usize, CellError> {
    let size = cols
        .iter()
        .map(|n| format!("COALESCE(octet_length({n}), 0)"))
        .collect::<Vec<_>>()
        .join(" + ");
    let bound = rows_left
        .checked_add(1)
        .ok_or(CellError::OutOfRange("identity scan limit"))?;
    let (count, bytes) = engine
        .query_optional(
            &format!("SELECT COUNT(*), COALESCE(SUM(n), 0) FROM (SELECT {size} AS n FROM {table} LIMIT {bound})"),
            params![],
            |row| Ok((row.get::<i64>(0)?, row.get::<i64>(1)?)),
        )?
        .ok_or_else(|| CellError::Encoding("identity preflight returned no count".into()))?;
    let count =
        usize::try_from(count).map_err(|_neg| CellError::OutOfRange("identity row count"))?;
    let bytes =
        usize::try_from(bytes).map_err(|_neg| CellError::OutOfRange("identity byte count"))?;
    *rows_left = rows_left
        .checked_sub(count)
        .ok_or(CellError::OutOfRange("normalized identity scan rows"))?;
    *bytes_left = bytes_left
        .checked_sub(bytes)
        .ok_or(CellError::OutOfRange("normalized identity scan bytes"))?;
    Ok(count)
}
