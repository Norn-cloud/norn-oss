//! Zero-copy bridge from governed Arrow snapshot slices into the borrowed
//! columnar views of `norn_projections::columnar`, so one clearance-filtered
//! snapshot feeds forecasting, lexicographic planning and OCEL discovery.
//!
//! `Int64`, millisecond timestamp, `Float64` and `Decimal128` buffers are
//! borrowed straight from the slice's Arrow arrays. Only bit-packed booleans,
//! per-row `&str` borrows of string columns, narrowed integers and decimal
//! costs the floating-point planner needs are gathered into row vectors.
//! Every view carries the markings of the slice label, so the engines'
//! clearance checks see exactly what the bus kept.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use datafusion::arrow::array::{Array, BooleanArray, TimestampMillisecondArray};
use datafusion::arrow::datatypes::{DataType, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use norn_ir::v2::label::LabelSet;
use norn_projections::intelligence::ocel_trace::{DirectlyFollows, discover_directly_follows};
use norn_projections::{
    ColumnarError, ColumnarEventLogView, ColumnarForecast, ColumnarOptimizationInput,
    ColumnarSeriesView, CooperativePlanReceipt, EventColumns, NumericColumn, RelationColumns,
    SolverConfig, TournamentConfig, forecast_from_columnar, plan_from_forecast_and_constraints,
};

use crate::snapshot_bus::{
    BusError, GovernedSlice, as_decimal128_slice, as_f64_slice, as_i64_slice, as_str_iter, dense,
    label_join,
};

/// Why the bridge refused a slice.
#[derive(Debug, Clone, PartialEq)]
pub enum DsBridgeError {
    /// The slice's footprint did not read this table.
    MissingTable(String),
    /// The bus withheld a column the engine needs from the caller's clearance.
    Withheld { table: String, column: String },
    /// A column could not be borrowed at an engine type.
    Bus(BusError),
    /// A value does not fit the engine's column type.
    InvalidValue { column: String, row: usize },
    /// A decimal column declared a negative scale.
    NegativeScale { column: String, scale: i8 },
    /// A relation row names an event id the event table lacks.
    UnknownEvent { row: usize },
    /// The columnar engine refused the view.
    Columnar(ColumnarError),
}

impl fmt::Display for DsBridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "columnar bridge refused: {self:?}")
    }
}

impl std::error::Error for DsBridgeError {}

impl From<BusError> for DsBridgeError {
    fn from(error: BusError) -> Self {
        Self::Bus(error)
    }
}

impl From<ColumnarError> for DsBridgeError {
    fn from(error: ColumnarError) -> Self {
        Self::Columnar(error)
    }
}

/// Columns of a bitemporal series table. An absent `knowledge_time` reuses
/// `effective_time`; an absent `censored` marks no row censored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeriesColumnNames<'a> {
    pub effective_time: &'a str,
    pub knowledge_time: Option<&'a str>,
    pub value: &'a str,
    pub censored: Option<&'a str>,
}

/// Columns of a supply table: one row per resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupplyColumnNames<'a> {
    pub resource: &'a str,
    pub unit_cost: &'a str,
    pub capacity: &'a str,
}

/// Columns of an OCEL event table. An absent `latency_us` reads as zero; an
/// absent `refused` marks no event refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcelEventColumnNames<'a> {
    pub alias: &'a str,
    pub event_id: &'a str,
    pub activity: &'a str,
    pub timestamp_ms: &'a str,
    pub latency_us: Option<&'a str>,
    pub refused: Option<&'a str>,
}

/// Columns of an OCEL event-to-object relation table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcelRelationColumnNames<'a> {
    pub alias: &'a str,
    pub event_id: &'a str,
    pub object_type: &'a str,
    pub object_id: &'a str,
}

