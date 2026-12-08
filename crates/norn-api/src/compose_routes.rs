//! Governed HTTP service for `POST /v1/questions:compose`: multi-view read-only
//! SQL post-processing with semantic `LogicalPlan` checking and canonical
//! `NornComposeReceipt` provenance.

use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::compose::{
    COMPOSE_LIMITS_EXCEEDED, ComposeAdditivity, ComposeColumnMeta, ComposeInputView, ComposeLimits,
    DEFAULT_MAX_INPUT_ROWS, DEFAULT_MAX_MEMORY_BYTES, DEFAULT_MAX_OUTPUT_ROWS,
};
use norn_cell::engine::SqlEngine;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;

/// HTTP path of the governed multi-view compose route.
pub const COMPOSE_PATH: &str = "/v1/questions:compose";

/// Refusal code when the build does not include the `DataFusion` compose engine.
pub const COMPOSE_ENGINE_UNAVAILABLE: &str = "compose.engine.unavailable";

/// Whether this build compiles the in-process `DataFusion` compose engine.
pub const COMPOSE_ENGINE_AVAILABLE: bool =
    cfg!(all(feature = "datafusion", not(target_arch = "wasm32")));

/// Hard upper bound on input views per HTTP compose request.
pub const MAX_HTTP_COMPOSE_VIEWS: usize = 32;

/// Additivity classification for a governed compose column (`METRIC-ADDITIVITY-1`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComposeColumnAdditivity {
    /// Safe to `SUM` across all dimensions (e.g., revenue flow, unit count).
    Additive,
    /// Additive across some dimensions but not across time (e.g., ending balance).
    SemiAdditive,
    /// Never safe to `SUM` (e.g., ratios, percentages, unit prices, keys).
    #[default]
    NonAdditive,
}

impl From<ComposeColumnAdditivity> for ComposeAdditivity {
    fn from(value: ComposeColumnAdditivity) -> Self {
        match value {
            ComposeColumnAdditivity::Additive => Self::Additive,
            ComposeColumnAdditivity::SemiAdditive => Self::SemiAdditive,
            ComposeColumnAdditivity::NonAdditive => Self::NonAdditive,
        }
    }
}

/// Semantic metadata attached to one column of a governed compose input view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposeColumnSpec {
    /// Column name exposed in the input view.
    pub name: String,
    /// Optional ISO-4217 currency code (e.g., `"EGP"`, `"USD"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Optional UCUM unit code (e.g., `"kg"`, `"h"`, `"1"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Additivity classification enforced on `SUM(...)` aggregates.
    #[serde(default)]
    pub additivity: ComposeColumnAdditivity,
    /// Whether this column participates in the view's unique grain key.
    #[serde(default, alias = "is_key")]
    pub is_key: bool,
}

/// One governed, read-policy-enforced input view pinned to a cell snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposeInputViewSpec {
    /// Table name registered inside the ephemeral compose SQL context.
    #[serde(alias = "view_name")]
    pub view_name: String,
    /// Exact cell snapshot sequence this view was read at.
    #[serde(alias = "snapshot_seq")]
    pub snapshot_seq: u64,
    /// Caller-supplied digest from the governed read receipt, carried as provenance.
    /// The cell checks the 64 lowercase hexadecimal characters.
    #[schema(pattern = "^[0-9a-f]{64}$")]
    #[serde(alias = "read_receipt_sha256")]
    pub read_receipt_sha256: String,
    /// Semantic column declarations for every column exposed by this view.
    #[serde(alias = "schema")]
    pub columns: Vec<ComposeColumnSpec>,
    /// Governed rows already filtered by `norn.read.slice` and markings.
    #[schema(schema_with = compose_rows_schema)]
    pub rows: Vec<BTreeMap<String, serde_json::Value>>,
}

/// Optional execution bounds for governed multi-view composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposeLimitsSpec {
    /// Maximum total input rows across all input views (capped at server limit).
    #[serde(
        default,
        alias = "max_input_rows",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_input_rows: Option<usize>,
    /// Maximum output rows materialized into the receipt (capped at server limit).
    #[serde(
        default,
        alias = "max_output_rows",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_output_rows: Option<usize>,
    /// Maximum memory pool bytes granted to the sandboxed engine (capped at server limit).
    #[serde(
        default,
        alias = "max_memory_bytes",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_memory_bytes: Option<usize>,
}

