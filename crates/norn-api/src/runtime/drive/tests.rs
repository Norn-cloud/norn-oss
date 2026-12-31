use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json, value::RawValue};
use tokio::runtime::{Builder, Runtime};
use zeroize::Zeroizing;

use super::{Client, DriveHost, HttpRequest, HttpResponse, LocalCell};
use crate::http_server::post_quantum_tls_config;
use crate::principal::enterprise::MAX_AGE_MS;
use crate::runtime::LocalCellPacks;
use crate::scope::demo_scope;
use provider::{Fault, Provider, SECRET, claims};

mod arrival;
mod provider;

const TENANT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const AUDIENCE: &str = "22222222-2222-2222-2222-222222222222";
const CLIENT: &str = "33333333-3333-3333-3333-333333333333";
const MAKER: &str = "44444444-4444-4444-4444-444444444444";
const REVIEWER: &str = "55555555-5555-5555-5555-555555555555";
const REQUESTERS: &str = "66666666-6666-6666-6666-666666666666";
const REVIEWERS: &str = "77777777-7777-7777-7777-777777777777";
const CLEARED: &str = "88888888-8888-8888-8888-888888888888";
const NOW: u64 = 1_800_000_000_000;
const QUERY: &str = "orgId=org_demo&environmentId=dev";
const ITEM: &str = "/v1/drive/item";
const RECORD: &str = "/v1/objects/drive.Rename/file";
const VIEW: &str = "/v1/views/drive.pending";
const PROPOSE: &str = "/v2/actions/drive.propose";
const APPROVE: &str = "/v2/actions/drive.approve";
const RELEASE: &str = "/v2/actions/drive.release";
const PREFLIGHT: &str = "/v2/actions/drive.release/preflight";
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn config() -> Value {
    json!({
        "directory":{"scope":demo_scope(),"tenant":TENANT,"audience":AUDIENCE,"client":CLIENT,
            "groups":{(REQUESTERS):"drive_requester",(REVIEWERS):"drive_reviewer",(CLEARED):"drive_cleared"}},
        "target":{"drive":"b!demo","parent":"parent-a","item":"item-a","users":[MAKER,REVIEWER]}
    })
}

fn intent() -> Value {
    json!({"revision":"\"v1\"","requested":"reviewed.txt","idempotencyKey":"this-review"})
}

fn request(path: &str, bearer: &str) -> HttpRequest {
    let read = path.starts_with("/v1/");
    HttpRequest {
        method: if read { "GET" } else { "POST" }.into(),
        path: path.into(),
        query: QUERY.into(),
        headers: [("authorization".into(), vec![format!("Bearer {bearer}")])].into(),
        body: if read {
            String::new()
        } else {
            intent().to_string()
        },
    }
}

fn approved(response: &HttpResponse) -> Test<Value> {
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.header("cache-control"), Some("private, no-store"));
    assert!(!response.body.contains("private.txt"));
    assert!(!response.body.contains("delegated-"));
    Ok(serde_json::from_str(&response.body)?)
}

fn refused(response: &HttpResponse) {
    assert!((400..500).contains(&response.status), "{}", response.body);
    for value in [
        "private.txt",
        "reviewed.txt",
        "receiptHash",
        "delegated-",
        SECRET,
    ] {
        assert!(!response.body.contains(value));
    }
}

struct Fixture {
    _rt: Runtime,
    directory: tempfile::TempDir,
    provider: Arc<Mutex<Provider>>,
    origin: SocketAddr,
    app: Vec<Box<RawValue>>,
    maker: String,
    reviewer: String,
}

impl Fixture {
    fn new() -> Test<Self> {
        let rt = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let (provider, origin) = Provider::start(&rt)?;
        let directory = tempfile::tempdir()?;
        let app =
            serde_json::from_str(include_str!("../../../tests/fixtures/drive.generated.json"))?;
        let (maker, reviewer) = {
            let state = provider.lock().map_err(|_err| "provider lock")?;
            (state.sign(&claims(MAKER)), state.sign(&claims(REVIEWER)))
        };
        Ok(Self {
            _rt: rt,
            directory,
            provider,
            origin,
            app,
            maker,
            reviewer,
        })
    }

    fn state(&self) -> Test<MutexGuard<'_, Provider>> {
        self.provider.lock().map_err(|_err| "provider lock".into())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn open(&self, name: &str, settings: &Value) -> Test<DriveHost> {
        let client = Client::fixture(Zeroizing::new(SECRET.to_owned()), self.origin);
        DriveHost::start(
            &self.path(name),
            &demo_scope(),
            settings.to_string().as_bytes(),
            &self.app,
            client,
            || Some(NOW),
        )
        .map_err(|error| format!("{error:?}").into())
    }

    fn ready(&self, name: &str) -> Test<DriveHost> {
        self.state()?.fault = Fault::None;
        let host = self.open(name, &config())?;
        approved(&host.handle(&request(PROPOSE, &self.maker)))?;
        approved(&host.handle(&request(APPROVE, &self.reviewer)))?;
        Ok(host)
    }

