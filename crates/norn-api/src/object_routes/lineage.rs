use super::{
    DevHost, HostReader, MAIN_WORLD, ObjectAccess, ObjectRecord, ReadCapability, Refusal,
    ScopeQuery, SqlEngine, collection, locked, not_found, permitted, row_readable,
};
use crate::privacy::MarkingCatalog;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

const LIMIT: u64 = 32;
const MAX_DAYS: usize = 32;
pub(super) const MAX_PARTIAL_VERSIONS: u64 = 1024;
pub(super) const DAY_MS: u64 = 86_400_000;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectLineage {
    object_type: String,
    id: String,
    versions: Vec<FieldChanges>,
    truncated: bool,
    partial: bool,
    days: Vec<DayChanges>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct DayChanges {
    day: String,
    changed_properties: Vec<String>,
    withheld_properties: Vec<String>,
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
    reported_source_hidden: bool,
}

struct FoundSource {
    source: ReportedSource,
    readable: BTreeSet<String>,
    shown: bool,
}

impl FoundSource {
    fn among(mut self, changed: &[String]) -> (Option<ReportedSource>, bool) {
        self.source
            .fields
            .retain(|field, _| changed.binary_search(field).is_ok());
        if self.shown {
            (
                (!self.source.fields.is_empty()).then_some(self.source),
                false,
            )
        } else {
            let hidden = self
                .source
                .fields
                .keys()
                .any(|field| self.readable.contains(field));
            (None, hidden)
        }
    }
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

pub(super) fn recorded_call<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    receipt: &norn_cell::Receipt,
) -> Result<Option<ObjectRecord>, Refusal> {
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
    let proven = call.scope == row.scope
        && call.object_type == ty
        && call.id == write.key
        && call.version == write.version
        && reader
            .receipt_for_fact_version(MAIN_WORLD, ty, &write.key, write.version)
            .map_err(|_error| not_found())?
            .hash
            == receipt.hash;
    Ok(proven.then_some(call))
}

pub(super) struct Protection {
    pub(super) withheld: BTreeSet<String>,
    pub(super) marked: BTreeSet<String>,
}

pub(super) fn read_version<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    current: &ObjectRecord,
    version: u64,
    revealed: &BTreeSet<String>,
) -> Result<(ObjectRecord, norn_cell::Receipt, Protection), Refusal> {
    let (object_type, id) = (current.object_type.as_str(), current.id.as_str());
    let row = reader
        .object_at_version(MAIN_WORLD, object_type, id, version)
        .map_err(|_error| not_found())?
        .ok_or_else(not_found)?;
    if row.object_type != object_type
        || row.id != id
        || row.version != version
        || (version == current.version && row != *current)
    {
        return Err(not_found());
    }
    let protection = protection(reader, &row, Some(version), revealed)?.ok_or_else(not_found)?;
    let receipt = reader
        .receipt_for_fact_version(MAIN_WORLD, object_type, id, version)
        .map_err(|_error| not_found())?;
    Ok((row, receipt, protection))
}

fn reported_source<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    receipt: &norn_cell::Receipt,
    revealed: &BTreeSet<String>,
) -> Result<Option<FoundSource>, Refusal> {
    let Some(call) = recorded_call(reader, row, receipt)? else {
        return Ok(None);
    };
    let Some(source) = parse_source(row, &call) else {
        return Ok(None);
    };
    let fields = source.fields.keys().map(String::as_str);
    let found = reader
        .reported_markings(MAIN_WORLD, &call, row, fields)
        .map_err(|_error| not_found())?;
    let readable: BTreeSet<String> = found
        .listed
        .into_iter()
        .filter(|(_, labels)| labels.is_subset(revealed))
        .map(|(field, _)| field)
        .collect();
    let shown = readable.len() == source.fields.len() && found.filled.is_subset(revealed);
    Ok(Some(FoundSource {
        source,
        readable,
        shown,
    }))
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

pub(super) fn revealed_markings<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
) -> BTreeSet<String> {
    catalog
        .iter()
        .filter(|(id, marking)| {
            *id == marking.id.as_str() && *id != "norn.unknown-lineage" && host.reveals(actor, id)
        })
        .map(|(id, _)| id.clone())
        .collect()
}

