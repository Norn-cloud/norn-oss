use norn_cell::engine::SqlEngine;
use serde_json::Value;

use crate::host::DevHost;
use crate::object_routes::ObjectAccess;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub(super) fn requested(body: &str) -> bool {
    serde_json::from_str::<Value>(body).is_ok_and(|body| body.get("kind").is_some())
}

#[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
pub(super) fn query<E: SqlEngine>(
    _host: &DevHost<E>,
    _caller: (&ScopeQuery, Option<&str>),
    _view_id: &str,
    _body: &str,
    _access: &dyn ObjectAccess,
) -> Result<Value, Refusal> {
    Err(super::views_unavailable())
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub(super) fn query<E: SqlEngine>(
    host: &DevHost<E>,
    caller: (&ScopeQuery, Option<&str>),
    view_id: &str,
    body: &str,
    access: &dyn ObjectAccess,
) -> Result<Value, Refusal> {
    let goal: norn_ir::v2::analysis::AnalysisGoal =
        serde_json::from_str(body).map_err(|_error| Refusal::invalid("invalid analysis goal"))?;
    let most = host
        .view_index()?
        .and_then(|index| index.view(view_id).map(|(view, _)| view.max_limit))
        .map(|limit| limit.to_string());
    super::with_view(
        host,
        caller,
        view_id,
        super::ViewRequest::Page(most.as_deref()),
        access,
        |index, view, rows| {
            let actor = caller.1.ok_or_else(crate::authz::read_denied)?;
            certify(
                goal,
                (index.receipt(), view),
                rows,
                (actor, &host.scope().key()),
            )
        },
    )
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn certify(
    goal: norn_ir::v2::analysis::AnalysisGoal,
    (definitions, view): (&str, &norn_ir::v2::view::ViewIrV2),
    rows: super::NornViewRows,
    (actor, scope): (&str, &str),
) -> Result<Value, Refusal> {
    use norn_ir::v2::analysis::{
        ANALYSIS_FORMAT, AccessLimits, AnalysisBlocker, AnalysisCertificate, Coverage, Lineage,
        Source,
    };

    let digest = |value: &[u8]| format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(value));
    let row_count = u32::try_from(rows.rows.len()).map_err(Refusal::host)?;
    let rows_digest =
        digest(&norn_ir::canonical::canonical_json_exact_of(&rows.rows).map_err(Refusal::host)?);
    let evaluated = if row_count >= rows.limit {
        Err(AnalysisBlocker::IncompleteRows)
    } else {
        norn_analysis::evaluate(&goal, view, &rows.rows)
    };
    let (result, blocker) = match evaluated {
        Ok(result) => (Some(result), None),
        Err(blocker) => (None, Some(blocker)),
    };
    let fields = norn_analysis::fields(&goal);
    let used = |labels: std::collections::BTreeMap<String, Vec<String>>| {
        labels
            .into_iter()
            .filter(|(field, _)| fields.contains(field))
            .collect()
    };
    let (field_markings, reveal_purposes) = (used(rows.field_markings), used(rows.reveal_purposes));
    let encoded_view =
        percent_encoding::utf8_percent_encode(&rows.view_id, percent_encoding::NON_ALPHANUMERIC);
    let lineage = Lineage {
        sources: vec![Source {
            rows_path: format!("{}{encoded_view}?limit={}", super::VIEW_PREFIX, rows.limit),
            view_id: rows.view_id,
            object_type: view.from.0.clone(),
            snapshot_version: rows.snapshot_version.to_string(),
            definitions: definitions.to_owned(),
            fields,
            row_count,
            rows_digest,
            records: None,
        }],
        method: norn_analysis::method(&goal),
        assumptions: goal,
        access: AccessLimits {
            actor: actor.to_owned(),
            scope: scope.to_owned(),
            coverage: Coverage::VisibleRows,
            field_markings,
            reveal_purposes,
        },
    };
    let binding = norn_ir::canonical::canonical_json_exact_of(&(
        ANALYSIS_FORMAT,
        &lineage,
        &result,
        &blocker,
    ))
    .map_err(Refusal::host)?;
    serde_json::to_value(AnalysisCertificate {
        format: ANALYSIS_FORMAT.to_owned(),
        certificate_id: digest(&binding),
        lineage,
        blocker,
        result,
    })
    .map_err(Refusal::host)
}
