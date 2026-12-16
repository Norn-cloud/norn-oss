#![doc = " Workspace-scoped built-in Apache `DataFusion` telemetry SQL views."]
#![doc = ""]
#![doc = " All built-in views query the tenant- and environment-filtered `telemetry_events`"]
#![doc = " view constructed with typed `DataFusion` predicates (`org_id = $org AND env_id = $env`),"]
#![doc = " guaranteeing strict cross-tenant isolation without interpolating scope identifiers into SQL."]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::datasource::MemTable;
use datafusion::prelude::{DataFrame, ParquetReadOptions, SessionConfig, SessionContext, col, lit};
use serde::{Deserialize, Serialize};

use crate::arrow_conv::TypedArray;

use super::{MAX_TELEMETRY_LABEL_BYTES, TelemetryError, telemetry_schema};

#[doc = " Registered base relation filtered strictly to a single `(org_id, env_id)` workspace."]
pub const TELEMETRY_EVENTS_TABLE: &str = "telemetry_events";
#[doc = " Built-in view computing daily (DAU) and weekly (WAU) active sessions (exact + `approx_distinct`)."]
pub const TELEMETRY_DAU_WAU_VIEW: &str = "telemetry_dau_wau";
#[doc = " Built-in view computing p50/p95/p99 latency quantiles (exact `PERCENTILE_CONT` + `approx_percentile_cont`)."]
pub const TELEMETRY_LATENCY_QUANTILES_VIEW: &str = "telemetry_latency_quantiles";
#[doc = " Built-in view computing per-view funnel conversion and drop-off rates."]
pub const TELEMETRY_FUNNEL_VIEW: &str = "telemetry_view_funnel";
#[doc = " Built-in view surfacing dead views (opened with zero downstream action attempts)."]
pub const TELEMETRY_DEAD_VIEWS_VIEW: &str = "telemetry_dead_views";

const DAU_WAU_VIEW_SQL: &str = r"
WITH bucketed AS (
    SELECT
        session_id,
        CAST(timestamp_ms / 86400000 AS BIGINT) AS day_bucket,
        CAST(timestamp_ms / 604800000 AS BIGINT) AS week_bucket
    FROM telemetry_events
)
SELECT
    'day' AS window_kind,
    day_bucket AS window_bucket,
    CAST(COUNT(DISTINCT session_id) AS BIGINT) AS exact_active_sessions,
    CAST(approx_distinct(session_id) AS BIGINT) AS approx_active_sessions,
    CAST(COUNT(*) AS BIGINT) AS event_count
FROM bucketed
GROUP BY day_bucket
UNION ALL
SELECT
    'week' AS window_kind,
    week_bucket AS window_bucket,
    CAST(COUNT(DISTINCT session_id) AS BIGINT) AS exact_active_sessions,
    CAST(approx_distinct(session_id) AS BIGINT) AS approx_active_sessions,
    CAST(COUNT(*) AS BIGINT) AS event_count
FROM bucketed
GROUP BY week_bucket
";

const LATENCY_QUANTILES_VIEW_SQL: &str = r"
SELECT
    event_kind,
    CAST(COUNT(latency_ms) AS BIGINT) AS sample_count,
    CAST(PERCENTILE_CONT(0.50) WITHIN GROUP (ORDER BY CAST(latency_ms AS DOUBLE)) AS DOUBLE) AS p50_ms,
    CAST(PERCENTILE_CONT(0.95) WITHIN GROUP (ORDER BY CAST(latency_ms AS DOUBLE)) AS DOUBLE) AS p95_ms,
    CAST(PERCENTILE_CONT(0.99) WITHIN GROUP (ORDER BY CAST(latency_ms AS DOUBLE)) AS DOUBLE) AS p99_ms,
    CAST(approx_percentile_cont(0.50) WITHIN GROUP (ORDER BY CAST(latency_ms AS DOUBLE)) AS DOUBLE) AS approx_p50_ms,
    CAST(approx_percentile_cont(0.95) WITHIN GROUP (ORDER BY CAST(latency_ms AS DOUBLE)) AS DOUBLE) AS approx_p95_ms,
    CAST(approx_percentile_cont(0.99) WITHIN GROUP (ORDER BY CAST(latency_ms AS DOUBLE)) AS DOUBLE) AS approx_p99_ms
