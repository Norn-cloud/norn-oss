//! Governed warm OLAP mirror over the Arrow snapshot bus: commit-driven
//! read-footprint invalidation, exact grouped rollups, and forecast caches
//! that refresh only when a commit changes what their clearance can see.
//!
//! A subscriber, rollup or forecast is invalidated by a commit exactly when
//! the projection its footprint reads under its clearance changes: a column
//! label, a visible row label or a visible value. A change confined to
//! withheld columns or rows invalidates nothing, so the invalidation stream
//! reveals nothing the reader could not read. Subscriber bookkeeping follows
//! `formal/spock/commit_reactivity.spock`: every invalidating commit raises
//! `last_version` (the model's `dirty`) without coalescing, and `seen` only grows.
//!
//! The mirror keeps the last published copy of every table so it can compare
//! visible projections; the bus keeps the Arrow form.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use datafusion::arrow::record_batch::RecordBatch;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Footprint, ReadPath};
use norn_ir::v2::label::LabelSet;
use norn_projections::{ColumnarForecast, TournamentConfig};

use crate::ds_arrow_bridge::{
    DsBridgeError, SeriesColumnNames, forecast_batch, governed, is_decimal, label_markings,
};
use crate::snapshot_bus::{
    ArrowSnapshotBus, BusError, ColumnValues, GovernedSlice, SnapshotTable, as_decimal128_slice,
    as_i64_slice, as_str_iter, label_flows_to,
};

/// A live-query subscriber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriberId(pub u64);

/// Commit `version` invalidated `subscriber`'s footprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Invalidation {
    pub version: u64,
    pub subscriber: SubscriberId,
}

/// A subscriber's clearance, footprint and delivery state. `last_version` is
/// the latest commit it must observe; `seen` the latest it acknowledged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub clearance: LabelSet,
    pub footprint: Footprint,
    pub since: Option<u64>,
    pub last_version: Option<u64>,
    pub seen: Option<u64>,
}

/// Why the mirror refused.
#[derive(Debug, Clone, PartialEq)]
pub enum MirrorError {
    DuplicateSubscriber(SubscriberId),
    UnknownSubscriber(SubscriberId),
    /// An acknowledgment past `last_version` or behind `seen`.
    Acknowledge {
        subscriber: SubscriberId,
        through: u64,
    },
    DuplicateCache(String),
    Bus(BusError),
    Bridge(DsBridgeError),
    /// A group's exact sum or count left the `i128` / `u64` range.
    Overflow {
        group: String,
    },
}

impl fmt::Display for MirrorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rollup mirror refused: {self:?}")
    }
}

impl std::error::Error for MirrorError {}

impl From<BusError> for MirrorError {
    fn from(error: BusError) -> Self {
        Self::Bus(error)
    }
}

impl From<DsBridgeError> for MirrorError {
    fn from(error: DsBridgeError) -> Self {
        Self::Bridge(error)
    }
}

/// An exact rollup of `measure` (`Int64` or `Decimal128`) grouped by the text
/// column `group_by` of `table`, over the rows `clearance` may read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollupSpec {
    pub table: String,
    pub group_by: String,
    pub measure: String,
    pub clearance: LabelSet,
}

/// `COUNT`, `SUM`, `MIN` and `MAX` of one group, in the measure's unscaled units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aggregate {
    pub count: u64,
    pub sum: i128,
    pub min: i128,
    pub max: i128,
}

/// Grouped totals with the decimal scale and the label of the rows read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollupTotals {
    pub scale: i8,
    pub label: LabelSet,
    pub markings: BTreeSet<String>,
    pub groups: BTreeMap<String, Aggregate>,
}

/// A rollup cache: the commit it reflects, how often it refreshed, and its
/// latest totals or refusal.
#[derive(Debug, Clone, PartialEq)]
pub struct RollupState {
    pub spec: RollupSpec,
    pub version: Option<u64>,
    pub refreshes: u64,
    pub latest: Option<Result<RollupTotals, MirrorError>>,
}

/// A forecast over the series columns of `alias`, read under `clearance`.
#[derive(Debug, Clone, PartialEq)]
pub struct OnlineForecastSpec {
    pub alias: String,
    pub effective_time: String,
    pub knowledge_time: Option<String>,
    pub value: String,
    pub censored: Option<String>,
    pub clearance: LabelSet,
    pub config: TournamentConfig,
    pub alpha: f64,
}

