//! Concrete symbolic-vs-runtime agreement verification (`#78`).
//!
//! Cross-checks concrete integer witnesses emitted by Ring-0 symbolic analyses
//! (such as [`OctagonDomain`] model extraction or law-weakening refutations)
//! against the real [`norn_expr::Expression`] runtime evaluator, surfacing
//! checker-vs-runtime divergences explicitly as [`AgreementVerdict::Misread`]
//! and tracking `compared_paths` vs `uncompared_paths` coverage so gaps are
//! never silently ignored.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{EvaluationBudget, Expression, Number, Value};

use super::octagon::{OctagonConstraint, OctagonDomain};

/// A concrete symbolic witness to cross-check against the real runtime
/// [`norn_expr::Expression`] evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolicWitness {
    /// Deterministic identifier for this witness path.
    pub witness_id: String,
    /// Concrete integer assignments keyed by variable path (supports both
    /// top-level names like `"amount"` and nested paths like `"self.amount"`
    /// or `"input.limit"`).
    pub assignments: BTreeMap<String, i128>,
    /// Outcome predicted by the symbolic checker (`true` = expression holds,
    /// `false` = symbolic counterexample predicting a violation).
    pub symbolic_outcome: bool,
}

/// Classification of one symbolic witness after replaying it through the real
/// runtime evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgreementVerdict {
    /// Symbolic prediction (`true`) matched the concrete runtime boolean result
    /// (`true`).
    Agreed,
    /// Symbolic counterexample (`false`) was confirmed as a real violation by
    /// the runtime evaluator (`false`).
    Violated {
        /// Identifier of the confirmed witness.
        witness_id: String,
        /// Concrete integer assignments that reproduced the violation.
        assignments: BTreeMap<String, i128>,
    },
    /// Symbolic witness did not produce a comparable boolean result at runtime
    /// (compile failure, evaluation error, out-of-range integer, or non-boolean
    /// return value).
    Unconfirmed {
        /// Identifier of the unconfirmed witness.
        witness_id: String,
        /// Concrete integer assignments supplied to the evaluator.
        assignments: BTreeMap<String, i128>,
        /// Concrete runtime error or non-boolean value description.
        runtime_result: String,
    },
    /// Explicit checker-vs-runtime semantic divergence: both produced booleans
    /// and they disagreed.
    Misread {
        /// Identifier of the diverging witness.
        witness_id: String,
        /// Concrete integer assignments where checker and runtime disagreed.
        assignments: BTreeMap<String, i128>,
        /// Boolean outcome predicted by the symbolic checker.
        symbolic_outcome: bool,
        /// Boolean outcome returned by the real runtime evaluator.
        runtime_outcome: bool,
    },
}

/// Direction of a checker-vs-runtime boolean disagreement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MisreadDirection {
    /// Symbolic checker predicted `true` while the runtime returned `false`.
    FalsePositive,
    /// Symbolic checker predicted `false` while the runtime returned `true`.
    FalseNegative,
}

impl MisreadDirection {
    /// Boolean outcome predicted by the symbolic checker.
    #[must_use]
    pub const fn symbolic_outcome(self) -> bool {
        matches!(self, Self::FalsePositive)
    }

    /// Boolean outcome returned by the runtime evaluator.
    #[must_use]
    pub const fn runtime_outcome(self) -> bool {
        matches!(self, Self::FalseNegative)
    }
}

/// Detailed record of one checker-vs-runtime semantic divergence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MisreadDetail {
    /// Identifier of the diverging witness.
    pub witness_id: String,
    /// Concrete integer assignments where checker and runtime disagreed.
    pub assignments: BTreeMap<String, i128>,
    /// Direction of the divergence (makes agreeing outcomes unrepresentable).
    pub direction: MisreadDirection,
}

impl MisreadDetail {
    /// Boolean outcome predicted by the symbolic checker.
    #[must_use]
    pub const fn symbolic_outcome(&self) -> bool {
        self.direction.symbolic_outcome()
    }

