#[cfg(all(test, not(target_arch = "wasm32")))]
mod interface_laws;
pub(crate) mod native;
mod output;
mod response;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::SigningKey;
use http::StatusCode;
use norn_cell::{InstalledDefinitionSet, MAIN_WORLD, SqliteCell, engine::SqlEngine};
use norn_cell_wasm::{
    ActionMsg, CapabilityToken, Decision, Definitions, Grant, Policies, Principal, REFUSAL_FORMAT,
    RefusalV2, Snapshot,
};
use norn_checker::inherited_rules::RuleContracts;
use norn_checker::v2_ext::created_links::unset_links;
use norn_ir::access::{AccessIr, PolicyRoot};
use norn_ir::v2::claims::BindingMode;
use norn_ir::{ArtifactEnvelope, InterfaceName, ObjectTypeName, RuntimeObject};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::{
    ACTION_CALL_TYPE, ActionCallRecord, CellHost as _, FactEvent, FactKey, FactVersion,
    RefusalCategory,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::MAX_ACTION_BODY_BYTES;
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, row_readable, unless_failed};
use crate::refusal::Refusal;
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
) -> Result<norn_cell::Receipt, norn_cell::CellError> {
    let record_key = format!("{action_id}/{idempotency_key}");
    let read = store.read();
    let version = read.version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key)?;
    read.receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, &record_key, version)
}

fn closed_before<E: SqlEngine>(
    store: &norn_cell::HostStore<E>,
    msg: &ActionMsg,
) -> Result<bool, Refusal> {
    let (action, key) = (msg.action_id.as_str(), msg.idempotency_key.as_str());
    if unless_failed(super::confidential::stays_closed(store, action, key))? == Some(false) {
        return Ok(false);
    }
    let policy = original_receipt(store, action, key).and_then(|receipt| {
        let version = receipt.body.definitions_version;
        store.read().saved_input_policy(version)
    });
    Ok(unless_failed(policy)?
        .flatten()
        .is_none_or(|policy| policy.closes_outcome(action)))
}

struct DerivedMount {
    identity: (u64, String),
    hosted: Result<Arc<HostedCell>, String>,
}

#[derive(Default)]
pub struct Mount {
    native: Option<Arc<super::timers::RetainedActions>>,
    #[cfg(feature = "scenario-harness")]
    scenario: Option<Arc<native::ScenarioActions>>,
    derived: Option<DerivedMount>,
    key: Option<SigningKey>,
}

pub(crate) fn entropy(bytes: &mut [u8]) -> Result<(), norn_cell::CellError> {
    getrandom::fill(bytes).map_err(|error| norn_cell::CellError::Engine(error.to_string()))
}

pub(crate) fn bind_receipt_key<E: SqlEngine>(host: &DevHost<E>) -> Result<(), Refusal> {
    let key = host
        .cell()?
        .owner()
        .receipt_handle_key(|bytes| entropy(bytes))
        .map_err(Refusal::host)?;
    let _first = host.receipt_key.set(key);
    Ok(())
}

pub(crate) fn receipt_key<E: SqlEngine>(
    host: &DevHost<E>,
) -> Result<&[u8; 32], crate::refusal::Refusal> {
    use crate::refusal::Refusal;
    if host.receipt_key.get().is_none() {
        let mut key = zeroize::Zeroizing::new([0_u8; 32]);
        entropy(&mut *key).map_err(Refusal::host)?;
        let _first = host.receipt_key.set(key);
    }
    host.receipt_key
        .get()
        .map(|key| &**key)
        .ok_or_else(|| Refusal::host("the receipt key is missing"))
}

impl Mount {
    fn lookup(&self, identity: &(u64, String)) -> Option<Result<Arc<HostedCell>, String>> {
        self.derived
            .as_ref()
            .filter(|known| &known.identity == identity)
            .map(|known| known.hosted.clone())
    }

