//! `norn-projections` columnar forecast feeding a lexicographic LP plan, and
//! object-centric (OCEL 2.0) directly-follows discovery over borrowed columns.

use std::collections::BTreeSet;
use std::time::Instant;

use norn_projections::intelligence::ocel_trace::discover_directly_follows;
use norn_projections::{
    ColumnarEventLogView, ColumnarOptimizationInput, ColumnarSeriesView, EventColumns,
    NumericColumn, RelationColumns, SolverConfig, TournamentConfig, forecast_from_columnar,
    plan_from_forecast_and_constraints,
};

use crate::report::{BenchmarkKpi, KpiError, SuiteConfig, fail};
use crate::stats::{elapsed_nanos, usize_to_u64};

const SUITE: &str = "ds_ocel";
const MIN_SERIES: usize = 24;
const HORIZON: usize = 2;
const ALPHA: f64 = 0.2;
const RESOURCES: [&str; 2] = ["fast", "slow"];
const UNIT_COSTS: [f64; 2] = [1.0, 5.0];
const CAPACITIES: [f64; 2] = [10.0, 1_000.0];
const ACTIVITIES: [&str; 4] = ["create", "approve", "ship", "close"];
const STEPS: usize = ACTIVITIES.len();
const STEP_GAP_MS: i64 = 1_000;

fn to_i64(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn series_minor(index: usize) -> i128 {
    let trend = i128::from(to_i64(index)).saturating_mul(5);
    let season = i128::from(to_i64(index.wrapping_mul(37).wrapping_rem(23))).saturating_mul(10);
    trend.saturating_add(season).saturating_add(1_000)
}

/// Forecast a `len`-point series (at least 24) and solve the plan; returns
/// the number of planned decisions.
///
/// # Errors
///
/// A [`KpiError`] when the forecast or the solve refuses, or the plan is not optimal.
pub fn forecast_plan(len: usize) -> Result<usize, KpiError> {
    let len = len.max(MIN_SERIES);
    let times: Vec<i64> = (0..len).map(to_i64).collect();
    let values: Vec<i128> = (0..len).map(series_minor).collect();
    let censored = vec![false; len];
    let column = NumericColumn::Decimal {
        values: &values,
        scale: 2,
    };
    let series = ColumnarSeriesView::new(&times, &times, column, &censored, BTreeSet::new())
        .map_err(fail(SUITE))?;
    let config = TournamentConfig {
        horizon: HORIZON,
        ..TournamentConfig::default()
    };
    let forecast = forecast_from_columnar(&series, &config, ALPHA).map_err(fail(SUITE))?;
    let supply =
        ColumnarOptimizationInput::new(&RESOURCES, &UNIT_COSTS, &CAPACITIES, BTreeSet::new())
            .map_err(fail(SUITE))?;
    let clearance = BTreeSet::new();
    let receipt = plan_from_forecast_and_constraints(
        &forecast,
        &supply,
        &clearance,
        &SolverConfig::default(),
    )
    .map_err(fail(SUITE))?;
    let decisions = receipt.plan.decisions.len();
    let want = HORIZON.saturating_mul(RESOURCES.len());
    if receipt.plan.status != "optimal" || decisions != want {
        let detail = format!(
            "plan {} with {decisions} decisions, want optimal with {want}",
            receipt.plan.status
        );
        return Err(KpiError::new(SUITE, detail));
    }
    Ok(decisions)
}

/// An OCEL 2.0 log of orders that each run `create`, `approve`, `ship` and
/// `close`, with every shipment also touching one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcelLog {
    orders: usize,
    event_ids: Vec<String>,
    activities: Vec<&'static str>,
    timestamps_ms: Vec<i64>,
    latency_us: Vec<u64>,
    refused: Vec<bool>,
    relation_event: Vec<u32>,
    object_types: Vec<&'static str>,
    object_ids: Vec<String>,
}

