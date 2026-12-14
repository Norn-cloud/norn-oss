//! Lower exact metric bounds and forecast-driven supply decisions through
//! the existing goal compiler and columnar planner.

use super::{
    Fact, IntelligenceError, JsonValue, Projection, Receipt, identifier, invalid, receipt,
};
use crate::optimization::{GoalConstraintDecl, MetricBounds, PriorityTier};
use crate::{
    ColumnarOptimizationInput, ColumnarSeriesView, CooperativePlanReceipt, GoalProgramInput,
    NumericColumn, OptimizationReceipt, SolverConfig, TournamentConfig, VariableKind,
    compile_optimization_problem, forecast_from_columnar, lower_spec_to_lexicographic,
    plan_from_forecast_and_constraints, solve_lexicographic,
};
use norn_ir::{LawModality, LawResponse, LawRoot, LawSeverity, PropertyType};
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

fn integer_law_bound(
    program: &norn_ir::v2::core::CoreProgram,
) -> Option<(&str, Option<i128>, Option<i128>)> {
    use norn_ir::v2::core::{BinOp, Literal, Op};
    use norn_ir::v2::ty::CoreType;
    let [a, b, result] = program.body.lets.as_slice() else {
        return None;
    };
    if !program.params.is_empty()
        || !program.tables.is_empty()
        || result.id != program.body.result
        || a.id == b.id
        || a.id == result.id
        || b.id == result.id
        || result.ty != CoreType::Bool
    {
        return None;
    }
    let Op::Bin { fun, lhs, rhs } = &result.op else {
        return None;
    };
    let (read, constant) = if matches!(a.op, Op::Read { .. }) {
        (a, b)
    } else {
        (b, a)
    };
    let (
        Op::Read { path },
        CoreType::Int(domain),
        Op::Const {
            value: Literal::Int(n),
        },
        CoreType::Int(range),
    ) = (&read.op, &read.ty, &constant.op, &constant.ty)
    else {
        return None;
    };
    if path.alias != "self"
        || !path.hops.is_empty()
        || domain.lo != i64::MIN
        || domain.hi != i64::MAX
        || !(range.lo..=range.hi).contains(n)
    {
        return None;
    }
    let reverse = (*lhs, *rhs) == (constant.id, read.id);
    if !reverse && (*lhs, *rhs) != (read.id, constant.id) {
        return None;
    }
    let n = i128::from(*n);
    let bounds = match (fun, reverse) {
        (BinOp::Eq, _) => (Some(n), Some(n)),
        (BinOp::Ge, false) | (BinOp::Le, true) => (Some(n), None),
        (BinOp::Le, false) | (BinOp::Ge, true) => (None, Some(n)),
        (BinOp::Gt, false) | (BinOp::Lt, true) => (Some(n.checked_add(1)?), None),
        (BinOp::Lt, false) | (BinOp::Gt, true) => (None, Some(n.checked_sub(1)?)),
        (
            BinOp::Ne
            | BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Min
            | BinOp::TryMul
            | BinOp::NearestQuotients
            | BinOp::Max
            | BinOp::And
            | BinOp::Or,
            _,
        ) => return None,
    };
    Some((path.property.as_str(), bounds.0, bounds.1))
}

fn error(e: impl std::fmt::Display) -> IntelligenceError {
    IntelligenceError::Solver(e.to_string())
}

