use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Multiplicity;
use norn_projections::sqlite_ddl::{
    SCOPE_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, WORLD_COLUMN, quote_identifier,
};
use norn_projections::{ObjectTable, PropertyColumn};
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, SqlRow, params};
use crate::identity::subtype::{KeyRows, insert_prefix};
use crate::migration::refused;
use crate::store::meta_get;
use crate::system::META;
use crate::{CellError, Model};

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
    ddl_hash: String,
    held: BTreeMap<String, u64>,
}

struct Unique {
    index: String,
    owner: String,
    fields: Vec<String>,
    count: String,
}

impl Unique {
    fn new(index: String, owner: String, fields: Vec<String>, cols: &[String], from: &str) -> Self {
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
        let count = format!(
            "SELECT COALESCE(SUM(n - 1), 0) FROM (SELECT COUNT(*) AS n FROM (SELECT {} FROM {from}) WHERE {} GROUP BY {} HAVING COUNT(*) > 1)",
            named.join(", "),
            filled.join(" AND "),
            keys.join(", "),
        );
        Self {
            index,
            owner,
            fields,
            count,
        }
    }

    fn repeats<E: SqlEngine>(&self, engine: &E) -> Result<u64, CellError> {
        let found = engine.query_optional(&self.count, params![], |row| row.get::<i64>(0))?;
        u64::try_from(found.unwrap_or_default())
            .map_err(|_negative| CellError::OutOfRange("records with one key"))
    }

    fn same_rule(&self, other: &Self) -> bool {
        self.index == other.index && self.fields == other.fields
    }
}

type Added<'a> = &'a dyn Fn(&str, &PropertyColumn) -> Result<Option<String>, CellError>;

fn object_keys(rows: &Model, target: &Model, added: Added<'_>) -> Result<Vec<Unique>, CellError> {
    let mut found = Vec::new();
    for table in &target.schema().object_tables {
        let owner = table.object_type.as_str();
        let Some(held) = rows.schema().object_table(owner) else {
            continue;
        };
        for key in &target.def(owner)?.identity {
            let (_, _, index) = table.identity_storage(&key.name);
            let inherited = table.subtype_keys.iter().any(|t| t.key == key.name);
            let source = KeyRows::new(rows, held, inherited)?;
            let wanted = KeyRows::new(target, table, inherited)?;
            let mut cols = vec![source.system(SCOPE_COLUMN), source.system(WORLD_COLUMN)];
            for property in &key.properties {
                cols.push(
                    match (source.property(property), wanted.property(property)) {
                        (Some((_, expression)), _) => expression,
                        (None, Some((column, _))) => {
                            added(owner, column)?.unwrap_or_else(|| "NULL".to_owned())
                        }
                        (None, None) => "NULL".to_owned(),
                    },
                );
            }
            let fields = key.properties.iter().map(|p| p.as_str().to_owned());
            found.push(Unique::new(
                index,
                owner.to_owned(),
                fields.collect(),
                &cols,
                &source.from,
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
                    format!("{}/{end}", link.table),
                    format!("{source}.{name}"),
                    vec![end.to_owned()],
                    &[WORLD_COLUMN, column].map(quote_identifier),
                    &quote_identifier(&held.table),
                ));
            }
        }
    }
    found
}

fn uniques(rows: &Model, target: &Model, added: Added<'_>) -> Result<Vec<Unique>, CellError> {
    let mut found = object_keys(rows, target, added)?;
    found.extend(link_ends(rows, target));
    Ok(found)
}

