pub(crate) mod native;
mod output;
mod response;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::SigningKey;
use http::StatusCode;
use norn_cell::compute::lineage::keyed_receipt_handle;
use norn_cell::{InstalledDefinitionSet, MAIN_WORLD, SqliteCell, engine::SqlEngine};
use norn_cell_wasm::{
    ActionMsg, Authorize, CapabilityToken, Ctx, Decision, Definitions, Grant, Policies, Principal,
    REFUSAL_FORMAT, RefusalV2, Snapshot, decide_with_catalog,
};
use norn_ir::access::{AccessIr, PolicyRoot};
use norn_ir::v2::claims::BindingMode;
use norn_ir::{MarkingId, RuntimeObject};
use norn_kernel::authz::ScopeKey;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, CellCommit, CellHost, CommitError, FactEvent, FactKey,
    FactVersion, RefusalCategory,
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
const PERMIT_ATTEMPTS: u8 = 4;
const RESUBMITTED: &[&str] = &["input", "object", "claimDeltaDigest"];

fn resubmits(call: &ActionCallRecord, msg: &ActionMsg) -> bool {
    let mut fields = call.input.clone();
    let same_ids = match fields.remove("ids") {
        None => true,
        Some(ids) => ids.as_object().is_some_and(|ids| {
            ids.len() == msg.ids.len()
                && ids
                    .iter()
                    .all(|(name, id)| id.as_str() == msg.ids.get(name).map(String::as_str))
        }),
    };
    let same_input = match fields
        .get("input")
        .and_then(norn_ir::RuntimeValue::as_object)
    {
        Some(input) if fields.len() == 1 => *input == msg.input,
        Some(_) | None => fields == msg.input,
    };
    same_ids && (same_input || call.input == msg.input)
}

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
    #[cfg(feature = "scenario-harness")]
    scenario: Option<Arc<native::ScenarioActions>>,
    pinned: Option<Arc<HostedCell>>,
    derived: Option<(u64, Result<Arc<HostedCell>, String>)>,
    key: Option<SigningKey>,
    receipt_key: Option<zeroize::Zeroizing<[u8; 32]>>,
}

pub(crate) fn bind_receipt_key<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<(), crate::refusal::Refusal> {
    use crate::refusal::Refusal;
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let key = host
        .cell()?
        .owner()
        .receipt_handle_key(|bytes| {
            getrandom::fill(bytes).map_err(|error| norn_cell::CellError::Engine(error.to_string()))
        })
        .map_err(Refusal::host)?;
    mount.receipt_key = Some(key);
    Ok(())
}

impl Mount {
    pub(crate) fn pin(&mut self, hosted: HostedCell) {
        self.pinned = Some(Arc::new(hosted));
    }

    pub(crate) fn invalidate_derived(&mut self) {
        self.derived = None;
        self.native = None;
        #[cfg(feature = "scenario-harness")]
        {
            self.scenario = None;
        }
    }