FROM telemetry_events
WHERE latency_ms IS NOT NULL
GROUP BY event_kind
";

const FUNNEL_VIEW_SQL: &str = r"
WITH first_open AS (
    SELECT
        view_id,
        session_id,
        MIN(timestamp_ms) AS first_open_ms,
        COUNT(*) AS open_events
    FROM telemetry_events
    WHERE view_id IS NOT NULL AND event_kind = 'view_open'
    GROUP BY view_id, session_id
),
downstream_actions AS (
    SELECT
        o.view_id,
        o.session_id,
        COUNT(*) AS action_events
    FROM first_open o
    INNER JOIN telemetry_events e
        ON e.view_id = o.view_id
        AND e.session_id = o.session_id
        AND e.event_kind = 'action_attempt'
        AND e.timestamp_ms >= o.first_open_ms
    GROUP BY o.view_id, o.session_id
),
per_view AS (
    SELECT
        o.view_id,
        CAST(COUNT(DISTINCT o.session_id) AS BIGINT) AS opened_sessions,
        CAST(SUM(o.open_events) AS BIGINT) AS open_events,
        CAST(COUNT(DISTINCT a.session_id) AS BIGINT) AS converted_sessions,
        CAST(COALESCE(SUM(a.action_events), 0) AS BIGINT) AS action_events
    FROM first_open o
    LEFT JOIN downstream_actions a
        ON o.view_id = a.view_id AND o.session_id = a.session_id
    GROUP BY o.view_id
)
SELECT
    view_id,
    opened_sessions,
    open_events,
    converted_sessions,
    action_events,
    CASE
        WHEN opened_sessions > 0
        THEN CAST(converted_sessions AS DOUBLE) / CAST(opened_sessions AS DOUBLE)
        ELSE 0.0
    END AS conversion_rate,
    CASE
        WHEN opened_sessions > 0
        THEN 1.0 - (CAST(converted_sessions AS DOUBLE) / CAST(opened_sessions AS DOUBLE))
        ELSE 0.0
    END AS drop_off_rate,
    (opened_sessions > 0 AND converted_sessions = 0) AS is_dead_view
FROM per_view
";

const DEAD_VIEWS_SQL: &str = r"
SELECT
    view_id,
    opened_sessions,
    open_events,
    converted_sessions,
    action_events,
    conversion_rate,
    drop_off_rate
FROM telemetry_view_funnel
WHERE is_dead_view = true
";

#[doc = " Tenant and environment boundary enforced on every registered telemetry view."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TelemetryWorkspaceScope {
    #[doc = " Owning organization identifier."]
    pub org_id: String,
    #[doc = " Owning environment identifier."]
    pub env_id: String,
}

impl TelemetryWorkspaceScope {
    #[doc = " Construct and validate a workspace scope (`org_id` and `env_id` must be non-empty,"]
    #[doc = " bounded to [`MAX_TELEMETRY_LABEL_BYTES`], and contain only safe ASCII identifier"]
    #[doc = " characters `[A-Za-z0-9._:/-]`)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::InvalidScope`] when either identifier is empty, exceeds"]
    #[doc = " [`MAX_TELEMETRY_LABEL_BYTES`], or contains disallowed characters."]
    pub fn new(org_id: &str, env_id: &str) -> Result<Self, TelemetryError> {
        validate_scope_id("org_id", org_id)?;
        validate_scope_id("env_id", env_id)?;
        Ok(Self {
            org_id: org_id.to_owned(),
            env_id: env_id.to_owned(),
        })
    }

    #[doc = " Validate that `org_id` and `env_id` satisfy workspace scope bounds and allowed ASCII"]
    #[doc = " identifier characters."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError::InvalidScope`] when either identifier is invalid."]
    pub fn validate(&self) -> Result<(), TelemetryError> {
        validate_scope_id("org_id", &self.org_id)?;
        validate_scope_id("env_id", &self.env_id)?;
        Ok(())
    }
}

fn validate_scope_id(field: &str, value: &str) -> Result<(), TelemetryError> {
    if value.is_empty() {
        return Err(TelemetryError::InvalidScope(format!(
            "{field} must be non-empty"
        )));
    }
    if value.len() > MAX_TELEMETRY_LABEL_BYTES {
        return Err(TelemetryError::InvalidScope(format!(
            "{field} exceeds {MAX_TELEMETRY_LABEL_BYTES} bytes"
        )));
    }
    if !value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | ':' | '/'))
    {
        return Err(TelemetryError::InvalidScope(format!(
            "{field} contains disallowed characters"
        )));
    }
    Ok(())
}

