//! Lifecycle admission of one decision change: declared defaults on create
//! (initial states: [`crate::lifecycle_init`]), and the effective transition
//! and its guards on fire.
//! Split from `decision_commit` to keep that module within its LOC ceiling.

use norn_expr::TurnFuel;
use norn_ir::{FiringRefusal, PropertyId, Transition, TransitionId};

use super::{DecisionRefusal, TypeCatalog};
use crate::cell_host::{FactKey, JsonObject, JsonValue};

/// Fill declared defaults for lifecycle properties without requiring their
/// final values to already be initial states. Callers that prepare a create
/// still use [`crate::lifecycle_init::with_initial_states`] for that full
/// validation.
pub(crate) fn fill_lifecycle_defaults<X>(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
) -> Result<JsonObject, DecisionRefusal<X>> {
    materialize_lifecycle_defaults(catalog, key, values, false)
}

pub(crate) fn materialize_lifecycle_defaults<X>(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
    validate_initial: bool,
) -> Result<JsonObject, DecisionRefusal<X>> {
    let mut values = values.clone();
    let effective = catalog.lifecycles(&key.object_type);
    if let Some(unresolved) = catalog
        .lifecycle_properties(&key.object_type)
        .into_iter()
        .find(|property| !effective.contains_key(property))
    {
        return Err(DecisionRefusal::UnresolvedLifecycle {
            key: key.clone(),
            lifecycle: unresolved.as_str().to_owned(),
        });
    }
    for lifecycle in effective.into_values() {
        let property = lifecycle.property.as_str();
        let default = catalog
            .default_of(&key.object_type, &lifecycle.property)
            .filter(|_| !values.contains_key(property));
        if let Some(default) = default {
            let default =
                JsonValue::from_ir(default).map_err(|error| DecisionRefusal::InvalidOutput {
                    reason: format!("the default of `{property}`: {error}"),
                })?;
            values.insert(property.to_owned(), default);
        }
        if validate_initial {
            let state = values.get(property).and_then(JsonValue::as_str);
            if !state
                .is_some_and(|state| lifecycle.initial.iter().any(|candidate| candidate == state))
            {
                return Err(DecisionRefusal::InvalidInitialState {
                    key: key.clone(),
                    lifecycle: property.to_owned(),
                    state: state.map(str::to_owned),
                    initial: lifecycle.initial.clone(),
                });
            }
        }
    }
    Ok(values)
}

/// The effective lifecycle of `lifecycle`, then the firing of `transition`
/// from the object's current state under `Lifecycle::fire` — the per-call
/// semantics `norn-checker` uses for `fire_transition` (same codes).
/// Returns the transition and the state it leaves.
pub(crate) fn resolve_transition<X>(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    values: &JsonObject,
    lifecycle: &PropertyId,
    transition: &TransitionId,
) -> Result<(Transition, String), DecisionRefusal<X>> {
    let Some(declared) = catalog.lifecycle(&key.object_type, lifecycle) else {
        let lifecycle_name = lifecycle.as_str().to_owned();
        return Err(
            if catalog
                .lifecycle_properties(&key.object_type)
                .contains(lifecycle)
            {
                DecisionRefusal::UnresolvedLifecycle {
                    key: key.clone(),
                    lifecycle: lifecycle_name,
                }
            } else {
                DecisionRefusal::UnknownLifecycle {
                    key: key.clone(),
                    lifecycle: lifecycle_name,
                }
            },
        );
    };
    let current = values
        .get(lifecycle.as_str())
        .and_then(JsonValue::as_str)
        .map(str::to_owned);
    match declared.fire(transition.as_str(), current.as_deref()) {
        Ok(fired) => Ok((fired.clone(), current.unwrap_or_default())),
        Err(FiringRefusal::UnknownTransition) => Err(DecisionRefusal::UnknownTransition {
            key: key.clone(),
            lifecycle: lifecycle.as_str().to_owned(),
            transition: transition.as_str().to_owned(),
        }),
        Err(FiringRefusal::NotFromState) => Err(DecisionRefusal::NotFromState {
            lifecycle: lifecycle.as_str().to_owned(),
            key: Box::new(key.clone()),
            transition: transition.as_str().to_owned(),
            current,
            from: declared
                .transitions
                .iter()
                .find(|candidate| candidate.id == *transition)
                .map_or_default(|candidate| candidate.from.clone()),
        }),
    }
}

/// Evaluates the guards against the object's state before the change,
/// charging each evaluation to the fuel shared by the decision.
pub(crate) fn check_guards<X>(
    key: &FactKey,
    values: &JsonObject,
    declared: &Transition,
    fuel: &mut TurnFuel,
) -> Result<(), DecisionRefusal<X>> {
    if declared.guards.is_empty() {
        return Ok(());
    }
    let diagnostic = declared
        .guard_refusal_code
        .as_deref()
        .and_then(norn_checker::codes::lookup)
        .map(|entry| entry.code);
    let guard_error = |guard: &str, reason: String| DecisionRefusal::GuardError {
        diagnostic,
        key: Box::new(key.clone()),
        transition: declared.id.as_str().to_owned(),
        guard: guard.to_owned(),
        reason,
    };
    for guard in &declared.guards {
        let fingerprint = norn_checker::lifecycle_guard::fingerprint(guard)
            .unwrap_or_else(|_| "invalid-core-guard".to_owned());
        let core = norn_checker::lifecycle_guard::admit(guard)
            .map_err(|reason| guard_error(&fingerprint, reason))?;
        let units = core.report().cost_bound;
        fuel.charge(units)
            .map_err(|error| guard_error(&fingerprint, error.to_string()))?;
        let mut work = units;
        match norn_checker::lifecycle_guard::evaluate_admitted_runtime_row(&core, values, &mut work)
        {
            Ok(true) => {}
            Ok(false) => {
                return Err(DecisionRefusal::GuardFalse {
                    diagnostic,
                    key: key.clone(),
                    transition: declared.id.as_str().to_owned(),
                    guard: fingerprint,
                });
            }
            Err(reason) => return Err(guard_error(&fingerprint, reason)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn guards_share_fuel() -> Result<(), serde_json::Error> {
        norn_testkit::finite::check_oracle(1..=8, |count| -> Result<(), serde_json::Error> {
            let guard: norn_ir::v2::core::CoreProgram = serde_json::from_value(json!({
                "params": [],
                "body": {
                    "lets": [{
                        "id": 0,
                        "ty": {"kind": "bool"},
                        "op": {"kind": "const", "value": {"kind": "bool", "value": true}}
                    }],
                    "result": 0
                }
            }))?;
            let mut transition = Transition {
                id: TransitionId("close".to_owned()),
                from: vec!["open".to_owned()],
                to: "closed".to_owned(),
                guards: vec![guard; count],
                trigger: None,
                guard_refusal_code: None,
                mode: None,
                compensated_by: None,
                description: None,
            };
            let key = FactKey::new("test.Item", "one");
            let values = JsonObject::new();
            let mut probe = TurnFuel::default();
            assert!(check_guards::<()>(&key, &values, &transition, &mut probe).is_ok());
            transition.guards.extend(transition.guards.first().cloned());
            let mut fuel = TurnFuel::new(probe.spent());
            assert!(matches!(
                check_guards::<()>(&key, &values, &transition, &mut fuel),
                Err(DecisionRefusal::GuardError { reason, .. }) if reason.contains("budget exhausted")
            ));
            assert_eq!(fuel.remaining(), 0);
            Ok(())
        })?;
        Ok(())
    }
}
