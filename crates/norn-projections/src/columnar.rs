//! Borrowed column views that feed the forecasting, conformal, survival and
//! lexicographic optimization engines without a JSON round trip.
//!
//! A view only borrows contiguous column buffers (`&[i64]`, `&[f64]`,
//! `&[i128]`, `&[u64]`, `&[u32]`, `&[bool]`, `&[&str]`), the slice shapes an
//! Arrow `PrimitiveArray::values()` exposes, plus the IFC markings the columns
//! carry. Constructors validate lengths and values once; the adapters then
//! materialize only the row structs an engine requires.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};

use serde::Serialize;

use crate::common::{impl_error_display, normalize_float};
use crate::data_science::{
    BitemporalSeriesPoint, CensoredObservation, CensoringError, ConformalError, ConformalInterval,
    ForecastError, SplitConformalCalibrator, SurvivalCurve, TournamentConfig, TournamentResult,
    kaplan_meier, run_bitemporal_tournament,
};
use crate::optimization::solver::validate_config;
use crate::optimization::{
    DecisionVariable, LexicographicProblem, LexicographicStage, LinearConstraint, LinearObjective,
    PriorityTier, SolveError, SolveStatus, SolverConfig, solve_lexicographic,
};

mod digest;
use digest::{hash_constraints, hash_cooperative_plan, hash_plan_problem, hash_series};

/// Largest decimal scale an exact `Decimal128` column may carry.
pub const MAX_DECIMAL_SCALE: u8 = 38;

/// Fail-closed errors of the columnar views and adapters.
#[derive(Debug, Clone, PartialEq)]
pub enum ColumnarError {
    /// A column length differs from the view's row count.
    LengthMismatch {
        /// Column name.
        column: &'static str,
        /// Row count of the view.
        expected: usize,
        /// Length of the offending column.
        actual: usize,
    },
    /// The view has no rows.
    Empty(&'static str),
    /// A decimal column declared a scale above [`MAX_DECIMAL_SCALE`].
    InvalidScale(u8),
    /// A value was non-finite, negative where forbidden, blank or duplicated.
    InvalidValue {
        /// Column name.
        column: &'static str,
        /// Zero-based offending row.
        row: usize,
    },
    /// A relation row referenced an event row outside the event table.
    RelationOutOfRange {
        /// Zero-based offending relation row.
        row: usize,
    },
    /// An input marking is not within the target clearance.
    MarkingNotCleared(String),
    /// The forecasting tournament refused the series.
    Forecast(ForecastError),
    /// Conformal calibration refused the residuals.
    Conformal(ConformalError),
    /// Survival estimation refused the durations.
    Censoring(CensoringError),
    /// The optimization engine refused the compiled problem.
    Solve(SolveError),
    /// Canonical digest encoding failed.
    Canonical(String),
}

impl_error_display!(ColumnarError {
    Self::LengthMismatch { column, expected, actual } => "column {column} has {actual} rows, expected {expected}";
    Self::Empty(view) => "{view} has no rows";
    Self::InvalidScale(scale) => "decimal scale {scale} exceeds 38";
    Self::InvalidValue { column, row } => "column {column} row {row} holds an invalid value";
    Self::RelationOutOfRange { row } => "relation row {row} references a missing event";
    Self::MarkingNotCleared(marking) => "marking {marking} exceeds the target clearance";
    Self::Forecast(error) => "forecast refused: {error}";
    Self::Conformal(error) => "conformal calibration refused: {error}";
    Self::Censoring(error) => "survival estimation refused: {error}";
    Self::Solve(error) => "optimization refused: {error}";
    Self::Canonical(message) => "columnar digest failed: {message}";
});

impl From<ForecastError> for ColumnarError {
    fn from(error: ForecastError) -> Self {
        Self::Forecast(error)
    }
}

impl From<ConformalError> for ColumnarError {
    fn from(error: ConformalError) -> Self {
        Self::Conformal(error)
    }
}

impl From<CensoringError> for ColumnarError {
    fn from(error: CensoringError) -> Self {
        Self::Censoring(error)
    }
}

impl From<SolveError> for ColumnarError {
    fn from(error: SolveError) -> Self {
        Self::Solve(error)
    }
}

/// A borrowed numeric column: IEEE floats or exact scaled decimals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumericColumn<'a> {
    /// `Float64Array::values()`.
    Float(&'a [f64]),
    /// `Decimal128Array::values()` with the column's decimal scale.
    Decimal {
        /// Unscaled integer values.
        values: &'a [i128],
        /// Digits after the decimal point.
        scale: u8,
    },
}

impl<'a> NumericColumn<'a> {
    /// Number of rows.
    #[must_use]
    pub const fn len(&self) -> usize {
        match self {
            Self::Float(values) => values.len(),
            Self::Decimal { values, .. } => values.len(),
        }
    }

