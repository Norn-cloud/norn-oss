use std::collections::{BTreeMap, BTreeSet};

pub mod activity;
mod indexed_grid;
pub mod lineage;
mod snapshot;

pub(crate) use snapshot::{StoreState, Version, locked, locked_store, version_of};

use crate::{
    authz::{
        ReadCapability::{self, Population, Values},
        ReadRequest, read_denied,
    },
    host::{DevHost, Reads},
    object_query::{self, Bound, Cursor, ObjectQueryParams},
    objects::{NornAppliedQuery, NornQueryTotal},
    privacy::{
        self, DisclosedObject, DisclosedObjectPage, DisclosedObjectQueryPage,
        DisclosedQueriedObject,
        cell_disclosure::disclosed_batch,
        disclosure::{
            DisclosedListed, note_marked_record, noting_marked_records, project_listed_row,
            project_object, project_object_page, project_object_query_page,
        },
        row_visibility::{Disclosure, Grant, compose, disclose_matching_rows, grant},
    },
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_cell::{
    HostReader, MAIN_WORLD, ObjectRecord,
    disclosure::{KeptTotal, ReadMarkings, TotalState},
    engine::SqlEngine,
};

pub const MAX_PAGE: usize = 100;
pub const SCAN_BATCH: usize = 256;

pub trait ObjectAccess: Send + Sync {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal>;

    fn is_row_independent_mapping(&self) -> bool {
        false
    }

    #[doc(hidden)]
    fn read_version(&self) -> Option<(u64, Option<(u64, u64)>)> {
        None
    }

    #[doc(hidden)]
    fn within_snapshot(&self) {}
}

pub(crate) fn not_found() -> Refusal {
    Refusal::new(
        http::StatusCode::NOT_FOUND,
        "object.not_found",
        "no such readable object",
        "the object does not exist or is not readable by this principal",
    )
}

fn unread(error: norn_cell::CellError) -> Refusal {
    if error.is_storage_failure() {
        Refusal::host(error)
    } else {
        not_found()
    }
}

pub(crate) fn unless_failed<T>(
    read: Result<T, norn_cell::CellError>,
) -> Result<Option<T>, Refusal> {
    match read {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.is_storage_failure() => Err(unread(error)),
        Err(_unproven) => Ok(None),
    }
}

pub(crate) fn mapped(
    host_scope: &CellScope,
    access: &dyn ObjectAccess,
    actor: &str,
    capability: ReadCapability,
    object_type: &str,
    row: Option<&ObjectRecord>,
) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
    if actor.trim().is_empty() {
        return Err(read_denied());
    }
    let request = access
        .access(host_scope, actor, capability, object_type, row)
        .map_err(|_denial| read_denied())?;
    let resource = request.resource();
    let physical_scope = host_scope.key();
    let row = row.map(|row| privacy::read_binding::RowFields {
        object_type: &row.object_type,
        id: &row.id,
        scope: &row.scope,
    });
    let binding_matches =
        privacy::read_binding::mapped_read_matches(privacy::read_binding::MappedReadFields {
            actor,
            subject_id: &request.principal().subject_id,
            requested_type: object_type,
            resource_type: &resource.object_type,
            resource_id: &resource.id,
            row,
            physical_scope: &physical_scope,
        });
    if !binding_matches {
        return Err(read_denied());
    }
    Ok(request)
}

pub(crate) fn row_readable<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    row: &ObjectRecord,
) -> bool {
    [Population, Values]
        .into_iter()
        .all(|capability| permitted(host, access, actor, row, capability))
}

pub(crate) fn row_and_sources_readable<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    row: &ObjectRecord,
    sources: &[norn_cell::flow_run::RunQuestionSource],
) -> bool {
    row_readable(host, access, actor, row)
        && question_sources_permitted(host, access, actor, sources, Population)
        && question_sources_permitted(host, access, actor, sources, Values)
}

