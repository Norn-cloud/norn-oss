//! Decision-engine behavioral, fold, exact arithmetic, admission, and tzdb tests.
use super::decision_support::{admit_fixture as af, binding, check_typed, edited, eva};
use super::decision_support::{generated_rules, member, num, read_json, repo_root, rule, run};
use super::decision_support::{resolve, typed, value};
use norn_expr::decision::{AdmittedDecision as AD, DecisionError as DE, ENGINE_TAG, Evaluated};
use norn_expr::decision::{AssignmentFuel as Fuel, TypedEvent, ValidatedSlice};
use norn_expr::decision::{evaluate, evaluate_explained_with_fact_check, evaluate_in};
use norn_expr::{CHECKER_PROFILE, EvaluationBudget as Eb, Number, Value, to_core_value};
use norn_expr::{ExprError, temporal::TzdbBundle as Tz};
use norn_ir::{RuntimeValue as RV, v2::core::CoreProgram, v2::core::ReadPath, v2::ty::CoreType};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

type Built<T = ()> = Result<T, Box<dyn std::error::Error>>;
const FIXTURES: &str = "crates/norn-expr/tests/fixtures/decision";
const DEFAULTS: &str = r#"{"commands":[{"actionId":"x","value":N}]}"#;

fn rv(s: &str) -> RV {
    RV::from_json_text(s).unwrap()
}
fn kind() -> Value {
    Value::object([("kind", "k".into())])
}
fn ru(d: &AD, slice: Value, units: u64) -> Result<Evaluated, DE> {
    let budget = (units > 0).then(|| Eb::new(units));
    run(d, slice, kind(), budget.unwrap_or_default())
}
fn c0<'a>(e: &'a Evaluated, k: &str) -> &'a RV {
    &e.output.commands[0][k]
}
fn input(d: &AD, slice: Value) -> Built<(ValidatedSlice, TypedEvent)> {
    Ok((d.validate_slice(slice)?, d.type_event(kind())?))
}
fn eh<T: std::fmt::Debug, E: std::fmt::Debug>(r: Result<T, E>, pats: &str) {
    let e = format!("{:?}", r.unwrap_err());
    assert!(pats.split('|').all(|p| e.contains(p)), "{e}");
}
fn ty(p: &Json, at: &str) -> CoreType {
    serde_json::from_value(p.pointer(at).unwrap().clone()).unwrap()
}
fn rp(alias: &str, property: &str) -> ReadPath {
    let path = json!({"alias": alias, "property": property});
    serde_json::from_value(path).unwrap()
}
fn suite(name: &str) -> AD {
    af(&typed(name)).unwrap()
}
fn admit_gen(fix: &str, root: &str) -> AD {
    let mut rs = generated_rules(&format!("{FIXTURES}/{fix}.json"));
    let rt = rs.remove(root).unwrap();
    rs.retain(|_, r| r.contract == Some(norn_ir::RuleContractV2::SubDecision));
    AD::admit(&rt, &rs, binding()).unwrap()
}
fn corpus(n: &str) -> AD {
    let path = repo_root().join(FIXTURES).join("corpus").join(n);
    af(&read_json(&path)).unwrap()
}

