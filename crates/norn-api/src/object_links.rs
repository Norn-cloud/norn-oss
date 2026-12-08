//! HOST-READ-4: an object's link neighbourhood and its source lineage.
//!
//! A link is existence-level: it names two rows and nothing of their values.
//! It is listed only when the caller holds Population on both endpoints (and
//! on each endpoint's collection); a link to a row the caller cannot see is
//! skipped and never counted, so a page and its `next` are the ones the caller
//! would get if those rows did not exist. The cursor is fixed-size: digests
//! of the object and query and of the last listed link, the scope, the caller
//! and the snapshot, so it fits the host's query bound whatever the ids'
//! length. It carries no value and no raw id, and the cell's
//! physical keyset position never leaves the server.
//!
//! Lineage is value-level: it needs Values and Sources on the row. A withheld,
//! source-withheld, quarantined or absent object, and one without a retained
//! source bundle, all refuse with the same opaque 404.

use std::collections::{BTreeMap, BTreeSet};
use utoipa::IntoParams;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::read::{LinkDirection, LinkEdgeRecord, LinkPagePosition, LinkRef};
use norn_cell::{MAIN_WORLD, ObjectRecord, engine::SqlEngine};
use serde::{Deserialize, Serialize};

use crate::authz::ReadCapability::{Population, Sources, Values};
use crate::authz::ReadRequest;
use crate::host::DevHost;
use crate::object_query::{self, CURSOR_KEY, Cursor};
use crate::object_routes::{
    MAX_QUERY_SCAN, ObjectAccess, SCAN_BATCH, collection, locked, mapped, not_found, permitted,
    question_sources_permitted, scan_bound_exceeded, snapshot_moved,
};
use crate::objects::{
    NornLinkCount, NornLinkCounts, NornLinkDirection, NornLinkEdge, NornObjectLinkPage,
};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

/// Default links per page.
pub const DEFAULT_LINK_LIMIT: usize = 50;
/// Largest links page a caller may ask for.
pub const MAX_LINK_LIMIT: usize = 100;

/// HOST-READ-4b: the most visible links a first page counts by link type.
/// Past it, each count is a lower bound and the counts say so.
pub const LINK_COUNT_BOUND: u64 = 500;

/// One counted group: direction, source type, link, target type.
type CountKey = (NornLinkDirection, String, String, String);

/// The raw query string fields of `GET /v1/objects/{type}/{id}/links`.
#[derive(Debug, Default, Clone)]
pub struct ObjectLinkParams {
    /// The link identity and direction to list.
    pub filter: ObjectLinkFilter,
    /// The requested link page.
    pub page: ObjectLinkPage,
}

impl IntoParams for ObjectLinkParams {
    fn into_params(
        location: impl Fn() -> Option<utoipa::openapi::path::ParameterIn>,
    ) -> Vec<utoipa::openapi::path::Parameter> {
        let mut params = ObjectLinkFilter::into_params(&location);
        params.extend(ObjectLinkPage::into_params(location));
        params
    }
}

/// Filters for links out of, or into, one object.
#[derive(Debug, Default, Clone, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ObjectLinkFilter {
    /// `out`, `in` or `both` (the default).
    #[param(value_type = Option<String>, pattern = "^(out|in|both)$", nullable = false)]
    pub direction: Option<String>,
    /// One declared link id, to list only those links.
    #[param(nullable = false)]
    pub link: Option<String>,
}

/// Pagination for links.
#[derive(Debug, Default, Clone, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ObjectLinkPage {
    /// Page size, 1 to 100; 50 when absent.
    #[param(value_type = Option<u32>, minimum = 1, maximum = 100, nullable = false)]
    pub limit: Option<String>,
    /// An opaque cursor from a previous page's `next`, valid only for the same
    /// object, query, scope and caller, and only until the cell next commits.
    #[param(nullable = false)]
    pub after: Option<String>,
}

/// A validated links query.
struct LinkQuery {
    direction: LinkDirection,
    direction_name: &'static str,
    link: Option<String>,
    limit: usize,
}

/// One endpoint row carried across the vetted link boundary.
pub(crate) type LinkRow = ObjectRecord;