fn no_default(_: &str, _: &PropertyColumn) -> Result<Option<String>, CellError> {
    Ok(None)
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
    let before = uniques(previous, previous, &no_default)?;
    for unique in uniques(previous, candidate, added)? {
        if before.iter().any(|held| held.same_rule(&unique)) {
            continue;
        }
        if unique.repeats(engine)? > 0 {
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

fn stored<E: SqlEngine>(engine: &E) -> Result<Vec<Stored>, CellError> {
    engine
        .query(
            "SELECT type, name, tbl_name, sql FROM sqlite_master WHERE sql IS NOT NULL AND (tbl_name GLOB 'o:*' OR tbl_name GLOB 'l:*')",
            params![],
        )?
        .into_iter()
        .map(|row| {
            let row = SqlRow(row);
            Ok(Stored {
                table: row.get::<String>(0)? == "table",
                name: row.get(1)?,
                owner: row.get(2)?,
                sql: row.get(3)?,
            })
        })
        .collect()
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

fn record<E: SqlEngine>(engine: &E, state: &Settled) -> Result<(), CellError> {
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

pub(crate) fn settle<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    model: &Model,
    repeats: Repeats,
) -> Result<(), CellError> {
    #[cfg(test)]
    if crate::test_door::earlier_keys() {
        for statement in model.schema().statements() {
            engine.execute_batch(statement)?;
        }
        return engine.execute(
            &format!("DELETE FROM \"{META}\" WHERE \"key\" = ?1"),
            params![SETTLED],
        );
    }
    let keyed: BTreeSet<String> = key_tables(model)
        .map(|(_, key)| key.table.clone())
        .collect();
    let (tables, rest): (Vec<&str>, Vec<&str>) = model
        .schema()
        .statements()
        .partition(|text| text.starts_with("CREATE TABLE ") && !creates(text, &keyed));
    for statement in tables {
        engine.execute_batch(statement)?;
    }
    let before = settled(engine)?;
    let trusted = before
        .as_ref()
        .is_some_and(|state| state.ddl_hash == previous.ddl_hash());
    let found = stored(engine)?;
    let present: BTreeSet<&str> = found.iter().map(|part| part.sql.as_str()).collect();
    let mut held = BTreeMap::new();
    if repeats == Repeats::Refused {
        for unique in uniques(model, model, &no_default)? {
            let start = format!(
                "{UNIQUE}IF NOT EXISTS {} ON ",
                quote_identifier(&unique.index)
            );
            let enforced = rest
                .iter()
                .any(|text| text.starts_with(&start) && present.contains(as_stored(text).as_str()));
            if !enforced || !trusted {
                let count = unique.repeats(engine)?;
                if count > 0 {
                    held.insert(unique.index, count);
                }
            }
        }
    }
    let wanted: Vec<String> = rest
        .iter()
        .map(|text| {
            let holds = |index: &String| {
                text.starts_with(&format!(
                    "{UNIQUE}IF NOT EXISTS {} ON ",
                    quote_identifier(index)
                ))
            };
            if repeats == Repeats::Replayed || held.keys().any(holds) {
                plain(text)
            } else {
                (*text).to_owned()
            }
        })
        .collect();
    let kept: BTreeSet<String> = wanted.iter().map(|text| as_stored(text)).collect();
    let mut standing = BTreeSet::new();
    for part in found
        .iter()
        .filter(|part| part.table && part.name.contains(KEY_PART))
    {
        if trusted && kept.contains(&part.sql) {
            standing.insert(part.name.as_str());
        } else {
            engine.execute_batch(&format!("DROP TABLE {}", quote_identifier(&part.name)))?;
        }
    }
    for part in found.iter().filter(|part| !part.table) {
        let ours = part.sql.starts_with(UNIQUE)
            || part.name.contains(KEY_PART)
            || part.owner.starts_with("l:");
        if ours && !kept.contains(&part.sql) {
            engine.execute_batch(&format!(
                "DROP INDEX IF EXISTS {}",
                quote_identifier(&part.name)
            ))?;
        }
    }
    for statement in &wanted {
        engine.execute_batch(statement)?;
    }
    for (owner, key) in key_tables(model).filter(|(_, key)| !standing.contains(key.table.as_str()))
    {
        let rows = KeyRows::new(model, owner, true)?;
        engine.execute_batch(&format!(
            "{} {}",
            insert_prefix(key),
            rows.physical_key(key)?
        ))?;
    }
    let state = Settled {
        ddl_hash: model.ddl_hash().to_owned(),
        held,
    };
    if before.as_ref() != Some(&state) {
        record(engine, &state)?;
    }
    Ok(())
}

#[cfg(feature = "native")]
pub(crate) fn held_keys<E: SqlEngine>(engine: &E) -> Result<Vec<String>, CellError> {
    let state = settled(engine)?.unwrap_or_default();
    Ok(state.held.into_keys().collect())
}

pub(crate) fn check_held<E: SqlEngine>(engine: &E, model: &Model) -> Result<(), CellError> {
    let Some(mut state) = settled(engine)?.filter(|state| !state.held.is_empty()) else {
        return Ok(());
    };
    let mut fewer = false;
    for unique in uniques(model, model, &no_default)? {
        let Some(allowed) = state.held.get_mut(&unique.index) else {
            continue;
        };
        let count = unique.repeats(engine)?;
        if count > *allowed {
            return Err(CellError::UniqueConflict);
        }
        fewer |= count < *allowed;
        *allowed = count;
    }
    if fewer {
        record(engine, &state)?;
    }
    Ok(())
}
