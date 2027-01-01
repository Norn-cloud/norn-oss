use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use norn_cell::{HostStore, ObjectRecord, engine::SqlEngine};
use norn_ir::ArtifactKind;
use norn_ir::access::{
    AUDIT_ACTION, AUDIT_RESOURCE, AccessCondition, AccessRule, DECLASSIFY_ACTION,
    MARKING_RESOURCE_TYPE, REVEAL_ACTION, ScopeDimension,
};
use norn_kernel::authz::{ActorKind, Binding, ResourceInput, UnboundProfile, VerifiedPrincipal};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
};

#[path = "policy_actions.rs"]
mod actions;
#[path = "policy_report.rs"]
mod report;

pub(crate) use report::{
    access_report, inherited_markings, marked_links, scopes_reads, subject_rules, unapplied_reads,
};

use crate::actions::timers::TIMER_PRINCIPAL;
use crate::authz::{
    AccessRequest, Authorizer, Operation, ReadCapability, ReadRequest, read_denied,
};
use crate::declared_reads::{
    DeclaredReads, READ_ACTION, ReadCaller, ReadStage, read_capability_name, row_attributes,
};
use crate::kernel_set;
use crate::object_routes::ObjectAccess;
use crate::principal::{
    AttrValue, MAX_PRINCIPAL_ATTRIBUTES, Principal, TIMER_ROLE, is_reserved_principal,
    is_valid_principal_attribute_name, is_valid_principal_attribute_value,
};
use crate::refusal::{Refusal, codes};
use crate::scope::CellScope;

pub const LEGACY_STATIC_KEY_AUTH_METHOD: &str = "legacy_static_key";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBinding {
    revocation_epoch: u64,
    token_iat_secs: u64,
    issuer: Option<String>,
}

impl SessionBinding {
    #[must_use]
    pub(crate) const fn directory(revocation_epoch: u64, token_iat_secs: u64) -> Self {
        Self {
            revocation_epoch,
            token_iat_secs,
            issuer: None,
        }
    }

    #[must_use]
    pub(crate) const fn service(
        issuer: String,
        revocation_epoch: u64,
        token_iat_secs: u64,
    ) -> Self {
        Self {
            revocation_epoch,
            token_iat_secs,
            issuer: Some(issuer),
        }
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[must_use]
    pub const fn token_iat_secs(&self) -> u64 {
        self.token_iat_secs
    }

    #[must_use]
    pub fn issuer(&self) -> Option<&str> {
        self.issuer.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalActor {
    pub user_id: String,
    pub actor_kind: ActorKind,
    pub roles: Vec<String>,
    pub represents: Option<norn_ir::entitlement::ObjectRef>,
    pub attributes: BTreeMap<String, AttrValue>,
    pub auth_method: Option<String>,
    pub responsible: Option<String>,
    pub verified: bool,
    pub session_binding: Option<SessionBinding>,
}

impl LocalActor {
    #[must_use]
    pub fn new(user_id: impl Into<String>, roles: Vec<String>) -> Self {
        Self {
            user_id: user_id.into(),
            actor_kind: ActorKind::User,
            roles,
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: None,
            responsible: None,
            verified: false,
            session_binding: None,
        }
    }

    #[must_use]
    pub fn asserted(user_id: &str, roles: Vec<String>) -> Option<Self> {
        let mut actor = Self::new(user_id, roles);
        if let Some((prefix, subject)) = user_id.split_once(':')
            && let Some(kind) = ActorKind::parse(prefix)
        {
            if matches!(subject, "" | "*") || subject.trim() != subject {
                return None;
            }
            actor.actor_kind = kind;
            if kind == ActorKind::Service {
                actor = actor.with_auth_method("local");
            }
        }
        actor.is_valid().then_some(actor)
    }

    #[must_use]
    pub fn owner(user_id: impl Into<String>) -> Self {
        Self {
            user_id: user_id.into(),
            actor_kind: ActorKind::User,
            roles: vec!["owner".to_owned()],
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: None,
            responsible: None,
            verified: false,
            session_binding: None,
        }
    }

    #[must_use]
    pub fn representing(mut self, resource: norn_ir::entitlement::ObjectRef) -> Self {
        self.represents = Some(resource);
        self
    }

    #[must_use]
    pub fn with_attributes(mut self, attributes: BTreeMap<String, AttrValue>) -> Self {
        self.attributes = attributes;
        self
    }

    #[must_use]
    pub fn attested(mut self) -> Self {
        self.verified = true;
        self
    }

    #[must_use]
    pub fn with_auth_method(mut self, auth_method: impl Into<String>) -> Self {
        self.auth_method = Some(auth_method.into());
        self
    }

    #[must_use]
    pub fn is_legacy_static_key(&self) -> bool {
        self.auth_method.as_deref() == Some(LEGACY_STATIC_KEY_AUTH_METHOD)
    }

    #[must_use]
    pub fn from_principal(principal: &Principal) -> Self {
        Self {
            user_id: principal.subject_id.clone(),
            actor_kind: principal.actor_kind,
            roles: principal.roles.clone(),
            represents: None,
            attributes: principal.attributes.clone(),
            auth_method: Some(principal.auth_method.clone()),
            responsible: principal.responsible_person.clone(),
            verified: true,
            session_binding: None,
        }
    }

    #[must_use]
    pub(crate) fn with_session_binding(mut self, binding: SessionBinding) -> Self {
        self.session_binding = Some(binding);
        self
    }

    #[must_use]
    pub const fn session_binding(&self) -> Option<&SessionBinding> {
        self.session_binding.as_ref()
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        !matches!(self.user_id.trim(), "" | "*")
            && !is_reserved_principal(&self.user_id)
            && match self.actor_kind {
                ActorKind::User => self.responsible.is_none(),
                ActorKind::Service => {
                    let method = self.auth_method.as_deref();
                    (matches!(
                        method,
                        Some(
                            "api_key"
                                | "workload_oidc"
                                | "client_credentials"
                                | LEGACY_STATIC_KEY_AUTH_METHOD
                        )
                    ) || (!self.verified && method == Some("local")))
                        && self.attributes.is_empty()
                        && self.represents.is_none()
                }
                ActorKind::Agent | ActorKind::System => false,
            }
            && self.represents.as_ref().is_none_or(|resource| {
                !resource.object_type.as_str().trim().is_empty() && !resource.key.trim().is_empty()
            })
            && !self.roles.is_empty()
            && self
                .roles
                .iter()
                .all(|role| !role.trim().is_empty() && !role.starts_with("norn."))
            && self.attributes.len() <= MAX_PRINCIPAL_ATTRIBUTES
            && self.attributes.iter().all(|(key, value)| {
                is_valid_principal_attribute_name(key) && is_valid_principal_attribute_value(value)
            })
    }

    #[must_use]
    pub fn has_any(&self, allowed: &[&str]) -> bool {
        self.roles
            .iter()
            .any(|held| allowed.iter().any(|candidate| held == candidate))
    }
}

#[derive(Clone)]
struct ActiveCaller {
    actor: LocalActor,
    internal_timer: bool,
    admission: Option<crate::host::Admission>,
}

thread_local! {
    static STARTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ACTIVE_ACTOR: RefCell<Option<ActiveCaller>> = const { RefCell::new(None) };
    static ADMITTED: RefCell<Option<Admitted>> = const { RefCell::new(None) };
}

type Admitted = (LocalActor, crate::host::Admission);

pub(crate) struct AdmittedRequest(Option<Admitted>);

impl Drop for AdmittedRequest {
    fn drop(&mut self) {
        ADMITTED.set(self.0.take());
    }
}

pub(crate) fn admitted_request<E>(
    actor: Option<&LocalActor>,
    check: impl FnOnce() -> Result<(), E>,
) -> Result<AdmittedRequest, E> {
    let admitted = with_actor(actor, || {
        check()?;
        Ok(ACTIVE_ACTOR.with(|slot| {
            let caller = slot.borrow();
            let caller = caller.as_ref()?;
            Some((caller.actor.clone(), caller.admission.clone()?))
        }))
    })?;
    Ok(AdmittedRequest(ADMITTED.replace(admitted)))
}

fn admission_of(actor: &LocalActor) -> Option<crate::host::Admission> {
    ADMITTED.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|(admitted, _)| admitted == actor)
            .map(|(_, admission)| admission.clone())
    })
}