/// One endpoint row together with any persisted `RunQuestionRead` source
/// requirements recorded on it.
type RowWithSources = (LinkRow, Vec<norn_cell::flow_run::RunQuestionSource>);

/// One link candidate with its source and target rows, when they exist, and
/// any persisted per-link classification markings.
type Candidate = (
    LinkEdgeRecord,
    Option<RowWithSources>,
    Option<RowWithSources>,
    BTreeSet<String>,
);

/// One link's identity: declaring type, link id, source, target type, target.
type Identity = (String, String, String, String, String);

fn identity(edge: &LinkRef) -> Identity {
    (
        edge.source_type.clone(),
        edge.link.clone(),
        edge.source.clone(),
        edge.target_type.clone(),
        edge.target.clone(),
    )
}

/// A keyed digest of one link's identity: a cursor's fixed-size handle on
/// the last listed link, whatever the length of its ids.
fn edge_digest(edge: &LinkRef) -> String {
    norn_cell::compute::lineage::keyed_lineage_handle(
        CURSOR_KEY,
        &serde_json::to_string(&identity(edge)).unwrap_or_default(),
    )
}

/// What a links cursor binds, all fixed-size: the object and query (`q`, a
/// digest of both), the scope, the caller, the snapshot, and a digest of the
/// last listed link. No value and no raw id, so every cursor fits the host's
/// query bound whatever the length of the ids.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct LinkCursor {
    v: u8,
    q: String,
    s: String,
    a: String,
    c: u64,
    r: Option<(u64, u64)>,
    e: String,
}

impl LinkCursor {
    /// The opaque wire form: base64url of the cursor's JSON.
    fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_string(self).unwrap_or_default())
    }

    /// The cursor `text` encodes, if it is a version-1 links cursor.
    fn decode(text: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        serde_json::from_slice::<Self>(&bytes)
            .ok()
            .filter(|cursor| cursor.v == 1)
    }
}

/// Every link id the cell's model declares.
fn declared_links<E: SqlEngine>(host: &DevHost<E>) -> Result<BTreeSet<String>, Refusal> {
    let cell = host.cell()?;
    let reader = cell.store().read();
    Ok(reader
        .model()
        .object_types()
        .flat_map(|object| object.links.iter().map(|link| link.id.0.clone()))
        .collect())
}

/// Parse and validate `params`; every violation is reported at its pointer.
fn parse_links(params: &ObjectLinkParams, links: &BTreeSet<String>) -> Result<LinkQuery, Refusal> {
    let mut violations = Vec::new();
    let (direction, direction_name) = match params.filter.direction.as_deref() {
        None | Some("both") => (LinkDirection::Both, "both"),
        Some("out") => (LinkDirection::Out, "out"),
        Some("in") => (LinkDirection::In, "in"),
        Some(_) => {
            violations.push((
                "query.value_invalid",
                "direction is out, in or both".to_owned(),
                "/direction".to_owned(),
            ));
            (LinkDirection::Both, "both")
        }
    };
    if let Some(link) = params.filter.link.as_deref()
        && !links.contains(link)
    {
        violations.push((
            "query.property_unknown",
            format!("{link} is not a declared link"),
            "/link".to_owned(),
        ));
    }
    let limit = match params.page.limit.as_deref() {
        None => DEFAULT_LINK_LIMIT,
        Some(text) => match text.parse::<usize>() {
            Ok(limit)
                if (1..=MAX_LINK_LIMIT).contains(&limit)
                    && text.bytes().all(|b| b.is_ascii_digit()) =>
            {
                limit
            }
            _ => {
                violations.push((
                    "query.limit_invalid",
                    format!("limit must be 1..={MAX_LINK_LIMIT}"),
                    "/limit".to_owned(),
                ));
                DEFAULT_LINK_LIMIT
            }
        },
    };
    if violations.is_empty() {
        Ok(LinkQuery {
            direction,
            direction_name,
            link: params.filter.link.clone(),
            limit,
        })
    } else {
        Err(object_query::refused(violations))
    }
}

fn read_row_with_sources<E: SqlEngine>(
    reader: &norn_cell::StoreReader<'_, E>,
    object_type: &str,
    id: &str,
) -> Result<Option<RowWithSources>, norn_cell::CellError> {
    let Some(row) = reader.object(MAIN_WORLD, object_type, id)? else {
        return Ok(None);
    };
    let sources = reader.run_question_source_types(MAIN_WORLD, &row.object_type, &row.id)?;
    Ok(Some((row, sources)))
}

