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
use super::rest::{self, admit_and_model, admitted_input, cell_scope, root, secrets};
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, NornDatasetLoad, Transport, UploadRecord, Uploads, current_manifest,
    dataset_mapping_pin, load_dataset,
};
use norn_api::authz::{AccessRequest, Authorizer, Operation, read_denied};
use norn_api::host::DevHost;
use norn_api::pull::PullProfile;
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::sources::{
    ClaimError, HttpRequest, KeptUpload, RUN_LEASE_MS, RunSummary, Sources, Step, Trigger,
    UploadRun, ensure_upload_records, keep_upload, report_upload,
};
use norn_api::uploads::{LoadRequest, Store, generate, install, parse_csv, sha256_hex};
use norn_cell::analytics::{
    EngineCapabilities, LandRequest, LandResponse, LandedFile, LoadResponse, StoreRequest,
    dataset_cache_id,
};
use norn_cell::engine::{NativeEngine, SqlEngine};

use norn_cell::{CellStore, InstalledDefinitionInput, Model};

use norn_ir::{ArtifactEnvelope, RuntimeObject, RuntimeValue};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const REC_AT: &str = "2026-11-12T12:00:00Z";
const T0: u64 = 1_794_484_800_000;
const HOSTS: &str = "erpnext.example,odoo.example";
pub(super) const CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}},{"id":"odoo.rest","system":"odoo","label":"Odoo REST","connector":"odoo.rest.connector","mapping":"odoo.rest.mapping","instance":"sandbox","baseUrl":"http://odoo.example:8069","orgId":"org_demo","environmentId":"dev","secretRefs":["odoo_rest_api_key"]}]"#;
const MARK_ENT: &str = r#"{"irVersion":"0.1","artifactId":"upload.markings.entity","kind":"entity","namespace":"upload","name":"Markings","version":"0.1.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"high","category":"pii.contact","mask":{"kind":"redacted"}}]}}"#;
const LAW_ENT: &str = r#"{"artifactId":"upload.items.qty_nonnegative.law","kind":"law","dependencies":[{"artifactId":"upload.Items.entity","kind":"entity","required":true,"version":"0.1.0"}],"irVersion":"0.1","lifecycle":"active","name":"qty_nonnegative","namespace":"upload","provenance":{"source":"system"},"scope":{},"version":"0.1.0","payload":{"id":"qty_nonnegative","lawVersion":"0.1","modality":{"kind":"always"},"owner":"upload","provenance":{"source":"system"},"rationale":"qty_nonnegative","response":{"kind":"predicate","expression":"self.qty >= 0"},"scope":{"objectTypes":["upload.Items"],"root":{"kind":"entity","id":"upload.Items"}},"severity":"error","subject":"upload.Items"}}"#;

