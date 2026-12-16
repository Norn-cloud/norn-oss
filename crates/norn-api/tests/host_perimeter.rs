#![doc = " HOST-SCOPE, HOST-WIRE and HOST-REFUSAL correspondence."]
use crate::cell_fixture::physical_scope;
use hegel::generators as gs;
use norn_api::refusal::Refusal;

#[hegel::test(crate::hegel_cases(256))]
fn scope_keys_are_injective(tc: hegel::TestCase) {
    let org = tc.draw(gs::from_regex("[a-z%/]{1,20}"));
    let env = tc.draw(gs::from_regex("[a-z%/]{1,20}"));
    let key = physical_scope(&org, &env).key();
    let parts: Vec<_> = key
        .split('/')
        .map(|s| s.replace("%2F", "/").replace("%25", "%"))
        .collect();
    assert_eq!(parts, [org, env]);
}

#[hegel::test(crate::hegel_cases(256))]
fn scope_refusal_payload_is_independent_of_physical_scope(tc: hegel::TestCase) {
    let org = tc.draw(gs::from_regex("[a-z]{8,24}"));
    let env = tc.draw(gs::from_regex("[a-z]{8,24}"));
    let secret = physical_scope(&format!("private-org-{org}"), &format!("private-env-{env}"));
    let other = physical_scope("different-org", "different-env");
    for (o, e) in [
        (None, None),
        (Some(""), Some("requested-env")),
        (Some("requested-org"), Some("requested-env")),
    ] {
        let (l, r) = (
            secret.admit(o, e).unwrap_err(),
            other.admit(o, e).unwrap_err(),
        );
        assert_eq!(
            serde_json::to_value(l).unwrap(),
            serde_json::to_value(r).unwrap()
        );
    }
}

#[hegel::test(crate::hegel_cases(256))]
fn unauthorized_reason_projection_is_independent_of_secret(tc: hegel::TestCase) {
    use norn_kernel::RefusalCategory as K;
    let secret = tc.draw(gs::from_regex("(?s:.{0,256})"));
    for category in [
        K::Visibility,
        K::Permission,
        K::Precondition,
        K::Conflict,
        K::Invalid,
        K::Limit,
        K::Internal,
    ] {
        let make = |value: &str| {
            let mut src = norn_kernel::Refusal::new("stable.code", category, value);
            src.reason = Some(norn_ir::RefusalReason {
                law: value.into(),
                subject: value.into(),
                values: [("secret".into(), norn_ir::RuntimeValue::from(value))].into(),
                pin: Some(norn_ir::DataQualityRuleRef::Builtin {
                    id: value.into(),
                    version: value.into(),
                }),
            });
            if matches!(category, K::Visibility | K::Internal) {
                let priv_r = Refusal::from_kernel(src.clone(), true);
                assert!(priv_r.reason.is_none() && priv_r.explanation == Refusal::UNPROVEN_DETAIL);
            }
            Refusal::from_kernel(src, false)
        };
        assert_eq!(make(&secret), make("different-secret"));
    }
}