/// Whether the caller may see `row` as a link endpoint: Population on the row,
/// its collection, and any inherited `RunQuestionRead` sources. Quarantine is
/// checked separately, under the lock.
fn endpoint_listed<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    (row, sources): &RowWithSources,
    collections: &mut BTreeMap<String, bool>,
) -> bool {
    let collection = *collections
        .entry(row.object_type.clone())
        .or_insert_with(|| {
            mapped(
                host.scope(),
                access,
                actor,
                Population,
                &row.object_type,
                None,
            )
            .is_ok_and(|request| {
                host.read_permitted(&ReadRequest {
                    capability: Population,
                    access: &request,
                })
            })
        });
    collection
        && permitted(host, access, actor, row, Population)
        && question_sources_permitted(host, access, actor, sources, Population)
}

/// OBS-LINK-DISPUTE-1: a finding about one link (`core.boundary.link_held`)
/// names both of its endpoints, so it is disclosed under the policy links are
/// listed under: [`endpoint_listed`] on every row it names. The rows are read
/// under the cell lock ([`gate_findings`]); the policy runs outside it, and
/// the snapshot is confirmed after it ([`disclosed_findings`]), as the link
/// route does. Every other finding passes unchanged.
pub(crate) struct GatedFinding {
    finding: norn_ir::DataQualityFinding,
    /// The rows a link finding names (`None` for one that is absent);
    /// `None` for a finding that names no link.
    endpoints: Option<Vec<Option<RowWithSources>>>,
}

/// Read the rows each link finding of `findings` names, under the lock.
pub(crate) fn gate_findings<E: SqlEngine>(
    reader: &norn_cell::StoreReader<'_, E>,
    findings: Vec<norn_ir::DataQualityFinding>,
) -> Result<Vec<GatedFinding>, norn_cell::CellError> {
    findings
        .into_iter()
        .map(|finding| {
            let link = matches!(
                &finding.rule_ref,
                norn_ir::DataQualityRuleRef::Builtin { id, .. } if id == norn_cell::LINK_HELD_RULE
            );
            let endpoints = if link {
                Some(
                    finding
                        .subjects
                        .iter()
                        .map(|subject| {
                            read_row_with_sources(
                                reader,
                                subject.object_type.as_str(),
                                &subject.key,
                            )
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                )
            } else {
                None
            };
            Ok(GatedFinding { finding, endpoints })
        })
        .collect()
}

/// The findings of each entry of `gated` the caller may see, decided outside
/// the lock, then confirmed at the snapshot `start` the rows were read at:
/// a commit while the policy ran (say, one changing an endpoint's
/// access-driving fields) refuses the read (`object.snapshot_moved`) rather
/// than disclose by a row that no longer holds, as [`visible_batch`] does
/// for links. One confirmation covers every entry, whether or not any later
/// read of the route takes the lock again.
///
/// # Errors
/// `object.snapshot_moved` when the cell committed since `start`.
pub(crate) fn disclosed_findings<E: SqlEngine, K>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    gated: Vec<(K, Vec<GatedFinding>)>,
) -> Result<Vec<(K, Vec<norn_ir::DataQualityFinding>)>, Refusal> {
    let mut collections = BTreeMap::new();
    let disclosed = gated
        .into_iter()
        .map(|(key, findings)| {
            let findings = findings
                .into_iter()
                .filter(|gated| {
                    gated.endpoints.as_ref().is_none_or(|rows| {
                        rows.iter().all(|row| {
                            row.as_ref().is_some_and(|row| {
                                endpoint_listed(host, access, actor, row, &mut collections)
                            })
                        })
                    })
                })
                .map(|gated| gated.finding)
                .collect();
            (key, findings)
        })
        .collect();
    locked(host, access, start, |_| Ok(()))?;
    Ok(disclosed)
}

/// The state of one links scan under one snapshot.
struct LinkScan<'q> {
    query: &'q LinkQuery,
    resume: Option<&'q str>,
    start: Option<(u64, Option<(u64, u64)>)>,
    catalog: crate::privacy::MarkingCatalog,
    collections: BTreeMap<String, bool>,
    listed: Vec<LinkEdgeRecord>,
    /// The visible links per group, on a first page only; `complete` stays
    /// true until a link past [`LINK_COUNT_BOUND`] is seen.
    counts: Option<(BTreeMap<CountKey, u64>, bool)>,
}

