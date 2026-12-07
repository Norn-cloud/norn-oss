//! HOST-SCOPE, HOST-WIRE and HOST-REFUSAL correspondence.
use http::StatusCode;
use norn_api::{
    refusal::{Refusal, RefusalCategory},
    scope::CellScope,
};

#[test]
fn host_scope_keys_escape_separators_and_percent_once() {
    let key = |org: &str, env: &str| {
        CellScope {
            org_id: org.into(),
            environment_id: env.into(),
        }
        .key()
    };
    assert_eq!(key("a%/b", "c/d%"), "a%25%2Fb/c%2Fd%25");
    for ((a, b), (c, d)) in [
        (("org/x", "dev"), ("org", "x/dev")),
        (("a%2Fb", "c"), ("a/b", "c")),
        (("a%", "2Fb"), ("a", "%2Fb")),
    ] {
        assert_ne!(key(a, b), key(c, d));
    }
}

#[test]
fn host_refusal_preserves_status_category_and_conceals_opaque_detail()
-> Result<(), Box<dyn std::error::Error>> {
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
        let r = Refusal::new(
            StatusCode::from_u16(status)?,
            "stable.code",
            "summary",
            "opaque",
        )
        .project_detail(false);
        assert_eq!((r.status, r.category), (status, category));
        let wire = serde_json::to_value(&r)?;
        assert_eq!(
            (
                &wire["format"],
                &wire["reason"],
                &wire["retryable"],
                &wire["explanation"]
            ),
            (
                &serde_json::json!("norn/refusal@2"),
                &serde_json::Value::Null,
                &serde_json::json!(false),
                &serde_json::json!(Refusal::UNPROVEN_DETAIL),
            )
        );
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
}

proptest::proptest! {
    #[test]
    fn scope_refusal_payload_is_independent_of_physical_scope(
        org in "[a-z]{8,24}",
        env in "[a-z]{8,24}",
    ) {
        let secret = CellScope {
            org_id: format!("private-org-{org}"),
            environment_id: format!("private-env-{env}"),
        };
        let other = CellScope { org_id: "different-org".into(), environment_id: "different-env".into() };
        for (o, e) in [(None, None), (Some(""), Some("requested-env")), (Some("requested-org"), Some("requested-env"))] {
            let (l, r) = (secret.admit(o, e).unwrap_err(), other.admit(o, e).unwrap_err());
            proptest::prop_assert_eq!(serde_json::to_value(l).unwrap(), serde_json::to_value(r).unwrap());
        }
    }
    #[test]
    fn unauthorized_reason_projection_is_independent_of_secret(secret in "(?s:.{0,256})") {
        use norn_kernel::RefusalCategory as K;
        for category in [K::Visibility, K::Permission, K::Precondition, K::Conflict, K::Invalid, K::Limit, K::Internal] {
            let make = |value: &str| {
                let mut src = norn_kernel::Refusal::new("stable.code", category, value);
                src.reason = Some(norn_ir::RefusalReason {
                    law: value.into(),
                    subject: value.into(),
                    values: [("secret".into(), norn_ir::RuntimeValue::from(value))].into(),
                    pin: Some(norn_ir::DataQualityRuleRef::Builtin { id: value.into(), version: value.into() }),
                });
                if matches!(category, K::Visibility | K::Internal) {
                    let priv_r = Refusal::from_kernel(src.clone(), true);
                    assert!(priv_r.reason.is_none() && priv_r.explanation == Refusal::UNPROVEN_DETAIL);
                }
                Refusal::from_kernel(src, false)
            };
            proptest::prop_assert_eq!(make(&secret), make("different-secret"));
        }
    }
}
