use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::SigningKey;
use http::StatusCode;
use norn_cell::compute::lineage::keyed_receipt_handle;
use norn_cell::{InstalledDefinitionSet, MAIN_WORLD, Model, SqliteCell, engine::SqlEngine};
use norn_cell_wasm::{
    ActionMsg, CapabilityToken, Ctx, Decision, Definitions, Grant, Policies, Principal,
    REFUSAL_FORMAT, RefusalV2, Snapshot, decide,
};
use norn_ir::access::{AccessIr, PolicyRoot};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactKind, EntityRoot, InterfaceDef, ObjectTypeDef,
    PropertyTypeDef, RuntimeObject, RuntimeValue,
};
use norn_kernel::authz::cedar_projection::{
    project_cedar_schema_with_catalog, project_cedar_schema_with_catalog_and_principal_attributes,
    project_host_access_schema,
};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, ActionOutcome, CellCommit, CellHost, CommitError,
    DecisionTurn, FactEvent, FactKey, LogicalTime, Refusable as _, RefusalCategory, World,
    commit_action,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ActionAnswer, ActionCallOutcome, ActionCommit, ActionReceipt, MAX_ACTION_BODY_BYTES};
use crate::authz::KernelAuthorizer;
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, row_readable};
use crate::refusal::Refusal;
use crate::scope::CellScope;

pub const ROUTE_PREFIX: &str = "/v2/actions/";
const TOKEN_TTL_MS: u64 = 60_000;

fn original_receipt<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    action_id: &str,
    idempotency_key: &str,
) -> Result<norn_cell::Receipt, crate::refusal::Refusal> {
    let record_key = format!("{action_id}/{idempotency_key}");
    let read = store.read();
    let version = read
        .version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key)
        .map_err(crate::refusal::Refusal::host)?;
    read.receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key, version)
        .map_err(crate::refusal::Refusal::host)
}

#[derive(Default)]
pub struct Mount {
    pinned: Option<Arc<HostedCell>>,
    derived: Option<(u64, Result<Arc<HostedCell>, String>)>,
    key: Option<SigningKey>,
}

impl Mount {
    pub(crate) fn pin(&mut self, hosted: HostedCell) {
        self.pinned = Some(Arc::new(hosted));
    }

    fn key(&mut self) -> Result<SigningKey, String> {
        if let Some(key) = &self.key {
            return Ok(key.clone());
        }
        let mut seed = zeroize::Zeroizing::new([0_u8; 32]);
        getrandom::fill(&mut *seed).map_err(|error| error.to_string())?;
        let key = SigningKey::from_bytes(&seed);
        self.key = Some(key.clone());
        Ok(key)
    }
}

fn mounted<E: SqlEngine>(host: &DevHost<E>) -> Result<(Arc<HostedCell>, bool), String> {
    let mut mount = host
        .hosted_v2
        .lock()
        .map_err(|_poisoned| "the hosted cell is unavailable".to_owned())?;
    if let Some(pinned) = &mount.pinned {
        return Ok((Arc::clone(pinned), true));
    }
    let version = host
        .active_definitions_version()
        .map_err(|refusal| refusal.message)?
        .ok_or_else(|| "no definitions are installed".to_owned())?;
    if let Some((derived, hosted)) = &mount.derived
        && *derived == version
    {
        return hosted.clone().map(|cell| (cell, false));
    }
    let set = host
        .active_definitions()
        .map_err(|refusal| refusal.message)?
        .ok_or_else(|| "no definitions are installed".to_owned())?;
    let hosted = HostedCell::from_installed(&set, host.scope(), mount.key()?, TOKEN_TTL_MS)
        .and_then(|hosted| {
            hosted
                .map(Arc::new)
                .ok_or_else(|| "the installed definitions declare no v2 action".to_owned())
        });
    mount.derived = Some((set.version, hosted.clone()));
    hosted.map(|cell| (cell, false))
}

