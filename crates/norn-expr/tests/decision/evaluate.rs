//! Decision-engine behavioral, fold, exact arithmetic, admission, and tzdb tests.
use super::decision_support::{binding, generated_rules, member, num, rule, run, value};
use norn_expr::{
    EnvOptions, EvaluationBudget as Eb, ExprError, Expression, Number, Type, Value, ZenTypeEnv,
    decision::{
        AdmissionError, AdmittedDecision as AD, DecisionError as DE, Evaluated,
        evaluate_explained_with_fact_check,
    },
    rescale_decimal,
};
#[cfg(not(target_arch = "wasm32"))]
use norn_ir::Rounding as R;
use norn_ir::{
    PropertyType, RuleContractV2, RuleRoot, RuntimeValue as RV,
    jdm::{self, JdmNode},
};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

type Built<T> = Result<T, Box<dyn std::error::Error>>;
type Subs = BTreeMap<String, RuleRoot>;
#[cfg(not(target_arch = "wasm32"))]
fn hegel(f: impl FnMut(TestCase)) {
    Hegel::new(f)
        .settings(Settings::new().test_cases(256))
        .run();
}
#[cfg(not(target_arch = "wasm32"))]
fn di<T: gs::Integer + std::fmt::Debug>(tc: &TestCase, lo: T, hi: T) -> T {
    tc.draw(gs::integers::<T>().min_value(lo).max_value(hi))
}
fn j(s: &str) -> Json {
    serde_json::from_str(s).unwrap()
}
fn s0(v: &Json) -> &str {
    v.as_str().unwrap()
}
fn rv(s: &str) -> RV {
    RV::from_json_text(s).unwrap()
}
fn vo<const N: usize>(xs: [(&str, Value); N]) -> Value {
    Value::object(xs)
}
fn sub1(k: &str, r: RuleRoot) -> Subs {
    BTreeMap::from([(k.into(), r)])
}
fn ru(d: &AD, sl: Value, u: u64) -> Result<Evaluated, DE> {
    run(
        d,
        sl,
        vo([("kind", "k".into())]),
        if u == 0 { Eb::default() } else { Eb::new(u) },
    )
}
fn c0<'a>(e: &'a Evaluated, k: &str) -> &'a RV {
    &e.output.commands[0][k]
}
fn cs(s: &str) -> Json {
    let p = j(s);
    let r: Vec<_> = p.as_object().unwrap().keys().cloned().collect();
    json!({"type": "object", "properties": p, "required": r, "additionalProperties": false})
}
fn jdm_g(mid: Vec<Json>) -> Json {
    let mut ns = vec![json!({"id": "in", "name": "in", "type": "inputNode"})];
    let (mut es, mut p) = (Vec::new(), "in".to_owned());
    for (i, nd) in mid.into_iter().enumerate() {
        let id = s0(&nd["id"]).to_owned();
        es.push(json!({"id": format!("e{i}"), "sourceId": p, "targetId": id}));
        p = id;
        ns.push(nd);
    }
    ns.push(json!({"id": "out", "name": "out", "type": "outputNode"}));
    es.push(json!({"id": "eo", "sourceId": p, "targetId": "out"}));
    json!({"nodes": ns, "edges": es})
}
fn mk_r(id: &str, ct: &str, ins: &Json, outs: &Json, mid: Vec<Json>) -> Json {
    json!({"ruleId": id, "ruleVersion": "2.0", "contract": ct, "scopeRequired": [], "inputSchema": ins, "outputSchema": outs, "graph": jdm_g(mid)})
}
fn cmd_r(id: &str, sl: &Json, cmds: &str) -> Json {
    let rec = cs(r#"{"id":{"type":"string"}}"#);
    let ins = json!({"type":"object","properties":{"slice":sl,"event":cs(r#"{"kind":{"type":"string"}}"#)},"required":["slice","event"],"additionalProperties":false});
    let os = json!({"type":"object","properties":{"facts":{"type":"array","items":rec},"commands":{"type":"array","items":{"type":"object","properties":{"actionId":{"type":"string"},"value":{"type":"number"}},"required":["actionId"],"additionalProperties":false}},"timers":{"type":"array","items":rec}},"required":["facts","commands","timers"],"additionalProperties":false});
    let ex = json!({"id":"x","name":"x","type":"expressionNode","content":{"expressions":[{"id":"f","key":"facts","value":"[]"},{"id":"c","key":"commands","value":cmds},{"id":"t","key":"timers","value":"[]"}]}});
    mk_r(id, "decide", &ins, &os, vec![ex])
}
fn ins_call(r: &mut Json, id: &str, c: &Json) {
    let mut mid = r["graph"]["nodes"].as_array().unwrap().clone();
    mid.pop();
    mid.remove(0);
    mid.insert(
        0,
        json!({"id": id, "name": id, "type": "decisionNode", "content": c}),
    );
    r["graph"] = jdm_g(mid);
}
fn admit(r: &RuleRoot, s: &Subs) -> Result<AD, AdmissionError> {
    AD::admit(r, s, binding())
}
fn eh<T: std::fmt::Debug, E: std::fmt::Debug>(r: Result<T, E>, pats: &str) {
    let e = format!("{:?}", r.unwrap_err());
    assert!(pats.split('|').all(|p| e.contains(p)), "{e}");
}
fn dn(r: &mut RuleRoot, i: usize) -> &mut jdm::JdmSubDecisionContent {
    let JdmNode::DecisionNode { content, .. } = &mut r.graph.as_mut().unwrap().nodes[i] else {
        panic!()
    };
    content
}
fn fold_stages(it: &Json, st: &Json, g: &str, ex: Option<&Json>, oe: &str) -> (RuleRoot, Subs) {
    let mut sl = json!({"type":"object","properties":{"items":{"type":"array","items":it},"initial":st},"required":["items","initial"],"additionalProperties":false});
    if let Some(e) = ex {
        sl["properties"]["expected"] = e.clone();
    }
    let mut r = cmd_r("example.fold", &sl, oe);
    r["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"state":st},"required":["actionId","state"],"additionalProperties":false});
    ins_call(
        &mut r,
        "fold",
        &json!({"key":"example.step","inputField":"slice.items","outputPath":"result","passThrough":true}),
    );
    let mut root = rule(&r);
    dn(&mut root, 1).ordered_fold = Some(serde_json::from_value(json!({"semanticsVersion":"1.0","identity":"id","order":[{"property":"id","kind":"string"}],"itemSchema":it,"accumulatorSchema":st,"initial":"slice.initial","maxItems":4096,"maxAccumulatorBytes":1_048_576,"arithmetic":{"scale":0,"rounding":"half_away_from_zero"}})).unwrap());
    let (stgs, mut mid) = (g.split("\n---\n").collect::<Vec<_>>(), Vec::new());
    for (i, s) in stgs.iter().enumerate() {
        let ex: Vec<_> = s
            .split(";;")
            .map(|kv| {
                let (k, v) = kv.trim().split_once('=').unwrap();
                json!({"id": k, "key": k, "value": v})
            })
            .collect();
        mid.push(json!({"id": format!("s{i}"), "name": format!("s{i}"), "type": "expressionNode", "content": {"expressions": ex, "passThrough": i + 1 < stgs.len()}}));
    }
    let ins = json!({"type":"object","properties":{"accumulator":st,"item":it,"index":{"type":"integer"}},"required":["accumulator","item","index"],"additionalProperties":false});
    (
        root,
        sub1(
            "example.step",
            rule(&mk_r("example.step", "sub_decision", &ins, st, mid)),
        ),
    )
}
fn fold_res(d: &AD, init: &Json, items: &Json) -> Built<RV> {
    Ok(c0(
        &ru(
            d,
            value(&json!({"items": items, "initial": init})),
            2_000_000,
        )?,
        "state",
    )
    .clone())
}
fn admit_gen(fix: &str, root: &str) -> AD {
    let mut rs = generated_rules(&format!(
        "crates/norn-expr/tests/fixtures/decision/{fix}.json"
    ));
    let rt = rs.remove(root).unwrap();
    rs.retain(|_, r| r.contract == Some(RuleContractV2::SubDecision));
    admit(&rt, &rs).unwrap()
}

#[test]
fn core_admission_refusal_replay_sub_decisions_and_defaults() -> Built<()> {
    let (em, no, b, ev) = (
        cs("{}"),
        Subs::new(),
        Eb::default(),
        vo([("kind", "k".into())]),
    );
    let ad = |r: &Json| admit(&rule(r), &no).unwrap();
    let n_sl = cs(r#"{"a":{"type":"number"},"b":{"type":"number"}}"#);
    let nc = "[{actionId:date('2024-02-29') < date('2024-03-01') ? 'sum' : 'wrong-date-order',value:slice.a+slice.b},{actionId:'product',value:slice.a*slice.b},{actionId:'quotient',value:slice.a/slice.b},{actionId:'money',value:slice.a/4+((slice.b/0) == null ? 0.01 : 0)}]";
    let (nd, standalone) = (
        ad(&cmd_r("demo.rule.numbers", &n_sl, nc)),
        Expression::compile(nc)?,
    );

    crate::check_oracle(-12_i64..=12, |a| -> Built<()> {
        for denominator in [1_i64, 2, 4, 8] {
            let slice = vo([("a", a.into()), ("b", denominator.into())]);
            let (result, o) = (
                standalone.evaluate(&vo([("slice", slice.clone())]), b)?,
                ru(&nd, slice, 0)?,
            );

            assert_eq!(result.value(), &Value::Array(member(&o, "commands")));
        }
        let literal = format!("{a}.25");
        let mut src = cmd_r("demo.checked_patch", &em, "[{actionId: 'notify'}]");
        src["outputSchema"]["properties"]["facts"]["items"] = json!({"type":"object","properties":{"op":{"type":"string","enum":["patch"]},"objectType":{"type":"string","enum":["demo.Order"]},"key":{"type":"string"},"patch":{"type":"object","properties":{"half":{"type":"number"}},"required":["half"],"additionalProperties":false}},"required":["op","objectType","key","patch"],"additionalProperties":false});
        src["graph"]["nodes"][1]["content"]["expressions"][0]["value"] = json!(
            "[{op:'patch',objectType:'demo.Order',key:'o1',patch:{half:1.25}}]"
                .replace("1.25", &literal)
        );
        let (d, mut n) = (ad(&src), 0);
        let (sl, e) = (d.validate_slice(vo([]))?, d.type_event(ev.clone())?);
        let res = evaluate_explained_with_fact_check(&d, &sl, &e, b, |r| {
            n += 1;
            assert!(
                r.get("op").and_then(RV::as_str) == Some("patch")
                    && r.get("patch").unwrap().get("half") == Some(&rv(&literal))
            );
            Err("effective property refused".into())
        });
        assert!(
            n == 1
                && res
                    == Err(DE::FactContract {
                        path: "output.facts[0]".into(),
                        reason: "effective property refused".into()
                    })
        );

        Ok(())
    })?;
    let overflow = vo([("a", num("79228162514264337593543950335")), ("b", num("2"))]);
    assert!(
        matches!(
            standalone.evaluate(&vo([("slice", overflow.clone())]), b),
            Err(ExprError::Evaluation { .. })
        ) && matches!(ru(&nd, overflow, 0), Err(DE::Engine { .. }))
    );
    let fs = |i: &Json, s: &Json, g: &str| {
        fold_stages(i, s, g, None, "[{actionId:'result',state:result}]")
    };
    let ci = cs(r#"{"id":{"type":"string"},"capacity":{"type":"integer"}}"#);
    let cp_s = r#"{"demand":{"type":"integer"},"residual":{"type":"integer"},"allocated":{"type":"array","items":{"type":"integer"}}}"#;
    let cr = fs(
        &ci,
        &cs(cp_s),
        "taken=item.capacity > 0 ? (accumulator.demand < item.capacity ? accumulator.demand : item.capacity) : null\n---\ndemand=accumulator.demand - taken;;residual=accumulator.residual + item.capacity - taken;;allocated=flatten([accumulator.allocated, [taken]])",
    );
    let cd = admit(&cr.0, &cr.1)?;
    let chk_cap = |d: i64, [a, b]: [i64; 2]| {
        let (f, s) = (d.min(a), (d - d.min(a)).min(b));
        let (es, ini) = (
            json!({"demand": d - f - s, "residual": a + b - f - s, "allocated": [f, s]}),
            json!({"demand": d, "residual": 0, "allocated": []}),
        );
        let mut its = json!([{"id": "a", "capacity": a}, {"id": "b", "capacity": b}]);
        for _ in 0..2 {
            assert!(fold_res(&cd, &ini, &its).unwrap() == rv(&es.to_string()));
            its.as_array_mut().unwrap().reverse();
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    hegel(|tc| chk_cap(di(&tc, 0, 30), [di(&tc, 1, 20), di(&tc, 1, 20)]));
    let c0j = json!({"demand": 4, "residual": 0, "allocated": []});

    crate::check_property(-10..=0, |capacity| {
        let items = json!([{"id":"a","capacity":2},{"id":"b","capacity":capacity}]);
        assert!(fold_res(&cd, &c0j, &items).is_err());
    });
    let (it, st, init) = (
        cs(r#"{"id":{"type":"string"},"n":{"type":"integer"}}"#),
        cs(r#"{"total":{"type":"integer"}}"#),
        json!({"total": 0}),
    );
    let mut rules = fs(&it, &st, "total=accumulator.total + item.n");

    crate::check_oracle(2..=10, |count| -> Built<()> {
        let mut items: Vec<_> = (0..count)
            .map(|i| json!({"id":i.to_string(),"n":i}))
            .collect();
        let mut limited = rules.clone();
        let cfg = dn(&mut limited.0, 1).ordered_fold.as_mut().unwrap();
        cfg.max_items = count - 1;
        let adm = admit(&rules.0, &rules.1)?;
        let sl = value(&json!({"initial":init,"items":items}));
        let used = ru(&adm, sl.clone(), 100_000)?.units_used;
        eh(ru(&adm, sl, used - 1), "BudgetExhausted");
        assert!(fold_res(&admit(&limited.0, &limited.1)?, &init, &json!(items)).is_err());
        items[1]["id"] = items[0]["id"].clone();
        assert!(fold_res(&adm, &init, &json!(items)).is_err());
        Ok(())
    })?;
    rules.1.get_mut("example.step").unwrap().output_schema =
        serde_json::from_value(cs(r#"{"other":{"type":"integer"}}"#))?;
    eh(admit(&rules.0, &rules.1), "InvalidSchema");
    let rate_r = |dn: &str, oc: &str| {
        let sl = json!({"type":"object","properties":{"currency":{"type":"string","enum":["USD"]},"rate":{"type":"number","nornType":{"kind":"decimal","scale":6,"rounding":"refuse","currencySource":{"links":[],"property":"currency"},"perUnit":{"system":"ucum","code":dn}}},"grams":{"type":"number","nornType":{"kind":"decimal","scale":3,"rounding":"refuse","unit":{"system":"ucum","code":"g"}}}},"required":["currency","rate","grams"],"additionalProperties":false});
        let mut r = cmd_r(
            "demo.rate_pricing",
            &sl,
            "[{actionId:'quote',currency:'USD',value:slice.rate * slice.grams}]",
        );
        r["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"currency":{"type":"string","enum":[oc]},"value":{"type":"number","nornType":{"kind":"decimal","scale":2,"rounding":"refuse","currencySource":{"links":[],"property":"currency"}}}},"required":["actionId","currency","value"],"additionalProperties":false});
        r
    };
    let rd = admit(&rule(&rate_r("g", "USD")), &no)?;
    assert!(
        !rd.assignment_fuel().is_empty()
            && rd
                .assignment_fuel()
                .iter()
                .all(|a| a.fuel.units > 0 && a.fuel.semantics.len() == 64 && !a.source.is_empty())
    );
    #[cfg(not(target_arch = "wasm32"))]
    let eval_r = |rt, gr| {
        ru(
            &rd,
            vo([("currency", "USD".into()), ("rate", rt), ("grams", gr)]),
            0,
        )
    };
    #[cfg(not(target_arch = "wasm32"))]
    let chk_q = |rt: i32, gr: i32| {
        assert!(
            c0(
                &eval_r(Value::from(i64::from(rt)), Value::from(i64::from(gr))).unwrap(),
                "value"
            ) == &rv(&(rt * gr).to_string())
        );
    };

    crate::check_property(["g", "mg", "kg"], |unit| {
        for code in ["EUR", "USD", "EGP"] {
            assert_eq!(
                admit(&rule(&rate_r(unit, code)), &no).is_ok(),
                unit == "g" && code == "USD"
            );
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    check_rounding_and_fold_hegel(b, chk_q);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn check_rounding_and_fold_hegel(b: Eb, chk_q: impl Fn(i32, i32)) {
    let s2 = |r: Option<R>| -> PropertyType {
        serde_json::from_str(&format!(
            r#"{{"kind":"decimal","scale":2{}}}"#,
            r.and_then(R::canonical_field)
                .map_or(String::new(), |s| format!(r#","rounding":"{s}""#))
        ))
        .unwrap()
    };
    let eval_ex = |src: &str, site: Option<&PropertyType>| {
        Expression::compile(src)
            .unwrap()
            .evaluate_exact_metered(&Value::Null, b, site)
            .result
            .map(norn_expr::Evaluation::into_value)
    };
    let dec_txt = |c: i128, s: u32| {
        if s == 0 {
            c.to_string()
        } else {
            let (f, a, w) = (
                10_u128.pow(s),
                c.unsigned_abs(),
                usize::try_from(s).unwrap(),
            );
            format!("{}{}.{:0w$}", if c < 0 { "-" } else { "" }, a / f, a % f)
        }
    };
    let r_ratio = |n: i128, d: i128, m: R| -> Option<i128> {
        let (q, r) = (n / d, (n % d).abs());
        let adj = match m {
            R::Refuse if r != 0 => return None,
            R::Refuse | R::TowardZero => false,
            R::HalfEven => 2 * r > d || (2 * r == d && q % 2 != 0),
            R::HalfAwayFromZero => 2 * r >= d,
            R::Floor => r != 0 && n < 0,
        };
        Some(q + if adj { n.signum() } else { 0 })
    };
    const M: &[R] = &[
        R::Refuse,
        R::TowardZero,
        R::HalfEven,
        R::HalfAwayFromZero,
        R::Floor,
    ];
    let xty = Type::Decimal {
        scale: 2,
        unit: None,
        rounding: R::Refuse,
        currency_source: None,
        per_unit: None,
    };
    let (ne, ce) = (
        ZenTypeEnv::input_only(BTreeMap::from([("x".into(), xty)]), EnvOptions::default()).unwrap(),
        ZenTypeEnv::input_only(BTreeMap::new(), EnvOptions::default()).unwrap(),
    );
    let ev_t = |s: &str, i: &Value, e: &ZenTypeEnv, t: &Type| {
        Expression::compile(s)
            .unwrap()
            .evaluate_typed_metered(i, b, e, t)
            .result
            .ok()
            .map(norn_expr::Evaluation::into_value)
    };
    hegel(|tc| {
        let (d, u) = (
            |lo: i32, hi: i32| i128::from(di(&tc, lo, hi)),
            |hi: u32| di(&tc, 0_u32, hi),
        );
        chk_q(di(&tc, -1_000_i32, 999), di(&tc, 0_i32, 999));
        let (mode, da, db) = (M[di(&tc, 0_usize, 4)], d(-10_000, 9_999), d(1, 99));
        assert!(
            eval_ex(&format!("{da} / {db}"), Some(&s2(Some(mode)))).ok()
                == r_ratio(da * 100, db, mode).map(|v| num(&dec_txt(v, 2)))
        );
        let (pa, pb) = (d(-1_000, 999), d(-1_000, 999));
        assert!(
            ev_t(
                &format!("input.x * {pb} > 0"),
                &vo([("input", vo([("x", num(&dec_txt(pa, 2)))]))]),
                &ne,
                &Type::Bool
            ) == Some(Value::Bool(pa * pb > 0))
        );
        let rnum: Number = dec_txt(d(-10_000, 9_999), u(28)).parse().unwrap();
        let wr = rescale_decimal(&s2(Some(mode)), &rnum).ok();
        assert!(
            ev_t(
                &format!(
                    "round({}, 2, '{}')",
                    rnum.as_str(),
                    mode.canonical_field().unwrap_or("refuse")
                ),
                &Value::Null,
                &ce,
                &Type::Number
            ) == wr.map(Value::Number)
        );
    });
    let adm = admit_gen("typed-ordered-fold", "example.fold.total.rule");
    hegel(|tc| {
        let amts =
            tc.draw(gs::vecs(gs::integers::<i64>().min_value(-1000).max_value(1000)).max_size(32));
        let ids: Vec<_> = (0..amts.len()).map(|n| format!("id{n:02}")).collect();
        let its: Vec<_> = ids
            .iter()
            .zip(&amts)
            .rev()
            .map(|(id, n)| json!({"id": id, "amount": n}))
            .collect();
        let res = ru(
            &adm,
            value(&json!({"items":its,"initial":{"total":0,"count":0,"ids":[],"segments":[]}})),
            2_000_000,
        )
        .unwrap();
        let ej = json!({"actionId":"total","state":{"total":amts.iter().sum::<i64>(),"count":amts.len(),"ids":ids,"segments":amts.iter().map(|n| [n]).collect::<Vec<_>>()}});
        assert!(RV::Object(res.output.commands[0].clone()) == rv(&ej.to_string()));
    });
}
