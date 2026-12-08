//! Records pages and exports projected, filtered and ordered by `DataFusion`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use datafusion::arrow::array::{ArrayRef, StringArray, UInt64Array};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::ScalarValue;
use datafusion::logical_expr::{Cast, Expr, Like, SortExpr, lit};
use futures::StreamExt as _;

use super::columnar::{self, Sink};
use super::page_source::Input;
use super::scan::{self, col};
use super::values::{Cell, Dec};
use super::{
    EXHAUSTED, EXPORT_RESERVED, Engine, MAX_PAGE_ROWS, Outcome, Tenant, UNSUPPORTED, catalog, df,
    engine_error, refusal,
};
use norn_cell::analytics::{
    Column, ColumnKind, ExportFormat, ExportRequest, PageClause, PageOp, PageOperand, PageRequest,
    PageResponse, PageRow, TableSchema,
};

fn column<'a>(table: &'a TableSchema, name: &str) -> Outcome<&'a Column> {
    table
        .columns
        .iter()
        .find(|column| column.id == name)
        .ok_or_else(|| refusal(UNSUPPORTED, format!("no column {name}")))
}

fn invalid(column: &Column) -> norn_cell::analytics::EngineRefusal {
    refusal(
        "analytics.invalid",
        format!("{} does not compare as asked", column.id),
    )
}

fn ordering_columns(column: &Column) -> Vec<Expr> {
    if matches!(column.kind, ColumnKind::Timestamp | ColumnKind::Date) {
        vec![
            col(&format!("{}:t", column.id)),
            col(&format!("{}:n", column.id)),
        ]
    } else {
        vec![col(&column.id)]
    }
}

/// Comparisons against a typed literal, using both components of an instant.
struct Comparison {
    eq: Expr,
    lt: Expr,
    gt: Expr,
}

fn scalar_comparison(column: Expr, value: Expr) -> Comparison {
    Comparison {
        eq: column.clone().eq(value.clone()),
        lt: column.clone().lt(value.clone()),
        gt: column.gt(value),
    }
}

fn comparison(column: &Column, operand: &PageOperand) -> Outcome<Comparison> {
    let value = col(&column.id);
    Ok(match (column.kind, operand) {
        (ColumnKind::Text | ColumnKind::Opaque, PageOperand::Text(text)) => {
            scalar_comparison(value, lit(text.as_str()))
        }
        (ColumnKind::Boolean, PageOperand::Bool(flag)) => scalar_comparison(value, lit(*flag)),
        (ColumnKind::Integer | ColumnKind::Decimal { .. }, PageOperand::Number(text)) => {
            let text = norn_ir::Decimal::parse(text)
                .map_err(|_unrepresentable| invalid(column))?
                .canonical();
            let scale = text
                .split_once('.')
                .map_or(0, |(_, fraction)| fraction.len());
            let scale = u32::try_from(scale).map_err(|_unrepresentable| invalid(column))?;
            let literal =
                Dec::parse_at(&text, scale).map_err(|_unrepresentable| invalid(column))?;
            let storage_scale = match column.kind {
                ColumnKind::Decimal { scale } => scale,
                ColumnKind::Integer
                | ColumnKind::Boolean
                | ColumnKind::Text
                | ColumnKind::Opaque
                | ColumnKind::Date
                | ColumnKind::Timestamp => 0,
            };
            let literal_scale =
                i8::try_from(literal.s).map_err(|_unrepresentable| invalid(column))?;
            let exact = DataType::Decimal256(
                76,
                i8::try_from(storage_scale.max(literal.s))
                    .map_err(|_unrepresentable| invalid(column))?,
            );
            let cast = |expr| Expr::Cast(Cast::new(Box::new(expr), exact.clone()));
            scalar_comparison(
                cast(value),
                cast(lit(ScalarValue::Decimal128(
                    Some(literal.m),
                    38,
                    literal_scale,
                ))),
            )
        }
        (ColumnKind::Timestamp | ColumnKind::Date, PageOperand::Instant { secs, nanos }) => {
            let time = scalar_comparison(col(&format!("{}:t", column.id)), lit(*secs));
            let column_nanos = Expr::Cast(Cast::new(
                Box::new(col(&format!("{}:n", column.id))),
                DataType::Int64,
            ));
            let nanos = scalar_comparison(column_nanos, lit(i64::from(*nanos)));
            Comparison {
                eq: time.eq.clone().and(nanos.eq),
                lt: time.lt.or(time.eq.clone().and(nanos.lt)),
                gt: time.gt.or(time.eq.and(nanos.gt)),
            }
        }
        (
            ColumnKind::Text
            | ColumnKind::Integer
            | ColumnKind::Decimal { .. }
            | ColumnKind::Boolean
            | ColumnKind::Timestamp
            | ColumnKind::Date
            | ColumnKind::Opaque,
            _,
        ) => return Err(invalid(column)),
    })
}

