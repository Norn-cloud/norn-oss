//! Native correspondence for the Durable Object read dispatch: the same
//! `server::handle` over `NativeEngine` that the DO runs over DO SQLite.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "dispatch correspondence"
)]
use crate::hosted::request as http_request;
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::{seed, server};
use serde_json::Value;

const VIEWER: Option<&str> = Some("Bearer fixture:admin@demo");
const SCOPE: &str = "orgId=org_demo&environmentId=dev";

/// The demo cell with its fixture principals recording into its policy.
struct Demo {
    host: DevHost<NativeEngine>,
    principals: FixturePrincipals,
}

fn host(engine: NativeEngine) -> Demo {
    let scope = seed::demo_scope();
    let store = seed::provision(engine, &scope).expect("demo cell provisions");
    let (host, principals) = crate::hosted::fixture_host(store, scope, DEMO_FIXTURES).unwrap();
    Demo { host, principals }
}

fn call(
    demo: &Demo,
    method: &str,
    path: &str,
    query: &str,
    authorization: Option<&str>,
) -> server::Response {
    let request = http_request(method, path, query, authorization, 0, "");
    server::handle(&demo.host, &demo.principals, &request)
}

fn get(host: &Demo, path: &str, query: &str, auth: Option<&str>) -> (u16, Value) {
    let response = call(host, "GET", path, query, auth);
    (
        response.status,
        serde_json::from_str(&response.body).unwrap(),
    )
}

#[test]
fn anonymous_foreign_and_unknown_principals_get_one_denial() {
    let host = host(NativeEngine::open_in_memory().unwrap());
    let denied = call(&host, "GET", "/v1/definitions", SCOPE, None);
    assert_eq!(denied.status, 403);
    for (query, auth) in [
        (SCOPE, Some("Bearer fixture:nobody@demo")),
        (SCOPE, Some("Bearer admin@demo")),
        ("orgId=foreign&environmentId=dev", VIEWER),
        ("orgId=org_demo", VIEWER),
    ] {
        let response = call(&host, "GET", "/v1/definitions", query, auth);
        assert_eq!(
            (response.status, &response.body),
            (403, &denied.body),
            "{query} {auth:?}"
        );
    }
    assert!(!denied.body.contains("org_demo"));
}

#[test]
fn malformed_requests_and_other_routes_refuse_without_reading() {
    let host = host(NativeEngine::open_in_memory().unwrap());
    for query in [
        "orgId=org_demo&environmentId=dev&sql=select",
        "orgId=org_demo&orgId=org_demo&environmentId=dev",
        "orgId=org_demo&environmentId=dev&version=-1",
    ] {
        let (status, refusal) = get(&host, "/v1/definitions", query, VIEWER);
        assert_eq!(
            (status, refusal["code"].as_str()),
            (400, Some("request.invalid")),
            "{query}"
        );
    }
    let long = format!("{SCOPE}&{}", "x".repeat(server::MAX_QUERY_BYTES));
    assert_eq!(get(&host, "/v1/definitions", &long, VIEWER).0, 400);
    assert_eq!(
        get(
            &host,
            "/v1/definitions",
            &format!("{SCOPE}&version=9"),
            VIEWER
        )
        .0,
        404
    );
    assert_eq!(get(&host, "/v1/tables", SCOPE, VIEWER).0, 404);
    let post = call(&host, "POST", "/v1/definitions", SCOPE, VIEWER);
    assert_eq!(post.status, 405);
}

/// Object path segments are percent-decoded only: a raw `&` is part of the
/// segment, never a query separator that truncates it.
#[test]
fn object_path_segments_keep_a_raw_ampersand() {
    let demo = host(NativeEngine::open_in_memory().unwrap());
    let status = |path| get(&demo, path, SCOPE, VIEWER).0;
    assert_eq!(status("/v1/objects/canon.Party"), 200);
    assert_eq!(status("/v1/objects/canon%2EParty"), 200);
    assert_ne!(status("/v1/objects/canon.Party&x=1"), 200);
    assert_eq!(status("/v1/objects/canon.Party/SYN-PARTY-01"), 200);
    assert_eq!(status("/v1/objects/canon.Party/SYN%2DPARTY-01"), 200);
    assert_eq!(status("/v1/objects/canon.Party/SYN-PARTY-01&x"), 404);
}

/// A path segment that is not UTF-8 once decoded names nothing: it refuses
/// rather than alias another id through the replacement character.
#[test]
fn a_non_utf8_object_path_segment_refuses() {
    let demo = host(NativeEngine::open_in_memory().unwrap());
    for path in [
        "/v1/objects/canon.Party/%FF",
        "/v1/objects/canon.Party/%FE",
        "/v1/objects/canon%FF",
    ] {
        let (status, body) = get(&demo, path, SCOPE, VIEWER);
        assert_eq!(status, 400, "{path}: {body}");
    }
}

/// A cursor up to the host's cursor bound is never refused for the query
/// string's length: it reaches the route, which judges the cursor itself.
#[test]
fn a_cursor_at_the_cursor_bound_reaches_the_route() {
    let demo = host(NativeEngine::open_in_memory().unwrap());
    let after = "A".repeat(norn_api::object_query::MAX_CURSOR_BYTES);
    let (status, body) = get(
        &demo,
        "/v1/objects/canon.Party",
        &format!("{SCOPE}&limit=2&after={after}"),
        VIEWER,
    );
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["diagnostics"][0]["code"], "query.cursor_invalid");
}

