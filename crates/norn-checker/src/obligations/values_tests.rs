use super::*;
use proptest::prelude::*;

fn guards(name: &str) -> Vec<Value> {
    let mut cases: BTreeMap<String, Vec<Value>> =
        serde_json::from_str(include_str!("../../tests/fixtures/value-guards.json"))
            .expect("guard cases");
    cases.remove(name).expect("named case")
}

fn entity(guards: &[Value]) -> Value {
    bounded_entity(guards, &json!({}), &json!({}))
}

fn bounded_entity(guards: &[Value], amount: &Value, paid: &Value) -> Value {
    json!({"irVersion":"0.1","artifactId":"test.Order.entity","kind":"entity",
        "namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft",
        "scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],
        "provenance":{"source":"authoring_sdk"},
        "payload":{"entityVersion":"2.0","objectType":{"name":"test.Order",
            "identity":[{"name":"primary","properties":["id"]}],
            "properties":[{"id":"id","type":{"kind":"text"}},
                {"id":"amount","type":{"kind":"decimal","scale":2},"constraints":amount},
                {"id":"paid","type":{"kind":"decimal","scale":2},"constraints":paid},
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

fn pool(artifacts: &[Value]) -> Vec<ArtifactEnvelope> {
    serde_json::from_value(Value::Array(artifacts.to_vec())).expect("envelopes")
}

fn run(artifacts: &[Value]) -> Vec<ValueCheck> {
    check_values(&pool(artifacts), &BTreeSet::new())
}

fn find<'a>(checks: &'a [ValueCheck], member: &str) -> &'a ValueCheck {
    checks
        .iter()
        .find(|check| check.member == member)
        .unwrap_or_else(|| panic!("no check {member}: {checks:?}"))
}

fn bounded_amount(gs: &[Value]) -> Vec<ValueCheck> {
    let amount = json!({"min":"0","max":"10"});
    run(&[bounded_entity(gs, &amount, &json!({}))])
}

fn codes(check: &ValueCheck) -> Vec<&'static str> {
    check.findings.iter().map(|finding| finding.code).collect()
}

#[test]
fn guards_are_decided_never_always_or_contingent() {
    let checks = run(&[entity(&guards("decisions"))]);
    let never = find(&checks, "status.close guard 0");
    assert_eq!(never.grade, Grade::Proved);
    assert_eq!(never.fragment, Some(LINEAR_INTEGER));
    assert_eq!(codes(never), [NEVER_TRUE]);
    assert_eq!(codes(find(&checks, "status.close guard 1")), [ALWAYS_TRUE]);
    let contingent = find(&checks, "status.close guard 2");
    assert_eq!(contingent.grade, Grade::Proved, "{}", contingent.reason);
    assert_eq!(codes(contingent), Vec::<&str>::new());
    assert!(contingent.reason.starts_with("decided: contingent"));
    let text = find(&checks, "status.close guard 3");
    assert_eq!(text.grade, Grade::Unknown);
    assert!(text.reason.starts_with("outside the linear fragment"));
    let checks = run(&[entity(&guards("cent"))]);
    assert_eq!(codes(find(&checks, "status.close guard 0")), [NEVER_TRUE]);
    let limit = json!({"min":"-1000","max":"1000"});
    let checks = run(&[bounded_entity(&guards("half"), &limit, &limit)]);
    let half = find(&checks, "status.close guard 0");
    assert_eq!(half.grade, Grade::Unknown, "{}", half.reason);
    assert_eq!(codes(half), Vec::<&str>::new());
}

#[test]
fn seeded_conflicting_and_unsatisfiable_laws_are_found() {
    let artifacts = [
        entity(&[]),
        law("test.floor", None, "self.amount > 10"),
        law("test.ceiling", Some("self.paid >= 0"), "self.amount < 5"),
        law("test.impossible", None, "self.amount > self.amount"),
        law(
            "test.free",
            Some("self.paid < 0 and self.paid > 0"),
            "self.amount > 0",
        ),
    ];
    let checks = run(&artifacts);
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
    assert_eq!(checks, run(&artifacts), "deterministic");
}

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

#[test]
fn storage_bounds_decide_what_unbounded_values_leave_contingent() {
    let guards = guards("bounds");
    let free = run(&[entity(&guards)]);
    for index in 0..2 {
        let guard = find(&free, &format!("status.close guard {index}"));
        assert_eq!(codes(guard), Vec::<&str>::new());
    }
    let bounded = bounded_amount(&guards);
    assert_eq!(codes(find(&bounded, "status.close guard 0")), [NEVER_TRUE]);
    assert_eq!(codes(find(&bounded, "status.close guard 1")), [ALWAYS_TRUE]);
    let contingent = find(&bounded, "status.close guard 2");
    assert_eq!(contingent.grade, Grade::Proved, "{}", contingent.reason);
    assert!(!contingent.reason.contains("\"-"), "{}", contingent.reason);
}

#[test]
fn a_witness_that_fails_storage_or_the_evaluator_is_not_published() {
    let decimal = scaled(2);
    let fields = table([("amount", decimal, None), ("paid", decimal, None)].into_iter());
    let guard = serde_json::from_value(guards("decisions").remove(2)).expect("Core");
    let typed = typed_guard_normal(&guard, &fields).expect("typed");
    let law = normalize("self.amount > 5", "self", &fields).expect("linear");
    for (normal, amount, paid, mut scarce) in [
        (law, "6", "5", 4),
        (typed, "9007199254740992.01", "9007199254740992.00", 0),
    ] {
        let row = |a: &str| {
            BTreeMap::from([
                ("amount".into(), a.to_owned()),
                ("paid".into(), paid.to_owned()),
            ])
        };
        let check =
            |a, expected, work: &mut u64| revalidates(&row(a), &normal, &fields, expected, work);
        let mut work = u64::MAX;
        assert_eq!(check(amount, true, &mut work), Ok(true));
        assert_eq!(check(amount, false, &mut work), Ok(false));
        assert!(work < u64::MAX);
        assert!(check(amount, true, &mut scarce).is_err());
        assert_eq!(check("six", true, &mut work), Ok(false));
    }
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
    let pool = pool(&artifacts);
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
    let programs = guards("range");
    let checks = bounded_amount(&programs);
    let [unbounded] = checks.as_slice() else {
        panic!("{checks:?}")
    };
    assert_eq!(unbounded.kind, "admission");
    assert_eq!(unbounded.grade, Grade::Unknown);
    let reason = &unbounded.reason;
    assert!(reason.contains("must be total"), "{reason}");
    assert_eq!(codes(unbounded), Vec::<&str>::new());
    let [_, safe] = programs.as_slice() else {
        panic!("guard pair")
    };
    let checks = bounded_amount(std::slice::from_ref(safe));
    let bounded = find(&checks, "status.close guard 0");
    assert_eq!(codes(bounded), [NEVER_TRUE]);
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
    let mut fields = table([("x", scaled(6), None)].into_iter());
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
                    "guards":guards("tiny")}]}]}}});
    let checks = run(&[entity]);
    let guard = find(&checks, "status.close guard 0");
    assert_eq!(guard.grade, Grade::Unknown);
    assert_eq!(codes(guard), Vec::<&str>::new());
}
