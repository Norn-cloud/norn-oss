use super::decision_support::{admit_fixture, typed};
use norn_expr::decision::{AdmissionError as AE, AdmittedDecision as AD, DecisionError as DE};
use norn_expr::decision::{TypedEvent, ValidatedSlice, evaluate};
use norn_expr::{EvaluationBudget as Eb, Value};
use norn_ir::{FactChange, RuntimeValue};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn admit(variant: &str) -> Result<AD, AE> {
    admit_fixture(&typed(&format!("/principal/{variant}")))
}
fn typed_input(decision: &AD) -> TestResult<(ValidatedSlice, TypedEvent)> {
    let event = Value::object([("document", Value::from("DOC-1"))]);
    let slice = decision.validate_slice(Value::object::<&str>([]))?;
    Ok((slice, decision.type_event(event)?))
}
fn principal(name: &str, held: Value) -> Value {
    Value::object([(name, held)])
}

#[test]
#[allow(clippy::unwrap_in_result, reason = "assertion-only refusal fixtures")]
fn declared_principal_columns_require_a_typed_binding() -> TestResult {
    let decision = admit("reviewer")?;
    let ((slice, event), budget) = (typed_input(&decision)?, Eb::default());
    assert_eq!(decision.principal_inputs().len(), 1);
    let error = evaluate(&decision, &slice, &event, budget).expect_err("missing binding");
    assert!(matches!(error, DE::PrincipalInputUnavailable { .. }));
    let text = error.to_string();
    assert!(text.starts_with("decision.principal_input_unavailable"));
    crate::check_oracle([true, false], |held| -> TestResult {
        let reviewer = principal("isReviewer", Value::Bool(held));
        let bound = decision.bind_principal(event.clone(), reviewer)?;
        let facts = evaluate(&decision, &slice, &bound, budget)?.output.facts;
        let held = RuntimeValue::Bool(held);
        assert!(matches!(facts.as_slice(), [FactChange::Set { value, .. }] if *value == held));
        Ok(())
    })?;
    let secret = Value::from("secret-role-list");
    let both = Value::object([("isReviewer", true.into()), ("ownerOf", secret.clone())]);
    let empty = Value::object::<&str>([]);
    crate::check_property([principal("isReviewer", secret), both, empty], |bad| {
        let bound = decision.bind_principal(event.clone(), bad);
        let error = bound.expect_err("invalid binding");
        let typed_refusal =
            matches!(&error, DE::PrincipalInputType { path } if path.starts_with("principal"));
        let text = error.to_string();
        assert!(typed_refusal && !text.contains("secret"), "{error}");
    });
    Ok(())
}

#[test]
#[allow(clippy::unwrap_in_result, reason = "assertion-only refusal fixtures")]
fn admission_requires_matching_declarations_and_schema() -> TestResult {
    crate::check_property(["column_only", "declaration_only", "mismatch"], |variant| {
        let error = admit(variant).expect_err("unpaired declaration");
        assert!(matches!(&error, AE::InvalidSchema { path, .. } if path.contains("principal")));
    });
    let decision = admit("none")?;
    assert_eq!(decision.principal_inputs(), []);
    let (slice, event) = typed_input(&decision)?;
    let reviewer = principal("isReviewer", Value::Bool(true));
    let bound = decision.bind_principal(event.clone(), reviewer);
    assert!(matches!(bound, Err(DE::PrincipalInputType { .. })));
    let output = evaluate(&decision, &slice, &event, Eb::default())?.output;
    assert_eq!(output.facts, []);
    Ok(())
}

#[test]
fn bindings_are_scoped_to_the_decision_and_principal_schema() -> TestResult {
    let decision = admit("reviewer")?;
    let updated = admit("owner")?;
    crate::check_oracle([true, false], |flag| -> TestResult {
        let reviewer = principal("isReviewer", Value::Bool(flag));
        let (_, foreign_event) = typed_input(&admit("foreign")?)?;
        let bound = decision.bind_principal(foreign_event, reviewer);
        assert!(matches!(bound, Err(DE::InputBinding { .. })));
        let (slice, event) = typed_input(&decision)?;
        let event = updated.bind_principal(event, principal("isOwner", Value::Bool(flag)))?;
        let result = evaluate(&decision, &slice, &event, Eb::default());
        assert!(matches!(result, Err(DE::InputBinding { .. })));
        Ok(())
    })?;
    Ok(())
}