pub(crate) fn question_sources_permitted<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    sources: &[norn_cell::flow_run::RunQuestionSource],
    capability: ReadCapability,
) -> bool {
    let check_cap = |source_type: &str, cap: ReadCapability| -> bool {
        let collection_ok =
            mapped(host.scope(), access, actor, cap, source_type, None).is_ok_and(|request| {
                host.read_unconditional(&ReadRequest {
                    capability: cap,
                    access: &request,
                })
            });
        if !collection_ok {
            return false;
        }
        let every = ObjectRecord {
            object_type: source_type.to_owned(),
            id: norn_cell::compute::ALL_MEMBERS.to_owned(),
            scope: host.scope().key(),
            version: 0,
            values: std::collections::BTreeMap::new(),
        };
        mapped(host.scope(), access, actor, cap, source_type, Some(&every)).is_ok_and(|request| {
            host.read_unconditional(&ReadRequest {
                capability: cap,
                access: &request,
            })
        })
    };
    sources.iter().all(|req| {
        check_cap(&req.source_type, capability)
            && (!req.requires_sources || check_cap(&req.source_type, ReadCapability::Sources))
    })
}

pub(crate) type EffectiveProperties = Vec<(String, Option<norn_ir::PropertyType>)>;

pub(crate) fn effective_properties<E: SqlEngine>(
    host: &Reads<'_, E>,
    object_type: &str,
) -> Result<Option<EffectiveProperties>, Refusal> {
    host.with_store(|store| {
        if !store.model().has_type(object_type) {
            return Ok(None);
        }
        store
            .model()
            .effective_property_types(object_type)
            .map(Some)
            .map_err(Refusal::host)
    })
}

fn note_marked_terms<E: SqlEngine>(
    host: &Reads<'_, E>,
    object_type: &str,
    query: &object_query::ObjectQuery,
) -> Result<(), Refusal> {
    let compared = query.compared();
    if compared.is_empty() {
        return Ok(());
    }
    host.with_store(|store| {
        if store
            .model()
            .marks_any_property(object_type, &compared)
            .map_err(Refusal::host)?
        {
            note_marked_record();
        }
        Ok(())
    })
}

pub(crate) fn collection<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    access: &dyn ObjectAccess,
) -> Result<String, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let request = mapped(host.scope(), access, actor, Population, object_type, None)?;
    host.definition_read()?;
    host.read_allowed(
        scope,
        &ReadRequest {
            capability: Population,
            access: &request,
        },
    )?;
    Ok(actor.to_owned())
}

pub fn get_object_page<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    after: Option<&str>,
    limit: usize,
    access: &dyn ObjectAccess,
) -> Result<DisclosedObjectPage, Refusal> {
    let actor = collection(host, scope, actor, object_type, access)?;
    if limit == 0 || limit > MAX_PAGE {
        return Err(Refusal::invalid(format!("limit must be 1..={MAX_PAGE}")));
    }
    let mut records = Vec::new();
    let mut quarantine_count: u64 = 0;
    let mut snapshot = None;
    let mut cursor = after.map(str::to_owned);
    let mut visibility_cache = RowVisibilityCache::new(host, access, &actor);
    loop {
        let batch = locked(host, access, &mut snapshot, |reader| {
            if !reader.model().has_type(object_type) {
                return Err(not_found());
            }
            rows_with_sources(
                reader,
                reader.governed_objects_after(
                    MAIN_WORLD,
                    object_type,
                    cursor.as_deref(),
                    SCAN_BATCH,
                ),
            )
        })?;
        let exhausted = batch.len() < SCAN_BATCH;
        cursor = batch.last().map(|(row, _)| row.id.clone());
        let visible = grid_visibility_cached(&mut visibility_cache, batch);
        let checked = held_marked_disclosed(host, access, &actor, None, visible, &mut snapshot)?;
        for observed in checked.rows {
            let (identity, values, markings) = match observed {
                ObservedRow::Quarantined => {
                    quarantine_count = quarantine_count.saturating_add(1);
                    continue;
                }
                ObservedRow::Withheld(_) => continue,
                ObservedRow::Projected(identity, values, markings) => (identity, values, markings),
            };
            let last_seen = identity.id.clone();
            records.push(project_object(
                host,
                &actor,
                &checked.catalog,
                identity,
                values,
                markings.by_field(),
            ));
            if records.len() == limit {
                return Ok(project_object_page(
                    object_type.to_owned(),
                    records,
                    quarantine_count,
                    Some(last_seen),
                ));
            }
        }
        if exhausted {
            return Ok(project_object_page(
                object_type.to_owned(),
                records,
                quarantine_count,
                None,
            ));
        }
    }
}

pub(crate) fn snapshot_unavailable() -> Refusal {
    Refusal::new(
        http::StatusCode::SERVICE_UNAVAILABLE,
        "object.snapshot_unavailable",
        "the cell cannot read a consistent page",
        "this engine offers no database revision, so a page cannot prove it saw one snapshot",
    )
}

