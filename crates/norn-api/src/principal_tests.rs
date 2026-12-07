#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "token fixtures must build before verification assertions"
)]
use super::*;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;

const ISSUER: &str = "https://studio.example.com";
const NOW: u64 = 1_800_000_000;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn jwks() -> String {
    let x = URL_SAFE_NO_PAD.encode(key(1).verifying_key().as_bytes());
    json!({ "keys": [{ "kty": "OKP", "crv": "Ed25519", "x": x, "kid": "k1", "alg": "EdDSA" }] })
        .to_string()
}

fn verifier() -> TokenVerifier {
    TokenVerifier::from_jwks(ISSUER, "norn-host", &jwks(), &STUDIO_ROLES).unwrap()
}

fn cell() -> CellScope {
    CellScope {
        org_id: "org_a".into(),
        environment_id: "preview".into(),
    }
}

fn sign(signer: &SigningKey, header: &serde_json::Value, claims: &serde_json::Value) -> String {
    let head = URL_SAFE_NO_PAD.encode(header.to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signature = signer.sign(format!("{head}.{body}").as_bytes());
    format!(
        "{head}.{body}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

fn claims(kind: &str, role: &str, amr: &str) -> serde_json::Value {
    json!({ "iss": ISSUER, "aud": "norn-host", "sub": "u1", "iat": NOW - 10, "exp": NOW + 290,
            "norn": { "kind": kind, "org": "org_a", "role": role, "amr": amr } })
}

fn token(claims: &serde_json::Value) -> String {
    sign(&key(1), &json!({ "alg": "EdDSA", "kid": "k1" }), claims)
}

fn resolve(token: &str) -> Result<Principal, Refusal> {
    verifier().principal(token, &cell(), NOW)
}

#[test]
fn a_signed_session_token_maps_through_the_declared_role_table() {
    let principal = resolve(&token(&claims("user", "member", "password"))).unwrap();
    assert_eq!(
        principal,
        Principal {
            subject_id: "user:u1".into(),
            actor_kind: ActorKind::User,
            org_id: "org_a".into(),
            roles: vec!["member".into()],
            auth_method: "password".into(),
            role_table: "studio-roles/1",
            accountable_person: None,
            attributes: BTreeMap::new(),
        }
    );
    let link = resolve(&token(&claims("user", "admin", "magic_link"))).unwrap();
    assert_eq!(link.roles, ["admin"]);
}

#[test]
fn an_assistant_grant_acts_as_its_person_and_never_as_a_service() {
    let granted = resolve(&token(&claims("user", "member", "oauth"))).unwrap();
    assert_eq!(granted.subject_id, "user:u1");
    assert_eq!(granted.actor_kind, ActorKind::User);
    assert_eq!(granted.roles, ["member"]);
    assert_eq!(granted.auth_method, "oauth");
    assert!(resolve(&token(&claims("service", "viewer", "oauth"))).is_err());
}

#[test]
fn an_api_key_is_a_service_that_never_approves() {
    let service = resolve(&token(&claims("service", "viewer", "api_key"))).unwrap();
    assert_eq!(service.subject_id, "service:u1");
    assert_eq!(service.actor_kind, ActorKind::Service);
    for (kind, role, amr) in [
        ("service", "admin", "api_key"),
        ("service", "owner", "api_key"),
        ("service", "viewer", "password"),
        ("user", "viewer", "api_key"),
    ] {
        assert!(resolve(&token(&claims(kind, role, amr))).is_err());
    }
}

#[test]
fn forged_foreign_stale_and_undeclared_tokens_deny_identically() {
    let admin = claims("user", "admin", "password");
    let valid = token(&admin);
    let mut cases: Vec<(&str, String)> = vec![
        (
            "other key",
            sign(&key(2), &json!({ "alg": "EdDSA", "kid": "k1" }), &admin),
        ),
        (
            "unknown kid",
            sign(&key(1), &json!({ "alg": "EdDSA", "kid": "k9" }), &admin),
        ),
        (
            "alg none",
            format!("{}.", valid.rsplit_once('.').unwrap().0),
        ),
        ("not a JWT", "garbage".into()),
        ("extra segment", format!("{valid}.x")),
    ];
    let mut variant = |name: &'static str, edit: fn(&mut serde_json::Value)| {
        let mut body = claims("user", "admin", "password");
        edit(&mut body);
        cases.push((name, token(&body)));
    };
    variant("wrong issuer", |c| c["iss"] = json!("https://evil.example"));
    variant("wrong audience", |c| c["aud"] = json!("someone-else"));
    variant("expired", |c| c["exp"] = json!(NOW - 31));
    variant("issued in the future", |c| c["iat"] = json!(NOW + 120));
    variant("not yet valid", |c| c["nbf"] = json!(NOW + 120));
    variant("lives too long", |c| c["exp"] = json!(NOW + 3_600));
    variant("another organization", |c| {
        c["norn"]["org"] = json!("org_b");
    });
    variant("undeclared role", |c| {
        c["norn"]["role"] = json!("superuser");
    });
    variant("unknown kind", |c| c["norn"]["kind"] = json!("system"));
    variant("blank subject", |c| c["sub"] = json!(" "));
    variant("extra Norn claim", |c| {
        c["norn"]["roles"] = json!(["admin"]);
    });
    variant("no Norn claims", |c| {
        c.as_object_mut().unwrap().remove("norn");
    });
    let expected = resolve("garbage").unwrap_err();
    assert_eq!(expected.code, codes::AUTHZ_DENIED);
    for (name, case) in cases {
        let refusal = resolve(&case).expect_err(name);
        assert_eq!(
            (refusal.status, refusal.code.as_str()),
            (expected.status, expected.code.as_str()),
            "{name}"
        );
    }
}

#[test]
fn a_jwks_without_ed25519_keys_is_refused() {
    let rsa = json!({ "keys": [{ "kty": "RSA", "kid": "r1", "n": "AQAB", "e": "AQAB" }] });
    assert!(
        TokenVerifier::from_jwks(ISSUER, "norn-host", &rsa.to_string(), &STUDIO_ROLES).is_err()
    );
    assert!(TokenVerifier::from_jwks(ISSUER, "norn-host", "{}", &STUDIO_ROLES).is_err());
}

/// AUTH-INDEPENDENT-PERSON: only the issuer's explicit claim names the
/// person behind a token. Two sessions naming one person resolve to that one
/// person; a user token without the claim names none (its session subject never
/// stands in); a service key naming a person, or a malformed claim, is refused.
#[test]
fn only_the_issuers_claim_names_the_accountable_person() {
    let session = |sub: &str, person: Option<&str>| {
        let mut body = claims("user", "admin", "password");
        body["sub"] = json!(sub);
        if let Some(person) = person {
            body["norn"]["accountablePerson"] = json!(person);
        }
        resolve(&token(&body)).map(|principal| principal.accountable_person)
    };
    assert_eq!(session("sess-a", Some("alice")), Ok(Some("alice".into())));
    assert_eq!(session("sess-b", Some("alice")), Ok(Some("alice".into())));
    assert_eq!(session("sess-c", None), Ok(None));
    for malformed in ["", "   ", " alice", "e\u{301}"] {
        assert!(session("sess-d", Some(malformed)).is_err(), "{malformed:?}");
    }
    let mut service = claims("service", "viewer", "api_key");
    service["norn"]["accountablePerson"] = json!("alice");
    assert!(resolve(&token(&service)).is_err());
}

/// HOST-DOMAIN-ROLES-1: human tokens may carry bounded, non-escalating domain
/// roles; services, host-reserved roles, table roles, excess counts and
/// malformed role names are refused with `authz.denied`.
#[test]
fn verified_domain_roles_are_bounded_and_non_escalating() {
    const CUSTOM: RoleTable = RoleTable {
        version: "custom/1",
        entries: &[("staff", &["host.staff"], false)],
    };
    let with_roles = |kind: &str, role: &str, amr: &str, domain_roles: serde_json::Value| {
        let mut body = claims(kind, role, amr);
        body["norn"]["domainRoles"] = domain_roles;
        resolve(&token(&body))
    };
    let member = |dr| with_roles("user", "member", "password", dr);
    let ok = member(json!([
        "finance_approver",
        "payout.req-1",
        "finance_approver"
    ]))
    .unwrap();
    assert_eq!(ok.roles, ["member", "finance_approver", "payout.req-1"]);
    assert_eq!(
        with_roles("service", "viewer", "api_key", json!([]))
            .unwrap()
            .roles,
        ["viewer"]
    );
    let max_roles: Vec<String> = (0..MAX_DOMAIN_ROLES).map(|i| format!("r{i}")).collect();
    assert_eq!(
        member(json!(max_roles)).unwrap().roles.len(),
        MAX_DOMAIN_ROLES + 1
    );
    let max_len = "a".repeat(MAX_DOMAIN_ROLE_LEN);
    assert_eq!(
        member(json!([max_len])).unwrap().roles,
        ["member", max_len.as_str()]
    );
    let too_many: Vec<String> = (0..=MAX_DOMAIN_ROLES).map(|i| format!("r{i}")).collect();
    let too_long = "a".repeat(MAX_DOMAIN_ROLE_LEN + 1);
    for role in [
        "owner",
        "cloud.admin",
        "bad role",
        "",
        "../admin",
        "_leading",
        &too_long,
    ] {
        assert_eq!(
            member(json!([role])).unwrap_err().code,
            codes::AUTHZ_DENIED,
            "{role:?}"
        );
    }
    for bad in [
        with_roles("service", "viewer", "api_key", json!(["finance_approver"])),
        member(json!(too_many)),
    ] {
        assert_eq!(bad.unwrap_err().code, codes::AUTHZ_DENIED);
    }
    let custom = TokenVerifier::from_jwks(ISSUER, "norn-host", &jwks(), &CUSTOM).unwrap();
    for escalated in ["staff", "host.staff"] {
        let mut body = claims("user", "staff", "password");
        body["norn"]["domainRoles"] = json!([escalated]);
        let err = custom.principal(&token(&body), &cell(), NOW).unwrap_err();
        assert_eq!(err.code, codes::AUTHZ_DENIED, "{escalated}");
    }
}

#[test]
fn verified_principal_attributes_are_bounded_and_non_escalating() {
    let with_attrs = |kind: &str, role: &str, amr: &str, attrs: serde_json::Value| {
        let mut body = claims(kind, role, amr);
        body["norn"]["attributes"] = attrs;
        resolve(&token(&body))
    };
    let ok = with_attrs(
        "user",
        "member",
        "password",
        json!({
            "branch_code": "north",
            "party_id": "emp-42",
            "branch_codes": ["north", "east"],
            "level": 3,
            "is_manager": true
        }),
    )
    .unwrap();
    assert_eq!(
        ok.attributes,
        BTreeMap::from([
            ("branch_code".into(), AttrValue::String("north".into())),
            (
                "branch_codes".into(),
                AttrValue::Set(vec![
                    AttrValue::String("north".into()),
                    AttrValue::String("east".into()),
                ]),
            ),
            ("is_manager".into(), AttrValue::Bool(true)),
            ("level".into(), AttrValue::Long(3)),
            ("party_id".into(), AttrValue::String("emp-42".into())),
        ])
    );
    let too_many: serde_json::Map<String, serde_json::Value> = (0..=MAX_PRINCIPAL_ATTRIBUTES)
        .map(|i| (format!("a_{i}"), json!("v")))
        .collect();
    for bad in [
        with_attrs("user", "member", "password", json!({"id": "forged"})),
        with_attrs(
            "user",
            "member",
            "password",
            json!({"entitlement_roles": ["admin"]}),
        ),
        with_attrs("user", "member", "password", json!({"bad-key": "x"})),
        with_attrs("user", "member", "password", json!({"branch_code": "a\nb"})),
        with_attrs(
            "service",
            "viewer",
            "api_key",
            json!({"branch_code": "north"}),
        ),
        with_attrs(
            "user",
            "member",
            "password",
            serde_json::Value::Object(too_many),
        ),
    ] {
        assert_eq!(bad.unwrap_err().code, codes::AUTHZ_DENIED);
    }
}
