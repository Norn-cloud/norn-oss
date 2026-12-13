//! Regression checks for conservative normative lowering, structured requirements, and admission.

use crate::ir_fixture as ir;
use norn_checker::deontic::{
    DefeasibleWithinRefusal as Dwr, LawLoweringRefusal as Llr, LoweredDeonticLaw,
    RequirementRefusal as R, check_defeasible_requirement, check_requirement, exception_home,
    lower_deontic_law, lower_requirement, lower_theorem_candidate, render_requirement,
};
use norn_checker::law_exceptions::{ExceptionTreeRefusal, codes as exc_codes};
use norn_expr::{EntityDefinitions, EnvOptions, Type, ZenTypeEnv};
use norn_ir::deontic::{
    ActivationEvent, ActivationKey, DeonticModality as Dm, DeonticRule, RequirementTiming as Rt,
    RetriggerPolicy, RuleByteRange, StructuredRequirement, WithinTiming,
};
use norn_ir::requirement_display::RequirementView;
use norn_ir::{LawException, LawModality as Lm, LawResponse, LawTiming, Lifecycle, ZenExpression};
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const BASE_NORM: &str = r#"{"law":{"lawVersion":"0.1","id":"sales.approve","owner":"policy-board","severity":"error","rationale":"Manager approval within 48 hours over 10000","provenance":{"source":"authoring_sdk"},"scope":{"root":{"kind":"app","id":"sales"},"objectTypes":["commerce.SalesOrder"]},"subject":"commerce.SalesOrder","condition":"self.total > 10000","modality":{"kind":"eventually"},"timing":{"kind":"within","millis":"172800000"},"response":{"kind":"predicate","expression":"self.managerApproved == true"}},"modality":"obligation","authorityId":"sales-board","authorityVersion":"1","source":{"artifactId":"sales.rules","pointer":"/rules/0","bytes":{"start":0,"end":48}}}"#;

fn zen(s: &str) -> ZenExpression {
    ZenExpression(s.into())
}

fn pred(s: &str) -> LawResponse {
    LawResponse::Predicate { expression: zen(s) }
}

#[allow(
    clippy::expect_used,
    reason = "fixed deontic fixtures must parse and lower"
)]
fn obligation() -> DeonticRule {
    serde_json::from_str(BASE_NORM).expect("fix")
}

fn safety_rule() -> DeonticRule {
    let mut r = obligation();
    (r.law.modality, r.law.timing) = (Lm::Always {}, None);
    (r.law.condition, r.law.response) = (Some(zen("true")), pred("true"));
    r
}

#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn law_exc(id: &str, ov: &str, c: &str) -> LawException {
    serde_json::from_value(json!({"id":id,"overrides":ov,"condition":c,"rationale":format!("{id} is exempt"),"source":{"artifactId":"sales.rules","pointer":"/rules/0/law/exceptions"}})).expect("exc")
}

#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn requirement() -> StructuredRequirement {
    let mut norm = safety_rule();
    (norm.law.condition, norm.law.response) = (Some(zen("input.active")), pred("input.quantity >= 0.00"));
    let wording = serde_json::from_str(include_str!("../../../fixtures/wording/locales.json")).expect("l");
    StructuredRequirement { norm, timing: Rt::SameCommit, wording }
}

#[rustfmt::skip]
fn deadline(cancel: norn_ir::v2::core::CoreProgram) -> StructuredRequirement {
    let mut r = requirement();
    r.norm.law.modality = Lm::Eventually {};
    r.norm.law.timing = Some(LawTiming::Within { millis: "2592000000".into() });
    (r.norm.law.condition, r.norm.law.response) = (None, pred("input.active"));
    r.timing = Rt::Within(WithinTiming { trigger: "post".into(), retrigger: RetriggerPolicy::KeepFirst, cancel: Some(cancel), accountable: "receivables".into(), calendar: None });
    for w in r.wording.0.values_mut() { w.terms.within = Some("within".into()); }
    r
}

#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn req_env(quantity: Type) -> ZenTypeEnv {
    let i = BTreeMap::from([("active".into(), Type::Bool), ("quantity".into(), quantity)]);
    ZenTypeEnv::from_artifact_set(&EntityDefinitions::default(), EnvOptions::default()).expect("e").bind_input(i).expect("i")
}

#[allow(
    clippy::expect_used,
    reason = "fixed deontic fixtures must parse and lower"
)]
fn patch_req(base: &Value, ptr: &str, val: Value) -> StructuredRequirement {
    let mut w = base.clone();
    if let Some(slot) = w.pointer_mut(ptr) {
        *slot = val;
    } else {
        let (par, key) = ptr.rsplit_once('/').expect("ptr");
        w.pointer_mut(par)
            .expect("par")
            .as_object_mut()
            .expect("obj")
            .insert(key.into(), val);
    }
    serde_json::from_value(w).expect("patched")
}

