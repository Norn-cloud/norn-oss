#![allow(clippy::pedantic, missing_docs, reason = "")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, reason = "")]
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing, reason = "")]
#![deny(clippy::match_wildcard_for_single_variants, clippy::format_collect)]
#![deny(clippy::format_push_string, clippy::inefficient_to_string)]
#![deny(clippy::large_types_passed_by_value, clippy::needless_pass_by_value)]
#![deny(clippy::large_futures)]
//! `norn-decisions` behavioral, fold, exact arithmetic, admission, and tzdb tests.
use super::support::*;
use norn_decisions::{AdmittedDecision as AD, DecisionError as DE, *};
use norn_expr::{temporal::TzdbBundle as Tz, *};
use norn_ir::{Rounding as R, RuntimeValue as RV, *};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
type Built<T> = Result<T, Box<dyn std::error::Error>>;
type Subs = BTreeMap<String, RuleRoot>;
type Eb = EvaluationBudget;
#[cfg(not(target_arch = "wasm32"))]
fn heg(f: impl FnMut(TestCase)) {
    let s = Settings::new().test_cases(256);
    Hegel::new(f).settings(s).run();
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
fn rows(s: &str) -> Vec<Vec<&str>> {
    s.lines().map(|r| r.split('|').collect()).collect()
}
fn ru(d: &AD, sl: Value, u: u64) -> Result<Evaluated, DE> {
    let b = if u == 0 { Eb::default() } else { Eb::new(u) };
    run(d, sl, vo([("kind", "k".into())]), b)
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
    let n = json!({"id": id, "name": id, "type": "decisionNode", "content": c});
    mid.insert(0, n);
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
    let fc = json!({"key":"example.step","inputField":"slice.items","outputPath":"result","passThrough":true});
    ins_call(&mut r, "fold", &fc);
    let mut root = rule(&r);
    let of = json!({"semanticsVersion":"1.0","identity":"id","order":[{"property":"id","kind":"string"}],"itemSchema":it,"accumulatorSchema":st,"initial":"slice.initial","maxItems":4096,"maxAccumulatorBytes":1048576,"arithmetic":{"scale":0,"rounding":"half_away_from_zero"}});
    dn(&mut root, 1).ordered_fold = Some(serde_json::from_value(of).unwrap());
    let (stgs, mut mid) = (g.split("\n---\n").collect::<Vec<_>>(), Vec::new());
    for (i, s) in stgs.iter().enumerate() {
        let mut ex = Vec::new();
        for kv in s.split(";;") {
            let (k, v) = kv.trim().split_once('=').unwrap();
            ex.push(json!({"id": k, "key": k, "value": v}));
        }
        mid.push(json!({"id": format!("s{i}"), "name": format!("s{i}"), "type": "expressionNode", "content": {"expressions": ex, "passThrough": i + 1 < stgs.len()}}));
    }
    let ins = json!({"type":"object","properties":{"accumulator":st,"item":it,"index":{"type":"integer"}},"required":["accumulator","item","index"],"additionalProperties":false});
    let h = mk_r("example.step", "sub_decision", &ins, st, mid);
    (root, sub1("example.step", rule(&h)))
}
fn fold_res(d: &AD, init: &Json, items: &Json) -> Built<RV> {
    let sl = value(&json!({"items": items, "initial": init}));
    Ok(c0(&ru(d, sl, 2_000_000)?, "state").clone())
}
#[test]
#[allow(clippy::unwrap_in_result, reason = "")]
fn core_admission_refusal_replay_sub_decisions_and_defaults() -> Built<()> {
    let zp = repo_root().join("crates/norn-decisions/tests/zen_corpus");
    let af = |n: &str| admit_fixture(&read_json(&zp.join(n))).unwrap();
    let (em, no, b) = (cs("{}"), Subs::new(), Eb::default());
    let ev = vo([("kind", "k".into())]);
    let ad = |r: &Json| admit(&rule(r), &no).unwrap();
    let mut src = cmd_r("demo.checked_patch", &em, "[{actionId: 'notify'}]");
    src["outputSchema"]["properties"]["facts"]["items"] = json!({"type":"object","properties":{"op":{"type":"string","enum":["patch"]},"objectType":{"type":"string","enum":["demo.Order"]},"key":{"type":"string"},"patch":{"type":"object","properties":{"half":{"type":"number"}},"required":["half"],"additionalProperties":false}},"required":["op","objectType","key","patch"],"additionalProperties":false});
    src["graph"]["nodes"][1]["content"]["expressions"][0]["value"] =
        json!("[{op:'patch',objectType:'demo.Order',key:'o1',patch:{half:1.25}}]");
    let (d, mut n) = (ad(&src), 0);
    let (sl, e) = (d.validate_slice(vo([]))?, d.type_event(ev.clone())?);
    let res = evaluate_explained_with_fact_check(&d, &sl, &e, b, |r| {
        n += 1;
        let op = r.get("op").and_then(RV::as_str);
        assert!(op == Some("patch") && r.get("patch").unwrap().get("half") == Some(&rv("1.25")));
        Err("effective property refused".into())
    });
    let path = "output.facts[0]".into();
    let reason = "effective property refused".into();
    assert!(n == 1 && res == Err(DE::FactContract { path, reason }));
    let pin = read_json(&repo_root().join("crates/norn-skeleton-guard/zen-pin.json"));
    let (d1, d2) = (af("reorder_decision.json"), af("reorder_decision.json"));
    assert!(pin["fork"]["tag"].as_str() == Some(ENGINE_TAG) && d2.engine_tag() == ENGINE_TAG);
    assert!(d2.binding() == d1.binding());
    let rev = value(&json!({"quantity": 100, "unitCost": 50}));
    for k in 0..441 {
        let sj =
            json!({"sku":{"skuId":"sku-1","onHand":k/21,"reorderPoint":k%21,"status":"active"}});
        let s = value(&sj);
        let f = run(&d1, s.clone(), rev.clone(), b)?;
        let l = f.units_used - 1;
        for adm in [&d1, &d2] {
            assert!(run(adm, s.clone(), rev.clone(), Eb::new(f.units_used)).as_ref() == Ok(&f));
            let r = run(adm, s.clone(), rev.clone(), Eb::new(l));
            assert!(matches!(r, Err(DE::BudgetExhausted { limit: a, used: u }) if a == l && u > l));
        }
    }
    let mut keys: Vec<_> = (0..40).rev().map(|i| format!("k{i:02}")).collect();
    let mut km = Json::Object(Default::default());
    keys.iter().for_each(|k| km[k] = j(r#"{"type":"integer"}"#));
    let ksl = cs(&format!(r#"{{"big":{}}}"#, cs(&km.to_string())));
    let kc = "map(keys(slice.big), {actionId: #})";
    let kd = ad(&cmd_r("demo.rule.keys", &ksl, kc));
    let f2 = |(i, k): (usize, &String)| (k.clone(), Value::from(i64::try_from(i).unwrap()));
    let bo = Value::Object(keys.iter().enumerate().map(f2).collect());
    let (big, _) = (vo([("big", bo)]), keys.sort());
    let fk = |k: &String| vo([("actionId", k.as_str().into())]);
    let kw: Vec<_> = keys.iter().map(fk).collect();
    assert!((0..4).all(|_| member(&ru(&kd, big.clone(), 0).unwrap(), "commands") == kw));
    let mk_c = |id: &str, v: &str| vo([("actionId", id.into()), ("value", num(v))]);
    let n_sl = cs(r#"{"a":{"type":"number"},"b":{"type":"number"}}"#);
    let nc = "[{actionId:'sum',value:slice.a+slice.b},{actionId:'product',value:slice.a*slice.b},{actionId:'quotient',value:slice.a/slice.b},{actionId:'money',value:slice.a/4+0.01}]";
    let nd = ad(&cmd_r("demo.rule.numbers", &n_sl, nc));
    let nt = "0.1|0.2|0.3|0.02|0.5|0.035\n12.50|4|16.5|50|3.125|3.135\n7|2|9|14|3.5|1.76\n9007199254740991|1|9007199254740992|9007199254740991|9007199254740991|2251799813685247.76\n9007199254740992|1|9007199254740993|9007199254740992|9007199254740992|2251799813685248.01\n-1.5|0.5|-1|-0.75|-3|-0.365";
    for p in rows(nt) {
        let o = ru(&nd, vo([("a", num(p[0])), ("b", num(p[1]))]), 0)?;
        let (c1, c2) = (mk_c("sum", p[2]), mk_c("product", p[3]));
        let (c3, c4) = (mk_c("quotient", p[4]), mk_c("money", p[5]));
        assert!(member(&o, "commands") == vec![c1, c2, c3, c4] && c0(&o, "value") == &rv(p[2]));
    }
    let st = "strict_table_deny_row.json|DecisionTableInput|\"gate\"|\"c_over\"\nstrict_switch.json|SwitchCondition|\"route\"|\"big\"";
    let sl5 = vo([("amount", num("5")), ("limit", num("0"))]);
    for r in st.lines() {
        let (f, pat) = r.split_once('|').unwrap();
        eh(ru(&af(f), sl5.clone(), 0), &format!("Strict|{pat}"));
    }
    let (nums, defs) = (af("expression_node.json"), af("defaults.json"));
    let sl = nums.validate_slice(vo([("amount", num("1"))]))?;
    let e = nums.type_event(ev.clone())?;
    eh(evaluate(&defs, &sl, &e, b), "InputBinding");
    for s in [r#"{"amount":"1"}"#, r#"{"amount":1,"extra":null}"#, "{}"] {
        eh(nums.validate_slice(value(&j(s))), "InputSchema|\"slice\"");
    }
    let sl_a = cs(r#"{"a":{"type":"number"}}"#);
    let v1j = cmd_r("demo.rule.versioned", &sl_a, "[]");
    let mut v2j = v1j.clone();
    v2j["inputSchema"]["properties"]["slice"] = cs(r#"{"a":{"type":"integer"}}"#);
    let (v1, v2, same) = (ad(&v1j), ad(&v2j), ad(&v1j));
    let sl = v1.validate_slice(vo([("a", num("1.5"))]))?;
    let e = v1.type_event(ev)?;
    assert!(evaluate(&v1, &sl, &e, b).is_ok() && evaluate(&same, &sl, &e, b).is_ok());
    eh(evaluate(&v2, &sl, &e, b), "InputBinding");
    let sr = |id: &str, i: &Json, o: &Json, m: Vec<Json>| rule(&mk_r(id, "sub_decision", i, o, m));
    let hcall = |spec: &str, pt: bool| -> Built<Result<Evaluated, DE>> {
        let p: Vec<_> = spec.split('§').collect();
        let mut root = cmd_r("demo.rule.caller", &cs(p[0]), p[2]);
        let c =
            json!({"key":"demo.helper","inputField":p[1],"outputPath":"called","passThrough":true});
        ins_call(&mut root, "call", &c);
        let bn = json!({"id":"body","name":"body","type":"expressionNode","content":{"expressions":j(p[5]),"passThrough":pt}});
        let h = sr("demo.rule.helper", &cs(p[3]), &cs(p[4]), vec![bn]);
        let adm = admit(&rule(&root), &sub1("demo.helper", h))?;
        Ok(ru(&adm, value(&j(p[6])), 0))
    };
    let ns = r#"{"n":{"type":"number"}}"#;
    let ap = r#"{"approved":{"type":"boolean"}}"#;
    let ts = "slice|n > 0|0|1\n|true|0|0\n{n: 'two'}|true|0|0\nslice|'yes'|0|0\nslice|n > 0|1|0";
    for p in rows(ts) {
        let ex = format!(r#"[{{"id":"a","key":"approved","value":"{}"}}]"#, p[1]);
        let sp = format!(r#"{ns}§{}§[]§{ns}§{ap}§{ex}§{{"n":2}}"#, p[0]);
        let o = hcall(&sp, p[2] == "1")?;
        assert!(o.is_ok() == (p[3] == "1"));
        (p[3] == "0").then(|| eh(o, "Engine|\"call\""));
    }
    let s2 = r#"{"n":{"type":"number"},"extra":{"type":"string"}}"#;
    let lex = r#"[{"id":"s","key":"seen","value":"extra == null and n == 2 ? 'declared only' : 'leaked'"}]"#;
    let se = r#"{"seen":{"type":"string"}}"#;
    let h = format!("{s2}§slice§[{{actionId:called.seen}}]§{ns}§{se}§{lex}");
    for ex in ["a", "b"] {
        let sp = format!(r#"{h}§{{"n":2,"extra":"{ex}"}}"#);
        assert!(c0(&hcall(&sp, false)??, "actionId").as_str() == Some("declared only"));
    }
    let dt_sp = r#"{}§{day: date('2026-01-02')}§[{actionId: called.day + '|' + called.tag}]§{"day":{"type":"string"}}§{"day":{"type":"string"},"tag":{"type":"string"}}§[{"id":"d","key":"day","value":"date(day)"},{"id":"t","key":"tag","value":"day + '!'"}]§{}"#;
    assert!(c0(&hcall(dt_sp, false)??, "actionId").as_str() == Some("2026-01-02|2026-01-02!"));
    let fix = read_json(&zp.join("reorder_decision.json"));
    let pk = "retail.reorder_priority.rule";
    let (root, prio) = (rule(&fix), rule(&fix["subDecisions"][pk]));
    let (mut bf, mut lp) = (root.clone(), root.clone());
    let of_s = r#"{"semanticsVersion":"1.0","order":[],"identity":"id","itemSchema":{},"accumulatorSchema":{},"initial":"{}","maxItems":1,"maxAccumulatorBytes":100,"arithmetic":{"scale":0,"rounding":"refuse"}}"#;
    dn(&mut bf, 2).ordered_fold = serde_json::from_str(of_s)?;
    dn(&mut lp, 2).key = "demo.loop".into();
    let (psub, rec_s) = (sub1(pk, prio.clone()), cs(ns));
    let mut ext = psub.clone();
    let ur = sr("demo.rule.unused", &rec_s, &rec_s, vec![]);
    ext.insert("demo.unused".into(), ur);
    let ls = r#"{"id":"call","name":"call","type":"decisionNode","content":{"key":"demo.loop"}}"#;
    let lr = sr("demo.rule.loop", &rec_s, &rec_s, vec![j(ls)]);
    let mut opt = cmd_r("demo.rule.optional", &em, "[]");
    opt["outputSchema"]["required"] = j(r#"["facts","commands"]"#);
    let mut op =
        read_json(&repo_root().join(s0(&fix["subDecisions"][pk]["ruleFile"])))["payload"].clone();
    op["inputSchema"]["additionalProperties"] = json!(true);
    let chk = |r: &RuleRoot, s: &Subs, p: &str| eh(admit(r, s), p);
    let (sr1, slp) = (sub1(pk, root.clone()), sub1("demo.loop", lr));
    chk(&bf, &psub, "InvalidSchema");
    chk(&root, &no, "UnresolvedSubDecision");
    chk(&root, &ext, "UnusedSubDecision|\"demo.unused\"");
    chk(&prio, &no, "WrongContract|\"decide\"");
    chk(&root, &sr1, "WrongContract|\"sub_decision\"");
    chk(&lp, &slp, "SubDecisionBound");
    chk(&rule(&opt), &no, "InvalidSchema");
    chk(&root, &sub1(pk, rule(&op)), "InvalidSchema");
    let base = |s| cmd_r("demo.rule.string_budget", &em, s);
    let ok_t = "[{actionId: 'x', value: len(tokens(input.s, 'alnum', 8, 16))}]";
    assert!(admit(&rule(&base(ok_t)), &no).is_ok());
    let mut ch = base("[]");
    (ch["ruleId"], ch["contract"]) = (json!("demo.rule.bounded_child"), json!("sub_decision"));
    let hm = sub1("demo.rule.bounded_child", rule(&ch));
    let bad_n = "{\"id\":\"x\",\"name\":\"x\",\"type\":\"expressionNode\",\"content\":{\"inputField\":\"take(input.s, input.limit)\",\"expressions\":[{\"id\":\"f\",\"key\":\"facts\",\"value\":\"[]\"},{\"id\":\"c\",\"key\":\"commands\",\"value\":\"[]\"},{\"id\":\"t\",\"key\":\"timers\",\"value\":\"[]\"}]}}\n{\"id\":\"x\",\"name\":\"x\",\"type\":\"decisionTableNode\",\"content\":{\"hitPolicy\":\"first\",\"inputs\":[{\"id\":\"i\",\"name\":\"Input\",\"field\":\"tokens(input.s, 'alnum', input.limit, 16)\"}],\"outputs\":[{\"id\":\"o\",\"name\":\"Output\",\"field\":\"commands\"}],\"rules\":[{\"_id\":\"r\",\"i\":\"true\",\"o\":\"[]\"}]}}\n{\"id\":\"x\",\"name\":\"x\",\"type\":\"decisionTableNode\",\"content\":{\"hitPolicy\":\"first\",\"inputField\":\"take(input.s, input.limit)\",\"inputs\":[{\"id\":\"i\",\"name\":\"Input\"}],\"outputs\":[{\"id\":\"o\",\"name\":\"Output\",\"field\":\"commands\"}],\"rules\":[{\"_id\":\"r\",\"i\":\"true\",\"o\":\"[]\"}]}}\n{\"id\":\"x\",\"name\":\"x\",\"type\":\"decisionNode\",\"content\":{\"key\":\"demo.rule.bounded_child\",\"inputField\":\"take(input.s, input.limit)\"}}";
    for (i, ns) in bad_n.lines().enumerate() {
        let mut r = base("[]");
        r["graph"]["nodes"][1] = j(ns);
        let s = if i == 3 { &hm } else { &no };
        chk(&rule(&r), s, "InvalidExpression");
    }
    let bad_s = "[{actionId: 'x', value: len(tokens(input.s, 'alnum', input.limit, 16))}]\n[{actionId: 'x', value: len(tokens(input.s, 'alnum', 257, 16))}]\n[{actionId: 'x', value: take(input.s, 16385)}]";
    let b_s = |s| chk(&rule(&base(s)), &no, "InvalidExpression");
    bad_s.lines().for_each(b_s);
    let mut dr = cmd_r("demo.rule.big_default", &em, "[]");
    let exs = &mut dr["graph"]["nodes"][1]["content"]["expressions"];
    exs.as_array_mut().unwrap().remove(1);
    let df = |n: &str| format!(r#"{{"commands":[{{"actionId":"x","value":{n}}}]}}"#);
    for n in ["10000000000000001", "1.00000000000000001", "12.5"] {
        dr["defaults"] = j(&df(n));
        chk(&rule(&dr), &no, "InvalidDefault");
    }
    let bv = rv(r#"{"commands":[{"actionId":"x","value":2}]}"#);
    let (bad_d, awd) = (bv.as_object().unwrap(), AD::admit_with_defaults);
    for n in ["10000000000000001", "0.9999999999999999"] {
        let txt = df(n);
        dr["defaults"] = j(&txt);
        let r = rule(&dr);
        let d = awd(&r, &no, binding(), Some(rv(&txt).as_object().unwrap()))?;
        assert!(c0(&ru(&d, vo([]), 0)?, "value") == &rv(n));
        eh(awd(&r, &no, binding(), Some(bad_d)), "InvalidDefault");
    }
    dr["defaults"] = json!({"commands": [{"actionId": "x"}]});
    let d = admit(&rule(&dr), &no)?;
    assert!(member(&ru(&d, vo([]), 0)?, "commands") == vec![vo([("actionId", "x".into())])]);
    let folded = |r: &(RuleRoot, Subs), i: &Json, xs: &Json| fold_res(&admit(&r.0, &r.1)?, i, xs);
    let oe = "[{actionId:'result',state:result}]";
    let fs = |i: &Json, s: &Json, g: &str| fold_stages(i, s, g, None, oe);
    let id_s = cs(r#"{"id":{"type":"string"}}"#);
    let lb_s = cs(r#"{"label":{"type":"string"}}"#);
    let mut dr = fs(&id_s, &lb_s, "label='e\u{301}'");
    let di_ = ZenExpression("{label: 'e\u{301}'}".into());
    dn(&mut dr.0, 1).ordered_fold.as_mut().unwrap().initial = di_;
    for its in [j("[]"), j(r#"[{"id":"a"},{"id":"b"}]"#)] {
        assert!(folded(&dr, &j(r#"{"label":"unused"}"#), &its)? == rv(r#"{"label":"e\u0301"}"#));
    }
    let ci = cs(r#"{"id":{"type":"string"},"capacity":{"type":"integer"}}"#);
    let cp_s = r#"{"demand":{"type":"integer"},"residual":{"type":"integer"},"allocated":{"type":"array","items":{"type":"integer"}}}"#;
    let cst = "taken=item.capacity > 0 ? (accumulator.demand < item.capacity ? accumulator.demand : item.capacity) : null\n---\ndemand=accumulator.demand - taken;;residual=accumulator.residual + item.capacity - taken;;allocated=flatten([accumulator.allocated, [taken]])";
    let cr = fs(&ci, &cs(cp_s), cst);
    let cd = admit(&cr.0, &cr.1)?;
    let chk_cap = |d: i64, [a, b]: [i64; 2]| {
        let (f, s) = (d.min(a), (d - d.min(a)).min(b));
        let es = json!({"demand": d - f - s, "residual": a + b - f - s, "allocated": [f, s]});
        let ini = json!({"demand": d, "residual": 0, "allocated": []});
        let mut its = json!([{"id": "a", "capacity": a}, {"id": "b", "capacity": b}]);
        for _ in 0..2 {
            assert!(fold_res(&cd, &ini, &its).unwrap() == rv(&es.to_string()));
            its.as_array_mut().unwrap().reverse();
        }
    };
    chk_cap(7, [5, 5]);
    chk_cap(4, [2, 3]);
    #[cfg(not(target_arch = "wasm32"))]
    heg(|tc| chk_cap(di(&tc, 0, 30), [di(&tc, 1, 20), di(&tc, 1, 20)]));
    let c0j = json!({"demand": 4, "residual": 0, "allocated": []});
    let x0 = json!([{"id":"a","capacity":2},{"id":"b","capacity":0},{"id":"c","capacity":8}]);
    let x1 = json!([{"id":"a","capacity":2},{"id":"b","capacity":-1},{"id":"c","capacity":8}]);
    assert!(fold_res(&cd, &c0j, &x0).is_err() && fold_res(&cd, &c0j, &x1).is_err());
    let it = cs(r#"{"id":{"type":"string"},"n":{"type":"integer"}}"#);
    let (st, init) = (cs(r#"{"total":{"type":"integer"}}"#), json!({"total": 0}));
    let mut rules = fs(&it, &st, "total=accumulator.total + item.n");
    assert!(folded(&rules, &init, &j("[]"))? == rv(r#"{"total":0}"#));
    let bad_it = "[{\"id\":\"a\",\"n\":1},{\"id\":\"a\",\"n\":2}]\n[{\"id\":\"é\",\"n\":1},{\"id\":\"e\\u0301\",\"n\":2}]\n[{\"id\":null,\"n\":1}]\n[{\"n\":1}]";
    let bi = |s| folded(&rules, &init, &j(s)).is_err();
    assert!(bad_it.lines().all(bi));
    let two = j(r#"[{"id":"a","n":8},{"id":"b","n":8}]"#);
    for (mi, mb) in [(1, 100), (2, 11)] {
        let mut bad = rules.clone();
        let cfg = dn(&mut bad.0, 1).ordered_fold.as_mut().unwrap();
        (cfg.max_items, cfg.max_accumulator_bytes) = (mi, mb);
        assert!(folded(&bad, &init, &two).is_err());
    }
    let bad_ex = "index == 0 ? accumulator.total + item.n : null\nindex == 0 ? 1 : 1 / 0\nsum([item.n, accumulator.total])";
    let bx = |ex| folded(&fs(&it, &st, &format!("total={ex}")), &init, &two).is_err();
    assert!(bad_ex.lines().all(bx));
    let adm = admit(&rules.0, &rules.1)?;
    let sl = value(&j(&format!(r#"{{"initial":{init},"items":{two}}}"#)));
    let used = ru(&adm, sl.clone(), 100_000)?.units_used;
    eh(ru(&adm, sl, used - 1), "BudgetExhausted");
    let os = serde_json::from_value(cs(r#"{"other":{"type":"integer"}}"#))?;
    rules.1.get_mut("example.step").unwrap().output_schema = os;
    eh(admit(&rules.0, &rules.1), "InvalidSchema");
    let oi = cs(r#"{"id":{"type":"string"},"rank":{"type":"integer"},"n":{"type":"integer"}}"#);
    let mut ord = fs(&oi, &st, "total=accumulator.total*10 + item.n");
    let rk = serde_json::from_str(r#"{"property":"rank","kind":"integer"}"#)?;
    let ocfg = dn(&mut ord.0, 1).ordered_fold.as_mut().unwrap();
    ocfg.order.insert(0, rk);
    for (ra, rb, exp) in [(10, 2, 21), (2, 2, 12)] {
        let mut its = json!([{"id": "a", "rank": ra, "n": 1}, {"id": "b", "rank": rb, "n": 2}]);
        for _ in 0..2 {
            assert!(folded(&ord, &init, &its)? == rv(&format!(r#"{{"total":{exp}}}"#)));
            its.as_array_mut().unwrap().reverse();
        }
    }
    let two_c = |l: &str, r: &str| {
        let mut root = cmd_r("example.root", &cs("{}"), "[]");
        let n1 = json!({"id":"x","name":"x","type":"decisionNode","content":{"key":l}});
        let n2 = json!({"id":"y","name":"y","type":"decisionNode","content":{"key":r}});
        (root["graph"] = jdm_g(vec![n1, n2]), rule(&root)).1
    };
    let fl = json!({"type":"object","properties":{"id":{"type":"string"},"quantity":{"type":"integer"},"value":{"type":"integer"}},"required":["id","quantity","value"],"additionalProperties":false});
    let fls = json!({"type": "array", "items": fl});
    let fst = json!({"type":"object","properties":{"demand":{"type":"integer"},"value":{"type":"integer"},"layers":fls,"allocations":fls},"required":["demand","value","layers","allocations"],"additionalProperties":false});
    let fstg = "taken=accumulator.demand < item.quantity ? accumulator.demand : item.quantity\n---\ncost=taken == item.quantity ? item.value : taken * item.value / item.quantity\n---\ndemand=item.quantity > 0 and item.value >= 0 and accumulator.demand >= 0 ? accumulator.demand - taken : null;;value=accumulator.value + cost;;layers=flatten([accumulator.layers, taken == item.quantity ? [] : [{id:item.id,quantity:item.quantity-taken,value:item.value-cost}]]);;allocations=flatten([accumulator.allocations, taken == 0 ? [] : [{id:item.id,quantity:taken,value:cost}]])";
    let foe = "slice.initial.demand > 0 and result.demand == 0 and (slice.expected == null or result.allocations == slice.expected) ? [{actionId:'result',state:result}] : null";
    let ff = fold_stages(&fl, &fst, fstg, Some(&fls), foe);
    let sub_p = |id: &str, k: &str| {
        let mut p = ff.0.clone();
        (p.contract, p.rule_id) = (Some(RuleContractV2::SubDecision), id.into());
        dn(&mut p, 1).key = k.into();
        p
    };
    let mut nested = ff.clone();
    let step = nested.1.get_mut("example.step").unwrap();
    if let JdmNode::ExpressionNode { content, .. } = &mut step.graph.as_mut().unwrap().nodes[1] {
        content.execution_mode = Some(jdm::JdmExecutionMode::Loop);
    }
    eh(admit(&nested.0, &nested.1), "InvalidSchema");
    let mut subs = ff.1.clone();
    let sh = sub_p("example.shared", "example.step");
    let (pa, pb) = ("example.parentA", "example.parentB");
    subs.insert(pa.into(), sh.clone());
    subs.insert(pb.into(), sh);
    let tc1 = two_c(pa, pb);
    eh(admit(&tc1, &subs), "InvalidSchema|ambiguous fold");
    let (lk, rk_) = ("example.leftParent", "example.rightParent");
    let (ls, rs) = ("example.leftStep", "example.rightStep");
    let mut ms = sub1(lk, sub_p(lk, ls));
    ms.insert(rk_.into(), sub_p(rk_, rs));
    ms.insert(ls.into(), ff.1["example.step"].clone());
    ms.insert(rs.into(), nested.1.remove("example.step").unwrap());
    let tc2 = two_c(lk, rk_);
    let msg = "InvalidSchema|unsupported nested step graph";
    eh(admit(&tc2, &ms), msg);
    let fifo = admit(&ff.0, &ff.1)?;
    let fcases = j(include_str!("fixtures/fold-fifo-oracle.json"));
    assert!(fcases.as_array().unwrap().len() == 1008);
    let pi = |v: &Json| s0(v).parse::<i64>().unwrap();
    let gi = |v: &Json| v.as_i64().unwrap();
    let fi = |d: i64| json!({"demand": d, "value": 0, "layers": [], "allocations": []});
    let tj = |v: RV| serde_json::from_slice::<Json>(&v.canonical_json().unwrap()).unwrap();
    let mk_l = |id: &str, q: i64, v: i64| json!({"id": id, "quantity": q, "value": v});
    for c in fcases.as_array().unwrap() {
        let (mut ls, mut last) = (json!([]), None);
        for e in c["history"].as_array().unwrap() {
            let q = pi(&e["quantity"]);
            if e["kind"] == "receipt" {
                let it = mk_l(s0(&e["id"]), q, pi(&e["value"]));
                ls.as_array_mut().unwrap().push(it);
            } else {
                let r = tj(fold_res(&fifo, &fi(q), &ls).unwrap());
                assert!(r["demand"] == 0);
                (ls, last) = (r["layers"].clone(), Some(r));
            }
        }
        let al = last.unwrap()["allocations"].clone();
        let to_l = |l: &Json| mk_l(s0(&l["receipt"]), pi(&l["quantity"]), pi(&l["value"]));
        for (act, f) in [(ls, "layers"), (al, "allocations")] {
            let exp: Vec<_> = c[f].as_array().unwrap().iter().map(to_l).collect();
            assert!(act == Json::Array(exp));
        }
    }
    let fg = j(r#"[{"id":"a","quantity":2,"value":20},{"id":"b","quantity":3,"value":60}]"#);
    let fw = r#"{"demand":0,"value":60,"layers":[{"id":"b","quantity":1,"value":20}],"allocations":[{"id":"a","quantity":2,"value":20},{"id":"b","quantity":2,"value":40}]}"#;
    assert!(fold_res(&fifo, &fi(4), &fg).unwrap() == rv(fw));
    for (d, q, a) in [(2, 1, 10), (0, 1, 10), (-1, 1, 10), (1, 0, 10), (1, 1, -1)] {
        assert!(fold_res(&fifo, &fi(d), &Json::Array(vec![mk_l("a", q, a)])).is_err());
    }
    let ov = "340282366920938463463374607431768211455";
    let mis_s = r#"{"items":[{"id":"b","quantity":1,"value":10}],"initial":{"demand":1,"value":0,"layers":[],"allocations":[]},"expected":[{"id":"a","quantity":1,"value":10}]}"#;
    assert!(ov.parse::<Number>().is_err() && ru(&fifo, value(&j(mis_s)), 100_000).is_err());
    let iss = json!({"type":"object","properties":{"id":{"type":"string"},"quantity":{"type":"integer"},"value":{"type":"integer"},"rq":{"type":"integer"},"rv":{"type":"integer"}},"required":["id","quantity","value","rq","rv"],"additionalProperties":false});
    let ai_s = json!({"type":"object","properties":{"id":{"type":"string"},"eventId":{"type":"string"},"kind":{"type":"string","enum":["receipt","delivery","return","transfer"]},"reference":{"type":"string"},"expected":{"type":["integer","null"]},"quantity":{"type":"integer"},"value":{"type":"integer"}},"required":["id","eventId","kind","reference","expected","quantity","value"],"additionalProperties":false});
    let as_s = json!({"type":"object","properties":{"quantity":{"type":"integer"},"value":{"type":"integer"},"allocation":{"type":"integer"},"issues":{"type":"array","items":iss}},"required":["quantity","value","allocation","issues"],"additionalProperties":false});
    let astg = "prior=item.kind == 'return' ? filter(accumulator.issues, #.id == item.reference)[0] : {id:'',quantity:0,value:0,rq:0,rv:0}\n---\nshare=item.kind == 'receipt' ? item.value : item.kind == 'return' ? (item.quantity == prior.quantity-prior.rq ? prior.value-prior.rv : item.quantity*prior.value/prior.quantity) : (item.quantity == accumulator.quantity ? accumulator.value : item.quantity*accumulator.value/accumulator.quantity)\n---\ncost=item.kind == 'return' and share > prior.value-prior.rv ? prior.value-prior.rv : share;;valid=item.quantity > 0 and (item.kind == 'receipt' ? item.value >= 0 : item.kind == 'return' ? item.quantity <= prior.quantity-prior.rq : item.quantity <= accumulator.quantity and len(filter(accumulator.issues, #.id == item.eventId)) == 0)\n---\nquantity=valid and (item.expected == null or cost == item.expected) ? accumulator.quantity + (item.kind == 'delivery' or item.kind == 'transfer' ? -item.quantity : item.quantity) : null;;value=accumulator.value + (item.kind == 'delivery' or item.kind == 'transfer' ? -cost : cost);;allocation=cost;;issues=item.kind == 'delivery' or item.kind == 'transfer' ? flatten([accumulator.issues,[{id:item.eventId,quantity:item.kind == 'transfer' ? 0 : item.quantity,value:cost,rq:0,rv:0}]]) : item.kind == 'return' ? map(accumulator.issues, #.id == item.reference ? {id:#.id,quantity:#.quantity,value:#.value,rq:#.rq+item.quantity,rv:#.rv+cost} : #) : accumulator.issues";
    let ar = fs(&ai_s, &as_s, astg);
    let avg = admit(&ar.0, &ar.1)?;
    let mv = |i: usize, (id, k, q, a, rf, ex): (&str, &str, i64, i64, &str, Option<i64>)| json!({"id":format!("{i:03}"),"eventId":id,"expected":ex,"kind":k,"quantity":q,"value":a,"reference":rf});
    let aini = j(r#"{"quantity":0,"value":0,"allocation":0,"issues":[]}"#);
    let av = |xs: Vec<Json>| fold_res(&avg, &aini, &Json::Array(xs)).map(tj);
    let rm = |spec: &str| -> Built<Json> {
        let mut xs = Vec::new();
        for (i, tok) in spec.split(',').enumerate() {
            let p: Vec<_> = tok.trim().split(':').collect();
            let (q, a) = (p[2].parse().unwrap(), p[3].parse().unwrap());
            let ex = p.get(5).map(|x| x.parse::<i64>().unwrap());
            let t = (p[0], p[1], q, a, p.get(4).copied().unwrap_or(""), ex);
            xs.push(mv(i, t));
        }
        av(xs)
    };
    let acases = j(include_str!("fixtures/fold-average-oracle.json"));
    assert!(acases.as_array().unwrap().len() == 648);
    for hist in acases.as_array().unwrap() {
        let mut its = Vec::new();
        for (i, st) in hist.as_array().unwrap().iter().enumerate() {
            let e = &st["event"];
            let g0 = |k, d| e.get(k).and_then(Json::as_str).unwrap_or(d);
            let (q, v) = (pi(&e["quantity"]), g0("value", "0").parse().unwrap());
            let t = (s0(&e["id"]), s0(&e["kind"]), q, v, g0("delivery", ""), None);
            its.push(mv(i, t));
            let r = av(its.clone()).unwrap();
            let (bq, bv) = (pi(&st["balance"]["quantity"]), pi(&st["balance"]["value"]));
            assert!(r["quantity"] == bq && r["value"] == bv);
            assert!(r["allocation"] == pi(&st["allocation"]["value"]));
        }
    }
    for x in 0..294 {
        let (q, amt, m) = (x / 49 + 1, (x / 7) % 7, x % 7 + 1);
        if m <= q {
            let s_ = format!("r:receipt:{q}:{amt}, t:transfer:{m}:0");
            let s = rm(&s_)?;
            let d = rm(&format!("t:receipt:{m}:{}", gi(&s["allocation"])))?;
            let b1 = format!("{s_}, ret:return:{m}:0:t");
            let b2 = format!("{s_}, more:receipt:{q}:{amt}, t:delivery:1:0");
            let rest = rm(&format!("r:receipt:{q}:{amt}"))?;
            assert!(gi(&s["quantity"]) + gi(&d["quantity"]) == q && rest["quantity"] == q);
            assert!(gi(&s["value"]) + gi(&d["value"]) == amt && rest["value"] == amt);
            assert!(rm(&b1).is_err() && rm(&b2).is_err());
        }
    }
    let ok_rm = "r:receipt:5:3, d:delivery:3:0, ret:return:1:0:d|3|2|1\nr:receipt:5:3, d:delivery:3:0|2|1|2\nr:receipt:5:3|5|3|3\nr:receipt:5:3, r2:receipt:1:100, d:delivery:1:0::17|5|86|17\na:receipt:2:20, b:receipt:3:60, d:delivery:4:0|1|16|64";
    for p in rows(ok_rm) {
        let (r, p_) = (rm(p[0])?, |k: usize| p[k].parse::<i64>().unwrap());
        assert!(r["quantity"] == p_(1) && r["value"] == p_(2) && r["allocation"] == p_(3));
    }
    let bad_rm = "r:receipt:5:3, ret:return:1:0:d\nr:receipt:5:3, d:delivery:1:0::17\nr:receipt:5:3, d:delivery:1:0, d:transfer:1:0";
    assert!(bad_rm.lines().all(|s| rm(s).is_err()));
    for x in 0..245 {
        let (a, b, m) = (x / 35, (x / 5) % 7, x % 5 + 1);
        let arr = json!([mk_l("a", 2, a), mk_l("b", 3, b)]);
        let s = tj(fold_res(&fifo, &fi(m), &arr)?);
        let (car, ls) = (gi(&s["value"]), s["layers"].as_array().unwrap());
        let res: i64 = ls.iter().map(|l| gi(&l["value"])).sum();
        let got = rm(&format!("t:receipt:{m}:{car}, d:delivery:{m}:0"))?;
        assert!(car + res == a + b && got["allocation"] == car);
        assert!(rm(&format!("d:delivery:{m}:0")).is_err());
    }
    use zen_engine::scaled::{Rounding as ER, ScaledArithmetic};
    use zen_engine::{Isolate, Variable, meter::Meter};
    let sa = |scale, rounding| ScaledArithmetic { scale, rounding };
    let s2 = |r: Option<R>| -> PropertyType {
        let f = r.and_then(R::canonical_field);
        let rs = f.map_or(String::new(), |s| format!(r#","rounding":"{s}""#));
        serde_json::from_str(&format!(r#"{{"kind":"decimal","scale":2{rs}}}"#)).unwrap()
    };
    let eval_ex = |src: &str, site: Option<&PropertyType>| {
        let ex = Expression::compile(src).unwrap();
        let r = ex.evaluate_exact_metered(&Value::Null, b, site);
        r.result.map(|v| v.into_value())
    };
    let kv = [(Variable::key("x"), Variable::empty_array())];
    let mut iso = Isolate::with_environment(Variable::from_object(kv.into_iter().collect()));
    assert!(iso.run_standard("len(x)").unwrap() == Variable::Number(0.into()));
    iso.set_meter(Some(Meter::new(1000).with_arithmetic(sa(19, ER::Refuse))));
    assert!(iso.run_standard("len(x)").is_err());
    let (s_x, s_e) = (s2(None), s2(Some(R::HalfEven)));
    let ss = [s_x, s_e, s2(Some(R::HalfAwayFromZero))];
    let ex_tbl = "1.25 * 0.1 > 0|-|T\n1.25 == 1.20 + 0.05|-|T\n'a' + 'b' == 'ab' and 1.25 * 0.1 > 0|-|T\n(1.25 * 0.1) * 100|e|12.5\n1.005 / 1|a|1.01\n-1.005 / 1|a|-1.01\n1 / 2|x|0.5\n1 / 3|-|E\n1 / 0|-|E\nround(1.005, 2)|-|E\n1e-18 * 0.1|-|E\n79228162514264337593543950335 + 1|-|E\n1 / 3|x|E\n1.005|x|E\n(1 / 3) * 3|e|E";
    for p in rows(ex_tbl) {
        let res = eval_ex(p[0], "xea".find(p[1]).map(|i| &ss[i])).ok();
        let w = (p[2] != "E").then(|| if p[2] == "T" { true.into() } else { num(p[2]) });
        assert!(res == w);
    }
    let r_n = |s: &str| Expression::compile(s).unwrap();
    let (div, pr) = (r_n("1 / 3"), r_n("1.25 * 0.1 > 0"));
    let f = div.evaluate_exact_metered(&Value::Null, b, None);
    let bu = Eb::new(pr.evaluate(&Value::Null, b).unwrap().units_used());
    let pr_r = pr.evaluate_exact_metered(&Value::Null, bu, None);
    assert!(div.evaluate(&Value::Null, b).is_ok() && f.result.is_err() && f.units_used > 0);
    assert!(pr_r.result.is_ok());
    let mut fi = Isolate::with_environment(Variable::Null);
    let fm = Meter::new(1_000).with_arithmetic(sa(2, ER::HalfAwayFromZero));
    fi.set_meter(Some(fm));
    let f_ok = "round((1 / 2 > 0) ? 1 : 2, 2)|1\nround((1 / 3 > 0) ? 1 : 2, 2)|1\nround(len([1 / 2]), 2)|1\nround(len([1 / 3]), 2)|1\nround(1 / 3, 2)|0.33\nround(1.005, 2)|1.01\nround(-1.005, 2)|-1.01\nround((1 / 3 > 0) ? -1.005 : 1.005, 2)|-1.01\nround((round(1.25, 1) > 1) ? 1 : 2, 2)|1";
    let fn_ = |s: &str| Variable::Number(s.parse().unwrap());
    let fok = |p: Vec<&str>| fi.run_standard(p[0]).unwrap() == fn_(p[1]);
    assert!(rows(f_ok).into_iter().all(fok));
    let f_bad = "1.005;;-1.005;;round((1.005 > 0) ? 1 : 2, 2);;round(len([1.005]), 2);;round((1 / 2 > 0) ? 1 : 2, 2, 'half_even');;round((1 / 3 > 0) ? 1 : 2, 2, 'half_even');;round((round(1.25, 1) > 1) ? 1 : 2, 2, 'half_even');;round(len([1 / 2]), 2, 'half_even');;round(len([1 / 3]), 2, 'half_even')";
    assert!(f_bad.split(";;").all(|s| fi.run_standard(s).is_err()));
    let rate_r = |dn: &str, oc: &str| {
        let sl = json!({"type":"object","properties":{"currency":{"type":"string","enum":["USD"]},"rate":{"type":"number","nornType":{"kind":"decimal","scale":6,"rounding":"refuse","currencySource":{"links":[],"property":"currency"},"perUnit":{"system":"ucum","code":dn}}},"grams":{"type":"number","nornType":{"kind":"decimal","scale":3,"rounding":"refuse","unit":{"system":"ucum","code":"g"}}}},"required":["currency","rate","grams"],"additionalProperties":false});
        let rc = "[{actionId:'quote',currency:'USD',value:slice.rate * slice.grams}]";
        let mut r = cmd_r("demo.rate_pricing", &sl, rc);
        r["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"currency":{"type":"string","enum":[oc]},"value":{"type":"number","nornType":{"kind":"decimal","scale":2,"rounding":"refuse","currencySource":{"links":[],"property":"currency"}}}},"required":["actionId","currency","value"],"additionalProperties":false});
        r
    };
    let rd = admit(&rule(&rate_r("g", "USD")), &no).unwrap();
    assert!(!rd.assignment_fuel().is_empty());
    for a in rd.assignment_fuel() {
        assert!(a.fuel.units > 0 && a.fuel.semantics.len() == 64 && !a.source.is_empty());
    }
    let eval_r = |rt, gr| {
        let sl = vo([("currency", "USD".into()), ("rate", rt), ("grams", gr)]);
        ru(&rd, sl, 0)
    };
    let chk_q = |rt: i32, gr: i32| {
        let o = eval_r(Value::from(i64::from(rt)), Value::from(i64::from(gr))).unwrap();
        assert!(c0(&o, "value") == &rv(&(rt * gr).to_string()));
    };
    chk_q(15, 20);
    let bad_r = |u, c| admit(&rule(&rate_r(u, c)), &no).is_err();
    assert!(bad_r("mg", "USD") && bad_r("g", "EUR") && eval_r(num("1.005"), num("1")).is_err());
    let admit_gen = |fix: &str, root: &str| {
        let mut rs = generated_rules(&format!("crates/norn-decisions/tests/fixtures/{fix}.json"));
        let rt = rs.remove(root).unwrap();
        rs.retain(|_, r| r.contract == Some(RuleContractV2::SubDecision));
        admit(&rt, &rs).unwrap()
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dec_txt = |c: i128, s: u32| {
            if s == 0 {
                return c.to_string();
            }
            let (f, a) = (10_u128.pow(s), c.unsigned_abs());
            let w = usize::try_from(s).unwrap();
            format!("{}{}.{:0w$}", if c < 0 { "-" } else { "" }, a / f, a % f)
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
        const M: &[(R, ER)] = &[
            (R::Refuse, ER::Refuse),
            (R::TowardZero, ER::TowardZero),
            (R::HalfEven, ER::HalfEven),
            (R::HalfAwayFromZero, ER::HalfAwayFromZero),
            (R::Floor, ER::Floor),
        ];
        let chk_m = |lim, f1, f2, nm| {
            let m = Meter::new(lim);
            let mut loc = m.clone();
            if nm {
                loc = m.with_arithmetic(sa(2, ER::Refuse));
            }
            let r = loc.charge(f1);
            assert!(r.is_ok() == (f1 <= lim) && m.arithmetic().is_none());
            if let Err(e) = r {
                assert!(m.charge(f2) == Err(e) && m.charge(0) == Err(e) && loc.charge(1) == Err(e));
            } else {
                let (sum, r2) = (u128::from(f1) + u128::from(f2), m.charge(f2));
                assert!(m.used() >= f1 && r2.is_ok() == (sum <= u128::from(lim)));
                match r2 {
                    Err(e) => assert!(m.charge(0) == Err(e) && m.used() == f1),
                    Ok(()) => assert!(u128::from(m.used()) == sum),
                }
            }
        };
        chk_m(u64::MAX, u64::MAX, 1, false);
        let xty = Type::Decimal {
            scale: 2,
            unit: None,
            rounding: R::Refuse,
            currency_source: None,
            per_unit: None,
        };
        let o = EnvOptions::default();
        let ne = ZenTypeEnv::input_only(BTreeMap::from([("x".into(), xty)]), o).unwrap();
        let ce = ZenTypeEnv::input_only(BTreeMap::new(), o).unwrap();
        let ev_t = |s: &str, i: &Value, e: &ZenTypeEnv, t: &Type| {
            let ex = Expression::compile(s).unwrap();
            let r = ex.evaluate_typed_metered(i, b, e, t);
            r.result.ok().map(|v| v.into_value())
        };
        heg(|tc| {
            let d = |lo: i32, hi: i32| i128::from(di(&tc, lo, hi));
            let (u, du) = (|hi: u32| di(&tc, 0_u32, hi), |hi: u64| di(&tc, 0_u64, hi));
            let d6 = || di(&tc, -1_000_000_i64, 1_000_000);
            let pd = |c, s| dec_txt(c, s).parse().unwrap();
            chk_q(di(&tc, -1_000_i32, 999), di(&tc, 0_i32, 999));
            chk_m(du(9_999), du(19_999), 0, true);
            chk_m(du(u64::MAX), du(u64::MAX), du(u64::MAX), false);
            let (sc_, a, b_) = (u(18), d6(), d6());
            let p = sa(sc_, ER::Refuse);
            for (op, ex) in [("Add", a + b_), ("Subtract", a - b_)] {
                let v = p.binary(op, a.into(), b_.into()).unwrap();
                assert!(p.coefficient(v).unwrap() == i128::from(ex) * 10_i128.pow(sc_));
            }
            let (ai, bi, sa_, sb) = (d(i32::MIN, i32::MAX), d(i32::MIN, i32::MAX), u(9), u(9));
            let (l, r, sm) = (pd(ai, sa_), pd(bi, sb), sa_.max(sb));
            let (x, y) = (ai * 10_i128.pow(sm - sa_), bi * 10_i128.pow(sm - sb));
            assert!(ScaledArithmetic::exact_compare(l, r).unwrap() == x.cmp(&y));
            let (o1, o2) = (("Add", x + y, sm), ("Subtract", x - y, sm));
            for (op, ex, s) in [o1, o2, ("Multiply", ai * bi, sa_ + sb)] {
                let res = ScaledArithmetic::exact_binary(op, l, r).unwrap();
                assert!(res.mantissa() == ex && res.scale() == s);
            }
            let (n, ss_, ds, (mode, er)) = (i128::from(d6()), u(18), u(18), M[di(&tc, 0_usize, 4)]);
            let rp_ = sa(ds, er);
            let r1 = rp_.rescale(pd(n, ss_)).ok();
            let got = r1.map(|v| rp_.coefficient(v).unwrap());
            assert!(got == r_ratio(n * 10_i128.pow(ds), 10_i128.pow(ss_), mode));
            let (da, db) = (d(-10_000, 9_999), d(1, 99));
            let wd = r_ratio(da * 100, db, mode).map(|v| num(&dec_txt(v, 2)));
            assert!(eval_ex(&format!("{da} / {db}"), Some(&s2(Some(mode)))).ok() == wd);
            let (pa, pb) = (d(-1_000, 999), d(-1_000, 999));
            let inp = vo([("input", vo([("x", num(&dec_txt(pa, 2)))]))]);
            let gp = ev_t(&format!("input.x * {pb} > 0"), &inp, &ne, &Type::Bool);
            assert!(gp == Some(Value::Bool(pa * pb > 0)));
            let rnum: Number = dec_txt(d(-10_000, 9_999), u(28)).parse().unwrap();
            let sp = mode.canonical_field().unwrap_or("refuse");
            let wr = rescale_decimal(&s2(Some(mode)), &rnum).ok();
            let expr = format!("round({}, 2, '{sp}')", rnum.as_str());
            assert!(ev_t(&expr, &Value::Null, &ce, &Type::Number) == wr.map(Value::Number));
        });
        let adm = admit_gen("typed-ordered-fold", "example.fold.total.rule");
        heg(|tc| {
            let g = gs::vecs(gs::integers::<i64>().min_value(-1000).max_value(1000)).max_size(32);
            let amts = tc.draw(g);
            let ids: Vec<_> = (0..amts.len()).map(|n| format!("id{n:02}")).collect();
            let f = |(id, n): (&String, &i64)| json!({"id": id, "amount": n});
            let its: Vec<_> = ids.iter().zip(&amts).rev().map(f).collect();
            let sj = json!({"items":its,"initial":{"total":0,"count":0,"ids":[],"segments":[]}});
            let res = ru(&adm, value(&sj), 2_000_000).unwrap();
            let ej = json!({"actionId":"total","state":{"total":amts.iter().sum::<i64>(),"count":amts.len(),"ids":ids,"segments":amts.iter().map(|n| [n]).collect::<Vec<_>>()}});
            assert!(RV::Object(res.output.commands[0].clone()) == rv(&ej.to_string()));
        });
    }
    let jw = admit_gen("jewelry-folds", "jewelry.fold.plan.rule");
    let inp = json!({"opening":{"resource_code":"a","quantity":100,"unit":"g","currency":null,"valuation_method":"fifo","gross_quantity":100,"purity":1000,"valuation_currency":"USD","book_value":1000},"scrap":{"resource_code":"b","gross":25,"purity":800,"value":180,"unit":"g","currency":"USD"},"sell_quantity":20,"sale_price":300,"threshold":0.005,"products":[{"resource_code":"a-output","gross":99.2,"purity":1000,"kind":"output","unit":"g","currency":"USD"},{"resource_code":"b-loss","gross":0.8,"purity":1000,"kind":"loss","unit":"g","currency":"USD"},{"resource_code":"c-byproduct","gross":5,"purity":0,"kind":"byproduct","unit":"g","currency":"USD"}]});
    let eval_j = |x: &Json| ru(&jw, value(x), 2_000_000);
    let res = eval_j(&inp)?;
    assert!(res.output.facts.is_empty() && res.output.timers.is_empty());
    let plan = RV::Object(res.output.commands[0].clone());
    let ptrs = "/complete=true /needs_approval=true /sale_price=300 /sale/fine=20 /sale/value=200 /sale/residual=80 /sale/residual_value=800 /receipt/fine=20 /receipt/gross=25 /receipt/value=180 /funding/fine=100 /funding/gross=105 /funding/value=980 /funding/residual=0 /funding/residual_value=0 /melt/remaining_fine=0 /melt/remaining_gross=0 /melt/remaining_value=0 /melt/allocations/0/value=972.16 /melt/allocations/1/value=7.84 /melt/allocations/2/value=0 /melt/loss=0.8";
    for kv in ptrs.split_whitespace() {
        let (p, v) = kv.split_once('=').unwrap();
        assert!(plan.pointer(p) == Some(&rv(v)));
    }
    let (mut reord, mut bnd, mut miss) = (inp.clone(), inp.clone(), inp.clone());
    reord["products"].as_array_mut().unwrap().reverse();
    assert!(eval_j(&reord)?.output == res.output);
    (bnd["products"][0]["gross"], bnd["products"][1]["gross"]) = (json!(99.5), json!(0.5));
    let (bo, ab) = (eval_j(&bnd)?, |e: &Evaluated, k| c0(e, k).as_bool());
    assert!(ab(&bo, "needs_approval") == Some(false) && ab(&bo, "complete") == Some(true));
    let chg = |p: &str, v: Json| {
        let mut s = inp.clone();
        (*s.pointer_mut(p).unwrap() = v, s).1
    };
    miss["products"].as_array_mut().unwrap().remove(1);
    assert!(ab(&eval_j(&miss)?, "complete") == Some(false));
    assert!(ab(&eval_j(&chg("/opening/purity", json!(1100)))?, "complete") == Some(false));
    let ov_s = r#"{"opening":{"resource_code":"a","quantity":2,"unit":"g","currency":null,"valuation_method":"fifo","gross_quantity":2,"purity":1000,"valuation_currency":"USD","book_value":2},"scrap":{"resource_code":"b","gross":2,"purity":1000,"value":2,"unit":"g","currency":"USD"},"sell_quantity":1,"sale_price":300,"threshold":0.005,"products":[{"resource_code":"a-output","gross":2,"purity":1000,"kind":"output","unit":"g","currency":"USD"},{"resource_code":"b-loss","gross":1,"purity":1000,"kind":"loss","unit":"g","currency":"USD"}]}"#;
    assert!(eval_j(&chg("/opening/unit", json!("kg"))).is_err() && eval_j(&j(ov_s)).is_err());
    let sp_r = eval_j(&chg("/scrap/purity", json!(1100)));
    assert!(sp_r.map_or(true, |r| ab(&r, "complete") == Some(false)));
    let sl_s = r#"{"flag":{"type":"boolean"},"hours":{"type":"number","nornType":{"kind":"decimal","scale":2,"rounding":"refuse"}},"start_date":{"type":"string"},"end_date":{"type":"string"},"start_ts":{"type":"string"},"end_ts":{"type":"string"},"divisor":{"type":"integer"}}"#;
    let tc = "[{actionId:'allocate',valid:(slice.hours >= 0.00) and (date(slice.start_date) < date(slice.end_date)),value:slice.flag ? seconds_between(timestamp(slice.start_ts), timestamp(slice.end_ts)) / slice.divisor : slice.hours}]";
    let mut tr = cmd_r("demo.temporal_decimal_assignment", &cs(sl_s), tc);
    tr["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"valid":{"type":"boolean"},"value":{"type":"number","nornType":{"kind":"decimal","scale":2,"rounding":"half_even"}}},"required":["actionId","valid","value"],"additionalProperties":false});
    let td = admit(&rule(&tr), &no)?;
    let t_rows = "true|2026-01-01|2026-01-05|3|1|0.33\nfalse|2026-01-05|2026-01-01|3|0|8.5\ntrue|2026-01-01|2026-01-05|0|-|-";
    let to_p = |e: Evaluated| (c0(&e, "valid").as_bool(), c0(&e, "value").clone());
    for p in rows(t_rows) {
        let sj = json!({"flag":p[0]=="true","hours":8.5,"start_date":p[1],"end_date":p[2],"start_ts":"2026-03-09T14:00:00Z","end_ts":"2026-03-09T14:00:01Z","divisor":p[3].parse::<i64>().unwrap()});
        let exp = (p[5] != "-").then(|| (Some(p[4] == "1"), rv(p[5])));
        assert!(ru(&td, value(&sj), 0).ok().map(to_p) == exp);
    }
    let rf = r#"{"ruleFile":"registry/packs/time/artifacts/time.window.materialize.rule.json"}"#;
    let wsl_s = r#"{"start_local_at":{"type":"string"},"end_local_at":{"type":"string"},"iana_timezone":{"type":"string"},"dst_policy":{"type":"string","enum":["reject","earlier","later"]}}"#;
    let wc = "[{actionId: 'time.window.materialize_interval', starts_at: window.starts_at, ends_at: window.ends_at, duration_seconds: window.duration_seconds, proper_interval: window.proper_interval}]";
    let cc = json!({"key":"time.window.materialize.rule","inputField":"slice","outputPath":"window","passThrough":true});
    let mut wr = cmd_r("time.window.materialize_harness", &cs(wsl_s), wc);
    wr["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"starts_at":{"type":"string"},"ends_at":{"type":"string"},"duration_seconds":{"type":"number"},"proper_interval":{"type":"boolean"}},"required":["actionId","starts_at","ends_at","duration_seconds","proper_interval"],"additionalProperties":false});
    ins_call(&mut wr, "call", &cc);
    let wroot = rule(&wr);
    let wsubs = sub1("time.window.materialize.rule", rule(&j(rf)));
    let wd = admit(&wroot, &wsubs)?;
    let wj = |s, e, p| json!({"start_local_at":s,"end_local_at":e,"iana_timezone":"America/New_York","dst_policy":p});
    let eval_w = |s, e, p| ru(&wd, value(&wj(s, e, p)), 0);
    let w_ok = "2026-06-15T09:00:00|2026-06-15T17:00:00|reject|2026-06-15T13:00:00Z|2026-06-15T21:00:00Z|28800|1\n2026-06-15T17:00:00|2026-06-15T09:00:00|reject|2026-06-15T21:00:00Z|2026-06-15T13:00:00Z|-28800|0\n2026-11-01T01:30:00|2026-11-01T09:30:00|earlier|2026-11-01T05:30:00Z|2026-11-01T14:30:00Z|32400|1\n2026-11-01T01:30:00|2026-11-01T09:30:00|later|2026-11-01T06:30:00Z|2026-11-01T14:30:00Z|28800|1";
    for p in rows(w_ok) {
        let wo = eval_w(p[0], p[1], p[2])?;
        let (a, b_) = (c0(&wo, "starts_at").as_str(), c0(&wo, "ends_at").as_str());
        assert!(a == Some(p[3]) && b_ == Some(p[4]) && c0(&wo, "duration_seconds") == &rv(p[5]));
        assert!(c0(&wo, "proper_interval").as_bool() == Some(p[6] == "1"));
    }
    let w_bad = "2026-03-08T02:30:00|2026-03-08T10:30:00|reject|gap\n2026-03-08T02:30:00|2026-03-08T10:30:00|earlier|gap\n2026-03-08T02:30:00|2026-03-08T10:30:00|later|gap\n2026-11-01T01:30:00|2026-11-01T09:30:00|reject|ambiguous";
    for p in rows(w_bad) {
        let o = eval_w(p[0], p[1], p[2]);
        let ok = matches!(o, Err(DE::Strict { site: StrictSite::DecisionTableOutput, message, .. }) if message.to_lowercase().contains(p[3]));
        assert!(ok);
    }
    let (older, newer) = (Tz::v2025b(), Tz::v2026c());
    let ej = json!({"start_local_at":"2026-12-31T23:30:00","end_local_at":"2027-01-01T00:30:00","iana_timezone":"America/Edmonton","dst_policy":"reject"});
    let ed_in = value(&ej);
    let (ea, eb) = ("2027-01-01T06:30:00Z", "2027-01-01T05:30:00Z");
    for (bundle, wrong, exp) in [(older, newer, ea), (newer, older, eb)] {
        let d = AD::admit_in(&wroot, &wsubs, binding(), bundle)?;
        let sl = d.validate_slice(ed_in.clone())?;
        let e = d.type_event(vo([("kind", "k".into())]))?;
        let o = evaluate_in(&d, &sl, &e, b, bundle)?;
        assert!(d.tzdb_sha256() == bundle.sha256() && c0(&o, "starts_at").as_str() == Some(exp));
        eh(evaluate_in(&d, &sl, &e, b, wrong), "TzdbMismatch");
        (bundle.sha256() == newer.sha256()).then(|| eh(evaluate(&d, &sl, &e, b), "TzdbMismatch"));
    }
    Ok(())
}
