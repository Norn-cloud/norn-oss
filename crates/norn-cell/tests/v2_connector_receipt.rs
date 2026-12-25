use crate::hegel_support::{assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use norn_cell::function_receipt::ReceiptIntakeError;
use norn_cell::{
    CellError, ClaimOutcome, Model, SqliteCell, StoreOptions, function_command_record_type,
    kernel_record_types_recording_claim_deltas,
};
use norn_checker::{
    EntityArtifactSetContext, TOOL_EFFECT_EXTENSION, check_artifact_set, decode_artifact_json,
};
use norn_ir::function::{
    CacheOrigin, Digest, ExecutionProvenance, FunctionOutcome, FunctionReceipt, ResourceUse,
    SuccessOutcome, output_manifest_digest,
};
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef, RuntimeValue};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::connector_function::dispatched_from_command;
use norn_kernel::result_reconciliation::{
    Completion, DispatchedCommand, InvalidReceipt, ReceiptValidator, RefusalReason,
    ResultAuthorizer, ResultAuthzRequest, ResultChecks, ResultDenial,
};
use norn_kernel::world::outbox_ledger::OutboxLedgerRefusal;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost, DecisionTurn,
    FactEvent, FactKey, FactMutation, FactVersion, FactWrite, Generation, LogicalTime, TypeCatalog,
    World, commit_action,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::common;

type TestResult = Result<(), Box<dyn Error>>;
type Sqlite = SqliteCell<FactEvent, JsonObject, JsonObject>;

const ORDER: &str = "order.Order";
const SCOPE: &str = "org_demo/dev";
const EXECUTOR: &str = "pool.payments-connector";
const AUTHORITY_ID: &str = "svc.payments";
const NOW_MS: u64 = 10_000;

fn sha(fill: char) -> Digest {
    Digest(format!("sha256:{}", fill.to_string().repeat(64)))
}
fn decode<T: DeserializeOwned>(value: Value) -> Result<T, Box<dyn Error>> {
    Ok(serde_json::from_value(value)?)
}

#[derive(Default)]
struct ProviderState {
    seen_keys: Vec<String>,
    charges: BTreeMap<String, String>,
    effects_applied: u64,
}
struct HttpProvider {
    addr: SocketAddr,
    state: Arc<Mutex<ProviderState>>,
    handle: Option<JoinHandle<()>>,
}

#[rustfmt::skip]
impl HttpProvider {
    fn start() -> Result<Self, Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let (addr, state) = (listener.local_addr()?, Arc::new(Mutex::new(ProviderState::default())));
        let shared = Arc::clone(&state);
        let handle = thread::spawn(move || {
            for incoming in listener.incoming() {
                let Ok(stream) = incoming else { break; };
                if !matches!(handle_http(stream, &shared), Ok(true)) { break; }
            }
        });
        Ok(Self { addr, state, handle: Some(handle) })
    }
    fn post_charge(&self, key: &str, body: &str) -> Result<(u16, Value), Box<dyn Error>> {
        let mut stream = TcpStream::connect(self.addr)?;
        let req = format!("POST /charges HTTP/1.1\r\nHost: localhost\r\nIdempotency-Key: {key}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(req.as_bytes())?;
        stream.flush()?;
        let mut raw = String::new();
        stream.read_to_string(&mut raw)?;
        let (head, payload) = raw.split_once("\r\n\r\n").ok_or("malformed HTTP reply")?;
        let status = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse::<u16>().ok()).ok_or("missing HTTP status")?;
        Ok((status, serde_json::from_str(payload)?))
    }
    fn snapshot(&self) -> Result<(Vec<String>, u64), Box<dyn Error>> {
        let guard = self.state.lock().map_err(|e| e.to_string())?;
        Ok((guard.seen_keys.clone(), guard.effects_applied))
    }
}

#[rustfmt::skip]
impl Drop for HttpProvider {
    fn drop(&mut self) {
        if let Ok(mut s) = TcpStream::connect(self.addr) && s.write_all(b"POST /shutdown HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").is_ok() {
            drop(s.flush());
        }
        if let Some(h) = self.handle.take() { drop(h.join()); }
    }
}

