use super::*;
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::{BinOp, Block, Let, Literal, Op, ReadSource, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;
use proptest::prelude::*;

const D2_LO: &str = "-792281625142643375935439503.35";
const D2_HI: &str = "792281625142643375935439503.35";
const D6_LO: &str = "-79228162514264337593543.950335";
const D6_HI: &str = "79228162514264337593543.950335";

fn dec(scale: u8, lo: &str, hi: &str) -> CoreType {
    serde_json::from_value(json!({"kind":"decimal","scale":scale,"lo":lo,"hi":hi})).expect("dec")
}
fn vid(raw: u32) -> ValueId {
    ValueId::from_raw(raw)
}
fn rd(prop: &str) -> Op {
    let raw = json!({"kind":"read","path":{"alias":"self","property":prop}});
    serde_json::from_value(raw).expect("read")
}
fn lit(val: &str) -> Op {
    let value = Literal::Decimal(DecimalLiteral(val.into()));
    Op::Const { value }
}
const fn bin(fun: BinOp, lhs: ValueId, rhs: ValueId) -> Op {
    Op::Bin { fun, lhs, rhs }
}
const fn un(fun: UnOp, arg: ValueId) -> Op {
    Op::Un { fun, arg }
}
fn core(ops: Vec<(CoreType, Op)>) -> CoreProgram {
    let mk = |(i, (ty, op))| Let {
        id: vid(u32::try_from(i).expect("id")),
        ty,
        op,
    };
    let lets: Vec<Let> = ops.into_iter().enumerate().map(mk).collect();
    let result = lets.last().expect("non-empty").id;
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block { lets, result },
    }
}
fn cmp(prop: &str, fun: BinOp, bound: &str) -> CoreProgram {
    let d2 = dec(2, D2_LO, D2_HI);
    core(vec![
        (d2.clone(), rd(prop)),
        (d2, lit(bound)),
        (CoreType::Bool, bin(fun, vid(0), vid(1))),
    ])
}
fn impossible() -> CoreProgram {
    core(vec![
        (dec(2, D2_LO, D2_HI), rd("amount")),
        (CoreType::Bool, bin(BinOp::Gt, vid(0), vid(0))),
    ])
}
fn guards(name: &str) -> Vec<Value> {
    let raw = include_str!("../../tests/fixtures/value-guards.json");
    let mut cases: BTreeMap<String, Vec<Value>> = serde_json::from_str(raw).expect("guard cases");
    cases.remove(name).expect("named case")
}
fn entity(guards: &[Value]) -> Value {
    bounded_entity(guards, &json!({}), &json!({}))
}
fn bounded_entity(guards: &[Value], amount: &Value, paid: &Value) -> Value {
    let mut entity: Value = serde_json::from_str(
        r#"{"irVersion":"0.1","artifactId":"test.Order.entity","kind":"entity","namespace":"test","name":"entity","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"test.Order","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"decimal","scale":2},"constraints":{}},{"id":"paid","type":{"kind":"decimal","scale":2},"constraints":{}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"transitions":[{"id":"close","from":["open"],"to":"closed","guards":[]}]}]}}}"#,
    )
    .expect("order");
    let obj = &mut entity["payload"]["objectType"];
    obj["properties"][1]["constraints"] = amount.clone();
    obj["properties"][2]["constraints"] = paid.clone();
    obj["lifecycles"][0]["transitions"][0]["guards"] = json!(guards);
    entity
}
fn law(id: &str, condition: Option<&CoreProgram>, response: &CoreProgram) -> Value {
    let mut artifact: Value = serde_json::from_str(&format!(
        r#"{{"irVersion":"0.1","artifactId":"{id}.law","kind":"law","namespace":"test","name":"law","version":"0.1.0","lifecycle":"draft","scope":{{"orgId":"org_demo","environmentId":"dev"}},"dependencies":[{{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"0.1.0"}}],"provenance":{{"source":"authoring_sdk"}},"payload":{{"lawVersion":"0.1","id":"{id}","owner":"test.controls","severity":"error","rationale":"test","provenance":{{"source":"authoring_sdk"}},"scope":{{"root":{{"kind":"entity","id":"test.Order"}},"objectTypes":["test.Order"]}},"subject":"test.Order","modality":{{"kind":"always"}},"response":{{"kind":"predicate"}}}}}}"#
    ))
    .expect("law");
    artifact["payload"]["response"]["expression"] = serde_json::to_value(response).expect("resp");
    if let Some(condition) = condition {
        artifact["payload"]["condition"] = serde_json::to_value(condition).expect("cond");
    }
    artifact
}
fn pool(artifacts: &[Value]) -> Vec<ArtifactEnvelope> {
    serde_json::from_value(Value::Array(artifacts.to_vec())).expect("envelopes")
}
fn run(artifacts: &[Value]) -> Vec<ValueCheck> {
    check_values(&pool(artifacts), &BTreeSet::new())
}
fn find<'a>(checks: &'a [ValueCheck], member: &str) -> &'a ValueCheck {
    let found = checks.iter().find(|check| check.member == member);
    found.unwrap_or_else(|| panic!("no check {member}: {checks:?}"))
}
fn guard_check(checks: &[ValueCheck], index: usize) -> &ValueCheck {
    find(checks, &format!("status.close guard {index}"))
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
    let never = guard_check(&checks, 0);
    assert_eq!(never.grade, Grade::Proved);
    assert_eq!(never.fragment, Some(LINEAR_INTEGER));
    assert_eq!(codes(never), [NEVER_TRUE]);
    assert_eq!(codes(guard_check(&checks, 1)), [ALWAYS_TRUE]);
    let cont = guard_check(&checks, 2);
    assert_eq!((cont.grade, codes(cont).is_empty()), (Grade::Proved, true));
    assert!(cont.reason.starts_with("decided: contingent"));
    let text = guard_check(&checks, 3);
    assert_eq!(text.grade, Grade::Unknown);
    assert!(text.reason.starts_with("outside the linear fragment"));
    let cent = run(&[entity(&guards("cent"))]);
    assert_eq!(codes(guard_check(&cent, 0)), [NEVER_TRUE]);
    let limit = json!({"min":"-1000","max":"1000"});
    let half = guard_check(&run(&[bounded_entity(&guards("half"), &limit, &limit)]), 0);
    assert_eq!((half.grade, codes(half).is_empty()), (Grade::Unknown, true));
}

