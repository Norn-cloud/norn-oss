//! Unified fail-closed `PolicyEngine` combining Cedar/`AccessIR` (`declared_reads`),
//! host operation roles, and `norn.reveal` privacy rules across all transports.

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

use crate::authz::{
    AccessRequest, Authorizer, Operation, ReadCapability, ReadRequest, read_denied,
};
use crate::declared_reads::{
    DeclaredReads, READ_ACTION, ReadCaller, read_capability_name, row_attributes,
};
use crate::kernel_set;
use crate::object_routes::ObjectAccess;
use crate::principal::{
    AttrValue, MAX_PRINCIPAL_ATTRIBUTES, Principal, is_valid_principal_attribute_name,
    is_valid_principal_attribute_value,
};
use crate::refusal::{Refusal, codes};
use crate::scope::CellScope;

/// Authentication method tag for legacy static operator bearer keys (`--token-file`).
/// Legacy static keys are strictly non-approving (refused on [`Operation::Decide`]).
pub const LEGACY_STATIC_KEY_AUTH_METHOD: &str = "legacy_static_key";

/// Verified caller identity and explicit roles for one cell operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalActor {
    /// Non-blank subject identifier.
    pub user_id: String,
    /// Explicit roles conferred on this caller (empty roles fail closed).
    pub roles: Vec<String>,
    /// Optional ontology identity established by the trusted transport.
    pub represents: Option<norn_ir::entitlement::ObjectRef>,
    /// Verified custom caller attributes.
    pub attributes: BTreeMap<String, AttrValue>,
    /// Optional authentication method (e.g. `"oauth"`, `"password"`, `"legacy_static_key"`).
    pub auth_method: Option<String>,
}

impl LocalActor {
    /// Construct a caller with explicit `user_id` and `roles`.
    #[must_use]
    pub fn new(user_id: impl Into<String>, roles: Vec<String>) -> Self {
        Self {
            user_id: user_id.into(),
            roles,
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: None,
        }
    }

    /// Construct a local owner caller used for trusted initial pack install.
    #[must_use]
    pub fn owner(user_id: impl Into<String>) -> Self {
        Self {
            user_id: user_id.into(),
            roles: vec!["owner".to_owned()],
            represents: None,
            attributes: BTreeMap::new(),
            auth_method: None,
        }
    }

    /// Bind an ontology identity established by the authentication boundary.
    #[must_use]
    pub fn representing(mut self, resource: norn_ir::entitlement::ObjectRef) -> Self {
        self.represents = Some(resource);
        self
    }

    /// Attach verified custom caller attributes.
    #[must_use]
    pub fn with_attributes(mut self, attributes: BTreeMap<String, AttrValue>) -> Self {
        self.attributes = attributes;
        self
    }

    /// Tag the authentication method that established this caller.
    #[must_use]
    pub fn with_auth_method(mut self, auth_method: impl Into<String>) -> Self {
        self.auth_method = Some(auth_method.into());
        self
    }

    /// Whether this caller was authenticated via a deprecated static bearer key.
    #[must_use]
    pub fn is_legacy_static_key(&self) -> bool {
        self.auth_method.as_deref() == Some(LEGACY_STATIC_KEY_AUTH_METHOD)
    }

    /// Convert a verified JWT host [`Principal`] into a [`LocalActor`].
    #[must_use]
    pub fn from_principal(principal: &Principal) -> Self {
        Self {
            user_id: principal.subject_id.clone(),
            roles: principal.roles.clone(),
            represents: None,
            attributes: principal.attributes.clone(),
            auth_method: Some(principal.auth_method.clone()),
        }
    }

    /// Whether this actor satisfies fail-closed syntactic and attribute bounds.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !matches!(self.user_id.trim(), "" | "*")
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

    /// Whether this actor holds any of `allowed` roles.
    #[must_use]
    pub fn has_any(&self, allowed: &[&str]) -> bool {
        self.roles
            .iter()
            .any(|held| allowed.iter().any(|candidate| held == candidate))
    }
}