impl Projection<'_> {
    pub(super) fn integer_property(
        &self,
        kind: &str,
        field: &str,
    ) -> Result<(), IntelligenceError> {
        if self.types.get(kind).is_some_and(|def| {
            def.properties.iter().any(|p| {
                p.id.as_str() == field && matches!(p.property_type, PropertyType::Integer { .. })
            })
        }) {
            Ok(())
        } else {
            Err(invalid("expected a declared integer measure"))
        }
    }

    /// One scalar decision per fully qualified integer property. An
    /// unconditional pointwise law applies to that value for every instance.
    fn lower_laws(&self, program: &mut GoalProgramInput) -> Result<(), IntelligenceError> {
        let objectives: BTreeMap<_, _> = program
            .objectives
            .iter()
            .map(|o| (o.metric_expr.as_str(), o))
            .collect();
        for (artifact_id, law) in &self.laws {
            let refuse = || invalid(format!("unsupported or unbound law {artifact_id}"));
            if law.condition.is_some()
                || law.timing.is_some()
                || !law.settings.is_empty()
                || !law.exceptions.is_empty()
                || law.severity != LawSeverity::Error
                || !matches!(law.modality, LawModality::Always {})
                || !matches!(&law.scope.root, LawRoot::Entity(name) if name == &law.subject)
                || !matches!(law.scope.object_types.as_slice(), [name] if name == &law.subject)
                || !law.scope.lifecycle_states.is_empty()
                || !law.scope.commitments.is_empty()
            {
                return Err(refuse());
            }
            let LawResponse::Predicate { expression } = &law.response else {
                return Err(refuse());
            };
            let predicate_expr = norn_ir::canonical::canonical_json_of(expression)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .ok_or_else(refuse)?;
            let (field, lower_bound, upper_bound) =
                integer_law_bound(expression).ok_or_else(refuse)?;
            self.integer_property(&law.subject, field)?;
            let key = format!("{}.{field}", law.subject);
            let objective = objectives.get(key.as_str()).ok_or_else(refuse)?;
            program.constraints.push(GoalConstraintDecl {
                id: law.id.clone(),
                goal_id: objective.goal_id.clone(),
                scope_owner: objective.scope_owner.clone(),
                metric_expr: Some(key),
                predicate_expr,
                priority_tier: PriorityTier::ConstitutionalHard,
                non_compensatory: true,
                bounds: MetricBounds {
                    lower_bound,
                    upper_bound,
                    unit_code: objective.bounds.unit_code.clone(),
                },
                source_artifact_id: artifact_id.clone(),
            });
        }
        Ok(())
    }

    /// Integer metric decisions from active goal records and exact bound
    /// predicates. Reject unsupported predicates before invoking the solver.
    pub fn optimize(&self) -> Result<Receipt<JsonValue>, IntelligenceError> {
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
        let mut program = GoalProgramInput::from_goal_records(&records).map_err(error)?;
        if program.objectives.is_empty()
            || program.objectives.iter().any(|obj| {
                obj.weight == 0
                    || !crate::optimization::json::is_metric_ident(&obj.metric_expr)
                    || !program.goal_tiers.contains_key(&obj.goal_id)
            })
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
        self.lower_laws(&mut program)?;
        for (metric, _) in decisions(&program) {
            let (kind, field) = metric
                .rsplit_once('.')
                .ok_or_else(|| invalid("unqualified metric"))?;
            self.integer_property(kind, field)?;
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
        for (metric, bounds) in decisions(&program) {
            let value = result
                .solution
                .get(metric)
                .filter(|v| v.is_finite() && v.fract().abs() == 0.0)
                .ok_or_else(|| invalid("missing or nonintegral decision"))?;
            let exact = format!("{value:.0}").parse::<i128>().map_err(error)?;
            if bounds.lower_bound.is_some_and(|lo| exact < lo)
                || bounds.upper_bound.is_some_and(|hi| exact > hi)
            {
                return Err(invalid("decision violates exact metric bounds"));
            }
        }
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

    /// Forecast one period and plan against available resources. Later revisions,
    /// duplicate observation times and future rows require a new reader slice.
    pub fn plan(
        &self,
        series: &Series,
        supply: &Supply,
    ) -> Result<Receipt<CooperativePlanReceipt>, IntelligenceError> {
        if let Some(law) = self.laws.keys().next() {
            return Err(invalid(format!("unsupported supply law {law}")));
        }
        self.integer_property(&series.kind, &series.value)?;
        self.integer_property(&supply.kind, &supply.capacity)?;
        self.integer_property(&supply.kind, &supply.cost)?;
        identifier(&series.expected_unit)?;
        if series.kind == supply.kind {
            return Err(invalid("ambiguous resource and observation types"));
        }
        let mut observations = BTreeMap::new();
        let mut ids = Vec::new();
        let mut costs = Vec::new();
        let mut capacities = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for &row in &self.history {
            let kind = &row.object.object_type;
            if *kind != series.kind && *kind != supply.kind {
                continue;
            }
            if !seen.insert(&row.object) {
                return Err(invalid(
                    "planning requires a single version per input object",
                ));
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
                        (
                            row.recorded_ms,
                            i128::from(u32::try_from(row.integer(&series.value)?).map_err(error)?),
                        ),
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

fn decisions(program: &GoalProgramInput) -> impl Iterator<Item = (&str, &MetricBounds)> {
    program
        .objectives
        .iter()
        .map(|o| (o.metric_expr.as_str(), &o.bounds))
        .chain(
            program
                .constraints
                .iter()
                .map(|c| (c.metric_expr.as_deref().unwrap_or_default(), &c.bounds)),
        )
}

fn amount(row: &Fact, key: &str) -> Result<f64, IntelligenceError> {
    u32::try_from(row.integer(key)?)
        .map(f64::from)
        .map_err(error)
}