#[rustfmt::skip]
fn handle_http(mut stream: TcpStream, state: &Arc<Mutex<ProviderState>>) -> std::io::Result<bool> {
    let mut reader = BufReader::new(&mut stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 { return Ok(true); }
    let path = request_line.split_whitespace().nth(1).unwrap_or("/");
    let (mut idem_key, mut content_len) = (String::new(), 0_usize);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() { break; }
        if let Some((name, val)) = line.trim().split_once(':') {
            if name.eq_ignore_ascii_case("idempotency-key") { val.trim().clone_into(&mut idem_key); }
            else if name.eq_ignore_ascii_case("content-length") { content_len = val.trim().parse().unwrap_or(0); }
        }
    }
    let mut body = vec![0_u8; content_len];
    if content_len > 0 { reader.read_exact(&mut body)?; }
    drop(reader);
    if path == "/shutdown" { stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?; stream.flush()?; return Ok(false); }
    let reply_body = if let Ok(mut g) = state.lock() {
        g.seen_keys.push(idem_key.clone());
        let charge_id = if let Some(id) = g.charges.get(&idem_key) { id.clone() } else {
            g.effects_applied = g.effects_applied.saturating_add(1);
            let id = format!("chg-{}", g.effects_applied); g.charges.insert(idem_key.clone(), id.clone()); id
        };
        json!({"charge_id": charge_id, "idempotency_key": idem_key, "effects_applied": g.effects_applied}).to_string()
    } else { "{}".to_owned() };
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply_body}", reply_body.len());
    stream.write_all(reply.as_bytes())?; stream.flush()?; Ok(true)
}

struct AllowV2<'a>(&'a V2Policy);
#[rustfmt::skip]
impl ActionAuthorizer for AllowV2<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> { Some(self.0) }
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
}

#[derive(Clone, Copy)]
struct ReceiptPolicy {
    allowed_authority: &'static str,
    allow: bool,
}
#[rustfmt::skip]
impl ResultAuthorizer for ReceiptPolicy {
    fn authorize(&self, req: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        if self.allow && req.authority.id == self.allowed_authority { Ok(()) } else { Err(ResultDenial { reason: "authority denied".to_owned() }) }
    }
}
#[rustfmt::skip]
impl ReceiptValidator for ReceiptPolicy {
    fn validate(&self, _: &DispatchedCommand, receipt: &FunctionReceipt) -> Result<(), InvalidReceipt> {
        let FunctionOutcome::Success(s) = &receipt.outcome else { return Err(InvalidReceipt { reason: "non-success".to_owned() }); };
        if receipt.attempt == 1 && output_manifest_digest(&s.outputs, &s.summary).ok().as_ref() == Some(&s.output_manifest) { Ok(()) }
        else { Err(InvalidReceipt { reason: "invalid receipt contract".to_owned() }) }
    }
}

struct Pack {
    model: Model,
    policy: V2Policy,
    dispatch_idem: ActionRoot,
    dispatch_none: ActionRoot,
    confirm: ActionRoot,
    wrong_receiver: ActionRoot,
    wrong_manifest: ActionRoot,
}

