//! Stage 1 (sandboxed Arrow `MemTable` loading) and Stage 3 (bounded execution
//! and [`ComposeReceipt`] assembly) for governed multi-view SQL post-processing (#76).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use datafusion::arrow::array::{
    Array, ArrayRef, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::{
    CatalogProvider as _, CatalogProviderList, MemoryCatalogProvider, MemoryCatalogProviderList,
    MemorySchemaProvider,
};
use datafusion::datasource::MemTable;
use datafusion::error::DataFusionError;
use datafusion::execution::disk_manager::{DiskManagerBuilder, DiskManagerMode};
use datafusion::execution::memory_pool::GreedyMemoryPool;
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::execution::session_state::{SessionState, SessionStateBuilder};
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::sql::parser::{DFParser, Statement as DfStatement};
use datafusion::sql::sqlparser::ast::Statement as SqlStatement;
use futures::StreamExt as _;
use serde::Serialize as _;
use serde_json::{Number, Value};

use super::plan_check::check_compose_plan;
use crate::arrow_conv::TypedArray;
use norn_cell::compose::{
    COMPOSE_INVALID_INPUT, COMPOSE_LIMITS_EXCEEDED, COMPOSE_SNAPSHOT_SKEW,
    COMPOSE_SQL_NOT_READ_ONLY, ComposeColumnMeta, ComposeInputView, ComposeLimits, ComposeReceipt,
    ComposeRefusal,
};

const PLAN_HASH_DOMAIN: &[u8] = b"norn.compose.plan.v1\0";
const MAX_PLAN_CACHE_ENTRIES: usize = 128;

/// Execute a governed read-only SQL query across multiple pinned
/// [`ComposeInputView`]s synchronously inside an ephemeral sandboxed `DataFusion`
/// context.
pub fn compose_views(
    inputs: &[ComposeInputView],
    sql: &str,
    limits: ComposeLimits,
) -> Result<ComposeReceipt, ComposeRefusal> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compose_views_sync(inputs, sql, limits)
    }))
    .map_err(|_panicked| worker_failed())?
}

fn worker_failed() -> ComposeRefusal {
    ComposeRefusal::new(
        norn_cell::compose::COMPOSE_INTERNAL,
        "compose worker thread terminated unexpectedly",
        "Retry the compose request.",
    )
}

fn compose_views_sync(
    inputs: &[ComposeInputView],
    sql: &str,
    limits: ComposeLimits,
) -> Result<ComposeReceipt, ComposeRefusal> {
    #[cfg(feature = "native")]
    {
        if tokio::runtime::Handle::try_current().is_ok() {
            return std::thread::scope(|scope| {
                scope
                    .spawn(|| compose_views_blocking(inputs, sql, limits))
                    .join()
                    .map_err(|_panicked| worker_failed())?
            });
        }
        compose_views_blocking(inputs, sql, limits)
    }
    #[cfg(not(feature = "native"))]
    {
        futures::executor::block_on(compose_views_async(inputs, sql, limits))
    }
}

#[cfg(feature = "native")]
fn compose_views_blocking(
    inputs: &[ComposeInputView],
    sql: &str,
    limits: ComposeLimits,
) -> Result<ComposeReceipt, ComposeRefusal> {
    thread_local! {
        static RUNTIME: std::cell::OnceCell<Result<tokio::runtime::Runtime, String>> =
            const { std::cell::OnceCell::new() };
    }
    RUNTIME.with(|cell| {
        let runtime = cell
            .get_or_init(|| {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .map_err(|err| err.to_string())
            })
            .as_ref()
            .map_err(|err| {
                ComposeRefusal::new(
                    norn_cell::compose::COMPOSE_INTERNAL,
                    format!("failed to initialize compose runtime: {err}"),
                    "Retry the compose request or call `compose_views_async` inside an existing runtime.",
                )
            })?;
        runtime.block_on(compose_views_async(inputs, sql, limits))
    })
}

#[derive(Hash, PartialEq, Eq)]
struct PlanCacheKey {
    sql: String,
    tables: Vec<TableSig>,
}