    /// Boolean outcome returned by the runtime evaluator.
    #[must_use]
    pub const fn runtime_outcome(&self) -> bool {
        self.direction.runtime_outcome()
    }
}

/// Coverage and verdict summary returned by [`verify_symbolic_agreement`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgreementReport {
    /// Source expression evaluated by the runtime engine.
    pub expression: String,
    /// Per-witness verdicts in input order.
    pub verdicts: Vec<AgreementVerdict>,
    /// Number of witness paths that yielded a concrete boolean runtime comparison.
    pub compared_paths: usize,
    /// Number of witness paths that could not be compared at runtime.
    pub uncompared_paths: usize,
    /// All checker-vs-runtime semantic divergences detected across witnesses.
    pub misreads: Vec<MisreadDetail>,
}

impl AgreementReport {
    /// Returns `true` when zero checker-vs-runtime semantic divergences
    /// (`Misread`) were observed.
    #[must_use]
    pub fn is_sound_agreement(&self) -> bool {
        self.misreads.is_empty()
    }
}

/// Verifies symbolic predictions for `expression` against the real
/// [`norn_expr::Expression`] runtime evaluator across `witnesses`.
///
/// Variable paths in each witness's `assignments` map are bound cleanly into
/// the runtime context object: bare names bind at the root object, while
/// dotted paths such as `self.amount` or `input.limit` build matching nested
/// objects.
#[must_use]
pub fn verify_symbolic_agreement(
    expression: &str,
    witnesses: &[SymbolicWitness],
) -> AgreementReport {
    let mut verdicts = Vec::with_capacity(witnesses.len());
    let mut compared_paths = 0_usize;
    let mut uncompared_paths = 0_usize;
    let mut misreads = Vec::new();

    let compiled = match Expression::compile(expression) {
        Ok(expr) => expr,
        Err(error) => {
            let reason = format!("compile error: {error}");
            for witness in witnesses {
                uncompared_paths = uncompared_paths.saturating_add(1);
                verdicts.push(AgreementVerdict::Unconfirmed {
                    witness_id: witness.witness_id.clone(),
                    assignments: witness.assignments.clone(),
                    runtime_result: reason.clone(),
                });
            }
            return AgreementReport {
                expression: expression.to_owned(),
                verdicts,
                compared_paths,
                uncompared_paths,
                misreads,
            };
        }
    };

    for witness in witnesses {
        match evaluate_witness_bool(&compiled, &witness.assignments) {
            Ok(runtime_outcome) => {
                compared_paths = compared_paths.saturating_add(1);
                if runtime_outcome == witness.symbolic_outcome {
                    if runtime_outcome {
                        verdicts.push(AgreementVerdict::Agreed);
                    } else {
                        verdicts.push(AgreementVerdict::Violated {
                            witness_id: witness.witness_id.clone(),
                            assignments: witness.assignments.clone(),
                        });
                    }
                } else {
                    misreads.push(MisreadDetail {
                        witness_id: witness.witness_id.clone(),
                        assignments: witness.assignments.clone(),
                        direction: if witness.symbolic_outcome {
                            MisreadDirection::FalsePositive
                        } else {
                            MisreadDirection::FalseNegative
                        },
                    });
                    verdicts.push(AgreementVerdict::Misread {
                        witness_id: witness.witness_id.clone(),
                        assignments: witness.assignments.clone(),
                        symbolic_outcome: witness.symbolic_outcome,
                        runtime_outcome,
                    });
                }
            }
            Err(runtime_result) => {
                uncompared_paths = uncompared_paths.saturating_add(1);
                verdicts.push(AgreementVerdict::Unconfirmed {
                    witness_id: witness.witness_id.clone(),
                    assignments: witness.assignments.clone(),
                    runtime_result,
                });
            }
        }
    }

    AgreementReport {
        expression: expression.to_owned(),
        verdicts,
        compared_paths,
        uncompared_paths,
        misreads,
    }
}

