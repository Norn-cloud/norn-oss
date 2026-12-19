use super::programs::{env, list_of, number, program, root, rows, text, v};
use norn_core::persisted::parse_instant_nanos;
use norn_core::{
    AdmittedCore, ContractError, Date, Dec, ErrorCode, EvalExit, EvalScratch, SettingVersion,
    Settings, Totality, ValidatedInputs, Value, add_months, admit_core, eval, eval_batch,
    eval_bound, eval_reference, eval_with_budget, eval_with_scratch,
};
use norn_ir::v2::core::{
    Block, CoreProgram, DateOverflowMode, Let, Op, Param, ReadPath, TrapKind, TrapSite,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId};
use norn_ir::v2::ty::CoreType;
use serde_json::{Value as Json, from_value, json};
use std::collections::{BTreeMap, BTreeSet};
#[test]
fn optional_rule_outputs_lift_stamps_once_and_preserve_bounds() {
    use norn_core::Abs;
    for (inner, stamp) in [
        (
            CoreType::Text { max_bytes: 8 },
            Value::Text("reviewer".into()),
        ),
        (
            CoreType::Date,
            Value::Date(Date::parse("2026-12-18").unwrap()),
        ),
    ] {
        let ty = CoreType::Option {
            inner: Box::new(inner.clone()),
        };
        let present = Value::Some(Box::new(stamp.clone()));
        assert_eq!(Abs::rule_output(&ty, stamp), Some(present.clone()));
        assert_eq!(Abs::rule_output(&inner, present.clone()), None);
        assert_eq!(Abs::rule_output(&ty, present.clone()), Some(present));
        assert_eq!(Abs::rule_output(&ty, Value::None), Some(Value::None));
        for bad in [Value::Bool(true), Value::Text("too lengthy".into())] {
            assert_eq!(Abs::rule_output(&ty, bad.clone()), None);
            assert_eq!(Abs::rule_output(&ty, Value::Some(Box::new(bad))), None);
        }
    }
}