pub fn serve<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    (method, path, body): (&str, &str, &str),
    now_ms: u64,
) -> Option<(StatusCode, Value)> {
    let rest = path.strip_prefix(ROUTE_PREFIX)?;
    if method != "POST" {
        let refused = refusal(
            "route.method_not_allowed",
            RefusalCategory::Invalid,
            "use POST",
        );
        return Some((StatusCode::METHOD_NOT_ALLOWED, json!(refused)));
    }
    let (hosted, is_pinned) = match mounted(host) {
        Ok(found) => found,
        Err(reason) => {
            return Some(refused(&refusal(
                "route.v2_not_mounted",
                RefusalCategory::Visibility,
                &format!("this host serves no v2 actions: {reason}"),
            )));
        }
    };
    let Some(principal) = actor.and_then(|actor| hosted.principal(host, actor)) else {
        return Some(refused(&refusal(
            "authz.unverified",
            RefusalCategory::Permission,
            "no verified principal",
        )));
    };
    let subject = principal.subject.clone();
    let readable = |cell: &Cell<E>, key: &FactKey| key_readable(host, access, &subject, cell, key);
    let caller = Caller {
        principal,
        now_ms,
        readable: &readable,
    };
    let Ok(mut cell) = host.cell() else {
        return Some(refused(&internal()));
    };
    let (action_id, verb) = rest.split_once('/').unwrap_or((rest, ""));
    if !is_pinned && verb.is_empty() {
        return Some(
            match commit_via_kernel(
                host,
                &hosted,
                &mut cell,
                &caller,
                action_id,
                body.as_bytes(),
            ) {
                Ok(done) => (
                    StatusCode::OK,
                    json!({"ok": true, "output": done.output, "receiptHash": done.receipt_hash}),
                ),
                Err(error) => (status(&error), json!({"ok": false, "refusal": error})),
            },
        );
    }
    Some(hosted.dispatch(&mut cell, &caller, path, body.as_bytes()))
}

pub(crate) fn call_action_receipt<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    action_id: &str,
    body: &str,
    now_ms: u64,
) -> Result<ActionAnswer, Refusal> {
    let (hosted, is_pinned) = mounted(host).map_err(|reason| {
        Refusal::new(
            StatusCode::NOT_FOUND,
            "route.v2_not_mounted",
            format!("this host serves no v2 actions: {reason}"),
            format!("this host serves no v2 actions: {reason}"),
        )
    })?;
    let Some(principal) = actor.and_then(|actor| hosted.principal(host, actor)) else {
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "authz.unverified",
            "no verified principal",
            "no verified principal",
        ));
    };
    let subject = principal.subject.clone();
    let readable = |cell: &Cell<E>, key: &FactKey| key_readable(host, access, &subject, cell, key);
    let caller = Caller {
        principal,
        now_ms,
        readable: &readable,
    };
    let mut cell = host.cell()?;
    let normalized = normalize_call_body(body);
    if !is_pinned {
        let done = commit_via_kernel(
            host,
            &hosted,
            &mut cell,
            &caller,
            action_id,
            normalized.as_bytes(),
        )
        .map_err(|error| {
            Refusal::new(status(&error), error.code, error.message, error.explanation)
        })?;
        return Ok(ActionAnswer::Receipt(done.receipt));
    }
    let path = format!("{ROUTE_PREFIX}{action_id}");
    let (code, value) = hosted.dispatch(&mut cell, &caller, &path, normalized.as_bytes());
    if code.is_success() {
        let receipt_hash = value
            .get("receiptHash")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let output = value
            .get("output")
            .and_then(|v| RuntimeValue::from_json_text(v.to_string()).ok())
            .unwrap_or(RuntimeValue::Null);
        return Ok(ActionAnswer::Receipt(ActionReceipt {
            outcome: ActionCallOutcome::Committed,
            action_id: action_id.to_owned(),
            idempotency_key: String::new(),
            object_type: String::new(),
            object_id: String::new(),
            version: 0,
            receipt: ActionCommit {
                commit_seq: 0,
                receipt_hash,
                definitions_version: host.active_definitions_version()?.unwrap_or(1),
                model_hash: cell.owner().model().model_hash().to_owned(),
            },
            output,
        }));
    }
    let err_obj = value.get("refusal").unwrap_or(&value);
    let err_code = err_obj
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("action.refused");
    let err_message = err_obj
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("action refused");
    Err(Refusal::new(code, err_code, err_message, err_message))
}

fn key_readable<E: SqlEngine>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    actor: &str,
    cell: &Cell<E>,
    key: &FactKey,
) -> bool {
    let row = cell
        .owner()
        .read()
        .object(MAIN_WORLD, key.object_type.as_str(), &key.key);
    row.ok()
        .flatten()
        .is_some_and(|row| row_readable(host, access, actor, &row))
}

pub struct HostedCell {
    definitions: Value,
    defs: Definitions,
    policies: Policies,
    key: SigningKey,
    handle: [u8; 32],
    ttl_ms: u64,
    issued: AtomicU64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Committed {
    pub output: BTreeMap<String, RuntimeObject>,
    pub receipt_hash: String,
}

pub type Cell<S> = SqliteCell<FactEvent, RuntimeObject, RuntimeObject, S>;

pub struct Caller<'r, S: SqlEngine> {
    pub principal: Principal,
    pub now_ms: u64,
    pub readable: &'r dyn Fn(&Cell<S>, &FactKey) -> bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Body {
    #[serde(default)]
    action_id: Option<String>,
    ids: BTreeMap<String, String>,
    #[serde(default)]
    input: RuntimeObject,
    #[serde(default)]
    idempotency_key: Option<String>,
}

