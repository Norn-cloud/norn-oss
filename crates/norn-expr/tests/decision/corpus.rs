//! JDM fixture coverage and Lean hit-policy cases against the real evaluator.
use super::decision_support::{admit_fixture, check_suite, eva, read_json, repo_root, run};
use super::decision_support::{typed, value};
use norn_core::Value as CoreValue;
use norn_expr::{EvaluationBudget as Eb, Value};
use serde_json::json;

#[test]
fn admitted_node_and_lean_l1_hit_policy_corpus() {
    let dir = repo_root().join("crates/norn-expr/tests/fixtures/decision/corpus");
    crate::check_property(["admitted_node_corpus", "lean_l1_hit_policy"], |suite| {
        if suite == "admitted_node_corpus" {
            let entries = std::fs::read_dir(&dir).expect("corpus dir");
            let mut paths: Vec<_> = entries.map(|e| e.expect("entry").path()).collect();
            paths.retain(|p| p.extension().is_some_and(|x| x == "json"));
            paths.sort();
            assert!(paths.len() >= 12, "corpus shrank: {paths:?}");
            let (mut failures, mut checked) = (Vec::new(), 0);
            for path in &paths {
                checked += check_suite(path.to_str().unwrap(), &read_json(path), &mut failures);
            }
            let failed = failures.join("\n");
            assert!(failures.is_empty(), "corpus failures:\n{failed}");
            assert!(checked >= 24, "only {checked} corpus checks ran");
        } else {
            let corpus = include_str!("../../../../verification/kernel-l1/corpus.tsv");
            let original = read_json(&dir.join("strict_table_deny_row.json"));
            let mut count = 0;
            for line in corpus.lines().filter(|line| line.starts_with("table\t")) {
                let fields: Vec<_> = line.split('\t').collect();
                assert_eq!(fields.len(), 4);
                let amount: i64 = fields[2].parse().unwrap();
                let mut fixture = original.clone();
                let nodes = &mut fixture["rule"]["graph"]["nodes"];
                let table = &mut nodes[1]["content"];
                (table["hitPolicy"], table["outputPath"]) = (json!(fields[1]), json!("hit"));
                table["inputs"][0]["field"] = json!("slice.amount");
                table["rules"] = typed("/programs/lean_rules");
                let hit = typed(&format!("/programs/lean_{}", fields[1]));
                nodes[2]["content"]["expressions"][1]["value"] = hit;
                let decision = admit_fixture(&fixture).unwrap();
                let slice = value(&json!({"amount": amount, "limit": 0}));
                let event = value(&json!({"kind": "test"}));
                let evaluated = run(&decision, slice, event, Eb::default()).unwrap();
                let actual = serde_json::to_value(evaluated.output).unwrap();
                let includes = |row: usize| {
                    let cell = typed(&format!("/programs/lean_rules/{row}/c_over"));
                    let subject = vec![CoreValue::Int(amount)];
                    let hit = eva(&cell, subject, &[], Eb::default()).unwrap().result;
                    hit.unwrap().into_value() == Value::Bool(true)
                };
                assert_eq!((includes(0), includes(2)), (amount <= 0, amount > 0));
                let action = |v| json!({"actionId": v});
                let expected: Vec<_> = fields[3].split(',').map(action).collect();
                let lists = (&actual["commands"], &actual["facts"], &actual["timers"]);
                assert_eq!(lists, (&json!(expected), &json!([]), &json!([])), "{line}");
                count += 1;
            }
            assert_eq!(count, 10);
        }
    });
}
