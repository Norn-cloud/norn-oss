use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_cell::MAIN_WORLD;
use norn_cell::engine::SqlEngine;
use serde::Serialize;
use serde_json::Value;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use sha2::{Digest as _, Sha256};
use utoipa::ToSchema;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_ir::v2::core::{Block, CoreProgram, Op};
use norn_ir::v2::view::ViewIrV2;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_ir::v2::view::ViewValue;

use crate::host::DevHost;
use crate::object_routes::ObjectAccess;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use crate::object_routes::{
    MAX_QUERY_SCAN, RowVisibilityCache, SCAN_BATCH, grid_visibility_cached, held_marked_disclosed,
    locked, not_found as object_not_found, rows_with_sources,
};
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;

pub const VIEW_PREFIX: &str = "/v1/views/";

#[derive(serde::Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NornViewLookup {
    #[serde(deserialize_with = "text_key")]
    pub key: BTreeMap<String, String>,
}

fn text_key<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    use serde::Deserialize as _;
    use serde::de::Error as _;

    let norn_ir::RuntimeValue::Object(values) = norn_ir::RuntimeValue::deserialize(input)? else {
        return Err(D::Error::custom("expected a view key"));
    };
    values
        .into_iter()
        .map(|(name, value)| match value {
            norn_ir::RuntimeValue::String(value) => Ok((name, value)),
            _ => Err(D::Error::custom("expected a text key component")),
        })
        .collect()
}

#[derive(Clone, Copy)]
enum ViewRequest<'a> {
    Page(Option<&'a str>),
    Lookup(&'a NornViewLookup),
}

const EXT: &str = "norn.v2/1.0.0";

#[doc = " The rows one view answered."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornViewRows {
    #[doc = " The view that answered."]
    pub view_id: String,
    #[doc = " The limit applied: the caller's, or the view's default."]
    pub limit: u32,
    #[doc = " The answered rows, each mapping a selected column to its value."]
    #[schema(schema_with = view_rows_schema)]
    pub rows: Vec<serde_json::Map<String, Value>>,
    #[doc = " The store version every row was read at."]
    pub snapshot_version: u64,
    #[doc = " The declared markings of each selected column that carries any."]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub field_markings: BTreeMap<String, Vec<String>>,
    #[doc = " The purposes each selected column's program declassifies under."]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reveal_purposes: BTreeMap<String, Vec<String>>,
}