fn view_of(r: &StructuredRequirement, loc: &str) -> RequirementView {
    RequirementView {
        requirement: r.clone(),
        locale: loc.into(),
    }
}

fn hset(n: u64) -> hegel::Settings {
    hegel::Settings::new()
        .test_cases(n)
        .derandomize(true)
        .database(None)
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn lowering_fragment_defeat_source_and_property() {
    let fix = obligation();
    let (always, never, eventually, until) = (Lm::Always {}, Lm::Never {}, Lm::Eventually {}, Lm::Until { predicate: zen("self.ready") });
    let (mm, pm) = (Some(Llr::ModalityMismatch), Some(Llr::Permission));
    let ts = [None, fix.law.timing.clone(), Some(LawTiming::BeforeDeadline { property: "approved_by".into() })];
    for (g, op, ord, tmd) in [
        (Dm::Obligation, always.clone(), None, None), (Dm::Obligation, eventually.clone(), None, None),
        (Dm::Obligation, never.clone(), mm, mm), (Dm::Obligation, until.clone(), mm, mm),
        (Dm::Permission, always.clone(), pm, pm), (Dm::Permission, eventually.clone(), pm, pm),
        (Dm::Permission, never.clone(), pm, pm), (Dm::Permission, until.clone(), pm, pm),
        (Dm::Prohibition, always, mm, mm), (Dm::Prohibition, eventually, mm, mm),
        (Dm::Prohibition, never, None, Some(Llr::ProhibitionTiming)), (Dm::Prohibition, until, mm, mm),
    ] {
        for tm in &ts {
            let mut r = fix.clone();
            (r.modality, r.law.modality, r.law.timing) = (g, op.clone(), tm.clone());
            let is_t = r.law.timing.is_some();
            let exp = LoweredDeonticLaw { law: r.law.clone(), source: fix.source.clone(), authority_id: "sales-board".into(), authority_version: "1".into() };
            let ro = if is_t { tmd } else { ord };
            let rp = ro.or_else(|| (is_t || op == Lm::Eventually {}).then_some(Llr::UnsupportedProofFragment));
            assert_eq!(lower_deontic_law(&r), ro.map_or_else(|| Ok(exp.clone()), Err));
            assert_eq!(lower_theorem_candidate(&r), rp.map_or(Ok(exp), Err));
        }
    }
    let exc = law_exc("emergency", "sales.approve", "self.emergency == true");
    for (pr, or, ol, rk) in [
        (true, false, false, Llr::Defeasible), (false, true, false, Llr::Defeasible),
        (false, false, true, Llr::Defeasible), (true, true, false, Llr::Defeasible),
        (true, false, true, Llr::Defeasible), (false, true, true, Llr::ExceptionHome),
        (true, true, true, Llr::ExceptionHome),
    ] {
        let mut r = fix.clone();
        if pr { r.defeated_by.push("sales.emergency".into()); }
        if or { r.exceptions.push(exc.clone()); }
        if ol { r.law.exceptions.push(exc.clone()); }
        assert_eq!(lower_deontic_law(&r), Err(rk));
    }
    for (ptr, ok) in [("", true), ("/rules/~0~1", true), ("/rules/0", true), ("/rules/~2", false), ("/rules/~", false), ("rules/0", false)] {
        for (start, end) in [(0, 48), (48, 48), (49, 48)] {
            let mut r = fix.clone();
            (r.source.pointer, r.source.bytes) = (ptr.into(), Some(RuleByteRange { start, end }));
            let out = lower_deontic_law(&r);
            if ok && start <= end { assert_eq!(out.expect("ok").source, r.source); } else { assert_eq!(out, Err(Llr::InvalidSource)); }
        }
    }
    let mut w = serde_json::to_value(&fix).expect("w");
    w["implicitOverride"] = json!(true);
    assert!(serde_json::from_value::<DeonticRule>(w).is_err());

    hegel::Hegel::new(|tc| {
        let segs = tc.draw(gs::vecs(gs::from_regex("[a-z~/]{0,12}")).max_size(7));
        let thr = tc.draw(gs::integers::<u32>().max_value(99_999));
        let mut r = obligation();
        r.source.pointer = segs.iter().fold(String::new(), |mut p, s| {
            p.push('/');
            p.push_str(&s.replace('~', "~0").replace('/', "~1"));
            p
        });
        r.law.condition = Some(zen(&format!("self.total > {thr}")));
        let lo = lower_deontic_law(&r).expect("lo");
        assert_eq!((lo.law, lo.source, lo.authority_id, lo.authority_version), (r.law.clone(), r.source.clone(), r.authority_id.clone(), r.authority_version.clone()));
        r.source.pointer.push_str("/~2");
        assert_eq!(lower_deontic_law(&r), Err(Llr::InvalidSource));
    })
    .settings(hset(64))
    .run();
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, reason = "fixed deontic fixtures must parse and lower")]
fn within_refusals_activation_exception_homes_and_defeasible_proof() {
    let within_req = || deadline(serde_json::from_str(include_str!("fixtures/cancel-negative-quantity.json")).expect("cancel predicate"));
    let env = req_env(Type::Integer);
    let ok = within_req();
    check_requirement(&ok, &env).expect("ok");
    assert_eq!(check_requirement(&ok, &req_env(Type::Number)), Err(R::PredicateType));
    let ww = serde_json::to_value(&ok).expect("w");
    let program = &ww["timing"]["within"]["cancel"];
    let source = json!({"artifactId":"model","pointer":"/assumptions/0"});
    let premise = json!({"kind":"assumption","program":program,"source":source});
    let typed: norn_ir::TheoremPremise = serde_json::from_value(premise.clone()).expect("Core premise");
    assert_eq!(serde_json::to_value(typed).expect("encode"),premise);
    for legacy in [
        json!({"kind":"assumption","expression":"true","source":source}),
        json!({"kind":"assumption","program":"true","source":source}),
        json!({"kind":"assumption","program":program,"expression":"true","source":source}),
    ] { assert!(serde_json::from_value::<norn_ir::TheoremPremise>(legacy).is_err()); }
    for (version, valid) in [("norn.theorem-input/0.1",false),("norn.theorem-input/0.2",true)] {
        assert_eq!(serde_json::from_value::<norn_ir::TheoremInputSchemaVersion>(json!(version)).is_ok(),valid);
    }
    assert_eq!((&ww["timing"]["within"]["retrigger"], serde_json::from_value::<StructuredRequirement>(ww.clone()).expect("rt")), (&json!("keep_first"), ok.clone()));
    assert!(render_requirement(&view_of(&ok, "en")).expect("r").remove(4).text.contains("2592000000 ms; post"));
    assert_eq!((lower_requirement(&ok), lower_theorem_candidate(&ok.norm), lower_requirement(&requirement()).is_ok()), (Err(Llr::ActivationTiming), Err(Llr::UnsupportedProofFragment), true));
    let mut ms = within_req();
    if let Some(w) = ms.wording.0.values_mut().last() { w.terms.within = None; }
    assert_eq!((check_requirement(&ms, &env), render_requirement(&view_of(&ms, "en")).err()), (Err(R::Wording("law.wording.incomplete_locale")), Some("law.wording.incomplete_locale")));

    for invalid in [json!("input.quantity < 0"), Value::Null] {
        let mut malformed = ww.clone();
        malformed["timing"]["within"]["cancel"] = invalid;
        assert!(serde_json::from_value::<StructuredRequirement>(malformed).is_err());
    }
    let max_w = patch_req(&ww, "/norm/law/timing/millis", json!(norn_checker::deontic::MAX_WITHIN_MILLIS.to_string()));
    check_requirement(&max_w, &env).expect("max");
    let mut untimed = ok;
    untimed.norm.law.timing = None;
    assert_eq!(check_requirement(&untimed, &env), Err(R::UnsupportedTiming));
    let cases: [(&str, Value, &str); 24] = serde_json::from_str(include_str!("fixtures/deadline-refusals.json")).expect("deadline refusals");
    for (ptr, val, name) in cases {
        let expected = match name {
            "InvalidBinding" => R::InvalidBinding,
            "InvalidDuration" => R::InvalidDuration,
            "ModalityMismatch" => R::ModalityMismatch,
            "PredicateType" => R::PredicateType,
            "UnsupportedActivation" => R::UnsupportedActivation,
            "UnsupportedCalendar" => R::UnsupportedCalendar,
            "UnsupportedResponse" => R::UnsupportedResponse,
            "UnsupportedTiming" => R::UnsupportedTiming,
            _ => panic!("unknown refusal {name}"),
        };
        assert_eq!(check_requirement(&patch_req(&ww, ptr, val), &env), Err(expected), "{ptr}");
    }

    let key = ActivationKey { law_id: "a:b".into(), law_digest: "0".repeat(64), origin: "billing.app".into(), subject_id: "c".into(), trigger_seq: 7 };
    let id = key.id().expect("id");
    assert_eq!((id.len(), key.id().expect("id")), (64, id.clone()));
    assert_ne!(ActivationKey { law_id: "a".into(), subject_id: "b:c".into(), ..key.clone() }.id().expect("i"), id);
    assert_ne!(ActivationKey { origin: "other.app".into(), ..key }.id().expect("i"), id);
    let mut ev = json!({"kind":"retrigger_ignored","activationId":id,"atSeq":8});
    assert!(serde_json::from_value::<ActivationEvent>(ev.clone()).is_ok());
    ev["silentPass"] = json!(true);
    assert!(serde_json::from_value::<ActivationEvent>(ev).is_err());

    let mut rule = obligation();
    rule.law.exceptions.push(law_exc("emergency", "sales.approve", "self.emergency == true"));
    assert_eq!((lower_deontic_law(&rule), exception_home(&rule)), (Err(Llr::Defeasible), Some(rule.law.exceptions.as_slice())));
    rule.exceptions.push(law_exc("emergency", "sales.approve", "self.emergency == true"));
    assert_eq!((lower_deontic_law(&rule), exception_home(&rule)), (Err(Llr::ExceptionHome), None));

    let env = req_env(Type::Number);
    let mut r = requirement();
    let lid = r.norm.law.id.clone();
    r.norm.law.exceptions.push(law_exc("idle", &lid, "input.active == false"));
    assert_eq!(check_requirement(&r, &env), Ok(()));
    r.norm.exceptions.push(law_exc("idle", &lid, "input.active == false"));
    let r2 = check_requirement(&r, &env).expect_err("2");
    assert_eq!((r2, r2.code()), (R::ExceptionHome, exc_codes::TWO_HOMES));
    assert!(view_of(&r, "ar").slots().is_err());
    r.norm.exceptions.clear();
    let mut inv = r.clone();
    inv.norm.law.response = LawResponse::Invariant { object_type: "example.Type".into(), invariant_id: "nonnegative".into() };
    let ri = check_requirement(&inv, &env).expect_err("i");
    assert_eq!((ri, ri.code()), (R::ExceptionResponse, exc_codes::UNSUPPORTED_RESPONSE));
    inv.norm.exceptions = std::mem::take(&mut inv.norm.law.exceptions);
    assert_eq!(check_requirement(&inv, &env), Err(R::ExceptionResponse));
    inv.norm.exceptions.clear();
    assert_eq!(check_requirement(&inv, &env), Ok(()));
    r.norm.law.exceptions[0].overrides = "missing".into();
    let rd = check_requirement(&r, &env).expect_err("d");
    assert_eq!((rd, rd.code()), (R::ExceptionTree(ExceptionTreeRefusal::DanglingOverride(0)), exc_codes::DANGLING_OVERRIDE));
    (r.norm.law.exceptions[0].overrides, r.norm.law.exceptions[0].condition) = (lid, zen("input.quantity"));
    assert_eq!(check_requirement(&r, &env), Err(R::PredicateType));

    let env = req_env(Type::Integer);
    let mut def = within_req();
    let dlid = def.norm.law.id.clone();
    def.norm.law.exceptions.push(law_exc("exempt", &dlid, "input.active"));
    assert_eq!(check_requirement(&def, &env), Err(R::UnsupportedActivation));
    let chart = |pay: bool| -> Lifecycle {
        let mut ts = vec![ir::transition("post", &["draft"], "posted"), ir::transition("write_off", &["posted"], "written_off")];
        if pay { ts.push(ir::transition("pay", &["posted"], "paid")); }
        serde_json::from_value(json!({"property":"status","initial":["draft"],"terminal":["paid","written_off"],"endings":[{"state":"paid","outcome":"completed"},{"state":"written_off","outcome":"cancelled"}],"transitions":ts})).expect("lc")
    };
    let st: Vec<String> = ["draft", "posted", "paid", "written_off"].map(str::to_owned).to_vec();
    check_defeasible_requirement(&def, &env, &chart(true), &st).expect("ok");
    let refd = check_defeasible_requirement(&def, &env, &chart(false), &st).expect_err("dead");
    assert_eq!(refd.code(), "lifecycle.soundness.cancellation_dead_end");
    let Dwr::CancellationDeadEnd(fail) = refd else { panic!("dead") };
    assert_eq!((fail.states, fail.unreachable), (vec!["posted".to_owned()], vec!["posted".to_owned()]));
    let mut cond = def.clone();
    cond.norm.law.condition = Some(zen("input.active"));
    assert_eq!(check_defeasible_requirement(&cond, &env, &chart(true), &st), Err(Dwr::Requirement(R::UnsupportedActivation)));
    let mut unb = def;
    if let Rt::Within(w) = &mut unb.timing { w.trigger = "settle".into(); }
    assert_eq!(check_defeasible_requirement(&unb, &env, &chart(true), &st), Err(Dwr::Requirement(R::InvalidBinding)));
    check_defeasible_requirement(&within_req(), &env, &chart(false), &st).expect("no exc");
}
