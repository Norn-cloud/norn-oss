#![doc = " Unified fail-closed `PolicyEngine` combining Cedar/`AccessIR` (`declared_reads`),"]
#![doc = " host operation roles, and `norn.reveal` privacy rules across all transports."]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use norn_cell::{HostStore, ObjectRecord, engine::SqlEngine};
use norn_ir::ArtifactKind;
use norn_ir::access::{AccessCondition, AccessRule, PolicyRoot};
use norn_kernel::authz::{ActorKind, Binding, ResourceInput, UnboundProfile, VerifiedPrincipal};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
};

#[path = "policy_actions.rs"]
mod actions;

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

#[doc = " Authentication method tag for legacy static operator bearer keys (`--token-file`)."]
#[doc = " Legacy static keys are strictly non-approving (refused on [`Operation::Decide`])."]
pub const LEGACY_STATIC_KEY_AUTH_METHOD: &str = "legacy_static_key";

#[doc = " Verified caller identity and explicit roles for one cell operation."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalActor {
    #[doc = " Non-blank subject identifier."]
    pub user_id: String,
    #[doc = " Kind of verified principal. Service callers stay service principals in Cedar."]
    pub actor_kind: ActorKind,
    #[doc = " Explicit roles conferred on this caller (empty roles fail closed)."]
    pub roles: Vec<String>,
    #[doc = " Optional ontology identity established by the trusted transport."]
    pub represents: Option<norn_ir::entitlement::ObjectRef>,
    #[doc = " Verified custom caller attributes."]
    pub attributes: BTreeMap<String, AttrValue>,
    #[doc = " Optional authentication method (e.g. `\"oauth\"`, `\"password\"`, `\"legacy_static_key\"`)."]
    pub auth_method: Option<String>,
}

impl LocalActor {
    #[doc = " Construct a caller with explicit `user_id` and `roles`."]
    #[must_use]
    pub fn new(user_id: impl Into<String>, roles: Vec<String>) -> Self {
        Self {
            user_id: user_id.into(),
            actor_kind: ActorKind::User,
            roles,
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: None,
        }
    }

    #[doc = " Construct a local owner caller used for trusted initial pack install."]
    #[must_use]
    pub fn owner(user_id: impl Into<String>) -> Self {
        Self {
            user_id: user_id.into(),
            actor_kind: ActorKind::User,
            roles: vec!["owner".to_owned()],
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: None,
        }
    }

    #[doc = " Bind an ontology identity established by the authentication boundary."]
    #[must_use]
    pub fn representing(mut self, resource: norn_ir::entitlement::ObjectRef) -> Self {
        self.represents = Some(resource);
        self
    }

    #[doc = " Attach verified custom caller attributes."]
    #[must_use]
    pub fn with_attributes(mut self, attributes: BTreeMap<String, AttrValue>) -> Self {
        self.attributes = attributes;
        self
    }

    #[doc = " Tag the authentication method that established this caller."]
    #[must_use]
    pub fn with_auth_method(mut self, auth_method: impl Into<String>) -> Self {
        self.auth_method = Some(auth_method.into());
        self
    }

    #[doc = " Whether this caller was authenticated via a deprecated static bearer key."]
    #[must_use]
    pub fn is_legacy_static_key(&self) -> bool {
        self.auth_method.as_deref() == Some(LEGACY_STATIC_KEY_AUTH_METHOD)
    }

    #[doc = " Convert a verified JWT host [`Principal`] into a [`LocalActor`]."]
    #[must_use]
    pub fn from_principal(principal: &Principal) -> Self {
        Self {
            user_id: principal.subject_id.clone(),
            actor_kind: principal.actor_kind,
            roles: principal.roles.clone(),
            represents: None,
            attributes: principal.attributes.clone(),
            auth_method: Some(principal.auth_method.clone()),
        }
    }