impl HostedCell {
    #[must_use]
    pub fn new(defs: Definitions, policies: Policies, key: SigningKey, ttl_ms: u64) -> Self {
        let handle = Sha256::new()
            .chain_update(b"norn.v2.receipt-handle/1\0")
            .chain_update(key.to_bytes())
            .finalize()
            .into();
        Self {
            definitions: Value::Null,
            defs,
            policies,
            key,
            handle,
            ttl_ms,
            issued: AtomicU64::new(0),
        }
    }

    pub fn from_installed(
        set: &InstalledDefinitionSet,
        scope: &CellScope,
        key: SigningKey,
        ttl_ms: u64,
    ) -> Result<Option<Self>, String> {
        let artifacts = crate::kernel_set::retained_artifacts(&set.canonical_set)?;
        let envelopes: Vec<Value> =
            serde_json::from_str(&set.canonical_set).map_err(|error| error.to_string())?;
        let (mut definitions, mut markings) = (Vec::new(), Vec::new());
        let (mut refusals, mut namespaces) = (BTreeMap::new(), BTreeSet::new());
        for envelope in &envelopes {
            let Some(payload) = envelope.get("payload") else {
                continue;
            };
            if let Some(catalog) = payload.get("markings").and_then(Value::as_array) {
                markings.extend(catalog.iter().cloned());
            }
            let Some(extension) = payload.get("extensions").and_then(|extensions| {
                extensions.get(norn_kernel::action_commit::v2_exec::V2_EXTENSION)
            }) else {
                continue;
            };
            if let Some(object) = extension.get("object") {
                definitions.push(json!({ "kind": "object", "payload": object }));
            }
            if let Some(action) = extension.get("action") {
                let id = action.pointer("/contract/actionId").and_then(Value::as_str);
                namespaces.extend(id.and_then(|id| id.rsplit_once('.')).map(|(ns, _)| ns));
                definitions.push(json!({ "kind": "action", "payload": action }));
            }
            for refusal in extension
                .get("refusals")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(code) = refusal.get("code").and_then(Value::as_str) {
                    refusals.insert(code.to_owned(), refusal.clone());
                }
            }
        }
        if namespaces.is_empty() {
            return Ok(None);
        }
        definitions.extend(
            refusals
                .into_values()
                .map(|refusal| json!({ "kind": "refusal", "payload": refusal })),
        );
        let ledger = namespaces.first().filter(|_| namespaces.len() == 1);
        let mut wire = json!({
            "authoring": { "definitions": definitions },
            "markings": markings,
            "declassify": { "ledgerCategory": ledger },
            "authz": { "key": norn_cell_wasm::hex(key.verifying_key().as_bytes()), "policies": {} },
            "scope": { "org": scope.org_id, "environment": scope.environment_id },
            "checkerReceipt": set.receipt_sha256,
        });
        let mut defs = Definitions::from_json(&wire.to_string()).map_err(|error| error.0)?;
        let policies = compile_projected_policies(&defs, &artifacts)?;
        defs.authz.policies = policies.hashes();
        if let Some(slot) = wire.pointer_mut("/authz/policies") {
            *slot = json!(defs.authz.policies);
        }
        Ok(Some(Self {
            definitions: wire,
            ..Self::new(defs, policies, key, ttl_ms)
        }))
    }

    fn principal<E: SqlEngine>(&self, host: &DevHost<E>, actor: &str) -> Option<Principal> {
        let verified = host.authorizer.verified_principal(actor)?;
        let clearance: BTreeSet<_> = self
            .defs
            .properties
            .values()
            .flatten()
            .filter(|marking| host.reveals(actor, &marking.0))
            .cloned()
            .collect();
        Some(Principal {
            subject: verified.subject,
            kind: verified.actor_kind,
            roles: verified.roles,
            clearance: clearance.into_iter().collect(),
        })
    }

    pub fn capability<S: SqlEngine>(
        &self,
        caller: &Caller<'_, S>,
        msg: &ActionMsg,
    ) -> Result<CapabilityToken, Box<RefusalV2>> {
        let nonce = format!(
            "{}-{}",
            caller.now_ms,
            self.issued.fetch_add(1, Ordering::Relaxed)
        );
        let grant = Grant {
            now_ms: caller.now_ms,
            ttl_ms: self.ttl_ms,
            nonce,
            key: &self.key,
        };
        self.policies
            .issue(&self.defs, &caller.principal, msg, grant)
            .map_err(|error| refusal("action.invalid", RefusalCategory::Invalid, &error.0))
    }

    pub fn commit<S: SqlEngine>(
        &self,
        cell: &mut Cell<S>,
        caller: &Caller<'_, S>,
        msg: &ActionMsg,
    ) -> Result<Committed, Box<RefusalV2>> {
        let decided = self.decide(cell, caller, msg)?;
        if let Some(recorded) = decided.replayed {
            return self.replayed(cell, &recorded, msg);
        }
        let (Some(commit), Some(preview)) = (decided.commit, decided.preflight.optimistic_preview)
        else {
            return Err(decided.preflight.refusal.map_or_else(internal, Box::new));
        };
        let events = cell.lifecycle_events(&commit.writes).map_err(|error| {
            refusal(
                "lifecycle.undeclared_transition",
                RefusalCategory::Precondition,
                &error.to_string(),
            )
        })?;
        let writes = CellCommit {
            writes: commit.writes,
            events,
            ..CellCommit::empty()
        };
        let receipt = cell
            .commit_v2(writes, &commit.admitted, None, None, None)
            .map_err(|error| {
                if let CommitError::Conflict { .. } = error {
                    refusal(
                        "commit.v2.conflict",
                        RefusalCategory::Conflict,
                        &error.to_string(),
                    )
                } else {
                    internal()
                }
            })?;
        let stored = cell
            .owner()
            .read()
            .receipt_at(receipt.seq.0)
            .ok()
            .flatten()
            .ok_or_else(internal)?;
        Ok(Committed {
            output: preview.output,
            receipt_hash: self.receipt_handle(&stored.hash),
        })
    }

    fn receipt_handle(&self, hash: &str) -> String {
        format!("sha256:{}", keyed_receipt_handle(&self.handle, hash))
    }

    fn replayed<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        recorded: &ActionCallRecord,
        msg: &ActionMsg,
    ) -> Result<Committed, Box<RefusalV2>> {
        let receipt = original_receipt(cell.owner(), &msg.action_id, &msg.idempotency_key)
            .map_err(|_refusal| internal())?;
        let mut output: BTreeMap<String, RuntimeObject> = BTreeMap::new();
        for derived in &recorded.derived_values {
            let field = derived.field.trim_start_matches('/');
            if let Some((binding, property)) = field.split_once('/') {
                output
                    .entry(binding.to_owned())
                    .or_default()
                    .insert(property.to_owned(), derived.value.clone());
            }
        }
        Ok(Committed {
            output,
            receipt_hash: self.receipt_handle(&receipt.hash),
        })
    }

    fn bound(&self, msg: &ActionMsg) -> Vec<FactKey> {
        self.defs
            .actions
            .get(&msg.action_id)
            .map_or(&[][..], |action| action.def.contract.bindings.as_slice())
            .iter()
            .filter_map(|binding| {
                let id = msg.ids.get(&binding.name)?;
                Some(FactKey::new(binding.object_type.0.clone(), id.clone()))
            })
            .collect()
    }

    pub fn preflight<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        caller: &Caller<'_, S>,
        msg: &ActionMsg,
    ) -> Option<RefusalV2> {
        match self.decide(cell, caller, msg) {
            Ok(decided) => decided.preflight.refusal,
            Err(refusal) => Some(*refusal),
        }
    }

    pub fn snapshot<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        caller: &Caller<'_, S>,
        msg: &ActionMsg,
    ) -> Option<Snapshot> {
        if msg
            .idempotency_key
            .starts_with(crate::principal::TIMER_KEY_PREFIX)
            || crate::principal::is_reserved_principal(&caller.principal.subject)
        {
            return None;
        }
        let action = self.defs.actions.get(&msg.action_id)?;
        let trigger = action
            .trigger()
            .and_then(|name| msg.ids.get(name).map(|id| (action.binding_type(name), id)));
        let readable = |key: &FactKey| (caller.readable)(cell, key);
        let mut keys: Vec<FactKey> = self
            .bound(msg)
            .into_iter()
            .filter(|key| trigger == Some((Some(&key.object_type), &key.key)) || readable(key))
            .collect();
        let consumed = cell.consumed_claims(&keys).ok()?;
        let record = FactKey::new(
            ACTION_CALL_TYPE,
            format!("{}/{}", msg.action_id, msg.idempotency_key),
        );
        let recorded = cell.load(&record).ok()?.values;
        let actor = recorded
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .map(|call| call.actor);
        if actor.as_ref() == Some(&caller.principal.subject)
            || (recorded.is_some() && readable(&record))
        {
            keys.push(record);
        }
        Snapshot::capture(
            cell,
            caller.principal.clone(),
            &keys,
            consumed,
            caller.now_ms,
        )
        .ok()
    }

    fn decide<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        caller: &Caller<'_, S>,
        msg: &ActionMsg,
    ) -> Result<norn_cell_wasm::Decided, Box<RefusalV2>> {
        if crate::principal::is_reserved_principal(&caller.principal.subject) {
            return Err(refusal(
                "authz.denied",
                RefusalCategory::Permission,
                "reserved principal",
            ));
        }
        if msg
            .idempotency_key
            .starts_with(crate::principal::TIMER_KEY_PREFIX)
        {
            return Err(refusal(
                "action.idempotency_key",
                RefusalCategory::Invalid,
                "reserved for timer delivery",
            ));
        }
        let keys = self.bound(msg);
        let consumed = cell.consumed_claims(&keys).map_err(|_error| internal())?;
        let ctx = Ctx {
            defs: &self.defs,
            host: cell,
            principal: &caller.principal,
            consumed: &consumed,
            now_ms: caller.now_ms,
            authz: &self.policies,
        };
        Ok(decide(&ctx, msg))
    }

    pub fn dispatch<S: SqlEngine>(
        &self,
        cell: &mut Cell<S>,
        caller: &Caller<'_, S>,
        path: &str,
        body: &[u8],
    ) -> (StatusCode, Value) {
        let Some((action_id, verb)) = path
            .strip_prefix(ROUTE_PREFIX)
            .map(|rest| rest.split_once('/').unwrap_or((rest, "")))
            .filter(|(_, verb)| {
                matches!(
                    *verb,
                    "capability" | "preflight" | "definitions" | "snapshot" | ""
                )
            })
        else {
            return refused(&refusal(
                "route.not_found",
                RefusalCategory::Visibility,
                "no such route",
            ));
        };
        if verb == "definitions" && !self.definitions.is_null() {
            return (StatusCode::OK, self.definitions.clone());
        }
        let msg = match message(action_id, verb, body) {
            Ok(msg) => msg,
            Err(error) => return refused(&error),
        };
        match verb {
            "capability" => match self.capability(caller, &msg) {
                Ok(token) => (StatusCode::OK, json!(token)),
                Err(error) => refused(&error),
            },
            "snapshot" => match self.capability(caller, &msg) {
                Ok(token) if token.claims.decision == Decision::Allow => {
                    self.snapshot(cell, caller, &msg).map_or_else(
                        || refused(&internal()),
                        |snapshot| (StatusCode::OK, json!(snapshot)),
                    )
                }
                Ok(_) => refused(&refusal(
                    "authz.denied",
                    RefusalCategory::Permission,
                    "the caller may not run this action",
                )),
                Err(error) => refused(&error),
            },
            "preflight" => match self.preflight(cell, caller, &msg) {
                None => (StatusCode::OK, json!({"ok": true})),
                Some(error) => (status(&error), json!({"ok": false, "refusal": error})),
            },
            "" => match self.commit(cell, caller, &msg) {
                Ok(done) => (
                    StatusCode::OK,
                    json!({"ok": true, "output": done.output, "receiptHash": done.receipt_hash}),
                ),
                Err(error) => (status(&error), json!({"ok": false, "refusal": error})),
            },
            _ => refused(&refusal(
                "route.not_found",
                RefusalCategory::Visibility,
                "no such route",
            )),
        }
    }
}