    fn receipt_handle_key(&mut self) -> Result<zeroize::Zeroizing<[u8; 32]>, String> {
        if let Some(key) = &self.receipt_key {
            return Ok(key.clone());
        }
        Ok(zeroize::Zeroizing::new(handle_key(&self.key()?)))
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
    let identity = host
        .cell()
        .map_err(|refusal| refusal.message)?
        .owner()
        .read()
        .active_definitions_identity()
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "no definitions are installed".to_owned())?;
    let (version, receipt_sha256) = identity;
    if let Some((derived, hosted)) = &mount.derived
        && *derived == version
    {
        return hosted.clone();
    }
    if let Some(pack) = host.compiled_pack_for_receipt(&receipt_sha256) {
        let hosted = match pack.v2_pack() {
            Some(shared) => Ok(Arc::new(HostedCell::from_shared_pack(
                shared,
                host.scope(),
                mount.key()?,
                TOKEN_TTL_MS,
            ))),
            None => Err("the installed definitions declare no v2 action".to_owned()),
        };
        mount.derived = Some((version, hosted.clone()));
        return hosted;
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
    route: (&str, &str, &str),
    now_ms: u64,
) -> Option<(StatusCode, Value)> {
    serve_http_json(host, actor, access, route, now_ms).map(response::as_value)
}

pub(crate) fn serve_http_json<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    (method, path, body): (&str, &str, &str),
    now_ms: u64,
) -> Option<(StatusCode, String)> {
    let tail = path.strip_prefix(ROUTE_PREFIX)?;
    if method != "POST" {
        let refused = refusal(
            "route.method_not_allowed",
            RefusalCategory::Invalid,
            "use POST",
        );
        return Some(response::render(StatusCode::METHOD_NOT_ALLOWED, &refused));
    }
    let (action, verb) = tail.split_once('/').unwrap_or((tail, ""));
    if verb == "apply-capacity" {
        return Some(native::capacity::apply(
            host, actor, access, action, body, now_ms,
        ));
    }
    if matches!(verb, "review" | "accept-review") {
        return Some(native::review::http(
            host,
            actor,
            access,
            action,
            body,
            now_ms,
            verb == "accept-review",
        ));
    }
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
    if verb == "definitions"
        && let Some(rendered) = hosted.definitions_json()
    {
        return Some((StatusCode::OK, rendered));
    }
    let subject = principal.subject.clone();
    let Some((sliced, mut cell)) = permitted_cell(host, || {
        hosted.sliced_if_permitted(host, (actor, &subject), (action, verb, body), now_ms)
    }) else {
        return Some(refused(&internal()));
    };
    let readable = |cell: &Cell<E>, key: &FactKey| key_readable(host, access, &subject, cell, key);
    let caller = Caller {
        principal,
        now_ms,
        permitted: sliced.is_some(),
        sliced: sliced.unwrap_or_default(),
        readable: &readable,
    };
    Some(
        hosted.dispatch_json(&mut *cell, &caller, path, body.as_bytes(), || {
            may_disclose(host, &subject, action)
        }),
    )
}

fn head<E: SqlEngine>(cell: &Cell<E>) -> Option<u64> {
    cell.owner().read().head_commit_seq().ok()
}

fn permitted_cell<E: SqlEngine, T>(
    host: &DevHost<E>,
    permits: impl Fn() -> Option<T>,
) -> Option<(Option<T>, crate::host::CellGuard<'_, E>)> {
    for _ in 0..PERMIT_ATTEMPTS {
        let before = head(&host.cell().ok()?)?;
        let permitted = permits();
        let cell = host.cell().ok()?;
        if permitted.is_none() || head(&cell)? == before {
            return Some((permitted, cell));
        }
    }
    Some((None, host.cell().ok()?))
}

fn may_disclose<E: SqlEngine>(host: &DevHost<E>, actor: &str, action_id: &str) -> bool {
    host.authorizer
        .disclose_refusal_detail(&crate::authz::RefusalDetailRequest {
            scope: host.scope(),
            actor,
            action_id,
        })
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

struct DefinitionsTemplate {
    prefix: Arc<str>,
}

impl DefinitionsTemplate {
    fn render_json(
        &self,
        verifying_key_hex: &str,
        scope: &BTreeMap<String, String>,
    ) -> Option<String> {
        let key_json = serde_json::to_string(verifying_key_hex).ok()?;
        let scope_json = serde_json::to_string(scope).ok()?;
        let mut out = String::with_capacity(
            self.prefix
                .len()
                .saturating_add(key_json.len())
                .saturating_add(scope_json.len())
                .saturating_add(16),
        );
        out.push_str(&self.prefix);
        out.push_str(&key_json);
        out.push_str("},\"scope\":");
        out.push_str(&scope_json);
        out.push('}');
        Some(out)
    }

    fn estimated_bytes(&self) -> usize {
        self.prefix.len()
    }
}

const UNKNOWN_LINEAGE: &str = "norn.unknown-lineage";

fn marks<E: SqlEngine>(
    reader: &norn_cell::HostReader<'_, E>,
    key: &FactKey,
    version: FactVersion,
    properties: &[&str],
) -> Result<BTreeMap<String, BTreeSet<String>>, norn_cell::CellError> {
    let unknown = || UNKNOWN_LINEAGE.to_owned();
    let (object_type, id) = (key.object_type.as_str(), key.key.as_str());
    let occurrence =
        reader.fact_occurrence_markings(MAIN_WORLD, object_type, id, Some(version.0))?;
    let snapshot = match occurrence {
        Some(_) => reader.effective_markings(MAIN_WORLD, object_type, id, Some(version.0))?,
        None => None,
    };
    let mut row = occurrence.unwrap_or_default();
    if snapshot.is_none() {
        row.insert(unknown());
    }
    let mut out = BTreeMap::from([(String::new(), row.clone())]);
    for &property in properties {
        let mut labels = row.clone();
        match snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.get(property))
        {
            Some(marks) => labels.extend(marks.iter().cloned()),
            None => {
                labels.insert(unknown());
            }
        }
        out.insert(property.to_owned(), labels);
    }
    Ok(out)
}

