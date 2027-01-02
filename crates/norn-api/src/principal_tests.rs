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

#[hegel::test(crate::hegel_cases(64))]
fn signed_tokens_match_the_role_and_accountability_model(tc: hegel::TestCase) {
    let kind = tc.draw(gs::from_regex("user|service"));
    let role = tc.draw(gs::from_regex("member|viewer|owner|admin|[a-z]{1,8}"));
    let method = tc.draw(gs::from_regex("password|magic_link|oauth|api_key"));
    let person = tc
        .draw(gs::booleans())
        .then(|| tc.draw(gs::from_regex("alice|[ ]alice|e\u{301}|")));
    let responsible = tc
        .draw(gs::booleans())
        .then(|| tc.draw(gs::from_regex("alice|[ ]alice|e\u{301}|")));
    let mut body = claims(&kind, &role, &method);
    if let Some(name) = &person {
        body["norn"]["accountablePerson"] = json!(name);
    }
    if let Some(name) = &responsible {
        body["norn"]["responsiblePerson"] = json!(name);
    }
    let actual = resolve(&token(&body));
    let service = kind == "service";
    let known = matches!(role.as_str(), "member" | "viewer" | "owner" | "admin");
    let allowed = if service {
        method == "api_key"
            && matches!(role.as_str(), "member" | "viewer")
            && person.is_none()
            && responsible.as_deref().is_none_or(|s| s == "alice")
    } else {
        method != "api_key"
            && known
            && person.as_deref().is_none_or(|s| s == "alice")
            && responsible.is_none()
    };
    assert_eq!(actual.is_ok(), allowed, "{body}");
    if let Ok(principal) = actual {
        let actor_kind = if service {
            ActorKind::Service
        } else {
            ActorKind::User
        };
        let expected = Principal {
            subject_id: format!("{kind}:u1"),
            actor_kind,
            org_id: "org_a".into(),
            environment_id: None,
            roles: vec![role],
            auth_method: method,
            role_table: "studio-roles/1",
            accountable_person: person,
            responsible_person: responsible.map(|name| format!("user:{name}")),
            attributes: BTreeMap::new(),
        };
        assert_eq!(principal, expected);
    }
}