impl<'a> SeriesColumnNames<'a> {
    /// Columns `effective_time` and `value`, with no knowledge time or censoring.
    #[must_use]
    pub const fn new(effective_time: &'a str, value: &'a str) -> Self {
        Self {
            effective_time,
            knowledge_time: None,
            value,
            censored: None,
        }
    }
}

impl<'a> SupplyColumnNames<'a> {
    /// Columns `resource`, `unit_cost` and `capacity`.
    #[must_use]
    pub const fn new(resource: &'a str, unit_cost: &'a str, capacity: &'a str) -> Self {
        Self {
            resource,
            unit_cost,
            capacity,
        }
    }
}

impl<'a> OcelEventColumnNames<'a> {
    /// Event id, activity and timestamp columns of `alias`, with no latency
    /// or refusal column.
    #[must_use]
    pub const fn new(alias: &'a str, event_id: &'a str, activity: &'a str, ts: &'a str) -> Self {
        Self {
            alias,
            event_id,
            activity,
            timestamp_ms: ts,
            latency_us: None,
            refused: None,
        }
    }
}

impl<'a> OcelRelationColumnNames<'a> {
    /// Event id, object type and object id columns of `alias`.
    #[must_use]
    pub const fn new(alias: &'a str, event_id: &'a str, kind: &'a str, id: &'a str) -> Self {
        Self {
            alias,
            event_id,
            object_type: kind,
            object_id: id,
        }
    }
}

/// A directly-follows discovery and the markings of the slices it read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcelBatchDiscovery {
    pub directly_follows: DirectlyFollows,
    pub markings: BTreeSet<String>,
}

/// The marking set of `label`: `level:1` through `level:<level>`, `bit:<n>`
/// per set bit, `marking:<id>` per overflow marking, and `local-only`.
/// `label_flows_to(label, clearance)` holds exactly when
/// `label_markings(label)` is a subset of `label_markings(clearance)`.
#[must_use]
pub fn label_markings(label: &LabelSet) -> BTreeSet<String> {
    let levels = (1..=label.level).map(|level| format!("level:{level}"));
    let bits = (0..u64::BITS)
        .filter(|bit| {
            label
                .bits
                .checked_shr(*bit)
                .is_some_and(|rest| rest & 1 == 1)
        })
        .map(|bit| format!("bit:{bit}"));
    let overflow = label
        .overflow
        .iter()
        .map(|marking| format!("marking:{}", marking.as_str()));
    let local = label.local_only.then(|| "local-only".to_owned());
    levels.chain(bits).chain(overflow).chain(local).collect()
}

pub(crate) fn governed<'s>(
    slice: &'s GovernedSlice,
    alias: &str,
    columns: &[Option<&str>],
) -> Result<&'s RecordBatch, DsBridgeError> {
    if let Some(path) = slice
        .withheld_columns
        .iter()
        .find(|path| path.alias == alias && columns.contains(&Some(path.property.as_str())))
    {
        return Err(DsBridgeError::Withheld {
            table: alias.to_owned(),
            column: path.property.as_str().to_owned(),
        });
    }
    slice
        .table(alias)
        .ok_or_else(|| DsBridgeError::MissingTable(alias.to_owned()))
}

pub(crate) fn is_decimal(batch: &RecordBatch, column: &str) -> bool {
    batch
        .column_by_name(column)
        .is_some_and(|array| matches!(array.data_type(), DataType::Decimal128(..)))
}

fn times<'a>(batch: &'a RecordBatch, column: &str) -> Result<&'a [i64], DsBridgeError> {
    let timestamp = batch.column_by_name(column).is_some_and(|array| {
        matches!(
            array.data_type(),
            DataType::Timestamp(TimeUnit::Millisecond, _)
        )
    });
    if timestamp {
        let values: &[i64] =
            dense::<TimestampMillisecondArray>(batch, column, "Timestamp(ms)")?.values();
        return Ok(values);
    }
    Ok(as_i64_slice(batch, column)?)
}

