use std::fmt;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, Instant};

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::config::TableParquetOptions;
use datafusion::datasource::file_format::FileFormat;
use datafusion::datasource::file_format::parquet::ParquetFormat;
use datafusion::datasource::listing::{
    ListingOptions, ListingTable, ListingTableConfig, ListingTableUrl,
};
use datafusion::error::DataFusionError;
use datafusion::execution::memory_pool::GreedyMemoryPool;
use datafusion::execution::object_store::ObjectStoreUrl;
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::object_store::ObjectStore;
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::sql::sqlparser::ast::{
    BinaryOperator, Expr, GroupByExpr, Query, SetExpr, Statement, TableFactor, Visit as _, Visitor,
};
use datafusion::sql::sqlparser::dialect::GenericDialect;
use datafusion::sql::sqlparser::parser::Parser;
use serde::{Deserialize, Serialize};

use crate::sql_guard::check_read_only_statements;

use super::manifest::{RemoteLakeManifest, RemoteSnapshotPin};
use super::verified_store::{
    AuthenticatedLakeStore, RemoteIoSnapshot, RemoteIoTelemetry, VerifiedRangeCache,
};
use super::{RemoteLakeError, sha256_hex};

pub const DEFAULT_MEMORY_POOL_BYTES: u64 = 32 * 1024 * 1024;
pub const DEFAULT_MAX_BYTES_FETCHED: u64 = 64 * 1024 * 1024;
pub const DEFAULT_MAX_CONCURRENCY: u32 = 4;
pub const DEFAULT_MAX_ELAPSED_MS: u64 = 30_000;
pub const DEFAULT_PARQUET_METADATA_HINT_BYTES: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteQueryBudget {
    pub memory_pool_bytes: u64,
    pub max_bytes_fetched: u64,
    pub max_concurrency: u32,
    pub max_elapsed_ms: u64,
}

impl Default for RemoteQueryBudget {
    fn default() -> Self {
        Self {
            memory_pool_bytes: DEFAULT_MEMORY_POOL_BYTES,
            max_bytes_fetched: DEFAULT_MAX_BYTES_FETCHED,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            max_elapsed_ms: DEFAULT_MAX_ELAPSED_MS,
        }
    }
}