    /// Whether the column has no rows.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn validate(&self, column: &'static str) -> Result<(), ColumnarError> {
        match self {
            Self::Float(values) => match values.iter().position(|value| !value.is_finite()) {
                Some(row) => Err(ColumnarError::InvalidValue { column, row }),
                None => Ok(()),
            },
            Self::Decimal { scale, .. } if *scale > MAX_DECIMAL_SCALE => {
                Err(ColumnarError::InvalidScale(*scale))
            }
            Self::Decimal { .. } => Ok(()),
        }
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "the forecasting engine is floating point; exact decimals stay in the digest"
    )]
    fn to_f64(self) -> Cow<'a, [f64]> {
        match self {
            Self::Float(values) => Cow::Borrowed(values),
            Self::Decimal { values, scale } => {
                let divisor = 10_f64.powi(i32::from(scale));
                Cow::Owned(values.iter().map(|&value| value as f64 / divisor).collect())
            }
        }
    }
}

fn same_len(column: &'static str, expected: usize, actual: usize) -> Result<(), ColumnarError> {
    if expected == actual {
        Ok(())
    } else {
        Err(ColumnarError::LengthMismatch {
            column,
            expected,
            actual,
        })
    }
}

#[inline]
fn is_blank(value: &str) -> bool {
    match value.as_bytes().first() {
        None => true,
        Some(&b) if b > b' ' && b < 0x7f => false,
        Some(_) => value.trim().is_empty(),
    }
}

fn labels(column: &'static str, values: &[&str]) -> Result<(), ColumnarError> {
    match values.iter().position(|value| is_blank(value)) {
        Some(row) => Err(ColumnarError::InvalidValue { column, row }),
        None => Ok(()),
    }
}

fn distinct_len(values: &[&str]) -> usize {
    let mut seen = HashSet::with_capacity(values.len());
    for &value in values {
        seen.insert(value);
    }
    seen.len()
}

/// A borrowed bitemporal series: one row per observation.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnarSeriesView<'a> {
    effective_time: &'a [i64],
    knowledge_time: &'a [i64],
    values: NumericColumn<'a>,
    censored: &'a [bool],
    markings: BTreeSet<String>,
}

impl<'a> ColumnarSeriesView<'a> {
    /// Validate equal column lengths, finite floats and the decimal scale.
    ///
    /// # Errors
    ///
    /// [`ColumnarError`] on an empty series, a length mismatch or an invalid value.
    pub fn new(
        effective_time: &'a [i64],
        knowledge_time: &'a [i64],
        values: NumericColumn<'a>,
        censored: &'a [bool],
        markings: BTreeSet<String>,
    ) -> Result<Self, ColumnarError> {
        let rows = effective_time.len();
        if rows == 0 {
            return Err(ColumnarError::Empty("series"));
        }
        same_len("knowledge_time", rows, knowledge_time.len())?;
        same_len("values", rows, values.len())?;
        same_len("censored", rows, censored.len())?;
        values.validate("values")?;
        Ok(Self {
            effective_time,
            knowledge_time,
            values,
            censored,
            markings,
        })
    }

    /// IFC markings carried by the series.
    #[must_use]
    pub const fn markings(&self) -> &BTreeSet<String> {
        &self.markings
    }
}

