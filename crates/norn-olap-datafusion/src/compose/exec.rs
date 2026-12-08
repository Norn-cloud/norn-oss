//! Stage 1 (sandboxed Arrow `MemTable` loading) and Stage 3 (bounded execution
//! and [`ComposeReceipt`] assembly) for governed multi-view SQL post-processing (#76).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use datafusion::arrow::array::{
    Array, ArrayRef, BooleanArray, Decimal128Array, Float32Array, Float64Array, Int8Array,
    Int16Array, Int32Array, Int64Array, LargeStringArray, StringArray, StringViewArray, UInt8Array,
    UInt16Array, UInt32Array, UInt64Array,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::datasource::MemTable;
use datafusion::error::DataFusionError;
use datafusion::execution::disk_manager::{DiskManagerBuilder, DiskManagerMode};
use datafusion::execution::memory_pool::GreedyMemoryPool;
use datafusion::execution::runtime_env::RuntimeEnvBuilder;
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::sql::parser::{DFParser, Statement as DfStatement};
use datafusion::sql::sqlparser::ast::Statement as SqlStatement;
use futures::StreamExt as _;
use serde::Serialize as _;
use serde_json::{Number, Value};

use super::plan_check::check_compose_plan;
use norn_cell::compose::{
    COMPOSE_INVALID_INPUT, COMPOSE_LIMITS_EXCEEDED, COMPOSE_SNAPSHOT_SKEW,
    COMPOSE_SQL_NOT_READ_ONLY, ComposeColumnMeta, ComposeInputView, ComposeLimits, ComposeReceipt,
    ComposeRefusal,
};

const PLAN_HASH_DOMAIN: &[u8] = b"norn.compose.plan.v1\0";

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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|err| {
            ComposeRefusal::new(
                norn_cell::compose::COMPOSE_INTERNAL,
                format!("failed to initialize compose runtime: {err}"),
                "Retry the compose request or call `compose_views_async` inside an existing runtime.",
            )
        })?;
    runtime.block_on(compose_views_async(inputs, sql, limits))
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
    } = validate_inputs(inputs, limits)?;
    let statement = parse_read_only_statement(sql)?;
    let ctx = build_sandboxed_context(inputs, limits)?;

    let plan = ctx
        .state()
        .statement_to_plan(statement)
        .await
        .map_err(|err| map_df_error(&err))?;

    check_compose_plan(&plan, &catalog)?;

    let plan_text = plan.display_indent_schema().to_string();
    let plan_sha256 = norn_ir::canonical::domain_hash_hex(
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
}

fn validate_inputs(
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
    let mut remaining_bytes = limits.max_memory_bytes;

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
        account_arrow_input(view, &mut remaining_bytes)?;
        digests.insert(trimmed.to_owned(), view.read_receipt_sha256.clone());
        catalog.insert(key, view.columns.clone());
    }

    Ok(ValidatedInputs {
        snapshot_seq: pinned_seq,
        digests,
        catalog,
    })
}

fn account_arrow_input(
    view: &ComposeInputView,
    remaining: &mut usize,
) -> Result<(), ComposeRefusal> {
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
    for column in &view.columns {
        for value in view.rows.iter().filter_map(|row| row.get(&column.name)) {
            match value {
                Value::Null | Value::Bool(_) | Value::Number(_) => {}
                Value::String(value) => {
                    *remaining = remaining
                        .checked_sub(value.len().saturating_mul(2))
                        .ok_or_else(exceeded)?;
                }
                Value::Array(_) | Value::Object(_) => {
                    value
                        .serialize(&mut serde_json::Serializer::new(ArrowInputBudget(
                            remaining,
                        )))
                        .map_err(|_exhausted| exceeded())?;
                }
            }
        }
    }
    Ok(())
}

/// Count the serialized text and its Arrow copy without allocating either.
struct ArrowInputBudget<'a>(&'a mut usize);

impl std::io::Write for ArrowInputBudget<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        *self.0 = self
            .0
            .checked_sub(bytes.len().saturating_mul(2))
            .ok_or_else(|| std::io::Error::other("compose input byte budget exceeded"))?;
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

