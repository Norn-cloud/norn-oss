//! Decision-engine behavioral, fold, exact arithmetic, admission, and tzdb tests.
use std::collections::BTreeMap;
use serde_json::{Value as Json, json};
use super::decision_support::{admit_fixture, binding, generated_rules, member, num, read_json, repo_root, rule, run, value};
use norn_expr::{EvaluationBudget as Eb, ExprError, Expression, Number, Type, Value, ZenTypeEnv, EnvOptions, decision::{AdmissionError, AdmittedDecision as AD, DecisionError as DE, ENGINE_TAG, Evaluated, StrictSite, evaluate, evaluate_explained_with_fact_check, evaluate_in}, rescale_decimal, temporal::TzdbBundle as Tz};
#[cfg(not(target_arch = "wasm32"))]
use norn_ir::Rounding as R;
use norn_ir::{PropertyType, RuleContractV2, RuleRoot, RuntimeValue as RV, ZenExpression, jdm::{self, JdmNode}};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};

type Built<T> = Result<T, Box<dyn std::error::Error>>;
type Subs = BTreeMap<String, RuleRoot>;
#[cfg(not(target_arch = "wasm32"))]
fn heg(f: impl FnMut(TestCase)) { Hegel::new(f).settings(Settings::new().test_cases(256)).run(); }
#[cfg(not(target_arch = "wasm32"))]
fn di<T: gs::Integer + std::fmt::Debug>(tc: &TestCase, lo: T, hi: T) -> T { tc.draw(gs::integers::<T>().min_value(lo).max_value(hi)) }
fn j(s: &str) -> Json { serde_json::from_str(s).unwrap() }
fn s0(v: &Json) -> &str { v.as_str().unwrap() }
fn rv(s: &str) -> RV { RV::from_json_text(s).unwrap() }
fn vo<const N: usize>(xs: [(&str, Value); N]) -> Value { Value::object(xs) }
fn sub1(k: &str, r: RuleRoot) -> Subs { BTreeMap::from([(k.into(), r)]) }
fn rows(s: &str) -> Vec<Vec<&str>> { s.lines().map(|r| r.split('|').collect()).collect() }
fn ru(d: &AD, sl: Value, u: u64) -> Result<Evaluated, DE> { run(d, sl, vo([("kind", "k".into())]), if u == 0 { Eb::default() } else { Eb::new(u) }) }
fn c0<'a>(e: &'a Evaluated, k: &str) -> &'a RV { &e.output.commands[0][k] }
fn cs(s: &str) -> Json { let p = j(s); let r: Vec<_> = p.as_object().unwrap().keys().cloned().collect(); json!({"type": "object", "properties": p, "required": r, "additionalProperties": false}) }
fn jdm_g(mid: Vec<Json>) -> Json {
    let mut ns = vec![json!({"id": "in", "name": "in", "type": "inputNode"})];
    let (mut es, mut p) = (Vec::new(), "in".to_owned());
    for (i, nd) in mid.into_iter().enumerate() { let id = s0(&nd["id"]).to_owned(); es.push(json!({"id": format!("e{i}"), "sourceId": p, "targetId": id})); p = id; ns.push(nd); }
    ns.push(json!({"id": "out", "name": "out", "type": "outputNode"}));
    es.push(json!({"id": "eo", "sourceId": p, "targetId": "out"}));
    json!({"nodes": ns, "edges": es})
}
fn mk_r(id: &str, ct: &str, ins: &Json, outs: &Json, mid: Vec<Json>) -> Json { json!({"ruleId": id, "ruleVersion": "2.0", "contract": ct, "scopeRequired": [], "inputSchema": ins, "outputSchema": outs, "graph": jdm_g(mid)}) }
fn cmd_r(id: &str, sl: &Json, cmds: &str) -> Json {
    let rec = cs(r#"{"id":{"type":"string"}}"#);
    let ins = json!({"type":"object","properties":{"slice":sl,"event":cs(r#"{"kind":{"type":"string"}}"#)},"required":["slice","event"],"additionalProperties":false});
    let os = json!({"type":"object","properties":{"facts":{"type":"array","items":rec},"commands":{"type":"array","items":{"type":"object","properties":{"actionId":{"type":"string"},"value":{"type":"number"}},"required":["actionId"],"additionalProperties":false}},"timers":{"type":"array","items":rec}},"required":["facts","commands","timers"],"additionalProperties":false});
    let ex = json!({"id":"x","name":"x","type":"expressionNode","content":{"expressions":[{"id":"f","key":"facts","value":"[]"},{"id":"c","key":"commands","value":cmds},{"id":"t","key":"timers","value":"[]"}]}});
    mk_r(id, "decide", &ins, &os, vec![ex])
}
fn ins_call(r: &mut Json, id: &str, c: &Json) {
    let mut mid = r["graph"]["nodes"].as_array().unwrap().clone();
    mid.pop(); mid.remove(0);
    mid.insert(0, json!({"id": id, "name": id, "type": "decisionNode", "content": c}));
    r["graph"] = jdm_g(mid);
}
fn admit(r: &RuleRoot, s: &Subs) -> Result<AD, AdmissionError> { AD::admit(r, s, binding()) }
fn eh<T: std::fmt::Debug, E: std::fmt::Debug>(r: Result<T, E>, pats: &str) { let e = format!("{:?}", r.unwrap_err()); assert!(pats.split('|').all(|p| e.contains(p)), "{e}"); }
fn dn(r: &mut RuleRoot, i: usize) -> &mut jdm::JdmSubDecisionContent { let JdmNode::DecisionNode { content, .. } = &mut r.graph.as_mut().unwrap().nodes[i] else { panic!() }; content }
fn fold_stages(it: &Json, st: &Json, g: &str, ex: Option<&Json>, oe: &str) -> (RuleRoot, Subs) {
    let mut sl = json!({"type":"object","properties":{"items":{"type":"array","items":it},"initial":st},"required":["items","initial"],"additionalProperties":false});
    if let Some(e) = ex { sl["properties"]["expected"] = e.clone(); }
    let mut r = cmd_r("example.fold", &sl, oe);
    r["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"state":st},"required":["actionId","state"],"additionalProperties":false});
    ins_call(&mut r, "fold", &json!({"key":"example.step","inputField":"slice.items","outputPath":"result","passThrough":true}));
    let mut root = rule(&r);
    dn(&mut root, 1).ordered_fold = Some(serde_json::from_value(json!({"semanticsVersion":"1.0","identity":"id","order":[{"property":"id","kind":"string"}],"itemSchema":it,"accumulatorSchema":st,"initial":"slice.initial","maxItems":4096,"maxAccumulatorBytes":1_048_576,"arithmetic":{"scale":0,"rounding":"half_away_from_zero"}})).unwrap());
    let (stgs, mut mid) = (g.split("\n---\n").collect::<Vec<_>>(), Vec::new());
    for (i, s) in stgs.iter().enumerate() {
        let ex: Vec<_> = s.split(";;").map(|kv| { let (k, v) = kv.trim().split_once('=').unwrap(); json!({"id": k, "key": k, "value": v}) }).collect();
        mid.push(json!({"id": format!("s{i}"), "name": format!("s{i}"), "type": "expressionNode", "content": {"expressions": ex, "passThrough": i + 1 < stgs.len()}}));
    }
    let ins = json!({"type":"object","properties":{"accumulator":st,"item":it,"index":{"type":"integer"}},"required":["accumulator","item","index"],"additionalProperties":false});
    (root, sub1("example.step", rule(&mk_r("example.step", "sub_decision", &ins, st, mid))))
}
fn fold_res(d: &AD, init: &Json, items: &Json) -> Built<RV> { Ok(c0(&ru(d, value(&json!({"items": items, "initial": init})), 2_000_000)?, "state").clone()) }
fn admit_gen(fix: &str, root: &str) -> AD {
    let mut rs = generated_rules(&format!("crates/norn-expr/tests/fixtures/decision/{fix}.json"));
    let rt = rs.remove(root).unwrap();
    rs.retain(|_, r| r.contract == Some(RuleContractV2::SubDecision));
    admit(&rt, &rs).unwrap()
}

fn check_core_and_sub_decisions() -> Built<()> {
    let zp = repo_root().join("crates/norn-expr/tests/fixtures/decision/corpus");
    let af = |n: &str| admit_fixture(&read_json(&zp.join(n))).unwrap();
    let (em, no, b, ev) = (cs("{}"), Subs::new(), Eb::default(), vo([("kind", "k".into())]));
    let ad = |r: &Json| admit(&rule(r), &no).unwrap();
    let mut src = cmd_r("demo.checked_patch", &em, "[{actionId: 'notify'}]");
    src["outputSchema"]["properties"]["facts"]["items"] = json!({"type":"object","properties":{"op":{"type":"string","enum":["patch"]},"objectType":{"type":"string","enum":["demo.Order"]},"key":{"type":"string"},"patch":{"type":"object","properties":{"half":{"type":"number"}},"required":["half"],"additionalProperties":false}},"required":["op","objectType","key","patch"],"additionalProperties":false});
    src["graph"]["nodes"][1]["content"]["expressions"][0]["value"] = json!("[{op:'patch',objectType:'demo.Order',key:'o1',patch:{half:1.25}}]");
    let (d, mut n) = (ad(&src), 0);
    let (sl, e) = (d.validate_slice(vo([]))?, d.type_event(ev.clone())?);
    let res = evaluate_explained_with_fact_check(&d, &sl, &e, b, |r| { n += 1; assert!(r.get("op").and_then(RV::as_str) == Some("patch") && r.get("patch").unwrap().get("half") == Some(&rv("1.25"))); Err("effective property refused".into()) });
    assert!(n == 1 && res == Err(DE::FactContract { path: "output.facts[0]".into(), reason: "effective property refused".into() }));
    let pin = read_json(&repo_root().join("crates/norn-skeleton-guard/zen-pin.json"));
    let (d1, d2) = (af("reorder_decision.json"), af("reorder_decision.json"));
    assert!(pin["fork"]["tag"].as_str() == Some(ENGINE_TAG) && d2.engine_tag() == ENGINE_TAG && d2.binding() == d1.binding());
    let keys: Vec<_> = (0..40).map(|i| format!("k{i:02}")).collect();
    let schema = Json::Object(keys.iter().map(|key| (key.clone(), json!({"type":"integer"}))).collect());
    let kd = ad(&cmd_r("demo.rule.keys", &cs(&json!({"big":cs(&schema.to_string())}).to_string()), "map(keys(slice.big), {actionId: #})"));
    let big = vo([("big", Value::Object(keys.iter().rev().map(|key| (key.clone(), 0.into())).collect()))]);
    let expected: Vec<_> = keys.iter().map(|key| vo([("actionId", key.as_str().into())])).collect();
    assert!((0..4).all(|_| member(&ru(&kd, big.clone(), 0).unwrap(), "commands") == expected));
    let n_sl = cs(r#"{"a":{"type":"number"},"b":{"type":"number"}}"#);
    let nc = "[{actionId:date('2024-02-29') < date('2024-03-01') ? 'sum' : 'wrong-date-order',value:slice.a+slice.b},{actionId:'product',value:slice.a*slice.b},{actionId:'quotient',value:slice.a/slice.b},{actionId:'money',value:slice.a/4+((slice.b/0) == null ? 0.01 : 0)}]";
    let (nd, standalone) = (ad(&cmd_r("demo.rule.numbers", &n_sl, nc)), Expression::compile(nc)?);
    for p in rows("0.1|0.2|0.3|0.02|0.5|0.035\n12.50|4|16.5|50|3.125|3.135\n7|2|9|14|3.5|1.76\n9007199254740991|1|9007199254740992|9007199254740991|9007199254740991|2251799813685247.76\n9007199254740992|1|9007199254740993|9007199254740992|9007199254740992|2251799813685248.01\n-1.5|0.5|-1|-0.75|-3|-0.365") {
        let slice = vo([("a", num(p[0])), ("b", num(p[1]))]);
        let (result, o) = (standalone.evaluate(&vo([("slice", slice.clone())]), b)?, ru(&nd, slice, 0)?);
        let want: Vec<_> = ["sum", "product", "quotient", "money"].into_iter().zip(&p[2..]).map(|(id, exact)| vo([("actionId", id.into()), ("value", num(exact))])).collect();
        assert_eq!(member(&o, "commands"), want);
        assert_eq!(result.value(), &Value::Array(want));
    }
    let overflow = vo([("a", num("79228162514264337593543950335")), ("b", num("2"))]);
    assert!(matches!(standalone.evaluate(&vo([("slice", overflow.clone())]), b), Err(ExprError::Evaluation { .. })) && matches!(ru(&nd, overflow, 0), Err(DE::Engine { .. })));
    let (nums, defs) = (af("expression_node.json"), af("defaults.json"));
    let (sl, e) = (nums.validate_slice(vo([("amount", num("1"))]))?, nums.type_event(ev.clone())?);
    eh(evaluate(&defs, &sl, &e, b), "InputBinding");
    for s in [r#"{"amount":"1"}"#, r#"{"amount":1,"extra":null}"#, "{}"] { eh(nums.validate_slice(value(&j(s))), "InputSchema|\"slice\""); }
    let v1j = cmd_r("demo.rule.versioned", &cs(r#"{"a":{"type":"number"}}"#), "[]");
    let mut v2j = v1j.clone();
    v2j["inputSchema"]["properties"]["slice"] = cs(r#"{"a":{"type":"integer"}}"#);
    let (v1, v2, same) = (ad(&v1j), ad(&v2j), ad(&v1j));
    let (sl, e) = (v1.validate_slice(vo([("a", num("1.5"))]))?, v1.type_event(ev)?);
    assert!(evaluate(&v1, &sl, &e, b).is_ok() && evaluate(&same, &sl, &e, b).is_ok());
    eh(evaluate(&v2, &sl, &e, b), "InputBinding");
    Ok(())
}

fn check_sub_decision_contracts_and_defaults() -> Built<()> {
    let zp = repo_root().join("crates/norn-expr/tests/fixtures/decision/corpus");
    let (em, no) = (cs("{}"), Subs::new());
    let sr = |id: &str, i: &Json, o: &Json, m: Vec<Json>| rule(&mk_r(id, "sub_decision", i, o, m));
    let hcall = |spec: &str, pt: bool| -> Built<Result<Evaluated, DE>> {
        let p: Vec<_> = spec.split('§').collect();
        let mut root = cmd_r("demo.rule.caller", &cs(p[0]), p[2]);
        ins_call(&mut root, "call", &json!({"key":"demo.helper","inputField":p[1],"outputPath":"called","passThrough":true}));
        let bn = json!({"id":"body","name":"body","type":"expressionNode","content":{"expressions":j(p[5]),"passThrough":pt}});
        let adm = admit(&rule(&root), &sub1("demo.helper", sr("demo.rule.helper", &cs(p[3]), &cs(p[4]), vec![bn])))?;
        Ok(ru(&adm, value(&j(p[6])), 0))
    };
    let (ns, ap) = (r#"{"n":{"type":"number"}}"#, r#"{"approved":{"type":"boolean"}}"#);
    for p in rows("slice|n > 0|0|1\n|true|0|0\n{n: 'two'}|true|0|0\nslice|'yes'|0|0\nslice|n > 0|1|0") {
        let o = hcall(&format!(r#"{ns}§{}§[]§{ns}§{ap}§[{{"id":"a","key":"approved","value":"{}"}}]§{{"n":2}}"#, p[0], p[1]), p[2] == "1")?;
        assert!(o.is_ok() == (p[3] == "1"));
        (p[3] == "0").then(|| eh(o, "Engine|\"call\""));
    }
    let h = format!(r#"{{"n":{{"type":"number"}},"extra":{{"type":"string"}}}}§slice§[{{actionId:called.seen}}]§{ns}§{{"seen":{{"type":"string"}}}}§[{{"id":"s","key":"seen","value":"extra == null and n == 2 ? 'declared only' : 'leaked'"}}]"#);
    for ex in ["a", "b"] { assert!(c0(&hcall(&format!(r#"{h}§{{"n":2,"extra":"{ex}"}}"#), false)??, "actionId").as_str() == Some("declared only")); }
    let dt_sp = r#"{}§{day: date('2026-01-02')}§[{actionId: called.day + '|' + called.tag}]§{"day":{"type":"string"}}§{"day":{"type":"string"},"tag":{"type":"string"}}§[{"id":"d","key":"day","value":"date(day)"},{"id":"t","key":"tag","value":"day + '!'"}]§{}"#;
    assert!(c0(&hcall(dt_sp, false)??, "actionId").as_str() == Some("2026-01-02|2026-01-02!"));
    let (fix, pk) = (read_json(&zp.join("reorder_decision.json")), "retail.reorder_priority.rule");
    let (root, prio) = (rule(&fix), rule(&fix["subDecisions"][pk]));
    let (mut bf, mut lp) = (root.clone(), root.clone());
    dn(&mut bf, 2).ordered_fold = serde_json::from_str(r#"{"semanticsVersion":"1.0","order":[],"identity":"id","itemSchema":{},"accumulatorSchema":{},"initial":"{}","maxItems":1,"maxAccumulatorBytes":100,"arithmetic":{"scale":0,"rounding":"refuse"}}"#)?;
    dn(&mut lp, 2).key = "demo.loop".into();
    let (psub, rec_s) = (sub1(pk, prio.clone()), cs(ns));
    let mut ext = psub.clone();
    ext.insert("demo.unused".into(), sr("demo.rule.unused", &rec_s, &rec_s, vec![]));
    let lr = sr("demo.rule.loop", &rec_s, &rec_s, vec![j(r#"{"id":"call","name":"call","type":"decisionNode","content":{"key":"demo.loop"}}"#)]);
    let mut opt = cmd_r("demo.rule.optional", &em, "[]");
    opt["outputSchema"]["required"] = j(r#"["facts","commands"]"#);
    let mut op = read_json(&repo_root().join(s0(&fix["subDecisions"][pk]["ruleFile"])))["payload"].clone();
    op["inputSchema"]["additionalProperties"] = json!(true);
    let chk = |r: &RuleRoot, subs: &Subs, pattern: &str| eh(admit(r, subs), pattern);
    for (root, subs, pattern) in [(&bf, &psub, "InvalidSchema"), (&root, &no, "UnresolvedSubDecision"), (&root, &ext, "UnusedSubDecision|\"demo.unused\""), (&prio, &no, "WrongContract|\"decide\""), (&root, &sub1(pk, root.clone()), "WrongContract|\"sub_decision\""), (&lp, &sub1("demo.loop", lr), "SubDecisionBound"), (&rule(&opt), &no, "InvalidSchema"), (&root, &sub1(pk, rule(&op)), "InvalidSchema")] { chk(root, subs, pattern); }
    let base = |s| cmd_r("demo.rule.string_budget", &em, s);
    assert!(admit(&rule(&base("[{actionId: 'x', value: len(tokens(input.s, 'alnum', 8, 16))}]")), &no).is_ok());
    let mut ch = base("[]");
    (ch["ruleId"], ch["contract"]) = (json!("demo.rule.bounded_child"), json!("sub_decision"));
    let hm = sub1("demo.rule.bounded_child", rule(&ch));
    let bad_n = "{\"id\":\"x\",\"name\":\"x\",\"type\":\"expressionNode\",\"content\":{\"inputField\":\"take(input.s, input.limit)\",\"expressions\":[{\"id\":\"f\",\"key\":\"facts\",\"value\":\"[]\"},{\"id\":\"c\",\"key\":\"commands\",\"value\":\"[]\"},{\"id\":\"t\",\"key\":\"timers\",\"value\":\"[]\"}]}}\n{\"id\":\"x\",\"name\":\"x\",\"type\":\"decisionTableNode\",\"content\":{\"hitPolicy\":\"first\",\"inputs\":[{\"id\":\"i\",\"name\":\"Input\",\"field\":\"tokens(input.s, 'alnum', input.limit, 16)\"}],\"outputs\":[{\"id\":\"o\",\"name\":\"Output\",\"field\":\"commands\"}],\"rules\":[{\"_id\":\"r\",\"i\":\"true\",\"o\":\"[]\"}]}}\n{\"id\":\"x\",\"name\":\"x\",\"type\":\"decisionTableNode\",\"content\":{\"hitPolicy\":\"first\",\"inputField\":\"take(input.s, input.limit)\",\"inputs\":[{\"id\":\"i\",\"name\":\"Input\"}],\"outputs\":[{\"id\":\"o\",\"name\":\"Output\",\"field\":\"commands\"}],\"rules\":[{\"_id\":\"r\",\"i\":\"true\",\"o\":\"[]\"}]}}\n{\"id\":\"x\",\"name\":\"x\",\"type\":\"decisionNode\",\"content\":{\"key\":\"demo.rule.bounded_child\",\"inputField\":\"take(input.s, input.limit)\"}}";
    for (i, ns) in bad_n.lines().enumerate() { let mut r = base("[]"); r["graph"]["nodes"][1] = j(ns); chk(&rule(&r), if i == 3 { &hm } else { &no }, "InvalidExpression"); }
    for s in "[{actionId: 'x', value: len(tokens(input.s, 'alnum', input.limit, 16))}]\n[{actionId: 'x', value: len(tokens(input.s, 'alnum', 257, 16))}]\n[{actionId: 'x', value: take(input.s, 16385)}]".lines() { chk(&rule(&base(s)), &no, "InvalidExpression"); }
    let mut dr = cmd_r("demo.rule.big_default", &em, "[]");
    dr["graph"]["nodes"][1]["content"]["expressions"].as_array_mut().unwrap().remove(1);
    let df = |n: &str| format!(r#"{{"commands":[{{"actionId":"x","value":{n}}}]}}"#);
    for n in ["10000000000000001", "1.00000000000000001", "12.5"] { dr["defaults"] = j(&df(n)); chk(&rule(&dr), &no, "InvalidDefault"); }
    let bv = rv(r#"{"commands":[{"actionId":"x","value":2}]}"#);
    for n in ["10000000000000001", "0.9999999999999999"] {
        let txt = df(n);
        dr["defaults"] = j(&txt);
        let r = rule(&dr);
        let d = AD::admit_with_defaults(&r, &no, binding(), Some(rv(&txt).as_object().unwrap()))?;
        assert!(c0(&ru(&d, vo([]), 0)?, "value") == &rv(n));
        eh(AD::admit_with_defaults(&r, &no, binding(), Some(bv.as_object().unwrap())), "InvalidDefault");
    }
    dr["defaults"] = json!({"commands": [{"actionId": "x"}]});
    assert!(member(&ru(&admit(&rule(&dr), &no)?, vo([]), 0)?, "commands") == vec![vo([("actionId", "x".into())])]);
    Ok(())
}

fn check_ordered_folds_and_fifo() -> Built<()> {
    let folded = |r: &(RuleRoot, Subs), i: &Json, xs: &Json| fold_res(&admit(&r.0, &r.1)?, i, xs);
    let fs = |i: &Json, s: &Json, g: &str| fold_stages(i, s, g, None, "[{actionId:'result',state:result}]");
    let mut dr = fs(&cs(r#"{"id":{"type":"string"}}"#), &cs(r#"{"label":{"type":"string"}}"#), "label='e\u{301}'");
    dn(&mut dr.0, 1).ordered_fold.as_mut().unwrap().initial = ZenExpression("{label: 'e\u{301}'}".into());
    for its in [j("[]"), j(r#"[{"id":"a"},{"id":"b"}]"#)] { assert!(folded(&dr, &j(r#"{"label":"unused"}"#), &its)? == rv(r#"{"label":"e\u0301"}"#)); }
    let ci = cs(r#"{"id":{"type":"string"},"capacity":{"type":"integer"}}"#);
    let cp_s = r#"{"demand":{"type":"integer"},"residual":{"type":"integer"},"allocated":{"type":"array","items":{"type":"integer"}}}"#;
    let cr = fs(&ci, &cs(cp_s), "taken=item.capacity > 0 ? (accumulator.demand < item.capacity ? accumulator.demand : item.capacity) : null\n---\ndemand=accumulator.demand - taken;;residual=accumulator.residual + item.capacity - taken;;allocated=flatten([accumulator.allocated, [taken]])");
    let cd = admit(&cr.0, &cr.1)?;
    let chk_cap = |d: i64, [a, b]: [i64; 2]| {
        let (f, s) = (d.min(a), (d - d.min(a)).min(b));
        let (es, ini) = (json!({"demand": d - f - s, "residual": a + b - f - s, "allocated": [f, s]}), json!({"demand": d, "residual": 0, "allocated": []}));
        let mut its = json!([{"id": "a", "capacity": a}, {"id": "b", "capacity": b}]);
        for _ in 0..2 { assert!(fold_res(&cd, &ini, &its).unwrap() == rv(&es.to_string())); its.as_array_mut().unwrap().reverse(); }
    };
    chk_cap(7, [5, 5]); chk_cap(4, [2, 3]);
    #[cfg(not(target_arch = "wasm32"))]
    heg(|tc| chk_cap(di(&tc, 0, 30), [di(&tc, 1, 20), di(&tc, 1, 20)]));
    let c0j = json!({"demand": 4, "residual": 0, "allocated": []});
    for bad in [json!([{"id":"a","capacity":2},{"id":"b","capacity":0},{"id":"c","capacity":8}]), json!([{"id":"a","capacity":2},{"id":"b","capacity":-1},{"id":"c","capacity":8}])] { assert!(fold_res(&cd, &c0j, &bad).is_err()); }
    let (it, st, init) = (cs(r#"{"id":{"type":"string"},"n":{"type":"integer"}}"#), cs(r#"{"total":{"type":"integer"}}"#), json!({"total": 0}));
    let mut rules = fs(&it, &st, "total=accumulator.total + item.n");
    assert!(folded(&rules, &init, &j("[]"))? == rv(r#"{"total":0}"#));
    assert!("[{\"id\":\"a\",\"n\":1},{\"id\":\"a\",\"n\":2}]\n[{\"id\":\"é\",\"n\":1},{\"id\":\"e\\u0301\",\"n\":2}]\n[{\"id\":null,\"n\":1}]\n[{\"n\":1}]".lines().all(|s| folded(&rules, &init, &j(s)).is_err()));
    let two = j(r#"[{"id":"a","n":8},{"id":"b","n":8}]"#);
    for (mi, mb) in [(1, 100), (2, 11)] { let mut bad = rules.clone(); let cfg = dn(&mut bad.0, 1).ordered_fold.as_mut().unwrap(); (cfg.max_items, cfg.max_accumulator_bytes) = (mi, mb); assert!(folded(&bad, &init, &two).is_err()); }
    assert!("index == 0 ? accumulator.total + item.n : null\nindex == 0 ? 1 : 1 / 0\nsum([item.n, accumulator.total])".lines().all(|ex| folded(&fs(&it, &st, &format!("total={ex}")), &init, &two).is_err()));
    let adm = admit(&rules.0, &rules.1)?;
    let sl = value(&j(&format!(r#"{{"initial":{init},"items":{two}}}"#)));
    let used = ru(&adm, sl.clone(), 100_000)?.units_used;
    eh(ru(&adm, sl, used - 1), "BudgetExhausted");
    rules.1.get_mut("example.step").unwrap().output_schema = serde_json::from_value(cs(r#"{"other":{"type":"integer"}}"#))?;
    eh(admit(&rules.0, &rules.1), "InvalidSchema");
    let mut ord = fs(&cs(r#"{"id":{"type":"string"},"rank":{"type":"integer"},"n":{"type":"integer"}}"#), &st, "total=accumulator.total*10 + item.n");
    dn(&mut ord.0, 1).ordered_fold.as_mut().unwrap().order.insert(0, serde_json::from_str(r#"{"property":"rank","kind":"integer"}"#)?);
    for (ra, rb, exp) in [(10, 2, 21), (2, 2, 12)] {
        let mut its = json!([{"id": "a", "rank": ra, "n": 1}, {"id": "b", "rank": rb, "n": 2}]);
        for _ in 0..2 { assert!(folded(&ord, &init, &its)? == rv(&format!(r#"{{"total":{exp}}}"#))); its.as_array_mut().unwrap().reverse(); }
    }
    let two_c = |l: &str, r: &str| { let mut root = cmd_r("example.root", &cs("{}"), "[]"); root["graph"] = jdm_g(vec![json!({"id":"x","name":"x","type":"decisionNode","content":{"key":l}}), json!({"id":"y","name":"y","type":"decisionNode","content":{"key":r}})]); rule(&root) };
    let fl = json!({"type":"object","properties":{"id":{"type":"string"},"quantity":{"type":"integer"},"value":{"type":"integer"}},"required":["id","quantity","value"],"additionalProperties":false});
    let fls = json!({"type": "array", "items": fl});
    let fst = json!({"type":"object","properties":{"demand":{"type":"integer"},"value":{"type":"integer"},"layers":fls,"allocations":fls},"required":["demand","value","layers","allocations"],"additionalProperties":false});
    let fstg = "taken=accumulator.demand < item.quantity ? accumulator.demand : item.quantity\n---\ncost=taken == item.quantity ? item.value : taken * item.value / item.quantity\n---\ndemand=item.quantity > 0 and item.value >= 0 and accumulator.demand >= 0 ? accumulator.demand - taken : null;;value=accumulator.value + cost;;layers=flatten([accumulator.layers, taken == item.quantity ? [] : [{id:item.id,quantity:item.quantity-taken,value:item.value-cost}]]);;allocations=flatten([accumulator.allocations, taken == 0 ? [] : [{id:item.id,quantity:taken,value:cost}]])";
    let ff = fold_stages(&fl, &fst, fstg, Some(&fls), "slice.initial.demand > 0 and result.demand == 0 and (slice.expected == null or result.allocations == slice.expected) ? [{actionId:'result',state:result}] : null");
    let sub_p = |id: &str, k: &str| { let mut p = ff.0.clone(); (p.contract, p.rule_id) = (Some(RuleContractV2::SubDecision), id.into()); dn(&mut p, 1).key = k.into(); p };
    let mut nested = ff.clone();
    if let JdmNode::ExpressionNode { content, .. } = &mut nested.1.get_mut("example.step").unwrap().graph.as_mut().unwrap().nodes[1] { content.execution_mode = Some(jdm::JdmExecutionMode::Loop); }
    eh(admit(&nested.0, &nested.1), "InvalidSchema");
    let mut subs = ff.1.clone();
    let sh = sub_p("example.shared", "example.step");
    subs.insert("example.parentA".into(), sh.clone()); subs.insert("example.parentB".into(), sh);
    eh(admit(&two_c("example.parentA", "example.parentB"), &subs), "InvalidSchema|ambiguous fold");
    let mut ms = sub1("example.leftParent", sub_p("example.leftParent", "example.leftStep"));
    ms.insert("example.rightParent".into(), sub_p("example.rightParent", "example.rightStep"));
    ms.insert("example.leftStep".into(), ff.1["example.step"].clone());
    ms.insert("example.rightStep".into(), nested.1.remove("example.step").unwrap());
    eh(admit(&two_c("example.leftParent", "example.rightParent"), &ms), "InvalidSchema|unsupported nested step graph");
    let fifo = admit(&ff.0, &ff.1)?;
    let fi = |d: i64| json!({"demand": d, "value": 0, "layers": [], "allocations": []});
    let fg = j(r#"[{"id":"a","quantity":2,"value":20},{"id":"b","quantity":3,"value":60}]"#);
    assert!(fold_res(&fifo, &fi(4), &fg)? == rv(r#"{"demand":0,"value":60,"layers":[{"id":"b","quantity":1,"value":20}],"allocations":[{"id":"a","quantity":2,"value":20},{"id":"b","quantity":2,"value":40}]}"#));
    for (d, q, a) in [(2, 1, 10), (0, 1, 10), (-1, 1, 10), (1, 0, 10), (1, 1, -1)] { assert!(fold_res(&fifo, &fi(d), &json!([{"id":"a","quantity":q,"value":a}])).is_err()); }
    assert!("340282366920938463463374607431768211455".parse::<Number>().is_err() && ru(&fifo, value(&j(r#"{"items":[{"id":"b","quantity":1,"value":10}],"initial":{"demand":1,"value":0,"layers":[],"allocations":[]},"expected":[{"id":"a","quantity":1,"value":10}]}"#)), 100_000).is_err());
    Ok(())
}

fn check_average_rounding_and_rates() -> Built<()> {
    let (no, b) = (Subs::new(), Eb::default());
    let fs = |i: &Json, s: &Json, g: &str| fold_stages(i, s, g, None, "[{actionId:'result',state:result}]");
    let iss = json!({"type":"object","properties":{"id":{"type":"string"},"quantity":{"type":"integer"},"value":{"type":"integer"},"rq":{"type":"integer"},"rv":{"type":"integer"}},"required":["id","quantity","value","rq","rv"],"additionalProperties":false});
    let ai_s = json!({"type":"object","properties":{"id":{"type":"string"},"eventId":{"type":"string"},"kind":{"type":"string","enum":["receipt","delivery","return","transfer"]},"reference":{"type":"string"},"expected":{"type":["integer","null"]},"quantity":{"type":"integer"},"value":{"type":"integer"}},"required":["id","eventId","kind","reference","expected","quantity","value"],"additionalProperties":false});
    let as_s = json!({"type":"object","properties":{"quantity":{"type":"integer"},"value":{"type":"integer"},"allocation":{"type":"integer"},"issues":{"type":"array","items":iss}},"required":["quantity","value","allocation","issues"],"additionalProperties":false});
    let astg = "prior=item.kind == 'return' ? filter(accumulator.issues, #.id == item.reference)[0] : {id:'',quantity:0,value:0,rq:0,rv:0}\n---\nshare=item.kind == 'receipt' ? item.value : item.kind == 'return' ? (item.quantity == prior.quantity-prior.rq ? prior.value-prior.rv : item.quantity*prior.value/prior.quantity) : (item.quantity == accumulator.quantity ? accumulator.value : item.quantity*accumulator.value/accumulator.quantity)\n---\ncost=item.kind == 'return' and share > prior.value-prior.rv ? prior.value-prior.rv : share;;valid=item.quantity > 0 and (item.kind == 'receipt' ? item.value >= 0 : item.kind == 'return' ? item.quantity <= prior.quantity-prior.rq : item.quantity <= accumulator.quantity and len(filter(accumulator.issues, #.id == item.eventId)) == 0)\n---\nquantity=valid and (item.expected == null or cost == item.expected) ? accumulator.quantity + (item.kind == 'delivery' or item.kind == 'transfer' ? -item.quantity : item.quantity) : null;;value=accumulator.value + (item.kind == 'delivery' or item.kind == 'transfer' ? -cost : cost);;allocation=cost;;issues=item.kind == 'delivery' or item.kind == 'transfer' ? flatten([accumulator.issues,[{id:item.eventId,quantity:item.kind == 'transfer' ? 0 : item.quantity,value:cost,rq:0,rv:0}]]) : item.kind == 'return' ? map(accumulator.issues, #.id == item.reference ? {id:#.id,quantity:#.quantity,value:#.value,rq:#.rq+item.quantity,rv:#.rv+cost} : #) : accumulator.issues";
    let ar = fs(&ai_s, &as_s, astg);
    let (avg, aini) = (admit(&ar.0, &ar.1)?, j(r#"{"quantity":0,"value":0,"allocation":0,"issues":[]}"#));
    let tj = |v: RV| serde_json::from_slice::<Json>(&v.canonical_json().unwrap()).unwrap();
    let rm = |spec: &str| -> Built<Json> {
        let xs = spec.split(',').enumerate().map(|(i, tok)| {
            let p: Vec<_> = tok.trim().split(':').collect();
            json!({"id":format!("{i:03}"),"eventId":p[0],"expected":p.get(5).map(|x| x.parse::<i64>().unwrap()),"kind":p[1],"quantity":p[2].parse::<i64>().unwrap(),"value":p[3].parse::<i64>().unwrap(),"reference":p.get(4).copied().unwrap_or("")})
        }).collect();
        fold_res(&avg, &aini, &Json::Array(xs)).map(tj)
    };
    for p in rows("r:receipt:5:3, d:delivery:3:0, ret:return:1:0:d|3|2|1\nr:receipt:5:3, d:delivery:3:0|2|1|2\nr:receipt:5:3|5|3|3\nr:receipt:5:3, r2:receipt:1:100, d:delivery:1:0::17|5|86|17\na:receipt:2:20, b:receipt:3:60, d:delivery:4:0|1|16|64") {
        let (r, p_) = (rm(p[0])?, |k: usize| p[k].parse::<i64>().unwrap());
        assert!(r["quantity"] == p_(1) && r["value"] == p_(2) && r["allocation"] == p_(3));
    }
    assert!("r:receipt:5:3, ret:return:1:0:d\nr:receipt:5:3, d:delivery:1:0::17\nr:receipt:5:3, d:delivery:1:0, d:transfer:1:0".lines().all(|s| rm(s).is_err()));
    let (div, positive) = (Expression::compile("1 / 3")?, Expression::compile("1.25 * 0.1 > 0")?);
    let exact = div.evaluate_exact_metered(&Value::Null, b, None);
    assert!(div.evaluate(&Value::Null, b).is_ok() && exact.result.is_err() && exact.units_used > 0);
    let units = positive.evaluate(&Value::Null, b)?.units_used();
    assert!(positive.evaluate_exact_metered(&Value::Null, Eb::new(units), None).result.is_ok());
    let rate_r = |dn: &str, oc: &str| {
        let sl = json!({"type":"object","properties":{"currency":{"type":"string","enum":["USD"]},"rate":{"type":"number","nornType":{"kind":"decimal","scale":6,"rounding":"refuse","currencySource":{"links":[],"property":"currency"},"perUnit":{"system":"ucum","code":dn}}},"grams":{"type":"number","nornType":{"kind":"decimal","scale":3,"rounding":"refuse","unit":{"system":"ucum","code":"g"}}}},"required":["currency","rate","grams"],"additionalProperties":false});
        let mut r = cmd_r("demo.rate_pricing", &sl, "[{actionId:'quote',currency:'USD',value:slice.rate * slice.grams}]");
        r["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"currency":{"type":"string","enum":[oc]},"value":{"type":"number","nornType":{"kind":"decimal","scale":2,"rounding":"refuse","currencySource":{"links":[],"property":"currency"}}}},"required":["actionId","currency","value"],"additionalProperties":false});
        r
    };
    let rd = admit(&rule(&rate_r("g", "USD")), &no)?;
    assert!(!rd.assignment_fuel().is_empty() && rd.assignment_fuel().iter().all(|a| a.fuel.units > 0 && a.fuel.semantics.len() == 64 && !a.source.is_empty()));
    let eval_r = |rt, gr| ru(&rd, vo([("currency", "USD".into()), ("rate", rt), ("grams", gr)]), 0);
    let chk_q = |rt: i32, gr: i32| assert!(c0(&eval_r(Value::from(i64::from(rt)), Value::from(i64::from(gr))).unwrap(), "value") == &rv(&(rt * gr).to_string()));
    chk_q(15, 20);
    assert!(admit(&rule(&rate_r("mg", "USD")), &no).is_err() && admit(&rule(&rate_r("g", "EUR")), &no).is_err() && eval_r(num("1.005"), num("1")).is_err());
    #[cfg(not(target_arch = "wasm32"))]
    check_rounding_and_fold_hegel(b, chk_q);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn check_rounding_and_fold_hegel(b: Eb, chk_q: impl Fn(i32, i32)) {
    let s2 = |r: Option<R>| -> PropertyType { serde_json::from_str(&format!(r#"{{"kind":"decimal","scale":2{}}}"#, r.and_then(R::canonical_field).map_or(String::new(), |s| format!(r#","rounding":"{s}""#)))).unwrap() };
    let eval_ex = |src: &str, site: Option<&PropertyType>| Expression::compile(src).unwrap().evaluate_exact_metered(&Value::Null, b, site).result.map(norn_expr::Evaluation::into_value);
    let dec_txt = |c: i128, s: u32| if s == 0 { c.to_string() } else { let (f, a, w) = (10_u128.pow(s), c.unsigned_abs(), usize::try_from(s).unwrap()); format!("{}{}.{:0w$}", if c < 0 { "-" } else { "" }, a / f, a % f) };
    let r_ratio = |n: i128, d: i128, m: R| -> Option<i128> {
        let (q, r) = (n / d, (n % d).abs());
        let adj = match m { R::Refuse if r != 0 => return None, R::Refuse | R::TowardZero => false, R::HalfEven => 2 * r > d || (2 * r == d && q % 2 != 0), R::HalfAwayFromZero => 2 * r >= d, R::Floor => r != 0 && n < 0 };
        Some(q + if adj { n.signum() } else { 0 })
    };
    const M: &[R] = &[R::Refuse, R::TowardZero, R::HalfEven, R::HalfAwayFromZero, R::Floor];
    let xty = Type::Decimal { scale: 2, unit: None, rounding: R::Refuse, currency_source: None, per_unit: None };
    let (ne, ce) = (ZenTypeEnv::input_only(BTreeMap::from([("x".into(), xty)]), EnvOptions::default()).unwrap(), ZenTypeEnv::input_only(BTreeMap::new(), EnvOptions::default()).unwrap());
    let ev_t = |s: &str, i: &Value, e: &ZenTypeEnv, t: &Type| Expression::compile(s).unwrap().evaluate_typed_metered(i, b, e, t).result.ok().map(norn_expr::Evaluation::into_value);
    heg(|tc| {
        let (d, u) = (|lo: i32, hi: i32| i128::from(di(&tc, lo, hi)), |hi: u32| di(&tc, 0_u32, hi));
        chk_q(di(&tc, -1_000_i32, 999), di(&tc, 0_i32, 999));
        let (mode, da, db) = (M[di(&tc, 0_usize, 4)], d(-10_000, 9_999), d(1, 99));
        assert!(eval_ex(&format!("{da} / {db}"), Some(&s2(Some(mode)))).ok() == r_ratio(da * 100, db, mode).map(|v| num(&dec_txt(v, 2))));
        let (pa, pb) = (d(-1_000, 999), d(-1_000, 999));
        assert!(ev_t(&format!("input.x * {pb} > 0"), &vo([("input", vo([("x", num(&dec_txt(pa, 2)))]))]), &ne, &Type::Bool) == Some(Value::Bool(pa * pb > 0)));
        let rnum: Number = dec_txt(d(-10_000, 9_999), u(28)).parse().unwrap();
        let wr = rescale_decimal(&s2(Some(mode)), &rnum).ok();
        assert!(ev_t(&format!("round({}, 2, '{}')", rnum.as_str(), mode.canonical_field().unwrap_or("refuse")), &Value::Null, &ce, &Type::Number) == wr.map(Value::Number));
    });
    let adm = admit_gen("typed-ordered-fold", "example.fold.total.rule");
    heg(|tc| {
        let amts = tc.draw(gs::vecs(gs::integers::<i64>().min_value(-1000).max_value(1000)).max_size(32));
        let ids: Vec<_> = (0..amts.len()).map(|n| format!("id{n:02}")).collect();
        let its: Vec<_> = ids.iter().zip(&amts).rev().map(|(id, n)| json!({"id": id, "amount": n})).collect();
        let res = ru(&adm, value(&json!({"items":its,"initial":{"total":0,"count":0,"ids":[],"segments":[]}})), 2_000_000).unwrap();
        let ej = json!({"actionId":"total","state":{"total":amts.iter().sum::<i64>(),"count":amts.len(),"ids":ids,"segments":amts.iter().map(|n| [n]).collect::<Vec<_>>()}});
        assert!(RV::Object(res.output.commands[0].clone()) == rv(&ej.to_string()));
    });
}

fn check_jewelry_and_temporal_tzdb() -> Built<()> {
    let (no, b, ev) = (Subs::new(), Eb::default(), vo([("kind", "k".into())]));
    let jw = admit_gen("jewelry-folds", "jewelry.fold.plan.rule");
    let inp = json!({"opening":{"resource_code":"a","quantity":100,"unit":"g","currency":null,"valuation_method":"fifo","gross_quantity":100,"purity":1000,"valuation_currency":"USD","book_value":1000},"scrap":{"resource_code":"b","gross":25,"purity":800,"value":180,"unit":"g","currency":"USD"},"sell_quantity":20,"sale_price":300,"threshold":0.005,"products":[{"resource_code":"a-output","gross":99.2,"purity":1000,"kind":"output","unit":"g","currency":"USD"},{"resource_code":"b-loss","gross":0.8,"purity":1000,"kind":"loss","unit":"g","currency":"USD"},{"resource_code":"c-byproduct","gross":5,"purity":0,"kind":"byproduct","unit":"g","currency":"USD"}]});
    let eval_j = |x: &Json| ru(&jw, value(x), 2_000_000);
    let res = eval_j(&inp)?;
    assert!(res.output.facts.is_empty() && res.output.timers.is_empty());
    let plan = RV::Object(res.output.commands[0].clone());
    for kv in "/complete=true /needs_approval=true /sale_price=300 /sale/fine=20 /sale/value=200 /sale/residual=80 /sale/residual_value=800 /receipt/fine=20 /receipt/gross=25 /receipt/value=180 /funding/fine=100 /funding/gross=105 /funding/value=980 /funding/residual=0 /funding/residual_value=0 /melt/remaining_fine=0 /melt/remaining_gross=0 /melt/remaining_value=0 /melt/allocations/0/value=972.16 /melt/allocations/1/value=7.84 /melt/allocations/2/value=0 /melt/loss=0.8".split_whitespace() {
        let (p, v) = kv.split_once('=').unwrap();
        assert!(plan.pointer(p) == Some(&rv(v)));
    }
    let (mut reord, mut bnd, mut miss) = (inp.clone(), inp.clone(), inp.clone());
    reord["products"].as_array_mut().unwrap().reverse();
    assert!(eval_j(&reord)?.output == res.output);
    (bnd["products"][0]["gross"], bnd["products"][1]["gross"]) = (json!(99.5), json!(0.5));
    let (bo, ab) = (eval_j(&bnd)?, |e: &Evaluated, k| c0(e, k).as_bool());
    assert!(ab(&bo, "needs_approval") == Some(false) && ab(&bo, "complete") == Some(true));
    let chg = |p: &str, v: Json| { let mut s = inp.clone(); *s.pointer_mut(p).unwrap() = v; s };
    miss["products"].as_array_mut().unwrap().remove(1);
    assert!(ab(&eval_j(&miss)?, "complete") == Some(false) && ab(&eval_j(&chg("/opening/purity", json!(1100)))?, "complete") == Some(false));
    let ov_s = r#"{"opening":{"resource_code":"a","quantity":2,"unit":"g","currency":null,"valuation_method":"fifo","gross_quantity":2,"purity":1000,"valuation_currency":"USD","book_value":2},"scrap":{"resource_code":"b","gross":2,"purity":1000,"value":2,"unit":"g","currency":"USD"},"sell_quantity":1,"sale_price":300,"threshold":0.005,"products":[{"resource_code":"a-output","gross":2,"purity":1000,"kind":"output","unit":"g","currency":"USD"},{"resource_code":"b-loss","gross":1,"purity":1000,"kind":"loss","unit":"g","currency":"USD"}]}"#;
    assert!(eval_j(&chg("/opening/unit", json!("kg"))).is_err() && eval_j(&j(ov_s)).is_err() && eval_j(&chg("/scrap/purity", json!(1100))).map_or(true, |r| ab(&r, "complete") == Some(false)));
    let sl_s = r#"{"flag":{"type":"boolean"},"hours":{"type":"number","nornType":{"kind":"decimal","scale":2,"rounding":"refuse"}},"start_date":{"type":"string"},"end_date":{"type":"string"},"start_ts":{"type":"string"},"end_ts":{"type":"string"},"divisor":{"type":"integer"}}"#;
    let mut tr = cmd_r("demo.temporal_decimal_assignment", &cs(sl_s), "[{actionId:'allocate',valid:(slice.hours >= 0.00) and (date(slice.start_date) < date(slice.end_date)),value:slice.flag ? seconds_between(timestamp(slice.start_ts), timestamp(slice.end_ts)) / slice.divisor : slice.hours}]");
    tr["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"valid":{"type":"boolean"},"value":{"type":"number","nornType":{"kind":"decimal","scale":2,"rounding":"half_even"}}},"required":["actionId","valid","value"],"additionalProperties":false});
    let td = admit(&rule(&tr), &no)?;
    for p in rows("true|2026-01-01|2026-01-05|3|1|0.33\nfalse|2026-01-05|2026-01-01|3|0|8.5\ntrue|2026-01-01|2026-01-05|0|-|-") {
        let sj = json!({"flag":p[0]=="true","hours":8.5,"start_date":p[1],"end_date":p[2],"start_ts":"2026-03-09T14:00:00Z","end_ts":"2026-03-09T14:00:01Z","divisor":p[3].parse::<i64>().unwrap()});
        assert!(ru(&td, value(&sj), 0).ok().map(|e| (c0(&e, "valid").as_bool(), c0(&e, "value").clone())) == (p[5] != "-").then(|| (Some(p[4] == "1"), rv(p[5]))));
    }
    let wsl_s = r#"{"start_local_at":{"type":"string"},"end_local_at":{"type":"string"},"iana_timezone":{"type":"string"},"dst_policy":{"type":"string","enum":["reject","earlier","later"]}}"#;
    let mut wr = cmd_r("time.window.materialize_harness", &cs(wsl_s), "[{actionId: 'time.window.materialize_interval', starts_at: window.starts_at, ends_at: window.ends_at, duration_seconds: window.duration_seconds, proper_interval: window.proper_interval}]");
    wr["outputSchema"]["properties"]["commands"]["items"] = json!({"type":"object","properties":{"actionId":{"type":"string"},"starts_at":{"type":"string"},"ends_at":{"type":"string"},"duration_seconds":{"type":"number"},"proper_interval":{"type":"boolean"}},"required":["actionId","starts_at","ends_at","duration_seconds","proper_interval"],"additionalProperties":false});
    ins_call(&mut wr, "call", &json!({"key":"time.window.materialize.rule","inputField":"slice","outputPath":"window","passThrough":true}));
    let (wroot, wsubs) = (rule(&wr), sub1("time.window.materialize.rule", rule(&j(r#"{"ruleFile":"registry/packs/time/artifacts/time.window.materialize.rule.json"}"#))));
    let wd = admit(&wroot, &wsubs)?;
    let eval_w = |s, e, p| ru(&wd, value(&json!({"start_local_at":s,"end_local_at":e,"iana_timezone":"America/New_York","dst_policy":p})), 0);
    for p in rows("2026-06-15T09:00:00|2026-06-15T17:00:00|reject|2026-06-15T13:00:00Z|2026-06-15T21:00:00Z|28800|1\n2026-06-15T17:00:00|2026-06-15T09:00:00|reject|2026-06-15T21:00:00Z|2026-06-15T13:00:00Z|-28800|0\n2026-11-01T01:30:00|2026-11-01T09:30:00|earlier|2026-11-01T05:30:00Z|2026-11-01T14:30:00Z|32400|1\n2026-11-01T01:30:00|2026-11-01T09:30:00|later|2026-11-01T06:30:00Z|2026-11-01T14:30:00Z|28800|1") {
        let wo = eval_w(p[0], p[1], p[2])?;
        assert!(c0(&wo, "starts_at").as_str() == Some(p[3]) && c0(&wo, "ends_at").as_str() == Some(p[4]) && c0(&wo, "duration_seconds") == &rv(p[5]) && c0(&wo, "proper_interval").as_bool() == Some(p[6] == "1"));
    }
    for p in rows("2026-03-08T02:30:00|2026-03-08T10:30:00|reject|gap\n2026-03-08T02:30:00|2026-03-08T10:30:00|earlier|gap\n2026-03-08T02:30:00|2026-03-08T10:30:00|later|gap\n2026-11-01T01:30:00|2026-11-01T09:30:00|reject|ambiguous") {
        assert!(matches!(eval_w(p[0], p[1], p[2]), Err(DE::Strict { site: StrictSite::DecisionTableOutput, message, .. }) if message.to_lowercase().contains(p[3])));
    }
    let (o, n) = (Tz::v2025b(), Tz::v2026c());
    let ed_in = value(&json!({"start_local_at":"2026-12-31T23:30:00","end_local_at":"2027-01-01T00:30:00","iana_timezone":"America/Edmonton","dst_policy":"reject"}));
    for (bundle, wrong, exp) in [(o, n, "2027-01-01T06:30:00Z"), (n, o, "2027-01-01T05:30:00Z")] {
        let (d, c) = (AD::admit_in(&wroot, &wsubs, binding(), bundle)?, AD::compiled_count());
        assert!(AD::admit_in(&wroot, &wsubs, binding(), bundle)?.tzdb_sha256() == d.tzdb_sha256() && AD::compiled_count() == c);
        let (sl, e) = (d.validate_slice(ed_in.clone())?, d.type_event(ev.clone())?);
        let out = evaluate_in(&d, &sl, &e, b, bundle)?;
        assert!(d.tzdb_sha256() == bundle.sha256() && c0(&out, "starts_at").as_str() == Some(exp));
        eh(evaluate_in(&d, &sl, &e, b, wrong), "TzdbMismatch");
        (bundle.sha256() == n.sha256()).then(|| eh(evaluate(&d, &sl, &e, b), "TzdbMismatch"));
    }
    Ok(())
}

#[test]
fn core_admission_refusal_replay_sub_decisions_and_defaults() -> Built<()> {
    let sections: [fn() -> Built<()>; 5] = [
        check_core_and_sub_decisions,
        check_sub_decision_contracts_and_defaults,
        check_ordered_folds_and_fifo,
        check_average_rounding_and_rates,
        check_jewelry_and_temporal_tzdb,
    ];
    crate::check_oracle(sections, |section| -> Built<()> {
        section()?;
        Ok(())
})?;
    Ok(())
}
