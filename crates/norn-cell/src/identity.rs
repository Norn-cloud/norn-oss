use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{EffectiveKey, EffectiveKind, EffectiveObjectType};
use norn_ir::{PropertyId, PropertyType};
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SCOPE_COLUMN, ValueEncoding, WORLD_COLUMN, quote_identifier,
};
use norn_projections::{ObjectTable, PropertyColumn, SubtypeKeyTable};
use transparency_sha2::{Digest as _, Sha256};

use crate::codec::{canonical_json, decode, hash_json};
use crate::engine::{SqlEngine, SqlValue, SqlValueRef, params, params_ref};
use crate::read::read_projection;
use crate::system::NORM_KEY;
use crate::{CellError, CommitBatch, HostReader, Model};

const MAX_KEYS: usize = 4096;
const PAGE_ROWS: usize = 256;
const INDEX_ROWS: usize = 16;
const MARK_START: usize = 16;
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

        pub(crate) fn filled(&self, key: &SubtypeKeyTable) -> String {
            let required = key.columns.iter().filter(|column| !column.nullable);
            std::iter::once("1".to_owned())
                .chain(
                    required
                        .filter_map(|column| self.property(&column.property))
                        .map(|(_, expression)| format!("{expression} IS NOT NULL")),
                )
                .collect::<Vec<_>>()
                .join(" AND ")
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

    pub(crate) fn named(key: &SubtypeKeyTable) -> String {
        let cols: Vec<_> = [WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN]
            .into_iter()
            .chain(key_cols(key))
            .map(quote_identifier)
            .collect();
        format!("{} ({})", quote_identifier(&key.table), cols.join(", "))
    }

    pub(crate) fn insert_prefix(key: &SubtypeKeyTable) -> String {
        format!("INSERT INTO {}", named(key))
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
                        "{} {} WHERE {} = ?1 AND {} = ?2 AND {} ON CONFLICT ({}, {}) DO UPDATE SET {}",
                        insert_prefix(key),
                        rows.physical_key(key)?,
                        rows.system(WORLD_COLUMN),
                        rows.system(ID_COLUMN),
                        rows.filled(key),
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
    let mut keys_left = MAX_KEYS;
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
            check_key_and_index(engine, &source, object, key, false)?;
        }
    }
    Ok(())
}

fn encode_norm_tuple(tuple: &[norn_checker::KeyComponent]) -> Result<String, CellError> {
    let encoded: Vec<serde_json::Value> = tuple
        .iter()
        .map(|c| match c {
            norn_checker::KeyComponent::Text(t) => serde_json::json!(["t", t]),
            norn_checker::KeyComponent::Integer(n) => serde_json::json!(["i", n.to_string()]),
            norn_checker::KeyComponent::Boolean(b) => serde_json::json!(["b", b]),
        })
        .collect();
    canonical_json(&encoded)
}

fn ensure_norm_key_index<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    owner: &EffectiveObjectType,
    key: &EffectiveKey,
) -> Result<(), CellError> {
    let model = reader.model();
    let owner_name = key.declared_by.as_str();
    let filled = reader.conn.query_optional_ref(
        &format!("SELECT 1 FROM \"{NORM_KEY}\" WHERE \"world\"='' AND \"owner\"='' AND \"key_name\"=?1 AND \"id\"=''"),
        params_ref![rule_mark(key)?],
        |r| r.get::<i64>(0),
    )?;
    if filled.is_some() {
        return Ok(());
    }
    let table = model.table(owner_name)?;
    let inherited = table.subtype_keys.iter().any(|t| t.key == key.name);
    let source = KeyRows::new(model, table, inherited)?;
    check_key_and_index(reader.conn, &source, owner, key, true)
}

pub(crate) fn validate<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<(), CellError> {
    if !reader.model().has_normalized_keys() {
        return Ok(());
    }
    scan_keys(reader.conn, reader.model(), reader.model(), false)
}