/// A forecast cache refreshed only by commits that invalidate its footprint.
#[derive(Debug, Clone, PartialEq)]
pub struct OnlineForecastState {
    pub spec: OnlineForecastSpec,
    pub version: Option<u64>,
    pub refreshes: u64,
    pub latest: Option<Result<ColumnarForecast, DsBridgeError>>,
}

/// What one commit invalidated, in subscriber and cache-name order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitReport {
    pub version: u64,
    pub invalidations: Vec<Invalidation>,
    pub rollups: Vec<String>,
    pub forecasts: Vec<String>,
}

fn footprint(alias: &str, properties: &[&str]) -> Footprint {
    Footprint {
        reads: properties
            .iter()
            .map(|property| ReadPath {
                alias: alias.to_owned(),
                hops: Vec::new(),
                property: PropertyId((*property).to_owned()),
            })
            .collect(),
        exists: BTreeSet::new(),
    }
}

impl RollupSpec {
    /// Roll up `measure` of `table` grouped by `group_by`, read under `clearance`.
    #[must_use]
    pub fn new(table: &str, group_by: &str, measure: &str, clearance: LabelSet) -> Self {
        Self {
            table: table.to_owned(),
            group_by: group_by.to_owned(),
            measure: measure.to_owned(),
            clearance,
        }
    }

    /// The paths the rollup reads.
    #[must_use]
    pub fn footprint(&self) -> Footprint {
        footprint(
            &self.table,
            &[self.group_by.as_str(), self.measure.as_str()],
        )
    }
}

impl OnlineForecastSpec {
    /// Forecast `value` of `alias` by `effective_time`, read under `clearance`,
    /// with no knowledge time or censoring column.
    #[must_use]
    pub fn new(
        alias: &str,
        (effective_time, value): (&str, &str),
        clearance: LabelSet,
        config: TournamentConfig,
        alpha: f64,
    ) -> Self {
        Self {
            alias: alias.to_owned(),
            effective_time: effective_time.to_owned(),
            knowledge_time: None,
            value: value.to_owned(),
            censored: None,
            clearance,
            config,
            alpha,
        }
    }

    /// The paths the forecast reads.
    #[must_use]
    pub fn footprint(&self) -> Footprint {
        let optional = [self.knowledge_time.as_deref(), self.censored.as_deref()];
        let mut properties = vec![self.effective_time.as_str(), self.value.as_str()];
        properties.extend(optional.into_iter().flatten());
        footprint(&self.alias, &properties)
    }

    fn columns(&self) -> SeriesColumnNames<'_> {
        SeriesColumnNames {
            effective_time: &self.effective_time,
            knowledge_time: self.knowledge_time.as_deref(),
            value: &self.value,
            censored: self.censored.as_deref(),
        }
    }
}

impl Aggregate {
    const fn new(value: i128) -> Self {
        Self {
            count: 1,
            sum: value,
            min: value,
            max: value,
        }
    }

    fn observe(&mut self, value: i128) -> Option<()> {
        self.count = self.count.checked_add(1)?;
        self.sum = self.sum.checked_add(value)?;
        self.min = self.min.min(value);
        self.max = self.max.max(value);
        Some(())
    }
}

fn aggregate(
    batch: &RecordBatch,
    column: &str,
    values: impl Iterator<Item = i128>,
) -> Result<BTreeMap<String, Aggregate>, MirrorError> {
    let mut groups: BTreeMap<String, Aggregate> = BTreeMap::new();
    for (key, value) in as_str_iter(batch, column)?.zip(values) {
        let key = key.ok_or_else(|| BusError::NullsPresent(column.to_owned()))?;
        if let Some(group) = groups.get_mut(key) {
            group.observe(value).ok_or_else(|| MirrorError::Overflow {
                group: key.to_owned(),
            })?;
        } else {
            groups.insert(key.to_owned(), Aggregate::new(value));
        }
    }
    Ok(groups)
}

fn rollup(bus: &ArrowSnapshotBus, spec: &RollupSpec) -> Result<RollupTotals, MirrorError> {
    let slice = bus.read(&spec.clearance, &spec.footprint())?;
    let needed = [Some(spec.group_by.as_str()), Some(spec.measure.as_str())];
    let batch = governed(&slice, &spec.table, &needed)?;
    let (groups, scale) = if is_decimal(batch, &spec.measure) {
        let decimal = as_decimal128_slice(batch, &spec.measure)?;
        let values = decimal.values.iter().copied();
        (aggregate(batch, &spec.group_by, values)?, decimal.scale)
    } else {
        let values = as_i64_slice(batch, &spec.measure)?
            .iter()
            .copied()
            .map(i128::from);
        (aggregate(batch, &spec.group_by, values)?, 0)
    };
    Ok(RollupTotals {
        scale,
        markings: label_markings(&slice.label),
        label: slice.label,
        groups,
    })
}