#[hegel::test(crate::hegel_cases(48))]
fn a_token_that_names_a_guest_signs_nobody_in(tc: hegel::TestCase) {
    let role = tc.draw(gs::from_regex("member|viewer|owner|admin"));
    let grant = json!({
        "grantId": tc.draw(gs::from_regex("[a-z0-9-]{0,12}")),
        "generation": tc.draw(crate::ints::<u64>(0, 9)),
        "revision": tc.draw(crate::ints::<u64>(0, 9)),
    });
    let ordinary = claims("user", &role, "password");
    assert!(resolve(&token(&ordinary)).is_ok());
    for named in [grant, json!(null), json!({}), json!(true)] {
        for role in [role.as_str(), "guest"] {
            let mut body = claims("user", role, "password");
            body["norn"]["guest"] = named.clone();
            assert!(resolve(&token(&body)).is_err(), "{body}");
        }
    }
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
    let mut wrong_env = admin.clone();
    wrong_env["norn"]["env"] = json!(other);
    cases.push(token(&wrong_env));
    let mut empty_env = admin.clone();
    empty_env["norn"]["env"] = json!("");
    cases.push(token(&empty_env));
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

#[test]
fn subject_id_attribute_is_accepted_as_legacy_data() {
    let mut body = claims("user", "member", "password");
    body["norn"]["attributes"] = json!({"subject_id":"another-user"});
    let principal = resolve(&token(&body)).unwrap();
    assert_eq!(principal.subject_id, "user:u1");
    assert_eq!(
        principal.attributes.get("subject_id"),
        Some(&AttrValue::String("another-user".into()))
    );
}
#[test]
fn algorithm_agility_supports_es256_and_rejects_alg_none_and_mismatches() {
    use p256::ecdsa::{Signature as P256Sig, SigningKey as P256Sk, signature::Signer as _};

    let p256_secret = P256Sk::from_bytes(&[0x2a_u8; 32].into()).unwrap();
    let sec1 = p256_secret.verifying_key().to_sec1_point(false);
    let sec1_bytes = sec1.as_bytes();
    let x = URL_SAFE_NO_PAD.encode(&sec1_bytes[1..33]);
    let y = URL_SAFE_NO_PAD.encode(&sec1_bytes[33..65]);
    let ed_x = URL_SAFE_NO_PAD.encode(key(1).verifying_key().as_bytes());
    let multi_jwks = json!({
        "keys": [
            { "kty": "OKP", "crv": "Ed25519", "x": ed_x, "kid": "ed1", "alg": "EdDSA", "use": "sig" },
            { "kty": "EC", "crv": "P-256", "x": x, "y": y, "kid": "ec1", "alg": "ES256", "use": "sig" },
            { "kty": "EC", "crv": "P-256", "x": x, "y": y, "kid": "bad_alg", "alg": "EdDSA" },
            { "kty": "EC", "crv": "P-256", "x": x, "y": y, "kid": "enc_only", "alg": "ES256", "use": "enc" }
        ]
    })
    .to_string();
    let v = TokenVerifier::from_jwks(ISSUER, "norn-host", &multi_jwks, &STUDIO_ROLES).unwrap();
    let body = claims("user", "member", "oauth");

    let head = URL_SAFE_NO_PAD.encode(json!({ "alg": "ES256", "kid": "ec1" }).to_string());
    let payload = URL_SAFE_NO_PAD.encode(body.to_string());
    let signing_input = format!("{head}.{payload}");
    let sig: P256Sig = p256_secret.sign(signing_input.as_bytes());
    let es256_jwt = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()));
    let principal = v.principal(&es256_jwt, &cell(), NOW).unwrap();
    assert_eq!(principal.subject_id, "user:u1");
    assert_eq!(principal.auth_method, "oauth");

    for alg in ["none", "None", "NONE"] {
        let none_head = URL_SAFE_NO_PAD.encode(json!({ "alg": alg, "kid": "ec1" }).to_string());
        let none_tok = format!("{none_head}.{payload}.");
        assert_eq!(
            v.principal(&none_tok, &cell(), NOW).unwrap_err().code,
            codes::AUTHZ_DENIED
        );
    }

    let eddsa_header_against_ec_key =
        sign(&key(1), &json!({ "alg": "EdDSA", "kid": "ec1" }), &body);
    assert_eq!(
        v.principal(&eddsa_header_against_ec_key, &cell(), NOW)
            .unwrap_err()
            .code,
        codes::AUTHZ_DENIED
    );
    let es256_head = URL_SAFE_NO_PAD.encode(json!({ "alg": "ES256", "kid": "ed1" }).to_string());
    let es256_input = format!("{es256_head}.{payload}");
    let es256_sig: P256Sig = p256_secret.sign(es256_input.as_bytes());
    let es256_header_against_ed_key = format!(
        "{es256_input}.{}",
        URL_SAFE_NO_PAD.encode(es256_sig.to_bytes())
    );
    assert_eq!(
        v.principal(&es256_header_against_ed_key, &cell(), NOW)
            .unwrap_err()
            .code,
        codes::AUTHZ_DENIED
    );

    for ignored_kid in ["bad_alg", "enc_only"] {
        let ignored_head =
            URL_SAFE_NO_PAD.encode(json!({ "alg": "ES256", "kid": ignored_kid }).to_string());
        let ignored_input = format!("{ignored_head}.{payload}");
        let ignored_sig: P256Sig = p256_secret.sign(ignored_input.as_bytes());
        let ignored_tok = format!(
            "{ignored_input}.{}",
            URL_SAFE_NO_PAD.encode(ignored_sig.to_bytes())
        );
        assert_eq!(
            v.principal(&ignored_tok, &cell(), NOW).unwrap_err().code,
            codes::AUTHZ_DENIED
        );
    }
}