impl RemoteQueryBudget {
    pub fn validate(&self) -> Result<(), RemoteLakeError> {
        if self.memory_pool_bytes == 0 {
            return Err(RemoteLakeError::InvalidInput(
                "`memory_pool_bytes` must be greater than zero".to_owned(),
            ));
        }
        if self.max_bytes_fetched == 0 {
            return Err(RemoteLakeError::InvalidInput(
                "`max_bytes_fetched` must be greater than zero".to_owned(),
            ));
        }
        if self.max_concurrency == 0 {
            return Err(RemoteLakeError::InvalidInput(
                "`max_concurrency` must be greater than zero".to_owned(),
            ));
        }
        if self.max_elapsed_ms == 0 {
            return Err(RemoteLakeError::InvalidInput(
                "`max_elapsed_ms` must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }
}

pub trait FormatAdapter: fmt::Debug + Send + Sync {
    fn format_name(&self) -> &'static str;

    fn file_extension(&self) -> &'static str;

    fn build_file_format(&self, config: &SessionConfig) -> Arc<dyn FileFormat>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParquetFormatAdapter {
    metadata_size_hint_bytes: Option<u32>,
}

impl Default for ParquetFormatAdapter {
    fn default() -> Self {
        Self {
            metadata_size_hint_bytes: Some(DEFAULT_PARQUET_METADATA_HINT_BYTES),
        }
    }
}

impl ParquetFormatAdapter {
    #[must_use]
    pub const fn new(metadata_size_hint_bytes: Option<u32>) -> Self {
        Self {
            metadata_size_hint_bytes,
        }
    }
}

impl FormatAdapter for ParquetFormatAdapter {
    fn format_name(&self) -> &'static str {
        "parquet"
    }

    fn file_extension(&self) -> &'static str {
        ".parquet"
    }

    fn build_file_format(&self, _config: &SessionConfig) -> Arc<dyn FileFormat> {
        let mut options = TableParquetOptions::default();
        options.global.pushdown_filters = true;
        options.global.reorder_filters = true;
        options.global.schema_force_view_types = false;
        options.global.metadata_size_hint = self
            .metadata_size_hint_bytes
            .and_then(|bytes| usize::try_from(bytes).ok());
        Arc::new(ParquetFormat::default().with_options(options))
    }
}

#[derive(Debug, Clone)]
pub struct RemoteQueryResult {
    pub batches: Vec<RecordBatch>,
    pub telemetry: RemoteIoSnapshot,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsOfQuerySpec {
    pub table_name: String,
    pub object_id_column: String,
    pub commit_seq_column: String,
    pub tombstone_column: Option<String>,
    pub tie_breaker_column: Option<String>,
    pub select_sql: String,
    pub where_sql: Option<String>,
    pub group_by_sql: Option<String>,
    pub order_by_sql: Option<String>,
}

pub fn build_as_of_sql(
    spec: &AsOfQuerySpec,
    frontier_commit_seq: u64,
) -> Result<String, RemoteLakeError> {
    validate_sql_ident("table_name", &spec.table_name)?;
    if spec.table_name.eq_ignore_ascii_case("__norn_ranked")
        || spec.table_name.eq_ignore_ascii_case("__norn_as_of")
    {
        return Err(RemoteLakeError::InvalidInput(format!(
            "reserved CTE name `{}` cannot be used as `table_name`",
            spec.table_name
        )));
    }
    validate_sql_ident("object_id_column", &spec.object_id_column)?;
    validate_sql_ident("commit_seq_column", &spec.commit_seq_column)?;
    if let Some(tomb) = &spec.tombstone_column {
        validate_sql_ident("tombstone_column", tomb)?;
    }
    if let Some(tie) = &spec.tie_breaker_column {
        validate_sql_ident("tie_breaker_column", tie)?;
    }
    validate_sql_select_clause(&spec.select_sql)?;
    let tie_order = match &spec.tie_breaker_column {
        Some(col) => format!(", \"{col}\" DESC"),
        None => String::new(),
    };
    let tomb_filter = match &spec.tombstone_column {
        Some(col) => format!(" AND NOT COALESCE(\"{col}\", false)"),
        None => String::new(),
    };
    let where_clause = match &spec.where_sql {
        Some(pred) if !pred.trim().is_empty() => {
            validate_sql_predicate_clause("where_sql", pred)?;
            format!("\nWHERE ({pred})")
        }
        Some(_) | None => String::new(),
    };
    let group_clause = match &spec.group_by_sql {
        Some(group) if !group.trim().is_empty() => {
            validate_sql_group_by_clause(group)?;
            format!("\nGROUP BY {group}")
        }
        Some(_) | None => String::new(),
    };
    let order_clause = match &spec.order_by_sql {
        Some(order) if !order.trim().is_empty() => {
            validate_sql_order_by_clause(order)?;
            format!("\nORDER BY {order}")
        }
        Some(_) | None => String::new(),
    };
    let sql = format!(
        "WITH __norn_ranked AS (\n\
            SELECT *, ROW_NUMBER() OVER (\n\
                PARTITION BY \"{obj}\" ORDER BY \"{seq}\" DESC{tie_order}\n\
            ) AS __norn_rn\n\
            FROM \"{table}\"\n\
            WHERE \"{seq}\" <= {frontier_commit_seq}\n\
        ),\n\
        __norn_as_of AS (\n\
            SELECT * FROM __norn_ranked WHERE __norn_rn = 1{tomb_filter}\n\
        )\n\
        SELECT {select}\n\
        FROM __norn_as_of{where_clause}{group_clause}{order_clause}",
        obj = spec.object_id_column,
        seq = spec.commit_seq_column,
        table = spec.table_name,
        select = spec.select_sql,
    );
    validate_as_of_query_ast(&sql)?;
    Ok(sql)
}

pub struct RemoteLakeExecutor {
    inner_store: Arc<dyn ObjectStore>,
    cache: Arc<VerifiedRangeCache>,
    budget: RemoteQueryBudget,
    format_adapter: Arc<dyn FormatAdapter>,
    cumulative_telemetry: Arc<RemoteIoTelemetry>,
}

impl fmt::Debug for RemoteLakeExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteLakeExecutor")
            .field("budget", &self.budget)
            .field("format", &self.format_adapter.format_name())
            .finish_non_exhaustive()
    }
}

impl RemoteLakeExecutor {
    pub fn new(
        inner_store: Arc<dyn ObjectStore>,
        cache: Arc<VerifiedRangeCache>,
        budget: RemoteQueryBudget,
    ) -> Result<Self, RemoteLakeError> {
        Self::with_format_adapter(
            inner_store,
            cache,
            budget,
            Arc::new(ParquetFormatAdapter::default()),
        )
    }

    pub fn with_format_adapter(
        inner_store: Arc<dyn ObjectStore>,
        cache: Arc<VerifiedRangeCache>,
        budget: RemoteQueryBudget,
        format_adapter: Arc<dyn FormatAdapter>,
    ) -> Result<Self, RemoteLakeError> {
        budget.validate()?;
        Ok(Self {
            inner_store,
            cache,
            budget,
            format_adapter,
            cumulative_telemetry: Arc::new(RemoteIoTelemetry::new()),
        })
    }

    #[must_use]
    pub const fn budget(&self) -> RemoteQueryBudget {
        self.budget
    }

    #[must_use]
    pub fn cache(&self) -> &Arc<VerifiedRangeCache> {
        &self.cache
    }

    #[must_use]
    pub fn format_name(&self) -> &'static str {
        self.format_adapter.format_name()
    }

    #[must_use]
    pub fn telemetry(&self) -> RemoteIoSnapshot {
        self.cumulative_telemetry.snapshot()
    }

    pub async fn execute_sql(
        &self,
        manifest: &RemoteLakeManifest,
        table_name: &str,
        sql: &str,
    ) -> Result<RemoteQueryResult, RemoteLakeError> {
        manifest.validate()?;
        validate_sql_ident("table_name", table_name)?;
        enforce_read_only_sql(sql)?;
        if manifest.segments.is_empty() {
            return Err(RemoteLakeError::InvalidInput(
                "manifest contains no segments to query".to_owned(),
            ));
        }

        let query_telemetry = Arc::new(RemoteIoTelemetry::new());
        let auth_store = Arc::new(AuthenticatedLakeStore::from_manifest(
            Arc::clone(&self.inner_store),
            manifest,
            Arc::clone(&self.cache),
            Arc::clone(&query_telemetry),
            self.budget.max_bytes_fetched,
        )?);
        let started = Instant::now();
        let deadline = Duration::from_millis(self.budget.max_elapsed_ms);
        let run_future =
            Box::pin(self.run_query_inner(manifest, table_name, sql, auth_store, &query_telemetry));
        let outcome = tokio::time::timeout(deadline, run_future).await;
        let query_snapshot = query_telemetry.snapshot();
        self.cumulative_telemetry.merge_snapshot(query_snapshot);

        match outcome {
            Err(_elapsed) => Err(RemoteLakeError::Timeout {
                max_elapsed_ms: self.budget.max_elapsed_ms,
            }),
            Ok(Err(err)) => Err(err),
            Ok(Ok(batches)) => {
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Ok(RemoteQueryResult {
                    batches,
                    telemetry: query_snapshot,
                    elapsed_ms,
                })
            }
        }
    }

    pub async fn query_as_of_telemetry(
        &self,
        manifest: &RemoteLakeManifest,
        spec: &AsOfQuerySpec,
    ) -> Result<RemoteQueryResult, RemoteLakeError> {
        let sql = build_as_of_sql(spec, manifest.snapshot.frontier_commit_seq)?;
        self.execute_sql(manifest, &spec.table_name, &sql).await
    }

    async fn run_query_inner(
        &self,
        manifest: &RemoteLakeManifest,
        table_name: &str,
        sql: &str,
        auth_store: Arc<AuthenticatedLakeStore>,
        query_telemetry: &RemoteIoTelemetry,
    ) -> Result<Vec<RecordBatch>, RemoteLakeError> {
        let ctx = self.build_session_context(&manifest.snapshot, auth_store)?;
        let store_url = scoped_store_url(&manifest.snapshot);
        let table_paths = manifest_listing_urls(&store_url, manifest)?;
        let file_format = self.format_adapter.build_file_format(&ctx.copied_config());
        let listing_options = ListingOptions::new(file_format)
            .with_file_extension(self.format_adapter.file_extension());
        let state = ctx.state();
        let config = ListingTableConfig::new_with_multi_paths(table_paths)
            .with_listing_options(listing_options)
            .infer_schema(&state)
            .await
            .map_err(|err| classify_datafusion_error(&err, query_telemetry.snapshot()))?;
        let table = ListingTable::try_new(config)
            .map_err(|err| classify_datafusion_error(&err, query_telemetry.snapshot()))?;
        let _prev = ctx
            .register_table(table_name, Arc::new(table))
            .map_err(|err| classify_datafusion_error(&err, query_telemetry.snapshot()))?;
        let frame = ctx
            .sql(sql)
            .await
            .map_err(|err| classify_datafusion_error(&err, query_telemetry.snapshot()))?;
        frame
            .collect()
            .await
            .map_err(|err| classify_datafusion_error(&err, query_telemetry.snapshot()))
    }

    fn build_session_context(
        &self,
        snapshot: &RemoteSnapshotPin,
        auth_store: Arc<AuthenticatedLakeStore>,
    ) -> Result<SessionContext, RemoteLakeError> {
        let pool_bytes = usize::try_from(self.budget.memory_pool_bytes).unwrap_or(usize::MAX);
        let runtime = RuntimeEnvBuilder::new()
            .with_memory_pool(Arc::new(GreedyMemoryPool::new(pool_bytes)))
            .build_arc()
            .map_err(|err| RemoteLakeError::Query(err.to_string()))?;
        let target_partitions = usize::try_from(self.budget.max_concurrency.max(1)).unwrap_or(1);
        let mut cfg = SessionConfig::new()
            .with_target_partitions(target_partitions)
            .with_batch_size(1024)
            .with_information_schema(false);
        cfg.options_mut().execution.parquet.schema_force_view_types = false;
        cfg.options_mut().execution.parquet.pushdown_filters = true;
        cfg.options_mut().execution.parquet.reorder_filters = true;
        cfg.options_mut().execution.parquet.metadata_size_hint =
            usize::try_from(DEFAULT_PARQUET_METADATA_HINT_BYTES).ok();
        let ctx = SessionContext::new_with_config_rt(cfg, runtime);
        let store_url = ObjectStoreUrl::parse(scoped_store_url(snapshot))
            .map_err(|err| RemoteLakeError::Query(err.to_string()))?;
        let _prev = ctx.register_object_store(store_url.as_ref(), auth_store);
        Ok(ctx)
    }
}

pub(crate) fn validate_sql_ident(label: &str, ident: &str) -> Result<(), RemoteLakeError> {
    let mut bytes = ident.bytes();
    let Some(first) = bytes.next() else {
        return Err(RemoteLakeError::InvalidInput(format!(
            "`{label}` must be non-empty"
        )));
    };
    if ident.len() > 128
        || !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(RemoteLakeError::InvalidInput(format!(
            "invalid SQL identifier `{ident}` for `{label}`"
        )));
    }
    Ok(())
}