fn message(action_id: &str, verb: &str, body: &[u8]) -> Result<ActionMsg, Box<RefusalV2>> {
    if body.len() > MAX_ACTION_BODY_BYTES {
        return Err(refusal(
            "action.body_too_large",
            RefusalCategory::Limit,
            "the request body is too large",
        ));
    }
    let body: Body = serde_json::from_slice(body).map_err(|error| {
        refusal(
            "action.invalid",
            RefusalCategory::Invalid,
            &error.to_string(),
        )
    })?;
    if body
        .action_id
        .as_deref()
        .is_some_and(|named| named != action_id)
    {
        return Err(refusal(
            "action.invalid",
            RefusalCategory::Invalid,
            "actionId differs from the route",
        ));
    }
    let idempotency_key = match (body.idempotency_key, verb) {
        (Some(key), "") => key,
        (None, "") => {
            return Err(refusal(
                "action.idempotency_key",
                RefusalCategory::Invalid,
                "idempotencyKey is required",
            ));
        }
        (key, _) => key.unwrap_or_default(),
    };
    Ok(ActionMsg {
        action_id: action_id.to_owned(),
        ids: body.ids,
        input: body.input,
        idempotency_key,
    })
}

fn status(refusal: &RefusalV2) -> StatusCode {
    match refusal.category {
        RefusalCategory::Visibility => StatusCode::NOT_FOUND,
        RefusalCategory::Permission => StatusCode::FORBIDDEN,
        RefusalCategory::Conflict | RefusalCategory::Precondition => StatusCode::CONFLICT,
        RefusalCategory::Invalid => StatusCode::BAD_REQUEST,
        RefusalCategory::Limit => StatusCode::PAYLOAD_TOO_LARGE,
        RefusalCategory::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn refused(refusal: &RefusalV2) -> (StatusCode, Value) {
    (status(refusal), json!(refusal))
}

fn refusal(code: &str, category: RefusalCategory, message: &str) -> Box<RefusalV2> {
    Box::new(RefusalV2 {
        format: REFUSAL_FORMAT.to_owned(),
        retryable: category == RefusalCategory::Conflict,
        reason: None,
        code: code.to_owned(),
        category,
        message: message.to_owned(),
        explanation: message.to_owned(),
    })
}

fn internal() -> Box<RefusalV2> {
    refusal(
        "internal",
        RefusalCategory::Internal,
        "the cell could not decide this request",
    )
}

struct KernelCommitOutcome {
    receipt: ActionReceipt,
    output: BTreeMap<String, RuntimeObject>,
    receipt_hash: String,
}

struct ProjectionCatalog {
    objects: Vec<ObjectTypeDef>,
    interfaces: Vec<InterfaceDef>,
    property_types: Vec<PropertyTypeDef>,
    actions: Vec<ActionRoot>,
    access: Vec<AccessIr>,
}

fn extract_projection_catalog(artifacts: &[ArtifactEnvelope]) -> Result<ProjectionCatalog, String> {
    let (mut objects, mut interfaces, mut property_types) = (Vec::new(), Vec::new(), Vec::new());
    let mut extensions = Vec::new();
    let mut actions = Vec::new();
    let mut access = Vec::new();
    for artifact in artifacts {
        match artifact.kind() {
            ArtifactKind::Entity => {
                let payload = serde_json::to_value(artifact.payload.to_json_value())
                    .map_err(|error| error.to_string())?;
                match EntityRoot::deserialize(&payload).map_err(|error| error.to_string())? {
                    EntityRoot::V2(root) => objects.push(root.object_type),
                    EntityRoot::V2Interface(root) => interfaces.push(root.interface),
                    EntityRoot::V2PropertyTypes(root) => property_types.extend(root.property_types),
                    EntityRoot::V2Markings(_) => {}
                    EntityRoot::V2Extension(root) => extensions.push(root.object_type_extension),
                }
            }
            ArtifactKind::Action => {
                if let Ok(action) = artifact.payload.to_json_value().decode::<ActionRoot>() {
                    actions.push(action);
                }
            }
            ArtifactKind::Policy => {
                if let Ok(PolicyRoot::Access(policy)) =
                    artifact.payload.to_json_value().decode::<PolicyRoot>()
                {
                    access.push(policy);
                }
            }
            ArtifactKind::Law
            | ArtifactKind::Setting
            | ArtifactKind::Function
            | ArtifactKind::Rule
            | ArtifactKind::Workflow
            | ArtifactKind::View
            | ArtifactKind::Interface
            | ArtifactKind::Ui => {}
        }
    }
    Model::apply_extensions(&mut objects, extensions).map_err(|error| error.to_string())?;
    Ok(ProjectionCatalog {
        objects,
        interfaces,
        property_types,
        actions,
        access,
    })
}

fn compile_projected_policies(
    defs: &Definitions,
    artifacts: &[ArtifactEnvelope],
) -> Result<Policies, String> {
    let catalog = extract_projection_catalog(artifacts)?;
    let plain = project_cedar_schema_with_catalog(
        &catalog.objects,
        &catalog.interfaces,
        &catalog.property_types,
        &catalog.actions,
    );
    let known_types: BTreeSet<&str> = catalog
        .objects
        .iter()
        .map(|obj| obj.name.as_str())
        .chain(catalog.interfaces.iter().map(|iface| iface.name.as_str()))
        .collect();
    let mut governed = Vec::with_capacity(catalog.access.len());
    for mut policy in catalog.access {
        let generic_matches = norn_kernel::authz::expand_generic_access_rules(&policy, &plain)
            .ok()
            .is_some_and(|rules| {
                rules.iter().any(|rule| {
                    rule.actions
                        .iter()
                        .any(|act_id| defs.actions.contains_key(act_id))
                })
            });
        if !generic_matches {
            policy.generic_rules.clear();
        }
        policy.rules.retain_mut(|rule| {
            if !known_types.contains(rule.resource_type.as_str()) {
                return false;
            }
            rule.actions.retain(|id| defs.actions.contains_key(id));
            !rule.actions.is_empty()
        });
        governed.push(policy);
    }
    let principal = norn_kernel::authz::infer_principal_attributes(&governed, &plain)
        .map_err(|error| format!("access policy: {error}"))?;
    let projection = project_cedar_schema_with_catalog_and_principal_attributes(
        &catalog.objects,
        &catalog.interfaces,
        &catalog.property_types,
        &catalog.actions,
        &principal,
    );
    let host_schema = project_host_access_schema(&catalog.objects);
    Policies::compile_projected(
        &[&projection.schema, &host_schema],
        &projection,
        &governed,
        &defs.scope,
    )
    .map_err(|error| error.0)
}

fn normalize_call_body(body: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(body) else {
        return body.to_owned();
    };
    let Some(obj) = value.as_object_mut() else {
        return body.to_owned();
    };
    if obj.contains_key("ids") {
        return body.to_owned();
    }
    let Some(Value::Object(mut inner)) = obj.remove("input") else {
        return body.to_owned();
    };
    let ids = match inner.remove("ids") {
        Some(Value::Object(ids)) => Value::Object(ids),
        Some(other) => {
            inner.insert("ids".to_owned(), other);
            Value::Object(serde_json::Map::new())
        }
        None => Value::Object(serde_json::Map::new()),
    };
    let fields = match inner.remove("input") {
        Some(Value::Object(fields)) if inner.is_empty() => Value::Object(fields),
        Some(other) => {
            inner.insert("input".to_owned(), other);
            Value::Object(inner)
        }
        None => Value::Object(inner),
    };
    obj.insert("ids".to_owned(), ids);
    obj.insert("input".to_owned(), fields);
    value.to_string()
}

fn build_kernel_call<'a>(
    scope: &CellScope,
    (artifact, action_root): (&'a ArtifactEnvelope, &'a ActionRoot),
    subject: &str,
    msg: &ActionMsg,
    now: LogicalTime,
) -> norn_kernel::ActionCall<'a> {
    let ids_obj: RuntimeObject = msg
        .ids
        .iter()
        .map(|(k, v)| (k.clone(), RuntimeValue::String(v.clone())))
        .collect();
    let call_input = RuntimeObject::from([
        ("ids".to_owned(), RuntimeValue::Object(ids_obj)),
        ("input".to_owned(), RuntimeValue::Object(msg.input.clone())),
    ]);
    let scope_map = BTreeMap::from([
        ("orgId".to_owned(), scope.org_id.clone()),
        ("environmentId".to_owned(), scope.environment_id.clone()),
    ]);
    norn_kernel::ActionCall {
        action: action_root,
        action_artifact_id: &artifact.artifact_id,
        action_version: &artifact.version,
        scope: scope_map,
        actor: subject.to_owned(),
        approved_intent: None,
        input: call_input,
        idempotency_key: msg.idempotency_key.clone(),
        object_type: None,
        turn: DecisionTurn {
            id: msg.idempotency_key.clone(),
            now,
            world: World::Main,
            consumes: None,
        },
        trace: None,
    }
}