#[rustfmt::skip]
fn build_pack() -> Result<Pack, Box<dyn Error>> {
    let (ext, m_ok, m_other, prof) = ("norn.v2/1.0.0", sha('a'), sha('b'), sha('c'));
    let st = json!({"kind": "enum", "values": ["confirmed", "dispatched", "draft"]});
    let env = |id: &str, kind: &str, name: &str, payload: Value| -> Result<ArtifactEnvelope, Box<dyn Error>> {
        decode_artifact_json(&json!({"artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": kind, "lifecycle": "draft", "name": name, "namespace": "order", "payload": payload, "provenance": {"source": "authoring_sdk"}, "scope": {"orgId": "org_demo", "environmentId": "dev"}, "version": "1.0.0"})).map_err(|diags| format!("{diags:?}").into())
    };
    let order_obj = json!({"name": ORDER, "identity": [{"name": "primary", "properties": ["order_id"]}], "properties": [{"id": "order_id", "type": {"kind": "text"}}, {"id": "status", "type": {"kind": "enum", "values": [{"value": "draft"}, {"value": "dispatched"}, {"value": "confirmed"}]}, "default": "draft"}, {"id": "receipt_digest", "type": {"kind": "text"}, "constraints": {"nullable": true}}, {"id": "charge_id", "type": {"kind": "text"}, "constraints": {"nullable": true}}], "lifecycles": [{"property": "status", "initial": ["draft"], "terminal": ["confirmed"], "transitions": [{"id": "dispatch", "from": ["draft"], "to": "dispatched"}, {"id": "confirm", "from": ["dispatched"], "to": "confirmed"}]}]});
    let entity = env("order.Order.entity", "entity", "Order", json!({"entityVersion": "2.0", "objectType": order_obj, "extensions": {ext: {"object": {"name": ORDER, "version": "1.0.0", "properties": {"order_id": {"type": {"kind": "text", "maxBytes": 64}}, "status": {"type": st}, "receipt_digest": {"type": {"kind": "text", "maxBytes": 128}}, "charge_id": {"type": {"kind": "text", "maxBytes": 64}}}}}}}))?;
    let conn = env("order.payments.connector", "connector", "payments", json!({"auth": {"authId": "pay_key", "kind": "api_key", "name": "Authorization", "placement": "header", "prefix": "Bearer ", "secretRef": "secrets.pay"}, "connectorVersion": "0.1", "mappings": [{"externalSource": "pay", "kind": "external_id", "resourceId": "charges", "sourcePath": "/id", "targetObjectKind": ORDER}], "resources": [{"cursorParam": "after", "endpoint": "/charges", "itemsPath": "/data", "kind": "cursor", "missingItemsIsEmpty": true, "nextCursorPath": "/data/0/id", "resourceId": "charges"}], "extensions": {TOOL_EFFECT_EXTENSION: {"bindings": [{"id": "charge_idem", "effect": {"kind": "command", "providerKey": "idempotencyKey"}, "inputSchema": {"type": "object", "properties": {"idempotencyKey": {"type": "string"}}}}, {"id": "charge_status", "effect": {"kind": "query"}}, {"id": "charge_none", "effect": {"kind": "command", "reconcile": "charge_status"}, "inputSchema": {"type": "object", "properties": {}}}]}}}))?;
    let cst = |id: &str, val: &str| json!({"ruleId": id, "ruleVersion": "3", "params": {}, "output": st, "slice": [], "program": {"params": [], "body": {"result": 0, "lets": [{"id": 0, "ty": st, "op": {"kind": "const", "value": {"kind": "enum", "value": val}}}]}}});
    let mk_disp = |aid: &str, dedup: &str, tool: &str| json!({"actionId": aid, "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true, "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}, "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false}, "writes": [{"entityKind": ORDER, "change": "modified"}], "extensions": {ext: {"action": {"contract": {"actionId": aid, "actionVersion": "2", "bindings": [{"mode": "pin", "name": "order", "objectType": ORDER}]}, "inputSchema": {}, "slice": [], "preconditions": [], "refusals": [], "scope": [], "writes": [{"binding": "order", "objectType": ORDER, "property": "status", "rule": cst(&format!("{aid}.status"), "dispatched")}], "commands": [{"connector": "order.payments.connector", "operation": "create", "doctype": "Charge", "fields": {"order": "ids.order"}, "functionBinding": {"manifestDigest": m_ok.0, "executionProfile": prof.0, "receivingAction": "order.confirm", "authority": {"kind": "service", "id": AUTHORITY_ID}, "runBinding": "order", "dedupContract": dedup, "toolBinding": tool, "deadlineAfter": "PT1H", "freshness": "relevant_state", "pinBindings": ["order"], "retry": {"maxAttempts": 2, "maxCostUnits": 10}}}]}}}});
    let mk_conf = |aid: &str, m: &Digest| json!({"actionId": aid, "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true, "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}, "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false}, "writes": [{"entityKind": ORDER, "change": "modified"}], "extensions": {ext: {"action": {"contract": {"actionId": aid, "actionVersion": "2", "bindings": [{"mode": "pin", "name": "order", "objectType": ORDER}]}, "inputSchema": {"receipt": {"kind": "text", "maxBytes": 128}}, "slice": [], "preconditions": [], "refusals": [], "scope": [], "writes": [{"binding": "order", "objectType": ORDER, "property": "status", "rule": cst(&format!("{aid}.status"), "confirmed")}], "acceptReceipt": {"binding": "order", "referenceField": "receipt", "manifestDigest": m.0, "digestProperty": "receipt_digest", "resultBindings": {"charge_id": "charge_id"}}}}}});
    let (d_idem, d_none, c_ok, c_wr, c_mismatch) = (mk_disp("order.dispatch", "operationKeyIdempotent", "charge_idem"), mk_disp("order.dispatch_unqualified", "none", "charge_none"), mk_conf("order.confirm", &m_ok), mk_conf("order.wrong_receiver", &m_ok), mk_conf("order.wrong_manifest", &m_other));
    let artifacts = vec![entity, conn, env("order.dispatch.action", "action", "dispatch", d_idem.clone())?, env("order.dispatch_unqualified.action", "action", "dispatch_unqualified", d_none.clone())?, env("order.confirm.action", "action", "confirm", c_ok.clone())?, env("order.wrong_receiver.action", "action", "wrong_receiver", c_wr.clone())?, env("order.wrong_manifest.action", "action", "wrong_manifest", c_mismatch.clone())?];
    let registry = BTreeSet::new();
    let errs: Vec<_> = check_artifact_set(&artifacts, &EntityArtifactSetContext { registry: &registry, base: &[], tenant: None }).into_iter().filter(norn_checker::Diagnostic::is_error).collect();
    assert!(errs.is_empty(), "pack must pass Ring-0 admission: {errs:?}");
    let policy = V2Policy::from_artifacts(&artifacts).map_err(|e| format!("v2 policy: {e}"))?;
    let mut defs = kernel_record_types_recording_claim_deltas();
    defs.push(function_command_record_type());
    defs.push(decode::<ObjectTypeDef>(order_obj)?);
    Ok(Pack { model: Model::from_definitions(&defs, &[])?, policy, dispatch_idem: decode(d_idem)?, dispatch_none: decode(d_none)?, confirm: decode(c_ok)?, wrong_receiver: decode(c_wr)?, wrong_manifest: decode(c_mismatch)? })
}

#[rustfmt::skip]
fn open_cell(path: &Path, model: &Model, allow: bool) -> Result<Sqlite, Box<dyn Error>> {
    let mut cell = Sqlite::open(path, model.clone(), StoreOptions::default(), SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    cell.set_result_authorizer(Some(Box::new(ReceiptPolicy { allowed_authority: AUTHORITY_ID, allow })));
    Ok(cell)
}

#[rustfmt::skip]
fn seed_order(cell: &mut Sqlite, id: &str, status: &str) -> TestResult {
    let (key, values): (FactKey, JsonObject) = (FactKey::new(ORDER, id), decode(json!({"order_id": id, "status": status}))?);
    cell.commit(CellCommit { writes: vec![FactWrite { key: key.clone(), expected: FactVersion::ABSENT, mutation: FactMutation::Put { values: values.clone() } }], events: vec![FactEvent::Created { key, values }], ..CellCommit::empty() })?;
    Ok(())
}

#[test]
fn order_creation_requires_the_values_written_in_the_same_commit() -> TestResult {
    let (pack, dir) = (build_pack()?, tempfile::tempdir()?);
    let path = dir.path().join("created.sqlite");
    let mut cell = open_cell(&path, &pack.model, true)?;
    let key = FactKey::new(ORDER, "ord-1");
    let values = decode(json!({"order_id":"ord-1","status":"draft"}))?;
    let forged = decode(json!({"order_id":"ord-1","status":"confirmed"}))?;
    let result = cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: key.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        }],
        events: vec![FactEvent::Created {
            key: key.clone(),
            values: forged,
        }],
        ..CellCommit::empty()
    });
    assert!(matches!(
        result,
        Err(norn_kernel::CommitError::Host(
            CellError::HistoricalValueUnproven(_)
        ))
    ));
    assert_eq!(cell.load(&key)?.version, FactVersion::ABSENT);
    seed_order(&mut cell, "ord-1", "draft")?;
    drop(cell);
    let reopened = open_cell(&path, &pack.model, true)?;
    assert_eq!(reopened.load(&key)?.version, FactVersion(1));
    Ok(())
}

