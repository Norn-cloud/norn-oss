use std::collections::BTreeMap;
use norn_expr::{EvaluationBudget, Value, decision::{AdmissionError, AdmittedDecision, DecisionError, TypedEvent, ValidatedSlice, evaluate}};
use norn_ir::{FactChange, RuntimeValue};
use serde_json::{Value as Json, json};
use super::decision_support::{binding, rule};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const BASE_RULE: &str = include_str!("../fixtures/decision/principal_input_rule.json");
const ID: &str = "document.review.decide";
const REVIEWER: Option<&str> = Some("isReviewer");

#[expect(clippy::indexing_slicing, reason = "fixed fixture paths")]
fn fixture(id: &str, declaration: Option<&str>, column: Option<&str>) -> Json {
    let mut rule: Json = serde_json::from_str(BASE_RULE).unwrap_or_default();
    rule["ruleId"] = json!(id);
    if let Some(name) = column {
        rule["inputSchema"]["properties"]["principal"] = json!({"type":"object","additionalProperties":false,"required":[name],"properties":{(name):{"type":"boolean"}}});
        rule["inputSchema"]["required"] = json!(["slice", "event", "principal"]);
    }
    if column == Some("isReviewer") {
        rule["graph"]["nodes"][1]["content"]["rules"][0]["facts"] = json!("[{op:'set', objectType:'document.Document', key:event.document, property:'reviewed', value:principal.isReviewer}]");
    }
    if let Some(name) = declaration {
        rule["principalInputs"] = json!([{"name":name,"kind":{"holdsRole":{"role":"reviewer","at":"resource"}}}]);
    }
    rule
}
fn admit(id: &str, declaration: Option<&str>, column: Option<&str>) -> Result<AdmittedDecision, AdmissionError> { AdmittedDecision::admit(&rule(&fixture(id, declaration, column)), &BTreeMap::new(), binding()) }
fn typed(decision: &AdmittedDecision) -> TestResult<(ValidatedSlice, TypedEvent)> { Ok((decision.validate_slice(Value::object::<&str>([]))?, decision.type_event(Value::object([("document", Value::from("DOC-1"))]))?)) }

#[test]
#[allow(clippy::unwrap_in_result, reason = "assertion-only refusal fixtures")]
fn declared_principal_columns_require_a_typed_binding() -> TestResult {
    let decision = admit(ID, REVIEWER, REVIEWER)?;
    let ((slice, event), budget) = (typed(&decision)?, EvaluationBudget::default());
    assert_eq!(decision.principal_inputs().len(), 1);
    let error = evaluate(&decision, &slice, &event, budget).expect_err("missing binding");
    assert!(matches!(error, DecisionError::PrincipalInputUnavailable { .. }) && error.to_string().starts_with("decision.principal_input_unavailable"));
    crate::check_oracle([true, false], |held| -> TestResult {
        let bound = decision.bind_principal(event.clone(), Value::object([("isReviewer", Value::Bool(held))]))?;
        assert!(matches!(evaluate(&decision, &slice, &bound, budget)?.output.facts.as_slice(), [FactChange::Set { value, .. }] if *value == RuntimeValue::Bool(held)));
        Ok(())
})?;
    let secret = Value::from("secret-role-list");
    for principal in [Value::object([("isReviewer", secret.clone())]), Value::object([("isReviewer", Value::Bool(true)), ("ownerOf", secret)]), Value::object::<&str>([])] {
        let error = decision.bind_principal(event.clone(), principal).expect_err("invalid binding");
        assert!(matches!(&error, DecisionError::PrincipalInputType { path } if path.starts_with("principal")) && !error.to_string().contains("secret"), "{error}");
    }
    Ok(())
}

#[test]
#[allow(clippy::unwrap_in_result, reason = "assertion-only refusal fixtures")]
fn admission_requires_matching_declarations_and_schema() -> TestResult {
    crate::check_property([(None, REVIEWER), (REVIEWER, None), (Some("isOwner"), REVIEWER)], |(decl, col)| {
        let error = admit(ID, decl, col).expect_err("unpaired declaration");
        assert!(matches!(&error, AdmissionError::InvalidSchema { path, .. } if path.contains("principal")));
    });
    let decision = admit(ID, None, None)?;
    assert_eq!(decision.principal_inputs(), []);
    let (slice, event) = typed(&decision)?;
    assert!(matches!(decision.bind_principal(event.clone(), Value::object([("isReviewer", Value::Bool(true))])), Err(DecisionError::PrincipalInputType { .. })));
    assert_eq!(evaluate(&decision, &slice, &event, EvaluationBudget::default())?.output.facts, []);
    Ok(())
}

#[test]
fn bindings_are_scoped_to_the_decision_and_principal_schema() -> TestResult {
    let decision = admit(ID, REVIEWER, REVIEWER)?;
    crate::check_oracle([("foreign_rule", "document.other.decide", "isReviewer"), ("updated_schema", ID, "isOwner")], |(case, other_id, field)| -> TestResult {
        let other = admit(other_id, Some(field), Some(field))?;
        if case == "foreign_rule" {
            let (_, foreign_event) = typed(&other)?;
            assert!(matches!(decision.bind_principal(foreign_event, Value::object([("isReviewer", Value::Bool(true))])), Err(DecisionError::InputBinding { .. })));
        } else {
            let (slice, event) = typed(&decision)?;
            let event = other.bind_principal(event, Value::object([(field, Value::Bool(true))]))?;
            assert!(matches!(evaluate(&decision, &slice, &event, EvaluationBudget::default()), Err(DecisionError::InputBinding { .. })));
        }
        Ok(())
})?;
    Ok(())
}