/// One link edge already vetted through the actor-visible boundary: the caller
/// holds `norn.reveal` for every persisted marking on the edge and may see both
/// endpoints under the pinned snapshot.
pub(crate) struct ActorVisibleLink {
    pub(crate) edge: LinkEdgeRecord,
    pub(crate) source: LinkRow,
    pub(crate) target: LinkRow,
    pub(crate) source_is_evidence: bool,
}

/// Bounded page of actor-visible links touching one object at a single
/// snapshot; `has_more` reflects only additional actor-visible edges past
/// `limit`, never hidden or classified ones.
pub(crate) struct ActorVisibleLinks {
    pub(crate) items: Vec<ActorVisibleLink>,
    pub(crate) has_more: bool,
}

/// Filter applied inside [`visible_links_touching`] before counting toward
/// `limit` and `has_more`.
#[derive(Clone, Copy, Default)]
pub(crate) struct VisibleLinkFilter<'a> {
    /// When set, keep only edges whose source type implements this interface or supertype.
    pub(crate) source_is_a: Option<&'a str>,
    /// When true, require `Values` capability on the neighbor endpoint as well as `Population`.
    pub(crate) require_other_values: bool,
}

/// Whether one candidate link edge is visible to `actor`: all persisted
/// per-link markings are revealed to `actor`, and both endpoints pass
/// collection/row visibility and cell-owned marking disclosure.
fn edge_visible<E: SqlEngine>(
    (host, access, actor): (&DevHost<E>, &dyn ObjectAccess, &str),
    (catalog, has_markings): (&crate::privacy::MarkingCatalog, bool),
    collections: &mut BTreeMap<String, bool>,
    (source, target, markings): (&RowWithSources, &RowWithSources, &BTreeSet<String>),
) -> Result<bool, Refusal> {
    if !markings.iter().all(|marking| host.reveals(actor, marking)) {
        return Ok(false);
    }
    Ok(endpoint_listed(host, access, actor, source, collections)
        && endpoint_listed(host, access, actor, target, collections)
        && (!has_markings
            || (crate::privacy::cell_disclosure::queried_row_disclosed(
                host,
                actor,
                Some(catalog),
                true,
                (&source.0.object_type, &source.0.id),
            )? && crate::privacy::cell_disclosure::queried_row_disclosed(
                host,
                actor,
                Some(catalog),
                true,
                (&target.0.object_type, &target.0.id),
            )?)))
}

type VisibleBatch = (
    crate::privacy::MarkingCatalog,
    Option<LinkPagePosition>,
    Vec<(Candidate, bool)>,
);

fn fetch_link_candidates<E: SqlEngine>(
    (host, access): (&DevHost<E>, &dyn ObjectAccess),
    (object_type, id): (&str, &str),
    direction: LinkDirection,
    position: Option<&LinkPagePosition>,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    source_is_a: Option<&str>,
) -> Result<VisibleBatch, Refusal> {
    locked(host, access, start, |reader| {
        let catalog = host.marking_catalog(reader)?;
        let page = reader
            .links_touching_page(
                MAIN_WORLD,
                object_type,
                id,
                direction,
                None,
                position,
                SCAN_BATCH,
            )
            .map_err(Refusal::host)?;
        let mut batch = Vec::with_capacity(page.items.len());
        for item in &page.items {
            let edge = &item.edge;
            if source_is_a.is_some_and(|iface| !reader.model().is_a(&edge.source_type, iface)) {
                continue;
            }
            let source = read_row_with_sources(reader, &edge.source_type, &edge.source)
                .map_err(Refusal::host)?;
            let target = read_row_with_sources(reader, &edge.target_type, &edge.target)
                .map_err(Refusal::host)?;
            let markings = reader
                .link_markings(
                    MAIN_WORLD,
                    &edge.source_type,
                    &edge.link,
                    &edge.source,
                    &edge.target,
                )
                .map_err(Refusal::host)?;
            let is_evidence = reader
                .model()
                .is_a(&edge.source_type, crate::object_review::SOURCE_EVIDENCE);
            batch.push(((item.clone(), source, target, markings), is_evidence));
        }
        Ok((catalog, page.next_after, batch))
    })
}

