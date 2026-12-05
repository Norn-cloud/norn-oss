//! Recorded REST pulls, source syncs, CSV uploads, and dataset manifest laws.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::string_slice,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::unwrap_in_result,
    reason = "recorded REST scenarios"
)]
use super::rest::{self, SYSTEMS, admit_and_model, admitted_input, cell_scope, root, secrets};
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, NornDatasetLoad, Transport, UploadRecord, Uploads, current_manifest,
    dataset_mapping_pin, load_dataset,
};
use norn_api::authz::{AccessRequest, Authorizer, Operation, read_denied};
use norn_api::host::{DevHost, Ingested};
use norn_api::pull::{Limits, Pull, PullProfile, Watermark, observation};
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::sources::{
    ClaimError, HttpRequest, KeptUpload, RUN_LEASE_MS, RunSummary, Sources, Step, Trigger,
    UploadRun, ensure_upload_records, keep_upload, kept_upload, report_upload,
};
use norn_api::uploads::{
    ColumnChoice, ColumnKind, LoadRequest, Store, generate, install, load_rows, parse_csv,
    sha256_hex,
};
use norn_cell::analytics::{
    EngineCapabilities, LandRequest, LandResponse, LandedFile, LoadResponse, StoreRequest,
    dataset_cache_id,
};
use norn_cell::engine::NativeEngine;
use norn_cell::mapping_bundle::MappingInput;
use norn_cell::{CellStore, InstalledDefinitionInput, MappingOutcome, Model};
use norn_ir::provenance::UtcTimestamp;
use norn_ir::{ArtifactEnvelope, RuntimeObject, RuntimeValue};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const REC_AT: &str = "2026-11-12T12:00:00Z";
const T0: u64 = 1_794_484_800_000;
const HOSTS: &str = "erpnext.example,odoo.example";
const CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}},{"id":"odoo.rest","system":"odoo","label":"Odoo REST","connector":"odoo.rest.connector","mapping":"odoo.rest.mapping","instance":"sandbox","baseUrl":"http://odoo.example:8069","orgId":"org_demo","environmentId":"dev","secretRefs":["odoo_rest_api_key"]}]"#;
const MARK_ENT: &str = r#"{"irVersion":"0.1","artifactId":"upload.markings.entity","kind":"entity","namespace":"upload","name":"Markings","version":"0.1.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"high","category":"pii.contact","mask":{"kind":"redacted"}}]}}"#;
const LAW_ENT: &str = r#"{"artifactId":"upload.items.qty_nonnegative.law","kind":"law","dependencies":[{"artifactId":"upload.Items.entity","kind":"entity","required":true,"version":"0.1.0"}],"irVersion":"0.1","lifecycle":"active","name":"qty_nonnegative","namespace":"upload","provenance":{"source":"system"},"scope":{},"version":"0.1.0","payload":{"id":"qty_nonnegative","lawVersion":"0.1","modality":{"kind":"always"},"owner":"upload","provenance":{"source":"system"},"rationale":"qty_nonnegative","response":{"kind":"predicate","expression":"self.qty >= 0"},"scope":{"objectTypes":["upload.Items"],"root":{"kind":"entity","id":"upload.Items"}},"severity":"error","subject":"upload.Items"}}"#;

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn art(p: &str) -> ArtifactEnvelope {
    rest::artifact(p).unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn arts() -> Vec<ArtifactEnvelope> {
    rest::artifacts().unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn prof(s: &str) -> PullProfile {
    rest::profile(s).unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn rec(s: &str) -> rest::RecordedPages {
    rest::recorded(s).unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn empty(p: &PullProfile, ds: &str) -> Value {
    rest::empty_page(p, ds).unwrap()
}
fn sq() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}
fn srcs() -> Sources {
    srcs_in(&cell_scope(), CFG)
}
fn srcs_in(sc: &CellScope, cfg: &str) -> Sources {
    Sources::with_allowed_hosts(sc, cfg, &secrets(), HOSTS).unwrap_or_else(|e| panic!("{e}"))
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn host() -> DevHost<NativeEngine> {
    static CAT: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
    let (m, i) = CAT.get_or_init(|| admit_and_model(&arts()).unwrap());
    rest::installed_host(m.clone(), i.clone(), cell_scope()).unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn host_in(a: &[ArtifactEnvelope], sc: CellScope) -> DevHost<NativeEngine> {
    let (m, i) = admit_and_model(a).unwrap();
    rest::installed_host(m, i, sc).unwrap()
}
fn host_with(a: &[ArtifactEnvelope]) -> DevHost<NativeEngine> {
    host_in(a, cell_scope())
}
fn txt<'a>(o: &'a RuntimeObject, f: &str) -> Option<&'a str> {
    o.get(f).and_then(RuntimeValue::as_str)
}
fn cnt(xs: &[Ingested], w: &MappingOutcome) -> usize {
    xs.iter().filter(|o| &o.outcome == w).count()
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn pull(
    sys: &str,
    wm: BTreeMap<String, Watermark>,
) -> (
    Vec<(norn_kernel::Observed<RuntimeValue>, MappingInput)>,
    BTreeMap<String, Watermark>,
) {
    let pr = prof(sys);
    let mut pages = rec(sys);
    let mut p = Pull::new(pr.clone(), wm, Limits::default());
    let mut rows = Vec::new();
    while let Some(req) = p.next_request() {
        let (st, b) = pages
            .remove(&req.dataset)
            .unwrap_or_else(|| (200, empty(&pr, &req.dataset)));
        let pg = p.accept(st, b.to_string().as_bytes()).unwrap();
        for r in pg.rows {
            let inp = MappingInput {
                mapping: format!("{sys}.rest.mapping"),
                dataset: r.dataset.clone(),
                connector_instance: "sandbox".into(),
                partition: r.dataset.clone(),
                recorded_at: UtcTimestamp(REC_AT.into()),
            };
            rows.push((observation(&pr, &r, T0).unwrap(), inp));
        }
        p.confirm(&pg.advance);
    }
    (rows, p.watermarks().clone())
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn feed_for<'a>(profile: &'a PullProfile, request: &HttpRequest) -> &'a str {
    let feed = profile
        .feeds
        .iter()
        .find(|feed| request.url.contains(feed.request.path.as_str()));
    &feed.unwrap().dataset
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn sync<E: norn_cell::engine::SqlEngine>(
    host: &DevHost<E>,
    sources: &mut Sources,
    id: &str,
    replay: bool,
    now: u64,
) -> (RunSummary, Vec<HttpRequest>) {
    let system = id.split_once('.').unwrap().0;
    let profile = prof(system);
    let mut pages = if replay { rec(system) } else { BTreeMap::new() };
    let mut sent = Vec::new();
    let mut step = sources.step(host, id, None, now);
    loop {
        let reply = match step {
            Step::Done(summary) => return (summary, sent),
            Step::Continue => None,
            Step::Request(request) => {
                let dataset = feed_for(&profile, &request);
                let (status, page) = pages
                    .remove(dataset)
                    .unwrap_or_else(|| (200, empty(&profile, dataset)));
                sent.push(request);
                Some((status, page.to_string()))
            }
        };
        let reply = reply
            .as_ref()
            .map(|(status, body)| (*status, body.as_bytes()));
        step = sources.step(host, id, reply, now);
    }
}

fn done(step: Step) -> RunSummary {
    match step {
        Step::Done(summary) => summary,
        _ => panic!("expected completion"),
    }
}

fn request(step: Step) -> HttpRequest {
    match step {
        Step::Request(request) => request,
        _ => panic!("expected request"),
    }
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn record<E: norn_cell::engine::SqlEngine>(
    host: &DevHost<E>,
    kind: &str,
    id: &str,
) -> RuntimeObject {
    host.host_object(kind, id).unwrap().unwrap()
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn rest_pull_quarantine_pins_and_scans_extractor_laws() {
    let h = host();
    for sys in SYSTEMS {
        let (rows, wm) = pull(sys, BTreeMap::new());
        let out = h.ingest(&rows).unwrap();
        assert!(
            !rows.is_empty()
                && out
                    .iter()
                    .all(|o| !matches!(o.outcome, MappingOutcome::Quarantined(_)))
        );
        assert_eq!(cnt(&out, &MappingOutcome::Landed), rows.len());
        assert_eq!(
            cnt(&h.ingest(&rows).unwrap(), &MappingOutcome::AlreadyLanded),
            rows.len()
        );
        let ds: BTreeSet<_> = prof(sys).feeds.iter().map(|f| f.dataset.clone()).collect();
        assert_eq!(wm.keys().cloned().collect::<BTreeSet<_>>(), ds);
    }

    let (mut rows, _) = pull("odoo", BTreeMap::new());
    let (raw, inp) = rows
        .iter_mut()
        .find(|(_, i)| i.dataset == "product.product")
        .unwrap();
    let RuntimeValue::Object(obj) = &mut raw.input else {
        panic!("obj")
    };
    let mut pl = obj["payload"].clone();
    let RuntimeValue::Object(fs) = &mut pl else {
        panic!("pl")
    };
    fs.insert("x_norn_ref".into(), RuntimeValue::Null);
    let dig = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&pl).unwrap())
        .unwrap();
    obj.insert("payload".into(), pl);
    obj.insert("payload_digest".into(), RuntimeValue::String(dig));
    obj.insert("event_id".into(), RuntimeValue::String("edited".into()));
    let q = h.ingest(&[(raw.clone(), inp.clone())]).unwrap();
    assert!(matches!(&q[0].outcome, MappingOutcome::Quarantined(c) if !c.is_empty()));

    for (pk, st) in [
        ("fixtures/packs/erpnext-rest", "erpnext.rest"),
        ("fixtures/packs/odoo-rest", "odoo.rest"),
        ("registry/packs/sources", "norn.connect"),
    ] {
        let pin = norn_checker::ArtifactRef::of(&art(&format!("{pk}/artifacts/{st}.source.json")))
            .unwrap()
            .sha256;
        let mp = serde_json::to_value(
            art(&format!("{pk}/artifacts/{st}.mapping.json"))
                .payload
                .to_json_value(),
        )
        .unwrap();
        assert_eq!(mp["source"]["sha256"].as_str(), Some(pin.as_str()));
    }

    let cp = serde_json::to_value(
        art("fixtures/packs/scans-pull/artifacts/docs.scans.connector.json")
            .payload
            .to_json_value(),
    )
    .unwrap();
    let pr = PullProfile::from_connector(&cp).unwrap().unwrap();
    let sc = serde_json::to_value(
        art("fixtures/packs/scans/artifacts/docs.scans.source.json")
            .payload
            .to_json_value(),
    )
    .unwrap();
    assert!(pr.source == "synthetic-scans" && sc["source"]["system"] == "synthetic-scans");
    let decl: BTreeSet<&str> = sc["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["dataset"] == "Scanned Document")
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        pr.feeds[0]
            .fields
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        decl
    );
    let page =
        std::fs::read(root().join("fixtures/connectors/scans/extractions.page.json")).unwrap();
    let mut p = Pull::new(pr.clone(), BTreeMap::new(), Limits::default());
    let first = p.next_request().unwrap();
    assert!(first.method == "POST" && first.path == "/extractions");
    assert_eq!(
        serde_json::from_str::<Value>(first.body.as_deref().unwrap()).unwrap(),
        json!({"after": ["", ""], "limit": 100})
    );
    let acc = p.accept(200, &page).unwrap();
    let nest = |r: &norn_api::pull::Row, f: &str| {
        r.payload
            .get(f)
            .and_then(RuntimeValue::as_array)
            .unwrap()
            .len()
    };
    assert!(
        acc.rows.len() == 10
            && acc.rows.iter().all(|r| r.dataset == "Scanned Document"
                && r.source_id.starts_with("SCAN-")
                && nest(r, "evidence") > 0)
    );
    assert!(
        acc.rows.iter().map(|r| nest(r, "lines")).sum::<usize>() > 0 && p.next_request().is_none()
    );
    p.confirm(&acc.advance);
    let mut res = Pull::new(pr, p.watermarks().clone(), Limits::default());
    let next = res.next_request().unwrap();
    let last = acc.rows.last().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(next.body.as_deref().unwrap()).unwrap(),
        json!({"after": [last.version, last.source_id], "limit": 100})
    );
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn sync_records_manual_and_scheduled_principals_with_resume_and_failure() {
    const ERP: &str = "erpnext.rest";
    const ODOO: &str = "odoo.rest";
    const OWNER: &str = "user:owner@demo";
    let host = host();
    let mut manual = srcs();
    let claim = |sources: &mut Sources, connection, now| {
        sources.claim(connection, Trigger::Manual, OWNER, now)
    };
    claim(&mut manual, ERP, T0).unwrap();
    assert_eq!(claim(&mut manual, ERP, T0 + 1), Err(ClaimError::Running));
    let (summary, requests) = sync(&host, &mut manual, ERP, true, T0);
    assert_eq!(summary.outcome, "ok");
    assert!(summary.rows_read > 0 && summary.rows_landed == summary.rows_read);
    for req in requests {
        assert!(
            req.url
                .starts_with("http://erpnext.example:8000/api/resource/")
        );
        for (key, value) in [
            ("Authorization", "token key:secret"),
            ("X-Frappe-Site-Name", "frontend"),
        ] {
            assert!(req.headers.contains(&(key.into(), value.into())));
        }
    }
    let connection = record(&host, "source.Connection", ERP);
    let watermarks: BTreeMap<String, Value> =
        serde_json::from_str(txt(&connection, "watermark").unwrap()).unwrap();
    assert_eq!(txt(&connection, "status"), Some("ok"));
    assert_eq!(watermarks.len(), 4);
    let run = record(&host, "source.SyncRun", &summary.run);
    assert_eq!(
        (txt(&run, "run_by"), txt(&run, "trigger")),
        (Some(OWNER), Some("manual"))
    );
    let later = T0 + 100_000;
    claim(&mut manual, ERP, later).unwrap();
    let (replay, requests) = sync(&host, &mut manual, ERP, false, later);
    let version = watermarks["Party"]["version"].as_str().unwrap();
    let encoded = version.replace(' ', "%20").replace(':', "%3A");
    assert_eq!(replay.outcome, "ok");
    assert!(requests[0].url.contains(&encoded));

    let host = self::host();
    let mut schedule = srcs();
    let mut ran = BTreeSet::new();
    while let Some(id) = schedule.due(T0) {
        assert!(schedule.due(T0).is_none());
        let (summary, _) = sync(&host, &mut schedule, &id, true, T0);
        let run = record(&host, "source.SyncRun", &summary.run);
        assert!(ran.insert(id.clone()));
        assert_eq!(summary.outcome, "ok");
        assert_eq!(
            txt(&run, "run_by"),
            Some(format!("connection:{id}").as_str())
        );
        assert_eq!(txt(&run, "trigger"), Some("schedule"));
    }
    assert_eq!(ran, BTreeSet::from([ERP.into(), ODOO.into()]));
    assert!(schedule.due(T0 + 60_000).is_none());
    assert!(schedule.due(T0 + 15 * 60_000).is_some());

    let host = self::host();
    let mut failing = srcs();
    claim(&mut failing, ODOO, T0).unwrap();
    request(failing.step(&host, ODOO, None, T0));
    let failure = done(failing.step(&host, ODOO, Some((401, b"{}")), T0));
    assert_eq!(failure.outcome, "failed");
    assert_eq!(failure.error.unwrap().0, "source.http_status");
    assert!(!failing.running(ODOO));
    let connection = record(&host, "source.Connection", ODOO);
    assert_eq!(txt(&connection, "status"), Some("failed"));
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn sync_pacing_and_claims_fence_live_leases() {
    const ODOO: &str = "odoo.rest";
    const ERP: &str = "erpnext.rest";
    let host = host();
    let mut paced = srcs();
    let claim =
        |source: &mut Sources, id, actor, time| source.claim(id, Trigger::Manual, actor, time);
    claim(&mut paced, ODOO, "user:a", T0).unwrap();
    paced.pace(ODOO, 3);
    let req = request(paced.step(&host, ODOO, None, T0));
    let (status, page) = rec("odoo").remove(feed_for(&prof("odoo"), &req)).unwrap();
    assert!(page["records"].as_array().unwrap().len() > 3);
    assert_eq!(paced.mapped(ODOO), 0);
    let body = page.to_string();
    for reply in [Some((status, body.as_bytes())), None] {
        assert!(matches!(paced.step(&host, ODOO, reply, T0), Step::Continue));
        assert_eq!(paced.mapped(ODOO), 3);
    }

    for completed in [false, true] {
        let host = self::host();
        let mut sources = srcs();
        let lease = claim(&mut sources, ODOO, "user:a", T0).unwrap();
        let expired = T0 + RUN_LEASE_MS;
        let running = claim(&mut sources, ODOO, "user:b", expired - 1);
        assert_eq!(running, Err(ClaimError::Running));
        assert_eq!(
            claim(&mut sources, ERP, "user:b", T0),
            Err(ClaimError::Busy(ODOO.into()))
        );
        assert_eq!(sources.due(T0), None);
        if completed {
            let (summary, _) = sync(&host, &mut sources, ODOO, true, T0);
            assert_eq!(summary.outcome, "ok");
            assert!(!sources.running(ODOO));
            claim(&mut sources, ERP, "user:a", T0 + 1).unwrap();
        } else {
            assert_ne!(lease, claim(&mut sources, ODOO, "user:b", expired).unwrap());
            assert!(sources.running(ODOO));
        }
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn scope_isolation_config_validation_page_size_and_restored_schedule_laws() {
    let theirs = |o: &CellScope, refs: &[&str]| -> String {
        let mut c: Vec<Value> = serde_json::from_str(CFG).unwrap();
        let entry = format!(
            r#"{{"id":"erpnext.other","system":"erpnext","label":"Theirs","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"{}","environmentId":"{}","secretRefs":{}}}"#,
            o.org_id,
            o.environment_id,
            serde_json::to_string(refs).unwrap()
        );
        c.push(serde_json::from_str(&entry).unwrap());
        Value::Array(c).to_string()
    };
    for other in [
        CellScope {
            org_id: "org_other".into(),
            environment_id: "dev".into(),
        },
        CellScope {
            org_id: "org_demo".into(),
            environment_id: "prod".into(),
        },
    ] {
        let (cfg, h) = (theirs(&other, &[]), host_in(&arts(), other.clone()));
        let mut prev = None;
        for (man, tr, act) in [
            (true, "manual", "user:admin@other"),
            (false, "schedule", "connection:erpnext.other"),
        ] {
            let mut sel = srcs_in(&other, &cfg);
            assert_eq!(
                sel.connections()
                    .iter()
                    .map(|c| c.id.as_str())
                    .collect::<Vec<_>>(),
                ["erpnext.other"]
            );
            if man {
                assert_eq!(
                    sel.claim("erpnext.rest", Trigger::Manual, act, T0),
                    Err(ClaimError::Unknown)
                );
                sel.claim("erpnext.other", Trigger::Manual, act, T0)
                    .unwrap();
            } else {
                assert_eq!(sel.due(T0).as_deref(), Some("erpnext.other"));
            }
            let Step::Done(s) = sel.step(&h, "erpnext.other", None, T0) else {
                panic!("fail")
            };
            assert!(
                s.outcome == "failed"
                    && s.error.as_ref().map(|e| e.0.as_str()) == Some("source.secret_unbound")
                    && sel.due(T0).is_none()
            );
            assert!(prev.as_ref().is_none_or(|p| p != &s.run));
            prev = Some(s.run.clone());
            let run = h.host_object("source.SyncRun", &s.run).unwrap().unwrap();
            assert!(txt(&run, "trigger") == Some(tr) && txt(&run, "run_by") == Some(act));

            let mut fgn = srcs_in(&cell_scope(), &cfg);
            let fid = if man {
                fgn.claim("erpnext.rest", Trigger::Manual, "user:owner@demo", T0)
                    .unwrap();
                "erpnext.rest".into()
            } else {
                fgn.due(T0).unwrap()
            };
            let Step::Done(fs) = fgn.step(&h, &fid, None, T0) else {
                panic!("fail")
            };
            assert!(
                fs.outcome == "failed"
                    && fs.error.as_ref().map(|e| e.0.as_str()) == Some("source.scope_mismatch")
            );
        }
        let shared = theirs(&other, &["erpnext-rest-token"]);
        assert!(
            Sources::with_allowed_hosts(&other, &shared, &secrets(), HOSTS)
                .unwrap_err()
                .contains("NORN_SECRET_ERPNEXT_REST_TOKEN")
        );
    }

    for (inst, base, allow, err) in [
        (
            "cell",
            "https://erp.example.test",
            None,
            Some("the cell's own"),
        ),
        ("sandbox", "http://erp.example.test", None, Some("base URL")),
        ("sandbox", "https://erp.example.test", None, None),
        (
            "sandbox",
            "http://erpnext.example:8000",
            None,
            Some("base URL"),
        ),
        ("sandbox", "https://169.254.169.254", None, Some("base URL")),
        ("sandbox", "http://erpnext.example:8000", Some(HOSTS), None),
    ] {
        let cfg = format!(
            r#"[{{"id":"x","system":"erpnext","label":"X","connector":"c","mapping":"m","instance":"{inst}","baseUrl":"{base}","orgId":"org_demo","environmentId":"dev","secretRefs":[]}}]"#
        );
        let r = match allow {
            Some(h) => Sources::with_allowed_hosts(&cell_scope(), &cfg, &BTreeMap::new(), h),
            None => Sources::new(&cell_scope(), &cfg, &BTreeMap::new()),
        };
        if let Some(sub) = err {
            assert!(r.unwrap_err().contains(sub));
        } else {
            assert!(r.is_ok());
        }
    }

    let pcfg = |sz: u32| {
        CFG.replace(
            r#""headers":{"X-Frappe-Site-Name":"frontend"}}"#,
            &format!(r#""headers":{{"X-Frappe-Site-Name":"frontend"}},"pageSize":{sz}}}"#),
        )
    };
    for bad in [0, 1001] {
        assert!(
            Sources::with_allowed_hosts(&cell_scope(), &pcfg(bad), &BTreeMap::new(), HOSTS)
                .is_err()
        );
    }
    let mut ps = Sources::with_allowed_hosts(
        &cell_scope(),
        &pcfg(250),
        &BTreeMap::from([("NORN_SECRET_ERPNEXT_REST_TOKEN".into(), "key:secret".into())]),
        HOSTS,
    )
    .unwrap();
    ps.claim("erpnext.rest", Trigger::Manual, "user:a", T0)
        .unwrap();
    let Step::Request(req) = ps.step(&host(), "erpnext.rest", None, T0) else {
        panic!("req")
    };
    assert!(req.url.contains("limit_page_length=250"));

    let legacy: Vec<ArtifactEnvelope> = serde_json::from_str(
        &std::fs::read_to_string(
            root().join("fixtures/demo/explorer/three-systems.definitions.json"),
        )
        .unwrap(),
    )
    .unwrap();
    for (h, has_c, rec_run, id) in [
        (host_with(&legacy), false, false, "erpnext.rest"),
        (host(), true, false, "erpnext.rest"),
        (host(), true, true, "upload.items"),
    ] {
        assert_eq!(
            h.object_type_names()
                .unwrap()
                .iter()
                .any(|n| n == "source.Connection"),
            has_c
        );
        if rec_run {
            report_upload(
                &h,
                &UploadRun {
                    id,
                    label: "items.csv",
                    uri: "s3://uploads/demo/items.csv",
                    sha256: &"ab".repeat(32),
                    mapping: "",
                    actor: "viewer@demo",
                    started_ms: T0,
                    ended_ms: T0 + 5,
                    counts: (1, 1, 0),
                    reasons: BTreeMap::new(),
                },
            );
            assert!(h.host_object("source.Connection", id).unwrap().is_some());
        }
        let cfg = format!(
            r#"[{{"id":"{id}","system":"erpnext","label":"items","connector":"c","mapping":"m","instance":"i","baseUrl":"https://erp.example.test","everyMinutes":15,"orgId":"org_demo","environmentId":"dev","secretRefs":[]}}]"#
        );
        let mut s = Sources::new(&cell_scope(), &cfg, &BTreeMap::new()).unwrap();
        let (now, exp) = if rec_run {
            (T0 + 60_000, T0 + 5 + 15 * 60_000)
        } else {
            (T0, T0)
        };
        s.restore_schedule(&h).unwrap();
        assert!(
            s.next_due(now) == Some(exp)
                && (!rec_run || s.due(now).is_none())
                && s.due(exp).as_deref() == Some(id)
        );
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn csv_upload_and_kept_upload_record_laws() {
    let m = |id: &str, kind| ColumnChoice {
        id: id.into(),
        kind,
        include: true,
        measure: true,
    };
    let cases = [
        (
            "Stock",
            "SKU,Units,Price\nA-1,3,1.50\nA-2,4,2.25\n",
            vec![
                m("units", ColumnKind::Integer),
                m("price", ColumnKind::Decimal),
            ],
            vec!["sku".into()],
        ),
        (
            "Sales",
            "Region,Units,Price,Shipped at\nnorth,3,1.50,2026-01-01T00:00:00Z\nsouth,,2,\n",
            vec![],
            vec![],
        ),
    ];
    for (name, csv, columns, key) in cases {
        let (h, uri, tbl, sha) = (
            host(),
            format!("s3://uploads/demo/{}.csv", name.to_ascii_lowercase()),
            parse_csv(csv).unwrap(),
            sha256_hex(csv.as_bytes()),
        );
        let req = LoadRequest {
            type_name: name.into(),
            columns,
            key,
            sha256: None,
        };
        let built = generate(&tbl, &req, &uri, &sha, "2026-11-12T12:00:00.000Z").unwrap();
        assert!(install(&h, &built, 2).unwrap() > 1);
        let ld = || load_rows(&h, &built, &tbl, &uri, &sha, T0).unwrap();
        let l = ld();
        assert_eq!((l.rows_read, l.rows_landed, l.rows_quarantined), (2, 2, 0));
        if name == "Sales" {
            let r2 = h
                .host_object("upload.Sales", &format!("{uri}#row=2"))
                .unwrap()
                .unwrap();
            assert!(
                r2.get("units") == Some(&RuntimeValue::Null)
                    && r2.get("shipped_at") == Some(&RuntimeValue::Null)
                    && txt(&r2, "region") == Some("south")
            );
            assert_eq!(ld().rows_landed, 2);
            let (rows, _) = pull("odoo", BTreeMap::new());
            assert!(
                h.ingest(&rows)
                    .unwrap()
                    .iter()
                    .all(|o| !matches!(o.outcome, MappingOutcome::Quarantined(_)))
            );
        }
    }

    let (h, csv) = (host(), "Region,Units\nnorth,3\n");
    let mut kept = KeptUpload {
        upload_id: "u7570.0123456789abcdef0123456789abcdef".into(),
        store: Store::Uploads,
        uri: "s3://uploads/uploads/org/dev/sales.csv".into(),
        sha256: sha256_hex(csv.as_bytes()),
        size: 21,
        content_type: "text/csv".into(),
        file_name: "sales.csv".into(),
        csv: true,
        columns: parse_csv(csv).unwrap().columns,
        owner: "user:owner".into(),
        completed_at: "2026-11-12T12:00:05Z".into(),
    };
    assert_eq!(kept_upload(&h, &kept.upload_id).unwrap(), None);
    keep_upload(&h, &kept, T0).unwrap();
    let mut rd = kept_upload(&h, &kept.upload_id).unwrap().unwrap();
    for c in rd.columns.iter_mut().chain(&mut kept.columns) {
        c.scale = 0;
    }
    assert_eq!(rd, kept);
    keep_upload(&h, &kept, T0).unwrap();
    let rep = KeptUpload {
        sha256: sha256_hex(b"other bytes"),
        size: 11,
        ..kept.clone()
    };
    keep_upload(&h, &rep, T0 + 1).unwrap();
    assert!(
        kept_upload(&h, &kept.upload_id).unwrap().unwrap().sha256 == rep.sha256
            && kept_upload(&h, "u00.ffff").unwrap().is_none()
    );
    let older = host_with(
        &arts()
            .into_iter()
            .filter(|a| {
                !matches!(
                    a.artifact_id.as_str(),
                    "source.Upload.entity" | "norn.connect.source" | "norn.connect.mapping"
                )
            })
            .collect::<Vec<_>>(),
    );
    let v0 = older.active_definitions().unwrap().unwrap().version;
    assert_eq!(kept_upload(&older, &kept.upload_id).unwrap(), None);
    keep_upload(&older, &kept, T0).unwrap();
    assert!(
        older.active_definitions().unwrap().unwrap().version > v0
            && kept_upload(&older, &kept.upload_id)
                .unwrap()
                .unwrap()
                .sha256
                == kept.sha256
    );
}

struct UploadsOnly;
impl Authorizer for UploadsOnly {
    fn authorize(&self, r: &AccessRequest<'_>) -> Result<(), Refusal> {
        match (&r.operation, r.actor) {
            (Operation::SyncSource(_), Some("loader")) => Ok(()),
            (Operation::SyncSource(t), Some("uploader")) if t == "upload" => Ok(()),
            _ => Err(read_denied()),
        }
    }
}

struct MockUploads {
    issued: bool,
    signed: Mutex<usize>,
}
impl MockUploads {
    fn one() -> Self {
        Self {
            issued: true,
            signed: Mutex::new(0),
        }
    }
    fn none() -> Self {
        Self {
            issued: false,
            signed: Mutex::new(0),
        }
    }
}
impl Uploads for MockUploads {
    fn record(&self, id: &str) -> Option<UploadRecord> {
        (self.issued && matches!(id, "u1" | "u2")).then(|| UploadRecord {
            uri: format!("s3://uploads/demo/{id}.csv"),
            sha256: if id == "u1" { "ab" } else { "ba" }.repeat(32),
            content_type: "text/csv".into(),
            file_name: "items.csv".into(),
        })
    }
    fn issued(&self, id: &str, _: &str, uri: &str) -> bool {
        self.record(id).is_some_and(|r| r.uri == uri)
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn presigned_get(&self, u: &str, _: u64, _: u64) -> Option<String> {
        *self.signed.lock().unwrap() += 1;
        Some(format!("https://objects.example/{}", &u["s3://".len()..]))
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn presigned_put(&self, k: &str, _: u64, _: u64) -> Option<(String, String)> {
        *self.signed.lock().unwrap() += 1;
        Some((
            format!("https://objects.example/put/{k}"),
            format!("s3://uploads/{k}"),
        ))
    }
}

#[derive(Default)]
struct ThreeAndOne {
    landed: Mutex<Vec<LandRequest>>,
    stored: Mutex<Vec<StoreRequest>>,
    between: Option<Box<dyn Fn() + Send + Sync>>,
    resumed: Mutex<Option<EngineAnswer>>,
}
impl Transport for ThreeAndOne {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::DUCKDB
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn resumed(&self) -> Option<EngineAnswer> {
        self.resumed.lock().unwrap().take()
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        let ans = match call.op.as_str() {
            "land" => {
                let req: LandRequest = serde_json::from_str(&call.body).unwrap();
                let lf = |rows, b: &str| LandedFile {
                    sha256: b.repeat(32),
                    rows,
                    bytes: 128,
                };
                let a = LandResponse {
                    landing: req.landing.clone(),
                    attempt: "aMinted".into(),
                    load: LoadResponse {
                        load: req.load.load.clone(),
                        rows: 3,
                        rejected: 1,
                        reasons: BTreeMap::from([("bulk.type".into(), 1)]),
                        bytes: 64,
                        millis: 5,
                    },
                    data: Some(lf(3, "cd")),
                    held: Some(lf(1, "ef")),
                    valid_time: vec![],
                    findings: BTreeMap::new(),
                    held_by_rules: 0,
                    residue_total: 0,
                    residue: vec![],
                    stored: None,
                };
                self.landed.lock().unwrap().push(req);
                if let Some(f) = &self.between {
                    f();
                }
                a
            }
            "store" => {
                let req: StoreRequest = serde_json::from_str(&call.body).unwrap();
                let (d, hl) = (
                    req.landed.data.as_ref().unwrap(),
                    req.landed.held.as_ref().unwrap(),
                );
                assert!(
                    req.data.uri.ends_with(&format!("/{}.parquet", d.sha256))
                        && req.held.uri.ends_with(&format!("/{}.parquet", hl.sha256))
                );
                let cache = dataset_cache_id(&req.land.load.table, &d.sha256, &hl.sha256);
                let a = LandResponse {
                    stored: Some(cache),
                    ..req.landed.clone()
                };
                self.stored.lock().unwrap().push(req);
                a
            }
            o => panic!("unexpected op {o}"),
        };
        Some(EngineAnswer {
            op: call.op.clone(),
            digest: call.digest.clone(),
            status: 200,
            body: serde_json::to_string(&ans).unwrap(),
        })
    }
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn install_items(h: DevHost<NativeEngine>, marked: bool) -> DevHost<NativeEngine> {
    let h = h.with_authorizer(UploadsOnly);
    let tbl = parse_csv("sku,qty\nA,1\nB,2\n").unwrap();
    let req: LoadRequest = serde_json::from_str(r#"{"typeName":"Items"}"#).unwrap();
    let mut built = generate(
        &tbl,
        &req,
        "s3://uploads/demo/u1.csv",
        &"ab".repeat(32),
        REC_AT,
    )
    .unwrap();
    if marked {
        let (mut sh, mut sc) = (None, Value::Null);
        for a in &mut built.artifacts {
            if a.artifact_id == built.source_schema {
                let mut v = serde_json::to_value(&*a).unwrap();
                for f in v["payload"]["fields"].as_array_mut().unwrap() {
                    if f["name"] == "sku" {
                        f["markings"] = json!(["pii.contact"]);
                    }
                }
                sc = v["scope"].clone();
                *a = serde_json::from_value(v).unwrap();
                sh = Some(norn_checker::ArtifactRef::of(a).unwrap().sha256);
            }
        }
        let hsh = sh.unwrap();
        for a in &mut built.artifacts {
            let mut v = serde_json::to_value(&*a).unwrap();
            if v["kind"] == "mapping" {
                v["payload"]["source"]["sha256"] = json!(hsh);
                *a = serde_json::from_value(v).unwrap();
            }
        }
        let mut mv: Value = serde_json::from_str(MARK_ENT).unwrap();
        mv["scope"] = sc;
        built.artifacts.push(serde_json::from_value(mv).unwrap());
    }
    install(&h, &built, T0).unwrap();
    h
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn items_rev_host() -> DevHost<NativeEngine> {
    let h = host_with(&[]);
    ensure_upload_records(&h, T0).unwrap();
    install_items(h, false)
}
fn load_items(
    h: &DevHost<NativeEngine>,
    e: &dyn Transport,
    up: &str,
    key: Option<&str>,
) -> Result<NornDatasetLoad, Refusal> {
    let b = match key {
        Some(k) => {
            format!(r#"{{"uploadId":"{up}","objectType":"upload.Items","requestKey":"{k}"}}"#)
        }
        None => format!(r#"{{"uploadId":"{up}","objectType":"upload.Items"}}"#),
    };
    load_dataset(h, &sq(), Some("loader"), &b, &MockUploads::one(), e, T0)
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn rename_map(h: &DevHost<NativeEngine>, rev: u64) -> ArtifactEnvelope {
    let set: Vec<Value> =
        serde_json::from_str(&h.active_definitions().unwrap().unwrap().canonical_set).unwrap();
    let mut m = set
        .into_iter()
        .find(|a| a["artifactId"] == "upload.items.mapping")
        .unwrap();
    m["name"] = json!(format!("Items rows, revision {rev}"));
    serde_json::from_value(m).unwrap()
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn map_pin(h: &DevHost<NativeEngine>) -> (u64, String) {
    let a = h.active_definitions().unwrap().unwrap();
    let set: Vec<Value> = serde_json::from_str(&a.canonical_set).unwrap();
    let m = set
        .iter()
        .find(|x| x["artifactId"] == "upload.items.mapping")
        .unwrap();
    (
        a.version,
        dataset_mapping_pin("upload.items.mapping", m).unwrap(),
    )
}

#[derive(Clone, Copy, Debug)]
enum LoadStep {
    Load(&'static str, Option<&'static str>),
    Edit,
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn assert_load_seq(steps: &[LoadStep]) {
    let (h, eng) = (items_rev_host(), ThreeAndOne::default());
    let (mut bound, mut commits, mut prev_seq) = (BTreeMap::new(), 0usize, 0u64);
    for (rev, step) in (1u64..).zip(steps) {
        let LoadStep::Load(up, key) = *step else {
            let v0 = map_pin(&h).0;
            h.install_artifacts(&[rename_map(&h, rev)], T0 + rev)
                .unwrap();
            assert!(map_pin(&h).0 > v0);
            continue;
        };
        let out = load_items(&h, &eng, up, key);
        match key.and_then(|k| bound.get(k)) {
            Some((orig, first)) if up == *orig => {
                let r = out.unwrap();
                assert_eq!((r.manifest, r.receipt, r.commit_seq), *first);
            }
            Some(_) => {
                let e = out.unwrap_err();
                assert!(e.status == 409 && e.code == "dataset.request_conflict");
            }
            None => {
                let l = out.unwrap();
                let cur = current_manifest(&h, "upload.Items").unwrap().unwrap();
                assert!(
                    l.commit_seq > prev_seq
                        && cur.commit_seq == l.commit_seq
                        && cur.hash == l.manifest
                );
                prev_seq = l.commit_seq;
                commits += 1;
                if let Some(k) = key {
                    bound.insert(k, (up, (l.manifest, l.receipt, l.commit_seq)));
                }
            }
        }
        assert_eq!(eng.landed.lock().unwrap().len(), commits);
    }
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn dataset_manifest_pin_race_forged_and_authz_laws() {
    let (dataset_host, eng) = (install_items(host(), false), ThreeAndOne::default());
    let ld = load_items(&dataset_host, &eng, "u1", None).unwrap();
    let m = current_manifest(&dataset_host, "upload.Items")
        .unwrap()
        .unwrap();
    assert!(
        m.hash == ld.manifest
            && m.commit_seq == ld.commit_seq
            && m.manifest.data.rows == 3
            && m.manifest.held.rows == 1
    );
    assert_eq!(
        m.manifest.data.uri,
        format!(
            "s3://uploads/datasets/{}/upload.Items/{}.parquet",
            dataset_host.scope().key(),
            "cd".repeat(32)
        )
    );
    assert_eq!(
        m.manifest.load,
        dataset_cache_id(&m.manifest.table, &"cd".repeat(32), &"ef".repeat(32))
    );
    let (landed, stored) = (eng.landed.lock().unwrap(), eng.stored.lock().unwrap());
    assert!(
        landed.len() == 1
            && stored.len() == 1
            && m.manifest.pins == landed[0].pins
            && landed[0].attempt.is_empty()
            && stored[0].land.attempt == "aMinted"
    );

    let rh = Arc::new(install_items(host(), false));
    let inst = Arc::clone(&rh);
    let leng = ThreeAndOne {
        between: Some(Box::new(move || {
            inst.install_artifacts(&[serde_json::from_str(LAW_ENT).unwrap()], T0 + 1)
                .unwrap();
        })),
        ..ThreeAndOne::default()
    };
    let e = load_items(&rh, &leng, "u1", None).unwrap_err();
    assert!(
        e.status == 409
            && e.code == "dataset.stale_pins"
            && leng.landed.lock().unwrap()[0].checks.is_empty()
            && current_manifest(&rh, "upload.Items").unwrap().is_none()
    );

    let pin =
        |s: &str| dataset_mapping_pin("m", &serde_json::from_str::<Value>(s).unwrap()).unwrap();
    let p1 = pin(
        r#"{"artifactId":"m","payload":{"source":{"schemaId":"s","table":"t"},"fields":[{"name":"a","to":"x"}]},"version":"1.0.0"}"#,
    );
    assert_eq!(
        p1,
        pin(
            r#"{"version":"1.0.0","payload":{"fields":[{"to":"x","name":"a"}],"source":{"table":"t","schemaId":"s"}},"artifactId":"m"}"#
        )
    );
    assert_eq!(p1, format!("m@{}", sha256_hex(br#"{"artifactId":"m","payload":{"fields":[{"name":"a","to":"x"}],"source":{"schemaId":"s","table":"t"}},"version":"1.0.0"}"#)));
    assert_ne!(
        p1,
        pin(
            r#"{"artifactId":"m","payload":{"source":{"schemaId":"s","table":"u"},"fields":[{"name":"a","to":"x"}]},"version":"1.0.0"}"#
        )
    );

    let rev_h = Arc::new(items_rev_host());
    let stable = ThreeAndOne::default();
    for rev in 0..=12u64 {
        let exp = map_pin(&rev_h);
        let acc = load_items(&rev_h, &stable, "u1", None).unwrap();
        let cur = current_manifest(&rev_h, "upload.Items").unwrap().unwrap();
        assert!(
            cur.hash == acc.manifest
                && (
                    cur.manifest.pins.definitions_version,
                    cur.manifest.pins.mapping
                ) == exp
        );
        if rev == 12 {
            break;
        }
        let ed = Arc::clone(&rev_h);
        let editing = ThreeAndOne {
            between: Some(Box::new(move || {
                ed.install_artifacts(&[rename_map(&ed, rev + 1)], T0 + rev + 1)
                    .unwrap();
            })),
            ..ThreeAndOne::default()
        };
        let e = load_items(&rev_h, &editing, "u2", None).unwrap_err();
        assert!(e.status == 409 && e.code == "dataset.stale_pins");
    }

    let fr = LandResponse {
        landing: "other".into(),
        attempt: "a0".into(),
        load: LoadResponse {
            load: "l-other".into(),
            rows: 99,
            rejected: 0,
            reasons: BTreeMap::new(),
            bytes: 1,
            millis: 1,
        },
        data: Some(LandedFile {
            sha256: "00".repeat(32),
            rows: 99,
            bytes: 1,
        }),
        held: Some(LandedFile {
            sha256: "11".repeat(32),
            rows: 0,
            bytes: 1,
        }),
        valid_time: vec![],
        findings: BTreeMap::new(),
        held_by_rules: 0,
        residue_total: 0,
        residue: vec![],
        stored: Some("l-other".into()),
    };
    let feng = ThreeAndOne {
        resumed: Mutex::new(Some(EngineAnswer {
            op: "store".into(),
            digest: "other".into(),
            status: 200,
            body: serde_json::to_string(&fr).unwrap(),
        })),
        ..ThreeAndOne::default()
    };
    let resumed_load = load_items(&install_items(host(), false), &feng, "u1", None).unwrap();
    assert!(
        resumed_load.rows == 3
            && resumed_load.data.sha256 == "cd".repeat(32)
            && feng.landed.lock().unwrap().len() == 1
    );

    let (ah, ae) = (install_items(host(), false), ThreeAndOne::default());
    let up = MockUploads::one();
    for actor in [None, Some("viewer"), Some("uploader")] {
        assert_eq!(
            load_dataset(
                &ah,
                &sq(),
                actor,
                r#"{"uploadId":"u1","objectType":"upload.Items"}"#,
                &up,
                &ae,
                0
            )
            .unwrap_err()
            .status,
            403
        );
    }
    let canon = |m: Option<&str>| {
        let b = match m {
            Some(m) => format!(r#"{{"uploadId":"u1","objectType":"canon.Item","mapping":"{m}"}}"#),
            None => r#"{"uploadId":"u1","objectType":"canon.Item"}"#.into(),
        };
        load_dataset(&ah, &sq(), Some("loader"), &b, &up, &ae, 0).unwrap_err()
    };
    assert!(
        canon(None).status == 400
            && canon(Some("erpnext.rest.mapping")).code == "bulk.unsupported_mapping"
            && canon(Some("no.such.mapping")).code == "bulk.unmapped"
    );
    let me = load_dataset(
        &install_items(host(), true),
        &sq(),
        Some("loader"),
        r#"{"uploadId":"u1","objectType":"upload.Items"}"#,
        &up,
        &ae,
        0,
    )
    .unwrap_err();
    assert!(
        me.status == 422
            && me.code == "bulk.unsupported_marking"
            && ae.landed.lock().unwrap().is_empty()
    );
    let ld = load_items(&ah, &ae, "u1", None).unwrap();
    assert!(
        ld.connection_id == "upload.items"
            && ld.rows == 3
            && ld.rejected == 1
            && ae.landed.lock().unwrap()[0].load.file.url
                == "https://objects.example/uploads/demo/u1.csv"
    );
    let conn = ah
        .host_object("source.Connection", "upload.items")
        .unwrap()
        .unwrap();
    for (k, v) in [
        ("system", "upload"),
        ("label", "items.csv"),
        ("target", "s3://uploads/demo/u1.csv"),
        ("auth", "presigned_upload"),
        ("status", "partial"),
        ("last_trigger", "upload"),
        ("quarantine_reasons", "bulk.type=1"),
        ("mapping_id", "upload.items.mapping"),
    ] {
        assert_eq!(txt(&conn, k), Some(v), "{k}");
    }
    let run = ah
        .host_object("source.SyncRun", &format!("upload.items/{T0}"))
        .unwrap()
        .unwrap();
    assert!(txt(&run, "run_by") == Some("loader") && txt(&run, "outcome") == Some("partial"));
    assert_eq!(
        (
            run.get("rows_read").and_then(RuntimeValue::as_i64),
            run.get("rows_landed").and_then(RuntimeValue::as_i64),
            run.get("rows_quarantined").and_then(RuntimeValue::as_i64)
        ),
        (Some(4), Some(3), Some(1))
    );

    let fh = host();
    keep_upload(
        &fh,
        &KeptUpload {
            upload_id: "u-forged".into(),
            store: Store::Uploads,
            uri: "s3://uploads/uploads/org_b/prod/secret.csv".into(),
            sha256: sha256_hex(b"secret"),
            size: 6,
            content_type: "text/csv".into(),
            file_name: "secret.csv".into(),
            csv: true,
            columns: vec![],
            owner: "user:owner".into(),
            completed_at: "2026-11-12T12:00:05Z".into(),
        },
        T0,
    )
    .unwrap();
    let (ups, fe_eng) = (MockUploads::none(), ThreeAndOne::default());
    let fe = load_dataset(
        &fh.with_authorizer(UploadsOnly),
        &sq(),
        Some("loader"),
        r#"{"uploadId":"u-forged","objectType":"canon.Item"}"#,
        &ups,
        &fe_eng,
        T0,
    )
    .unwrap_err();
    assert!(
        fe.status == 404
            && fe.code == "dataset.not_found"
            && *ups.signed.lock().unwrap() == 0
            && fe_eng.landed.lock().unwrap().is_empty()
    );
}

#[test]
fn dataset_requests_preserve_first_receipts_through_edits_and_reloads() {
    let (k1, un, conf) = (
        LoadStep::Load("u1", Some("load-1")),
        LoadStep::Load("u1", None),
        LoadStep::Load("u2", Some("load-1")),
    );
    assert_load_seq(&[k1, k1, LoadStep::Edit, k1, conf, un, un]);
    let steps = proptest::sample::select(vec![
        k1,
        conf,
        LoadStep::Load("u2", Some("load-2")),
        un,
        LoadStep::Edit,
    ]);
    proptest::proptest!(proptest::test_runner::Config::with_cases(12), |(prog in proptest::collection::vec(steps, 1..=8))| {
        assert_load_seq(&prog);
    });
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn a_mid_page_ingest_failure_preserves_cursors_and_recovers_captured_rows() {
    const ID: &str = "odoo.rest";
    let good = host();
    let mut catalog = arts();
    catalog.retain(|artifact| artifact.artifact_id != "odoo.rest.mapping");
    let foreign = host_with(&catalog);
    let claim = |now| {
        let mut sources = srcs();
        sources.claim(ID, Trigger::Manual, "user:a", now).unwrap();
        sources
    };
    let profile = prof("odoo");
    let mut sources = claim(T0);
    sources.pace(ID, 1);
    let first = request(sources.step(&good, ID, None, T0));
    let dataset = feed_for(&profile, &first);
    let (status, page) = rec("odoo").remove(dataset).unwrap();
    let body = page.to_string();
    assert!(matches!(
        sources.step(&good, ID, Some((status, body.as_bytes())), T0),
        Step::Continue
    ));
    let failed = done(sources.step(&foreign, ID, None, T0 + 1));
    let connection = record(&good, "source.Connection", ID);
    assert_eq!(failed.outcome, "failed");
    assert_eq!(txt(&connection, "watermark"), Some("{}"));
    assert!(
        foreign
            .host_object("source.Connection", ID)
            .unwrap()
            .is_none()
    );
    let retry = request(claim(T0 + 2).step(&foreign, ID, None, T0 + 2));
    assert_eq!((retry.url, retry.body), (first.url, first.body));

    let inject = Arc::new(AtomicBool::new(false));
    let faults = Arc::new(AtomicUsize::new(0));
    let engine = crate::cursor_fault::FaultEngine::one_shot(
        NativeEngine::open_in_memory().unwrap(),
        Arc::clone(&inject),
        Arc::clone(&faults),
    );
    let artifacts = arts();
    let model = norn_api::kernel_set::serving_model(&artifacts).unwrap();
    let input = admitted_input(&artifacts).unwrap();
    let scope = cell_scope();
    let mut store = CellStore::from_engine(engine, model.clone()).unwrap();
    store
        .install_definitions(model, input, Some(0), &scope.key())
        .unwrap();
    let host = DevHost::from_store(store, scope, |_| BTreeMap::new()).unwrap();

    let mut sources = claim(T0);
    sources.pace(ID, 1);
    let req = request(sources.step(&host, ID, None, T0));
    assert_eq!(feed_for(&profile, &req), "res.partner");
    let stranded = page["records"][1]["x_norn_ref"].as_str().unwrap();
    let reply = Some((status, body.as_bytes()));
    assert!(matches!(sources.step(&host, ID, reply, T0), Step::Continue));
    inject.store(true, Ordering::Release);
    let failed = done(sources.step(&host, ID, None, T0 + 1));
    assert_eq!(failed.outcome, "failed");
    assert_eq!(failed.error.unwrap().0, "source.ingest");
    assert_eq!(faults.load(Ordering::Acquire), 1);
    assert!(host.host_object("canon.Party", stranded).unwrap().is_none());
    let cursors = host.source_cursors(ID).unwrap();
    let captured: Value = serde_json::from_str(&cursors[dataset].cursor_json).unwrap();
    let feed = profile
        .feeds
        .iter()
        .find(|feed| feed.dataset == dataset)
        .unwrap();
    let initial: Value = serde_json::from_str(&feed.initial.cursor_json().unwrap()).unwrap();
    assert_ne!(captured, initial);
    let connection = record(&host, "source.Connection", ID);
    assert_eq!(txt(&connection, "status"), Some("failed"));
    assert_eq!(txt(&connection, "watermark"), Some("{}"));
    assert_ne!(host.pending_source_captures(ID).unwrap(), []);

    let (recovered, _) = sync(&host, &mut claim(T0 + 2), ID, false, T0 + 2);
    assert_eq!(recovered.outcome, "ok");
    assert!(host.host_object("canon.Party", stranded).unwrap().is_some());
    assert_eq!(host.pending_source_captures(ID).unwrap(), []);
    let connection = record(&host, "source.Connection", ID);
    assert_eq!(txt(&connection, "status"), Some("ok"));
    let watermark: Value = serde_json::from_str(txt(&connection, "watermark").unwrap()).unwrap();
    assert_eq!(watermark[dataset], captured);
}