#[derive(Hash, PartialEq, Eq)]
struct TableSig {
    name: String,
    columns: Vec<ColumnSig>,
}

#[derive(Hash, PartialEq, Eq)]
struct ColumnSig {
    name: String,
    kind: InferredType,
    currency: Option<String>,
    unit: Option<String>,
    additivity: &'static str,
    is_key: bool,
}

#[derive(Clone)]
struct CachedPlanCheck {
    statement: DfStatement,
    plan_sha256: String,
}

fn plan_cache() -> &'static Mutex<HashMap<PlanCacheKey, CachedPlanCheck>> {
    static CACHE: OnceLock<Mutex<HashMap<PlanCacheKey, CachedPlanCheck>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lookup_plan_cache(key: &PlanCacheKey) -> Option<CachedPlanCheck> {
    plan_cache()
        .lock()
        .ok()
        .and_then(|guard| guard.get(key).cloned())
}

fn store_plan_cache(key: PlanCacheKey, entry: CachedPlanCheck) {
    if let Ok(mut guard) = plan_cache().lock() {
        if guard.len() >= MAX_PLAN_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, entry);
    }
}

async fn build_and_check_plan(
    ctx: &SessionContext,
    sql: &str,
    catalog: &BTreeMap<String, Vec<ComposeColumnMeta>>,
    table_sigs: Vec<TableSig>,
) -> Result<(datafusion::logical_expr::LogicalPlan, String), ComposeRefusal> {
    let cache_key = PlanCacheKey {
        sql: sql.to_owned(),
        tables: table_sigs,
    };
    let cached = lookup_plan_cache(&cache_key);
    let statement = match &cached {
        Some(entry) => entry.statement.clone(),
        None => parse_read_only_statement(sql)?,
    };
    let plan = ctx
        .state()
        .statement_to_plan(statement.clone())
        .await
        .map_err(|err| map_df_error(&err))?;
    let plan_sha256 = if let Some(entry) = cached {
        entry.plan_sha256
    } else {
        check_compose_plan(&plan, catalog)?;
        let plan_text = plan.display_indent_schema().to_string();
        let sha = norn_ir::canonical::domain_hash_hex(
            PLAN_HASH_DOMAIN,
            &norn_ir::JsonValue::String(plan_text),
        )
        .map_err(|err| {
            ComposeRefusal::new(
                COMPOSE_INVALID_INPUT,
                format!("failed to digest logical plan: {err}"),
                "Simplify the SQL query and retry.",
            )
        })?;
        store_plan_cache(
            cache_key,
            CachedPlanCheck {
                statement,
                plan_sha256: sha.clone(),
            },
        );
        sha
    };
    Ok((plan, plan_sha256))
}

/// Execute a governed read-only SQL query across multiple pinned
/// [`ComposeInputView`]s asynchronously inside an ephemeral sandboxed `DataFusion`
/// context.
pub async fn compose_views_async(
    inputs: &[ComposeInputView],
    sql: &str,
    limits: ComposeLimits,
) -> Result<ComposeReceipt, ComposeRefusal> {
    let ValidatedInputs {
        snapshot_seq,
        digests,
        catalog,
        tables,
        table_sigs,
    } = validate_and_load_inputs(inputs, limits)?;

    let ctx = build_sandboxed_context(tables, limits)?;
    let (plan, plan_sha256) = build_and_check_plan(&ctx, sql, &catalog, table_sigs).await?;

    let frame = ctx
        .execute_logical_plan(plan)
        .await
        .map_err(|err| map_df_error(&err))?;

    let mut stream = frame
        .execute_stream()
        .await
        .map_err(|err| map_df_error(&err))?;

    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<BTreeMap<String, Value>> = Vec::new();

    while let Some(next_batch) = stream.next().await {
        let batch = next_batch.map_err(|err| map_df_error(&err))?;
        if columns.is_empty() {
            columns = batch
                .schema()
                .fields()
                .iter()
                .map(|f| f.name().clone())
                .collect();
        }
        let next_total = rows
            .len()
            .checked_add(batch.num_rows())
            .ok_or_else(|| limits_exceeded("output row counter overflow"))?;
        if next_total > limits.max_output_rows {
            return Err(limits_exceeded(format!(
                "compose output exceeds max_output_rows ({})",
                limits.max_output_rows
            )));
        }
        append_batch_rows(&batch, &mut rows)?;
    }

    Ok(ComposeReceipt {
        snapshot_seq,
        input_receipt_digests: digests,
        derived_sql: true,
        plan_sha256,
        row_count: rows.len(),
        columns,
        rows,
    })
}

