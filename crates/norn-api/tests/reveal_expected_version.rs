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
const PATHS: [&str; 2] = [REVEAL_SLASH_PATH, REVEAL_COLON_PATH];
const INITIAL_BALANCE: i64 = 743;
const UPDATED_BALANCE: i64 = 619;
type Headers<'a> = &'a [(&'a str, &'a str)];
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NO_HEADERS: Headers<'static> = &[];
const IF_MATCH_1: Headers<'static> = &[("If-Match", "\"1\"")];
const IF_MATCH_2: Headers<'static> = &[("If-Match", "\"2\"")];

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
    fn seeded() -> Test<Self> {
        let dir = tempfile::tempdir()?;
        let cell = Self {
            db_path: dir.path().join("vault.sqlite"),
            scope: demo_scope(),
            _dir: dir,
        };
        let docs = serde_json::from_str::<Vec<Box<RawValue>>>(include_str!(
            "fixtures/v2_confidential_treasury.json"
        ))?;
        drop(cell.runtime(&docs)?);
        cell.put_vault(INITIAL_BALANCE, 10)?;
        Ok(cell)
    }

    fn engine(&self) -> Test<NativeEngine> {
        Ok(NativeEngine::open(&self.db_path, StoreOptions::default())?)
    }

    fn reopen_store(&self) -> Test<HostStore<NativeEngine>> {
        let engine = self.engine()?;
        let active = HostStore::read_active_definitions(&engine)?
            .ok_or("missing provisioned definitions")?;
        let retained = norn_api::kernel_set::retained_artifacts(&active.canonical_set)?;
        let model = norn_api::kernel_set::serving_model_installed(&retained, &active.model_hash)?;
        Ok(HostStore::from_engine(engine, model)?)
    }

    fn put_vault(&self, balance: i64, tick: u64) -> Test {
        let rows = vec![put_row(
            "treasury.Vault",
            "v1",
            [("label", "main".into()), ("balance", balance.into())],
        )];
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        drop(commit_owned(
            self.reopen_store()?,
            &writes(self.scope.key(), time, rows),
        )?);
        Ok(())
    }

    fn runtime(&self, app_artifacts: &[Box<RawValue>]) -> Test<CellRuntime<NativeEngine>> {
        CellRuntime::open_engine(
            self.engine()?,
            self.scope.clone(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks {
                base_artifacts: &[],
                app_artifacts,
            },
            None,
        )
        .map_err(|error| format!("{error:?}").into())
    }

    fn assert_reveal_keys(&self, keys: &[&str]) -> Test {
        let stored: BTreeSet<_> = self
            .reopen_store()?
            .read()
            .receipts_after(0, 256)?
            .into_iter()
            .filter_map(|receipt| receipt.body.idempotency_key)
            .filter(|key| key.starts_with("reveal:"))
            .collect();
        let wanted = keys
            .iter()
            .map(|key| format!("reveal:auditor@demo:{key}"))
            .collect::<BTreeSet<_>>();
        assert_eq!(stored, wanted);
        Ok(())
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

fn reveal_body(key: &str, version: Option<u64>) -> String {
    let mut body = serde_json::Map::from_iter([
        ("property".to_owned(), json!("balance")),
        ("purpose".to_owned(), json!("audit")),
        ("idempotencyKey".to_owned(), json!(key)),
    ]);
    if let Some(version) = version {
        body.insert("expectedVersion".to_owned(), json!(version));
    }
    Value::Object(body).to_string()
}

fn expect_json(resp: &HttpResponse, status: u16) -> Test<Value> {
    assert_eq!(resp.status, status, "unexpected response: {}", resp.body);
    Ok(serde_json::from_str(&resp.body)?)
}

#[test]
fn search_batch_matches_governed_reads_and_rejects_invalid_requests() -> Test {
    use norn_api::live::LiveCell as _;
    let cell = VaultCell::seeded()?;
    let runtime = cell.runtime(&[])?;
    let mut reader = operator();
    reader.roles.push("viewer".to_owned());
    let verified = reader.clone().attested();
    let denied = LocalActor::new("other@demo", vec!["viewer".to_owned()]).attested();
    let project = |actor: &LocalActor, query: &str, body: &str| {
        let request = HttpRequest {
            method: "POST".to_owned(),
            path: "/v2/search/projections".to_owned(),
            query: query.to_owned(),
            body: body.to_owned(),
            ..HttpRequest::default()
        };
        runtime
            .project_batch(&request, Some(actor))
            .unwrap_or_else(|error| HttpResponse::refusal(&error))
    };
    let keys = r#"[["treasury.Vault","v1"],["treasury.Vault","missing"]]"#;
    let batch = expect_json(&project(&verified, DEMO_QUERY, keys), 200)?;
    let rules = runtime.rules();
    assert_eq!(
        batch.pointer("/0"),
        Some(&json!([
            runtime.head_commit_seq(),
            rules.model,
            rules.policy
        ]))
    );
    let single = expect_json(
        &dispatch(
            &runtime,
            "GET",
            VAULT_OBJECT_PATH,
            Some(&verified),
            NO_HEADERS,
            "",
        ),
        200,
    )?;
    assert_eq!(single.pointer("/values/balance"), Some(&Value::Null));
    assert_eq!(
        single.pointer("/masked/balance/revealable"),
        Some(&json!(false))
    );
    assert_eq!(batch.pointer("/1"), Some(&json!([single, null])));
    let hidden = expect_json(&project(&denied, DEMO_QUERY, keys), 200)?;
    assert_eq!(hidden.pointer("/1"), Some(&json!([null, null])));
    assert_eq!(project(&reader, DEMO_QUERY, keys).status, 403);
    assert_eq!(
        project(&operator().attested(), DEMO_QUERY, keys).status,
        403
    );
    assert_eq!(
        project(&verified, "orgId=org_demo&environmentId=other", keys).status,
        403
    );
    assert_eq!(project(&verified, DEMO_QUERY, "[]").status, 400);
    let many = serde_json::to_string([("treasury.Vault", "v1"); 65].as_slice())?;
    assert_eq!(project(&verified, DEMO_QUERY, &many).status, 400);
    Ok(())
}

fn assert_revealed(
    runtime: &CellRuntime<NativeEngine>,
    path: &str,
    headers: Headers<'_>,
    body: &str,
    expected: (i64, u64, bool),
) -> Test<(u64, String)> {
    let (value, version, replayed) = expected;
    let before = runtime.head_commit_seq().ok_or("missing head")?;
    let actor = auditor();
    let resp = dispatch(runtime, "POST", path, Some(&actor), headers, body);
    let doc = expect_json(&resp, 200)?;
    assert_eq!(doc.get("value"), Some(&json!(value)));
    let receipt = doc.get("receipt").ok_or("no receipt")?;
    for (name, expected) in [
        ("actor", json!(actor.user_id)),
        ("objectType", json!("treasury.Vault")),
        ("id", json!("v1")),
        ("property", json!("balance")),
        ("version", json!(version)),
        ("markings", json!(["treasury.balance"])),
        ("replayed", json!(replayed)),
    ] {
        assert_eq!(receipt.get(name), Some(&expected), "{name}");
    }
    let head = if replayed {
        before
    } else {
        before.saturating_add(1)
    };
    assert_eq!(runtime.head_commit_seq(), Some(head));
    let seq = receipt
        .get("commitSeq")
        .and_then(Value::as_u64)
        .ok_or("missing commit sequence")?;
    let hash = receipt
        .get("receiptHash")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or("missing receipt hash")?;
    Ok((seq, hash.to_owned()))
}

fn assert_refused(
    runtime: &CellRuntime<NativeEngine>,
    path: &str,
    actor: Option<&LocalActor>,
    headers: Headers<'_>,
    body: &str,
    expected: (u16, &str),
) -> Test {
    let (status, code) = expected;
    let before = runtime.head_commit_seq().ok_or("missing head")?;
    let resp = dispatch(runtime, "POST", path, actor, headers, body);
    let doc = expect_json(&resp, status)?;
    assert_eq!(doc.get("code").and_then(Value::as_str), Some(code));
    if status == 412 {
        assert_eq!(doc.get("category"), Some(&json!("precondition")));
    }
    for field in ["value", "receipt", "version", "currentVersion"] {
        assert!(doc.get(field).is_none(), "unexpected {field}");
    }
    for balance in [INITIAL_BALANCE, UPDATED_BALANCE] {
        assert!(!resp.body.contains(&balance.to_string()));
    }
    assert_eq!(runtime.head_commit_seq(), Some(before));
    Ok(())
}

#[test]
fn reveal_accepts_current_version_replay_and_headerless_requests() -> Test {
    let cell = VaultCell::seeded()?;
    let runtime = cell.runtime(&[])?;
    for (actor, allowed) in [(operator(), false), (auditor(), true)] {
        let doc = expect_json(
            &dispatch(
                &runtime,
                "GET",
                VAULT_OBJECT_PATH,
                Some(&actor),
                NO_HEADERS,
                "",
            ),
            200,
        )?;
        assert_eq!(doc.get("version"), Some(&json!(1)));
        assert_eq!(doc.pointer("/values/balance"), Some(&Value::Null));
        assert_eq!(
            doc.pointer("/masked/balance/revealable"),
            Some(&json!(allowed))
        );
    }
    for (key, headers, version) in [
        ("header", IF_MATCH_1, None),
        ("body", NO_HEADERS, Some(1)),
        ("both", IF_MATCH_1, Some(1)),
        ("legacy", NO_HEADERS, None),
    ] {
        let first = assert_revealed(
            &runtime,
            REVEAL_SLASH_PATH,
            headers,
            &reveal_body(key, version),
            (INITIAL_BALANCE, 1, false),
        )?;
        for (retry_headers, retry_version) in [
            (IF_MATCH_1, None),
            (NO_HEADERS, Some(1)),
            (IF_MATCH_1, Some(1)),
            (NO_HEADERS, None),
        ] {
            let again = assert_revealed(
                &runtime,
                REVEAL_COLON_PATH,
                retry_headers,
                &reveal_body(key, retry_version),
                (INITIAL_BALANCE, 1, true),
            )?;
            assert_eq!(again, first);
        }
    }
    drop(runtime);
    cell.assert_reveal_keys(&["header", "body", "both", "legacy"])
}

#[test]
fn reveal_refuses_malformed_duplicate_and_disagreeing_pins() -> Test {
    let cell = VaultCell::seeded()?;
    let runtime = cell.runtime(&[])?;
    let actor = auditor();
    for path in PATHS {
        let invalid = |headers: Headers<'_>, body: &str| {
            assert_refused(
                &runtime,
                path,
                Some(&actor),
                headers,
                body,
                (400, codes::INVALID_REQUEST),
            )
        };
        let body = reveal_body("malformed", None);
        for tag in [
            "W/\"1\"",
            "*",
            "1",
            "\"0\"",
            "\"01\"",
            "\"-1\"",
            "\"+1\"",
            "\"abc\"",
            "\"\"",
            "",
            "\"1\", \"2\"",
            "\"18446744073709551616\"",
        ] {
            invalid(&[("If-Match", tag)], &body)?;
        }
        for pin in [
            "null",
            "0",
            "-1",
            "\"1\"",
            "1.5",
            "true",
            "1, \"expectedVersion\":1",
            "18446744073709551616",
        ] {
            let invalid_body = format!(
                r#"{{"property":"balance","idempotencyKey":"invalid","expectedVersion":{pin}}}"#
            );
            invalid(NO_HEADERS, &invalid_body)?;
        }
        for tag in ["\"1\"", "\"2\""] {
            invalid(&[("If-Match", "\"1\""), ("if-match", tag)], &body)?;
        }
        invalid(IF_MATCH_1, &reveal_body("disagree", Some(2)))?;
        invalid(IF_MATCH_2, &reveal_body("disagree", Some(1)))?;
    }
    drop(runtime);
    cell.assert_reveal_keys(&[])
}

#[test]
fn stale_version_is_checked_before_receipt_replay_even_after_reopening() -> Test {
    let cell = VaultCell::seeded()?;
    let actor = auditor();
    let runtime = cell.runtime(&[])?;
    let stale = (412, codes::OBJECT_VERSION_MISMATCH);
    for path in PATHS {
        assert_refused(
            &runtime,
            path,
            Some(&actor),
            IF_MATCH_2,
            &reveal_body("future", None),
            stale,
        )?;
    }
    assert_revealed(
        &runtime,
        REVEAL_SLASH_PATH,
        IF_MATCH_1,
        &reveal_body("first", None),
        (INITIAL_BALANCE, 1, false),
    )?;
    drop(runtime);
    cell.put_vault(UPDATED_BALANCE, 20)?;
    let runtime = cell.runtime(&[])?;
    for path in PATHS {
        for (headers, version) in [
            (IF_MATCH_1, None),
            (NO_HEADERS, Some(1)),
            (IF_MATCH_1, Some(1)),
        ] {
            for key in ["second", "first"] {
                assert_refused(
                    &runtime,
                    path,
                    Some(&actor),
                    headers,
                    &reveal_body(key, version),
                    stale,
                )?;
            }
        }
        assert_refused(
            &runtime,
            path,
            Some(&actor),
            IF_MATCH_2,
            &reveal_body("first", Some(2)),
            (409, "reveal.idempotency_conflict"),
        )?;
    }
    let first = assert_revealed(
        &runtime,
        REVEAL_SLASH_PATH,
        IF_MATCH_2,
        &reveal_body("second", Some(2)),
        (UPDATED_BALANCE, 2, false),
    )?;
    drop(runtime);
    let reopened = cell.runtime(&[])?;
    let again = assert_revealed(
        &reopened,
        REVEAL_COLON_PATH,
        NO_HEADERS,
        &reveal_body("second", Some(2)),
        (UPDATED_BALANCE, 2, true),
    )?;
    assert_eq!(first, again);
    drop(reopened);
    let receipt = cell
        .reopen_store()?
        .read()
        .receipt_at(first.0)?
        .ok_or("missing persisted reveal")?;
    assert_eq!(receipt.hash, first.1);
    cell.assert_reveal_keys(&["first", "second"])
}

#[test]
fn version_checks_never_disclose_the_state_of_an_inaccessible_row_or_field() -> Test {
    let cell = VaultCell::seeded()?;
    let op = operator();
    let aud = auditor();
    for current in [1, 2] {
        if current == 2 {
            cell.put_vault(UPDATED_BALANCE, 20)?;
        }
        let runtime = cell.runtime(&[])?;
        for path in PATHS {
            for (headers, version) in [
                (NO_HEADERS, None),
                (IF_MATCH_1, None),
                (NO_HEADERS, Some(2)),
                (IF_MATCH_2, Some(2)),
            ] {
                let body = reveal_body("denied", version);
                for actor in [None, Some(&op)] {
                    assert_refused(
                        &runtime,
                        path,
                        actor,
                        headers,
                        &body,
                        (403, codes::AUTHZ_DENIED),
                    )?;
                }
                let absent = (404, codes::OBJECT_NOT_FOUND);
                assert_refused(
                    &runtime,
                    &path.replace(
                        "/v1/objects/treasury.Vault/v1",
                        "/v1/objects/treasury.Vault/missing",
                    ),
                    Some(&aud),
                    headers,
                    &body,
                    absent,
                )?;
                assert_refused(
                    &runtime,
                    path,
                    Some(&aud),
                    headers,
                    &body.replace("balance", "label"),
                    absent,
                )?;
            }
        }
    }
    cell.assert_reveal_keys(&[])
}
