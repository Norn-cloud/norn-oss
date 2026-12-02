use super::*;
use proptest::prelude::*;

fn entity(guards: &[&str]) -> Value {
    bounded_entity(guards, &json!({}))
}

fn bounded_entity(guards: &[&str], amount: &Value) -> Value {
    json!({"irVersion":"0.1","artifactId":"test.Order.entity","kind":"entity",
        "namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"test.Order",
            "identity":[{"name":"primary","properties":["id"]}],
            "properties":[{"id":"id","type":{"kind":"text"}},
                {"id":"amount","type":{"kind":"decimal","scale":2},"constraints":amount},
                {"id":"paid","type":{"kind":"decimal","scale":2}},
                {"id":"status","default":"open","type":{"kind":"enum","values":[
                    {"value":"open"},{"value":"closed"}]}}],
            "lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],
                "transitions":[{"id":"close","from":["open"],"to":"closed","guards":guards}]}]}}})
}

fn law(id: &str, condition: Option<&str>, response: &str) -> Value {
    let mut payload = json!({"lawVersion":"0.1","id":id,"owner":"test.controls",
        "severity":"error","rationale":"test","provenance":{"source":"authoring_sdk"},
        "scope":{"root":{"kind":"entity","id":"test.Order"},"objectTypes":["test.Order"]},
        "subject":"test.Order","modality":{"kind":"always"},
        "response":{"kind":"predicate","expression":response}});
    if let Some(condition) = condition {
        payload["condition"] = json!(condition);
    }
    json!({"irVersion":"0.1","artifactId":format!("{id}.law"),"kind":"law",
        "namespace":"test","name":"law","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},
        "dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"0.1.0"}],
        "provenance":{"source":"authoring_sdk"},"payload":payload})
}

fn run(artifacts: &[Value]) -> Vec<ValueCheck> {
    let pool: Vec<ArtifactEnvelope> = artifacts
        .iter()
        .map(|artifact| serde_json::from_value(artifact.clone()).expect("envelope"))
        .collect();
    check_values(&pool, &BTreeSet::new())
}

fn find<'a>(checks: &'a [ValueCheck], member: &str) -> &'a ValueCheck {
    checks
        .iter()
        .find(|check| check.member == member)
        .unwrap_or_else(|| panic!("no check {member}: {checks:?}"))
}

fn codes(check: &ValueCheck) -> Vec<&'static str> {
    check.findings.iter().map(|finding| finding.code).collect()
}

#[test]
fn guards_are_decided_never_always_or_contingent() {
    let checks = run(&[entity(&[
        "self.amount > 5 and self.amount < 3",
        "self.amount > 5 or self.amount <= 5",
        "self.amount - self.paid >= 0.01",
        "self.status == 'open'",
    ])]);
    let never = find(&checks, "status.close guard 0");
    assert_eq!(
        (never.grade, never.fragment),
        (Grade::Proved, Some(LINEAR_INTEGER))
    );
    assert_eq!(codes(never), [NEVER_TRUE]);
    assert_eq!(codes(find(&checks, "status.close guard 1")), [ALWAYS_TRUE]);
    let contingent = find(&checks, "status.close guard 2");
    assert_eq!(contingent.grade, Grade::Proved, "{}", contingent.reason);
    assert_eq!(codes(contingent), Vec::<&str>::new());
    assert!(contingent.reason.starts_with("decided: contingent"));
    let text = find(&checks, "status.close guard 3");
    assert_eq!(text.grade, Grade::Unknown);
    assert!(text.reason.starts_with("outside the linear fragment"));
}

#[test]
fn integer_tightening_decides_what_rationals_cannot() {
    let checks = run(&[entity(&["self.amount > 1 and self.amount < 1.01"])]);
    assert_eq!(codes(find(&checks, "status.close guard 0")), [NEVER_TRUE]);
}

