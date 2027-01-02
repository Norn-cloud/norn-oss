use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::carried_markings::{declared_markings, held_markings};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::query_support::governed::{Governed, commit_owned};
use crate::store_answers::{STEPS, faulty};
use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::refusal::codes;
use norn_api::runtime::{
    CellRuntime, DEFAULT_LOCAL_CLOCK_MS, DISCLOSURE_AUTHORITY_HEADER, HttpRequest, HttpResponse,
    LocalCellPacks, MAX_PROJECTION_KEYS,
};
use norn_api::scope::CellScope;
use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine,
};
use norn_cell::{HostStore, MAIN_WORLD, MarkingReveal, RefusedAcceptance, StoreOptions};
use norn_ir::RuntimeValue;
use norn_kernel::LogicalTime;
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
        let cell = Self::provisioned(include_str!("fixtures/v2_confidential_treasury.json"))?;
        cell.put_vault(INITIAL_BALANCE, 10)?;
        Ok(cell)
    }

    fn with_private_note() -> Test<Self> {
        let mut docs =
            serde_json::from_str::<Value>(include_str!("fixtures/v2_confidential_treasury.json"))?;
        let note = json!({"id": "note", "type": {"kind": "text"}, "markings": ["treasury.note"]});
        let marking = json!({
            "id": "treasury.note", "label": "Note", "severity": "high",
            "category": "treasury", "mask": {"kind": "null"}
        });
        for doc in docs.as_array_mut().ok_or("documents")? {
            match doc.get("artifactId").and_then(Value::as_str) {
                Some("treasury.markings.entity") => doc
                    .pointer_mut("/payload/markings")
                    .and_then(Value::as_array_mut)
                    .ok_or("markings")?
                    .push(marking.clone()),
                Some("treasury.Vault.entity") => {
                    let properties = doc
                        .pointer_mut("/payload/objectType/properties")
                        .and_then(Value::as_array_mut)
                        .ok_or("properties")?;
                    for property in properties.iter_mut().filter_map(Value::as_object_mut) {
                        if property.get("id") == Some(&json!("balance")) {
                            let _absent = property
                                .insert("constraints".to_owned(), json!({"nullable": true}));
                        }
                    }
                    properties.push(note.clone());
                    let _absent = doc
                        .pointer_mut("/payload/extensions/norn.v2~11.0.0/object/properties")
                        .and_then(Value::as_object_mut)
                        .ok_or("declared properties")?
                        .insert(
                            "note".to_owned(),
                            json!({
                                "type": {"kind": "text", "maxBytes": 32},
                                "markings": ["treasury.note"]
                            }),
                        );
                }
                _ => {}
            }
        }
        let cell = Self::provisioned(&docs.to_string())?;
        cell.put_noted_vault("main", INITIAL_BALANCE.into(), "first", 10)?;
        Ok(cell)
    }

    fn put_noted_vault(&self, label: &str, balance: RuntimeValue, note: &str, tick: u64) -> Test {
        self.put_values(
            [
                ("label", label.into()),
                ("balance", balance),
                ("note", note.into()),
            ],
            tick,
        )
    }

    fn reveals(&self) -> Test<Vec<MarkingReveal>> {
        Ok(self
            .reopen_store()?
            .read()
            .ledger(1)?
            .iter()
            .filter_map(|entry| MarkingReveal::from_ledger_event(&entry.event))
            .collect())
    }

    fn last_commit_ms(&self) -> Test<Option<u64>> {
        let receipts = self.reopen_store()?.read().receipts_after(0, 256)?;
        Ok(receipts.last().map(|receipt| receipt.body.logical_time))
    }

    fn reveal_entries(&self) -> Test<usize> {
        Ok(self.reveals()?.len())
    }

    fn put_reveal(&self, reveal: &MarkingReveal, key: &str) -> Test {
        let mut cell = Governed::new(self.reopen_store()?, self.scope.key(), |command| {
            command.payload.clone()
        })?;
        cell.advance_to(LogicalTime::from_millis(
            DEFAULT_LOCAL_CLOCK_MS.saturating_add(15),
        ));
        let _outcome = cell.record_privacy_event(
            &format!("reveal:{}:{key}", reveal.actor),
            reveal.ledger_event()?,
        )?;
        Ok(())
    }

    fn provisioned(documents: &str) -> Test<Self> {
        let dir = tempfile::tempdir()?;
        let cell = Self {
            db_path: dir.path().join("vault.sqlite"),
            scope: demo_scope(),
            _dir: dir,
        };
        let docs = serde_json::from_str::<Vec<Box<RawValue>>>(documents)?;
        drop(cell.runtime(&docs)?);
        Ok(cell)
    }

    fn settled(self) -> Test<Self> {
        let _truncated = self
            .runtime(&[])?
            .checkpoint_wal_truncate()
            .map_err(|refusal| refusal.explanation)?;
        Ok(self)
    }

    fn copied(&self) -> Test<Self> {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("vault.sqlite");
        let _bytes = std::fs::copy(&self.db_path, &db_path)?;
        Ok(Self {
            db_path,
            scope: demo_scope(),
            _dir: dir,
        })
    }

    fn engine(&self) -> Test<NativeEngine> {
        Ok(NativeEngine::open_unsynced(
            &self.db_path,
            StoreOptions::default(),
        )?)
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
        self.put_values(
            [("label", "main".into()), ("balance", balance.into())],
            tick,
        )
    }

    fn put_values<const N: usize>(
        &self,
        values: [(&'static str, RuntimeValue); N],
        tick: u64,
    ) -> Test {
        self.put_record(("treasury.Vault", "v1"), values, tick)
    }

    fn put_record<const N: usize>(
        &self,
        (object_type, key): (&str, &str),
        values: [(&'static str, RuntimeValue); N],
        tick: u64,
    ) -> Test {
        let rows = vec![put_row(object_type, key, values)];
        let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
        drop(commit_owned(
            self.reopen_store()?,
            &writes(self.scope.key(), time, rows),
        )?);
        Ok(())
    }

    fn runtime(&self, app_artifacts: &[Box<RawValue>]) -> Test<CellRuntime<NativeEngine>> {
        self.runtime_on(self.engine()?, app_artifacts)
    }

    fn runtime_on<E: SqlEngine>(
        &self,
        engine: E,
        app_artifacts: &[Box<RawValue>],
    ) -> Test<CellRuntime<E>> {
        CellRuntime::open_engine(
            engine,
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
            .filter(|key| key.starts_with("reveal:") && !key.starts_with("reveal::"))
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

fn dispatch<E: SqlEngine>(
    runtime: &CellRuntime<E>,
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
    let sent = project(&verified, DEMO_QUERY, keys);
    let batch = expect_json(&sent, 200)?;
    let authority = |answer: HttpResponse| {
        answer
            .header(DISCLOSURE_AUTHORITY_HEADER)
            .map(str::to_owned)
    };
    let admitted = |runtime: &CellRuntime<NativeEngine>, actor: &LocalActor| {
        authority(
            runtime
                .admission(Some(actor))
                .unwrap_or_else(|error| HttpResponse::refusal(&error)),
        )
    };
    let named = admitted(&runtime, &verified);
    assert!(named.is_some());
    assert_eq!(authority(sent), named);
    assert_eq!(admitted(&runtime, &verified), named);
    assert_eq!(admitted(&runtime, &reader), None);
    let mut promoted = verified.clone();
    promoted.roles.push("member".to_owned());
    for other in [&denied, &promoted] {
        let other = admitted(&runtime, other);
        assert!(other.is_some());
        assert_ne!(other, named);
    }
    let reopened = admitted(&cell.runtime(&[])?, &verified);
    assert!(reopened.is_some());
    assert_ne!(reopened, named);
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
    let many = vec![("treasury.Vault", "v1"); MAX_PROJECTION_KEYS.saturating_add(1)];
    let many = serde_json::to_string(&many)?;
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
    assert_eq!(runtime.head_commit_seq(), Some(before.saturating_add(1)));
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
fn a_new_key_checks_the_version_and_a_used_key_returns_the_first_value() -> Test {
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
    let original = assert_revealed(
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
            assert_refused(
                &runtime,
                path,
                Some(&actor),
                headers,
                &reveal_body("second", version),
                stale,
            )?;
            let again = assert_revealed(
                &runtime,
                path,
                headers,
                &reveal_body("first", version),
                (INITIAL_BALANCE, 1, true),
            )?;
            assert_eq!(again, original);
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

fn first_answer_is_kept(changes: &[i64], repeats: usize, untimed: bool) -> Test {
    let cell = VaultCell::with_private_note()?;
    let runtime = cell.runtime(&[])?;
    let body = reveal_body("kept", None);
    let ask = |runtime: &CellRuntime<NativeEngine>, replayed: bool| {
        assert_revealed(
            runtime,
            REVEAL_SLASH_PATH,
            NO_HEADERS,
            &body,
            (INITIAL_BALANCE, 1, replayed),
        )
    };
    let now = runtime.advance_clock_to(DEFAULT_LOCAL_CLOCK_MS.saturating_add(15));
    let mut times = vec![(!untimed).then_some(now)];
    let mut first = if untimed {
        drop(runtime);
        let reveal = MarkingReveal {
            object_type: "treasury.Vault".to_owned(),
            key: "v1".to_owned(),
            property: "balance".to_owned(),
            version: 1,
            markings: vec!["treasury.balance".to_owned()],
            actor: auditor().user_id,
            purpose: "audit".to_owned(),
            revealed_at: None,
        };
        cell.put_reveal(&reveal, "kept")?;
        None
    } else {
        let first = ask(&runtime, false)?;
        drop(runtime);
        assert_eq!(cell.last_commit_ms()?, Some(now));
        Some(first)
    };
    for (tick, change) in (20_u64..).zip(changes) {
        let (label, balance, note) = match change {
            0 => ("side", INITIAL_BALANCE.into(), "first"),
            1 => ("main", UPDATED_BALANCE.into(), "first"),
            2 => ("main", INITIAL_BALANCE.into(), "second"),
            _ => ("main", RuntimeValue::Null, "first"),
        };
        cell.put_noted_vault(label, balance, note, tick)?;
    }
    for count in 1..=repeats {
        let runtime = cell.runtime(&[])?;
        let now = runtime.advance_clock(100);
        let repeated = ask(&runtime, true)?;
        assert_eq!(*first.get_or_insert_with(|| repeated.clone()), repeated);
        drop(runtime);
        assert_eq!(cell.last_commit_ms()?, Some(now));
        times.push(Some(now));
        assert_eq!(cell.reveal_entries()?, count.saturating_add(1));
    }
    let kept: Vec<_> = cell
        .reveals()?
        .iter()
        .map(|entry| entry.revealed_at)
        .collect();
    assert_eq!(kept, times);
    let runtime = cell.runtime(&[])?;
    let demoted = LocalActor::new(auditor().user_id, vec!["operator".to_owned()]);
    assert_refused(
        &runtime,
        REVEAL_SLASH_PATH,
        Some(&demoted),
        NO_HEADERS,
        &body,
        (403, codes::AUTHZ_DENIED),
    )?;
    drop(runtime);
    assert_eq!(cell.reveal_entries()?, repeats.saturating_add(1));
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn a_repeated_reveal_gives_the_first_answer_after_any_later_change(tc: hegel::TestCase) {
    let changes = tc.draw(
        gs::vecs(gs::integers::<i64>().min_value(0).max_value(3))
            .min_size(0)
            .max_size(4),
    );
    let repeats = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    let untimed = tc.draw(gs::booleans());
    assert_eq!(
        first_answer_is_kept(&changes, repeats, untimed).map_err(|error| error.to_string()),
        Ok(())
    );
}

const REVIEWER: &str = "rita@demo";
const LARGEST_AMOUNT: i64 = 1_000;
const REVIEW_OPENED: &str = include_str!("fixtures/review_opened.json");
const TRUSTED: usize = 4;

fn scanned(object_type: &str, amount: Option<i64>) -> RuntimeValue {
    let claim = |id: &str, predicate: &str, value: Value| {
        json!({
            "subjectType": object_type, "subjectId": "e1", "claimId": id,
            "predicate": predicate, "value": value,
            "sourceRef": {"system": "scanner", "record": "page-1"},
            "confidenceBps": 7800, "evidenceDigest": "page",
            "occurredOn": "2026-03-01T10:00:00Z", "recordedAt": "2026-03-01T10:02:00Z"
        })
    };
    let mut claims = vec![claim("ref", "reference", json!("p"))];
    claims.extend(amount.map(|amount| claim("amount", "amount_minor", json!(amount))));
    json!({ "claims": claims }).to_string().into()
}

struct ReviewDesk {
    cell: VaultCell,
    amount: Option<i64>,
    version: u64,
}

impl ReviewDesk {
    fn new() -> Test<Self> {
        Self::with(REVIEW_OPENED)
    }

    fn with(documents: &str) -> Test<Self> {
        let cell = VaultCell::provisioned(documents)?;
        for object_type in ["sample.Held", "sample.Payment"] {
            cell.put_record((object_type, "p"), [("allocated", 0_i64.into())], 10)?;
        }
        let mut desk = Self {
            cell,
            amount: None,
            version: 0,
        };
        desk.put_evidence(Some(700), 11)?;
        Ok(desk)
    }

    fn put_evidence(&mut self, amount: Option<i64>, tick: u64) -> Test {
        for object_type in ["sample.Scan", "sample.Page"] {
            let graph = scanned(object_type, amount);
            self.cell
                .put_record((object_type, "e1"), [("graph", graph)], tick)?;
        }
        self.amount = amount;
        self.version = self
            .cell
            .reopen_store()?
            .read()
            .version(MAIN_WORLD, "sample.Scan", "e1")?;
        Ok(())
    }

    fn acceptable(&self) -> bool {
        self.amount.is_some_and(|amount| amount <= LARGEST_AMOUNT)
    }

    fn send<E: SqlEngine>(
        &self,
        runtime: &CellRuntime<E>,
        reader: (bool, &str),
        step: (&str, Option<&str>),
    ) -> Test<HttpResponse> {
        let definitions = runtime
            .active_definitions_version()
            .map_err(|refusal| refusal.message)?;
        Ok(self.send_at(runtime, definitions, reader, step))
    }

    fn send_at<E: SqlEngine>(
        &self,
        runtime: &CellRuntime<E>,
        definitions: Option<u64>,
        (marked, role): (bool, &str),
        (verb, acceptance): (&str, Option<&str>),
    ) -> HttpResponse {
        let (action, evidence) = if marked {
            ("sample.from_scan", "sample.Scan")
        } else {
            ("sample.from_page", "sample.Page")
        };
        let mut body = json!({
            "definitionsVersion": definitions,
            "evidence": {"objectType": evidence, "key": "e1", "version": self.version},
        });
        if let (Some(code), Some(fields)) = (acceptance, body.as_object_mut()) {
            fields.insert("acceptance".to_owned(), json!(code));
        }
        dispatch(
            runtime,
            "POST",
            &format!("/v2/actions/{action}/{verb}"),
            Some(&LocalActor::new(
                REVIEWER,
                vec![role.to_owned(), "member".to_owned()],
            )),
            NO_HEADERS,
            &body.to_string(),
        )
    }

    fn entry(&self, revealed_at: Option<u64>) -> MarkingReveal {
        MarkingReveal {
            object_type: "sample.Scan".to_owned(),
            key: "e1".to_owned(),
            property: "graph".to_owned(),
            version: self.version,
            markings: vec!["sample.restricted".to_owned()],
            actor: REVIEWER.to_owned(),
            purpose: "Opened the review of sample.from_scan".to_owned(),
            revealed_at,
        }
    }

    fn opened_in(&self, entries: &[MarkingReveal]) -> bool {
        entries
            .iter()
            .any(|entry| *entry == self.entry(entry.revealed_at))
    }

    fn hidden(&self, opened: bool, runtime: &CellRuntime<NativeEngine>) -> Test<String> {
        let answer = self.send(runtime, (true, "reviewer"), ("review", None))?;
        let mut answer = expect_json(&answer, 200)?;
        let code = answer
            .as_object_mut()
            .and_then(|fields| fields.remove("acceptance"))
            .and_then(|code| code.as_str().map(str::to_owned))
            .ok_or("no acceptance")?;
        let definitions = runtime
            .active_definitions_version()
            .map_err(|refusal| refusal.message)?;
        assert_eq!(
            answer,
            json!({
                "ok": true,
                "definitionsVersion": definitions,
                "evidence": {"objectType": "sample.Scan", "key": "e1", "version": self.version},
                "protected": {"property": "graph", "opened": opened},
                "finding": null,
            })
        );
        Ok(code)
    }

    fn copied(&self) -> Test<Self> {
        Ok(Self {
            cell: self.cell.copied()?,
            ..*self
        })
    }

    fn recorded_opened(&self) -> Test<Value> {
        let recorded = norn_cell::recorded_sights(&self.cell.engine()?)?;
        let [(_, _, body)] = recorded.as_slice() else {
            return Err("one acceptance is recorded".into());
        };
        let body: Value = serde_json::from_str(body)?;
        body.pointer("/$review/opened/graph")
            .cloned()
            .ok_or_else(|| "the record doesn't say what was opened".into())
    }
}

#[derive(Debug, Clone, Copy)]
enum ReviewStep {
    Change(Option<i64>),
    Show { marked: bool, cleared: bool },
    Open { marked: bool, cleared: bool },
    OpenUnrecorded,
}

fn opened_reviews_are_recorded(steps: &[ReviewStep], changed: Option<i64>) -> Test {
    let mut desk = ReviewDesk::new()?;
    let mut expected: Vec<MarkingReveal> = Vec::new();
    let mut code_bytes = None;
    let role = |cleared| if cleared { "reviewer" } else { "clerk" };
    for (tick, step) in (20_u64..).zip(steps) {
        let opened = desk.opened_in(&expected);
        match *step {
            ReviewStep::Change(amount) => desk.put_evidence(amount, tick)?,
            ReviewStep::Show {
                marked: true,
                cleared: true,
            } => {
                let code = desk.hidden(opened, &desk.cell.runtime(&[])?)?;
                assert_eq!(*code_bytes.get_or_insert(code.len()), code.len());
            }
            ReviewStep::Show { marked, cleared } | ReviewStep::Open { marked, cleared } => {
                let verb = if matches!(step, ReviewStep::Show { .. }) {
                    "review"
                } else {
                    "open-review"
                };
                let runtime = desk.cell.runtime(&[])?;
                let now = runtime.advance_clock_to(DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick));
                let answer = desk.send(&runtime, (marked, role(cleared)), (verb, None))?;
                let shown = cleared || !marked;
                assert_eq!(answer.status == 200, shown, "{}", answer.body);
                let amount = desk.amount.map(|amount| amount.to_string());
                if let Some(amount) = amount.filter(|_| desk.acceptable() || !shown) {
                    assert_eq!(answer.body.contains(&amount), shown, "{}", answer.body);
                }
                if marked && cleared {
                    expected.push(desk.entry(Some(now)));
                    assert_eq!(desk.cell.last_commit_ms()?, Some(now));
                }
            }
            ReviewStep::OpenUnrecorded => {
                let faults = FaultSwitch::default();
                let engine = FaultEngine::new(desk.cell.engine()?, faults.clone());
                let runtime = desk.cell.runtime_on(engine, &[])?;
                faults.arm(EngineFault {
                    kind: EngineFaultKind::Io,
                    transaction: 0,
                    at_statement: 0,
                });
                let answer = desk.send(&runtime, (true, "reviewer"), ("open-review", None))?;
                assert!(faults.disarm());
                assert_eq!(answer.status, 503, "{}", answer.body);
                assert!(answer.body.contains("action.save_unconfirmed"));
                assert!(!answer.body.contains("claims"));
            }
        }
        assert_eq!(desk.cell.reveals()?, expected);
    }
    let opened = desk.opened_in(&expected);
    let runtime = desk.cell.runtime(&[])?;
    let now = runtime.advance_clock_to(DEFAULT_LOCAL_CLOCK_MS.saturating_add(90));
    let code = desk.hidden(opened, &runtime)?;
    let accept = |desk: &ReviewDesk, code: &str| -> Test<Value> {
        let answer = desk.send(&runtime, (true, "reviewer"), ("accept-review", Some(code)))?;
        expect_json(&answer, 200)
    };
    let answer = accept(&desk, &code)?;
    if desk.acceptable() {
        assert_eq!(answer.get("ok"), Some(&json!(true)), "{answer}");
        assert_eq!(desk.recorded_opened()?, json!(u8::from(opened)));
        let accepted = desk.version;
        desk.put_evidence(changed, 100)?;
        desk.version = accepted;
        assert_eq!(accept(&desk, &code)?, answer);
    } else {
        let refused = json!({
            "ok": false,
            "finding": "staleEvidence",
            "message": "The evidence changed. Review it again.",
        });
        assert_eq!(answer, refused);
        assert_eq!(desk.cell.last_commit_ms()?, Some(now));
        assert_eq!(accept(&desk, &code)?, refused);
        let fresh = desk.hidden(opened, &runtime)?;
        assert_eq!(accept(&desk, &fresh)?, refused);
        let before = desk.version;
        desk.put_evidence(None, 100)?;
        let _now = runtime.advance_clock(100);
        assert_eq!(accept(&desk, &code)?, refused);
        assert_eq!(accept(&desk, &code)?, refused);
        let entry = |version| {
            RefusedAcceptance {
                action_id: "sample.from_scan".to_owned(),
                object_type: "sample.Scan".to_owned(),
                key: "e1".to_owned(),
                version,
                actor: REVIEWER.to_owned(),
            }
            .ledger_event()
        };
        let expected = [before, before, desk.version]
            .into_iter()
            .map(entry)
            .collect::<Result<Vec<_>, _>>()?;
        let ledger = desk.cell.reopen_store()?.read().ledger(1)?;
        let entries: Vec<_> = ledger
            .into_iter()
            .map(|found| found.event)
            .filter(|event| {
                event.get("type").and_then(RuntimeValue::as_str)
                    == Some("review.acceptance_refused")
            })
            .collect();
        assert_eq!(entries, expected);
    }
    assert_eq!(desk.cell.reveals()?, expected);
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn review_evidence_is_shown_only_with_a_recorded_opening(tc: hegel::TestCase) {
    let steps: Vec<_> = (0..tc.draw(gs::integers::<u8>().max_value(6)))
        .map(|_| {
            let (marked, cleared) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
            match tc.draw(gs::integers::<u8>().max_value(3)) {
                0 => ReviewStep::Change(
                    tc.draw(gs::booleans())
                        .then(|| tc.draw(gs::integers::<i64>().min_value(701).max_value(1_400))),
                ),
                1 => ReviewStep::Show { marked, cleared },
                2 => ReviewStep::Open { marked, cleared },
                _ => ReviewStep::OpenUnrecorded,
            }
        })
        .collect();
    let changed = tc
        .draw(gs::booleans())
        .then(|| tc.draw(gs::integers::<i64>().min_value(100).max_value(1_400)));
    assert_eq!(
        opened_reviews_are_recorded(&steps, changed).map_err(|error| error.to_string()),
        Ok(()),
        "{steps:?} {changed:?}"
    );
}

fn at<'a>(value: &'a mut Value, path: &str) -> Test<&'a mut Value> {
    Ok(value
        .pointer_mut(path)
        .ok_or_else(|| format!("no {path}"))?)
}

fn extend(value: &mut Value, path: &str, more: impl IntoIterator<Item = Value>) -> Test {
    at(value, path)?
        .as_array_mut()
        .ok_or_else(|| format!("no list {path}"))?
        .extend(more);
    Ok(())
}

fn evidence_marked(evidence: usize) -> Test<String> {
    const FORM: &str = "payload/extensions/norn.v2~11.0.0";
    let mut documents: Value = serde_json::from_str(REVIEW_OPENED)?;
    extend(&mut documents, "/0/payload/markings", declared_markings())?;
    for (document, field, marks) in [
        (1, "graph", held_markings(evidence)),
        (3, "allocated", held_markings(evidence & TRUSTED)),
    ] {
        for path in [
            format!("/{document}/payload/objectType/properties/0/markings"),
            format!("/{document}/{FORM}/object/properties/{field}/markings"),
        ] {
            *at(&mut documents, &path)? = json!(marks);
        }
    }
    let role = |held: usize| json!(format!("holder_{held}"));
    extend(
        &mut documents,
        &format!("/7/{FORM}/access/roles"),
        (0..8).map(role),
    )?;
    for rule in 0..6 {
        let path = format!("/7/payload/rules/{rule}/allOf/0/role/anyOf");
        extend(&mut documents, &path, (0..8).map(role))?;
    }
    for held in 1..8 {
        let marks = held_markings(held);
        let _absent = at(&mut documents, &format!("/7/{FORM}/access/reveal"))?
            .as_object_mut()
            .ok_or("no reveal")?
            .insert(format!("holder_{held}"), json!(marks));
        let rule = json!({
            "ruleId": format!("reveal_holder_{held}"), "actions": ["norn.reveal"],
            "resourceType": "norn.Marking", "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": [role(held)]}}, {"marking": {"anyOf": marks}}]
        });
        extend(&mut documents, "/7/payload/rules", [rule])?;
    }
    Ok(documents.to_string())
}

fn accepted_by_holders_only(desk: &ReviewDesk, evidence: usize) -> Test {
    let runtime = desk.cell.runtime(&[])?;
    let holder = format!("holder_{evidence}");
    let other = format!("holder_{}", 7 ^ evidence);
    let shown = desk.send(&runtime, (true, holder.as_str()), ("review", None))?;
    let shown = expect_json(&shown, 200)?;
    let code = shown.get("acceptance").and_then(Value::as_str);
    let accept = ("accept-review", Some(code.ok_or("no acceptance")?));
    let refused = desk.send(&runtime, (true, other.as_str()), accept)?;
    assert_eq!(refused.status, 404, "{}", refused.body);
    let accepted = expect_json(&desk.send(&runtime, (true, holder.as_str()), accept)?, 200)?;
    let proposed = evidence == TRUSTED;
    assert_eq!(accepted.get("ok"), Some(&json!(proposed)), "{accepted}");
    Ok(())
}

#[test]
fn a_review_needs_every_marking_of_its_evidence() -> Test {
    norn_testkit::finite::check_oracle(1_usize..8, |evidence| -> Test {
        let desk = ReviewDesk::with(&evidence_marked(evidence)?)?;
        let amount = desk.amount.ok_or("no amount")?.to_string();
        let mut opened = Vec::new();
        for held in 0..8 {
            let covers = held & evidence == evidence;
            let role = format!("holder_{held}");
            let runtime = desk.cell.runtime(&[])?;
            let send = |verb| desk.send(&runtime, (true, role.as_str()), (verb, None));
            let case = format!("evidence {evidence} held {held}");
            let shown = send("review")?;
            let wanted = if covers { 200 } else { 404 };
            assert_eq!(shown.status, wanted, "{case}: {}", shown.body);
            let answer = send("open-review")?;
            let proposed = covers && evidence == TRUSTED;
            let wanted = if proposed { 200 } else { 404 };
            assert_eq!(answer.status, wanted, "{case}: {}", answer.body);
            assert_eq!(answer.body.contains(&amount), proposed, "{case}");
            if covers {
                opened.push(MarkingReveal {
                    markings: held_markings(evidence)
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    ..desk.entry(None)
                });
            }
            let recorded: Vec<_> = desk
                .cell
                .reveals()?
                .into_iter()
                .map(|entry| MarkingReveal {
                    revealed_at: None,
                    ..entry
                })
                .collect();
            assert_eq!(recorded, opened, "{case}");
        }
        accepted_by_holders_only(&desk, evidence)
    })
}

fn keeping_the_larger_amount() -> Test<String> {
    let mut documents: Value = serde_json::from_str(REVIEW_OPENED)?;
    let body = "/6/payload/extensions/norn.v2~11.0.0/action/writes/0/rule/program/body";
    let amount = json!({"kind": "int", "lo": 0, "hi": 1000});
    *at(&mut documents, body)? = json!({"result": 2, "lets": [
        {"id": 0, "ty": amount, "op": {
            "kind": "read", "path": {"alias": "payment", "property": "allocated"}
        }},
        {"id": 1, "ty": amount, "op": {"kind": "param", "param": 0}},
        {"id": 2, "ty": amount, "op": {"kind": "bin", "fun": "max", "lhs": 0, "rhs": 1}},
    ]});
    Ok(documents.to_string())
}

fn without_the_code(answer: &HttpResponse) -> Test<(Value, Option<String>)> {
    let mut answer = expect_json(answer, 200)?;
    let nested = answer.pointer("/proposal/acceptance").is_some();
    let place = if nested { "/proposal" } else { "" };
    let fields = at(&mut answer, place)?.as_object_mut();
    let code = fields.ok_or("no fields")?.remove("acceptance");
    let code = code.and_then(|code| code.as_str().map(str::to_owned));
    Ok((answer, code))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Evidence {
    New,
    Opened,
    Changed,
}

#[derive(Debug, Clone, Copy)]
struct Interrupted {
    verb: &'static str,
    marked: bool,
    evidence: Evidence,
    saves: bool,
}

fn told_truly(answer: &HttpResponse, case: Interrupted, (busy, saved): (bool, bool)) -> Test {
    let body: Value = serde_json::from_str(&answer.body)?;
    let told = body.pointer("/refusal/code").and_then(Value::as_str);
    let broken = case.saves || !busy;
    let (status, fits) = match told.ok_or("no code")? {
        "cell.busy" => (503, !broken),
        "host.error" => (500, broken && !saved),
        "action.save_unconfirmed" => (503, broken && case.verb != "review"),
        "action.receipt_unavailable" => (503, saved),
        _ => (answer.status, false),
    };
    assert!(
        fits && answer.status == status,
        "{case:?} {busy} {saved}: {body}"
    );
    Ok(())
}

fn a_failed_step_is_told(case: Interrupted) -> Test {
    let reader = (case.marked, "reviewer");
    let accepts = case.verb == "accept-review";
    let mut start = ReviewDesk::with(&keeping_the_larger_amount()?)?;
    if case.evidence == Evidence::Opened {
        let runtime = start.cell.runtime(&[])?;
        let opened = start.send(&runtime, reader, ("open-review", None))?;
        assert_eq!(opened.status, 200, "{}", opened.body);
    }
    start.cell = start.cell.settled()?;
    let mut quiet = None;
    for step in 0..STEPS {
        let label = format!("{case:?} {step}");
        let mut desk = start.copied()?;
        let (runtime, faults) = faulty(&desk.cell.db_path)?;
        let definitions = runtime
            .active_definitions_version()
            .map_err(|refusal| refusal.message)?;
        let mut code = None;
        if accepts {
            let shown = desk.send_at(&runtime, definitions, reader, ("review", None));
            code = without_the_code(&shown)?.1;
        }
        if case.evidence == Evidence::Changed {
            let accepted = desk.version;
            desk.put_evidence(Some(800), 90)?;
            desk.version = accepted;
            let _now = runtime.advance_clock_to(DEFAULT_LOCAL_CLOCK_MS.saturating_add(90));
        }
        let send = |asked: (&str, Option<&str>)| desk.send_at(&runtime, definitions, reader, asked);
        let asked = (case.verb, code.as_deref());
        let head = || runtime.head_commit_seq().ok_or("no head");
        let before = head()?;
        let busy = step % 2 == 0;
        if case.saves {
            faults.fail_save_at(step);
        } else {
            faults.fail_at(step, busy);
        }
        let answer = send(asked);
        let failed = faults.failed();
        let saved = head()? != before;
        let again = send(asked);
        let shown = without_the_code(&again)?.0;
        let stale = (case.evidence == Evidence::Changed).then_some("staleEvidence");
        let finding = shown.get("finding").and_then(Value::as_str);
        assert_eq!(shown.get("ok"), Some(&json!(stale.is_none())), "{label}");
        assert_eq!(finding, stale, "{label}: {shown}");
        if answer.status == 200 {
            let hidden = failed && !saved && case.evidence == Evidence::Changed;
            assert!(!hidden, "{label}: {}", answer.body);
            assert_eq!(without_the_code(&answer)?.0, shown, "{label}");
        } else {
            assert!(failed, "{label}: {}", answer.body);
            told_truly(&answer, case, (busy, saved))?;
        }
        if accepts {
            assert_eq!(head()?, before.saturating_add(1), "{label}");
        } else {
            assert_eq!(
                &shown,
                quiet.get_or_insert_with(|| shown.clone()),
                "{label}"
            );
        }
        if !failed {
            assert!(step > 0, "{label}: nothing was reached");
            return Ok(());
        }
    }
    Err(format!("{case:?}: more than {STEPS} steps").into())
}

#[test]
fn a_review_step_that_fails_is_told_as_such_and_can_be_repeated() -> Test {
    let case = |(verb, marked, evidence, saves)| Interrupted {
        verb,
        marked,
        evidence,
        saves,
    };
    norn_testkit::finite::check_oracle(
        [
            ("review", false, Evidence::New, false),
            ("review", true, Evidence::New, false),
            ("review", true, Evidence::Opened, false),
            ("open-review", true, Evidence::New, false),
            ("open-review", true, Evidence::New, true),
            ("accept-review", true, Evidence::New, false),
            ("accept-review", false, Evidence::New, false),
            ("accept-review", true, Evidence::New, true),
            ("accept-review", true, Evidence::Changed, false),
            ("accept-review", true, Evidence::Changed, true),
        ]
        .map(case),
        a_failed_step_is_told,
    )
}

const SHOWN_FIELDS: &str = include_str!("fixtures/shown_fields.json");
const SETTLED: i64 = 77;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShownTo {
    SamePerson,
    OtherPerson,
    OtherRecord,
    OtherDefinitions,
}

fn put_card(cell: &VaultCell, id: &str, [amount, note, cost]: [i64; 3], tick: u64) -> Test {
    let values = [
        ("amount", amount.into()),
        ("note", note.into()),
        ("cost", cost.into()),
    ];
    cell.put_record(("sample.Card", id), values, tick)
}

fn settled_after(shown: ShownTo, before: [i64; 3], after: [i64; 3]) -> Test<String> {
    let cell = VaultCell::provisioned(SHOWN_FIELDS)?;
    for id in ["a", "b"] {
        put_card(&cell, id, before, 10)?;
    }
    let person = |id: &str| LocalActor::new(id, vec!["clerk".to_owned(), "member".to_owned()]);
    let (id, reader) = match shown {
        ShownTo::OtherPerson => ("a", "cora@demo"),
        ShownTo::OtherRecord => ("b", "carl@demo"),
        ShownTo::SamePerson | ShownTo::OtherDefinitions => ("a", "carl@demo"),
    };
    let request = HttpRequest {
        method: "GET".to_owned(),
        path: format!("/v1/objects/sample.Card/{id}"),
        query: format!("{DEMO_QUERY}&seen=true"),
        ..HttpRequest::default()
    };
    let record = cell.runtime(&[])?.dispatch(&request, Some(&person(reader)));
    let record = expect_json(&record, 200)?;
    let mark = record.get("seen").filter(|mark| mark.is_string());
    let mark = mark.ok_or("the record has no mark")?;
    put_card(&cell, "a", after, 20)?;
    let definitions = if shown == ShownTo::OtherDefinitions {
        serde_json::from_str(&SHOWN_FIELDS.replace("1000", "2000"))?
    } else {
        Vec::new()
    };
    let runtime = cell.runtime(&definitions)?;
    let settle = |key: &str| {
        let body = json!({
            "ids": {"card": "a"},
            "input": {"amount": SETTLED},
            "idempotencyKey": key,
            "seen": {"card": mark},
        });
        let path = "/v2/actions/sample.settle";
        let clerk = person("carl@demo");
        dispatch(
            &runtime,
            "POST",
            path,
            Some(&clerk),
            NO_HEADERS,
            &body.to_string(),
        )
    };
    let head = runtime.head_commit_seq();
    let changed = json!({"card": ["amount"]});
    let refused = |answer: &HttpResponse, fields: Option<&Value>| -> Test {
        let answer = expect_json(answer, 409)?;
        let at = |path| answer.pointer(path);
        assert_eq!(
            at("/refusal/code"),
            Some(&json!("action.seen_changed")),
            "{answer}"
        );
        assert_eq!(at("/refusal/reason/values"), fields, "{answer}");
        Ok(())
    };
    let answer = settle("first");
    assert!(!answer.body.contains("cost"), "{}", answer.body);
    if shown != ShownTo::SamePerson || before[0] != after[0] {
        let nothing = json!({});
        let same_person = shown == ShownTo::SamePerson;
        refused(&answer, Some(if same_person { &changed } else { &nothing }))?;
        assert_eq!(runtime.head_commit_seq(), head);
        return Ok(answer.body);
    }
    let mut accepted = expect_json(&answer, 200)?;
    assert_eq!(accepted.get("ok"), Some(&json!(true)), "{accepted}");
    refused(&settle("second"), Some(&changed))?;
    let [amount, note, cost] = before.map(|value| value.saturating_add(1));
    put_card(&cell, "a", [SETTLED, note, cost], 200)?;
    assert_eq!(settle("first").body, answer.body);
    put_card(&cell, "a", [amount, note, cost], 210)?;
    let again = expect_json(&settle("first"), 200)?;
    assert_eq!(again.get("ok"), Some(&json!(true)), "{again}");
    let receipt = accepted
        .as_object_mut()
        .and_then(|fields| fields.remove("receiptHash"));
    assert!(receipt.is_some());
    assert_eq!(again.get("receiptHash"), receipt.as_ref());
    Ok(accepted.to_string())
}

#[hegel::test(crate::hegel_cases(32))]
fn a_save_is_refused_exactly_when_a_shown_field_it_uses_changed(tc: hegel::TestCase) {
    let shown = match tc.draw(gs::integers::<u8>().max_value(7)) {
        0 => ShownTo::OtherPerson,
        1 => ShownTo::OtherRecord,
        2 => ShownTo::OtherDefinitions,
        _ => ShownTo::SamePerson,
    };
    let value = || tc.draw(gs::integers::<i64>().min_value(0).max_value(60));
    let before = [value(), value(), value()];
    let [amount, note, cost] = [value(), value(), value()];
    let after = [
        if tc.draw(gs::booleans()) {
            amount
        } else {
            before[0]
        },
        if tc.draw(gs::booleans()) {
            note
        } else {
            before[1]
        },
        cost,
    ];
    let answers = [after, [after[0], after[1], before[2]]]
        .map(|after| settled_after(shown, before, after).map_err(|error| error.to_string()));
    assert!(
        answers[0].is_ok(),
        "{shown:?} {before:?} {after:?} {answers:?}"
    );
    assert_eq!(answers[0], answers[1], "{shown:?} {before:?} {after:?}");
}

type Letters = Vec<(&'static str, bool)>;

fn reveal_keys_are_kept_as_given_or_refused(asked: &[(Letters, usize)]) -> Test {
    let cell = VaultCell::seeded()?;
    let runtime = cell.runtime(&[])?;
    let actor = auditor();
    let mut kept = BTreeSet::new();
    for (letters, path) in asked {
        let key = crate::joined(letters);
        let path = PATHS.get(*path).ok_or("no path")?;
        let body = reveal_body(&key, None).replace("audit", "re\u{301}vision");
        if letters.iter().all(|(_, accepted)| *accepted) {
            let expected = (INITIAL_BALANCE, 1, !kept.insert(key));
            assert_revealed(&runtime, path, NO_HEADERS, &body, expected)?;
        } else {
            let expected = (400, codes::INVALID_REQUEST);
            assert_refused(&runtime, path, Some(&actor), NO_HEADERS, &body, expected)?;
        }
    }
    drop(runtime);
    cell.assert_reveal_keys(&kept.iter().map(String::as_str).collect::<Vec<_>>())
}

#[hegel::test(crate::hegel_cases(24))]
fn a_reveal_keeps_its_key_as_given_or_is_refused(tc: hegel::TestCase) {
    let asked: Vec<_> = (0..tc.draw(crate::ints(1_u8, 5)))
        .map(|_| (tc.draw(crate::letters()), tc.draw(crate::ints(0_usize, 1))))
        .collect();
    let checked = reveal_keys_are_kept_as_given_or_refused(&asked);
    let checked = checked.map_err(|error| error.to_string());
    assert_eq!(checked, Ok(()), "{asked:?}");
}