/// Forecast intervals calibrated from a columnar series.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnarForecast {
    /// Rolling-origin tournament outcome.
    pub tournament: TournamentResult,
    /// Split conformal calibrator fit on the winner's out-of-sample residuals.
    pub calibrator: SplitConformalCalibrator,
    /// One calibrated interval per horizon step.
    pub intervals: Vec<ConformalInterval>,
    /// Markings inherited from the series.
    pub markings: BTreeSet<String>,
    /// Commitment to the series columns, markings and configuration.
    pub input_sha256: String,
}

/// Run the bitemporal tournament over borrowed columns and calibrate
/// `(1 - alpha)` split conformal intervals around every point forecast.
///
/// # Errors
///
/// [`ColumnarError`] when the tournament, the calibration or the digest refuses.
pub fn forecast_from_columnar(
    view: &ColumnarSeriesView<'_>,
    config: &TournamentConfig,
    alpha: f64,
) -> Result<ColumnarForecast, ColumnarError> {
    let values = view.values.to_f64();
    let series: Vec<BitemporalSeriesPoint> = view
        .effective_time
        .iter()
        .zip(view.knowledge_time)
        .zip(values.iter())
        .zip(view.censored)
        .map(
            |(((&effective_time, &knowledge_time), &value), &censored)| BitemporalSeriesPoint {
                effective_time,
                knowledge_time,
                value,
                censored,
            },
        )
        .collect();
    let tournament = run_bitemporal_tournament(&series, config)?;
    let calibrator =
        SplitConformalCalibrator::from_residuals(&tournament.calibration_residuals, alpha)?;
    let intervals = tournament
        .point_forecasts
        .iter()
        .map(|&point| calibrator.predict_interval(point))
        .collect::<Result<Vec<_>, _>>()?;
    let input_sha256 = hash_series(view, config, alpha);
    Ok(ColumnarForecast {
        tournament,
        calibrator,
        intervals,
        markings: view.markings.clone(),
        input_sha256,
    })
}

/// Borrowed supply options: one row per resource with a unit cost and a
/// per-period capacity.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnarOptimizationInput<'a> {
    resources: &'a [&'a str],
    unit_costs: &'a [f64],
    capacities: &'a [f64],
    markings: BTreeSet<String>,
}

impl<'a> ColumnarOptimizationInput<'a> {
    /// Validate equal lengths, unique non-blank resources, finite costs and
    /// finite non-negative capacities.
    ///
    /// # Errors
    ///
    /// [`ColumnarError`] on an empty input, a length mismatch or an invalid value.
    pub fn new(
        resources: &'a [&'a str],
        unit_costs: &'a [f64],
        capacities: &'a [f64],
        markings: BTreeSet<String>,
    ) -> Result<Self, ColumnarError> {
        let rows = resources.len();
        if rows == 0 {
            return Err(ColumnarError::Empty("optimization input"));
        }
        same_len("unit_costs", rows, unit_costs.len())?;
        same_len("capacities", rows, capacities.len())?;
        labels("resources", resources)?;
        same_len("resources", rows, distinct_len(resources))?;
        NumericColumn::Float(unit_costs).validate("unit_costs")?;
        NumericColumn::Float(capacities).validate("capacities")?;
        if let Some(row) = capacities.iter().position(|capacity| *capacity < 0.0) {
            return Err(ColumnarError::InvalidValue {
                column: "capacities",
                row,
            });
        }
        Ok(Self {
            resources,
            unit_costs,
            capacities,
            markings,
        })
    }
}

/// Demand bounds of one horizon period taken from a calibrated interval.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ForecastBound {
    /// Zero-based horizon period.
    pub period: usize,
    /// Point forecast floored at zero: the hard service floor.
    pub p50: f64,
    /// Calibrated upper bound floored at `p50`: the coverage target.
    pub upper: f64,
}

/// One planned quantity.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanDecision {
    /// Zero-based horizon period.
    pub period: usize,
    /// Resource name.
    pub resource: String,
    /// Optimal quantity.
    pub quantity: f64,
}

