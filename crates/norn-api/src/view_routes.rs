//! `GET /v1/views/{viewId}`: one `Norn.view` of the active definitions,
//! executed live over the rows of its object type the caller may read.
//!
//! The caller needs Population on the view's object type; every row it may
//! not read is dropped before the view sees it, and every column is labelled
//! with its declared markings, so a view reading a column the caller's
//! reveal clearance does not cover is refused (`view.withheld`) instead of
//! answering over fewer columns. Execution is the governed Arrow snapshot
//! bus ([`norn_olap_datafusion::v2_view`]); a host built without it refuses
//! `view.unavailable`.

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use serde::Serialize;
use serde_json::Value;

use crate::host::DevHost;
use crate::object_routes::ObjectAccess;
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;

/// The route prefix; the rest of the path is the percent-encoded view id.
pub const VIEW_PREFIX: &str = "/v1/views/";

/// The extension slot v2 envelopes carry their declarations in.
const EXT: &str = "norn.v2/1.0.0";

/// The rows one view answered.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NornViewRows {
    pub view_id: String,
    /// The limit applied: the caller's, or the view's default.
    pub limit: u32,
    pub rows: Vec<serde_json::Map<String, Value>>,
}

/// Execute view `view_id` for `actor` with at most `limit` rows.
///
/// # Errors
///
/// `request.invalid` for a limit that is not a number, the opaque read
/// denial without a verified caller or Population on the view's type,
/// `view.not_found` for a view the active definitions do not declare,
/// `view.limit` for a limit outside `1..=maxLimit`, `view.withheld` for a
/// column the caller's clearance does not reveal, and `view.refused` for a
/// program that traps or a value outside its column's type.
pub fn query_view<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    view_id: &str,
    limit: Option<&str>,
    access: &dyn ObjectAccess,
) -> Result<NornViewRows, Refusal> {
    let limit = limit
        .map(str::parse::<u32>)
        .transpose()
        .map_err(|_bad| Refusal::invalid("limit must be a positive integer"))?;
    let actor = actor.ok_or_else(crate::authz::read_denied)?;
    let set = host
        .active_definitions()?
        .ok_or_else(|| not_found(view_id))?;
    let envelopes: Vec<Value> = serde_json::from_str(&set.canonical_set).map_err(Refusal::host)?;
    let (view, object) = declared(&envelopes, view_id).ok_or_else(|| not_found(view_id))?;
    let markings: Vec<norn_ir::MarkingIr> = envelopes
        .iter()
        .filter_map(|envelope| envelope.pointer("/payload/markings"))
        .filter_map(|catalog| {
            serde_json::from_value::<Vec<norn_ir::MarkingIr>>(catalog.clone()).ok()
        })
        .flatten()
        .collect();
    let object_type = view.from.0.clone();
    let (_epoch, actor) =
        crate::object_routes::collection(host, scope, Some(actor), &object_type, access)?;
    let clearance: Vec<&norn_ir::MarkingId> = markings
        .iter()
        .map(|marking| &marking.id)
        .filter(|id| host.reveals(&actor, id.as_str()))
        .collect();
    let scan = crate::object_routes::scan_listed(
        host,
        access,
        &actor,
        &object_type,
        (None, usize::MAX, crate::object_routes::MAX_QUERY_SCAN),
    )?;
    if !scan.exhausted {
        return Err(crate::object_routes::scan_bound_exceeded());
    }
    let rows: Vec<norn_ir::RuntimeObject> = scan
        .listed
        .iter()
        .filter_map(|listed| listed.comparable_values().cloned())
        .collect();
    let effective = limit.unwrap_or(view.default_limit);
    let rows = execute(&view, &object, (&markings, &clearance), &rows, limit)?;
    Ok(NornViewRows {
        view_id: view.view_id,
        limit: effective,
        rows,
    })
}

/// The view `view_id` and the v2 object declaration of the type it reads.
fn declared(envelopes: &[Value], view_id: &str) -> Option<(norn_ir::v2::view::ViewIrV2, Value)> {
    envelopes.iter().find_map(|envelope| {
        let ext = envelope.get("payload")?.get("extensions")?.get(EXT)?;
        let view = ext
            .get("views")?
            .as_array()?
            .iter()
            .find(|view| view.get("viewId").and_then(Value::as_str) == Some(view_id))?;
        Some((
            serde_json::from_value(view.clone()).ok()?,
            ext.get("object")?.clone(),
        ))
    })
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
fn execute(
    view: &norn_ir::v2::view::ViewIrV2,
    object: &Value,
    (markings, clearance): (&[norn_ir::MarkingIr], &[&norn_ir::MarkingId]),
    rows: &[norn_ir::RuntimeObject],
    limit: Option<u32>,
) -> Result<Vec<serde_json::Map<String, Value>>, Refusal> {
    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_olap_datafusion::snapshot_bus::ArrowSnapshotBus;
    use norn_olap_datafusion::v2_view::{ViewError, view_table};

    let catalog = LabelCatalog::new(markings);
    let every = catalog
        .label(markings.iter().map(|marking| &marking.id))
        .unwrap_or_default();
    let marked = |value: Option<&Value>| -> norn_ir::v2::label::LabelSet {
        value
            .cloned()
            .map(serde_json::from_value::<Vec<norn_ir::MarkingId>>)
            .transpose()
            .ok()
            .and_then(|ids| catalog.label(ids.iter().flatten()).ok())
            .unwrap_or_else(|| every.clone())
    };
    let row = marked(object.get("markings"));
    let columns: Vec<_> = object
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, property)| {
            let ty = serde_json::from_value(property.get("type")?.clone()).ok()?;
            let label = catalog.join(&row, &marked(property.get("markings")));
            Some((name.clone(), ty, label))
        })
        .collect();
    let clearance = catalog.label(clearance.iter().copied()).unwrap_or_default();
    let refused = |error: ViewError| match error {
        ViewError::Limit { asked, max } => Refusal::new(
            StatusCode::BAD_REQUEST,
            "view.limit",
            "the limit is out of range",
            format!("ask for between 1 and {max} rows, not {asked}"),
        ),
        ViewError::Withheld(property) => Refusal::new(
            StatusCode::FORBIDDEN,
            "view.withheld",
            "the view reads a column the caller may not see",
            format!(
                "{} reads {}, whose markings the caller's clearance does not reveal",
                view.view_id,
                property.as_str()
            ),
        ),
        other => Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "view.refused",
            "the view could not be evaluated",
            other.to_string(),
        )
        .with_category(RefusalCategory::Precondition),
    };
    let table = view_table(&view.from.0, &columns, rows).map_err(refused)?;
    let bus = ArrowSnapshotBus::new(0);
    bus.publish(1, &[table])
        .map_err(|error| refused(error.into()))?;
    bus.query_view(view, &clearance, limit)
        .and_then(|answered| answered.json_rows())
        .map_err(refused)
}

#[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
fn execute(
    _view: &norn_ir::v2::view::ViewIrV2,
    _object: &Value,
    _clearance: (&[norn_ir::MarkingIr], &[&norn_ir::MarkingId]),
    _rows: &[norn_ir::RuntimeObject],
    _limit: Option<u32>,
) -> Result<Vec<serde_json::Map<String, Value>>, Refusal> {
    Err(Refusal::new(
        StatusCode::NOT_IMPLEMENTED,
        "view.unavailable",
        "this host build executes no views",
        "enable the `datafusion` feature on a native host build to execute `/v1/views/{viewId}`",
    )
    .with_category(RefusalCategory::Precondition))
}