struct ActorGuard(Option<ActiveCaller>);

impl Drop for ActorGuard {
    fn drop(&mut self) {
        ACTIVE_ACTOR.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

struct StartingGuard(bool);

impl Drop for StartingGuard {
    fn drop(&mut self) {
        STARTING.with(|slot| slot.set(self.0));
    }
}

pub(crate) fn at_startup<T>(run: impl FnOnce() -> T) -> T {
    let _guard = StartingGuard(STARTING.with(|slot| slot.replace(true)));
    run()
}

pub(crate) fn is_starting() -> bool {
    STARTING.with(std::cell::Cell::get)
}

pub(crate) fn has_person() -> bool {
    !is_starting()
        && ACTIVE_ACTOR.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|caller| !caller.internal_timer)
        })
}

pub(crate) fn person_to_admit(admission: Option<&crate::host::Admission>) -> Option<LocalActor> {
    ACTIVE_ACTOR.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|caller| admission.is_none() || caller.admission.as_ref() != admission)
            .map(|caller| caller.actor.clone())
    })
}

pub(crate) fn remember_admission(admission: crate::host::Admission) {
    ACTIVE_ACTOR.with(|slot| {
        if let Some(caller) = slot.borrow_mut().as_mut() {
            caller.admission = Some(admission);
        }
    });
}

pub fn with_actor<T>(actor: Option<&LocalActor>, run: impl FnOnce() -> T) -> T {
    let next = actor.map(|caller| ActiveCaller {
        actor: caller.clone(),
        internal_timer: false,
        admission: admission_of(caller),
    });
    let previous = ACTIVE_ACTOR.with(|slot| slot.borrow_mut().replace_if(next));
    let _guard = ActorGuard(previous);
    run()
}

fn with_internal_timer_actor<T>(run: impl FnOnce() -> T) -> T {
    let timer = ActiveCaller {
        actor: LocalActor::new(TIMER_PRINCIPAL, vec![TIMER_ROLE.to_owned()]),
        internal_timer: true,
        admission: None,
    };
    let previous = ACTIVE_ACTOR.with(|slot| slot.borrow_mut().replace_if(Some(timer)));
    let _guard = ActorGuard(previous);
    run()
}

trait ReplaceOpt<T> {
    fn replace_if(&mut self, value: Option<T>) -> Option<T>;
}

impl<T> ReplaceOpt<T> for Option<T> {
    fn replace_if(&mut self, value: Option<T>) -> Option<T> {
        std::mem::replace(self, value)
    }
}