pub(crate) fn snapshot_moved() -> Refusal {
    let mut refusal = Refusal::new(
        http::StatusCode::CONFLICT,
        "object.snapshot_moved",
        "the cell changed while the page was read",
        "repeat the read; a page is never assembled from two snapshots",
    );
    refusal.retryable = true;
    refusal
}

pub fn get_object<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    access: &dyn ObjectAccess,
) -> Result<DisclosedObject, Refusal> {
    let actor = collection(host, scope, actor, object_type, access)?;
    let (observed, catalog) = observed_object(host, access, &actor, object_type, id)?;
    let ObservedRow::Projected(identity, values, markings) = observed else {
        return Err(not_found());
    };
    Ok(project_object(
        host,
        &actor,
        &catalog,
        identity,
        values,
        markings.by_field(),
    ))
}

pub const MAX_QUERY_SCAN: usize = 10_000;
const FIRST_TOTAL: usize = 256;

pub(crate) struct Scan {
    pub(crate) listed: Vec<DisclosedListed>,
    pub(crate) quarantined: u64,
    pub(crate) exhausted: bool,
    version: Version,
}

pub(crate) fn permitted<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    row: &ObjectRecord,
    capability: ReadCapability,
) -> bool {
    mapped(
        host.scope(),
        access,
        actor,
        capability,
        &row.object_type,
        Some(row),
    )
    .is_ok_and(|request| {
        host.read_permitted(&ReadRequest {
            capability,
            access: &request,
        })
    })
}

pub(crate) use privacy::row_visibility::RowIdentity;

pub(crate) type RowValues =
    privacy::row_visibility::RowValues<BTreeMap<String, norn_ir::RuntimeValue>>;

impl RowIdentity {
    pub(crate) fn with_values(self, data: RowValues) -> ObjectRecord {
        ObjectRecord {
            object_type: self.object_type,
            id: self.id,
            scope: self.scope,
            version: data.version,
            values: data.values,
        }
    }
}

pub(crate) type ObservedRow = Disclosure<RowIdentity, RowValues, ReadMarkings>;

pub(crate) struct RowDisclosures {
    pub(crate) rows: Vec<ObservedRow>,
    pub(crate) catalog: privacy::MarkingCatalog,
}

pub(crate) fn held_marked_disclosed<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    actor: &str,
    ceiling: Option<&BTreeSet<String>>,
    seen: Vec<(bool, ObjectRecord)>,
    start: &mut Option<Version>,
) -> Result<RowDisclosures, Refusal> {
    locked_store(host, access, start, |store, reader| {
        let records = seen.iter().map(|(_, row)| row).collect::<Vec<_>>();
        let catalog = host.marking_catalog(reader)?;
        let evidence = disclosed_batch(host, store, actor, &catalog, ceiling, &records)?;
        let pending = seen
            .into_iter()
            .map(|(values, row)| {
                let identity = RowIdentity {
                    object_type: row.object_type,
                    id: row.id,
                    scope: row.scope,
                };
                let payload = RowValues {
                    version: row.version,
                    values: row.values,
                };
                (values, identity, payload)
            })
            .collect();
        let rows = disclose_matching_rows(pending, evidence).ok_or_else(|| {
            Refusal::host(norn_cell::CellError::OutOfRange("grid metadata batch"))
        })?;
        Ok(RowDisclosures { rows, catalog })
    })
}

pub(crate) type RowWithSources = (ObjectRecord, Vec<norn_cell::flow_run::RunQuestionSource>);

pub(crate) fn rows_with_sources<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    rows: Result<Vec<ObjectRecord>, norn_cell::CellError>,
) -> Result<Vec<RowWithSources>, Refusal> {
    reader
        .run_question_sources_batch(MAIN_WORLD, rows.map_err(Refusal::host)?)
        .map_err(Refusal::host)
}

pub(crate) struct RowVisibilityCache<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    access: &'a dyn ObjectAccess,
    actor: &'a str,
    uniform_mapping: bool,
    by_type: std::collections::BTreeMap<String, Option<(bool, bool)>>,
}

impl<'a, E: SqlEngine> RowVisibilityCache<'a, E> {
    pub(crate) fn new(host: &'a DevHost<E>, access: &'a dyn ObjectAccess, actor: &'a str) -> Self {
        Self {
            host,
            access,
            actor,
            uniform_mapping: access.is_row_independent_mapping(),
            by_type: std::collections::BTreeMap::new(),
        }
    }

