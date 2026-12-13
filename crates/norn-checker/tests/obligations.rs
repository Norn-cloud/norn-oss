//! Regression checks for protected obligation challenges, frames, specialisation, and retained layers.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "protected challenge regression tests"
)]

use crate::ir_fixture as ir;
use sha2::Digest;

use norn_checker::obligations::{
    ApprovedContract as App, Challenge, ChallengeError as E, DefinitionSource as Src,
    GENERATOR_PROFILE, RetainedLayer, RetainedLayers,
};
use norn_checker::verification::LawWriter as W;
use norn_ir::ArtifactEnvelope as Env;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};

use std::collections::BTreeSet;

type Reg = BTreeSet<norn_ir::PropertyTypeName>;

const RULE_P: &str = r#"{"ruleId":"erpnext.identity","ruleVersion":"2.0","contract":"sub_decision","scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"approved":{"type":"boolean"}},"required":["approved"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{"approved":{"type":"boolean"}},"required":["approved"]},"graph":{"nodes":[{"id":"input","name":"input","type":"inputNode"},{"id":"output","name":"output","type":"outputNode"}],"edges":[{"id":"edge","sourceId":"input","targetId":"output"}]}}"#;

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
fn app(s: &Src) -> App { let p = j(r#"{"expression":"norn-zen/6","numeric":"exact-decimal","time":"logical-millis","missing":"distinct-null","refusal":"atomic"}"#); App::approve(s, &Reg::new(), p, j(r#"{"axioms":[],"host":"single-cell"}"#), j(r#"{"required":"checked-proof"}"#)).expect("a") }
#[rustfmt::skip]
fn app_err(s: &Src, reg: &Reg) -> Option<E> { App::approve(s, reg, j(r#"{"expression":"norn-zen/6"}"#), j(r#"{"axioms":[]}"#), j(r#"{"required":"checked-proof"}"#)).err() }

#[rustfmt::skip]
fn goals(c: &Challenge) -> &[Value] { c.body()["obligations"].as_array().expect("g") }
#[rustfmt::skip]
fn writers(c: &Challenge) -> &[Value] { c.body()["writerStatements"].as_array().expect("w") }

#[rustfmt::skip]
fn inv(c: &Challenge, b: &Value) { assert_eq!(c.bind_submission(b), Err(E::InvalidSubmission)); }
#[rustfmt::skip]
fn assert_no_goal_may_be_omitted(challenge: &Challenge) {
    for index in 0..goals(challenge).len() { let mut body = challenge.body().clone(); body["obligations"].as_array_mut().expect("goals").remove(index); inv(challenge, &body); }
}

#[rustfmt::skip]
fn rule(id: &str) -> Value { let mut r = pool()[3].clone(); (r["artifactId"], r["kind"], r["dependencies"], r["payload"]) = (json!(id), json!("rule"), json!([]), j(RULE_P)); r }
#[rustfmt::skip]
fn v2_ext(b0: &Value, ns: &str, prop: &str) -> Value {
    let mut e = b0.clone();
    (e["artifactId"], e["namespace"]) = (json!(format!("{ns}.SalesOrder.extension")), json!(ns));
    e["payload"] = ir::entity_extension(json!({"namespace":ns,"target":"erpnext.SalesOrder","properties":[ir::primitive_property(prop,"boolean")]}));
    e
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
