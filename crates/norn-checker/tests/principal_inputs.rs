//! PRINCIPAL-INPUT-1: the admission matrix of a `decide` rule's
//! declared principal inputs and the principal attribute catalog.

use crate::ir_fixture as ir;
use std::collections::BTreeSet;

use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const UNDECLARED: &str = "rule.validation.principal_input_undeclared";
const UNKNOWN: &str = "artifact_set.decision.principal_input_unknown";

fn envelope(kind: &str, artifact_id: &str, payload: &Value) -> TestResult<ArtifactEnvelope> {
    Ok(serde_json::from_value(
        ir::Envelope::draft(artifact_id, kind, "expense", artifact_id, "1.0.0")
            .scoped(ir::demo_scope())
            .authored(Some("test.ts"))
            .payload(payload.clone()),
    )?)
}

fn entity() -> TestResult<ArtifactEnvelope> {
    envelope(
        "entity",
        "expense.Expense.entity",
        &ir::entity(ir::object_type(
            "expense.Expense",
            json!([
                ir::primitive_property("expense_id", "text"),
                {"id": "approver_confirmed", "type": {"kind": "boolean"}, "default": false}
            ]),
        )),
    )
}

fn catalog_entries() -> Value {
    json!([
        {"name": "approver", "type": "bool", "source": {"kind": "role"}},
        {"name": "finance", "type": "stringSet",
         "source": {"kind": "roleProfile", "roles": ["approver", "auditor"]}},
        {"name": "id", "type": "string", "source": {"kind": "attribute"}},
        {"name": "level", "type": "long", "source": {"kind": "attribute"}}
    ])
}

fn policy(artifact_id: &str, entries: &Value) -> TestResult<ArtifactEnvelope> {
    envelope(
        "policy",
        artifact_id,
        &json!({
            "accessVersion": "0.1",
            "policyId": artifact_id,
            "rules": [],
            "principalCatalog": entries
        }),
    )
}

fn empty_list() -> Value {
    json!({"type": "array", "items": ir::empty_schema()})
}

/// A decide rule that reads `principal.isApprover` and declares three inputs.
fn rule_payload() -> Value {
    json!({
        "ruleVersion": "2.0",
        "ruleId": "expense.approval.decide",
        "contract": "decide",
        "scopeRequired": ["orgId", "environmentId"],
        "principalInputs": [
            {"name": "isApprover", "kind": {"holdsRole": {"role": "approver", "at": "resource"}}},
            {"name": "financeRoles", "kind": {"roleProfile": {"profile": "finance"}}},
            {"name": "actorId", "kind": {"attribute": {"name": "id"}}}
        ],
        "inputSchema": ir::closed_schema(json!({
                "slice": ir::empty_schema(),
                "event": ir::closed_schema(json!({"expense_id": {"type": "string"}}), &["expense_id"]),
                "principal": ir::closed_schema(json!({
                        "isApprover": {"type": "boolean"},
                        "financeRoles": {"type": "array", "items": {"type": "string"}},
                        "actorId": {"type": "string"}
                    }), &["isApprover", "financeRoles", "actorId"])
            }), &["slice", "event", "principal"]),
        "outputSchema": ir::closed_schema(json!({
                "commands": empty_list(),
                "timers": empty_list(),
                "facts": {"type": "array", "items": ir::closed_schema(json!({
                        "op": {"type": "string", "enum": ["set"]},
                        "objectType": {"type": "string", "enum": ["expense.Expense"]},
                        "key": {"type": "string"},
                        "property": {"type": "string", "enum": ["approver_confirmed"]},
                        "value": {"type": "boolean"}
                    }), &["op", "objectType", "key", "property", "value"])}
            }), &["facts", "commands", "timers"]),
        "graph": ir::decision_table_graph("principal check", &facts("principal.isApprover"))
    })
}

const FACTS_CELL: &str = "/graph/nodes/1/content/rules/0/out_facts";

/// `rule_payload` with the member at each JSON pointer replaced.
fn rule_with(changes: &[(&str, Value)]) -> TestResult<Value> {
    let mut payload = rule_payload();
    for (pointer, value) in changes {
        *payload
            .pointer_mut(pointer)
            .ok_or_else(|| format!("no member at {pointer}"))? = value.clone();
    }
    Ok(payload)
}

/// The error codes of checking the entity, `policies` and one rule together.
fn codes(rule: &Value, policies: &[ArtifactEnvelope]) -> TestResult<BTreeSet<String>> {
    let mut artifacts = vec![entity()?];
    artifacts.extend_from_slice(policies);
    artifacts.push(envelope("rule", "expense.approval.decide.rule", rule)?);
    Ok(crate::checker_fixture::check_set(&artifacts, &[])
        .into_iter()
        .filter(norn_checker::Diagnostic::is_error)
        .map(|finding| finding.code.as_str().to_owned())
        .collect())
}

fn catalog() -> TestResult<Vec<ArtifactEnvelope>> {
    Ok(vec![policy("expense.access.policy", &catalog_entries())?])
}

fn facts(value: &str) -> Value {
    json!(format!(
        "[{{op: 'set', objectType: 'expense.Expense', key: event.expense_id, property: 'approver_confirmed', value: {value}}}]"
    ))
}

proptest::proptest! {

    #[test]
    fn principal_reads_require_declaration_and_matching_catalog(
        suffix in "[a-z]{1,10}",
        declared in proptest::bool::ANY,
        known in proptest::bool::ANY,
    ) {
        let read = if declared {
            "principal.isApprover".to_owned()
        } else {
            format!("principal.other_{suffix}")
        };
        let role = if known {
            "approver".to_owned()
        } else {
            format!("other_{suffix}")
        };
        let rule = rule_with(&[
            (FACTS_CELL, facts(&read)),
            ("/principalInputs/0/kind/holdsRole/role", json!(role)),
        ])
        .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let policies =
            catalog().map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let findings = codes(&rule, &policies)
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        assert_eq!(findings.is_empty(), declared && known);
        if !declared {
            assert!(findings.contains(UNDECLARED));
        }
        if declared && !known {
            assert!(findings.contains(UNKNOWN));
        }
    }
}