#[rustfmt::skip]
fn invoke_v2(cell: &mut Sqlite, pack: &Pack, action: &ActionRoot, aid: &str, key: &str, body: Value) -> Result<ActionOutcome, String> {
    let (types, authz, input) = (TypeCatalog::new(pack.model.object_types()), AllowV2(&pack.policy), serde_json::from_value::<JsonObject>(body).map_err(|e| e.to_string())?);
    let request = ActionCall { action, action_artifact_id: aid, action_version: "1.0.0", scope: BTreeMap::from([("orgId".to_owned(), "org_demo".to_owned()), ("environmentId".to_owned(), "dev".to_owned())]), actor: "user:ops".to_owned(), approved_intent: None, input, idempotency_key: key.to_owned(), object_type: None, trace: None, turn: DecisionTurn { id: format!("turn-{key}"), now: LogicalTime::from_millis(NOW_MS), world: World::Main, consumes: None }, seen: norn_kernel::SeenRecords::NotGiven };
    commit_action(cell, &types, &request, &authz).map_err(|r| if let norn_kernel::ActionRefusal::V2Domain { refusal, .. } = &r { refusal.code.clone() } else { r.code().to_owned() })
}

#[rustfmt::skip]
fn make_receipt(d: &DispatchedCommand, charge_id: &str) -> Result<FunctionReceipt, Box<dyn Error>> {
    let summary = BTreeMap::from([("charge_id".to_owned(), RuntimeValue::String(charge_id.to_owned()))]);
    Ok(FunctionReceipt { command_id: d.invocation.command_id.clone(), run: d.invocation.run.clone(), attempt: 1, dispatch: d.dispatch.clone(), manifest: d.invocation.manifest.clone(), execution_profile: d.execution_profile.clone(), input_identity: d.input_identity.clone(), dependency_token: d.dependency_token.clone(), outcome: FunctionOutcome::Success(SuccessOutcome { output_manifest: output_manifest_digest(&[], &summary)?, outputs: Vec::new(), summary }), provenance: ExecutionProvenance { executor: EXECUTOR.to_owned(), placement: "payments-pool/node-1".to_owned(), runtime: sha('5') }, resources: ResourceUse { cpu_millis: 1, wall_millis: 5, peak_memory_bytes: 0, output_bytes: 0, fuel: None }, cache: CacheOrigin::Miss {} })
}