#[doc = " One row from [`TELEMETRY_DAU_WAU_VIEW`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DauWauRow {
    #[doc = " `\"day\"` (DAU) or `\"week\"` (WAU)."]
    pub window_kind: String,
    #[doc = " UTC day (`timestamp_ms / 86_400_000`) or 7-day week (`timestamp_ms / 604_800_000`) bucket."]
    pub window_bucket: i64,
    #[doc = " Exact distinct active sessions (`COUNT(DISTINCT session_id)`)."]
    pub exact_active_sessions: i64,
    #[doc = " `HyperLogLog` approximate distinct sessions (`approx_distinct(session_id)`)."]
    pub approx_active_sessions: i64,
    #[doc = " Total telemetry events observed in this bucket."]
    pub event_count: i64,
}

#[doc = " One row from [`TELEMETRY_LATENCY_QUANTILES_VIEW`]."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatencyQuantileRow {
    #[doc = " Canonical event kind (e.g. `approval_resolved`, `kernel_refusal`, `action_attempt`)."]
    pub event_kind: String,
    #[doc = " Number of latency samples observed for `event_kind`."]
    pub sample_count: i64,
    #[doc = " Exact continuous 50th percentile latency in milliseconds (`PERCENTILE_CONT(0.50)`)."]
    pub p50_ms: f64,
    #[doc = " Exact continuous 95th percentile latency in milliseconds (`PERCENTILE_CONT(0.95)`)."]
    pub p95_ms: f64,
    #[doc = " Exact continuous 99th percentile latency in milliseconds (`PERCENTILE_CONT(0.99)`)."]
    pub p99_ms: f64,
    #[doc = " Approximate T-Digest 50th percentile latency (`approx_percentile_cont(0.50)`)."]
    pub approx_p50_ms: f64,
    #[doc = " Approximate T-Digest 95th percentile latency (`approx_percentile_cont(0.95)`)."]
    pub approx_p95_ms: f64,
    #[doc = " Approximate T-Digest 99th percentile latency (`approx_percentile_cont(0.99)`)."]
    pub approx_p99_ms: f64,
}

#[doc = " One row from [`TELEMETRY_FUNNEL_VIEW`]."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewFunnelRow {
    #[doc = " Structural view identifier."]
    pub view_id: String,
    #[doc = " Distinct sessions that opened this view."]
    pub opened_sessions: i64,
    #[doc = " Total `view_open` events recorded for this view."]
    pub open_events: i64,
    #[doc = " Distinct sessions that opened this view and later triggered an `action_attempt` on it."]
    pub converted_sessions: i64,
    #[doc = " Total downstream `action_attempt` events on this view."]
    pub action_events: i64,
    #[doc = " `converted_sessions / opened_sessions` in `[0.0, 1.0]`."]
    pub conversion_rate: f64,
    #[doc = " `1.0 - conversion_rate` in `[0.0, 1.0]`."]
    pub drop_off_rate: f64,
    #[doc = " `true` when `opened_sessions > 0` and `converted_sessions == 0`."]
    pub is_dead_view: bool,
}

#[doc = " One row from [`TELEMETRY_DEAD_VIEWS_VIEW`]."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeadViewRow {
    #[doc = " Structural view identifier opened with zero downstream action attempts."]
    pub view_id: String,
    #[doc = " Distinct sessions that opened this view."]
    pub opened_sessions: i64,
    #[doc = " Total `view_open` events recorded for this view."]
    pub open_events: i64,
    #[doc = " Always `0` for dead views."]
    pub converted_sessions: i64,
    #[doc = " Always `0` for dead views."]
    pub action_events: i64,
    #[doc = " Always `0.0` for dead views."]
    pub conversion_rate: f64,
    #[doc = " Always `1.0` for dead views."]
    pub drop_off_rate: f64,
}

