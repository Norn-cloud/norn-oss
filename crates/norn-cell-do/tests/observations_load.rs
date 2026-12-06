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
use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::{seed, server};
use serde_json::{Value, json};

const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");

const SCOPE: &str = "orgId=org_demo&environmentId=dev";

fn connect() -> Connect {
    let vars = json!({
        "NORN_S3_ENDPOINT": "https://storage.example.test",
        "NORN_S3_BUCKET": "uploads-bucket",
        "NORN_S3_ACCESS_KEY_ID": "key-id",
        "NORN_S3_SECRET_ACCESS_KEY": "secret",
    });
    Connect::new(&seed::demo_scope(), "[]", &vars.to_string())
        .unwrap_or_else(|error| unreachable!("the configuration is well formed: {error}"))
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

fn post_admin(
    connect: &mut Connect,
    host: &DevHost<NativeEngine>,
    principals: &FixturePrincipals,
    path: &str,
    body: &str,
    now_ms: u64,
    fetched: Option<&[u8]>,
) -> (u16, Value) {
    let req = http_request("POST", path, SCOPE, ADMIN, now_ms / 1000, body);
    let routed = connect
        .route(Some(host), principals, &req, now_ms)
        .expect("connect route");
    let resp = match routed.then {
        Some((token, _)) => {
            connect.resume(Some(host), &token, 200, fetched.expect("S3 bytes"), now_ms)
        }
        None => routed.response,
    };
    (
        resp.status,
        serde_json::from_str(&resp.body).unwrap_or(Value::Null),
    )
}

fn find<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    match value {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|v| find(v, key))),
        Value::Array(items) => items.iter().find_map(|item| find(item, key)),
        _ => None,
    }
}

fn host() -> (DevHost<NativeEngine>, FixturePrincipals) {
    let scope = seed::demo_scope();
    let store = seed::provision(NativeEngine::open_in_memory().unwrap(), &scope).unwrap();
    let policy = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
    let principals = FixturePrincipals::new(DEMO_FIXTURES, policy.caller());
    let host = DevHost::from_store(store, scope, |c| c.payload.clone())
        .unwrap()
        .with_authorizer(policy);
    (host, principals)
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

/// S3 (INGEST-BATCH-1): a hosted load of 100 distinct source ids the cell
/// splits into 100 commits (every row keys the same item) is charged for
/// those commits: it stops within the budget and answers where to resume,
/// and the resumed loads land the rest with no row lost or reported twice.
#[test]
fn a_load_the_cell_splits_is_charged_per_commit_and_resumes() {
    let (host, principals) = host();
    let mut connect = connect();
    let snapshot = same_item(100);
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
        landed += loaded["landed"].as_u64().unwrap() + loaded["alreadyLanded"].as_u64().unwrap();
        calls += 1;
        assert!(calls < 30, "a load always makes progress: {loaded}");
        match loaded["next"].as_u64() {
            Some(next) => from += usize::try_from(next).unwrap(),
            None => from = snapshot.len(),
        }
    }
    assert!(calls > 1, "the first load stopped at its budget");
    assert_eq!(reported, 100);
    assert_eq!(landed, 100);
    assert_eq!(item_label(&host, &principals), json!("L99"));
}