pub(crate) struct SharedV2Pack {
    defs: Definitions,
    policies: Policies,
    definitions_template: Option<DefinitionsTemplate>,
    estimated_bytes: usize,
}

impl SharedV2Pack {
    pub(crate) fn from_canonical_set(
        canonical_set: &str,
        receipt_sha256: &str,
    ) -> Result<Option<Self>, String> {
        let envelopes: Vec<Value> =
            serde_json::from_str(canonical_set).map_err(|error| error.to_string())?;
        let (mut definitions, mut markings) = (Vec::new(), Vec::new());
        let (mut access, mut unserved) = (Vec::new(), Vec::new());
        let (mut refusals, mut namespaces) = (BTreeMap::new(), BTreeSet::new());
        for envelope in &envelopes {
            let Some(payload) = envelope.get("payload") else {
                continue;
            };
            if let Some(catalog) = payload.get("markings").and_then(Value::as_array) {
                markings.extend(catalog.iter().cloned());
            }
            let is_policy = envelope.get("kind").and_then(Value::as_str) == Some("policy");
            let Some(extension) = payload.get("extensions").and_then(|extensions| {
                extensions.get(norn_kernel::action_commit::v2_exec::V2_EXTENSION)
            }) else {
                if is_policy
                    && let PolicyRoot::Access(policy) = serde_json::from_value(payload.clone())
                        .map_err(|error| error.to_string())?
                {
                    unserved.push(policy);
                }
                continue;
            };
            if is_policy {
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
            if let Some(raw_refusals) = extension.get("refusals") {
                let items = raw_refusals
                    .as_array()
                    .ok_or_else(|| "refusals must be an array".to_owned())?;
                for refusal in items {
                    let code = refusal
                        .get("code")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "refusal declaration is missing code".to_owned())?;
                    if refusals.get(code).is_some_and(|&prior| prior != refusal) {
                        return Err(format!("conflicting refusal declarations for {code}"));
                    }
                    refusals.insert(code, refusal);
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
        let authoring_json = serde_json::to_string(&json!({ "definitions": definitions }))
            .map_err(|e| e.to_string())?;
        let markings_json = serde_json::to_string(&markings).map_err(|e| e.to_string())?;
        let declassify_json = serde_json::to_string(&json!({ "ledgerCategory": ledger }))
            .map_err(|e| e.to_string())?;
        let receipt_json = serde_json::to_string(receipt_sha256).map_err(|e| e.to_string())?;
        let parse_wire = format!(
            "{{\"authoring\":{authoring_json},\"markings\":{markings_json},\"declassify\":{declassify_json},\"authz\":{{\"key\":\"\",\"policies\":{{}}}},\"scope\":{{\"org\":\"__pack__\"}},\"checkerReceipt\":{receipt_json}}}"
        );
        let mut defs = Definitions::from_json(&parse_wire).map_err(|error| error.0)?;
        let policies = Policies::for_definitions(&defs, &access)
            .map_err(|error| error.0)?
            .scoping(&unserved);
        defs.authz.policies = policies.hashes();
        let model = if policies.scopes_reads() {
            let artifacts = crate::kernel_set::retained_artifacts(canonical_set)?;
            crate::kernel_set::kernel_model(&artifacts).ok()
        } else {
            None
        };
        defs.authz.scoped = policies.scoped_by(&defs, |object_type, ancestor| {
            model
                .as_ref()
                .filter(|model| model.has_type(object_type))
                .map(|model| model.is_a(object_type, ancestor))
        });
        let mut authz = serde_json::Map::new();
        authz.insert("policies".to_owned(), json!(defs.authz.policies));
        if !defs.authz.scoped.is_empty() {
            authz.insert("scoped".to_owned(), json!(defs.authz.scoped));
        }
        let authz_json = serde_json::to_string(&authz).map_err(|e| e.to_string())?;
        let authz_open = authz_json
            .strip_suffix('}')
            .ok_or("the access policies did not encode as an object")?;
        let prefix = format!(
            "{{\"authoring\":{authoring_json},\"markings\":{markings_json},\"declassify\":{declassify_json},\"checkerReceipt\":{receipt_json},\"authz\":{authz_open},\"key\":"
        );
        let template = DefinitionsTemplate {
            prefix: Arc::from(prefix),
        };
        let estimated_bytes = template
            .estimated_bytes()
            .saturating_mul(2)
            .saturating_add(defs.actions.len().saturating_mul(4096))
            .saturating_add(4096);
        Ok(Some(Self {
            defs,
            policies,
            definitions_template: Some(template),
            estimated_bytes,
        }))
    }

    pub(crate) const fn estimated_bytes(&self) -> usize {
        self.estimated_bytes
    }
}

struct ScopedPolicies<'a> {
    policies: &'a Policies,
    scope: &'a ScopeKey,
}

impl Authorize for ScopedPolicies<'_> {
    fn authorize(
        &self,
        defs: &Definitions,
        access: &str,
        principal: &Principal,
        call: &ActionCallRecord,
    ) -> Result<(), String> {
        self.policies
            .authorize_in_scope(defs, access, principal, call, self.scope)
    }
}

pub struct HostedCell {
    shared: Arc<SharedV2Pack>,
    scope_wire: BTreeMap<String, String>,
    scope_key: ScopeKey,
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
    pub permitted: bool,
    pub sliced: BTreeSet<FactKey>,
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

fn scope_key_from_wire(wire: &BTreeMap<String, String>) -> ScopeKey {
    ScopeKey {
        org: wire.get("org").cloned().unwrap_or_default(),
        tenant: wire.get("tenant").cloned(),
        workspace: wire.get("workspace").cloned(),
        environment: wire.get("environment").cloned(),
        business_unit: wire.get("businessUnit").cloned(),
    }
}

fn scope_wire_from_cell(scope: &CellScope) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("org".to_owned(), scope.org_id.clone()),
        ("environment".to_owned(), scope.environment_id.clone()),
    ])
}

