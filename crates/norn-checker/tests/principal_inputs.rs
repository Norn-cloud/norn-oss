use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeSet;
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const UNDECLARED: &str = "rule.validation.principal_input_undeclared";
const UNKNOWN: &str = "artifact_set.decision.principal_input_unknown";
const INPUTS: &str = include_str!("../../norn-cell/tests/fixtures/principal-inputs.json");

fn codes(read: &str, role: &str) -> TestResult<BTreeSet<String>> {
    let documents: Vec<Value> = serde_json::from_str(INPUTS)?;
    let mut artifacts = Vec::<ArtifactEnvelope>::new();
    for mut doc in documents {
        match doc.get("artifactId").and_then(Value::as_str) {
            Some("expense.Expense.entity" | "expense.access.policy") => {}
            Some("expense.approval.decide.rule") => {
                *doc.pointer_mut("/payload/principalInputs/0/kind/holdsRole/role")
                    .ok_or("approver role")? = json!(role);
                let cell = doc
                    .pointer_mut("/payload/graph/nodes/1/content/rules/0/out_facts")
                    .ok_or("compiled fact program")?;
                let mut program: norn_ir::v2::core::CoreProgram =
                    serde_json::from_value(cell.take())?;
                let mut reads = 0_usize;
                for binding in &mut program.body.lets {
                    if let norn_ir::v2::core::Op::Read { path } = &mut binding.op
                        && path.alias == "principal"
                        && path.property.0 == "isApprover"
                    {
                        path.property = norn_ir::PropertyId(read.into());
                        reads = reads.saturating_add(1);
                    }
                }
                assert_eq!(reads, 1);
                *cell = serde_json::to_value(program)?;
            }
            _ => continue,
        }
        artifacts.push(serde_json::from_value(doc)?);
    }
    assert_eq!(artifacts.len(), 3);
    Ok(crate::checker_fixture::codes(
        &crate::checker_fixture::check_set(&artifacts, &[]),
    ))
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
        let findings = codes(&read, &role).expect("compiled principal scenario");
        assert_eq!(findings.is_empty(), declared && known);
        if !declared {
            assert!(findings.contains(UNDECLARED));
        }
        if declared && !known {
            assert!(findings.contains(UNKNOWN));
        }
    });
}
