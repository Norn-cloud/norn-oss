#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    reason = "token correspondence"
)]
use crate::hosted::request as http_request;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::TokenPrincipals;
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
