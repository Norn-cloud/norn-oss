#![doc = " Elastic bounded fan-out coordinator and deterministic partial-aggregate merger"]
#![doc = " with partition-ID retry deduplication and fail-closed partial failure semantics."]

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use datafusion::arrow::record_batch::RecordBatch;
use datafusion::object_store::ObjectStore;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::arrow_conv::{i64_at, text_at};

use super::RemoteLakeError;
use super::executor::{
    FormatAdapter, ParquetFormatAdapter, RemoteLakeExecutor, RemoteQueryBudget,
    validate_single_table_query_ast, validate_sql_ident, validate_sql_predicate_clause,
};
use super::manifest::{RemoteLakeManifest, RemoteSegment};
use super::verified_store::{RemoteIoSnapshot, VerifiedRangeCache};

const PARTITION_TABLE_NAME: &str = "__norn_part";

#[doc = " Decomposable aggregate operation eligible for parallel partition fan-out."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DecomposableAgg {
    #[doc = " Total row count (`COUNT(*)`)."]
    Count,
    #[doc = " Exact 64-bit signed integer sum (`SUM(column)`)."]
    SumInt64 {
        #[doc = " Target column name."]
        column: String,
    },
    #[doc = " Exact 64-bit signed integer minimum (`MIN(column)`)."]
    MinInt64 {
        #[doc = " Target column name."]
        column: String,
    },
    #[doc = " Exact 64-bit signed integer maximum (`MAX(column)`)."]
    MaxInt64 {
        #[doc = " Target column name."]
        column: String,
    },
}

impl DecomposableAgg {
    fn validate(&self) -> Result<(), RemoteLakeError> {
        match self {
            Self::Count => Ok(()),
            Self::SumInt64 { column } | Self::MinInt64 { column } | Self::MaxInt64 { column } => {
                validate_sql_ident("column", column)
            }
        }
    }

    fn sql_expr(&self) -> String {
        match self {
            Self::Count => "COUNT(*)".to_owned(),
            Self::SumInt64 { column } => format!("SUM(\"{column}\")"),
            Self::MinInt64 { column } => format!("MIN(\"{column}\")"),
            Self::MaxInt64 { column } => format!("MAX(\"{column}\")"),
        }
    }

    const fn identity_value(&self) -> AggValue {
        match self {
            Self::Count => AggValue::Count { value: 0 },
            Self::SumInt64 { .. } => AggValue::SumInt64 { value: None },
            Self::MinInt64 { .. } => AggValue::MinInt64 { value: None },
            Self::MaxInt64 { .. } => AggValue::MaxInt64 { value: None },
        }
    }

    fn value_from_i64(&self, raw: Option<i64>) -> Result<AggValue, RemoteLakeError> {
        match self {
            Self::Count => {
                let count = match raw {
                    Some(v) => u64::try_from(v).map_err(|_err| {
                        RemoteLakeError::FanOut(format!("negative COUNT partial value: {v}"))
                    })?,
                    None => 0,
                };
                Ok(AggValue::Count { value: count })
            }
            Self::SumInt64 { .. } => Ok(AggValue::SumInt64 { value: raw }),
            Self::MinInt64 { .. } => Ok(AggValue::MinInt64 { value: raw }),
            Self::MaxInt64 { .. } => Ok(AggValue::MaxInt64 { value: raw }),
        }
    }

    const fn matches_value(&self, value: AggValue) -> bool {
        matches!(
            (self, value),
            (Self::Count, AggValue::Count { .. })
                | (Self::SumInt64 { .. }, AggValue::SumInt64 { .. })
                | (Self::MinInt64 { .. }, AggValue::MinInt64 { .. })
                | (Self::MaxInt64 { .. }, AggValue::MaxInt64 { .. })
        )
    }
}

#[doc = " Complete decomposable aggregate query dispatched by [`FanOutCoordinator`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanOutAggQuery {
    #[doc = " Decomposable aggregate operation."]
    pub agg: DecomposableAgg,
    #[doc = " Optional grouping column name (`GROUP BY`)."]
    pub group_by: Option<String>,
    #[doc = " Optional read-only SQL `WHERE` predicate applied per partition."]
    pub filter_sql: Option<String>,
}