pub(crate) fn validate_commit<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    batch: &CommitBatch,
    definitions: Option<u64>,
    enforce_collisions: bool,
) -> Result<(), CellError> {
    let model = reader.model();
    if batch.writes.is_empty() && batch.facts.is_empty() {
        return Ok(());
    }
    let write = |sql: &str, values: &[SqlValueRef<'_>]| reader.conn.execute_ref(sql, values);
    if definitions.is_none() {
        write(&forget_other_rules(model)?, &[])?;
    }
    if !model.has_normalized_keys() {
        return Ok(());
    }
    if !enforce_collisions {
        write(&format!("DELETE FROM \"{NORM_KEY}\""), &[])?;
        return Ok(());
    }
    let mut touched_roots: BTreeSet<(String, String)> = BTreeSet::new();
    for (ty, key) in batch
        .writes
        .iter()
        .map(crate::store::FactWriteRow::target)
        .chain(
            batch
                .facts
                .iter()
                .map(crate::write::Writer::<E>::fact_target),
        )
    {
        if let Ok(root) = reader.root_type(ty) {
            touched_roots.insert((root.to_owned(), key.to_owned()));
        }
    }
    if touched_roots.is_empty() {
        return Ok(());
    }
    for object in model.identity_objects() {
        let obj_keys: Vec<&EffectiveKey> = keys(object).collect();
        if obj_keys.is_empty() {
            continue;
        }
        let Ok(owner_root) = reader.root_type(object.name.as_str()) else {
            continue;
        };
        let matching_ids: Vec<&str> = touched_roots
            .iter()
            .filter(|(r, _)| r == owner_root)
            .map(|(_, id)| id.as_str())
            .collect();
        if matching_ids.is_empty() {
            continue;
        }
        let owner_name = object.name.as_str();
        for key in obj_keys {
            ensure_norm_key_index(reader, object, key)?;
            let key_name = key.name.as_str();
            for &id in &matching_ids {
                let live = reader.object(&batch.world, owner_name, id)?;
                let Some(record) = live else {
                    write(
                        &format!(
                            "DELETE FROM \"{NORM_KEY}\" WHERE \"world\"=?1 AND \"owner\"=?2 AND \"key_name\"=?3 AND \"id\"=?4"
                        ),
                        params_ref![batch.world, owner_name, key_name, id],
                    )?;
                    continue;
                };
                let mut payload = serde_json::Map::new();
                for comp in &key.components {
                    let val = record
                        .values
                        .get(comp.as_str())
                        .cloned()
                        .unwrap_or(norn_ir::RuntimeValue::Null);
                    payload.insert(comp.as_str().to_owned(), serde_json::to_value(val)?);
                }
                let tuple = key.value(object, &payload).ok_or_else(|| {
                    CellError::Encoding("unsupported normalized identity value".into())
                })?;
                let norm_tuple = encode_norm_tuple(&tuple)?;
                if let Some(prev) = reader.conn.query_optional_ref(
                        &format!("SELECT \"id\" FROM \"{NORM_KEY}\" WHERE \"world\"=?1 AND \"owner\"=?2 AND \"key_name\"=?3 AND \"scope\"=?4 AND \"norm_tuple\"=?5 AND \"id\"!=?6 LIMIT 1"),
                        params_ref![batch.world, owner_name, key_name, record.scope, norm_tuple, id],
                        |r| r.get::<String>(0),
                    )?
                {
                    return Err(CellError::IdentityCollision {
                        owner: owner_name.to_owned(),
                        key: key_name.to_owned(),
                        conflicts: [prev, id.to_owned()],
                    });
                }
                write(
                    &format!(
                        "INSERT OR REPLACE INTO \"{NORM_KEY}\" (\"world\",\"owner\",\"key_name\",\"id\",\"scope\",\"norm_tuple\") VALUES (?1,?2,?3,?4,?5,?6)"
                    ),
                    params_ref![
                        batch.world,
                        owner_name,
                        key_name,
                        id,
                        record.scope,
                        norm_tuple
                    ],
                )?;
            }
        }
    }
    Ok(())
}

pub(crate) fn preflight<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    candidate.validate_identity_profile()?;
    scan_keys(engine, previous, candidate, true)
}

pub(crate) fn forget_other_rules(model: &Model) -> Result<String, CellError> {
    let mut marks = Vec::new();
    for key in model.identity_objects().flat_map(keys) {
        let start: String = rule_mark(key)?.chars().take(MARK_START).collect();
        marks.push(format!("'{start}'"));
    }
    Ok(format!(
        "DELETE FROM \"{NORM_KEY}\" WHERE \"world\"='' AND \"owner\"='' AND substr(\"key_name\",1,{MARK_START}) NOT IN ({})",
        marks.join(",")
    ))
}