/// Served routes the `OpenAPI` document does not describe, each with its reason.
const UNDOCUMENTED: &[server::Route] = &[
    server::Route::Access,
    server::Route::SourceSync,
    server::Route::UploadBegin,
    server::Route::UploadRead,
    server::Route::UploadComplete,
    server::Route::UploadLoad,
    server::Route::UploadDefine,
    server::Route::ObservationsLoad,
    server::Route::ProcessMiningDiscover,
    server::Route::ProcessMiningReplayDiff,
];

/// The route's path template with every `{parameter}` filled by `x`.
fn concrete(template: &str) -> String {
    let mut path = String::new();
    let mut parameter = false;
    for character in template.chars() {
        match character {
            '{' => {
                parameter = true;
                path.push('x');
            }
            '}' => parameter = false,
            _ if parameter => {}
            other => path.push(other),
        }
    }
    path
}

/// The generated document describes exactly what the host serves: every
/// route is documented or named above, the document names no route the host
/// does not serve, and each route's method is the one the router accepts.
#[test]
#[rustfmt::skip]
fn every_served_route_is_documented_or_named_as_undocumented() {
    let document: Value = serde_json::from_str(&norn_api::openapi::openapi_json().unwrap()).unwrap();
    let documented: std::collections::BTreeSet<(String, String)> = document["paths"].as_object().unwrap().iter()
        .flat_map(|(path, item)| item.as_object().unwrap().keys()
            .filter(|m| matches!(m.as_str(), "get" | "post" | "put" | "patch" | "delete"))
            .map(move |m| (m.to_uppercase(), path.clone()))).collect();
    let served: std::collections::BTreeSet<(String, String)> = server::Route::ALL.iter()
        .filter(|route| !UNDOCUMENTED.contains(route))
        .map(|route| { let (m, t) = route.signature(); (m.to_owned(), t.to_owned()) }).collect();
    assert_eq!(documented, served);

    let demo = host(NativeEngine::open_in_memory().unwrap());
    for &route in server::Route::ALL {
        let (method, template) = route.signature();
        let path = concrete(template);
        assert_eq!(server::Route::of(&path), Some(route), "{template}");
        let effect = norn_api::route_table::effect(method, &path).unwrap_or_else(|| panic!("{method} {template} has no route table entry"));
        let commits = effect == norn_api::route_table::RouteEffect::Commits;
        if !UNDOCUMENTED.contains(&route) { assert_eq!(document["paths"][template]["x-norn-commits"].as_array().unwrap().iter().any(|m| *m == method.to_lowercase()), commits, "{method} {template}"); }
        if UNDOCUMENTED.contains(&route) { continue; }
        let served = call(&demo, method, &path, SCOPE, VIEWER);
        let code: Value = serde_json::from_str(&served.body).unwrap();
        assert!(served.status != 405 && code["code"] != "route.not_found", "{method} {template}: {} {}", served.status, served.body);
        let other = if method == "GET" { "POST" } else { "GET" };
        let refused = call(&demo, other, &path, SCOPE, VIEWER);
        assert_eq!(refused.status, 405, "{other} {template}: {}", refused.body);
    }
    for path in ["/v1/nothing", "/v1/access", "/v1/objects", "/v1/objects/x/x/audit"] {
        let (status, body) = get(&demo, path, SCOPE, VIEWER);
        assert_eq!((status, body["code"].as_str()), (404, Some("route.not_found")), "{path}");
    }
    let post = |path: &str, auth: Option<&str>, body: &str| server::handle(&demo.host, &demo.principals, &http_request("POST", path, SCOPE, auth, 0, body));
    let ok_trace = r#"{"action_id":"a","call_id":"c1","committed_at_ms":1,"actor_id":"u","outcome":{"kind":"committed"},"latency_us":5,"markings":[]}"#;
    let secret_trace = r#"{"traces":[{"action_id":"a","call_id":"c1","committed_at_ms":1,"actor_id":"u","outcome":{"kind":"committed"},"latency_us":5,"markings":["restricted.secret"]}]}"#;
    let discover_ok = format!(r#"{{"traces":[{ok_trace}]}}"#);
    let replay_ok = format!(r#"{{"baseline":[{ok_trace}],"counterfactual":[{ok_trace}]}}"#);
    for (path, auth, body, want_status) in [
        ("/v1/intelligence/ocel/discover", None, "{bad", 403), ("/v1/intelligence/replay/diff", None, "{bad", 403),
        ("/v1/intelligence/ocel/discover", VIEWER, r#"{"traces":[]}"#, 400), ("/v1/intelligence/ocel/discover", VIEWER, secret_trace, 403),
        ("/v1/intelligence/ocel/discover", VIEWER, &discover_ok, 200), ("/v1/intelligence/replay/diff", VIEWER, &replay_ok, 200),
    ] {
        let got = post(path, auth, body);
        assert_eq!(got.status, want_status, "{path} {auth:?}: {}", got.body);
    }
    assert_eq!(call(&demo, "GET", "/v1/intelligence/ocel/discover", SCOPE, VIEWER).status, 405);
}