impl FanOutAggQuery {
    #[doc = " Construct an ungrouped [`FanOutAggQuery`]."]
    #[must_use]
    pub const fn new(agg: DecomposableAgg) -> Self {
        Self {
            agg,
            group_by: None,
            filter_sql: None,
        }
    }

    #[doc = " Attach a `GROUP BY` column."]
    #[must_use]
    pub fn with_group_by(mut self, column: impl Into<String>) -> Self {
        self.group_by = Some(column.into());
        self
    }

    #[doc = " Attach an optional read-only SQL `WHERE` filter."]
    #[must_use]
    pub fn with_filter_sql(mut self, predicate: impl Into<String>) -> Self {
        self.filter_sql = Some(predicate.into());
        self
    }

    fn validate(&self) -> Result<(), RemoteLakeError> {
        self.agg.validate()?;
        if let Some(col) = &self.group_by {
            validate_sql_ident("group_by", col)?;
        }
        if let Some(pred) = &self.filter_sql
            && !pred.trim().is_empty()
        {
            validate_sql_predicate_clause("filter_sql", pred)?;
        }
        Ok(())
    }

    fn build_sql(&self) -> Result<String, RemoteLakeError> {
        self.validate()?;
        let where_clause = match &self.filter_sql {
            Some(pred) if !pred.trim().is_empty() => format!(" WHERE ({pred})"),
            Some(_) | None => String::new(),
        };
        let agg_expr = self.agg.sql_expr();
        let sql = match &self.group_by {
            Some(group_col) => format!(
                "SELECT CAST(\"{group_col}\" AS VARCHAR) AS __grp, \
                 CAST({agg_expr} AS BIGINT) AS __agg \
                 FROM \"{PARTITION_TABLE_NAME}\"{where_clause} \
                 GROUP BY \"{group_col}\""
            ),
            None => format!(
                "SELECT CAST({agg_expr} AS BIGINT) AS __agg \
                 FROM \"{PARTITION_TABLE_NAME}\"{where_clause}"
            ),
        };
        validate_single_table_query_ast("fanout_sql", &sql, PARTITION_TABLE_NAME)?;
        Ok(sql)
    }
}

#[doc = " Scalar aggregate bucket value for one group key."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AggValue {
    #[doc = " Exact unsigned row count."]
    Count {
        #[doc = " Row count."]
        value: u64,
    },
    #[doc = " Exact signed integer sum (`None` when all values are null or empty)."]
    SumInt64 {
        #[doc = " Sum value."]
        value: Option<i64>,
    },
    #[doc = " Exact signed integer minimum (`None` when all values are null or empty)."]
    MinInt64 {
        #[doc = " Minimum value."]
        value: Option<i64>,
    },
    #[doc = " Exact signed integer maximum (`None` when all values are null or empty)."]
    MaxInt64 {
        #[doc = " Maximum value."]
        value: Option<i64>,
    },
}

impl AggValue {
    fn combine(self, other: Self) -> Result<Self, RemoteLakeError> {
        match (self, other) {
            (Self::Count { value: a }, Self::Count { value: b }) => {
                let sum = a.checked_add(b).ok_or_else(|| {
                    RemoteLakeError::FanOut("`COUNT` overflow while merging partials".to_owned())
                })?;
                Ok(Self::Count { value: sum })
            }
            (Self::SumInt64 { value: a }, Self::SumInt64 { value: b }) => {
                let merged = match (a, b) {
                    (Some(x), Some(y)) => Some(x.checked_add(y).ok_or_else(|| {
                        RemoteLakeError::FanOut(
                            "`SUM(i64)` overflow while merging partials".to_owned(),
                        )
                    })?),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                };
                Ok(Self::SumInt64 { value: merged })
            }
            (Self::MinInt64 { value: a }, Self::MinInt64 { value: b }) => {
                let merged = match (a, b) {
                    (Some(x), Some(y)) => Some(x.min(y)),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                };
                Ok(Self::MinInt64 { value: merged })
            }
            (Self::MaxInt64 { value: a }, Self::MaxInt64 { value: b }) => {
                let merged = match (a, b) {
                    (Some(x), Some(y)) => Some(x.max(y)),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                };
                Ok(Self::MaxInt64 { value: merged })
            }
            (left, right) => Err(RemoteLakeError::FanOut(format!(
                "incompatible partial aggregate kinds: {left:?} vs {right:?}"
            ))),
        }
    }
}