/// Read up to `limit` actor-visible links touching `(object_type, id)` in
/// `direction` under the single pinned snapshot `start`.
///
/// Every candidate edge is vetted against both its persisted `link_markings`
/// (`host.reveals(actor, m)`) and endpoint visibility **before** pagination,
/// counts, or `has_more` are computed, so hidden classified edges never leak
/// even at a page boundary.
///
/// # Errors
/// `object.snapshot_moved` on a concurrent commit, `object.scan_bound_exceeded`
/// past [`MAX_QUERY_SCAN`] visible links, or a host failure.
pub(crate) fn visible_links_touching<E: SqlEngine>(
    (host, access, actor): (&DevHost<E>, &dyn ObjectAccess, &str),
    (object_type, id): (&str, &str),
    direction: LinkDirection,
    limit: usize,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    filter: VisibleLinkFilter<'_>,
) -> Result<ActorVisibleLinks, Refusal> {
    let mut position: Option<LinkPagePosition> = None;
    let mut collections = BTreeMap::new();
    let mut items = Vec::new();
    let mut has_more = false;
    let mut scanned: usize = 0;
    loop {
        let (catalog, next_after, batch) = fetch_link_candidates(
            (host, access),
            (object_type, id),
            direction,
            position.as_ref(),
            start,
            filter.source_is_a,
        )?;
        let has_markings = crate::privacy::declares(&catalog);
        for ((edge, source, target, markings), source_is_evidence) in batch {
            let (Some(source), Some(target)) = (source, target) else {
                continue;
            };
            if !edge_visible(
                (host, access, actor),
                (&catalog, has_markings),
                &mut collections,
                (&source, &target, &markings),
            )? {
                continue;
            }
            if filter.require_other_values {
                let other = match direction {
                    LinkDirection::In => &source,
                    LinkDirection::Out => &target,
                    LinkDirection::Both => {
                        if source.0.id == id && source.0.object_type == object_type {
                            &target
                        } else {
                            &source
                        }
                    }
                };
                if !(permitted(host, access, actor, &other.0, Values)
                    && question_sources_permitted(host, access, actor, &other.1, Values))
                {
                    continue;
                }
            }
            scanned = scanned.saturating_add(1);
            if scanned > MAX_QUERY_SCAN {
                return Err(scan_bound_exceeded());
            }
            if items.len() < limit {
                items.push(ActorVisibleLink {
                    edge,
                    source: source.0,
                    target: target.0,
                    source_is_evidence,
                });
            } else {
                has_more = true;
                break;
            }
        }
        if has_more || next_after.is_none() {
            break;
        }
        position = next_after;
    }
    locked(host, access, start, |_| Ok(()))?;
    Ok(ActorVisibleLinks { items, has_more })
}

/// The links of one candidate batch the caller may see, in cell order, each
/// with the end of it the requested object `(object_type, id)` is.
fn visible_batch<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    (object_type, id): (&str, &str),
    scan: &mut LinkScan<'_>,
    batch: Vec<Candidate>,
) -> Result<Vec<(LinkEdgeRecord, NornLinkDirection)>, Refusal> {
    let has_markings = crate::privacy::declares(&scan.catalog);
    let mut seen = Vec::new();
    for (edge, source, target, markings) in batch {
        let (Some(source), Some(target)) = (source, target) else {
            continue;
        };
        if edge_visible(
            (host, access, actor),
            (&scan.catalog, has_markings),
            &mut scan.collections,
            (&source, &target, &markings),
        )? {
            let readable = [&source, &target].map(|(row, sources)| {
                permitted(host, access, actor, row, Values)
                    && question_sources_permitted(host, access, actor, sources, Values)
            });
            seen.push((edge, [source.0, target.0], readable));
        }
    }
    let held = locked(host, access, &mut scan.start, |reader| {
        seen.iter()
            .map(|(_, [source, target], readable)| {
                let held = [source, target].into_iter().zip(readable).try_fold(
                    false,
                    |held, (row, readable)| {
                        Ok::<bool, norn_cell::CellError>(
                            held || (*readable
                                && reader.observation_is_quarantined(MAIN_WORLD, row)?),
                        )
                    },
                )?;
                let direction =
                    if source.id == id && reader.model().is_a(&source.object_type, object_type) {
                        NornLinkDirection::Out
                    } else {
                        NornLinkDirection::In
                    };
                Ok((held, direction))
            })
            .collect::<Result<Vec<(bool, NornLinkDirection)>, norn_cell::CellError>>()
            .map_err(Refusal::host)
    })?;
    Ok(seen
        .into_iter()
        .zip(held)
        .filter_map(|((edge, _, _), (held, direction))| (!held).then_some((edge, direction)))
        .collect())
}

