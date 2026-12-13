#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "token fixtures must build before verification assertions"
)]
use super::*;
use ed25519_dalek::{Signer, SigningKey};
use hegel::generators as gs;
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
fn oracle_signed_tokens_match_the_role_and_accountability_model() {
    norn_testkit::finite::check_property(["user", "service"], |kind| {
        for role in ["member", "viewer", "owner", "admin", "unknown"] {
            for method in ["password", "magic_link", "oauth", "api_key"] {
                for person in [
                    None,
                    Some("alice"),
                    Some(""),
                    Some(" alice"),
                    Some("e\u{301}"),
                ] {
                    let mut body = claims(kind, role, method);
                    if let Some(name) = person {
                        body["norn"]["accountablePerson"] = json!(name);
                    }
                    let actual = resolve(&token(&body));
                    let service = kind == "service";
                    let allowed = if service {
                        method == "api_key"
                            && matches!(role, "member" | "viewer")
                            && person.is_none()
                    } else {
                        method != "api_key"
                            && role != "unknown"
                            && person.is_none_or(|s| s == "alice")
                    };
                    assert_eq!(actual.is_ok(), allowed, "{body}");
                    if let Ok(principal) = actual {
                        assert_eq!(
                            principal,
                            Principal {
                                subject_id: format!("{kind}:u1"),
                                actor_kind: if service {
                                    ActorKind::Service
                                } else {
                                    ActorKind::User
                                },
                                org_id: "org_a".into(),
                                roles: vec![role.into()],
                                auth_method: method.into(),
                                role_table: "studio-roles/1",
                                accountable_person: person.map(str::to_owned),
                                attributes: BTreeMap::new(),
                            }
                        );
                    }
                }
            }
        }
    });
}

#[hegel::test(crate::hegel_cases(24))]
fn tampered_claims_and_signatures_are_indistinguishable(tc: hegel::TestCase) {
    let other = tc.draw(gs::from_regex("foreign_[a-z]{1,14}"));
    let seed = tc.draw(crate::ints::<u8>(2, 255));
    let drift = tc.draw(crate::ints::<u64>(120, 3599));
    let admin = claims("user", "admin", "password");
    let valid = token(&admin);
    let signed = |seed, kid: &str| sign(&key(seed), &json!({"alg":"EdDSA","kid":kid}), &admin);
    let mut cases = vec![
        signed(seed, "k1"),
        signed(1, &other),
        format!("{}.", valid.rsplit_once('.').unwrap().0),
        format!("{valid}.x"),
    ];
    for (path, value) in [
        ("/iss", json!(other)),
        ("/aud", json!(other)),
        ("/sub", json!(" ")),
        ("/exp", json!(NOW - drift)),
        ("/iat", json!(NOW + drift)),
        ("/exp", json!(NOW + 3600 + drift)),
        ("/norn/org", json!(other)),
        ("/norn/role", json!(other)),
        ("/norn/kind", json!(other)),
    ] {
        let mut mutated = admin.clone();
        *mutated.pointer_mut(path).unwrap() = value;
        cases.push(token(&mutated));
    }
    let mut future = admin.clone();
    future["nbf"] = json!(NOW + drift);
    cases.push(token(&future));
    let mut body = admin;
    body["norn"]["roles"] = json!(["admin"]);
    cases.push(token(&body));
    body.as_object_mut().unwrap().remove("norn");
    cases.push(token(&body));
    let baseline = resolve("garbage").unwrap_err();
    assert_eq!(baseline.code, codes::AUTHZ_DENIED);
    for case in cases {
        assert_eq!(resolve(&case).unwrap_err(), baseline);
    }
    let rsa = json!({"keys":[{"kty":"RSA","kid":other,"n":"AQAB","e":"AQAB"}]});
    for keys in [rsa, json!({})] {
        assert!(
            TokenVerifier::from_jwks(ISSUER, "norn-host", &keys.to_string(), &STUDIO_ROLES)
                .is_err()
        );
    }
}