#[doc = " One deterministic work unit assigned to a fan-out worker."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionTask {
    #[doc = " Stable zero-based partition identifier used to deduplicate retried executions."]
    pub partition_id: u32,
    #[doc = " Manifest-verified segments owned exclusively by this partition."]
    pub segments: Vec<RemoteSegment>,
}

#[doc = " Partial aggregate computed by one partition worker."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialAggregate {
    #[doc = " Stable partition identifier."]
    pub partition_id: u32,
    #[doc = " Aggregate operation computed by this partition."]
    pub agg: DecomposableAgg,
    #[doc = " Optional grouping column name."]
    pub group_by: Option<String>,
    #[doc = " Per-group partial values (`None` key for ungrouped aggregates)."]
    pub groups: BTreeMap<Option<String>, AggValue>,
    #[doc = " Remote I/O telemetry captured while executing this partition."]
    pub telemetry: RemoteIoSnapshot,
}

#[doc = " Deterministically merged aggregate across all deduplicated partitions."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedAggregate {
    #[doc = " Aggregate operation."]
    pub agg: DecomposableAgg,
    #[doc = " Optional grouping column name."]
    pub group_by: Option<String>,
    #[doc = " Merged aggregate values per group key in canonical sorted order."]
    pub groups: BTreeMap<Option<String>, AggValue>,
    #[doc = " Sorted list of distinct partition IDs included in this merge."]
    pub merged_partitions: Vec<u32>,
    #[doc = " Number of duplicate retried `partition_id` partials deduplicated."]
    pub deduplicated_retries: u64,
    #[doc = " Combined remote I/O telemetry across all merged partitions."]
    pub telemetry: RemoteIoSnapshot,
}

#[doc = " Deterministically partition `segments` across at most `max_partitions` non-empty"]
#[doc = " [`PartitionTask`]s so each segment appears in exactly one partition."]
#[must_use]
pub fn partition_segments(segments: &[RemoteSegment], max_partitions: u32) -> Vec<PartitionTask> {
    if segments.is_empty() {
        return Vec::new();
    }
    let count = usize::try_from(max_partitions.max(1))
        .unwrap_or(1)
        .min(segments.len());
    let base = segments.len().checked_div(count).unwrap_or(1);
    let remainder = segments.len().checked_rem(count).unwrap_or(0);
    let mut tasks = Vec::with_capacity(count);
    let mut offset = 0_usize;
    for idx in 0..count {
        let extra = usize::from(idx < remainder);
        let size = base.saturating_add(extra);
        let end = offset.saturating_add(size).min(segments.len());
        let slice = segments.get(offset..end).unwrap_or_default();
        tasks.push(PartitionTask {
            partition_id: u32::try_from(idx).unwrap_or(u32::MAX),
            segments: slice.to_vec(),
        });
        offset = end;
    }
    tasks
}

