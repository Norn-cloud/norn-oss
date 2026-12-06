//! Regression checks for conservative normative lowering, structured requirements, and admission.

use crate::checker_fixture::{assert_code, check_set};
use crate::ir_fixture as ir;
use norn_checker::deontic::{
    DefeasibleWithinRefusal as Dwr, LawLoweringRefusal as Llr, LoweredDeonticLaw, NORMATIVE_SLOT,
    RequirementRefusal as R, check_defeasible_requirement, check_requirement, exception_home,
    lower_declared_order, lower_deontic_law, lower_requirement, lower_theorem_candidate,
    render_requirement,
};
use norn_checker::law_exceptions::{ExceptionTreeRefusal, codes as exc_codes};
use norn_checker::norm_precedence::{ConstitutionLayer, GroundedNorm, check_norm_precedence};
use norn_expr::{EntityDefinitions, EnvOptions, Type, ZenTypeEnv, schema::Schema};
use norn_ir::deontic::{
    ActivationEvent, ActivationKey, DeonticModality as Dm, DeonticRule, RequirementTiming as Rt,
    RequirementWording, RetriggerPolicy, RuleByteRange, RuleException, StructuredRequirement,
    TextDirection, WithinTiming,
};
use norn_ir::requirement_display::RequirementView;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LawException, LawModality as Lm, LawResponse, LawRoot,
    LawStateScope, LawTiming, Lifecycle, ZenExpression,
};
use norn_testkit::hegel::{self, Generator, generators as gs};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const BASE_NORM: &str = r#"{"law":{"lawVersion":"0.1","id":"sales.approve","owner":"policy-board","severity":"error","rationale":"Manager approval within 48 hours over 10000","provenance":{"source":"authoring_sdk"},"scope":{"root":{"kind":"app","id":"sales"},"objectTypes":["commerce.SalesOrder"]},"subject":"commerce.SalesOrder","condition":"self.total > 10000","modality":{"kind":"eventually"},"timing":{"kind":"within","millis":"172800000"},"response":{"kind":"predicate","expression":"self.managerApproved == true"}},"modality":"obligation","authorityId":"sales-board","authorityVersion":"1","source":{"artifactId":"sales.rules","pointer":"/rules/0","bytes":{"start":0,"end":48}}}"#;

