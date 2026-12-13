//! Regression checks for protected obligation challenges, frames, specialisation, and retained layers.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "protected challenge regression tests"
)]

use crate::ir_fixture as ir;
use norn_checker::obligations::evidence::{EvidencePins, EvidenceRecord, EvidenceTool};
use norn_checker::obligations::specialisation::{PROJECTED_RULE, PriorEvidence, RULE as SPEC_RULE};
use norn_checker::obligations::{
    ApprovedContract as App, Challenge, ChallengeError as E, DefinitionSource as Src,
    GENERATOR_PROFILE, RetainedLayer, RetainedLayers,
};
use norn_checker::verification::LawWriter as W;
use norn_ir::ArtifactEnvelope as Env;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::BTreeSet;

type Reg = BTreeSet<norn_ir::PropertyTypeName>;

const SHIP: &str = "erpnext.no_unpaid_ship.law";
const AMT: &str = "erpnext.approved_amount.law";
const RULE_P: &str = r#"{"ruleId":"erpnext.identity","ruleVersion":"2.0","contract":"sub_decision","scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"approved":{"type":"boolean"}},"required":["approved"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"approved":{"type":"boolean"}},"required":["approved"]},"graph":{"nodes":[{"id":"input","name":"input","type":"inputNode"},{"id":"output","name":"output","type":"outputNode"}],"edges":[{"id":"edge","sourceId":"input","targetId":"output"}]}}"#;
const ACT_P: &str = r#"{"actionId":"A","scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"properties":{"targetId":{"type":"string"}},"required":["targetId"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"targetId":{"type":"string"}},"required":["targetId"]},"writes":[{"entityKind":"K","change":"modified"}],"effectProgram":{"kind":"fire_transition","objectIdField":"targetId","objectKind":"K","entityArtifactId":"E","entityArtifactVersion":"0.1.0","lifecycle":"status","transition":"T"}}"#;