pub(super) fn protection<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    row: &ObjectRecord,
    version: Option<u64>,
    revealed: &BTreeSet<String>,
) -> Result<Option<Protection>, Refusal> {
    let (ty, id) = (&row.object_type, &row.id);
    let Some(fields) = reader
        .effective_markings(MAIN_WORLD, ty, id, version)
        .map_err(|_error| not_found())?
    else {
        return Ok(None);
    };
    let Some(occurrence) = reader
        .fact_occurrence_markings(MAIN_WORLD, ty, id, version)
        .map_err(|_error| not_found())?
    else {
        return Ok(None);
    };
    let mut withheld: BTreeSet<String> = fields
        .iter()
        .filter(|(_, ids)| !ids.iter().all(|id| revealed.contains(id)))
        .map(|(field, _)| field.clone())
        .collect();
    withheld.extend(
        row.values
            .keys()
            .filter(|field| !fields.contains_key(*field))
            .cloned(),
    );
    let marked = row
        .values
        .keys()
        .filter(|field| {
            !occurrence.is_empty() || fields.get(*field).is_none_or(|ids| !ids.is_empty())
        })
        .cloned()
        .collect();
    let identity = reader
        .identity_properties(ty)
        .map_err(|_error| not_found())?;
    let hidden = !occurrence.is_subset(revealed)
        || !withheld.is_disjoint(&identity)
        || (ty == norn_kernel::ACTION_CALL_TYPE && !withheld.is_empty())
        || reader
            .observation_is_quarantined(MAIN_WORLD, row)
            .map_err(|_error| not_found())?;
    Ok((!hidden).then_some(Protection { withheld, marked }))
}

fn too_long() -> Refusal {
    Refusal::new(
        http::StatusCode::PAYLOAD_TOO_LARGE,
        "object.history_too_long",
        "the record has too many versions to show a history with protected fields withheld",
        "ask for the grant that reveals the protected fields, which reads the latest versions only",
    )
}

pub(super) fn calendar_day(day: u64) -> Result<String, Refusal> {
    let (year, month, date) = i64::try_from(day)
        .ok()
        .and_then(norn_ir::calendar::civil_from_days)
        .ok_or_else(not_found)?;
    Ok(format!("{year:04}-{month:02}-{date:02}"))
}

fn by_day(
    changes: Vec<FieldChanges>,
    withheld: &BTreeSet<String>,
) -> Result<(Vec<DayChanges>, bool), Refusal> {
    let mut days = BTreeMap::<u64, BTreeSet<String>>::new();
    for change in changes {
        let mut visible = change
            .changed_properties
            .into_iter()
            .filter(|field| !withheld.contains(field))
            .peekable();
        if visible.peek().is_some() {
            days.entry(change.logical_time.div_euclid(DAY_MS))
                .or_default()
                .extend(visible);
        }
    }
    let truncated = days.len() > MAX_DAYS;
    let days = days
        .into_iter()
        .rev()
        .take(MAX_DAYS)
        .map(|(day, changed)| {
            Ok(DayChanges {
                day: calendar_day(day)?,
                changed_properties: changed.into_iter().collect(),
                withheld_properties: withheld.iter().cloned().collect(),
            })
        })
        .collect::<Result<_, Refusal>>()?;
    Ok((days, truncated))
}

struct History<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    access: &'a dyn ObjectAccess,
    actor: &'a str,
    current: &'a ObjectRecord,
    revealed: &'a BTreeSet<String>,
}