pub(crate) fn enforce_read_only_sql(sql: &str) -> Result<(), RemoteLakeError> {
    if sql.trim().is_empty() {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "SQL query must be non-empty".to_owned(),
        ));
    }
    let dialect = GenericDialect {};
    let statements = Parser::parse_sql(&dialect, sql)
        .map_err(|err| RemoteLakeError::ReadOnlyViolation(format!("SQL parse error: {err}")))?;
    if statements.len() != 1 {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "expected exactly 1 read-only SQL statement, found {}",
            statements.len()
        )));
    }
    let violations = check_read_only_statements(&statements);
    if let Some(first) = violations.first() {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "{}: {}",
            first.code.as_str(),
            first.message
        )));
    }
    Ok(())
}

struct ForbidSubqueryOrTableVisitor<'a> {
    allowed_table: &'a str,
    query_depth: usize,
}

impl Visitor for ForbidSubqueryOrTableVisitor<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        if self.query_depth > 0 {
            return ControlFlow::Break(());
        }
        self.query_depth = self.query_depth.saturating_add(1);
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.query_depth = self.query_depth.saturating_sub(1);
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, table_factor: &TableFactor) -> ControlFlow<Self::Break> {
        if matches!(
            table_factor,
            TableFactor::Table {
                name, args: None, ..
            } if table_name_matches(name, self.allowed_table)
        ) {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }
}