/// The optimal value of one lexicographic tier.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanStage {
    /// Priority tier wire name.
    pub tier: &'static str,
    /// Stage label.
    pub label: String,
    /// Optimal objective value, when the stage solved.
    pub value: Option<f64>,
}

/// The committed content of a cooperative forecast-to-plan run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CooperativePlan {
    /// Lexicographic solve status.
    pub status: &'static str,
    /// Commitment to the forecast series columns.
    pub forecast_input_sha256: String,
    /// Commitment to the borrowed cost and capacity columns.
    pub constraints_sha256: String,
    /// Commitment to the compiled lexicographic problem.
    pub problem_sha256: String,
    /// Demand bounds per period.
    pub forecast_bounds: Vec<ForecastBound>,
    /// Optimal decisions ordered by period then resource; empty unless optimal.
    pub decisions: Vec<PlanDecision>,
    /// Tier outcomes in strict priority order.
    pub stages: Vec<PlanStage>,
    /// Union of forecast and constraint markings, all within the clearance.
    pub markings: BTreeSet<String>,
}

/// A cooperative plan and the commitment to it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CooperativePlanReceipt {
    /// Committed plan content.
    pub plan: CooperativePlan,
    /// Domain-separated SHA-256 of `plan`.
    pub receipt_sha256: String,
}

fn quantity_name(period: usize, resource: &str) -> String {
    format!("q.{period}.{resource}")
}

fn shortfall_name(period: usize) -> String {
    format!("short.{period}")
}

fn compile_plan(
    forecast_bounds: &[ForecastBound],
    options: &[(&str, f64, f64)],
) -> LexicographicProblem {
    let mut variables = Vec::new();
    let mut constraints = Vec::new();
    let mut cost_terms = Vec::new();
    let mut shortfall_terms = Vec::new();
    for bound in forecast_bounds {
        let quantities: Vec<(String, f64)> = options
            .iter()
            .map(|(resource, _, _)| (quantity_name(bound.period, resource), 1.0))
            .collect();
        variables.extend(options.iter().map(|(resource, _, capacity)| {
            DecisionVariable::continuous(quantity_name(bound.period, resource), 0.0, *capacity)
        }));
        cost_terms.extend(
            options
                .iter()
                .map(|(resource, cost, _)| (quantity_name(bound.period, resource), *cost)),
        );
        let shortfall = shortfall_name(bound.period);
        variables.push(DecisionVariable::continuous(
            shortfall.clone(),
            0.0,
            bound.upper,
        ));
        shortfall_terms.push((shortfall.clone(), 1.0));
        constraints.push(LinearConstraint::ge(
            format!("floor.{}", bound.period),
            quantities.iter().cloned(),
            bound.p50,
        ));
        constraints.push(LinearConstraint::ge(
            format!("cover.{}", bound.period),
            quantities.into_iter().chain([(shortfall, 1.0)]),
            bound.upper,
        ));
    }
    LexicographicProblem {
        variables,
        constraints,
        stages: vec![
            LexicographicStage {
                tier: PriorityTier::SafetyHarmFloor,
                label: "upper_coverage".to_owned(),
                objective: LinearObjective::minimize(shortfall_terms),
                epsilon_tolerance: 0.0,
            },
            LexicographicStage {
                tier: PriorityTier::OperationalTarget,
                label: "cost".to_owned(),
                objective: LinearObjective::minimize(cost_terms),
                epsilon_tolerance: 0.0,
            },
        ],
    }
}

