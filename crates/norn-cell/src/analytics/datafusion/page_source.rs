//! `DataFusion` input plans for visible records at one pinned source snapshot.

use std::path::PathBuf;

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::prelude::{DataFrame, SessionContext, lit};

use super::super::{Source, TableSchema};
use super::query::mirror_snapshot;
use super::scan::{col, read_files};
use super::{Outcome, STALE, Tenant, UNSUPPORTED, catalog, dataset, df, mirror, refusal};

/// The pinned table and verified files for a page or export.
pub(super) struct Input {
    pub(super) table: TableSchema,
    files: Files,
}

enum Files {
    Mirror {
        files: Vec<PathBuf>,
        frontier: u64,
        scope: String,
        model: Option<String>,
        excluded: Vec<String>,
    },
    Dataset(dataset::Files),
}

impl Input {
    pub(super) fn open(tenant: &mut Tenant, source: &Source, pin: Option<&str>) -> Outcome<Self> {
        match source {
            Source::Mirror {
                world,
                table,
                frontier,
                scope,
                model,
                excluded,
            } => {
                let snapshot = mirror_snapshot(tenant, world, table, *frontier, pin)?;
                let files = snapshot
                    .segments
                    .iter()
                    .map(|segment| {
                        let path = catalog::confined(&segment.path, &tenant.dir)?;
                        tenant.verify(&path, &segment.sha256)?;
                        Ok(path)
                    })
                    .collect::<Outcome<Vec<_>>>()?;
                Ok(Self {
                    table: snapshot.schema,
                    files: Files::Mirror {
                        files,
                        frontier: *frontier,
                        scope: scope.clone(),
                        model: model.clone(),
                        excluded: excluded.clone(),
                    },
                })
            }
            Source::Dataset { table, load } => {
                let (table, mut files) = dataset::open_files(tenant, table, load)?;
                files.data = catalog::confined(&files.data, &tenant.dir)?;
                files.held = catalog::confined(&files.held, &tenant.dir)?;
                Ok(Self {
                    table,
                    files: Files::Dataset(files),
                })
            }
        }
    }

    pub(super) async fn frame(&self, ctx: &SessionContext) -> Outcome<DataFrame> {
        match &self.files {
            Files::Dataset(files) => {
                let data = read_files(ctx, std::slice::from_ref(&files.data)).await?;
                let held = read_files(ctx, std::slice::from_ref(&files.held)).await?;
                df(ctx.register_table("dataset_rows", data.into_view()))?;
                df(ctx.register_table("dataset_held", held.into_view()))?;
                df(ctx.sql(
                    r#"SELECT d.*, CAST(d.":row" AS VARCHAR) AS ":id", CAST(1 AS BIGINT UNSIGNED) AS ":v"
                       FROM dataset_rows d LEFT ANTI JOIN dataset_held h
                         ON d.":row" = h.":row" AND h.":holds" AND h.":rule" IS NOT NULL"#,
                ).await)
            }
            Files::Mirror {
                files,
                frontier,
                scope,
                model,
                excluded,
            } => {
                mirror_frame(
                    ctx,
                    &self.table,
                    files,
                    *frontier,
                    scope,
                    model.as_deref(),
                    excluded,
                )
                .await
            }
        }
    }
}

/// Each staged row closes at the following row's start in its segment;
/// any final open interval closes at the earliest start in the next segment
/// for that identity. Resolved intervals keep their stored in-segment bound.
const MIRROR_INTERVALS: &str = r#"
WITH positions AS (
    SELECT r.*,
           LEAD(":from") OVER (PARTITION BY ":id", ":seg" ORDER BY ":v", ":ord") AS ":next_row"
    FROM mirror_rows r
), starts AS (
    SELECT ":id", ":seg", MIN(":from") AS ":first"
    FROM mirror_rows
    GROUP BY ":id", ":seg"
), bounds AS (
    SELECT ":id", ":seg",
           LEAD(":first") OVER (PARTITION BY ":id" ORDER BY ":seg") AS ":next_seg"
    FROM starts
)
SELECT p.*, COALESCE(CASE WHEN p.":resolved" THEN p.":to" ELSE p.":next_row" END, b.":next_seg") AS ":end"
FROM positions p JOIN bounds b ON p.":id" = b.":id" AND p.":seg" = b.":seg"
"#;

async fn mirror_frame(
    ctx: &SessionContext,
    table: &TableSchema,
    files: &[PathBuf],
    frontier: u64,
    scope: &str,
    model: Option<&str>,
    excluded: &[String],
) -> Outcome<DataFrame> {
    if files.is_empty() {
        df(ctx.register_batch(
            "mirror_rows",
            RecordBatch::new_empty(mirror::segment_schema(table)),
        ))?;
        return df(ctx.table("mirror_rows").await);
    }
    let rows = read_files(ctx, files).await?;
    df(ctx.register_table("mirror_rows", rows.into_view()))?;
    let intervals = df(ctx.sql(MIRROR_INTERVALS).await)?;
    let population = df(intervals.filter(
        col(":tomb")
            .eq(lit(false))
            .and(col(":from").lt_eq(lit(frontier)))
            .and(col(":end").is_null().or(col(":end").gt(lit(frontier)))),
    ))?;
    let mismatched_scope = df(population.clone().filter(col(":scope").not_eq(lit(scope))))?;
    if df(mismatched_scope.count().await)? != 0 {
        return Err(refusal(STALE, "a row of another scope"));
    }
    if let Some(model) = model {
        let mismatched_model = df(population.clone().filter(col(":model").not_eq(lit(model))))?;
        if df(mismatched_model.count().await)? != 0 {
            return Err(refusal(UNSUPPORTED, "a version of another model"));
        }
    }
    if excluded.is_empty() {
        Ok(population)
    } else {
        df(population
            .filter(col(":id").in_list(excluded.iter().map(|id| lit(id.as_str())).collect(), true)))
    }
}