fn current_caller(expected_subject: &str) -> Option<ActiveCaller> {
    ACTIVE_ACTOR.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|entry| {
                if entry.actor.user_id != expected_subject {
                    return false;
                }
                if entry.internal_timer {
                    entry.actor.user_id == TIMER_PRINCIPAL
                        && entry.actor.roles.len() == 1
                        && entry.actor.roles.first().map(String::as_str) == Some(TIMER_ROLE)
                } else {
                    entry.actor.is_valid()
                }
            })
            .cloned()
    })
}

pub(crate) fn current_actor(expected_subject: &str) -> Option<LocalActor> {
    current_caller(expected_subject)
        .filter(|entry| !entry.internal_timer)
        .map(|entry| entry.actor)
}

pub(crate) fn is_internal_timer(expected_subject: &str) -> bool {
    current_caller(expected_subject).is_some_and(|entry| entry.internal_timer)
}

fn action_read_caller(caller: &ActiveCaller) -> ReadCaller<'_> {
    ReadCaller {
        subject_id: &caller.actor.user_id,
        roles: &caller.actor.roles,
        actor_kind: if caller.internal_timer || caller.actor.actor_kind == ActorKind::Service {
            "service"
        } else {
            "user"
        },
        attributes: &caller.actor.attributes,
        verified: caller.actor.verified,
    }
}

fn action_slice_read(
    snapshot: &PolicySnapshot,
    read_caller: &ReadCaller<'_>,
    scope: &norn_kernel::authz::ScopeKey,
    object_type: &str,
    object_id: &str,
    capability: ReadCapability,
    values: Option<&norn_ir::RuntimeObject>,
) -> Result<(), ActionDenial> {
    if snapshot.fail_closed {
        return Err(ActionDenial::Invisible);
    }
    if norn_cell::is_reserved_kernel_name(object_type)
        || !snapshot.declared_reads.governs(object_type)
    {
        return Err(ActionDenial::Invisible);
    }
    let row_attrs = values.map(row_attributes);
    let stage = row_attrs
        .as_ref()
        .map_or(ReadStage::Collection, ReadStage::Row);
    if snapshot.declared_reads.permits_slice(
        read_caller,
        Some(scope),
        (object_type, object_id, scope),
        read_capability_name(capability),
        stage,
    ) {
        Ok(())
    } else {
        Err(ActionDenial::Invisible)
    }
}

fn target_readable(
    snapshot: &PolicySnapshot,
    read_caller: &ReadCaller<'_>,
    scope: &norn_kernel::authz::ScopeKey,
    request: &ActionAuthzRequest<'_>,
    values: Option<&norn_ir::RuntimeObject>,
) -> bool {
    action_slice_read(
        snapshot,
        read_caller,
        scope,
        request.target.object_type.as_str(),
        &request.target.key,
        ReadCapability::Values,
        values,
    )
    .is_ok()
}

fn outside_read_scope(
    snapshot: &PolicySnapshot,
    read_caller: &ReadCaller<'_>,
    scope: &norn_kernel::authz::ScopeKey,
    request: &ActionAuthzRequest<'_>,
) -> bool {
    let reads = |values| target_readable(snapshot, read_caller, scope, request, values);
    let actions = &snapshot.declared_actions;
    request.target_values.is_some()
        && snapshot
            .declared_reads
            .is_caller_scoped(request.target.object_type.as_str())
        && !reads(request.target_values)
        && if actions.creates(&request.action.action_id) {
            reads(None)
        } else {
            !actions.permits_in_scope(read_caller, request)
        }
}

fn permits_marking(rules: &[AccessRule], actor_id: &str, marking_id: &str) -> bool {
    let Some(actor) = current_actor(actor_id) else {
        return false;
    };
    for rule in rules {
        let rt = rule.resource_type.as_str();
        if rt == MARKING_RESOURCE_TYPE {
            if !rule.scope.dimensions.contains(&ScopeDimension::Org)
                || !rule
                    .scope
                    .dimensions
                    .iter()
                    .all(|d| matches!(d, ScopeDimension::Org | ScopeDimension::Environment))
                || !rule
                    .all_of
                    .iter()
                    .any(|c| matches!(c, AccessCondition::Role(_)))
                || !rule
                    .all_of
                    .iter()
                    .any(|c| matches!(c, AccessCondition::Marking(_)))
            {
                continue;
            }
        } else if rt != marking_id && rt != "*" {
            continue;
        }
        let all_ok = rule.all_of.iter().all(|cond| match cond {
            AccessCondition::Role(role) => actor
                .roles
                .iter()
                .any(|held| role.any_of.iter().any(|r| r.as_str() == held.as_str())),
            AccessCondition::Marking(marking) => {
                marking.any_of.iter().any(|m| m.as_str() == marking_id)
            }
            AccessCondition::Resource(_)
            | AccessCondition::Rel(_)
            | AccessCondition::Context(_)
            | AccessCondition::Entitlement(_) => false,
        });
        if all_ok {
            return true;
        }
    }
    false
}

fn permits_audit(rules: &[AccessRule], actor_id: &str) -> bool {
    let Some(actor) = current_actor(actor_id) else {
        return false;
    };
    rules.iter().any(|rule| {
        let dimensions = &rule.scope.dimensions;
        dimensions.contains(&ScopeDimension::Org)
            && dimensions
                .iter()
                .all(|d| matches!(d, ScopeDimension::Org | ScopeDimension::Environment))
            && !rule.all_of.is_empty()
            && rule.all_of.iter().all(|condition| {
                matches!(condition, AccessCondition::Role(role) if actor.roles.iter().any(|held| {
                    role.any_of.iter().any(|named| named.as_str() == held.as_str())
                }))
            })
    })
}