    fn pending_release(&self, name: &str) -> Test<DriveHost> {
        let host = self.ready(name)?;
        self.state()?.fault = Fault::RevokeAtDispatch;
        let release = request(RELEASE, &self.reviewer);
        refused(&host.handle(&release));
        self.state()?.fault = Fault::None;
        assert_eq!(self.state()?.patches, 0);
        Ok(host)
    }

    fn release_over_http(&self, host: DriveHost) -> Test<Value> {
        let stop = host.shutdown_handle();
        let (ready, bound) = std::sync::mpsc::sync_channel(1);
        let local = "127.0.0.1:0".parse()?;
        let serving = std::thread::Builder::new().spawn(move || {
            host.serve(local, |addr| {
                let _reported = ready.send(addr);
            })
        })?;
        let answer = bound
            .recv_timeout(Duration::from_secs(30))
            .map_err(Into::into)
            .and_then(|addr| self.call_release(addr));
        stop.notify_one();
        serving
            .join()
            .map_err(|_panic| "listener stopped unexpectedly")??;
        answer
    }

    fn call_release(&self, addr: SocketAddr) -> Test<Value> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(post_quantum_tls_config())
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        for (path, body, status) in [
            ("/v1/cell/definitions:apply", vec![b'x'; 4097], 413_u16),
            (RELEASE, vec![0xff_u8], 400),
        ] {
            let response = agent
                .post(format!("http://{addr}{path}?{QUERY}"))
                .header("connection", "close")
                .send(body.as_slice())?;
            assert_eq!(response.status(), status);
            assert_eq!(
                response
                    .headers()
                    .get("cache-control")
                    .and_then(|v| v.to_str().ok()),
                Some("private, no-store")
            );
        }
        let send = |token: &str| {
            agent
                .post(format!("http://{addr}{RELEASE}?{QUERY}"))
                .header("authorization", format!("Bearer {token}"))
                .header("connection", "close")
                .header("content-type", "application/json")
                .send(intent().to_string().as_str())
        };
        let mut prohibited = send(&self.maker)?;
        assert_eq!(prohibited.status(), 403);
        assert!(
            !prohibited
                .body_mut()
                .read_to_string()?
                .contains("reviewed.txt")
        );
        assert_eq!(self.state()?.patches, 0);
        let mut response = send(&self.reviewer)?;
        let body = response.body_mut().read_to_string()?;
        assert_eq!(response.status(), 200, "{body}");
        assert_eq!(
            response
                .headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
        Ok(serde_json::from_str(&body)?)
    }
}

#[test]
fn the_host_role_and_action_checks_match_the_compiled_grants() -> Test {
    use std::collections::{BTreeMap, BTreeSet};

    let app: Vec<Value> =
        serde_json::from_str(include_str!("../../../tests/fixtures/drive.generated.json"))?;
    let policy = app
        .iter()
        .find(|entry| entry["artifactId"] == "drive.review.policy")
        .ok_or("missing compiled policy")?;
    let access = &policy["payload"]["extensions"][norn_ir::V2_EXTENSION_SLOT]["access"];
    let grants: BTreeMap<String, BTreeSet<String>> =
        serde_json::from_value(access["grants"].clone())?;
    let reveal: BTreeMap<String, BTreeSet<String>> =
        serde_json::from_value(access["reveal"].clone())?;
    let roles = grants
        .keys()
        .chain(reveal.keys())
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    assert_eq!(roles, super::ROLES.iter().copied().collect::<BTreeSet<_>>());
    let mut admitted = BTreeMap::<String, BTreeSet<String>>::new();
    for entry in app.iter().filter(|entry| entry["kind"] == "action") {
        let id = entry["payload"]["actionId"]
            .as_str()
            .ok_or("missing action id")?;
        for &role in super::ROLES {
            if let Some(action) = crate::enterprise_guard::action_granted(id, role) {
                assert_eq!(action, id);
                admitted
                    .entry(role.to_owned())
                    .or_default()
                    .insert(action.to_owned());
            }
        }
    }
    assert_eq!(admitted, grants);
    Ok(())
}

