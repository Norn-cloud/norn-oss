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
    for (status, category) in [
        (400, RefusalCategory::Invalid),
        (401, RefusalCategory::Permission),
        (403, RefusalCategory::Permission),
        (404, RefusalCategory::Visibility),
        (409, RefusalCategory::Conflict),
        (413, RefusalCategory::Limit),
        (422, RefusalCategory::Invalid),
        (429, RefusalCategory::Limit),
        (500, RefusalCategory::Internal),
    ] {
        let refusal = Refusal::new(
            StatusCode::from_u16(status)?,
            "stable.code",
            "summary",
            "opaque",
        )
        .project_detail(false);
        assert_eq!((refusal.status, refusal.category), (status, category));
        let wire = serde_json::to_value(&refusal)?;
        assert_eq!(wire["format"], "norn/refusal@2");
        assert_eq!(wire["reason"], serde_json::Value::Null);
        assert_eq!(wire["retryable"], false);
        assert_eq!(wire["explanation"], Refusal::UNPROVEN_DETAIL);
    }
    let malformed = Refusal::invalid("syntax");
    assert_eq!(
        (malformed.code.as_str(), malformed.status),
        ("request.invalid", 400)
    );
    let precondition = malformed.with_category(RefusalCategory::Precondition);
    assert_eq!(precondition.category, RefusalCategory::Precondition);
    assert_eq!(
        Refusal::host("stored-secret").explanation,
        Refusal::UNPROVEN_DETAIL
    );
    Ok(())
}

proptest::proptest! {
    #[test]
    fn scope_refusal_payload_is_independent_of_physical_scope(org in "[a-z]{8,24}", env in "[a-z]{8,24}") {
        let secret = CellScope { org_id: format!("private-org-{org}"), environment_id: format!("private-env-{env}") };
        let other = CellScope { org_id: "different-org".into(), environment_id: "different-env".into() };
        for (org, env) in [(None, None), (Some(""), Some("requested-env")), (Some("requested-org"), Some("requested-env"))] {
            let left = secret.admit(org, env).unwrap_err();
            let right = other.admit(org, env).unwrap_err();
            proptest::prop_assert_eq!(serde_json::to_value(left).unwrap(), serde_json::to_value(right).unwrap());
        }
    }
    #[test]
    fn unauthorized_reason_projection_is_independent_of_secret(secret in "(?s:.{0,256})") {
        use norn_kernel::RefusalCategory as Category;
        for category in [Category::Visibility, Category::Permission, Category::Precondition, Category::Conflict, Category::Invalid, Category::Limit, Category::Internal] {
            let make = |value: &str| {
                let mut source = norn_kernel::Refusal::new("stable.code", category, value);
                source.reason = Some(norn_ir::RefusalReason {
                    law: value.into(), subject: value.into(),
                    values: [("secret".into(), norn_ir::RuntimeValue::from(value))].into(),
                    pin: Some(norn_ir::DataQualityRuleRef::Builtin { id: value.into(), version: value.into() }),
                });
                if matches!(category, Category::Visibility | Category::Internal) {
                    let privileged = Refusal::from_kernel(source.clone(), true);
                    assert!(privileged.reason.is_none());
                    assert_eq!(privileged.explanation, Refusal::UNPROVEN_DETAIL);
                }
                Refusal::from_kernel(source, false)
            };
            proptest::prop_assert_eq!(make(&secret), make("different-secret"));
        }
    }
}