#[test]
fn connector_function_crash_recovery_dedup_and_single_use_commit() {
    assert_hegel(3, |tc| {
        let key = draw(&tc, "key-[a-z]{1,14}");
        check_dedup(&key).unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn idempotent_command_recovers_once() -> TestResult {
    check_dedup("key-payment")
}

#[rustfmt::skip]
fn check_dedup(key: &str) -> TestResult {
    let (pack, provider, dir) = (build_pack()?, HttpProvider::start()?, tempfile::tempdir()?);
    let path = dir.path().join("cell.sqlite");
    let mut cell = open_cell(&path, &pack.model, true)?;
    seed_order(&mut cell, "ord-1", "draft")?;
    assert!(matches!(invoke_v2(&mut cell, &pack, &pack.dispatch_idem, "order.dispatch.action", "disp-1", json!({"ids": {"order": "ord-1"}, "input": {}})), Ok(ActionOutcome::Committed { .. })));
    assert_eq!(cell.load(&FactKey::new(ORDER, "ord-1"))?.version, FactVersion(2));

    let ClaimOutcome::Fresh(cmd0) = cell.claim_perform()? else { return Err("expected fresh gen-0 claim".into()); };
    let (status0, reply0) = provider.post_charge(&cmd0.idempotency_key.0, r#"{"order":"ord-1"}"#)?;
    assert_eq!((cmd0.generation, status0, reply0.get("charge_id").and_then(Value::as_str)), (Generation(0), 200, Some("chg-1")));
    assert_eq!(provider.snapshot()?, (vec![cmd0.idempotency_key.0.clone()], 1));
    drop(cell);

    let mut rec = open_cell(&path, &pack.model, true)?;
    assert_eq!(rec.claim_perform()?, ClaimOutcome::OutcomeUnknown(cmd0.clone()));
    assert!(matches!(rec.perform(), Err(CellError::PerformOutcomeUnknown { generation: 0, .. })));
    let reissued = rec.reissue_idempotent_connector_command(&cmd0.id)?;
    assert_eq!((reissued.generation, &reissued.idempotency_key), (Generation(1), &cmd0.idempotency_key));
    let ClaimOutcome::Fresh(cmd1) = rec.claim_perform()? else { return Err("expected fresh gen-1 claim".into()); };
    assert_eq!((cmd1.generation, &cmd1.idempotency_key), (Generation(1), &cmd0.idempotency_key));
    let (status1, reply1) = provider.post_charge(&cmd1.idempotency_key.0, r#"{"order":"ord-1"}"#)?;
    assert_eq!((status1, reply1.get("charge_id").and_then(Value::as_str)), (200, Some("chg-1")));
    assert_eq!(provider.snapshot()?, (vec![cmd0.idempotency_key.0.clone(), cmd1.idempotency_key.0.clone()], 1));

    let (dispatched0, _) = dispatched_from_command(&cmd0)?.ok_or("gen-0 binding")?;
    let stale_receipt = make_receipt(&dispatched0, "chg-1")?;
    let ok_pol = ReceiptPolicy { allowed_authority: AUTHORITY_ID, allow: true };
    let checks = ResultChecks { authorizer: &ok_pol, validator: &ok_pol };
    assert!(matches!(rec.retain_function_receipt(&dispatched0, &Completion { receipt: &stale_receipt, command: &cmd0.id, generation: Generation(0), authenticated_executor: Some(EXECUTOR) }, &checks), Err(ReceiptIntakeError::NotPending)));

    let (dispatched1, binding1) = dispatched_from_command(&cmd1)?.ok_or("gen-1 binding")?;
    assert_eq!(binding1.receiving_action, "order.confirm");
    let receipt1 = make_receipt(&dispatched1, "chg-1")?;
    assert!(rec.complete_perform(&cmd1, decode(serde_json::to_value(&receipt1)?)?)?.is_some());
    drop(rec);

    let mut after_rec = open_cell(&path, &pack.model, true)?;
    let ClaimOutcome::Recorded { command: redel, performed } = after_rec.claim_perform()? else { return Err("expected recorded gen-1 delivery".into()); };
    assert_eq!((redel.generation, provider.snapshot()?.0.len()), (Generation(1), 2));
    let rec_rcpt: FunctionReceipt = decode(serde_json::to_value(&performed.input)?)?;
    let digest = after_rec.retain_function_receipt(&dispatched1, &Completion { receipt: &rec_rcpt, command: &cmd1.id, generation: Generation(1), authenticated_executor: Some(EXECUTOR) }, &checks)?;

    let (before_commit, after_commit) = (dir.path().join("before.sqlite"), dir.path().join("after.sqlite"));
    common::crash_image(&path, &before_commit);
    let conf_in = json!({"ids": {"order": "ord-1"}, "input": {"receipt": digest.0}});
    assert!(matches!(invoke_v2(&mut after_rec, &pack, &pack.confirm, "order.confirm.action", key, conf_in.clone()), Ok(ActionOutcome::Committed { .. })));
    assert!(matches!(invoke_v2(&mut after_rec, &pack, &pack.confirm, "order.confirm.action", key, conf_in.clone()), Ok(ActionOutcome::Replayed { .. })));
    assert_eq!(invoke_v2(&mut after_rec, &pack, &pack.confirm, "order.confirm.action", "conf-2", conf_in.clone()).err().as_deref(), Some("action.receipt_replayed"));
    let row = after_rec.load(&FactKey::new(ORDER, "ord-1"))?.values.ok_or("ord-1")?;
    assert_eq!((row.get("status").and_then(RuntimeValue::as_str), row.get("charge_id").and_then(RuntimeValue::as_str), row.get("receipt_digest").and_then(RuntimeValue::as_str)), (Some("confirmed"), Some("chg-1"), Some(digest.0.as_str())));
    common::crash_image(&path, &after_commit);
    drop(after_rec);

    for (img, want_status, key, expect_ok) in [(&before_commit, "dispatched", key, true), (&after_commit, "confirmed", "conf-3", false)] {
        let mut rec_img = open_cell(img, &pack.model, true)?;
        assert_eq!(rec_img.load(&FactKey::new(ORDER, "ord-1"))?.values.ok_or("ord-1")?.get("status").and_then(RuntimeValue::as_str), Some(want_status));
        let res = invoke_v2(&mut rec_img, &pack, &pack.confirm, "order.confirm.action", key, conf_in.clone());
        if expect_ok { assert!(matches!(res, Ok(ActionOutcome::Committed { .. }))); } else { assert_eq!(res.err().as_deref(), Some("action.receipt_replayed")); }
    }
    Ok(())
}

#[test]
fn connector_function_refuses_mismatches_and_fences_unqualified_unknown_outcomes() {
    assert_hegel(3, |tc| {
        let key = draw(&tc, "key-[a-z]{1,14}");
        check_refusals(&key).unwrap_or_else(|error| panic!("{error}"));
    });
}

#[test]
fn unqualified_commands_and_mismatches_stay_fenced() -> TestResult {
    check_refusals("key-payment")
}

#[rustfmt::skip]
fn check_refusals(key: &str) -> TestResult {
    let (pack, provider, dir) = (build_pack()?, HttpProvider::start()?, tempfile::tempdir()?);
    let u_path = dir.path().join("unqualified.sqlite");
    let mut ucell = open_cell(&u_path, &pack.model, true)?;
    seed_order(&mut ucell, "ord-u", "draft")?;
    assert!(matches!(invoke_v2(&mut ucell, &pack, &pack.dispatch_none, "order.dispatch_unqualified.action", "u-1", json!({"ids": {"order": "ord-u"}, "input": {}})), Ok(ActionOutcome::Committed { .. })));
    let ClaimOutcome::Fresh(u0) = ucell.claim_perform()? else { return Err("expected fresh unqualified claim".into()); };
    assert_eq!(provider.post_charge(&u0.idempotency_key.0, r#"{"order":"ord-u"}"#)?.0, 200);
    drop(ucell);

    let mut urec = open_cell(&u_path, &pack.model, true)?;
    assert_eq!(urec.claim_perform()?, ClaimOutcome::OutcomeUnknown(u0.clone()));
    assert!(matches!(urec.reissue_idempotent_connector_command(&u0.id), Err(CellError::OutboxLedgerRefused { refusal: OutboxLedgerRefusal::AmbiguousDispatchRequiresReconciliation { generation: 0 }, .. })));
    assert!(matches!(urec.perform(), Err(CellError::PerformOutcomeUnknown { generation: 0, .. })));
    assert_eq!(urec.claim_perform()?, ClaimOutcome::OutcomeUnknown(u0));

    let m_path = dir.path().join("mismatch.sqlite");
    let mut cell = open_cell(&m_path, &pack.model, true)?;
    seed_order(&mut cell, "ord-2", "draft")?;
    seed_order(&mut cell, "ord-3", "draft")?;
    assert!(matches!(invoke_v2(&mut cell, &pack, &pack.dispatch_idem, "order.dispatch.action", key, json!({"ids": {"order": "ord-2"}, "input": {}})), Ok(ActionOutcome::Committed { .. })));
    assert!(matches!(invoke_v2(&mut cell, &pack, &pack.dispatch_idem, "order.dispatch.action", "m-3", json!({"ids": {"order": "ord-3"}, "input": {}})), Ok(ActionOutcome::Committed { .. })));
    let ClaimOutcome::Fresh(cmd) = cell.claim_perform()? else { return Err("expected fresh claim".into()); };
    let (dispatched, _) = dispatched_from_command(&cmd)?.ok_or("binding")?;
    let receipt = make_receipt(&dispatched, "chg-2")?;
    assert!(cell.complete_perform(&cmd, decode(serde_json::to_value(&receipt)?)?)?.is_some());

    let (ok_p, deny_p) = (ReceiptPolicy { allowed_authority: AUTHORITY_ID, allow: true }, ReceiptPolicy { allowed_authority: AUTHORITY_ID, allow: false });
    assert!(matches!(cell.retain_function_receipt(&dispatched, &Completion { receipt: &receipt, command: &cmd.id, generation: Generation(0), authenticated_executor: None }, &ResultChecks { authorizer: &ok_p, validator: &ok_p }), Err(ReceiptIntakeError::Refused { reason: RefusalReason::Unauthenticated, .. })));
    assert!(matches!(cell.retain_function_receipt(&dispatched, &Completion { receipt: &receipt, command: &cmd.id, generation: Generation(0), authenticated_executor: Some(EXECUTOR) }, &ResultChecks { authorizer: &deny_p, validator: &ok_p }), Err(ReceiptIntakeError::Refused { reason: RefusalReason::Unauthorized { .. }, .. })));
    let mut another_command = cmd.id.clone();
    another_command.0.push_str("-other");
    for (command, generation) in [(&cmd.id, Generation(1)), (&another_command, Generation(0))] {
        let result = cell.retain_function_receipt(
            &dispatched,
            &Completion { receipt: &receipt, command, generation, authenticated_executor: Some(EXECUTOR) },
            &ResultChecks { authorizer: &ok_p, validator: &ok_p },
        );
        assert!(matches!(&result, Err(ReceiptIntakeError::Refused { reason: RefusalReason::BindingMismatch { member }, .. }) if member == "delivery"), "{result:?}");
    }
    let digest = cell.retain_function_receipt(&dispatched, &Completion { receipt: &receipt, command: &cmd.id, generation: Generation(0), authenticated_executor: Some(EXECUTOR) }, &ResultChecks { authorizer: &ok_p, validator: &ok_p })?;

    cell.set_result_authorizer(Some(Box::new(deny_p)));
    assert_eq!(invoke_v2(&mut cell, &pack, &pack.confirm, "order.confirm.action", "auth-deny", json!({"ids": {"order": "ord-2"}, "input": {"receipt": digest.0}})).err().as_deref(), Some("action.receipt_not_accepted"));
    cell.set_result_authorizer(Some(Box::new(ok_p)));
    for (label, action, artifact, order_id, want) in [
        ("manifest", &pack.wrong_manifest, "order.wrong_manifest.action", "ord-2", "action.receipt_unknown"),
        ("receiver", &pack.wrong_receiver, "order.wrong_receiver.action", "ord-2", "action.receipt_binding_mismatch"),
        ("target-run", &pack.confirm, "order.confirm.action", "ord-3", "action.receipt_run_mismatch"),
    ] {
        assert_eq!(invoke_v2(&mut cell, &pack, action, artifact, label, json!({"ids": {"order": order_id}, "input": {"receipt": digest.0}})).err().as_deref(), Some(want), "{label}");
    }
    assert!(matches!(invoke_v2(&mut cell, &pack, &pack.confirm, "order.confirm.action", "ok-confirm", json!({"ids": {"order": "ord-2"}, "input": {"receipt": digest.0}})), Ok(ActionOutcome::Committed { .. })));
    Ok(())
}