thread_local! {
    static ACTIVE_ACTOR: RefCell<Option<LocalActor>> = const { RefCell::new(None) };
}

struct ActorGuard(Option<LocalActor>);

impl Drop for ActorGuard {
    fn drop(&mut self) {
        ACTIVE_ACTOR.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

/// Bind `actor` as the active caller for the duration of `run`.
pub fn with_actor<T>(actor: Option<&LocalActor>, run: impl FnOnce() -> T) -> T {
    let previous = ACTIVE_ACTOR.with(|slot| slot.borrow_mut().replace_if(actor.cloned()));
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

fn current_actor(expected_subject: &str) -> Option<LocalActor> {
    ACTIVE_ACTOR.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|actor| actor.user_id == expected_subject && actor.is_valid())
            .cloned()
    })
}

/// Compiled policy state for one definitions revision.
pub struct PolicySnapshot {
    /// Compiled Cedar/`AccessIR` read policy evaluator.
    pub declared_reads: DeclaredReads,
    /// Explicit `norn.reveal` permit rules from installed `AccessIR` policies.
    pub reveal_rules: Vec<AccessRule>,
    /// Whether policy compilation failed (always denies when `true`).
    pub fail_closed: bool,
}

impl Default for PolicySnapshot {
    fn default() -> Self {
        Self {
            declared_reads: DeclaredReads::none(),
            reveal_rules: Vec::new(),
            fail_closed: false,
        }
    }
}

impl PolicySnapshot {
    /// Compile a policy snapshot from the active store definitions.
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
        let Ok(declared_reads) = DeclaredReads::compile_model(store.model(), &artifacts) else {
            return Self::failed();
        };
        let mut reveal_rules = Vec::new();
        for artifact in &artifacts {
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
            reveal_rules,
            fail_closed: false,
        }
    }

    fn failed() -> Self {
        Self {
            declared_reads: DeclaredReads::none(),
            reveal_rules: Vec::new(),
            fail_closed: true,
        }
    }
}

/// Shared, thread-safe single `PolicyEngine` for a cell runtime.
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
    /// Construct an empty policy engine.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slot: Arc::new(RwLock::new(Arc::new(PolicySnapshot::default()))),
        }
    }

    /// Recompile the policy snapshot from `store`.
    ///
    /// # Errors
    /// Returns a host refusal if the policy lock is poisoned.
    pub fn refresh<E: SqlEngine>(&self, store: &HostStore<E>) -> Result<(), Refusal> {
        let next = Arc::new(PolicySnapshot::from_store(store));
        let mut guard = self.slot.write().map_err(Refusal::host)?;
        *guard = next;
        Ok(())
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
                actor_kind: "user",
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
        // Standard roles fallback when an object type has no declared read policy.
        match request.capability {
            ReadCapability::Population | ReadCapability::Values => {
                actor.has_any(&["viewer", "member", "admin", "owner"])
            }
            ReadCapability::Sources => actor.has_any(&["admin", "owner"]),
        }
    }
}

impl Authorizer for PolicyEngine {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        let Some(subject) = request.actor else {
            return Err(read_denied());
        };
        let Some(actor) = current_actor(subject) else {
            return Err(read_denied());
        };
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
        let Some(actor) = current_actor(request.actor) else {
            return Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.into(),
            });
        };
        if actor.has_any(&["member", "admin", "owner"]) {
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
        if current_actor(request.actor).is_some() {
            Ok(())
        } else {
            Err(ActionDenial::Invisible)
        }
    }

    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if current_actor(request.actor).is_some() {
            Ok(())
        } else {
            Err(ActionDenial::Invisible)
        }
    }
}

/// Default [`ObjectAccess`] implementation backed by the active [`LocalActor`].
#[derive(Debug, Default, Clone, Copy)]
pub struct PolicyObjectAccess;

impl ObjectAccess for PolicyObjectAccess {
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
            ActorKind::User,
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