fn solve_plan_greedy(
    forecast_bounds: &[ForecastBound],
    options: &[(&str, f64, f64)],
    config: &SolverConfig,
) -> Option<(SolveStatus, Vec<PlanDecision>, Vec<PlanStage>)> {
    if !forecast_bounds.is_empty() && config.max_simplex_iterations == 0 {
        return None;
    }
    let total_cap: f64 = options.iter().map(|(_, _, cap)| *cap).sum();
    if !total_cap.is_finite() {
        return None;
    }
    let tol = config.feasibility_tolerance;
    if forecast_bounds
        .iter()
        .any(|b| b.p50 > total_cap && b.p50 <= total_cap + tol)
    {
        return None;
    }
    if forecast_bounds.iter().any(|b| b.p50 > total_cap + tol) {
        return Some((
            SolveStatus::Infeasible,
            Vec::new(),
            vec![PlanStage {
                tier: PriorityTier::SafetyHarmFloor.as_str(),
                label: "upper_coverage".to_owned(),
                value: None,
            }],
        ));
    }
    let mut order: Vec<usize> = (0..options.len()).collect();
    order.sort_by(|&a, &b| {
        let ca = options.get(a).map_or(0.0, |(_, c, _)| *c);
        let cb = options.get(b).map_or(0.0, |(_, c, _)| *c);
        ca.total_cmp(&cb).then_with(|| a.cmp(&b))
    });
    let mut opt_shortfall = 0.0_f64;
    let mut opt_cost = 0.0_f64;
    let mut period_qty = vec![0.0_f64; options.len()];
    let mut decisions = Vec::with_capacity(forecast_bounds.len().saturating_mul(options.len()));
    for bound in forecast_bounds {
        opt_shortfall += (bound.upper - total_cap).max(0.0);
        let mut remaining = bound.upper.min(total_cap);
        period_qty.fill(0.0);
        for &r_idx in &order {
            let (_, cost, cap) = options.get(r_idx).copied()?;
            let qty = if cost < 0.0 {
                remaining = (remaining - cap).max(0.0);
                cap
            } else {
                let take = remaining.min(cap);
                remaining -= take;
                take
            };
            let snapped = normalize_float(qty);
            if let Some(slot) = period_qty.get_mut(r_idx) {
                *slot = snapped;
            }
            opt_cost += cost * snapped;
        }
        for ((resource, _, _), &quantity) in options.iter().zip(&period_qty) {
            decisions.push(PlanDecision {
                period: bound.period,
                resource: (*resource).to_owned(),
                quantity,
            });
        }
    }
    if !opt_shortfall.is_finite() || !opt_cost.is_finite() {
        return None;
    }
    Some((
        SolveStatus::Optimal,
        decisions,
        vec![
            PlanStage {
                tier: PriorityTier::SafetyHarmFloor.as_str(),
                label: "upper_coverage".to_owned(),
                value: Some(normalize_float(opt_shortfall)),
            },
            PlanStage {
                tier: PriorityTier::OperationalTarget.as_str(),
                label: "cost".to_owned(),
                value: Some(normalize_float(opt_cost)),
            },
        ],
    ))
}