/// Count one visible link into the scan's groups; a link past the bound
/// marks the counts incomplete instead. True while counting continues.
fn count_link(
    scan: &mut LinkScan<'_>,
    visible: usize,
    edge: &LinkEdgeRecord,
    direction: NornLinkDirection,
) -> bool {
    let Some((groups, complete)) = scan.counts.as_mut() else {
        return false;
    };
    if !*complete {
        return false;
    }
    if u64::try_from(visible).unwrap_or(u64::MAX) > LINK_COUNT_BOUND {
        *complete = false;
        return false;
    }
    let key = (
        direction,
        edge.edge.source_type.clone(),
        edge.edge.link.clone(),
        edge.edge.target_type.clone(),
    );
    let count = groups.entry(key).or_insert(0);
    *count = count.saturating_add(1);
    true
}

/// Read the visible links touching `(object_type, id)` after the cursor's
/// link, until one past the page fills or the neighbourhood ends. The bound
/// counts only visible links, so hidden ones never refuse a page.
fn scan_links<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    (object_type, id): (&str, &str),
    scan: &mut LinkScan<'_>,
) -> Result<(), Refusal> {
    let mut position: Option<LinkPagePosition> = None;
    let mut resumed = scan.resume.is_none();
    let mut visible: usize = 0;
    loop {
        let (page, batch) = locked(host, access, &mut scan.start, |reader| {
            let page = reader
                .links_touching_page(
                    MAIN_WORLD,
                    object_type,
                    id,
                    scan.query.direction,
                    scan.query.link.as_deref(),
                    position.as_ref(),
                    SCAN_BATCH,
                )
                .map_err(Refusal::host)?;
            let mut batch = Vec::with_capacity(page.items.len());
            for item in &page.items {
                let edge = &item.edge;
                let source = read_row_with_sources(reader, &edge.source_type, &edge.source)
                    .map_err(Refusal::host)?;
                let target = read_row_with_sources(reader, &edge.target_type, &edge.target)
                    .map_err(Refusal::host)?;
                let markings = reader
                    .link_markings(
                        MAIN_WORLD,
                        &edge.source_type,
                        &edge.link,
                        &edge.source,
                        &edge.target,
                    )
                    .map_err(Refusal::host)?;
                batch.push((item.clone(), source, target, markings));
            }
            Ok((page.next_after, batch))
        })?;
        for (edge, direction) in visible_batch(host, access, actor, (object_type, id), scan, batch)?
        {
            visible = visible.saturating_add(1);
            if visible > MAX_QUERY_SCAN {
                return Err(scan_bound_exceeded());
            }
            if !resumed {
                resumed = scan.resume == Some(edge_digest(&edge.edge).as_str());
                continue;
            }
            let counting = count_link(scan, visible, &edge, direction);
            if scan.listed.len() <= scan.query.limit {
                scan.listed.push(edge);
            }
            if scan.listed.len() > scan.query.limit && !counting {
                return Ok(());
            }
        }
        position = page;
        if position.is_none() {
            return if resumed {
                Ok(())
            } else {
                Err(object_query::cursor_invalid())
            };
        }
    }
}