impl RollupState {
    fn refresh(&mut self, bus: &ArrowSnapshotBus, version: u64) {
        self.latest = Some(rollup(bus, &self.spec));
        self.version = Some(version);
        self.refreshes = self.refreshes.saturating_add(1);
    }
}

impl OnlineForecastState {
    fn refresh(&mut self, bus: &ArrowSnapshotBus, version: u64) {
        let spec = &self.spec;
        let forecast = bus
            .read(&spec.clearance, &spec.footprint())
            .map_err(DsBridgeError::from)
            .and_then(|slice| {
                forecast_batch(
                    &slice,
                    &spec.alias,
                    spec.columns(),
                    &spec.config,
                    spec.alpha,
                )
            });
        self.latest = Some(forecast);
        self.version = Some(version);
        self.refreshes = self.refreshes.saturating_add(1);
    }
}

#[derive(Debug)]
enum Visible<'a> {
    Unavailable,
    Shown {
        label: &'a LabelSet,
        rows: Vec<LabelSet>,
        values: ColumnValues,
    },
}

fn float_bits_eq(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(a), Some(b)) => (a.is_nan() && b.is_nan()) || a.to_bits() == b.to_bits(),
        (None, Some(_)) | (Some(_), None) => false,
    }
}

fn column_values_eq(left: &ColumnValues, right: &ColumnValues) -> bool {
    match (left, right) {
        (ColumnValues::Float(a), ColumnValues::Float(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(lhs, rhs)| float_bits_eq(*lhs, *rhs))
        }
        (
            ColumnValues::Decimal { .. }
            | ColumnValues::Text(_)
            | ColumnValues::Int(_)
            | ColumnValues::Float(_)
            | ColumnValues::Bool(_)
            | ColumnValues::TimestampMs(_),
            ColumnValues::Decimal { .. }
            | ColumnValues::Text(_)
            | ColumnValues::Int(_)
            | ColumnValues::Float(_)
            | ColumnValues::Bool(_)
            | ColumnValues::TimestampMs(_),
        ) => left == right,
    }
}

impl PartialEq for Visible<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unavailable, Self::Unavailable) => true,
            (
                Self::Shown {
                    label: left_label,
                    rows: left_rows,
                    values: left_values,
                },
                Self::Shown {
                    label: right_label,
                    rows: right_rows,
                    values: right_values,
                },
            ) => {
                left_label == right_label
                    && left_rows == right_rows
                    && column_values_eq(left_values, right_values)
            }
            (Self::Unavailable, Self::Shown { .. }) | (Self::Shown { .. }, Self::Unavailable) => {
                false
            }
        }
    }
}

fn kept<T: Clone>(values: &[T], keep: &[bool]) -> Vec<T> {
    values
        .iter()
        .zip(keep)
        .filter(|(_, keep)| **keep)
        .map(|(value, _)| value.clone())
        .collect()
}

fn retain(values: &ColumnValues, keep: &[bool]) -> ColumnValues {
    match values {
        ColumnValues::Decimal {
            precision,
            scale,
            values,
        } => ColumnValues::Decimal {
            precision: *precision,
            scale: *scale,
            values: kept(values, keep),
        },
        ColumnValues::Text(values) => ColumnValues::Text(kept(values, keep)),
        ColumnValues::Int(values) => ColumnValues::Int(kept(values, keep)),
        ColumnValues::Float(values) => ColumnValues::Float(kept(values, keep)),
        ColumnValues::Bool(values) => ColumnValues::Bool(kept(values, keep)),
        ColumnValues::TimestampMs(values) => ColumnValues::TimestampMs(kept(values, keep)),
    }
}

fn visible<'a>(
    table: Option<&'a SnapshotTable>,
    property: &str,
    clearance: &LabelSet,
) -> Visible<'a> {
    let Some((table, column)) = table.and_then(|table| {
        let column = table
            .columns
            .iter()
            .find(|c| c.property.as_str() == property)?;
        Some((table, column))
    }) else {
        return Visible::Unavailable;
    };
    if !label_flows_to(&column.label, clearance) {
        return Visible::Unavailable;
    }
    let (keep, rows) = if table.row_labels.is_empty() {
        let len = column.values.len();
        (vec![true; len], vec![LabelSet::default(); len])
    } else {
        let keep: Vec<bool> = table
            .row_labels
            .iter()
            .map(|label| label_flows_to(label, clearance))
            .collect();
        let rows = kept(&table.row_labels, &keep);
        (keep, rows)
    };
    Visible::Shown {
        label: &column.label,
        rows,
        values: retain(&column.values, &keep),
    }
}

