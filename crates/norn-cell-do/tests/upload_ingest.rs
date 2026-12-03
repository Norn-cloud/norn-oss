//! `POST /v1/uploads/{id}:ingest`: verified byte-upload intake into an already-admitted
//! pinned typed mapping with real host capture clock and engine-bound provenance (#23).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test scenarios"
)]

use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::connect::Connect;
use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::{seed, server};
use serde_json::{Value, json};

const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");
const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const REAL_CAPTURE_MS: u64 = 1_796_294_400_000; // 2026-12-03T10:40:00Z

fn connect() -> Connect {
    let vars = json!({
        "NORN_S3_ENDPOINT": "https://storage.example.test",
        "NORN_S3_BUCKET": "uploads-bucket",
        "NORN_S3_ACCESS_KEY_ID": "key-id",
        "NORN_S3_SECRET_ACCESS_KEY": "secret",
    });
    Connect::new(&seed::demo_scope(), "[]", &vars.to_string()).expect("connect config")
}

fn post(
    connect: &mut Connect,
    host: &DevHost<NativeEngine>,
    principals: &FixturePrincipals,
    path: &str,
    body: &str,
    now_ms: u64,
    fetched: Option<&[u8]>,
) -> (u16, Value) {
    let request = server::Request {
        method: "POST",
        path,
        query: SCOPE,
        authorization: ADMIN,
        now: now_ms / 1000,
        body,
    };
    let routed = connect
        .route(Some(host), principals, &request, now_ms)
        .expect("connect route");
    let response = if let Some((token, _fetch)) = routed.then {
        let bytes = fetched.expect("route requested S3 fetch");
        connect.resume(Some(host), &token, 200, bytes, now_ms)
    } else {
        routed.response
    };
    (
        response.status,
        serde_json::from_str(&response.body).unwrap_or(Value::Null),
    )
}

fn begin_and_complete(
    connect: &mut Connect,
    host: &DevHost<NativeEngine>,
    principals: &FixturePrincipals,
    file_name: &str,
    content_type: &str,
    bytes: &[u8],
    now_ms: u64,
) -> (String, String) {
    let begin_body = json!({
        "fileName": file_name,
        "contentType": content_type,
        "size": bytes.len(),
    })
    .to_string();
    let (status, begun) = post(
        connect,
        host,
        principals,
        "/v1/uploads:begin",
        &begin_body,
        now_ms,
        None,
    );
    assert_eq!(status, 200, "{begun}");
    let upload_id = begun["uploadId"].as_str().unwrap().to_owned();
    let (status, completed) = post(
        connect,
        host,
        principals,
        &format!("/v1/uploads/{upload_id}:complete"),
        "{}",
        now_ms,
        Some(bytes),
    );
    assert_eq!(status, 200, "{completed}");
    let sha256 = completed["sha256"].as_str().unwrap().to_owned();
    (upload_id, sha256)
}

