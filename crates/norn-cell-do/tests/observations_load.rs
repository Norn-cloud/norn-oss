//! `POST /v1/observations:load`: a page of a recorded export lands through
//! the admitted mappings, once, for a caller the policy lets sync sources.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "route correspondence"
)]
use crate::hosted::request as http_request;
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::connect::Connect;
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::{seed, server};
use serde_json::{Value, json};

const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");

const SCOPE: &str = "orgId=org_demo&environmentId=dev";

fn upload_vars() -> Value {
    json!({
        "NORN_S3_ENDPOINT": "https://storage.example.test",
        "NORN_S3_BUCKET": "uploads-bucket",
        "NORN_S3_ACCESS_KEY_ID": "key-id",
        "NORN_S3_SECRET_ACCESS_KEY": "secret",
    })
}

fn connect() -> Connect {
    Connect::new(&seed::demo_scope(), "[]", &upload_vars().to_string()).unwrap()
}

fn load(
    connect: &mut Connect,
    host: &DevHost<NativeEngine>,
    principals: &FixturePrincipals,
    authorization: Option<&str>,
    body: &str,
) -> (u16, Value) {
    let req = http_request(
        "POST",
        "/v1/observations:load",
        SCOPE,
        authorization,
        0,
        body,
    );
    let routed = connect
        .route(Some(host), principals, &req, 0)
        .expect("route");
    (
        routed.response.status,
        serde_json::from_str(&routed.response.body).unwrap_or(Value::Null),
    )
}

fn find<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    match value {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|v| find(v, key))),
        Value::Array(items) => items.iter().find_map(|item| find(item, key)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
    }
}

fn host() -> (DevHost<NativeEngine>, FixturePrincipals) {
    crate::hosted::demo_host(DEMO_FIXTURES).unwrap()
}

fn export() -> Value {
    serde_json::from_str(include_str!(
        "../../../registry/packs/erpnext/synthetic.json"
    ))
    .unwrap()
}

fn same_item(n: usize) -> Vec<Value> {
    let item = export()["snapshot"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["dataset"] == "Item")
        .unwrap()
        .clone();
    (0..n)
        .map(|k| {
            let mut r = item.clone();
            r["record"]["name"] = json!(format!("SYN-ERPNEXT-item-{k:03}"));
            r["record"]["label"] = json!(format!("L{k}"));
            r
        })
        .collect()
}