#[test]
fn seeded_conflicting_and_unsatisfiable_laws_are_found() {
    let d2 = dec(2, D2_LO, D2_HI);
    let vacuous = core(vec![
        (d2.clone(), rd("paid")),
        (d2, lit("0")),
        (CoreType::Bool, bin(BinOp::Lt, vid(0), vid(1))),
        (CoreType::Bool, bin(BinOp::Gt, vid(0), vid(1))),
        (CoreType::Bool, bin(BinOp::And, vid(2), vid(3))),
    ]);
    let paid = cmp("paid", BinOp::Ge, "0");
    let ceiling = law("test.ceiling", Some(&paid), &cmp("amount", BinOp::Lt, "5"));
    let artifacts = [
        entity(&[]),
        law("test.floor", None, &cmp("amount", BinOp::Gt, "10")),
        ceiling,
        law("test.impossible", None, &impossible()),
        law("test.free", Some(&vacuous), &cmp("amount", BinOp::Gt, "0")),
    ];
    let checks = run(&artifacts);
    let pair = find(&checks, "test.ceiling & test.floor");
    assert_eq!(pair.grade, Grade::Proved);
    assert_eq!(codes(pair), [CONFLICTING_LAWS]);
    assert_eq!(codes(find(&checks, "test.impossible")), [NEVER_TRUE]);
    assert_eq!(codes(find(&checks, "test.free condition")), [NEVER_TRUE]);
    let nt = find(&checks, "test.ceiling & test.free");
    let msg = "no stored object where both laws apply was found and replayed";
    assert_eq!((nt.grade, nt.reason.as_str()), (Grade::Unknown, msg));
    assert_eq!(pair.findings[0].witness["bothApply"], json!({"paid": "0"}));
    assert_eq!(checks, run(&artifacts), "deterministic");
}

