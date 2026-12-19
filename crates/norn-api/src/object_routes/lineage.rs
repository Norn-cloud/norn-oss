use super::{
    DevHost, HostReader, MAIN_WORLD, ObjectAccess, ObjectRecord, ReadCapability, Refusal,
    ScopeQuery, SqlEngine, collection, locked, not_found, permitted, row_readable,
};
use serde::Serialize;
use utoipa::ToSchema;

const LIMIT: u64 = 32;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectLineage {
    object_type: String,
    id: String,
    versions: Vec<FieldChanges>,
    truncated: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct FieldChanges {
    version: u64,
    commit: u64,
    logical_time: u64,
    definitions_version: u64,
    changed_properties: Vec<String>,
}

fn unmarked<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    version: Option<u64>,
) -> Result<(), Refusal> {
    let clear = reader
        .effective_markings(MAIN_WORLD, &row.object_type, &row.id, version)
        .map_err(|_error| not_found())?
        .is_some_and(|fields| fields.values().all(Vec::is_empty))
        && reader
            .fact_occurrence_markings(MAIN_WORLD, &row.object_type, &row.id, version)
            .map_err(|_error| not_found())?
            .is_some_and(|marks| marks.is_empty());
    if !clear
        || reader
            .observation_is_quarantined(MAIN_WORLD, row)
            .map_err(|_error| not_found())?
    {
        return Err(not_found());
    }
    Ok(())
}

#[utoipa::path(get, path = "/v1/objects/{type}/{id}/lineage", operation_id = "get_object_lineage",
    params(ScopeQuery, ("type" = String, Path), ("id" = String, Path)),
    responses(
        (status = 200, description = "Changes to current properties across the latest 32 proven versions, newest first. Historical values and external source references are omitted.", body = ObjectLineage),
        (status = 400, description = "Invalid request", body = Refusal),
        (status = 403, description = "Scope or authority denied", body = Refusal),
        (status = 404, description = "Object or its evidence unavailable", body = Refusal),
        (status = 409, description = "Snapshot moved", body = Refusal)
    )
)]
pub fn get_object_lineage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    access: &dyn ObjectAccess,
) -> Result<ObjectLineage, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let mut start = None;
    let current = locked(host, access, &mut start, |reader| {
        if !reader.model().has_type(object_type) {
            return Err(not_found());
        }
        let row = reader
            .object(MAIN_WORLD, object_type, id)
            .map_err(|_error| not_found())?
            .ok_or_else(not_found)?;
        if row.version == 0
            || row.object_type != object_type
            || !reader
                .run_question_source_types(MAIN_WORLD, object_type, id)
                .map_err(|_error| not_found())?
                .is_empty()
        {
            return Err(not_found());
        }
        unmarked(reader, &row, None)?;
        Ok(row)
    })?;
    let readable = |row: &ObjectRecord| {
        row_readable(host, access, &actor, row)
            && permitted(host, access, &actor, row, ReadCapability::Sources)
    };
    if !readable(&current) {
        return Err(not_found());
    }
    let baseline = current.version.saturating_sub(LIMIT);
    let mut previous = None::<ObjectRecord>;
    let mut versions = Vec::new();
    for version in baseline.max(1)..=current.version {
        let (row, body) = locked(host, access, &mut start, |reader| {
            let row = reader
                .object_at_version(MAIN_WORLD, object_type, id, version)
                .map_err(|_error| not_found())?
                .ok_or_else(not_found)?;
            if row.object_type != object_type
                || row.id != id
                || row.version != version
                || (version == current.version && row != current)
            {
                return Err(not_found());
            }
            unmarked(reader, &row, Some(version))?;
            let receipt = reader
                .receipt_for_fact_version(MAIN_WORLD, object_type, id, version)
                .map_err(|_error| not_found())?;
            Ok((row, receipt.body))
        })?;
        if !readable(&row) {
            return Err(not_found());
        }
        if version > baseline {
            let changed_properties = current
                .values
                .keys()
                .filter(|key| {
                    row.values.get(*key) != previous.as_ref().and_then(|p| p.values.get(*key))
                })
                .cloned()
                .collect();
            versions.push(FieldChanges {
                version,
                commit: body.commit_seq,
                logical_time: body.logical_time,
                definitions_version: body.definitions_version,
                changed_properties,
            });
        }
        previous = Some(row);
    }
    versions.reverse();
    Ok(ObjectLineage {
        object_type: object_type.into(),
        id: id.into(),
        versions,
        truncated: baseline > 0,
    })
}
