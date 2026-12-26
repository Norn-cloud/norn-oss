use std::collections::{BTreeMap, BTreeSet};
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use std::sync::Arc;

use http::StatusCode;
mod authority;
pub mod opening;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod pages;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use crate::object_routes::{
    MAX_QUERY_SCAN, ObservedRow, RowVisibilityCache, SCAN_BATCH, grid_visibility_cached,
    held_marked_disclosed, locked, not_found as object_not_found, rows_with_sources,
};
use norn_cell::HostReader;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_cell::MAIN_WORLD;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_cell::disclosure::ReadMarkings;
use norn_cell::engine::SqlEngine;
use norn_checker::carried_markings::CarriedMarkings;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_checker::carried_markings::MarkingContracts;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_ir::marking_wire::EntityMarkings;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use serde::Deserialize as _;
use serde::Serialize;
use serde_json::Value;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use sha2::{Digest as _, Sha256};
use utoipa::ToSchema;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_ir::v2::core::{Block, CoreProgram, Op};
use norn_ir::v2::goal::GoalIr;
use norn_ir::v2::view::ViewIrV2;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_ir::v2::view::ViewValue;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
use norn_olap_datafusion::snapshot_bus::{ArrowSnapshotBus, SnapshotTable};

use crate::authz::Authorizer;
use crate::host::DevHost;
use crate::object_routes::ObjectAccess;
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::{CellScope, ScopeQuery};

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
        .map(|(name, value)| {
            let norn_ir::RuntimeValue::String(value) = value else {
                return Err(D::Error::custom("expected a text key component"));
            };
            Ok((name, value))
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(crate) enum ViewRequest<'a> {
    Page(Option<&'a str>),
    Lookup(&'a NornViewLookup),
    Open(
        Option<u32>,
        Option<&'a NornViewLookup>,
        &'a std::cell::Cell<usize>,
    ),
}

#[derive(Default)]
pub struct ReadOf {
    actor: String,
    definitions: u64,
    markings: BTreeSet<String>,
    allowed: BTreeSet<String>,
    found: Option<String>,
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
    #[doc = " The selected columns left out of every row because their values are protected."]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub withheld: Vec<String>,
    #[doc = " The caller may open the view with every value (`POST /v1/views/reveal`)."]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub revealable: bool,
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
type DynamicMarkings = Option<ReadMarkings>;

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
fn build_object_descriptor(obj: &Value, carried: &CarriedMarkings) -> ViewObjectDescriptor {
    let with = |own: Option<&Value>, more: Vec<norn_ir::MarkingId>| {
        parse_markings_field(own).map(|own| {
            let all: BTreeSet<norn_ir::MarkingId> = own.into_iter().chain(more).collect();
            all.into_iter().collect()
        })
    };
    let markings = with(obj.get("markings"), carried.whole.iter().cloned().collect());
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
                    markings: with(
                        prop.get("markings"),
                        carried.property(name).cloned().collect(),
                    ),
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
const fn build_object_descriptor(_obj: &Value, _carried: &CarriedMarkings) -> ViewObjectDescriptor {
    ViewObjectDescriptor
}

#[derive(Default)]
struct DecisionSlot {
    actor: String,
    view: String,
    cache: norn_checker::decision::DecisionCache,
}

pub(crate) struct ViewIndex {
    policies: authority::Policies,
    decision: std::sync::Mutex<DecisionSlot>,
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    receipt: String,
    views: BTreeMap<String, ViewIrV2>,
    goals: BTreeMap<String, Option<GoalIr>>,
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
        let contracts = {
            let entities = envelopes
                .iter()
                .filter(|envelope| envelope.get("kind").and_then(Value::as_str) == Some("entity"))
                .filter_map(|envelope| envelope.get("payload"))
                .map(EntityMarkings::deserialize)
                .collect::<Result<Vec<_>, _>>()
                .map_err(Refusal::host)?;
            MarkingContracts::of_payloads(entities)
        };
        #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
        let objects: BTreeMap<String, ViewObjectDescriptor> = raw_objects
            .into_iter()
            .filter(|(name, _)| referenced.contains(name.as_str()))
            .map(|(name, obj)| {
                let carried = contracts.carried_by(&name);
                (name, build_object_descriptor(obj, &carried))
            })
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
            policies: authority::Policies::from_envelopes(&envelopes, &views),
            views,
            goals: declared_goals(&envelopes),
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

    pub(crate) fn goal(&self, goal_id: &str) -> Option<&GoalIr> {
        self.goals.get(goal_id)?.as_ref()
    }

    pub(crate) fn view_ids(&self) -> impl Iterator<Item = &str> {
        self.views.keys().map(String::as_str)
    }

    pub(crate) fn goal_ids(&self) -> impl Iterator<Item = &str> {
        self.goals
            .iter()
            .filter(|(_, goal)| goal.is_some())
            .map(|(id, _)| id.as_str())
    }

    pub(crate) fn offers_view(
        &self,
        view_id: &str,
        reads: &dyn Fn(&str) -> bool,
        scope: &CellScope,
        authorizer: &dyn Authorizer,
        actor: &str,
    ) -> bool {
        self.view(view_id).is_some_and(|(view, _)| {
            reads(view.from.0.as_str())
                && self.policies.select(view, scope, authorizer, actor).is_ok()
        })
    }

    pub(crate) fn offers_goal<E: SqlEngine>(
        &self,
        goal_id: &str,
        reads: &dyn Fn(&str) -> bool,
        (host, reader): (&DevHost<E>, &HostReader<'_, E>),
        actor: &str,
    ) -> bool {
        self.goal(goal_id).is_some_and(|goal| {
            !goal.objectives.is_empty()
                && goal
                    .constraints
                    .iter()
                    .all(|constraint| reads(constraint.on.0.as_str()))
                && goal.objectives.iter().all(|objective| {
                    self.view(&objective.view).is_some_and(|(view, _)| {
                        reads(view.from.0.as_str())
                            && closed_columns((host, reader), actor, self, view)
                                .and_then(|closed| {
                                    crate::goal_routes::admits_objectives(goal, view, &closed)
                                })
                                .is_ok()
                    })
                })
        })
    }

    fn declared_object_types(&self) -> &[String] {
        &self.declared_object_types
    }

    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    fn markings(&self) -> &[norn_ir::MarkingIr] {
        &self.markings
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        let view_bytes = self
            .views
            .len()
            .saturating_add(self.goals.len())
            .saturating_mul(512);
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
        |_, _, rows, _| Ok(rows),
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
        |_, _, rows, _| Ok(rows),
    )
}

#[derive(serde::Serialize)]
#[cfg(not(target_arch = "wasm32"))]
struct ShownTarget {
    values: Option<BTreeMap<String, norn_ir::RuntimeValue>>,
    withheld: Vec<String>,
    masked: BTreeMap<String, crate::privacy::NornMaskedProperty>,
}

#[cfg(not(target_arch = "wasm32"))]
fn shown_target<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    goal: &norn_ir::v2::decision::CapacityGoal,
    access: &dyn ObjectAccess,
) -> Result<BTreeMap<String, Option<ShownTarget>>, Refusal> {
    let Some(target) = &goal.target else {
        return Ok(BTreeMap::new());
    };
    let mut shown = BTreeMap::new();
    for (binding, object_type) in
        crate::actions::v2::native::binding_types(host, &target.action_id)?
    {
        let Some(id) = target.ids.get(&binding) else {
            continue;
        };
        let read =
            crate::object_routes::get_queried_object(host, scope, actor, &object_type, id, access);
        let record = match read {
            Ok(record) => {
                let record = record.as_inner().clone();
                Some(ShownTarget {
                    values: record.values,
                    withheld: record.withheld_properties,
                    masked: record.masked,
                })
            }
            Err(refusal) if matches!(refusal.status, 403 | 404) => None,
            Err(refusal) => return Err(refusal),
        };
        shown.insert(binding, record);
    }
    Ok(shown)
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
    if cfg!(target_arch = "wasm32") && goal.target.is_some() {
        return Err(Refusal::invalid(
            "actionable capacity planning requires a live native host snapshot",
        ));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let target = shown_target(host, caller, &goal, access)?;
    #[cfg(target_arch = "wasm32")]
    let target = BTreeMap::<String, ()>::new();
    let page = ViewRequest::Page(None);
    with_view(
        host,
        caller,
        view_id,
        page,
        access,
        |index, view, rows, _| {
            if rows.withheld.contains(&goal.period) || rows.withheld.contains(&goal.count) {
                return Err(plan_withheld());
            }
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
                &target,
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
        },
    )
    .map_err(for_a_plan)
}

pub(crate) fn plan_withheld() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "view.withheld",
        "the view has protected values",
        "This report has protected values, so a plan or goal can't use it.",
    )
}

pub(crate) fn for_a_plan(refusal: Refusal) -> Refusal {
    if matches!(
        refusal.code.as_str(),
        "view.withheld" | "view.reveal_required"
    ) {
        plan_withheld()
    } else {
        refusal
    }
}

pub(crate) struct AuthorizedView<'a> {
    selected: Option<authority::Selected>,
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
            })
            && initial.views.values().all(|view| {
                initial
                    .policies
                    .select(view, host.scope(), host.authorizer.as_ref(), actor_raw)
                    .is_ok()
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
    let selected = index
        .policies
        .select(view, host.scope(), host.authorizer.as_ref(), &actor)?;
    Ok(AuthorizedView {
        selected,
        epoch,
        actor,
        def_version,
        index_foreign,
        index,
    })
}

pub(crate) fn with_view<E: SqlEngine, T>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    view_id: &str,
    request: ViewRequest<'_>,
    access: &dyn ObjectAccess,
    project: impl FnOnce(&ViewIndex, &ViewIrV2, NornViewRows, ReadOf) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let AuthorizedView {
        selected,
        epoch: _epoch,
        actor,
        def_version,
        index_foreign,
        index,
    } = authorize_view(host, (scope, actor), view_id, access)?;
    let (view, object) = index.view(view_id).ok_or_else(|| not_found(view_id))?;
    let (limit, lookup, opening) = match request {
        ViewRequest::Page(limit) => (
            limit
                .map(str::parse::<u32>)
                .transpose()
                .map_err(|_bad| Refusal::invalid("limit must be a positive integer"))?,
            None,
            None,
        ),
        ViewRequest::Lookup(lookup) => (Some(1), Some(lookup), None),
        ViewRequest::Open(_, Some(lookup), read) => (Some(1), Some(lookup), Some(read)),
        ViewRequest::Open(limit, None, read) => (limit, None, Some(read)),
    };
    #[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
    {
        let _ = (
            actor,
            def_version,
            index_foreign,
            selected,
            view,
            object,
            limit,
            lookup,
            opening,
            project,
        );
        Err(views_unavailable())
    }
    #[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
    {
        let (clearance, declassify_rules) =
            view_grants(host, &actor, &index, view, selected.as_ref());
        let (rows, read) = read_view(&Reading {
            host,
            access,
            actor: &actor,
            selected: selected.as_ref(),
            clearance,
            declassify_rules,
            definitions: (def_version, index_foreign, &index),
            view,
            object,
            lookup,
            limit,
            opened: opening.is_some(),
            opening,
        })?;
        project(&index, view, rows, read)
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
const VIEW_ATTEMPTS: usize = 4;

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
type Read = (NornViewRows, ReadOf);

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
struct Reading<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    access: &'a dyn ObjectAccess,
    actor: &'a str,
    selected: Option<&'a authority::Selected>,
    clearance: Vec<&'a norn_ir::MarkingId>,
    declassify_rules: BTreeSet<String>,
    definitions: (u64, Option<u64>, &'a ViewIndex),
    view: &'a ViewIrV2,
    object: &'a ViewObjectDescriptor,
    lookup: Option<&'a NornViewLookup>,
    limit: Option<u32>,
    opened: bool,
    opening: Option<&'a std::cell::Cell<usize>>,
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn read_view<E: SqlEngine>(reading: &Reading<'_, E>) -> Result<Read, Refusal> {
    let key = reading.lookup.map(|request| &request.key);
    if let Some(key) = key {
        check_key_projection(reading.view, reading.object, key)?;
    }
    let grants = (
        reading.definitions.2.markings(),
        reading.clearance.as_slice(),
        &reading.declassify_rules,
    );
    let identity = {
        let cell = reading.host.cell()?;
        let reader = cell.owner().read();
        let source = reading.view.from.0.as_str();
        if !reader.model().has_type(source) {
            return Err(object_not_found());
        }
        reader.identity_properties(source).map_err(Refusal::host)?
    };
    let mut labels = pages::Labels::new(reading.view, reading.object, grants, reading.opened, key)
        .with_identity(reading.object, &identity);
    for _ in 0..VIEW_ATTEMPTS {
        if let Some(read) = run_datafusion_view(reading, &mut labels)? {
            return Ok(read);
        }
        if reading
            .opening
            .is_some_and(|read| read.get() >= opening::OPENING_RECORDS)
        {
            break;
        }
    }
    Err(crate::object_routes::snapshot_moved())
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn run_datafusion_view<E: SqlEngine>(
    reading: &Reading<'_, E>,
    labels: &mut pages::Labels,
) -> Result<Option<Read>, Refusal> {
    let &Reading {
        host,
        access,
        actor,
        selected,
        view,
        lookup,
        limit,
        ..
    } = reading;
    let ceiling = selected.map(|policy| &policy.reveal);
    let source = view.from.0.as_str();
    let catalog = Arc::new(norn_checker::ifc::v2::lattice::LabelCatalog::new(
        reading.definitions.2.markings(),
    ));
    let scope = host.scope().key();
    let snapshot = |view: &ViewIrV2, version, table| {
        execute(view, &scope, Arc::clone(&catalog), version, table)
    };
    let closed = labels.closed(view)?;
    let mut only_labels = reading.refuses(&closed);
    if only_labels && (lookup.is_some() || !labels.may_open(view)?) {
        return Err(reading.closed_refusal(labels)?);
    }
    let open = open_columns(view, &closed);
    let grouped = norn_olap_datafusion::v2_view::grouped(view);
    let (mut paged, mut budget, mut kept) = (None, pages::Budget::new(), 0_usize);
    let mut reduce = |rows: &[pages::SourceRow], examined, version| {
        budget.charge_records(examined)?;
        if let Some(read) = reading.opening {
            read.set(read.get().saturating_add(examined));
        }
        let fresh = rows.get(std::mem::take(&mut kept)..).unwrap_or_default();
        if labels.absorb(fresh) && !only_labels {
            only_labels = labels.closed(view)? != closed;
        }
        if only_labels {
            return Ok(true);
        }
        if paged.is_none() && budget.cacheable_scan(grouped, examined) {
            kept = rows.len();
            return Ok(false);
        }
        let state = match paged.take() {
            Some(state) => state,
            None => pages::PageScan::new(&open, labels, limit)?,
        };
        let table = labels.table(&open, rows, &mut budget)?;
        paged = Some(state.consume(&snapshot(&open, version, table)?)?);
        Ok(true)
    };
    let scan = scan_view_rows(host, access, actor, ceiling, source, lookup, &mut reduce)?;
    if !scan.exhausted {
        return Err(crate::object_routes::scan_bound_exceeded());
    }
    if lookup.is_some() {
        return reading.find(&scan, labels, closed, snapshot).map(Some);
    }
    let now = labels.closed(view)?;
    if reading.refuses(&now) {
        return Err(reading.closed_refusal(labels)?);
    }
    if now != closed {
        return Ok(None);
    }
    let rows = match paged {
        Some(state) => state.finish()?,
        None => reading.small(&open, labels, &scan, snapshot)?,
    };
    reading
        .answer(labels.clone(), now, rows, scan.version, None)
        .map(Some)
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn open_columns(view: &ViewIrV2, closed: &norn_olap_datafusion::v2_view::ClosedParts) -> ViewIrV2 {
    let mut open = view.clone();
    open.select
        .retain(|column| !closed.columns.contains(&column.name));
    open
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
impl<E: SqlEngine> Reading<'_, E> {
    fn refuses(&self, closed: &norn_olap_datafusion::v2_view::ClosedParts) -> bool {
        closed.rows || (self.opened && !closed.columns.is_empty())
    }

    fn closed_refusal(&self, labels: &pages::Labels) -> Result<Refusal, Refusal> {
        Ok(if !self.opened && labels.may_open(self.view)? {
            reveal_required(&self.view.view_id)
        } else {
            view_refusal(
                &self.view.view_id,
                norn_olap_datafusion::v2_view::ViewError::Withheld(
                    norn_ir::entity_v2::object::PropertyId(self.view.view_id.clone()),
                ),
            )
        })
    }

    fn answer(
        &self,
        labels: pages::Labels,
        closed: norn_olap_datafusion::v2_view::ClosedParts,
        rows: Vec<serde_json::Map<String, Value>>,
        snapshot_version: u64,
        found: Option<String>,
    ) -> Result<Read, Refusal> {
        let (field_markings, reveal_purposes) = column_metadata(self.view, self.object);
        let withheld: Vec<String> = closed.columns.into_iter().collect();
        let revealable = !withheld.is_empty() && labels.may_open(self.view)?;
        Ok((
            NornViewRows {
                view_id: self.view.view_id.clone(),
                limit: self.limit.unwrap_or(self.view.default_limit),
                rows,
                snapshot_version,
                field_markings,
                reveal_purposes,
                withheld,
                revealable,
            },
            ReadOf {
                actor: self.actor.to_owned(),
                definitions: self.definitions.0,
                allowed: self
                    .clearance
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect(),
                markings: labels.markings,
                found,
            },
        ))
    }

    fn find(
        &self,
        scan: &ViewScan,
        labels: &pages::Labels,
        closed: norn_olap_datafusion::v2_view::ClosedParts,
        snapshot: impl FnOnce(&ViewIrV2, u64, SnapshotTable) -> Result<ArrowSnapshotBus, Refusal>,
    ) -> Result<Read, Refusal> {
        let mut seen = labels.clone();
        seen.absorb(&scan.rows);
        let now = seen.closed(self.view)?;
        if !self.refuses(&now) {
            let open = open_columns(self.view, &now);
            let table = seen.table(&open, &scan.rows, &mut pages::Budget::new())?;
            let page = snapshot(&open, scan.version, table)?;
            let rows = seen.read(&open, &page, self.limit)?;
            if !rows.is_empty() {
                let found = scan.row_keys.first().map(|(id, _)| id.clone());
                return self.answer(seen, now, rows, scan.version, found);
            }
        }
        self.answer(labels.clone(), closed, Vec::new(), scan.version, None)
    }

    fn small(
        &self,
        open: &ViewIrV2,
        labels: &pages::Labels,
        scan: &ViewScan,
        snapshot: impl FnOnce(&ViewIrV2, u64, SnapshotTable) -> Result<ArrowSnapshotBus, Refusal>,
    ) -> Result<Vec<serde_json::Map<String, Value>>, Refusal> {
        let (version, index_foreign, index) = self.definitions;
        let key = scan
            .revision
            .filter(|&(_, foreign)| !self.opened && index_foreign == Some(foreign))
            .map(|revision| {
                view_result_cache_key(
                    open,
                    (version, index.receipt()),
                    revision,
                    self.limit,
                    (&self.clearance, &self.declassify_rules),
                    scan,
                )
            });
        if let Some(key) = key
            && let Some(cached) = self.host.cached_view_rows(&key)?
        {
            return Ok(cached.to_vec());
        }
        let table = labels.table(open, &scan.rows, &mut pages::Budget::new())?;
        let rows = labels.read(open, &snapshot(open, scan.version, table)?, self.limit)?;
        if let Some(key) = key {
            self.host.cache_view_rows(key, &rows)?;
        }
        Ok(rows)
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn reveal_required(view_id: &str) -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "view.reveal_required",
        "the view has protected values and must be opened",
        format!(
            "open {view_id} with POST /v1/views/reveal and a reason; every opening is recorded"
        ),
    )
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
        || norn_olap_datafusion::v2_view::grouped(view)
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
    ceiling: Option<&BTreeSet<String>>,
    object_type: &str,
    lookup: Option<&NornViewLookup>,
    reduce: &mut impl FnMut(&[pages::SourceRow], usize, u64) -> Result<bool, Refusal>,
) -> Result<ViewScan, Refusal> {
    let mut start = None;
    let mut revision: Option<Option<(u64, u64)>> = None;
    let mut rows = Vec::new();
    let mut row_keys = Vec::new();
    let mut cursor: Option<String> = None;
    let max = if lookup.is_some() { 1 } else { MAX_QUERY_SCAN };
    let mut visibility_cache = RowVisibilityCache::new(host, access, actor);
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
            if cursor.as_ref().is_some_and(|id| &last.id <= id) {
                return Err(crate::object_routes::scan_bound_exceeded());
            }
            cursor = Some(last.id.clone());
        }
        let examined = batch.len();
        let seen = grid_visibility_cached(&mut visibility_cache, batch);
        let checked = held_marked_disclosed(host, access, actor, ceiling, seen, &mut start)?;
        for observed in checked.rows {
            let ObservedRow::Projected(identity, values, markings) = observed else {
                continue;
            };
            row_keys.push((identity.id, values.version));
            rows.push((values.values, Some(markings)));
            if rows.len() > max {
                return Ok(ViewScan {
                    rows,
                    row_keys,
                    exhausted: false,
                    version: start.map_or(0, |(version, _)| version),
                    revision: revision.flatten(),
                });
            }
        }
        if lookup.is_none() && reduce(&rows, examined, start.map_or(0, |(version, _)| version))? {
            rows.clear();
            row_keys.clear();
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
fn view_grants<'a, E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    index: &'a ViewIndex,
    view: &ViewIrV2,
    selected: Option<&authority::Selected>,
) -> (Vec<&'a norn_ir::MarkingId>, BTreeSet<String>) {
    let markings = index.markings();
    let declared_markings: BTreeSet<&str> =
        markings.iter().map(|marking| marking.id.as_str()).collect();
    let clearance: Vec<&norn_ir::MarkingId> = markings
        .iter()
        .map(|marking| &marking.id)
        .filter(|id| {
            selected.is_none_or(|s| s.reveal.contains(id.as_str()))
                && host.reveals(actor, id.as_str())
        })
        .collect();
    let declassify_rules: BTreeSet<String> = collect_declassify_rules(view)
        .into_iter()
        .filter(|rule| {
            norn_checker::v2_ext::law_flow::canonical_declassify_rule(rule).is_some_and(
                |(marking, _purpose)| {
                    BTreeSet::contains(&declared_markings, marking)
                        && selected.is_none_or(|s| {
                            s.declassify.contains(marking) || s.declassify.contains(rule.as_str())
                        })
                        && (host.authorizer.declassify(actor, rule)
                            || host.authorizer.declassify(actor, marking))
                },
            )
        })
        .collect();
    (clearance, declassify_rules)
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn closed_columns<E: SqlEngine>(
    (host, reader): (&DevHost<E>, &HostReader<'_, E>),
    actor: &str,
    index: &ViewIndex,
    view: &ViewIrV2,
) -> Result<Vec<String>, Refusal> {
    let (_, object) = index
        .view(&view.view_id)
        .ok_or_else(|| not_found(&view.view_id))?;
    let selected = index
        .policies
        .select(view, host.scope(), host.authorizer.as_ref(), actor)?;
    let (clearance, declassify_rules) = view_grants(host, actor, index, view, selected.as_ref());
    let identity = reader
        .identity_properties(view.from.0.as_str())
        .map_err(Refusal::host)?;
    let grants = (index.markings(), clearance.as_slice(), &declassify_rules);
    let closed = pages::Labels::new(view, object, grants, false, None)
        .with_identity(object, &identity)
        .closed(view)?;
    if closed.rows {
        return Err(plan_withheld());
    }
    Ok(closed.columns.into_iter().collect())
}

#[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
fn closed_columns<E: SqlEngine>(
    _read: (&DevHost<E>, &HostReader<'_, E>),
    _actor: &str,
    _index: &ViewIndex,
    _view: &ViewIrV2,
) -> Result<Vec<String>, Refusal> {
    Err(views_unavailable())
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn execute(
    view: &ViewIrV2,
    scope: &str,
    catalog: Arc<norn_checker::ifc::v2::lattice::LabelCatalog>,
    version: u64,
    table: SnapshotTable,
) -> Result<ArrowSnapshotBus, Refusal> {
    let bus = norn_olap_datafusion::snapshot_bus::ArrowSnapshotBus::scoped(scope, 0)
        .with_catalog(catalog);
    bus.publish(version, &[table])
        .map_err(|error| view_refusal(&view.view_id, error.into()))?;
    Ok(bus)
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
    open: &ViewIrV2,
    (def_version, def_receipt): (u64, &str),
    (local, foreign): (u64, u64),
    limit: Option<u32>,
    (clearance, declassify_rules): (&[&norn_ir::MarkingId], &BTreeSet<String>),
    scan: &ViewScan,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    feed_bytes(&mut hasher, open.view_id.as_bytes());
    feed_len(&mut hasher, open.select.len());
    for column in &open.select {
        feed_bytes(&mut hasher, column.name.as_bytes());
    }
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
            Some(markings) => {
                hasher.update([1_u8]);
                feed_len(&mut hasher, markings.deciding().len());
                for id in markings.deciding() {
                    feed_bytes(&mut hasher, id.as_bytes());
                }
                feed_len(&mut hasher, markings.by_field().len());
                for (prop, ids) in markings.by_field() {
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

fn declared_goals(envelopes: &[Value]) -> BTreeMap<String, Option<GoalIr>> {
    let mut goals = BTreeMap::new();
    for raw in envelopes
        .iter()
        .filter(|envelope| envelope.get("kind").and_then(Value::as_str) == Some("policy"))
        .filter_map(|envelope| {
            envelope
                .get("payload")?
                .get("extensions")?
                .get(EXT)?
                .get("goals")?
                .as_array()
        })
        .flatten()
    {
        if let Ok(goal) = serde_json::from_value::<GoalIr>(raw.clone()) {
            goals
                .entry(goal.goal_id.clone())
                .and_modify(|declared| *declared = None)
                .or_insert(Some(goal));
        }
    }
    goals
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
fn view_refusal(view_id: &str, error: norn_olap_datafusion::v2_view::ViewError) -> Refusal {
    use norn_olap_datafusion::v2_view::ViewError;
    match error {
        ViewError::GroupLimit => pages::aggregate_bound_exceeded(),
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
