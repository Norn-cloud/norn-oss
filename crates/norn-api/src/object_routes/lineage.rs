use super::{
    DevHost, HostReader, MAIN_WORLD, ObjectAccess, ObjectRecord, ReadCapability, Refusal,
    ScopeQuery, SqlEngine, collection, locked, not_found, permitted, row_readable,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    reported_source: Option<ReportedSource>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReportedSource {
    #[schema(schema_with = crate::objects::source_record_schema)]
    source_record_ref: norn_ir::SourceRecordRef,
    source_version: String,
    #[schema(value_type = String)]
    mapping_version: norn_ir::MappingVersion,
    fields: BTreeMap<String, ReportedRule>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReportedRule {
    source_fields: Vec<String>,
    transform: String,
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:@-".contains(&c))
}

fn reported_source<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    receipt: &norn_cell::Receipt,
) -> Result<Option<ReportedSource>, Refusal> {
    let ty = norn_kernel::ACTION_CALL_TYPE;
    let mut writes = receipt.body.written.iter().filter(|w| w.object_type == ty);
    let Some(write) = writes.next() else {
        return Ok(None);
    };
    if writes.next().is_some() || write.version != 1 {
        return Ok(None);
    }
    let Some(call) = reader
        .object_at_version(MAIN_WORLD, ty, &write.key, write.version)
        .map_err(|_error| not_found())?
    else {
        return Ok(None);
    };
    if call.scope != row.scope
        || call.object_type != ty
        || call.id != write.key
        || reader
            .receipt_for_fact_version(MAIN_WORLD, ty, &write.key, write.version)
            .map_err(|_error| not_found())?
            .hash
            != receipt.hash
        || !is_unmarked(reader, &call, Some(write.version))?
        || !is_unmarked(reader, &call, None)?
    {
        return Ok(None);
    }
    Ok(parse_source(row, &call))
}

fn parse_source(row: &ObjectRecord, call: &ObjectRecord) -> Option<ReportedSource> {
    let record = norn_kernel::ActionCallRecord::from_values(&call.values)?;
    if record.object.object_type.as_str() != row.object_type || record.object.key != row.id {
        return None;
    }
    let input = record.input.get("input")?.as_object()?;
    let raw = input.get("norn_source_mapping")?.as_str()?;
    if raw.len() > 4096 {
        return None;
    }
    let source: ReportedSource = serde_json::from_str(raw).ok()?;
    let reference = &source.source_record_ref;
    if !identifier(&reference.system)
        || !reference.record.split('/').all(identifier)
        || !identifier(&source.source_version)
        || !identifier(source.mapping_version.as_str())
        || source.fields.is_empty()
        || source.fields.values().any(|rule| {
            !identifier(&rule.transform)
                || rule.source_fields.is_empty()
                || !rule.source_fields.iter().all(|field| identifier(field))
        })
    {
        return None;
    }
    Some(source)
}

fn is_unmarked<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    version: Option<u64>,
) -> Result<bool, Refusal> {
    let clear = reader
        .effective_markings(MAIN_WORLD, &row.object_type, &row.id, version)
        .map_err(|_error| not_found())?
        .is_some_and(|fields| fields.values().all(Vec::is_empty))
        && reader
            .fact_occurrence_markings(MAIN_WORLD, &row.object_type, &row.id, version)
            .map_err(|_error| not_found())?
            .is_some_and(|marks| marks.is_empty());
    Ok(clear
        && !reader
            .observation_is_quarantined(MAIN_WORLD, row)
            .map_err(|_error| not_found())?)
}

fn known<'r>(row: &'r ObjectRecord, property: &str) -> Option<&'r norn_ir::RuntimeValue> {
    row.values.get(property).filter(|value| !value.is_null())
}

fn same_record(left: &ObjectRecord, right: &ObjectRecord) -> bool {
    left.object_type == right.object_type
        && left.id == right.id
        && left.scope == right.scope
        && left.version == right.version
        && left
            .values
            .keys()
            .chain(right.values.keys())
            .all(|property| known(left, property) == known(right, property))
}

#[utoipa::path(get, path = "/v1/objects/{type}/{id}/lineage", operation_id = "get_object_lineage",
    params(ScopeQuery, ("type" = String, Path), ("id" = String, Path)),
    responses(
        (status = 200, description = "Changes to current properties across the latest 32 proven versions, newest first. Reported sources are declarations from the same committed action, not independent source verification. Historical values are omitted.", body = ObjectLineage),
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
            || !is_unmarked(reader, &row, None)?
        {
            return Err(not_found());
        }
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
        let (row, body, source) = locked(host, access, &mut start, |reader| {
            let row = reader
                .object_at_version(MAIN_WORLD, object_type, id, version)
                .map_err(|_error| not_found())?
                .ok_or_else(not_found)?;
            if row.object_type != object_type
                || row.id != id
                || row.version != version
                || (version == current.version && !same_record(&row, &current))
                || !is_unmarked(reader, &row, Some(version))?
            {
                return Err(not_found());
            }
            let receipt = reader
                .receipt_for_fact_version(MAIN_WORLD, object_type, id, version)
                .map_err(|_error| not_found())?;
            let source = reported_source(reader, &row, &receipt)?;
            Ok((row, receipt.body, source))
        })?;
        if !readable(&row) {
            return Err(not_found());
        }
        if version > baseline {
            let changed_properties: Vec<String> = current
                .values
                .keys()
                .filter(|key| known(&row, key) != previous.as_ref().and_then(|p| known(p, key)))
                .cloned()
                .collect();
            let reported_source = source.and_then(|mut source| {
                source
                    .fields
                    .retain(|field, _| changed_properties.binary_search(field).is_ok());
                (!source.fields.is_empty()).then_some(source)
            });
            versions.push(FieldChanges {
                version,
                commit: body.commit_seq,
                logical_time: body.logical_time,
                definitions_version: body.definitions_version,
                changed_properties,
                reported_source,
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