fn arts() -> Vec<ArtifactEnvelope> {
    rest::artifacts().expect("artifacts")
}
pub(super) fn profile_of(s: &str) -> PullProfile {
    rest::profile(s).expect("profile")
}
pub(super) fn recorded_pages(s: &str) -> rest::RecordedPages {
    rest::recorded(s).expect("recording")
}
pub(super) fn empty_page(p: &PullProfile, ds: &str) -> Value {
    rest::empty_page(p, ds).expect("empty page")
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

fn feed_for<'a>(profile: &'a PullProfile, request: &HttpRequest) -> &'a str {
    let feed = profile
        .feeds
        .iter()
        .find(|feed| request.url.contains(feed.request.path.as_str()));
    &feed.expect("matching feed").dataset
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn sync<E: SqlEngine>(
    host: &DevHost<E>,
    sources: &mut Sources,
    id: &str,
    replay: bool,
    now: u64,
) -> (RunSummary, Vec<HttpRequest>) {
    let system = id.split_once('.').unwrap().0;
    let profile = profile_of(system);
    let mut pages = if replay {
        recorded_pages(system)
    } else {
        BTreeMap::new()
    };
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
                    .unwrap_or_else(|| (200, empty_page(&profile, dataset)));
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
pub(super) fn record<E: SqlEngine>(host: &DevHost<E>, kind: &str, id: &str) -> RuntimeObject {
    host.host_object(kind, id).unwrap().unwrap()
}

fn assert_fields(object: &RuntimeObject, fields: &[(&str, &str)]) {
    for &(key, value) in fields {
        assert_eq!(txt(object, key), Some(value), "{key}");
    }
}

fn assert_sync_failure(summary: &RunSummary, code: &str) {
    assert_eq!(summary.outcome, "failed");
    let error = summary.error.as_ref().expect("failed run");
    assert_eq!(error.0, code);
}

#[test]
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn connector_packs_preserve_record_identity_and_cursor_progress() {
    use norn_api::pull::{Limits, Pull, PullError, observation};
    let profile = |path: &str| {
        let bytes = std::fs::read(root().join(path)).unwrap();
        let artifact: Value = serde_json::from_slice(&bytes).unwrap();
        PullProfile::from_connector(&artifact["payload"])
            .unwrap()
            .unwrap()
    };
    let accept = |profile, body: Value| {
        let mut pull = Pull::new(profile, BTreeMap::new(), Limits::default());
        pull.next_request().unwrap();
        pull.accept(200, body.to_string().as_bytes()).unwrap().rows
    };
    let messaging =
        profile("registry/packs/messaging-approvals/artifacts/messaging.connector.json");
    let page = br#"{"messages":[],"response_metadata":{"next_cursor":"expired"}}"#;
    let dataset = messaging.feeds[0].dataset.clone();
    let mut watermark = messaging.feeds[0].initial.clone();
    watermark.version = "123".into();
    for max_pages in [1, 3] {
        let limits = Limits {
            max_pages,
            ..Limits::default()
        };
        let known = [(dataset.clone(), watermark.clone())].into();
        let mut pull = Pull::new(messaging.clone(), known, limits);
        let start = pull.next_request().unwrap().path;
        let result = pull.accept(200, page);
        if max_pages == 1 {
            assert!(matches!(result, Err(PullError::Bound { .. })));
        } else {
            pull.confirm(&result.unwrap().advance);
            assert!(pull.next_request().unwrap().path.contains("cursor=expired"));
            let reset = pull.accept(200, br#"{"ok":false}"#).unwrap();
            pull.confirm(&reset.advance);
            assert_eq!(pull.watermarks()[&dataset], watermark);
            assert_eq!(pull.next_request().unwrap().path, start);
        }
    }
    let stripe = profile("registry/packs/stripe/artifacts/stripe.connector.json");
    let event = |customer| {
        let page =
            json!({"data":[{"id":"ch_1","created":42,"customer":customer}],"has_more":false});
        let row = accept(stripe.clone(), page).remove(0);
        assert_eq!(row.source_id, "ch_1");
        observation(&stripe, &row, 99).unwrap().id
    };
    assert_eq!(event(None), event(None));
    assert_ne!(event(None), event(Some("cus_1")));
    let mut sheets = profile("registry/packs/google-sheets/artifacts/sheets.connector.json");
    let feed = &mut sheets.feeds[0];
    feed.request.path = "/v4/spreadsheets/book/values/Sheet1!A10:B11".into();
    feed.fields.retain(|_, ptr| !ptr.starts_with("param:"));
    let rows = accept(
        sheets,
        json!({"range":"Sheet1!A10:B11","values":[["dup",1],["dup",2]]}),
    );
    assert!(rows[0].source_id.ends_with("book/Sheet1!10"));
    assert!(rows[1].source_id.ends_with("book/Sheet1!11"));
    for row in rows {
        let read = |key| row.payload.get(key).and_then(RuntimeValue::as_str);
        assert_eq!(
            (read("id"), read("row_key")),
            (Some(row.source_id.as_str()), Some("dup"))
        );
    }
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
    assert_eq!(summary.outcome, "ok", "{:?}", summary.error);
    assert!(summary.rows_read > 0 && summary.rows_landed == summary.rows_read);
    for req in requests {
        let prefix = "http://erpnext.example:8000/api/resource/";
        assert!(req.url.starts_with(prefix));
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
    assert_fields(&run, &[("run_by", OWNER), ("trigger", "manual")]);
    let later = T0 + 100_000;
    claim(&mut manual, ERP, later).unwrap();
    let (replay, requests) = sync(&host, &mut manual, ERP, false, later);
    let version = watermarks["Party"]["version"].as_str().unwrap();
    let encoded = version.replace(' ', "%20").replace(':', "%3A");
    assert_eq!(replay.outcome, "ok");
    assert!(requests[0].url.contains(&encoded));

    let mut rebound = srcs_in(&cell_scope(), &CFG.replace("frontend", "other-site"));
    claim(&mut rebound, ERP, later + RUN_LEASE_MS).unwrap();
    let first = request(rebound.step(&host, ERP, None, later + RUN_LEASE_MS));
    assert!(!first.url.contains(&encoded));
    let host = self::host();
    let mut schedule = srcs();
    let mut ran = BTreeSet::new();
    while let Some(id) = schedule.due(T0) {
        assert!(schedule.due(T0).is_none());
        let (summary, _) = sync(&host, &mut schedule, &id, true, T0);
        let run = record(&host, "source.SyncRun", &summary.run);
        assert!(ran.insert(id.clone()));
        assert_eq!(summary.outcome, "ok");
        let principal = format!("connection:{id}");
        assert_fields(&run, &[("run_by", &principal), ("trigger", "schedule")]);
    }
    assert_eq!(ran, BTreeSet::from([ERP.into(), ODOO.into()]));
    assert!(schedule.due(T0 + 60_000).is_none());
    assert!(schedule.due(T0 + 15 * 60_000).is_some());

    let host = self::host();
    let mut failing = srcs();
    claim(&mut failing, ODOO, T0).unwrap();
    request(failing.step(&host, ODOO, None, T0));
    let failure = done(failing.step(&host, ODOO, Some((401, b"{}")), T0));
    assert_sync_failure(&failure, "source.http_status");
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
    let (status, page) = recorded_pages("odoo")
        .remove(feed_for(&profile_of("odoo"), &req))
        .unwrap();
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
        let mut entry = c[0].clone();
        for (key, value) in [
            ("id", "erpnext.other"),
            ("label", "Theirs"),
            ("orgId", &o.org_id),
            ("environmentId", &o.environment_id),
        ] {
            entry[key] = json!(value);
        }
        entry["secretRefs"] = json!(refs);
        entry.as_object_mut().unwrap().remove("headers");
        c.push(entry);
        Value::Array(c).to_string()
    };
    for (org, stage) in [("org_other", "dev"), ("org_demo", "prod")] {
        let other = CellScope {
            org_id: org.into(),
            environment_id: stage.into(),
        };
        let (cfg, h) = (theirs(&other, &[]), host_in(&arts(), other.clone()));
        let mut prev = None;
        for (man, tr, act) in [
            (true, "manual", "user:admin@other"),
            (false, "schedule", "connection:erpnext.other"),
        ] {
            let mut sel = srcs_in(&other, &cfg);
            let [only] = sel.connections() else {
                panic!("expected one scoped connection")
            };
            assert_eq!(only.id, "erpnext.other");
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
            let s = done(sel.step(&h, "erpnext.other", None, T0));
            assert_sync_failure(&s, "source.secret_unbound");
            assert!(sel.due(T0).is_none());
            assert!(prev.as_ref().is_none_or(|p| p != &s.run));
            prev = Some(s.run.clone());
            assert_fields(
                &record(&h, "source.SyncRun", &s.run),
                &[("trigger", tr), ("run_by", act)],
            );

            let mut fgn = srcs_in(&cell_scope(), &cfg);
            let fid = if man {
                fgn.claim("erpnext.rest", Trigger::Manual, "user:owner@demo", T0)
                    .unwrap();
                "erpnext.rest".into()
            } else {
                fgn.due(T0).unwrap()
            };
            assert_sync_failure(&done(fgn.step(&h, &fid, None, T0)), "source.scope_mismatch");
        }
        let shared = theirs(&other, &["erpnext-rest-token"]);
        let config = Sources::with_allowed_hosts(&other, &shared, &secrets(), HOSTS);
        assert!(
            config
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
    assert!(
        request(ps.step(&host(), "erpnext.rest", None, T0))
            .url
            .contains("limit_page_length=250")
    );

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

#[derive(Default)]
struct MockUploads {
    issued: bool,
    signed: Mutex<usize>,
}
impl MockUploads {
    fn one() -> Self {
        Self {
            issued: true,
            ..Self::default()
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
    let scope = dataset_host.scope().key();
    let data = "cd".repeat(32);
    let path = format!("s3://uploads/datasets/{scope}/upload.Items/{data}.parquet");
    assert_eq!(m.manifest.data.uri, path);
    let load = dataset_cache_id(&m.manifest.table, &data, &"ef".repeat(32));
    assert_eq!(m.manifest.load, load);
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
        let pins = cur.manifest.pins;
        assert_eq!(cur.hash, acc.manifest);
        assert_eq!((pins.definitions_version, pins.mapping), exp);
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

    let fr = json!({
        "landing":"other", "attempt":"a0", "stored":"l-other",
        "validTime":[], "findings":{}, "heldByRules":0, "residueTotal":0, "residue":[],
        "load":{"load":"l-other","rows":99,"rejected":0,"reasons":{},"bytes":1,"millis":1},
        "data":{"sha256":"00".repeat(32),"rows":99,"bytes":1}, "held":{"sha256":"11".repeat(32),"rows":0,"bytes":1}
    });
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
    let conn = record(&ah, "source.Connection", "upload.items");
    assert_fields(
        &conn,
        &[
            ("system", "upload"),
            ("label", "items.csv"),
            ("target", "s3://uploads/demo/u1.csv"),
            ("auth", "presigned_upload"),
            ("status", "partial"),
            ("last_trigger", "upload"),
            ("quarantine_reasons", "bulk.type=1"),
            ("mapping_id", "upload.items.mapping"),
        ],
    );
    let run = record(&ah, "source.SyncRun", &format!("upload.items/{T0}"));
    assert_fields(&run, &[("run_by", "loader"), ("outcome", "partial")]);
    for (field, count) in [
        ("rows_read", 4),
        ("rows_landed", 3),
        ("rows_quarantined", 1),
    ] {
        assert_eq!(run.get(field).and_then(RuntimeValue::as_i64), Some(count));
    }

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
    let (ups, fe_eng) = (MockUploads::default(), ThreeAndOne::default());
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
    let profile = profile_of("odoo");
    let mut sources = claim(T0);
    sources.pace(ID, 1);
    let first = request(sources.step(&good, ID, None, T0));
    let dataset = feed_for(&profile, &first);
    let (status, page) = recorded_pages("odoo").remove(dataset).unwrap();
    let body = page.to_string();
    assert!(matches!(
        sources.step(&good, ID, Some((status, body.as_bytes())), T0),
        Step::Continue
    ));
    let failed = done(sources.step(&foreign, ID, None, T0 + 1));
    let connection = record(&good, "source.Connection", ID);
    assert_eq!(failed.outcome, "failed");
    assert_eq!(txt(&connection, "watermark"), Some("{}"));
    let foreign_connection = foreign.host_object("source.Connection", ID).unwrap();
    assert!(foreign_connection.is_none());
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
    assert_ne!(captured["cursor"], initial);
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
    assert_eq!(watermark[dataset], captured["cursor"]);
}