    pub(crate) fn whole_type(&mut self, object_type: &str, scope: &str) -> (bool, bool) {
        let every = ObjectRecord {
            object_type: object_type.to_owned(),
            id: norn_cell::compute::ALL_MEMBERS.to_owned(),
            scope: scope.to_owned(),
            version: 0,
            values: BTreeMap::new(),
        };
        self.decide(&every)
    }

    pub(crate) fn decide(&mut self, row: &ObjectRecord) -> (bool, bool) {
        if row.scope != self.host.scope().key() {
            return (false, false);
        }
        if self.uniform_mapping {
            if let Some(cached) = self.by_type.get(&row.object_type) {
                if let Some(pair) = *cached {
                    return pair;
                }
            } else if self
                .host
                .authorizer
                .read_is_row_independent(&row.object_type)
            {
                let pop = permitted(self.host, self.access, self.actor, row, Population);
                let vals = pop && permitted(self.host, self.access, self.actor, row, Values);
                self.by_type
                    .insert(row.object_type.clone(), Some((pop, vals)));
                return (pop, vals);
            } else {
                self.by_type.insert(row.object_type.clone(), None);
            }
        }
        let pop = permitted(self.host, self.access, self.actor, row, Population);
        let vals = pop && permitted(self.host, self.access, self.actor, row, Values);
        (pop, vals)
    }
}

pub(crate) fn grid_visibility_cached<E: SqlEngine>(
    cache: &mut RowVisibilityCache<'_, E>,
    rows: Vec<RowWithSources>,
) -> Vec<(bool, ObjectRecord)> {
    rows.into_iter()
        .filter_map(|(row, sources)| {
            let (pop, vals) = cache.decide(&row);
            if !pop {
                return None;
            }
            let source_pop = question_sources_permitted(
                cache.host,
                cache.access,
                cache.actor,
                &sources,
                Population,
            );
            if !source_pop {
                return None;
            }
            let source_values = vals
                && question_sources_permitted(
                    cache.host,
                    cache.access,
                    cache.actor,
                    &sources,
                    Values,
                );
            match compose(grant(pop, vals), grant(source_pop, source_values)) {
                Grant::Hidden => None,
                Grant::Population => Some((false, row)),
                Grant::Values => Some((true, row)),
            }
        })
        .collect()
}

struct QuarantineSummary {
    count: u64,
    all_held: bool,
}

pub(crate) fn reads_whole_types<E: SqlEngine>(
    host: &DevHost<E>,
    model: &norn_cell::Model,
    visibility_cache: &RowVisibilityCache<'_, E>,
    object_type: &str,
) -> bool {
    visibility_cache.uniform_mapping
        && model
            .object_types()
            .map(|definition| definition.name.as_str())
            .filter(|name| model.is_a(name, object_type))
            .all(|name| host.authorizer.read_is_row_independent(name))
}

fn kept_total_within<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    (actor, object_type): (&str, &str),
    start: &mut Option<Version>,
    visibility_cache: &mut RowVisibilityCache<'_, E>,
) -> Result<TotalState, Refusal> {
    locked_store(host, access, start, |store, reader| {
        if !reader.model().has_type(object_type) {
            return Err(not_found());
        }
        if !reads_whole_types(host, reader.model(), visibility_cache, object_type) {
            return Ok(TotalState::NotKept);
        }
        let catalog = host.marking_catalog(reader)?;
        let total = privacy::cell_disclosure::kept_total(
            host,
            store,
            (actor, object_type),
            &catalog,
            |name, scope| visibility_cache.whole_type(name, scope),
        )?;
        if matches!(total, TotalState::Counted(kept) if kept.marked) {
            note_marked_record();
        }
        Ok(total)
    })
}