fn item_label(host: &DevHost<NativeEngine>, principals: &FixturePrincipals) -> Value {
    let req = http_request(
        "GET",
        "/v1/objects/canon.Item/demo%2Fitem%2Fgold",
        SCOPE,
        ADMIN,
        0,
        "",
    );
    let resp = server::handle(host, principals, &req);
    assert_eq!(resp.status, 200, "{}", resp.body);
    find(&serde_json::from_str(&resp.body).unwrap(), "label")
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn a_load_the_cell_splits_is_charged_per_commit_and_resumes() {
    crate::hosted::assert_hegel(5, |case| {
        let size = usize::from(
            case.draw(
                norn_testkit::hegel::generators::integers::<u8>()
                    .min_value(40)
                    .max_value(100),
            ),
        );
        let (host, principals) = host();
        let mut connect = connect();
        let snapshot = same_item(size);
        let mut from = 0_usize;
        let (mut reported, mut landed, mut calls) = (0_u64, 0_u64, 0);
        while from < snapshot.len() {
            let body =
                json!({ "profile": export()["profile"], "snapshot": snapshot[from..] }).to_string();
            let (status, loaded) = load(&mut connect, &host, &principals, ADMIN, &body);
            assert_eq!(status, 200, "{loaded}");
            let rows = u64::try_from(snapshot.len() - from).unwrap();
            let fits = (16_400 - 100 * rows) / 800;
            assert!(loaded["commits"].as_u64().unwrap() <= fits, "{loaded}");
            reported += loaded["rows"].as_u64().unwrap();
            landed +=
                loaded["landed"].as_u64().unwrap() + loaded["alreadyLanded"].as_u64().unwrap();
            calls += 1;
            assert!(calls < 30, "a load always makes progress: {loaded}");
            match loaded["next"].as_u64() {
                Some(next) => from += usize::try_from(next).unwrap(),
                None => from = snapshot.len(),
            }
        }
        assert!(calls > 1, "the first load stopped at its budget");
        let rows = u64::try_from(size).unwrap();
        assert_eq!((reported, landed), (rows, rows));
        assert_eq!(
            item_label(&host, &principals),
            json!(format!("L{}", size.saturating_sub(1)))
        );
    });
}

#[test]
fn a_load_resumes_past_disputed_and_repeated_runs() {
    use norn_testkit::hegel::generators::{integers, vecs};
    crate::hosted::assert_hegel(5, |case| {
        let disputed = case.draw(vecs(integers::<u8>().max_value(3)).min_size(1).max_size(6));
        let disputed: Vec<_> = disputed.into_iter().map(usize::from).collect();
        let valid = case.draw(integers::<u8>().min_value(87).max_value(96));
        let (reported, quarantined, landed, calls) =
            load_past_disputes(&disputed, usize::from(valid));
        let bad = u64::try_from(disputed.len()).unwrap();
        assert!(calls > 1);
        assert_eq!(
            (reported, quarantined, landed),
            (bad.saturating_add(u64::from(valid)), bad, u64::from(valid))
        );
    });
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded test counters, as in a #[test] body"
)]
fn load_past_disputes(disputed: &[usize], valid: usize) -> (u64, u64, u64, u32) {
    let export = export();
    let holding = export["snapshot"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["dataset"] == "Warehouse Lot Balance")
        .unwrap()
        .clone();
    let row = |name: String, key: String, qty: i64| {
        let mut r = holding.clone();
        r["record"]["name"] = json!(name);
        r["record"]["custom_norn_ref"] = json!(key);
        r["record"]["quantity"] = json!(qty);
        r
    };
    let refused = |k: usize, q: i64| {
        row(
            format!("SYN-disputed-{k}"),
            "demo/holding/disputed".into(),
            q,
        )
    };
    let mut snapshot: Vec<Value> = disputed.iter().map(|&k| refused(k, 1)).collect();
    snapshot.extend((0..valid).map(|k| {
        row(
            format!("SYN-valid-{k:02}"),
            format!("demo/holding/valid/{k:02}"),
            2,
        )
    }));
    let parse = |snap: &[Value]| {
        norn_cell_do::recorded::Recorded::parse(
            &json!({"profile": export["profile"], "snapshot": snap}),
        )
        .unwrap()
        .observations()
        .unwrap()
    };
    let scope = seed::demo_scope();
    let mut store = seed::provision(NativeEngine::open_in_memory().unwrap(), &scope).unwrap();
    let mut distinct = disputed.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    let first: Vec<Value> = distinct.iter().map(|&k| refused(k, 1)).collect();
    let conflict: Vec<Value> = distinct.iter().map(|&k| refused(k, 9)).collect();
    for ((raw, inp), (other, _)) in parse(&first).iter().zip(parse(&conflict)) {
        store.inject_mapping_bundle(raw, inp).unwrap();
        store.inject_mapping_bundle(&other, inp).unwrap();
    }
    let (host, principals) = crate::hosted::fixture_host(store, scope, DEMO_FIXTURES).unwrap();
    let (mut connect, mut from) = (connect(), 0_usize);
    let (mut rep, mut land, mut quar, mut calls) = (0_u64, 0_u64, 0_u64, 0_u32);
    while from < snapshot.len() {
        let body = json!({"profile": export["profile"], "snapshot": snapshot[from..]}).to_string();
        let (s, l) = load(&mut connect, &host, &principals, ADMIN, &body);
        assert_eq!(s, 200, "{l}");
        rep += l["rows"].as_u64().unwrap();
        land += l["landed"].as_u64().unwrap() + l["alreadyLanded"].as_u64().unwrap();
        quar += l["quarantined"].as_u64().unwrap();
        calls += 1;
        assert!(calls < 10, "{l}");
        match l["next"].as_u64() {
            Some(n) => from += usize::try_from(n).unwrap(),
            None => from = snapshot.len(),
        }
    }
    (rep, quar, land, calls)
}