#[doc = " Self-contained workspace-scoped `DataFusion` telemetry query session."]
#[doc = ""]
#[doc = " Wraps a `SessionContext` with `information_schema` disabled and all built-in telemetry views"]
#[doc = " registered strictly for one `(org_id, env_id)` workspace so host crates can query telemetry"]
#[doc = " without depending on `datafusion` directly."]
pub struct TelemetryQuerySession {
    ctx: SessionContext,
    scope: TelemetryWorkspaceScope,
}

impl std::fmt::Debug for TelemetryQuerySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryQuerySession")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl TelemetryQuerySession {
    #[doc = " Open a workspace-scoped telemetry session over all `.parquet` files in `parquet_dir`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if reading `Parquet` files or registering built-in views fails."]
    pub async fn open_parquet_dir(
        parquet_dir: &Path,
        scope: TelemetryWorkspaceScope,
    ) -> Result<Self, TelemetryError> {
        let mut config = SessionConfig::new()
            .with_target_partitions(1)
            .with_information_schema(false);
        config.options_mut().execution.parquet.pushdown_filters = true;
        config.options_mut().execution.parquet.reorder_filters = true;
        config.options_mut().execution.parquet.enable_page_index = true;
        config.options_mut().execution.parquet.bloom_filter_on_read = true;
        let ctx = crate::shared_runtime::build_context(
            crate::shared_runtime::global_runtime_env(),
            config,
        );
        register_workspace_telemetry_views(&ctx, parquet_dir, &scope).await?;
        Ok(Self { ctx, scope })
    }

    #[doc = " Borrow the underlying `DataFusion` `SessionContext`."]
    #[must_use]
    pub const fn context(&self) -> &SessionContext {
        &self.ctx
    }

    #[doc = " Workspace scope enforced by every view in this session."]
    #[must_use]
    pub const fn scope(&self) -> &TelemetryWorkspaceScope {
        &self.scope
    }

    #[doc = " Query daily and weekly active sessions (`DAU` / `WAU`)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if query execution fails."]
    pub async fn dau_wau(&self) -> Result<Vec<DauWauRow>, TelemetryError> {
        query_dau_wau(&self.ctx).await
    }

    #[doc = " Query p50/p95/p99 latency quantiles for all event kinds with latencies."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if query execution fails."]
    pub async fn latency_quantiles(&self) -> Result<Vec<LatencyQuantileRow>, TelemetryError> {
        query_latency_quantiles(&self.ctx).await
    }

    #[doc = " Query p50/p95/p99 latency quantiles specifically for approvals and kernel refusals."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if query execution fails."]
    pub async fn approval_refusal_latencies(
        &self,
    ) -> Result<Vec<LatencyQuantileRow>, TelemetryError> {
        query_approval_refusal_latencies(&self.ctx).await
    }

    #[doc = " Query per-view funnel conversion and drop-off metrics."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if query execution fails."]
    pub async fn view_funnel(&self) -> Result<Vec<ViewFunnelRow>, TelemetryError> {
        query_view_funnel(&self.ctx).await
    }

    #[doc = " Query dead views (views opened with zero downstream action attempts)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`TelemetryError`] if query execution fails."]
    pub async fn dead_views(&self) -> Result<Vec<DeadViewRow>, TelemetryError> {
        query_dead_views(&self.ctx).await
    }
}

#[doc = " Register the workspace-scoped `telemetry_events` relation and all built-in telemetry SQL views"]
#[doc = " over every `.parquet` micro-batch file found in `parquet_dir`."]
#[doc = ""]
#[doc = " When `parquet_dir` does not exist yet or contains no `.parquet` files, an empty relation with"]
#[doc = " the canonical schema is registered so built-in view queries succeed cleanly with zero rows."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`TelemetryError`] if reading `Parquet` metadata or planning built-in views fails."]
pub async fn register_workspace_telemetry_views(
    ctx: &SessionContext,
    parquet_dir: &Path,
    scope: &TelemetryWorkspaceScope,
) -> Result<(), TelemetryError> {
    scope.validate()?;
    let files = collect_parquet_files(parquet_dir)?;
    let schema = telemetry_schema();
    let base_frame = if files.is_empty() {
        let empty = MemTable::try_new(schema, vec![Vec::new()])
            .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;
        ctx.read_table(Arc::new(empty))
            .map_err(|err| TelemetryError::DataFusion(err.to_string()))?
    } else {
        let paths: Vec<String> = files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        ctx.read_parquet(paths, ParquetReadOptions::default().schema(schema.as_ref()))
            .await
            .map_err(|err| TelemetryError::DataFusion(err.to_string()))?
    };

    register_scoped_frame_and_views(ctx, base_frame, scope).await
}

