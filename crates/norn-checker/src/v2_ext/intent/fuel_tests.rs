use super::program::{FUEL_ERROR, Program, Row, Shape, V2_RULE_FUEL};
use norn_core::{TurnFuel, Value as Cell};
use norn_ir::v2::ty::CoreType;
use serde_json::json;

#[test]
fn a_conservative_bound_a_cutoff_and_a_rule_overrun_have_distinct_evidence() -> Result<(), String> {
    let text = CoreType::Text { max_bytes: 65_536 };
    let flag = CoreType::Bool;
    let mut costly = vec![json!({"id":1,"ty":text,"op":{"kind":"param","param":1}})];
    for id in 2u32..=12 {
        costly.push(
            json!({"id":id,"ty":text,"op":{"kind":"un","fun":"trim","arg":id.saturating_sub(1)}}),
        );
    }
    let raw = json!({
        "ruleId":"demo.heavy","ruleVersion":"3","params":{"deep":flag,"text":text},"output":text,
        "program":{"params":[{"name":"deep","ty":flag},{"name":"text","ty":text}],"body":{
            "lets":[
                {"id":0,"ty":flag,"op":{"kind":"param","param":0}},
                {"id":14,"ty":text,"op":{"kind":"if","cond":0,
                    "then":{"lets":costly,"result":12},
                    "otherwise":{"lets":[{"id":13,"ty":text,"op":{"kind":"param","param":1}}],"result":13}
                }}
            ],"result":14
        }}
    });
    let inputs = Shape::from([("deep".into(), flag), ("text".into(), text)]);
    let plan = Program::load(&raw, "row", "demo.Item", &inputs)?;
    let mut input = Row::from([
        ("deep".into(), Cell::Bool(false)),
        ("text".into(), Cell::Text("sample".into())),
    ]);
    let row = Row::new();
    let mut effort = TurnFuel::new(100_000);
    let output = plan
        .eval(&row, &input, &mut effort)
        .map_err(|why| why.reason)?;
    assert_eq!(output, Cell::Text("sample".into()));
    input.insert("deep".into(), Cell::Bool(true));
    let cut = plan
        .eval(&row, &input, &mut TurnFuel::new(20))
        .err()
        .ok_or("short analysis unexpectedly finished")?
        .assessment();
    assert_eq!(cut.status, "unknown");
    assert_eq!(
        cut.evidence
            .get("reason")
            .and_then(serde_json::Value::as_str),
        Some(FUEL_ERROR)
    );
    assert!(cut.evidence.get("fuelWitness").is_none());
    let over = plan
        .eval(&row, &input, &mut effort)
        .err()
        .ok_or("expensive branch fit the rule budget")?
        .writer("demo.create");
    let dependent = over.on_target("demo.Record").assessment();
    let over = over.assessment();
    assert_eq!(
        dependent.evidence.get("fuelWitness"),
        over.evidence.get("fuelWitness")
    );
    assert!(
        dependent
            .evidence
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|why| why.starts_with("demo.Record: demo.create: "))
    );
    assert_eq!(over.status, "unknown");
    let case = over
        .evidence
        .get("fuelWitness")
        .ok_or("missing concrete input")?;
    assert_eq!(case.get("action"), Some(&json!("demo.create")));
    assert_eq!(case.get("budget"), Some(&json!(V2_RULE_FUEL)));
    assert_eq!(case.get("ruleId"), Some(&json!("demo.heavy")));
    assert_eq!(
        case.get("input"),
        Some(&json!({"deep":true,"text":"sample"}))
    );
    assert!(
        case.get("costBound")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|cost| cost > V2_RULE_FUEL)
    );
    Ok(())
}
