#![allow(
    dead_code,
    reason = "each integration-test crate uses a subset of the helpers"
)]
//! Shared helpers for the `norn-decisions` integration tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use norn_decisions::{
    AdmissionError, AdmittedDecision, DecisionBinding, DecisionError, Evaluated, evaluate,
};
use norn_expr::{EvaluationBudget, Number, Value};
use norn_ir::RuleRoot;
use serde_json::Value as Json;

pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub(crate) fn read_json(path: &Path) -> Json {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub(crate) fn value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Number(n) => Value::Number(n.to_string().parse::<Number>().unwrap()),
        Json::String(s) => Value::String(s.clone()),
        Json::Array(xs) => Value::Array(xs.iter().map(value).collect()),
        Json::Object(es) => Value::Object(es.iter().map(|(k, v)| (k.clone(), value(v))).collect()),
    }
}

pub(crate) fn num(text: &str) -> Value {
    Value::Number(text.parse::<Number>().unwrap())
}

pub(crate) fn rule(json: &Json) -> RuleRoot {
    let payload = json.get("ruleFile").and_then(Json::as_str).map_or_else(
        || json.clone(),
        |f| read_json(&repo_root().join(f))["payload"].clone(),
    );
    serde_json::from_value(payload).unwrap()
}

pub(crate) fn binding() -> DecisionBinding {
    DecisionBinding {
        profile_id: "norn-zen/7".into(),
        environment_hash: "sha256:test".into(),
    }
}

pub(crate) fn admit_fixture(fixture: &Json) -> Result<AdmittedDecision, AdmissionError> {
    let root = if fixture.get("ruleFile").is_some() {
        rule(fixture)
    } else {
        rule(&fixture["rule"])
    };
    let subs: BTreeMap<String, RuleRoot> = fixture
        .get("subDecisions")
        .and_then(Json::as_object)
        .map_or_default(|subs| subs.iter().map(|(k, s)| (k.clone(), rule(s))).collect());
    AdmittedDecision::admit(&root, &subs, binding())
}

pub(crate) fn run(
    decision: &AdmittedDecision,
    slice: Value,
    event: Value,
    budget: EvaluationBudget,
) -> Result<Evaluated, DecisionError> {
    evaluate(
        decision,
        &decision.validate_slice(slice)?,
        &decision.type_event(event)?,
        budget,
    )
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "foreign non-exhaustive enum"
)]
pub(crate) fn error_kind(error: &DecisionError) -> String {
    match error {
        DecisionError::Strict { site, .. } => format!("strict:{site}"),
        DecisionError::BudgetExhausted { .. } => "budget_exhausted".into(),
        DecisionError::OutputSchema { .. } => "output_schema".into(),
        DecisionError::InputSchema { .. } => "input_schema".into(),
        DecisionError::InputBinding { .. } => "input_binding".into(),
        DecisionError::DepthLimitExceeded => "depth_limit".into(),
        DecisionError::UnexpectedPending => "unexpected_pending".into(),
        DecisionError::UnsupportedValue { .. } => "unsupported_value".into(),
        DecisionError::InvalidNumber { .. } => "invalid_number".into(),
        other => format!("engine: {other}"),
    }
}

pub(crate) fn admission_kind(error: &AdmissionError) -> &'static str {
    match error {
        AdmissionError::NotDecisionGraph { .. } => "not_decision_graph",
        AdmissionError::WrongContract { .. } => "wrong_contract",
        AdmissionError::NodeNotAdmitted { .. } => "node_not_admitted",
        AdmissionError::NodeSchema { .. } => "node_schema",
        AdmissionError::Import { .. } => "import",
        AdmissionError::UnresolvedSubDecision { .. } => "unresolved_sub_decision",
        AdmissionError::UnusedSubDecision { .. } => "unused_sub_decision",
        AdmissionError::SubDecisionBound { .. } => "sub_decision_bound",
        AdmissionError::InvalidSchema { .. } => "invalid_schema",
        AdmissionError::InvalidDefault { .. } => "invalid_default",
        AdmissionError::InvalidExpression { .. } => "invalid_expression",
        _ => "other",
    }
}

pub(crate) fn member(evaluated: &Evaluated, name: &str) -> Vec<Value> {
    let norn_ir::RuntimeValue::Object(output) =
        norn_ir::runtime::encode(&evaluated.output).unwrap()
    else {
        panic!("output is not a record");
    };
    let Value::Array(items) = norn_decisions::value_from_runtime(&output[name]).unwrap() else {
        panic!("{name} is not a list");
    };
    items
}

pub(crate) fn check_fixture(path: &Path, failures: &mut Vec<String>) -> usize {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let fixture = read_json(path);
    let admitted = admit_fixture(&fixture);
    if let Some(expected) = fixture.get("admissionError").and_then(Json::as_str) {
        match admitted {
            Err(error) if admission_kind(&error) == expected => {}
            Err(error) => {
                failures.push(format!("{name}: refused as {error:?}, expected {expected}"));
            }
            Ok(_) => failures.push(format!("{name}: admitted, expected {expected}")),
        }
        return 1;
    }
    let decision = match admitted {
        Ok(decision) => decision,
        Err(error) => {
            failures.push(format!("{name}: not admitted: {error}"));
            return 0;
        }
    };
    let cases = fixture["cases"].as_array().expect("cases");
    for case in cases {
        let label = format!("{name} / {}", case["name"].as_str().unwrap_or("?"));
        let budget = case
            .get("budget")
            .and_then(Json::as_u64)
            .map_or_else(EvaluationBudget::default, EvaluationBudget::new);
        let outcome = run(
            &decision,
            value(&case["slice"]),
            value(&case["event"]),
            budget,
        );
        match (
            outcome,
            case.get("expect"),
            case.get("error").and_then(Json::as_str),
        ) {
            (Ok(output), Some(expect), None) => {
                for list in ["facts", "commands", "timers"] {
                    let (expected, actual) =
                        (value(&expect[list]), Value::Array(member(&output, list)));
                    if actual != expected {
                        failures.push(format!(
                            "{label}: {list} = {actual:?}, expected {expected:?}"
                        ));
                    }
                }
            }
            (Err(error), None, Some(expected)) if error_kind(&error) != expected => {
                failures.push(format!(
                    "{label}: failed with {error:?}, expected {expected}"
                ));
            }
            (Err(_), None, Some(_)) => {}
            (Ok(output), _, Some(expected)) => {
                failures.push(format!(
                    "{label}: produced {output:?}, expected error {expected}"
                ));
            }
            (Err(error), _, _) => failures.push(format!("{label}: failed with {error}")),
            (Ok(_), None, None) => failures.push(format!("{label}: case has no expectation")),
        }
    }
    cases.len()
}

pub(crate) fn generated_rules(fixture: &str) -> BTreeMap<String, RuleRoot> {
    read_json(&repo_root().join(fixture))
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["kind"] == "rule")
        .map(|a| {
            (
                a["artifactId"].as_str().unwrap().to_owned(),
                rule(&a["payload"]),
            )
        })
        .collect()
}