#[doc = " Register the workspace-scoped `telemetry_events` relation and all built-in telemetry SQL views"]
#[doc = " over in-memory Arrow `RecordBatch` slices."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`TelemetryError`] if registering the in-memory table or planning views fails."]
pub async fn register_workspace_telemetry_views_from_batches(
    ctx: &SessionContext,
    batches: Vec<RecordBatch>,
    scope: &TelemetryWorkspaceScope,
) -> Result<(), TelemetryError> {
    let schema = telemetry_schema();
    let table = MemTable::try_new(schema, vec![batches])
        .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;
    let base_frame = ctx
        .read_table(Arc::new(table))
        .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;

    register_scoped_frame_and_views(ctx, base_frame, scope).await
}

async fn register_scoped_frame_and_views(
    ctx: &SessionContext,
    base_frame: DataFrame,
    scope: &TelemetryWorkspaceScope,
) -> Result<(), TelemetryError> {
    scope.validate()?;
    let scoped = base_frame
        .filter(
            col("org_id")
                .eq(lit(scope.org_id.as_str()))
                .and(col("env_id").eq(lit(scope.env_id.as_str()))),
        )
        .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;

    let _replaced = ctx
        .register_table(TELEMETRY_EVENTS_TABLE, scoped.into_view())
        .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;

    for (name, sql) in [
        (TELEMETRY_DAU_WAU_VIEW, DAU_WAU_VIEW_SQL),
        (TELEMETRY_LATENCY_QUANTILES_VIEW, LATENCY_QUANTILES_VIEW_SQL),
        (TELEMETRY_FUNNEL_VIEW, FUNNEL_VIEW_SQL),
        (TELEMETRY_DEAD_VIEWS_VIEW, DEAD_VIEWS_SQL),
    ] {
        let view_df = ctx
            .sql(sql)
            .await
            .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;
        let _prev = ctx
            .register_table(name, view_df.into_view())
            .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;
    }

    Ok(())
}

#[doc = " Query [`TELEMETRY_DAU_WAU_VIEW`] ordered deterministically by `(window_kind, window_bucket)`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`TelemetryError`] if the view is not registered or query execution fails."]
pub async fn query_dau_wau(ctx: &SessionContext) -> Result<Vec<DauWauRow>, TelemetryError> {
    let batches = collect_sql(
        ctx,
        "SELECT window_kind, window_bucket, exact_active_sessions, approx_active_sessions, event_count \
         FROM telemetry_dau_wau \
         ORDER BY window_kind ASC, window_bucket ASC",
    )
    .await?;

    let mut rows = Vec::new();
    for batch in &batches {
        let col_kind = typed_col(batch, "window_kind")?;
        let col_bucket = typed_col(batch, "window_bucket")?;
        let col_exact = typed_col(batch, "exact_active_sessions")?;
        let col_approx = typed_col(batch, "approx_active_sessions")?;
        let col_events = typed_col(batch, "event_count")?;
        for row in 0..batch.num_rows() {
            rows.push(DauWauRow {
                window_kind: req_text_col(col_kind, "window_kind", row)?,
                window_bucket: req_i64_col(col_bucket, "window_bucket", row)?,
                exact_active_sessions: req_i64_col(col_exact, "exact_active_sessions", row)?,
                approx_active_sessions: req_i64_col(col_approx, "approx_active_sessions", row)?,
                event_count: req_i64_col(col_events, "event_count", row)?,
            });
        }
    }
    Ok(rows)
}

#[doc = " Query [`TELEMETRY_LATENCY_QUANTILES_VIEW`] for all event kinds with recorded latencies."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`TelemetryError`] if the view is not registered or query execution fails."]
pub async fn query_latency_quantiles(
    ctx: &SessionContext,
) -> Result<Vec<LatencyQuantileRow>, TelemetryError> {
    query_latency_sql(
        ctx,
        "SELECT event_kind, sample_count, p50_ms, p95_ms, p99_ms, approx_p50_ms, approx_p95_ms, approx_p99_ms \
         FROM telemetry_latency_quantiles \
         ORDER BY event_kind ASC",
    )
    .await
}

