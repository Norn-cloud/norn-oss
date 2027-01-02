use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{KeyName, Multiplicity};
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SCOPE_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, WORLD_COLUMN, quote_identifier,
};
use norn_projections::{ObjectTable, PropertyColumn};
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::identity::subtype::{KeyRows, insert_prefix, named};
use crate::migration::refused;
use crate::read::active_definition_version;
use crate::store::{FactWriteRow, LinkChange, meta_get};
use crate::system::META;
use crate::{CellError, CommitBatch, HostStore, Model};

const SETTLED: &str = "stored_keys";
const UNIQUE: &str = "CREATE UNIQUE INDEX ";
const PLAIN: &str = "CREATE INDEX ";
const KEY_PART: &str = "/key:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeats {
    Refused,
    Replayed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Settled {
    version: Option<u64>,
    ddl_hash: String,
    held: BTreeSet<String>,
}

struct Unique {
    index: String,
    owner: String,
    fields: Vec<String>,
    shared: String,
    link: bool,
    place: String,
}

struct Kept<'a> {
    table: &'a str,
    cols: Vec<&'a str>,
}

impl Kept<'_> {
    fn place(&self, link: bool) -> String {
        let named = |row: &str, col: &str| format!("{row}.{}", quote_identifier(col));
        let id: &[&str] = if link {
            &[WORLD_COLUMN, SOURCE_COLUMN, TARGET_COLUMN]
        } else {
            &[WORLD_COLUMN, ID_COLUMN]
        };
        let asked = (1..)
            .zip(id)
            .map(|(at, col): (usize, _)| format!("{} = ?{at}", named("mine", col)));
        let alike = self
            .cols
            .iter()
            .map(|col| format!("{} = {}", named("other", col), named("mine", col)));
        let shown: Vec<_> = self.cols.iter().map(|col| named("mine", col)).collect();
        let table = quote_identifier(self.table);
        format!(
            "SELECT {}, (SELECT COUNT(*) FROM {table} AS other WHERE {}) FROM {table} AS mine WHERE {}",
            shown.join(", "),
            alike.collect::<Vec<_>>().join(" AND "),
            asked.collect::<Vec<_>>().join(" AND "),
        )
    }
}

impl Unique {
    fn new(
        (index, owner, link): (String, &str, bool),
        fields: Vec<String>,
        (cols, from): (&[String], &str),
        kept: &Kept<'_>,
    ) -> Self {
        let named: Vec<_> = cols
            .iter()
            .enumerate()
            .map(|(at, col)| format!("{col} AS k{at}"))
            .collect();
        let keys: Vec<_> = (0..cols.len()).map(|at| format!("k{at}")).collect();
        let filled: Vec<_> = keys
            .iter()
            .map(|key| format!("{key} IS NOT NULL"))
            .collect();
        let shared = format!(
            "SELECT COUNT(*) FROM (SELECT {} FROM {from}) WHERE {} GROUP BY {} HAVING COUNT(*) > 1 LIMIT 1",
            named.join(", "),
            filled.join(" AND "),
            keys.join(", "),
        );
        Self {
            index,
            owner: owner.to_owned(),
            fields,
            shared,
            link,
            place: kept.place(link),
        }
    }

    fn is_shared<E: SqlEngine>(&self, engine: &E) -> Result<bool, CellError> {
        let found = engine.query(&self.shared, params![])?.pop();
        let count = match found.as_deref() {
            Some([SqlValue::Integer(count)]) => *count,
            Some(_) | None => 0,
        };
        Ok(crate::stored_keys_core::is_shared(count))
    }

    fn told(&self) -> String {
        format!("{} ({})", self.owner, self.fields.join(", "))
    }

    fn same_rule(&self, other: &Self) -> bool {
        self.index == other.index && self.fields == other.fields
    }
}

type Added<'a> = &'a dyn Fn(&str, &PropertyColumn) -> Result<Option<String>, CellError>;
type Missing<'a> = Option<Added<'a>>;