#[allow(
    clippy::expect_used,
    reason = "fixed deontic fixtures must parse and lower"
)]
fn j(s: &str) -> Value {
    serde_json::from_str(s).expect("json")
}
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
fn rule_exc(id: &str, ov: &str, c: &str, s: &norn_ir::deontic::RuleSourceSpan) -> RuleException {
    RuleException { id: id.into(), overrides: ov.into(), rationale: id.into(), condition: zen(c), source: s.clone() }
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
fn within_req() -> StructuredRequirement {
    let mut r = requirement();
    r.norm.law.modality = Lm::Eventually {};
    r.norm.law.timing = Some(LawTiming::Within { millis: "2592000000".into() });
    (r.norm.law.condition, r.norm.law.response) = (None, pred("input.active"));
    r.timing = Rt::Within(WithinTiming { trigger: "post".into(), retrigger: RetriggerPolicy::KeepFirst, cancel: Some(zen("input.quantity < 0")), accountable: "receivables".into(), calendar: None });
    for w in r.wording.0.values_mut() { w.terms.within = Some("within".into()); }
    r
}
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn req_env() -> ZenTypeEnv {
    let i = BTreeMap::from([("active".into(), Type::Bool), ("quantity".into(), Type::Number)]);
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
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn structured_safety_fragment_and_nested_bindings() {
    let env = req_env();
    for g in [Dm::Obligation, Dm::Permission, Dm::Prohibition] {
        for t in [Rt::SameCommit, Rt::EveryCommittedState] {
            let mut r = requirement();
            r.norm.modality = g;
            r.norm.law.modality = if g == Dm::Prohibition { Lm::Never {} } else { Lm::Always {} };
            r.timing = t;
            check_requirement(&r, &env).expect("ok");
            assert_eq!(serde_json::from_str::<StructuredRequirement>(&serde_json::to_string(&r).expect("w")).expect("rt"), r);
            if g == Dm::Permission { assert_eq!(lower_deontic_law(&r.norm), Err(Llr::Permission)); }
            let gn = GroundedNorm { id: r.norm.law.id, modality: r.norm.modality, authority: (r.norm.authority_id, r.norm.authority_version), authority_level: Some(1), enacted: 0, applicable: BTreeSet::from([0, 1]), excepted: BTreeSet::from([1]) };
            let o = norn_checker::consistency::RuleOrigin { artifact_id: Some(r.norm.source.artifact_id), pointer: r.norm.source.pointer };
            let ctx = check_norm_precedence(&[gn], &[o], &[ConstitutionLayer::Company], &[], &BTreeSet::new(), 2, 100).expect("p");
            assert_eq!((ctx[0].obligations.is_empty(), ctx[1].survivors.is_empty()), (g != Dm::Obligation, true));
        }
    }
    let rw = serde_json::to_value(requirement()).expect("w");
    for (ptr, val, exp) in [
        ("/norm/law/scope/root", j(r#"{"kind":"pack","id":"toy.unknown"}"#), R::InvalidBinding),
        ("/norm/law/modality", j(r#"{"kind":"eventually"}"#), R::UnsupportedTiming),
        ("/norm/law/modality", j(r#"{"kind":"until","predicate":"true"}"#), R::UnsupportedTiming),
        ("/norm/modality", json!("prohibition"), R::ModalityMismatch),
        ("/norm/law/condition", json!("input.quantity"), R::PredicateType),
        ("/norm/law/condition", json!("input.missing == 1"), R::PredicateType),
        ("/norm/law/condition", json!("input.quantity == 'kg'"), R::PredicateType),
        ("/norm/law/response", j(r#"{"kind":"action","artifactId":"future.action"}"#), R::UnsupportedResponse),
    ] {
        assert_eq!(check_requirement(&patch_req(&rw, ptr, val), &env), Err(exp), "{ptr}");
    }
    let mut r_ar = requirement();
    r_ar.wording.0.get_mut("ar").expect("ar").response.clear();
    assert_eq!(check_requirement(&r_ar, &env), Err(R::Wording("law.wording.incomplete_locale")));
    let tm = patch_req(&rw, "/norm/law/timing", j(r#"{"kind":"within","millis":"1"}"#));
    assert_eq!(check_requirement(&tm, &env).expect_err("d").code(), "law.validation.unsupported_temporal");

    let mut ns = requirement();
    let (src, id) = (ns.norm.source.clone(), ns.norm.law.id.clone());
    ns.norm.exceptions.push(rule_exc("exception", &id, "input.active", &src));
    ns.norm.law.response = LawResponse::Invariant { object_type: "example.Type".into(), invariant_id: "nonnegative".into() };
    ns.norm.law.scope.commitments.push("example.Commitment".into());
    ns.norm.defeated_by.push("preferred.norm".into());
    ns.norm.law.scope.lifecycle_states.push(LawStateScope { object_type: "example.Type".into(), property: "status".into(), states: vec!["posted".into()] });
    let nw = serde_json::to_value(ns).expect("w");
    let exc = nw.pointer("/norm/exceptions/0").expect("e");
    for (ptr, val) in [
        ("/norm/exceptions", json!([exc, exc])), ("/norm/law/owner", json!("")), ("/norm/law/scope/root/id", json!("")),
        ("/norm/law/scope/objectTypes/0", json!(" ")), ("/norm/exceptions/0/id", json!("")),
        ("/norm/exceptions/0/source/pointer", json!("/~2")), ("/norm/exceptions/0/source/artifactId", json!("")),
        ("/norm/law/response/objectType", json!("")), ("/norm/law/response/invariantId", json!(" ")),
        ("/norm/law/scope/commitments/0", json!("")), ("/norm/defeatedBy/0", json!("")),
        ("/norm/law/scope/lifecycleStates/0/property", json!("")), ("/norm/law/scope/lifecycleStates/0/states", json!([])),
    ] {
        let inv = patch_req(&nw, ptr, val);
        assert_eq!(check_requirement(&inv, &env), Err(R::InvalidBinding), "{ptr}");
        if ptr == "/norm/exceptions" { assert!(view_of(&inv, "ar").slots().is_err()); }
    }
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn core_physics_bilingual_views_wording_and_round_trip() {
    let corpus = include_str!("../../../docs/platform/structured-physics.tsv");
    assert_eq!(corpus.lines().count(), 8);
    let mut flds = BTreeMap::new();
    for n in "external loss available held funded".split_whitespace() { flds.insert(n.into(), Type::Number); }
    for n in "committed ledgerCommitted proposed wasTerminal terminal custodyChanged ownershipTransfer correctionCommitted consumed produced recorded open custodyRecorded edited deleted linked inverse".split_whitespace() { flds.insert(n.into(), Type::Bool); }
    for n in ["ownerBefore", "ownerAfter"] { flds.insert(n.into(), Type::text()); }
    for n in ["inputs", "outputs"] { flds.insert(n.into(), Type::List(Box::new(Type::Number))); }
    let env = ZenTypeEnv::from_artifact_set(&EntityDefinitions::default(), EnvOptions::default()).expect("e").bind_input(flds).expect("i");

    for row in corpus.lines() {
        let [id, sc_e, sc_a, cp_e, cp_a, expr, en, ar, pr, wh_e, wh_a, cond]: [&str; 12] = row.split('\t').collect::<Vec<_>>().try_into().expect("12");
        let prohib: bool = pr.parse().expect("b");
        let mut r = requirement();
        (r.norm.law.id, r.norm.law.condition, r.norm.law.rationale) = (format!("core.{id}"), Some(zen(cond)), en.into());
        (r.norm.authority_id, r.norm.source.artifact_id, r.norm.source.pointer, r.norm.source.bytes) = ("core.physics".into(), "core.physics.conformance".into(), format!("/requirements/{id}"), None);
        r.norm.law.subject = "conformance.RequirementContext".into();
        (r.norm.law.scope.object_types, r.norm.law.scope.root, r.norm.law.response) = (vec![r.norm.law.subject.clone()], LawRoot::App("physics-conformance".into()), pred(expr));
        if prohib { (r.norm.modality, r.norm.law.modality) = (Dm::Prohibition, Lm::Never {}); }
        if prohib || id == "commitment" { r.timing = Rt::EveryCommittedState; }
        for (tag, sc, cp, rs, ac) in [("en", sc_e, cp_e, en, wh_e), ("ar", sc_a, cp_a, ar, wh_a)] {
            let w = r.wording.0.get_mut(tag).expect("l");
            (w.scope, w.component, w.response, w.activation) = (sc.into(), cp.into(), rs.into(), ac.into());
        }
        assert!(r.norm.law.id != "core.history" || cond == "true");
        check_requirement(&r, &env).expect("corpus");
        let mut ids = Vec::new();
        for loc in ["en", "ar"] {
            let v = view_of(&r, loc);
            let sl = v.slots().expect("sl");
            assert!(sl.iter().any(|s| s.text.contains(expr)) && sl[1].id.ends_with("/condition") && sl[1].text.contains(cond));
            assert!(sl.iter().find(|s| s.id.ends_with("/response")).expect("r").text.contains(if loc == "ar" { ar } else { en }));
            assert!(sl.iter().all(|s| s.id.starts_with(&r.norm.law.id)) && v.direction().expect("d") == if loc == "ar" { "rtl" } else { "ltr" });
            ids.push(sl.iter().map(|s| s.id.clone()).collect::<Vec<_>>());
            assert_eq!(serde_json::from_str::<RequirementView>(&serde_json::to_string(&v).expect("w")).expect("rt"), v);
        }
        assert_eq!(ids[0], ids[1]);
        r.norm.law.condition = Some(zen("input.ownerBefore == 'x\u{2069}'"));
        check_requirement(&r, &env).expect("bidi");
        let mut v = view_of(&r, "ar");
        let act = v.slots().expect("e").into_iter().find(|s| s.id.ends_with("/condition")).expect("a");
        assert!(act.text.contains("\\u{2069}") && act.text.matches('\u{2069}').count() == 1);
        v.requirement.norm.law.modality = Lm::Eventually {};
        assert_eq!(v.slots(), Err("law.validation.unsupported_temporal"));
    }
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn requirement_wording_locales_validate_and_preserve_the_norm() {
    let mut r = requirement();
    r.wording.0.extend(serde_json::from_str::<RequirementWording>(include_str!("../../../fixtures/wording/french.json")).expect("fr").0);
    check_requirement(&r, &req_env()).expect("fr");
    let mut v = view_of(&r, "fr");
    let sl = v.slots().expect("fr");
    assert_eq!((sl[3].text.as_str(), sl[0].label.as_str(), v.direction(), &v.requirement.norm), ("doit", "Portée", Ok("ltr"), &r.norm));
    v.locale = "FR".into();
    assert_eq!(v.slots().expect("c"), sl);
    v.locale = "fr-CA".into();
    assert_eq!((v.slots(), v.direction()), (Err("law.wording.unknown_locale"), Err("law.wording.unknown_locale")));
    v.locale = "fr".into();
    v.requirement.wording.0.get_mut("fr").expect("f").direction = TextDirection::Rtl;
    assert_eq!(v.direction(), Ok("rtl"));

    let mut inc = requirement();
    inc.wording.0.get_mut("ar").expect("a").response.clear();
    assert_eq!((check_requirement(&inc, &req_env()).expect_err("i").code(), view_of(&inc, "en").slots()), ("law.wording.incomplete_locale", Err("law.wording.incomplete_locale")));
    let wire = j(include_str!("../../../fixtures/wording/locales.json"));
    for ptr in ["/ar", "/ar/labels", "/ar/terms"] {
        for k in wire.pointer(ptr).expect("o").as_object().expect("o").keys() {
            let mut m = wire.clone();
            m.pointer_mut(ptr).expect("o").as_object_mut().expect("o").remove(k);
            assert!(serde_json::from_value::<RequirementWording>(m).expect_err("m").to_string().contains("law.wording.incomplete_locale"));
        }
    }
    let fw = j(include_str!("../../../fixtures/wording/french.json"));
    let ent = fw.get("fr").expect("f");
    for bad in ["en_US", "", "en--US", "en-123456789", "fr-CA-CA", "de-CH-1901-1901", "en-u-ca-gregory-u-nu-latn", "en-x"] { assert!(serde_json::from_value::<RequirementWording>(json!({bad: ent})).is_err()); }
    for good in ["fr", "fr-CA", "zh-Hant-TW", "en-US-u-ca-gregory", "x-demo", "i-klingon"] { assert!(serde_json::from_value::<RequirementWording>(json!({good: ent})).is_ok()); }
    for (a, b) in [("fr", "fr"), ("fr", "FR")] { assert!(serde_json::from_str::<RequirementWording>(&format!("{{\"{a}\":{ent},\"{b}\":{ent}}}")).expect_err("d").to_string().contains("law.wording.duplicate_locale")); }
    for ptr in ["/fr/scope", "/fr/response", "/fr/labels/source", "/fr/terms/permission"] {
        let mut bl = fw.clone();
        *bl.pointer_mut(ptr).expect("t") = json!(" \t\n");
        assert!(serde_json::from_value::<RequirementWording>(bl).expect_err("b").to_string().contains("law.wording.incomplete_locale"));
    }
    let mut pk = requirement();
    pk.norm.law.scope.root = LawRoot::Pack("toy.root".into());
    for e in pk.wording.0.values_mut() { e.terms.pack = Some("pack".into()); }
    for rl in ["en", "ar"] {
        let ok = view_of(&pk, rl);
        assert!(ok.slots().is_ok() && ok.direction().is_ok());
        for ml in ["en", "ar"] {
            for val in [None, Some(" ".into())] {
                let mut vw = ok.clone();
                vw.requirement.wording.0.get_mut(ml).expect("l").terms.pack = val;
                assert_eq!((vw.slots(), vw.direction()), (Err("law.wording.incomplete_locale"), Err("law.wording.incomplete_locale")));
            }
        }
    }
    hegel::Hegel::new(|tc| {
        let txt = tc.draw(gs::text().min_size(1).max_size(60).filter(|s| !s.chars().any(char::is_control)));
        let mut r = requirement();
        let orig = r.norm.clone();
        r.wording.0.get_mut("en").expect("e").response = format!("response {txt}");
        let v = view_of(&r, "en");
        let dec: RequirementView = serde_json::from_str(&serde_json::to_string(&v).expect("w")).expect("rt");
        assert_eq!((&dec.requirement.norm, v.slots()), (&orig, dec.slots()));
    })
    .settings(hset(48))
    .run();
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixed deontic fixtures must parse and lower")]
fn native_order_identities_and_exception_trees() {
    let mut lo = safety_rule();
    let mut hi = lo.clone();
    (hi.law.id, hi.source.pointer, hi.modality, hi.law.modality) = ("sales.block".into(), "/rules/1".into(), Dm::Prohibition, Lm::Never {});
    lo.defeated_by.push(hi.law.id.clone());
    let with_defeat = lower_declared_order(&[lo.clone(), hi.clone()], &Schema::Boolean).expect("l");
    let ls = [ConstitutionLayer::Company; 2];
    assert!(with_defeat.edges == vec![(1, 0)] && check_norm_precedence(&with_defeat.norms, &with_defeat.origins, &ls, &with_defeat.edges, &BTreeSet::new(), with_defeat.contexts, 1000).is_ok());
    lo.defeated_by.clear();
    let unresolved = lower_declared_order(&[lo.clone(), hi.clone()], &Schema::Boolean).expect("t");
    assert!(check_norm_precedence(&unresolved.norms, &unresolved.origins, &ls, &unresolved.edges, &BTreeSet::new(), unresolved.contexts, 1000).is_err());
    lo.exceptions.push(rule_exc("explicit", &lo.law.id, "true", &lo.source));
    let with_exception = lower_declared_order(&[lo.clone(), hi], &Schema::Boolean).expect("e");
    assert_eq!((&with_exception.norms[0].excepted, with_exception.norms[1].excepted.len()), (&with_exception.norms[0].applicable, 0));
    lo.defeated_by.push("missing".into());
    assert!(lower_declared_order(&[lo], &Schema::Boolean).is_err() && lower_declared_order(&[obligation()], &Schema::Boolean).is_err() && lower_declared_order(&[safety_rule()], &Schema::Integer).is_err());

    let base = safety_rule();
    assert!(lower_declared_order(std::slice::from_ref(&base), &Schema::Boolean).is_ok());
    for slot in ["owner", "subject", "root", "types", "long"] {
        let mut b = base.clone();
        match slot { "long" => b.law.id = "x".repeat(257), "owner" => b.law.owner.clear(), "subject" => b.law.subject.clear(), "root" => b.law.scope.root = LawRoot::App(String::new()), _ => b.law.scope.object_types.clear() }
        assert!(lower_declared_order(&[b], &Schema::Boolean).is_err());
    }
    let mut tr = safety_rule();
    tr.law.condition = None;
    let id = tr.law.id.clone();
    tr.law.exceptions = vec![law_exc("a", &id, "true"), law_exc("b", &id, "true")];
    let both_exceptions = lower_declared_order(std::slice::from_ref(&tr), &Schema::Boolean).expect("b");
    assert_eq!(both_exceptions.norms[0].excepted, both_exceptions.norms[0].applicable);
    tr.law.exceptions.push(law_exc("not_a", "a", "true"));
    let countered = lower_declared_order(std::slice::from_ref(&tr), &Schema::Boolean).expect("s");
    assert_eq!(countered.norms[0].excepted, countered.norms[0].applicable);
    tr.law.exceptions.remove(1);
    let restored = lower_declared_order(std::slice::from_ref(&tr), &Schema::Boolean).expect("r");
    assert!(restored.norms[0].excepted.is_empty() && !restored.norms[0].applicable.is_empty());
    let mut dg = tr.clone();
    dg.law.exceptions[1].overrides = "missing".into();
    let mut tw = tr.clone();
    tw.exceptions.push(law_exc("c", &id, "true"));
    (tr.law.exceptions[0].condition, tr.law.exceptions[1].condition) = (zen("false"), zen("1"));
    for bad in [dg, tw, tr] { assert!(lower_declared_order(&[bad], &Schema::Boolean).is_err()); }
}

#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixed fixture shape")]
fn adm_fix() -> (Value, DeonticRule, DeonticRule) {
    let mut w: Vec<Value> = serde_json::from_str(include_str!("../../../fixtures/law-ir/entities.json")).expect("e");
    let mut ent = w.remove(0);
    ent["payload"]["objectType"] = ir::object_type("erpnext.SalesOrder", json!([ir::primitive_property("paid", "boolean")]));
    let mut lo = safety_rule();
    (lo.law.condition, lo.law.subject, lo.law.scope.object_types, lo.law.response) = (None, "erpnext.SalesOrder".into(), vec!["erpnext.SalesOrder".into()], pred("self.paid"));
    (lo.source.artifact_id, lo.source.pointer) = ("erpnext.SalesOrder.entity".into(), "/payload/extensions/norn.normative~11.0.0/0".into());
    let mut hi = lo.clone();
    (hi.law.id, hi.source.pointer, hi.modality, hi.law.modality) = ("sales.block".into(), "/payload/extensions/norn.normative~11.0.0/1".into(), Dm::Prohibition, Lm::Never {});
    (ent, lo, hi)
}
#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixed fixture shape")]
fn run_rules(mut ent: Value, rules: Value, base: &[ArtifactEnvelope]) -> Vec<norn_checker::Diagnostic> {
    ent["payload"]["extensions"] = Value::Object([(NORMATIVE_SLOT.into(), rules)].into_iter().collect());
    check_set(&[serde_json::from_value(ent).expect("a")], base)
}
#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixed fixture shape")]
fn check_layered(ent: Value, base_r: &impl serde::Serialize, hi: &DeonticRule) -> Vec<norn_checker::Diagnostic> {
    let (mut hi, mut inst, mut cand) = (hi.clone(), ent.clone(), ent);
    inst["payload"]["extensions"] = json!({NORMATIVE_SLOT: [base_r]});
    let base: ArtifactEnvelope = serde_json::from_value(inst).expect("b");
    (cand["artifactId"], cand["payload"]["objectType"]["name"]) = (json!("candidate.entity"), json!("candidate.Subject"));
    (hi.source.artifact_id, hi.source.pointer) = ("candidate.entity".into(), "/payload/extensions/norn.normative~11.0.0/0".into());
    cand["dependencies"] = json!([ir::dependency("erpnext.SalesOrder.entity", "entity", "0.1.0")]);
    run_rules(cand, json!([hi]), &[base])
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixed deontic fixtures must parse and lower")]
fn admission_layers_cores_repairs_installation_and_legacy() {
    let (ent, mut lo, mut hi) = adm_fix();
    let run = |rs: &[DeonticRule]| run_rules(ent.clone(), json!(rs), &[]);
    assert_eq!(run(&[]), []);
    let tie = run(&[lo.clone(), hi.clone()]);
    assert!(tie.iter().any(|d| d.message.contains("sales.approve") && d.message.contains("sales.block")));
    assert!(tie.iter().filter(|d| d.is_error()).all(|d| d.message.contains("Canonical attempted/base SHA256:") && d.message.contains("candidate-only relaxation proposals") && d.message.contains("Query budget:")));
    lo.defeated_by.push(hi.law.id.clone());
    assert_eq!(run(&[lo.clone(), hi.clone()]), []);
    hi.defeated_by.push(lo.law.id.clone());
    assert!(run(&[lo.clone(), hi.clone()]).iter().any(norn_checker::Diagnostic::is_error));
    (hi.defeated_by, lo.defeated_by) = (vec![], vec![]);
    lo.exceptions.push(rule_exc("exempt", &lo.law.id, "true", &lo.source));
    assert_eq!(run(&[lo.clone(), hi.clone()]), []);
    let mut ms = lo.clone();
    ms.defeated_by = vec!["missing".into()];
    assert!(run(&[ms]).iter().any(norn_checker::Diagnostic::is_error));
    assert_code(&run(&vec![lo; 65]), "consistency.diagnosis.unknown");

    for sc in ["protected", "higher-wins", "undeclared"] {
        let (e, mut l, mut h) = adm_fix();
        if sc == "protected" { l.defeated_by.push(h.law.id.clone()); l.exceptions.push(rule_exc("masked", &l.law.id, "true", &l.source)); }
        else if sc == "higher-wins" { h.defeated_by.push(l.law.id.clone()); }
        let f = check_layered(e, &l, &h);
        assert!(f.iter().any(|d| d.code.as_str() == "consistency.normative.conflict" && d.message.contains("sales.approve") && d.message.contains("sales.block")));
    }
    let (entity, obligation_rule, prohibition_rule) = adm_fix();
    let mk_n = |n: usize, sp: usize| -> Vec<_> {
        (0..n).map(|i| { let mut r = if (sp == 0 && i.is_multiple_of(2)) || (sp > 0 && i < sp) { obligation_rule.clone() } else { prohibition_rule.clone() }; (r.law.id, r.source.pointer) = (format!("rule-{i}"), format!("/payload/extensions/norn.normative~11.0.0/{i}")); r }).collect()
    };
    let exh = run_rules(entity.clone(), json!(mk_n(32, 0)), &[]);
    assert_code(&exh, "consistency.diagnosis.unknown");
    assert!(exh.iter().all(|d| !d.message.contains("relaxation proposals")));

    let f4 = run_rules(entity, json!(mk_n(4, 2)), &[]);
    for lf in 0..2 {
        for rt in 2..4 {
            let pair = format!("rule-{lf}, rule-{rt}");
            assert_eq!(f4.iter().filter(|d| d.code.as_str() == "consistency.normative.conflict" && d.message.contains(&pair)).count(), 2);
        }
    }
    let laws: Vec<ArtifactEnvelope> = serde_json::from_str(include_str!("../../../fixtures/law-ir/laws.json")).expect("l");
    for sc in ["version", "carrier", "mixed"] {
        let (mut en, rule, _) = adm_fix();
        en["payload"]["extensions"] = json!({if sc == "version" { "norn.normative/2.0.0" } else { NORMATIVE_SLOT }: [rule]});
        if sc == "carrier" { let obj = en["payload"]["objectType"].take(); en["payload"].as_object_mut().expect("p").remove("objectType"); en["payload"]["interface"] = obj; }
        assert_code(&check_set(&[serde_json::from_value(en).expect("c")], if sc == "mixed" { &laws[..1] } else { &[] }), "consistency.diagnosis.unknown");
    }
    let (mut pe, l, h) = adm_fix();
    let msgs = |v: Value| run_rules(v, json!([&l, &h]), &[]).into_iter().map(|d| d.message).collect::<Vec<_>>();
    let orig = msgs(pe.clone());
    assert!(orig == msgs(pe.clone()) && orig.iter().all(|m| m.contains("profile SHA256:")));
    pe["name"] = json!("edited");
    assert_ne!(orig, msgs(pe));

    let (entity, mut first, mut last) = adm_fix();
    let mut middle = first.clone();
    (first.law.id, middle.law.id, last.law.id) = ("A".into(), "B".into(), "C".into());
    (middle.defeated_by, last.defeated_by) = (vec!["A".into(), "B".into()], vec!["B".into()]);
    (middle.source.pointer, last.source.pointer) = ("/payload/extensions/norn.normative~11.0.0/1".into(), "/payload/extensions/norn.normative~11.0.0/2".into());
    let rep = run_rules(entity, json!([first, middle, last]), &[]);
    assert!(rep.iter().all(|d| d.code.as_str() != "consistency.diagnosis.unknown") && rep.iter().any(|d| d.message.contains(r#"[["A", "B"], ["B", "C"]]"#)));

    let (e, _, _) = adm_fix();
    let mut oth = e.clone();
    oth["artifactId"] = json!("other.entity");
    assert_code(&check_set(&[serde_json::from_value(oth).expect("c")], &[serde_json::from_value(e).expect("i")]), "object_type.validation.shadows_base");

    let (mut ie, mut il, ih) = adm_fix();
    il.defeated_by.push(ih.law.id.clone());
    ie["payload"]["extensions"] = json!({NORMATIVE_SLOT: [il, ih]});
    let inst: ArtifactEnvelope = serde_json::from_value(ie).expect("i");
    assert!(check_set(std::slice::from_ref(&inst), &[]).is_empty() && check_set(&[], std::slice::from_ref(&inst)).is_empty());
    let (mut ur, mut rp, ih2) = adm_fix();
    (ur["artifactId"], ur["payload"]["objectType"]["name"]) = (json!("unrelated.entity"), json!("unrelated.Subject"));
    assert_eq!(check_set(&[serde_json::from_value(ur).expect("u")], std::slice::from_ref(&inst)), []);
    (rp.defeated_by, rp.source.artifact_id) = (vec![ih2.law.id], "candidate.entity".into());
    let mut cd = serde_json::to_value(&inst).expect("w");
    (cd["artifactId"], cd["payload"]["objectType"]["name"]) = (json!("candidate.entity"), json!("candidate.Subject"));
    cd["dependencies"] = json!([{"artifactId":inst.artifact_id,"version":inst.version,"kind":"entity","required":true}]);
    let refusal = run_rules(cd.clone(), json!([&rp]), std::slice::from_ref(&inst));
    assert_eq!((refusal.len(), refusal[0].code.as_str(), refusal[0].message.split_once(" Canonical attempted/base SHA256:").expect("p").0), (1, "consistency.diagnosis.unknown", "Normative admission refused: Expression(\"invalid normative source or binding\"). Limits: 64 declarations, 256 contexts, 8192 evaluations, 4096 diagnosis queries."));
    rp.law.id = "sales.candidate".into();
    let f2 = run_rules(cd, json!([&rp]), std::slice::from_ref(&inst));
    assert!(!f2.is_empty() && f2.iter().all(|d| d.code.as_str() == "consistency.normative.conflict"));

    for (eb, re) in [(false, false), (false, true), (true, false), (true, true)] {
        let (e, mut l, mut h) = adm_fix();
        let n = if eb { &mut l } else { &mut h };
        let id = n.law.id.clone();
        n.law.exceptions.push(law_exc("narrow", &id, "true"));
        if re { n.law.exceptions.push(law_exc("unless_paid", "narrow", "self.paid")); n.law.exceptions.push(law_exc("unless_unpaid", "narrow", "self.paid == false")); }
        let errs: Vec<_> = check_layered(e, &l, &h).into_iter().filter(norn_checker::Diagnostic::is_error).collect();
        assert!(errs.iter().all(|d| d.code.as_str() == "consistency.normative.conflict") && errs.is_empty() != re);
    }
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixed deontic fixtures must parse and lower")]
fn legacy_exceptions_match_explicit_rules_and_refuse_malformed_input() {
    let (legacy_entity, lower_rule, higher_rule) = adm_fix();
    let leg = |c: &str| { let mut rs = json!([lower_rule.clone(), higher_rule.clone()]); rs[0]["exceptions"] = json!([{"id":"exempt","condition":c,"source":lower_rule.source.clone()}]); rs };
    assert!(run_rules(legacy_entity.clone(), leg("true"), &[]).is_empty() && run_rules(legacy_entity.clone(), leg("false"), &[]).iter().any(norn_checker::Diagnostic::is_error));
    let mut pt = leg("true");
    pt[0]["exceptions"][0]["overrides"] = json!(lower_rule.law.id.clone());
    assert!(run_rules(legacy_entity, pt, &[]).iter().any(norn_checker::Diagnostic::is_error));
    let codes = |br: Value| {
        let (en, _, hi) = adm_fix();
        let f = check_layered(en, &br, &hi);
        let mut cs: Vec<_> = f.iter().map(|d| d.code.as_str().to_owned()).collect();
        cs.sort();
        (f.iter().any(|d| d.message.contains("Normative admission refused")), cs)
    };
    for c in ["true", "false"] {
        let mut fl = serde_json::to_value(&lower_rule).expect("r");
        fl["exceptions"] = json!([{"id":"exempt","condition":c,"source":lower_rule.source.clone()}]);
        let mut tr = fl.clone();
        (tr["exceptions"][0]["overrides"], tr["exceptions"][0]["rationale"]) = (json!(lower_rule.law.id.clone()), json!(norn_checker::deontic::LEGACY_EXCEPTION_RATIONALE));
        let (rf, lg) = codes(fl);
        assert!(!rf && lg == codes(tr).1);
    }
    let mut malformed_legacy = serde_json::to_value(&lower_rule).expect("r");
    malformed_legacy["exceptions"] = json!([{"id":"exempt","condition":"true","source":lower_rule.source,"overrides":lower_rule.law.id}]);
    assert!(codes(malformed_legacy).0);
}

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, reason = "fixed deontic fixtures must parse and lower")]
fn within_refusals_activation_exception_homes_and_defeasible_proof() {
    let env = req_env();
    let ok = within_req();
    check_requirement(&ok, &env).expect("ok");
    let ww = serde_json::to_value(&ok).expect("w");
    assert_eq!((&ww["timing"]["within"]["retrigger"], serde_json::from_value::<StructuredRequirement>(ww.clone()).expect("rt")), (&json!("keep_first"), ok.clone()));
    assert!(render_requirement(&view_of(&ok, "en")).expect("r").remove(4).text.contains("2592000000 ms; post"));
    assert_eq!((lower_requirement(&ok), lower_theorem_candidate(&ok.norm), lower_requirement(&requirement()).is_ok()), (Err(Llr::ActivationTiming), Err(Llr::UnsupportedProofFragment), true));
    let mut ms = within_req();
    if let Some(w) = ms.wording.0.values_mut().last() { w.terms.within = None; }
    assert_eq!((check_requirement(&ms, &env), render_requirement(&view_of(&ms, "en")).err()), (Err(R::Wording("law.wording.incomplete_locale")), Some("law.wording.incomplete_locale")));

    let max_w = patch_req(&ww, "/norm/law/timing/millis", json!(norn_checker::deontic::MAX_WITHIN_MILLIS.to_string()));
    check_requirement(&max_w, &env).expect("max");
    let mut untimed = ok;
    untimed.norm.law.timing = None;
    assert_eq!(check_requirement(&untimed, &env), Err(R::UnsupportedTiming));
    let same_t = serde_json::to_value(Rt::SameCommit).expect("st");
    for (ptr, val, exp) in [
        ("/norm/law/timing/millis", json!("9223372036854775809"), R::InvalidDuration),
        ("/norm/law/timing/millis", json!(u64::MAX.to_string()), R::InvalidDuration),
        ("/norm/law/timing/millis", json!("0"), R::InvalidDuration),
        ("/norm/law/timing/millis", json!("030"), R::InvalidDuration),
        ("/norm/law/timing/millis", json!("18446744073709551616"), R::InvalidDuration),
        ("/norm/modality", json!("prohibition"), R::ModalityMismatch),
        ("/norm/modality", json!("permission"), R::ModalityMismatch),
        ("/norm/exceptions", j(r#"[{"id":"w","overrides":"sales.approve","rationale":"w","condition":"input.active","source":{"artifactId":"sales.rules","pointer":"/rules/0"}}]"#), R::UnsupportedActivation),
        ("/norm/law/scope/lifecycleStates", j(r#"[{"objectType":"commerce.SalesOrder","property":"status","states":["posted"]}]"#), R::UnsupportedActivation),
        ("/norm/law/scope/commitments", j(r#"["billing"]"#), R::UnsupportedActivation),
        ("/norm/law/condition", json!("input.active"), R::UnsupportedActivation),
        ("/norm/defeatedBy", j(r#"["other"]"#), R::UnsupportedActivation),
        ("/norm/law/response", j(r#"{"kind":"action","artifactId":"pay"}"#), R::UnsupportedResponse),
        ("/norm/law/response", j(r#"{"kind":"transition","objectType":"t","property":"status","transitionId":"pay"}"#), R::UnsupportedResponse),
        ("/norm/law/response", j(r#"{"kind":"invariant","objectType":"t","invariantId":"i"}"#), R::UnsupportedResponse),
        ("/norm/law/modality", j(r#"{"kind":"always"}"#), R::UnsupportedTiming),
        ("/timing", same_t, R::UnsupportedTiming),
        ("/timing/within/calendar", j(r#"{"id":"c","version":"1"}"#), R::UnsupportedCalendar),
        ("/timing/within/trigger", json!(" "), R::InvalidBinding),
        ("/timing/within/accountable", json!(""), R::InvalidBinding),
        ("/timing/within/cancel", json!("input.quantity"), R::PredicateType),
    ] {
        assert_eq!(check_requirement(&patch_req(&ww, ptr, val), &env), Err(exp), "{ptr}");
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

#[test]
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fixed deontic fixtures must parse and lower")]
fn p2p_claim_invoice_norms_admit_and_refuse_closed_fragment() {
    let reg = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry");
    let (core, rea) = (reg.join("core/artifacts"), reg.join("packs/rea/artifacts"));
    let base: Vec<ArtifactEnvelope> = ["Agent", "AgentRole", "Resource", "Commitment", "Hold", "EconomicEvent", "LedgerEffect", "Claim", "HoldableResource", "ValuedEvent", "ValuedLedgerEffect", "ReversibleEvent"]
        .map(|i| rea.join(format!("core.{i}.interface.json"))).into_iter()
        .chain(["core.EconomicEvent.reversal_matches_original.law.json", "core.Hold.measure_matches_resource.law.json", "core.HoldableResource.open_holds_within_quantity.law.json", "core.ReversibleEvent.no_reversal_of_reversal.law.json", "core.ReversibleEvent.reversal_flag_requires_link.law.json", "core.ValuedEvent.effects_balance.law.json", "core.ValuedLedgerEffect.currency_matches_event.law.json"].map(|n| rea.join(n)))
        .chain(["core.TimeInterval.interface.json", "core.value_types.entity.json", "std.value_types.entity.json", "core.units.json", "core.time.json"].map(|n| core.join(n)))
        .map(|p| serde_json::from_str(&std::fs::read_to_string(p).expect("c")).expect("e"))
        .collect();
    let ent = |name: &str, obj: Value, pins: &[&str]| {
        let deps: Vec<_> = base.iter().filter(|a| a.kind() == ArtifactKind::Entity).map(|a| (a.artifact_id.as_str(), a.version.as_str()))
            .chain(pins.iter().map(|id| (*id, "0.1.0"))).map(|(id, v)| json!({"artifactId":id,"version":v,"kind":"entity","required":true})).collect();
        let (suf, key) = if obj.get("role").is_some() { ("interface", "interface") } else { ("entity", "objectType") };
        ir::Envelope::draft(&format!("{name}.{suf}"), "entity", "p2p", name, "0.1.0").active().authored(None).depending_on(json!(deps)).payload(json!({"entityVersion":"2.0",key:obj}))
    };
    let law = |subj: &str, resp: Value| {
        let mut l = j(include_str!("../../../registry/packs/rea/artifacts/core.ReversibleEvent.reversal_flag_requires_link.law.json"));
        (l["artifactId"], l["namespace"], l["payload"]["id"], l["payload"]["subject"]) = (json!(format!("{subj}.reaching.law")), json!("p2p"), json!(format!("{subj}.reaching")), json!(subj));
        l["payload"]["scope"] = json!({"root":{"kind":"entity","id":subj},"objectTypes":[subj]});
        l["payload"].as_object_mut().expect("p").remove("condition");
        l["payload"]["response"] = resp;
        serde_json::from_value::<norn_ir::LawIR>(l["payload"].clone()).expect("LawIR");
        l
    };
    let norm = |id: &str, idx: usize, ms: &str, cond: &str| {
        let src = json!({"artifactId":"p2p.VendorInvoice.entity","pointer":format!("/payload/extensions/norn.normative~11.0.0/{idx}")});
        let exc = if ms == "prohibition" { json!([{"id":"authorized_prepayment","overrides":id,"rationale":"prepayment agreement","condition":"self.prepayment_authorized == true","source":src}]) } else { json!([]) };
        json!({"law":{"lawVersion":"0.1","id":id,"owner":"p2p","severity":"error","rationale":"invoice-approval-1","provenance":{"source":"authoring_sdk"},"subject":"p2p.VendorInvoice","condition":cond,"scope":{"root":{"kind":"company","id":"acme"},"objectTypes":["p2p.VendorInvoice"]},"modality":{"kind":if ms == "prohibition" { "never" } else { "always" }},"response":{"kind":"predicate","expression":"self.status == 'approved'"}},"modality":ms,"authorityId":"p2p.policy","authorityVersion":"2026-12-01","source":src,"exceptions":exc})
    };
    let party = ent("p2p.Party", j(r#"{"name":"p2p.Party","implements":["core.Agent"],"properties":[{"id":"display_name","type":{"kind":"ref","name":"core.display_name"}},{"id":"kind","type":{"kind":"enum","values":[{"value":"person"},{"value":"organization"},{"value":"system"}]}}]}"#), &[]);
    let line = ent("p2p.OrderLine", j(r#"{"name":"p2p.OrderLine","implements":["core.Commitment"],"properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"requested"},{"value":"promised"},{"value":"fulfilled"},{"value":"cancelled"},{"value":"breached"}]}},{"id":"due_at","type":{"kind":"ref","name":"iso8601.timestamp"}},{"id":"quantity","type":{"kind":"ref","name":"core.quantity"}},{"id":"unit","type":{"kind":"ref","name":"ucum.unit_code"},"constraints":{"nullable":true}},{"id":"currency","type":{"kind":"ref","name":"core.code"},"constraints":{"nullable":true}}],"links":[{"id":"provider","target":"p2p.Party","cardinality":{"to":"one","from":"many","required":true}},{"id":"receiver","target":"p2p.Party","cardinality":{"to":"one","from":"many","required":true}},{"id":"resource","target":"core.Resource","cardinality":{"to":"one","from":"many","required":false}}]}"#), &[]);
    let bill = ent("p2p.Billable", j(r#"{"name":"p2p.Billable","role":"thing"}"#), &[]);
    let inv0 = ent("p2p.VendorInvoice", j(r#"{"name":"p2p.VendorInvoice","implements":["core.Claim","p2p.Billable"],"properties":[{"id":"amount","type":{"kind":"ref","name":"core.money_amount"}},{"id":"currency","type":{"kind":"ref","name":"core.code"}},{"id":"due_date","type":{"kind":"ref","name":"iso8601.date"}},{"id":"invoice_ref","type":{"kind":"text"}},{"id":"quantity_gap","type":{"kind":"integer"}},{"id":"status","type":{"kind":"enum","values":[{"value":"submitted"},{"value":"matched"},{"value":"approved"},{"value":"prepaid"}]}},{"id":"receipt_matched","type":{"kind":"boolean"}},{"id":"prepayment_authorized","type":{"kind":"boolean"}}],"links":[{"id":"arises_from","target":"p2p.OrderLine","inverse":"invoices","cardinality":{"to":"one","from":"many","required":true}},{"id":"debtor","target":"p2p.Party","cardinality":{"to":"one","from":"many","required":true}},{"id":"creditor","target":"p2p.Party","cardinality":{"to":"one","from":"many","required":true}}],"lifecycles":[{"property":"status","initial":["submitted"],"terminal":["approved","prepaid"],"transitions":[{"id":"match","from":["submitted"],"to":"matched"},{"id":"approve","from":["matched","submitted"],"to":"approved"},{"id":"approve_prepayment","from":["submitted"],"to":"prepaid"}]}]}"#), &["p2p.Party.entity", "p2p.OrderLine.entity", "p2p.Billable.interface"]);
    let run = |rules: &Value, extra: Vec<Value>| -> Vec<(String, String)> {
        let mut inv = inv0.clone();
        inv["payload"]["extensions"] = json!({"norn.path-equations/1.0.0":[{"id":"line_buyer","left":["debtor"],"right":["arises_from","receiver"]}],NORMATIVE_SLOT:rules});
        let cs: Vec<ArtifactEnvelope> = [party.clone(), line.clone(), bill.clone(), inv].into_iter().chain(extra).map(|v| serde_json::from_value(v).expect("a")).collect();
        check_set(&cs, &base).into_iter().filter(norn_checker::Diagnostic::is_error).map(|d| (d.code.as_str().to_owned(), d.message)).collect()
    };
    let router = |expr: &str| vec![
        ent("p2p.Router", j(r#"{"name":"p2p.Router","properties":[{"id":"use_primary","type":{"kind":"boolean"}}],"links":[{"id":"primary_line","target":"p2p.OrderLine","cardinality":{"to":"one","from":"many","required":true}},{"id":"backup_line","target":"p2p.OrderLine","cardinality":{"to":"one","from":"many","required":true}}]}"#), &["p2p.OrderLine.entity"]),
        law("p2p.Router", json!({"kind":"predicate","expression":expr})),
    ];
    let ledger = vec![
        ent("p2p.ClaimRef", j(r#"{"name":"p2p.ClaimRef","role":"thing","links":[{"id":"invoice","target":"core.Claim","cardinality":{"to":"one","from":"many","required":true}}]}"#), &[]),
        ent("p2p.BillRef", j(r#"{"name":"p2p.BillRef","role":"thing","links":[{"id":"invoice","target":"p2p.Billable","cardinality":{"to":"one","from":"many","required":true}}]}"#), &["p2p.Billable.interface"]),
        ent("p2p.Ledger", j(r#"{"name":"p2p.Ledger","role":"thing","extends":["p2p.ClaimRef","p2p.BillRef"]}"#), &["p2p.ClaimRef.interface", "p2p.BillRef.interface"]),
        law("p2p.Ledger", j(r#"{"kind":"predicate","expression":"self.invoice != null"}"#)),
    ];
    let unm = |c| norm("p2p.unmatched_approval", 0, "prohibition", c);
    let pre = norm("p2p.prepayment_approval", 1, "permission", "self.prepayment_authorized == true");
    assert_eq!(run(&json!([unm("self.receipt_matched == false"), pre]), vec![]), []);
    let mut unex = unm("self.receipt_matched == false");
    unex["exceptions"] = json!([]);
    assert!(run(&json!([unex, pre]), vec![]).iter().any(|(c, m)| c != "consistency.diagnosis.unknown" && m.contains("p2p.unmatched_approval") && m.contains("p2p.prepayment_approval")));
    assert!(run(&json!([unm("self.receipt_matched == false")]), router("self.use_primary == true")).iter().all(|(c, _)| !c.starts_with("consistency.")));

    let p = |e: &str| json!({"kind":"predicate","expression":e});
    let mut ul = law("p2p.OrderLine", p("true"));
    ul["payload"]["modality"] = j(r#"{"kind":"until","predicate":"len(self.invoices) == 0"}"#);
    for (c, needle) in [
        ("self.arises_from.status == 'fulfilled'", "linked, nested or dynamic"),
        ("self[self.status] == true", "linked, nested or dynamic"),
        ("self.quantity_gap != 0", "not a closed Boolean or enum"),
        ("self.amount > 0", "not a closed Boolean or enum"),
        ("self.invoice_ref == 'x'", "not a closed Boolean or enum"),
        ("self.missing == true", "not a stored property"),
        ("actor.subjectId == 'x'", "reads `actor`"),
        ("self.status", "not Boolean over the closed subject domain"),
    ] {
        let errs = run(&json!([unm(c)]), vec![]);
        assert!(errs.iter().any(|(cd, m)| cd == "consistency.diagnosis.unknown" && m.contains(needle)), "{c}");
    }
    for extra in [
        vec![law("core.Claim", p("self.amount > 0"))],
        vec![law("p2p.OrderLine", p("len(self.invoices) == 0"))],
        vec![law("p2p.OrderLine", j(r#"{"kind":"action","artifactId":"p2p.invoice.approve"}"#))],
        vec![ul],
        router("len((self.use_primary ? self.primary_line : self.backup_line).invoices) == 0"),
        ledger,
    ] {
        let errs = run(&json!([unm("self.receipt_matched == false")]), extra);
        assert!(errs.iter().any(|(cd, m)| cd == "consistency.diagnosis.unknown" && m.contains("mixed ordinary LawIR")));
    }
}
