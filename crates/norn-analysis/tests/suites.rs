use norn_analysis::{Row, evaluate};
use norn_ir::v2::analysis::{AnalysisBlocker, AnalysisGoal};
use norn_ir::v2::view::ViewIrV2;
use serde_json::{Value, json};

type Outcome = Result<(), Box<dyn std::error::Error>>;

fn view(columns: &[(&str, Value)]) -> Result<ViewIrV2, serde_json::Error> {
    let select = columns
        .iter()
        .map(|(name, ty)| {
            json!({"name": name, "ty": ty, "value": {"kind": "field", "path": {"property": name}}})
        })
        .collect::<Vec<_>>();
    serde_json::from_value(json!({
        "viewId": "demo.rows", "from": "demo.Row", "select": select,
        "defaultLimit": 100, "maxLimit": 1000
    }))
}

fn int() -> Value {
    json!({"kind": "int", "lo": -1_000_000, "hi": 1_000_000})
}

fn decimal() -> Value {
    json!({"kind": "decimal", "scale": 2, "lo": "-99999999.99", "hi": "99999999.99"})
}

fn text() -> Value {
    json!({"kind": "text", "maxBytes": 64})
}

fn rows(value: Value) -> Result<Vec<Row>, serde_json::Error> {
    serde_json::from_value(value)
}

fn run(goal: &Value, view: &ViewIrV2, rows: &[Row]) -> Result<Value, Box<dyn std::error::Error>> {
    let goal: AnalysisGoal = serde_json::from_value(goal.clone())?;
    Ok(serde_json::to_value(
        evaluate(&goal, view, rows).map_err(|blocker| format!("{blocker:?}"))?,
    )?)
}

fn staffing(budget: &str) -> Value {
    json!({
        "kind": "optimise", "population": "demo.Row", "key": "day",
        "choices": {"min": {"from": "value", "value": "0"}, "max": {"from": "value", "value": "5"}},
        "aim": {"name": "cost", "direction": "minimise",
            "terms": [{"of": "choice", "perUnit": {"from": "column", "column": "cost"}}]},
        "limits": [
            {"name": "demand", "scope": {"over": "eachRow"}, "sense": "atLeast",
             "terms": [{"of": "choice", "perUnit": {"from": "value", "value": "10"}}],
             "amount": {"from": "column", "column": "demand"}},
            {"name": "budget", "scope": {"over": "all"}, "sense": "atMost",
             "terms": [{"of": "choice", "perUnit": {"from": "column", "column": "cost"}}],
             "amount": {"from": "value", "value": budget}}
        ],
        "maxSteps": 1000
    })
}

#[test]
fn plan_is_proved_or_names_the_clash_and_smallest_change() -> Outcome {
    let view = view(&[("day", text()), ("cost", decimal()), ("demand", int())])?;
    let rows = rows(json!([
        {"day": "a", "cost": "20.50", "demand": 15},
        {"day": "b", "cost": "10.25", "demand": 31}
    ]))?;
    let plan = run(&staffing("82.00"), &view, &rows)?;
    assert_eq!(plan.pointer("/options/0/status"), Some(&json!("proved")));
    assert_eq!(plan.pointer("/options/0/aim"), Some(&json!("82.00")));
    let clash = run(&staffing("81.99"), &view, &rows)?;
    assert_eq!(clash["options"], json!([]));
    assert_eq!(clash["conflicts"], json!(["demand", "budget"]));
    assert_eq!(clash["conflictStatus"], json!("proved"));
    assert_eq!(
        clash["relax"][1],
        json!({"limit": "budget", "by": "0.01", "from": "81.99", "to": "82.00"})
    );
    Ok(())
}

#[test]
fn forecast_refuses_gaps_and_late_facts() -> Outcome {
    let view = view(&[("period", int()), ("sales", decimal()), ("known", int())])?;
    let history = |late: i64, skip: i64| {
        rows(Value::Array(
            (1..=30)
                .filter(|period| *period != skip)
                .map(|period| {
                    let known = if period == 5 { late } else { period };
                    json!({"period": period, "sales": format!("{}.00", period % 4), "known": known})
                })
                .collect(),
        ))
    };
    let goal = json!({
        "kind": "forecast", "population": "demo.Row", "period": "period", "measure": "sales",
        "knownAt": "known", "through": 30, "season": 4, "horizon": 2, "minInsideBps": 8000
    });
    let answer = run(&goal, &view, &history(5, 0)?)?;
    assert_eq!(answer.pointer("/points/0/mid"), Some(&json!("3.00")));
    assert_eq!(answer.pointer("/points/1/mid"), Some(&json!("0.00")));
    let goal: AnalysisGoal = serde_json::from_value(goal)?;
    for (rows, blocker) in [
        (history(29, 0)?, AnalysisBlocker::TimeLeakage),
        (history(5, 9)?, AnalysisBlocker::MissingPeriod),
    ] {
        assert_eq!(evaluate(&goal, &view, &rows), Err(blocker));
    }
    Ok(())
}

#[test]
fn unfinished_cases_stay_in_the_waiting_curve() -> Outcome {
    let view = view(&[("id", text()), ("start", int()), ("end", int())])?;
    let rows = rows(Value::Array(
        (0..20)
            .map(|case| {
                let end = if case < 10 { json!(5) } else { Value::Null };
                json!({"id": case.to_string(), "start": 0, "end": end})
            })
            .collect(),
    ))?;
    let goal = json!({"kind": "howLong", "population": "demo.Row", "key": "id",
        "started": "start", "ended": "end", "through": 10});
    let answer = run(&goal, &view, &rows)?;
    assert_eq!(answer["unfinished"], json!(10));
    assert_eq!(answer.pointer("/curve/0/openBps"), Some(&json!(5000)));
    Ok(())
}