/// Deterministically extracts a concrete integer assignment satisfying every
/// constraint in a tightly closed [`OctagonDomain`] over `var_names`.
///
/// Iteratively assigns each variable in sorted name order to the valid integer
/// closest to zero inside `[lower_bound(v), upper_bound(v)]` and re-closes the
/// DBM after every assignment. Because tightly closed integer octagons have
/// exact unary projections, this procedure is exact for satisfiable closed
/// domains.
#[must_use]
pub fn extract_integer_model(
    domain: &OctagonDomain,
    var_names: &[&str],
) -> Option<BTreeMap<String, i128>> {
    let mut work = domain.closed();
    if !work.is_satisfiable() {
        return None;
    }
    let ordered: BTreeSet<&str> = var_names.iter().copied().collect();
    let mut model = BTreeMap::new();
    for name in ordered {
        let Some(var) = work.lookup_var(name) else {
            model.insert(name.to_owned(), 0);
            continue;
        };
        let value = pick_witness_integer(work.lower_bound(var), work.upper_bound(var))?;
        if value.checked_mul(2).is_none()
            || value.checked_neg().and_then(|v| v.checked_mul(2)).is_none()
        {
            return None;
        }
        work.add_constraint(OctagonConstraint::LowerBound { var, bound: value })
            .ok()?;
        work.add_constraint(OctagonConstraint::UpperBound { var, bound: value })
            .ok()?;
        if !work.is_satisfiable() {
            return None;
        }
        model.insert(name.to_owned(), value);
    }
    Some(model)
}

fn pick_witness_integer(lo: Option<i128>, hi: Option<i128>) -> Option<i128> {
    match (lo, hi) {
        (Some(l), Some(h)) if l > h => None,
        (Some(l), Some(h)) if l <= 0 && h >= 0 => Some(0),
        (Some(l), Some(_)) if l > 0 => Some(l),
        (Some(_), Some(h)) => Some(h),
        (Some(l), None) => Some(l.max(0)),
        (None, Some(h)) => Some(h.min(0)),
        (None, None) => Some(0),
    }
}

/// Automatically extracts a concrete integer model from a closed
/// [`OctagonDomain`] over `var_names` and cross-checks it against the real
/// [`norn_expr::Expression`] runtime evaluator.
///
/// If the octagon is unsatisfiable or yields no extractable integer model,
/// records an explicit [`AgreementVerdict::Unconfirmed`] entry with
/// `uncompared_paths == 1` so coverage gaps stay visible.
#[must_use]
pub fn verify_octagon_witness(
    witness_id: &str,
    expression: &str,
    domain: &OctagonDomain,
    var_names: &[&str],
    symbolic_outcome: bool,
) -> AgreementReport {
    let Some(assignments) = extract_integer_model(domain, var_names) else {
        return AgreementReport {
            expression: expression.to_owned(),
            verdicts: vec![AgreementVerdict::Unconfirmed {
                witness_id: witness_id.to_owned(),
                assignments: BTreeMap::new(),
                runtime_result: "octagon domain yielded no extractable integer model".to_owned(),
            }],
            compared_paths: 0,
            uncompared_paths: 1,
            misreads: Vec::new(),
        };
    };
    let witness = SymbolicWitness {
        witness_id: witness_id.to_owned(),
        assignments,
        symbolic_outcome,
    };
    verify_symbolic_agreement(expression, &[witness])
}

