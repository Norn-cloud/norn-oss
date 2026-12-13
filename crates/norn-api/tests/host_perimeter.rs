//! HOST-SCOPE, HOST-WIRE and HOST-REFUSAL correspondence.
use hegel::generators as gs;
use http::StatusCode;
use norn_api::{
    refusal::{Refusal, RefusalCategory},
    scope::CellScope,
};

#[hegel::test(crate::hegel_cases(256))]
fn scope_keys_are_injective(tc: hegel::TestCase) {
    let org = tc.draw(gs::from_regex("[a-z%/]{1,20}"));
    let env = tc.draw(gs::from_regex("[a-z%/]{1,20}"));
    let key = CellScope {
        org_id: org.clone(),
        environment_id: env.clone(),
    }
    .key();
    let parts = key
        .split('/')
        .map(|s| s.replace("%2F", "/").replace("%25", "%"))
        .collect::<Vec<_>>();
    assert_eq!(parts, [org, env]);
}

#[hegel::test(crate::hegel_cases(6))]
fn host_refusal_preserves_status_category_and_conceals_opaque_detail(tc: hegel::TestCase) {
    let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
    let check = || -> Result<(), Box<dyn std::error::Error>> {
        use RefusalCategory as C;
        for (status, category) in [
            (400, C::Invalid),
            (401, C::Permission),
            (403, C::Permission),
            (404, C::Visibility),
            (409, C::Conflict),
            (413, C::Limit),
            (422, C::Invalid),
            (429, C::Limit),
            (500, C::Internal),
        ] {
            let code = StatusCode::from_u16(status)?;
            let r = Refusal::new(code, "stable.code", "summary", generated.as_str())
                .project_detail(false);
            assert_eq!((r.status, r.category), (status, category));
            let wire = serde_json::to_value(&r)?;
            assert_eq!(wire["format"], "norn/refusal@2");
            assert_eq!(wire["reason"], serde_json::Value::Null);
            assert_eq!(wire["retryable"], serde_json::Value::Bool(false));
            assert_eq!(wire["explanation"], Refusal::UNPROVEN_DETAIL);
        }
        let malformed = Refusal::invalid("syntax");
        assert_eq!(
            (malformed.code.as_str(), malformed.status),
            ("request.invalid", 400)
        );
        assert_eq!(
            malformed.with_category(C::Precondition).category,
            C::Precondition
        );
        assert_eq!(
            Refusal::host("stored-secret").explanation,
            Refusal::UNPROVEN_DETAIL
        );
        Ok(())
    };
    check().expect("boundary law");
}

#[hegel::test(crate::hegel_cases(256))]
fn scope_refusal_payload_is_independent_of_physical_scope(tc: hegel::TestCase) {
    let org = tc.draw(gs::from_regex("[a-z]{8,24}"));
    let env = tc.draw(gs::from_regex("[a-z]{8,24}"));
    let secret = CellScope {
        org_id: format!("private-org-{org}"),
        environment_id: format!("private-env-{env}"),
    };
    let other = CellScope {
        org_id: "different-org".into(),
        environment_id: "different-env".into(),
    };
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