fn commit_via_kernel<E: SqlEngine>(
    host: &DevHost<E>,
    hosted: &HostedCell,
    cell: &mut Cell<E>,
    caller: &Caller<'_, E>,
    action_id: &str,
    body: &[u8],
) -> Result<KernelCommitOutcome, Box<RefusalV2>> {
    let msg = message(action_id, "", body)?;
    if crate::principal::is_reserved_principal(&caller.principal.subject) {
        return Err(refusal(
            "authz.denied",
            RefusalCategory::Permission,
            "reserved principal",
        ));
    }
    if msg
        .idempotency_key
        .starts_with(crate::principal::TIMER_KEY_PREFIX)
    {
        return Err(refusal(
            "action.idempotency_key",
            RefusalCategory::Invalid,
            "reserved for timer delivery",
        ));
    }
    let retained = super::timers::load_retained_actions(cell).map_err(|_| internal())?;
    let Some((artifact, action_root)) = retained
        .actions
        .iter()
        .find(|(_, act)| act.action_id == msg.action_id)
    else {
        return Err(refusal(
            "action.unknown",
            RefusalCategory::Invalid,
            &format!("{} is not a declared action", msg.action_id),
        ));
    };
    let now = LogicalTime::from_millis(caller.now_ms);
    let kernel_call = build_kernel_call(
        host.scope(),
        (artifact, action_root),
        &caller.principal.subject,
        &msg,
        now,
    );
    if !norn_kernel::action_commit::v2_exec::declares_v2(&kernel_call) {
        return Err(refusal(
            "action.unknown",
            RefusalCategory::Invalid,
            &format!("{} is not a declared v2 action", msg.action_id),
        ));
    }
    cell.advance_to(now);
    let model = cell.owner().model().clone();
    let catalog = model
        .type_catalog()
        .with_governing_laws(model.law_artifacts());
    let authority = KernelAuthorizer(
        host.authorizer.as_ref(),
        host.scope(),
        Some(&retained.policy),
    );
    let outcome = cell
        .with_definitions_version(retained.version, |cell| {
            commit_action(cell, &catalog, &kernel_call, &authority)
        })
        .map_err(|_| internal())?
        .map_err(|error| kernel_refusal_to_v2(&error))?;
    if super::confidential::should_redact_outcome(
        host,
        &retained.policy,
        action_root,
        &caller.principal.subject,
    ) {
        let opaque = super::confidential::opaque_receipt(
            &msg.action_id,
            &msg.idempotency_key,
            &outcome,
            &hosted.handle,
        );
        let receipt_hash = format!("sha256:{}", opaque.receipt.receipt_hash);
        return Ok(KernelCommitOutcome {
            receipt: opaque,
            output: BTreeMap::new(),
            receipt_hash,
        });
    }
    build_kernel_outcome(hosted, cell, caller, &msg, &outcome, retained.version)
}

