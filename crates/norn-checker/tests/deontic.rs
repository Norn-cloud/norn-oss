use norn_checker::deontic::{
    LawLoweringRefusal as Llr, LoweredDeonticLaw, lower_deontic_law, lower_theorem_candidate,
};
use norn_ir::deontic::{DeonticModality as Dm, DeonticRule, RuleByteRange};
use norn_ir::v2::core::CoreProgram;
use norn_ir::{LawException, LawModality as Lm, LawTiming};
use norn_testkit::hegel::generators as gs;
use serde_json::json;
const BASE_NORM: &str = r#"{"law":{"lawVersion":"0.1","id":"sales.approve","owner":"policy-board","severity":"error","rationale":"Manager approval within 48 hours over 10000","provenance":{"source":"authoring_sdk"},"scope":{"root":{"kind":"app","id":"sales"},"objectTypes":["commerce.SalesOrder"]},"subject":"commerce.SalesOrder","condition":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"total"}}},{"id":1,"ty":{"kind":"int","lo":10000,"hi":10000},"op":{"kind":"const","value":{"kind":"int","value":10000}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}},"modality":{"kind":"eventually"},"timing":{"kind":"within","millis":"172800000"},"response":{"kind":"predicate","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"managerApproved"}}}],"result":0}}}},"modality":"obligation","authorityId":"sales-board","authorityVersion":"1","source":{"artifactId":"sales.rules","pointer":"/rules/0","bytes":{"start":0,"end":48}}}"#;
#[allow(
    clippy::expect_used,
    reason = "fixed deontic fixtures must parse and lower"
)]
fn core_prog(v: serde_json::Value) -> CoreProgram {
    serde_json::from_value(v).expect("core")
}
fn core_read_bool(prop: &str) -> CoreProgram {
    core_prog(
        json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":prop}}}],"result":0}}),
    )
}
fn core_int_cmp(prop: &str, fun: &str, bound: i64) -> CoreProgram {
    core_prog(
        json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":prop}}},{"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":bound}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":fun,"lhs":0,"rhs":1}}],"result":2}}),
    )
}
#[allow(
    clippy::expect_used,
    reason = "fixed deontic fixtures must parse and lower"
)]
fn obligation() -> DeonticRule {
    serde_json::from_str(BASE_NORM).expect("fix")
}
#[allow(
    clippy::expect_used,
    reason = "fixed deontic fixtures must parse and lower"
)]
fn law_exc(id: &str, ov: &str, c: &CoreProgram) -> LawException {
    serde_json::from_value(json!({"id":id,"overrides":ov,"condition":c,"rationale":format!("{id} is exempt"),"source":{"artifactId":"sales.rules","pointer":"/rules/0/law/exceptions"}})).expect("exc")
}
#[test]
#[allow(
    clippy::expect_used,
    reason = "fixed deontic fixtures must parse and lower"
)]
fn lowering_fragment_defeat_source_and_property() {
    let fix = obligation();
    let (always, never, eventually, until) = (
        Lm::Always {},
        Lm::Never {},
        Lm::Eventually {},
        Lm::Until {
            predicate: core_read_bool("ready"),
        },
    );
    let (mm, pm) = (Some(Llr::ModalityMismatch), Some(Llr::Permission));
    let ts = [
        None,
        fix.law.timing.clone(),
        Some(LawTiming::BeforeDeadline {
            property: "approved_by".into(),
        }),
    ];
    for (g, op, ord, tmd) in [
        (Dm::Obligation, always.clone(), None, None),
        (Dm::Obligation, eventually.clone(), None, None),
        (Dm::Obligation, never.clone(), mm, mm),
        (Dm::Obligation, until.clone(), mm, mm),
        (Dm::Permission, always.clone(), pm, pm),
        (Dm::Permission, eventually.clone(), pm, pm),
        (Dm::Permission, never.clone(), pm, pm),
        (Dm::Permission, until.clone(), pm, pm),
        (Dm::Prohibition, always, mm, mm),
        (Dm::Prohibition, eventually, mm, mm),
        (Dm::Prohibition, never, None, Some(Llr::ProhibitionTiming)),
        (Dm::Prohibition, until, mm, mm),
    ] {
        for tm in &ts {
            let mut r = fix.clone();
            (r.modality, r.law.modality, r.law.timing) = (g, op.clone(), tm.clone());
            let is_t = r.law.timing.is_some();
            let exp = LoweredDeonticLaw {
                law: r.law.clone(),
                source: fix.source.clone(),
                authority_id: "sales-board".into(),
                authority_version: "1".into(),
            };
            let ro = if is_t { tmd } else { ord };
            let rp = ro.or_else(|| {
                (is_t || op == Lm::Eventually {}).then_some(Llr::UnsupportedProofFragment)
            });
            assert_eq!(
                lower_deontic_law(&r),
                ro.map_or_else(|| Ok(exp.clone()), Err)
            );
            assert_eq!(lower_theorem_candidate(&r), rp.map_or(Ok(exp), Err));
        }
    }
    let exc = law_exc("emergency", "sales.approve", &core_read_bool("emergency"));
    norn_testkit::finite::check_property(1..8_u8, |mask| {
        let mut r = fix.clone();
        r.defeated_by
            .extend((mask & 1 != 0).then(|| String::from("sales.emergency")));
        r.exceptions.extend((mask & 2 != 0).then(|| exc.clone()));
        r.law
            .exceptions
            .extend((mask & 4 != 0).then(|| exc.clone()));
        let home = mask & 6 == 6;
        let refusal = if home {
            Llr::ExceptionHome
        } else {
            Llr::Defeasible
        };
        assert_eq!(lower_deontic_law(&r), Err(refusal));
    });
    for (ptr, ok) in [
        ("", true),
        ("/rules/~0~1", true),
        ("/rules/0", true),
        ("/rules/~2", false),
        ("/rules/~", false),
        ("rules/0", false),
    ] {
        for (start, end) in [(0, 48), (48, 48), (49, 48)] {
            let mut r = fix.clone();
            (r.source.pointer, r.source.bytes) = (ptr.into(), Some(RuleByteRange { start, end }));
            let out = lower_deontic_law(&r);
            if ok && start <= end {
                assert_eq!(out.expect("ok").source, r.source);
            } else {
                assert_eq!(out, Err(Llr::InvalidSource));
            }
        }
    }
    let mut w = serde_json::to_value(&fix).expect("w");
    w["implicitOverride"] = json!(true);
    assert!(serde_json::from_value::<DeonticRule>(w).is_err());
    crate::checker_fixture::hegel(64, |tc| {
        let segs = tc.draw(gs::vecs(gs::from_regex("[a-z~/]{0,12}")).max_size(7));
        let thr = tc.draw(gs::integers::<u32>().max_value(99_999));
        let mut r = obligation();
        r.source.pointer = segs.iter().fold(String::new(), |mut p, s| {
            p.push('/');
            p.push_str(&s.replace('~', "~0").replace('/', "~1"));
            p
        });
        r.law.condition = Some(core_int_cmp("total", "gt", i64::from(thr)));
        let lo = lower_deontic_law(&r).expect("lo");
        assert_eq!(
            (lo.law, lo.source, lo.authority_id, lo.authority_version),
            (
                r.law.clone(),
                r.source.clone(),
                r.authority_id.clone(),
                r.authority_version.clone()
            )
        );
        r.source.pointer.push_str("/~2");
        assert_eq!(lower_deontic_law(&r), Err(Llr::InvalidSource));
    });
}