/// HOST-READ-4: one page of the links touching an object.
///
/// # Errors
/// A denied gate (the opaque 403); an absent, invisible or quarantined object
/// (404); an invalid query (400 with every violation); a cursor that does not
/// continue it (400 `query.cursor_invalid`); a commit since the cursor (409
/// `object.snapshot_moved`); more visible links than one scan reads (413);
/// or a host failure.
#[utoipa::path(get, path = "/v1/objects/{type}/{id}/links", operation_id = "get_object_links", params(ScopeQuery, ObjectLinkParams, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded."), ("id" = String, Path, description = "The object identity; percent-escapes are decoded.")), responses((status = 200, description = "One page of the links the caller may see at both ends; links to rows it cannot see are neither listed nor counted.", body = NornObjectLinkPage), (status = 400, description = "The request was refused as invalid. `request.invalid`: an unknown or repeated query parameter, a query over the host bound, or a path segment that is not UTF-8 once decoded. `query.invalid`: the direction, link, limit or cursor does not hold, with every violation as a diagnostic and a pointer into the request; a cursor that does not continue this query for this caller is the diagnostic `query.cursor_invalid`.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 404, description = "The request was refused (`object.not_found`): the object is absent, quarantined or not readable by this principal; these are not told apart.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable): the cell committed while the read ran; a response is never assembled from two snapshots.", body = Refusal), (status = 413, description = "The request was refused (`object.scan_bound_exceeded`): more than 10,000 visible links touch the object, more than one scan reads.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (`object.snapshot_unavailable`): the engine cannot pin one snapshot for the read. The shipped engines do not return it.", body = Refusal)))]
pub fn get_object_links<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    params: &ObjectLinkParams,
    access: &dyn ObjectAccess,
) -> Result<crate::privacy::DisclosedObjectLinks, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let query = parse_links(params, &declared_links(host)?)?;
    let digest = norn_cell::compute::lineage::keyed_lineage_handle(
        CURSOR_KEY,
        &serde_json::json!({
            "links": object_type,
            "id": id,
            "direction": query.direction_name,
            "link": query.link,
        })
        .to_string(),
    );
    let bound = |cursor: &LinkCursor| {
        [&*cursor.q, &*cursor.s, &*cursor.a]
            == [
                digest.as_str(),
                host.scope().key().as_str(),
                Cursor::actor_digest(&actor).as_str(),
            ]
    };
    let cursor = params
        .page
        .after
        .as_deref()
        .map(|text| {
            LinkCursor::decode(text)
                .filter(bound)
                .ok_or_else(object_query::cursor_invalid)
        })
        .transpose()?;
    let mut start = None;
    let catalog = requested_row(host, access, &actor, (object_type, id), &mut start)?;
    let mut scan = LinkScan {
        query: &query,
        resume: cursor.as_ref().map(|cursor| cursor.e.as_str()),
        start,
        catalog,
        collections: BTreeMap::new(),
        listed: Vec::new(),
        counts: cursor.is_none().then(|| (BTreeMap::new(), true)),
    };
    if let Some(cursor) = &cursor
        && (cursor.c, cursor.r) != scan.start.unwrap_or_default()
    {
        return Err(snapshot_moved());
    }
    scan_links(host, access, &actor, (object_type, id), &mut scan)?;
    let more = scan.listed.len() > query.limit;
    scan.listed.truncate(query.limit);
    let version = scan.start.unwrap_or_default();
    let next = scan.listed.last().filter(|_| more).map(|last| {
        LinkCursor {
            v: 1,
            q: digest,
            s: host.scope().key(),
            a: Cursor::actor_digest(&actor),
            c: version.0,
            r: version.1,
            e: edge_digest(&last.edge),
        }
        .encode()
    });
    let counts = scan.counts.map(|(groups, complete)| NornLinkCounts {
        groups: groups
            .into_iter()
            .map(
                |((direction, source_type, link, target_type), count)| NornLinkCount {
                    source_type,
                    link,
                    target_type,
                    direction,
                    count,
                },
            )
            .collect(),
        complete,
        bound: LINK_COUNT_BOUND,
    });
    Ok(crate::privacy::disclosure::project_object_links(
        object_type.to_owned(),
        id.to_owned(),
        scan.listed.into_iter().map(NornLinkEdge::from).collect(),
        next,
        counts,
    ))
}