fn build_kernel_outcome<E: SqlEngine>(
    hosted: &HostedCell,
    cell: &Cell<E>,
    caller: &Caller<'_, E>,
    msg: &ActionMsg,
    outcome: &ActionOutcome,
    definitions_version: u64,
) -> Result<KernelCommitOutcome, Box<RefusalV2>> {
    let (call_outcome, commit_seq, raw_hash, record, target_version) = match outcome {
        ActionOutcome::Committed {
            receipt,
            record,
            target_version,
        } => {
            let stored = cell
                .owner()
                .read()
                .receipt_at(receipt.seq.0)
                .ok()
                .flatten()
                .ok_or_else(internal)?;
            (
                ActionCallOutcome::Committed,
                receipt.seq.0,
                stored.hash,
                record,
                target_version.0,
            )
        }
        ActionOutcome::Replayed { record } => {
            let orig = original_receipt(cell.owner(), &msg.action_id, &msg.idempotency_key)
                .map_err(|_| internal())?;
            let version = cell
                .owner()
                .read()
                .version(
                    MAIN_WORLD,
                    record.object.object_type.as_str(),
                    &record.object.key,
                )
                .map_or(0, |ver| ver.0);
            (
                ActionCallOutcome::Replayed,
                orig.body.commit_seq,
                orig.hash,
                record,
                version,
            )
        }
    };
    let receipt_hash = hosted.receipt_handle(&raw_hash);
    let output = committed_output(hosted, cell, caller, msg, outcome);
    let output_value = serde_json::to_string(&output)
        .ok()
        .and_then(|text| RuntimeValue::from_json_text(text).ok())
        .unwrap_or(RuntimeValue::Null);
    let receipt = ActionReceipt {
        outcome: call_outcome,
        action_id: msg.action_id.clone(),
        idempotency_key: msg.idempotency_key.clone(),
        object_type: record.object.object_type.as_str().to_owned(),
        object_id: record.object.key.clone(),
        version: target_version,
        receipt: ActionCommit {
            commit_seq,
            receipt_hash: receipt_hash.clone(),
            definitions_version,
            model_hash: cell.owner().model().model_hash().to_owned(),
        },
        output: output_value,
    };
    Ok(KernelCommitOutcome {
        receipt,
        output,
        receipt_hash,
    })
}