    pub(crate) fn invalidate_derived(&mut self) {
        self.derived = None;
        self.native = None;
        #[cfg(feature = "scenario-harness")]
        {
            self.scenario = None;
        }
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

#[test]
fn action_mount_uses_version_and_receipt_for_cached_outcomes() {
    norn_testkit::finite::check_property([1_u64, 42], |version| {
        let identity = (version, "first".to_owned());
        let mut mount = Mount {
            derived: Some(DerivedMount {
                identity: identity.clone(),
                hosted: Err("no action".into()),
            }),
            ..Mount::default()
        };
        assert!(matches!(mount.lookup(&identity), Some(Err(message)) if message == "no action"));
        assert!(
            mount.lookup(&(version, "other".into())).is_none(),
            "mount reused other receipt"
        );
        assert!(
            mount
                .lookup(&(version.saturating_add(1), "first".into()))
                .is_none()
        );
        mount.invalidate_derived();
        assert!(mount.lookup(&identity).is_none());
    });
}

#[cfg(test)]
fn linked_set(place: &str, required: bool) -> Vec<Value> {
    let link = |at: &str| {
        let ends = json!({"from": "many", "to": "one", "required": required});
        let link = json!([{"id": "held", "target": "sample.Item", "cardinality": ends}]);
        if at == place { link } else { json!([]) }
    };
    let forms = [
        json!({"objectType": {"name": "sample.Item", "properties": []}}),
        json!({"objectType": {"name": "sample.Above", "properties": [], "links": link("above")}}),
        json!({"interface": {"name": "sample.Asked", "properties": [], "links": link("asked")}}),
        json!({"objectType": {"name": "sample.Row", "extends": "sample.Above",
            "implements": ["sample.Asked"], "properties": [], "links": link("own")}}),
        json!({"objectTypeExtension": {"namespace": "more", "target": "sample.Row",
            "links": link("extension")}}),
    ];
    let acting = |name: &str, more: &[Value]| {
        let row = json!({"mode": "produce", "name": "row", "objectType": "sample.Row"});
        let bindings: Vec<_> = [&row].into_iter().chain(more).collect();
        let action = json!({"contract": {"actionId": name, "bindings": bindings}});
        let slot = norn_kernel::action_commit::v2_exec::V2_EXTENSION;
        json!({"actionId": name, "extensions": {(slot): {"action": action}}})
    };
    let item = json!({"mode": "pin", "name": "item", "objectType": "sample.Item"});
    let actions = [acting("sample.alone", &[]), acting("sample.with", &[item])];
    let forms = forms.map(|mut payload| {
        payload["entityVersion"] = json!("2.0");
        ("entity", payload)
    });
    let every = forms
        .into_iter()
        .chain(actions.map(|payload| ("action", payload)));
    every
        .enumerate()
        .map(|(at, (kind, payload))| {
            let id = format!("sample.form-{at}");
            json!({
                "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "sample",
                "name": id, "version": "1.0.0", "lifecycle": "draft", "scope": {},
                "dependencies": [], "provenance": {"source": "system"}, "payload": payload
            })
        })
        .collect()
}

#[test]
fn the_browser_is_told_which_actions_leave_out_a_link() {
    let places = ["own", "above", "asked", "extension", "nowhere"];
    let domain = places
        .into_iter()
        .flat_map(|place| [false, true].map(|required| (place, required)));
    norn_testkit::finite::check_property(domain, |(place, required)| {
        let set = linked_set(place, required);
        let asks = required && place != "nowhere";
        assert_eq!(set.iter().any(requires_a_link), asks, "{place} {required}");
        let entities = set.iter().filter(|held| held["kind"] == "entity");
        let entities = json!(entities.collect::<Vec<_>>());
        let artifacts: Result<Vec<ArtifactEnvelope>, _> = serde_json::from_value(entities);
        let told = artifacts.map(|artifacts| actions_without_a_link(&set, &artifacts));
        let settable = !["asked", "extension"].contains(&place);
        let named = [("sample.alone", asks), ("sample.with", asks && !settable)];
        let named = named.into_iter().filter(|(_, missing)| *missing);
        let expected: BTreeSet<String> = named.map(|(name, _)| name.to_owned()).collect();
        assert_eq!(told.ok(), Some(expected), "{place} {required}");
    });
}

fn unmounted(reason: &str) -> Refusal {
    let told = format!("this host serves no v2 actions: {reason}");
    let (code, status) = ("route.v2_not_mounted", StatusCode::NOT_FOUND);
    Refusal::new(status, code, told.clone(), told)
}

fn mounted<E: SqlEngine>(host: &DevHost<E>) -> Result<Arc<HostedCell>, Refusal> {
    let mut mount = host.hosted_v2.lock().map_err(Refusal::host)?;
    let identity = host
        .cell()?
        .owner()
        .read()
        .active_definitions_identity()
        .map_err(Refusal::host)?
        .ok_or_else(|| unmounted("no definitions are installed"))?;
    if let Some(hosted) = mount.lookup(&identity) {
        return hosted.map_err(|reason| unmounted(&reason));
    }
    if let Some(pack) = host.compiled_pack_at(identity.0, &identity.1) {
        let hosted = match pack.v2_pack() {
            Some(shared) => Ok(Arc::new(HostedCell::from_shared_pack(
                shared,
                host.scope(),
                mount.key().map_err(Refusal::host)?,
                TOKEN_TTL_MS,
            ))),
            None => Err("the installed definitions declare no v2 action".to_owned()),
        };
        mount.derived = Some(DerivedMount {
            identity,
            hosted: hosted.clone(),
        });
        return hosted.map_err(|reason| unmounted(&reason));
    }
    let set = host
        .active_definitions()?
        .ok_or_else(|| unmounted("no definitions are installed"))?;
    let key = mount.key().map_err(Refusal::host)?;
    let hosted =
        HostedCell::from_installed(&set, host.scope(), key, TOKEN_TTL_MS).and_then(|hosted| {
            hosted
                .map(Arc::new)
                .ok_or_else(|| "the installed definitions declare no v2 action".to_owned())
        });
    mount.derived = Some(DerivedMount {
        identity: (set.version, set.receipt_sha256),
        hosted: hosted.clone(),
    });
    hosted.map_err(|reason| unmounted(&reason))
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

pub fn serve_http_json<E: SqlEngine>(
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
    if let Some(step) = native::review::Step::named(verb) {
        return Some(native::review::http(
            host, actor, access, action, body, now_ms, step,
        ));
    }
    if matches!(verb, "" | "preflight") {
        return Some(native::http(
            host,
            actor,
            action,
            body,
            now_ms,
            verb == "preflight",
        ));
    }
    let hosted = match mounted(host) {
        Ok(hosted) => hosted,
        Err(refusal) => return Some(undecided(&refusal)),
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
    let permission = permitted_cell(host, || {
        message(action, verb, body.as_bytes()).map_or(Ok(false), |msg| {
            hosted.permits(host, (actor, &subject), (&msg, body), now_ms)
        })
    });
    let (permitted, cell) = match permission {
        Ok(permission) => permission,
        Err(refusal) => return Some(undecided(&refusal)),
    };
    let readable = |cell: &Cell<E>, key: &FactKey| key_readable(host, access, &subject, cell, key);
    let caller = Caller {
        principal,
        now_ms,
        permitted,
        readable: &readable,
    };
    Some(hosted.dispatch(&cell, &caller, (action, verb), body.as_bytes()))
}

fn head<E: SqlEngine>(cell: &Cell<E>) -> Result<u64, Refusal> {
    cell.owner().read().head_commit_seq().map_err(Refusal::host)
}

fn permitted_cell<E: SqlEngine>(
    host: &DevHost<E>,
    permits: impl Fn() -> Result<bool, Refusal>,
) -> Result<(bool, crate::host::CellGuard<'_, E>), Refusal> {
    for _ in 0..PERMIT_ATTEMPTS {
        let before = {
            let cell = host.cell()?;
            head(&cell)?
        };
        let permitted = permits()?;
        let cell = host.cell()?;
        if !permitted || head(&cell)? == before {
            return Ok((permitted, cell));
        }
    }
    Ok((false, host.cell()?))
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
) -> Result<bool, Refusal> {
    let row = cell
        .owner()
        .read()
        .object(MAIN_WORLD, key.object_type.as_str(), &key.key);
    Ok(unless_failed(row)?
        .flatten()
        .is_some_and(|row| row_readable(host, access, actor, &row)))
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
    let (snapshot, mut row) =
        match reader.field_and_occurrence_markings(MAIN_WORLD, object_type, id, Some(version.0))? {
            Some((markings, occurrence)) => (Some(markings), occurrence),
            None => (None, BTreeSet::new()),
        };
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

fn declares_change_rules(envelope: &Value) -> bool {
    let set = |value: Option<&Value>| value.and_then(Value::as_bool) == Some(true);
    let Some(payload) = envelope.get("payload") else {
        return false;
    };
    ["/objectType", "/objectTypeExtension", "/interface"]
        .into_iter()
        .filter_map(|root| payload.pointer(root))
        .any(|root| {
            let each = |list: &str| {
                root.get(list)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            };
            set(root.get("immutable"))
                || each("properties").any(|property| set(property.get("immutableAfterCreate")))
                || each("lifecycles").next().is_some()
        })
}

fn stated_types(envelopes: &[Value]) -> BTreeSet<String> {
    envelopes
        .iter()
        .flat_map(|envelope| {
            ["/payload/objectType/name", "/payload/interface/name"]
                .map(|name| envelope.pointer(name).and_then(Value::as_str))
        })
        .flatten()
        .map(str::to_owned)
        .collect()
}

fn states_own_law(envelope: &Value) -> bool {
    let extensions = envelope.pointer("/payload/extensions");
    let extension =
        extensions.and_then(|held| held.get(norn_kernel::action_commit::v2_exec::V2_EXTENSION));
    let laws = extension.and_then(|held| held.get("laws")?.as_array());
    laws.is_some_and(|laws| !laws.is_empty())
}

fn requires_a_link(envelope: &Value) -> bool {
    let forms = ["objectType", "objectTypeExtension", "interface"].into_iter();
    let links = forms.filter_map(|form| {
        let links = envelope.pointer(&format!("/payload/{form}/links"))?;
        links.as_array()
    });
    let mut links = links.flatten();
    links.any(|link| link.pointer("/cardinality/required") == Some(&Value::Bool(true)))
}

fn actions_without_a_link(envelopes: &[Value], artifacts: &[ArtifactEnvelope]) -> BTreeSet<String> {
    let rules = RuleContracts::readable(artifacts);
    let extensions = envelopes
        .iter()
        .filter_map(|envelope| envelope.pointer("/payload/extensions"));
    extensions
        .filter_map(|held| {
            held.get(norn_kernel::action_commit::v2_exec::V2_EXTENSION)?
                .get("action")
        })
        .filter(|action| !unset_links(&rules, action).is_empty())
        .filter_map(|action| action.pointer("/contract/actionId")?.as_str())
        .map(str::to_owned)
        .collect()
}

fn types_read_from_afar(envelopes: &[Value], artifacts: &[ArtifactEnvelope]) -> BTreeSet<String> {
    V2Policy::from_artifacts(artifacts).map_or_else(
        |_| stated_types(envelopes),
        |policy| {
            let read = policy.types_read_from_afar().into_iter();
            read.map(|name| name.as_str().to_owned()).collect()
        },
    )
}

fn change_ruled_types<'a>(
    envelopes: &[Value],
    artifacts: &impl Fn() -> Result<Cow<'a, [ArtifactEnvelope]>, String>,
) -> Result<BTreeSet<String>, String> {
    if !envelopes.iter().any(declares_change_rules) {
        return Ok(BTreeSet::new());
    }
    let Ok(model) = crate::kernel_set::kernel_model(&artifacts()?) else {
        return Ok(stated_types(envelopes));
    };
    let catalog = model.type_catalog();
    let ruled = model.object_types().filter(|object| {
        !matches!(
            catalog.change_rules(&object.name),
            Ok(Some(rules)) if !rules.restrict_changes()
        )
    });
    let mut pending: Vec<&str> = ruled.map(|object| object.name.as_str()).collect();
    let mut named = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if !named.insert(name.to_owned()) {
            continue;
        }
        let objects = model
            .object_types()
            .filter(|held| held.name.as_str() == name);
        for object in objects {
            pending.extend(object.extends.iter().map(ObjectTypeName::as_str));
            pending.extend(object.implements.iter().map(InterfaceName::as_str));
        }
        let interfaces = model.interfaces().filter(|held| held.name.as_str() == name);
        pending.extend(interfaces.flat_map(|held| held.extends.iter().map(InterfaceName::as_str)));
    }
    Ok(named)
}

pub(crate) struct SharedV2Pack {
    defs: Definitions,
    policies: Policies,
    definitions_template: DefinitionsTemplate,
    estimated_bytes: usize,
}

impl SharedV2Pack {
    pub(crate) fn from_canonical_set<'a>(
        envelopes: &[Value],
        receipt_sha256: &str,
        known_model: Option<&norn_cell::Model>,
        artifacts: impl Fn() -> Result<Cow<'a, [ArtifactEnvelope]>, String>,
    ) -> Result<Option<Self>, String> {
        let (mut definitions, mut markings) = (Vec::new(), Vec::new());
        let (mut access, mut unserved) = (Vec::new(), Vec::new());
        let (mut refusals, mut namespaces) = (BTreeMap::new(), BTreeSet::new());
        let interfaces: BTreeSet<InterfaceName> = envelopes
            .iter()
            .filter_map(|envelope| envelope.pointer("/payload/interface/name")?.as_str())
            .map(|name| InterfaceName(name.to_owned()))
            .collect();
        for envelope in envelopes {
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
                let mut object = object.clone();
                if let Some(implements) = object.get_mut("implements") {
                    let stated = serde_json::from_value(implements.take())
                        .map_err(|error| error.to_string())?;
                    *implements = json!(V2Policy::stated_interfaces(&stated, |name| {
                        interfaces.contains(name)
                    }));
                }
                definitions.push(json!({ "kind": "object", "payload": object }));
            }
            if let Some(action) = extension.get("action") {
                let owner = if extension.get("proseEdit").is_some() {
                    "/contract/bindings/0/objectType"
                } else {
                    "/contract/actionId"
                };
                let id = action.pointer(owner).and_then(Value::as_str);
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
        let declares_laws = |envelope: &Value| {
            envelope
                .pointer("/payload/interface/invariants")
                .and_then(Value::as_array)
                .is_some_and(|laws| !laws.is_empty())
        };
        if envelopes.iter().any(declares_laws) {
            let laws = V2Policy::interface_laws(&artifacts()?)?;
            definitions.extend(
                laws.into_values()
                    .flatten()
                    .map(|law| json!({ "kind": "law", "payload": law })),
            );
        }
        let ruled = change_ruled_types(envelopes, &artifacts)?;
        let states_law = |envelope: &Value| envelope.get("kind") == Some(&json!("law"));
        let mut listed = if envelopes.iter().any(states_law) {
            norn_checker::v2_ext::list_laws::touched_types(&artifacts()?)
        } else {
            BTreeSet::new()
        };
        if envelopes.iter().any(states_own_law) || envelopes.iter().any(declares_laws) {
            listed.extend(types_read_from_afar(envelopes, &artifacts()?));
        }
        let needs_link = if envelopes.iter().any(requires_a_link) {
            actions_without_a_link(envelopes, &artifacts()?)
        } else {
            BTreeSet::new()
        };
        if [&ruled, &listed, &needs_link]
            .into_iter()
            .any(|held| !held.is_empty())
        {
            definitions.push(json!({
                "kind": norn_cell_wasm::CHANGE_RULES,
                "payload": {
                    "objectTypes": ruled, "listedTypes": listed, "needsLink": needs_link
                },
            }));
        }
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
        let owned_model = if known_model.is_none() && policies.scopes_reads() {
            crate::kernel_set::kernel_model(&artifacts()?).ok()
        } else {
            None
        };
        let model = known_model.or(owned_model.as_ref());
        defs.authz.scoped = policies.scoped_by(&defs, |object_type, ancestor| {
            model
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
            definitions_template: template,
            estimated_bytes,
        }))
    }

    pub(crate) const fn estimated_bytes(&self) -> usize {
        self.estimated_bytes
    }
}

pub struct HostedCell {
    shared: Arc<SharedV2Pack>,
    scope_wire: BTreeMap<String, String>,
    key: SigningKey,
    ttl_ms: u64,
    issued: AtomicU64,
}

pub type Cell<S> = SqliteCell<FactEvent, RuntimeObject, RuntimeObject, S>;

type Readable<'r, S> = dyn Fn(&Cell<S>, &FactKey) -> Result<bool, Refusal> + 'r;

pub struct Caller<'r, S: SqlEngine> {
    pub principal: Principal,
    pub now_ms: u64,
    pub permitted: bool,
    pub readable: &'r Readable<'r, S>,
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
    #[serde(default)]
    seen: Option<BTreeMap<String, String>>,
    #[serde(default)]
    outcome: Option<crate::actions::confidential::OutcomeChoice>,
}

fn scope_wire_from_cell(scope: &CellScope) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("org".to_owned(), scope.org_id.clone()),
        ("environment".to_owned(), scope.environment_id.clone()),
    ])
}