fn ignored_rules(artifacts: &[norn_ir::ArtifactEnvelope]) -> Vec<String> {
    norn_checker::rules_without_effect(artifacts)
        .into_iter()
        .map(|finding| {
            format!(
                "{}: {}",
                finding.artifact_id.as_deref().unwrap_or_default(),
                finding.message
            )
        })
        .collect()
}

pub struct PolicySnapshot {
    pub declared_reads: DeclaredReads,
    declared_actions: actions::DeclaredActions,
    pub reveal_rules: Vec<AccessRule>,
    declassify_rules: Vec<AccessRule>,
    audit_rules: Vec<AccessRule>,
    ignored_rules: Vec<String>,
    subject_rules: Vec<String>,
    pub fail_closed: bool,
    failure: Option<String>,
}

impl Default for PolicySnapshot {
    fn default() -> Self {
        Self {
            declared_reads: DeclaredReads::none(),
            declared_actions: actions::DeclaredActions::default(),
            reveal_rules: Vec::new(),
            declassify_rules: Vec::new(),
            audit_rules: Vec::new(),
            ignored_rules: Vec::new(),
            subject_rules: Vec::new(),
            fail_closed: false,
            failure: None,
        }
    }
}

impl PolicySnapshot {
    #[must_use]
    pub(crate) fn from_artifacts(
        model: &norn_cell::Model,
        artifacts: &[norn_ir::ArtifactEnvelope],
    ) -> Self {
        let declared_reads = match DeclaredReads::compile_model(model, artifacts) {
            Ok(reads) => reads,
            Err(reason) => return Self::failed(reason),
        };
        let declared_actions = actions::DeclaredActions::compile_model(model, artifacts);
        let mut reveal_rules = Vec::new();
        let mut declassify_rules = Vec::new();
        let mut audit_rules = Vec::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Policy {
                continue;
            }
            if let Some(ir) = crate::kernel_set::json_decode::decode_access_ir_ref(
                artifact.payload.as_object_map(),
            ) {
                for rule in ir.rules {
                    if rule.resource_type.as_str() == MARKING_RESOURCE_TYPE
                        && rule
                            .actions
                            .iter()
                            .any(|action| action == DECLASSIFY_ACTION)
                    {
                        declassify_rules.push(rule.clone());
                    }
                    if rule.resource_type.as_str() == AUDIT_RESOURCE
                        && rule.actions.iter().any(|action| action == AUDIT_ACTION)
                    {
                        audit_rules.push(rule.clone());
                    }
                    if rule.actions.iter().any(|action| action == REVEAL_ACTION) {
                        reveal_rules.push(rule);
                    }
                }
            }
        }
        Self {
            declared_reads,
            declared_actions,
            reveal_rules,
            declassify_rules,
            audit_rules,
            ignored_rules: ignored_rules(artifacts),
            subject_rules: subject_rules(artifacts),
            fail_closed: false,
            failure: None,
        }
    }

    pub fn from_store<E: SqlEngine>(store: &HostStore<E>) -> Self {
        Self::installed(store).0
    }

    fn installed<E: SqlEngine>(store: &HostStore<E>) -> (Self, Option<(u64, String)>) {
        let Ok(active) = store.read().installed_definitions(None) else {
            return (Self::failed("installed definitions are unreadable"), None);
        };
        let Some(set) = active else {
            return (Self::default(), None);
        };
        let Ok(artifacts) = kernel_set::retained_artifacts(&set.canonical_set) else {
            return (Self::failed("installed definitions do not decode"), None);
        };
        (
            Self::from_artifacts(store.model(), &artifacts),
            Some((set.version, set.receipt_sha256)),
        )
    }

    fn failed(reason: impl Into<String>) -> Self {
        Self {
            fail_closed: true,
            failure: Some(reason.into()),
            ..Self::default()
        }
    }
}

#[derive(Default)]
struct ActivePolicy {
    rules: Arc<PolicySnapshot>,
    identity: Option<(u64, String)>,
}

#[derive(Clone)]
pub struct PolicyEngine {
    slot: Arc<RwLock<ActivePolicy>>,
    service_policy: Arc<RwLock<Option<crate::principal::service::ServiceRolePolicy>>>,
}

