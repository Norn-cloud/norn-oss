mod indexed_grid;
pub mod lineage;
mod snapshot;

pub(crate) use snapshot::{locked, locked_store, version_of};

use crate::{
    authz::{
        ReadCapability::{self, Population, Values},
        ReadRequest, read_denied,
    },
    host::DevHost,
    object_query::{self, Cursor, ObjectQueryParams},
    objects::{NornAppliedQuery, NornQueryTotal},
    privacy::{
        self, DisclosedObject, DisclosedObjectPage, DisclosedObjectQueryPage,
        DisclosedQueriedObject,
        cell_disclosure::{disclosed_batch, object_disclosed},
        disclosure::{
            DisclosedListed, project_listed_row, project_object, project_object_page,
            project_object_query_page, project_queried_object,
        },
    },
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_cell::{HostReader, MAIN_WORLD, ObjectRecord, engine::SqlEngine};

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

pub(crate) fn mapped(
    host_scope: &CellScope,
    access: &dyn ObjectAccess,
    actor: &str,
    capability: ReadCapability,
    object_type: &str,
    row: Option<&ObjectRecord>,
) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
    let request = access
        .access(host_scope, actor, capability, object_type, row)
        .map_err(|_denial| read_denied())?;
    let (expected_type, expected_id) = row.map_or((object_type, object_type), |row| {
        (row.object_type.as_str(), row.id.as_str())
    });
    if request.principal().subject_id != actor
        || request.resource().object_type != expected_type
        || request.resource().id != expected_id
        || row.is_some_and(|row| row.scope != host_scope.key())
    {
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
    host: &DevHost<E>,
    object_type: &str,
) -> Result<Option<EffectiveProperties>, Refusal> {
    let cell = host.cell()?;
    let reader = cell.owner().read();
    if !reader.model().has_type(object_type) {
        return Ok(None);
    }
    reader
        .model()
        .effective_property_types(object_type)
        .map(Some)
        .map_err(Refusal::host)
}

pub(crate) fn collection<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    access: &dyn ObjectAccess,
) -> Result<(std::sync::RwLockReadGuard<'h, ()>, String), Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    let request = mapped(host.scope(), access, actor, Population, object_type, None)?;
    let epoch = host.read_access(
        scope,
        &ReadRequest {
            capability: Population,
            access: &request,
        },
    )?;
    Ok((epoch, actor.to_owned()))
}

fn uniform_row<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    access: &dyn ObjectAccess,
) -> Result<(std::sync::RwLockReadGuard<'h, ()>, String, ObjectRecord), Refusal> {
    let (epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let every = ObjectRecord {
        object_type: object_type.to_owned(),
        id: norn_cell::compute::ALL_MEMBERS.to_owned(),
        scope: host.scope().key(),
        version: 0,
        values: std::collections::BTreeMap::new(),
    };
    Ok((epoch, actor, every))
}

pub fn uniform_gate<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    access: &dyn ObjectAccess,
) -> Result<bool, Refusal> {
    let (_epoch, actor, every) = uniform_row(host, scope, actor, object_type, access)?;
    if !permitted(host, access, &actor, &every, Population) {
        return Err(read_denied());
    }
    Ok(permitted(host, access, &actor, &every, Values))
}

pub(crate) type HeldAndMarked = (
    Vec<bool>,
    privacy::MarkingCatalog,
    Vec<Option<std::collections::BTreeMap<String, Vec<String>>>>,
);