/// Compile forecast bounds and borrowed cost/capacity columns into a
/// lexicographic program and solve it: every period meets its `p50` floor
/// (hard), shortfall against the calibrated upper bound is minimized
/// (safety tier), then total cost is minimized (operational tier).
///
/// # Errors
///
/// [`ColumnarError::MarkingNotCleared`] before any solve when a forecast or
/// constraint marking is outside `clearance`; otherwise the engine or digest error.
pub fn plan_from_forecast_and_constraints(
    forecast: &ColumnarForecast,
    input: &ColumnarOptimizationInput<'_>,
    clearance: &BTreeSet<String>,
    config: &SolverConfig,
) -> Result<CooperativePlanReceipt, ColumnarError> {
    let markings: BTreeSet<String> = forecast.markings.union(&input.markings).cloned().collect();
    if let Some(marking) = markings.difference(clearance).next() {
        return Err(ColumnarError::MarkingNotCleared(marking.clone()));
    }
    let forecast_bounds: Vec<ForecastBound> = forecast
        .intervals
        .iter()
        .enumerate()
        .map(|(period, interval)| {
            let p50 = interval.point_forecast.max(0.0);
            ForecastBound {
                period,
                p50,
                upper: interval.upper.max(p50),
            }
        })
        .collect();
    let options: Vec<(&str, f64, f64)> = input
        .resources
        .iter()
        .zip(input.unit_costs)
        .zip(input.capacities)
        .map(|((&resource, &cost), &capacity)| (resource, cost, capacity))
        .collect();
    validate_config(config)?;
    let (status, decisions, stages, problem_sha256) = if let Some((status, decisions, stages)) =
        solve_plan_greedy(&forecast_bounds, &options, config)
    {
        let problem_sha256 = hash_plan_problem(&forecast_bounds, &options)?;
        (status, decisions, stages, problem_sha256)
    } else {
        let problem = compile_plan(&forecast_bounds, &options);
        let problem_sha256 = problem.problem_sha256()?;
        let outcome = solve_lexicographic(&problem, config)?;
        let (solution, opts) = (&outcome.solution, options.as_slice());
        let decisions = if outcome.status == SolveStatus::Optimal {
            forecast_bounds
                .iter()
                .flat_map(|bound| {
                    opts.iter().map(move |(resource, _, _)| PlanDecision {
                        period: bound.period,
                        resource: (*resource).to_owned(),
                        quantity: solution
                            .get(&quantity_name(bound.period, resource))
                            .copied()
                            .unwrap_or_default(),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let stages = outcome
            .stages
            .iter()
            .map(|stage| PlanStage {
                tier: stage.tier.as_str(),
                label: stage.label.clone(),
                value: stage.objective_value,
            })
            .collect();
        (outcome.status, decisions, stages, problem_sha256)
    };
    let constraints_sha256 = hash_constraints(input);
    let plan = CooperativePlan {
        status: status.as_str(),
        forecast_input_sha256: forecast.input_sha256.clone(),
        constraints_sha256,
        problem_sha256,
        forecast_bounds,
        decisions,
        stages,
        markings,
    };
    let receipt_sha256 = hash_cooperative_plan(&plan);
    Ok(CooperativePlanReceipt {
        plan,
        receipt_sha256,
    })
}

/// Borrowed lifecycle durations: one row per run.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnarDurationView<'a> {
    ids: &'a [&'a str],
    started_at_ms: &'a [i64],
    ended_at_ms: &'a [i64],
    event_observed: &'a [bool],
}

impl<'a> ColumnarDurationView<'a> {
    /// Validate equal lengths, non-blank ids and non-negative spans. A row
    /// with `event_observed == false` is right-censored at `ended_at_ms`.
    ///
    /// # Errors
    ///
    /// [`ColumnarError`] on an empty view, a length mismatch or an invalid value.
    pub fn new(
        ids: &'a [&'a str],
        started_at_ms: &'a [i64],
        ended_at_ms: &'a [i64],
        event_observed: &'a [bool],
    ) -> Result<Self, ColumnarError> {
        let rows = ids.len();
        if rows == 0 {
            return Err(ColumnarError::Empty("durations"));
        }
        same_len("started_at_ms", rows, started_at_ms.len())?;
        same_len("ended_at_ms", rows, ended_at_ms.len())?;
        same_len("event_observed", rows, event_observed.len())?;
        labels("ids", ids)?;
        if let Some(row) = started_at_ms
            .iter()
            .zip(ended_at_ms)
            .position(|(start, end)| end < start)
        {
            return Err(ColumnarError::InvalidValue {
                column: "ended_at_ms",
                row,
            });
        }
        Ok(Self {
            ids,
            started_at_ms,
            ended_at_ms,
            event_observed,
        })
    }
}

/// Kaplan-Meier survival over borrowed start, end and event-observed columns,
/// with durations in milliseconds.
///
/// # Errors
///
/// [`ColumnarError::Censoring`] when the estimator refuses the durations.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "the survival estimator is floating point over millisecond spans"
)]
pub fn survival_from_columnar(
    view: &ColumnarDurationView<'_>,
) -> Result<SurvivalCurve, ColumnarError> {
    let observations: Vec<CensoredObservation> = view
        .ids
        .iter()
        .zip(view.started_at_ms)
        .zip(view.ended_at_ms)
        .zip(view.event_observed)
        .map(
            |(((&id, &start), &end), &event_observed)| CensoredObservation {
                id: id.to_owned(),
                duration: end.abs_diff(start) as f64,
                event_observed,
                left_bound: None,
                right_bound: None,
            },
        )
        .collect();
    kaplan_meier(&observations).map_err(ColumnarError::from)
}