fn text_match(column: &Column, needle: &str, contains: bool) -> Expr {
    let mut pattern = String::new();
    if contains {
        pattern.push('%');
    }
    for ch in needle.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    Expr::Like(Like::new(
        false,
        Box::new(col(&column.id)),
        Box::new(lit(pattern)),
        None,
        false,
    ))
}

fn filter(table: &TableSchema, clause: &PageClause) -> Outcome<Expr> {
    let column = column(table, &clause.column)?;
    let op = clause.op;
    let present = ordering_columns(column)
        .into_iter()
        .map(Expr::is_not_null)
        .reduce(Expr::and)
        .unwrap_or_else(|| lit(false));
    let operands = clause.operands.as_slice();
    let result = match (op, operands) {
        (PageOp::Empty, _) => return Ok(!present),
        (PageOp::Present, _) => return Ok(present),
        (PageOp::Contains | PageOp::Prefix, [PageOperand::Text(text)])
            if column.kind == ColumnKind::Text =>
        {
            text_match(column, text, op == PageOp::Contains)
        }
        (PageOp::Between, [low, high]) => {
            let low = comparison(column, low)?;
            let high = comparison(column, high)?;
            low.eq.or(low.gt).and(high.eq.or(high.lt))
        }
        (PageOp::In, [_, ..]) => {
            let options = operands
                .iter()
                .map(|operand| comparison(column, operand).map(|test| test.eq))
                .collect::<Outcome<Vec<_>>>()?;
            options
                .into_iter()
                .reduce(Expr::or)
                .unwrap_or_else(|| lit(false))
        }
        (
            PageOp::Eq | PageOp::Ne | PageOp::Lt | PageOp::Lte | PageOp::Gt | PageOp::Gte,
            [operand],
        ) => {
            let test = comparison(column, operand)?;
            match op {
                PageOp::Eq => test.eq,
                PageOp::Ne => !test.eq,
                PageOp::Lt => test.lt,
                PageOp::Lte => test.lt.or(test.eq),
                PageOp::Gt => test.gt,
                PageOp::Gte => test.gt.or(test.eq),
                PageOp::Between
                | PageOp::In
                | PageOp::Contains
                | PageOp::Prefix
                | PageOp::Empty
                | PageOp::Present => return Err(invalid(column)),
            }
        }
        (
            PageOp::Contains
            | PageOp::Prefix
            | PageOp::Between
            | PageOp::In
            | PageOp::Eq
            | PageOp::Ne
            | PageOp::Lt
            | PageOp::Lte
            | PageOp::Gt
            | PageOp::Gte,
            _,
        ) => return Err(invalid(column)),
    };
    Ok(present.and(result))
}

fn order(table: &TableSchema, request: &PageRequest) -> Outcome<Vec<SortExpr>> {
    let mut sort = Vec::new();
    for key in &request.sort {
        let column = column(table, &key.column)?;
        if column.kind == ColumnKind::Opaque {
            return Err(refusal(UNSUPPORTED, format!("{} has no order", column.id)));
        }
        sort.extend(
            ordering_columns(column)
                .into_iter()
                // norn-guard: allow-perf-antipattern — DataFusion Expr::sort builder, not Vec::sort
                .map(|expr| expr.sort(!key.descending, false)),
        );
    }
    sort.push(col(":id").sort(true, false));
    Ok(sort)
}

fn projection(columns: &[Column]) -> Vec<Expr> {
    let mut selected = vec![col(":id"), col(":v")];
    selected.extend(
        columns
            .iter()
            .flat_map(columnar::column_fields)
            .map(|field| col(field.name())),
    );
    selected
}

fn decode(batch: &RecordBatch, columns: &[Column]) -> Outcome<Vec<(String, u64, Vec<Cell>)>> {
    let ids = columnar::system(batch, ":id", columnar::text_at)?;
    let versions = columnar::system(batch, ":v", columnar::u64_at)?;
    let mut values = columns
        .iter()
        .map(|column| columnar::column_cells(batch, column).map(Vec::into_iter))
        .collect::<Outcome<Vec<_>>>()?;
    let missing = || engine_error("a record is missing its identity or version");
    ids.into_iter()
        .zip(versions)
        .map(|(id, version)| {
            let cells = values
                .iter_mut()
                .map(|column| column.next().ok_or_else(missing))
                .collect::<Outcome<Vec<_>>>()?;
            Ok((id.ok_or_else(missing)?, version.ok_or_else(missing)?, cells))
        })
        .collect()
}

