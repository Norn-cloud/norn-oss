use std::collections::{BTreeMap, BTreeSet};

use super::{HostStore, InstalledDefinitionSet};
use crate::engine::{SqlEngine, SqlValue, params};
use crate::error::CellError;
use crate::model::Model;
use crate::read::{to_i64, to_u64};
use crate::system::{FACT_VALUES, LINK_VERSIONS, MARKING_OCCURRENCE, VERSIONS};
use norn_projections::sqlite_ddl::{
    ID_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, TYPE_COLUMN, WORLD_COLUMN, quote_identifier,
};

pub const MOST_LINKS_COUNTED: u64 = 1_000_000;

pub(super) fn marked_after_saving<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<BTreeSet<String>, CellError> {
    let mut found = BTreeSet::new();
    for object in candidate.object_types() {
        let name = object.name.as_str();
        let held = if previous.has_type(name) {
            previous.definition_markings(name)?
        } else {
            BTreeMap::new()
        };
        let gains = candidate
            .definition_markings(name)?
            .iter()
            .any(|(place, markings)| {
                let held = held.get(place).map_or_default(Vec::as_slice);
                markings.iter().any(|marking| !held.contains(marking))
            });
        if gains && ever_saved(engine, candidate, name)? {
            found.insert(name.to_owned());
        }
    }
    Ok(found)
}

fn ever_saved<E: SqlEngine>(
    engine: &E,
    model: &Model,
    object_type: &str,
) -> Result<bool, CellError> {
    let root = crate::history_selection::storage_root(object_type, model.chain(object_type)?)
        .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))?;
    Ok(engine
        .query_optional(
            &format!(
                r#"WITH RECURSIVE held(world) AS (
                    SELECT MIN(world) FROM "{VERSIONS}"
                    UNION ALL SELECT (SELECT MIN(world) FROM "{VERSIONS}" WHERE world > held.world)
                    FROM held WHERE held.world IS NOT NULL)
                SELECT 1 FROM held CROSS JOIN "{FACT_VALUES}" AS fv ON fv.world = held.world
                    AND fv.root_type = ?1
                WHERE fv.object_type = ?2 LIMIT 1"#
            ),
            params![root, object_type],
            |row| row.get::<i64>(0),
        )?
        .is_some())
}

fn newly_marked_whole<'a>(
    previous: &Model,
    candidate: &'a Model,
) -> Result<Vec<&'a str>, CellError> {
    let mut found = Vec::new();
    for object in candidate.object_types() {
        let name = object.name.as_str();
        let held = if previous.has_type(name) {
            previous.object_markings(name)?
        } else {
            BTreeSet::new()
        };
        if !candidate.object_markings(name)?.is_subset(&held) {
            found.push(name);
        }
    }
    Ok(found)
}

fn saved_links<E: SqlEngine>(
    engine: &E,
    model: &Model,
    object_type: &str,
    most: u64,
) -> Result<u64, CellError> {
    if !model.has_type(object_type) {
        return Ok(0);
    }
    let (chain, aliases) = (
        model.chain(object_type)?,
        model.interface_aliases(object_type),
    );
    let tables = model.tables(object_type)?;
    let (Some(root), Some(own)) = (tables.first(), tables.last()) else {
        return Err(CellError::UnknownObjectType(object_type.to_owned()));
    };
    let (root, own) = (quote_identifier(&root.table), quote_identifier(&own.table));
    let ends = |declared: &str| crate::review_subjects::model_is_a(chain, &aliases, declared);
    let type_of = |row: &str, id: &str| {
        format!(
            r#"(SELECT r."{TYPE_COLUMN}" FROM {root} AS r
                WHERE r."{WORLD_COLUMN}" = {row}."{WORLD_COLUMN}" AND r."{ID_COLUMN}" = {row}."{id}")"#
        )
    };
    let mut unrelated = Vec::new();
    for other in model.object_types() {
        let name = other.name.as_str();
        if model.chain(name)?.first() != chain.first() {
            unrelated.push(name);
        }
    }
    let unrelated = crate::codec::canonical_json(&unrelated)?;
    let to_another = format!(
        r#"AND NOT EXISTS (SELECT 1 FROM "{LINK_VERSIONS}" AS v
            WHERE v."world" = p."{WORLD_COLUMN}" AND v."link_table" = ?3
            AND v."source" = p."{SOURCE_COLUMN}" AND v."target" = p."{TARGET_COLUMN}"
            AND v."target_type" IN (SELECT value FROM json_each(?4)))"#
    );
    let mut found = 0_u64;
    for link in &model.schema().link_tables {
        let from = ends(link.source.as_str());
        let to = ends(link.target.as_str());
        let table = quote_identifier(&link.table);
        let by_target = quote_identifier(&format!("{}/target", link.table));
        let not_yet_counted = if from {
            format!("AND ?1 IS NOT {}", type_of("p", SOURCE_COLUMN))
        } else {
            String::new()
        };
        let shared = !model.has_type(link.target.as_str());
        let starting = (SOURCE_COLUMN, String::new(), String::new(), false);
        let ending = (
            TARGET_COLUMN,
            format!("INDEXED BY {by_target}"),
            not_yet_counted,
            shared,
        );
        for (column, index, not_yet_counted, shared) in from
            .then_some(starting)
            .into_iter()
            .chain(to.then_some(ending))
        {
            let left = most.saturating_sub(found);
            if left == 0 {
                return Ok(found);
            }
            let mut values = params![object_type, to_i64(left, "link count")?].to_vec();
            let to_another = if shared {
                values.push(SqlValue::from(&link.table));
                values.push(SqlValue::from(&unrelated));
                to_another.as_str()
            } else {
                ""
            };
            let rows: i64 = engine.query_row(
                &format!(
                    r#"SELECT COUNT(*) FROM (SELECT 1 FROM {own} AS o CROSS JOIN {table} AS p {index}
                        ON p."{WORLD_COLUMN}" = o."{WORLD_COLUMN}" AND p."{column}" = o."{ID_COLUMN}"
                        WHERE ?1 = {} {not_yet_counted} {to_another} LIMIT ?2)"#,
                    type_of("o", ID_COLUMN)
                ),
                &values,
                |row| row.get(0),
            )?;
            found = found.saturating_add(to_u64(rows, "link count")?);
        }
    }
    Ok(found)
}

