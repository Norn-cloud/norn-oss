use super::Q_DEV;
use super::keyed_view::{Test, serve};
use serde_json::{Value, json};

const SOURCE: &str = include_str!("../../../tests/fixtures/v2/weighted_goal.ts");
const EVALUATE: &str = "/v1/goals/ops.balance/evaluate";

fn run(
    source: &str,
    check: impl FnOnce(&dyn Fn(&str, &str, &str, u16) -> Test<Value>) -> Test,
) -> Test {
    serve(source, &json!({}), |call| {
        for (trip, travel, fare) in [("T1", "30", "100.00"), ("T2", "90", "50.00")] {
            let body = json!({
                "ids": {"trip": trip},
                "input": {"ref": trip, "stops": 3, "travel": travel, "fare": fare},
                "idempotencyKey": trip,
            });
            call(
                "clerk",
                "/v2/actions/ops.add",
                Q_DEV,
                &body.to_string(),
                200,
            )?;
        }
        check(&|role, path, body, status| call(role, path, Q_DEV, body, status))
    })
}

fn column(answer: &Value, name: &str) -> Vec<Value> {
    answer
        .get("terms")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|term| term.get(name).cloned())
        .collect()
}

#[test]
fn a_goal_scores_its_objectives_under_declared_and_live_weights() -> Test {
    let source = SOURCE
        .replace(r#"fare: T.protected("ops.private", T.decimal({"#, "fare: T.decimal({")
        .replace(
            "    })),\n  },\n  unique",
            "    }),\n    note: T.protected(\"ops.private\", T.option(T.text({ maxBytes: 8 }))),\n  },\n  unique",
        );
    assert!(source.contains("fare: T.decimal(") && source.contains("note: "));
    run(&source, |call| {
        let declared = call("clerk", EVALUATE, "{}", 200)?;
        assert_eq!(declared.get("goalId"), Some(&json!("ops.balance")));
        assert_eq!(
            declared.get("constraints"),
            Some(&json!(["ops.some_stops"]))
        );
        assert_eq!(declared.get("markings"), Some(&json!([])));
        assert_eq!(column(&declared, "value"), ["150.00", "120", "2"]);
        assert_eq!(column(&declared, "unit"), ["EGP", "min", "trip"]);
        assert_eq!(column(&declared, "weight"), [4, 3, 1]);
        assert_eq!(
            column(&declared, "contribution"),
            ["0.600000", "-6.000000", "0.285714"]
        );
        assert_eq!(declared.get("score"), Some(&json!("-5.114286")));

        let live = r#"{"weights":{"takings":10,"driving":1}}"#;
        let live = call("clerk", EVALUATE, live, 200)?;
        assert_eq!(column(&live, "weight"), [10, 1, 1]);
        assert_eq!(live.get("score"), Some(&json!("-0.214286")));
        assert_eq!(live.get("snapshotVersion"), declared.get("snapshotVersion"));
        assert_eq!(call("clerk", EVALUATE, "{}", 200)?, declared);
        for refused in [
            r#"{"weights":{"takings":11}}"#,
            r#"{"weights":{"takings":-1}}"#,
            r#"{"weights":{"takings":1.5}}"#,
            r#"{"weights":{"missing":1}}"#,
            r#"{"weights":{"takings":0,"driving":0,"served":0}}"#,
            r#"{"priority":1}"#,
        ] {
            let answer = call("clerk", EVALUATE, refused, 400)?;
            assert!(answer.get("terms").is_none() && answer.get("score").is_none());
        }
        Ok(())
    })
}

#[test]
fn a_goal_is_refused_whole_when_one_objective_is_withheld() -> Test {
    run(SOURCE, |call| {
        call("assistant", "/v1/views/ops.totals", "", 200)?;
        call("assistant", "/v1/views/ops.takings", "", 403)?;
        let unknown = call("clerk", "/v1/goals/ops.missing/evaluate", "{}", 403)?;
        assert_eq!(unknown.get("code"), Some(&json!("goal.withheld")));
        for role in ["clerk", "assistant", "guest"] {
            for body in [
                "{}",
                r#"{"weights":{"takings":0}}"#,
                r#"{"weights":{"takings":99}}"#,
            ] {
                assert_eq!(call(role, EVALUATE, body, 403)?, unknown, "{role} {body}");
            }
        }
        Ok(())
    })
}