#[rustfmt::skip]
fn j(s: &str) -> Value { serde_json::from_str(s).expect("j") }
#[rustfmt::skip]
fn ts(v: &(impl serde::Serialize + ?Sized)) -> String { serde_json::to_string(v).expect("s") }
#[rustfmt::skip]
fn patch(base: &[Value], i: usize, ptr: &str, val: Value) -> Vec<Value> { let mut d = base.to_vec(); ir::set_member(&mut d[i], ptr, val); d }
#[rustfmt::skip]
fn pool() -> Vec<Value> { let mut d = j(include_str!("../../../fixtures/law-ir/entities.json")).as_array().expect("e").clone(); d.extend(j(include_str!("../../../fixtures/law-ir/laws.json")).as_array().expect("l").clone()); d }
#[rustfmt::skip]
fn ds(c: &[Value], b: &[Value]) -> Src { Src::parse(&ts(c), &ts(b)).expect("s") }
#[rustfmt::skip]
fn dsc(d: &[Value]) -> Src { let a: Vec<Env> = serde_json::from_value(json!(d)).expect("a"); assert_eq!(crate::checker_fixture::check_set(&a, &[]), []); ds(d, &[]) }
#[rustfmt::skip]
fn app(s: &Src) -> App { let p = j(r#"{"expression":"norn-zen/6","numeric":"exact-decimal","time":"logical-millis","missing":"distinct-null","refusal":"atomic"}"#); App::approve(s, &Reg::new(), p, j(r#"{"axioms":[],"host":"single-cell"}"#), j(r#"{"required":"checked-proof"}"#)).expect("a") }
#[rustfmt::skip]
fn app_err(s: &Src, reg: &Reg) -> Option<E> { App::approve(s, reg, j(r#"{"expression":"norn-zen/6"}"#), j(r#"{"axioms":[]}"#), j(r#"{"required":"checked-proof"}"#)).err() }
#[rustfmt::skip]
fn ch_of(d: &[Value]) -> Challenge { let s = dsc(d); app(&s).challenge(&s, &Reg::new()).expect("c") }
#[rustfmt::skip]
fn goals(c: &Challenge) -> &[Value] { c.body()["obligations"].as_array().expect("g") }
#[rustfmt::skip]
fn writers(c: &Challenge) -> &[Value] { c.body()["writerStatements"].as_array().expect("w") }
#[rustfmt::skip]
fn tr_w(ty: &str, tr: &str) -> W { W::Transition { object_type: ty.into(), property: "status".into(), transition: tr.into() } }
#[rustfmt::skip]
fn gpos(c: &Challenge, law: &str, kind: &str, w: Option<&W>) -> usize {
    let li = c.body()["lawStatements"].as_array().expect("l").iter().position(|r| r["artifactId"] == law).expect("l");
    let wi = w.map(|w| writers(c).iter().position(|r| r["identity"] == w.to_json()).expect("w"));
    goals(c).iter().position(|g| g["law"] == json!(li) && g["goal"]["kind"] == kind && wi.is_none_or(|i| g["goal"]["writer"] == json!(i))).expect("g")
}
#[rustfmt::skip]
fn inv(c: &Challenge, b: &Value) { assert_eq!(c.bind_submission(b), Err(E::InvalidSubmission)); }
#[rustfmt::skip]
fn assert_no_goal_may_be_omitted(challenge: &Challenge) {
    for index in 0..goals(challenge).len() { let mut body = challenge.body().clone(); body["obligations"].as_array_mut().expect("goals").remove(index); inv(challenge, &body); }
}
#[rustfmt::skip]
fn diff(a: &Challenge, b: &Challenge) { assert_ne!(a.sha256(), b.sha256()); inv(a, b.body()); inv(b, a.body()); }
#[rustfmt::skip]
fn rule(id: &str) -> Value { let mut r = pool()[3].clone(); (r["artifactId"], r["kind"], r["dependencies"], r["payload"]) = (json!(id), json!("rule"), json!([]), j(RULE_P)); r }
#[rustfmt::skip]
fn v2_ext(b0: &Value, ns: &str, prop: &str) -> Value {
    let mut e = b0.clone();
    (e["artifactId"], e["namespace"]) = (json!(format!("{ns}.SalesOrder.extension")), json!(ns));
    e["payload"] = ir::entity_extension(json!({"namespace":ns,"target":"erpnext.SalesOrder","properties":[ir::primitive_property(prop,"boolean")]}));
    e
}

#[test]
#[rustfmt::skip]
fn inventory_mutations_registry_weakening_literals_and_limits() {
    let (docs, r0, so) = (pool(), Reg::new(), tr_w("erpnext.SalesOrder", "shipped"));
    let s0 = dsc(&docs);
    let auth = app(&s0);
    let c0 = auth.challenge(&s0, &r0).expect("ch");
    assert!(c0.writers().contains(&so) && c0.writers().contains(&tr_w("erpnext.PurchaseOrder", "approved")));
    c0.bind_submission(c0.body()).expect("echo");
    assert_no_goal_may_be_omitted(&c0);
    for (p, v) in [("/assumptions/axioms", j(r#"["false"]"#)), ("/semantics/numeric", json!("float")), ("/assurance/required", json!("sampled")),
        ("/obligations/0/goal", j(r#"{"kind":"trivial"}"#)), ("/obligations/0/statement/rule", json!("trivial")), ("/obligations/0/assessment", json!("proven"))] {
        let mut a = c0.body().clone(); ir::set_member(&mut a, p, v); inv(&c0, &a);
    }
    let mut dup = c0.body().clone(); dup["obligations"].as_array_mut().expect("g").push(goals(&c0)[0].clone()); inv(&c0, &dup);

    let mut rp = docs.clone();
    let cur = j(r#"{"id":"currency","type":{"kind":"ref","name":"iso4217.currency_code"}}"#);
    rp[0]["payload"]["objectType"]["properties"].as_array_mut().expect("p").push(cur);
    let reg = Reg::from([norn_ir::PropertyTypeName("iso4217.currency_code".into())]);
    assert_eq!(app_err(&ds(&rp, &[]), &reg), Some(E::NotAdmitted));

    for (i, p, v) in [(3, "/payload/response/expression", json!("false")), (3, "/payload/condition", json!("false")), (1, "/payload/objectType/invariants/0/rule/program/body/lets/6/op/fun", json!("and"))] {
        assert_eq!(auth.challenge(&dsc(&patch(&docs, i, p, v)), &r0), Err(E::LawChanged));
    }
    let mut rem = docs.clone(); rem.remove(3);
    assert_eq!(auth.challenge(&dsc(&rem), &r0), Err(E::LawChanged));

    let raw = |lit: &str| ts(&patch(&docs, 1, "/payload/objectType/properties/1/defaultValue", json!("RAW"))).replace("\"RAW\"", lit);
    assert!(Src::parse(&raw("9007199254740992"), "[]").is_ok());
    for lit in ["1e-999999", "9007199254740993", "1.0000000000000000000000000001"] { assert_eq!(Src::parse(&raw(lit), "[]").err(), Some(E::LossyInput)); }
    assert_eq!(Src::parse("[]", &raw("9007199254740993")).err(), Some(E::LossyInput));

    let mut rev = docs.clone();
    rev.reverse();
    let rch = auth.challenge(&dsc(&rev), &r0).expect("r");
    diff(&c0, &rch);
    let split = rev.len().checked_sub(3).expect("three base artifacts");
    let (candidate, base) = rev.split_at(split);
    let sp = ds(candidate, base);
    assert_ne!(auth.challenge(&sp, &r0).expect("s").sha256(), rch.sha256());

    let mut sn = docs.clone();
    let did = "erpnext.SalesOrder:status:shipped";
    sn.push(rule(did));
    let sch = auth.challenge(&dsc(&sn), &r0).expect("sn");
    assert!(sch.writers().contains(&W::Artifact { artifact_id: did.into() }) && sch.writers().contains(&so));
    for k in ["artifact", "transition"] {
        assert!(goals(&sch).iter().any(|g| {
            g["goal"]["writer"].as_u64().and_then(|u| usize::try_from(u).ok()).is_some_and(|i| writers(&sch)[i]["identity"]["kind"] == k)
        }));
    }

    let many = |n: usize| -> Vec<Value> {
        let mut out = docs[..3].to_vec();
        for i in 0..n { let mut l = docs[3].clone(); (l["artifactId"], l["payload"]["id"]) = (json!(format!("erpnext.law_{i}")), json!(format!("erpnext.law_{i}"))); out.push(l); }
        out
    };
    assert_eq!(Src::parse(&" ".repeat(8_388_609), "[]").err(), Some(E::Limit));
    let lg = dsc(&many(1_000));
    assert_eq!(app(&lg).challenge(&lg, &r0), Err(E::Limit));

    let mut fan = docs.clone();
    let mut big = rule(&"w".repeat(4_194_304));
    let deps: Vec<_> = (0..500).map(|i| { let id = format!("erpnext.writer_{i}"); fan.push(rule(&id)); json!({"artifactId":id,"kind":"rule","version":"0.1.0","required":true}) }).collect();
    big["dependencies"] = json!(deps);
    fan.push(big);
    let typed: Vec<Env> = serde_json::from_value(json!(fan)).expect("a");
    let bud = norn_datalog::graph::Budget { max_nodes: 1024, max_edges: 4096, max_steps: 65_536 };
    let cl = norn_checker::verification::conservative_closure(&typed[3], &typed, &r0, bud).expect("c");
    assert_eq!(cl.artifacts.len(), typed.len());
    assert_eq!(Src::parse(&ts(&fan), "[]").err(), Some(E::Limit));

    let mut pre = many(50);
    let pa = app(&dsc(&pre));
    for i in 0..100 { pre.push(rule(&format!("writer_{i}_{}", "w".repeat(256)))); }
    assert_eq!(pa.challenge(&dsc(&pre), &r0), Err(E::Limit));
}

#[test]
#[rustfmt::skip]
fn transition_frames_guards_inheritance_and_vacuity() {
    let (so, r0) = (tr_w("erpnext.SalesOrder", "shipped"), Reg::new());
    let fp = patch(&patch(&pool(), 3, "/payload/modality", j(r#"{"kind":"always"}"#)), 3, "/payload/response/expression", json!("self.paid == true"));
    let asmt = |c: &Challenge, k: &str, w: Option<&W>| goals(c)[gpos(c, SHIP, k, w)]["assessment"].as_str().expect("a").to_owned();
    assert!(goals(&ch_of(&pool())).iter().all(|g| g["assessment"] == "unknown"));
    for (p, v, exp) in [
        ("/payload/condition", json!("self.status == 'open'"), "unknown"),
        ("/payload/scope/lifecycleStates", j(r#"[{"objectType":"erpnext.SalesOrder","property":"status","states":["open"]}]"#), "unknown"),
        ("/payload/response/expression", json!("actor.subjectId == 'operator'"), "unknown"),
        ("/payload/modality", j(r#"{"kind":"never"}"#), "transition_frame"),
        ("/payload/modality", j(r#"{"kind":"eventually"}"#), "unknown"),
        ("/payload/modality", j(r#"{"kind":"until","predicate":"self.paid == true"}"#), "unknown"),
    ] {
        assert_eq!(asmt(&ch_of(&patch(&fp, 3, p, v)), "preservation", Some(&so)), exp);
    }
    let mut cmp = patch(&fp, 3, "/payload/response/expression", json!("self.derived_paid"));
    let dp = json!({"id":"derived_paid","type":{"kind":"boolean"},"computed":ir::computed_program("bool-status-open")});
    cmp[0]["payload"]["objectType"]["properties"].as_array_mut().expect("p").push(dp);
    assert_eq!(asmt(&ch_of(&cmp), "preservation", Some(&so)), "unknown");

    let init = dsc(&fp);
    let auth = app(&init);
    let bch = auth.challenge(&init, &r0).expect("b");
    let mut grd = patch(&fp, 0, "/payload/objectType/lifecycles/0/transitions/0/guards", j(include_str!("../../../fixtures/law-ir/paid-guards.json")));
    let c1 = ch_of(&grd);
    assert_eq!(auth.challenge(&dsc(&grd), &r0), Err(E::LawChanged));
    let wrel = |c: &Challenge, w: &W| writers(c).iter().find(|r| r["identity"] == w.to_json()).expect("w")["relation"].clone();
    assert_ne!(wrel(&bch, &so)["transitionDigest"], wrel(&c1, &so)["transitionDigest"]);
    assert_eq!(wrel(&c1, &so)["rule"], "transition_only");
    assert_eq!(asmt(&c1, "preservation", Some(&so)), "transition_frame");
    inv(&c1, bch.body());
    for f in ["lawStatements", "writerStatements", "inductionRules", "closure"] { let mut a = c1.body().clone(); a[f] = j(r#"{"replacement":"unbound"}"#); inv(&c1, &a); }
    let idx = gpos(&c1, SHIP, "preservation", Some(&so));
    for f in ["law", "writer"] { let mut a = c1.body().clone(); a["obligations"][idx]["statement"][f] = json!(9999); inv(&c1, &a); }

    let mut child = grd[0].clone();
    (child["artifactId"], child["dependencies"], child["payload"]["objectType"]) =
        (json!("erpnext.SpecialOrder.entity"), json!([ir::dependency("erpnext.SalesOrder.entity", "entity", "0.1.0")]), j(r#"{"name":"erpnext.SpecialOrder","extends":"erpnext.SalesOrder"}"#));
    grd.push(child);
    let inh = ch_of(&grd);
    let cw = tr_w("erpnext.SpecialOrder", "shipped");
    assert!(wrel(&inh, &cw) == wrel(&inh, &so) && asmt(&inh, "preservation", Some(&cw)) == "unknown" && inh.writers().len() == writers(&inh).len());

    let ctc = ch_of(&patch(&fp, 3, "/payload/response/expression", json!("true")));
    assert!(asmt(&ctc, "initialization", None) == "unknown" && asmt(&ctc, "non_vacuity", None) == "unknown");

    let fch = ch_of(&fp);
    let li = fch.body()["lawStatements"].as_array().expect("l").iter().position(|e| e["artifactId"] == SHIP).expect("l");
    let wi = writers(&fch).iter().position(|e| e["identity"] == so.to_json()).expect("w");
    let mut saw = false;
    for g in goals(&fch).iter().filter(|e| e["law"] == json!(li)) {
        let is_p = g["goal"]["kind"] == "preservation" && g["goal"]["writer"] == json!(wi);
        assert_eq!(g["assessment"], if is_p { "transition_frame" } else { "unknown" });
        saw |= is_p;
    }
    assert!(saw);
}

#[rustfmt::skip]
fn assert_verbatim_profiles(registry: &Reg) {
    let s0 = dsc(&pool());
    let vars = [json!({"e\u{301}":{"nested":[{"أ":"أ"}]}}), json!({"é":{"nested":[{"ا\u{654}":"ا\u{654}"}]}}), json!({"é":"أ","e\u{301}":"ا\u{654}"})];
    for (idx, key) in ["semantics", "assumptions", "assurance"].into_iter().enumerate() {
        let mut ps = [j(r#"{"expression":"norn-zen/6"}"#), j(r#"{"axioms":[]}"#), j(r#"{"proof":"checked"}"#)];
        ps[idx] = j(r#"{"é":{"nested":[{"أ":"أ"}]}}"#);
        let mk = |p: &[Value; 3]| App::approve(&s0, registry, p[0].clone(), p[1].clone(), p[2].clone()).expect("a").challenge(&s0, registry).expect("c");
        let orig = mk(&ps);
        let mut seen = vec![orig.clone()];
        for p in &vars {
            ps[idx] = p.clone();
            let c = mk(&ps);
            assert!(&c.body()[key] == p && orig.body()["exactSourceDigest"] == c.body()["exactSourceDigest"]);
            for previous in &seen { diff(previous, &c); }
            seen.push(c);
        }
    }
    let app_p = |p| App::approve(&s0, registry, p, j(r#"{"axioms":[]}"#), j(r#"{"proof":"checked"}"#));
    assert!(app_p(json!({"text":"a".repeat(65_525)})).is_ok());
    for t in ["a".repeat(65_526), "e\u{301}".repeat(22_000)] {
        assert_eq!(app_p(json!({"text":t})).err(), Some(E::Limit));
    }
    let mut deep = json!("e\u{301}");
    for _ in 0..=norn_canonical::MAX_JSON_NESTING_DEPTH { deep = json!([deep]); }
    assert_eq!(app_p(json!({"nested":deep})).err(), Some(E::LossyInput));
}

#[test]
#[rustfmt::skip]
fn unicode_verbatim_profiles_sources_and_public_challenges() {
    let r0 = Reg::new();
    let layer = |txt: &str, base: bool| Src::parse(if base { "[]" } else { txt }, if base { txt } else { "[]" }).expect("s");
    let chk_u = |aid: &str, orig: &str, ed: &str, esc: &str| {
        for base in [false, true] {
            let s = layer(orig, base);
            let auth = app(&s);
            let o = auth.challenge(&s, &r0).expect("o");
            let read = |txt: &str| {
                let cs = layer(txt, base);
                assert_eq!(auth.challenge(&cs, &r0), Err(E::LawChanged));
                let c = app(&cs).challenge(&cs, &r0).expect("c");
                assert!(o.body()["exactSourceDigest"] != c.body()["exactSourceDigest"] && o.body()["closure"][aid] != c.body()["closure"][aid]);
                diff(&o, &c);
                c
            };
            let (lt, ec) = (read(ed), read(esc));
            assert!(lt.body()["closure"] == ec.body()["closure"] && lt.body()["exactSourceDigest"] != ec.body()["exactSourceDigest"]);
            diff(&lt, &ec);
        }
    };
    for (composed, decomposed, escaped) in [("é", "e\u{301}", r"e\u0301"), ("أ", "ا\u{654}", r"\u0627\u0654")] {
        for (i, ptr) in [
            (3, "/payload/response/expression"), (3, "/payload/condition"),
            (1, "/payload/objectType/invariants/0/rule"),
        ] {
            let value = if i == 1 { j(&include_str!("../../../fixtures/law-ir/utf8-length-rule.json").replace('é', composed)) } else { json!(format!("len('{composed}') == 2")) };
            let docs = patch(&pool(), i, ptr, value);
            let raw = ts(&docs);
            let edited = raw.replace(composed, decomposed);
            let edited_docs: Vec<Value> = serde_json::from_str(&edited).expect("edited source");
            let original: Env = serde_json::from_value(docs[i].clone()).expect("original artifact");
            let changed: Env = serde_json::from_value(edited_docs[i].clone()).expect("edited artifact");
            assert_eq!(norn_checker::ArtifactRef::of(&original).expect("ref"), norn_checker::ArtifactRef::of(&changed).expect("ref"));
            chk_u(&original.artifact_id, &raw, &edited, &edited.replace(decomposed, escaped));
        }
    }
    let raw = ts(&patch(&pool(), 0, "/payload/extensions", j(r#"{"test.unicode/0.1.0":{"é":{"nested":[{"أ":"أ"}]}}}"#)));
    let ed = raw.replace('é', "e\u{301}").replace('أ', "ا\u{654}");
    chk_u("erpnext.SalesOrder.entity", &raw, &ed, &ed.replace("e\u{301}", r"e\u0301").replace("ا\u{654}", r"\u0627\u0654"));

    assert_verbatim_profiles(&r0);

    let ur = ts(&patch(&pool(), 0, "/payload/extensions", j(r#"{"test.unicode/0.1.0":{"é":"value"}}"#)));
    for (t, e) in [
        ("{}".to_owned(), E::NotAdmitted),
        (format!("[{}]", vec!["1e400"; 22_000].join(",")), E::Limit),
        (ur.replace(r#""é":"value""#, r#""é":"value","\u00e9":"duplicate""#), E::LossyInput),
        (format!("{ur} trailing"), E::LossyInput),
        (format!("{}0{}", "[".repeat(257), "]".repeat(257)), E::LossyInput),
    ] {
        assert!(Src::parse(&t, "[]").err() == Some(e.clone()) && Src::parse("[]", &t).err() == Some(e));
    }
    let nr = ts(&patch(&pool(), 0, "/payload/extensions", json!({"test.unicode/0.1.0":{"é":"one","e\u{301}":"two"}})));
    for b in [false, true] { assert_eq!(app_err(&layer(&nr, b), &r0), Some(E::NotAdmitted)); }

    let pd = patch(&pool(), 3, "/payload/response/expression", json!("len('é') == 2"));
    let pr = ts(&pd);
    let pi = Src::parse(&pr, "[]").expect("s");
    let pa = app(&pi);
    let pc = pa.challenge(&pi, &r0).expect("c");
    for eq in [pr.replace('é', r"\u00e9"), format!(" {pr}\n")] {
        let c = pa.challenge(&Src::parse(&eq, "[]").expect("s"), &r0).expect("c");
        assert!(pc.body()["admissionReceipt"] == c.body()["admissionReceipt"] && pc.body()["closure"] == c.body()["closure"] && pc.body()["exactSourceDigest"] != c.body()["exactSourceDigest"]);
        diff(&pc, &c);
    }
    let pe = dsc(&patch(&pd, 3, "/payload/response/expression", json!("len('é') == 3")));
    assert_eq!(pa.challenge(&pe, &r0), Err(E::LawChanged));
    assert_ne!(pc.body()["closure"][SHIP], app(&pe).challenge(&pe, &r0).expect("c").body()["closure"][SHIP]);
    for v in 1..=7 { let mut b = pc.body().clone(); b["generator"] = json!(format!("norn.application-obligations/{v}")); inv(&pc, &b); }

    let mk_ind = |literal: &str, bytes: u32| {
        let expr = format!("len('{literal}') == {bytes}");
        let mut rule = j(include_str!("../../../fixtures/law-ir/utf8-length-rule.json"));
        let lets = &mut rule["program"]["body"]["lets"];
        lets[0]["op"]["value"]["value"] = json!(literal);
        lets[2]["op"]["value"]["value"] = json!(bytes);
        let d = patch(&patch(&pool(), 3, "/payload/modality", j(r#"{"kind":"always"}"#)), 3, "/payload/response/expression", json!(expr));
        ch_of(&patch(&d, 0, "/payload/objectType/lifecycles/0/transitions/0/guards", json!([rule["program"]])))
    };
    let left = mk_ind("é", 2);
    let stmt = |c: &Challenge, t: &str, k: &str, v: &Value| c.body()[t].as_array().expect("t").iter().find(|r| &r[k] == v).expect("s").clone();
    let wid = tr_w("erpnext.SalesOrder", "shipped").to_json();
    for (literal, bytes) in [("é", 3), ("e\u{301}", 2)] {
        let right = mk_ind(literal, bytes);
        let ll = stmt(&left, "lawStatements", "artifactId", &json!(SHIP));
        assert!(ll["sha256"] == left.body()["closure"][SHIP] && ll["sha256"] != stmt(&right, "lawStatements", "artifactId", &json!(SHIP))["sha256"]);
        assert_ne!(stmt(&left, "writerStatements", "identity", &wid)["relation"]["transitionDigest"], stmt(&right, "writerStatements", "identity", &wid)["relation"]["transitionDigest"]);
        diff(&left, &right);
    }
    assert!(left.body()["generator"] == "norn.application-obligations/9" && left.body()["inductionRules"]["profile"] == "norn.induction-statements/2");
}

#[rustfmt::skip]
fn prior_evidence(records: &[(EvidencePins, EvidenceRecord)]) -> Vec<PriorEvidence<'_>> {
    records.iter().map(|(pins, record)| PriorEvidence { pins, result_sha256: &record.result_sha256, record }).collect()
}

#[test]
#[rustfmt::skip]
fn conjunctive_and_projected_specialisation_reuse_and_recheck() {
    let (docs, r0) = (pool(), Reg::new());
    let rec = |c: &Challenge, i: usize| -> (EvidencePins, EvidenceRecord) {
        let t = EvidenceTool { id: "projected-test-driver".into(), version: "1".into(), implementation_sha256: "a".repeat(64) };
        let p = c.evidence_pins(u32::try_from(i).expect("u"), t, "{\"steps\":1}", 0).expect("p");
        let r = c.record_evidence(&p, "{\"status\":\"unknown\"}").expect("r");
        (p, r)
    };
    let spec = |ext: &[Value], base: &[Value], bc: &App, bs: &Src, p: &[PriorEvidence<'_>]| {
        let s = ds(ext, base);
        app(&s).challenge_under_specialisation(&s, &r0, bc, bs, p).expect("spec")
    };
    let ren = |base: &Value, aid: &str, name: &str| {
        let mut e = base.clone();
        (e["artifactId"], e["namespace"], e["payload"]["objectType"]["name"]) = (json!(aid), json!("jewelry"), json!(name));
        e
    };
    let act = |aid: &str, a: &str, ent: &str, k: &str, tr: &str| {
        let mut p = j(ACT_P);
        (p["actionId"], p["writes"][0]["entityKind"]) = (json!(a), json!(k));
        let effect = &mut p["effectProgram"];
        (effect["objectKind"], effect["entityArtifactId"], effect["transition"]) = (json!(k), json!(ent), json!(tr));
        ir::Envelope::draft(aid, "action", "jewelry", a, "0.1.0").scoped(ir::demo_scope()).authored(Some("tests/obligations.rs")).payload(p)
    };

    let bs = dsc(&docs);
    let bc = app(&bs);
    let ev0 = [rec(&bc.challenge(&bs, &r0).expect("b"), 0)];
    let p0 = prior_evidence(&ev0);
    let mut ex = docs[3].clone();
    (ex["artifactId"], ex["payload"]["id"]) = (json!("jewelry.extra.law"), json!("jewelry.extra"));
    let r = spec(std::slice::from_ref(&ex), &docs, &bc, &bs, &p0);
    assert!(r.reused.len() == 1 && r.reused[0].rule == SPEC_RULE && r.recheck.len().checked_add(1) == Some(goals(&r.challenge).len()));
    let sh = "b".repeat(64);
    assert_eq!(spec(std::slice::from_ref(&ex), &docs, &bc, &bs, &[]).reused, []);
    assert_eq!(spec(std::slice::from_ref(&ex), &docs, &bc, &bs, &[PriorEvidence { pins: &ev0[0].0, result_sha256: &sh, record: &ev0[0].1 }]).reused, []);
    assert_eq!(spec(&[ex, rule("jewelry.opaque_writer")], &docs, &bc, &bs, &p0).reused, []);
    assert!(app_err(&ds(&[patch(&docs, 3, "/payload/response/expression", json!("true"))[3].clone()], &docs), &r0).is_some());

    let ml_s = ds(&docs[3..], &docs[..3]);
    let layered_authority = app(&ml_s);
    let layered_challenge = layered_authority.challenge(&ml_s, &r0).expect("ml");
    let so = tr_w("erpnext.SalesOrder", "shipped");
    let recs: Vec<_> = [gpos(&layered_challenge, SHIP, "initialization", None), gpos(&layered_challenge, SHIP, "preservation", Some(&so)), gpos(&layered_challenge, AMT, "initialization", None)].into_iter().map(|i| rec(&layered_challenge, i)).collect();
    let mp = prior_evidence(&recs);
    let lot = ren(&docs[2], "jewelry.Lot.entity", "jewelry.Lot");
    let la = act("jewelry.accept_lot.action", "jewelry.accept_lot", "jewelry.Lot.entity", "jewelry.Lot", "accepted");
    let dj = spec(&[lot.clone(), la.clone()], &docs, &layered_authority, &ml_s, &mp);
    let sp = gpos(&dj.challenge, SHIP, "preservation", Some(&so));
    assert!(dj.reused.len() == 3 && dj.reused.iter().all(|e| e.rule == PROJECTED_RULE) && dj.reused.iter().any(|e| e.goal_index == sp) && dj.reused.len().checked_add(dj.recheck.len()) == Some(goals(&dj.challenge).len()));
    let sa = act("jewelry.ship_sales_order.action", "jewelry.ship_sales_order", "erpnext.SalesOrder.entity", "erpnext.SalesOrder", "shipped");
    for (ext, rechk) in [(vec![lot, la, sa], true), (vec![v2_ext(&docs[0], "jewelry", "jewelry__tag")], false)] {
        let tc = spec(&ext, &docs, &layered_authority, &ml_s, &mp);
        assert!(tc.reused.len() == 1 && tc.reused[0].rule == PROJECTED_RULE && tc.reused[0].goal_index == gpos(&tc.challenge, AMT, "initialization", None));
        if rechk {
            assert!(tc.recheck.contains(&gpos(&tc.challenge, SHIP, "initialization", None)));
        }
    }

    let so_e = j(include_str!("fixtures/mapping/model/commerce.sales-order.entity.json"));
    let mut il = docs[3].clone();
    (il["artifactId"], il["dependencies"]) = (json!("core.order_nonnegative.law"), json!([ir::dependency("core.Order.interface", "entity", "0.1.0")]));
    il["payload"] = j(r#"{"lawVersion":"0.1","id":"core.order_nonnegative","owner":"erpnext","severity":"error","rationale":"nonneg","provenance":{"source":"authoring_sdk"},"subject":"core.Order","modality":{"kind":"always"},"response":{"kind":"predicate","expression":"self.total_amount >= 0"},"scope":{"root":{"kind":"company","id":"org_demo"},"objectTypes":["core.Order"]}}"#);
    let idocs = vec![
        j(include_str!("fixtures/mapping/model/core.order.interface.json")),
        j(include_str!("fixtures/mapping/model/core.party.interface.json")),
        j(include_str!("fixtures/mapping/model/party.customer.entity.json")),
        so_e.clone(),
        il.clone(),
    ];
    let is = dsc(&idocs);
    let ibc = app(&is);
    let ic = ibc.challenge(&is, &r0).expect("ic");
    let irec = [rec(&ic, gpos(&ic, "core.order_nonnegative.law", "initialization", None))];
    let ip = prior_evidence(&irec);
    let ctrl = spec(&[ren(&docs[2], "jewelry.Assay.entity", "jewelry.Assay")], &idocs, &ibc, &is, &ip);
    assert!(ctrl.reused.len() == 1 && ctrl.reused[0].rule == PROJECTED_RULE);
    let ga = act("jewelry.submit_gold_order.action", "jewelry.submit_gold_order", "jewelry.GoldOrder.entity", "jewelry.GoldOrder", "submit");
    assert_eq!(spec(&[ren(&so_e, "jewelry.GoldOrder.entity", "jewelry.GoldOrder"), ga], &idocs, &ibc, &is, &ip).reused, []);
    let mut wl = il;
    ir::set_member(&mut wl, "/payload/response/expression", json!("true"));
    assert!(app_err(&ds(&[wl], &idocs), &r0).is_some());
}

#[rustfmt::skip]
fn assert_protected_base_refusals(orig: &[Value], registry: &Reg) {
    let (base, ext) = (vec![orig[0].clone()], v2_ext(&orig[0], "acme", "acme__flag"));
    let esrc = ds(std::slice::from_ref(&ext), &base);
    let eauth = app(&esrc);
    eauth.challenge(&esrc, registry).expect("ext");
    let ref_e = |c: &[Value], b: &[Value], exp: E| {
        let s = ds(c, b);
        assert!(app_err(&s, registry) == Some(exp.clone()) && eauth.challenge(&s, registry).err() == Some(exp));
    };
    let local = vec![orig[0].clone(), ext.clone()];
    ref_e(&local, &[], E::NotAdmitted);
    for c in [vec![], vec![orig[1].clone()]] {
        ref_e(&c, &local, E::MultiLayerBaseRequiresRetainedInput);
    }
    assert_eq!(E::MultiLayerBaseRequiresRetainedInput.to_string(), "multi-layer base requires a verified retained-layer input");
    ref_e(&[ext], &patch(&base, 0, "/payload/objectType/properties/0/type", j(r#"{"kind":"unknown"}"#)), E::NotAdmitted);
    let p = ir::primitive_property("acme__flag", "boolean");
    let mut mixed = patch(&local, 1, "/payload/objectTypeExtension/properties", json!([p, p]));
    ref_e(&[], &mixed, E::NotAdmitted);
    mixed.reverse();
    ref_e(&[], &mixed, E::NotAdmitted);
    ref_e(&base, &[orig[3].clone()], E::NotAdmitted);
}

#[test]
#[rustfmt::skip]
fn protected_base_retained_layers_and_source_spellings() {
    struct Lf { s: Src, ss: String, r: String, rs: String }
    let (orig, r0) = (pool(), Reg::new());
    assert_protected_base_refusals(&orig, &r0);

    let ret_fix = || -> Vec<Lf> {
        let mut b = Vec::new();
        [vec![orig[0].clone()], vec![v2_ext(&orig[0], "acme", "acme__flag")], vec![v2_ext(&orig[0], "other", "other__flag")]]
            .into_iter()
            .map(|cand| {
                let arts: Vec<Env> = serde_json::from_value(json!(cand)).expect("t");
                let s = Src::parse(&ts(&cand), &ts(&b)).expect("s");
                let ca: Vec<_> = arts.iter().map(|a| norn_ir::runtime::encode(a).expect("e")).collect();
                let cb: Vec<_> = b.iter().map(|a| norn_ir::runtime::encode(a).expect("e")).collect();
                let rs = norn_checker::ReceiptSources::new(&ca, &cb).expect("rs");
                let ctx = norn_checker::EntityArtifactSetContext { registry: &r0, base: &b, tenant: None };
                let chk = norn_checker::check_artifact_set_with_receipt(&rs, &ctx, &norn_ir::ResourceLimitProfile::norn_limits_v1()).expect("r");
                assert!(chk.receipt.admitted, "{:?}", chk.diagnostics);
                b.extend(arts);
                Lf { ss: s.exact_digest().to_owned(), s, r: String::from_utf8(chk.receipt.canonical_json().expect("c")).expect("u"), rs: chk.receipt.content_sha256().expect("h") }
            })
            .collect()
    };
    let vlayers = |ls: &[Lf]| {
        let r: Vec<_> = ls.iter().map(|l| RetainedLayer { source: &l.s, source_sha256: &l.ss, receipt: &l.r, receipt_sha256: &l.rs }).collect();
        RetainedLayers::verify(&r, &r0)
    };
    let layers = ret_fix();
    let ret = vlayers(&layers).expect("3");
    assert!(ret.artifacts().len() == 3 && ret.registry().is_empty() && ret.exact_digest().len() == 64 && ret.exact_digest() == vlayers(&layers).expect("r").exact_digest());
    assert_eq!(app_err(&Src::parse("[]", &ts(ret.artifacts())).expect("s"), &r0), Some(E::MultiLayerBaseRequiresRetainedInput));

    let mut ws = ret_fix();
    ws[0].s = Src::parse(&format!(" {}", ts(&[&orig[0]])), "[]").expect("ws");
    assert!(vlayers(&ws).is_err());
    ws[0].ss = ws[0].s.exact_digest().to_owned();
    assert_ne!(vlayers(&ws).expect("n").exact_digest(), ret.exact_digest());

    for idx in 0..3 {
        for m in 0u8..5 {
            let mut ls = ret_fix();
            match m {
                0 => ls[idx].r.clear(),
                1 => ls.swap(0, if idx == 0 { 1 } else { 2 }),
                2 => ls[idx].rs = "0".repeat(64),
                3 => {
                    let mut r = j(&ls[idx].r);
                    r["admitted"] = json!(false);
                    let bytes = norn_canonical::canonical_json_of(&r).expect("c");
                    ls[idx].rs = format!("{:x}", sha2::Sha256::digest(&bytes));
                    ls[idx].r = String::from_utf8(bytes).expect("u");
                }
                _ => {
                    ls.remove(0);
                }
            }
            assert!(vlayers(&ls).is_err(), "{idx}/{m}");
        }
    }

    let rlaw = patch(&orig, 3, "/payload/scope/root", j(r#"{"kind":"company","id":"org_demo"}"#))[3].clone();
    let rcand = |cand: &[Value]| Src::parse(&ts(cand), &ts(ret.artifacts())).expect("c");
    let app_ret = |s: &Src| App::approve_retained(s, &ret, j(r#"{"s":1}"#), j(r#"{"a":1}"#), j(r#"{"p":1}"#));
    let rsrc = rcand(std::slice::from_ref(&rlaw));
    let rapp = app_ret(&rsrc).expect("app");
    let rch = rapp.challenge_retained(&rsrc, &ret).expect("rch");
    assert!(rch.body()["retainedLayers"] == json!(ret.exact_digest()) && rch.body()["generator"] == json!(GENERATOR_PROFILE) && rapp.challenge(&rsrc, &r0).is_err());
    assert_eq!(rapp.challenge_retained(&rsrc, &vlayers(&layers[..2]).expect("p")).err(), Some(E::InvalidSubmission));
    assert!(app_ret(&Src::parse(&ts(&[&rlaw]), "[]").expect("s")).is_err() && app_ret(&rcand(&[orig[3].clone()])).err() == Some(E::NotAdmitted));

    let nw = rapp.challenge_retained(&rcand(&[rlaw.clone(), rule("erpnext.new_writer")]), &ret).expect("nw");
    assert!(rch.sha256() != nw.sha256() && nw.writers().contains(&W::Artifact { artifact_id: "erpnext.new_writer".into() }) && goals(&nw).len() > goals(&rch).len());
    inv(&nw, rch.body());
    assert_no_goal_may_be_omitted(&nw);
    let mut fg = nw.body().clone();
    fg["obligations"][0]["assessment"] = json!("proved");
    inv(&nw, &fg);
    let mut wk = rlaw.clone();
    ir::set_member(&mut wk, "/payload/response/expression", json!("false"));
    assert_eq!(rapp.challenge_retained(&rcand(&[wk]), &ret).err(), Some(E::LawChanged));

    let (bs, cs) = (ts(ret.artifacts()), ts(&[rlaw]));
    hegel::Hegel::new(|tc| {
        let pad = tc.draw(gs::from_regex("[ \n\t]{1,8}"));
        let c = rapp.challenge_retained(&Src::parse(&(pad + &cs), &bs).expect("e"), &ret).expect("c");
        assert!(rch.sha256() != c.sha256() && rch.body()["obligations"] == c.body()["obligations"]);
        inv(&c, rch.body());
    })
    .settings(hegel::Settings::new().test_cases(8).derandomize(true).database(None))
    .run();
}