pub(crate) fn held_and_marked<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
    rows: &[(bool, ObjectRecord)],
) -> Result<HeldAndMarked, Refusal> {
    let readable: Vec<_> = rows
        .iter()
        .filter(|(seen, _)| *seen)
        .map(|(_, row)| row)
        .collect();
    let held = reader
        .observations_quarantined_batch(MAIN_WORLD, &readable)
        .map_err(Refusal::host)?;
    let catalog = host.marking_catalog(reader)?;
    let marked = if catalog.is_empty() {
        vec![Some(std::collections::BTreeMap::new()); readable.len()]
    } else {
        reader
            .effective_markings_batch(MAIN_WORLD, &readable)
            .map_err(Refusal::host)?
    };
    let mut metadata = held.into_iter().zip(marked);
    let (held, marked) = rows
        .iter()
        .map(|(seen, _)| {
            if *seen {
                metadata.next().ok_or_else(|| {
                    Refusal::host(norn_cell::CellError::OutOfRange("grid metadata batch"))
                })
            } else {
                Ok((false, None))
            }
        })
        .collect::<Result<_, _>>()?;
    Ok((held, catalog, marked))
}

pub fn get_object_page<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    after: Option<&str>,
    limit: usize,
    access: &dyn ObjectAccess,
) -> Result<DisclosedObjectPage, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    if limit == 0 || limit > MAX_PAGE {
        return Err(Refusal::invalid(format!("limit must be 1..={MAX_PAGE}")));
    }
    let mut records = Vec::new();
    let mut quarantine_count: u64 = 0;
    let mut snapshot = None;
    let mut cursor = after.map(str::to_owned);
    let mut visibility_cache = RowVisibilityCache::new(access);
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
        let visible: Vec<_> = batch
            .into_iter()
            .map(|(row, sources)| {
                let (pop, vals) = visibility_cache.decide(host, access, &actor, &row);
                let allowed = pop
                    && vals
                    && question_sources_permitted(host, access, &actor, &sources, Population)
                    && question_sources_permitted(host, access, &actor, &sources, Values);
                (allowed, row)
            })
            .collect();
        let (quarantined, catalog, marked) = locked(host, access, &mut snapshot, |reader| {
            held_and_marked(host, reader, &visible)
        })?;
        for (((seen, row), quarantined), markings) in
            visible.into_iter().zip(quarantined).zip(marked)
        {
            cursor = Some(row.id.clone());
            if !seen {
                continue;
            }
            let last_seen = row.id.clone();
            if quarantined {
                quarantine_count = quarantine_count.saturating_add(1);
            } else {
                records.push(project_object(
                    host,
                    &actor,
                    &catalog,
                    markings.as_ref(),
                    row,
                ));
            }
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

fn snapshot_unavailable() -> Refusal {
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
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    access: &dyn ObjectAccess,
) -> Result<DisclosedObject, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let cell = host.cell()?;
    let reader = cell.owner().read();
    if !reader.model().has_type(object_type) {
        return Err(not_found());
    }
    let row = reader
        .object(MAIN_WORLD, object_type, id)
        .map_err(Refusal::host)?
        .ok_or_else(not_found)?;
    let sources = reader
        .run_question_source_types(MAIN_WORLD, &row.object_type, &row.id)
        .map_err(Refusal::host)?;
    if !row_readable(host, access, &actor, &row)
        || !question_sources_permitted(host, access, &actor, &sources, Population)
        || !question_sources_permitted(host, access, &actor, &sources, Values)
        || reader
            .observation_is_quarantined(MAIN_WORLD, &row)
            .map_err(Refusal::host)?
    {
        return Err(not_found());
    }
    let catalog = host.marking_catalog(&reader)?;
    let markings = privacy::row_markings(&reader, &catalog, &row)?;
    let key = (row.object_type.as_str(), row.id.as_str());
    if markings.is_some() && !object_disclosed(host, cell.owner(), &actor, &catalog, key) {
        return Err(not_found());
    }
    Ok(project_object(
        host,
        &actor,
        &catalog,
        markings.as_ref(),
        row,
    ))
}

pub const MAX_QUERY_SCAN: usize = 10_000;