fn scaled(scale: u64) -> &'static PropertyType {
    let desc = json!({"kind":"decimal","scale":scale});
    Box::leak(Box::new(serde_json::from_value(desc).expect("decimal")))
}

fn emit_atom(ops: &mut Vec<(CoreType, Op)>, (term, op, val): (u8, BinOp, i64)) -> ValueId {
    let d2 = dec(2, D2_LO, D2_HI);
    let mut push = |ty, item| {
        let id = vid(u32::try_from(ops.len()).expect("id"));
        ops.push((ty, item));
        id
    };
    let lhs = match term {
        0 => push(d2.clone(), rd("a")),
        1 => push(d2.clone(), rd("b")),
        _ => {
            let (first, second) = (push(d2.clone(), rd("a")), push(d2.clone(), rd("b")));
            let fun = if term == 2 { BinOp::Add } else { BinOp::Sub };
            push(d2.clone(), bin(fun, first, second))
        }
    };
    let rhs = if val < 0 && val.unsigned_abs().is_multiple_of(2) {
        let mag = push(d2.clone(), lit(&decimal(i128::from(val.unsigned_abs()), 2)));
        push(d2, un(UnOp::Neg, mag))
    } else {
        push(d2, lit(&decimal(i128::from(val), 2)))
    };
    push(CoreType::Bool, bin(op, lhs, rhs))
}

fn evaluator(program: &CoreProgram, a: i128, b: i128) -> Option<bool> {
    use norn_core::{CoreEnv, EvalExit, ValidatedInputs, Value as CoreValue, admit_core, eval};
    let aliases = BTreeMap::from([("self".to_owned(), ReadSource::Snapshot)]);
    let budget = 10_000;
    let core = admit_core(program.clone(), &CoreEnv { aliases, budget }).ok()?;
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let scaled = [a, b][["a", "b"].iter().position(|p| *p == path.property)?];
        let raw = RuntimeValue::from_json_text(decimal(scaled, 2)).ok()?;
        let val = norn_core::persisted::core(ty, &raw)?.into_snapshot_read()?;
        reads.insert(path.clone(), val);
    }
    let inputs = ValidatedInputs::new(&core, Vec::new(), reads).ok()?;
    let EvalExit::Value(CoreValue::Bool(flag)) = eval(&core, &inputs).ok()?.exit else {
        return None;
    };
    Some(flag)
}