const CUSTOM: RoleTable = RoleTable {
    version: "custom/1",
    entries: &[("staff", &["host.staff"], false)],
};
#[hegel::test(crate::hegel_cases(24))]
fn claim_limits_and_reserved_names_are_enforced(tc: hegel::TestCase) {
    let count = tc.draw(gs::integers::<usize>().max_value(MAX_DOMAIN_ROLES + 1));
    let length = tc.draw(crate::ints::<usize>(1, MAX_DOMAIN_ROLE_LEN + 1));
    let attrs = tc.draw(gs::integers::<usize>().max_value(MAX_PRINCIPAL_ATTRIBUTES + 1));
    let name = tc.draw(gs::from_regex("app_[a-z]{1,12}"));
    let level = tc.draw(crate::ints::<i64>(0, 99));
    let member = |roles: serde_json::Value, attributes: serde_json::Value| {
        let mut body = claims("user", "member", "password");
        body["norn"]["domainRoles"] = roles;
        body["norn"]["attributes"] = attributes;
        resolve(&token(&body))
    };
    let roles = (0..count).map(|i| format!("r{i}")).collect::<Vec<_>>();
    let attributes: serde_json::Map<_, _> =
        (0..attrs).map(|i| (format!("a_{i}"), json!("v"))).collect();
    let granted = member(json!(roles), json!(attributes));
    assert_eq!(
        granted.is_ok(),
        count <= MAX_DOMAIN_ROLES && attrs <= MAX_PRINCIPAL_ATTRIBUTES
    );
    if let Ok(p) = granted {
        assert_eq!(p.roles.len(), count + 1);
        assert_eq!(p.attributes.len(), attrs);
    }
    assert_eq!(
        member(json!(["a".repeat(length)]), json!({})).is_ok(),
        length <= MAX_DOMAIN_ROLE_LEN
    );
    let attrs =
        json!({"branch_code":name,"level":level,"is_manager":true,"branch_codes":[name,"east"]});
    let p = member(json!([name, "payout.req-1", name]), attrs.clone()).unwrap();
    assert_eq!(p.roles, ["member", &name, "payout.req-1"]);
    assert_eq!(
        p.attributes,
        BTreeMap::from([
            ("branch_code".into(), AttrValue::String(name.clone())),
            (
                "branch_codes".into(),
                AttrValue::Set(vec![
                    AttrValue::String(name.clone()),
                    AttrValue::String("east".into())
                ])
            ),
            ("level".into(), AttrValue::Long(level)),
            ("is_manager".into(), AttrValue::Bool(true)),
        ])
    );
    for bad in [
        "owner",
        "cloud.admin",
        "bad role",
        "",
        "../admin",
        "_leading",
        "norn.secret",
    ] {
        assert_eq!(
            member(json!([bad]), json!({})).unwrap_err().code,
            codes::AUTHZ_DENIED
        );
    }
    for bad in [
        json!({"id":name}),
        json!({"entitlement_roles":["admin"]}),
        json!({"bad-key":name}),
        json!({"branch_code":"a\nb"}),
    ] {
        assert_eq!(
            member(json!([]), bad).unwrap_err().code,
            codes::AUTHZ_DENIED
        );
    }
    for (key, value) in [("attributes", attrs), ("domainRoles", json!([name]))] {
        let mut body = claims("service", "viewer", "api_key");
        body["norn"][key] = value;
        assert_eq!(
            resolve(&token(&body)).unwrap_err().code,
            codes::AUTHZ_DENIED
        );
    }
    let custom = TokenVerifier::from_jwks(ISSUER, "norn-host", &jwks(), &CUSTOM).unwrap();
    for escalated in ["staff", "host.staff"] {
        let mut body = claims("user", "staff", "password");
        body["norn"]["domainRoles"] = json!([name, escalated]);
        assert_eq!(
            custom
                .principal(&token(&body), &cell(), NOW)
                .unwrap_err()
                .code,
            codes::AUTHZ_DENIED
        );
    }
}