pub(crate) struct Scan {
    pub(crate) listed: Vec<DisclosedListed>,
    pub(crate) quarantined: u64,
    pub(crate) exhausted: bool,
    version: (u64, Option<(u64, u64)>),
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

pub(crate) struct RowDisclosures {
    pub(crate) held: Vec<bool>,
    pub(crate) catalog: privacy::MarkingCatalog,
    pub(crate) markings: Vec<Option<std::collections::BTreeMap<String, Vec<String>>>>,
    pub(crate) disclosed: Vec<bool>,
}

pub(crate) fn held_marked_disclosed<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    seen: &[(bool, ObjectRecord)],
    start: &mut Option<(u64, Option<(u64, u64)>)>,
) -> Result<RowDisclosures, Refusal> {
    locked_store(host, access, start, |store, reader| {
        let (held, catalog, markings) = held_and_marked(host, reader, seen)?;
        let checks: Vec<_> = seen
            .iter()
            .zip(&held)
            .zip(&markings)
            .map(|(((_, row), &quarantined), marks)| {
                (
                    !quarantined && marks.is_some(),
                    row.object_type.as_str(),
                    row.id.as_str(),
                )
            })
            .collect();
        let disclosed = disclosed_batch(host, store, actor, &catalog, &checks);
        Ok(RowDisclosures {
            held,
            catalog,
            markings,
            disclosed,
        })
    })
}

pub(crate) type RowWithSources = (ObjectRecord, Vec<norn_cell::flow_run::RunQuestionSource>);

pub(crate) fn rows_with_sources<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    rows: Result<Vec<ObjectRecord>, norn_cell::CellError>,
) -> Result<Vec<RowWithSources>, Refusal> {
    let rows = rows.map_err(Refusal::host)?;
    let sources = reader
        .run_question_sources_batch(MAIN_WORLD, &rows.iter().collect::<Vec<_>>())
        .map_err(Refusal::host)?;
    Ok(rows.into_iter().zip(sources).collect())
}

pub(crate) struct RowVisibilityCache {
    uniform_mapping: bool,
    by_type: std::collections::BTreeMap<String, Option<(bool, bool)>>,
}

impl RowVisibilityCache {
    pub(crate) fn new(access: &dyn ObjectAccess) -> Self {
        Self {
            uniform_mapping: access.is_row_independent_mapping(),
            by_type: std::collections::BTreeMap::new(),
        }
    }

    pub(crate) fn decide<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        access: &dyn ObjectAccess,
        actor: &str,
        row: &ObjectRecord,
    ) -> (bool, bool) {
        if self.uniform_mapping {
            if let Some(cached) = self.by_type.get(&row.object_type) {
                if let Some(pair) = *cached {
                    return pair;
                }
            } else if host.authorizer.read_is_row_independent(&row.object_type) {
                let pop = permitted(host, access, actor, row, Population);
                let vals = pop && permitted(host, access, actor, row, Values);
                self.by_type
                    .insert(row.object_type.clone(), Some((pop, vals)));
                return (pop, vals);
            } else {
                self.by_type.insert(row.object_type.clone(), None);
            }
        }
        let pop = permitted(host, access, actor, row, Population);
        let vals = pop && permitted(host, access, actor, row, Values);
        (pop, vals)
    }
}

pub(crate) fn grid_visibility_cached<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    rows: Vec<RowWithSources>,
    cache: &mut RowVisibilityCache,
) -> Vec<(bool, ObjectRecord)> {
    rows.into_iter()
        .filter_map(|(row, sources)| {
            let (pop, vals) = cache.decide(host, access, actor, &row);
            if !pop || !question_sources_permitted(host, access, actor, &sources, Population) {
                return None;
            }
            let readable =
                vals && question_sources_permitted(host, access, actor, &sources, Values);
            Some((readable, row))
        })
        .collect()
}