fn named(name: &str, budget: u64) -> AdmittedCore {
    let prog = program(&Json::from(format!("@{name}")), &Json::Null);
    admit_core(prog, &env(budget)).unwrap()
}
fn run_args(core: &AdmittedCore, params: Vec<Value>) -> EvalExit {
    let inputs = ValidatedInputs::new(core, params, BTreeMap::new()).unwrap();
    eval(core, &inputs).unwrap().exit
}
fn instant(raw: &Json) -> i128 {
    match raw.as_str() {
        Some(stamp) if stamp.contains('T') => parse_instant_nanos(stamp).unwrap(),
        _ => number(raw),
    }
}
fn value(raw: &Json) -> Value {
    if raw.as_str() == Some("none") {
        return Value::None;
    }
    let (tag, item) = raw.as_object().unwrap().iter().next().unwrap();
    match tag.as_str() {
        "bool" => Value::Bool(item.as_bool().unwrap()),
        "int" => Value::Int(number(item)),
        "dec" => Value::Dec(Dec::parse(text(item)).unwrap()),
        "text" => Value::Text(text(item).to_owned()),
        "repeat" => Value::Text(text(&item[0]).repeat(number(&item[1]))),
        "date" => Value::Date(Date::parse(text(item)).unwrap()),
        "instant" => Value::Instant(instant(item)),
        "list" => Value::List(rows(item).iter().map(value).collect()),
        "listRepeat" => Value::List(vec![value(&item[0]); number(&item[1])]),
        "some" => Value::Some(Box::new(value(item))),
        "record" => {
            let fields = item.as_object().unwrap().iter();
            Value::Record(fields.map(|(key, raw)| (key.clone(), value(raw))).collect())
        }
        other => panic!("unknown value tag: {other}"),
    }
}
fn assert_admission(core: &AdmittedCore, case: &Json, label: &str) {
    let seen: BTreeSet<TrapKind> = core.report().traps.iter().map(|site| site.kind).collect();
    let listed = |key: &str| case.get(key).map(|raw| from_value(raw.clone()).unwrap());
    if let Some(kinds) = listed("fallible") {
        let over_budget = false;
        let want = Totality::Fallible { kinds, over_budget };
        assert_eq!(core.totality(), want, "{label}");
    }
    if case["expectTotal"] == true {
        assert_eq!(core.totality(), Totality::Total, "{label}");
    }
    let over = matches!(
        core.totality(),
        Totality::Fallible {
            over_budget: true,
            ..
        }
    );
    assert!(case["expectOverBudget"] != true || over, "{label}");
    let rels = [
        ("exactTraps", BTreeSet::eq as fn(&_, &_) -> bool),
        ("hasTraps", BTreeSet::is_subset),
        ("noTraps", BTreeSet::is_disjoint),
    ];
    for (key, holds) in rels {
        assert!(
            listed(key).is_none_or(|kinds| holds(&kinds, &seen)),
            "{label}: {key} {seen:?}"
        );
    }
}
fn assert_exit(got: &EvalExit, want: &Json, label: &str) {
    if let Some(len) = want.get("listLen") {
        let EvalExit::Value(Value::List(items)) = got else {
            panic!("{label}: {got:?}");
        };
        assert_eq!(items.len(), number::<usize>(len), "{label}");
        return;
    }
    let want = match (want.as_str(), want.get("trap")) {
        (Some("out-of-fuel"), _) => EvalExit::OutOfFuel,
        (_, Some(trap)) => EvalExit::Trap(TrapSite {
            at: v(number(&trap[0])),
            kind: from_value(trap[1].clone()).unwrap(),
        }),
        _ => EvalExit::Value(value(&want["value"])),
    };
    assert_eq!(*got, want, "{label}");
}
fn case_inputs(core: &AdmittedCore, case: &Json) -> Result<ValidatedInputs, ContractError> {
    let all = |key: &str| case.get(key).map_or(&[][..], rows);
    let params = all("params").iter().map(value).collect();
    let reads: BTreeMap<ReadPath, Value> = all("reads")
        .iter()
        .map(|pair| (from_value(pair[0].clone()).unwrap(), value(&pair[1])))
        .collect();
    let base = ValidatedInputs::new(core, params, reads)?;
    let Some(versions) = case.get("settings") else {
        return Ok(base);
    };
    let version = |entry: &Json| SettingVersion {
        from: Date::parse(text(&entry[0])).unwrap(),
        to: entry[1].as_str().map(|day| Date::parse(day).unwrap()),
        value: Value::Int(number(&entry[2])),
    };
    let versions = rows(versions).iter().map(version).collect();
    let settings = Settings {
        today: Date::parse("2027-02-01").unwrap(),
        versions: BTreeMap::from([("limit".to_owned(), versions)]),
    };
    base.with_settings(core, settings)
}
fn assert_conformance(name: &str) {
    for case in rows(&root()["cases"][name]) {
        let label = text(&case["label"]);
        let budget = case.get("budget").map_or(1000, number::<u64>);
        let admitted = admit_core(program(&case["program"], &case["bind"]), &env(budget));
        if let Some(code) = case.get("admitError") {
            let got = format!("{:?}", admitted.unwrap_err().code);
            assert_eq!(got, text(code), "{label}");
            continue;
        }
        let core = admitted.unwrap();
        assert_admission(&core, case, label);
        let inputs = case_inputs(&core, case);
        if let Some(err) = case.get("contractError") {
            assert_eq!(format!("{:?}", inputs.unwrap_err()), text(err), "{label}");
            continue;
        }
        if case["invalidInputs"] == true {
            assert!(inputs.is_err(), "{label}");
            continue;
        }
        let Some(want) = case.get("exit") else {
            continue;
        };
        let inputs = inputs.unwrap();
        let report = eval(&core, &inputs).unwrap();
        assert_eq!(
            eval_reference(&core, &inputs, u64::MAX).unwrap(),
            report,
            "{label}: flat vm vs reference"
        );
        let mut scratch = EvalScratch::new();
        assert_eq!(
            eval_with_scratch(&core, &inputs, &mut scratch).unwrap(),
            report,
            "{label}: scratch"
        );
        let bound_elision = core.bind_proven_elision();
        assert_eq!(
            eval_bound(&core, &inputs, &bound_elision).unwrap(),
            report,
            "{label}: bound elision"
        );
        assert_eq!(
            eval_batch(
                &core,
                &[
                    inputs.clone(),
                    inputs.clone(),
                    inputs.clone(),
                    inputs.clone()
                ]
            )
            .unwrap(),
            vec![report.clone(); 4],
            "{label}: batch"
        );
        assert_exit(&report.exit, want, label);
        let bound = core.report().cost_bound;
        if case["exactFuel"] == true {
            assert_eq!(report.fuel_used, bound, "{label}");
        }
        if let Some(cost) = case.get("costBound") {
            assert_eq!(bound, number::<u64>(cost), "{label}");
        }
        assert!(report.fuel_used <= bound, "{label}");
        if case["checkOutOfFuelMinusOne"] == true {
            let capped = eval_with_budget(&core, &inputs, bound.saturating_sub(1)).unwrap();
            assert_eq!(capped.exit, EvalExit::OutOfFuel, "{label}");
        }
    }
}
fn single(param: Option<CoreType>, ty: CoreType, op: Op) -> CoreProgram {
    let mut params = IdxVec::new();
    if let Some(ty) = param {
        params
            .push(Param {
                name: "p0".into(),
                ty,
            })
            .unwrap();
    }
    let body = Block {
        lets: vec![Let { id: v(0), ty, op }],
        result: v(0),
    };
    CoreProgram {
        params,
        tables: IdxVec::new(),
        body,
    }
}
#[test]
fn month_arithmetic_clamps_or_rejects_month_ends() {
    for entry in rows(&root()["monthEnds"]) {
        let mode: DateOverflowMode = from_value(entry[2].clone()).unwrap();
        let start = Date::parse(text(&entry[0])).unwrap();
        let want = entry[3].as_str().map(|day| Date::parse(day).unwrap());
        assert_eq!(
            add_months(start, number(&entry[1]), mode).ok(),
            want,
            "{entry}"
        );
    }
    super::check_property(["monthProgram"], assert_conformance);
}
#[test]
fn intervals_overlap_matches_1296_point_oracle_and_is_conservatively_fallible() {
    let core = named("intervals_overlap", 100);
    let fallible = json!({"fallible": ["invalid-interval"]});
    assert_admission(&core, &fallible, "intervals");
    let (at, kind) = (v(4), TrapKind::InvalidInterval);
    let bad = EvalExit::Trap(TrapSite { at, kind });
    let mut counts = [0_u32; 3];
    norn_testkit::finite::check_property(0..1296_i128, |n| {
        let [a_s, a_e, b_s, b_e] = [n / 216, n / 36 % 6, n / 6 % 6, n % 6];
        let got = run_args(&core, [a_s, a_e, b_s, b_e].map(Value::Instant).to_vec());
        if a_s >= a_e || b_s >= b_e {
            assert_eq!(got, bad);
            counts[0] += 1;
            return;
        }
        let shared = (0..6).any(|t| a_s <= t && t < a_e && b_s <= t && t < b_e);
        assert_eq!(got, EvalExit::Value(Value::Bool(shared)));
        counts[if shared { 1 } else { 2 }] += 1;
    });
    assert_eq!(counts, [1071, 155, 70]);
}
#[test]
fn conformance_vectors_match_analysis_and_fuel() {
    let suites = "checkedArith tryMul division nearestQuotients branchNarrowing optionNarrowing foldFuel enumEquality";
    let n = super::check_property(suites.split_whitespace(), assert_conformance);
    assert_eq!(n, 8);
}
#[test]
fn snapshot_list_bytes_are_checked_before_evaluation() {
    let path = super::programs::row("items");
    let ty = list_of(CoreType::Text { max_bytes: 65_536 }, 1000);
    let read = Op::Read { path: path.clone() };
    let core = admit_core(single(None, ty, read), &env(5_000_000)).unwrap();
    assert_eq!(core.totality(), Totality::Total);
    super::check_property(15..=17, |n| {
        let list = Value::List(vec![Value::Text("x".repeat(65_536)); n]);
        let reads = BTreeMap::from([(path.clone(), list.clone())]);
        let got = ValidatedInputs::new(&core, vec![], reads).map(|i| eval(&core, &i).unwrap().exit);
        let too_long = ContractError::ReadValue(path.clone());
        let expected = (n < 16).then_some(EvalExit::Value(list)).ok_or(too_long);
        assert_eq!(got, expected);
    });
    let esc_list = Value::List(vec![Value::Text("\u{1}".repeat(10_923)); 16]);
    let esc_reads = BTreeMap::from([(path.clone(), esc_list)]);
    assert_eq!(
        ValidatedInputs::new(&core, vec![], esc_reads).unwrap_err(),
        ContractError::ReadValue(path)
    );
}
#[test]
fn admission_refuses_ill_formed_programs() {
    let n = super::check_property(["illFormed", "admissionTables"], assert_conformance);
    assert_eq!(n, 2);
    for wire in rows(&root()["wires"]) {
        let parsed = serde_json::from_str::<CoreProgram>(text(&wire[0]));
        assert_eq!(parsed.is_ok(), wire[1] == true, "{wire}");
    }
    let param = || Op::Param {
        param: ParamId::from_raw(0),
    };
    for (keys, ok) in [
        (["\u{00E9}", "e\u{0301}"], false),
        (["\u{00E9}", "e"], true),
    ] {
        let members = keys.map(|key| (key.to_owned(), CoreType::Bool)).into();
        let rec = CoreType::Record { members };
        let res = admit_core(single(Some(rec.clone()), rec, param()), &env(1000));
        match res {
            Ok(core) => assert!(ok && core.totality() == Totality::Total),
            Err(err) => assert!(!ok && err.code == ErrorCode::Schema),
        }
    }
    for (depth, ok) in [(251_usize, true), (252, false)] {
        let ty = (0..depth).fold(CoreType::Bool, |elem, _| list_of(elem, 1));
        let res = admit_core(single(None, ty, Op::List { items: vec![] }), &env(1000));
        match res {
            Ok(core) => {
                assert!(ok && core.totality() == Totality::Total);
                let empty = EvalExit::Value(Value::List(vec![]));
                assert_eq!(run_args(&core, vec![]), empty);
            }
            Err(err) => assert!(!ok && err.code == ErrorCode::Schema),
        }
    }
}
