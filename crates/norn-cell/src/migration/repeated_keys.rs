use norn_ir::{KeySpec, ObjectTypeDef};
use norn_projections::sqlite_ddl::{ID_COLUMN, SCOPE_COLUMN, WORLD_COLUMN};

use super::MAX_LAW_CHECKED_OBJECTS;
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::{CellError, RepeatedKey, RepeatedRecord};
use crate::identity::subtype::KeyRows;
use crate::model::Model;
use crate::read::HostReader;

fn normalized(key: &KeySpec) -> bool {
    key.rule
        .as_ref()
        .is_some_and(|rule| !rule.normalize.is_empty())
}

fn added_keys<'k>(
    held: &'k ObjectTypeDef,
    candidate: &'k ObjectTypeDef,
) -> impl Iterator<Item = &'k KeySpec> {
    candidate.identity.iter().filter(|key| {
        !normalized(key)
            && !held.identity.iter().any(|old| {
                !normalized(old) && old.name == key.name && old.properties == key.properties
            })
    })
}

pub(super) fn find<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<Vec<RepeatedKey>, CellError> {
    let mut found = Vec::new();
    for def in candidate.object_types() {
        let name = def.name.as_str();
        if !previous.has_type(name) {
            continue;
        }
        for key in added_keys(previous.def(name)?, def) {
            let (groups, complete) = repeats(engine, previous, name, key)?;
            if !groups.is_empty() {
                found.push(RepeatedKey {
                    object_type: name.to_owned(),
                    fields: key
                        .properties
                        .iter()
                        .map(|id| id.as_str().to_owned())
                        .collect(),
                    groups,
                    complete,
                });
            }
        }
    }
    Ok(found)
}

pub(super) fn from_collision<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    error: CellError,
) -> Result<RepeatedKey, CellError> {
    let CellError::IdentityCollision {
        owner,
        key,
        conflicts,
    } = error
    else {
        return Err(error);
    };
    let fields = candidate
        .def(&owner)?
        .identity
        .iter()
        .filter(|declared| declared.name.as_str() == key)
        .flat_map(|declared| &declared.properties)
        .map(|id| id.as_str().to_owned())
        .collect();
    let reader = HostReader::new(engine, previous);
    let mut group = Vec::new();
    for id in conflicts {
        group.push(repeated(&reader, &owner, crate::MAIN_WORLD.to_owned(), id)?);
    }
    Ok(RepeatedKey {
        object_type: owner,
        fields,
        groups: vec![group],
        complete: false,
    })
}

fn repeated<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    object_type: &str,
    world: String,
    id: String,
) -> Result<RepeatedRecord, CellError> {
    let version = reader
        .object(&world, object_type, &id)?
        .map_or(0, |record| record.version);
    Ok(RepeatedRecord { world, id, version })
}

fn repeats<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    object_type: &str,
    key: &KeySpec,
) -> Result<(Vec<Vec<RepeatedRecord>>, bool), CellError> {
    let rows = KeyRows::new(previous, previous.table(object_type)?, true)?;
    let (world, id) = (rows.system(WORLD_COLUMN), rows.system(ID_COLUMN));
    let mut shared = vec![rows.system(SCOPE_COLUMN), world.clone()];
    shared.extend(
        key.properties
            .iter()
            .filter_map(|property| rows.property(property).map(|(_, column)| column)),
    );
    let shared = shared.join(", ");
    let limit = i64::try_from(MAX_LAW_CHECKED_OBJECTS)
        .map_err(|_error| CellError::OutOfRange("repeated key limit"))?;
    let listed = engine.query(
        &format!(
            "SELECT w, i, f FROM (SELECT {world} AS w, {id} AS i, MIN({id}) OVER (PARTITION BY {shared}) AS f, COUNT(*) OVER (PARTITION BY {shared}) AS n FROM {}) WHERE n > 1 ORDER BY w, f, i LIMIT ?1",
            rows.from
        ),
        params![limit],
    )?;
    let complete = u64::try_from(listed.len()).is_ok_and(|len| len < MAX_LAW_CHECKED_OBJECTS);
    let reader = HostReader::new(engine, previous);
    let mut groups: Vec<Vec<RepeatedRecord>> = Vec::new();
    let mut current = None;
    for values in listed {
        let row = SqlRow(values);
        let (world, id, first): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let record = repeated(&reader, object_type, world.clone(), id)?;
        let label = Some((world, first));
        match groups.last_mut().filter(|_| label == current) {
            Some(group) => group.push(record),
            None => groups.push(vec![record]),
        }
        current = label;
    }
    Ok((groups, complete))
}