#[test]
fn verified_upload_ingests_json_and_csv_into_admitted_mapping_with_real_clock_and_quarantine() {
    let scope = seed::demo_scope();
    let store = seed::provision(NativeEngine::open_in_memory().unwrap(), &scope).unwrap();
    let policy = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
    let principals = FixturePrincipals::new(DEMO_FIXTURES, policy.caller());
    let host = DevHost::from_store(store, scope, |command| command.payload.clone())
        .unwrap()
        .with_authorizer(policy);
    let mut connect = connect();
    let defs_before = host.active_definitions_version().unwrap();

    // 1. Verified CSV upload with one eligible Party row and one invalid row (missing required label & role).
    let csv_bytes = b"name,custom_norn_ref,label,role\n\
        UPLOAD-PARTY-1,demo/party/upload-1,Uploaded Owner,owner\n\
        UPLOAD-PARTY-BAD,demo/party/upload-bad,,\n";
    let (csv_id, csv_sha) = begin_and_complete(
        &mut connect,
        &host,
        &principals,
        "parties.csv",
        "text/csv",
        csv_bytes,
        REAL_CAPTURE_MS,
    );

    // Refuses tampered bytes after :complete (UPLOAD-DIGEST-1).
    let ingest_req = json!({
        "mapping": "erpnext.three.mapping",
        "dataset": "Party",
        "sha256": csv_sha,
    })
    .to_string();
    let (status, tampered) = post(
        &mut connect,
        &host,
        &principals,
        &format!("/v1/uploads/{csv_id}:ingest"),
        &ingest_req,
        REAL_CAPTURE_MS,
        Some(b"name,custom_norn_ref,label,role\nTAMPERED,x,y,owner\n"),
    );
    assert_eq!(status, 409, "{tampered}");
    assert_eq!(tampered["code"], "upload.changed");

    // Refuses wrong mappingSha256 pin fail-closed.
    let bad_pin = json!({
        "mapping": "erpnext.three.mapping",
        "mappingSha256": "0".repeat(64),
        "dataset": "Party",
    })
    .to_string();
    let (status, mismatch) = post(
        &mut connect,
        &host,
        &principals,
        &format!("/v1/uploads/{csv_id}:ingest"),
        &bad_pin,
        REAL_CAPTURE_MS,
        Some(csv_bytes),
    );
    assert_eq!(status, 409, "{mismatch}");
    assert_eq!(mismatch["code"], "upload.mapping_mismatch");

    // Refuses unadmitted mapping without mutating definitions.
    let missing_map = json!({
        "mapping": "unknown.mapping",
        "dataset": "Party",
    })
    .to_string();
    let (status, unadmitted) = post(
        &mut connect,
        &host,
        &principals,
        &format!("/v1/uploads/{csv_id}:ingest"),
        &missing_map,
        REAL_CAPTURE_MS,
        Some(csv_bytes),
    );
    assert_eq!(status, 422, "{unadmitted}");
    assert_eq!(unadmitted["code"], "upload.mapping_not_admitted");

    // Verified ingest lands eligible row with real host capture time and quarantines invalid row.
    let (status, result) = post(
        &mut connect,
        &host,
        &principals,
        &format!("/v1/uploads/{csv_id}:ingest"),
        &ingest_req,
        REAL_CAPTURE_MS,
        Some(csv_bytes),
    );
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["mapping"], "erpnext.three.mapping");
    assert_eq!(result["sha256"], csv_sha);
    assert_eq!(result["capturedAt"], "2026-12-03T10:40:00Z");
    assert_ne!(result["capturedAt"], "2026-11-02T12:00:00Z");
    assert_eq!(result["landed"], 1, "{result}");
    assert_eq!(result["quarantined"], 1, "{result}");
    assert_eq!(
        host.active_definitions_version().unwrap(),
        defs_before,
        "pinned upload ingest must never mutate admitted definitions"
    );
    let mapping_sha = result["mappingSha256"].as_str().unwrap().to_owned();

    // 2. Verified JSON upload pinned by exact mappingSha256 also lands cleanly.
    let json_bytes = json!({
        "snapshot": [{
            "dataset": "Party",
            "record": {
                "name": "UPLOAD-PARTY-2",
                "custom_norn_ref": "demo/party/upload-2",
                "label": "JSON Custodian",
                "role": "custodian"
            }
        }]
    })
    .to_string();
    let (json_id, json_sha) = begin_and_complete(
        &mut connect,
        &host,
        &principals,
        "parties.json",
        "application/json",
        json_bytes.as_bytes(),
        REAL_CAPTURE_MS + 60_000,
    );
    let pinned_json_req = json!({
        "mapping": "erpnext.three.mapping",
        "mappingSha256": mapping_sha,
        "sha256": json_sha,
    })
    .to_string();
    let (status, json_res) = post(
        &mut connect,
        &host,
        &principals,
        &format!("/v1/uploads/{json_id}:ingest"),
        &pinned_json_req,
        REAL_CAPTURE_MS + 60_000,
        Some(json_bytes.as_bytes()),
    );
    assert_eq!(status, 200, "{json_res}");
    assert_eq!(json_res["landed"], 1, "{json_res}");
    assert_eq!(json_res["quarantined"], 0, "{json_res}");
    assert_eq!(json_res["capturedAt"], "2026-12-03T10:41:00Z");

    // 3. Uncompleted upload refuses fail-closed with 409 upload.not_completed.
    let begin_body = json!({
        "fileName": "uncompleted.csv",
        "contentType": "text/csv",
        "size": csv_bytes.len(),
    })
    .to_string();
    let (status, begun) = post(
        &mut connect,
        &host,
        &principals,
        "/v1/uploads:begin",
        &begin_body,
        REAL_CAPTURE_MS,
        None,
    );
    assert_eq!(status, 200);
    let uncompleted_id = begun["uploadId"].as_str().unwrap();
    let (status, uncompleted) = post(
        &mut connect,
        &host,
        &principals,
        &format!("/v1/uploads/{uncompleted_id}:ingest"),
        &json!({ "mapping": "erpnext.three.mapping", "dataset": "Party" }).to_string(),
        REAL_CAPTURE_MS,
        Some(csv_bytes),
    );
    assert_eq!(status, 409, "{uncompleted}");
    assert_eq!(uncompleted["code"], "upload.not_completed");
}
