use std::collections::BTreeMap;

use norn_decisions::{
    AdmissionError, AdmittedDecision, DecisionError, TypedEvent, ValidatedSlice, evaluate,
};
use norn_expr::{EvaluationBudget, Value};
use norn_ir::{FactChange, RuntimeValue};
use serde_json::{Value as Json, json};

use super::support::{binding, rule};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn record(fields: &Json) -> Json {
    let required: Vec<_> = fields
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key)
        .collect();
    json!({"type":"object","additionalProperties":false,"required":required,"properties":fields})
}

#[expect(clippy::indexing_slicing, reason = "fixed fixture paths")]
fn fixture(id: &str, declaration: Option<&str>, column: Option<&str>) -> Json {
    let mut input = json!({"slice": record(&json!({})), "event": record(&json!({"document":{"type":"string"}}))});
    if let Some(name) = column {
        input["principal"] = record(&json!({(name): {"type":"boolean"}}));
    }
    let facts = if column == Some("isReviewer") {
        "[{op:'set', objectType:'document.Document', key:event.document, property:'reviewed', value:principal.isReviewer}]"
    } else {
        "[]"
    };
    let list = |items| json!({"type":"array","items":record(&items)});
    let nodes = [
        ("in", "inputNode"),
        ("decision", "decisionTableNode"),
        ("out", "outputNode"),
    ];
    let mut graph_nodes = nodes.map(|(id, kind)| json!({"id":id,"name":id,"type":kind}));
    let outputs =
        ["facts", "commands", "timers"].map(|field| json!({"field":field,"id":field,"name":field}));
    let edges = [("in", "decision"), ("decision", "out")]
        .map(|(src, dst)| json!({"id":src,"sourceId":src,"targetId":dst,"type":"edge"}));
    graph_nodes[1]["content"] = json!({
        "hitPolicy":"first",
        "inputs":[{"id":"condition","name":"condition","type":"expression"}],
        "outputs":outputs,
        "rules":[{"_id":"row","condition":"","facts":facts,"commands":"[]","timers":"[]"}]
    });
    let mut rule = json!({
        "ruleVersion":"2.0", "ruleId":id, "contract":"decide", "scopeRequired":["orgId"],
        "inputSchema":record(&input),
        "outputSchema":record(&json!({
            "commands":list(json!({})), "timers":list(json!({})),
            "facts":list(json!({
                "op":{"type":"string","enum":["set"]},
                "objectType":{"type":"string","enum":["document.Document"]},
                "key":{"type":"string"}, "property":{"type":"string","enum":["reviewed"]},
                "value":{"type":"boolean"}
            }))
        })),
        "graph":{
            "contentType":"application/vnd.gorules.decision",
            "nodes":graph_nodes,
            "edges":edges
        }
    });
    if let Some(name) = declaration {
        rule["principalInputs"] =
            json!([{"name":name,"kind":{"holdsRole":{"role":"reviewer","at":"resource"}}}]);
    }
    rule
}

const ID: &str = "document.review.decide";
const REVIEWER: Option<&str> = Some("isReviewer");

fn admit(
    id: &str,
    declaration: Option<&str>,
    column: Option<&str>,
) -> Result<AdmittedDecision, AdmissionError> {
    AdmittedDecision::admit(
        &rule(&fixture(id, declaration, column)),
        &BTreeMap::new(),
        binding(),
    )
}

fn typed(decision: &AdmittedDecision) -> TestResult<(ValidatedSlice, TypedEvent)> {
    Ok((
        decision.validate_slice(Value::object::<&str>([]))?,
        decision.type_event(Value::object([("document", Value::from("DOC-1"))]))?,
    ))
}

#[test]
#[allow(clippy::unwrap_in_result, reason = "assertion-only refusal fixtures")]
fn declared_principal_columns_require_a_typed_binding() -> TestResult {
    let decision = admit(ID, REVIEWER, REVIEWER)?;
    let (slice, event) = typed(&decision)?;
    let budget = EvaluationBudget::default();
    assert_eq!(decision.principal_inputs().len(), 1);
    let error = evaluate(&decision, &slice, &event, budget).expect_err("missing binding");
    assert!(matches!(
        error,
        DecisionError::PrincipalInputUnavailable { .. }
    ));
    assert!(
        error
            .to_string()
            .starts_with("decision.principal_input_unavailable")
    );

    for held in [true, false] {
        let bound = decision.bind_principal(
            event.clone(),
            Value::object([("isReviewer", Value::Bool(held))]),
        )?;
        let output = evaluate(&decision, &slice, &bound, budget)?.output;
        assert!(
            matches!(output.facts.as_slice(), [FactChange::Set { value, .. }] if *value == RuntimeValue::Bool(held))
        );
    }
    let secret = Value::from("secret-role-list");
    for principal in [
        Value::object([("isReviewer", secret.clone())]),
        Value::object([("isReviewer", Value::Bool(true)), ("ownerOf", secret)]),
        Value::object::<&str>([]),
    ] {
        let error = decision
            .bind_principal(event.clone(), principal)
            .expect_err("invalid binding");
        assert!(
            matches!(&error, DecisionError::PrincipalInputType { path } if path.starts_with("principal"))
        );
        assert!(!error.to_string().contains("secret"), "{error}");
    }
    Ok(())
}

#[test]
#[allow(clippy::unwrap_in_result, reason = "assertion-only refusal fixtures")]
fn admission_requires_matching_declarations_and_schema() -> TestResult {
    for (declaration, column) in [
        (None, REVIEWER),
        (REVIEWER, None),
        (Some("isOwner"), REVIEWER),
    ] {
        let error = admit(ID, declaration, column).expect_err("unpaired declaration");
        assert!(
            matches!(&error, AdmissionError::InvalidSchema { path, .. } if path.contains("principal"))
        );
    }
    let decision = admit(ID, None, None)?;
    assert_eq!(decision.principal_inputs(), []);
    let (slice, event) = typed(&decision)?;
    let principal = Value::object([("isReviewer", Value::Bool(true))]);
    assert!(matches!(
        decision.bind_principal(event.clone(), principal),
        Err(DecisionError::PrincipalInputType { .. })
    ));
    assert_eq!(
        evaluate(&decision, &slice, &event, EvaluationBudget::default())?
            .output
            .facts,
        []
    );
    Ok(())
}

#[test]
fn bindings_are_scoped_to_the_decision_and_principal_schema() -> TestResult {
    let decision = admit(ID, REVIEWER, REVIEWER)?;
    let other = admit("document.other.decide", REVIEWER, REVIEWER)?;
    let (_, foreign_event) = typed(&other)?;
    let principal = Value::object([("isReviewer", Value::Bool(true))]);
    assert!(matches!(
        decision.bind_principal(foreign_event, principal),
        Err(DecisionError::InputBinding { .. })
    ));

    let owner = Some("isOwner");
    let updated = admit(ID, owner, owner)?;
    let (slice, event) = typed(&decision)?;
    let event = updated.bind_principal(event, Value::object([("isOwner", Value::Bool(true))]))?;
    assert!(matches!(
        evaluate(&decision, &slice, &event, EvaluationBudget::default()),
        Err(DecisionError::InputBinding { .. })
    ));
    Ok(())
}