struct ValidatedInputs {
    snapshot_seq: u64,
    digests: BTreeMap<String, String>,
    catalog: BTreeMap<String, Vec<ComposeColumnMeta>>,
    tables: Vec<(String, MemTable)>,
    table_sigs: Vec<TableSig>,
}

fn validate_and_load_inputs(
    inputs: &[ComposeInputView],
    limits: ComposeLimits,
) -> Result<ValidatedInputs, ComposeRefusal> {
    if limits.max_input_rows == 0 || limits.max_output_rows == 0 || limits.max_memory_bytes == 0 {
        return Err(limits_exceeded(
            "compose limits must declare strictly positive row and memory bounds",
        ));
    }
    let Some(first) = inputs.first() else {
        return Err(ComposeRefusal::new(
            COMPOSE_INVALID_INPUT,
            "compose requires at least one governed input view",
            "Supply one or more governed ComposeInputView entries pinned to a common snapshot_seq.",
        ));
    };

    let pinned_seq = first.snapshot_seq;
    let mut digests = BTreeMap::new();
    let mut catalog = BTreeMap::new();
    let mut total_rows: usize = 0;

    for view in inputs {
        if view.snapshot_seq != pinned_seq {
            return Err(ComposeRefusal::new(
                COMPOSE_SNAPSHOT_SKEW,
                format!(
                    "input view `{}` is pinned to snapshot_seq {}, expected {} from `{}`",
                    view.view_name, view.snapshot_seq, pinned_seq, first.view_name
                ),
                "Re-fetch all input views pinned to one single cell snapshot_seq before composing.",
            ));
        }
        let trimmed = view.view_name.trim();
        if trimmed.is_empty() || !is_safe_view_name(trimmed) {
            return Err(ComposeRefusal::new(
                COMPOSE_INVALID_INPUT,
                format!("invalid compose input view name `{}`", view.view_name),
                "Use non-empty ASCII identifier names ([A-Za-z_][A-Za-z0-9_]*) for input views.",
            ));
        }
        if view.read_receipt_sha256.trim().is_empty() {
            return Err(ComposeRefusal::new(
                COMPOSE_INVALID_INPUT,
                format!(
                    "input view `{}` is missing read_receipt_sha256",
                    view.view_name
                ),
                "Attach the SHA-256 read receipt digest produced by the governed read stage.",
            ));
        }
        if view.columns.is_empty() {
            return Err(ComposeRefusal::new(
                COMPOSE_INVALID_INPUT,
                format!("input view `{}` declared no columns", view.view_name),
                "Declare semantic ComposeColumnMeta entries for every column of the view.",
            ));
        }
        let key = trimmed.to_ascii_lowercase();
        if catalog.contains_key(&key) {
            return Err(ComposeRefusal::new(
                COMPOSE_INVALID_INPUT,
                format!("duplicate compose input view name `{}`", view.view_name),
                "Give each governed input view a unique table name.",
            ));
        }
        total_rows = total_rows
            .checked_add(view.rows.len())
            .ok_or_else(|| limits_exceeded("input row counter overflow"))?;
        if total_rows > limits.max_input_rows {
            return Err(limits_exceeded(format!(
                "total input rows ({total_rows}) exceed max_input_rows ({})",
                limits.max_input_rows
            )));
        }
        digests.insert(trimmed.to_owned(), view.read_receipt_sha256.clone());
        catalog.insert(key, view.columns.clone());
    }

    let mut remaining_bytes = limits.max_memory_bytes;
    let mut tables = Vec::with_capacity(inputs.len());
    let mut table_sigs = Vec::with_capacity(inputs.len());
    for view in inputs {
        let (table, sig) = build_mem_table_and_account(view, &mut remaining_bytes)?;
        tables.push((view.view_name.trim().to_owned(), table));
        table_sigs.push(sig);
    }

    Ok(ValidatedInputs {
        snapshot_seq: pinned_seq,
        digests,
        catalog,
        tables,
        table_sigs,
    })
}