fn numeric<'a>(batch: &'a RecordBatch, column: &str) -> Result<NumericColumn<'a>, DsBridgeError> {
    if is_decimal(batch, column) {
        let decimal = as_decimal128_slice(batch, column)?;
        let scale =
            u8::try_from(decimal.scale).map_err(|_negative| DsBridgeError::NegativeScale {
                column: column.to_owned(),
                scale: decimal.scale,
            })?;
        return Ok(NumericColumn::Decimal {
            values: decimal.values,
            scale,
        });
    }
    Ok(NumericColumn::Float(as_f64_slice(batch, column)?))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "the planner is floating point; exact decimals stay in the snapshot"
)]
fn floats<'a>(batch: &'a RecordBatch, column: &str) -> Result<Cow<'a, [f64]>, DsBridgeError> {
    match numeric(batch, column)? {
        NumericColumn::Float(values) => Ok(Cow::Borrowed(values)),
        NumericColumn::Decimal { values, scale } => {
            let divisor = 10_f64.powi(i32::from(scale));
            Ok(Cow::Owned(
                values.iter().map(|&value| value as f64 / divisor).collect(),
            ))
        }
    }
}

fn flags(
    batch: &RecordBatch,
    column: Option<&str>,
    len: usize,
) -> Result<Vec<bool>, DsBridgeError> {
    let Some(column) = column else {
        return Ok(vec![false; len]);
    };
    Ok(dense::<BooleanArray>(batch, column, "Boolean")?
        .values()
        .iter()
        .collect())
}

fn latencies(
    batch: &RecordBatch,
    column: Option<&str>,
    len: usize,
) -> Result<Vec<u64>, DsBridgeError> {
    let Some(column) = column else {
        return Ok(vec![0; len]);
    };
    as_i64_slice(batch, column)?
        .iter()
        .enumerate()
        .map(|(row, &value)| {
            u64::try_from(value).map_err(|_negative| DsBridgeError::InvalidValue {
                column: column.to_owned(),
                row,
            })
        })
        .collect()
}

fn texts<'a>(batch: &'a RecordBatch, column: &str) -> Result<Vec<&'a str>, DsBridgeError> {
    as_str_iter(batch, column)?
        .map(|value| {
            value.ok_or_else(|| DsBridgeError::Bus(BusError::NullsPresent(column.to_owned())))
        })
        .collect()
}

/// Forecast the series in table `alias` of `slice`: the time and value
/// buffers are borrowed into a [`ColumnarSeriesView`] marked with the slice label.
pub fn forecast_batch(
    slice: &GovernedSlice,
    alias: &str,
    cols: SeriesColumnNames<'_>,
    config: &TournamentConfig,
    alpha: f64,
) -> Result<ColumnarForecast, DsBridgeError> {
    let needed = [
        Some(cols.effective_time),
        cols.knowledge_time,
        Some(cols.value),
        cols.censored,
    ];
    let batch = governed(slice, alias, &needed)?;
    let effective_time = times(batch, cols.effective_time)?;
    let knowledge_time = match cols.knowledge_time {
        Some(column) => times(batch, column)?,
        None => effective_time,
    };
    let censored = flags(batch, cols.censored, effective_time.len())?;
    let view = ColumnarSeriesView::new(
        effective_time,
        knowledge_time,
        numeric(batch, cols.value)?,
        &censored,
        label_markings(&slice.label),
    )?;
    Ok(forecast_from_columnar(&view, config, alpha)?)
}