fn quarantine_count_within<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    (actor, object_type): (&str, &str),
    total_wanted: bool,
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<QuarantineSummary, Refusal> {
    let (roots, all_held) = locked(host, access, start, |reader| {
        let model = reader.model();
        if !model.has_type(object_type) {
            return Err(not_found());
        }
        let held = reader
            .quarantined_object_types(object_type)
            .map_err(Refusal::host)?;
        let all_held = !held.is_empty()
            && model
                .object_types()
                .map(|definition| definition.name.as_str())
                .filter(|name| model.is_a(name, object_type))
                .all(|name| held.contains(name));
        let roots = held
            .iter()
            .filter(|candidate| {
                !held
                    .iter()
                    .any(|other| other != *candidate && model.is_a(candidate, other))
            })
            .cloned()
            .collect::<Vec<_>>();
        Ok((roots, all_held))
    })?;
    if !total_wanted {
        return Ok(QuarantineSummary { count: 0, all_held });
    }
    if !roots.is_empty()
        && let TotalState::Counted(kept) =
            kept_total_within(host, access, (actor, object_type), start, visibility_cache)?
    {
        return Ok(QuarantineSummary {
            count: kept.held,
            all_held,
        });
    }
    let mut count = 0_u64;
    for held_type in roots {
        let mut after = None;
        loop {
            let batch = locked(host, access, start, |reader| {
                rows_with_sources(
                    reader,
                    reader.governed_objects_after(
                        MAIN_WORLD,
                        &held_type,
                        after.as_deref(),
                        SCAN_BATCH,
                    ),
                )
            })?;
            let ended = batch.len() < SCAN_BATCH;
            after = batch.last().map(|(row, _)| row.id.clone());
            let seen = grid_visibility_cached(visibility_cache, batch);
            let checked = held_marked_disclosed(host, access, actor, None, seen, start)?;
            for observed in checked.rows {
                if matches!(observed, ObservedRow::Quarantined) {
                    note_marked_record();
                    count = count.saturating_add(1);
                }
            }
            if ended {
                break;
            }
        }
    }
    Ok(QuarantineSummary { count, all_held })
}

type ScanContext<'scan, 'request, E> = (
    &'scan mut Option<Version>,
    &'scan mut RowVisibilityCache<'request, E>,
);

fn listed_when(
    compared_raw: bool,
    read: impl FnOnce() -> Option<DisclosedListed>,
    wanted: impl FnOnce(&DisclosedListed) -> bool,
) -> Option<DisclosedListed> {
    let (row, marked) = noting_marked_records(read);
    let listed = row.filter(wanted);
    if marked && (listed.is_some() || !compared_raw) {
        note_marked_record();
    }
    listed
}

fn scan_listed_where<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    context @ (actor, object_type): (&str, &str),
    (after, want, max, total_wanted): (Option<&str>, usize, usize, bool),
    query: &object_query::ObjectQuery,
    (start, visibility_cache): ScanContext<'_, '_, E>,
) -> Result<Scan, Refusal> {
    let filter = query.filter.as_slice();
    let compared = query.compared();
    let index = if filter.is_empty() {
        None
    } else {
        locked(host, access, start, |reader| {
            if !reader.model().has_type(object_type) {
                return Err(not_found());
            }
            indexed_grid::residual_filter_index(host, reader, object_type, filter)
        })?
    };
    let quarantine = quarantine_count_within(
        host,
        access,
        context,
        total_wanted,
        (start, visibility_cache),
    )?;
    let mut scan = Scan {
        listed: Vec::new(),
        quarantined: quarantine.count,
        exhausted: false,
        version: start.unwrap_or_default(),
    };
    if quarantine.all_held {
        scan.exhausted = true;
        locked(host, access, start, |_| Ok(()))?;
        scan.version = start.unwrap_or_default();
        return Ok(scan);
    }
    let mut cursor = after.map(str::to_owned);
    let mut take = want.min(SCAN_BATCH);
    loop {
        let batch = locked(host, access, start, |reader| {
            if !reader.model().has_type(object_type) {
                return Err(not_found());
            }
            let rows = if let Some((index, equal)) = &index {
                reader.governed_grid_candidates(
                    MAIN_WORLD,
                    object_type,
                    norn_cell::flow_run::GridIndexPage {
                        index,
                        equal: Some(equal),
                        seek: norn_cell::flow_run::GridSeek::Id(cursor.as_deref()),
                        limit: take,
                    },
                )
            } else {
                reader.governed_objects_after(MAIN_WORLD, object_type, cursor.as_deref(), take)
            };
            rows_with_sources(reader, rows)
        })?;
        let ended = batch.len() < take;
        if let Some((last, _)) = batch.last() {
            cursor = Some(last.id.clone());
        }
        take = take.saturating_mul(2).min(SCAN_BATCH);
        let seen = grid_visibility_cached(visibility_cache, batch);
        let checked = held_marked_disclosed(host, access, actor, None, seen, start)?;
        for observed in checked.rows {
            match observed {
                ObservedRow::Quarantined => {}
                ObservedRow::Withheld(_) | ObservedRow::Projected(..) => {
                    scan.listed.extend(listed_when(
                        index.is_some(),
                        || {
                            project_listed_row(host, actor, &checked.catalog, observed)
                                .inspect(|row| row.note_compared(&compared))
                        },
                        |row| object_query::matches(filter, row.comparable_values()),
                    ));
                }
            }
            if scan.listed.len() > max || scan.listed.len() >= want {
                locked(host, access, start, |_| Ok(()))?;
                scan.version = start.unwrap_or_default();
                return Ok(scan);
            }
        }
        if ended {
            scan.exhausted = true;
            locked(host, access, start, |_| Ok(()))?;
            scan.version = start.unwrap_or_default();
            return Ok(scan);
        }
    }
}