struct Touched<'a> {
    old: &'a BTreeMap<String, SnapshotTable>,
    new: BTreeMap<&'a str, &'a SnapshotTable>,
    memo: BTreeMap<(LabelSet, ReadPath), bool>,
}

impl Touched<'_> {
    fn any(&mut self, footprint: &Footprint, clearance: &LabelSet) -> bool {
        footprint
            .reads
            .iter()
            .chain(&footprint.exists)
            .any(|path| self.path(path, clearance))
    }

    fn path(&mut self, path: &ReadPath, clearance: &LabelSet) -> bool {
        let Some(new) = self.new.get(path.alias.as_str()).copied() else {
            return false;
        };
        let key = (clearance.clone(), path.clone());
        if let Some(&hit) = self.memo.get(&key) {
            return hit;
        }
        let property = path.property.as_str();
        let before = visible(self.old.get(&path.alias), property, clearance);
        let changed = before != visible(Some(new), property, clearance);
        self.memo.insert(key, changed);
        changed
    }
}

/// Arrow snapshot bus plus a subscriber registry and governed rollup and
/// forecast caches, all invalidated per commit by read footprint.
#[derive(Debug)]
pub struct ReactiveRollupMirror {
    bus: ArrowSnapshotBus,
    tables: BTreeMap<String, SnapshotTable>,
    version: Option<u64>,
    subscribers: BTreeMap<SubscriberId, Subscription>,
    rollups: BTreeMap<String, RollupState>,
    forecasts: BTreeMap<String, OnlineForecastState>,
}

impl ReactiveRollupMirror {
    /// A mirror of the unnamed scope whose bus caches at most
    /// `max_cache_entries` slices.
    #[must_use]
    pub fn new(max_cache_entries: usize) -> Self {
        Self::scoped("", max_cache_entries)
    }

    /// A mirror bound to `scope_key` whose bus caches at most
    /// `max_cache_entries` slices.
    #[must_use]
    pub fn scoped(scope_key: &str, max_cache_entries: usize) -> Self {
        Self {
            bus: ArrowSnapshotBus::scoped(scope_key, max_cache_entries),
            tables: BTreeMap::new(),
            version: None,
            subscribers: BTreeMap::new(),
            rollups: BTreeMap::new(),
            forecasts: BTreeMap::new(),
        }
    }

    /// The governed bus the mirror publishes to.
    #[must_use]
    pub const fn bus(&self) -> &ArrowSnapshotBus {
        &self.bus
    }

    /// The latest published commit.
    #[must_use]
    pub const fn version(&self) -> Option<u64> {
        self.version
    }

    /// Register `id` reading `footprint` under `clearance`. It owes an initial
    /// delivery of the current version, if any.
    pub fn subscribe(
        &mut self,
        id: SubscriberId,
        clearance: LabelSet,
        footprint: Footprint,
    ) -> Result<(), MirrorError> {
        let mut paths = footprint.reads.iter().chain(&footprint.exists);
        if let Some(path) = paths.find(|path| !path.hops.is_empty()) {
            return Err(BusError::HopUnsupported(path.clone()).into());
        }
        match self.subscribers.entry(id) {
            Entry::Occupied(_) => Err(MirrorError::DuplicateSubscriber(id)),
            Entry::Vacant(slot) => {
                slot.insert(Subscription {
                    clearance,
                    footprint,
                    since: self.version,
                    last_version: self.version,
                    seen: None,
                });
                Ok(())
            }
        }
    }

    /// Remove `id`, returning its last state.
    pub fn unsubscribe(&mut self, id: SubscriberId) -> Option<Subscription> {
        self.subscribers.remove(&id)
    }

    /// The state of `id`.
    #[must_use]
    pub fn subscription(&self, id: SubscriberId) -> Option<&Subscription> {
        self.subscribers.get(&id)
    }

    /// The governed slice `id` may read at the current version.
    pub fn read(&self, id: SubscriberId) -> Result<GovernedSlice, MirrorError> {
        let sub = self
            .subscribers
            .get(&id)
            .ok_or(MirrorError::UnknownSubscriber(id))?;
        Ok(self.bus.read(&sub.clearance, &sub.footprint)?)
    }