fn committed_output<E: SqlEngine>(
    hosted: &HostedCell,
    cell: &Cell<E>,
    caller: &Caller<'_, E>,
    msg: &ActionMsg,
    outcome: &ActionOutcome,
) -> BTreeMap<String, RuntimeObject> {
    let Some(action) = hosted.defs.actions.get(&msg.action_id) else {
        return BTreeMap::new();
    };
    let record = match outcome {
        ActionOutcome::Committed { record, .. } | ActionOutcome::Replayed { record } => record,
    };
    let written_keys: Vec<&FactKey> = match outcome {
        ActionOutcome::Committed { receipt, .. } => {
            receipt.written.iter().map(|w| &w.key).collect()
        }
        ActionOutcome::Replayed { .. } => Vec::new(),
    };
    let mut output: BTreeMap<String, RuntimeObject> = BTreeMap::new();
    let read = cell.owner().read();
    for write in &action.def.writes {
        let cleared = hosted
            .defs
            .properties
            .get(&(write.object_type.clone(), write.property.0.clone()))
            .is_none_or(|markings| {
                markings
                    .iter()
                    .all(|marking| caller.principal.clearance.contains(marking))
            });
        if !cleared {
            continue;
        }
        let object_id = msg
            .ids
            .get(&write.binding)
            .map(String::as_str)
            .or_else(|| {
                (record.object.object_type == write.object_type)
                    .then_some(record.object.key.as_str())
            })
            .or_else(|| {
                written_keys
                    .iter()
                    .find(|key| key.object_type == write.object_type)
                    .map(|key| key.key.as_str())
            });
        let Some(object_id) = object_id else {
            continue;
        };
        if let Ok(Some(row)) = read.object(MAIN_WORLD, write.object_type.as_str(), object_id)
            && let Some(value) = row.values.get(write.property.as_str())
        {
            output
                .entry(write.binding.clone())
                .or_default()
                .insert(write.property.0.clone(), value.clone());
        }
    }
    output
}

fn kernel_refusal_to_v2(
    error: &norn_kernel::ActionRefusal<norn_cell::CellError>,
) -> Box<RefusalV2> {
    let kernel = error.refusal();
    Box::new(RefusalV2 {
        format: REFUSAL_FORMAT.to_owned(),
        code: kernel.code,
        category: kernel.category,
        message: kernel.message,
        explanation: kernel.explanation,
        retryable: kernel.retryable,
        reason: kernel.reason,
    })
}