#[test]
fn seeded_conflicting_and_unsatisfiable_laws_are_found() {
    let checks = run(&[
        entity(&[]),
        law("test.floor", None, "self.amount > 10"),
        law("test.ceiling", Some("self.paid >= 0"), "self.amount < 5"),
        law("test.impossible", None, "self.amount > self.amount"),
        law(
            "test.free",
            Some("self.paid < 0 and self.paid > 0"),
            "self.amount > 0",
        ),
    ]);
    let pair = find(&checks, "test.ceiling & test.floor");
    assert_eq!(pair.grade, Grade::Proved);
    assert_eq!(codes(pair), [CONFLICTING_LAWS]);
    assert_eq!(codes(find(&checks, "test.impossible")), [NEVER_TRUE]);
    assert_eq!(codes(find(&checks, "test.free condition")), [NEVER_TRUE]);
    let never_together = find(&checks, "test.ceiling & test.free");
    assert_eq!(never_together.grade, Grade::Unknown);
    assert_eq!(
        never_together.reason,
        "no stored object where both laws apply was found and replayed"
    );
    assert_eq!(pair.findings[0].witness["bothApply"], json!({"paid": "0"}));
    assert_eq!(
        checks,
        run(&[
            entity(&[]),
            law("test.floor", None, "self.amount > 10"),
            law("test.ceiling", Some("self.paid >= 0"), "self.amount < 5"),
            law("test.impossible", None, "self.amount > self.amount"),
            law(
                "test.free",
                Some("self.paid < 0 and self.paid > 0"),
                "self.amount > 0"
            ),
        ]),
        "deterministic"
    );
}