fn object_keys(rows: &Model, target: &Model, added: Missing<'_>) -> Result<Vec<Unique>, CellError> {
    let mut found = Vec::new();
    for table in &target.schema().object_tables {
        let owner = table.object_type.as_str();
        let Some(held) = rows.schema().object_table(owner) else {
            continue;
        };
        for key in &target.def(owner)?.identity {
            let (kept, columns, index) = table.identity_storage(&key.name);
            let inherited = table.subtype_keys.iter().any(|t| t.key == key.name);
            let source = KeyRows::new(rows, held, inherited)?;
            let wanted = KeyRows::new(target, table, inherited)?;
            let mut cols = vec![source.system(SCOPE_COLUMN), source.system(WORLD_COLUMN)];
            for property in &key.properties {
                cols.push(
                    match (source.property(property), wanted.property(property)) {
                        (Some((_, expression)), _) => expression,
                        (None, Some((column, _))) => {
                            let default = added.map(|find| find(owner, column)).transpose()?;
                            default.flatten().unwrap_or_else(|| "NULL".to_owned())
                        }
                        (None, None) => "NULL".to_owned(),
                    },
                );
            }
            let physical = key.properties.iter().filter_map(|property| {
                let column = columns.iter().find(|column| column.property == *property);
                column.and_then(|column| column.column.as_deref())
            });
            let kept = Kept {
                table: kept,
                cols: [SCOPE_COLUMN, WORLD_COLUMN]
                    .into_iter()
                    .chain(physical)
                    .collect(),
            };
            let fields = key.properties.iter().map(|p| p.as_str().to_owned());
            found.push(Unique::new(
                (index, owner, false),
                fields.collect(),
                (&cols, &source.from),
                &kept,
            ));
        }
    }
    Ok(found)
}

fn link_ends(rows: &Model, target: &Model) -> Vec<Unique> {
    let mut found = Vec::new();
    for link in &target.schema().link_tables {
        let (source, name) = (link.source.as_str(), link.link.as_str());
        let Some(held) = rows.schema().link_table(source, name) else {
            continue;
        };
        for (limit, end, column) in [
            (link.cardinality.from, "target", TARGET_COLUMN),
            (link.cardinality.to, "source", SOURCE_COLUMN),
        ] {
            if limit == Multiplicity::One {
                found.push(Unique::new(
                    (
                        format!("{}/{end}", link.table),
                        &format!("{source}.{name}"),
                        true,
                    ),
                    vec![end.to_owned()],
                    (
                        &[WORLD_COLUMN, column].map(quote_identifier),
                        &quote_identifier(&held.table),
                    ),
                    &Kept {
                        table: &link.table,
                        cols: vec![WORLD_COLUMN, column],
                    },
                ));
            }
        }
    }
    found
}

fn uniques(rows: &Model, target: &Model, added: Missing<'_>) -> Result<Vec<Unique>, CellError> {
    let mut found = object_keys(rows, target, added)?;
    found.extend(link_ends(rows, target));
    Ok(found)
}

pub(crate) fn preflight<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    added: Added<'_>,
) -> Result<(), CellError> {
    #[cfg(test)]
    if crate::test_door::earlier_keys() {
        return Ok(());
    }
    let before = uniques(previous, previous, None)?;
    for unique in uniques(previous, candidate, Some(added))? {
        if before.iter().any(|held| held.same_rule(&unique)) {
            continue;
        }
        if unique.is_shared(engine)? {
            return Err(refused(format!(
                "saved records of `{}` share the same {}; make them differ before this must be unique",
                unique.owner,
                unique.fields.join(", ")
            )));
        }
    }
    Ok(())
}

struct Stored {
    table: bool,
    name: String,
    owner: String,
    sql: String,
}

const STORED: &str = "SELECT type, name, tbl_name, sql FROM sqlite_master WHERE sql IS NOT NULL AND (tbl_name GLOB 'o:*' OR tbl_name GLOB 'l:*')";

