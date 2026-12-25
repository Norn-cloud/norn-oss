use std::collections::{BTreeMap, BTreeSet};

use super::HostStore;
use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::model::Model;
use crate::system::{FACT_VALUES, MARKING_OCCURRENCE, VERSIONS};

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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DroppedMarking {
    pub object_type: String,
    pub property: Option<String>,
    pub marking: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkingChanges {
    pub marked_after_saving: BTreeSet<String>,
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
            dropped: dropped_markings(&self.model, candidate)?,
        })
    }
}
