#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    reason = "token correspondence"
)]
use crate::hosted::field;
use crate::hosted::request as http_request;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::{
    JWKS_MAX_AGE_SECS, JWKS_MAX_STALE_SECS, JWKS_RETRY_SECS, TokenPrincipals,
};
use norn_cell_do::{seed, server};
use serde_json::{Value, json};

const ISSUER: &str = "https://studio-preview.example";
const NOW: u64 = 1_800_000_000;
const SCOPE: &str = "orgId=org_demo&environmentId=dev";

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn jwks(keys: &[(u8, &str)]) -> String {
    let keys: Vec<Value> = keys
        .iter()
        .map(|(seed, kid)| {
            json!({ "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "kid": kid,
                    "x": URL_SAFE_NO_PAD.encode(key(*seed).verifying_key().as_bytes()) })
        })
        .collect();
    json!({ "keys": keys }).to_string()
}

fn sign(seed: u8, kid: &str, claims: &Value) -> String {
    let head = URL_SAFE_NO_PAD.encode(json!({ "alg": "EdDSA", "kid": kid }).to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signature = key(seed).sign(format!("{head}.{body}").as_bytes());
    format!(
        "Bearer {head}.{body}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

fn claims(kind: &str, org: &str, role: &str, amr: &str) -> Value {
    json!({ "iss": ISSUER, "aud": "norn-host", "sub": "u1", "iat": NOW - 10, "exp": NOW + 290,
            "norn": { "kind": kind, "org": org, "role": role, "amr": amr } })
}

struct Demo {
    host: DevHost<NativeEngine>,
    tokens: TokenPrincipals,
    caller: std::sync::Arc<norn_cell_do::policy::CallerSlot>,
    object_types: Vec<String>,
    role_reads: norn_cell_do::policy::RoleReads,
}

fn demo() -> Demo {
    demo_with(&[(1, "k1")])
}

fn demo_with(issuer_keys: &[(u8, &str)]) -> Demo {
    let scope = seed::demo_scope();
    let store = seed::provision(crate::storage::engine().unwrap(), &scope).unwrap();
    let policy = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
    let tokens = TokenPrincipals::new(
        ISSUER,
        &jwks(issuer_keys),
        scope.clone(),
        policy.caller(),
        NOW,
    )
    .unwrap();
    let caller = policy.caller();
    let role_reads = policy.role_reads();
    let object_types = store
        .model()
        .object_types()
        .map(|object_type| object_type.name.as_str().to_owned())
        .collect();
    let host = DevHost::from_store(store, scope, |command| command.payload.clone())
        .unwrap()
        .with_authorizer(policy);
    Demo {
        host,
        tokens,
        caller,
        object_types,
        role_reads,
    }
}

fn defs(demo: &Demo, authorization: Option<&str>) -> server::Response {
    defs_at(demo, authorization, NOW)
}

fn defs_at(demo: &Demo, authorization: Option<&str>, now: u64) -> server::Response {
    let request = http_request("GET", "/v1/definitions", SCOPE, authorization, now, "");
    server::handle(&demo.host, &demo.tokens, &request)
}

#[test]
fn tokens_under_sqlite_spill_and_reopen() {
    crate::storage::assert_laws(&[
        signed_session_authority_matches_the_scope_and_credential_model,
        access_documents_agree_with_declared_grants,
        anonymous_foreign_and_out_of_scope_access_reads_share_the_denial,
        jwks_refresh_expiry_and_retry_intervals_enforce_s3,
        clock_rollbacks_stay_denied_until_a_fresh_jwks_refetch,
        provisioning_a_served_cell_tells_only_its_owner_that_it_exists,
    ]);
}

fn signed_session_authority_matches_the_scope_and_credential_model() {
    let demo = demo();
    let anonymous = defs(&demo, None);
    assert_eq!(anonymous.status, 403);
    let check = |token: &str, allowed| {
        let answer = defs(&demo, Some(token));
        if allowed {
            assert_eq!(answer.status, 200);
            assert_eq!(defs(&demo, None).status, 403);
        } else {
            assert_eq!((answer.status, &answer.body), (403, &anonymous.body));
        }
    };
    check("Basic dTE6cGFzcw==", false);
    for org in ["org_demo", "org_other"] {
        for role in ["owner", "admin", "member", "viewer", "analyst"] {
            for (kind, amr) in [("user", "password"), ("service", "api_key")] {
                let allowed = org == "org_demo"
                    && norn_api::principal::STUDIO_ROLES
                        .entries
                        .iter()
                        .any(|&(name, _, service)| name == role && (kind == "user" || service));
                let claims = claims(kind, org, role, amr);
                check(&sign(1, "k1", &claims), allowed);
                check(&sign(9, "k1", &claims), false);
                check(&sign(9, "k9", &claims), false);
            }
        }
    }
    for mask in 1..16 {
        let mut c = claims("user", "org_demo", "admin", "password");
        if mask & 1 != 0 {
            *c.pointer_mut("/iat").unwrap() = json!(NOW - 900);
            *c.pointer_mut("/exp").unwrap() = json!(NOW - 600);
        }
        if mask & 2 != 0 {
            *c.pointer_mut("/exp").unwrap() = json!(NOW + 3600);
        }
        if mask & 4 != 0 {
            *c.pointer_mut("/iss").unwrap() = json!("https://attacker.example");
        }
        if mask & 8 != 0 {
            *c.pointer_mut("/aud").unwrap() = json!("someone-else");
        }
        check(&sign(1, "k1", &c), false);
    }
}

#[test]
fn an_unknown_key_id_asks_for_one_refetch_and_new_keys_take_effect() {
    crate::hosted::assert_hegel(6, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>().min_value(2));
        let demo = self::demo();
        let token = admin_at(seed, "k2", NOW);
        assert_eq!(defs(&demo, Some(&token)).status, 403);
        assert!(demo.tokens.take_unknown_kid(NOW));
        assert!(!demo.tokens.take_unknown_kid(NOW));
        assert_eq!(admin_status(&demo, seed, "k1", NOW), 403);
        assert!(!demo.tokens.take_unknown_kid(NOW));
        demo.tokens
            .replace_jwks(&jwks(&[(1, "k1"), (seed, "k2")]), NOW)
            .unwrap();
        assert_eq!(defs(&demo, Some(&token)).status, 200);
        assert!(demo.tokens.replace_jwks(r#"{"keys":[]}"#, NOW).is_err());
        assert_eq!(defs(&demo, Some(&token)).status, 200);
    });
}

fn access(demo: &Demo, query: &str, authorization: Option<&str>) -> server::Response {
    let request = http_request("GET", "/v1/access", query, authorization, NOW, "");
    server::access(
        &demo.host,
        &demo.tokens,
        &demo.caller,
        &demo.object_types,
        &server::RoleExplainer {
            reads: &demo.role_reads,
            actions: None,
        },
        &request,
    )
}

fn access_documents_agree_with_declared_grants() {
    let demo = demo();
    let member = sign(1, "k1", &claims("user", "org_demo", "member", "password"));
    let object_type = demo.object_types.first().unwrap();
    let query = format!("{SCOPE}&objectType={object_type}");
    let response = access(&demo, &query, Some(&member));
    assert_eq!(response.status, 200);
    let page: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(*field(&page, "/objectType"), json!(object_type));
    assert_eq!(field(&page, "/roles").as_array().unwrap().len(), 4);
    assert_eq!(*field(&page, "/roles/0/actions"), json!([]));
    use norn_api::authz::ReadCapability::{Population, Sources, Values};
    for (rank, &(role, grants)) in DEMO_GRANTS.entries.iter().enumerate() {
        let token = sign(1, "k1", &claims("user", "org_demo", role, "password"));
        let response = access(&demo, SCOPE, Some(&token));
        assert_eq!(response.status, 200);
        let doc: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(
            *field(&doc, "/principal"),
            json!({"subjectId":"user:u1","actorKind":"user","roles":[role],"roleTable":"studio-roles/1"})
        );
        assert_eq!(*field(&doc, "/policy"), "demo.host.read");
        assert_eq!(*field(&doc, "/grantTable"), "norn-cell-do-grants/3");
        let row = field(&page, "/roles").get(rank).unwrap();
        assert_eq!(*field(row, "/role"), role);
        for (name, capability) in [
            ("population", Population),
            ("values", Values),
            ("sources", Sources),
        ] {
            let permit = grants.contains(&capability);
            let decision = if permit { "permit" } else { "deny" };
            let rule = permit.then(|| format!("norn-cell-do-grants/3:{role}"));
            assert_eq!(*field(row, &format!("/read/{name}/decision")), decision);
            assert_eq!(
                *field(&doc, "/capabilities").get(name).unwrap(),
                json!({"decision":decision,"rule":rule})
            );
        }
    }
    let unknown = access(&demo, &format!("{SCOPE}&objectType=no.Such"), Some(&member));
    assert_eq!(unknown.status, 403, "{}", unknown.body);
}

fn anonymous_foreign_and_out_of_scope_access_reads_share_the_denial() {
    let demo = demo();
    let shared = defs(&demo, None);
    assert_eq!(shared.status, 403);
    let admin = sign(1, "k1", &claims("user", "org_demo", "admin", "password"));
    let foreign = sign(1, "k1", &claims("user", "org_other", "admin", "password"));
    for (query, authorization) in [
        (SCOPE, None),
        (SCOPE, Some(foreign.as_str())),
        ("orgId=org_other&environmentId=dev", Some(admin.as_str())),
        ("orgId=org_demo", Some(admin.as_str())),
    ] {
        let refused = access(&demo, query, authorization);
        assert_eq!(
            (refused.status, &refused.body),
            (403, &shared.body),
            "{query} {authorization:?}"
        );
    }
    assert_eq!(
        access(&demo, &format!("{SCOPE}&sql=1"), Some(&admin)).status,
        400
    );
}

/// A token valid at `now`, signed by `seed`'s key as `kid`.
fn admin_at(seed: u8, kid: &str, now: u64) -> String {
    let mut claims = claims("user", "org_demo", "admin", "password");
    let times = claims.as_object_mut().unwrap();
    times.insert("iat".into(), json!(now - 10));
    times.insert("exp".into(), json!(now + 290));
    sign(seed, kid, &claims)
}

fn admin_status(demo: &Demo, seed: u8, kid: &str, now: u64) -> u16 {
    defs_at(demo, Some(&admin_at(seed, kid, now)), now).status
}

fn jwks_refresh_expiry_and_retry_intervals_enforce_s3() {
    let demo = demo_with(&[(1, "k1"), (2, "k2")]);
    let early = NOW + JWKS_MAX_AGE_SECS - 1;
    assert_eq!(admin_status(&demo, 2, "k2", early), 200);
    assert!(!demo.tokens.refresh_due(early));
    let due = NOW + JWKS_MAX_AGE_SECS;
    assert!(demo.tokens.refresh_due(due) && !demo.tokens.refresh_due(due));
    let revoked = admin_at(2, "k2", due);
    assert_eq!(defs_at(&demo, Some(&revoked), due).status, 200);
    demo.tokens.replace_jwks(&jwks(&[(1, "k1")]), due).unwrap();
    assert_eq!(defs_at(&demo, Some(&revoked), due).status, 403);
    assert_eq!(admin_status(&demo, 1, "k1", due), 200);
    assert!(!demo.tokens.refresh_due(due + JWKS_MAX_AGE_SECS - 1));
    assert!(demo.tokens.refresh_due(due + JWKS_MAX_AGE_SECS));

    let stale_demo = self::demo();
    let stale_edge = NOW + JWKS_MAX_STALE_SECS;
    assert_eq!(admin_status(&stale_demo, 1, "k1", stale_edge), 200);
    let stale = stale_edge + 1;
    let token = admin_at(1, "k1", stale);
    let anon = defs_at(&stale_demo, None, stale);
    let refused = defs_at(&stale_demo, Some(&token), stale);
    assert_eq!((refused.status, &refused.body), (403, &anon.body));
    assert!(stale_demo.tokens.refresh_due(stale));
    assert!(
        stale_demo
            .tokens
            .replace_jwks("{\"keys\":[]}", stale)
            .is_err()
    );
    assert!(!stale_demo.tokens.refresh_due(stale + JWKS_RETRY_SECS - 1));
    assert!(stale_demo.tokens.refresh_due(stale + JWKS_RETRY_SECS));
    assert_eq!(defs_at(&stale_demo, Some(&token), stale).status, 403);
    stale_demo
        .tokens
        .replace_jwks(&jwks(&[(1, "k1")]), stale)
        .unwrap();
    assert_eq!(defs_at(&stale_demo, Some(&token), stale).status, 200);

    let retry_demo = self::demo();
    let unknown = admin_at(9, "k9", NOW);
    for at in NOW..=NOW + JWKS_RETRY_SECS {
        let want_flag = (at - NOW).is_multiple_of(JWKS_RETRY_SECS);
        assert_eq!(defs_at(&retry_demo, Some(&unknown), at).status, 403);
        assert_eq!(retry_demo.tokens.take_unknown_kid(at), want_flag);
    }
}

fn clock_rollbacks_stay_denied_until_a_fresh_jwks_refetch() {
    let demo = demo();
    let stale = NOW + JWKS_MAX_STALE_SECS + 1;
    assert_eq!(admin_status(&demo, 1, "k1", stale), 403);
    let back = NOW + 100;
    let token = admin_at(1, "k1", back);
    for at in [back, back + 1, NOW] {
        assert_eq!(defs_at(&demo, Some(&token), at).status, 403);
    }
    assert!(demo.tokens.refresh_due(back));
    assert!(!demo.tokens.refresh_due(back + JWKS_RETRY_SECS - 1));
    assert!(demo.tokens.replace_jwks("{\"keys\":[]}", back).is_err());
    assert_eq!(defs_at(&demo, Some(&token), back).status, 403);

    let bounded = self::demo();
    let edge = NOW + JWKS_MAX_STALE_SECS;
    let mut latest = NOW;
    for at in [edge, edge - 120, edge + 60] {
        let permit = at >= latest && at <= edge;
        latest = latest.max(at);
        assert_eq!(
            admin_status(&bounded, 1, "k1", at),
            if permit { 200 } else { 403 }
        );
    }
    let probe = self::demo();
    assert!(!probe.tokens.refresh_due(NOW + 200));
    assert!(probe.tokens.refresh_due(NOW + 100));
    assert_eq!(admin_status(&probe, 1, "k1", NOW + 100), 403);

    let rec = demo_with(&[(1, "k1"), (2, "k2")]);
    assert_eq!(admin_status(&rec, 2, "k2", NOW + 200), 200);
    let rback = NOW + 50;
    assert_eq!(admin_status(&rec, 2, "k2", rback), 403);
    assert!(rec.tokens.refresh_due(rback));
    rec.tokens.replace_jwks(&jwks(&[(1, "k1")]), rback).unwrap();
    assert_eq!(admin_status(&rec, 1, "k1", rback), 200);
    assert_eq!(admin_status(&rec, 2, "k2", rback), 403);
    let later = rback + JWKS_MAX_AGE_SECS;
    assert!(!rec.tokens.refresh_due(later - 1) && rec.tokens.refresh_due(later));
    let redge = rback + JWKS_MAX_STALE_SECS;
    for at in redge - 1..=redge + 1 {
        let want = if at <= redge { 200 } else { 403 };
        assert_eq!(admin_status(&rec, 1, "k1", at), want);
    }
}

fn provisioning_a_served_cell_tells_only_its_owner_that_it_exists() {
    let demo = demo();
    let call = |method: &str, authorization: Option<&str>, body: &str| {
        let request = http_request(
            method,
            norn_api::provision::PROVISION_PATH,
            SCOPE,
            authorization,
            NOW,
            body,
        );
        server::handle(&demo.host, &demo.tokens, &request)
    };
    let owner = sign(1, "k1", &claims("user", "org_demo", "owner", "password"));
    for body in ["", "{}", "not json"] {
        let response = call("POST", Some(&owner), body);
        let refusal: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(
            (response.status, field(&refusal, "/code").as_str()),
            (409, Some(norn_api::provision::codes::PROVISION_CONFLICT)),
            "{body:?}"
        );
        assert_eq!(*field(&refusal, "/message"), "the cell already exists");
    }
    let denied = call("POST", None, "");
    assert_eq!(denied.status, 403);
    for role in ["admin", "member", "viewer"] {
        let token = sign(1, "k1", &claims("user", "org_demo", role, "password"));
        assert_eq!(call("POST", Some(&token), ""), denied, "{role}");
    }
    let service = sign(1, "k1", &claims("service", "org_demo", "member", "api_key"));
    assert_eq!(call("POST", Some(&service), ""), denied);
    assert_eq!(call("GET", Some(&owner), "").status, 405);
}
