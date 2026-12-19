use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::query_support::governed::commit_owned;
use norn_api::policy::LocalActor;
use norn_api::refusal::codes;
use norn_api::runtime::{
    CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, HttpResponse, LocalCellPacks,
};
use norn_api::scope::CellScope;
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, StoreOptions};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tempfile::TempDir;

const DEMO_QUERY: &str = "orgId=org_demo&environmentId=dev";
const VAULT_OBJECT_PATH: &str = "/v1/objects/treasury.Vault/v1";
const REVEAL_SLASH_PATH: &str = "/v1/objects/treasury.Vault/v1/reveal";
const REVEAL_COLON_PATH: &str = "/v1/objects/treasury.Vault/v1:reveal";
const VERSION_MISMATCH_CODE: &str = "object.version_mismatch";
const INITIAL_BALANCE: i64 = 743;
const UPDATED_BALANCE: i64 = 619;
const INITIAL_BALANCE_TEXT: &str = "743";
const UPDATED_BALANCE_TEXT: &str = "619";
type Headers<'a> = &'a [(&'a str, &'a str)];

const NO_HEADERS: Headers<'static> = &[];
const IF_MATCH_1: Headers<'static> = &[("If-Match", "\"1\"")];
const IF_MATCH_2: Headers<'static> = &[("If-Match", "\"2\"")];
const IF_MATCH_99: Headers<'static> = &[("If-Match", "\"99\"")];

fn auditor() -> LocalActor {
    LocalActor::new("auditor@demo", vec!["auditor".to_owned()])
}

fn operator() -> LocalActor {
    LocalActor::new("operator@demo", vec!["operator".to_owned()])
}

struct VaultCell {
    _dir: TempDir,
    db_path: PathBuf,
    scope: CellScope,
}

impl VaultCell {
    fn seeded() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("reveal_expected_version.sqlite");
        let scope = demo_scope();
        let docs: Vec<Box<RawValue>> =
            serde_json::from_str(include_str!("fixtures/v2_confidential_treasury.json")).unwrap();
        let engine = NativeEngine::open(&db_path, StoreOptions::default()).unwrap();
        drop(
            CellRuntime::open_engine(
                engine,
                scope.clone(),
                DEFAULT_LOCAL_CLOCK_MS,
                &LocalCellPacks {
                    base_artifacts: &[],
                    app_artifacts: &docs,
                },
                None,
            )
            .unwrap(),
        );
        let cell = Self {
            _dir: dir,
            db_path,
            scope,
        };
        cell.put_vault(INITIAL_BALANCE, DEFAULT_LOCAL_CLOCK_MS.saturating_add(10));
        cell
    }

    fn reopen_store(&self) -> HostStore<NativeEngine> {
        let engine = NativeEngine::open(&self.db_path, StoreOptions::default()).unwrap();
        let active = HostStore::read_active_definitions(&engine)
            .unwrap()
            .expect("provisioned definitions");
        let retained = norn_api::kernel_set::retained_artifacts(&active.canonical_set).unwrap();
        let model =
            norn_api::kernel_set::serving_model_installed(&retained, &active.model_hash).unwrap();
        HostStore::from_engine(engine, model).unwrap()
    }

    fn put_vault(&self, balance: i64, logical_time: u64) {
        let store = self.reopen_store();
        let rows = vec![put_row(
            "treasury.Vault",
            "v1",
            [("label", "main".into()), ("balance", balance.into())],
        )];
        drop(commit_owned(store, &writes(self.scope.key(), logical_time, rows)).unwrap());
    }

    fn open_runtime(&self) -> CellRuntime<NativeEngine> {
        let engine = NativeEngine::open(&self.db_path, StoreOptions::default()).unwrap();
        CellRuntime::open_engine(
            engine,
            self.scope.clone(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks::default(),
            None,
        )
        .unwrap()
    }

    fn reveal_receipt_keys(&self) -> BTreeSet<String> {
        let store = self.reopen_store();
        store
            .read()
            .receipts_after(0, 256)
            .unwrap()
            .into_iter()
            .filter_map(|receipt| receipt.body.idempotency_key)
            .filter(|key| key.starts_with("reveal:"))
            .collect()
    }
}