#[doc = " Query [`TELEMETRY_LATENCY_QUANTILES_VIEW`] filtered strictly to approval resolution and"]
#[doc = " kernel refusal events (`approval_resolved`, `kernel_refusal`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`TelemetryError`] if the view is not registered or query execution fails."]
pub async fn query_approval_refusal_latencies(
    ctx: &SessionContext,
) -> Result<Vec<LatencyQuantileRow>, TelemetryError> {
    query_latency_sql(
        ctx,
        "SELECT event_kind, sample_count, p50_ms, p95_ms, p99_ms, approx_p50_ms, approx_p95_ms, approx_p99_ms \
         FROM telemetry_latency_quantiles \
         WHERE event_kind IN ('approval_resolved', 'kernel_refusal') \
         ORDER BY event_kind ASC",
    )
    .await
}

async fn query_latency_sql(
    ctx: &SessionContext,
    sql: &str,
) -> Result<Vec<LatencyQuantileRow>, TelemetryError> {
    let batches = collect_sql(ctx, sql).await?;
    let mut rows = Vec::new();
    for batch in &batches {
        let col_kind = typed_col(batch, "event_kind")?;
        let col_samples = typed_col(batch, "sample_count")?;
        let exact_p50 = typed_col(batch, "p50_ms")?;
        let exact_p95 = typed_col(batch, "p95_ms")?;
        let exact_p99 = typed_col(batch, "p99_ms")?;
        let approx_p50 = typed_col(batch, "approx_p50_ms")?;
        let approx_p95 = typed_col(batch, "approx_p95_ms")?;
        let approx_p99 = typed_col(batch, "approx_p99_ms")?;
        for row in 0..batch.num_rows() {
            rows.push(LatencyQuantileRow {
                event_kind: req_text_col(col_kind, "event_kind", row)?,
                sample_count: req_i64_col(col_samples, "sample_count", row)?,
                p50_ms: req_f64_col(exact_p50, "p50_ms", row)?,
                p95_ms: req_f64_col(exact_p95, "p95_ms", row)?,
                p99_ms: req_f64_col(exact_p99, "p99_ms", row)?,
                approx_p50_ms: req_f64_col(approx_p50, "approx_p50_ms", row)?,
                approx_p95_ms: req_f64_col(approx_p95, "approx_p95_ms", row)?,
                approx_p99_ms: req_f64_col(approx_p99, "approx_p99_ms", row)?,
            });
        }
    }
    Ok(rows)
}

#[doc = " Query [`TELEMETRY_FUNNEL_VIEW`] ordered deterministically by `view_id`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`TelemetryError`] if the view is not registered or query execution fails."]
pub async fn query_view_funnel(ctx: &SessionContext) -> Result<Vec<ViewFunnelRow>, TelemetryError> {
    let batches = collect_sql(
        ctx,
        "SELECT view_id, opened_sessions, open_events, converted_sessions, action_events, \
                conversion_rate, drop_off_rate, is_dead_view \
         FROM telemetry_view_funnel \
         ORDER BY view_id ASC",
    )
    .await?;

    let mut rows = Vec::new();
    for batch in &batches {
        let col_view = typed_col(batch, "view_id")?;
        let col_open_sess = typed_col(batch, "opened_sessions")?;
        let col_open_ev = typed_col(batch, "open_events")?;
        let col_conv_sess = typed_col(batch, "converted_sessions")?;
        let col_act_ev = typed_col(batch, "action_events")?;
        let col_conv_rate = typed_col(batch, "conversion_rate")?;
        let col_drop_rate = typed_col(batch, "drop_off_rate")?;
        let col_dead = typed_col(batch, "is_dead_view")?;
        for row in 0..batch.num_rows() {
            rows.push(ViewFunnelRow {
                view_id: req_text_col(col_view, "view_id", row)?,
                opened_sessions: req_i64_col(col_open_sess, "opened_sessions", row)?,
                open_events: req_i64_col(col_open_ev, "open_events", row)?,
                converted_sessions: req_i64_col(col_conv_sess, "converted_sessions", row)?,
                action_events: req_i64_col(col_act_ev, "action_events", row)?,
                conversion_rate: req_f64_col(col_conv_rate, "conversion_rate", row)?,
                drop_off_rate: req_f64_col(col_drop_rate, "drop_off_rate", row)?,
                is_dead_view: req_bool_col(col_dead, "is_dead_view", row)?,
            });
        }
    }
    Ok(rows)
}

