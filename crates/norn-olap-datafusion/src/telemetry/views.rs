use std::path::{Path, PathBuf};
use std::sync::Arc;

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::datasource::MemTable;
use datafusion::prelude::{DataFrame, ParquetReadOptions, SessionConfig, SessionContext, col, lit};
use serde::{Deserialize, Serialize};

use crate::arrow_conv::TypedArray;

use super::{MAX_TELEMETRY_LABEL_BYTES, TelemetryError, telemetry_schema};

pub const TELEMETRY_EVENTS_TABLE: &str = "telemetry_events";
pub const TELEMETRY_DAU_WAU_VIEW: &str = "telemetry_dau_wau";
pub const TELEMETRY_LATENCY_QUANTILES_VIEW: &str = "telemetry_latency_quantiles";
pub const TELEMETRY_FUNNEL_VIEW: &str = "telemetry_view_funnel";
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

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TelemetryWorkspaceScope {
    pub org_id: String,
    pub env_id: String,
}

impl TelemetryWorkspaceScope {
    pub fn new(org_id: &str, env_id: &str) -> Result<Self, TelemetryError> {
        validate_scope_id("org_id", org_id)?;
        validate_scope_id("env_id", env_id)?;
        Ok(Self {
            org_id: org_id.to_owned(),
            env_id: env_id.to_owned(),
        })
    }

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DauWauRow {
    pub window_kind: String,
    pub window_bucket: i64,
    pub exact_active_sessions: i64,
    pub approx_active_sessions: i64,
    pub event_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatencyQuantileRow {
    pub event_kind: String,
    pub sample_count: i64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub approx_p50_ms: f64,
    pub approx_p95_ms: f64,
    pub approx_p99_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewFunnelRow {
    pub view_id: String,
    pub opened_sessions: i64,
    pub open_events: i64,
    pub converted_sessions: i64,
    pub action_events: i64,
    pub conversion_rate: f64,
    pub drop_off_rate: f64,
    pub is_dead_view: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeadViewRow {
    pub view_id: String,
    pub opened_sessions: i64,
    pub open_events: i64,
    pub converted_sessions: i64,
    pub action_events: i64,
    pub conversion_rate: f64,
    pub drop_off_rate: f64,
}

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

    #[must_use]
    pub const fn context(&self) -> &SessionContext {
        &self.ctx
    }

    #[must_use]
    pub const fn scope(&self) -> &TelemetryWorkspaceScope {
        &self.scope
    }

    pub async fn dau_wau(&self) -> Result<Vec<DauWauRow>, TelemetryError> {
        query_dau_wau(&self.ctx).await
    }

    pub async fn latency_quantiles(&self) -> Result<Vec<LatencyQuantileRow>, TelemetryError> {
        query_latency_quantiles(&self.ctx).await
    }

    pub async fn approval_refusal_latencies(
        &self,
    ) -> Result<Vec<LatencyQuantileRow>, TelemetryError> {
        query_approval_refusal_latencies(&self.ctx).await
    }

    pub async fn view_funnel(&self) -> Result<Vec<ViewFunnelRow>, TelemetryError> {
        query_view_funnel(&self.ctx).await
    }

    pub async fn dead_views(&self) -> Result<Vec<DeadViewRow>, TelemetryError> {
        query_dead_views(&self.ctx).await
    }
}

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