#[test]
fn invalid_claims_and_headers_stop_before_provider_lookup() -> Test {
    let fixture = Fixture::new()?;
    let host = fixture.open("claims.db", &config())?;
    for (field, wrong) in [
        ("ver", json!("1.0")),
        ("tid", json!(CLIENT)),
        ("aud", json!(CLIENT)),
        ("azp", json!(AUDIENCE)),
        ("iss", json!("https://example.invalid")),
        ("idp", json!("https://example.invalid")),
        ("sub", json!("")),
        ("oid", json!("name@example.invalid")),
        ("acct", json!(1)),
        ("idtyp", json!("app")),
        ("norn", Value::Null),
        ("scp", json!("Norn.other.dev")),
        ("scp", json!("Norn.org_demo.stage")),
        ("exp", json!(NOW / 1000)),
        ("nbf", json!(NOW / 1000 + 1)),
        ("iat", json!(NOW / 1000 - 6000)),
    ] {
        let mut payload = claims(MAKER);
        payload[field] = wrong;
        let signed = fixture.state()?.sign(&payload);
        refused(&host.handle(&request(ITEM, &signed)));
    }
    let mut incomplete = claims(MAKER);
    let _absent = incomplete
        .as_object_mut()
        .ok_or("claim object")?
        .remove("nbf");
    let signed = fixture.state()?.sign(&incomplete);
    refused(&host.handle(&request(ITEM, &signed)));
    for header in [
        json!({"alg":"RS256","typ":"other","kid":"sample"}),
        json!({"alg":"RS256","typ":"JWT"}),
        json!({"alg":"RS256","typ":"JWT","kid":""}),
        json!({"alg":"RS256","typ":"JWT","kid":"  "}),
        json!({"alg":"RS384","typ":"JWT","kid":"sample"}),
    ] {
        let token = fixture.state()?.sign_header(&header, &claims(MAKER));
        refused(&host.handle(&request(ITEM, &token)));
    }
    assert_eq!(fixture.state()?.discoveries, 0);
    Ok(())
}

#[test]
fn signed_membership_and_delegated_file_authority_are_independent() -> Test {
    let fixture = Fixture::new()?;
    let host = fixture.open("auth.db", &config())?;
    let (reviewer_claims, _) = fixture
        .reviewer
        .rsplit_once('.')
        .ok_or("unsigned reviewer")?;
    let (_, signature) = fixture.maker.rsplit_once('.').ok_or("unsigned maker")?;
    let altered = format!("{reviewer_claims}.{signature}");
    refused(&host.handle(&request(ITEM, &altered)));
    refused(&host.handle(&request(ITEM, SECRET)));
    for fault in [
        Fault::InvalidIssuer,
        Fault::AmbiguousKey,
        Fault::ForeignKeyIssuer,
    ] {
        fixture.state()?.fault = fault;
        refused(&host.handle(&request(ITEM, &fixture.maker)));
    }
    assert_eq!(fixture.state()?.exchanges, 0);
    for fault in [Fault::GroupRemoved, Fault::NoClearance] {
        fixture.state()?.fault = fault;
        refused(&host.handle(&request(ITEM, &fixture.maker)));
    }
    assert_eq!(fixture.state()?.file_reads, 0);
    for fault in [
        Fault::Scopes("User.Read"),
        Fault::Scopes("User.Read Files.ReadWrite"),
        Fault::Scopes(
            "User.Read Files.SelectedOperations.Selected https://graph.microsoft.com/user.read",
        ),
        Fault::Scopes("https://other.invalid/User.Read Files.SelectedOperations.Selected"),
        Fault::Scopes("Files.SelectedOperations.Selected User.Read Files.ReadWrite.All"),
        Fault::NoSelectedAccess,
        Fault::Password,
        Fault::ExpiringDelegation,
        Fault::Disabled,
        Fault::Guest,
        Fault::WrongAccount,
        Fault::UnknownAccountStatus,
        Fault::DuplicateAge,
        Fault::Stale,
        Fault::Warning,
        Fault::PartialRange,
        Fault::PartialGroups,
        Fault::Link,
        Fault::PermissionRemoved,
        Fault::Partial,
        Fault::Unmapped,
        Fault::Moved,
        Fault::Expiring,
        Fault::OtherTenant,
    ] {
        fixture.state()?.fault = fault;
        refused(&host.handle(&request(ITEM, &fixture.maker)));
    }
    fixture.state()?.fault = Fault::Scopes("Files.SelectedOperations.Selected User.Read");
    approved(&host.handle(&request(ITEM, &fixture.maker)))?;
    let unbound = fixture
        .state()?
        .sign(&claims("99999999-9999-9999-9999-999999999999"));
    refused(&host.handle(&request(ITEM, &unbound)));
    fixture.state()?.fault = Fault::Reader;
    let item = approved(&host.handle(&request(ITEM, &fixture.maker)))?;
    assert_eq!(item["revision"], "\"v1\"");
    refused(&host.handle(&request(PROPOSE, &fixture.maker)));
    fixture.state()?.fault = Fault::None;
    let file_reads = fixture.state()?.file_reads;
    for path in [PROPOSE, "/v2/actions/drive.propose/preflight"] {
        refused(&host.handle(&request(path, &fixture.reviewer)));
    }
    assert_eq!(fixture.state()?.file_reads, file_reads);
    let auth = host
        .session(&fixture.maker)
        .map_err(|error| error.explanation)?;
    assert!(auth.require_current(NOW + MAX_AGE_MS).is_err());
    assert!(auth.require_current(NOW - 1).is_err());
    assert_eq!(fixture.state()?.patches, 0);
    Ok(())
}

