#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! Static type checking, exact arithmetic, temporal, unary, and generated soundness tests.

use super::support::*;
use norn_expr::check::codes as C;
use norn_expr::{InferredType as IT, *};
use norn_ir::{ObjectTypeDef, ResourceLimitProfile, Rounding, TextFormat, TimezonePolicy};
use std::collections::BTreeMap;

fn dec(scale: u64, rounding: Rounding) -> Type {
    let (unit, currency_source, per_unit) = (None, None, None);
    Type::Decimal {
        scale,
        unit,
        rounding,
        currency_source,
        per_unit,
    }
}
fn num(s: &str) -> Value {
    Value::Number(s.parse().expect("num"))
}
fn c(s: &str) -> Expression {
    Expression::compile(s).unwrap_or_else(|e| panic!("{s}: {e}"))
}
fn bmap(fs: &[(&str, Type)]) -> BTreeMap<String, Type> {
    fs.iter().map(|(k, t)| ((*k).into(), t.clone())).collect()
}
fn in_env(e: &[(&str, Type)]) -> ZenTypeEnv {
    ZenTypeEnv::input_only(bmap(e), EnvOptions::default()).expect("env")
}
fn ty_map(spec: &str) -> BTreeMap<String, Type> {
    let f = |kv: &str| {
        let (k, t) = kv.split_once(':').expect("kv");
        (k.into(), ty_of(t))
    };
    spec.split_whitespace().map(f).collect()
}
fn env_s(spec: &str) -> ZenTypeEnv {
    ZenTypeEnv::input_only(ty_map(spec), EnvOptions::default()).expect("env")
}
fn rec_env(recs: &[(&str, &[(&str, Type)])], ins: &[(&str, Type)]) -> ZenTypeEnv {
    let rs = recs.iter().map(|(k, fs)| ((*k).into(), bmap(fs))).collect();
    ZenTypeEnv::input_only_with_records(rs, bmap(ins), EnvOptions::default()).expect("env")
}
fn input<const N: usize>(e: [(&str, Value); N]) -> Value {
    Value::object([("input", Value::object(e))])
}
fn kvs_map(s: &str) -> BTreeMap<String, Value> {
    let f = |kv: &str| {
        let (k, v) = kv.split_once('=').expect("kv");
        (k.into(), v.into())
    };
    s.split_whitespace().map(f).collect()
}
fn chk(e: &ZenTypeEnv, s: &str, ty: &Type) -> Result<IT, Vec<&'static str>> {
    let ex = Expression::compile(s).map_err(|_e| vec![C::SYNTAX])?;
    check_expression(&ex, e, ty).map_err(|ds| ds.iter().map(|d| d.code).collect())
}
fn inexact(s: &str, env: &ZenTypeEnv, ty: &Type) {
    let ds = c(s).check_typed(env, ty).expect_err(s);
    assert!(ds.iter().any(|d| d.code == "core.values.inexact"), "{s}");
}
fn rows(t: &str) -> impl Iterator<Item = &str> {
    t.lines().map(str::trim).filter(|l| !l.is_empty())
}
fn cells(t: &str) -> impl Iterator<Item = &str> {
    rows(t).flat_map(|r| r.split(";;")).map(str::trim)
}
fn ev_t(e: &ZenTypeEnv, x: &Value, s: &str, t: &Type) -> Result<Value, String> {
    let r = c(s)
        .evaluate_typed_metered(x, EvaluationBudget::default(), e, t)
        .result;
    r.map(Evaluation::into_value).map_err(|e| format!("{e}"))
}
fn ev_e(x: &Value, s: &str, site: Option<&norn_ir::PropertyType>) -> Result<Value, String> {
    let r = c(s)
        .evaluate_exact_metered(x, EvaluationBudget::default(), site)
        .result;
    r.map(Evaluation::into_value).map_err(|e| format!("{e}"))
}
fn ok_t(e: &ZenTypeEnv, x: &Value, s: &str, t: &Type, w: Value) {
    assert_eq!(ev_t(e, x, s, t), Ok(w), "{s}");
}
fn c_er(e: &ZenTypeEnv, s: &str, t: &Type) {
    assert!(c(s).check_typed(e, t).is_err(), "{s}");
}
fn chk_err_tbl(tbl: &str, mut f: impl FnMut(&str, &Type) -> Result<IT, Vec<&'static str>>) {
    for r in rows(tbl) {
        let p: Vec<_> = r.split('|').collect();
        for s in cells(p[2]) {
            assert_eq!(f(s, &ty_of(p[0])), Err(vec![code_of(p[1])]), "{s}");
        }
    }
}
fn ty_of(s: &str) -> Type {
    use TextFormat::Uuid;
    use TimezonePolicy::{Offset, Utc};
    if let Some(i) = s.strip_suffix('?') {
        return ty_of(i).optional();
    }
    if let Some(i) = s.strip_suffix("[]") {
        return ty_of(i).list();
    }
    match s {
        "bool" => Type::Bool,
        "int" => Type::Integer,
        "num" => Type::Number,
        "text" => Type::text(),
        "json" => Type::Json,
        "date" => Type::Date,
        "utc" => Type::Timestamp { timezone: Utc },
        "off" => Type::Timestamp { timezone: Offset },
        "uuid" => Type::Text { format: Some(Uuid) },
        "status" => Type::enumeration(["active", "discontinued", "draft"]),
        "dec2" => dec(2, Rounding::Refuse),
        "dec3" => dec(3, Rounding::Refuse),
        "line" => Type::Record("commerce.OrderLine".into()),
        _ => panic!("ty {s}"),
    }
}
fn code_of(s: &str) -> &'static str {
    match s {
        "UNSUP" => C::UNSUPPORTED_CONSTRUCT,
        "SYN" => C::SYNTAX,
        "EMPTY" => C::UNTYPED_EMPTY_LIST,
        "IDX" => C::INDEX,
        "NULL" => C::NULLABLE,
        "TY" => C::TYPE_ERROR,
        "MEM" => C::UNKNOWN_MEMBER,
        "VAR" => C::UNKNOWN_VARIABLE,
        "DYN" => C::DYNAMIC_READ,
        "UP" => C::UPSTREAM,
        "CONST" => C::CONSTANT_COMPARISON,
        "OPQ" => C::OPAQUE_READ,
        "RES" => C::RESULT_MISMATCH,
        _ => panic!("code {s}"),
    }
}