pub(crate) fn scan_bound_exceeded() -> Refusal {
    Refusal::new(
        http::StatusCode::PAYLOAD_TOO_LARGE,
        "object.scan_bound_exceeded",
        "the collection is too large to sort or filter in one scan",
        "page without sort or filter, which streams by id",
    )
}

fn continued(text: Option<&str>, bound: Bound) -> Result<Option<Cursor>, Refusal> {
    text.map(|text| {
        Cursor::decode(text)
            .filter(|cursor| cursor.bound == bound)
            .ok_or_else(object_query::cursor_invalid)
    })
    .transpose()
}

#[doc = " HOST-READ-3: one page of a grid query over a concept's objects."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A denied gate (the opaque 403), an undeclared type (404), an invalid query"]
#[doc = " (400 with every violation), a cursor that does not continue it (400"]
#[doc = " `query.cursor_invalid`), a commit since the cursor (409"]
#[doc = " `object.snapshot_moved`), a residual sort over more matches than one scan"]
#[doc = " (413), or a host failure."]
#[utoipa::path(get, path = "/v1/objects/{type}", operation_id = "query_objects", params(ScopeQuery, ObjectQueryParams, crate::object_query::SeenParams, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded.")), responses((status = 200, description = "One page of the concept's objects in the applied order, under the caller's visibility: a row it may count but not read is listed as withheld, with nothing value-derived.", body = crate::objects::NornObjectQueryPage), (status = 400, description = "The request was refused as invalid. `request.invalid`: an unknown or repeated query parameter, a query over the host bound, or a path segment that is not UTF-8 once decoded. `query.invalid`: the limit, sort, filter or cursor does not hold, with every violation as a diagnostic and a pointer into the request; a cursor that does not continue this query for this caller is the diagnostic `query.cursor_invalid`.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 404, description = "The request was refused: the type is not declared in this cell.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable from the first page): the cell committed while the page was read, between two scan batches of a first page or since the cursor was issued; a page is never assembled from two snapshots.", body = Refusal), (status = 413, description = "The request was refused (`object.scan_bound_exceeded`): a residual sort would retain more than 10,000 matching rows in one scan; a query without a sort streams by id.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused; repeat it. `object.reads_busy`: too many reads are waiting. `object.read_expired`: the read took too long, and a page is never returned in part. `object.snapshot_unavailable`: the engine cannot pin one snapshot for the read; the shipped engines do not return it.", body = Refusal)))]
pub fn get_object_query<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    params: &ObjectQueryParams,
    access: &dyn ObjectAccess,
) -> Result<DisclosedObjectQueryPage, Refusal> {
    get_object_query_within(
        host,
        (scope, actor),
        object_type,
        params,
        access,
        (MAX_QUERY_SCAN, FIRST_TOTAL),
    )
}