impl HostedCell {
    pub(crate) fn from_shared_pack(
        shared: Arc<SharedV2Pack>,
        scope: &CellScope,
        key: SigningKey,
        ttl_ms: u64,
    ) -> Self {
        Self {
            shared,
            scope_wire: scope_wire_from_cell(scope),
            key,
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
        let artifacts =
            || crate::kernel_set::retained_artifacts(&set.canonical_set).map(Cow::Owned);
        let Some(shared) =
            SharedV2Pack::from_canonical_set(&envelopes, &set.receipt_sha256, None, artifacts)?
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
        let verifying_hex = norn_cell_wasm::hex(self.key.verifying_key().as_bytes());
        self.shared
            .definitions_template
            .render_json(&verifying_hex, &self.scope_wire)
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

    fn permits<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        (actor, subject): (Option<&str>, &str),
        (msg, body): (&ActionMsg, &str),
        now_ms: u64,
    ) -> Result<bool, Refusal> {
        let verdict = if self.shared.defs.server_decides(&msg.action_id) {
            native::run(host, actor, &msg.action_id, body, now_ms, true, None).map(|_done| true)
        } else {
            self.primary(msg).map_or(Ok(false), |target| {
                native::authorizes(host, subject, msg, &target)
            })
        };
        match verdict {
            Err(refusal) if !refusal.is_host_failure() => Ok(false),
            verdict => verdict,
        }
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

    fn has_every_input(&self, rows: &[norn_cell_wasm::Row], msg: &ActionMsg) -> bool {
        self.shared
            .defs
            .actions
            .get(&msg.action_id)
            .is_some_and(|action| {
                action
                    .def
                    .contract
                    .bindings
                    .iter()
                    .filter(|binding| binding.mode != BindingMode::Produce)
                    .filter_map(|binding| Some((&binding.object_type, msg.ids.get(&binding.name)?)))
                    .all(|(object_type, id)| {
                        rows.iter()
                            .any(|row| row.object_type == *object_type && row.key == *id)
                    })
            })
    }

    pub fn snapshot<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        caller: &Caller<'_, S>,
        msg: &ActionMsg,
    ) -> Result<Option<Snapshot>, Refusal> {
        if msg
            .idempotency_key
            .starts_with(crate::principal::TIMER_KEY_PREFIX)
            || crate::principal::is_reserved_principal(&caller.principal.subject)
        {
            return Ok(None);
        }
        let record = FactKey::new(
            ACTION_CALL_TYPE,
            format!("{}/{}", msg.action_id, msg.idempotency_key),
        );
        let recorded = cell.load(&record).map_err(Refusal::host)?.values;
        if self
            .shared
            .defs
            .actions
            .get(&msg.action_id)
            .is_none_or(|action| action.def.has_confidential_outcome())
            || recorded.is_some() && closed_before(cell.owner(), msg)?
        {
            let mut snapshot = Snapshot::capture_with(
                cell,
                caller.principal.clone(),
                &[],
                BTreeSet::new(),
                caller.now_ms,
                |_key, _version, _properties| Ok(None),
            )
            .map_err(Refusal::host)?;
            snapshot.unpredictable = true;
            return Ok(Some(snapshot));
        }
        let readable = |key: &FactKey| (caller.readable)(cell, key);
        let mut keys = Vec::new();
        for key in self.bound(msg) {
            if readable(&key)? {
                keys.push(key);
            }
        }
        let consumed = cell.consumed_claims(&keys).map_err(Refusal::host)?;
        let own = recorded
            .as_ref()
            .and_then(ActionCallRecord::from_values)
            .filter(|call| call.actor == caller.principal.subject);
        let echoed = own
            .as_ref()
            .filter(|call| resubmits(call, msg))
            .map(|_| record.clone());
        if own.is_some() || (recorded.is_some() && readable(&record)?) {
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
        .map_err(Refusal::host)?;
        snapshot.unpredictable |= !self.has_every_input(&snapshot.rows, msg);
        Ok(Some(snapshot))
    }

    fn dispatch<S: SqlEngine>(
        &self,
        cell: &Cell<S>,
        caller: &Caller<'_, S>,
        (action_id, verb): (&str, &str),
        body: &[u8],
    ) -> (StatusCode, String) {
        if !matches!(verb, "capability" | "snapshot") {
            return refused(&refusal(
                "route.not_found",
                RefusalCategory::Visibility,
                "no such route",
            ));
        }
        let msg = match message(action_id, verb, body) {
            Ok(msg) => msg,
            Err(error) => return refused(&error),
        };
        match self.capability(caller, &msg) {
            Ok(token) if verb == "capability" => response::render(StatusCode::OK, &token),
            Ok(token) if token.claims.decision == Decision::Allow => {
                match self.snapshot(cell, caller, &msg) {
                    Ok(Some(snapshot)) => response::render(StatusCode::OK, &snapshot),
                    Ok(None) => refused(&internal()),
                    Err(refusal) => undecided(&refusal),
                }
            }
            Ok(_) => refused(&refusal(
                "authz.denied",
                RefusalCategory::Permission,
                "the caller may not run this action",
            )),
            Err(error) => refused(&error),
        }
    }
}

fn message(action_id: &str, verb: &str, body: &[u8]) -> Result<ActionMsg, Box<RefusalV2>> {
    asked(action_id, verb, body)?.unmarked().ok_or_else(|| {
        refusal(
            "action.invalid",
            RefusalCategory::Invalid,
            "seen and outcome are sent only with a save",
        )
    })
}

fn asked(action_id: &str, verb: &str, body: &[u8]) -> Result<native::Asked, Box<RefusalV2>> {
    if body.len() > MAX_ACTION_BODY_BYTES {
        return Err(refusal(
            "action.body_too_large",
            RefusalCategory::Limit,
            "the request body is too large",
        ));
    }
    let body: Body = serde_json::from_slice(body).map_err(|error| {
        let told = error.to_string();
        let told = match told.rsplit_once(", expected ") {
            Some((found, wanted)) if !found.starts_with("unknown field") => {
                format!("expected {wanted}")
            }
            Some(_) | None => told,
        };
        refusal("action.invalid", RefusalCategory::Invalid, &told)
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
    if let Some(seen) = &body.seen
        && (!verb.is_empty() || seen.keys().any(|name| !body.ids.contains_key(name)))
    {
        return Err(refusal(
            "action.invalid",
            RefusalCategory::Invalid,
            "seen is sent with a save, for records named in ids",
        ));
    }
    if body.outcome.is_some() && !verb.is_empty() {
        return Err(refusal(
            "action.invalid",
            RefusalCategory::Invalid,
            "outcome is sent with a save",
        ));
    }
    let msg = ActionMsg {
        action_id: action_id.to_owned(),
        ids: body.ids,
        input: body.input,
        idempotency_key,
    };
    Ok(native::Asked::new(msg, body.seen, body.outcome))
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

fn refused(refusal: &RefusalV2) -> (StatusCode, String) {
    response::render(status(refusal), refusal)
}

fn undecided(refusal: &Refusal) -> (StatusCode, String) {
    let status = StatusCode::from_u16(refusal.status);
    response::render(status.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), refusal)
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