/// The requested object, when the caller may see it: Population on the row,
/// and not quarantined when its values are readable. Opens the snapshot.
fn requested_row<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    (object_type, id): (&str, &str),
    start: &mut Option<(u64, Option<(u64, u64)>)>,
) -> Result<crate::privacy::MarkingCatalog, Refusal> {
    let (catalog, row_opt) = locked(host, access, start, |reader| {
        if !reader.model().has_type(object_type) {
            return Err(not_found());
        }
        let catalog = host.marking_catalog(reader)?;
        let row = read_row_with_sources(reader, object_type, id).map_err(Refusal::host)?;
        Ok((catalog, row))
    })?;
    let (row, sources) = row_opt.ok_or_else(not_found)?;
    if !permitted(host, access, actor, &row, Population)
        || !question_sources_permitted(host, access, actor, &sources, Population)
        || !crate::privacy::cell_disclosure::queried_row_disclosed(
            host,
            actor,
            Some(&catalog),
            crate::privacy::declares(&catalog),
            (&row.object_type, &row.id),
        )?
    {
        return Err(not_found());
    }
    if permitted(host, access, actor, &row, Values)
        && question_sources_permitted(host, access, actor, &sources, Values)
        && locked(host, access, start, |reader| {
            reader
                .observation_is_quarantined(MAIN_WORLD, &row)
                .map_err(Refusal::host)
        })?
    {
        return Err(not_found());
    }
    Ok(catalog)
}

/// HOST-READ-4: where an object's current version came from.
///
/// # Errors
/// A denied gate (the opaque 403); an absent, quarantined, withheld or
/// source-withheld object, or one without a retained source bundle (one 404);
/// a commit between the row and provenance reads (409 `object.snapshot_moved`);
/// or a host failure.
#[utoipa::path(get, path = "/v1/objects/{type}/{id}/lineage", operation_id = "get_object_lineage", params(ScopeQuery, ("type" = String, Path, description = "The object type (concept) name; percent-escapes are decoded."), ("id" = String, Path, description = "The object identity; percent-escapes are decoded."), ("version" = Option<u64>, Query, description = "An earlier version of the object (HOST-READ-6). With it, a quarantined object is served to a caller holding Values and Sources on it, and a version a mapping did not write is the same 404.")), responses((status = 200, description = "Where the object's current version came from: its source record, document and mapping.", body = crate::objects::NornInstanceSourceProvenance), (status = 400, description = "The request was refused as invalid (`request.invalid`): an unknown or repeated query parameter, a query over the host bound, or a path segment that is not UTF-8 once decoded.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, with the same document whatever the reason.", body = Refusal), (status = 404, description = "The request was refused (`object.not_found`): the object is absent, quarantined, withheld or source-withheld, or has no retained source bundle (for example, an object created by an action rather than a mapping); these are not told apart.", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable): the cell committed between the row and provenance reads.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (`object.snapshot_unavailable`): the engine cannot pin one snapshot for the read. The shipped engines do not return it.", body = Refusal)))]
pub fn get_object_lineage<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    id: &str,
    access: &dyn ObjectAccess,
) -> Result<crate::privacy::DisclosedSourceLineage, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let mut start = None;
    let (row, sources) = locked(host, access, &mut start, |reader| {
        if !reader.model().has_type(object_type) {
            return Err(not_found());
        }
        read_row_with_sources(reader, object_type, id).map_err(Refusal::host)
    })?
    .ok_or_else(not_found)?;
    let disclosed = [Population, Values, Sources]
        .into_iter()
        .all(|capability| permitted(host, access, &actor, &row, capability))
        && [Population, Values].into_iter().all(|capability| {
            question_sources_permitted(host, access, &actor, &sources, capability)
        });
    if !disclosed {
        return Err(not_found());
    }
    let fact = norn_ir::FactRef::new(row.object_type.as_str(), id, row.version);
    locked(host, access, &mut start, |reader| {
        if reader
            .observation_is_quarantined(MAIN_WORLD, &row)
            .map_err(Refusal::host)?
        {
            return Err(not_found());
        }
        let mut budget = DecodeBudget::new(&ReactiveLimits::from_profile(
            &norn_ir::ResourceLimitProfile::norn_limits_v1(),
        ));
        crate::privacy::disclosure::project_source_lineage(host, reader, &fact, &mut budget)?
            .ok_or_else(not_found)
    })
}