fn rule_mark(key: &EffectiveKey) -> Result<String, CellError> {
    hash_json(&(&key.declared_by, &key.name, &key.components, &key.normalize))
}

fn fingerprint(place: [&str; 3]) -> [u8; 32] {
    let mut digest = Sha256::new();
    for part in place {
        digest.update(part.len().to_string());
        digest.update(":");
        digest.update(part);
    }
    digest.finalize().into()
}

fn keyed_row(
    raw: &[SqlValue],
    source: &KeyRows<'_>,
    (object, key): (&EffectiveObjectType, &EffectiveKey),
    cols: &[(&PropertyColumn, &str)],
) -> Result<[String; 4], CellError> {
    let [
        SqlValue::Text(world),
        SqlValue::Text(scope),
        SqlValue::Text(id),
        values @ ..,
    ] = raw
    else {
        return Err(CellError::Encoding(
            "invalid identity world, scope, or row ID".into(),
        ));
    };
    let mut payload = serde_json::Map::new();
    for ((col, _), value) in cols.iter().zip(values) {
        payload.insert(
            col.property.as_str().to_owned(),
            serde_json::to_value(decode(&source.owner.table, col, value)?)?,
        );
    }
    let tuple = key
        .value(object, &payload)
        .ok_or_else(|| CellError::Encoding("unsupported normalized identity value".into()))?;
    let norm_tuple = encode_norm_tuple(&tuple)?;
    Ok([world.clone(), id.clone(), scope.clone(), norm_tuple])
}

fn check_key_and_index<E: SqlEngine>(
    engine: &E,
    source: &KeyRows<'_>,
    object: &EffectiveObjectType,
    key: &EffectiveKey,
    populate_index: bool,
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
    let order = [WORLD_COLUMN, ID_COLUMN].map(quote_identifier).join(", ");
    let page = |after: &str| {
        format!(
            "SELECT {} FROM {table} {after} ORDER BY {order} LIMIT {PAGE_ROWS}",
            proj.join(", ")
        )
    };
    let (first_page, next_page) = (page(""), page(&format!("WHERE ({order}) > (?1, ?2)")));
    let owner_name = key.declared_by.as_str();
    let key_name = key.name.as_str();
    let write = |sql: &str, values: &[SqlValueRef<'_>]| engine.execute_ref(sql, values);
    if populate_index {
        write(
            &format!("DELETE FROM \"{NORM_KEY}\" WHERE \"owner\"=?1 AND \"key_name\"=?2"),
            params_ref![owner_name, key_name],
        )?;
    }
    let mut seen = BTreeMap::new();
    let mut after: Option<[String; 2]> = None;
    loop {
        let (asked, place) = match &after {
            Some(place) => (
                &next_page,
                place.each_ref().map(|t| SqlValueRef::Text(t)).to_vec(),
            ),
            None => (&first_page, Vec::new()),
        };
        let rows = engine.query_ref(asked, &place)?;
        let mut indexed = Vec::new();
        let last_page = rows.len() < PAGE_ROWS;
        for raw in &rows {
            let row = keyed_row(raw, source, (object, key), &cols)?;
            let [world, id, scope, norm_tuple] = &row;
            if let Some(prev) = seen.insert(fingerprint([world, scope, norm_tuple]), id.clone()) {
                return Err(CellError::IdentityCollision {
                    owner: owner_name.to_owned(),
                    key: key_name.to_owned(),
                    conflicts: [prev, id.clone()],
                });
            }
            after = Some([world.clone(), id.clone()]);
            if populate_index {
                let texts = [owner_name, key_name, world, id, scope, norm_tuple];
                indexed.push(texts.map(ToOwned::to_owned));
            }
        }
        if last_page && populate_index {
            indexed.push(["", &rule_mark(key)?, "", "", "", ""].map(ToOwned::to_owned));
        }
        for rows in indexed.chunks(INDEX_ROWS) {
            let places = vec!["(?,?,?,?,?,?)"; rows.len()].join(",");
            let mut values = Vec::new();
            for texts in rows {
                values.extend(texts.each_ref().map(|text| SqlValueRef::Text(text)));
            }
            write(
                &format!(
                    "INSERT OR REPLACE INTO \"{NORM_KEY}\" (\"owner\",\"key_name\",\"world\",\"id\",\"scope\",\"norm_tuple\") VALUES {places}"
                ),
                &values,
            )?;
        }
        if last_page {
            return Ok(());
        }
    }
}
