//! PROOF-LIFECYCLE-4: complete transition-only graphs with typed Core guards and invariants.
use super::super::{ApprovedContract, Challenge, ChallengeError, DefinitionSource};
use super::finite::{Bounds, Row, Snapshot};
use norn_expr::{EvaluationBudget, Expression, Value};
use norn_ir::{LawModality, LawResponse, PropertyTypeName, RuntimeObject, RuntimeValue};
use std::collections::{BTreeMap, BTreeSet};

const WORK: u64 = 2_000_000;
const EDGES: usize = 16_384;

/// A named declared transition between exact bounded rows.
#[derive(Debug, PartialEq, Eq)]
pub struct Edge {
    /// Index into the complete input snapshot.
    pub from: usize,
    /// Index into the same snapshot; scalar context never changes.
    pub to: usize,
    /// Effective declaration member identity.
    pub transition: String,
}
/// A guard-enabled declared transition whose post-state governing laws refuse
/// (LIFE-SOUND-4): the exit exists in the chart but not in the lawful relation.
#[derive(Debug, PartialEq, Eq)]
pub struct Blocked {
    /// Index of the pre-state row.
    pub from: usize,
    /// Index of the refused post-state row.
    pub to: usize,
    /// Effective declaration member identity.
    pub transition: String,
    /// Identities of the governing laws that the post-state violates, in
    /// snapshot order. Lifting all of them (and only them) admits the step.
    pub laws: Vec<String>,
}
/// Conditional native relation, without evidence or discharge authority.
#[derive(Debug)]
pub struct Graph {
    /// Complete typed rows and applicable source law identities.
    pub inputs: Snapshot,
    /// Declared initial states satisfying every supported governing law.
    pub initial: Vec<usize>,
    /// Guard-enabled steps whose post-state satisfies every governing law.
    /// Unreachable pre-states remain available for local native correspondence.
    pub edges: Vec<Edge>,
    /// Guard-enabled steps refused by post-state governing laws.
    pub blocked: Vec<Blocked>,
}
/// Fresh challenge and pinned graph limits; unsupported profiles remain Unknown.
#[derive(Debug)]
pub struct Batch {
    /// Complete source-bound goal inventory, without modified assessments.
    pub challenge: Challenge,
    /// Canonical exact input profile plus graph resource semantics.
    pub bounds_json: String,
    /// All-or-nothing relation construction, never a partially explored graph.
    pub graph: Result<Graph, String>,
}

