//! Lower exact metric bounds and forecast-driven supply decisions through
//! the existing goal compiler and columnar planner.

use super::{
    Fact, IntelligenceError, JsonValue, Projection, Receipt, identifier, invalid, receipt,
};
use crate::{
    ColumnarOptimizationInput, ColumnarSeriesView, CooperativePlanReceipt, GoalProgramInput,
    NumericColumn, OptimizationReceipt, SolverConfig, TournamentConfig, VariableKind,
    compile_optimization_problem, forecast_from_columnar, lower_spec_to_lexicographic,
    plan_from_forecast_and_constraints, solve_lexicographic,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One observed measure per instant, with separate inclusive event and
/// knowledge cutoffs. The input reader must supply a slice within both.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Series {
    pub kind: String,
    pub value: String,
    pub unit: String,
    pub expected_unit: String,
    pub observed_through_ms: i64,
    pub as_of_ms: i64,
}

/// Comparable capacity and cost per resource. The reader supplies one common
/// price scale and currency for the selected cost property.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Supply {
    pub kind: String,
    pub cost: String,
    pub capacity: String,
    pub unit: String,
}

fn error(e: impl std::fmt::Display) -> IntelligenceError {
    IntelligenceError::Solver(e.to_string())
}

impl Projection<'_> {
    fn check_laws(&self) -> Result<(), IntelligenceError> {
        if self.laws.is_empty() {
            Ok(())
        } else {
            Err(invalid(format!(
                "unsupported standalone laws: {:?}",
                self.laws
            )))
        }
    }

    /// Integer metric decisions from active goal records and exact bound
    /// predicates. Reject unsupported predicates before invoking the solver.
    pub fn optimize(&self) -> Result<Receipt<JsonValue>, IntelligenceError> {
        self.check_laws()?;
        let mut rows = Vec::new();
        for &fact in self.latest.values() {
            let kind = fact.object.object_type.as_str();
            if !matches!(
                kind,
                "goals.Goal" | "goals.Constraint" | "goals.Objective" | "goals.Contribution"
            ) {
                continue;
            }
            if fact.text("id")? != fact.object.object_id
                || (kind == "goals.Goal" && fact.text("status")? != "active")
            {
                return Err(invalid("inactive or mismatched goal record"));
            }
            let mut fields = fact.values.clone();
            for (key, links) in &fact.links {
                let [target] = links.as_slice() else {
                    return Err(invalid("expected one goal reference"));
                };
                if fields
                    .insert(key.clone(), JsonValue::String(target.object_id.clone()))
                    .is_some()
                {
                    return Err(invalid("ambiguous goal reference"));
                }
            }
            rows.push((kind, JsonValue::Object(fields)));
        }
        let records: Vec<_> = rows.iter().map(|(kind, row)| (*kind, row)).collect();
        let program = GoalProgramInput::from_goal_records(&records).map_err(error)?;
        if program.objectives.is_empty()
            || program
                .objectives
                .iter()
                .any(|obj| obj.weight == 0 || !program.goal_tiers.contains_key(&obj.goal_id))
        {
            return Err(invalid("expected active objectives with positive weights"));
        }
        for constraint in &program.constraints {
            let (metric, lo, hi) =
                crate::optimization::json::parse_predicate_bounds(&constraint.predicate_expr);
            if metric.is_none()
                || metric != constraint.metric_expr
                || (lo, hi) != (constraint.bounds.lower_bound, constraint.bounds.upper_bound)
                || !program.goal_tiers.contains_key(&constraint.goal_id)
            {
                return Err(invalid(format!(
                    "unsupported or inconsistent goal constraint {}",
                    constraint.id
                )));
            }
        }
        let spec = compile_optimization_problem(&program).map_err(error)?;
        if !spec.conflicts.is_empty() {
            return Err(invalid("conflicting goal program"));
        }
        let kinds = spec
            .decision_variables
            .iter()
            .map(|key| (key.clone(), VariableKind::Integer))
            .collect();
        let problem = lower_spec_to_lexicographic(&spec, &[], &kinds).map_err(error)?;
        let result = solve_lexicographic(&problem, &SolverConfig::default()).map_err(error)?;
        let solve =
            OptimizationReceipt::from_lexicographic_outcome(&problem, &result, None, Vec::new())
                .map_err(error)?;
        receipt(
            b"norn.intelligence.scoped.goals.v1\0",
            &self.snapshot,
            &(&self.source, spec.to_json()),
            solve.to_json(),
        )
    }

    /// Forecast one period and plan against available resources. Revisions,
    /// duplicate observation times and future rows require a new reader slice.
    pub fn plan(
        &self,
        series: &Series,
        supply: &Supply,
    ) -> Result<Receipt<CooperativePlanReceipt>, IntelligenceError> {
        self.check_laws()?;
        identifier(&series.expected_unit)?;
        if series.kind == supply.kind {
            return Err(invalid("ambiguous resource and observation types"));
        }
        let mut observations = BTreeMap::new();
        let mut ids = Vec::new();
        let mut costs = Vec::new();
        let mut capacities = Vec::new();
        for &row in self.latest.values() {
            let kind = &row.object.object_type;
            if *kind != series.kind && *kind != supply.kind {
                continue;
            }
            let unit = if *kind == series.kind {
                &series.unit
            } else {
                &supply.unit
            };
            if row.recorded_ms > series.as_of_ms
                || row.observed_ms > series.observed_through_ms
                || row.text(unit)? != series.expected_unit
            {
                return Err(invalid("outside planning time or unit scope"));
            }
            if *kind == series.kind {
                if observations
                    .insert(
                        row.observed_ms,
                        (row.recorded_ms, i128::from(row.integer(&series.value)?)),
                    )
                    .is_some()
                {
                    return Err(invalid("ambiguous observation time"));
                }
            } else {
                ids.push(row.object.object_id.as_str());
                costs.push(amount(row, &supply.cost)?);
                capacities.push(amount(row, &supply.capacity)?);
            }
        }
        let (times, points): (Vec<_>, Vec<_>) = observations.into_iter().unzip();
        let (recorded, values): (Vec<_>, Vec<_>) = points.into_iter().unzip();
        let censored = vec![false; times.len()];
        let view = ColumnarSeriesView::new(
            &times,
            &recorded,
            NumericColumn::Decimal {
                values: &values,
                scale: 0,
            },
            &censored,
            self.markings.clone(),
        )
        .map_err(error)?;
        let config = TournamentConfig {
            knowledge_cutoff: Some(series.as_of_ms),
            ..TournamentConfig::default()
        };
        let forecast = forecast_from_columnar(&view, &config, 0.2).map_err(error)?;
        let resources =
            ColumnarOptimizationInput::new(&ids, &costs, &capacities, self.markings.clone())
                .map_err(error)?;
        let result = plan_from_forecast_and_constraints(
            &forecast,
            &resources,
            &self.scope.clearance,
            &SolverConfig::default(),
        )
        .map_err(error)?;
        receipt(
            b"norn.intelligence.scoped.plan.v1\0",
            &self.snapshot,
            &(&self.source, series, supply),
            result,
        )
    }
}

fn amount(row: &Fact, key: &str) -> Result<f64, IntelligenceError> {
    u32::try_from(row.integer(key)?)
        .map(f64::from)
        .map_err(error)
}