/// Request body for `POST /v1/questions:compose`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposeHttpRequest {
    /// Single read-only SQL `SELECT` / `WITH ... SELECT` query over `inputs`.
    pub sql: String,
    /// Governed input views pinned to one common `snapshotSeq`.
    pub inputs: Vec<ComposeInputViewSpec>,
    /// Optional execution bounds (never exceeding server hard caps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<ComposeLimitsSpec>,
}

/// Honest provenance receipt returned by `POST /v1/questions:compose`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornComposeReceipt {
    /// Common pinned cell snapshot sequence shared by all input views.
    pub snapshot_seq: u64,
    /// Deterministic map of `viewName -> readReceiptSha256` inputs.
    pub input_receipt_digests: BTreeMap<String, String>,
    /// Always `true`, marking the result as SQL-derived post-processing.
    pub derived_sql: bool,
    /// Lowercase hex SHA-256 commitment of the checked `LogicalPlan`.
    pub plan_sha256: String,
    /// Number of rows returned in `rows`.
    pub row_count: usize,
    /// Output column names in query projection order.
    pub columns: Vec<String>,
    /// Materialized output rows in query order.
    #[schema(schema_with = compose_rows_schema)]
    pub rows: Vec<BTreeMap<String, serde_json::Value>>,
}

fn compose_rows_schema() -> utoipa::openapi::schema::Array {
    utoipa::openapi::schema::ArrayBuilder::new()
        .items(crate::objects::free_form(
            "One governed row mapping column names to JSON scalar values.",
            false,
        ))
        .description(Some(
            "Materialized rows mapping column names to JSON values.",
        ))
        .build()
}

/// Authorize a scoped read caller before inspecting or executing a compose body.
pub fn authorize_compose<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<std::sync::RwLockReadGuard<'h, ()>, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    crate::routes::admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        Some(actor),
    )
}

/// Execute governed read-only multi-view SQL post-processing with semantic
/// `LogicalPlan` checking and canonical `NornComposeReceipt` provenance.
#[utoipa::path(
    post,
    path = "/v1/questions:compose",
    operation_id = "compose_questions",
    params(ScopeQuery),
    request_body = ComposeHttpRequest,
    responses(
        (status = 200, description = "Canonical compose provenance receipt and materialized rows.", body = NornComposeReceipt),
        (status = 400, description = "The request was refused as invalid (`request.invalid` or `compose.input.invalid`).", body = Refusal),
        (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal),
        (status = 413, description = "The request exceeded compose row or memory bounds (`compose.limits.exceeded`).", body = Refusal),
        (status = 422, description = "The query failed governed semantic or snapshot-consistency checks (`compose.snapshot.skew`, `compose.sql.not_read_only`, `compose.semantic.*`).", body = Refusal),
        (status = 500, description = "The request was refused: host failure.", body = Refusal),
        (status = 501, description = "The compose SQL engine is unavailable in this host build (`compose.engine.unavailable`).", body = Refusal)
    )
)]
pub fn compose_questions<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &ComposeHttpRequest,
) -> Result<NornComposeReceipt, Refusal> {
    let _epoch = authorize_compose(host, scope, actor)?;
    execute_compose_request(request)
}

fn execute_compose_request(request: &ComposeHttpRequest) -> Result<NornComposeReceipt, Refusal> {
    if request.inputs.len() > MAX_HTTP_COMPOSE_VIEWS {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            COMPOSE_LIMITS_EXCEEDED,
            "the compose request exceeds the maximum input view count",
            format!(
                "compose accepts at most {MAX_HTTP_COMPOSE_VIEWS} input views, received {}",
                request.inputs.len()
            ),
        )
        .with_category(RefusalCategory::Limit));
    }

    let limits = resolve_limits(request.limits)?;
    for view in &request.inputs {
        let digest = &view.read_receipt_sha256;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                norn_cell::compose::COMPOSE_INVALID_INPUT,
                "readReceiptSha256 must contain 64 lowercase hexadecimal characters",
                format!(
                    "input view `{}` has an invalid read receipt digest",
                    view.view_name
                ),
            )
            .with_category(RefusalCategory::Invalid));
        }
    }
    let views: Vec<ComposeInputView> = request.inputs.iter().map(lower_input_view).collect();
    run_compose_engine(&views, &request.sql, limits)
}