impl OcelLog {
    /// A log of at least `events` events (whole orders of four).
    ///
    /// # Errors
    ///
    /// A [`KpiError`] when an event row does not fit a `u32`.
    pub fn new(events: usize) -> Result<Self, KpiError> {
        let orders = events.div_ceil(STEPS).max(1);
        let total = orders.saturating_mul(STEPS);
        let mut log = Self {
            orders,
            event_ids: Vec::with_capacity(total),
            activities: Vec::with_capacity(total),
            timestamps_ms: Vec::with_capacity(total),
            latency_us: Vec::with_capacity(total),
            refused: Vec::with_capacity(total),
            relation_event: Vec::with_capacity(total),
            object_types: Vec::with_capacity(total),
            object_ids: Vec::with_capacity(total),
        };
        for order in 0..orders {
            let jitter = to_i64(order.wrapping_mul(7).wrapping_rem(13)).saturating_mul(100);
            for (step, activity) in ACTIVITIES.into_iter().enumerate() {
                let row = order.saturating_mul(STEPS).saturating_add(step);
                let event = u32::try_from(row).map_err(fail(SUITE))?;
                let start = to_i64(order).saturating_mul(10);
                let wait = to_i64(step).saturating_mul(STEP_GAP_MS.saturating_add(jitter));
                log.event_ids.push(format!("e{row}"));
                log.activities.push(activity);
                log.timestamps_ms.push(start.saturating_add(wait));
                log.latency_us
                    .push(usize_to_u64(row.wrapping_rem(50)).saturating_add(100));
                log.refused.push(step == 1 && order.wrapping_rem(10) == 9);
                log.relate(event, "order", format!("o{order}"));
                if step == 2 {
                    log.relate(event, "item", format!("i{order}"));
                }
            }
        }
        Ok(log)
    }

    fn relate(&mut self, event: u32, object_type: &'static str, object_id: String) {
        self.relation_event.push(event);
        self.object_types.push(object_type);
        self.object_ids.push(object_id);
    }

    /// Events in the log.
    #[must_use]
    pub fn events(&self) -> usize {
        self.event_ids.len()
    }

    /// Validate the columns and discover the directly-follows graph; returns
    /// the wall time in nanoseconds.
    ///
    /// # Errors
    ///
    /// A [`KpiError`] when the view or discovery refuses, or the order edges
    /// are not the three expected ones, each seen once per order.
    pub fn discover(&self) -> Result<u64, KpiError> {
        let event_ids: Vec<&str> = self.event_ids.iter().map(String::as_str).collect();
        let object_ids: Vec<&str> = self.object_ids.iter().map(String::as_str).collect();
        let events = EventColumns {
            event_ids: &event_ids,
            activities: &self.activities,
            timestamps_ms: &self.timestamps_ms,
            latency_us: &self.latency_us,
            refused: &self.refused,
        };
        let relations = RelationColumns {
            event: &self.relation_event,
            object_types: &self.object_types,
            object_ids: &object_ids,
        };
        let start = Instant::now();
        let view =
            ColumnarEventLogView::new(events, relations, BTreeSet::new()).map_err(fail(SUITE))?;
        let graph = discover_directly_follows(&view).map_err(fail(SUITE))?;
        let nanos = elapsed_nanos(start);
        let order_edges: Vec<usize> = graph
            .edges
            .iter()
            .filter(|edge| edge.object_type == "order")
            .map(|edge| edge.count)
            .collect();
        if order_edges != [self.orders; 3] {
            let detail = format!("order edges {order_edges:?} over {} orders", self.orders);
            return Err(KpiError::new(SUITE, detail));
        }
        Ok(nanos)
    }
}

/// Run the suite: forecast-to-plan over `max(N, 24)` points and DFG
/// discovery over `max(N, 4)` events.
///
/// # Errors
///
/// A [`KpiError`] from [`forecast_plan`] or [`OcelLog::discover`].
pub fn run(config: &SuiteConfig) -> Result<Vec<BenchmarkKpi>, KpiError> {
    let samples = config.samples.max(1);
    let mut plan_nanos = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        forecast_plan(config.n)?;
        plan_nanos.push(elapsed_nanos(start));
    }
    let log = OcelLog::new(config.n.max(STEPS))?;
    let mut dfg_nanos = Vec::with_capacity(samples);
    for _ in 0..samples {
        dfg_nanos.push(log.discover()?);
    }
    Ok(vec![
        BenchmarkKpi::from_samples("ds_ocel.forecast_plan", "plan", &mut plan_nanos, 1),
        BenchmarkKpi::from_samples(
            "ds_ocel.dfg_discovery",
            "event",
            &mut dfg_nanos,
            usize_to_u64(log.events()),
        ),
    ])
}
