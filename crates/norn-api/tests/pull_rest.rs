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
use super::rest::{self, admit_and_model, cell_scope, secrets};
use hegel::generators as gs;
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, NornDatasetLoad, Transport, UploadRecord, Uploads, current_manifest,
    dataset_mapping_pin, load_dataset,
};
use norn_api::authz::{AccessRequest, Authorizer, Operation, read_denied};
use norn_api::host::DevHost;
use norn_api::pull::{Limits, PullProfile};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::sources::{
    HttpRequest, KeptUpload, RunSummary, Sources, Step, Trigger, ensure_upload_records, keep_upload,
};
use norn_api::uploads::{LoadRequest, Store, generate, install, parse_csv, sha256_hex};
use norn_cell::analytics::{
    EngineCapabilities, LandRequest, LandResponse, StoreRequest, dataset_cache_id,
};
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{InstalledDefinitionInput, Model};
use norn_ir::{ArtifactEnvelope, RuntimeObject};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

const REC_AT: &str = "2026-11-12T12:00:00Z";
const T0: u64 = 1_794_484_800_000;
const HOSTS: &str = "erpnext.example,odoo.example";
pub(super) const CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}},{"id":"odoo.rest","system":"odoo","label":"Odoo REST","connector":"odoo.rest.connector","mapping":"odoo.rest.mapping","instance":"sandbox","baseUrl":"http://odoo.example:8069","orgId":"org_demo","environmentId":"dev","secretRefs":["odoo_rest_api_key"]}]"#;
const MARK_ENT: &str = r#"{"irVersion":"0.1","artifactId":"upload.markings.entity","kind":"entity","namespace":"upload","name":"Markings","version":"0.1.0","lifecycle":"draft","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","markings":[{"id":"pii.contact","label":"Contact","severity":"high","category":"pii.contact","mask":{"kind":"redacted"}}]}}"#;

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
use crate::cell_fixture::demo_query as sq;
fn host() -> DevHost<NativeEngine> {
    static CAT: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
    let (m, i) = CAT.get_or_init(|| admit_and_model(&arts()).expect("catalog"));
    rest::installed_host(m.clone(), i.clone(), cell_scope()).expect("host")
}
fn host_in(a: &[ArtifactEnvelope], sc: CellScope) -> DevHost<NativeEngine> {
    let (m, i) = admit_and_model(a).expect("catalog");
    rest::installed_host(m, i, sc).expect("host")
}

pub(super) fn done(step: Step) -> RunSummary {
    let Step::Done(summary) = step else {
        panic!("expected completion: {step:?}");
    };
    summary
}

pub(super) fn request(step: Step) -> HttpRequest {
    let Step::Request(request) = step else {
        panic!("expected request: {step:?}");
    };
    request
}

pub(super) fn record<E: SqlEngine>(host: &DevHost<E>, kind: &str, id: &str) -> RuntimeObject {
    host.host_object(kind, id).expect("read").expect("record")
}

pub(super) fn assert_sync_failure(summary: &RunSummary, code: &str) {
    assert_eq!(summary.outcome, "failed");
    let error = summary.error.as_ref().expect("failed run");
    assert_eq!(error.0, code);
}

#[hegel::test(crate::hegel_cases(4))]
fn a_connection_runs_only_on_a_host_of_its_own_scope(tc: hegel::TestCase) {
    let (org_differs, env_differs) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
    let scope = CellScope {
        org_id: if org_differs { "org_other" } else { "org_demo" }.into(),
        environment_id: if env_differs { "prod" } else { "dev" }.into(),
    };
    let host = host_in(&arts(), scope);
    let mut sources =
        Sources::with_allowed_hosts(&cell_scope(), CFG, &secrets(), HOSTS).expect("sources");
    sources
        .claim("erpnext.rest", Trigger::Manual, "user:owner@demo", T0)
        .expect("claim");
    let step = sources.step(&host, "erpnext.rest", None, T0);
    if org_differs || env_differs {
        assert_sync_failure(&done(step), "source.scope_mismatch");
    } else {
        request(step);
    }
}

#[hegel::test(crate::hegel_cases(16))]
fn a_base_url_is_accepted_only_as_https_to_a_public_host_or_an_allowlisted_one(
    tc: hegel::TestCase,
) {
    let names = [
        "erp.example.test",
        "erpnext.example",
        "169.254.169.254",
        "localhost",
        "10.0.0.7",
    ];
    let name = names[tc.draw(crate::ints::<usize>(0, 4))];
    let [https, allowlisted, cell] = std::array::from_fn(|_| tc.draw(gs::booleans()));
    let scheme = if https { "https" } else { "http" };
    let instance = if cell { "cell" } else { "sandbox" };
    let config = format!(
        r#"[{{"id":"x","system":"erpnext","label":"X","connector":"c","mapping":"m","instance":"{instance}","baseUrl":"{scheme}://{name}","orgId":"org_demo","environmentId":"dev","secretRefs":[]}}]"#
    );
    let allowed = if allowlisted { HOSTS } else { "" };
    let built = Sources::with_allowed_hosts(&cell_scope(), &config, &BTreeMap::new(), allowed);
    let public = names[..2].contains(&name);
    let listed = allowlisted && name == "erpnext.example";
    let accepted = !cell && (listed || (https && public));
    match built {
        Ok(_) => assert!(accepted, "{config} {allowed}"),
        Err(e) => {
            let reason = if cell { "the cell's own" } else { "base URL" };
            assert!(!accepted && e.contains(reason), "{e}");
        }
    }
}