#[doc = " Deterministically merge `partials`, deduplicating retried `partition_id`s so retried"]
#[doc = " workers never double-count. Fails closed if `partials` is empty, mismatched, or if a"]
#[doc = " retried `partition_id` reports conflicting partial values."]
pub fn merge_partials(partials: &[PartialAggregate]) -> Result<MergedAggregate, RemoteLakeError> {
    let Some(first) = partials.first() else {
        return Err(RemoteLakeError::FanOut(
            "cannot merge empty partial aggregates".to_owned(),
        ));
    };
    let mut unique: BTreeMap<u32, &PartialAggregate> = BTreeMap::new();
    let mut deduplicated_retries = 0_u64;
    for partial in partials {
        if partial.agg != first.agg || partial.group_by != first.group_by {
            return Err(RemoteLakeError::FanOut(format!(
                "partial partition {} does not match aggregate specification",
                partial.partition_id
            )));
        }
        for (group_key, value) in &partial.groups {
            if first.group_by.is_none() && group_key.is_some() {
                return Err(RemoteLakeError::FanOut(format!(
                    "ungrouped partial partition {} contains unexpected group key",
                    partial.partition_id
                )));
            }
            if !first.agg.matches_value(*value) {
                return Err(RemoteLakeError::FanOut(format!(
                    "partial partition {} contains incompatible aggregate value {value:?}",
                    partial.partition_id
                )));
            }
        }
        if let Some(existing) = unique.get(&partial.partition_id) {
            if existing.groups != partial.groups {
                return Err(RemoteLakeError::FanOut(format!(
                    "retried partition {} produced conflicting partial aggregate",
                    partial.partition_id
                )));
            }
            deduplicated_retries = deduplicated_retries.saturating_add(1);
        } else {
            unique.insert(partial.partition_id, partial);
        }
    }

    let mut merged_groups: BTreeMap<Option<String>, AggValue> = BTreeMap::new();
    let mut merged_partitions = Vec::with_capacity(unique.len());
    let mut telemetry = RemoteIoSnapshot::default();
    for (&partition_id, partial) in &unique {
        merged_partitions.push(partition_id);
        telemetry = telemetry.saturating_add(partial.telemetry);
        for (group_key, &value) in &partial.groups {
            if let Some(acc) = merged_groups.get_mut(group_key) {
                *acc = acc.combine(value)?;
            } else {
                merged_groups.insert(group_key.clone(), value);
            }
        }
    }
    if first.group_by.is_none() && merged_groups.is_empty() {
        merged_groups.insert(None, first.agg.identity_value());
    }
    Ok(MergedAggregate {
        agg: first.agg.clone(),
        group_by: first.group_by.clone(),
        groups: merged_groups,
        merged_partitions,
        deduplicated_retries,
        telemetry,
    })
}

#[doc = " Bounded concurrent fan-out coordinator executing decomposable aggregates across"]
#[doc = " manifest-partitioned [`RemoteLakeExecutor`] workers."]
pub struct FanOutCoordinator {
    inner_store: Arc<dyn ObjectStore>,
    cache: Arc<VerifiedRangeCache>,
    budget: RemoteQueryBudget,
    format_adapter: Arc<dyn FormatAdapter>,
}

impl fmt::Debug for FanOutCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FanOutCoordinator")
            .field("budget", &self.budget)
            .field("format", &self.format_adapter.format_name())
            .finish_non_exhaustive()
    }
}

impl FanOutCoordinator {
    #[doc = " Construct a [`FanOutCoordinator`] backed by [`ParquetFormatAdapter`]."]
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

    #[doc = " Construct a [`FanOutCoordinator`] with a custom [`FormatAdapter`]."]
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
        })
    }

    #[doc = " Partition `manifest`'s segments across at most `budget.max_concurrency` concurrent"]
    #[doc = " bounded workers, execute each partition, and deterministically merge the partials."]
    #[doc = ""]
    #[doc = " Fails closed if ANY partition errors, times out, or fails integrity verification —"]
    #[doc = " never returning incomplete aggregates."]
    pub async fn execute(
        &self,
        manifest: &RemoteLakeManifest,
        query: &FanOutAggQuery,
    ) -> Result<MergedAggregate, RemoteLakeError> {
        manifest.validate()?;
        query.validate()?;
        let tasks = partition_segments(&manifest.segments, self.budget.max_concurrency);
        if tasks.is_empty() {
            return Err(RemoteLakeError::InvalidInput(
                "manifest contains no segments for fan-out execution".to_owned(),
            ));
        }

        let concurrency = usize::try_from(self.budget.max_concurrency.max(1)).unwrap_or(1);
        let semaphore = Arc::new(Semaphore::new(concurrency));
        let sql: Arc<str> = Arc::from(query.build_sql()?);
        let mut handles = Vec::with_capacity(tasks.len());

        for task in tasks {
            let partition_id = task.partition_id;
            let part_manifest = RemoteLakeManifest {
                segments: task.segments,
                ..manifest.clone()
            };
            let permit_pool = Arc::clone(&semaphore);
            let input = WorkerInput {
                partition_id,
                store: Arc::clone(&self.inner_store),
                cache: Arc::clone(&self.cache),
                adapter: Arc::clone(&self.format_adapter),
                budget: self.budget,
                part_manifest,
                query: query.clone(),
                sql: Arc::clone(&sql),
            };
            let handle = tokio::spawn(Box::pin(async move {
                let _permit = permit_pool.acquire_owned().await.map_err(|err| {
                    RemoteLakeError::FanOut(format!(
                        "partition {partition_id} semaphore closed: {err}"
                    ))
                })?;
                run_partition_worker(input).await
            }));
            handles.push((partition_id, handle));
        }

        let partials = collect_all_or_fail_closed(handles).await?;
        merge_partials(&partials)
    }
}