fn resolve_limits(spec: Option<ComposeLimitsSpec>) -> Result<ComposeLimits, Refusal> {
    let mut limits = ComposeLimits::default();
    let Some(s) = spec else {
        return Ok(limits);
    };
    if let Some(max_in) = s.max_input_rows {
        if max_in == 0 {
            return Err(zero_limit_refusal("maxInputRows"));
        }
        limits.max_input_rows = max_in.min(DEFAULT_MAX_INPUT_ROWS);
    }
    if let Some(max_out) = s.max_output_rows {
        if max_out == 0 {
            return Err(zero_limit_refusal("maxOutputRows"));
        }
        limits.max_output_rows = max_out.min(DEFAULT_MAX_OUTPUT_ROWS);
    }
    if let Some(max_mem) = s.max_memory_bytes {
        if max_mem == 0 {
            return Err(zero_limit_refusal("maxMemoryBytes"));
        }
        limits.max_memory_bytes = max_mem.min(DEFAULT_MAX_MEMORY_BYTES);
    }
    Ok(limits)
}

fn zero_limit_refusal(field: &str) -> Refusal {
    Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        COMPOSE_LIMITS_EXCEEDED,
        "compose limits must be strictly positive",
        format!("{field} must be >= 1"),
    )
    .with_category(RefusalCategory::Limit)
}

fn lower_input_view(view: &ComposeInputViewSpec) -> ComposeInputView {
    ComposeInputView {
        view_name: view.view_name.clone(),
        snapshot_seq: view.snapshot_seq,
        read_receipt_sha256: view.read_receipt_sha256.clone(),
        columns: view
            .columns
            .iter()
            .map(|col| ComposeColumnMeta {
                name: col.name.clone(),
                currency: col.currency.clone(),
                unit: col.unit.clone(),
                additivity: col.additivity.into(),
                is_key: col.is_key,
            })
            .collect(),
        rows: view.rows.clone(),
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn run_compose_engine(
    views: &[ComposeInputView],
    sql: &str,
    limits: ComposeLimits,
) -> Result<NornComposeReceipt, Refusal> {
    let receipt =
        norn_olap_datafusion::compose::compose_views(views, sql, limits).map_err(map_refusal)?;
    Ok(NornComposeReceipt {
        snapshot_seq: receipt.snapshot_seq,
        input_receipt_digests: receipt.input_receipt_digests,
        derived_sql: receipt.derived_sql,
        plan_sha256: receipt.plan_sha256,
        row_count: receipt.row_count,
        columns: receipt.columns,
        rows: receipt.rows,
    })
}

#[cfg(not(all(feature = "datafusion", not(target_arch = "wasm32"))))]
fn run_compose_engine(
    _views: &[ComposeInputView],
    _sql: &str,
    _limits: ComposeLimits,
) -> Result<NornComposeReceipt, Refusal> {
    Err(Refusal::new(
        StatusCode::NOT_IMPLEMENTED,
        COMPOSE_ENGINE_UNAVAILABLE,
        "the governed compose SQL engine is unavailable in this host build",
        "enable the `datafusion` feature on a native host build to execute `/v1/questions:compose`",
    )
    .with_category(RefusalCategory::Precondition))
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
fn map_refusal(refusal: norn_cell::compose::ComposeRefusal) -> Refusal {
    use norn_cell::compose::{COMPOSE_INTERNAL, COMPOSE_INVALID_INPUT, COMPOSE_SQL_NOT_READ_ONLY};
    let (status, category) = match refusal.code.as_str() {
        COMPOSE_LIMITS_EXCEEDED => (StatusCode::PAYLOAD_TOO_LARGE, RefusalCategory::Limit),
        COMPOSE_INVALID_INPUT => (StatusCode::BAD_REQUEST, RefusalCategory::Invalid),
        COMPOSE_INTERNAL => (StatusCode::INTERNAL_SERVER_ERROR, RefusalCategory::Internal),
        COMPOSE_SQL_NOT_READ_ONLY => (StatusCode::UNPROCESSABLE_ENTITY, RefusalCategory::Invalid),
        _ => (
            StatusCode::UNPROCESSABLE_ENTITY,
            RefusalCategory::Precondition,
        ),
    };
    Refusal::new(
        status,
        &refusal.code,
        refusal.message,
        format!("remediation: {}", refusal.remediation),
    )
    .with_category(category)
}