/// Return one bounded page and the count before its offset and limit.
pub(super) fn page(
    engine: &Engine,
    tenant: &mut Tenant,
    request: &PageRequest,
) -> Outcome<PageResponse> {
    let input = Input::open(tenant, &request.source, request.model_pin.as_deref())?;
    let ctx = scan::context(
        tenant,
        usize::try_from(engine.settings.threads).unwrap_or(1),
    );
    let columns = &input.table.columns;
    let clauses = request
        .filters
        .iter()
        .map(|clause| filter(&input.table, clause))
        .collect::<Outcome<Vec<_>>>()?;
    let ordering = order(&input.table, request)?;
    scan::run(async {
        let mut frame = input.frame(&ctx, engine.memory).await?;
        if !request.ids.is_empty() {
            frame = df(frame.filter(col(":id").in_list(
                request.ids.iter().map(|id| lit(id.as_str())).collect(),
                false,
            )))?;
        }
        if let Some(predicate) = clauses.into_iter().reduce(Expr::and) {
            frame = df(frame.filter(predicate))?;
        }
        let total = u64::try_from(df(frame.clone().count().await)?).unwrap_or(u64::MAX);
        let mut rows = Vec::new();
        if total > request.offset && request.limit > 0 {
            let offset = usize::try_from(request.offset).unwrap_or(usize::MAX);
            let limit = usize::try_from(request.limit.min(MAX_PAGE_ROWS)).unwrap_or(0);
            let frame = df(frame.sort(ordering))?;
            let frame = df(frame.limit(offset, Some(limit)))?;
            let frame = df(frame.select(projection(columns)))?;
            let mut stream = df(frame.execute_stream().await)?;
            let mut retained = 0_usize;
            while let Some(batch) = stream.next().await {
                let batch = df(batch)?;
                retained = retained.saturating_add(batch.get_array_memory_size());
                if retained > engine.memory {
                    return Err(refusal(EXHAUSTED, "a page exceeds the memory bound"));
                }
                for (id, version, values) in decode(&batch, columns)? {
                    let values = columns
                        .iter()
                        .zip(values)
                        .filter_map(|(column, value)| {
                            value
                                .present(column.kind)
                                .map(|value| (column.id.clone(), value))
                        })
                        .collect();
                    rows.push(PageRow {
                        id,
                        version,
                        values,
                    });
                }
            }
        }
        Ok(PageResponse { total, rows })
    })
}

