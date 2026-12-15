use std::io::Write as _;
use std::path::{Path, PathBuf};

use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::ScalarValue;
use datafusion::logical_expr::{Cast, Expr, Like, SortExpr, lit};
use datafusion::prelude::{DataFrame, SessionContext};
use futures::StreamExt as _;

use super::catalog;
use super::ingest;
use super::query::mirror_snapshot;
use super::storage::{self, Sink, Tenant, col};
use super::values::{Cell, Dec};
use super::{
    EXHAUSTED, EXPORT_RESERVED, Engine, MAX_PAGE_ROWS, Outcome, STALE, UNSUPPORTED, df,
    engine_error, refusal,
};
use norn_cell::analytics::{
    Column, ColumnKind, ExportFormat, ExportRequest, PageClause, PageOp, PageOperand, PageRequest,
    PageResponse, PageRow, Source, TableSchema,
};

const MIRROR_INTERVALS: &str = r#"
WITH positions AS (
    SELECT r.*, LEAD(":from") OVER (PARTITION BY ":id", ":seg" ORDER BY ":v", ":ord") AS ":next_row"
    FROM mirror_rows r
), starts AS (
    SELECT ":id", ":seg", MIN(":from") AS ":first" FROM mirror_rows GROUP BY ":id", ":seg"
), bounds AS (
    SELECT ":id", ":seg", LEAD(":first") OVER (PARTITION BY ":id" ORDER BY ":seg") AS ":next_seg" FROM starts
)
SELECT p.*, COALESCE(CASE WHEN p.":resolved" THEN p.":to" ELSE p.":next_row" END, b.":next_seg") AS ":end"
FROM positions p JOIN bounds b ON p.":id" = b.":id" AND p.":seg" = b.":seg"
"#;

enum InputFiles {
    Mirror {
        files: Vec<PathBuf>,
        frontier: u64,
        scope: String,
        model: Option<String>,
        excluded: Vec<String>,
    },
    Dataset(ingest::Files),
}

struct Input {
    table: TableSchema,
    source: InputFiles,
}

impl Input {
    fn open(tenant: &mut Tenant, source: &Source, pin: Option<&str>) -> Outcome<Self> {
        match source {
            Source::Mirror {
                world,
                table,
                frontier,
                scope,
                model,
                excluded,
            } => {
                let snap = mirror_snapshot(tenant, world, table, *frontier, pin)?;
                let files = snap
                    .segments
                    .iter()
                    .map(|s| {
                        let path = catalog::confined(&s.path, &tenant.dir)?;
                        tenant.verify(&path, &s.sha256)?;
                        Ok(path)
                    })
                    .collect::<Outcome<Vec<_>>>()?;
                Ok(Self {
                    table: snap.schema,
                    source: InputFiles::Mirror {
                        files,
                        frontier: *frontier,
                        scope: scope.clone(),
                        model: model.clone(),
                        excluded: excluded.clone(),
                    },
                })
            }
            Source::Dataset { table, load } => {
                let (table, mut files) = ingest::open_files(tenant, table, load)?;
                files.data = catalog::confined(&files.data, &tenant.dir)?;
                files.held = catalog::confined(&files.held, &tenant.dir)?;
                Ok(Self {
                    table,
                    source: InputFiles::Dataset(files),
                })
            }
        }
    }

    async fn frame(&self, ctx: &SessionContext) -> Outcome<DataFrame> {
        match &self.source {
            InputFiles::Dataset(files) => {
                let data = storage::read_parquet(ctx, std::slice::from_ref(&files.data)).await?;
                let held = storage::read_parquet(ctx, std::slice::from_ref(&files.held)).await?;
                df(ctx.register_table("dataset_rows", data.into_view()))?;
                df(ctx.register_table("dataset_held", held.into_view()))?;
                df(ctx.sql(r#"SELECT d.*, CAST(d.":row" AS VARCHAR) AS ":id", CAST(1 AS BIGINT UNSIGNED) AS ":v" FROM dataset_rows d LEFT ANTI JOIN dataset_held h ON d.":row" = h.":row" AND h.":holds" AND h.":rule" IS NOT NULL"#).await)
            }
            InputFiles::Mirror {
                files,
                frontier,
                scope,
                model,
                excluded,
            } => {
                if files.is_empty() {
                    df(ctx.register_batch(
                        "mirror_rows",
                        RecordBatch::new_empty(storage::segment_schema(&self.table)),
                    ))?;
                    return df(ctx.table("mirror_rows").await);
                }
                let rows = storage::read_parquet(ctx, files).await?;
                df(ctx.register_table("mirror_rows", rows.into_view()))?;
                let pop = df(df(ctx.sql(MIRROR_INTERVALS).await)?.filter(
                    col(":tomb")
                        .eq(lit(false))
                        .and(col(":from").lt_eq(lit(*frontier)))
                        .and(col(":end").is_null().or(col(":end").gt(lit(*frontier)))),
                ))?;
                if df(df(pop
                    .clone()
                    .filter(col(":scope").not_eq(lit(scope.as_str()))))?
                .count()
                .await)?
                    != 0
                {
                    return Err(refusal(STALE, "a row of another scope"));
                }
                if let Some(model) = model
                    && df(df(pop
                        .clone()
                        .filter(col(":model").not_eq(lit(model.as_str()))))?
                    .count()
                    .await)?
                        != 0
                {
                    return Err(refusal(UNSUPPORTED, "a version of another model"));
                }
                if excluded.is_empty() {
                    Ok(pop)
                } else {
                    df(pop.filter(
                        col(":id")
                            .in_list(excluded.iter().map(|id| lit(id.as_str())).collect(), true),
                    ))
                }
            }
        }
    }
}

fn find_col<'a>(table: &'a TableSchema, name: &str) -> Outcome<&'a Column> {
    table
        .columns
        .iter()
        .find(|c| c.id == name)
        .ok_or_else(|| refusal(UNSUPPORTED, format!("no column {name}")))
}