#[hegel::test(crate::hegel_cases(8))]
fn a_page_size_is_accepted_only_within_bounds_and_reaches_the_request(tc: hegel::TestCase) {
    let bound = u32::try_from(Limits::default().max_items).expect("bound");
    let size = tc.draw(crate::ints::<u32>(0, bound.saturating_add(100)));
    let config = CFG.replace(
        r#""headers":{"X-Frappe-Site-Name":"frontend"}}"#,
        &format!(r#""headers":{{"X-Frappe-Site-Name":"frontend"}},"pageSize":{size}}}"#),
    );
    let built = Sources::with_allowed_hosts(&cell_scope(), &config, &secrets(), HOSTS);
    assert_eq!(built.is_ok(), (1..=bound).contains(&size), "{size}");
    if let Ok(mut sources) = built {
        sources
            .claim("erpnext.rest", Trigger::Manual, "user:a", T0)
            .expect("claim");
        let first = request(sources.step(&host(), "erpnext.rest", None, T0));
        let url = url::Url::parse(&first.url).expect("url");
        let sent = url
            .query_pairs()
            .find(|(key, _)| key == "limit_page_length");
        assert_eq!(sent.map(|(_, v)| v.into_owned()), Some(size.to_string()));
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
}
impl Transport for ThreeAndOne {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::DUCKDB
    }
    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }
    #[allow(clippy::unwrap_used, reason = "fixed test fixture")]
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        let ans = match call.op.as_str() {
            "land" => {
                let req: LandRequest = serde_json::from_str(&call.body).unwrap();
                let a = serde_json::from_value(json!({"landing": req.landing, "attempt": "aMinted", "load": {"load": req.load.load, "rows": 3, "rejected": 1, "reasons": {"bulk.type": 1}, "bytes": 64, "millis": 5}, "data": {"sha256": "cd".repeat(32), "rows": 3, "bytes": 128}, "held": {"sha256": "ef".repeat(32), "rows": 1, "bytes": 128}, "validTime": [], "findings": {}, "heldByRules": 0, "residueTotal": 0, "residue": []})).unwrap();
                self.landed.lock().unwrap().push(req);
                if let Some(f) = &self.between {
                    f();
                }
                a
            }
            "store" => {
                let req: StoreRequest = serde_json::from_str(&call.body).unwrap();
                let d = req.landed.data.as_ref().unwrap();
                let hl = req.landed.held.as_ref().unwrap();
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
    let table = parse_csv("sku,qty\nA,1\nB,2\n").unwrap();
    let req: LoadRequest = serde_json::from_str(r#"{"typeName":"Items"}"#).unwrap();
    let uri = "s3://uploads/demo/u1.csv";
    let mut built = generate(&table, &req, uri, &"ab".repeat(32), REC_AT).unwrap();
    if marked {
        let source = built
            .artifacts
            .iter_mut()
            .find(|a| a.artifact_id == built.source_schema)
            .unwrap();
        let mut document = serde_json::to_value(&*source).unwrap();
        let mut marking: Value = serde_json::from_str(MARK_ENT).unwrap();
        marking["scope"] = document["scope"].clone();
        let fields = document["payload"]["fields"].as_array_mut().unwrap();
        fields.iter_mut().find(|f| f["name"] == "sku").unwrap()["markings"] =
            json!(["pii.contact"]);
        *source = serde_json::from_value(document).unwrap();
        let pin = norn_checker::ArtifactRef::of(source).unwrap().sha256;
        let mapping = built
            .artifacts
            .iter_mut()
            .find(|a| a.artifact_id == built.mapping)
            .unwrap();
        let mut document = serde_json::to_value(&*mapping).unwrap();
        document["payload"]["source"]["sha256"] = json!(pin);
        *mapping = serde_json::from_value(document).unwrap();
        built
            .artifacts
            .push(serde_json::from_value(marking).unwrap());
    }
    install(&h, &built, T0).unwrap();
    h
}
#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn items_rev_host() -> DevHost<NativeEngine> {
    let h = host_in(&[], cell_scope());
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
fn items_mapping(h: &DevHost<NativeEngine>) -> Value {
    h.installed_artifact("upload.items.mapping")
        .expect("definitions")
        .expect("items mapping")
}

fn rename_map(h: &DevHost<NativeEngine>, rev: u64) -> ArtifactEnvelope {
    let mut m = items_mapping(h);
    m["name"] = json!(format!("Items rows, revision {rev}"));
    serde_json::from_value(m).expect("updated mapping")
}

fn map_pin(h: &DevHost<NativeEngine>) -> (u64, String) {
    let version = h
        .active_definitions_version()
        .expect("definitions")
        .expect("items version");
    let pin = dataset_mapping_pin("upload.items.mapping", &items_mapping(h)).expect("mapping pin");
    (version, pin)
}

#[derive(Clone, Copy, Debug)]
enum LoadStep {
    Load(&'static str, Option<&'static str>),
    Edit,
    RacedEdit,
}

fn dataset_upload(id: &str, uri: String, sha256: String, size: u64) -> KeptUpload {
    KeptUpload {
        upload_id: id.to_owned(),
        store: Store::Uploads,
        uri,
        sha256,
        size,
        content_type: "text/csv".to_owned(),
        file_name: "items.csv".to_owned(),
        csv: true,
        columns: Vec::new(),
        owner: "loader".to_owned(),
        completed_at: REC_AT.to_owned(),
    }
}

#[hegel::test(crate::hegel_cases(8))]
fn a_dataset_load_lands_only_an_authorized_loaders_issued_unmarked_upload(tc: hegel::TestCase) {
    let actors = [None, Some("viewer"), Some("uploader"), Some("loader")];
    let actor = actors[tc.draw(crate::ints::<usize>(0, 3))];
    let (forged, marked) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
    let host = install_items(host(), marked);
    let uploads = if forged {
        let uri = "s3://uploads/uploads/org_b/prod/secret.csv".to_owned();
        let kept = dataset_upload("u1", uri, sha256_hex(b"secret"), 6);
        keep_upload(&host, &kept, T0).expect("keep forged upload");
        MockUploads::default()
    } else {
        MockUploads::one()
    };
    let engine = ThreeAndOne::default();
    let body = r#"{"uploadId":"u1","objectType":"upload.Items"}"#;
    let got = load_dataset(&host, &sq(), actor, body, &uploads, &engine, T0);
    let refused = if actor != Some("loader") {
        Some((403, None))
    } else if forged {
        Some((404, Some("dataset.not_found")))
    } else if marked {
        Some((422, Some("bulk.unsupported_marking")))
    } else {
        None
    };
    match (got, refused) {
        (Ok(load), None) => assert_eq!((load.rows, load.rejected), (3, 1)),
        (Err(e), Some((status, code))) => {
            assert_eq!(e.status, status, "{e:?}");
            assert!(code.is_none_or(|code| e.code == code), "{e:?}");
        }
        (got, want) => panic!("{actor:?} forged={forged} marked={marked}: {got:?} vs {want:?}"),
    }
    let landed = engine.landed.lock().expect("landed").len();
    assert_eq!(landed, usize::from(refused.is_none()));
    if actor != Some("loader") || forged {
        assert_eq!(*uploads.signed.lock().expect("signed"), 0);
    }
}

#[allow(clippy::unwrap_used, reason = "fixed test fixture")]
fn assert_load_seq(steps: &[LoadStep]) {
    let (h, eng) = (Arc::new(items_rev_host()), ThreeAndOne::default());
    let (mut bound, mut commits, mut prev_seq) = (BTreeMap::new(), 0usize, 0u64);
    for (rev, step) in (1u64..).zip(steps) {
        let (up, key) = match *step {
            LoadStep::Load(up, key) => (up, key),
            LoadStep::Edit => {
                let v0 = map_pin(&h).0;
                h.install_artifacts(&[rename_map(&h, rev)], T0 + rev)
                    .unwrap();
                assert!(map_pin(&h).0 > v0);
                continue;
            }
            LoadStep::RacedEdit => {
                let before = current_manifest(&h, "upload.Items").unwrap();
                let edit = Arc::clone(&h);
                let racer = ThreeAndOne {
                    between: Some(Box::new(move || {
                        edit.install_artifacts(&[rename_map(&edit, rev)], T0 + rev)
                            .unwrap();
                    })),
                    ..ThreeAndOne::default()
                };
                let e = load_items(&h, &racer, "u2", None).unwrap_err();
                assert!(e.status == 409 && e.code == "dataset.stale_pins");
                assert_eq!(current_manifest(&h, "upload.Items").unwrap(), before);
                continue;
            }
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
    let k2 = LoadStep::Load("u2", Some("load-2"));
    let steps = vec![k1, conf, k2, un, LoadStep::Edit, LoadStep::RacedEdit];
    hegel::Hegel::new(|tc: hegel::TestCase| {
        let prog = tc.draw(norn_testkit::hegel::one_of![
            gs::just(vec![k1, k1, LoadStep::Edit, k1, conf, un, un]),
            gs::vecs(gs::sampled_from(steps.clone()))
                .min_size(1)
                .max_size(8),
        ]);
        assert_load_seq(&prog);
    })
    .settings(crate::hegel_cases(12))
    .run();
}