/// Export columns in identity order, writing each resulting Arrow batch.
pub(super) fn export(
    engine: &Engine,
    tenant: &mut Tenant,
    request: &ExportRequest,
    scratch: &Path,
) -> Outcome<PathBuf> {
    let input = Input::open(tenant, &request.source, request.model_pin.as_deref())?;
    let columns = request
        .columns
        .iter()
        .map(|id| {
            // norn-guard: allow-perf-antipattern — 2-element static reserved list
            if EXPORT_RESERVED.contains(&id.as_str()) {
                return Err(refusal(
                    "analytics.invalid",
                    format!("{id} names the row's own column"),
                ));
            }
            column(&input.table, id).cloned()
        })
        .collect::<Outcome<Vec<_>>>()?;
    let extension = match request.format {
        ExportFormat::Parquet => "parquet",
        ExportFormat::Vortex => "vortex",
        ExportFormat::Jsonl => "jsonl",
    };
    let path = scratch.join(format!("export-{}.{extension}", catalog::unique_suffix()));
    let ctx = scan::context(
        tenant,
        usize::try_from(engine.settings.threads).unwrap_or(1),
    );
    let written = scan::run(async {
        let frame = df(input
            .frame(&ctx, engine.memory)
            .await?
            .select(projection(&columns)))?;
        let frame = df(frame.sort(vec![col(":id").sort(true, false)]))?;
        let mut stream = df(frame.execute_stream().await)?;
        let mut writer =
            ExportWriter::new(&path, request.format, &input.table, &columns, engine.memory)?;
        while let Some(batch) = stream.next().await {
            let batch = df(batch)?;
            if batch.get_array_memory_size() > engine.memory {
                return Err(refusal(
                    EXHAUSTED,
                    "an export batch exceeds the memory bound",
                ));
            }
            writer.write(&decode(&batch, &columns)?, &columns)?;
        }
        writer.finish()
    });
    if let Err(error) = written {
        let _removed = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

type Row = (String, u64, Vec<Cell>);

enum ExportWriter {
    Jsonl(std::io::BufWriter<std::fs::File>),
    Parquet {
        sink: Box<Sink>,
        schema: SchemaRef,
    },
    Vortex {
        path: PathBuf,
        table: norn_cell::analytics::TableSchema,
        schema: SchemaRef,
        batches: Vec<datafusion::arrow::record_batch::RecordBatch>,
        buffered_bytes: usize,
        memory_limit: usize,
    },
}

fn export_arrow_schema(columns: &[Column]) -> SchemaRef {
    let mut fields = vec![
        Field::new("id", DataType::Utf8, false),
        Field::new("version", DataType::UInt64, false),
    ];
    fields.extend(
        columns
            .iter()
            .filter_map(|column| columnar::column_fields(column).into_iter().next()),
    );
    Arc::new(Schema::new(fields))
}

fn export_batch(
    schema: &SchemaRef,
    rows: &[Row],
    columns: &[Column],
) -> Outcome<datafusion::arrow::record_batch::RecordBatch> {
    let ids = StringArray::from_iter_values(rows.iter().map(|(id, _, _)| id.as_str()));
    let versions = UInt64Array::from_iter_values(rows.iter().map(|(_, version, _)| *version));
    let mut arrays: Vec<ArrayRef> = vec![Arc::new(ids), Arc::new(versions)];
    for (index, column) in columns.iter().enumerate() {
        let cells = rows
            .iter()
            .map(|(_, _, cells)| cells.get(index).unwrap_or(&Cell::Null))
            .collect::<Vec<_>>();
        arrays.extend(columnar::column_arrays(column, &cells)?.into_iter().take(1));
    }
    columnar::batch(schema, arrays)
}

impl ExportWriter {
    fn new(
        path: &Path,
        format: ExportFormat,
        table: &norn_cell::analytics::TableSchema,
        columns: &[Column],
        memory: usize,
    ) -> Outcome<Self> {
        match format {
            ExportFormat::Jsonl => Ok(Self::Jsonl(std::io::BufWriter::new(catalog::create_new(
                path,
            )?))),
            ExportFormat::Parquet => {
                let schema = export_arrow_schema(columns);
                Ok(Self::Parquet {
                    sink: Box::new(Sink::bounded(path, &schema, memory.saturating_div(4))?),
                    schema,
                })
            }
            ExportFormat::Vortex => {
                let schema = export_arrow_schema(columns);
                let mut exported_table = table.clone();
                exported_table.columns = columns.to_vec();
                Ok(Self::Vortex {
                    path: path.to_path_buf(),
                    table: exported_table,
                    schema,
                    batches: Vec::new(),
                    buffered_bytes: 0,
                    memory_limit: memory,
                })
            }
        }
    }

    fn write(&mut self, rows: &[Row], columns: &[Column]) -> Outcome<()> {
        match self {
            Self::Jsonl(out) => {
                for (id, version, values) in rows {
                    let mut object = serde_json::Map::new();
                    object.insert("id".to_owned(), serde_json::Value::String(id.clone()));
                    object.insert("version".to_owned(), serde_json::Value::from(*version));
                    for (column, cell) in columns.iter().zip(values) {
                        let value = match cell {
                            Cell::Null => serde_json::Value::Null,
                            Cell::Bool(flag) => serde_json::Value::Bool(*flag),
                            Cell::Dec(_) | Cell::Text(_) | Cell::Instant { .. } => {
                                serde_json::Value::String(cell.text().unwrap_or_default())
                            }
                        };
                        object.insert(column.id.clone(), value);
                    }
                    let line = serde_json::to_string(&object)
                        .map_err(|error| engine_error(error.to_string()))?;
                    writeln!(out, "{line}").map_err(|error| engine_error(error.to_string()))?;
                }
                Ok(())
            }
            Self::Parquet { sink, schema } => sink.write(&export_batch(schema, rows, columns)?),
            Self::Vortex {
                schema,
                batches,
                buffered_bytes,
                memory_limit,
                ..
            } => {
                let batch = export_batch(schema, rows, columns)?;
                *buffered_bytes = buffered_bytes.saturating_add(batch.get_array_memory_size());
                if *buffered_bytes > *memory_limit {
                    return Err(refusal(
                        EXHAUSTED,
                        "the vortex export exceeds the memory bound",
                    ));
                }
                batches.push(batch);
                Ok(())
            }
        }
    }

    fn finish(self) -> Outcome<()> {
        match self {
            Self::Jsonl(out) => out
                .into_inner()
                .map_err(|error| engine_error(error.to_string()))?
                .sync_all()
                .map_err(|error| engine_error(error.to_string())),
            Self::Parquet { sink, .. } => sink.finish().map(|_| ()),
            Self::Vortex {
                path,
                table,
                batches,
                ..
            } => crate::vortex::table::write_vortex_batches(&path, &table, &batches)
                .map(|_| ())
                .map_err(|error| engine_error(error.to_string())),
        }
    }
}