fn make_headers(raw: Headers<'_>) -> BTreeMap<String, Vec<String>> {
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in raw {
        headers
            .entry(name.to_ascii_lowercase())
            .or_default()
            .push((*value).to_owned());
    }
    headers
}

fn dispatch(
    runtime: &CellRuntime<NativeEngine>,
    method: &str,
    path: &str,
    actor: Option<&LocalActor>,
    headers: Headers<'_>,
    body: &str,
) -> HttpResponse {
    let req = HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: DEMO_QUERY.to_owned(),
        headers: make_headers(headers),
        body: body.to_owned(),
    };
    runtime.dispatch(&req, actor)
}

fn reveal_body(key: &str, expected_version: Option<Value>) -> String {
    let mut doc = json!({
        "property": "balance",
        "purpose": "audit",
        "idempotencyKey": key,
    });
    if let Some(version) = expected_version {
        doc.as_object_mut()
            .unwrap()
            .insert("expectedVersion".to_owned(), version);
    }
    doc.to_string()
}

fn expect_json(resp: &HttpResponse, status: u16) -> Value {
    assert_eq!(
        resp.status, status,
        "expected HTTP {status}, got {}: {}",
        resp.status, resp.body
    );
    serde_json::from_str(&resp.body).unwrap()
}

fn assert_revealed(
    runtime: &CellRuntime<NativeEngine>,
    path: &str,
    actor: &LocalActor,
    headers: Headers<'_>,
    body: &str,
    expected: (i64, u64, bool),
) -> Value {
    let (value, version, replayed) = expected;
    let before = runtime.head_commit_seq().unwrap();
    let resp = dispatch(runtime, "POST", path, Some(actor), headers, body);
    let doc = expect_json(&resp, 200);
    assert_eq!(doc["value"], json!(value));
    assert_eq!(doc["receipt"]["actor"], json!(actor.user_id));
    assert_eq!(doc["receipt"]["objectType"], json!("treasury.Vault"));
    assert_eq!(doc["receipt"]["id"], json!("v1"));
    assert_eq!(doc["receipt"]["property"], json!("balance"));
    assert_eq!(doc["receipt"]["version"], json!(version));
    assert_eq!(doc["receipt"]["markings"], json!(["treasury.balance"]));
    assert_eq!(doc["receipt"]["replayed"], json!(replayed));
    let expected_seq = if replayed {
        before
    } else {
        before.saturating_add(1)
    };
    assert_eq!(runtime.head_commit_seq().unwrap(), expected_seq);
    doc
}

fn assert_refused_without_receipt(
    runtime: &CellRuntime<NativeEngine>,
    path: &str,
    actor: Option<&LocalActor>,
    headers: Headers<'_>,
    body: &str,
    expected: (u16, &str),
) {
    let (status, code) = expected;
    let before = runtime.head_commit_seq().unwrap();
    let resp = dispatch(runtime, "POST", path, actor, headers, body);
    let doc = expect_json(&resp, status);
    assert_eq!(doc["code"], code, "unexpected refusal body: {}", resp.body);
    if status == 412 {
        assert_eq!(doc["category"], "precondition");
    }
    assert!(
        doc.get("value").is_none(),
        "refusal disclosed value: {}",
        resp.body
    );
    assert!(
        doc.get("receipt").is_none(),
        "refusal carried receipt: {}",
        resp.body
    );
    assert!(
        !resp.body.contains(INITIAL_BALANCE_TEXT),
        "initial secret leaked: {}",
        resp.body
    );
    assert!(
        !resp.body.contains(UPDATED_BALANCE_TEXT),
        "updated secret leaked: {}",
        resp.body
    );
    assert_eq!(runtime.head_commit_seq().unwrap(), before);
}