#[doc(hidden)]
pub fn get_object_query_within<E: SqlEngine>(
    host: &Reads<'_, E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    object_type: &str,
    params: &ObjectQueryParams,
    access: &dyn ObjectAccess,
    (max_scan, first_total): (usize, usize),
) -> Result<DisclosedObjectQueryPage, Refusal> {
    let actor = collection(host, scope, actor, object_type, access)?;
    let properties = effective_properties(host, object_type)?.ok_or_else(not_found)?;
    let query = object_query::parse(params, &properties)?;
    note_marked_terms(host, object_type, &query)?;
    let bound = Cursor::bound(&query.normalized(object_type), &host.scope().key(), &actor);
    let cursor = continued(query.after.as_deref(), bound)?;
    let mut start = None;
    if let Some(cursor) = &cursor {
        locked(host, access, &mut start, |_| Ok(()))?;
        if !start.is_some_and(|version| cursor.continues(version)) {
            return Err(snapshot_moved());
        }
    }
    let mut visibility_cache = RowVisibilityCache::new(host, access, &actor);
    let full = query.needs_full_scan();
    if full
        && let Some(page) = indexed_grid::page(
            host,
            access,
            (&actor, object_type),
            (&query, bound, cursor.as_ref()),
            (&mut start, &mut visibility_cache),
        )?
    {
        return Ok(page);
    }
    let state = if full || cursor.is_some() {
        TotalState::NotKept
    } else {
        kept_total_within(
            host,
            access,
            (&actor, object_type),
            &mut start,
            &mut visibility_cache,
        )?
    };
    let page = query.limit.saturating_add(1);
    let counting = state == TotalState::Counting;
    let pending = query.accepts_pending && counting;
    let kept = match state {
        TotalState::Counted(kept) => Some(kept),
        TotalState::Counting | TotalState::NotKept => None,
    };
    let (from, want) = match (&cursor, full) {
        (Some(cursor), false) => (Some(cursor.position.as_str()), page),
        (None, false) if pending || kept.is_some() => (None, page),
        (None, false) if counting => (None, page.max(first_total)),
        _ => (None, usize::MAX),
    };
    let bounds = (from, want, max_scan, !pending);
    let scan = scan_listed_where(
        host,
        access,
        (&actor, object_type),
        bounds,
        &query,
        (&mut start, &mut visibility_cache),
    )?;
    if let Some(cursor) = &cursor
        && !cursor.continues(scan.version)
    {
        return Err(snapshot_moved());
    }
    if full && !scan.exhausted {
        return Err(scan_bound_exceeded());
    }
    let page = finish_scan_page(
        object_type,
        (&query, bound, cursor.as_ref()),
        (&scan, kept),
        full,
    )?;
    Ok(if pending { page.still_counting() } else { page })
}

fn finish_scan_page(
    object_type: &str,
    (query, bound, cursor): (&object_query::ObjectQuery, Bound, Option<&Cursor>),
    (scan, kept): (&Scan, Option<KeptTotal>),
    full: bool,
) -> Result<DisclosedObjectQueryPage, Refusal> {
    let mut matched: Vec<&DisclosedListed> = scan.listed.iter().collect();
    if !query.sort.is_empty() {
        matched.sort_by_cached_key(|&listed| {
            (
                object_query::sort_values(&query.sort, listed.comparable_values()),
                listed.id(),
            )
        });
    }
    let begin = match (cursor, full) {
        (Some(cursor), true) => matched
            .iter()
            .position(|listed| Cursor::row_digest(listed.id()) == cursor.position)
            .map(|at| at.saturating_add(1))
            .ok_or_else(object_query::cursor_invalid)?,
        _ => 0,
    };
    let page: Vec<&DisclosedListed> = matched
        .iter()
        .skip(begin)
        .take(query.limit)
        .copied()
        .collect();
    let more = begin.saturating_add(page.len()) < matched.len() || !scan.exhausted;
    let next = page.last().filter(|_| more).map(|last| {
        Cursor {
            bound,
            version: Cursor::sealed(scan.version),
            position: if full {
                Cursor::row_digest(last.id())
            } else {
                last.id().to_owned()
            },
        }
        .encode()
    });
    let total = (cursor.is_none() || full).then(|| {
        kept.map_or_else(
            || NornQueryTotal {
                count: u64::try_from(matched.len()).unwrap_or(u64::MAX),
                approximate: !scan.exhausted,
            },
            |kept| NornQueryTotal {
                count: kept.listed,
                approximate: false,
            },
        )
    });
    Ok(project_object_query_page(
        object_type.to_owned(),
        page.into_iter().map(DisclosedListed::to_queried).collect(),
        scan.quarantined,
        NornAppliedQuery {
            sort: query.sort_document(),
            filter: query.filter_document(),
        },
        next,
        total,
    ))
}

