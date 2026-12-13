//! Exact decimal evaluation and admission checks for `decisionTableNode`.
use super::decision_support::{binding, num};
use norn_expr::{
    EvaluationBudget, Value,
    decision::{AdmittedDecision, evaluate},
};
use norn_ir::{RuleRoot, RuntimeValue};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

const RULE_JSON: &str = include_str!("../fixtures/decision/decimal_table_rule.json");

#[test]
fn decision_table_exact_decimals_duplicate_cells_and_refusals()
-> Result<(), Box<dyn std::error::Error>> {
    let base: Json = serde_json::from_str(RULE_JSON)?;
    let rule: RuleRoot = serde_json::from_value(base.clone())?;
    let admitted = AdmittedDecision::admit(&rule, &BTreeMap::new(), binding())?;
    crate::check_oracle(0_u32..=50, |n| -> Result<(), Box<dyn std::error::Error>> {
        for tier in ["gold", "silver", "bronze"] {
            let amount = n.to_string();
            let tenths = if tier == "bronze" {
                n.saturating_mul(11)
            } else {
                n.saturating_mul(10).saturating_add(2)
            };
            let expected = format!("{}.{}", tenths / 10, tenths % 10);
            let slice = admitted.validate_slice(Value::object([
                ("amount", num(&amount)),
                ("tier", Value::String(tier.into())),
            ]))?;
            let event =
                admitted.type_event(Value::object([("kind", Value::String("k".into()))]))?;
            let res = evaluate(&admitted, &slice, &event, EvaluationBudget::default())?;
            assert_eq!(
                res.output.commands.first().and_then(|c| c.get("total")),
                Some(&RuntimeValue::from_json_text(&expected)?)
            );
        }
        Ok(())
    })?;
    let dup = json!([{"_id":"d","cond":"slice.tier == 'a'","out_facts":"[]","out_cmds":"[{actionId:'p',total:slice.amount + 0.1}]","out_timers":"[]"},{"_id":"d","cond":"slice.tier == 'b'","out_facts":"[]","out_cmds":"[{actionId:'p',total:slice.amount + 0.2}]","out_timers":"[]"}]);
    for (label, ptr, val) in [
        (
            "unary",
            "/graph/nodes/1/content/inputs/0",
            json!({"id":"cond","name":"Condition","field":"slice.tier"}),
        ),
        (
            "pass_through",
            "/graph/nodes/1/content/passThrough",
            json!(true),
        ),
        (
            "loop",
            "/graph/nodes/1/content/executionMode",
            json!("loop"),
        ),
        ("dup_id", "/graph/nodes/1/content/rules", dup),
    ] {
        let mut mutated = base.clone();
        *mutated.pointer_mut(ptr).ok_or(label)? = val;
        let bad: RuleRoot = serde_json::from_value(mutated)?;
        let err = AdmittedDecision::admit(&bad, &BTreeMap::new(), binding())
            .err()
            .ok_or_else(|| format!("{label} must be refused"))?;
        assert!(!err.to_string().is_empty(), "{label}");
    }
    Ok(())
}
