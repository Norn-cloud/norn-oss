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

#[test]
fn a_read_during_a_load_answers_before_the_load_ends() {
    crate::storage::check_property(|| {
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
    });
}

#[test]
fn a_load_commits_nothing_while_a_read_is_pinned() {
    crate::storage::check_property(|| {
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
    });
}

#[test]
fn signed_worker_completion_and_batches_keep_row_lineage() {
    crate::storage::check_property(|| {
        use norn_api::uploads::{
            S3Config, Store, sha256_hex,
            worker::{self, Batch, Domain, Format, Receipt, Sealed},
        };
        use norn_cell::dataset_manifest::ManifestFile;
        let (host, principals) = host();
        let mut vars = upload_vars();
        vars["NORN_S3_UPLOAD_WORKER_URL"] = json!("https://worker.example/parse");
        let s3 = S3Config::from_vars(
            &serde_json::from_value(vars.clone()).unwrap(),
            Store::Uploads,
        )
        .unwrap();
        let config = vars.to_string();
        let mut connect = Connect::new(host.scope(), "[]", &config).unwrap();
        let post = |cell: &mut Connect, path: &str, body: &str| {
            post_admin(cell, &host, &principals, path, body, 1000, None)
        };
        let csv = "name,custom_norn_ref,label,role\nSOURCE-1,demo/party/worker-1,Owner,owner\nSOURCE-2,demo/party/worker-2,Other,custodian\n";
        let size = norn_api::uploads::MAX_OBJECT_BYTES.saturating_add(1);
        let begin = json!({"fileName":"rows","contentType":"TEXT/CSV","size":size}).to_string();
        let (status, begun) = post(&mut connect, "/v1/uploads:begin", &begin);
        assert_eq!(status, 200);
        connect = Connect::new(host.scope(), "[]", &config).unwrap();
        let id = begun["uploadId"].as_str().unwrap();
        let path = format!("/v1/uploads/{id}:complete");
        let (sha, lake_sha) = (sha256_hex(csv.as_bytes()), sha256_hex(b"parquet identity"));
        let expected = json!({"expectedSha256":sha}).to_string();
        let probe = http_request("POST", &path, SCOPE, ADMIN, 1, &expected);
        let (token, planned) = connect
            .route(Some(&host), &principals, &probe, 1000)
            .unwrap()
            .then
            .unwrap();
        assert_eq!(planned.url, "https://worker.example/parse");
        let handoff: Sealed = serde_json::from_str(&planned.body.unwrap()).unwrap();
        let job: worker::Job = worker::open(&s3, Domain::Job, &handoff).unwrap();
        assert_eq!((planned.method, job.format), ("POST", Some(Format::Csv)));
        let table = norn_api::uploads::parse_csv(csv).unwrap();
        let key = worker::lake_key(&job.scope, &sha, &lake_sha);
        let lake = ManifestFile::parquet(s3.uri(&key), lake_sha.clone(), 2, 1024);
        let receipt = Receipt {
            job,
            sha256: sha.clone(),
            size,
            columns: table.columns,
            lake: Some(lake),
        };
        let sign = |receipt: &Receipt| worker::seal(&s3, Domain::Receipt, receipt).unwrap();
        let refuse = |signed: &Sealed| {
            worker::verify_receipt(&s3, &receipt.job, signed)
                .unwrap_err()
                .code
        };
        let mut wrong = receipt.clone();
        wrong.sha256 = "0".repeat(64);
        assert_eq!(refuse(&sign(&wrong)), "upload.changed");
        wrong.sha256 = sha.clone();
        wrong.lake.as_mut().unwrap().uri =
            "s3://uploads-bucket/datasets/other/dev/swap.parquet".into();
        assert_eq!(refuse(&sign(&wrong)), "upload.worker_receipt");
        wrong.clone_from(&receipt);
        wrong.columns.first_mut().unwrap().nullable = true;
        assert_eq!(refuse(&sign(&wrong)), "upload.worker_receipt");
        let signed = sign(&receipt);
        let mut tampered = serde_json::to_value(&signed).unwrap();
        tampered["payload"] = json!("{}");
        let tampered: Sealed = serde_json::from_value(tampered).unwrap();
        assert_eq!(refuse(&tampered), "upload.worker_receipt");
        let encoded = serde_json::to_vec(&signed).unwrap();
        let response = connect.resume(Some(&host), &token, 200, &encoded, 1000);
        assert_eq!(response.status, 200, "{}", response.body);

        let mapping = "erpnext.three.mapping";
        let pin = host.installed_artifact(mapping).unwrap().unwrap();
        let digest = norn_ir::canonical::HashProfile::Norn1
            .hash_json(pin.to_string())
            .unwrap();
        let mut connect = Connect::new(host.scope(), "[]", &config).unwrap();
        let mapping = json!({"mapping":mapping,"mappingSha256":digest,"dataset":"Party"});
        for (offset, row) in table.rows.into_iter().enumerate() {
            let data = json!({"scope":host.scope().key(),"uploadId":id,"sha256":sha,"lakeSha256":lake_sha,"offset":offset,"rows":[row]});
            let batch: Batch = serde_json::from_value(data).unwrap();
            let signed = worker::seal(&s3, Domain::Batch, &batch).unwrap();
            let body = json!({"mapping":mapping,"batch":signed}).to_string();
            let path = format!("/v1/uploads/{id}:ingest-batch");
            let (status, outcome) = post(&mut connect, &path, &body);
            assert!(
                status == 200 && outcome["landed"] == 1 && outcome["sha256"] == sha,
                "{outcome}"
            );
        }
        let path = format!("/v1/uploads/{id}:ingest");
        let (status, replay) = post_admin(
            &mut self::connect(),
            &host,
            &principals,
            &path,
            &mapping.to_string(),
            1000,
            Some(csv.as_bytes()),
        );
        assert!(status == 200 && replay["alreadyLanded"] == 2, "{replay}");
    });
}

