use crate::ir_fixture as ir;
use norn_ir::v2::core::{CoreProgram, Let, Literal, Op, ReadPath};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, PropertyId};
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeSet;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const UNDECLARED: &str = "rule.validation.principal_input_undeclared";
const UNKNOWN: &str = "artifact_set.decision.principal_input_unknown";
fn envelope(kind: &str, artifact_id: &str, payload: &Value) -> TestResult<ArtifactEnvelope> {
    Ok(serde_json::from_value(
        ir::Envelope::draft(artifact_id, kind, "expense", artifact_id, "1.0.0")
            .scoped(ir::demo_scope())
            .authored(Some(
                "tools/norn-ts/fixtures/decisions/principal-inputs.source.ts",
            ))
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
fn policy(artifact_id: &str) -> TestResult<ArtifactEnvelope> {
    envelope(
        "policy",
        artifact_id,
        &json!({
            "accessVersion": "0.1", "policyId": artifact_id, "rules": [],
            "principalCatalog": [
                {"name": "approver", "type": "bool", "source": {"kind": "role"}},
                {"name": "finance", "type": "stringSet", "source": {"kind": "roleProfile", "roles": ["approver", "auditor"]}},
                {"name": "id", "type": "string", "source": {"kind": "attribute"}},
                {"name": "level", "type": "long", "source": {"kind": "attribute"}}
            ]
        }),
    )
}
fn compiled_set_graph(principal_field: &str) -> TestResult<Value> {
    let mut graph = ir::compiled_governed_artifact("ledger.payable.match_writer.rule")
        .and_then(|doc| doc.pointer("/payload/graph").cloned())
        .ok_or("compiled match_writer graph")?;
    let cell = graph
        .pointer_mut("/nodes/1/content/rules/0/out_facts")
        .ok_or("compiled out_facts")?;
    let mut program: CoreProgram = serde_json::from_value(cell.clone())?;
    let [op, kind, key, prop, val, rec, list] = program.body.lets.as_mut_slice() else {
        return Err("expected compiled 7-let transition program".into());
    };
    let set_text = |binding: &mut Let, text: &str| -> TestResult {
        binding.ty = CoreType::Text {
            max_bytes: u32::try_from(text.len())?,
        };
        binding.op = Op::Const {
            value: Literal::Text(text.to_owned()),
        };
        Ok(())
    };
    set_text(op, "set")?;
    set_text(kind, "expense.Expense")?;
    set_text(prop, "approver_confirmed")?;
    key.op = Op::Read {
        path: ReadPath {
            alias: "event".to_owned(),
            hops: Vec::new(),
            property: PropertyId("expense_id".to_owned()),
        },
    };
    (val.ty, val.op) = (
        CoreType::Bool,
        Op::Read {
            path: ReadPath {
                alias: "principal".to_owned(),
                hops: Vec::new(),
                property: PropertyId(principal_field.to_owned()),
            },
        },
    );
    let parts = [
        ("key", &*key),
        ("objectType", &*kind),
        ("op", &*op),
        ("property", &*prop),
        ("value", &*val),
    ];
    rec.ty = CoreType::Record {
        members: parts
            .iter()
            .map(|(n, b)| ((*n).to_owned(), b.ty.clone()))
            .collect(),
    };
    rec.op = Op::Record {
        fields: parts.iter().map(|(n, b)| ((*n).to_owned(), b.id)).collect(),
    };
    list.ty = CoreType::List {
        elem: Box::new(rec.ty.clone()),
        max_len: 1,
    };
    *cell = serde_json::to_value(&program)?;
    Ok(graph)
}
fn rule_payload(principal_field: &str, role: &str) -> TestResult<Value> {
    let empty_list = json!({"type": "array", "items": ir::empty_schema()});
    Ok(json!({
        "ruleVersion": "2.0", "ruleId": "expense.approval.decide", "contract": "decide",
        "scopeRequired": ["orgId", "environmentId"],
        "principalInputs": [
            {"name": "isApprover", "kind": {"holdsRole": {"role": role, "at": "resource"}}},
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
            "commands": empty_list, "timers": empty_list,
            "facts": {"type": "array", "items": ir::closed_schema(json!({
                "op": {"type": "string", "enum": ["set"]},
                "objectType": {"type": "string", "enum": ["expense.Expense"]},
                "key": {"type": "string"},
                "property": {"type": "string", "enum": ["approver_confirmed"]},
                "value": {"type": "boolean"}
            }), &["op", "objectType", "key", "property", "value"])}
        }), &["facts", "commands", "timers"]),
        "graph": compiled_set_graph(principal_field)?
    }))
}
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
#[test]
fn principal_reads_require_declaration_and_matching_catalog() {
    crate::checker_fixture::hegel(256, |tc| {
        let suffix = tc.draw(gs::from_regex("[a-z]{1,10}"));
        let (declared, known) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
        let read = if declared {
            "isApprover".to_owned()
        } else {
            format!("other_{suffix}")
        };
        let role = if known {
            "approver".to_owned()
        } else {
            format!("other_{suffix}")
        };
        let rule = rule_payload(&read, &role).expect("property fixture");
        let policies = [policy("expense.access.policy").expect("property fixture")];
        let findings = codes(&rule, &policies).expect("property fixture");
        assert_eq!(findings.is_empty(), declared && known);
        if !declared {
            assert!(findings.contains(UNDECLARED));
        }
        if declared && !known {
            assert!(findings.contains(UNKNOWN));
        }
    });
}