#[test]
fn typed_suites_variants_fact_checks_numbers_versions_and_defaults() -> Built {
    let mut failures = Vec::new();
    let mut checked =
        check_typed("/suites", &mut failures) + check_typed("/variants", &mut failures);
    let average = suite("/suites/average");
    let mut receipt = typed("/suites/average/cases/2/slice");
    for amount in [0, 1, 2, 4, 5, 100] {
        receipt["items"][0]["value"] = json!(amount);
        let output = ru(&average, value(&receipt), 2_000_000)?;
        let state = c0(&output, "state");
        assert_eq!(state.get("quantity"), Some(&rv("5")));
        for field in ["value", "allocation"] {
            assert_eq!(state.get(field), Some(&rv(&amount.to_string())));
        }
        checked += 1;
    }
    assert!(failures.is_empty(), "{checked} cases, {failures:#?}");
    assert!(checked >= 100, "only {checked} cases");
    let (d, b, mut n) = (suite("/rules/checked_patch"), Eb::default(), 0);
    let (sl, e) = input(&d, Value::object::<&str>([]))?;
    let res = evaluate_explained_with_fact_check(&d, &sl, &e, b, |r| {
        n += 1;
        assert!(r.get("op").and_then(RV::as_str) == Some("patch"));
        assert!(r.get("patch").unwrap().get("half") == Some(&rv("1.25")));
        Err("effective property refused".into())
    });
    let path = "output.facts[0]".into();
    let reason = "effective property refused".into();
    assert!(n == 1 && res == Err(DE::FactContract { path, reason }));
    let [d1, d2] = ["reorder_decision.json"; 2].map(corpus);
    assert!(d2.engine_tag() == ENGINE_TAG && ENGINE_TAG == "norn-core-decision/1");
    assert!(d2.binding() == d1.binding() && d1.binding().profile_id == CHECKER_PROFILE);
    let nd = suite("/rules/numbers");
    let np = typed("/rules/numbers/rule/graph/nodes/1/content/expressions/1/value");
    let dt = ty(&np, "/body/lets/0/ty");
    crate::check_oracle(typed("/numbers").as_array().unwrap(), |row| -> Built {
        let p: Vec<_> = row.as_str().unwrap().split('|').collect();
        let at = |x: &str| to_core_value(&num(x), &dt);
        let a = if p.len() == 3 { p[2] } else { p[0] };
        let reads = [(rp("slice", "a"), at(a)?), (rp("slice", "b"), at(p[1])?)];
        let alone = eva(&np, Vec::new(), &reads, b).and_then(|a| a.result);
        let o = ru(&nd, Value::object([("a", num(p[0])), ("b", num(p[1]))]), 0);
        if p.len() == 3 {
            let overflow = matches!(alone, Err(ExprError::Evaluation { .. }));
            assert!(overflow && matches!(o, Err(DE::Engine { .. })));
            return Ok(());
        }
        let ids = ["sum", "product", "quotient", "money"].into_iter();
        let obj = |(i, x): (&str, &str)| Value::object([("actionId", i.into()), ("value", num(x))]);
        let want: Vec<_> = ids.zip(p[2..].iter().copied()).map(obj).collect();
        assert!(member(&o?, "commands") == want && alone?.value() == &Value::Array(want));
        Ok(())
    })?;
    let (nums, defs) = (corpus("expression_node.json"), corpus("defaults.json"));
    let (sl, e) = input(&nums, Value::object([("amount", num("1"))]))?;
    eh(evaluate(&defs, &sl, &e, b), "InputBinding");
    for s in [r#"{"amount":"1"}"#, r#"{"amount":1,"extra":null}"#, "{}"] {
        let s = value(&serde_json::from_str(s)?);
        eh(nums.validate_slice(s), "InputSchema|\"slice\"");
    }
    let a = json!({"/rule/inputSchema/properties/slice/properties/a/type": "integer"});
    let [v1, same] = ["/rules/versioned"; 2].map(suite);
    let v2 = af(&edited(typed("/rules/versioned"), &a))?;
    let (sl, e) = input(&v1, Value::object([("a", num("1.5"))]))?;
    assert!(evaluate(&v1, &sl, &e, b).is_ok() && evaluate(&same, &sl, &e, b).is_ok());
    eh(evaluate(&v2, &sl, &e, b), "InputBinding");
    let (df, no) = (|n: &str| rv(&DEFAULTS.replace('N', n)), BTreeMap::new());
    for n in ["10000000000000001", "0.9999999999999999"] {
        let bd = resolve(&typed(&format!("/defaults/{n}")));
        let with = |d: RV| AD::admit_with_defaults(&bd, &no, binding(), d.as_object());
        assert!(c0(&ru(&with(df(n))?, Value::object::<&str>([]), 0)?, "value") == &rv(n));
        eh(with(df("2")), "InvalidDefault");
    }
    Ok(())
}