impl<E: SqlEngine> History<'_, E> {
    fn readable(&self, row: &ObjectRecord) -> bool {
        row_readable(self.host, self.access, self.actor, row)
            && permitted(
                self.host,
                self.access,
                self.actor,
                row,
                ReadCapability::Sources,
            )
    }

    fn scan(
        &self,
        start: &mut Option<(u64, Option<(u64, u64)>)>,
        baseline: u64,
        sources: bool,
    ) -> Result<(Vec<FieldChanges>, BTreeSet<String>), Refusal> {
        let current = self.current;
        let mut withheld = BTreeSet::new();
        let mut previous = None::<ObjectRecord>;
        let mut versions = Vec::new();
        for version in baseline.max(1)..=current.version {
            let (row, body, source, hidden) = locked(self.host, self.access, start, |reader| {
                let (row, receipt, found) = read_version(reader, current, version, self.revealed)?;
                let source = if sources {
                    reported_source(reader, &row, &receipt, self.revealed)?
                } else {
                    None
                };
                Ok((row, receipt.body, source, found.withheld))
            })?;
            if !self.readable(&row) {
                return Err(not_found());
            }
            withheld.extend(hidden);
            if version > baseline {
                let changed_properties: Vec<String> = current
                    .values
                    .keys()
                    .filter(|key| {
                        row.values.get(*key) != previous.as_ref().and_then(|p| p.values.get(*key))
                    })
                    .cloned()
                    .collect();
                let (reported_source, reported_source_hidden) =
                    source.map_or((None, false), |found| found.among(&changed_properties));
                versions.push(FieldChanges {
                    version,
                    commit: body.commit_seq,
                    logical_time: body.logical_time,
                    definitions_version: body.definitions_version,
                    changed_properties,
                    reported_source,
                    reported_source_hidden,
                });
            }
            previous = Some(row);
        }
        Ok((versions, withheld))
    }
}

#[utoipa::path(get, path = "/v1/objects/{type}/{id}/lineage", operation_id = "get_object_lineage",
    params(ScopeQuery, ("type" = String, Path), ("id" = String, Path)),
    responses(
        (status = 200, description = "Changes to current properties across the latest 32 proven versions, newest first. Reported sources are declarations from the same committed action, not independent source verification. `reportedSource` is shown when the caller may see every property it lists and every property the inputs of that action filled, on any record. Otherwise it is null, and `reportedSourceHidden` is true when the caller may see at least one of the listed properties that changed. A source can also contain a value that the action saved in no property. No property protects that value, so do not put private values in a source. Historical values are omitted. When the caller may not see every property, `partial` is true, `versions` is empty and `days` lists the latest 32 UTC days on which a visible property changed. `withheldProperties` names the protected properties and is the same for every day; it does not say whether one changed. Changes to protected properties are left out.", body = ObjectLineage),
        (status = 400, description = "Invalid request", body = Refusal),
        (status = 403, description = "Scope or authority denied", body = Refusal),
        (status = 404, description = "Object or its evidence unavailable", body = Refusal),
        (status = 409, description = "Snapshot moved", body = Refusal),
        (status = 413, description = "The record has more than 1024 versions and some properties are withheld from the caller (`object.history_too_long`)", body = Refusal)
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
    let (current, revealed, protected) = locked(host, access, &mut start, |reader| {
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
        let revealed = revealed_markings(host, &actor, &host.marking_catalog(reader)?);
        let protected = protection(reader, &row, None, &revealed)?
            .ok_or_else(not_found)?
            .withheld;
        Ok((row, revealed, protected))
    })?;
    let history = History {
        host,
        access,
        actor: &actor,
        current: &current,
        revealed: &revealed,
    };
    if !history.readable(&current) {
        return Err(not_found());
    }
    let document = |versions, days, partial, truncated| ObjectLineage {
        object_type: object_type.into(),
        id: id.into(),
        versions,
        truncated,
        partial,
        days,
    };
    if protected.is_empty() {
        let baseline = current.version.saturating_sub(LIMIT);
        let (mut versions, withheld) = history.scan(&mut start, baseline, true)?;
        if withheld.is_empty() {
            versions.reverse();
            return Ok(document(versions, Vec::new(), false, baseline > 0));
        }
    }
    if current.version > MAX_PARTIAL_VERSIONS {
        return Err(too_long());
    }
    let (versions, mut withheld) = history.scan(&mut start, 0, false)?;
    withheld.extend(protected);
    let (days, truncated) = by_day(versions, &withheld)?;
    Ok(document(Vec::new(), days, true, truncated))
}