#[doc = " HOST-READ-3: one object as a grid shows it: withheld under"]
#[doc = " Population alone; absent, invisible and quarantined objects refuse alike."]
#[doc = " Row authorization runs outside the cell lock; the row and its quarantine"]
#[doc = " are read under one snapshot."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " As [`get_object`], and a commit between the row read and the closing"]
#[doc = " snapshot check, withheld or not (409 `object.snapshot_moved`, `retryable`)."]
#[utoipa::path(get, path = "/v1/objects/{type}/{id}", operation_id = "get_object", params(ScopeQuery, crate::object_query::SeenParams, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded."), ("id" = String, Path, description = "The object identity; percent-escapes are decoded.")), responses((status = 200, description = "The object as a grid shows it; withheld, with no values or version, when the caller may count but not read it.", body = crate::objects::NornShownRecord), (status = 400, description = "The request was refused as invalid (`request.invalid`): an unknown or repeated query parameter, a query over the host bound, or a path segment that is not UTF-8 once decoded.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 404, description = "The request was refused (`object.not_found`): the object is absent, quarantined or not readable by this principal; these are not told apart.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable): the cell committed while the read ran; a response is never assembled from two snapshots.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused; repeat it. `object.reads_busy`: too many reads are waiting. `object.read_expired`: the read took too long, and a page is never returned in part. `object.snapshot_unavailable`: the engine cannot pin one snapshot for the read; the shipped engines do not return it.", body = Refusal)))]
pub fn get_queried_object<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    access: &dyn ObjectAccess,
) -> Result<DisclosedQueriedObject, Refusal> {
    let actor = collection(host, scope, actor, object_type, access)?;
    let (observed, catalog) = observed_object(host, access, &actor, object_type, id)?;
    project_listed_row(host, &actor, &catalog, observed)
        .map(|listed| listed.to_queried())
        .ok_or_else(not_found)
}

pub(crate) fn get_queried_objects<E: SqlEngine>(
    host: &Reads<'_, E>,
    scope: &ScopeQuery,
    actor: &str,
    keys: &[(String, String)],
    access: &dyn ObjectAccess,
) -> Result<Vec<Option<DisclosedQueriedObject>>, Refusal> {
    let mut open = BTreeMap::new();
    for (ty, _) in keys {
        if !open.contains_key(ty.as_str()) {
            let allowed = match collection(host, scope, Some(actor), ty, access) {
                Ok(_) => true,
                Err(refusal) if matches!(refusal.status, 403 | 404) => false,
                Err(refusal) => return Err(refusal),
            };
            open.insert(ty.as_str(), allowed);
        }
    }
    let mut start = None;
    let found = locked(host, access, &mut start, |reader| {
        let mut found = Vec::with_capacity(keys.len());
        for (ty, id) in keys {
            if open.get(ty.as_str()) != Some(&true) || !reader.model().has_type(ty) {
                continue;
            }
            if let Some(row) = reader.object(MAIN_WORLD, ty, id).map_err(Refusal::host)? {
                found.push(row);
            }
        }
        rows_with_sources(reader, Ok(found))
    })?;
    let mut cache = RowVisibilityCache::new(host, access, actor);
    let seen = grid_visibility_cached(&mut cache, found);
    let checked = held_marked_disclosed(host, access, actor, None, seen, &mut start)?;
    let mut told = BTreeMap::new();
    for observed in checked.rows {
        if let Some(listed) = project_listed_row(host, actor, &checked.catalog, observed) {
            told.insert(listed.id().to_owned(), listed.to_queried());
        }
    }
    Ok(keys.iter().map(|(_, id)| told.remove(id)).collect())
}

pub(crate) fn observed_object<E: SqlEngine>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    actor: &str,
    object_type: &str,
    id: &str,
) -> Result<(ObservedRow, privacy::MarkingCatalog), Refusal> {
    let mut start = None;
    let candidate = locked(host, access, &mut start, |reader| {
        if !reader.model().has_type(object_type) {
            return Ok(None);
        }
        let Some(row) = reader
            .object(MAIN_WORLD, object_type, id)
            .map_err(Refusal::host)?
        else {
            return Ok(None);
        };
        let sources = reader
            .run_question_source_types(MAIN_WORLD, &row.object_type, &row.id)
            .map_err(Refusal::host)?;
        Ok(Some((row, sources)))
    })?;
    let mut visibility_cache = RowVisibilityCache::new(host, access, actor);
    let seen = grid_visibility_cached(&mut visibility_cache, candidate.into_iter().collect());
    let mut checked = held_marked_disclosed(host, access, actor, None, seen, &mut start)?;
    Ok((checked.rows.pop().ok_or_else(not_found)?, checked.catalog))
}
