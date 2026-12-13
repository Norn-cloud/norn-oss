//! Edge cases over the shared typed vectors; each case's keys (`admitError`,
//! `exactTraps`, `exit`, `exactFuel`, `costBound`, ..) name the checks `assert_sections` runs.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::lower_core::lower_core;
use norn_core::persisted::{core as persisted_core, parse_instant_nanos};
use norn_core::{
    AdmittedCore, ContractError, Date, Dec, DstPolicy, ErrorCode, EvalExit, INSTANT_MAX_NANOS,
    PinnedTzdb, SettingVersion, Settings, TZDB_RELEASE_2025B, TZDB_SHA256_2025B, Totality,
    ValidatedInputs, Value, add_months, admit_core, eval, eval_elided, eval_with_budget,
    resolve_local_timestamp,
};
use norn_ir::LinkId;
use norn_ir::v2::core::{
    Block, CoreProgram, DateOverflowMode, Footprint, Let, Literal, Op, Param, ReadPath, ReadSource,
    TrapKind, TrapSite,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId};
use norn_ir::v2::row::{RowArithmetic, RowExpr};
use norn_ir::v2::ty::CoreType;
use serde_json::{Value as Json, from_value, json};

use crate::programs::{env, list_of, number, opt, path, program, root, row, rows, text, v};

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
    let relations = [
        ("exactTraps", BTreeSet::eq as fn(&_, &_) -> bool),
        ("hasTraps", BTreeSet::is_subset),
        ("noTraps", BTreeSet::is_disjoint),
    ];
    for (key, holds) in relations {
        let ok = listed(key).is_none_or(|kinds| holds(&kinds, &seen));
        assert!(ok, "{label}: {key} {seen:?}");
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

fn assert_sections(names: &[&str]) {
    for case in names.iter().flat_map(|name| rows(&root()["cases"][*name])) {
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

fn assert_budget_suites(keys: &[&str]) {
    for &key in keys {
        let suites = rows(&root()["budgetSuites"]);
        let suite = suites.iter().find(|suite| suite["key"] == key).unwrap();
        let budget = env(number(&suite["budget"]));
        let core = admit_core(program(&suite["program"], &Json::Null), &budget).unwrap();
        let inputs = case_inputs(&core, suite).unwrap();
        let base = eval(&core, &inputs).unwrap();
        assert_eq!(eval_with_budget(&core, &inputs, u64::MAX), Ok(base.clone()));
        if suite["checkElided"] == true {
            let cert = core.elision_certificate();
            assert_eq!(eval_elided(&core, &inputs, &cert), Ok(base));
            let other = named("budget_other", 100);
            for limit in [0_u64, 100] {
                let mismatch = eval_with_budget(&other, &inputs, limit);
                assert_eq!(mismatch, Err(ContractError::ProgramMismatch));
            }
        }
        for entry in rows(&root()["budgetRows"][key]) {
            let limit = entry[0].as_u64().unwrap_or(u64::MAX);
            let label = format!("{key} limit {limit}");
            let reads = rows(&entry[3]).iter().map(|p| row(text(p))).collect();
            let report = eval_with_budget(&core, &inputs, limit).unwrap();
            assert_exit(&report.exit, &entry[1], &label);
            assert_eq!(report.fuel_used, number::<u64>(&entry[2]), "{label}");
            let exists = BTreeSet::new();
            assert_eq!(report.executed_reads, Footprint { reads, exists });
        }
    }
}

fn single(param: Option<CoreType>, ty: CoreType, op: Op) -> CoreProgram {
    let mut params = IdxVec::new();
    if let Some(ty) = param {
        let name = "p0".to_owned();
        params.push(Param { name, ty }).unwrap();
    }
    let lets = vec![Let { id: v(0), ty, op }];
    let body = Block { lets, result: v(0) };
    CoreProgram {
        params,
        tables: IdxVec::new(),
        body,
    }
}

#[test]
fn nullable_row_reads_wrap_present_values_once() {
    let (key, core) = (row("active"), named("nullable_row_read", 100));
    let ty = opt(CoreType::Bool);
    for raw in ["null", "true", "false"] {
        let stored = norn_ir::RuntimeValue::from_json_text(raw).unwrap();
        let value = persisted_core(&ty, &stored).unwrap();
        let read = value.clone().into_snapshot_read();
        let reads = read.map(|item| (key.clone(), item)).into_iter().collect();
        let inputs = ValidatedInputs::new(&core, vec![], reads).unwrap();
        assert_eq!(eval(&core, &inputs).unwrap().exit, EvalExit::Value(value));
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
    assert_sections(&["monthProgram"]);
}

#[test]
fn intervals_overlap_matches_1296_point_oracle_and_is_conservatively_fallible() {
    let core = named("intervals_overlap", 100);
    let fallible = json!({"fallible": ["invalid-interval"]});
    assert_admission(&core, &fallible, "intervals");
    let (at, kind) = (v(4), TrapKind::InvalidInterval);
    let bad = EvalExit::Trap(TrapSite { at, kind });
    let mut counts = [0_u32; 3];
    for n in 0..1296_i128 {
        let [a_s, a_e, b_s, b_e] = [n / 216, n / 36 % 6, n / 6 % 6, n % 6];
        let got = run_args(&core, [a_s, a_e, b_s, b_e].map(Value::Instant).to_vec());
        if a_s >= a_e || b_s >= b_e {
            assert_eq!(got, bad);
            counts[0] += 1;
            continue;
        }
        let shared = (0..6).any(|t| a_s <= t && t < a_e && b_s <= t && t < b_e);
        assert_eq!(got, EvalExit::Value(Value::Bool(shared)));
        counts[if shared { 1 } else { 2 }] += 1;
    }
    assert_eq!(counts, [1071, 155, 70]);
}

#[test]
fn settings_read_the_one_version_active_on_their_date() {
    assert_sections(&["settings"]);
}

#[test]
fn checked_arithmetic_traps_where_the_analysis_says() {
    assert_sections(&["checkedArith"]);
}

#[test]
fn division_rounds_explicitly_and_traps_on_min_over_minus_one_and_zero() {
    assert_sections(&["division"]);
}

#[test]
fn branch_conditions_narrow_divisors() {
    assert_sections(&["branchNarrowing"]);
}

#[test]
fn date_branch_narrowing_guards_add_days_and_rejects_beyond_boundary() {
    assert_sections(&["dateNarrowing"]);
}

#[test]
fn is_some_guards_narrow_options() {
    assert_sections(&["optionNarrowing"]);
}

#[test]
fn text_add_checks_utf8_bounds_and_charges_for_output() {
    let text_lit = |raw: &str| Box::new(RowExpr::Text(raw.into()));
    let expr = RowExpr::Arithmetic(RowArithmetic::Add, text_lit("norn"), text_lit("core"));
    let lowered = lower_core(&expr, "row", &BTreeMap::new()).unwrap();
    assert_eq!(lowered.output, CoreType::Text { max_bytes: 8 });
    let core = admit_core(lowered.program, &env(100)).unwrap();
    assert_eq!(core.totality(), Totality::Total);
    let joined = EvalExit::Value(Value::Text("norncore".into()));
    assert_eq!(run_args(&core, vec![]), joined);
    let bound = |name| named(name, 100_000).report().cost_bound;
    assert!(bound("text_add_wide") > bound("text_add_small"));
    assert_sections(&["textAdd"]);
}

#[test]
fn fold_fuel_is_bounded_by_list_length_and_budget() {
    assert_sections(&["foldFuel"]);
}

#[test]
fn eval_with_budget_enforces_effective_cap_and_stops_early() {
    assert_budget_suites(&["reads", "cap"]);
}

#[test]
fn eval_with_budget_stops_fold_and_match_before_unreached_reads() {
    assert_budget_suites(&["fold", "match"]);
}

#[test]
fn admission_refuses_ill_formed_programs() {
    assert_sections(&["illFormed", "admissionTables"]);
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

#[test]
fn footprints_fail_closed_on_undeclared_aliases_and_track_hops() {
    let owner = path("row", &["owner", "account"], "credit");
    let (ghost, flag) = (path("ghost", &["a"], "x"), row("flag"));
    let core = named("footprints_hops", 1000);
    let fp = core.footprints();
    assert_eq!(fp.prefetch, fp.output);
    assert_eq!(fp.output.whole_aliases, BTreeSet::from(["ghost".into()]));
    let snap = &fp.output.by_source[&ReadSource::Snapshot];
    assert_eq!(snap.reads, BTreeSet::from([owner.clone()]));
    assert_eq!(snap.exists, BTreeSet::from([flag.clone()]));
    let hop = |a: &str, h: &[&str]| (a.into(), h.iter().map(|s| LinkId((*s).into())).collect());
    let hops = BTreeSet::from([
        hop("row", &["owner"]),
        hop("row", &["owner", "account"]),
        hop("ghost", &["a"]),
    ]);
    assert_eq!(fp.output.link_hops, hops);
    let ok = BTreeMap::from([(flag, Value::Bool(true)), (ghost.clone(), Value::Int(4))]);
    let bad = BTreeMap::from([(row("other"), Value::Int(1)), (ghost, Value::Int(1))]);
    assert!(ValidatedInputs::new(&core, vec![], bad).is_err());
    let report = eval(&core, &ValidatedInputs::new(&core, vec![], ok).unwrap()).unwrap();
    let (at, kind) = (v(3), TrapKind::UnwrapNone);
    assert_eq!(report.exit, EvalExit::Trap(TrapSite { at, kind }));
    assert_eq!(report.executed_reads.reads, BTreeSet::from([owner]));
    assert!(fp.prefetch.covers(&report.executed_reads));
}

#[test]
fn value_bound_hard_ceilings_never_admit_trapping_total_programs() {
    let (value, max_bytes) = (Literal::Text("x".repeat(1_100_000)), 2_000_000);
    let huge = single(None, CoreType::Text { max_bytes }, Op::Const { value });
    let core = admit_core(huge, &env(1000)).unwrap();
    let mut kinds = core.report().traps.iter().map(|site| site.kind);
    assert!(kinds.any(|kind| kind == TrapKind::TextTooLong));
    assert_sections(&["valueBounds", "listHardCeiling"]);
}

#[test]
fn text_trim_starts_with_and_take_evaluate_unicode_scalars_and_bounds() {
    assert_sections(&["textTrim", "textStartsWith", "textTake"]);
}

#[test]
fn text_tokens_split_ascii_runs_within_caps_and_declared_bounds() {
    assert_sections(&["textTokens"]);
}

#[test]
fn date_and_instant_arithmetic_enforces_signed_days_and_year_bounds() {
    assert_sections(&["daysBetween", "addDays", "addSeconds", "secondsBetween"]);
}

#[test]
fn tally_sums_exactly_under_filters_units_and_budget() {
    assert_sections(&["tally", "tallyUnits", "tallyRefusals"]);
}

#[test]
fn resolve_local_timestamp_matches_pinned_2025b_and_refuses_gaps_and_invalid_inputs() {
    let tzdb = PinnedTzdb::v2025b();
    let pin = (tzdb.release(), tzdb.sha256(), tzdb.zone_count());
    assert_eq!(pin, (TZDB_RELEASE_2025B, TZDB_SHA256_2025B, 597));
    assert!(!tzdb.contains_zone("Factory") && tzdb.contains_zone("America/Edmonton"));
    let max = parse_instant_nanos("9999-12-31T23:59:59.999999999Z");
    assert_eq!(max, Some(INSTANT_MAX_NANOS));
    let direct = &root()["resolveDirect"];
    for entry in rows(&direct["ok"]) {
        let policy = DstPolicy::parse(text(&entry[2])).unwrap();
        let want = parse_instant_nanos(text(&entry[3])).unwrap();
        let got = resolve_local_timestamp(text(&entry[0]), text(&entry[1]), policy);
        assert_eq!(got, Ok(want), "{entry}");
    }
    for bad in rows(&direct["badPolicies"]) {
        assert_eq!(DstPolicy::parse(text(bad)), None);
    }
    assert_sections(&["resolveOk", "resolveTraps", "resolveBadPolicies"]);
}

#[test]
fn dst_policy_enum_typing_and_persisted_validation() {
    assert_sections(&["dstPolicyOk", "dstPolicyErr"]);
    let values = ["earlier", "later", "reject"].map(str::to_owned).into();
    let dst_enum = CoreType::Enum { values };
    let opt_dst = opt(dst_enum.clone());
    for entry in rows(&root()["dstPersisted"]) {
        let stored = norn_ir::RuntimeValue::from_json_text(text(&entry[0])).unwrap();
        let valid = entry[1] == true;
        let got = [&dst_enum, &opt_dst].map(|ty| persisted_core(ty, &stored).is_some());
        assert_eq!(got, [valid, valid], "{entry}");
    }
}

#[test]
fn dst_policy_invalid_enum_rejected_on_dormant_branch() {
    assert_sections(&["dstPolicyDormant"]);
}

#[test]
fn list_concat_bounds_order_and_fuel() {
    assert_sections(&["listConcat"]);
}

#[test]
fn scaled_binary_ops_rounding_and_traps() {
    assert_sections(&["scaledBinary"]);
}