/// Cross-checks a candidate law-weakening counterexample against the real
/// runtime evaluator: `old_expr` must refuse it (`Violated`), while `new_expr`
/// and every constraint in `context_constraints` must accept it (`Agreed`).
pub(super) fn confirm_law_counterexample(
    old_expr: &str,
    new_expr: &str,
    context_constraints: &[&str],
    counterexample: &BTreeMap<String, i128>,
) -> bool {
    confirm_single_expr(old_expr, "law_lock.old_refused", counterexample, false)
        && confirm_single_expr(new_expr, "law_lock.new_admitted", counterexample, true)
        && context_constraints
            .iter()
            .all(|ctx| confirm_single_expr(ctx, "law_lock.context_holds", counterexample, true))
}

fn confirm_single_expr(
    expr: &str,
    witness_id: &str,
    assignments: &BTreeMap<String, i128>,
    expected: bool,
) -> bool {
    let zen = if Expression::compile(expr).is_ok() {
        expr.to_owned()
    } else {
        expr.replace("&&", " and ").replace("||", " or ")
    };
    let witness = SymbolicWitness {
        witness_id: witness_id.to_owned(),
        assignments: assignments.clone(),
        symbolic_outcome: expected,
    };
    let report = verify_symbolic_agreement(&zen, &[witness]);
    if !report.is_sound_agreement() || report.compared_paths != 1 {
        return false;
    }
    match report.verdicts.first() {
        Some(AgreementVerdict::Agreed) => expected,
        Some(AgreementVerdict::Violated { .. }) => !expected,
        Some(AgreementVerdict::Unconfirmed { .. } | AgreementVerdict::Misread { .. }) | None => {
            false
        }
    }
}

/// Evaluates `compiled` under `assignments`, requiring a concrete boolean
/// outcome from the real runtime engine.
fn evaluate_witness_bool(
    compiled: &Expression,
    assignments: &BTreeMap<String, i128>,
) -> Result<bool, String> {
    let context = build_runtime_context(assignments)?;
    let evaluation = compiled
        .evaluate(&context, EvaluationBudget::default())
        .map_err(|error| format!("runtime error: {error}"))?;
    match evaluation.value() {
        Value::Bool(flag) => Ok(*flag),
        Value::Null => Err("non-boolean runtime result: null".to_owned()),
        Value::Number(num) => Err(format!("non-boolean runtime result: {num}")),
        Value::String(text) => Err(format!("non-boolean runtime result: {text:?}")),
        Value::Array(_) => Err("non-boolean runtime result: array".to_owned()),
        Value::Object(_) => Err("non-boolean runtime result: object".to_owned()),
    }
}

/// Builds a deterministic [`Value::Object`] binding every variable path in
/// `assignments`, supporting both top-level keys (`amount`) and nested dotted
/// object paths (`self.amount`, `input.limit`, `self.order.total`).
fn build_runtime_context(assignments: &BTreeMap<String, i128>) -> Result<Value, String> {
    let mut root = BTreeMap::new();
    for (path, value) in assignments {
        let number = value
            .to_string()
            .parse::<Number>()
            .map_err(|error| format!("unrepresentable integer `{value}` for `{path}`: {error}"))?;
        let segments: Vec<&str> = path.split('.').collect();
        insert_nested_path(&mut root, &segments, Value::Number(number))?;
    }
    Ok(Value::Object(root))
}

fn insert_nested_path(
    object: &mut BTreeMap<String, Value>,
    segments: &[&str],
    leaf: Value,
) -> Result<(), String> {
    let Some((first, rest)) = segments.split_first() else {
        return Err("empty variable path".to_owned());
    };
    if first.is_empty() {
        return Err("empty segment in variable path".to_owned());
    }
    if rest.is_empty() {
        if let Some(Value::Object(_)) = object.get(*first) {
            return Err(format!("variable path conflict at `{first}`"));
        }
        object.insert((*first).to_owned(), leaf);
        return Ok(());
    }
    let entry = object
        .entry((*first).to_owned())
        .or_insert_with(|| Value::Object(BTreeMap::new()));
    match entry {
        Value::Object(child) => insert_nested_path(child, rest, leaf),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            Err(format!("variable path conflict at `{first}`"))
        }
    }
}