fn table_name_matches(name: &datafusion::sql::sqlparser::ast::ObjectName, expected: &str) -> bool {
    let raw = name.to_string();
    let trimmed = raw.trim_matches('"');
    trimmed.eq_ignore_ascii_case(expected)
}

fn parse_single_query(label: &str, sql: &str) -> Result<Box<Query>, RemoteLakeError> {
    let dialect = GenericDialect {};
    let statements = Parser::parse_sql(&dialect, sql).map_err(|err| {
        RemoteLakeError::ReadOnlyViolation(format!("invalid `{label}` SQL clause: {err}"))
    })?;
    let mut iter = statements.into_iter();
    let (Some(Statement::Query(query)), None) = (iter.next(), iter.next()) else {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must parse as a single read-only query clause"
        )));
    };
    Ok(query)
}

fn ensure_single_table_no_subqueries(
    label: &str,
    query: &Query,
    allowed_table: &str,
) -> Result<(), RemoteLakeError> {
    let mut visitor = ForbidSubqueryOrTableVisitor {
        allowed_table,
        query_depth: 0,
    };
    if query.visit(&mut visitor).is_break() {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must not contain subqueries, joins, or unauthorized table references"
        )));
    }
    Ok(())
}

fn is_empty_group_by(group_by: &GroupByExpr) -> bool {
    matches!(group_by, GroupByExpr::Expressions(exprs, _) if exprs.is_empty())
}