#[cfg(feature = "datafusion")]
#[test]
fn named_view_inherits_file_and_member_revocation_across_restart() -> Test {
    let fixture = Fixture::new()?;
    let host = fixture.ready("view.db")?;
    let query = request(VIEW, &fixture.reviewer);
    let view = approved(&host.handle(&query))?;
    assert_eq!(view["viewId"], "drive.pending");
    assert_eq!(
        view["rows"],
        json!([{"item":"item-a","requested":"reviewed.txt","status":"approved"}])
    );
    drop(host);
    let host = fixture.open("view.db", &config())?;
    for fault in [
        Fault::GroupRemoved,
        Fault::PermissionRemoved,
        Fault::NoClearance,
        Fault::Moved,
    ] {
        fixture.state()?.fault = fault;
        refused(&host.handle(&query));
    }
    fixture.state()?.fault = Fault::None;
    assert_eq!(approved(&host.handle(&query))?["rows"], view["rows"]);
    approved(&host.handle(&request(RELEASE, &fixture.reviewer)))?;
    assert_eq!(approved(&host.handle(&query))?["rows"], json!([]));
    fixture.state()?.fault = Fault::PermissionRemoved;
    refused(&host.handle(&query));
    assert_eq!(fixture.state()?.effects, 1);
    Ok(())
}

#[test]
fn live_policy_controls_marked_rows_dispatch_and_replay() -> Test {
    let fixture = Fixture::new()?;
    let host = fixture.open("main.db", &config())?;
    let maker = &fixture.maker;
    let reviewer = &fixture.reviewer;
    let propose = approved(&host.handle(&request(PROPOSE, maker)))?;
    assert_eq!(propose["outcome"], "committed");
    let retry = approved(&host.handle(&request(PROPOSE, maker)))?;
    assert_eq!(retry["outcome"], "replayed");
    assert_eq!(retry["receipt"], propose["receipt"]);
    let record = approved(&host.handle(&request(RECORD, reviewer)))?;
    assert_eq!(record["values"]["status"], "proposed");
    assert_eq!(record["masked"]["original"]["revealable"], true);
    refused(&host.handle(&request("/v2/actions/drive.approve/preflight", maker)));
    refused(&host.handle(&request(APPROVE, maker)));
    let mut changed = request(APPROVE, reviewer);
    changed.body = changed.body.replace("reviewed.txt", "altered.txt");
    refused(&host.handle(&changed));
    approved(&host.handle(&request(APPROVE, reviewer)))?;
    refused(&host.handle(&request(RELEASE, maker)));
    let before = host.cell.head_commit_seq();
    approved(&host.handle(&request(PREFLIGHT, reviewer)))?;
    assert_eq!(before, host.cell.head_commit_seq());
    for fault in [
        Fault::GroupRemoved,
        Fault::PermissionRemoved,
        Fault::NoClearance,
        Fault::Moved,
        Fault::NoSelectedAccess,
        Fault::Disabled,
        Fault::Guest,
        Fault::OtherVersion,
    ] {
        fixture.state()?.fault = fault;
        for path in [RECORD, VIEW, APPROVE, RELEASE] {
            refused(&host.handle(&request(path, reviewer)));
        }
        assert_eq!(before, host.cell.head_commit_seq());
    }
    assert_eq!(fixture.state()?.patches, 0);
    fixture.state()?.fault = Fault::RevokeAtDispatch;
    refused(&host.handle(&request(RELEASE, reviewer)));
    assert_eq!(fixture.state()?.patches, 0);
    drop(host);
    assert!(
        LocalCell::open_file(
            &fixture.path("main.db"),
            demo_scope(),
            NOW,
            &LocalCellPacks::default()
        )
        .is_err_and(|error| error.explanation == "this cell requires its bound enterprise source")
    );
    let mut wrong = config();
    wrong["target"]["parent"] = json!("parent-b");
    assert!(fixture.open("main.db", &wrong).is_err());
    let host = fixture.open("main.db", &config())?;
    fixture.state()?.fault = Fault::RemoveGroupAtDispatch;
    refused(&host.handle(&request(RELEASE, reviewer)));
    assert_eq!(fixture.state()?.patches, 0);
    fixture.state()?.fault = Fault::None;
    let sent = fixture.release_over_http(host)?;
    assert_eq!(sent["delivery"]["revision"], "\"v2\"");
    assert!(sent["receipt"]["receiptHash"].as_str().is_some());
    let host = fixture.open("main.db", &config())?;
    let retry = approved(&host.handle(&request(RELEASE, reviewer)))?;
    assert_eq!(retry, sent);
    let preview = host.handle(&request(PREFLIGHT, reviewer));
    refused(&preview);
    assert!(preview.body.contains("drive.changed"));
    let status = approved(&host.handle(&request(RECORD, maker)))?;
    assert_eq!(status["values"]["status"], "released");
    fixture.state()?.fault = Fault::OtherVersion;
    refused(&host.handle(&request(RELEASE, reviewer)));
    fixture.state()?.fault = Fault::PermissionRemoved;
    refused(&host.handle(&request(RELEASE, reviewer)));
    fixture.state()?.fault = Fault::GroupRemoved;
    refused(&host.handle(&request(RELEASE, reviewer)));
    let state = fixture.state()?;
    assert_eq!((state.patches, state.effects), (1, 1));
    Ok(())
}