fn build_sandboxed_context(
    inputs: &[ComposeInputView],
    limits: ComposeLimits,
) -> Result<SessionContext, ComposeRefusal> {
    let disk = DiskManagerBuilder::default().with_mode(DiskManagerMode::Disabled);
    let runtime = RuntimeEnvBuilder::new()
        .with_memory_pool(Arc::new(GreedyMemoryPool::new(limits.max_memory_bytes)))
        .with_disk_manager_builder(disk)
        .build_arc()
        .map_err(|err| map_df_error(&err))?;

    let config = SessionConfig::new()
        .with_target_partitions(1)
        .with_information_schema(false);
    let ctx = SessionContext::new_with_config_rt(config, runtime);

    for view in inputs {
        let table = build_mem_table(view)?;
        ctx.register_table(view.view_name.trim(), Arc::new(table))
            .map_err(|err| map_df_error(&err))?;
    }
    Ok(ctx)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InferredType {
    Int64,
    Float64,
    Boolean,
    Utf8,
}

fn infer_column_type(rows: &[BTreeMap<String, Value>], col_name: &str) -> InferredType {
    let mut seen_int = false;
    let mut seen_float = false;
    let mut seen_bool = false;
    let mut seen_other = false;

    for row in rows {
        match row.get(col_name) {
            None | Some(Value::Null) => {}
            Some(Value::Bool(_)) => seen_bool = true,
            Some(Value::Number(num)) => {
                if num.is_i64() {
                    seen_int = true;
                } else {
                    seen_float = true;
                }
            }
            Some(Value::String(_) | Value::Array(_) | Value::Object(_)) => seen_other = true,
        }
    }

    if seen_other {
        InferredType::Utf8
    } else if (seen_int || seen_float) && !seen_bool {
        if seen_float {
            InferredType::Float64
        } else {
            InferredType::Int64
        }
    } else if seen_bool && !seen_int && !seen_float {
        InferredType::Boolean
    } else {
        InferredType::Utf8
    }
}

fn build_mem_table(view: &ComposeInputView) -> Result<MemTable, ComposeRefusal> {
    let mut fields = Vec::with_capacity(view.columns.len());
    let mut inferred_types = Vec::with_capacity(view.columns.len());

    for col in &view.columns {
        let kind = infer_column_type(&view.rows, &col.name);
        inferred_types.push(kind);
        let arrow_type = match kind {
            InferredType::Int64 => DataType::Int64,
            InferredType::Float64 => DataType::Float64,
            InferredType::Boolean => DataType::Boolean,
            InferredType::Utf8 => DataType::Utf8,
        };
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
        fields.push(Field::new(&col.name, arrow_type, true).with_metadata(meta));
    }

    let schema = Arc::new(Schema::new(fields));
    if view.rows.is_empty() {
        return MemTable::try_new(schema, vec![Vec::new()]).map_err(|err| map_df_error(&err));
    }

    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(view.columns.len());
    for (col, kind) in view.columns.iter().zip(inferred_types.iter()) {
        let arr: ArrayRef = match kind {
            InferredType::Int64 => {
                let vals: Vec<Option<i64>> = view
                    .rows
                    .iter()
                    .map(|r| r.get(&col.name).and_then(Value::as_i64))
                    .collect();
                Arc::new(Int64Array::from(vals))
            }
            InferredType::Float64 => {
                let vals: Vec<Option<f64>> = view
                    .rows
                    .iter()
                    .map(|r| r.get(&col.name).and_then(Value::as_f64))
                    .collect();
                Arc::new(Float64Array::from(vals))
            }
            InferredType::Boolean => {
                let vals: Vec<Option<bool>> = view
                    .rows
                    .iter()
                    .map(|r| r.get(&col.name).and_then(Value::as_bool))
                    .collect();
                Arc::new(BooleanArray::from(vals))
            }
            InferredType::Utf8 => {
                let vals: Vec<Option<String>> = view
                    .rows
                    .iter()
                    .map(|r| match r.get(&col.name) {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) => Some(s.clone()),
                        Some(other) => Some(other.to_string()),
                    })
                    .collect();
                Arc::new(StringArray::from(vals))
            }
        };
        arrays.push(arr);
    }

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
    MemTable::try_new(schema, vec![vec![batch]]).map_err(|err| map_df_error(&err))
}

fn append_batch_rows(
    batch: &RecordBatch,
    out: &mut Vec<BTreeMap<String, Value>>,
) -> Result<(), ComposeRefusal> {
    let schema = batch.schema();
    for row_idx in 0..batch.num_rows() {
        let mut row_map = BTreeMap::new();
        for (col_idx, field) in schema.fields().iter().enumerate() {
            let Some(array) = batch.columns().get(col_idx) else {
                continue;
            };
            let value = array_value_to_json(array.as_ref(), row_idx)?;
            row_map.insert(field.name().clone(), value);
        }
        out.push(row_map);
    }
    Ok(())
}

fn array_value_to_json(array: &dyn Array, row: usize) -> Result<Value, ComposeRefusal> {
    if array.is_null(row) {
        return Ok(Value::Null);
    }
    let any = array.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<Int32Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<Int16Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<Int8Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<UInt64Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<UInt32Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<UInt16Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<UInt8Array>() {
        return Ok(Value::Number(Number::from(a.value(row))));
    }
    if let Some(a) = any.downcast_ref::<Float64Array>() {
        return Number::from_f64(a.value(row)).map(Value::Number).ok_or_else(|| {
            ComposeRefusal::new(
                COMPOSE_INVALID_INPUT,
                "compose query produced non-finite floating-point value (NaN or Infinity)",
                "Guard division by zero with NULLIF(..., 0) so results remain finite JSON numbers.",
            )
        });
    }
    if let Some(a) = any.downcast_ref::<Float32Array>() {
        return Number::from_f64(f64::from(a.value(row)))
            .map(Value::Number)
            .ok_or_else(|| {
                ComposeRefusal::new(
                    COMPOSE_INVALID_INPUT,
                    "compose query produced non-finite floating-point value",
                    "Guard division by zero with NULLIF(..., 0).",
                )
            });
    }
    if let Some(a) = any.downcast_ref::<BooleanArray>() {
        return Ok(Value::Bool(a.value(row)));
    }
    if let Some(a) = any.downcast_ref::<StringArray>() {
        return Ok(Value::String(a.value(row).to_owned()));
    }
    if let Some(a) = any.downcast_ref::<LargeStringArray>() {
        return Ok(Value::String(a.value(row).to_owned()));
    }
    if let Some(a) = any.downcast_ref::<StringViewArray>() {
        return Ok(Value::String(a.value(row).to_owned()));
    }
    if let Some(a) = any.downcast_ref::<Decimal128Array>() {
        return Ok(Value::String(a.value_as_string(row)));
    }
    Err(ComposeRefusal::new(
        COMPOSE_INVALID_INPUT,
        format!("unsupported Arrow output type `{}`", array.data_type()),
        "CAST complex output columns to INT64, DOUBLE, BOOLEAN, or VARCHAR.",
    ))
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