pub(crate) fn validate_sql_predicate_clause(
    label: &str,
    predicate: &str,
) -> Result<(), RemoteLakeError> {
    if predicate.trim().is_empty() {
        return Err(RemoteLakeError::InvalidInput(format!(
            "`{label}` must be non-empty"
        )));
    }
    let probe = format!("SELECT 1 FROM __norn_probe WHERE ({predicate}) AND __norn_sentinel");
    let query = parse_single_query(label, &probe)?;
    if query.with.is_some()
        || query.order_by.is_some()
        || query.limit_clause.is_some()
        || query.fetch.is_some()
        || !query.locks.is_empty()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must contain only a boolean WHERE predicate"
        )));
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must not inject set operations"
        )));
    };
    let [from] = select.from.as_slice() else {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must not alter FROM targets"
        )));
    };
    let valid_sentinel = matches!(
        select.selection.as_ref(),
        Some(Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        }) if matches!(left.as_ref(), Expr::Nested(_))
            && matches!(right.as_ref(), Expr::Identifier(id) if id.value == "__norn_sentinel")
    );
    if !from.joins.is_empty()
        || !valid_sentinel
        || !is_empty_group_by(&select.group_by)
        || select.having.is_some()
        || select.qualify.is_some()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must contain only a balanced boolean WHERE predicate"
        )));
    }
    ensure_single_table_no_subqueries(label, &query, "__norn_probe")
}

