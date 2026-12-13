//! Typed Core invariant evaluation at the commit boundary.

use std::collections::BTreeMap;

use norn_core::{Abs, CoreEnv, EvalExit, Totality, ValidatedInputs, Value, admit_core, eval};
use norn_expr::TurnFuel;
use norn_ir::InvariantOwner;
use norn_ir::RuntimeValue;
use norn_ir::v2::core::ReadSource;
use norn_ir::v2::ty::CoreType;

pub(super) enum CoreInvariantOutcome {
    Satisfied,
    Violated,
    Failed(String),
    BudgetExceeded,
}

/// Evaluate an invariant as a typed, total Core program over the final `self`
/// snapshot. Admission is repeated at the write boundary, so malformed or
/// stale payloads fail closed even if they bypassed the ordinary checker.
pub(super) fn evaluate(
    effective: &crate::decision_commit::EffectiveInvariant<'_>,
    values: &crate::cell_host::JsonObject,
    remaining: &mut TurnFuel,
) -> CoreInvariantOutcome {
    let failed = |reason: String| CoreInvariantOutcome::Failed(reason);
    let owner = match &effective.owner {
        InvariantOwner::Object(name) => name.as_str(),
        InvariantOwner::Interface(name) => name.as_str(),
    };
    let rule = &effective.invariant.rule;
    if !effective.invariant.binds_owner(owner)
        || rule.rule_id != effective.id.as_str()
        || rule.output != CoreType::Bool
        || !rule.params.is_empty()
        || !rule.program.params.is_empty()
    {
        return failed(
            "invariant must bind its owner and name a parameter-free Boolean Core program"
                .to_owned(),
        );
    }
    let env = CoreEnv {
        aliases: BTreeMap::from([("self".to_owned(), ReadSource::Snapshot)]),
        budget: remaining.remaining(),
    };
    let core = match admit_core(rule.program.clone(), &env) {
        Ok(core) => core,
        Err(error) => return failed(format!("invariant core admission failed: {error}")),
    };
    if core.range() != &Abs::Bool {
        return failed("invariant must return Boolean".to_owned());
    }
    match core.totality() {
        Totality::Total => {}
        Totality::Fallible {
            over_budget: true, ..
        } => return CoreInvariantOutcome::BudgetExceeded,
        Totality::Fallible { .. } => {
            return failed("invariant must be total".to_owned());
        }
    }
    if !core.settings().is_empty() || !core.has_only_direct_snapshot_reads() {
        return failed("invariant may read only direct `self` snapshot fields".to_owned());
    }

    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let value = match values.get(path.property.as_str()) {
            Some(value) => {
                if charge_persisted_copy(value, remaining).is_err() {
                    return CoreInvariantOutcome::BudgetExceeded;
                }
                norn_core::persisted::core(ty, value)
            }
            None if matches!(ty, CoreType::Option { .. }) => continue,
            None => None,
        };
        let Some(value) = value else {
            return failed(format!(
                "invariant read {:?} has no compatible stored value",
                path
            ));
        };
        if let Some(value) = value.into_snapshot_read() {
            reads.insert(path.clone(), value);
        }
    }
    if core.report().cost_bound > remaining.remaining() {
        return CoreInvariantOutcome::BudgetExceeded;
    }
    let inputs = match ValidatedInputs::new(&core, Vec::new(), reads) {
        Ok(inputs) => inputs,
        Err(error) => return failed(format!("invariant inputs failed validation: {error}")),
    };
    match eval(&core, &inputs) {
        Ok(report) => {
            remaining.burn(report.fuel_used);
            match report.exit {
                EvalExit::Value(Value::Bool(true)) => CoreInvariantOutcome::Satisfied,
                EvalExit::Value(Value::Bool(false)) => CoreInvariantOutcome::Violated,
                EvalExit::OutOfFuel => CoreInvariantOutcome::BudgetExceeded,
                EvalExit::Trap(trap) => failed(format!("invariant trapped at {:?}", trap.at)),
                EvalExit::Value(_) => failed("invariant returned a non-Boolean value".to_owned()),
            }
        }
        Err(error) => {
            remaining.burn(core.report().cost_bound);
            failed(format!("invariant evaluation failed: {error}"))
        }
    }
}

/// Charge the bounded work of copying a persisted value into Core inputs
/// before `persisted::core` allocates its owned representation. Strings and
/// record keys cost their UTF-8 byte length; containers and scalar leaves
/// each cost one unit. Refuse before growing the traversal stack beyond the
/// available budget.
fn charge_persisted_copy(
    value: &RuntimeValue,
    remaining: &mut TurnFuel,
) -> Result<(), norn_expr::ExprError> {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            RuntimeValue::String(text) => {
                remaining.charge(u64::try_from(text.len()).unwrap_or(u64::MAX).max(1))?;
            }
            RuntimeValue::Array(items) => {
                remaining.charge(1)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(items.len())).unwrap_or(u64::MAX);
                if minimum > remaining.remaining() {
                    return remaining.charge(minimum);
                }
                pending.extend(items.iter());
            }
            RuntimeValue::Object(fields) => {
                remaining.charge(1)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(fields.len())).unwrap_or(u64::MAX);
                if minimum > remaining.remaining() {
                    return remaining.charge(minimum);
                }
                for (name, value) in fields.iter().rev() {
                    remaining.charge(u64::try_from(name.len()).unwrap_or(u64::MAX).max(1))?;
                    pending.push(value);
                }
            }
            RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::Number(_) => {
                remaining.charge(1)?;
            }
        }
    }
    Ok(())
}