#[test]
fn fold_budget_exact_division_and_rate_fuel() -> Built {
    let adm = suite("/suites/total");
    let sl = json!({"initial": {"total": 0}, "items": [{"id": "a", "n": 8}, {"id": "b", "n": 8}]});
    let sl = value(&sl);
    let used = ru(&adm, sl.clone(), 100_000)?.units_used;
    eh(ru(&adm, sl, used - 1), "BudgetExhausted");
    let wide = "340282366920938463463374607431768211455";
    assert!(wide.parse::<Number>().is_err());
    let div = |m: &str, n: &str, d: &str| {
        let p = typed(&format!("/programs/div_{m}"));
        let t = ty(&p, "/params/0/ty");
        let core = |x: &str| to_core_value(&num(x), &t).unwrap();
        eva(&p, vec![core(n), core(d)], &[], Eb::default()).unwrap()
    };
    let (third, refused) = (div("half_even", "1", "3"), div("refuse", "1", "3"));
    assert!(third.result.is_ok() && refused.result.is_err() && refused.units_used > 0);
    let w = |n: &str| serde_json::from_value::<CoreProgram>(typed(&format!("/programs/tokens{n}")));
    assert!("0 8 256 257n 257b".split(' ').map(w).all(|p| p.is_ok()) && w("_dynamic").is_err());
    let positive = |b| eva(&typed("/programs/positive"), vec![], &[], b).unwrap();
    let units = positive(Eb::default()).result?.units_used();
    assert!(units > 0 && positive(Eb::new(units)).result.is_ok());
    let (rd, len) = (suite("/suites/rate"), |s: &String| s.len() == 64);
    let fuel = rd.assignment_fuel();
    let sized = |a: &Fuel| a.fuel.units > 0 && len(&a.fuel.semantics);
    assert!(!fuel.is_empty() && fuel.iter().all(|a| sized(a) && len(&a.program_digest)));
    #[cfg(not(target_arch = "wasm32"))]
    hegel::rounding_rates_capacity_and_folds(&div, &rd);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
mod hegel {
    use super::{AD, Eb, ExprError, Number, RV, Value, c0, eva, num, rp, ru, rv};
    use super::{admit_gen, json, suite, to_core_value, ty, typed, value};
    use norn_expr::{Evaluation as Ev, EvaluationAttempt as Ea, rescale_decimal};
    use norn_ir::{PropertyType, Rounding as R};
    use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
    type Div<'a> = &'a dyn Fn(&str, &str, &str) -> Ea;
    const MODES: &str = "refuse toward_zero half_even half_away_from_zero floor";

    fn heg(f: impl FnMut(TestCase)) {
        let settings = Settings::new().test_cases(256);
        Hegel::new(f).settings(settings).run();
    }
    fn di<T: gs::Integer + std::fmt::Debug>(tc: &TestCase, lo: T, hi: T) -> T {
        tc.draw(gs::integers::<T>().min_value(lo).max_value(hi))
    }
    fn dec_txt(c: i128, s: u32) -> String {
        let (f, a) = (10_u128.pow(s), c.unsigned_abs());
        let sign = if c < 0 { "-" } else { "" };
        let frac: String = (f + a % f).to_string().chars().skip(1).collect();
        let text = format!("{sign}{}.{frac}", a / f);
        text.trim_end_matches('.').into()
    }
    fn ratio(n: i128, d: i128, m: R) -> Option<i128> {
        let (q, r) = (n / d, (n % d).abs());
        let adj = match m {
            R::Refuse if r != 0 => return None,
            R::Refuse | R::TowardZero => false,
            R::HalfEven => 2 * r > d || (2 * r == d && q % 2 != 0),
            R::HalfAwayFromZero => 2 * r >= d,
            R::Floor => r != 0 && n < 0,
        };
        Some(q + if adj { n.signum() } else { 0 })
    }
    fn s2(m: R) -> PropertyType {
        let field = |s| format!(r#","rounding":"{s}""#);
        let r = m.canonical_field().map_or(String::new(), field);
        serde_json::from_str(&format!(r#"{{"kind":"decimal","scale":2{r}}}"#)).unwrap()
    }
    pub(super) fn rounding_rates_capacity_and_folds(div: Div<'_>, rd: &AD) {
        let (mul, cd) = (typed("/programs/mul"), suite("/suites/capacity"));
        let dt = ty(&mul, "/body/lets/1/ty");
        let val = |r: Result<Ev, ExprError>| r.ok().map(Ev::into_value);
        heg(|tc| {
            let d = |lo: i32, hi: i32| i128::from(di(&tc, lo, hi));
            let (rate, grams) = (di(&tc, -1_000_i32, 999), di(&tc, 0_i32, 999));
            let q = json!({"currency": "USD", "rate": rate, "grams": grams});
            let q = ru(rd, value(&q), 0).unwrap();
            assert!(c0(&q, "value") == &rv(&(rate * grams).to_string()));
            let name = MODES.split(' ').nth(di(&tc, 0_usize, 4)).unwrap();
            let m: R = serde_json::from_value(json!(name)).unwrap();
            let (da, db) = (d(-10_000, 9_999), d(1, 99));
            let want = ratio(da * 100, db, m).map(|v| num(&dec_txt(v, 2)));
            assert!(val(div(name, &da.to_string(), &db.to_string()).result) == want);
            let (pa, pb) = (d(-1_000, 999), d(-1_000, 999));
            let x = to_core_value(&num(&dec_txt(pa, 2)), &dt).unwrap();
            let p = vec![norn_core::Value::Int(i64::try_from(pb).unwrap())];
            let product = eva(&mul, p, &[(rp("input", "x"), x)], Eb::default());
            assert!(val(product.and_then(|a| a.result)) == Some(Value::Bool(pa * pb > 0)));
            let (mantissa, scale) = (d(-10_000, 9_999), di(&tc, 0_u32, 28));
            let rnum: Number = dec_txt(mantissa, scale).parse().unwrap();
            let factor = 10_u128.pow(scale).to_string();
            let rescaled = val(div(name, &mantissa.to_string(), &factor).result);
            let want = rescale_decimal(&s2(m), &rnum).ok();
            assert!(rescaled == want.map(Value::Number));
            let (dm, a, b) = (di(&tc, 0_i64, 30), di(&tc, 1_i64, 20), di(&tc, 1_i64, 20));
            let (f, s) = (dm.min(a), (dm - dm.min(a)).min(b));
            let mut its = json!([{"id": "a", "capacity": a}, {"id": "b", "capacity": b}]);
            let st = json!({"demand": dm - f - s, "residual": a + b - f - s, "allocated": [f, s]});
            let init = json!({"demand": dm, "residual": 0, "allocated": []});
            for _ in 0..2 {
                let sl = json!({"items": its, "initial": init});
                let out = ru(&cd, value(&sl), 2_000_000).unwrap();
                assert!(c0(&out, "state") == &rv(&st.to_string()));
                its.as_array_mut().unwrap().reverse();
            }
        });
        let adm = admit_gen("typed-ordered-fold", "example.fold.total.rule");
        let probe = |bytes, width| {
            let item = json!({"id":"a".repeat(bytes),"amount":1});
            let init = json!({"total":0,"count":0,"ids":[],"segments":[vec![0;width]]});
            let slice = value(&json!({"items":[item],"initial":init}));
            ru(&adm, slice, 1_000_000)
        };
        assert!(probe(256, 64).is_ok());
        super::eh(probe(257, 64), "ReadValue");
        super::eh(probe(256, 65), "exceeds declared maxLen 64");
        heg(|tc| {
            let amounts = gs::integers::<i64>().min_value(-1000).max_value(1000);
            let amts = tc.draw(gs::vecs(amounts).max_size(32));
            let ids: Vec<_> = (0..amts.len()).map(|n| format!("id{n:02}")).collect();
            let item = |(id, n): (&String, &i64)| json!({"id": id, "amount": n});
            let its: Vec<_> = ids.iter().zip(&amts).rev().map(item).collect();
            let init = json!({"total": 0, "count": 0, "ids": [], "segments": []});
            let sl = value(&json!({"items": its, "initial": init}));
            let res = ru(&adm, sl, 2_000_000).unwrap();
            let segments: Vec<_> = amts.iter().map(|n| [n]).collect();
            let state = json!({"total": amts.iter().sum::<i64>(), "count": amts.len(), "ids": ids,
                "segments": segments});
            let want = json!({"actionId": "total", "state": state}).to_string();
            assert!(RV::Object(res.output.commands[0].clone()) == rv(&want));
        });
    }
}

#[test]
fn jewelry_folds_and_tzdb_bundles() -> Built {
    let (b, inp) = (Eb::default(), typed("/jewelry"));
    let jw = admit_gen("jewelry-folds", "jewelry.fold.plan.rule");
    let eval_j = |x: &Json| ru(&jw, value(x), 2_000_000);
    let res = eval_j(&inp)?;
    assert!(res.output.facts.is_empty() && res.output.timers.is_empty());
    let plan = RV::Object(res.output.commands[0].clone());
    crate::check_property(typed("/plan").as_object().unwrap(), |(p, v)| {
        assert!(plan.pointer(p) == Some(&rv(v.as_str().unwrap())), "{p}");
    });
    let chg = |edits: Json| eval_j(&edited(inp.clone(), &edits));
    let flag = |e: &Evaluated, k: &str| c0(e, k).as_bool();
    let p = &inp["products"];
    assert!(chg(json!({"/products": [p[2], p[1], p[0]]}))?.output == res.output);
    let bo = chg(json!({"/products/0/gross": 99.5, "/products/1/gross": 0.5}))?;
    assert!(flag(&bo, "needs_approval") == Some(false) && flag(&bo, "complete") == Some(true));
    let missing = chg(json!({"/products": [p[0], p[2]]}))?;
    assert!(flag(&missing, "complete") == Some(false));
    assert!(flag(&chg(json!({"/opening/purity": 1100}))?, "complete") == Some(false));
    assert!(chg(json!({"/opening/unit": "kg"})).is_err());
    assert!(eval_j(&typed("/jewelry_overdrawn")).is_err());
    let scrap = chg(json!({"/scrap/purity": 1100}));
    assert!(scrap.map_or(true, |r| flag(&r, "complete") == Some(false)));
    let (w, key) = (typed("/suites/window"), "time.window.materialize.rule");
    let wroot = rule(&w["rule"]);
    let wsubs = [(key.into(), rule(&w["subDecisions"][key]))].into();
    let (o, n, edmonton) = (Tz::v2025b(), Tz::v2026c(), value(&typed("/edmonton")));
    for (i, (bundle, wrong)) in [(o, n), (n, o)].into_iter().enumerate() {
        let exp = ["2027-01-01T06:30:00Z", "2027-01-01T05:30:00Z"][i];
        let d = AD::admit_in(&wroot, &wsubs, binding(), bundle)?;
        let c = AD::compiled_count();
        let again = AD::admit_in(&wroot, &wsubs, binding(), bundle)?;
        assert!(again.tzdb_sha256() == d.tzdb_sha256() && AD::compiled_count() == c);
        let (sl, e) = input(&d, edmonton.clone())?;
        let out = evaluate_in(&d, &sl, &e, b, bundle)?;
        assert!(d.tzdb_sha256() == bundle.sha256() && c0(&out, "starts_at").as_str() == Some(exp));
        eh(evaluate_in(&d, &sl, &e, b, wrong), "TzdbMismatch");
        (bundle.sha256() == n.sha256()).then(|| eh(evaluate(&d, &sl, &e, b), "TzdbMismatch"));
    }
    Ok(())
}