fn validate_sql_select_clause(select_sql: &str) -> Result<(), RemoteLakeError> {
    if select_sql.trim().is_empty() {
        return Err(RemoteLakeError::InvalidInput(
            "`select_sql` must be non-empty".to_owned(),
        ));
    }
    let probe = format!("SELECT {select_sql} FROM __norn_probe");
    let query = parse_single_query("select_sql", &probe)?;
    if query.with.is_some()
        || query.order_by.is_some()
        || query.limit_clause.is_some()
        || query.fetch.is_some()
        || !query.locks.is_empty()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`select_sql` must contain only SELECT projection expressions".to_owned(),
        ));
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`select_sql` must not inject set operations".to_owned(),
        ));
    };
    let [from] = select.from.as_slice() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`select_sql` must not alter FROM targets or trailing comments".to_owned(),
        ));
    };
    if !from.joins.is_empty()
        || select.projection.is_empty()
        || select.selection.is_some()
        || !is_empty_group_by(&select.group_by)
        || select.having.is_some()
        || select.qualify.is_some()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`select_sql` must contain only SELECT projection expressions".to_owned(),
        ));
    }
    ensure_single_table_no_subqueries("select_sql", &query, "__norn_probe")
}

fn validate_sql_group_by_clause(group_by_sql: &str) -> Result<(), RemoteLakeError> {
    let probe = format!("SELECT 1 FROM __norn_probe GROUP BY {group_by_sql} ORDER BY 1");
    let query = parse_single_query("group_by_sql", &probe)?;
    if query.with.is_some()
        || query.order_by.is_none()
        || query.limit_clause.is_some()
        || query.fetch.is_some()
        || !query.locks.is_empty()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`group_by_sql` must contain only GROUP BY expressions".to_owned(),
        ));
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`group_by_sql` must not inject set operations".to_owned(),
        ));
    };
    let [from] = select.from.as_slice() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`group_by_sql` must not alter FROM targets".to_owned(),
        ));
    };
    if !from.joins.is_empty()
        || select.selection.is_some()
        || select.having.is_some()
        || select.qualify.is_some()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`group_by_sql` must contain only GROUP BY expressions".to_owned(),
        ));
    }
    ensure_single_table_no_subqueries("group_by_sql", &query, "__norn_probe")
}

fn validate_sql_order_by_clause(order_by_sql: &str) -> Result<(), RemoteLakeError> {
    let probe = format!("SELECT 1 FROM __norn_probe ORDER BY {order_by_sql} LIMIT 1");
    let query = parse_single_query("order_by_sql", &probe)?;
    if query.with.is_some()
        || query.order_by.is_none()
        || query.limit_clause.is_none()
        || query.fetch.is_some()
        || !query.locks.is_empty()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`order_by_sql` must contain only ORDER BY expressions".to_owned(),
        ));
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`order_by_sql` must not inject set operations".to_owned(),
        ));
    };
    let [from] = select.from.as_slice() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`order_by_sql` must not alter FROM targets".to_owned(),
        ));
    };
    if !from.joins.is_empty()
        || select.selection.is_some()
        || !is_empty_group_by(&select.group_by)
        || select.having.is_some()
        || select.qualify.is_some()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "`order_by_sql` must contain only ORDER BY expressions".to_owned(),
        ));
    }
    ensure_single_table_no_subqueries("order_by_sql", &query, "__norn_probe")
}