fn assert_refused_cases(
    runtime: &CellRuntime<NativeEngine>,
    actor: Option<&LocalActor>,
    cases: &[(&str, &str, Headers<'_>, Option<Value>)],
    expected: (u16, &str),
) {
    for (path, key, headers, expected_version) in cases {
        assert_refused_without_receipt(
            runtime,
            path,
            actor,
            headers,
            &reveal_body(key, expected_version.clone()),
            expected,
        );
    }
}

fn assert_same_receipt(replayed: &Value, original: &Value) {
    assert_eq!(
        replayed["receipt"]["commitSeq"],
        original["receipt"]["commitSeq"]
    );
    assert_eq!(
        replayed["receipt"]["receiptHash"],
        original["receipt"]["receiptHash"]
    );
}

fn expected_auditor_keys(keys: &[&str]) -> BTreeSet<String> {
    keys.iter()
        .map(|key| format!("reveal:auditor@demo:{key}"))
        .collect()
}

#[test]
fn reveal_accepts_current_version_replay_and_headerless_requests() {
    let cell = VaultCell::seeded();
    let runtime = cell.open_runtime();
    let aud = auditor();
    let op = operator();

    for (actor, revealable) in [(&op, false), (&aud, true)] {
        let doc = expect_json(
            &dispatch(
                &runtime,
                "GET",
                VAULT_OBJECT_PATH,
                Some(actor),
                NO_HEADERS,
                "",
            ),
            200,
        );
        assert_eq!(doc["version"], json!(1));
        assert_eq!(doc["values"]["balance"], Value::Null);
        assert_eq!(doc["masked"]["balance"]["revealable"], json!(revealable));
    }

    let first = assert_revealed(
        &runtime,
        REVEAL_SLASH_PATH,
        &aud,
        IF_MATCH_1,
        &reveal_body("v1-etag", None),
        (INITIAL_BALANCE, 1, false),
    );
    for (path, headers, expected_version) in [
        (REVEAL_SLASH_PATH, IF_MATCH_1, None),
        (REVEAL_COLON_PATH, NO_HEADERS, Some(json!(1))),
        (REVEAL_SLASH_PATH, IF_MATCH_1, Some(json!(1))),
        (REVEAL_COLON_PATH, NO_HEADERS, None),
    ] {
        let replayed = assert_revealed(
            &runtime,
            path,
            &aud,
            headers,
            &reveal_body("v1-etag", expected_version),
            (INITIAL_BALANCE, 1, true),
        );
        assert_same_receipt(&replayed, &first);
    }

    for (path, key, headers, expected_version) in [
        (REVEAL_COLON_PATH, "v1-json", NO_HEADERS, Some(json!(1))),
        (REVEAL_SLASH_PATH, "v1-both", IF_MATCH_1, Some(json!(1))),
        (REVEAL_COLON_PATH, "v1-headerless", NO_HEADERS, None),
    ] {
        assert_revealed(
            &runtime,
            path,
            &aud,
            headers,
            &reveal_body(key, expected_version),
            (INITIAL_BALANCE, 1, false),
        );
    }

    assert_eq!(
        cell.reveal_receipt_keys(),
        expected_auditor_keys(&["v1-etag", "v1-json", "v1-both", "v1-headerless"])
    );
}

#[test]
fn reveal_rejects_malformed_null_duplicate_and_disagreeing_version_constraints() {
    let cell = VaultCell::seeded();
    let runtime = cell.open_runtime();
    let aud = auditor();

    let bad_if_match = [
        ("weak", "W/\"1\""),
        ("overflow", "\"18446744073709551616\""),
        ("signed", "\"+1\""),
        ("wildcard", "*"),
        ("unquoted", "1"),
        ("zero", "\"0\""),
        ("leading-zero", "\"01\""),
        ("negative", "\"-1\""),
        ("non-digit", "\"abc\""),
        ("empty-quoted", "\"\""),
        ("empty-raw", ""),
        ("multi-tag", "\"1\", \"2\""),
    ];
    for (idx, (label, header_val)) in bad_if_match.iter().enumerate() {
        let path = if idx.is_multiple_of(2) {
            REVEAL_SLASH_PATH
        } else {
            REVEAL_COLON_PATH
        };
        assert_refused_without_receipt(
            &runtime,
            path,
            Some(&aud),
            &[("If-Match", header_val)],
            &reveal_body(&format!("bad-hdr-{label}"), None),
            (400, codes::INVALID_REQUEST),
        );
    }

    let bad_json_versions = [
        ("null", Value::Null),
        ("zero", json!(0)),
        ("negative", json!(-1)),
        ("string", json!("1")),
        ("float", json!(1.5)),
        ("bool", json!(true)),
    ];
    for (idx, (label, version)) in bad_json_versions.into_iter().enumerate() {
        let path = if idx.is_multiple_of(2) {
            REVEAL_COLON_PATH
        } else {
            REVEAL_SLASH_PATH
        };
        assert_refused_without_receipt(
            &runtime,
            path,
            Some(&aud),
            NO_HEADERS,
            &reveal_body(&format!("bad-json-{label}"), Some(version)),
            (400, codes::INVALID_REQUEST),
        );
    }

    for pin in ["1, \"expectedVersion\":1", "18446744073709551616"] {
        let body = format!(
            r#"{{"property":"balance","idempotencyKey":"invalid","expectedVersion":{pin}}}"#
        );
        assert_refused_without_receipt(
            &runtime,
            REVEAL_SLASH_PATH,
            Some(&aud),
            NO_HEADERS,
            &body,
            (400, codes::INVALID_REQUEST),
        );
    }
    let dup_same: Headers<'_> = &[("If-Match", "\"1\""), ("If-Match", "\"1\"")];
    let dup_diff: Headers<'_> = &[("If-Match", "\"1\""), ("If-Match", "\"2\"")];
    assert_refused_cases(
        &runtime,
        Some(&aud),
        &[
            (REVEAL_SLASH_PATH, "dup-same", dup_same, None),
            (REVEAL_COLON_PATH, "dup-diff", dup_diff, None),
            (
                REVEAL_SLASH_PATH,
                "disagree-1-2",
                IF_MATCH_1,
                Some(json!(2)),
            ),
            (
                REVEAL_COLON_PATH,
                "disagree-2-1",
                IF_MATCH_2,
                Some(json!(1)),
            ),
        ],
        (400, codes::INVALID_REQUEST),
    );
    assert!(cell.reveal_receipt_keys().is_empty());
}

#[test]
fn reveal_returns_412_for_stale_version_before_and_after_update() {
    let cell = VaultCell::seeded();
    let aud = auditor();

    let runtime = cell.open_runtime();
    assert_revealed(
        &runtime,
        REVEAL_SLASH_PATH,
        &aud,
        IF_MATCH_1,
        &reveal_body("v1-before-update", None),
        (INITIAL_BALANCE, 1, false),
    );
    assert_refused_cases(
        &runtime,
        Some(&aud),
        &[
            (REVEAL_SLASH_PATH, "stale-v1-hdr", IF_MATCH_2, None),
            (
                REVEAL_COLON_PATH,
                "stale-v1-json",
                NO_HEADERS,
                Some(json!(2)),
            ),
            (
                REVEAL_SLASH_PATH,
                "stale-v1-both",
                IF_MATCH_2,
                Some(json!(2)),
            ),
        ],
        (412, VERSION_MISMATCH_CODE),
    );
    drop(runtime);

    cell.put_vault(UPDATED_BALANCE, DEFAULT_LOCAL_CLOCK_MS.saturating_add(20));
    let runtime = cell.open_runtime();
    let updated_doc = expect_json(
        &dispatch(
            &runtime,
            "GET",
            VAULT_OBJECT_PATH,
            Some(&aud),
            NO_HEADERS,
            "",
        ),
        200,
    );
    assert_eq!(updated_doc["version"], json!(2));
    assert_eq!(updated_doc["values"]["balance"], Value::Null);

    assert_refused_cases(
        &runtime,
        Some(&aud),
        &[
            (REVEAL_SLASH_PATH, "stale-v2-hdr", IF_MATCH_1, None),
            (
                REVEAL_COLON_PATH,
                "stale-v2-json",
                NO_HEADERS,
                Some(json!(1)),
            ),
            (
                REVEAL_SLASH_PATH,
                "stale-v2-both",
                IF_MATCH_1,
                Some(json!(1)),
            ),
            (REVEAL_COLON_PATH, "v1-before-update", IF_MATCH_1, None),
        ],
        (412, VERSION_MISMATCH_CODE),
    );

    let v2_first = assert_revealed(
        &runtime,
        REVEAL_SLASH_PATH,
        &aud,
        IF_MATCH_2,
        &reveal_body("v2-etag", None),
        (UPDATED_BALANCE, 2, false),
    );
    let v2_replay = assert_revealed(
        &runtime,
        REVEAL_COLON_PATH,
        &aud,
        IF_MATCH_2,
        &reveal_body("v2-etag", Some(json!(2))),
        (UPDATED_BALANCE, 2, true),
    );
    assert_same_receipt(&v2_replay, &v2_first);

    for (path, key, expected_version) in [
        (REVEAL_COLON_PATH, "v2-json", Some(json!(2))),
        (REVEAL_SLASH_PATH, "v2-headerless", None),
    ] {
        assert_revealed(
            &runtime,
            path,
            &aud,
            NO_HEADERS,
            &reveal_body(key, expected_version),
            (UPDATED_BALANCE, 2, false),
        );
    }
    assert_eq!(
        cell.reveal_receipt_keys(),
        expected_auditor_keys(&["v1-before-update", "v2-etag", "v2-json", "v2-headerless"])
    );
}

#[test]
fn reveal_keeps_403_for_unauthorized_callers_regardless_of_version_freshness() {
    let cell = VaultCell::seeded();
    let op = operator();

    let runtime = cell.open_runtime();
    let read_doc = expect_json(
        &dispatch(
            &runtime,
            "GET",
            VAULT_OBJECT_PATH,
            Some(&op),
            NO_HEADERS,
            "",
        ),
        200,
    );
    assert_eq!(read_doc["version"], json!(1));

    assert_refused_cases(
        &runtime,
        Some(&op),
        &[
            (REVEAL_SLASH_PATH, "op-v1-none", NO_HEADERS, None),
            (REVEAL_SLASH_PATH, "op-v1-match-hdr", IF_MATCH_1, None),
            (
                REVEAL_COLON_PATH,
                "op-v1-match-json",
                NO_HEADERS,
                Some(json!(1)),
            ),
            (REVEAL_SLASH_PATH, "op-v1-stale-hdr", IF_MATCH_99, None),
            (
                REVEAL_COLON_PATH,
                "op-v1-stale-json",
                NO_HEADERS,
                Some(json!(99)),
            ),
            (
                REVEAL_SLASH_PATH,
                "op-v1-stale-both",
                IF_MATCH_99,
                Some(json!(99)),
            ),
        ],
        (403, codes::AUTHZ_DENIED),
    );
    assert_refused_cases(
        &runtime,
        None,
        &[
            (REVEAL_SLASH_PATH, "anon-v1-match", IF_MATCH_1, None),
            (REVEAL_COLON_PATH, "anon-v1-stale", IF_MATCH_99, None),
        ],
        (403, codes::AUTHZ_DENIED),
    );
    drop(runtime);

    cell.put_vault(UPDATED_BALANCE, DEFAULT_LOCAL_CLOCK_MS.saturating_add(20));
    let runtime = cell.open_runtime();
    assert_refused_cases(
        &runtime,
        Some(&op),
        &[
            (REVEAL_SLASH_PATH, "op-v2-stale-hdr", IF_MATCH_1, None),
            (
                REVEAL_COLON_PATH,
                "op-v2-stale-json",
                NO_HEADERS,
                Some(json!(1)),
            ),
            (REVEAL_SLASH_PATH, "op-v2-match-hdr", IF_MATCH_2, None),
        ],
        (403, codes::AUTHZ_DENIED),
    );
    assert!(cell.reveal_receipt_keys().is_empty());
}