/// Serialize a composite JSON value into `buf` while charging both text and
/// Arrow copy bytes against `remaining` so oversize values fail before
/// allocating past the budget.
struct BoundedJsonWriter<'a> {
    buf: &'a mut Vec<u8>,
    remaining: &'a mut usize,
}

impl std::io::Write for BoundedJsonWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        *self.remaining = self
            .remaining
            .checked_sub(bytes.len().saturating_mul(2))
            .ok_or_else(|| std::io::Error::other("compose input byte budget exceeded"))?;
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn is_safe_view_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_read_only_statement(sql: &str) -> Result<DfStatement, ComposeRefusal> {
    if sql.trim().is_empty() {
        return Err(ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            "SQL query is empty",
            "Submit a single read-only SELECT or WITH ... SELECT statement.",
        ));
    }
    let mut statements = DFParser::parse_sql(sql).map_err(|err| {
        ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            format!("failed to parse SQL statement: {err}"),
            "Provide a single valid read-only SQL SELECT query over the declared input views.",
        )
    })?;
    if statements.len() != 1 {
        return Err(ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            format!(
                "expected exactly 1 read-only SQL statement, found {}",
                statements.len()
            ),
            "Submit a single SELECT statement without semicolon-delimited trailing statements.",
        ));
    }
    let Some(stmt) = statements.pop_front() else {
        return Err(ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            "SQL statement list was empty",
            "Submit a single read-only SELECT statement.",
        ));
    };
    let is_query = matches!(
        &stmt,
        DfStatement::Statement(ast) if matches!(ast.as_ref(), SqlStatement::Query(_))
    );
    if !is_query {
        return Err(ComposeRefusal::new(
            COMPOSE_SQL_NOT_READ_ONLY,
            "only read-only SELECT / WITH queries are permitted in governed compose",
            "Remove DDL/DML/COPY/EXPLAIN statements and submit a single read-only SELECT query.",
        ));
    }
    Ok(stmt)
}

fn session_state_template() -> &'static SessionState {
    static TEMPLATE: OnceLock<SessionState> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let config = SessionConfig::new()
            .with_target_partitions(1)
            .with_information_schema(false);
        SessionContext::new_with_config(config).state()
    })
}

fn fresh_catalog_list(template: &SessionState) -> Arc<dyn CatalogProviderList> {
    let opts = &template.config().options().catalog;
    let schema = Arc::new(MemorySchemaProvider::new());
    let catalog = Arc::new(MemoryCatalogProvider::new());
    let _registered = catalog.register_schema(&opts.default_schema, schema);
    let list = Arc::new(MemoryCatalogProviderList::new());
    let _catalog = list.register_catalog(opts.default_catalog.clone(), catalog);
    list
}