fn newly_marked_links<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    most: u64,
) -> Result<BTreeMap<String, u64>, CellError> {
    let mut found = BTreeMap::new();
    for name in newly_marked_whole(previous, candidate)? {
        let links = saved_links(engine, previous, name, most)?;
        if links > 0 {
            found.insert(name.to_owned(), links);
        }
    }
    Ok(found)
}

pub(crate) fn links_marked_by_this_release<E: SqlEngine>(
    engine: &E,
) -> Result<BTreeMap<String, u64>, CellError> {
    let Some((_, model)) = active_model(engine)? else {
        return Ok(BTreeMap::new());
    };
    newly_marked_links(engine, model.as_saved()?, &model, MOST_LINKS_COUNTED)
}

pub(crate) fn active_model<E: SqlEngine>(
    engine: &E,
) -> Result<Option<(InstalledDefinitionSet, Model)>, CellError> {
    let Some(active) = HostStore::read_active_definitions(engine)? else {
        return Ok(None);
    };
    let install = crate::export_journal::read_record(engine, active.commit_seq)?
        .and_then(|record| record.definition_install)
        .ok_or_else(|| CellError::Engine("missing active definition model".to_owned()))?;
    let model = Model::from_retained_install(&install)?;
    Ok(Some((active, model)))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DroppedMarking {
    pub object_type: String,
    pub property: Option<String>,
    pub marking: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkingChanges {
    pub marked_after_saving: BTreeSet<String>,
    pub marked_after_linking: BTreeSet<String>,
    pub dropped: BTreeSet<DroppedMarking>,
}

fn dropped_markings(
    previous: &Model,
    candidate: &Model,
) -> Result<BTreeSet<DroppedMarking>, CellError> {
    let mut dropped = BTreeSet::new();
    for object in previous.object_types() {
        let name = object.name.as_str();
        if !candidate.has_type(name) {
            continue;
        }
        let new = candidate.definition_markings(name)?;
        for (place, markings) in previous.definition_markings(name)? {
            let kept = new.get(&place).map_or_default(Vec::as_slice);
            for marking in markings
                .into_iter()
                .filter(|marking| !kept.contains(marking))
            {
                dropped.insert(DroppedMarking {
                    object_type: name.to_owned(),
                    property: (place != MARKING_OCCURRENCE).then(|| place.clone()),
                    marking,
                });
            }
        }
    }
    Ok(dropped)
}

impl<E: SqlEngine> HostStore<E> {
    pub fn marking_changes(&self, candidate: &Model) -> Result<MarkingChanges, CellError> {
        self.read().check_live()?;
        Ok(MarkingChanges {
            marked_after_saving: marked_after_saving(&self.conn, &self.model, candidate)?,
            marked_after_linking: newly_marked_links(&self.conn, &self.model, candidate, 1)?
                .into_keys()
                .collect(),
            dropped: dropped_markings(&self.model, candidate)?,
        })
    }
}