    #[doc = " Whether this actor satisfies fail-closed syntactic and attribute bounds."]
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !matches!(self.user_id.trim(), "" | "*")
            && !is_reserved_principal(&self.user_id)
            && match self.actor_kind {
                ActorKind::User => true,
                ActorKind::Service => {
                    self.auth_method.as_deref() == Some("api_key")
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

    #[doc = " Whether this actor holds any of `allowed` roles."]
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
}

thread_local! {
    static ACTIVE_ACTOR: RefCell<Option<ActiveCaller>> = const { RefCell::new(None) };
}

struct ActorGuard(Option<ActiveCaller>);

impl Drop for ActorGuard {
    fn drop(&mut self) {
        ACTIVE_ACTOR.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[doc = " Bind `actor` as the active caller for the duration of `run`."]
pub fn with_actor<T>(actor: Option<&LocalActor>, run: impl FnOnce() -> T) -> T {
    let next = actor.map(|caller| ActiveCaller {
        actor: caller.clone(),
        internal_timer: false,
    });
    let previous = ACTIVE_ACTOR.with(|slot| slot.borrow_mut().replace_if(next));
    let _guard = ActorGuard(previous);
    run()
}

fn with_internal_timer_actor<T>(run: impl FnOnce() -> T) -> T {
    let timer = ActiveCaller {
        actor: LocalActor::new(TIMER_PRINCIPAL, vec![TIMER_ROLE.to_owned()]),
        internal_timer: true,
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

fn current_actor(expected_subject: &str) -> Option<LocalActor> {
    current_caller(expected_subject)
        .filter(|entry| !entry.internal_timer)
        .map(|entry| entry.actor)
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
    if !snapshot.declared_reads.governs(object_type) {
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

#[doc = " Compiled policy state for one definitions revision."]
pub struct PolicySnapshot {
    #[doc = " Compiled Cedar/`AccessIR` read policy evaluator."]
    pub declared_reads: DeclaredReads,
    #[doc = " Compiled Cedar/`AccessIR` action policy evaluator."]
    declared_actions: actions::DeclaredActions,
    #[doc = " Explicit `norn.reveal` permit rules from installed `AccessIR` policies."]
    pub reveal_rules: Vec<AccessRule>,
    #[doc = " Whether policy compilation failed (always denies when `true`)."]
    pub fail_closed: bool,
}

impl Default for PolicySnapshot {
    fn default() -> Self {
        Self {
            declared_reads: DeclaredReads::none(),
            declared_actions: actions::DeclaredActions::default(),
            reveal_rules: Vec::new(),
            fail_closed: false,
        }
    }
}

impl PolicySnapshot {
    #[doc = " Compile a policy snapshot from a prepared `model` and decoded `artifacts`."]
    #[must_use]
    pub(crate) fn from_artifacts(
        model: &norn_cell::Model,
        artifacts: &[norn_ir::ArtifactEnvelope],
    ) -> Self {
        let Ok(declared_reads) = DeclaredReads::compile_model(model, artifacts) else {
            return Self::failed();
        };
        let declared_actions = actions::DeclaredActions::compile_model(model, artifacts);
        let mut reveal_rules = Vec::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Policy {
                continue;
            }
            if let Ok(PolicyRoot::Access(ir)) =
                artifact.payload.to_json_value().decode::<PolicyRoot>()
            {
                for rule in ir.rules {
                    if rule.actions.iter().any(|action| action == "norn.reveal") {
                        reveal_rules.push(rule);
                    }
                }
            }
        }
        Self {
            declared_reads,
            declared_actions,
            reveal_rules,
            fail_closed: false,
        }
    }

    #[doc = " Compile a policy snapshot from the active store definitions."]
    pub fn from_store<E: SqlEngine>(store: &HostStore<E>) -> Self {
        let Ok(active) = store.read().installed_definitions(None) else {
            return Self::failed();
        };
        let Some(set) = active else {
            return Self::default();
        };
        let Ok(artifacts) = kernel_set::retained_artifacts(&set.canonical_set) else {
            return Self::failed();
        };
        Self::from_artifacts(store.model(), &artifacts)
    }

    fn failed() -> Self {
        Self {
            declared_reads: DeclaredReads::none(),
            declared_actions: actions::DeclaredActions::default(),
            reveal_rules: Vec::new(),
            fail_closed: true,
        }
    }
}

#[doc = " Shared, thread-safe single `PolicyEngine` for a cell runtime."]
#[derive(Clone)]
pub struct PolicyEngine {
    slot: Arc<RwLock<Arc<PolicySnapshot>>>,
}

impl Default for PolicyEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PolicyEngine {
    #[doc = " Construct an empty policy engine."]
    #[must_use]
    pub fn new() -> Self {
        Self {
            slot: Arc::new(RwLock::new(Arc::new(PolicySnapshot::default()))),
        }
    }

    #[doc = " Install a precompiled shared [`PolicySnapshot`] (from the content-addressed"]
    #[doc = " pack registry) without recompiling Cedar schemas or policies."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a host refusal if the policy lock is poisoned."]
    pub(crate) fn set_snapshot(&self, next: Arc<PolicySnapshot>) -> Result<(), Refusal> {
        let mut guard = self.slot.write().map_err(Refusal::host)?;
        *guard = next;
        Ok(())
    }

    #[doc = " Recompile the policy snapshot from `store`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns a host refusal if the policy lock is poisoned."]
    pub fn refresh<E: SqlEngine>(&self, store: &HostStore<E>) -> Result<(), Refusal> {
        let next = Arc::new(PolicySnapshot::from_store(store));
        self.set_snapshot(next)
    }

    fn snapshot(&self) -> Arc<PolicySnapshot> {
        self.slot
            .read()
            .map_or_else(|_| Arc::new(PolicySnapshot::failed()), |g| Arc::clone(&g))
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
        let object_type = request.access.resource().object_type.as_str();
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
        let allowed = match &request.operation {
            Operation::ReadDefinitions => actor.has_any(&["viewer", "member", "admin", "owner"]),
            Operation::WriteDefinitions
            | Operation::ProvisionCell
            | Operation::SyncSource(_)
            | Operation::ManageConnection(_)
            | Operation::RevokeConnectionGrant(_) => actor.has_any(&["admin", "owner"]),
            Operation::CallAction(_) | Operation::StartRun(_) => {
                actor.has_any(&["member", "admin", "owner"])
            }
            Operation::Decide { roles, .. } => {
                !actor.is_legacy_static_key() && actor.roles.iter().any(|held| roles.contains(held))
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

    fn reveal(&self, actor_id: &str, marking_id: &str) -> bool {
        let snapshot = self.snapshot();
        if snapshot.fail_closed {
            return false;
        }
        let Some(actor) = current_actor(actor_id) else {
            return false;
        };
        for rule in &snapshot.reveal_rules {
            let rt = rule.resource_type.as_str();
            if rt != marking_id && rt != "*" {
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
        if snapshot.declared_actions.permits(&read_caller, request) {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.into(),
            })
        }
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

#[doc = " Default [`ObjectAccess`] implementation backed by the active [`LocalActor`]."]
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
        let principal = VerifiedPrincipal::new(
            caller.user_id,
            caller.actor_kind,
            Some(scope.org_id.clone()),
            caller.roles,
            caller.attributes,
        );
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
    use super::{ActiveCaller, LocalActor, action_read_caller};
    use crate::principal::AttrValue;
    use norn_kernel::authz::ActorKind;
    use std::collections::BTreeMap;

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
        };
        assert_eq!(action_read_caller(&caller).actor_kind, "service");
    }
}