#[test]
fn environment_scoped_verifier_requires_matching_env_claim() {
    let scoped = verifier().with_environment_scope();
    let org_wide = claims("user", "admin", "password");
    assert_eq!(
        scoped
            .principal(&token(&org_wide), &cell(), NOW)
            .unwrap_err()
            .code,
        codes::AUTHZ_DENIED
    );
    let mut matching_env = org_wide.clone();
    matching_env["norn"]["env"] = json!("preview");
    let principal = scoped
        .principal(&token(&matching_env), &cell(), NOW)
        .unwrap();
    assert_eq!(principal.environment_id.as_deref(), Some("preview"));
    let mut foreign_env = org_wide;
    foreign_env["norn"]["env"] = json!("prod");
    assert_eq!(
        scoped
            .principal(&token(&foreign_env), &cell(), NOW)
            .unwrap_err()
            .code,
        codes::AUTHZ_DENIED
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[hegel::test(crate::hegel_cases(64))]
fn responsible_person_is_a_bare_subject_and_matches_human_revocation(tc: hegel::TestCase) {
    let bare = tc.draw(gs::from_regex("[a-z][a-z0-9._-]{0,12}"));
    let shape = tc.draw(crate::ints::<u8>(0, 6));
    let candidate = match shape {
        0 => bare.clone(),
        1 => format!("user:{bare}"),
        2 => format!("service:{bare}"),
        3 => format!("{bare}:extra"),
        4 => "*".to_owned(),
        5 => format!(" {bare}"),
        _ => String::new(),
    };
    let mut human_claims = claims("user", "member", "password");
    human_claims["sub"] = json!(&bare);
    let human = resolve(&token(&human_claims)).unwrap();
    assert_eq!(human.subject_id, format!("user:{bare}"));

    let mut service_claims = claims("service", "member", "api_key");
    service_claims["sub"] = json!("bot");
    service_claims["norn"]["responsiblePerson"] = json!(&candidate);
    let actual = resolve(&token(&service_claims));
    let expected_valid = !candidate.is_empty()
        && candidate.trim() == candidate
        && !candidate.contains(':')
        && candidate != "*"
        && !is_reserved_principal(&format!("user:{candidate}"));
    assert_eq!(actual.is_ok(), expected_valid, "{candidate}");
    match actual {
        Err(refusal) => assert_eq!(refusal.code, codes::AUTHZ_DENIED),
        Ok(service) => {
            assert_eq!(
                service.responsible_person.as_deref(),
                Some(human.subject_id.as_str())
            );
            let actor = crate::policy::LocalActor::from_principal(&service);
            let issued = tc.draw(crate::ints::<u64>(1, 500));
            let sign_in = crate::signed_in::SignedIn::new(Some(actor.clone()), issued);
            let subjects: Vec<&str> = sign_in.answers_for().collect();
            assert_eq!(subjects, vec!["service:bot", human.subject_id.as_str()]);
            let model = norn_cell::Model::from_definitions(&[], &[]).unwrap();
            let store = norn_cell::HostStore::open_in_memory(model).unwrap();
            let host =
                crate::host::DevHost::from_store(store, cell(), |_| norn_ir::RuntimeObject::new())
                    .unwrap();
            assert!(
                sign_in
                    .ask(|_actor| host.reads().with_store(|_store| Ok(())))
                    .is_ok()
            );
            let ended = host
                .end_sign_ins((&human.subject_id, "operator", "left"), issued)
                .unwrap();
            let revoked = sign_in
                .ask(|_actor| host.reads().with_store(|_store| Ok(())))
                .unwrap_err();
            assert_eq!(revoked.code, codes::UNAUTHENTICATED);
            let fresh = crate::signed_in::SignedIn::new(
                Some(actor),
                ended.revocation_epoch.saturating_add(1),
            );
            assert!(
                fresh
                    .ask(|_actor| host.reads().with_store(|_store| Ok(())))
                    .is_ok()
            );
        }
    }
}