struct WorkerInput {
    partition_id: u32,
    store: Arc<dyn ObjectStore>,
    cache: Arc<VerifiedRangeCache>,
    adapter: Arc<dyn FormatAdapter>,
    budget: RemoteQueryBudget,
    part_manifest: RemoteLakeManifest,
    query: FanOutAggQuery,
    sql: Arc<str>,
}

async fn run_partition_worker(input: WorkerInput) -> Result<PartialAggregate, RemoteLakeError> {
    let worker_budget = RemoteQueryBudget {
        max_concurrency: 1,
        ..input.budget
    };
    let executor = RemoteLakeExecutor::with_format_adapter(
        input.store,
        input.cache,
        worker_budget,
        input.adapter,
    )?;
    let result = executor
        .execute_sql(&input.part_manifest, PARTITION_TABLE_NAME, &input.sql)
        .await?;
    let groups = decode_partial_batches(
        &input.query.agg,
        input.query.group_by.is_some(),
        &result.batches,
    )?;
    Ok(PartialAggregate {
        partition_id: input.partition_id,
        agg: input.query.agg,
        group_by: input.query.group_by,
        groups,
        telemetry: result.telemetry,
    })
}

async fn collect_all_or_fail_closed(
    handles: Vec<(
        u32,
        tokio::task::JoinHandle<Result<PartialAggregate, RemoteLakeError>>,
    )>,
) -> Result<Vec<PartialAggregate>, RemoteLakeError> {
    let mut partials = Vec::with_capacity(handles.len());
    let mut iter = handles.into_iter();
    while let Some((partition_id, handle)) = iter.next() {
        match handle.await {
            Ok(Ok(partial)) => partials.push(partial),
            Ok(Err(err)) => {
                for (_, remaining) in iter {
                    remaining.abort();
                }
                return Err(err);
            }
            Err(join_err) => {
                for (_, remaining) in iter {
                    remaining.abort();
                }
                return Err(RemoteLakeError::FanOut(format!(
                    "partition {partition_id} worker failed: {join_err}"
                )));
            }
        }
    }
    Ok(partials)
}

fn decode_partial_batches(
    agg: &DecomposableAgg,
    grouped: bool,
    batches: &[RecordBatch],
) -> Result<BTreeMap<Option<String>, AggValue>, RemoteLakeError> {
    let mut groups: BTreeMap<Option<String>, AggValue> = BTreeMap::new();
    for batch in batches {
        for row in 0..batch.num_rows() {
            let (group_key, raw_agg) = if grouped {
                let grp_col = batch.column_by_name("__grp").ok_or_else(|| {
                    RemoteLakeError::FanOut("missing `__grp` column in partial batch".to_owned())
                })?;
                let agg_col = batch.column_by_name("__agg").ok_or_else(|| {
                    RemoteLakeError::FanOut("missing `__agg` column in partial batch".to_owned())
                })?;
                (
                    text_at(grp_col.as_ref(), row),
                    i64_at(agg_col.as_ref(), row),
                )
            } else {
                let agg_col = batch.column_by_name("__agg").ok_or_else(|| {
                    RemoteLakeError::FanOut("missing `__agg` column in partial batch".to_owned())
                })?;
                (None, i64_at(agg_col.as_ref(), row))
            };
            let val = agg.value_from_i64(raw_agg)?;
            if let Some(acc) = groups.get_mut(&group_key) {
                *acc = acc.combine(val)?;
            } else {
                groups.insert(group_key, val);
            }
        }
    }
    if !grouped && groups.is_empty() {
        groups.insert(None, agg.identity_value());
    }
    Ok(groups)
}