#[test]
fn exact_arithmetic_rates_temporal_ternary_and_guards() {
    let b = EvaluationBudget::default();
    let (nil, tr, bl) = (Value::Null, Value::Bool(true), Type::Bool);
    let (nm, tx, js) = (Type::Number, Type::text(), Type::Json);
    let d2 = dec(2, Rounding::Refuse);
    let hafz = dec(2, Rounding::HalfAwayFromZero);
    let he = dec(2, Rounding::HalfEven);
    let lim = ResourceLimitProfile::norn_limits_v1();
    let ev_a =
        |e: &ZenTypeEnv, x: &Value, s: &str, t: &Type| c(s).evaluate_admitted_metered(x, b, e, t);
    let er_t = |e: &ZenTypeEnv, x: &Value, s: &str, t: &Type| assert!(ev_t(e, x, s, t).is_err());
    let (env, ctx) = (env_s("amount:dec3"), input([("amount", num("1.005"))]));
    ok_t(&env, &ctx, "input.amount * 0.1 > 0", &bl, tr.clone());
    ok_t(&env, &ctx, "input.amount", &hafz, num("1.01"));
    ok_t(&env, &ctx, "null", &d2.clone().optional(), Value::Null);
    let div = c("input.amount / 3 > 0");
    let att = div.evaluate_typed_metered(&ctx, b, &env, &bl);
    assert!(att.result.is_err() && att.units_used == 0);
    inexact("input.amount / 3 > 0", &env, &bl);
    er_t(&env, &ctx, "round(input.amount, 2) > 0", &bl);
    er_t(&env, &ctx, "null", &d2);
    let ity = env.variables().get("input").expect("in");
    for s in ["{amount: 1 / 3}", "{amount: 1.0005}"] {
        c(s).check_typed(&env, ity).expect(s);
        let a = c(s).evaluate_typed_metered(&ctx, b, &env, ity);
        assert!(a.result.is_err() && a.units_used > 0);
    }
    let pl = env_s("amount:num");
    let pck = check_expression_with(&div, &pl, &bl, &lim).expect("l");
    assert!(!pck.uses_exact_arithmetic() && ev_t(&pl, &ctx, "input.amount / 3 > 0", &bl).is_ok());
    let xe = env_s("x:num");
    ok_t(&xe, &nil, "round(1/3,2,'half_even')==0.33", &bl, tr.clone());
    let r2 = "round(round(1/3,3,'half_even'),2,'toward_zero')==0.33";
    ok_t(&xe, &nil, r2, &bl, tr.clone());
    ok_t(&xe, &nil, "round(1.005, 2)", &hafz, num("1.01"));
    let rbad = "round(1/3,2,'refuse');;round(1/0,2,'half_even');;round(1/3,2,'half_even')+1/3;;round((1/3)*3,2,'half_even')";
    for s in cells(rbad) {
        er_t(&xe, &nil, s, &nm);
    }
    c_er(&xe, "round(1, 19)", &hafz);
    assert!(c("round(1, 19)").check_typed(&xe, &nm).is_ok());
    let lg = c("round(1.005, 2)").evaluate_metered(&nil, b);
    assert_eq!(lg.units_used, 6);
    assert_eq!(lg.result.expect("r").into_value(), num("1.01"));
    assert!(Expression::compile("round(1, 2, 'unknown')").is_err());
    assert!(Expression::compile("round(1, 19, 'half_even')").is_err());
    let de = env_s("a:dec2 b:dec2");
    let s1 = "input.a / input.b";
    let s2 = "round(input.a / input.b, 2, 'half_even')";
    for (s, ty) in [(s1, &d2), (s2, &nm)] {
        let e = c(s);
        let ck = e.check_typed(&de, ty).expect(s);
        for n in -12_i64..=12 {
            for d in 0..=8 {
                let x = input([("a", num(&n.to_string())), ("b", num(&d.to_string()))]);
                let a = e.evaluate_typed_metered(&x, b, &de, ty);
                assert!(a.units_used <= ck.cost().units());
                if d == 0 || s == s1 && n * 100 % d != 0 {
                    assert!(a.result.is_err());
                    continue;
                }
                let q = n * 100 / d;
                let r = (n * 100 % d).abs();
                let up = r * 2 > d || r * 2 == d && q % 2 != 0;
                let cents = q + if up { n.signum() } else { 0 };
                let sign = if cents < 0 { "-" } else { "" };
                let expected = format!("{sign}{}.{:02}", cents.abs() / 100, cents.abs() % 100);
                assert_eq!(a.result.expect("division").into_value(), num(&expected));
            }
        }
    }
    let ce = env_s("flag:bool low:dec2 high:dec2");
    let c_e = c("input.flag ? input.low : input.high");
    let cs = c_e.check_typed(&ce, &d2).expect("c");
    let rt = "input.flag ? round((input.low), 2, 'refuse') : round((input.high), 2, 'refuse')";
    assert_eq!(cs.runtime_source(), rt);
    let csrc = || {
        let property = norn_ir::PropertyId("currency".into());
        Some(norn_ir::metric::DimensionPath {
            links: vec![],
            property,
        })
    };
    let mk_rate = |cur: &str, dn: &str| {
        let u = |k: &str| norn_ir::UnitRef {
            system: norn_ir::UnitSystem::Ucum,
            code: k.into(),
        };
        let d = |s, unit, cs, pu| Type::Decimal {
            scale: s,
            unit,
            rounding: Rounding::Refuse,
            currency_source: cs,
            per_unit: pu,
        };
        let (r, g) = (
            d(3, None, csrc(), Some(u(dn))),
            d(3, Some(u("g")), None, None),
        );
        let mut m = bmap(&[("rate", r), ("grams", g), ("scalar", nm.clone())]);
        m.insert("currency".into(), Type::enumeration([cur]));
        let e = ZenTypeEnv::input_only(m, EnvOptions::default()).expect("e");
        (e, d(2, None, csrc(), None))
    };
    let ((re, mon), (we, wm)) = (mk_rate("USD", "g"), mk_rate("USD", "mg"));
    let rg = "input.rate * input.grams";
    let ad = c(rg).check_typed(&re, &mon).expect("r");
    assert!(ad.uses_exact_arithmetic() && ad.runtime_source().contains("round(("));
    let mut rm = BTreeMap::from([("currency".into(), "USD".into())]);
    for (k, v) in [("rate", "15"), ("grams", "20"), ("scalar", "2")] {
        rm.insert(k.into(), num(v));
    }
    let rc = Value::object([("input", Value::Object(rm))]);
    ok_t(&re, &rc, rg, &mon, num("300"));
    let gn = c("input.grams > 0").check_typed(&re, &bl).expect("g");
    let has_u = gn
        .notes()
        .iter()
        .any(|n| n.code == "core.values.literal_unit" && n.message.contains('g'));
    assert!(has_u);
    c_er(&we, rg, &wm);
    c_er(&re, rg, &nm);
    let r_err = "input.rate * input.rate;;input.grams + input.scalar;;input.scalar * input.grams";
    for s in cells(r_err) {
        c_er(&re, s, &mon);
    }
    let ne = env_s("name:text?");
    let nc = input([("name", Value::String("a".repeat(30_000)))]);
    let nx = "len(lower(upper(input.name))) > 0";
    c_er(&ne, nx, &bl);
    let na = ev_a(&ne, &nc, nx, &bl);
    assert!(na.result.expect("a").into_value() == tr && na.units_used > 0);
    let ba = ev_a(&re, &nil, "input.scalar * input.grams", &mon);
    assert!(ba.result.is_err());
    let c_en = Type::enumeration(["USD", "EUR"]);
    let dye = in_env(&[("currency", c_en), ("amount", mon.clone())]);
    let eq_a = "input.amount == input.amount";
    c_er(&dye, eq_a, &bl);
    assert!(check_expression_with(&c(eq_a), &dye, &bl, &roomy_limits()).is_ok());
    let (pe, pc) = (env_s("n:num"), input([("n", 3_i64.into())]));
    let pos = c("input.n > 0");
    let prep = pos.prepare_admitted(&pe, &bl);
    let pv = pos.evaluate_prepared(&prep, &pc, b, &pe, &bl);
    assert_eq!(pv.result.expect("ok").into_value(), tr);
    let rf = c("input.n < 0").evaluate_prepared(&prep, &pc, b, &pe, &bl);
    let is_c = matches!(&rf.result, Err(norn_expr::ExprError::Compile { message }) if message.contains("input.n > 0"));
    assert!(is_c && rf.units_used == 0);
    let sdef: ObjectTypeDef = serde_json::from_str(r#"{"name":"time.Shift","properties":[{"id":"count","type":{"kind":"integer"}},{"id":"hours","type":{"kind":"decimal","scale":2}},{"id":"flag","type":{"kind":"boolean"}},{"id":"other_flag","type":{"kind":"boolean"}},{"id":"start_date","type":{"kind":"date"}},{"id":"end_date","type":{"kind":"date"}},{"id":"local_wall","type":{"kind":"text"}},{"id":"code","type":{"kind":"text"}},{"id":"start_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"end_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"other_start_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"other_end_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"one_sec_ts","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_start","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_end","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_other_start","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_other_end","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_gap_start","type":{"kind":"timestamp","timezone":"utc"}},{"id":"nano_gap_end","type":{"kind":"timestamp","timezone":"utc"}}]}"#).expect("o");
    let defs = norn_expr::EntityDefinitions {
        property_types: &[],
        interfaces: &[],
        object_types: &[sdef],
        extensions: &[],
    };
    let t0 = ZenTypeEnv::from_artifact_set(&defs, EnvOptions::default()).expect("e");
    let tenv = t0.bind_self(&name("time.Shift")).expect("s");
    let sctx = |cnt: i64, h: &str, sd: &str, ed: &str, fl: (bool, bool)| {
        let s0 = "start_ts=2026-03-09T14:00:00Z end_ts=2026-03-09T18:00:00Z other_start_ts=2026-03-09T16:30:00Z other_end_ts=2026-03-09T20:00:00Z one_sec_ts=2026-03-09T14:00:01Z nano_start=2026-03-09T14:00:00.000000125Z nano_end=2026-03-09T14:00:01.000000625Z nano_other_start=2026-03-09T14:00:00.500000125Z nano_other_end=2026-03-09T14:00:02.000000625Z nano_gap_start=2026-03-09T14:00:01.250000625Z nano_gap_end=2026-03-09T14:00:02.250000625Z local_wall=2025-11-02T01:30:00";
        let mut m = kvs_map(s0);
        let mut i = |k: &str, v: Value| m.insert(k.into(), v);
        i("code", "  Shift-Alpha-01  ".into());
        i("start_date", sd.into());
        i("end_date", ed.into());
        i("count", cnt.into());
        i("hours", num(h));
        i("flag", fl.0.into());
        i("other_flag", fl.1.into());
        Value::object([("self", Value::Object(m))])
    };
    let shift = |fl, h| sctx(1, h, "2026-01-01", "2026-01-05", fl);
    let exp = |s: &str| {
        let mut out = s.to_owned();
        let repls = "@SD=date(self.start_date) @ED=date(self.end_date) @OS=timestamp(self.other_start_ts) @OE=timestamp(self.other_end_ts) @1S=timestamp(self.one_sec_ts) @NS=timestamp(self.nano_start) @NE=timestamp(self.nano_end) @S=timestamp(self.start_ts) @E=timestamp(self.end_ts)";
        for kv in repls.split_whitespace() {
            let (k, v) = kv.split_once('=').expect("kv");
            out = out.replace(k, v);
        }
        out.replace("@H", "(self.hours > 0.00) and ")
    };
    let pred_s =
        "((self.count >= 0) and ((self.hours >= 0.00) and (self.hours <= 24.00))) and (@SD < @ED)";
    let pred = c(&exp(pred_s));
    let p_ck = pred.check_typed(&tenv, &bl).expect("t");
    assert!(p_ck.uses_exact_arithmetic() && pred.check_admitted(&tenv, &bl).is_ok());
    let pprep = pred.prepare_admitted(&tenv, &bl);
    let pcases = "1|8.50|2026-01-01|2026-01-02|1\n0|0.00|2026-01-01|2026-12-31|1\n1|24.00|2026-01-02|2026-01-02|0\n1|8.50|2026-01-05|2026-01-02|0\n1|24.01|2026-01-01|2026-01-02|0\n-1|8.50|2026-01-01|2026-01-02|0";
    for r in rows(pcases) {
        let p: Vec<_> = r.split('|').collect();
        let sc = sctx(p[0].parse().expect("c"), p[1], p[2], p[3], (true, false));
        let w = Value::Bool(p[4] == "1");
        let a1 = pred.evaluate_typed_metered(&sc, b, &tenv, &bl);
        let a2 = pred.evaluate_admitted_metered(&sc, b, &tenv, &bl);
        let a3 = pred.evaluate_prepared(&pprep, &sc, b, &tenv, &bl);
        for a in [a1, a2, a3] {
            assert_eq!(a.result.expect("ev").value(), &w);
        }
    }
    let bad_dt = sctx(1, "8.50", "2026-02-30", "2026-03-01", (true, false));
    let bdr = pred.evaluate_prepared(&pprep, &bad_dt, b, &tenv, &bl);
    use norn_expr::ExprError::Evaluation as EvErr;
    assert!(matches!(bdr.result, Err(EvErr { .. })));
    let nanos = shift((true, false), "8.50");
    let tern = "num|1,0=0.33 0,0=0|round(self.flag?seconds_between(@S,@1S)/3:0,2,'half_even')\nnum|0,0=0.33 1,0=0|round(self.flag?0:seconds_between(@S,@1S)/3,2,'half_even')\nnum|1,1=0.33 1,0=0.67 0,1=1.67|round(self.flag?(self.other_flag?seconds_between(@S,@1S)/3:2/3):5/3,2,'half_even')\nhe|1,0=0.33 0,0=0.67|self.flag?seconds_between(@S,@1S)/3:2/3";
    for r in rows(tern) {
        let p: Vec<_> = r.split('|').collect();
        let (ty, src) = (if p[0] == "he" { &he } else { &nm }, exp(p[2]));
        c(&src).check_typed(&tenv, ty).expect(&src);
        for run in p[1].split_whitespace() {
            let (fl, w) = run.split_once('=').expect("r");
            let sc = shift((fl.starts_with('1'), fl.ends_with('1')), "8.50");
            ok_t(&tenv, &sc, &src, ty, num(w));
        }
    }
    let tbad2 = "0|round((1/3>0)?1:2,2,'half_even');;round((seconds_between(@S,@1S)/3>0)?1:2,2,'half_even');;round((0.0000000000000000001>0)?1:2,2,'half_even')\n1|round((1/2>0)?1:2,2,'half_even');;round((round(1.25,1)>1)?1:2,2,'half_even');;round(((self.flag?1/2:1)>0)?1:2,2,'half_even');;round(days_between(@SD,add_days(@SD,1/2)),2,'half_even');;round(days_between(@SD,add_days(@SD,round(1.25,0))),2,'half_even')";
    for r in rows(tbad2) {
        let (leg, ss) = r.split_once('|').expect("r");
        for raw in cells(ss) {
            let s = exp(raw);
            inexact(&s, &tenv, &nm);
            assert!(ev_e(&nanos, &s, None).is_err());
            if leg == "1" {
                assert!(c(&s).evaluate_metered(&nanos, b).result.is_err());
            }
        }
    }
    let t_er = "round(self.flag ? (1 / 3) * 3 : 0, 2, 'half_even')";
    er_t(&tenv, &nanos, t_er, &nm);
    let p_s = r#"{"kind":"decimal","scale":2,"rounding":"half_even"}"#;
    let top: norn_ir::PropertyType = serde_json::from_str(p_s).expect("p");
    let top_bad = "(1/2>0)?1:2;;(round(1.25,1)>1)?1:2;;days_between(@SD,add_days(@SD,1/2))";
    assert!(cells(top_bad).all(|raw| ev_e(&nanos, &exp(raw), Some(&top)).is_err()));
    let top_ok = ev_e(&nanos, "self.flag ? 1 / 3 : 2", Some(&top));
    assert_eq!(top_ok, Ok(num("0.33")));
    let tok2 = "0.33|round((round(1/2,1,'half_even')>0)?1/3:2,2,'half_even')\n0.33|round((@SD<@ED)?seconds_between(@S,@1S)/3:2,2,'half_even')\n0|round(days_between(@SD,add_days(@SD,round(1/2,0,'half_even'))),2,'half_even')";
    for r in rows(tok2) {
        let (w, raw) = r.split_once('|').expect("r");
        let (s, w) = (exp(raw), num(w));
        c(&s).check_typed(&tenv, &nm).expect(raw);
        assert_eq!(ev_e(&nanos, &s, None), Ok(w.clone()));
        ok_t(&tenv, &nanos, &s, &nm, w);
    }
    let uenv = env_s("uom:text maybe_uom:text? qty:int");
    let lk = c("({'Nos': 'each', 'Kg': 'kg', 'Litre': 'l'})[input.uom] ?? input.uom");
    check_expression(&lk, &uenv, &tx).expect("lk");
    for kv in "Nos=each Kg=kg Litre=l PALLET=PALLET".split_whitespace() {
        let (u, w) = kv.split_once('=').expect("kv");
        let (m, q) = (nil.clone(), num("1"));
        let x = input([("uom", u.into()), ("maybe_uom", m), ("qty", q)]);
        assert_eq!(lk.evaluate(&x, b).expect(u).value(), &Value::from(w));
    }
    let ubad = "json|DYN|input[input.uom];;({})[input.uom]\ntext|NULL|({'Nos':'each'})[input.maybe_uom]??'each'\ntext|TY|({'1':'each'})[input.qty]??'each'\njson|TY|({'a':'each','b':1})[input.uom]";
    chk_err_tbl(ubad, |s, t| chk(&uenv, s, t));
    let d6 = dec(6, Rounding::Refuse);
    let rcpt = Type::Record("test.Receipt".into()).optional();
    let r1 = [("received_qty", d6.clone())];
    let g_in = [("inspected_qty", d6), ("receipt", rcpt)];
    let genv = rec_env(&[("test.Receipt", &r1)], &g_in);
    let g_e = c("input.inspected_qty <= input.receipt.received_qty");
    let g_c = c("input.receipt != null");
    norn_expr::check_expression_under(&g_e, &g_c, &genv, &bl).expect("g");
    let rty = Type::Record("test.Resource".into());
    let rfs = [("unit", tx.clone()), ("currency", tx.clone().optional())];
    let mut ifs = vec![("unit", tx.clone()), ("maybe_unit", tx.optional())];
    ifs.extend([("resource", rty.clone()), ("maybe_link", rty.optional())]);
    let ienv = rec_env(&[("test.Resource", &rfs)], &ifs);
    let c_inh = |s: &str, t: &Type| {
        let r = norn_expr::check_inherited_expression(&c(s), &ienv, t);
        r.map_err(|ds| ds.iter().map(|d| d.code).collect::<Vec<_>>())
    };
    let i_tbl = "input.unit ?? ''|text|TY\nnull == input.unit|bool|CONST\ninput.unit == null|bool|CONST\ninput.unit != null|bool|CONST\ninput.resource.unit == null|bool|CONST\ninput.resource.unit ?? ''|text|TY";
    for r in rows(i_tbl) {
        let p: Vec<_> = r.split('|').collect();
        let t = ty_of(p[1]);
        assert_eq!(chk(&ienv, p[0], &t), Err(vec![code_of(p[2])]));
        assert!(c_inh(p[0], &t).is_ok());
    }
    let ieq = "((input.maybe_unit == null) == (input.resource.unit == null)) and ((input.maybe_unit ?? '') == (input.resource.unit ?? ''))";
    assert_eq!(c_inh(ieq, &bl), Ok(IT::Bool));
    let u1s = "(input.resource.unit == null) or ((input.resource.unit ?? '') == '')";
    let u2s = "((input.unit == null) == (input.maybe_link.unit == null)) and ((input.unit ?? '') == (input.maybe_link.unit ?? ''))";
    let ug = [
        (u1s, "input.resource != null"),
        (u2s, "input.maybe_link != null"),
    ];
    for (us, gs) in ug {
        check_inherited_expression_under(&c(us), &c(gs), &ienv, &bl).expect(us);
    }
    let ibad = "bool|CONST|null==null;;null!=null\ntext|TY|null??'';;input.unit??42\ntext|NULL|input.unit??null\nbool|NULL|input.maybe_link.unit=='';;input.maybe_unit==''";
    chk_err_tbl(ibad, c_inh);
    let (ee, ec) = (in_env(&[]), Value::object([] as [(&str, Value); 0]));
    let rtbl = "refuse|-|-|-\ntoward_zero|1|-1|-1\nhalf_even|1|-1|-1\nhalf_away_from_zero|1.01|-1.01|-1.000000000000000001\nfloor|1|-1.01|-1.000000000000000001";
    let (d18, d19) = ("-1.000000000000000001", "-1.0000000000000000005");
    for r in rows(rtbl) {
        let p: Vec<_> = r.split('|').collect();
        let rcs = [
            ("1.005", 2, p[1]),
            ("-1.005", 2, p[2]),
            (d19, 18, p[3]),
            (d18, 18, d18),
        ];
        for (inp, sc, ws) in rcs {
            let e = c(&format!("round({inp}, {sc}, '{}')", p[0]));
            let w = (ws != "-").then(|| num(ws));
            check_expression(&e, &ee, &nm).expect("a");
            let b1 = EvaluationBudget::new(1000);
            let a1 = e.evaluate_admitted_metered(&ec, b1, &ee, &nm);
            let a2 = e.evaluate_typed_metered(&ec, b1, &ee, &nm);
            assert_eq!(a1.result.ok().map(Evaluation::into_value), w);
            assert_eq!(a2.result.ok().map(Evaluation::into_value), w);
        }
    }
    for s in ["round(1.005, 19, 'floor')", "round(1.005, 2, 'unknown')"] {
        assert!(Expression::compile(s).is_err() || check_expression(&c(s), &ee, &nm).is_err());
    }
    let ps = "[{op: 'patch', objectType: 'Invoice', key: 'invoice', patch: {paid: 1, remaining: 2}}, {op: 'patch', objectType: 'Settlement', key: 'settlement', patch: {allocated: 1}}]";
    assert!(chk(&ee, "[{a: 1}, {}]", &js).is_ok() && chk(&ee, ps, &js).is_ok());
    assert!(chk(&ee, &format!("map({ps}, #.patch.paid + 1)"), &js).is_err());
    let mut lm = ty_map("saleAmount:dec2 refundAmount:dec2");
    lm.insert("kind".into(), Type::enumeration(["sale", "refund"]));
    let lenv = ZenTypeEnv::input_only(lm, EnvOptions::default()).expect("e");
    let out = d2.clone().optional();
    let lctx = |k: &str| {
        let (a, r) = (num("12.34"), num("12.34"));
        input([("kind", k.into()), ("saleAmount", a), ("refundAmount", r)])
    };
    let lexp = |s: &str| {
        let m = s.replace("@M", "({sale: input.saleAmount})");
        m.replace("@R", "input.refundAmount")
    };
    let lok = "12.34|@M[input.kind];;@M[trim(input.kind)];;@M[input.kind]!=null?round(@M[input.kind],2,'floor'):null\n24.68|@M[lower(trim(input.kind))]!=null?@M[lower(trim(input.kind))]+@R:null;;@M[input.kind]==null?null:@M[input.kind]+@R";
    for r in rows(lok) {
        let (w, ss) = r.split_once('|').expect("r");
        for raw in cells(ss) {
            let e = c(&lexp(raw));
            let u = e.check_typed(&lenv, &out).expect(raw).cost().units();
            assert!(u <= lim.decide.fuel_units);
            for (k, v) in [("sale", num(w)), ("refund", Value::Null)] {
                let ev = e.evaluate_typed_metered(&lctx(k), EvaluationBudget::new(u), &lenv, &out);
                assert_eq!(ev.result.expect(raw).value(), &v);
            }
        }
    }
    let lbad = "round(@M[input.kind],2,'floor');;@M[input.kind]+@R;;@M[trim(input.kind)]!=null?@M[lower(input.kind)]+@R:null;;@M[input.kind]!=null?({sale:@R})[input.kind]+@R:null;;@M[input.kind]!=null?null:@M[input.kind]+@R;;@M[input.kind]!=null or @M[input.kind]>@R?@R:null";
    for raw in cells(lbad) {
        let f = chk(&lenv, &lexp(raw), &out).expect_err(raw);
        assert!(f.contains(&C::NULLABLE) && !f.contains(&C::COST_EXCEEDS_BUDGET));
    }
    let gd_tbl = "0|0|input.amount!=null and input.amount>0\n0|1|input.amount==null or input.amount>0\n0|0|input.amount==null?false:input.amount>0\n0|0|input.amount!=null?input.amount>0:false\n1|0|(input.amount!=null) and (input.amount>0)\n1|1|(input.amount==null) or (input.amount>0)\n1|0|(input.amount!=null)?(input.amount>0):false";
    let ung = "input.amount>0;;input.amount!=null or input.amount>0;;input.amount==null and input.amount>0;;input.amount!=null?false:input.amount>0;;(input.amount!=null and input.amount>0) or input.amount>1;;(input.amount!=null) or (input.amount>0);;(input.amount==null) and (input.amount>0);;(input.amount!=null)?false:(input.amount>0);;((input.amount!=null) and (input.amount>0)) or (input.amount>1)";
    for ty in [Type::Integer, d2] {
        let e = in_env(&[("amount", ty.clone().optional())]);
        for r in rows(gd_tbl) {
            let p: Vec<_> = r.split('|').collect();
            if ty != Type::Integer && p[0] != "1" {
                continue;
            }
            let f = chk(&e, p[2], &bl);
            assert!(ty != Type::Integer || f.is_ok());
            assert!(f.as_ref().err().is_none_or(|cs| !cs.contains(&C::NULLABLE)));
            let b1 = EvaluationBudget::new(1000);
            let gs = [
                (Value::Null, p[1] == "1"),
                (num("-2"), false),
                (num("2"), true),
            ];
            for (v, w) in gs {
                let ev = c(p[2]).evaluate(&input([("amount", v)]), b1).expect(p[2]);
                assert_eq!(ev.value(), &Value::Bool(w));
            }
        }
        for s in cells(ung) {
            assert!(chk(&e, s, &bl).expect_err(s).contains(&C::NULLABLE));
        }
    }
    let (mut recs, mut ins) = (BTreeMap::new(), BTreeMap::new());
    let cs = "obs|canon.SettlementObservation|EGP,USD,EUR\npayout|cash.Payout|EGP\ndynamic_payout|cash.MultiCurrencyPayout|EGP,USD\nother|cash.Other|EGP,USD";
    for r in rows(cs) {
        let p: Vec<_> = r.split('|').collect();
        let en = Type::enumeration(p[2].split(','));
        let fs = bmap(&[("currency", en), ("amount", mon.clone())]);
        recs.insert(p[1].into(), fs);
        ins.insert(p[0].into(), Type::Record(p[1].into()));
    }
    let obs_l = Type::Record("canon.SettlementObservation".into()).list();
    ins.insert("observations".into(), obs_l);
    let o = EnvOptions::default();
    let mut cenv = ZenTypeEnv::input_only_with_records(recs, ins.clone(), o).expect("e");
    for (k, t) in ins {
        cenv = cenv.bind_operand(&k, t).expect("b");
    }
    let cok = "obs.currency==payout.currency and obs.amount==payout.amount;;payout.currency==obs.currency and obs.amount==payout.amount;;obs.currency=='EGP' and obs.amount==payout.amount;;obs.currency==payout.currency?obs.amount==payout.amount:false;;obs.currency!=payout.currency or obs.amount==payout.amount;;obs.currency==dynamic_payout.currency and obs.amount==dynamic_payout.amount;;obs.currency=='EGP' and dynamic_payout.currency=='EGP' and obs.amount==dynamic_payout.amount";
    assert!(cells(cok).all(|s| c(s).check_typed(&cenv, &bl).is_ok()));
    let rl = roomy_limits();
    let cin = "some(observations, #.currency == payout.currency and #.amount == payout.amount);;some(observations, #.currency == dynamic_payout.currency and #.amount == dynamic_payout.amount)";
    for s in cells(cin) {
        let ds = c(s).check_typed_with(&cenv, &bl, &rl).expect_err(s);
        assert!(ds.iter().all(|d| d.code == "core.values.inexact"));
    }
    let cu_e = c("some(observations, #.amount == payout.amount)");
    let cu = cu_e.check_typed_with(&cenv, &bl, &rl).expect_err("u");
    assert!(cu.iter().any(|d| d.code == C::UNIT));
    let cbad = "obs.amount==payout.amount;;obs.amount==dynamic_payout.amount;;obs.currency=='USD' and obs.amount==payout.amount;;obs.currency=='EGP' and dynamic_payout.currency=='USD' and obs.amount==dynamic_payout.amount;;obs.currency==payout.currency or obs.amount==payout.amount;;obs.amount==payout.amount and obs.currency==payout.currency;;obs.currency==dynamic_payout.currency and obs.amount==other.amount;;obs.currency=='EGP' and obs.amount==dynamic_payout.amount;;obs.currency=='EGP' and obs.currency=='USD' and obs.amount==payout.amount;;obs.currency==payout.currency?false:obs.amount==payout.amount";
    for s in cells(cbad) {
        let ds = c(s).check_typed(&cenv, &bl).expect_err(s);
        assert!(ds.iter().any(|d| d.code == C::UNIT));
    }
}
