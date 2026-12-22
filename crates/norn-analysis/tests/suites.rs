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

fn rows(value: Value) -> Result<Vec<Row>, serde_json::Error> {
    serde_json::from_value(value)
}

fn run(goal: &Value, view: &ViewIrV2, rows: &[Row]) -> Result<Value, Box<dyn std::error::Error>> {
    let goal: AnalysisGoal = serde_json::from_value(goal.clone())?;
    Ok(serde_json::to_value(
        evaluate(&goal, view, rows).map_err(|blocker| format!("{blocker:?}"))?,
    )?)
}

#[test]
fn planted_answers_are_found() -> Outcome {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../fixtures/analysis/known-answers.json"
    ))?;
    assert!(!cases.is_empty());
    for case in cases {
        let columns = case["columns"].as_object().ok_or("columns")?;
        let columns = columns
            .iter()
            .map(|(name, ty)| (name.as_str(), ty.clone()))
            .collect::<Vec<_>>();
        let answer = run(
            &case["goal"],
            &view(&columns)?,
            &rows(case["rows"].clone())?,
        )?;
        for (path, expected) in case["expect"].as_object().ok_or("expect")? {
            assert_eq!(
                answer.pointer(path),
                Some(expected),
                "{} {path}",
                case["name"]
            );
        }
    }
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