/// A borrowed OCEL 2.0 log: an event table and an event-to-object relation table.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnarEventLogView<'a> {
    event_ids: &'a [&'a str],
    activities: &'a [&'a str],
    timestamps_ms: &'a [i64],
    latency_us: &'a [u64],
    refused: &'a [bool],
    relation_event: &'a [u32],
    relation_object_types: &'a [&'a str],
    relation_object_ids: &'a [&'a str],
    markings: BTreeSet<String>,
}

/// Borrowed event-table columns of a [`ColumnarEventLogView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventColumns<'a> {
    /// Event identifiers.
    pub event_ids: &'a [&'a str],
    /// Event activities.
    pub activities: &'a [&'a str],
    /// Event timestamps in milliseconds.
    pub timestamps_ms: &'a [i64],
    /// Event service latency in microseconds.
    pub latency_us: &'a [u64],
    /// Whether the event was refused.
    pub refused: &'a [bool],
}

/// Borrowed event-to-object relation columns of a [`ColumnarEventLogView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelationColumns<'a> {
    /// Event row of each relation.
    pub event: &'a [u32],
    /// Object type of each relation.
    pub object_types: &'a [&'a str],
    /// Object id of each relation.
    pub object_ids: &'a [&'a str],
}

impl<'a> ColumnarEventLogView<'a> {
    /// Validate lengths, non-blank labels, unique event ids and in-range relations.
    ///
    /// # Errors
    ///
    /// [`ColumnarError`] on an empty log, a length mismatch or an invalid value.
    pub fn new(
        events: EventColumns<'a>,
        relations: RelationColumns<'a>,
        markings: BTreeSet<String>,
    ) -> Result<Self, ColumnarError> {
        let rows = events.event_ids.len();
        if rows == 0 {
            return Err(ColumnarError::Empty("event log"));
        }
        same_len("activities", rows, events.activities.len())?;
        same_len("timestamps_ms", rows, events.timestamps_ms.len())?;
        same_len("latency_us", rows, events.latency_us.len())?;
        same_len("refused", rows, events.refused.len())?;
        let relation_rows = relations.event.len();
        same_len("object_types", relation_rows, relations.object_types.len())?;
        same_len("object_ids", relation_rows, relations.object_ids.len())?;
        labels("event_ids", events.event_ids)?;
        labels("activities", events.activities)?;
        labels("object_types", relations.object_types)?;
        labels("object_ids", relations.object_ids)?;
        same_len("event_ids", rows, distinct_len(events.event_ids))?;
        if let Some(row) = relations
            .event
            .iter()
            .position(|&event| !usize::try_from(event).is_ok_and(|event| event < rows))
        {
            return Err(ColumnarError::RelationOutOfRange { row });
        }
        Ok(Self {
            event_ids: events.event_ids,
            activities: events.activities,
            timestamps_ms: events.timestamps_ms,
            latency_us: events.latency_us,
            refused: events.refused,
            relation_event: relations.event,
            relation_object_types: relations.object_types,
            relation_object_ids: relations.object_ids,
            markings,
        })
    }

    /// The event-table columns.
    #[must_use]
    pub const fn events(&self) -> EventColumns<'a> {
        EventColumns {
            event_ids: self.event_ids,
            activities: self.activities,
            timestamps_ms: self.timestamps_ms,
            latency_us: self.latency_us,
            refused: self.refused,
        }
    }

    /// The event-to-object relation columns.
    #[must_use]
    pub const fn relations(&self) -> RelationColumns<'a> {
        RelationColumns {
            event: self.relation_event,
            object_types: self.relation_object_types,
            object_ids: self.relation_object_ids,
        }
    }

    /// IFC markings carried by the log.
    #[must_use]
    pub const fn markings(&self) -> &BTreeSet<String> {
        &self.markings
    }
}