#[doc = " Query [`TELEMETRY_DEAD_VIEWS_VIEW`] ordered by highest traffic (`opened_sessions DESC, view_id ASC`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`TelemetryError`] if the view is not registered or query execution fails."]
pub async fn query_dead_views(ctx: &SessionContext) -> Result<Vec<DeadViewRow>, TelemetryError> {
    let batches = collect_sql(
        ctx,
        "SELECT view_id, opened_sessions, open_events, converted_sessions, action_events, \
                conversion_rate, drop_off_rate \
         FROM telemetry_dead_views \
         ORDER BY opened_sessions DESC, view_id ASC",
    )
    .await?;

    let mut rows = Vec::new();
    for batch in &batches {
        let col_view = typed_col(batch, "view_id")?;
        let col_open_sess = typed_col(batch, "opened_sessions")?;
        let col_open_ev = typed_col(batch, "open_events")?;
        let col_conv_sess = typed_col(batch, "converted_sessions")?;
        let col_act_ev = typed_col(batch, "action_events")?;
        let col_conv_rate = typed_col(batch, "conversion_rate")?;
        let col_drop_rate = typed_col(batch, "drop_off_rate")?;
        for row in 0..batch.num_rows() {
            rows.push(DeadViewRow {
                view_id: req_text_col(col_view, "view_id", row)?,
                opened_sessions: req_i64_col(col_open_sess, "opened_sessions", row)?,
                open_events: req_i64_col(col_open_ev, "open_events", row)?,
                converted_sessions: req_i64_col(col_conv_sess, "converted_sessions", row)?,
                action_events: req_i64_col(col_act_ev, "action_events", row)?,
                conversion_rate: req_f64_col(col_conv_rate, "conversion_rate", row)?,
                drop_off_rate: req_f64_col(col_drop_rate, "drop_off_rate", row)?,
            });
        }
    }
    Ok(rows)
}

async fn collect_sql(ctx: &SessionContext, sql: &str) -> Result<Vec<RecordBatch>, TelemetryError> {
    let frame = ctx
        .sql(sql)
        .await
        .map_err(|err| TelemetryError::DataFusion(err.to_string()))?;
    frame
        .collect()
        .await
        .map_err(|err| TelemetryError::DataFusion(err.to_string()))
}

fn collect_parquet_files(dir: &Path) -> Result<Vec<PathBuf>, TelemetryError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let is_parquet = path.is_file()
            && path
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("parquet"));
        if is_parquet {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn typed_col<'a>(batch: &'a RecordBatch, name: &str) -> Result<TypedArray<'a>, TelemetryError> {
    let array = batch
        .column_by_name(name)
        .map(AsRef::as_ref)
        .ok_or_else(|| TelemetryError::Arrow(format!("missing column `{name}`")))?;
    TypedArray::from_array(array)
        .ok_or_else(|| TelemetryError::Arrow(format!("unsupported Arrow type in `{name}`")))
}

fn req_text_col(col: TypedArray<'_>, name: &str, row: usize) -> Result<String, TelemetryError> {
    col.str_value(row)
        .map(str::to_owned)
        .ok_or_else(|| TelemetryError::Arrow(format!("expected text in `{name}` at row {row}")))
}

fn req_i64_col(col: TypedArray<'_>, name: &str, row: usize) -> Result<i64, TelemetryError> {
    col.i64_value(row)
        .ok_or_else(|| TelemetryError::Arrow(format!("expected i64 in `{name}` at row {row}")))
}

fn req_bool_col(col: TypedArray<'_>, name: &str, row: usize) -> Result<bool, TelemetryError> {
    col.bool_value(row)
        .ok_or_else(|| TelemetryError::Arrow(format!("expected bool in `{name}` at row {row}")))
}

fn req_f64_col(col: TypedArray<'_>, name: &str, row: usize) -> Result<f64, TelemetryError> {
    col.f64_value(row)
        .ok_or_else(|| TelemetryError::Arrow(format!("expected f64 in `{name}` at row {row}")))
}
