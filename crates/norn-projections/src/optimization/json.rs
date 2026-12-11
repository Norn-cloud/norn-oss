use std::collections::BTreeMap;

use super::{
    ConflictEvidence, GoalConflictKind, GoalConstraintDecl, GoalObjectiveDecl,
    OptimizationCompileError, OptimizationProblemSpec,
};
use norn_ir::JsonValue;

impl OptimizationProblemSpec {
    /// Serialize the compiled spec with deterministic member and array order.
    /// Exact integer fields use decimal strings to preserve their full range.
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        object([
            (
                "hardConstraints",
                array(self.hard_constraints.iter().map(constraint)),
            ),
            (
                "lexicographicTiers",
                array(self.lexicographic_tiers.iter().map(|tier| {
                    object([
                        ("tier", string(tier.tier.as_str())),
                        ("objectives", array(tier.objectives.iter().map(objective))),
                    ])
                })),
            ),
            (
                "decisionVariables",
                array(self.decision_variables.iter().map(string)),
            ),
            (
                "unitBindings",
                JsonValue::Object(
                    self.unit_bindings
                        .iter()
                        .map(|(metric, unit)| (metric.clone(), string(unit)))
                        .collect(),
                ),
            ),
            (
                "conflicts",
                array(self.conflicts.iter().map(|finding| {
                    let kind = match finding.kind {
                        GoalConflictKind::HardConstraintContradiction => {
                            "hard_constraint_contradiction"
                        }
                        GoalConflictKind::PriorityInversion => "priority_inversion",
                        GoalConflictKind::OpposingObjectives => "opposing_objectives",
                        GoalConflictKind::UnitDimensionMismatch => "unit_dimension_mismatch",
                    };
                    let evidence = match finding.evidence {
                        ConflictEvidence::Structural => "structural",
                        ConflictEvidence::Refuted => "refuted",
                    };
                    object([
                        ("kind", string(kind)),
                        ("evidence", string(evidence)),
                        ("localId", string(&finding.local_id)),
                        ("globalId", string(&finding.global_id)),
                        ("message", string(&finding.message)),
                    ])
                })),
            ),
        ])
    }
}

fn object<const N: usize>(entries: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn array(entries: impl Iterator<Item = JsonValue>) -> JsonValue {
    JsonValue::Array(entries.collect())
}

fn string(value: impl AsRef<str>) -> JsonValue {
    JsonValue::String(value.as_ref().to_owned())
}

fn optional(value: Option<impl ToString>) -> JsonValue {
    value.map_or(JsonValue::Null, |value| {
        JsonValue::String(value.to_string())
    })
}

fn objective(value: &GoalObjectiveDecl) -> JsonValue {
    object([
        ("id", string(&value.id)),
        ("goalId", string(&value.goal_id)),
        ("scopeOwner", string(&value.scope_owner)),
        ("metricExpr", string(&value.metric_expr)),
        ("direction", string(value.direction.as_str())),
        ("priorityTier", string(value.priority_tier.as_str())),
        ("targetValue", optional(value.target_value)),
        ("lowerBound", optional(value.bounds.lower_bound)),
        ("upperBound", optional(value.bounds.upper_bound)),
        ("unitCode", optional(value.bounds.unit_code.as_deref())),
        ("weight", string(value.weight.to_string())),
        ("epsilonTolerance", optional(value.epsilon_tolerance)),
    ])
}

fn constraint(value: &GoalConstraintDecl) -> JsonValue {
    object([
        ("id", string(&value.id)),
        ("goalId", string(&value.goal_id)),
        ("scopeOwner", string(&value.scope_owner)),
        ("metricExpr", optional(value.metric_expr.as_deref())),
        ("predicateExpr", string(&value.predicate_expr)),
        ("priorityTier", string(value.priority_tier.as_str())),
        ("nonCompensatory", JsonValue::Bool(value.non_compensatory)),
        ("lowerBound", optional(value.bounds.lower_bound)),
        ("upperBound", optional(value.bounds.upper_bound)),
        ("unitCode", optional(value.bounds.unit_code.as_deref())),
        ("sourceArtifactId", string(&value.source_artifact_id)),
    ])
}

pub(super) struct Fields<'a> {
    pub(super) values: &'a BTreeMap<String, JsonValue>,
    context: &'a str,
    pub(super) records: bool,
}

impl<'a> Fields<'a> {
    pub(super) fn new(
        value: &'a JsonValue,
        context: &'a str,
        records: bool,
    ) -> Result<Self, OptimizationCompileError> {
        let JsonValue::Object(values) = value else {
            return Err(OptimizationCompileError::InvalidInput(format!(
                "`{context}` must be an object"
            )));
        };
        Ok(Self {
            values,
            context,
            records,
        })
    }

    pub(super) fn key<'key>(&self, lowered: &'key str, record: &'key str) -> &'key str {
        if self.records { record } else { lowered }
    }

    pub(super) fn invalid(&self, key: &str, expected: &str) -> OptimizationCompileError {
        OptimizationCompileError::InvalidInput(format!(
            "`{}.{key}` must be {expected}",
            self.context
        ))
    }