fn validate_as_of_query_ast(sql: &str) -> Result<(), RemoteLakeError> {
    enforce_read_only_sql(sql)?;
    let mut query = parse_single_query("as_of_sql", sql)?;
    let Some(with) = query.with.take() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "as-of query must preserve frontier CTEs".to_owned(),
        ));
    };
    let [ranked, as_of] = with.cte_tables.as_slice() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "as-of query must contain exactly the two frontier CTEs".to_owned(),
        ));
    };
    if !ranked
        .alias
        .name
        .value
        .eq_ignore_ascii_case("__norn_ranked")
        || !as_of.alias.name.value.eq_ignore_ascii_case("__norn_as_of")
    {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "as-of query CTE names were altered".to_owned(),
        ));
    }
    if query.limit_clause.is_some() || query.fetch.is_some() || !query.locks.is_empty() {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "as-of outer query must not inject LIMIT, FETCH, or locking clauses".to_owned(),
        ));
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "as-of outer query must not use set operations".to_owned(),
        ));
    };
    let [from] = select.from.as_slice() else {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "as-of outer query must read exclusively from `__norn_as_of`".to_owned(),
        ));
    };
    if !from.joins.is_empty() || select.having.is_some() || select.qualify.is_some() {
        return Err(RemoteLakeError::ReadOnlyViolation(
            "as-of outer query must not add joins, HAVING, or QUALIFY clauses".to_owned(),
        ));
    }
    ensure_single_table_no_subqueries("as_of_sql", &query, "__norn_as_of")
}

pub(crate) fn validate_single_table_query_ast(
    label: &str,
    sql: &str,
    allowed_table: &str,
) -> Result<(), RemoteLakeError> {
    enforce_read_only_sql(sql)?;
    let query = parse_single_query(label, sql)?;
    if query.with.is_some()
        || query.order_by.is_some()
        || query.limit_clause.is_some()
        || query.fetch.is_some()
        || !query.locks.is_empty()
    {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must be a single unnested SELECT query"
        )));
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must not contain set operations"
        )));
    };
    let [from] = select.from.as_slice() else {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must read exclusively from `{allowed_table}`"
        )));
    };
    if !from.joins.is_empty() || select.having.is_some() || select.qualify.is_some() {
        return Err(RemoteLakeError::ReadOnlyViolation(format!(
            "`{label}` must not add joins, HAVING, or QUALIFY clauses"
        )));
    }
    ensure_single_table_no_subqueries(label, &query, allowed_table)
}

fn scoped_store_url(snapshot: &RemoteSnapshotPin) -> String {
    let material = format!(
        "{}\0{}\0{}",
        snapshot.org_id, snapshot.environment_id, snapshot.world
    );
    let digest = sha256_hex(material.as_bytes());
    let short = digest.get(..16).unwrap_or(digest.as_str());
    format!("norn-lake://lake-{short}/")
}

fn manifest_listing_urls(
    store_url: &str,
    manifest: &RemoteLakeManifest,
) -> Result<Vec<ListingTableUrl>, RemoteLakeError> {
    manifest
        .segments
        .iter()
        .map(|segment| {
            let full = format!("{store_url}{}", segment.object_path);
            ListingTableUrl::parse(full).map_err(|err| RemoteLakeError::Query(err.to_string()))
        })
        .collect()
}

fn classify_datafusion_error(
    err: &DataFusionError,
    telemetry: RemoteIoSnapshot,
) -> RemoteLakeError {
    let mut cursor: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(current) = cursor {
        if let Some(lake_err) = current.downcast_ref::<RemoteLakeError>() {
            return lake_err.clone();
        }
        cursor = current.source();
    }
    if telemetry.corrupt_rejections > 0 {
        return RemoteLakeError::DigestMismatch {
            path: String::new(),
            block_index: None,
            expected: "verified block digest".to_owned(),
            actual: err.to_string(),
        };
    }
    RemoteLakeError::Query(err.to_string())
}