fn view_rows_schema() -> utoipa::openapi::schema::Array {
    utoipa::openapi::schema::ArrayBuilder::new()
        .items(crate::objects::free_form(
            "One view row mapping each selected column to its JSON value.",
            false,
        ))
        .description(Some("The view's rows, in its declared order."))
        .build()
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
type DynamicMarkings = Option<BTreeMap<String, Vec<String>>>;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
struct ViewScan {
    rows: Vec<(norn_ir::RuntimeObject, DynamicMarkings)>,
    row_keys: Vec<(String, u64)>,
    exhausted: bool,
    version: u64,
    revision: Option<(u64, u64)>,
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
struct ViewPropertyDescriptor {
    ty: Option<norn_ir::v2::ty::CoreType>,
    markings: Option<Vec<norn_ir::MarkingId>>,
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
struct ViewObjectDescriptor {
    markings: Option<Vec<norn_ir::MarkingId>>,
    properties: BTreeMap<String, ViewPropertyDescriptor>,
}

#[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
struct ViewObjectDescriptor;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn parse_markings_field(value: Option<&Value>) -> Option<Vec<norn_ir::MarkingId>> {
    match value {
        None => Some(Vec::new()),
        Some(raw) => serde_json::from_value::<Vec<norn_ir::MarkingId>>(raw.clone()).ok(),
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn build_object_descriptor(obj: &Value) -> ViewObjectDescriptor {
    let markings = parse_markings_field(obj.get("markings"));
    let mut properties = BTreeMap::new();
    if let Some(map) = obj.get("properties").and_then(Value::as_object) {
        for (name, prop) in map {
            let ty = prop.get("type").and_then(|raw| {
                serde_json::from_value::<norn_ir::v2::ty::CoreType>(raw.clone()).ok()
            });
            properties.insert(
                name.clone(),
                ViewPropertyDescriptor {
                    ty,
                    markings: parse_markings_field(prop.get("markings")),
                },
            );
        }
    }
    ViewObjectDescriptor {
        markings,
        properties,
    }
}

#[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
const fn build_object_descriptor(_obj: &Value) -> ViewObjectDescriptor {
    ViewObjectDescriptor
}

#[derive(Default)]
struct DecisionSlot {
    actor: String,
    view: String,
    cache: norn_checker::decision::DecisionCache,
}

pub(crate) struct ViewIndex {
    decision: std::sync::Mutex<DecisionSlot>,
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    receipt: String,
    views: BTreeMap<String, ViewIrV2>,
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    objects: BTreeMap<String, ViewObjectDescriptor>,
    #[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
    objects: BTreeSet<String>,
    declared_object_types: Vec<String>,
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    markings: Vec<norn_ir::MarkingIr>,
}

impl ViewIndex {
    pub(crate) fn from_canonical_set(receipt: &str, canonical_set: &str) -> Result<Self, Refusal> {
        let envelopes: Vec<Value> = serde_json::from_str(canonical_set).map_err(Refusal::host)?;
        let declared_object_types = declared_object_types(&envelopes);
        #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
        let markings: Vec<norn_ir::MarkingIr> = envelopes
            .iter()
            .filter_map(|envelope| envelope.pointer("/payload/markings"))
            .filter_map(|catalog| {
                serde_json::from_value::<Vec<norn_ir::MarkingIr>>(catalog.clone()).ok()
            })
            .flatten()
            .collect();
        let mut raw_objects: BTreeMap<String, &Value> = BTreeMap::new();
        for envelope in &envelopes {
            if let Some(obj) = envelope
                .get("payload")
                .and_then(|payload| payload.get("extensions"))
                .and_then(|ext| ext.get(EXT))
                .and_then(|v2| v2.get("object"))
                && let Some(name) = obj.get("name").and_then(Value::as_str)
            {
                raw_objects.entry(name.to_owned()).or_insert(obj);
            }
        }
        let mut first_views: BTreeMap<String, ViewIrV2> = BTreeMap::new();
        for envelope in &envelopes {
            let Some(ext) = envelope
                .get("payload")
                .and_then(|payload| payload.get("extensions"))
                .and_then(|ext| ext.get(EXT))
            else {
                continue;
            };
            let owner = ext
                .get("object")
                .and_then(|obj| obj.get("name"))
                .and_then(Value::as_str);
            let Some(raw_views) = ext.get("views").and_then(Value::as_array) else {
                continue;
            };
            for raw in raw_views {
                let Some(view_id) = raw.get("viewId").and_then(Value::as_str) else {
                    continue;
                };
                if first_views.contains_key(view_id) {
                    continue;
                }
                let Ok(view) = serde_json::from_value::<ViewIrV2>(raw.clone()) else {
                    continue;
                };
                if owner.is_some_and(|owner| owner != view.from.0) {
                    continue;
                }
                first_views.insert(view_id.to_owned(), view);
            }
        }
        let views: BTreeMap<String, ViewIrV2> = first_views
            .into_iter()
            .filter(|(_, view)| raw_objects.contains_key(view.from.0.as_str()))
            .collect();
        let referenced: BTreeSet<&str> = views.values().map(|view| view.from.0.as_str()).collect();
        #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
        let objects: BTreeMap<String, ViewObjectDescriptor> = raw_objects
            .into_iter()
            .filter(|(name, _)| referenced.contains(name.as_str()))
            .map(|(name, obj)| (name, build_object_descriptor(obj)))
            .collect();
        #[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
        let objects: BTreeSet<String> = raw_objects
            .into_keys()
            .filter(|name| referenced.contains(name.as_str()))
            .collect();
        #[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
        let _ = (receipt, build_object_descriptor);
        Ok(Self {
            #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
            receipt: receipt.to_owned(),
            decision: std::sync::Mutex::default(),
            views,
            objects,
            declared_object_types,
            #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
            markings,
        })
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    pub(crate) fn receipt(&self) -> &str {
        &self.receipt
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    fn view(&self, view_id: &str) -> Option<(&ViewIrV2, &ViewObjectDescriptor)> {
        let view = self.views.get(view_id)?;
        let object = self.objects.get(view.from.0.as_str())?;
        Some((view, object))
    }

    #[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
    fn view(&self, view_id: &str) -> Option<(&ViewIrV2, ViewObjectDescriptor)> {
        let view = self.views.get(view_id)?;
        self.objects
            .contains(view.from.0.as_str())
            .then_some((view, ViewObjectDescriptor))
    }

    fn declared_object_types(&self) -> &[String] {
        &self.declared_object_types
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    fn markings(&self) -> &[norn_ir::MarkingIr] {
        &self.markings
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        let view_bytes = self.views.len().saturating_mul(512);
        #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
        let extra = self
            .objects
            .values()
            .map(|o| o.properties.len().saturating_mul(64).saturating_add(64))
            .sum::<usize>()
            .saturating_add(self.markings.len().saturating_mul(96));
        #[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
        let extra = self.objects.len().saturating_mul(32);
        view_bytes.saturating_add(extra).saturating_add(256)
    }
}

#[doc = " Execute view `view_id` for `actor` with at most `limit` rows."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " `request.invalid` for a limit that is not a number, the opaque read"]
#[doc = " denial without a verified caller or Population on the view's type,"]
#[doc = " `view.not_found` for a view the active definitions do not declare,"]
#[doc = " `view.limit` for a limit outside `1..=maxLimit`, `view.withheld` for a"]
#[doc = " column the caller's clearance does not reveal, and `view.refused` for a"]
#[doc = " program that traps or a value outside its column's type."]
#[utoipa::path(get, path = "/v1/views/{viewId}", operation_id = "query_view", params(("viewId" = String, Path, description = "The percent-encoded view id."), ScopeQuery, ("limit" = Option<u32>, Query, description = "At most this many rows, within the view's maxLimit; the view's default when absent.")), responses((status = 200, description = "The view's rows over the caller's readable rows and reveal clearance.", body = NornViewRows), (status = 400, description = "The request was refused as invalid: a malformed limit or path, or a limit outside the view's bounds (`view.limit`).", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied (one opaque document), or a column the caller's clearance does not reveal (`view.withheld`).", body = Refusal), (status = 404, description = "The request was refused: the active definitions declare no such view (`view.not_found`).", body = Refusal), (status = 409, description = "The request was refused (`object.snapshot_moved`, retryable): the definitions changed between the reads.", body = Refusal), (status = 413, description = "The request was refused: the view's object type exceeds the scan bound.", body = Refusal), (status = 422, description = "The request was refused: the view's program trapped or produced a value outside its column's type (`view.refused`).", body = Refusal), (status = 501, description = "The request was refused: this host executes no views (`view.unavailable`).", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn query_view<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    view_id: &str,
    limit: Option<&str>,
    access: &dyn ObjectAccess,
) -> Result<NornViewRows, Refusal> {
    with_view(
        host,
        (scope, actor),
        view_id,
        ViewRequest::Page(limit),
        access,
        |_, _, rows| Ok(rows),
    )
}

#[utoipa::path(post, path = "/v1/views/{viewId}/lookup", operation_id = "lookup_view",
    params(("viewId" = String, Path), ScopeQuery), request_body = NornViewLookup,
    responses(
        (status = 200, description = "Zero or one projected row for a complete declared text key at one snapshot. The view filter and disclosure rules still apply.", body = NornViewRows),
        (status = 400, description = "Expected an exact key of directly projected text or enum fields on an ungrouped row view.", body = Refusal),
        (status = 403, description = "The view is not readable.", body = Refusal),
        (status = 404, description = "The view is unknown.", body = Refusal),
        (status = 409, description = "The snapshot moved during the read.", body = Refusal),
        (status = 422, description = "The view program refused the read.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal),
        (status = 501, description = "Views are unavailable on this host.", body = Refusal)
    )
)]
pub fn lookup_view<E: SqlEngine>(
    host: &DevHost<E>,
    caller: (&ScopeQuery, Option<&str>),
    view_id: &str,
    body: &str,
    access: &dyn ObjectAccess,
) -> Result<NornViewRows, Refusal> {
    if body.len() > crate::route_table::DEFAULT_MAX_BODY_BYTES {
        return Err(Refusal::invalid("view key too large"));
    }
    let request = serde_json::from_str::<NornViewLookup>(body)
        .map_err(|_bad| Refusal::invalid("expected a view key with distinct text components"))?;
    with_view(
        host,
        caller,
        view_id,
        ViewRequest::Lookup(&request),
        access,
        |_, _, rows| Ok(rows),
    )
}

#[utoipa::path(post, path = "/v1/views/{viewId}/decision", operation_id = "query_decision", params(("viewId" = String, Path), ScopeQuery), request_body = Object, responses((status = 200, description = "Read-only seasonal count forecast and bounded capacity frontier or analytical blocker", body = Object), (status = 400, description = "Invalid goal", body = Refusal), (status = 403, description = "Read denied", body = Refusal)))]
pub fn query_decision<E: SqlEngine>(
    host: &DevHost<E>,
    caller: (&ScopeQuery, Option<&str>),
    view_id: &str,
    body: &str,
    access: &dyn ObjectAccess,
) -> Result<Value, Refusal> {
    if body.len() > crate::actions::MAX_ACTION_BODY_BYTES {
        return Err(Refusal::invalid("capacity goal too large"));
    }
    let goal: norn_ir::v2::decision::CapacityGoal =
        serde_json::from_str(body).map_err(|_error| Refusal::invalid("invalid capacity goal"))?;
    let actionable = goal.target.is_some();
    #[cfg(not(target_arch = "wasm32"))]
    let unsupported = actionable && crate::actions::v2::pinned(host)?.is_some();
    #[cfg(target_arch = "wasm32")]
    let unsupported = actionable;
    if unsupported {
        return Err(Refusal::invalid(
            "actionable capacity planning requires a live native host snapshot",
        ));
    }
    let page = ViewRequest::Page(None);
    with_view(host, caller, view_id, page, access, |index, view, rows| {
        let actor = caller.1.ok_or_else(crate::authz::read_denied)?;
        let mut slot = std::mem::take(&mut *index.decision.lock().map_err(Refusal::host)?);
        if slot.actor != actor || slot.view != view_id {
            slot = DecisionSlot {
                actor: actor.to_owned(),
                view: view_id.to_owned(),
                cache: norn_checker::decision::DecisionCache::default(),
            };
        }
        let evaluated = slot.cache.evaluate(&goal, view, &rows.rows);
        *index.decision.lock().map_err(Refusal::host)? = slot;
        let (forecast, blocker) = match evaluated {
            Ok(forecast) => (Some(forecast), None),
            Err(blocker) => (None, Some(blocker)),
        };
        let series = norn_ir::canonical::canonical_json_exact_of(&(
            "seasonal-block-v1",
            host.scope().key(),
            actor,
            view,
            &rows.field_markings,
            &rows.reveal_purposes,
            &goal.period,
            &goal.count,
            goal.horizon,
            goal.history_blocks,
        ))
        .map_err(Refusal::host)?;
        let series_id = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(series));
        let binding = norn_ir::canonical::canonical_json_exact_of(&(
            "norn.capacity/1",
            &series_id,
            host.scope().key(),
            actor,
            &rows.view_id,
            rows.snapshot_version,
            &rows.field_markings,
            &rows.reveal_purposes,
            &goal,
            &forecast,
            &blocker,
        ))
        .map_err(Refusal::host)?;
        let certificate_id = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(binding));
        Ok(serde_json::json!({
            "format": "norn.capacity/1",
            "certificateId": certificate_id,
            "seriesId": series_id,
            "actor": actor,
            "scope": host.scope().key(),
            "model": "seasonal-block-v1",
            "viewId": rows.view_id,
            "snapshotVersion": rows.snapshot_version.to_string(),
            "fieldMarkings": rows.field_markings,
            "revealPurposes": rows.reveal_purposes,
            "population": goal.population,
            "blocker": blocker,
            "forecast": forecast,
        }))
    })
}

pub(crate) struct AuthorizedView<'a> {
    epoch: std::sync::RwLockReadGuard<'a, ()>,
    actor: String,
    def_version: u64,
    index_foreign: Option<u64>,
    index: std::sync::Arc<ViewIndex>,
}

pub(crate) fn authorize_view<'a, E: SqlEngine>(
    host: &'a DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    view_id: &str,
    access: &dyn ObjectAccess,
) -> Result<AuthorizedView<'a>, Refusal> {
    let actor_raw = actor.ok_or_else(crate::authz::read_denied)?;
    host.scope()
        .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())
        .map_err(|_denied| crate::authz::read_denied())?;
    let initial = host.view_index()?.ok_or_else(crate::authz::read_denied)?;
    let Some((provisional_view, _)) = initial.view(view_id) else {
        let types = initial.declared_object_types();
        let can_read_all = !types.is_empty()
            && types.iter().all(|ty| {
                crate::object_routes::collection(host, scope, Some(actor_raw), ty, access).is_ok()
            });
        return Err(if can_read_all {
            not_found(view_id)
        } else {
            crate::authz::read_denied()
        });
    };
    let object_type = provisional_view.from.0.clone();
    let (epoch, actor) =
        crate::object_routes::collection(host, scope, Some(actor_raw), &object_type, access)?;
    let (def_version, index_foreign, index) = host
        .view_index_under_epoch()?
        .ok_or_else(|| not_found(view_id))?;
    let (view, _) = index.view(view_id).ok_or_else(|| not_found(view_id))?;
    if view.from.0 != object_type {
        return Err(crate::object_routes::snapshot_moved());
    }
    Ok(AuthorizedView {
        epoch,
        actor,
        def_version,
        index_foreign,
        index,
    })
}