impl Stored {
    fn read(row: Vec<SqlValue>) -> Result<Self, CellError> {
        let row = SqlRow(row);
        Ok(Self {
            table: row.get::<String>(0)? == "table",
            name: row.get(1)?,
            owner: row.get(2)?,
            sql: row.get(3)?,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Standing {
    stated: bool,
    derived: bool,
    trusted: bool,
}

fn change<E: SqlEngine>(engine: &E, statement: &str, part: Standing) -> Result<(), CellError> {
    if crate::stored_keys_core::stands(part.stated, part.derived, part.trusted) {
        return Ok(());
    }
    engine.execute_batch(statement)
}

fn as_stored(statement: &str) -> String {
    statement.replacen(" IF NOT EXISTS ", " ", 1)
}

fn plain(statement: &str) -> String {
    statement.replacen(UNIQUE, PLAIN, 1)
}

fn settled<E: SqlEngine>(engine: &E) -> Result<Option<Settled>, CellError> {
    meta_get(engine, SETTLED)?
        .map(|text| serde_json::from_str(&text).map_err(CellError::from))
        .transpose()
}

fn record<E: SqlEngine>(
    engine: &E,
    before: Option<&Settled>,
    state: &Settled,
) -> Result<(), CellError> {
    if crate::stored_keys_core::stands(before == Some(state), false, true) {
        return Ok(());
    }
    engine.execute(
        &format!(
            "INSERT INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2) ON CONFLICT (\"key\") DO UPDATE SET \"value\" = excluded.\"value\""
        ),
        params![SETTLED, serde_json::to_string(state)?],
    )
}

fn key_tables(
    model: &Model,
) -> impl Iterator<Item = (&ObjectTable, &norn_projections::SubtypeKeyTable)> {
    model
        .schema()
        .object_tables
        .iter()
        .flat_map(|owner| owner.subtype_keys.iter().map(move |key| (owner, key)))
}

fn creates(statement: &str, tables: &BTreeSet<String>) -> bool {
    tables.iter().any(|table| {
        statement.starts_with(&format!(
            "CREATE TABLE IF NOT EXISTS {} (",
            quote_identifier(table)
        ))
    })
}

fn unique_index(statement: &str) -> Option<&str> {
    let named = statement.strip_prefix(UNIQUE)?;
    let (name, _) = named.strip_prefix("IF NOT EXISTS ")?.split_once(" ON ")?;
    Some(name)
}

fn shared<E: SqlEngine>(
    engine: &E,
    model: &Model,
    sure: impl Fn(&str) -> bool,
) -> Result<BTreeSet<String>, CellError> {
    let mut held = BTreeSet::new();
    for unique in uniques(model, model, None)? {
        if !sure(&unique.index) && unique.is_shared(engine)? {
            held.insert(unique.index);
        }
    }
    Ok(held)
}

fn drop_stale<E: SqlEngine>(
    engine: &E,
    found: &[Stored],
    stands: impl Fn(&Stored) -> Standing,
) -> Result<(), CellError> {
    for table in [true, false] {
        for part in found.iter().filter(|part| part.table == table) {
            let end = part.name.strip_prefix(part.owner.as_str());
            let of_link =
                part.owner.starts_with("l:") && end.is_some_and(|end| end.starts_with('/'));
            if part.name.contains(KEY_PART) || (!table && of_link) {
                let name = quote_identifier(&part.name);
                let statement = if table {
                    format!("DROP TABLE {name}")
                } else {
                    format!("DROP INDEX IF EXISTS {name}")
                };
                change(engine, &statement, stands(part))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn settle<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    model: &Model,
    installing: Option<u64>,
    repeats: Repeats,
) -> Result<(), CellError> {
    #[cfg(test)]
    if crate::test_door::earlier_keys() {
        for statement in model.schema().statements() {
            engine.execute_batch(statement)?;
        }
        return Ok(());
    }
    let keyed: BTreeSet<String> = key_tables(model)
        .map(|(_, key)| key.table.clone())
        .collect();
    let (tables, rest): (Vec<&str>, Vec<&str>) = model
        .schema()
        .statements()
        .partition(|text| text.starts_with("CREATE TABLE ") && !creates(text, &keyed));
    for statement in tables {
        change(engine, statement, Standing::default())?;
    }
    let active = active_definition_version(engine)?;
    let before = settled(engine)?;
    let trusted = before.as_ref().is_some_and(|state| {
        let same = state.ddl_hash == previous.ddl_hash();
        crate::stored_keys_core::stands(state.version == active, true, same)
    });
    let found = engine.query(STORED, params![])?.into_iter();
    let found = found.map(Stored::read).collect::<Result<Vec<_>, _>>()?;
    let present: BTreeSet<&str> = found.iter().map(|part| part.sql.as_str()).collect();
    let held = match repeats {
        Repeats::Refused => {
            let enforced: BTreeSet<&str> = rest
                .iter()
                .filter(|text| present.contains(as_stored(text).as_str()))
                .filter_map(|text| unique_index(text))
                .collect();
            let filled = |index: &str| trusted || !keyed.iter().any(|key| index.starts_with(key));
            shared(engine, model, |index| {
                filled(index) && enforced.contains(quote_identifier(index).as_str())
            })?
        }
        Repeats::Replayed => BTreeSet::new(),
    };
    let wanted: Vec<String> = rest
        .iter()
        .map(|text| {
            if repeats == Repeats::Replayed
                || unique_index(text)
                    .is_some_and(|name| held.iter().any(|index| quote_identifier(index) == name))
            {
                plain(text)
            } else {
                (*text).to_owned()
            }
        })
        .collect();
    let kept: BTreeSet<String> = wanted.iter().map(|text| as_stored(text)).collect();
    let stands = |part: &Stored| Standing {
        stated: kept.contains(&part.sql),
        derived: part.table,
        trusted,
    };
    drop_stale(engine, &found, stands)?;
    for statement in &wanted {
        change(engine, statement, Standing::default())?;
    }
    for (owner, key) in key_tables(model) {
        let rows = KeyRows::new(model, owner, true)?;
        let fill = format!(
            "{} {} WHERE {}",
            insert_prefix(key),
            rows.physical_key(key)?,
            rows.filled(key)
        );
        let part = found
            .iter()
            .find(|part| part.table && part.name == key.table);
        change(engine, &fill, part.map_or_default(stands))?;
    }
    let state = Settled {
        version: installing.or(active),
        ddl_hash: model.ddl_hash().to_owned(),
        held,
    };
    record(engine, before.as_ref(), &state)
}

impl<E: SqlEngine> HostStore<E> {
    pub fn keys_still_shared(&self, candidate: &Model) -> Result<Vec<String>, CellError> {
        let Some(state) = settled(&self.conn)? else {
            return Ok(Vec::new());
        };
        let stated = uniques(candidate, candidate, None)?;
        let mut found = Vec::new();
        for unique in uniques(&self.model, &self.model, None)? {
            if state.held.contains(&unique.index)
                && stated.iter().any(|next| next.same_rule(&unique))
                && unique.is_shared(&self.conn)?
            {
                found.push(unique.told());
            }
        }
        Ok(found)
    }
}

#[cfg(feature = "native")]
pub(crate) fn held_keys<E: SqlEngine>(engine: &E, model: &Model) -> Result<Vec<String>, CellError> {
    let state = settled(engine)?.unwrap_or_default();
    let stated = uniques(model, model, None)?.into_iter();
    let held = stated.filter(|unique| state.held.contains(&unique.index));
    Ok(held.map(|unique| unique.told()).collect())
}

fn in_step<E: SqlEngine>(engine: &E, version: Option<u64>) -> Result<bool, CellError> {
    Ok(settled(engine)?.is_some_and(|state| state.version == version))
}

pub(crate) fn rows_of_key<E: SqlEngine>(
    engine: &E,
    model: &Model,
    owner: &ObjectTable,
    key: &KeyName,
) -> Result<(String, String), CellError> {
    let (name, _, index) = owner.identity_storage(key);
    let name = quote_identifier(name);
    let inherited = owner.subtype_keys.iter().find(|table| table.key == *key);
    if let Some(table) = inherited
        && !in_step(engine, active_definition_version(engine)?)?
    {
        let rows = KeyRows::new(model, owner, true)?;
        let listed = format!(
            "WITH {} AS ({} WHERE {}) ",
            named(table),
            rows.physical_key(table)?,
            rows.filled(table)
        );
        return Ok((listed, name));
    }
    let indexed = format!("{name} INDEXED BY {}", quote_identifier(&index));
    Ok((String::new(), indexed))
}

pub(crate) type Sharing = BTreeMap<(String, Vec<String>), Vec<SqlValue>>;

pub(crate) fn follow<E: SqlEngine>(
    engine: &E,
    model: &Model,
    version: Option<u64>,
) -> Result<(), CellError> {
    if in_step(engine, version)? {
        return Ok(());
    }
    settle(engine, model, model, None, Repeats::Refused)
}

pub(crate) fn sharing<E: SqlEngine>(
    engine: &E,
    model: &Model,
    batch: &CommitBatch,
) -> Result<Sharing, CellError> {
    let mut found = Sharing::new();
    let Some(state) = settled(engine)?.filter(|state| !state.held.is_empty()) else {
        return Ok(found);
    };
    let facts = batch
        .facts
        .iter()
        .map(crate::write::Writer::<E>::fact_target);
    let records: BTreeSet<Vec<String>> = batch
        .writes
        .iter()
        .map(FactWriteRow::target)
        .chain(facts)
        .map(|(_, id)| vec![batch.world.clone(), id.to_owned()])
        .collect();
    let links: BTreeSet<Vec<String>> = batch
        .links
        .iter()
        .map(|change| match change {
            LinkChange::Add { source, target, .. } | LinkChange::Remove { source, target, .. } => {
                vec![batch.world.clone(), source.clone(), target.clone()]
            }
        })
        .collect();
    for unique in uniques(model, model, None)? {
        if !state.held.contains(&unique.index) {
            continue;
        }
        for row in if unique.link { &links } else { &records } {
            let asked: Vec<_> = row
                .iter()
                .map(|part| SqlValue::from(part.as_str()))
                .collect();
            let Some(seen) = engine.query(&unique.place, &asked)?.pop() else {
                continue;
            };
            let counted = match seen.last() {
                Some(SqlValue::Integer(count)) => crate::stored_keys_core::is_shared(*count),
                Some(_) | None => true,
            };
            if counted {
                found.insert((unique.index.clone(), row.clone()), seen);
            }
        }
    }
    Ok(found)
}

fn stays_shared(before: Option<&Vec<SqlValue>>, now: &[SqlValue]) -> bool {
    let Some((SqlValue::Integer(count), values)) = now.split_last() else {
        return false;
    };
    let was = match before.and_then(|row| row.split_last()) {
        Some((SqlValue::Integer(was), old)) if old == values => Some(*was),
        Some(_) | None => None,
    };
    crate::stored_keys_core::admits(was, *count)
}

pub(crate) fn refuse_new_sharing<E: SqlEngine>(
    engine: &E,
    model: &Model,
    batch: &CommitBatch,
    before: &Sharing,
) -> Result<(), CellError> {
    let now = sharing(engine, model, batch)?;
    if now
        .iter()
        .all(|(place, row)| stays_shared(before.get(place), row))
    {
        Ok(())
    } else {
        Err(CellError::UniqueConflict)
    }
}
