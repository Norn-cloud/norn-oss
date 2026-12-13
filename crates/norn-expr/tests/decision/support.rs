//! Shared helpers for the decision-engine integration tests.
use norn_expr::{
    EvaluationBudget, Number, Value,
    decision::{AdmittedDecision, DecisionBinding, DecisionError, Evaluated, evaluate},
};
use norn_ir::RuleRoot;
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
pub(crate) fn member(evaluated: &Evaluated, name: &str) -> Vec<Value> {
    let norn_ir::RuntimeValue::Object(output) =
        norn_ir::runtime::encode(&evaluated.output).unwrap()
    else {
        panic!("output is not a record")
    };
    let Value::Array(items) = norn_expr::decision::value_from_runtime(&output[name]).unwrap()
    else {
        panic!("{name} is not a list")
    };
    items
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