#[test]
fn another_authorized_reviewer_cannot_release_an_approved_request() -> Test {
    let fixture = Fixture::new()?;
    let alternate = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
    let token = fixture.state()?.sign(&claims(alternate));
    let mut settings = config();
    settings["target"]["users"] = json!([MAKER, REVIEWER, alternate]);
    let host = fixture.open("reviewers.db", &settings)?;
    approved(&host.handle(&request(PROPOSE, &fixture.maker)))?;
    approved(&host.handle(&request("/v2/actions/drive.approve/preflight", &token)))?;
    approved(&host.handle(&request(APPROVE, &fixture.reviewer)))?;
    let before = host.cell.head_commit_seq();
    for path in [PREFLIGHT, RELEASE] {
        refused(&host.handle(&request(path, &token)));
    }
    assert_eq!(before, host.cell.head_commit_seq());
    let state = fixture.state()?;
    assert_eq!((state.patches, state.effects), (0, 0));
    Ok(())
}

#[test]
fn pending_command_rejects_mismatched_dispatch_inputs_before_claim() -> Test {
    let fixture = Fixture::new()?;
    let host = fixture.pending_release("pending.db")?;
    let release = request(RELEASE, &fixture.reviewer);
    let session = host
        .session(&fixture.reviewer)
        .map_err(|error| error.explanation)?;
    let access = host
        .write_access(&session)
        .map_err(|error| error.explanation)?;
    let record = host
        .record(access.observation())
        .map_err(|error| error.explanation)?;
    let key = super::operation::field(&record, "approval").map_err(|error| error.explanation)?;
    let mut changed: super::Intent = serde_json::from_value(intent())?;
    "other.txt".clone_into(&mut changed.requested);
    assert!(host.deliver(&access, &changed, key).is_err());
    assert_eq!(fixture.state()?.patches, 0);
    let retry = approved(&host.handle(&release))?;
    assert_eq!(retry["outcome"], "replayed");
    let state = fixture.state()?;
    assert_eq!((state.patches, state.effects), (1, 1));
    Ok(())
}

#[test]
fn authority_expiring_during_claim_requires_reconciliation_without_a_patch() -> Test {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    thread_local! {
        static TIMES: RefCell<VecDeque<u64>> = const { RefCell::new(VecDeque::new()) };
    }
    let fixture = Fixture::new()?;
    let release = request(RELEASE, &fixture.reviewer);
    {
        let mut host = fixture.pending_release("expired.db")?;
        host.clock = || Some(TIMES.with_borrow_mut(VecDeque::pop_front).unwrap_or(NOW));
        let session = host
            .session(&fixture.reviewer)
            .map_err(|error| error.explanation)?;
        let access = host
            .write_access(&session)
            .map_err(|error| error.explanation)?;
        let record = host
            .record(access.observation())
            .map_err(|error| error.explanation)?;
        let key =
            super::operation::field(&record, "approval").map_err(|error| error.explanation)?;
        let requested: super::Intent = serde_json::from_value(intent())?;
        TIMES.with_borrow_mut(|times| times.extend([NOW, NOW, NOW + MAX_AGE_MS]));
        assert!(
            host.deliver(&access, &requested, key)
                .is_err_and(|e| e.code == "drive.reconciliation_required")
        );
        assert!(TIMES.with_borrow(VecDeque::is_empty));
        assert!(matches!(
            host.cell
                .host()
                .cell()
                .map_err(|error| error.explanation)?
                .claim_perform()?,
            norn_cell::ClaimOutcome::OutcomeUnknown(_)
        ));
    }
    let retry = fixture.open("expired.db", &config())?.handle(&release);
    refused(&retry);
    assert!(retry.body.contains("drive.reconciliation_required"));
    let state = fixture.state()?;
    assert_eq!((state.patches, state.effects), (0, 0));
    Ok(())
}

fn require_pack_seal_on_ordinary_reopen(path: &std::path::Path) -> Test {
    use super::{HostStore, NativeEngine};

    let engine = NativeEngine::open_read_only(path)?;
    let source = HostStore::read_binding(&engine, HostStore::<NativeEngine>::SOURCE_BINDING)?
        .ok_or("missing source binding")?;
    let pin = HostStore::read_binding(&engine, "packSealPolicy")?.ok_or("missing pack seal")?;
    assert_eq!(
        pin,
        HostStore::<NativeEngine>::enterprise_pack_seal(&source)?
    );
    let active = HostStore::read_active_definitions(&engine)?.ok_or("missing definitions")?;
    let stored = HostStore::read_pack_seal(&engine, &active)?;
    assert_eq!(stored, Some(pin));
    assert!(
        crate::host::PackSeal::check_reopen(None, stored.as_deref())
            .is_err_and(|e| e.code == "defs.sealed")
    );
    Ok(())
}