#[test]
fn a_load_resumes_past_disputed_and_repeated_runs() {
    for (disputed, valid, exp) in [
        (&[0, 1, 2, 3][..], 96, (100, 4, 96)),
        (&[0; 5][..], 87, (92, 5, 87)),
    ] {
        let (rep, quar, land, calls) = load_past_disputes(disputed, valid);
        assert!(
            calls > 1 && (rep, quar, land) == exp,
            "{calls} {rep}/{quar}/{land}"
        );
    }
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
    let policy = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
    let principals = FixturePrincipals::new(DEMO_FIXTURES, policy.caller());
    let host = DevHost::from_store(store, scope, |c| c.payload.clone())
        .unwrap()
        .with_authorizer(policy);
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

#[test]
fn a_read_during_a_load_answers_before_the_load_ends() {
    let ((host, principals), export) = (host(), export());
    let mut history = json!({ "profile": export["profile"] });
    history["snapshot"] = Value::Array(
        (0..120)
            .map(|n| {
                let mut row = export["snapshot"][0].clone();
                row["sourceVersion"] = json!(format!("v{n:03}"));
                row
            })
            .collect(),
    );
    let rows = norn_cell_do::recorded::Recorded::parse(&history)
        .unwrap()
        .observations()
        .unwrap();
    let loading = std::sync::atomic::AtomicBool::new(true);
    let started = std::sync::Barrier::new(2);
    let (load_ms, reads) = std::thread::scope(|threads| {
        let load = threads.spawn(|| {
            started.wait();
            let at = std::time::Instant::now();
            let ingested = host.ingest(&rows);
            loading.store(false, std::sync::atomic::Ordering::Release);
            assert_eq!(ingested.unwrap().len(), 120);
            at.elapsed().as_millis()
        });
        started.wait();
        let mut reads = Vec::new();
        while loading.load(std::sync::atomic::Ordering::Acquire) {
            let at = std::time::Instant::now();
            let req = http_request("GET", "/v1/objects/canon.Party", SCOPE, ADMIN, 0, "");
            let resp = server::handle(&host, &principals, &req);
            assert_eq!(resp.status, 200, "{}", resp.body);
            reads.push((
                at.elapsed().as_millis(),
                loading.load(std::sync::atomic::Ordering::Acquire),
            ));
        }
        (load.join().unwrap(), reads)
    });
    let during: Vec<u128> = reads
        .iter()
        .filter(|(_, s)| *s)
        .map(|(ms, _)| *ms)
        .collect();
    assert!(
        during.len() >= 2 && during.iter().max().copied().unwrap_or_default() < load_ms / 2,
        "{load_ms} ms: {reads:?}"
    );
}

#[test]
fn a_load_commits_nothing_while_a_read_is_pinned() {
    let (host, principals) = host();
    let doc = json!({ "profile": export()["profile"], "snapshot": same_item(3) });
    let rows = norn_cell_do::recorded::Recorded::parse(&doc)
        .unwrap()
        .observations()
        .unwrap();
    let (head, reading) = (host.verified_head().unwrap(), host.reading());
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::scope(|t| {
        t.spawn(|| done.send(host.ingest(&rows).unwrap().len()).unwrap());
        assert!(
            finished
                .recv_timeout(std::time::Duration::from_millis(1_500))
                .is_err()
        );
        assert_eq!(host.verified_head().unwrap(), head);
        drop(reading);
        assert_eq!(
            finished
                .recv_timeout(std::time::Duration::from_secs(120))
                .unwrap(),
            3
        );
    });
    assert_eq!(item_label(&host, &principals), json!("L2"));
}

#[test]
fn verified_upload_ingests_json_and_csv_into_admitted_mapping_with_real_clock_and_quarantine() {
    const REAL_MS: u64 = 1_796_294_400_000;
    let ((host, principals), mut connect) = (host(), connect());
    let mut call = |p: &str, b: &str, t: u64, f: Option<&[u8]>| {
        post_admin(&mut connect, &host, &principals, p, b, t, f)
    };
    let csv = b"name,custom_norn_ref,label,role\nUPLOAD-PARTY-1,demo/party/upload-1,Uploaded Owner,owner\nUPLOAD-PARTY-BAD,demo/party/upload-bad,,\n";
    let b = json!({"fileName": "p.csv", "contentType": "text/csv", "size": csv.len()}).to_string();
    let (s, begun) = call("/v1/uploads:begin", &b, REAL_MS, None);
    let csv_id = begun["uploadId"].as_str().unwrap().to_owned();
    let (s2, done) = call(
        &format!("/v1/uploads/{csv_id}:complete"),
        "{}",
        REAL_MS,
        Some(csv),
    );
    assert!(s == 200 && s2 == 200, "{begun} {done}");
    let defs_before = host.active_definitions_version().unwrap();
    let csv_sha = done["sha256"].as_str().unwrap().to_owned();
    let ip = format!("/v1/uploads/{csv_id}:ingest");
    let req = json!({"mapping": "erpnext.three.mapping", "dataset": "Party", "sha256": csv_sha})
        .to_string();
    let bad_bytes = b"name,custom_norn_ref,label,role\nTAMPERED,x,y,owner\n";
    let bad_pin = json!({"mapping": "erpnext.three.mapping", "mappingSha256": "0".repeat(64), "dataset": "Party"}).to_string();
    let missing = json!({"mapping": "unknown.mapping", "dataset": "Party"}).to_string();
    for (body, bytes, exp_s, exp_c) in [
        (&req, bad_bytes.as_slice(), 409, "upload.changed"),
        (&bad_pin, csv.as_slice(), 409, "upload.mapping_mismatch"),
        (&missing, csv.as_slice(), 422, "upload.mapping_not_admitted"),
    ] {
        let (st, v) = call(&ip, body, REAL_MS, Some(bytes));
        assert!(st == exp_s && v["code"] == exp_c, "{v}");
    }
    let (st, res) = call(&ip, &req, REAL_MS, Some(csv));
    assert!(
        st == 200 && res["mapping"] == "erpnext.three.mapping" && res["sha256"] == csv_sha,
        "{res}"
    );
    assert!(
        res["capturedAt"] == "2026-12-03T10:40:00.000Z"
            && res["landed"] == 1
            && res["quarantined"] == 1,
        "{res}"
    );
    assert_eq!(host.active_definitions_version().unwrap(), defs_before);
    let map_sha = res["mappingSha256"].as_str().unwrap().to_owned();
    let jb = json!({"snapshot": [{"dataset": "Party", "record": {"name": "UPLOAD-PARTY-2", "custom_norn_ref": "demo/party/upload-2", "label": "JSON Custodian", "role": "custodian"}}]}).to_string();
    let b2 = json!({"fileName": "p.json", "contentType": "application/json", "size": jb.len()})
        .to_string();
    let (s, jb1) = call("/v1/uploads:begin", &b2, REAL_MS + 60_000, None);
    let jid = jb1["uploadId"].as_str().unwrap().to_owned();
    let (s2, jd) = call(
        &format!("/v1/uploads/{jid}:complete"),
        "{}",
        REAL_MS + 60_000,
        Some(jb.as_bytes()),
    );
    assert!(s == 200 && s2 == 200, "{jb1} {jd}");
    let jreq = json!({"mapping": "erpnext.three.mapping", "mappingSha256": map_sha, "sha256": jd["sha256"]}).to_string();
    let (s, jr) = call(
        &format!("/v1/uploads/{jid}:ingest"),
        &jreq,
        REAL_MS + 60_000,
        Some(jb.as_bytes()),
    );
    assert!(
        s == 200
            && jr["landed"] == 1
            && jr["quarantined"] == 0
            && jr["capturedAt"] == "2026-12-03T10:41:00.000Z",
        "{jr}"
    );
    let (s, ub) = call("/v1/uploads:begin", &b, REAL_MS, None);
    let uid = ub["uploadId"].as_str().unwrap();
    let (s2, uc) = call(
        &format!("/v1/uploads/{uid}:ingest"),
        &json!({"mapping": "erpnext.three.mapping", "dataset": "Party"}).to_string(),
        REAL_MS,
        Some(csv),
    );
    assert!(
        s == 200 && s2 == 409 && uc["code"] == "upload.not_completed",
        "{uc}"
    );
}