fn scan_listed_where<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    object_type: &str,
    (after, want, max): (Option<&str>, usize, usize),
    filter: &[object_query::Clause],
) -> Result<Scan, Refusal> {
    let mut start = None;
    let index = if filter.is_empty() {
        None
    } else {
        locked(host, access, &mut start, |reader| {
            indexed_grid::residual_filter_index(host, reader, object_type, filter)
        })?
    };
    let quarantined = if index.is_some() {
        indexed_grid::quarantine_count(host, access, (actor, object_type), &mut start)?
    } else {
        0
    };
    let mut scan = Scan {
        listed: Vec::new(),
        quarantined,
        exhausted: false,
        version: (0, None),
    };
    let mut cursor = after.map(str::to_owned);
    let mut visibility_cache = RowVisibilityCache::new(access);
    loop {
        let take = SCAN_BATCH;
        let batch = locked(host, access, &mut start, |reader| {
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
        let seen = grid_visibility_cached(host, access, actor, batch, &mut visibility_cache);
        let checked = held_marked_disclosed(host, access, actor, &seen, &mut start)?;
        scan.version = start.unwrap_or_default();
        for ((((readable, row), quarantined), markings), disclosed) in seen
            .into_iter()
            .zip(checked.held)
            .zip(checked.markings)
            .zip(checked.disclosed)
        {
            if quarantined {
                if index.is_none() {
                    scan.quarantined = scan.quarantined.saturating_add(1);
                }
            } else if !disclosed {
                continue;
            } else {
                let listed = project_listed_row(
                    host,
                    actor,
                    readable,
                    Some(&checked.catalog),
                    markings.as_ref(),
                    row,
                );
                if object_query::matches(filter, listed.comparable_values()) {
                    scan.listed.push(listed);
                }
            }
            let visible = if filter.is_empty() {
                scan.listed
                    .len()
                    .saturating_add(usize::try_from(scan.quarantined).unwrap_or(usize::MAX))
            } else {
                scan.listed.len()
            };
            if visible > max || scan.listed.len() >= want {
                return Ok(scan);
            }
        }
        if ended {
            scan.exhausted = true;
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

fn continued(text: Option<&str>, bound: [&str; 3]) -> Result<Option<Cursor>, Refusal> {
    text.map(|text| {
        Cursor::decode(text)
            .filter(|cursor| [&*cursor.q, &*cursor.s, &*cursor.a] == bound)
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
#[utoipa::path(get, path = "/v1/objects/{type}", operation_id = "query_objects", params(ScopeQuery, ObjectQueryParams, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded.")), responses((status = 200, description = "One page of the concept's objects in the applied order, under the caller's visibility: a row it may count but not read is listed as withheld, with nothing value-derived.", body = crate::objects::NornObjectQueryPage), (status = 400, description = "The request was refused as invalid. `request.invalid`: an unknown or repeated query parameter, a query over the host bound, or a path segment that is not UTF-8 once decoded. `query.invalid`: the limit, sort, filter or cursor does not hold, with every violation as a diagnostic and a pointer into the request; a cursor that does not continue this query for this caller is the diagnostic `query.cursor_invalid`.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 404, description = "The request was refused: the type is not declared in this cell.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable from the first page): the cell committed while the page was read, between two scan batches of a first page or since the cursor was issued; a page is never assembled from two snapshots.", body = Refusal), (status = 413, description = "The request was refused (`object.scan_bound_exceeded`): a residual sort would retain more than 10,000 matching rows in one scan; a query without a sort streams by id.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (`object.snapshot_unavailable`): the engine cannot pin one snapshot for the read. The shipped engines do not return it.", body = Refusal)))]
pub fn get_object_query<E: SqlEngine>(
    host: &DevHost<E>,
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
        MAX_QUERY_SCAN,
    )
}

#[doc(hidden)]
pub fn get_object_query_within<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    object_type: &str,
    params: &ObjectQueryParams,
    access: &dyn ObjectAccess,
    max_scan: usize,
) -> Result<DisclosedObjectQueryPage, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let properties = effective_properties(host, object_type)?.ok_or_else(not_found)?;
    let query = object_query::parse(params, &properties)?;
    let digest = query.digest(object_type);
    let cursor = continued(
        query.after.as_deref(),
        [
            &digest,
            &Cursor::scope_digest(&host.scope().key()),
            &Cursor::actor_digest(&actor),
        ],
    )?;
    let full = query.needs_full_scan();
    if full
        && let Some(page) = indexed_grid::page(
            host,
            access,
            (&actor, object_type),
            (&query, &digest, cursor.as_ref()),
        )?
    {
        return Ok(page);
    }
    let (from, want) = match (&cursor, full) {
        (Some(cursor), false) => (Some(cursor.p.as_str()), query.limit.saturating_add(1)),
        _ => (None, usize::MAX),
    };
    let bounds = (from, want, max_scan);
    let scan = scan_listed_where(host, access, &actor, object_type, bounds, &query.filter)?;
    if let Some(cursor) = &cursor
        && (cursor.c, cursor.r) != scan.version
    {
        return Err(snapshot_moved());
    }
    if full && !scan.exhausted {
        return Err(scan_bound_exceeded());
    }
    let mut matched: Vec<&DisclosedListed> = scan.listed.iter().collect();
    if !query.sort.is_empty() {
        matched.sort_by_cached_key(|&listed| {
            (
                object_query::sort_values(&query.sort, listed.comparable_values()),
                listed.id(),
            )
        });
    }
    let begin = match (&cursor, full) {
        (Some(cursor), true) => matched
            .iter()
            .position(|listed| Cursor::row_digest(listed.id()) == cursor.p)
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
            v: 2,
            q: digest,
            s: Cursor::scope_digest(&host.scope().key()),
            a: Cursor::actor_digest(&actor),
            c: scan.version.0,
            r: scan.version.1,
            p: if full {
                Cursor::row_digest(last.id())
            } else {
                last.id().to_owned()
            },
        }
        .encode()
    });
    let total = (cursor.is_none() || full).then(|| NornQueryTotal {
        count: u64::try_from(matched.len()).unwrap_or(u64::MAX),
        approximate: !scan.exhausted,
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
#[utoipa::path(get, path = "/v1/objects/{type}/{id}", operation_id = "get_object", params(ScopeQuery, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded."), ("id" = String, Path, description = "The object identity; percent-escapes are decoded.")), responses((status = 200, description = "The object as a grid shows it; withheld, with no values or version, when the caller may count but not read it.", body = crate::objects::NornQueriedRecord), (status = 400, description = "The request was refused as invalid (`request.invalid`): an unknown or repeated query parameter, a query over the host bound, or a path segment that is not UTF-8 once decoded.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 404, description = "The request was refused (`object.not_found`): the object is absent, quarantined or not readable by this principal; these are not told apart.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable): the cell committed while the read ran; a response is never assembled from two snapshots.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (`object.snapshot_unavailable`): the engine cannot pin one snapshot for the read. The shipped engines do not return it.", body = Refusal)))]
pub fn get_queried_object<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    access: &dyn ObjectAccess,
) -> Result<DisclosedQueriedObject, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let mut start = None;
    let (row, sources) = locked(host, access, &mut start, |reader| {
        if !reader.model().has_type(object_type) {
            return Err(not_found());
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
    })?
    .ok_or_else(not_found)?;
    if !permitted(host, access, &actor, &row, Population)
        || !question_sources_permitted(host, access, &actor, &sources, Population)
    {
        return Err(not_found());
    }
    let readable = permitted(host, access, &actor, &row, Values)
        && question_sources_permitted(host, access, &actor, &sources, Values);
    let (quarantined, catalog, markings, disclosed) =
        locked_store(host, access, &mut start, |store, reader| {
            if !readable {
                return Ok((false, None, None, true));
            }
            let catalog = host.marking_catalog(reader)?;
            let held = reader
                .observation_is_quarantined(MAIN_WORLD, &row)
                .map_err(Refusal::host)?;
            let markings = privacy::row_markings(reader, &catalog, &row)?;
            let key = (row.object_type.as_str(), row.id.as_str());
            let ok =
                held || markings.is_none() || object_disclosed(host, store, &actor, &catalog, key);
            Ok((held, Some(catalog), markings, ok))
        })?;
    if quarantined || !disclosed {
        return Err(not_found());
    }
    Ok(project_queried_object(
        host,
        &actor,
        readable,
        catalog.as_ref(),
        markings.as_ref(),
        row,
    ))
}