fn ordering_cols(c: &Column) -> Vec<Expr> {
    if matches!(c.kind, ColumnKind::Timestamp | ColumnKind::Date) {
        vec![col(&format!("{}:t", c.id)), col(&format!("{}:n", c.id))]
    } else {
        vec![col(&c.id)]
    }
}

fn comparison(c: &Column, op: &PageOperand) -> Outcome<(Expr, Expr, Expr)> {
    let bad = || {
        refusal(
            "analytics.invalid",
            format!("{} does not compare as asked", c.id),
        )
    };
    let sc = |lhs: Expr, rhs: Expr| {
        (
            lhs.clone().eq(rhs.clone()),
            lhs.clone().lt(rhs.clone()),
            lhs.gt(rhs),
        )
    };
    let val = col(&c.id);
    Ok(match (c.kind, op) {
        (ColumnKind::Text | ColumnKind::Opaque, PageOperand::Text(t)) => sc(val, lit(t.as_str())),
        (ColumnKind::Boolean, PageOperand::Bool(b)) => sc(val, lit(*b)),
        (ColumnKind::Integer | ColumnKind::Decimal { .. }, PageOperand::Number(t)) => {
            let text = norn_ir::Decimal::parse(t).map_err(|_e| bad())?.canonical();
            let scale = u32::try_from(text.split_once('.').map_or(0, |(_, f)| f.len()))
                .map_err(|_e| bad())?;
            let lit_dec = Dec::parse_at(&text, scale).map_err(|_e| bad())?;
            let col_scale = match c.kind {
                ColumnKind::Decimal { scale } => scale,
                ColumnKind::Integer
                | ColumnKind::Boolean
                | ColumnKind::Text
                | ColumnKind::Opaque
                | ColumnKind::Date
                | ColumnKind::Timestamp => 0,
            };
            let exact = DataType::Decimal256(
                76,
                i8::try_from(col_scale.max(lit_dec.s)).map_err(|_e| bad())?,
            );
            let cast = |e| Expr::Cast(Cast::new(Box::new(e), exact.clone()));
            let ls = i8::try_from(lit_dec.s).map_err(|_e| bad())?;
            sc(
                cast(val),
                cast(lit(ScalarValue::Decimal128(Some(lit_dec.m), 38, ls))),
            )
        }
        (ColumnKind::Timestamp | ColumnKind::Date, PageOperand::Instant { secs, nanos }) => {
            let (teq, tlt, tgt) = sc(col(&format!("{}:t", c.id)), lit(*secs));
            let cn = Expr::Cast(Cast::new(
                Box::new(col(&format!("{}:n", c.id))),
                DataType::Int64,
            ));
            let (neq, nlt, ngt) = sc(cn, lit(i64::from(*nanos)));
            (
                teq.clone().and(neq),
                tlt.or(teq.clone().and(nlt)),
                tgt.or(teq.and(ngt)),
            )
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
        ) => return Err(bad()),
    })
}