#[test]
fn restored_pending_release_keeps_its_source_binding_and_dispatch_fence() -> Test {
    let fixture = Fixture::new()?;
    let release = request(RELEASE, &fixture.reviewer);
    drop(fixture.pending_release("original.db")?);
    require_pack_seal_on_ordinary_reopen(&fixture.path("original.db"))?;
    let restored = fixture.path("restored.db");
    let report = crate::cell_restore::restore_cell(
        &fixture.path("original.db"),
        &restored,
        &fixture.path("staging"),
        None,
        false,
    )?;
    assert_eq!(report["restored"]["fencedCommands"], 1);
    require_pack_seal_on_ordinary_reopen(&restored)?;
    assert!(
        LocalCell::open_file(&restored, demo_scope(), NOW, &LocalCellPacks::default()).is_err_and(
            |error| error.explanation == "this cell requires its bound enterprise source"
        )
    );
    let host = fixture.open("restored.db", &config())?;
    assert!(matches!(
        host.cell
            .host()
            .cell()
            .map_err(|error| error.explanation)?
            .claim_perform()?,
        norn_cell::ClaimOutcome::HeadFenced { .. }
    ));
    let retry = host.handle(&release);
    refused(&retry);
    assert!(retry.body.contains("drive.reconciliation_required"));
    let state = fixture.state()?;
    assert_eq!((state.patches, state.effects), (0, 0));
    Ok(())
}

#[test]
fn recorded_result_needs_current_authority_and_a_matching_new_version_after_restart() -> Test {
    use norn_cell::ClaimOutcome;
    use norn_ir::{RuntimeObject, RuntimeValue};

    let fixture = Fixture::new()?;
    let release = request(RELEASE, &fixture.reviewer);
    for (db, evidence, file, mutation) in [
        ("recorded.db", "\"v2\"", Fault::AlreadyRenamed, None),
        ("other-tag.db", "\"v3\"", Fault::AlreadyRenamed, None),
        ("old-tag.db", "\"v1\"", Fault::ReusedTag, None),
        ("failed.db", "\"v2\"", Fault::AlreadyRenamed, Some("ok")),
        ("extra.db", "\"v2\"", Fault::AlreadyRenamed, Some("extra")),
    ] {
        let host = fixture.pending_release(db)?;
        {
            let mut cell = host.cell.host().cell().map_err(|error| error.explanation)?;
            let ClaimOutcome::Fresh(command) = cell.claim_perform()? else {
                return Err("expected one staged command".into());
            };
            let mut result = RuntimeObject::from([
                ("ok".into(), RuntimeValue::Bool(true)),
                ("command".into(), RuntimeValue::String(command.id.0.clone())),
                ("name".into(), RuntimeValue::String("reviewed.txt".into())),
                ("revision".into(), RuntimeValue::String(evidence.into())),
            ]);
            if let Some(field) = mutation {
                let _previous = result.insert(field.to_owned(), RuntimeValue::Bool(false));
            }
            assert!(cell.complete_perform(&command, result)?.is_some());
        }
        drop(host);
        let reopened = fixture.open(db, &config())?;
        let before = reopened.cell.head_commit_seq();
        fixture.state()?.fault = Fault::PermissionRemoved;
        refused(&reopened.handle(&release));
        assert_eq!(before, reopened.cell.head_commit_seq());
        fixture.state()?.fault = file;
        if evidence == "\"v2\"" && mutation.is_none() {
            let receipt = approved(&reopened.handle(&release))?;
            assert_eq!(receipt["outcome"], "replayed");
            assert_eq!(receipt["delivery"]["revision"], evidence);
            assert_eq!(approved(&reopened.handle(&release))?, receipt);
        } else {
            let retry = reopened.handle(&release);
            refused(&retry);
            if mutation.is_some() {
                assert!(retry.body.contains("drive.reconciliation_required"));
            }
            refused(&reopened.handle(&request(RECORD, &fixture.reviewer)));
            assert_eq!(before, reopened.cell.head_commit_seq());
        }
        let state = fixture.state()?;
        assert_eq!((state.patches, state.effects), (0, 0));
    }
    Ok(())
}

#[test]
fn failed_condition_unknown_answer_and_revocation_never_duplicate_a_write() -> Test {
    let fixture = Fixture::new()?;
    for (name, fault, effects) in [
        ("conditional.db", Fault::Precondition, 0),
        ("uncertain.db", Fault::LostAnswer, 1),
        ("reply-tenant.db", Fault::WrongReplyTenant, 1),
        ("reply-name.db", Fault::WrongReplyName, 1),
        ("readback-tenant.db", Fault::WrongReadbackTenant, 1),
        ("readback-version.db", Fault::WrongReadbackVersion, 1),
        ("revoked.db", Fault::AfterWrite, 1),
    ] {
        {
            let mut state = fixture.state()?;
            state.patches = 0;
            state.effects = 0;
        }
        let host = fixture.ready(name)?;
        fixture.state()?.fault = fault;
        let release = request(RELEASE, &fixture.reviewer);
        refused(&host.handle(&release));
        drop(host);
        fixture.state()?.fault = Fault::None;
        let host = fixture.open(name, &config())?;
        let retry = host.handle(&release);
        if fault == Fault::AfterWrite {
            assert_eq!(approved(&retry)?["outcome"], "replayed");
        } else {
            refused(&retry);
            assert!(retry.body.contains("drive.reconciliation_required"));
        }
        let state = fixture.state()?;
        assert_eq!((state.patches, state.effects), (1, effects));
    }
    Ok(())
}

