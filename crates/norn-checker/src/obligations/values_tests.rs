use super::*;
use proptest::prelude::*;

fn scaled(scale: u64) -> &'static PropertyType {
    let descriptor = json!({"kind":"decimal","scale":scale});
    Box::leak(Box::new(
        serde_json::from_value(descriptor).expect("decimal"),
    ))
}

fn fields() -> Table<'static> {
    let decimal = scaled(2);
    table([("a", decimal, None), ("b", decimal, None)].into_iter())
}

fn evaluator(source: &str, a: i128, b: i128) -> Option<bool> {
    let number = |value: i128| decimal(value, 2).parse::<norn_expr::Number>().ok();
    let record = norn_expr::Value::object([
        ("a", norn_expr::Value::Number(number(a)?)),
        ("b", norn_expr::Value::Number(number(b)?)),
    ]);
    let context = norn_expr::Value::object([("self", record)]);
    let value = norn_expr::Expression::compile(source)
        .ok()?
        .evaluate_exact_metered(&context, norn_expr::EvaluationBudget::default(), None)
        .result
        .ok()?
        .into_value();
    if let norn_expr::Value::Bool(flag) = value {
        Some(flag)
    } else {
        None
    }
}

fn sources() -> impl Strategy<Value = String> {
    let terms = vec!["self.a", "self.b", "self.a + self.b", "self.a - self.b"];
    let atom = (
        prop::sample::select(terms),
        prop::sample::select(vec!["==", "!=", "<", "<=", ">", ">="]),
        -300_i64..300,
    )
        .prop_map(|(left, op, constant)| {
            let magnitude = decimal(i128::from(constant.unsigned_abs()), 2);
            if constant < 0 {
                format!("{left} {op} 0 - {magnitude}")
            } else {
                format!("{left} {op} {magnitude}")
            }
        });
    (
        atom.clone(),
        prop::sample::select(vec!["and", "or"]),
        atom,
        any::<bool>(),
    )
        .prop_map(|(left, joint, right, negate)| {
            let body = format!("{left} {joint} {right}");
            if negate {
                format!("not ({body})")
            } else {
                body
            }
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn verdicts_agree_with_the_real_evaluator(
        source in sources(),
        points in prop::collection::vec((-400_i128..400, -400_i128..400), 1..24),
    ) {
        let fields = fields();
        let normal = normalize(&source, "self", &fields).expect("linear fragment");
        let used: BTreeSet<usize> = (0..2).collect();
        let mut work = u64::MAX;
        let verdict = decide(&normal.node, &fields, &used, &mut work);
        for (a, b) in points {
            let model = holds(&source, &fields, &[a, b]);
            let real = evaluator(&source, a, b);
            prop_assert_eq!(model, real, "{} at a={}, b={}", source, a, b);
            match &verdict {
                Ok(Decision::Never) => prop_assert_eq!(real, Some(false)),
                Ok(Decision::Always) => prop_assert_eq!(real, Some(true)),
                Ok(Decision::Contingent(..)) | Err(_) => {}
            }
        }
        if let Ok(Decision::Contingent(yes, no)) = &verdict {
            prop_assert_eq!(evaluator(&source, yes[0], yes[1]), Some(true));
            prop_assert_eq!(evaluator(&source, no[0], no[1]), Some(false));
        }
    }
}