fn programs() -> impl Strategy<Value = CoreProgram> {
    use BinOp::{And, Eq, Ge, Gt, Le, Lt, Ne, Or};
    let cmps = prop::sample::select(vec![Eq, Ne, Lt, Le, Gt, Ge]);
    let atom = (0_u8..4, cmps, -300_i64..300);
    let joints = prop::sample::select(vec![And, Or]);
    (atom.clone(), joints, atom, any::<bool>()).prop_map(|(left, joint, right, negate)| {
        let mut ops = Vec::new();
        let (lhs, rhs) = (emit_atom(&mut ops, left), emit_atom(&mut ops, right));
        let body = vid(u32::try_from(ops.len()).expect("id"));
        ops.push((CoreType::Bool, bin(joint, lhs, rhs)));
        if negate {
            ops.push((CoreType::Bool, un(UnOp::Not, body)));
        }
        core(ops)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn verdicts_agree_with_the_real_evaluator(
        program in programs(),
        points in prop::collection::vec((-400_i128..400, -400_i128..400), 1..24),
    ) {
        let dec2 = scaled(2);
        let fields = table([("a", dec2, None), ("b", dec2, None)].into_iter());
        let normal = normalize(&program, "self", &fields).expect("linear fragment");
        let mut work = u64::MAX;
        let verdict = decide(&normal.node, &fields, &BTreeSet::from([0, 1]), &mut work);
        for (a, b) in points {
            let (model, real) = (holds(&program, &fields, &[a, b]), evaluator(&program, a, b));
            prop_assert_eq!(model, real, "{:?} at a={}, b={}", program, a, b);
            match &verdict {
                Ok(Decision::Never) => prop_assert_eq!(real, Some(false)),
                Ok(Decision::Always) => prop_assert_eq!(real, Some(true)),
                Ok(Decision::Contingent(..)) | Err(_) => {}
            }
        }
        if let Ok(Decision::Contingent(yes, no)) = &verdict {
            prop_assert_eq!(evaluator(&program, yes[0], yes[1]), Some(true));
            prop_assert_eq!(evaluator(&program, no[0], no[1]), Some(false));
        }
    }
}

#[test]
fn storage_bounds_decide_what_unbounded_values_leave_contingent() {
    let gs = guards("bounds");
    let free = run(&[entity(&gs)]);
    assert!(codes(guard_check(&free, 0)).is_empty() && codes(guard_check(&free, 1)).is_empty());
    let bounded = bounded_amount(&gs);
    assert_eq!(codes(guard_check(&bounded, 0)), [NEVER_TRUE]);
    assert_eq!(codes(guard_check(&bounded, 1)), [ALWAYS_TRUE]);
    let contingent = guard_check(&bounded, 2);
    assert_eq!(contingent.grade, Grade::Proved, "{}", contingent.reason);
    assert!(!contingent.reason.contains("\"-"), "{}", contingent.reason);
}

#[test]
fn a_witness_that_fails_storage_or_the_evaluator_is_not_published() {
    let dec2 = scaled(2);
    let fields = table([("amount", dec2, None), ("paid", dec2, None)].into_iter());
    let guard = serde_json::from_value(guards("decisions").remove(2)).expect("Core");
    let typed = typed_guard_normal(&guard, &fields).expect("typed");
    let law = normalize(&cmp("amount", BinOp::Gt, "5"), "self", &fields).expect("linear");
    for (normal, amount, paid, mut scarce) in [
        (law, "6", "5", 4),
        (typed, "9007199254740992.01", "9007199254740992.00", 0),
    ] {
        let check = |amt: &str, expected, work: &mut u64| {
            let row = BTreeMap::from([("amount".into(), amt.into()), ("paid".into(), paid.into())]);
            revalidates(&row, &normal, &fields, expected, work)
        };
        let mut work = u64::MAX;
        assert_eq!(check(amount, true, &mut work), Ok(true));
        assert_eq!(check(amount, false, &mut work), Ok(false));
        assert!(work < u64::MAX && check(amount, true, &mut scarce).is_err());
        assert_eq!(check("six", true, &mut work), Ok(false));
    }
}

#[test]
fn value_work_is_one_shared_budget_and_exhaustion_is_unknown() {
    let gt = |i: u8| cmp("amount", BinOp::Gt, &i.to_string());
    let mk = |i: u8| law(&format!("test.law{i:02}"), None, &gt(i));
    let mut artifacts: Vec<Value> = (0..24).map(mk).collect();
    artifacts.push(entity(&[]));
    let pool = pool(&artifacts);
    let full = check_values_within(&pool, &BTreeSet::new(), ValueWork::new(VALUE_WORK));
    assert!(full.iter().all(|c| c.kind != "budget"));
    for units in [0, 500, 2_000, 5_000] {
        let cut = check_values_within(&pool, &BTreeSet::new(), ValueWork::new(units));
        let last = cut.last().expect("a budget check");
        let found = (last.kind, last.grade, last.reason.as_str());
        assert_eq!(found, ("budget", Grade::Unknown, EXHAUSTED), "{units}");
        assert!(cut.len() < full.len(), "{units}");
    }
}

#[test]
fn a_proof_whose_intermediates_can_leave_the_native_range_is_unknown() {
    let progs = guards("range");
    let checks = bounded_amount(&progs);
    assert_eq!(checks.len(), 1, "{checks:?}");
    let u = &checks[0];
    assert_eq!((u.kind, u.grade), ("admission", Grade::Unknown));
    let total = codes(u).is_empty() && u.reason.contains("must be total");
    assert!(total, "{}", u.reason);
    let safe_checks = bounded_amount(std::slice::from_ref(&progs[1]));
    assert_eq!(codes(guard_check(&safe_checks, 0)), [NEVER_TRUE]);
}

#[test]
fn a_law_with_declared_exceptions_is_never_proved_or_paired() {
    let mut excused = law("test.excused", None, &impossible());
    let cond = serde_json::to_value(cmp("paid", BinOp::Gt, "0")).expect("cond");
    excused["payload"]["exceptions"] = json!([{"id":"waiver","overrides":"test.excused","condition":cond,"rationale":"Waived","source":{"artifactId":format!("{}.law","test.excused"),"pointer":"/payload/exceptions/0"}}]);
    let floor = law("test.floor", None, &cmp("amount", BinOp::Gt, "10"));
    let checks = run(&[entity(&[]), excused, floor]);
    let excused = find(&checks, "test.excused");
    assert!(excused.grade == Grade::Unknown && codes(excused).is_empty());
    assert!(checks.iter().all(|c| c.kind != "law_pair"));
}

#[test]
fn a_sum_past_the_exact_range_at_the_working_scale_is_unknown() {
    let mut fields = table([("x", scaled(6), None)].into_iter());
    fields.get_mut("x").expect("x").max = Some(0);
    let d6 = dec(6, D6_LO, D6_HI);
    let prog = core(vec![
        (dec(6, D6_LO, "0"), rd("x")),
        (d6.clone(), lit("0.000001")),
        (d6, bin(BinOp::Add, vid(0), vid(1))),
        (CoreType::Bool, bin(BinOp::Gt, vid(2), vid(0))),
    ]);
    let normal = normalize(&prog, "self", &fields).expect("linear");
    let mut work = u64::MAX;
    let verdict = decide(&normal.node, &fields, &BTreeSet::from([0]), &mut work);
    assert!(matches!(&verdict, Err(reason) if reason.contains("native decimal range")));
    let mut e = entity(&guards("tiny"));
    let props = &mut e["payload"]["objectType"]["properties"];
    props[1] = json!({"id":"x","type":{"kind":"decimal","scale":18},"constraints":{"max":"0"}});
    props.as_array_mut().expect("properties").remove(2);
    let guard = guard_check(&run(&[e]), 0);
    assert!(guard.grade == Grade::Unknown && codes(guard).is_empty());
}

type Atom = (BinOp, i128, bool);
type Shape = (Atom, BinOp, Atom, bool);

fn property(desc: Value) -> PropertyType {
    serde_json::from_value(desc).expect("property type")
}

fn bounded(int: bool, value: i128) -> i128 {
    let (lo, hi) = (i128::from(i64::MIN), i128::from(i64::MAX));
    if int { value.clamp(lo, hi) } else { value }
}

fn compares(fun: BinOp, lhs: i128, rhs: i128) -> bool {
    match fun {
        BinOp::Eq => lhs == rhs,
        BinOp::Ne => lhs != rhs,
        BinOp::Lt => lhs < rhs,
        BinOp::Le => lhs <= rhs,
        BinOp::Gt => lhs > rhs,
        BinOp::Ge => lhs >= rhs,
        other => panic!("not a comparison: {other:?}"),
    }
}

fn expected(int: bool, (left, joint, right, negate): &Shape, n: i128) -> bool {
    let atom = |&(fun, bound, read_left): &Atom| {
        let bound = bounded(int, bound);
        if read_left {
            compares(fun, n, bound)
        } else {
            compares(fun, bound, n)
        }
    };
    let body = if matches!(joint, BinOp::And) {
        atom(left) && atom(right)
    } else {
        atom(left) || atom(right)
    };
    body != *negate
}

fn int_or_wide(int: bool, (left, joint, right, negate): &Shape) -> CoreProgram {
    let ty: CoreType = if int {
        let range = json!({"kind":"int","lo":i64::MIN.to_string(),"hi":i64::MAX.to_string()});
        serde_json::from_value(range).expect("int")
    } else {
        dec(0, &ENGINE_FLOOR.to_string(), &ENGINE_LIMIT.to_string())
    };
    let mut ops = vec![(ty.clone(), rd("n"))];
    let mut atom = |&(fun, bound, read_left): &Atom| {
        let bound = bounded(int, bound);
        let konst = if int {
            let value = Literal::Int(i64::try_from(bound).expect("clamped"));
            Op::Const { value }
        } else {
            lit(&bound.to_string())
        };
        let at = vid(u32::try_from(ops.len()).expect("id"));
        ops.push((ty.clone(), konst));
        let (lhs, rhs) = if read_left {
            (vid(0), at)
        } else {
            (at, vid(0))
        };
        let id = vid(u32::try_from(ops.len()).expect("id"));
        ops.push((CoreType::Bool, bin(fun, lhs, rhs)));
        id
    };
    let (lhs, rhs) = (atom(left), atom(right));
    let body = vid(u32::try_from(ops.len()).expect("id"));
    ops.push((CoreType::Bool, bin(*joint, lhs, rhs)));
    if *negate {
        ops.push((CoreType::Bool, un(UnOp::Not, body)));
    }
    core(ops)
}

fn near_i64() -> impl Strategy<Value = i128> {
    let (lo, hi) = (i128::from(i64::MIN), i128::from(i64::MAX));
    let mid = 1_099_511_627_776_i128;
    let anchors = prop::sample::select(vec![lo, -mid, -1, 0, mid, hi]);
    let edge = (anchors, -3_i128..=3).prop_map(|(anchor, step)| anchor.saturating_add(step));
    let wide = -100_000_000_000_000_000_000_i128..=100_000_000_000_000_000_000;
    prop_oneof![3 => edge, 1 => wide]
}

fn int_shapes() -> impl Strategy<Value = Shape> {
    use BinOp::{And, Eq, Ge, Gt, Le, Lt, Ne, Or};
    let cmps = prop::sample::select(vec![Eq, Ne, Lt, Le, Gt, Ge]);
    let atom = (cmps, near_i64(), any::<bool>());
    let joints = prop::sample::select(vec![And, Or]);
    (atom.clone(), joints, atom, any::<bool>())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn an_integer_read_needs_an_integer_property_and_a_wide_decimal_fits_both(
        shape in int_shapes(),
        points in prop::collection::vec(near_i64(), 1..12),
    ) {
        let int_ty = property(json!({"kind":"integer"}));
        let dec0 = property(json!({"kind":"decimal","scale":0}));
        for (kind, int, fits) in [
            (&int_ty, true, true),
            (&int_ty, false, true),
            (&dec0, false, true),
            (&dec0, true, false),
        ] {
            let fields = table([("n", kind, None)].into_iter());
            let domain = matches!(kind, PropertyType::Integer { .. });
            let program = int_or_wide(int, &shape);
            for normal in [
                typed_guard_normal(&program, &fields),
                normalize(&program, "self", &fields),
            ] {
                let normal = match normal {
                    Ok(normal) => normal,
                    Err(reason) => {
                        prop_assert!(!fits && reason.contains("numeric contract"), "{}", reason);
                        continue;
                    }
                };
                prop_assert!(fits, "int read accepted on a decimal property: {:?}", program);
                let truth = |n: i128| expr::truth(&normal.node, &[n]);
                for n in points.iter().map(|n| bounded(domain, *n)) {
                    prop_assert_eq!(truth(n), Ok(expected(int, &shape, n)), "n={}", n);
                }
                let mut work = u64::MAX;
                match decide(&normal.node, &fields, &BTreeSet::from([0]), &mut work) {
                    Ok(Decision::Always) => {
                        for n in points.iter().map(|n| bounded(domain, *n)) {
                            prop_assert!(expected(int, &shape, n), "always, but n={}", n);
                        }
                    }
                    Ok(Decision::Never) => {
                        for n in points.iter().map(|n| bounded(domain, *n)) {
                            prop_assert!(!expected(int, &shape, n), "never, but n={}", n);
                        }
                    }
                    Ok(Decision::Contingent(yes, no)) => {
                        let inside = |n: &i128| bounded(domain, *n) == *n;
                        let all_inside = yes.iter().chain(no.iter()).all(inside);
                        prop_assert!(all_inside, "outside: {:?} {:?}", yes, no);
                        prop_assert!(expected(int, &shape, yes[0]), "yes={:?}", yes);
                        prop_assert!(!expected(int, &shape, no[0]), "no={:?}", no);
                    }
                    Err(reason) => {
                        let undecided = format!("{shape:?} undecided: {reason}");
                        return Err(TestCaseError::fail(undecided));
                    }
                }
            }
        }
    }

    #[test]
    fn an_integer_property_is_signed_64_bit_under_any_tighter_storage_bound(
        max in i64::MIN..=i64::MAX,
    ) {
        let huge = "100000000000000000000000";
        let (lo, hi, ten) = (i128::from(i64::MIN), i128::from(i64::MAX), 10_i128.pow(23));
        let wide = json!({"min": format!("-{huge}"), "max": huge});
        let int = json!({"kind":"integer"});
        let dec0 = json!({"kind":"decimal","scale":0});
        for (kind, amount, expected) in [
            (&int, json!({"max": max.to_string()}), (Some(lo), Some(i128::from(max)))),
            (&int, wide.clone(), (Some(lo), Some(hi))),
            (&dec0, wide, (Some(-ten), Some(ten))),
        ] {
            let mut e = bounded_entity(&[], &amount, &json!({}));
            e["payload"]["objectType"]["properties"][1]["type"] = kind.clone();
            let catalog =
                EffectiveCatalog::from_artifacts_with_registry(&pool(&[e]), &BTreeSet::new());
            let object = catalog.by_artifact.values().find_map(|o| o.as_ref().ok());
            let fields = object_table(object.expect("object"));
            let field = fields.get("amount").expect("amount");
            prop_assert_eq!((field.min, field.max), expected, "{} {}", kind, amount);
            let paid = fields.get("paid").map(|paid| (paid.min, paid.max));
            prop_assert_eq!(paid, Some((None, None)));
        }
        let past = (BinOp::Gt, hi, true);
        let program = int_or_wide(false, &(past, BinOp::And, past, false));
        let (int_ty, dec0_ty) = (property(int), property(dec0));
        for (kind, never) in [(&int_ty, true), (&dec0_ty, false)] {
            let fields = table([("n", kind, None)].into_iter());
            let normal = normalize(&program, "self", &fields).expect("decimal read fits");
            let mut work = u64::MAX;
            let verdict = decide(&normal.node, &fields, &BTreeSet::from([0]), &mut work);
            let outside = matches!(
                &verdict,
                Ok(Decision::Contingent(yes, _)) if matches!(yes.as_slice(), [first, ..] if *first > hi)
            );
            let correct = if never { matches!(verdict, Ok(Decision::Never)) } else { outside };
            prop_assert!(correct);
        }
    }
}
