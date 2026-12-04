use norn_expr::{Expression, TurnFuel, Value as ExprValue};
use norn_ir::ActionRoot;

use crate::cell_host::JsonObject;
use crate::decision_commit::TypeCatalog;

use super::input::action_expression_context;
use super::slice::LoadedActionSlice;
use super::types::{ActionPreconditionOutcome, ActionPreconditionOutcomeRef, ActionRefusal};

/// Evaluates every declared action precondition over the derived input and the
/// authorized slice, carrying forward the derivations' remaining fuel.
pub(super) fn check_action_preconditions<X>(
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    input: &JsonObject,
    slice: &LoadedActionSlice,
    remaining_fuel: &mut TurnFuel,
    receipt_evidence_bytes: &mut usize,
    max_receipt_bytes: usize,
) -> Result<Vec<ActionPreconditionOutcome>, ActionRefusal<X>> {
    let aggregates = (!action.aggregates.is_empty()).then_some(&slice.aggregates);
    let context =
        action_expression_context(input, &slice.values, aggregates).map_err(|reason| {
            ActionRefusal::PreconditionFailed {
                precondition: action
                    .preconditions
                    .first()
                    .map_or_else(String::new, |expression| expression.as_str().to_owned()),
                reason: Some(reason),
            }
        })?;
    let catalog_env = action
        .slice
        .first()
        .map(|entry| &entry.object_type)
        .or_else(|| {
            action
                .aggregates
                .first()
                .map(|aggregate| &aggregate.object_type)
        })
        .map(|object_type| catalog.expression_environment(object_type))
        .transpose()
        .map_err(|reason| ActionRefusal::PreconditionFailed {
            precondition: String::new(),
            reason: Some(reason),
        })?;
    let env =
        norn_expr::schema::action_environment(action, catalog_env.as_ref(), action.derive.len())
            .map_err(|reason| ActionRefusal::PreconditionFailed {
                precondition: String::new(),
                reason: Some(reason),
            })?;
    let mut outcomes = Vec::with_capacity(action.preconditions.len());
    for (index, precondition) in action.preconditions.iter().enumerate() {
        let source = precondition.as_str();
        let refusal = |reason| ActionRefusal::PreconditionFailed {
            precondition: source.to_owned(),
            reason,
        };
        let expression =
            Expression::compile(source).map_err(|error| refusal(Some(error.to_string())))?;
        let attempt = remaining_fuel.spend(|budget| {
            expression.evaluate_admitted_metered(&context, budget, &env, &norn_expr::Type::Bool)
        });
        let evaluated = attempt
            .result
            .map_err(|error| refusal(Some(error.to_string())))?;
        if let (Some(observer), ExprValue::Bool(satisfied)) = (catalog.observer, evaluated.value())
        {
            observer.precondition(index, *satisfied);
        }
        match evaluated.value() {
            ExprValue::Bool(true) => {
                let encoded =
                    norn_ir::canonical::canonical_json_of(&ActionPreconditionOutcomeRef {
                        expression: source,
                        satisfied: true,
                    })
                    .map_err(|error| refusal(Some(error.to_string())))?;
                let overhead = if outcomes.is_empty() { 24 } else { 1 };
                let next_bytes = (*receipt_evidence_bytes)
                    .saturating_add(encoded.len())
                    .saturating_add(overhead);
                if next_bytes > max_receipt_bytes {
                    return Err(ActionRefusal::InputBoundExceeded {
                        subject: "action call receipt evidence".to_owned(),
                        actual_bytes: next_bytes,
                        max_bytes: max_receipt_bytes,
                    });
                }
                *receipt_evidence_bytes = next_bytes;
                outcomes.push(ActionPreconditionOutcome {
                    expression: source.to_owned(),
                    satisfied: true,
                });
            }
            ExprValue::Bool(false) => return Err(refusal(None)),
            ExprValue::Null
            | ExprValue::Number(_)
            | ExprValue::String(_)
            | ExprValue::Array(_)
            | ExprValue::Object(_) => {
                return Err(refusal(Some(
                    "the expression did not evaluate to a boolean".to_owned(),
                )));
            }
        }
    }
    Ok(outcomes)
}