impl Default for PolicyEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PolicyEngine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            slot: Arc::default(),
            service_policy: Arc::default(),
        }
    }

    #[must_use]
    pub fn with_service_policy(self, policy: crate::principal::service::ServiceRolePolicy) -> Self {
        self.set_service_policy(Some(policy));
        self
    }

    pub fn set_service_policy(&self, policy: Option<crate::principal::service::ServiceRolePolicy>) {
        if let Ok(mut guard) = self.service_policy.write() {
            *guard = policy;
        }
    }

    fn current_service_policy(&self) -> Option<crate::principal::service::ServiceRolePolicy> {
        self.service_policy
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn permits_service_action(&self, actor: &LocalActor, action_id: &str) -> bool {
        if actor.actor_kind != ActorKind::Service {
            return true;
        }
        if crate::principal::service::is_forbidden_service_action(action_id) {
            return false;
        }
        self.current_service_policy()
            .is_none_or(|policy| policy.permits_live_action(actor, action_id))
    }

    fn set_snapshot(&self, next: ActivePolicy) -> Result<(), Refusal> {
        let mut guard = self.slot.write().map_err(Refusal::host)?;
        *guard = next;
        Ok(())
    }

    pub(crate) fn use_compiled<E: SqlEngine>(
        &self,
        store: &HostStore<E>,
        pack: &crate::pack_registry::CompiledPack,
    ) -> Result<(), Refusal> {
        let selected = store.read().active_definitions_identity();
        let identity = match selected {
            Ok(Some(identity))
                if identity.1 == pack.receipt_sha256()
                    && pack.model().model_hash() == store.model().model_hash()
                    && pack.model().ddl_hash() == store.model().ddl_hash() =>
            {
                identity
            }
            other => {
                self.set_snapshot(ActivePolicy {
                    rules: Arc::new(PolicySnapshot::failed(
                        "compiled policy differs from active definitions",
                    )),
                    identity: None,
                })?;
                return Err(match other {
                    Err(error) => Refusal::host(error),
                    Ok(_) => Refusal::host("compiled policy differs from active definitions"),
                });
            }
        };
        self.set_snapshot(ActivePolicy {
            rules: pack.policy_snapshot(),
            identity: Some(identity),
        })
    }

    pub fn refresh<E: SqlEngine>(&self, store: &HostStore<E>) -> Result<(), Refusal> {
        let (snapshot, identity) = PolicySnapshot::installed(store);
        self.set_snapshot(ActivePolicy {
            rules: Arc::new(snapshot),
            identity,
        })
    }

    pub(crate) fn follows(&self, installed: Option<&(u64, String)>) -> bool {
        self.slot
            .read()
            .is_ok_and(|active| active.identity.as_ref() == installed)
    }

    fn snapshot(&self) -> Arc<PolicySnapshot> {
        self.slot.read().map_or_else(
            |_| Arc::new(PolicySnapshot::failed("the policy is unavailable")),
            |g| Arc::clone(&g.rules),
        )
    }

    pub(crate) fn ignored_rules(&self) -> Vec<String> {
        self.snapshot().ignored_rules.clone()
    }

    pub(crate) fn refusals(&self, unverified_callers: bool) -> Vec<String> {
        let snapshot = self.snapshot();
        let failed = snapshot.failure.iter().map(|reason| {
            format!(
                "every read and action is refused, because the installed access rules cannot be applied: {reason}. Correct the definitions and install them as an admin or owner"
            )
        });
        let unmatched = (unverified_callers && !snapshot.subject_rules.is_empty()).then(|| {
            format!(
                "callers who use a shared token are not verified, so a rule on the caller's own id permits none of them: {}. Use --oidc-issuer or --jwks-url for people",
                snapshot.subject_rules.join(", ")
            )
        });
        failed.chain(unmatched).collect()
    }

    fn evaluate_read(&self, request: &ReadRequest<'_>, unconditional: bool) -> bool {
        let snapshot = self.snapshot();
        if snapshot.fail_closed {
            return false;
        }
        let subject = &request.access.principal().subject_id;
        let Some(actor) = current_actor(subject) else {
            return false;
        };
        if !crate::privacy::read_binding::policy_read_matches(
            &actor.user_id,
            subject,
            request.capability,
            request.access.capability(),
            request.access.action_id(),
        ) {
            return false;
        }
        let object_type = request.access.resource().object_type.as_str();
        if object_type.starts_with("norn.") {
            return false;
        }
        if snapshot.declared_reads.governs(object_type) {
            let caller = ReadCaller {
                subject_id: &actor.user_id,
                roles: &actor.roles,
                actor_kind: if actor.actor_kind == ActorKind::Service {
                    "service"
                } else {
                    "user"
                },
                attributes: &actor.attributes,
                verified: actor.verified,
            };
            return if unconditional {
                snapshot
                    .declared_reads
                    .unconditional(&caller, request.access)
            } else {
                snapshot
                    .declared_reads
                    .permits_request(&caller, request.access)
            };
        }
        match request.capability {
            ReadCapability::Population | ReadCapability::Values => {
                actor.has_any(&["viewer", "member", "admin", "owner"])
            }
            ReadCapability::Sources => actor.has_any(&["admin", "owner"]),
        }
    }
}

impl Authorizer for PolicyEngine {
    fn authority_identity(&self) -> Option<(u64, String)> {
        let snapshot = self.slot.read().ok()?;
        if snapshot.rules.fail_closed {
            return None;
        }
        snapshot.identity.clone()
    }

    fn requires_authority_identity(&self) -> bool {
        true
    }

    fn authority_failure(&self) -> Option<String> {
        self.snapshot().failure.clone()
    }