fn fields() -> Table<'static> {
    let decimal = PropertyType::Decimal {
        scale: norn_ir::WholeNumber(2),
        additivity: norn_ir::PropertyAdditivity::default(),
        rounding: None,
        unit: None,
        currency_source: None,
        per_unit: None,
        unit_source: Vec::new(),
    };
    let decimal: &'static PropertyType = Box::leak(Box::new(decimal));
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
    let atom = (
        prop::sample::select(vec![
            "self.a",
            "self.b",
            "self.a + self.b",
            "self.a - self.b",
        ]),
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

#[test]
fn storage_bounds_decide_what_unbounded_values_leave_contingent() {
    let guards = ["self.amount > 10", "self.amount >= 0", "self.amount > 5"];
    let free = run(&[entity(&guards)]);
    for index in 0..2 {
        assert_eq!(
            codes(find(&free, &format!("status.close guard {index}"))),
            Vec::<&str>::new()
        );
    }
    let bounded = run(&[bounded_entity(&guards, &json!({"min": "0", "max": "10"}))]);
    assert_eq!(codes(find(&bounded, "status.close guard 0")), [NEVER_TRUE]);
    assert_eq!(codes(find(&bounded, "status.close guard 1")), [ALWAYS_TRUE]);
    let contingent = find(&bounded, "status.close guard 2");
    assert_eq!(contingent.grade, Grade::Proved, "{}", contingent.reason);
    assert!(!contingent.reason.contains("\"-"), "{}", contingent.reason);
}

#[test]
fn a_witness_that_fails_storage_or_the_evaluator_is_not_published() {
    let fields = fields();
    let normal = normalize("self.a > 5", "self", &fields).expect("linear");
    let inside = BTreeMap::from([("a".to_owned(), "6".to_owned())]);
    let mut work = u64::MAX;
    assert_eq!(
        revalidates(&inside, &normal, &fields, true, &mut work),
        Ok(true)
    );
    assert_eq!(
        revalidates(&inside, &normal, &fields, false, &mut work),
        Ok(false)
    );
    let spent = u64::MAX.saturating_sub(work);
    assert!(spent > 0);
    let mut scarce = 4_u64;
    assert!(revalidates(&inside, &normal, &fields, true, &mut scarce).is_err());
    let malformed = BTreeMap::from([("a".to_owned(), "six".to_owned())]);
    assert_eq!(
        revalidates(&malformed, &normal, &fields, true, &mut work),
        Ok(false)
    );
}

#[test]
fn value_work_is_one_shared_budget_and_exhaustion_is_unknown() {
    let artifacts: Vec<Value> = (0..24)
        .map(|index| {
            law(
                &format!("test.law{index:02}"),
                None,
                &format!("self.amount > {index}"),
            )
        })
        .chain(std::iter::once(entity(&[])))
        .collect();
    let pool: Vec<ArtifactEnvelope> = artifacts
        .iter()
        .map(|artifact| serde_json::from_value(artifact.clone()).expect("envelope"))
        .collect();
    let full = check_values_within(&pool, &BTreeSet::new(), ValueWork::new(VALUE_WORK));
    assert!(full.iter().all(|check| check.kind != "budget"));
    for units in [0, 500, 2_000, 5_000] {
        let cut = check_values_within(&pool, &BTreeSet::new(), ValueWork::new(units));
        let last = cut.last().expect("a budget check");
        assert_eq!(
            (last.kind, last.grade, last.reason.as_str()),
            ("budget", Grade::Unknown, EXHAUSTED),
            "{units}"
        );
        assert!(cut.len() < full.len(), "{units}");
    }
}

#[test]
fn a_proof_whose_intermediates_can_leave_the_native_range_is_unknown() {
    let checks = run(&[bounded_entity(
        &[
            "self.amount + self.paid < self.amount + self.paid",
            "self.amount - self.amount > 0",
        ],
        &json!({"min": "0", "max": "10"}),
    )]);
    let unbounded = find(&checks, "status.close guard 0");
    assert_eq!(unbounded.grade, Grade::Unknown);
    assert!(
        unbounded.reason.contains("native decimal range"),
        "{}",
        unbounded.reason
    );
    assert_eq!(codes(unbounded), Vec::<&str>::new());
    let bounded = find(&checks, "status.close guard 1");
    assert_eq!(codes(bounded), [NEVER_TRUE]);
}

#[test]
fn elimination_is_exact_over_the_rationals() {
    let checks = run(&[entity(&[
        "self.amount + self.paid == 0.01 and self.amount - self.paid == 0",
    ])]);
    let half = find(&checks, "status.close guard 0");
    assert_eq!(half.grade, Grade::Unknown, "{}", half.reason);
    assert_eq!(codes(half), Vec::<&str>::new());
}

#[test]
fn a_law_with_declared_exceptions_is_never_proved_or_paired() {
    let mut excused = law("test.excused", None, "self.amount > self.amount");
    excused["payload"]["exceptions"] = json!([{
        "id": "waiver",
        "overrides": "test.excused",
        "condition": "self.paid > 0",
        "rationale": "Waived",
        "source": {"artifactId": format!("{}.law", "test.excused"), "pointer": "/payload/exceptions/0"}
    }]);
    let checks = run(&[
        entity(&[]),
        excused,
        law("test.floor", None, "self.amount > 10"),
    ]);
    let excused = find(&checks, "test.excused");
    assert_eq!(excused.grade, Grade::Unknown);
    assert_eq!(codes(excused), Vec::<&str>::new());
    assert!(checks.iter().all(|check| check.kind != "law_pair"));
}

#[test]
fn a_sum_past_the_exact_range_at_the_working_scale_is_unknown() {
    let decimal = |scale| PropertyType::Decimal {
        scale: norn_ir::WholeNumber(scale),
        additivity: norn_ir::PropertyAdditivity::default(),
        rounding: None,
        unit: None,
        currency_source: None,
        per_unit: None,
        unit_source: Vec::new(),
    };
    let six: &'static PropertyType = Box::leak(Box::new(decimal(6)));
    let mut fields = table([("x", six, None)].into_iter());
    if let Some(field) = fields.get_mut("x") {
        field.max = Some(0);
    }
    let normal = normalize("self.x + 0.000001 > self.x", "self", &fields).expect("linear");
    let mut work = u64::MAX;
    let verdict = decide(&normal.node, &fields, &BTreeSet::from([0]), &mut work);
    assert!(matches!(&verdict, Err(reason) if reason.contains("native decimal range")));
    let entity = json!({"irVersion":"0.1","artifactId":"test.Tiny.entity","kind":"entity",
        "namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"test.Tiny",
            "identity":[{"name":"primary","properties":["id"]}],
            "properties":[{"id":"id","type":{"kind":"text"}},
                {"id":"x","type":{"kind":"decimal","scale":18},"constraints":{"max":"0"}},
                {"id":"status","default":"open","type":{"kind":"enum","values":[
                    {"value":"open"},{"value":"closed"}]}}],
            "lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],
                "transitions":[{"id":"close","from":["open"],"to":"closed",
                    "guards":["self.x + 0.000000000000000001 > self.x"]}]}]}}});
    let checks = run(&[entity]);
    let guard = find(&checks, "status.close guard 0");
    assert_eq!(guard.grade, Grade::Unknown);
    assert_eq!(codes(guard), Vec::<&str>::new());
}