    /// Record that `id` observed every commit through `through`. Refused past
    /// `last_version` or behind an earlier acknowledgment, so `seen` is monotonic.
    pub fn acknowledge(&mut self, id: SubscriberId, through: u64) -> Result<(), MirrorError> {
        let sub = self
            .subscribers
            .get_mut(&id)
            .ok_or(MirrorError::UnknownSubscriber(id))?;
        let ahead = sub.last_version.is_none_or(|dirty| through > dirty);
        if ahead || sub.seen.is_some_and(|seen| through < seen) {
            return Err(MirrorError::Acknowledge {
                subscriber: id,
                through,
            });
        }
        sub.seen = Some(through);
        Ok(())
    }

    /// Subscribers owing a delivery, with the version they must observe.
    #[must_use]
    pub fn pending(&self) -> Vec<Invalidation> {
        self.subscribers
            .iter()
            .filter_map(|(&subscriber, sub)| {
                let version = sub.last_version?;
                (sub.seen < Some(version)).then_some(Invalidation {
                    version,
                    subscriber,
                })
            })
            .collect()
    }

    /// Register rollup `name`, computed at once when a version is published.
    pub fn register_rollup(
        &mut self,
        name: &str,
        spec: RollupSpec,
    ) -> Result<&RollupState, MirrorError> {
        match self.rollups.entry(name.to_owned()) {
            Entry::Occupied(_) => Err(MirrorError::DuplicateCache(name.to_owned())),
            Entry::Vacant(slot) => {
                let state = slot.insert(RollupState {
                    spec,
                    version: None,
                    refreshes: 0,
                    latest: None,
                });
                if let Some(version) = self.version {
                    state.refresh(&self.bus, version);
                }
                Ok(state)
            }
        }
    }

    /// Register forecast `name`, computed at once when a version is published.
    pub fn register_forecast(
        &mut self,
        name: &str,
        spec: OnlineForecastSpec,
    ) -> Result<&OnlineForecastState, MirrorError> {
        match self.forecasts.entry(name.to_owned()) {
            Entry::Occupied(_) => Err(MirrorError::DuplicateCache(name.to_owned())),
            Entry::Vacant(slot) => {
                let state = slot.insert(OnlineForecastState {
                    spec,
                    version: None,
                    refreshes: 0,
                    latest: None,
                });
                if let Some(version) = self.version {
                    state.refresh(&self.bus, version);
                }
                Ok(state)
            }
        }
    }

    /// Rollup cache `name`.
    #[must_use]
    pub fn rollup(&self, name: &str) -> Option<&RollupState> {
        self.rollups.get(name)
    }

    /// Forecast cache `name`.
    #[must_use]
    pub fn forecast(&self, name: &str) -> Option<&OnlineForecastState> {
        self.forecasts.get(name)
    }

    /// Publish commit `version` replacing the `changed` tables. Only those
    /// tables are re-extracted; only subscribers and caches whose visible
    /// projection changed are invalidated, and only those caches refresh.
    pub fn publish_commit(
        &mut self,
        version: u64,
        changed: &[SnapshotTable],
    ) -> Result<CommitReport, MirrorError> {
        self.bus.publish(version, changed)?;
        let mut touched = Touched {
            old: &self.tables,
            new: changed.iter().map(|t| (t.alias.as_str(), t)).collect(),
            memo: BTreeMap::new(),
        };
        let invalidations: Vec<Invalidation> = self
            .subscribers
            .iter()
            .filter(|(_, sub)| touched.any(&sub.footprint, &sub.clearance))
            .map(|(&subscriber, _)| Invalidation {
                version,
                subscriber,
            })
            .collect();
        let rollups: Vec<String> = self
            .rollups
            .iter()
            .filter(|(_, state)| touched.any(&state.spec.footprint(), &state.spec.clearance))
            .map(|(name, _)| name.clone())
            .collect();
        let forecasts: Vec<String> = self
            .forecasts
            .iter()
            .filter(|(_, state)| touched.any(&state.spec.footprint(), &state.spec.clearance))
            .map(|(name, _)| name.clone())
            .collect();
        for table in changed {
            self.tables.insert(table.alias.clone(), table.clone());
        }
        self.version = Some(version);
        for event in &invalidations {
            if let Some(sub) = self.subscribers.get_mut(&event.subscriber) {
                sub.last_version = Some(version);
            }
        }
        for name in &rollups {
            if let Some(state) = self.rollups.get_mut(name) {
                state.refresh(&self.bus, version);
            }
        }
        for name in &forecasts {
            if let Some(state) = self.forecasts.get_mut(name) {
                state.refresh(&self.bus, version);
            }
        }
        Ok(CommitReport {
            version,
            invalidations,
            rollups,
            forecasts,
        })
    }
}