impl HostedCell {
    #[must_use]
    pub fn new(mut defs: Definitions, policies: Policies, key: SigningKey, ttl_ms: u64) -> Self {
        let handle = handle_key(&key);
        let scoped = policies.scoped(&defs);
        defs.authz.scoped.extend(scoped);
        let scope_wire = defs.scope.clone();
        let scope_key = scope_key_from_wire(&scope_wire);
        let shared = Arc::new(SharedV2Pack {
            defs,
            policies,
            definitions_template: None,
            estimated_bytes: 0,
        });
        Self {
            shared,
            scope_wire,
            scope_key,
            key,
            handle,
            ttl_ms,
            issued: AtomicU64::new(0),
        }
    }

    pub(crate) fn from_shared_pack(
        shared: Arc<SharedV2Pack>,
        scope: &CellScope,
        key: SigningKey,
        ttl_ms: u64,
    ) -> Self {
        let handle = handle_key(&key);
        let scope_wire = scope_wire_from_cell(scope);
        let scope_key = scope.authz_key();
        Self {
            shared,
            scope_wire,
            scope_key,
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
        let Some(shared) =
            SharedV2Pack::from_canonical_set(&set.canonical_set, &set.receipt_sha256)?
        else {
            return Ok(None);
        };
        Ok(Some(Self::from_shared_pack(
            Arc::new(shared),
            scope,
            key,
            ttl_ms,
        )))
    }

    #[must_use]
    pub(crate) fn definitions_json(&self) -> Option<String> {
        let template = self.shared.definitions_template.as_ref()?;
        let verifying_hex = norn_cell_wasm::hex(self.key.verifying_key().as_bytes());
        template.render_json(&verifying_hex, &self.scope_wire)
    }

    fn principal<E: SqlEngine>(&self, host: &DevHost<E>, actor: &str) -> Option<Principal> {
        let verified = host.authorizer.verified_principal(actor)?;
        let clearance = self
            .shared
            .defs
            .catalog
            .declared_ids()
            .filter(|marking| {
                marking.as_str() != UNKNOWN_LINEAGE && host.reveals(actor, marking.as_str())
            })
            .cloned()
            .collect();
        Some(Principal {
            subject: verified.subject,
            kind: verified.actor_kind,
            roles: verified.roles,
            clearance,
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
        self.shared
            .policies
            .issue_decided(
                &self.shared.defs,
                &caller.principal,
                msg,
                &self.scope_wire,
                caller.permitted,
                grant,
            )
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
        let declared = self.shared.defs.actions.get(&msg.action_id);
        if let Some(refused) = declared.and_then(norn_cell_wasm::commit_refusal) {
            return Err(Box::new(refused));
        }
        let decided = self.decide(cell, caller, msg)?;
        if let Some(recorded) = decided.replayed {
            return self.replayed(cell, caller, &recorded, msg);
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
        caller: &Caller<'_, S>,
        recorded: &ActionCallRecord,
        msg: &ActionMsg,
    ) -> Result<(Committed, norn_cell::Receipt, super::ActionCallOutcome), Box<RefusalV2>> {
        let receipt = original_receipt(cell.owner(), &msg.action_id, &msg.idempotency_key)
            .map_err(|_refusal| receipt_unavailable())?;
        let mut output: BTreeMap<String, RuntimeObject> = BTreeMap::new();
        for derived in &recorded.derived_values {
            let field = derived.field.trim_start_matches('/');
            if let Some((binding, property)) = field.split_once('/') {
                let value = if self.still_visible(cell, caller, &receipt, msg, (binding, property))
                {
                    derived.value.clone()
                } else {
                    norn_ir::RuntimeValue::Null
                };
                output
                    .entry(binding.to_owned())
                    .or_default()
                    .insert(property.to_owned(), value);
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

    fn still_visible<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        caller: &Caller<'_, S>,
        receipt: &norn_cell::Receipt,
        msg: &ActionMsg,
        (binding, property): (&str, &str),
    ) -> bool {
        let defs = &self.shared.defs;
        let Some(key) = defs.actions.get(&msg.action_id).and_then(|action| {
            Some(FactKey::new(
                action.binding_type(binding)?.0.clone(),
                msg.ids.get(binding)?.clone(),
            ))
        }) else {
            return false;
        };
        let Some(written) = receipt.body.written.iter().find(|row| {
            row.fork_world.is_none()
                && row.object_type == key.object_type.as_str()
                && row.key == key.key
        }) else {
            return false;
        };
        let (Ok(state), Ok(clearance)) = (
            cell.load(&key),
            defs.catalog.label(&caller.principal.clearance),
        ) else {
            return false;
        };
        let reader = cell.owner().read();
        let cleared = |version: FactVersion| {
            marks(&reader, &key, version, &[property])
                .ok()
                .and_then(|mut labels| labels.remove(property))
                .is_some_and(|labels| {
                    let ids: Vec<MarkingId> = labels.into_iter().map(MarkingId).collect();
                    defs.catalog
                        .label(&ids)
                        .is_ok_and(|label| defs.catalog.flows_to(&label, &clearance))
                })
        };
        state.exists()
            && (caller.readable)(cell, &key)
            && defs
                .catalog
                .flows_to(&defs.label(&key.object_type, property), &clearance)
            && cleared(FactVersion(written.version))
            && cleared(state.version)
    }

    fn permits<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        (actor, subject): (Option<&str>, &str),
        (msg, body): (&ActionMsg, &str),
        now_ms: u64,
    ) -> bool {
        if self.shared.defs.server_decides(&msg.action_id) {
            return native::run(host, actor, &msg.action_id, body, now_ms, true, None).is_ok();
        }
        self.primary(msg)
            .and_then(|target| native::authorizes(host, subject, msg, &target))
            .unwrap_or(false)
    }

    fn sliced_if_permitted<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        (actor, subject): (Option<&str>, &str),
        (action, verb, body): (&str, &str, &str),
        now_ms: u64,
    ) -> Option<BTreeSet<FactKey>> {
        let msg = message(action, verb, body.as_bytes()).ok()?;
        if !self.permits(host, (actor, subject), (&msg, body), now_ms) {
            return None;
        }
        if verb != "snapshot" {
            return Some(BTreeSet::new());
        }
        Some(native::sliced(host, subject, &msg, self.bound(&msg)).unwrap_or_default())
    }

    fn primary(&self, msg: &ActionMsg) -> Option<FactKey> {
        let action = self.shared.defs.actions.get(&msg.action_id)?;
        let name = action.trigger()?;
        let object_type = action.binding_type(name)?;
        Some(FactKey::new(
            object_type.0.clone(),
            msg.ids.get(name)?.clone(),
        ))
    }

    fn bound(&self, msg: &ActionMsg) -> Vec<FactKey> {
        self.shared
            .defs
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

    fn slice_fields(&self, msg: &ActionMsg, key: &FactKey) -> BTreeSet<&str> {
        let Some(action) = self.shared.defs.actions.get(&msg.action_id) else {
            return BTreeSet::new();
        };
        action
            .def
            .contract
            .bindings
            .iter()
            .filter(|binding| {
                binding.object_type == key.object_type
                    && msg.ids.get(&binding.name) == Some(&key.key)
            })
            .flat_map(|binding| action.fields_read(&binding.name))
            .collect()
    }

    fn needs_more_than(&self, seen: &BTreeSet<FactKey>, msg: &ActionMsg) -> bool {
        self.shared
            .defs
            .actions
            .get(&msg.action_id)
            .is_none_or(|action| {
                action
                    .def
                    .contract
                    .bindings
                    .iter()
                    .filter(|binding| binding.mode != BindingMode::Produce)
                    .filter_map(|binding| {
                        let id = msg.ids.get(&binding.name)?;
                        Some(FactKey::new(binding.object_type.0.clone(), id.clone()))
                    })
                    .any(|key| !seen.contains(&key))
            })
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
        let readable = |key: &FactKey| (caller.readable)(cell, key);
        let mut keys: Vec<FactKey> = self
            .bound(msg)
            .into_iter()
            .filter(|key| readable(key))
            .collect();
        let consumed = cell.consumed_claims(&keys).ok()?;
        let sliced: BTreeMap<&FactKey, BTreeSet<&str>> = caller
            .sliced
            .iter()
            .filter(|key| !keys.contains(key))
            .map(|key| (key, self.slice_fields(msg, key)))
            .collect();
        keys.extend(sliced.keys().map(|&key| key.clone()));
        let record = FactKey::new(
            ACTION_CALL_TYPE,
            format!("{}/{}", msg.action_id, msg.idempotency_key),
        );
        let recorded = cell.load(&record).ok()?.values;
        let own = recorded
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .filter(|call| call.actor == caller.principal.subject);
        let echoed = own
            .as_ref()
            .filter(|call| resubmits(call, msg))
            .map(|_| record.clone());
        if own.is_some() || (recorded.is_some() && readable(&record)) {
            keys.push(record);
        }
        let reader = cell.owner().read();
        let mut snapshot = Snapshot::capture_with(
            cell,
            caller.principal.clone(),
            &keys,
            consumed,
            caller.now_ms,
            |key, version, properties| {
                let mut labels = marks(&reader, key, version, properties)?;
                if echoed.as_ref() == Some(key)
                    && let Some(occurrence) = labels.get("").cloned()
                {
                    for &property in properties {
                        if RESUBMITTED.contains(&property) {
                            labels.insert(property.to_owned(), occurrence.clone());
                        }
                    }
                }
                Ok(Some(labels))
            },
        )
        .ok()?;
        let mut seen = BTreeSet::new();
        for row in &mut snapshot.rows {
            let key = FactKey::new(row.object_type.0.clone(), row.key.clone());
            let Some(fields) = sliced.get(&key) else {
                seen.insert(key);
                continue;
            };
            if let Some(values) = &mut row.values {
                values.retain(|name, _| fields.contains(name.as_str()));
            }
            row.markings
                .retain(|name, _| name.is_empty() || fields.contains(name.as_str()));
        }
        snapshot.unpredictable = self.needs_more_than(&seen, msg);
        Some(snapshot)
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
        let scoped_policies = ScopedPolicies {
            policies: &self.shared.policies,
            scope: &self.scope_key,
        };
        let ctx = Ctx {
            defs: &self.shared.defs,
            host: cell,
            principal: &caller.principal,
            consumed: &consumed,
            now_ms: caller.now_ms,
            authz: &scoped_policies,
        };
        let catalog = cell.owner().model().action_catalog();
        Ok(decide_with_catalog(&ctx, msg, Some(&catalog)))
    }

    pub fn dispatch<S: SqlEngine>(
        &self,
        cell: &mut Cell<S>,
        caller: &Caller<'_, S>,
        path: &str,
        body: &[u8],
    ) -> (StatusCode, Value) {
        response::as_value(self.dispatch_json(cell, caller, path, body, || false))
    }

    fn project_error(&self, error: RefusalV2, detail: bool) -> crate::refusal::Refusal {
        let authored = self
            .shared
            .defs
            .refusals
            .get(&error.code)
            .filter(|decl| error.reason.is_some() && error.category == decl.category)
            .and_then(|decl| decl.message.as_deref());
        project_action_error(error, authored, detail)
    }

    fn dispatch_json<S: SqlEngine>(
        &self,
        cell: &mut Cell<S>,
        caller: &Caller<'_, S>,
        path: &str,
        body: &[u8],
        reveal_detail: impl FnOnce() -> bool,
    ) -> (StatusCode, String) {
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
        if verb == "definitions"
            && let Some(rendered) = self.definitions_json()
        {
            return (StatusCode::OK, rendered);
        }
        let msg = match message(action_id, verb, body) {
            Ok(msg) => msg,
            Err(error) => return refused(&error),
        };
        match verb {
            "capability" => match self.capability(caller, &msg) {
                Ok(token) => response::render(StatusCode::OK, &token),
                Err(error) => refused(&error),
            },
            "snapshot" => match self.capability(caller, &msg) {
                Ok(token) if token.claims.decision == Decision::Allow => {
                    self.snapshot(cell, caller, &msg).map_or_else(
                        || refused(&internal()),
                        |snapshot| response::render(StatusCode::OK, &snapshot),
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
                None => response::preflight(),
                Some(error) => denied_action(&self.project_error(error, reveal_detail())),
            },
            "" => match self.commit(cell, caller, &msg) {
                Ok(done) => response::committed(&done.output, &done.receipt_hash),
                Err(error) => denied_action(&self.project_error(*error, reveal_detail())),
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

fn project_action_error(
    error: RefusalV2,
    authored: Option<&str>,
    detail: bool,
) -> crate::refusal::Refusal {
    let unavailable = status(&error) == StatusCode::SERVICE_UNAVAILABLE;
    let mut source = norn_kernel::Refusal::new(&error.code, error.category, error.explanation)
        .with_authored_message(authored);
    source.retryable = error.retryable;
    source.reason = error.reason;
    let mut response = crate::refusal::Refusal::from_kernel(source, detail);
    if unavailable {
        response.status = StatusCode::SERVICE_UNAVAILABLE.as_u16();
    }
    response
}

fn denied_action(error: &crate::refusal::Refusal) -> (StatusCode, String) {
    response::denied(
        StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        error,
    )
}

fn refused(refusal: &RefusalV2) -> (StatusCode, String) {
    response::render(status(refusal), refusal)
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