fn filter_expr(table: &TableSchema, clause: &PageClause) -> Outcome<Expr> {
    let col_meta = find_col(table, &clause.column)?;
    let bad = || {
        refusal(
            "analytics.invalid",
            format!("{} does not compare as asked", col_meta.id),
        )
    };
    let present = ordering_cols(col_meta)
        .into_iter()
        .map(Expr::is_not_null)
        .reduce(Expr::and)
        .unwrap_or_else(|| lit(false));
    let res = match (clause.op, clause.operands.as_slice()) {
        (PageOp::Empty, _) => return Ok(!present),
        (PageOp::Present, _) => return Ok(present),
        (PageOp::Contains | PageOp::Prefix, [PageOperand::Text(needle)])
            if col_meta.kind == ColumnKind::Text =>
        {
            let mut pat = String::from(if clause.op == PageOp::Contains {
                "%"
            } else {
                ""
            });
            for ch in needle.chars() {
                if matches!(ch, '%' | '_' | '\\') {
                    pat.push('\\');
                }
                pat.push(ch);
            }
            pat.push('%');
            Expr::Like(Like::new(
                false,
                Box::new(col(&col_meta.id)),
                Box::new(lit(pat)),
                None,
                false,
            ))
        }
        (PageOp::Between, [lo, hi]) => {
            let ((leq, _, lgt), (heq, hlt, _)) =
                (comparison(col_meta, lo)?, comparison(col_meta, hi)?);
            leq.or(lgt).and(heq.or(hlt))
        }
        (PageOp::In, [_, ..]) => clause
            .operands
            .iter()
            .map(|o| comparison(col_meta, o).map(|(eq, _, _)| eq))
            .collect::<Outcome<Vec<_>>>()?
            .into_iter()
            .reduce(Expr::or)
            .unwrap_or_else(|| lit(false)),
        (PageOp::Eq | PageOp::Ne | PageOp::Lt | PageOp::Lte | PageOp::Gt | PageOp::Gte, [op]) => {
            let (eq, lt, gt) = comparison(col_meta, op)?;
            match clause.op {
                PageOp::Eq => eq,
                PageOp::Ne => !eq,
                PageOp::Lt => lt,
                PageOp::Lte => lt.or(eq),
                PageOp::Gt => gt,
                PageOp::Gte => gt.or(eq),
                PageOp::Between
                | PageOp::In
                | PageOp::Contains
                | PageOp::Prefix
                | PageOp::Empty
                | PageOp::Present => return Err(bad()),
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
        ) => return Err(bad()),
    };
    Ok(present.and(res))
}

fn projection(columns: &[Column]) -> Vec<Expr> {
    let mut out = vec![col(":id"), col(":v")];
    out.extend(
        columns
            .iter()
            .flat_map(storage::column_fields)
            .map(|f| col(f.name())),
    );
    out
}

fn decode(batch: &RecordBatch, columns: &[Column]) -> Outcome<Vec<(String, u64, Vec<Cell>)>> {
    let (ids, vers) = (storage::named(batch, ":id")?, storage::named(batch, ":v")?);
    let cols = columns
        .iter()
        .map(|c| storage::column_cells(batch, c))
        .collect::<Outcome<Vec<_>>>()?;
    let miss = || engine_error("a record is missing its identity or version");
    (0..batch.num_rows())
        .map(|r| {
            Ok((
                storage::text_at(ids.as_ref(), r).ok_or_else(miss)?,
                storage::u64_at(vers.as_ref(), r).ok_or_else(miss)?,
                cols.iter()
                    .map(|c| c.get(r).cloned().unwrap_or(Cell::Null))
                    .collect(),
            ))
        })
        .collect()
}

pub(super) fn page(
    engine: &Engine,
    tenant: &mut Tenant,
    req: &PageRequest,
) -> Outcome<PageResponse> {
    let input = Input::open(tenant, &req.source, req.model_pin.as_deref())?;
    let ctx = storage::context(
        tenant,
        usize::try_from(engine.settings.threads).unwrap_or(1),
    );
    let columns = &input.table.columns;
    let clauses = req
        .filters
        .iter()
        .map(|c| filter_expr(&input.table, c))
        .collect::<Outcome<Vec<_>>>()?;
    let mut ordering: Vec<SortExpr> = Vec::new();
    for key in &req.sort {
        let c = find_col(&input.table, &key.column)?;
        if c.kind == ColumnKind::Opaque {
            return Err(refusal(UNSUPPORTED, format!("{} has no order", c.id)));
        }
        ordering.extend(
            ordering_cols(c)
                .into_iter()
                // norn-guard: allow-perf-antipattern — DataFusion Expr::sort builder, not Vec::sort
                .map(|e| e.sort(!key.descending, false)),
        );
    }
    ordering.push(col(":id").sort(true, false));
    storage::run(async {
        let mut frame = input.frame(&ctx).await?;
        if !req.ids.is_empty() {
            frame = df(frame.filter(
                col(":id").in_list(req.ids.iter().map(|id| lit(id.as_str())).collect(), false),
            ))?;
        }
        if let Some(pred) = clauses.into_iter().reduce(Expr::and) {
            frame = df(frame.filter(pred))?;
        }
        let total = u64::try_from(df(frame.clone().count().await)?).unwrap_or(u64::MAX);
        let mut rows = Vec::new();
        if total > req.offset && req.limit > 0 {
            let (offset, limit) = (
                usize::try_from(req.offset).unwrap_or(usize::MAX),
                usize::try_from(req.limit.min(MAX_PAGE_ROWS)).unwrap_or(0),
            );
            let frame = df(df(df(frame.sort(ordering))?.limit(offset, Some(limit)))?
                .select(projection(columns)))?;
            let mut stream = df(frame.execute_stream().await)?;
            let mut retained = 0_usize;
            while let Some(rec) = stream.next().await {
                let rec = df(rec)?;
                retained = retained.saturating_add(rec.get_array_memory_size());
                if retained > engine.memory {
                    return Err(refusal(EXHAUSTED, "a page exceeds the memory bound"));
                }
                for (id, version, values) in decode(&rec, columns)? {
                    let values = columns
                        .iter()
                        .zip(values)
                        .filter_map(|(c, v)| v.present(c.kind).map(|p| (c.id.clone(), p)))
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

pub(super) fn export(
    engine: &Engine,
    tenant: &mut Tenant,
    req: &ExportRequest,
    scratch: &Path,
) -> Outcome<PathBuf> {
    let input = Input::open(tenant, &req.source, req.model_pin.as_deref())?;
    let columns = req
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
            find_col(&input.table, id).cloned()
        })
        .collect::<Outcome<Vec<_>>>()?;
    let ext = match req.format {
        ExportFormat::Parquet => "parquet",
        ExportFormat::Jsonl => "jsonl",
        ExportFormat::Vortex => return Err(refusal(UNSUPPORTED, "vortex export is not supported")),
    };
    let path = scratch.join(format!("export-{}.{ext}", catalog::unique_suffix()));
    let ctx = storage::context(
        tenant,
        usize::try_from(engine.settings.threads).unwrap_or(1),
    );
    let written = storage::run(async {
        let sorted = df(input
            .frame(&ctx)
            .await?
            .sort(vec![col(":id").sort(true, false)]))?;
        match req.format {
            ExportFormat::Parquet => {
                let mut exprs = vec![col(":id").alias("id"), col(":v").alias("version")];
                exprs.extend(columns.iter().map(|c| col(&c.id)));
                let frame = df(sorted.select(exprs))?;
                let schema = std::sync::Arc::new(frame.schema().as_arrow().clone());
                let mut stream = df(frame.execute_stream().await)?;
                let mut sink = Sink::bounded(&path, &schema, engine.memory.saturating_div(4))?;
                while let Some(rec) = stream.next().await {
                    sink.write(&df(rec)?)?;
                }
                let _rows = sink.finish()?;
                Ok(())
            }
            ExportFormat::Jsonl => {
                write_jsonl(&path, df(sorted.select(projection(&columns)))?, &columns).await
            }
            ExportFormat::Vortex => Err(refusal(UNSUPPORTED, "vortex export is not supported")),
        }
    });
    if let Err(err) = written {
        let _rm = std::fs::remove_file(&path);
        return Err(err);
    }
    Ok(path)
}

async fn write_jsonl(path: &Path, frame: DataFrame, columns: &[Column]) -> Outcome<()> {
    let mut stream = df(frame.execute_stream().await)?;
    let mut out = std::io::BufWriter::new(catalog::create_new(path)?);
    while let Some(rec) = stream.next().await {
        for (id, version, values) in decode(&df(rec)?, columns)? {
            let mut obj = serde_json::Map::new();
            obj.insert("id".to_owned(), serde_json::Value::String(id));
            obj.insert("version".to_owned(), serde_json::Value::from(version));
            for (c, cell) in columns.iter().zip(values) {
                obj.insert(
                    c.id.clone(),
                    match cell {
                        Cell::Null => serde_json::Value::Null,
                        Cell::Bool(b) => serde_json::Value::Bool(b),
                        Cell::Dec(_) | Cell::Text(_) | Cell::Instant { .. } => {
                            serde_json::Value::String(cell.text().unwrap_or_default())
                        }
                    },
                );
            }
            writeln!(
                out,
                "{}",
                serde_json::to_string(&obj).map_err(|e| engine_error(e.to_string()))?
            )
            .map_err(|e| engine_error(e.to_string()))?;
        }
    }
    out.into_inner()
        .map_err(|e| engine_error(e.to_string()))?
        .sync_all()
        .map_err(|e| engine_error(e.to_string()))
}