fn build_sandboxed_context(
    tables: Vec<(String, MemTable)>,
    limits: ComposeLimits,
) -> Result<SessionContext, ComposeRefusal> {
    let disk = DiskManagerBuilder::default().with_mode(DiskManagerMode::Disabled);
    let runtime = RuntimeEnvBuilder::new()
        .with_memory_pool(Arc::new(GreedyMemoryPool::new(limits.max_memory_bytes)))
        .with_disk_manager_builder(disk)
        .build_arc()
        .map_err(|err| map_df_error(&err))?;

    let template = session_state_template();
    let state = SessionStateBuilder::new_from_existing(template.clone())
        .with_runtime_env(runtime)
        .with_catalog_list(fresh_catalog_list(template))
        .build();
    let ctx = SessionContext::new_with_state(state);

    for (name, table) in tables {
        ctx.register_table(name, Arc::new(table))
            .map_err(|err| map_df_error(&err))?;
    }
    Ok(ctx)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum InferredType {
    Int64,
    Float64,
    Boolean,
    Utf8,
}

enum ColumnBuilder {
    Empty(usize),
    Int64(Int64Builder),
    Float64(Float64Builder),
    Boolean(BooleanBuilder),
    Utf8(StringBuilder),
}

impl ColumnBuilder {
    fn promote_to_utf8(rows: &[BTreeMap<String, Value>], col_name: &str, count: usize) -> Self {
        let mut builder = StringBuilder::with_capacity(rows.len(), rows.len().saturating_mul(8));
        for row in rows.iter().take(count) {
            match row.get(col_name) {
                None | Some(Value::Null) => builder.append_null(),
                Some(Value::String(text)) => builder.append_value(text),
                Some(other) => builder.append_value(other.to_string()),
            }
        }
        Self::Utf8(builder)
    }

    fn append_str(
        &mut self,
        text: &str,
        row_idx: usize,
        rows: &[BTreeMap<String, Value>],
        col_name: &str,
    ) {
        match self {
            Self::Empty(nulls) => {
                let mut builder =
                    StringBuilder::with_capacity(rows.len(), rows.len().saturating_mul(8));
                for _ in 0..*nulls {
                    builder.append_null();
                }
                builder.append_value(text);
                *self = Self::Utf8(builder);
            }
            Self::Utf8(builder) => builder.append_value(text),
            Self::Int64(_) | Self::Float64(_) | Self::Boolean(_) => {
                *self = Self::promote_to_utf8(rows, col_name, row_idx);
                if let Self::Utf8(builder) = self {
                    builder.append_value(text);
                }
            }
        }
    }

    fn push_value(
        &mut self,
        value: Option<&Value>,
        row_idx: usize,
        rows: &[BTreeMap<String, Value>],
        col_name: &str,
        remaining: &mut usize,
        scratch: &mut Vec<u8>,
    ) -> Result<(), ComposeRefusal> {
        let exceeded = || limits_exceeded("input Arrow tables exceed max_memory_bytes");
        match value {
            None | Some(Value::Null) => match self {
                Self::Empty(nulls) => *nulls = nulls.saturating_add(1),
                Self::Int64(b) => b.append_null(),
                Self::Float64(b) => b.append_null(),
                Self::Boolean(b) => b.append_null(),
                Self::Utf8(b) => b.append_null(),
            },
            Some(Value::Bool(flag)) => match self {
                Self::Empty(nulls) => {
                    let mut b = BooleanBuilder::with_capacity(rows.len());
                    b.append_nulls(*nulls);
                    b.append_value(*flag);
                    *self = Self::Boolean(b);
                }
                Self::Boolean(b) => b.append_value(*flag),
                Self::Int64(_) | Self::Float64(_) | Self::Utf8(_) => {
                    self.append_str(
                        if *flag { "true" } else { "false" },
                        row_idx,
                        rows,
                        col_name,
                    );
                }
            },
            Some(Value::Number(num)) => match (num.as_i64(), &mut *self) {
                (Some(v), Self::Empty(nulls)) => {
                    let nulls = *nulls;
                    let mut b = Int64Builder::with_capacity(rows.len());
                    b.append_nulls(nulls);
                    b.append_value(v);
                    *self = Self::Int64(b);
                }
                (Some(v), Self::Int64(b)) => b.append_value(v),
                (None, Self::Empty(nulls)) => {
                    let nulls = *nulls;
                    let mut b = Float64Builder::with_capacity(rows.len());
                    b.append_nulls(nulls);
                    b.append_option(num.as_f64());
                    *self = Self::Float64(b);
                }
                (None, Self::Int64(b)) => {
                    let prev = b.finish();
                    let mut fb = Float64Builder::with_capacity(rows.len());
                    for idx in 0..prev.len() {
                        if prev.is_null(idx) {
                            fb.append_null();
                        } else {
                            fb.append_option(Number::from(prev.value(idx)).as_f64());
                        }
                    }
                    fb.append_option(num.as_f64());
                    *self = Self::Float64(fb);
                }
                (_, Self::Float64(b)) => b.append_option(num.as_f64()),
                (_, this @ (Self::Boolean(_) | Self::Utf8(_))) => {
                    this.append_str(&num.to_string(), row_idx, rows, col_name);
                }
            },
            Some(Value::String(text)) => {
                *remaining = remaining
                    .checked_sub(text.len().saturating_mul(2))
                    .ok_or_else(exceeded)?;
                self.append_str(text, row_idx, rows, col_name);
            }
            Some(other @ (Value::Array(_) | Value::Object(_))) => {
                scratch.clear();
                other
                    .serialize(&mut serde_json::Serializer::new(BoundedJsonWriter {
                        buf: scratch,
                        remaining,
                    }))
                    .map_err(|_exhausted| exceeded())?;
                let encoded = std::str::from_utf8(scratch).map_err(|_utf8| exceeded())?;
                self.append_str(encoded, row_idx, rows, col_name);
            }
        }
        Ok(())
    }

    fn finish(self) -> (InferredType, DataType, ArrayRef) {
        match self {
            Self::Empty(nulls) => {
                let mut b = StringBuilder::with_capacity(nulls, 0);
                for _ in 0..nulls {
                    b.append_null();
                }
                (InferredType::Utf8, DataType::Utf8, Arc::new(b.finish()))
            }
            Self::Int64(mut b) => (InferredType::Int64, DataType::Int64, Arc::new(b.finish())),
            Self::Float64(mut b) => (
                InferredType::Float64,
                DataType::Float64,
                Arc::new(b.finish()),
            ),
            Self::Boolean(mut b) => (
                InferredType::Boolean,
                DataType::Boolean,
                Arc::new(b.finish()),
            ),
            Self::Utf8(mut b) => (InferredType::Utf8, DataType::Utf8, Arc::new(b.finish())),
        }
    }
}

fn column_field(col: &ComposeColumnMeta, arrow_type: DataType) -> Field {
    let mut meta = HashMap::new();
    meta.insert(
        "norn.additivity".to_owned(),
        col.additivity.as_str().to_owned(),
    );
    meta.insert("norn.is_key".to_owned(), col.is_key.to_string());
    if let Some(currency) = &col.currency {
        meta.insert("norn.currency".to_owned(), currency.clone());
    }
    if let Some(unit) = &col.unit {
        meta.insert("norn.unit".to_owned(), unit.clone());
    }
    Field::new(&col.name, arrow_type, true).with_metadata(meta)
}

fn column_sig(col: &ComposeColumnMeta, kind: InferredType) -> ColumnSig {
    ColumnSig {
        name: col.name.clone(),
        kind,
        currency: col.currency.clone(),
        unit: col.unit.clone(),
        additivity: col.additivity.as_str(),
        is_key: col.is_key,
    }
}

fn build_mem_table_and_account(
    view: &ComposeInputView,
    remaining: &mut usize,
) -> Result<(MemTable, TableSig), ComposeRefusal> {
    let exceeded = || limits_exceeded("input Arrow tables exceed max_memory_bytes");
    let overhead = view
        .columns
        .len()
        .checked_mul(
            view.rows
                .len()
                .checked_mul(64)
                .ok_or_else(exceeded)?
                .checked_add(256)
                .ok_or_else(exceeded)?,
        )
        .ok_or_else(exceeded)?;
    *remaining = remaining.checked_sub(overhead).ok_or_else(exceeded)?;

    if view.rows.is_empty() {
        let mut fields = Vec::with_capacity(view.columns.len());
        let mut col_sigs = Vec::with_capacity(view.columns.len());
        for col in &view.columns {
            fields.push(column_field(col, DataType::Utf8));
            col_sigs.push(column_sig(col, InferredType::Utf8));
        }
        let schema = Arc::new(Schema::new(fields));
        let table =
            MemTable::try_new(schema, vec![Vec::new()]).map_err(|err| map_df_error(&err))?;
        return Ok((
            table,
            TableSig {
                name: view.view_name.trim().to_owned(),
                columns: col_sigs,
            },
        ));
    }

    let mut builders: Vec<ColumnBuilder> = (0..view.columns.len())
        .map(|_| ColumnBuilder::Empty(0))
        .collect();
    let mut scratch = Vec::new();
    for (row_idx, row) in view.rows.iter().enumerate() {
        for (col, builder) in view.columns.iter().zip(&mut builders) {
            builder.push_value(
                row.get(&col.name),
                row_idx,
                &view.rows,
                &col.name,
                remaining,
                &mut scratch,
            )?;
        }
    }

    let mut fields = Vec::with_capacity(view.columns.len());
    let mut arrays = Vec::with_capacity(view.columns.len());
    let mut col_sigs = Vec::with_capacity(view.columns.len());
    for (col, builder) in view.columns.iter().zip(builders) {
        let (kind, arrow_type, array) = builder.finish();
        fields.push(column_field(col, arrow_type));
        col_sigs.push(column_sig(col, kind));
        arrays.push(array);
    }

    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(Arc::clone(&schema), arrays).map_err(|err| {
        ComposeRefusal::new(
            COMPOSE_INVALID_INPUT,
            format!(
                "failed to materialize Arrow batch for `{}`: {err}",
                view.view_name
            ),
            "Verify that all column values match consistent types across rows.",
        )
    })?;
    let table = MemTable::try_new(schema, vec![vec![batch]]).map_err(|err| map_df_error(&err))?;
    Ok((
        table,
        TableSig {
            name: view.view_name.trim().to_owned(),
            columns: col_sigs,
        },
    ))
}

fn append_batch_rows(
    batch: &RecordBatch,
    out: &mut Vec<BTreeMap<String, Value>>,
) -> Result<(), ComposeRefusal> {
    let num_rows = batch.num_rows();
    if num_rows == 0 {
        return Ok(());
    }
    let schema = batch.schema();
    let mut readers = Vec::with_capacity(schema.fields().len());
    for (col_idx, field) in schema.fields().iter().enumerate() {
        let Some(array) = batch.columns().get(col_idx) else {
            continue;
        };
        let reader = if array.null_count() == num_rows {
            None
        } else {
            let typed = TypedArray::from_array(array.as_ref())
                .filter(|t| !matches!(t, TypedArray::Date32(_)))
                .ok_or_else(|| {
                    ComposeRefusal::new(
                        COMPOSE_INVALID_INPUT,
                        format!("unsupported Arrow output type `{}`", array.data_type()),
                        "CAST complex output columns to INT64, DOUBLE, BOOLEAN, or VARCHAR.",
                    )
                })?;
            Some(typed)
        };
        readers.push((field.name(), reader));
    }
    out.reserve(num_rows);
    for row_idx in 0..num_rows {
        let mut row_map = BTreeMap::new();
        for (name, reader) in &readers {
            let value = match reader {
                Some(r) => r.json_value(row_idx).map_err(|is_f64| {
                    if is_f64 == Some(true) {
                        ComposeRefusal::new(
                            COMPOSE_INVALID_INPUT,
                            "compose query produced non-finite floating-point value (NaN or Infinity)",
                            "Guard division by zero with NULLIF(..., 0) so results remain finite JSON numbers.",
                        )
                    } else {
                        ComposeRefusal::new(
                            COMPOSE_INVALID_INPUT,
                            "compose query produced non-finite floating-point value",
                            "Guard division by zero with NULLIF(..., 0).",
                        )
                    }
                })?,
                None => Value::Null,
            };
            row_map.insert((*name).clone(), value);
        }
        out.push(row_map);
    }
    Ok(())
}

fn limits_exceeded(message: impl Into<String>) -> ComposeRefusal {
    ComposeRefusal::new(
        COMPOSE_LIMITS_EXCEEDED,
        message,
        "Add a LIMIT clause, pre-filter input views, or reduce query memory footprint.",
    )
}

fn map_df_error(err: &DataFusionError) -> ComposeRefusal {
    if matches!(err, DataFusionError::ResourcesExhausted(_)) {
        return limits_exceeded(format!("compose memory budget exceeded: {err}"));
    }
    ComposeRefusal::new(
        COMPOSE_INVALID_INPUT,
        format!("compose SQL planning or execution failed: {err}"),
        "Check column names, types, and SQL syntax against the declared input views.",
    )
}