#[test]
fn native_startup_checks_separate_scoped_files_and_listener() -> Test {
    let data = tempfile::tempdir()?;
    let db = data.path().join("drive.db");
    let policy = data.path().join("config.json");
    let credential = tempfile::NamedTempFile::new_in(data.path())?;
    let app: Vec<Box<RawValue>> =
        serde_json::from_str(include_str!("../../../tests/fixtures/drive.generated.json"))?;
    let open = || DriveHost::open(&db, &demo_scope(), &policy, credential.path(), &app);
    std::fs::write(&policy, config().to_string())?;
    std::fs::write(
        credential.path(),
        json!({"org":"other","env":"dev","token":SECRET}).to_string(),
    )?;
    assert!(open().is_err());
    std::fs::write(
        credential.path(),
        json!({"org":"org_demo","env":"dev","token":SECRET,(SECRET):true}).to_string(),
    )?;
    assert!(open().is_err_and(|message| !message.contains(SECRET)));
    std::fs::write(credential.path(), SECRET)?;
    std::fs::write(&policy, vec![b' '; 65_537])?;
    assert!(open().is_err());
    assert!(!db.exists());
    std::fs::write(&policy, config().to_string())?;
    let host = open()?;
    assert!(host.serve("0.0.0.0:0".parse()?, |_bound| {}).is_err());
    assert!(open().is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(credential.path(), std::fs::Permissions::from_mode(0o640))?;
        assert!(open().is_err());
    }
    Ok(())
}

#[test]
fn identical_directory_and_file_ids_stay_separate_between_issuers() -> Test {
    let fixture = Fixture::new()?;
    let first = fixture.open("first.db", &config())?;
    let mut other = config();
    other["directory"]["tenant"] = json!(OTHER);
    let second = fixture.open("second.db", &other)?;
    let mut payload = claims(MAKER);
    payload["tid"] = json!(OTHER);
    payload["iss"] = json!(format!("https://login.microsoftonline.com/{OTHER}/v2.0"));
    let peer = fixture.state()?.sign(&payload);
    refused(&first.handle(&request(PROPOSE, &peer)));
    refused(&second.handle(&request(PROPOSE, &fixture.maker)));
    assert_eq!(fixture.state()?.exchanges, 0);
    {
        let session = first
            .session(&fixture.maker)
            .map_err(|error| error.explanation)?;
        let access = first
            .write_access(&session)
            .map_err(|error| error.explanation)?;
        assert!(second.write_access(&session).is_err());
        assert!(access.observation().session(&second).is_err());
        assert!(second.record(access.observation()).is_err());
    }
    approved(&first.handle(&request(PROPOSE, &fixture.maker)))?;
    let mut proposal = request(PROPOSE, &peer);
    proposal.body = proposal.body.replace("reviewed.txt", "second.txt");
    approved(&second.handle(&proposal))?;
    refused(&second.handle(&request(RECORD, &fixture.maker)));
    refused(&first.handle(&request(RECORD, &peer)));
    drop(first);
    drop(second);
    assert!(fixture.open("first.db", &other).is_err());
    assert!(fixture.open("second.db", &config()).is_err());
    for (db, settings, token, tenant, name) in [
        ("first.db", config(), &fixture.maker, TENANT, "reviewed.txt"),
        ("second.db", other, &peer, OTHER, "second.txt"),
    ] {
        let host = fixture.open(db, &settings)?;
        let record = approved(&host.handle(&request(RECORD, token)))?;
        assert_eq!(
            record["values"]["requester"],
            format!("user:entra:{tenant}:{MAKER}")
        );
        assert_eq!(record["values"]["requested"], name);
    }
    assert_eq!(fixture.state()?.patches, 0);
    Ok(())
}

fn require_provisioned_marker(fixture: &Fixture, bound: &str) -> Test {
    let mut artifacts = super::decode_base_artifacts(&fixture.app).map_err(|e| e.explanation)?;
    artifacts.push(serde_json::from_str(super::PROCESS)?);
    let (model, input) = super::prepare_base(
        &crate::change_lock::ChangeLock::default().whenever_free(),
        None,
        &demo_scope(),
        &artifacts,
        NOW,
    )
    .map_err(|e| e.explanation)?;
    for diff in [
        json!({"enterpriseSource":bound}),
        json!({"enterpriseSource":bound, "packSealPolicy":bound}),
    ] {
        let mut incomplete = input.clone();
        incomplete.diff = diff;
        let engine = super::NativeEngine::open_in_memory()?;
        assert!(matches!(
            super::HostStore::provision_definitions(engine, model.clone(), &incomplete, &demo_scope().key()),
            Err(norn_cell::CellError::DefinitionMigrationRefused(reason))
                if reason.contains("dedicated pack seal")
        ));
    }
    let path = fixture.path("unbound.db");
    let engine = super::NativeEngine::open(&path, super::StoreOptions::default())?;
    let mut ordinary =
        super::HostStore::provision_definitions(engine, model, &input, &demo_scope().key())?;
    ordinary.bind("enterpriseSource", bound)?;
    drop(ordinary);
    let engine = super::NativeEngine::open(&path, super::StoreOptions::default())?;
    let active =
        super::HostStore::read_active_definitions(&engine)?.ok_or("missing installation")?;
    assert!(matches!(
        super::HostStore::read_pack_seal(&engine, &active),
        Err(norn_cell::CellError::LedgerCorrupt { seq: 1, reason }) if reason.contains("enterprise source")
    ));
    drop(engine);
    assert!(fixture.open("unbound.db", &config()).is_err());
    Ok(())
}