fn with_view<E: SqlEngine, T>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    view_id: &str,
    request: ViewRequest<'_>,
    access: &dyn ObjectAccess,
    project: impl FnOnce(&ViewIndex, &ViewIrV2, NornViewRows) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let AuthorizedView {
        epoch: _epoch,
        actor,
        def_version,
        index_foreign,
        index,
    } = authorize_view(host, (scope, actor), view_id, access)?;
    let (view, object) = index.view(view_id).ok_or_else(|| not_found(view_id))?;
    let (limit, lookup) = match request {
        ViewRequest::Page(limit) => (
            limit
                .map(str::parse::<u32>)
                .transpose()
                .map_err(|_bad| Refusal::invalid("limit must be a positive integer"))?,
            None,
        ),
        ViewRequest::Lookup(lookup) => (Some(1), Some(lookup)),
    };
    #[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
    {
        let _ = (
            actor,
            def_version,
            index_foreign,
            view,
            object,
            limit,
            lookup,
            project,
        );
        Err(views_unavailable())
    }
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    {
        let rows = run_datafusion_view(
            host,
            access,
            &actor,
            &view.from.0,
            (def_version, index_foreign, &index),
            (view, object),
            (limit, lookup),
        )?;
        project(&index, view, rows)
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn run_datafusion_view<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    object_type: &str,
    (def_version, index_foreign, index): (u64, Option<u64>, &ViewIndex),
    (view, object): (&ViewIrV2, &ViewObjectDescriptor),
    (limit, lookup): (Option<u32>, Option<&NornViewLookup>),
) -> Result<NornViewRows, Refusal> {
    let markings = index.markings();
    let declared_markings: BTreeSet<&str> =
        markings.iter().map(|marking| marking.id.as_str()).collect();
    let clearance: Vec<&norn_ir::MarkingId> = markings
        .iter()
        .map(|marking| &marking.id)
        .filter(|id| host.reveals(actor, id.as_str()))
        .collect();
    let declassify_rules: BTreeSet<String> = collect_declassify_rules(view)
        .into_iter()
        .filter(|rule| {
            norn_checker::v2_ext::law_flow::canonical_declassify_rule(rule).is_some_and(
                |(marking, _purpose)| {
                    BTreeSet::contains(&declared_markings, marking)
                        && (host.authorizer.declassify(actor, rule)
                            || host.authorizer.declassify(actor, marking))
                },
            )
        })
        .collect();
    if let Some(request) = lookup {
        check_key_projection(view, object, &request.key)?;
    }
    let scan = scan_view_rows(host, access, actor, object_type, lookup)?;
    if !scan.exhausted {
        return Err(crate::object_routes::scan_bound_exceeded());
    }
    let effective = limit.unwrap_or(view.default_limit);
    let cache_key = scan
        .revision
        .filter(|&(_, foreign)| lookup.is_none() && index_foreign == Some(foreign))
        .map(|revision| {
            view_result_cache_key(
                &view.view_id,
                (def_version, index.receipt()),
                revision,
                limit,
                (&clearance, &declassify_rules),
                &scan,
            )
        });
    let rows = if let Some(key) = cache_key
        && let Some(cached) = host.cached_view_rows(&key)?
    {
        cached.to_vec()
    } else {
        let answer = |rows: &[_]| {
            execute(
                view,
                object,
                (markings, &clearance, &declassify_rules),
                rows,
                limit,
            )
        };
        let computed = match answer(&scan.rows) {
            Err(error)
                if lookup.is_some() && !scan.rows.is_empty() && error.code == "view.withheld" =>
            {
                answer(&[])?
            }
            result => result?,
        };
        if let Some(key) = cache_key {
            host.cache_view_rows(key, &computed)?;
        }
        computed
    };
    let (field_markings, reveal_purposes) = column_metadata(view, object);
    Ok(NornViewRows {
        view_id: view.view_id.clone(),
        limit: effective,
        rows,
        snapshot_version: scan.version,
        field_markings,
        reveal_purposes,
    })
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn check_key_projection(
    view: &ViewIrV2,
    object: &ViewObjectDescriptor,
    fields: &BTreeMap<String, String>,
) -> Result<(), Refusal> {
    use norn_ir::v2::ty::CoreType;

    let projected = |field: &str| {
        view.select.iter().any(|column| {
            column.name == field
                && matches!(
                    &column.value,
                    ViewValue::Field { path } if path.hops.is_empty() && path.property.as_str() == field
                )
        })
    };
    let valid = |(field, value): (&String, &String)| {
        projected(field)
            && match object
                .properties
                .get(field)
                .and_then(|property| property.ty.as_ref())
            {
                Some(CoreType::Text { max_bytes }) => {
                    u32::try_from(value.len()).is_ok_and(|bytes| bytes <= *max_bytes)
                }
                Some(CoreType::Enum { values }) => values.contains(value),
                _ => false,
            }
    };
    if fields.is_empty()
        || !view.joins.is_empty()
        || !view.group_by.is_empty()
        || view
            .select
            .iter()
            .any(|column| matches!(column.value, ViewValue::Aggregate { .. }))
        || !fields.iter().all(valid)
    {
        return Err(Refusal::invalid(
            "a view lookup requires a directly projected text key on a row view",
        ));
    }
    Ok(())
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn scan_view_rows<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    object_type: &str,
    lookup: Option<&NornViewLookup>,
) -> Result<ViewScan, Refusal> {
    let mut start = None;
    let mut revision: Option<Option<(u64, u64)>> = None;
    let mut rows = Vec::new();
    let mut row_keys = Vec::new();
    let mut cursor: Option<String> = None;
    let mut visibility_cache = RowVisibilityCache::new(access);
    loop {
        let (batch, batch_rev) = locked(host, access, &mut start, |reader| {
            if !reader.model().has_type(object_type) {
                return Err(object_not_found());
            }
            let rev = reader.database_revision().map_err(Refusal::host)?;
            let page = match lookup {
                Some(request) => Ok(reader
                    .governed_objects_by_text_key(
                        MAIN_WORLD,
                        &host.scope().key(),
                        object_type,
                        &request.key,
                    )
                    .map_err(Refusal::host)?
                    .ok_or_else(|| {
                        Refusal::invalid("expected a complete declared exact text key")
                    })?),
                None => reader.governed_objects_after(
                    MAIN_WORLD,
                    object_type,
                    cursor.as_deref(),
                    SCAN_BATCH,
                ),
            };
            Ok((rows_with_sources(reader, page)?, rev))
        })?;
        match (&mut revision, batch_rev) {
            (None, rev) => revision = Some(rev),
            (Some(current), rev) if *current != rev => *current = None,
            (Some(_), _) => {}
        }
        let ended = batch.len() < SCAN_BATCH;
        if let Some((last, _)) = batch.last() {
            cursor = Some(last.id.clone());
        }
        let seen = grid_visibility_cached(host, access, actor, batch, &mut visibility_cache);
        let checked = held_marked_disclosed(host, access, actor, &seen, &mut start)?;
        for ((((readable, row), quarantined), markings), disclosed) in seen
            .into_iter()
            .zip(checked.held)
            .zip(checked.markings)
            .zip(checked.disclosed)
        {
            if quarantined
                || !readable
                || (!checked.catalog.is_empty() && markings.is_none())
                || !disclosed
            {
                continue;
            }
            row_keys.push((row.id, row.version));
            rows.push((row.values, markings));
            if rows.len() > MAX_QUERY_SCAN {
                return Ok(ViewScan {
                    rows,
                    row_keys,
                    exhausted: false,
                    version: start.map_or(0, |(version, _)| version),
                    revision: revision.flatten(),
                });
            }
        }
        if ended {
            return Ok(ViewScan {
                rows,
                row_keys,
                exhausted: true,
                version: start.map_or(0, |(version, _)| version),
                revision: revision.flatten(),
            });
        }
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn feed_len(hasher: &mut Sha256, len: usize) {
    hasher.update(u64::try_from(len).unwrap_or(u64::MAX).to_le_bytes());
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn feed_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    feed_len(hasher, bytes.len());
    hasher.update(bytes);
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn view_result_cache_key(
    view_id: &str,
    (def_version, def_receipt): (u64, &str),
    (local, foreign): (u64, u64),
    limit: Option<u32>,
    (clearance, declassify_rules): (&[&norn_ir::MarkingId], &BTreeSet<String>),
    scan: &ViewScan,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    feed_bytes(&mut hasher, view_id.as_bytes());
    hasher.update(def_version.to_le_bytes());
    feed_bytes(&mut hasher, def_receipt.as_bytes());
    hasher.update(local.to_le_bytes());
    hasher.update(foreign.to_le_bytes());
    match limit {
        None => hasher.update([0_u8]),
        Some(value) => {
            hasher.update([1_u8]);
            hasher.update(value.to_le_bytes());
        }
    }
    feed_len(&mut hasher, clearance.len());
    for id in clearance {
        feed_bytes(&mut hasher, id.as_str().as_bytes());
    }
    feed_len(&mut hasher, declassify_rules.len());
    for rule in declassify_rules {
        feed_bytes(&mut hasher, rule.as_bytes());
    }
    feed_len(&mut hasher, scan.rows.len());
    for ((id, version), (_, dyn_markings)) in scan.row_keys.iter().zip(&scan.rows) {
        feed_bytes(&mut hasher, id.as_bytes());
        hasher.update(version.to_le_bytes());
        match dyn_markings {
            None => hasher.update([0_u8]),
            Some(map) => {
                hasher.update([1_u8]);
                feed_len(&mut hasher, map.len());
                for (prop, ids) in map {
                    feed_bytes(&mut hasher, prop.as_bytes());
                    feed_len(&mut hasher, ids.len());
                    for mid in ids {
                        feed_bytes(&mut hasher, mid.as_bytes());
                    }
                }
            }
        }
    }
    hasher.finalize().into()
}

fn declared_object_types(envelopes: &[Value]) -> Vec<String> {
    envelopes
        .iter()
        .filter_map(|envelope| {
            let payload = envelope.get("payload")?;
            let ext_name = payload
                .get("extensions")
                .and_then(|ext| ext.get(EXT))
                .and_then(|v2| v2.get("object"))
                .and_then(|obj| obj.get("name"))
                .and_then(Value::as_str);
            let obj_name = payload
                .get("objectType")
                .and_then(|obj| obj.get("name"))
                .and_then(Value::as_str);
            ext_name.or(obj_name).map(str::to_owned)
        })
        .collect()
}

fn not_found(view_id: &str) -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "view.not_found",
        "no such view",
        format!("the active definitions declare no Norn.view {view_id:?}"),
    )
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
type ColumnLabels = BTreeMap<String, Vec<String>>;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn column_metadata(view: &ViewIrV2, object: &ViewObjectDescriptor) -> (ColumnLabels, ColumnLabels) {
    let mut markings = BTreeMap::new();
    let mut purposes = BTreeMap::new();
    for column in &view.select {
        let (mut reads, mut reveals) = (BTreeSet::new(), BTreeSet::new());
        match &column.value {
            ViewValue::Field { path }
            | ViewValue::Aggregate {
                path: Some(path), ..
            } => {
                reads.insert(path.property.as_str().to_owned());
            }
            ViewValue::Computed { rule } => {
                scan_program(&rule.program, &mut reads, &mut reveals);
            }
            ViewValue::Aggregate { path: None, .. } => {}
        }
        let mut labels: BTreeSet<String> = object
            .markings
            .iter()
            .flatten()
            .map(|id| id.0.clone())
            .collect();
        for name in &reads {
            if let Some(property) = object.properties.get(name) {
                labels.extend(property.markings.iter().flatten().map(|id| id.0.clone()));
            }
        }
        if !labels.is_empty() {
            markings.insert(column.name.clone(), labels.into_iter().collect());
        }
        if !reveals.is_empty() {
            purposes.insert(column.name.clone(), reveals.into_iter().collect());
        }
    }
    (markings, purposes)
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn scan_program(
    program: &CoreProgram,
    reads: &mut BTreeSet<String>,
    reveals: &mut BTreeSet<String>,
) {
    scan_block(&program.body, reads, reveals);
    for arm in program.tables.iter().flat_map(|table| table.arms.iter()) {
        scan_block(&arm.body, reads, reveals);
        if let Some(guard) = &arm.guard {
            scan_block(guard, reads, reveals);
        }
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn scan_block(block: &Block, reads: &mut BTreeSet<String>, reveals: &mut BTreeSet<String>) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } | Op::Exists { path } => {
                reads.insert(path.property.as_str().to_owned());
            }
            Op::If {
                then, otherwise, ..
            } => {
                scan_block(then, reads, reveals);
                scan_block(otherwise, reads, reveals);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => scan_block(step, reads, reveals),
            Op::Declassify { rule, .. } => {
                let purpose = rule
                    .rsplit_once('/')
                    .map_or(rule.as_str(), |(_, purpose)| purpose);
                if !purpose.is_empty() {
                    reveals.insert(purpose.to_owned());
                }
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Endorse { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn collect_declassify_rules(view: &ViewIrV2) -> BTreeSet<String> {
    fn walk_block(block: &Block, out: &mut BTreeSet<String>) {
        for binding in &block.lets {
            match &binding.op {
                Op::Declassify { rule, .. } => {
                    out.insert(rule.clone());
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    walk_block(then, out);
                    walk_block(otherwise, out);
                }
                Op::Fold { step, .. } | Op::AgreeBy { step, .. } => walk_block(step, out),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
                | Op::DateAddMonths { .. }
                | Op::IntervalsOverlap { .. }
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. }
                | Op::Endorse { .. }
                | Op::StartsWith { .. }
                | Op::Take { .. }
                | Op::Tokens { .. }
                | Op::DaysBetween { .. }
                | Op::SecondsBetween { .. }
                | Op::AddDays { .. }
                | Op::AddSeconds { .. }
                | Op::ResolveLocalTimestamp { .. }
                | Op::ListConcat { .. }
                | Op::ScaledBinary { .. }
                | Op::Tally { .. }
                | Op::ListQuery { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }
    let mut rules = BTreeSet::new();
    for (_, rule) in view.rules() {
        let program = &rule.program;
        walk_block(&program.body, &mut rules);
        for arm in program.tables.iter().flat_map(|table| table.arms.iter()) {
            walk_block(&arm.body, &mut rules);
            if let Some(guard) = &arm.guard {
                walk_block(guard, &mut rules);
            }
        }
    }
    rules
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn referenced_properties(view: &ViewIrV2) -> BTreeSet<String> {
    let (mut out, mut reveals) = (BTreeSet::new(), BTreeSet::new());
    for (_, path) in view.paths() {
        out.insert(path.property.as_str().to_owned());
    }
    for (_, rule) in view.rules() {
        scan_program(&rule.program, &mut out, &mut reveals);
    }
    out
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn execute(
    view: &ViewIrV2,
    object: &ViewObjectDescriptor,
    (markings, clearance, declassify_rules): (
        &[norn_ir::MarkingIr],
        &[&norn_ir::MarkingId],
        &BTreeSet<String>,
    ),
    scanned: &[(norn_ir::RuntimeObject, DynamicMarkings)],
    limit: Option<u32>,
) -> Result<Vec<serde_json::Map<String, Value>>, Refusal> {
    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_ir::v2::label::LabelSet;
    use norn_olap_datafusion::snapshot_bus::{ArrowSnapshotBus, label_flows_to, label_join};
    use norn_olap_datafusion::v2_view::{ViewError, view_table_labelled};

    let catalog = LabelCatalog::new(markings);
    let unrevealable = LabelSet {
        level: u8::MAX,
        bits: 0,
        overflow: BTreeSet::new(),
        local_only: true,
        integrity: norn_ir::v2::label::IntegrityLevel::Trusted,
    };
    let marked = |ids: Option<&[norn_ir::MarkingId]>| -> LabelSet {
        ids.and_then(|ids| catalog.label(ids.iter()).ok())
            .unwrap_or_else(|| unrevealable.clone())
    };
    let ids_to_label = |ids: &[String]| -> LabelSet {
        let parsed: Vec<norn_ir::MarkingId> = ids.iter().cloned().map(norn_ir::MarkingId).collect();
        catalog
            .label(&parsed)
            .unwrap_or_else(|_unknown| unrevealable.clone())
    };
    let down_close = |base: &LabelSet| {
        markings.iter().fold(base.clone(), |acc, marking| {
            if let Ok(single) = catalog.label(std::iter::once(&marking.id))
                && catalog.flows_to(&single, base)
            {
                label_join(&acc, &single)
            } else {
                acc
            }
        })
    };
    let clearance = down_close(&catalog.label(clearance.iter().copied()).unwrap_or_default());
    let mut declassify_map: BTreeMap<String, LabelSet> = BTreeMap::new();
    for rule in declassify_rules {
        if let Some((marking, _purpose)) =
            norn_checker::v2_ext::law_flow::canonical_declassify_rule(rule)
            && let Ok(base) =
                catalog.label(std::iter::once(&norn_ir::MarkingId(marking.to_owned())))
        {
            declassify_map.insert(rule.clone(), down_close(&base));
        }
    }
    let static_row = marked(object.markings.as_deref());
    let mut row_labels = Vec::with_capacity(scanned.len());
    let mut dynamic_cols: BTreeMap<String, LabelSet> = BTreeMap::new();
    let mut raw_rows = Vec::with_capacity(scanned.len());
    for (values, dyn_markings) in scanned {
        let mut label = static_row.clone();
        match dyn_markings {
            None => label = catalog.join(&label, &unrevealable),
            Some(map) => {
                for (prop, ids) in map.iter().filter(|(_, ids)| !ids.is_empty()) {
                    let prop_label = ids_to_label(ids);
                    if prop.is_empty() || prop == "*" {
                        label = catalog.join(&label, &prop_label);
                    } else {
                        let entry = dynamic_cols.entry(prop.clone()).or_default();
                        *entry = catalog.join(entry, &prop_label);
                    }
                }
            }
        }
        if label_flows_to(&label, &clearance) {
            row_labels.push(label);
            raw_rows.push(values.clone());
        }
    }
    let needed = referenced_properties(view);
    let columns: Vec<_> = object
        .properties
        .iter()
        .filter(|(name, _)| BTreeSet::contains(&needed, name.as_str()))
        .filter_map(|(name, property)| {
            let ty = property.ty.clone()?;
            let mut label = catalog.join(&static_row, &marked(property.markings.as_deref()));
            if let Some(dyn_label) = dynamic_cols.get(name) {
                label = catalog.join(&label, dyn_label);
            }
            Some((name.clone(), ty, label))
        })
        .collect();
    let refused = |error: ViewError| view_refusal(&view.view_id, error);
    let table =
        view_table_labelled(&view.from.0, row_labels, &columns, &raw_rows).map_err(refused)?;
    let bus = ArrowSnapshotBus::new(0);
    bus.publish(1, &[table])
        .map_err(|error| refused(error.into()))?;
    bus.query_view_with_declassify(view, &clearance, &declassify_map, limit)
        .and_then(|answered| answered.json_rows())
        .map_err(refused)
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn view_refusal(view_id: &str, error: norn_olap_datafusion::v2_view::ViewError) -> Refusal {
    use norn_olap_datafusion::v2_view::ViewError;
    match error {
        ViewError::Limit { asked, max } => Refusal::new(
            StatusCode::BAD_REQUEST,
            "view.limit",
            "the limit is out of range",
            format!("ask for between 1 and {max} rows, not {asked}"),
        ),
        ViewError::Withheld(_property) => Refusal::new(
            StatusCode::FORBIDDEN,
            "view.withheld",
            "the view reads data the caller may not see",
            format!("{view_id} reads data whose markings the caller's clearance does not reveal"),
        ),
        other @ (ViewError::NoColumns
        | ViewError::HopUnsupported(_)
        | ViewError::Admit(_)
        | ViewError::Contract(_)
        | ViewError::Trap(_)
        | ViewError::Column { .. }
        | ViewError::Bus(_)) => Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "view.refused",
            "the view could not be evaluated",
            other.to_string(),
        )
        .with_category(RefusalCategory::Precondition),
    }
}

#[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
fn views_unavailable() -> Refusal {
    Refusal::new(
        StatusCode::NOT_IMPLEMENTED,
        "view.unavailable",
        "this host build executes no views",
        "enable the `datafusion` feature on a native host build to execute `/v1/views/{viewId}`",
    )
    .with_category(RefusalCategory::Precondition)
}
