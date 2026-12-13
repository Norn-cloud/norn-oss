use super::*;
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::{BinOp, Block, Let, Literal, Op, ReadSource, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_testkit::hegel::generators::{self as gs, Generator as _};
use norn_testkit::hegel::{TestCase, one_of, tuples};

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
fn codes(check: &ValueCheck) -> Vec<&'static str> {
    check.findings.iter().map(|finding| finding.code).collect()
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
        let scaled = [a, b][["a", "b"]
            .iter()
            .position(|p| *p == path.property.as_str())?];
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

fn programs(tc: &TestCase) -> CoreProgram {
    use BinOp::{And, Eq, Ge, Gt, Le, Lt, Ne, Or};
    let atom = || {
        tuples!(
            gs::integers::<u8>().max_value(3),
            gs::sampled_from(vec![Eq, Ne, Lt, Le, Gt, Ge]),
            gs::integers::<i64>().min_value(-300).max_value(299)
        )
    };
    let left = tc.draw(atom());
    let joint = tc.draw(gs::sampled_from(vec![And, Or]));
    let right = tc.draw(atom());
    let negate = tc.draw(gs::booleans());
    let mut ops = Vec::new();
    let (lhs, rhs) = (emit_atom(&mut ops, left), emit_atom(&mut ops, right));
    let body = vid(u32::try_from(ops.len()).expect("id"));
    ops.push((CoreType::Bool, bin(joint, lhs, rhs)));
    if negate {
        ops.push((CoreType::Bool, un(UnOp::Not, body)));
    }
    core(ops)
}

#[test]
fn verdicts_agree_with_the_real_evaluator() {
    crate::hegel(256, |tc| {
        let program = programs(&tc);
        let points = tc.draw(
            gs::vecs(tuples!(
                gs::integers::<i128>().min_value(-400_i128).max_value(399),
                gs::integers::<i128>().min_value(-400_i128).max_value(399)
            ))
            .min_size(1)
            .max_size(23),
        );

        let dec2 = scaled(2);
        let fields = table([("a", dec2, None), ("b", dec2, None)].into_iter());
        let normal = normalize(&program, "self", &fields).expect("linear fragment");
        let mut work = u64::MAX;
        let verdict = decide(&normal.node, &fields, &BTreeSet::from([0, 1]), &mut work);
        for (a, b) in points {
            let (model, real) = (holds(&program, &fields, &[a, b]), evaluator(&program, a, b));
            assert_eq!(model, real, "{:?} at a={}, b={}", program, a, b);
            match &verdict {
                Ok(Decision::Never) => assert_eq!(real, Some(false)),
                Ok(Decision::Always) => assert_eq!(real, Some(true)),
                Ok(Decision::Contingent(..)) | Err(_) => {}
            }
        }
        if let Ok(Decision::Contingent(yes, no)) = &verdict {
            assert_eq!(evaluator(&program, yes[0], yes[1]), Some(true));
            assert_eq!(evaluator(&program, no[0], no[1]), Some(false));
        }
    });
}

fn renamed(program: &CoreProgram) -> CoreProgram {
    let text = serde_json::to_string(program).expect("program");
    let text = text
        .replace(r#""property":"a""#, r#""property":"amount""#)
        .replace(r#""property":"b""#, r#""property":"paid""#);
    serde_json::from_str(&text).expect("renamed program")
}
fn member_codes(checks: &[ValueCheck], member: &str) -> Vec<&'static str> {
    checks
        .iter()
        .find(|check| check.member == member)
        .map(codes)
        .unwrap_or_default()
}

#[test]
fn pipeline_findings_agree_with_the_evaluator() {
    crate::hegel(64, |tc| {
        let program = programs(&tc);
        let points = tc.draw(
            gs::vecs(tuples!(
                gs::integers::<i128>().min_value(-400_i128).max_value(399),
                gs::integers::<i128>().min_value(-400_i128).max_value(399)
            ))
            .min_size(1)
            .max_size(15),
        );
        let excused = tc.draw(gs::booleans());

        let stored = renamed(&program);
        let mut subject = law("test.generated", None, &stored);
        if excused {
            let cond = serde_json::to_value(cmp("paid", BinOp::Gt, "0")).expect("cond");
            subject["payload"]["exceptions"] = json!([{"id":"waiver","overrides":"test.generated","condition":cond,"rationale":"Waived","source":{"artifactId":"test.generated.law","pointer":"/payload/exceptions/0"}}]);
        }
        let guard = serde_json::to_value(&stored).expect("guard");
        let floor = law("test.floor", None, &cmp("amount", BinOp::Gt, "10"));
        let artifacts = [entity(&[guard]), subject, floor];
        let checks = run(&artifacts);
        assert_eq!(&checks, &run(&artifacts));
        if excused {
            let excused_check = checks.iter().find(|check| check.member == "test.generated");
            assert!(
                excused_check.is_some_and(|c| c.grade == Grade::Unknown && c.findings.is_empty())
            );
            assert!(checks.iter().all(|check| check.kind != "law_pair"));
        }
        let findings = [
            member_codes(&checks, "test.generated"),
            member_codes(&checks, "status.close guard 0"),
        ];
        for (a, b) in points {
            let real = evaluator(&program, a, b);
            for found in &findings {
                if found.contains(&NEVER_TRUE) {
                    assert_eq!(real, Some(false), "{:?} at a={}, b={}", program, a, b);
                }
                if found.contains(&ALWAYS_TRUE) {
                    assert_eq!(real, Some(true), "{:?} at a={}, b={}", program, a, b);
                }
            }
        }
    });
}

#[test]
fn witness_replay_requires_storage_and_the_evaluator() {
    crate::hegel(64, |tc| {
        let amount = tc.draw(
            gs::integers::<i128>()
                .min_value(-100_000_i128)
                .max_value(99999),
        );
        let paid = tc.draw(
            gs::integers::<i128>()
                .min_value(-100_000_i128)
                .max_value(99999),
        );
        let expected = tc.draw(gs::booleans());

        let dec2 = scaled(2);
        let fields = table([("amount", dec2, None), ("paid", dec2, None)].into_iter());
        let normal = normalize(&cmp("amount", BinOp::Gt, "5"), "self", &fields).expect("linear");
        let row = |stored: String| {
            BTreeMap::from([
                ("amount".to_owned(), stored),
                ("paid".to_owned(), decimal(paid, 2)),
            ])
        };
        let mut work = u64::MAX;
        let replayed = revalidates(
            &row(decimal(amount, 2)),
            &normal,
            &fields,
            expected,
            &mut work,
        );
        assert_eq!(replayed, Ok((amount > 500) == expected));
        let unstored = revalidates(
            &row("six".to_owned()),
            &normal,
            &fields,
            expected,
            &mut work,
        );
        assert_eq!(unstored, Ok(false));
        let mut scarce = 0;
        assert!(
            revalidates(
                &row(decimal(amount, 2)),
                &normal,
                &fields,
                expected,
                &mut scarce
            )
            .is_err()
        );
    });
}

#[test]
fn exhausted_work_is_reported_as_an_unknown_budget_check() {
    crate::hegel(64, |tc| {
        let units = tc.draw(gs::integers::<u64>().max_value(5_000));

        let gt = |i: u8| cmp("amount", BinOp::Gt, &i.to_string());
        let mut artifacts: Vec<Value> = (0..24)
            .map(|i| law(&format!("test.law{i:02}"), None, &gt(i)))
            .collect();
        artifacts.push(entity(&[]));
        let pool = pool(&artifacts);
        let full = check_values_within(&pool, &BTreeSet::new(), ValueWork::new(VALUE_WORK));
        assert!(full.iter().all(|check| check.kind != "budget"));
        let cut = check_values_within(&pool, &BTreeSet::new(), ValueWork::new(units));
        let last = cut
            .last()
            .map(|last| (last.kind, last.grade, last.reason.as_str()));
        assert_eq!(last, Some(("budget", Grade::Unknown, EXHAUSTED)));
        assert!(cut.len() < full.len());
    });
}

#[test]
fn sums_past_the_native_range_at_the_working_scale_stay_unknown() {
    crate::hegel(64, |tc| {
        let micros = tc.draw(gs::integers::<i128>().min_value(1_i128).max_value(999_999));

        let mut fields = table([("x", scaled(6), None)].into_iter());
        fields.get_mut("x").expect("x").max = Some(0);
        let d6 = dec(6, D6_LO, D6_HI);
        let prog = core(vec![
            (dec(6, D6_LO, "0"), rd("x")),
            (d6.clone(), lit(&decimal(micros, 6))),
            (d6, bin(BinOp::Add, vid(0), vid(1))),
            (CoreType::Bool, bin(BinOp::Gt, vid(2), vid(0))),
        ]);
        let normal = normalize(&prog, "self", &fields).expect("linear");
        let mut work = u64::MAX;
        let verdict = decide(&normal.node, &fields, &BTreeSet::from([0]), &mut work);
        assert!(matches!(&verdict, Err(reason) if reason.contains("native decimal range")));
    });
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

fn near_i64() -> impl gs::PrintableGenerator<i128> {
    let (lo, hi) = (i128::from(i64::MIN), i128::from(i64::MAX));
    let mid = 1_099_511_627_776_i128;
    let edge = || {
        tuples!(
            gs::sampled_from(vec![lo, -mid, -1, 0, mid, hi]),
            gs::integers::<i128>().min_value(-3).max_value(3)
        )
        .map(|(anchor, step)| anchor.saturating_add(step))
    };
    let wide = gs::integers::<i128>()
        .min_value(-100_000_000_000_000_000_000)
        .max_value(100_000_000_000_000_000_000);
    one_of![edge(), edge(), edge(), wide]
}

fn int_shapes(tc: &TestCase) -> Shape {
    use BinOp::{And, Eq, Ge, Gt, Le, Lt, Ne, Or};
    let atom = || {
        tuples!(
            gs::sampled_from(vec![Eq, Ne, Lt, Le, Gt, Ge]),
            near_i64(),
            gs::booleans()
        )
    };
    let left = tc.draw(atom());
    let joint = tc.draw(gs::sampled_from(vec![And, Or]));
    let right = tc.draw(atom());
    (left, joint, right, tc.draw(gs::booleans()))
}

#[test]
fn an_integer_read_needs_an_integer_property_and_a_wide_decimal_fits_both() {
    crate::hegel(128, |tc| {
        let shape = int_shapes(&tc);
        let points = tc.draw(gs::vecs(near_i64()).min_size(1).max_size(11));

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
                        assert!(!fits && reason.contains("numeric contract"), "{}", reason);
                        continue;
                    }
                };
                assert!(
                    fits,
                    "int read accepted on a decimal property: {:?}",
                    program
                );
                let truth = |n: i128| expr::truth(&normal.node, &[n]);
                for n in points.iter().map(|n| bounded(domain, *n)) {
                    assert_eq!(truth(n), Ok(expected(int, &shape, n)), "n={}", n);
                }
                let mut work = u64::MAX;
                match decide(&normal.node, &fields, &BTreeSet::from([0]), &mut work) {
                    Ok(Decision::Always) => {
                        for n in points.iter().map(|n| bounded(domain, *n)) {
                            assert!(expected(int, &shape, n), "always, but n={}", n);
                        }
                    }
                    Ok(Decision::Never) => {
                        for n in points.iter().map(|n| bounded(domain, *n)) {
                            assert!(!expected(int, &shape, n), "never, but n={}", n);
                        }
                    }
                    Ok(Decision::Contingent(yes, no)) => {
                        let inside = |n: &i128| bounded(domain, *n) == *n;
                        let all_inside = yes.iter().chain(no.iter()).all(inside);
                        assert!(all_inside, "outside: {:?} {:?}", yes, no);
                        assert!(expected(int, &shape, yes[0]), "yes={:?}", yes);
                        assert!(!expected(int, &shape, no[0]), "no={:?}", no);
                    }
                    Err(reason) => {
                        panic!("{shape:?} undecided: {reason}");
                    }
                }
            }
        }
    });
}

#[test]
fn an_integer_property_is_signed_64_bit_under_any_tighter_storage_bound() {
    crate::hegel(128, |tc| {
        let max = tc.draw(gs::integers().min_value(i64::MIN).max_value(i64::MAX));

        let huge = "100000000000000000000000";
        let (lo, hi, ten) = (i128::from(i64::MIN), i128::from(i64::MAX), 10_i128.pow(23));
        let wide = json!({"min": format!("-{huge}"), "max": huge});
        let int = json!({"kind":"integer"});
        let dec0 = json!({"kind":"decimal","scale":0});
        for (kind, amount, expected) in [
            (
                &int,
                json!({"max": max.to_string()}),
                (Some(lo), Some(i128::from(max))),
            ),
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
            assert_eq!((field.min, field.max), expected, "{} {}", kind, amount);
            let paid = fields.get("paid").map(|paid| (paid.min, paid.max));
            assert_eq!(paid, Some((None, None)));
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
            let correct = if never {
                matches!(verdict, Ok(Decision::Never))
            } else {
                outside
            };
            assert!(correct);
        }
    });
}