fn require_closed_routes(host: &DriveHost, token: &str) {
    for route in crate::route_table::ROUTE_TABLE {
        if route.method == "GET" && route.template == ITEM {
            continue;
        }
        let path = route
            .template
            .replace("{type}", "drive.Rename")
            .replace("{actionId}", "other")
            .replace("{viewId}", "other")
            .replace("{goalId}", "other")
            .replace("{id}", "other")
            .replace("{org}", "org_demo")
            .replace("{env}", "dev")
            .replace("{repo}", "other");
        assert!(!path.contains('{'), "{route:?}");
        let mut req = request(&path, token);
        route.method.clone_into(&mut req.method);
        req.body = if route.method == "GET" {
            String::new()
        } else {
            intent().to_string()
        };
        let result = host.handle(&req);
        assert_eq!(result.status, 403, "{route:?}");
        refused(&result);
    }
}

#[test]
fn isolated_cell_has_no_generic_guest_or_dev_fallback() -> Test {
    let fixture = Fixture::new()?;
    let mut wrong = config();
    wrong["directory"]["groups"][REVIEWERS] = json!("owner");
    assert!(fixture.open("not-created.db", &wrong).is_err());
    wrong = config();
    wrong["directory"]["scope"]["orgId"] = json!("other");
    assert!(fixture.open("not-created.db", &wrong).is_err());
    let host = fixture.open("isolated.db", &config())?;
    assert!(fixture.open("isolated.db", &config()).is_err());
    let first = host
        .cell
        .host()
        .cell()
        .map_err(|error| error.explanation)?
        .owner()
        .export_record(1)?
        .ok_or("missing first commit")?;
    let bound = first
        .bindings
        .get("enterpriseSource")
        .ok_or("missing source binding")?;
    assert_eq!(bound.len(), 64);
    require_provisioned_marker(&fixture, bound)?;
    let initial = first
        .definition_install
        .ok_or("missing initial definitions")?;
    assert_eq!(
        initial.diff["enterpriseSource"].as_str(),
        Some(bound.as_str())
    );
    require_closed_routes(&host, &fixture.maker);
    assert_eq!(fixture.state()?.discoveries, 0);
    for path in [
        "/v1/objects/drive.Rename",
        "/v1/me",
        "/mcp",
        "/v1/definitions",
        "/v1/views/other",
        "/v1/objects/drive.Rename/file:reveal",
        "/v2/actions/other",
    ] {
        refused(&host.handle(&request(path, &fixture.maker)));
    }
    for query in [
        "",
        "orgId=org_demo&environmentId=stage",
        "orgId=other&environmentId=dev",
        "orgId=org_demo&environmentId=dev&orgId=org_demo",
    ] {
        let mut req = request(ITEM, &fixture.maker);
        req.query = query.into();
        refused(&host.handle(&req));
    }
    {
        let _guard = host
            .serial
            .try_lock()
            .map_err(|_error| "unexpected contention")?;
        let busy = host.handle(&request(ITEM, &fixture.maker));
        assert_eq!(busy.status, 503);
        assert!(busy.body.contains("drive.busy"));
    }
    let mut repeated = request(ITEM, &fixture.maker);
    repeated.headers.insert(
        "authorization".into(),
        vec![format!("Bearer {}", fixture.maker); 2],
    );
    refused(&host.handle(&repeated));
    let mut anonymous = request(PROPOSE, "");
    anonymous.headers.clear();
    "{".clone_into(&mut anonymous.body);
    assert_eq!(host.handle(&anonymous).status, 403);
    let mut mixed = request(ITEM, &fixture.maker);
    mixed.body = intent().to_string();
    refused(&host.handle(&mixed));
    let mut empty = request(PROPOSE, &fixture.maker);
    empty.body.clear();
    refused(&host.handle(&empty));
    let mut oversize = request(PROPOSE, &fixture.maker);
    oversize.body.push_str(&" ".repeat(4096));
    refused(&host.handle(&oversize));
    for header in [
        "x-norn-dev-token",
        "x-norn-actor",
        "x-norn-roles",
        "x-norn-guest",
    ] {
        let mut req = request(ITEM, &fixture.maker);
        req.headers.insert(header.into(), vec!["owner".into()]);
        refused(&host.handle(&req));
    }
    assert_eq!(fixture.state()?.exchanges, 0);
    Ok(())
}