    fn verifies_mandate(&self, actor: &str, evidence: &norn_ir::RuntimeObject) -> bool {
        let Some(caller) = current_actor(actor) else {
            return false;
        };
        let matches_claim = |key: &str| {
            matches!(
                (evidence.get(key),caller.attributes.get(key)),
                (Some(norn_ir::RuntimeValue::String(expected)),Some(AttrValue::String(actual)))
                    if !expected.trim().is_empty() && expected == actual
            )
        };
        caller.actor_kind == ActorKind::User
            && matches!(
                caller.auth_method.as_deref(),
                Some("password" | "magic_link" | "oauth")
            )
            && [
                "mandate_org",
                "mandate_env",
                "mandate_type",
                "mandate_id",
                "mandate_version",
                "mandate_action",
                "company_id",
            ]
            .into_iter()
            .all(matches_claim)
            && match evidence.get("decisionBasis") {
                Some(norn_ir::RuntimeValue::String(kind)) if kind == "branchMandate" => {
                    matches_claim("branch_id")
                }
                Some(norn_ir::RuntimeValue::String(kind)) if kind == "companyMandate" => {
                    !caller.attributes.contains_key("branch_id")
                        && !evidence.contains_key("branch_id")
                }
                _ => false,
            }
    }

    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        with_internal_timer_actor(deliver)
    }

    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        let Some(subject) = request.actor else {
            return Err(read_denied());
        };
        let Some(caller) = current_caller(subject) else {
            return Err(read_denied());
        };
        if caller.internal_timer {
            let snapshot = self.snapshot();
            if snapshot.fail_closed {
                return Err(read_denied());
            }
            return match &request.operation {
                Operation::CallAction(action_id)
                    if snapshot.declared_actions.has_policy_for(action_id) =>
                {
                    Ok(())
                }
                Operation::ReadDefinitions
                | Operation::QueryStorage
                | Operation::ManageStorage
                | Operation::CallAction(_)
                | Operation::WriteDefinitions
                | Operation::StartRun(_)
                | Operation::ProvisionCell
                | Operation::SyncSource(_)
                | Operation::ManageConnection(_)
                | Operation::RevokeConnectionGrant(_)
                | Operation::Decide { .. } => Err(read_denied()),
            };
        }
        let actor = &caller.actor;
        if actor.is_legacy_static_key()
            && matches!(
                &request.operation,
                Operation::QueryStorage | Operation::ManageStorage
            )
        {
            return Err(read_denied());
        }
        let allowed = match &request.operation {
            Operation::ReadDefinitions | Operation::QueryStorage => {
                actor.has_any(&["viewer", "member", "admin", "owner"])
            }
            Operation::WriteDefinitions
            | Operation::ManageStorage
            | Operation::ProvisionCell
            | Operation::SyncSource(_)
            | Operation::ManageConnection(_)
            | Operation::RevokeConnectionGrant(_) => actor.has_any(&["admin", "owner"]),
            Operation::CallAction(action_id) | Operation::StartRun(action_id) => {
                actor.has_any(&["member", "admin", "owner"])
                    && self.permits_service_action(actor, action_id)
            }
            Operation::Decide { roles, .. } => {
                actor.actor_kind == ActorKind::User
                    && !actor.is_legacy_static_key()
                    && actor.roles.iter().any(|held| roles.contains(held))
            }
        };
        if allowed { Ok(()) } else { Err(read_denied()) }
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if self.evaluate_read(request, false) {
            Ok(())
        } else {
            Err(read_denied())
        }
    }

    fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        self.evaluate_read(request, true)
    }

    fn read_is_row_independent(&self, object_type: &str) -> bool {
        let snapshot = self.snapshot();
        !snapshot.fail_closed && snapshot.declared_reads.is_row_independent(object_type)
    }

    fn judged_fields(
        &self,
        action: Option<&norn_ir::ActionRoot>,
        object_type: &str,
    ) -> Option<BTreeSet<String>> {
        let snapshot = self.snapshot();
        if snapshot.fail_closed {
            return None;
        }
        let mut named = snapshot.declared_reads.named_fields(object_type)?;
        if let Some(action) = action {
            named.extend(snapshot.declared_actions.named_fields(action)?);
        }
        Some(named)
    }

    fn reveal(&self, actor_id: &str, marking_id: &str) -> bool {
        let snapshot = self.snapshot();
        !snapshot.fail_closed && permits_marking(&snapshot.reveal_rules, actor_id, marking_id)
    }

    fn audits(&self, actor_id: &str) -> bool {
        let snapshot = self.snapshot();
        !snapshot.fail_closed && permits_audit(&snapshot.audit_rules, actor_id)
    }

    fn declassify(&self, actor_id: &str, marking_id: &str) -> bool {
        let snapshot = self.snapshot();
        !snapshot.fail_closed && permits_marking(&snapshot.declassify_rules, actor_id, marking_id)
    }

    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let Some(caller) = current_caller(request.actor) else {
            return Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.into(),
            });
        };
        let snapshot = self.snapshot();
        let Some(scope) = actions::scope_key_from_map(request.scope) else {
            return Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.into(),
            });
        };
        let read_caller = action_read_caller(&caller);
        if snapshot.fail_closed {
            return Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.into(),
            });
        }
        if !caller.internal_timer
            && !self.permits_service_action(&caller.actor, &request.action.action_id)
        {
            return Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.into(),
            });
        }
        if caller.internal_timer
            && snapshot
                .declared_reads
                .governs(request.target.object_type.as_str())
        {
            action_slice_read(
                &snapshot,
                &read_caller,
                &scope,
                request.target.object_type.as_str(),
                &request.target.key,
                ReadCapability::Values,
                request.target_values,
            )?;
        }
        let out_of_scope =
            !caller.internal_timer && outside_read_scope(&snapshot, &read_caller, &scope, request);
        if !out_of_scope && snapshot.declared_actions.permits(&read_caller, request) {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.into(),
            })
        }
    }

    fn refuses_caller(&self, request: &ActionAuthzRequest<'_>) -> bool {
        let snapshot = self.snapshot();
        let Some(caller) = current_caller(request.actor).filter(|_| !snapshot.fail_closed) else {
            return true;
        };
        if !caller.internal_timer
            && !self.permits_service_action(&caller.actor, &request.action.action_id)
        {
            return true;
        }
        !snapshot
            .declared_actions
            .admits_caller(&action_read_caller(&caller), request)
    }

    fn hides_target(&self, request: &ActionAuthzRequest<'_>) -> bool {
        let snapshot = self.snapshot();
        let (Some(caller), Some(scope)) = (
            current_caller(request.actor),
            actions::scope_key_from_map(request.scope),
        ) else {
            return true;
        };
        let unscoped = !snapshot
            .declared_reads
            .is_caller_scoped(request.target.object_type.as_str())
            && !snapshot
                .declared_actions
                .scopes_rows(&request.action.action_id);
        !target_readable(
            &snapshot,
            &action_read_caller(&caller),
            &scope,
            request,
            request.target_values,
        ) && !unscoped
    }

    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        let Some(caller) = current_caller(request.actor) else {
            return Err(ActionDenial::Invisible);
        };
        let snapshot = self.snapshot();
        let Some(scope) = actions::scope_key_from_map(request.scope) else {
            return Err(ActionDenial::Invisible);
        };
        let read_caller = action_read_caller(&caller);
        action_slice_read(
            &snapshot,
            &read_caller,
            &scope,
            request.object_type.as_str(),
            request.object_type.as_str(),
            ReadCapability::Population,
            None,
        )
    }

    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let Some(caller) = current_caller(request.actor) else {
            return Err(ActionDenial::Invisible);
        };
        let snapshot = self.snapshot();
        let Some(scope) = actions::scope_key_from_map(request.scope) else {
            return Err(ActionDenial::Invisible);
        };
        let read_caller = action_read_caller(&caller);
        action_slice_read(
            &snapshot,
            &read_caller,
            &scope,
            request.target.object_type.as_str(),
            &request.target.key,
            ReadCapability::Values,
            request.target_values,
        )
    }

    fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        if crate::principal::is_reserved_principal(actor) {
            return None;
        }
        let caller = current_actor(actor)?;
        Some(norn_cell::flow_run::RunStarter {
            accountable_person: (caller.actor_kind == ActorKind::User)
                .then(|| caller.user_id.clone()),
            subject: caller.user_id,
            actor_kind: if caller.actor_kind == ActorKind::Service {
                "service".to_owned()
            } else {
                "user".to_owned()
            },
            roles: caller.roles,
            role_table: String::new(),
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PolicyObjectAccess;

impl ObjectAccess for PolicyObjectAccess {
    fn is_row_independent_mapping(&self) -> bool {
        true
    }

    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let caller = current_actor(actor).ok_or_else(read_denied)?;
        let principal = VerifiedPrincipal::verify(norn_kernel::authz::PrincipalInput {
            subject_id: caller.user_id,
            actor_kind: caller.actor_kind,
            agent_session_id: Some(scope.org_id.clone()),
            roles: caller.roles,
            attributes: caller.attributes,
        })
        .ok_or_else(read_denied)?;
        let key = scope.authz_key();
        let (ty, resource_id) = row.map_or((object_type, object_type), |r| {
            (r.object_type.as_str(), r.id.as_str())
        });
        let attributes = row.map_or_else(BTreeMap::new, |r| row_attributes(&r.values));
        let resource = ResourceInput {
            object_type: ty.into(),
            id: resource_id.into(),
            scope: key.clone(),
            attributes,
        };
        Ok(norn_kernel::authz::AccessRequest::new(
            &principal,
            Some(key),
            read_capability_name(capability),
            READ_ACTION,
            resource,
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        ))
    }
}

#[cfg(test)]
mod caller_kind_tests {
    use super::{
        ActiveCaller, ActivePolicy, Authorizer as _, LocalActor, PolicyEngine, PolicySnapshot,
        action_read_caller,
    };
    use crate::principal::AttrValue;
    use norn_kernel::authz::ActorKind;
    use std::collections::BTreeMap;

    #[test]
    fn policy_reads_require_the_mapped_capability() -> Result<(), crate::refusal::Refusal> {
        use super::{ObjectAccess, PolicyObjectAccess};
        use crate::authz::{Authorizer, ReadCapability, ReadRequest};

        let engine = super::PolicyEngine::new();
        let actor = LocalActor::owner("user:1");
        let scope = crate::scope::demo_scope();
        let capabilities = [
            ReadCapability::Population,
            ReadCapability::Values,
            ReadCapability::Sources,
        ];
        super::with_actor(Some(&actor), || {
            for mapped in capabilities {
                let access = PolicyObjectAccess.access(
                    &scope,
                    &actor.user_id,
                    mapped,
                    "example.Record",
                    None,
                )?;
                for capability in capabilities {
                    let request = ReadRequest {
                        capability,
                        access: &access,
                    };
                    assert_eq!(engine.read(&request).is_ok(), capability == mapped);
                    assert_eq!(engine.read_unconditional(&request), capability == mapped);
                    assert!(!super::with_actor(None, || engine.read(&request).is_ok()));
                }
            }
            Ok(())
        })
    }

    #[test]
    fn mandate_claims_must_match_every_dimension() {
        use crate::authz::Authorizer;
        use norn_ir::RuntimeValue;
        let engine = super::PolicyEngine::new();
        let mut actor = LocalActor::new("user:1", vec!["owner".into()]).with_auth_method("oauth");
        let mut evidence = norn_ir::RuntimeObject::from([(
            "decisionBasis".into(),
            RuntimeValue::String("branchMandate".into()),
        )]);
        for key in [
            "mandate_org",
            "mandate_env",
            "mandate_type",
            "mandate_id",
            "mandate_version",
            "mandate_action",
            "company_id",
            "branch_id",
        ] {
            actor
                .attributes
                .insert(key.into(), AttrValue::String(key.into()));
            evidence.insert(key.into(), RuntimeValue::String(key.into()));
        }
        let authorized = |actor: &LocalActor, evidence: &norn_ir::RuntimeObject| {
            super::with_actor(Some(actor), || engine.verifies_mandate("user:1", evidence))
        };
        assert!(authorized(&actor, &evidence));
        for key in actor.attributes.keys() {
            let mut mismatch = evidence.clone();
            mismatch.insert(key.clone(), RuntimeValue::String("other".into()));
            assert!(!authorized(&actor, &mismatch));
        }
        actor.attributes.clear();
        assert!(!authorized(&actor, &evidence));
    }

    #[test]
    fn verified_service_actor_stays_service_in_action_policy_context() {
        let actor = LocalActor {
            actor_kind: ActorKind::Service,
            ..LocalActor::new("service:key-1", vec!["member".to_owned()])
                .with_auth_method("api_key")
        };
        assert!(actor.is_valid());

        let caller = ActiveCaller {
            actor,
            internal_timer: false,
            admission: None,
        };
        assert_eq!(action_read_caller(&caller).actor_kind, "service");
    }

    #[test]
    fn service_actor_rejects_unverified_identity_attributes() {
        let mut attributes = BTreeMap::new();
        attributes.insert("department".to_owned(), AttrValue::String("ops".to_owned()));
        let actor = LocalActor {
            actor_kind: ActorKind::Service,
            attributes,
            ..LocalActor::new("service:key-1", vec!["member".to_owned()])
                .with_auth_method("api_key")
        };
        assert!(!actor.is_valid());
    }

    #[test]
    fn internal_timer_remains_service_in_action_policy_context() {
        let caller = ActiveCaller {
            actor: LocalActor::new("service:norn.timer", vec!["norn.timer".to_owned()]),
            internal_timer: true,
            admission: None,
        };
        assert_eq!(action_read_caller(&caller).actor_kind, "service");
    }

    #[test]
    fn an_installed_scope_conflict_fails_closed_with_its_reason() {
        let policy = |id: &str, wide: bool| -> norn_ir::ArtifactEnvelope {
            let mut conditions = vec![serde_json::json!({"role": {"anyOf": ["manager"]}})];
            if !wide {
                conditions.push(serde_json::json!({"resource": {
                    "name": "company", "op": "eq", "value": {"principalAttribute": "company"}
                }}));
            }
            serde_json::from_value(serde_json::json!({
                "irVersion": "0.1", "artifactId": id, "kind": "policy", "namespace": "floor",
                "name": id, "version": "1.0.0", "lifecycle": "draft", "scope": {},
                "dependencies": [], "provenance": {"source": "system"},
                "payload": {"accessVersion": "0.1", "policyId": id,
                    "extensions": {"norn.v2/1.0.0": {}}, "rules": [{
                        "ruleId": "read", "actions": ["norn.read"],
                        "resourceType": "floor.Expense",
                        "scope": {"dimensions": ["org"]}, "allOf": conditions
                    }]}
            }))
            .expect("policy")
        };
        let text = |id: &str| serde_json::json!({"id": id, "type": {"kind": "text"}});
        let expense: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
            "name": "floor.Expense", "properties": [text("company"), text("asked_by")]
        }))
        .expect("type");
        let model = norn_cell::Model::from_definitions(&[expense], &[]).expect("model");
        let action = |policy: &str| -> norn_ir::ActionRoot {
            serde_json::from_value(serde_json::json!({
                "actionId": "floor.approve", "scopeRequired": ["orgId", "environmentId"],
                "idempotent": true, "ledgered": true, "inputSchema": {}, "outputSchema": {},
                "access": {"artifactId": policy},
                "extensions": {"norn.v2/1.0.0": {"action": {"contract": {"bindings": [
                    {"name": "expense", "objectType": "floor.Expense", "mode": "pin"}
                ]}}}}
            }))
            .expect("action")
        };
        let mut approve = serde_json::to_value(policy("floor.desk", false)).expect("envelope");
        approve["artifactId"] = "floor.approve.action".into();
        approve["kind"] = "action".into();
        approve["payload"] = serde_json::to_value(action("floor.approving")).expect("payload");
        let approve: norn_ir::ArtifactEnvelope = serde_json::from_value(approve).expect("action");
        let mut approving = serde_json::to_value(policy("floor.approving", false)).expect("policy");
        let rule = &mut approving["payload"]["rules"][0];
        rule["actions"] = serde_json::json!(["floor.approve"]);
        rule["allOf"][1]["resource"]["name"] = "asked_by".into();
        let approving: norn_ir::ArtifactEnvelope =
            serde_json::from_value(approving).expect("policy");
        let both = ["asked_by", "company"].map(str::to_owned);
        for (wide, failure) in [
            (false, None),
            (true, Some("rule read of floor.desk scopes norn.read")),
        ] {
            let artifacts = [
                policy("floor.desk", false),
                policy("floor.wide", wide),
                approve.clone(),
                approving.clone(),
            ];
            let engine = PolicyEngine::new();
            engine
                .set_snapshot(ActivePolicy {
                    rules: super::Arc::new(PolicySnapshot::from_artifacts(&model, &artifacts)),
                    identity: Some((1, "receipt".to_owned())),
                })
                .expect("snapshot");
            let judged = |action: Option<&norn_ir::ActionRoot>| {
                engine.judged_fields(action, "floor.Expense")
            };
            let told =
                |names: &[String]| failure.is_none().then(|| names.iter().cloned().collect());
            assert_eq!(judged(None), told(&both[1..]));
            assert_eq!(judged(Some(&action("floor.approving"))), told(&both));
            assert_eq!(judged(Some(&action("floor.unknown"))), None);
            let reason = engine.authority_failure();
            assert_eq!(engine.authority_identity().is_none(), failure.is_some());
            assert_eq!(reason.is_some(), failure.is_some(), "{reason:?}");
            assert!(
                reason
                    .unwrap_or_default()
                    .starts_with(failure.unwrap_or_default())
            );
        }
    }
}
