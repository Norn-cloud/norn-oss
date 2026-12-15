pub(crate) mod native;
mod output;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::SigningKey;
use http::StatusCode;
use norn_cell::compute::lineage::keyed_receipt_handle;
use norn_cell::{InstalledDefinitionSet, MAIN_WORLD, SqliteCell, engine::SqlEngine};
use norn_cell_wasm::{
    ActionMsg, CapabilityToken, Ctx, Decision, Definitions, Grant, Policies, Principal,
    REFUSAL_FORMAT, RefusalV2, Snapshot, decide,
};
use norn_ir::RuntimeObject;
use norn_ir::access::AccessIr;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, CellCommit, CellHost, CommitError, FactEvent, FactKey,
    RefusalCategory,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::MAX_ACTION_BODY_BYTES;
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, row_readable};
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
    native: Option<Arc<super::timers::RetainedActions>>,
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

fn mounted<E: SqlEngine>(host: &DevHost<E>) -> Result<Arc<HostedCell>, String> {
    let mut mount = host
        .hosted_v2
        .lock()
        .map_err(|_poisoned| "the hosted cell is unavailable".to_owned())?;
    if let Some(pinned) = &mount.pinned {
        return Ok(Arc::clone(pinned));
    }
    let version = host
        .active_definitions_version()
        .map_err(|refusal| refusal.message)?
        .ok_or_else(|| "no definitions are installed".to_owned())?;
    if let Some((derived, hosted)) = &mount.derived
        && *derived == version
    {
        return hosted.clone();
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
    hosted
}

/// Keep the selected cell alive throughout dispatch even if another mount is installed.
pub(crate) fn pinned<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<Option<Arc<HostedCell>>, crate::refusal::Refusal> {
    host.hosted_v2
        .lock()
        .map(|mount| mount.pinned.clone())
        .map_err(|_poisoned| crate::refusal::Refusal::host("the hosted cell is unavailable"))
}

pub fn serve<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    (method, path, body): (&str, &str, &str),
    now_ms: u64,
) -> Option<(StatusCode, Value)> {
    let tail = path.strip_prefix(ROUTE_PREFIX)?;
    if method != "POST" {
        let refused = refusal(
            "route.method_not_allowed",
            RefusalCategory::Invalid,
            "use POST",
        );
        return Some((StatusCode::METHOD_NOT_ALLOWED, json!(refused)));
    }
    let (action, verb) = tail.split_once('/').unwrap_or((tail, ""));
    let hosted = if matches!(verb, "" | "preflight") {
        match pinned(host) {
            Ok(Some(hosted)) => hosted,
            Ok(None) => {
                return Some(native::http(
                    host,
                    actor,
                    action,
                    body,
                    now_ms,
                    verb == "preflight",
                ));
            }
            Err(_error) => return Some(refused(&internal())),
        }
    } else {
        match mounted(host) {
            Ok(hosted) => hosted,
            Err(reason) => {
                return Some(refused(&refusal(
                    "route.v2_not_mounted",
                    RefusalCategory::Visibility,
                    &format!("this host serves no v2 actions: {reason}"),
                )));
            }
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
    Some(hosted.dispatch(&mut *cell, &caller, path, body.as_bytes()))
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

fn handle_key(key: &SigningKey) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"norn.v2.receipt-handle/1\0")
        .chain_update(key.as_bytes())
        .finalize()
        .into()
}

impl HostedCell {
    #[must_use]
    pub fn new(defs: Definitions, policies: Policies, key: SigningKey, ttl_ms: u64) -> Self {
        let handle = handle_key(&key);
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
        let envelopes: Vec<Value> =
            serde_json::from_str(&set.canonical_set).map_err(|error| error.to_string())?;
        let (mut definitions, mut markings, mut access) = (Vec::new(), Vec::new(), Vec::new());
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
            if envelope.get("kind").and_then(Value::as_str) == Some("policy") {
                let mut policy = payload.clone();
                if let Some(fields) = policy.as_object_mut() {
                    fields.remove("extensions");
                }
                access.push(
                    serde_json::from_value::<AccessIr>(policy)
                        .map_err(|error| error.to_string())?,
                );
            }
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
        let policies = Policies::for_definitions(&defs, &access).map_err(|error| error.0)?;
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
        self.commit_with_receipt(cell, caller, msg)
            .map(|(done, _, _)| done)
    }

    fn commit_with_receipt<S: SqlEngine>(
        &self,
        cell: &mut Cell<S>,
        caller: &Caller<'_, S>,
        msg: &ActionMsg,
    ) -> Result<(Committed, norn_cell::Receipt, super::ActionCallOutcome), Box<RefusalV2>> {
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
            .ok_or_else(receipt_unavailable)?;
        Ok((
            Committed {
                output: preview.output,
                receipt_hash: self.receipt_handle(&stored.hash),
            },
            stored,
            super::ActionCallOutcome::Committed,
        ))
    }

    fn receipt_handle(&self, hash: &str) -> String {
        format!("sha256:{}", keyed_receipt_handle(&self.handle, hash))
    }

    fn replayed<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        recorded: &ActionCallRecord,
        msg: &ActionMsg,
    ) -> Result<(Committed, norn_cell::Receipt, super::ActionCallOutcome), Box<RefusalV2>> {
        let receipt = original_receipt(cell.owner(), &msg.action_id, &msg.idempotency_key)
            .map_err(|_refusal| receipt_unavailable())?;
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
        Ok((
            Committed {
                output,
                receipt_hash: self.receipt_handle(&receipt.hash),
            },
            receipt,
            super::ActionCallOutcome::Replayed,
        ))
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

fn receipt_unavailable() -> Box<RefusalV2> {
    let error = native::receipt_unavailable();
    let mut result = refusal(&error.code, RefusalCategory::Internal, &error.message);
    result.explanation = error.explanation;
    result.retryable = true;
    result
}

fn status(refusal: &RefusalV2) -> StatusCode {
    if refusal.code == "action.receipt_unavailable" && refusal.category == RefusalCategory::Internal
    {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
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