#[test]
fn verified_upload_ingests_json_and_csv_into_admitted_mapping_with_real_clock_and_quarantine() {
    crate::storage::check_property(|| {
        type UploadCall<'a> = dyn FnMut(&str, &str, u64, Option<&[u8]>) -> (u16, Value) + 'a;
        const REAL_MS: u64 = 1_796_294_400_000;
        let ((host, principals), mut connect) = (host(), connect());
        let mut call = |p: &str, b: &str, t: u64, f: Option<&[u8]>| {
            post_admin(&mut connect, &host, &principals, p, b, t, f)
        };
        let csv = b"name,custom_norn_ref,label,role\nUPLOAD-PARTY-1,demo/party/upload-1,Uploaded Owner,owner\nUPLOAD-PARTY-BAD,demo/party/upload-bad,,\n";
        let begin = |file_name, content_type, size| {
            json!({"fileName":file_name,"contentType":content_type,"size":size}).to_string()
        };
        let complete = |call: &mut UploadCall<'_>, body: &str, bytes: &[u8], at| {
            let (status, begun) = call("/v1/uploads:begin", body, at, None);
            assert_eq!(status, 200, "{begun}");
            let id = begun["uploadId"].as_str().unwrap();
            let (status, done) = call(&format!("/v1/uploads/{id}:complete"), "{}", at, Some(bytes));
            assert_eq!(status, 200, "{done}");
            (id.to_owned(), done)
        };
        let b = begin("p.csv", "text/csv", csv.len());
        let (csv_id, done) = complete(&mut call, &b, csv, REAL_MS);
        let defs_before = host.active_definitions_version().unwrap();
        let csv_sha = done["sha256"].as_str().unwrap().to_owned();
        let ip = format!("/v1/uploads/{csv_id}:ingest");
        let req =
            json!({"mapping": "erpnext.three.mapping", "dataset": "Party", "sha256": csv_sha})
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
        let b2 = begin("p.json", "application/json", jb.len());
        let (jid, jd) = complete(&mut call, &b2, jb.as_bytes(), REAL_MS + 60_000);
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
    });
}