    pub(super) fn required(&self, key: &str) -> Result<&'a JsonValue, OptimizationCompileError> {
        self.values
            .get(key)
            .ok_or_else(|| self.invalid(key, "present"))
    }

    pub(super) fn string(&self, key: &str) -> Result<&'a str, OptimizationCompileError> {
        let JsonValue::String(value) = self.required(key)? else {
            return Err(self.invalid(key, "a string"));
        };
        Ok(value)
    }

    pub(super) fn optional_string(
        &self,
        key: &str,
    ) -> Result<Option<String>, OptimizationCompileError> {
        let Some(value) = self.values.get(key) else {
            return Ok(None);
        };
        if matches!(value, JsonValue::Null) {
            return Ok(None);
        }
        self.string(key).map(|value| Some(value.to_owned()))
    }

    pub(super) fn integer(&self, key: &str) -> Result<Option<i128>, OptimizationCompileError> {
        let Some(value) = self.values.get(key) else {
            return Ok(None);
        };
        match value {
            JsonValue::Null => Ok(None),
            JsonValue::Number(n)
                if n.is_finite()
                    && n.abs() <= 9_007_199_254_740_991.0
                    && n.trunc().to_bits() == n.to_bits() =>
            {
                format!("{n:.0}")
                    .parse::<i128>()
                    .map(Some)
                    .map_err(|error| {
                        OptimizationCompileError::InvalidInput(format!(
                            "invalid `{}.{key}` integer: {error}",
                            self.context
                        ))
                    })
            }
            JsonValue::Number(_)
            | JsonValue::Bool(_)
            | JsonValue::String(_)
            | JsonValue::Array(_)
            | JsonValue::Object(_) => Err(self.invalid(key, "an exact integer")),
        }
    }

    pub(super) fn parse<T>(
        &self,
        key: &str,
        parse: fn(&str) -> Option<T>,
    ) -> Result<T, OptimizationCompileError> {
        let value = self.string(key)?;
        parse(value).ok_or_else(|| {
            OptimizationCompileError::InvalidInput(format!(
                "unknown value `{value}` for `{}.{key}`",
                self.context
            ))
        })
    }
}

pub(crate) fn is_metric_ident(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
}

fn parse_bound_atom(atom: &str) -> Option<(String, Option<i128>, Option<i128>)> {
    let atom = atom
        .trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .trim();
    for op in [">=", "<=", "==", ">", "<"] {
        let Some((lhs, rhs)) = atom.split_once(op) else {
            continue;
        };
        let lhs = lhs.trim();
        let rhs = rhs.trim();
        if is_metric_ident(lhs)
            && let Ok(bound) = rhs.parse::<i128>()
        {
            return match op {
                ">=" => Some((lhs.to_owned(), Some(bound), None)),
                "<=" => Some((lhs.to_owned(), None, Some(bound))),
                "==" => Some((lhs.to_owned(), Some(bound), Some(bound))),
                ">" => bound
                    .checked_add(1)
                    .map(|lo| (lhs.to_owned(), Some(lo), None)),
                "<" => bound
                    .checked_sub(1)
                    .map(|hi| (lhs.to_owned(), None, Some(hi))),
                _ => None,
            };
        }
        if is_metric_ident(rhs)
            && let Ok(bound) = lhs.parse::<i128>()
        {
            return match op {
                "<=" => Some((rhs.to_owned(), Some(bound), None)),
                ">=" => Some((rhs.to_owned(), None, Some(bound))),
                "==" => Some((rhs.to_owned(), Some(bound), Some(bound))),
                "<" => bound
                    .checked_add(1)
                    .map(|lo| (rhs.to_owned(), Some(lo), None)),
                ">" => bound
                    .checked_sub(1)
                    .map(|hi| (rhs.to_owned(), None, Some(hi))),
                _ => None,
            };
        }
        return None;
    }
    None
}

/// Extract `(metric_expr, lower_bound, upper_bound)` from standard linear
/// comparison predicates such as `cashflow.reserve >= 100` or
/// `cashflow.reserve >= 100 and cashflow.reserve <= 500`.
pub(crate) fn parse_predicate_bounds(
    predicate: &str,
) -> (Option<String>, Option<i128>, Option<i128>) {
    let trimmed = predicate.trim();
    let sep = if trimmed.contains(" && ") {
        " && "
    } else {
        " and "
    };
    let mut metric: Option<String> = None;
    let mut lower: Option<i128> = None;
    let mut upper: Option<i128> = None;
    for clause in trimmed.split(sep) {
        let Some((clause_metric, lo, hi)) = parse_bound_atom(clause) else {
            return (None, None, None);
        };
        if let Some(existing) = &metric {
            if existing != &clause_metric {
                return (None, None, None);
            }
        } else {
            metric = Some(clause_metric);
        }
        if let Some(lo) = lo {
            lower = Some(lower.map_or(lo, |cur| cur.max(lo)));
        }
        if let Some(hi) = hi {
            upper = Some(upper.map_or(hi, |cur| cur.min(hi)));
        }
    }
    (metric, lower, upper)
}