/// Plan `forecast` against the supply table `alias` of `slice`. `Float64`
/// cost and capacity buffers are borrowed; the solve is refused before it
/// starts when a forecast or slice marking is outside `clearance`.
pub fn plan_from_slice(
    forecast: &ColumnarForecast,
    slice: &GovernedSlice,
    alias: &str,
    cols: SupplyColumnNames<'_>,
    clearance: &BTreeSet<String>,
    config: &SolverConfig,
) -> Result<CooperativePlanReceipt, DsBridgeError> {
    let slice_markings = label_markings(&slice.label);
    if let Some(marking) = forecast
        .markings
        .union(&slice_markings)
        .find(|marking| !clearance.contains(*marking))
    {
        return Err(ColumnarError::MarkingNotCleared(marking.clone()).into());
    }
    let needed = [
        Some(cols.resource),
        Some(cols.unit_cost),
        Some(cols.capacity),
    ];
    let batch = governed(slice, alias, &needed)?;
    let resources = texts(batch, cols.resource)?;
    let unit_costs = floats(batch, cols.unit_cost)?;
    let capacities = floats(batch, cols.capacity)?;
    let input =
        ColumnarOptimizationInput::new(&resources, &unit_costs, &capacities, slice_markings)?;
    Ok(plan_from_forecast_and_constraints(
        forecast, &input, clearance, config,
    )?)
}

/// Discover the object-centric directly-follows graph of an OCEL event table
/// and its relation table, joined on event id. Refused before any column is
/// read when the joined slice markings are outside `clearance`.
pub fn discover_ocel_batch(
    events_slice: &GovernedSlice,
    relations_slice: &GovernedSlice,
    events: OcelEventColumnNames<'_>,
    relations: OcelRelationColumnNames<'_>,
    clearance: &BTreeSet<String>,
) -> Result<OcelBatchDiscovery, DsBridgeError> {
    let markings = label_markings(&label_join(&events_slice.label, &relations_slice.label));
    if let Some(marking) = markings.difference(clearance).next() {
        return Err(ColumnarError::MarkingNotCleared(marking.clone()).into());
    }
    if events_slice.version != relations_slice.version {
        return Err(DsBridgeError::InvalidValue {
            column: "version".to_owned(),
            row: 0,
            reason: format!(
                "snapshot skew between events (v{}) and relations (v{})",
                events_slice.version, relations_slice.version
            ),
        });
    }
    let event_needed = [
        Some(events.event_id),
        Some(events.activity),
        Some(events.timestamp_ms),
        events.latency_us,
        events.refused,
    ];
    let event_batch = governed(events_slice, events.alias, &event_needed)?;
    let relation_needed = [
        Some(relations.event_id),
        Some(relations.object_type),
        Some(relations.object_id),
    ];
    let relation_batch = governed(relations_slice, relations.alias, &relation_needed)?;
    let event_ids = texts(event_batch, events.event_id)?;
    let activities = texts(event_batch, events.activity)?;
    let count = event_ids.len();
    let latency_us = latencies(event_batch, events.latency_us, count)?;
    let refused = flags(event_batch, events.refused, count)?;
    let mut row_of = BTreeMap::new();
    for (row, &id) in event_ids.iter().enumerate() {
        let index = u32::try_from(row).map_err(|_overflow| DsBridgeError::InvalidValue {
            column: events.event_id.to_owned(),
            row,
        })?;
        row_of.insert(id, index);
    }
    let relation_event = texts(relation_batch, relations.event_id)?
        .into_iter()
        .enumerate()
        .map(|(row, id)| {
            row_of
                .get(id)
                .copied()
                .ok_or(DsBridgeError::UnknownEvent { row })
        })
        .collect::<Result<Vec<u32>, _>>()?;
    let object_types = texts(relation_batch, relations.object_type)?;
    let object_ids = texts(relation_batch, relations.object_id)?;
    let view = ColumnarEventLogView::new(
        EventColumns {
            event_ids: &event_ids,
            activities: &activities,
            timestamps_ms: times(event_batch, events.timestamp_ms)?,
            latency_us: &latency_us,
            refused: &refused,
        },
        RelationColumns {
            event: &relation_event,
            object_types: &object_types,
            object_ids: &object_ids,
        },
        markings.clone(),
    )?;
    Ok(OcelBatchDiscovery {
        directly_follows: discover_directly_follows(&view)?,
        markings,
    })
}