fn compile(
    source: &str,
    work: &mut u64,
    fields: &BTreeMap<String, norn_ir::PropertyType>,
) -> Result<Expression, String> {
    let cost = u64::try_from(source.len()).map_err(|_error| "expression source limit")?;
    *work = work
        .checked_sub(cost.saturating_add(1))
        .ok_or("graph work budget exhausted")?;
    let reads =
        norn_expr::expression_read_paths(source, "self").map_err(|error| error.to_string())?;
    if reads
        .iter()
        .any(|path| path.len() != 1 || !path.first().is_some_and(|name| fields.contains_key(name)))
    {
        return Err("lifecycle expression reads outside the frozen scalar subject".into());
    }
    for root in ["input", "actor", "event"] {
        if !norn_expr::expression_read_paths(source, root)
            .map_err(|error| error.to_string())?
            .is_empty()
        {
            return Err(format!("lifecycle expression reads unbound {root} context"));
        }
    }
    Expression::compile(source).map_err(|error| error.to_string())
}
fn boolean(
    expression: &Expression,
    context: &Value,
    work: &mut u64,
    native: &mut u64,
) -> Result<bool, String> {
    *work = work.checked_sub(1).ok_or("graph work budget exhausted")?;
    let attempt = expression.evaluate_metered(context, EvaluationBudget::new((*native).min(*work)));
    *work = work.saturating_sub(attempt.units_used);
    *native = native.saturating_sub(attempt.units_used);
    match attempt.result.map_err(|error| error.to_string())?.value() {
        Value::Bool(value) => Ok(*value),
        Value::Null | Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            Err("graph predicate is not Boolean".into())
        }
    }
}
/// Guards share a decide budget and stop at the first false guard.
fn enabled(guards: &[norn_core::AdmittedCore], row: &Row, work: &mut u64) -> Result<bool, String> {
    let mut native = EvaluationBudget::default().units();
    for guard in guards {
        let units = guard.report().cost_bound;
        native = native
            .checked_sub(units)
            .ok_or("native guard budget exhausted")?;
        *work = work
            .checked_sub(units)
            .ok_or("graph work budget exhausted")?;
        let mut evaluator_work = units;
        if !crate::lifecycle_guard::evaluate_admitted_runtime_row(guard, row, &mut evaluator_work)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}
/// Native shares one decide budget across a write's laws, at one extra unit per expression.
fn law_boolean(
    expression: &Expression,
    context: &Value,
    work: &mut u64,
    native: &mut u64,
) -> Result<bool, String> {
    *native = native.checked_sub(1).ok_or("native law budget exhausted")?;
    boolean(expression, context, work, native)
}
fn key(row: &Row) -> Result<Vec<u8>, String> {
    norn_canonical::canonical_json_exact_of(row).map_err(|error| error.to_string())
}
struct Predicate<'a> {
    identity: &'a str,
    condition: Option<Expression>,
    response: Expression,
    expected: bool,
}
struct InvariantPredicate {
    identity: String,
    core: norn_core::AdmittedCore,
}
fn compile_invariants(
    inputs: &Snapshot,
    work: &mut u64,
) -> Result<Vec<InvariantPredicate>, String> {
    if inputs.invariants.len().saturating_add(inputs.laws.len()) > 128 {
        return Err("more than 128 governing laws and integrity invariants".into());
    }
    if inputs.invariants.is_empty() {
        return Ok(Vec::new());
    }
    let mut compiled = Vec::new();
    for (owner, invariant) in &inputs.invariants {
        let identity = format!("invariant:{owner}:{}", invariant.id.as_str());
        if invariant.rule.rule_id != invariant.id.as_str()
            || !invariant.rule.params.is_empty()
            || invariant.rule.output != norn_ir::v2::ty::CoreType::Bool
        {
            return Err(format!(
                "{identity}: invariant rule envelope is not a parameter-free Boolean"
            ));
        }
        let bytes = norn_canonical::serialize_json_verbatim(&invariant.rule.program)
            .map_err(|error| error.to_string())?;
        *work = work
            .checked_sub(
                u64::try_from(bytes.len())
                    .unwrap_or(u64::MAX)
                    .saturating_add(1),
            )
            .ok_or("graph work budget exhausted")?;
        let core = crate::lifecycle_guard::admit(&invariant.rule.program)
            .map_err(|error| format!("{identity}: {error}"))?;
        *work = work
            .checked_sub(core.report().cost_bound)
            .ok_or("graph work budget exhausted")?;
        compiled.push(InvariantPredicate { identity, core });
    }
    Ok(compiled)
}
fn compile_laws<'a>(inputs: &'a Snapshot, work: &mut u64) -> Result<Vec<Predicate<'a>>, String> {
    if inputs.laws.len() > 128 {
        return Err("more than 128 governing laws".into());
    }
    let mut laws = Vec::new();
    for (identity, law) in &inputs.laws {
        let LawResponse::Predicate { expression } = &law.response else {
            return Err(format!(
                "unsupported lifecycle law {identity}: non-predicate response"
            ));
        };
        if crate::law_support::classify_law_support(law).proof
            != crate::law_support::LawProofSupport::FiniteCheckable
        {
            return Err(format!(
                "unsupported lifecycle law {identity}: timing, exceptions, scope, modality or advisory severity"
            ));
        }
        let condition = law
            .condition
            .as_ref()
            .map(|condition| compile(condition.as_str(), work, &inputs.fields))
            .transpose()
            .map_err(|error| format!("law {identity}: {error}"))?;
        let response = compile(expression.as_str(), work, &inputs.fields)
            .map_err(|error| format!("law {identity}: {error}"))?;
        laws.push(Predicate {
            identity,
            condition,
            response,
            expected: matches!(law.modality, LawModality::Always {}),
        });
    }
    Ok(laws)
}
/// Native charges one unit per typed stored property (date, timestamp, decimal,
/// record) from the invariant budget before dispatching integrity invariants.
fn typed_property_units(fields: &BTreeMap<String, norn_ir::PropertyType>) -> u64 {
    let count = fields
        .values()
        .filter(|ty| {
            matches!(
                ty,
                norn_ir::PropertyType::Date {}
                    | norn_ir::PropertyType::Timestamp { .. }
                    | norn_ir::PropertyType::Decimal { .. }
                    | norn_ir::PropertyType::Record { .. }
            )
        })
        .count();
    u64::try_from(count).unwrap_or(u64::MAX)
}
/// Native evaluates each integrity invariant as an admitted typed Core program,
/// charging its declared evaluator bound against both native and graph budgets.
fn invariant_boolean(
    invariant: &InvariantPredicate,
    row: &RuntimeObject,
    work: &mut u64,
    native: &mut u64,
) -> Result<bool, String> {
    let units = invariant.core.report().cost_bound;
    *native = native
        .checked_sub(units)
        .ok_or("native invariant budget exhausted")?;
    *work = work
        .checked_sub(units)
        .ok_or("graph work budget exhausted")?;
    let mut evaluator_work = units;
    crate::lifecycle_guard::evaluate_admitted_runtime_row(&invariant.core, row, &mut evaluator_work)
}
#[cfg(test)]
fn lawful(laws: &[Predicate<'_>], context: &Value, work: &mut u64) -> Result<bool, String> {
    violated(None, laws, context, &RuntimeObject::new(), work).map(|failing| failing.is_empty())
}
/// The identities of the integrity invariants and governing laws a row violates;
/// every integrity invariant and law is evaluated, as a native write does.
fn violated(
    invariants: Option<(&[InvariantPredicate], u64)>,
    laws: &[Predicate<'_>],
    context: &Value,
    row: &RuntimeObject,
    work: &mut u64,
) -> Result<Vec<String>, String> {
    let mut failing = Vec::new();
    if let Some((invariants, typed_units)) = invariants
        && !invariants.is_empty()
    {
        let mut native = EvaluationBudget::default()
            .units()
            .checked_sub(typed_units)
            .ok_or("native invariant budget exhausted")?;
        for invariant in invariants {
            if !invariant_boolean(invariant, row, work, &mut native)
                .map_err(|error| format!("{}: {error}", invariant.identity))?
            {
                failing.push(invariant.identity.clone());
            }
        }
    }
    let mut native = EvaluationBudget::default().units();
    for law in laws {
        let identity = law.identity;
        let activated = law
            .condition
            .as_ref()
            .map(|expression| law_boolean(expression, context, work, &mut native))
            .transpose()
            .map_err(|error| format!("law {identity}: {error}"))?
            .unwrap_or(true);
        if activated
            && law_boolean(&law.response, context, work, &mut native)
                .map_err(|error| format!("law {identity}: {error}"))?
                != law.expected
        {
            failing.push(identity.to_owned());
        }
    }
    Ok(failing)
}
pub(crate) fn build(inputs: Snapshot, property: &str) -> Result<Graph, String> {
    let mut work = WORK;
    build_within(inputs, property, &mut work)
}

pub(crate) fn build_within(
    inputs: Snapshot,
    property: &str,
    work: &mut u64,
) -> Result<Graph, String> {
    let invariants = compile_invariants(&inputs, work)?;
    let laws = compile_laws(&inputs, work)?;
    let typed_units = typed_property_units(&inputs.fields);
    let invariant_check = (!invariants.is_empty()).then_some((invariants.as_slice(), typed_units));
    let chart = &inputs.machine.lifecycle;
    let transitions: Vec<_> = chart
        .transitions
        .iter()
        .map(|transition| {
            let guards = transition
                .guards
                .iter()
                .map(|guard| {
                    let core = crate::lifecycle_guard::admit(guard)?;
                    let bytes = norn_canonical::serialize_json_verbatim(guard)
                        .map_err(|error| error.to_string())?;
                    let units = u64::try_from(bytes.len())
                        .unwrap_or(u64::MAX)
                        .saturating_add(core.report().cost_bound);
                    *work = work
                        .checked_sub(units)
                        .ok_or("graph work budget exhausted")?;
                    Ok(core)
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("transition {}: {error}", transition.id.as_str()))?;
            Ok((transition, guards))
        })
        .collect::<Result<_, String>>()?;
    let mut rows = BTreeMap::new();
    let mut contexts = Vec::new();
    for (index, row) in inputs.nodes.iter().enumerate() {
        if rows.insert(key(row)?, index).is_some() {
            return Err("duplicate finite scalar valuations".into());
        }
        let value = Value::try_from(&RuntimeValue::Object(row.clone()))
            .map_err(|error| error.to_string())?;
        contexts.push(Value::object([("self", value)]));
    }
    let failing = inputs
        .nodes
        .iter()
        .zip(&contexts)
        .map(|(row, context)| violated(invariant_check, &laws, context, row, work))
        .collect::<Result<Vec<_>, _>>()?;
    let legal: Vec<bool> = failing.iter().map(Vec::is_empty).collect();
    let mut initial = Vec::new();
    let mut edges = Vec::new();
    let mut blocked = Vec::new();
    for (from, (row, allowed)) in inputs.nodes.iter().zip(&legal).enumerate() {
        let Some(RuntimeValue::String(state)) = row.get(property) else {
            return Err("missing finite lifecycle state".into());
        };
        if *allowed && chart.initial.contains(state) {
            initial.push(from);
        }
        for (transition, guards) in &transitions {
            if !transition.from.contains(state) {
                continue;
            }
            if !enabled(guards, row, work)
                .map_err(|error| format!("transition {}: {error}", transition.id.as_str()))?
            {
                continue;
            }
            let mut after = row.clone();
            after.insert(property.into(), RuntimeValue::String(transition.to.clone()));
            let to = *rows
                .get(&key(&after)?)
                .ok_or("transition leaves the declared bounds")?;
            if !*legal.get(to).ok_or("missing post-state law assessment")? {
                if blocked.len() == EDGES {
                    return Err("finite graph edge cap exceeded".into());
                }
                blocked.push(Blocked {
                    from,
                    to,
                    transition: transition.id.as_str().into(),
                    laws: failing.get(to).cloned().unwrap_or_default(),
                });
                continue;
            }
            if edges.len() == EDGES {
                return Err("finite graph edge cap exceeded".into());
            }
            edges.push(Edge {
                from,
                to,
                transition: transition.id.as_str().into(),
            });
        }
    }
    Ok(Graph {
        inputs,
        initial,
        edges,
        blocked,
    })
}

impl ApprovedContract {
    /// Reconstruct admitted inputs before building a complete law-filtered relation.
    /// # Errors
    /// Admission, Challenge or canonical bounds encoding fails; no evidence is issued.
    pub fn lifecycle_graph(
        &self,
        source: &DefinitionSource,
        registry: &BTreeSet<PropertyTypeName>,
        bounds: &Bounds,
    ) -> Result<Batch, ChallengeError> {
        let batch = self.lifecycle_inputs(source, registry, bounds)?;
        let input: serde_json::Value =
            serde_json::from_str(&batch.bounds_json).map_err(|_error| ChallengeError::Closure)?;
        let native = EvaluationBudget::default().units();
        let profile = serde_json::json!({"profile":"norn.lifecycle.graph/4","inputProfile":input,
            "maxLawsAndInvariants":128,"maxEdges":EDGES,"workBudget":WORK,
            "workSemantics":"typed Core canonical bytes, admission, evaluator cost bounds and metered law execution",
            "maxGuardUnits":native,"maxIntegrityInvariantUnits":native,"maxRowLawUnits":native,
            "evaluationSemantics":"each transition check shares the native decide budget across its admitted Core guards; each row's Core integrity invariants share one after typed-property units, and its laws share one, with one extra unit per expression; every unit also charges workBudget; exhaustion is Unknown",
            "initial":"declared initial state satisfying all integrity invariants and supported governing laws",
            "steps":"declared transition guards and all post-state integrity invariants and governing laws; frozen context"});
        let bytes = norn_canonical::canonical_json_exact_of(&profile)
            .map_err(|_error| ChallengeError::Closure)?;
        Ok(Batch {
            challenge: batch.challenge,
            bounds_json: String::from_utf8(bytes).map_err(|_error| ChallengeError::LossyInput)?,
            graph: batch
                .snapshot
                .and_then(|inputs| build(inputs, &bounds.property)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nonlocal_reads_are_unknown_even_in_an_inactive_branch() {
        let fields = BTreeMap::from([("status".into(), norn_ir::PropertyType::Boolean {})]);
        let mut work = WORK;
        assert!(compile("self.status == true", &mut work, &fields).is_ok());
        for expression in [
            "false and actor.role == 'operator'",
            "self.supplier.balance > 0",
            "self",
        ] {
            assert!(Expression::compile(expression).is_ok(), "{expression}");
            assert!(compile(expression, &mut work, &fields).is_err());
        }
    }
    #[test]
    fn a_rows_laws_share_one_native_budget_below_global_work() {
        let law = || Predicate {
            identity: "bounded",
            condition: None,
            response: Expression::compile("len(map([0..69999], # * 2)) > 0").expect("compiled"),
            expected: true,
        };
        let mut work = WORK;
        assert_eq!(lawful(&[law()], &Value::Null, &mut work), Ok(true));
        let cost = WORK.saturating_sub(work);
        assert!((500_001..1_000_000).contains(&cost), "{cost}");
        let mut work = WORK;
        let reason = lawful(&[law(), law()], &Value::Null, &mut work).expect_err("native refuses");
        assert!(reason.starts_with("law bounded:") && work > 0, "{reason}");
    }
}
