//! Fail-closed scope, role, object-read, and disclosure policy for [`super::LocalCell`].

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, ObjectRecord};
use norn_kernel::authz::{
    ActorKind, Binding, ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
};
use sha2::{Digest as _, Sha256};

use crate::authz::{
    AccessRequest, Authorizer, DenyAll, Operation, ReadCapability, ReadRequest,
    RefusalDetailRequest, read_denied,
};
use crate::object_routes::ObjectAccess;
use crate::question_routes::{DEFAULT_MIN_DISCLOSED_BUCKET, QuestionRuntime, QuestionSnapshot};
use crate::refusal::{Refusal, codes};
use crate::scope::CellScope;

use super::access_eval::{EvalStage, PolicySnapshot, kernel_scope_matches_cell};

pub(super) const LOCAL_ROLE_TABLE: &str = "norn-local-roles/1";
pub(super) const STANDARD_ROLES: [&str; 4] = ["viewer", "member", "admin", "owner"];

/// Verified caller identity and explicit roles for one local cell operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalActor {
    /// Non-blank subject identifier.
    pub user_id: String,
    /// Explicit roles conferred on this caller (empty roles fail closed).
    pub roles: Vec<String>,
    /// A concrete ontology identity established by the trusted local transport.
    /// It is never inferred from an untyped subject id or role name.
    pub represents: Option<norn_ir::entitlement::ObjectRef>,
    /// Verified custom caller attributes (e.g. `branch_code`, `party_id`).
    pub attributes: BTreeMap<String, norn_kernel::authz::AttrValue>,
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
        }
    }

    /// Bind an ontology identity established by the local authentication boundary.
    #[must_use]
    pub fn representing(mut self, resource: norn_ir::entitlement::ObjectRef) -> Self {
        self.represents = Some(resource);
        self
    }

    /// Attach verified custom caller attributes established by the local authentication boundary.
    #[must_use]
    pub fn with_attributes(
        mut self,
        attributes: BTreeMap<String, norn_kernel::authz::AttrValue>,
    ) -> Self {
        self.attributes = attributes;
        self
    }

    pub(super) fn is_valid(&self) -> bool {
        if TIMER_PRINCIPAL_ACTIVE.with(std::cell::Cell::get)
            && self.user_id == crate::timers::TIMER_PRINCIPAL
            && self.roles.as_slice() == [crate::timers::TIMER_ROLE]
            && self.represents.is_none()
            && self.attributes.is_empty()
        {
            return true;
        }
        !matches!(self.user_id.trim(), "" | "*")
            && !crate::timers::is_reserved_principal(&self.user_id)
            && self.represents.as_ref().is_none_or(|resource| {
                !resource.object_type.as_str().trim().is_empty() && !resource.key.trim().is_empty()
            })
            && !self.roles.is_empty()
            && self.roles.iter().all(|role| {
                !role.trim().is_empty()
                    && role != crate::timers::TIMER_ROLE
                    && !role.starts_with("norn.")
            })
            && self.attributes.len() <= crate::principal::MAX_PRINCIPAL_ATTRIBUTES
            && self.attributes.iter().all(|(key, value)| {
                crate::principal::is_valid_principal_attribute_name(key)
                    && crate::principal::is_valid_principal_attribute_value(value)
            })
    }

    pub(super) fn has_any(&self, allowed: &[&str]) -> bool {
        self.roles
            .iter()
            .any(|held| allowed.iter().any(|candidate| held == candidate))
    }

    pub(super) fn has_any_owned(&self, allowed: &[String]) -> bool {
        self.roles.iter().any(|held| allowed.contains(held))
    }
}

/// The shared policy cache of one [`super::LocalCell`]. Each operation reads
/// one immutable snapshot from it and keeps that snapshot for its duration.
pub(super) type PolicySlot = Arc<RwLock<Arc<PolicySnapshot>>>;

/// The authority one operation runs under: the snapshot it captured
/// atomically with its definitions version, keyed to the cell it came from.
struct BoundAuthority {
    slot: PolicySlot,
    snapshot: Arc<PolicySnapshot>,
}

thread_local! {
    static ACTIVE_ACTOR: RefCell<Option<LocalActor>> = const { RefCell::new(None) };
    static ACTIVE_AUTHORITY: RefCell<Option<BoundAuthority>> = const { RefCell::new(None) };
    static TIMER_PRINCIPAL_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(feature = "scenario-harness")]
    static PACK_QUESTION_BOOTSTRAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct TimerPrincipalGuard(bool);

impl Drop for TimerPrincipalGuard {
    fn drop(&mut self) {
        TIMER_PRINCIPAL_ACTIVE.with(|flag| flag.set(self.0));
    }
}

#[cfg(feature = "scenario-harness")]
struct BootstrapGuard(bool);

#[cfg(feature = "scenario-harness")]
impl Drop for BootstrapGuard {
    fn drop(&mut self) {
        PACK_QUESTION_BOOTSTRAP.with(|flag| flag.set(self.0));
    }
}

#[cfg(feature = "scenario-harness")]
pub(super) fn with_pack_question_bootstrap<T>(run: impl FnOnce() -> T) -> T {
    let previous = PACK_QUESTION_BOOTSTRAP.with(|flag| flag.replace(true));
    let _guard = BootstrapGuard(previous);
    run()
}

#[cfg(feature = "scenario-harness")]
fn is_pack_question_bootstrap(actor: &LocalActor) -> bool {
    PACK_QUESTION_BOOTSTRAP.with(std::cell::Cell::get)
        && actor.user_id == super::LOCAL_OWNER_ACTOR
        && actor.has_any(&["owner"])
}

struct ActorGuard(Option<LocalActor>);

impl Drop for ActorGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        ACTIVE_ACTOR.with(|slot| {
            let _replaced = slot.replace(previous);
        });
    }
}

struct AuthorityGuard(Option<BoundAuthority>);

impl Drop for AuthorityGuard {
    fn drop(&mut self) {
        let previous = self.0.take();
        ACTIVE_AUTHORITY.with(|slot| {
            let _replaced = slot.replace(previous);
        });
    }
}

pub(super) fn with_actor<T>(actor: Option<&LocalActor>, run: impl FnOnce() -> T) -> T {
    let next = actor.filter(|candidate| candidate.is_valid()).cloned();
    let previous = ACTIVE_ACTOR.with(|slot| slot.replace(next));
    let _guard = ActorGuard(previous);
    run()
}

/// [`with_actor`], with every policy decision of `run` for the cell owning
/// `slot` made by `snapshot`, never by a cache another request refreshed.
pub(super) fn with_authority<T>(
    actor: Option<&LocalActor>,
    slot: &PolicySlot,
    snapshot: &Arc<PolicySnapshot>,
    run: impl FnOnce() -> T,
) -> T {
    let bound = BoundAuthority {
        slot: Arc::clone(slot),
        snapshot: Arc::clone(snapshot),
    };
    let previous = ACTIVE_AUTHORITY.with(|active| active.replace(Some(bound)));
    let _guard = AuthorityGuard(previous);
    with_actor(actor, run)
}

pub(super) fn current_actor() -> Option<LocalActor> {
    ACTIVE_ACTOR.with(|slot| slot.borrow().clone())
}

pub(super) struct LocalPolicy {
    pub(super) scope: CellScope,
    pub(super) policies: PolicySlot,
}

impl LocalPolicy {
    /// The snapshot bound for this cell's current operation, else the cell's
    /// cached snapshot. A poisoned cache fails closed.
    fn snapshot(&self) -> Arc<PolicySnapshot> {
        self.bound_snapshot().unwrap_or_else(|| {
            self.policies.read().map_or_else(
                |_poisoned| Arc::new(PolicySnapshot::fail_closed()),
                |cached| Arc::clone(&cached),
            )
        })
    }

    fn bound_snapshot(&self) -> Option<Arc<PolicySnapshot>> {
        ACTIVE_AUTHORITY.with(|active| {
            active
                .borrow()
                .as_ref()
                .filter(|bound| Arc::ptr_eq(&bound.slot, &self.policies))
                .map(|bound| Arc::clone(&bound.snapshot))
        })
    }

    fn timer_actor() -> LocalActor {
        LocalActor::new(
            crate::timers::TIMER_PRINCIPAL,
            vec![crate::timers::TIMER_ROLE.to_owned()],
        )
    }

    fn active_matching(expected_actor: Option<&str>) -> Option<LocalActor> {
        let expected = expected_actor?;
        if expected == crate::timers::TIMER_PRINCIPAL
            && TIMER_PRINCIPAL_ACTIVE.with(std::cell::Cell::get)
        {
            return Some(Self::timer_actor());
        }
        let active = current_actor()?;
        (active.is_valid() && active.user_id == expected).then_some(active)
    }

    fn authorize_action(
        &self,
        actor: &LocalActor,
        action_id: &str,
        stage: &EvalStage<'_>,
    ) -> Result<(), String> {
        self.snapshot().authorize_action(actor, action_id, stage)
    }
}

impl Authorizer for LocalPolicy {
    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let previous = TIMER_PRINCIPAL_ACTIVE.with(|flag| flag.replace(true));
        let _guard = TimerPrincipalGuard(previous);
        deliver()
    }

    fn supports_action_reference_lineage(&self, action: &norn_ir::ActionRoot) -> bool {
        self.bound_snapshot()
            .is_some_and(|snapshot| snapshot.supports_reference_lineage(action))
    }

    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        if request.scope != &self.scope {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "request scope does not match cell scope",
                current_actor().as_ref(),
                request.actor,
            );
            return DenyAll.authorize(request);
        }
        let Some(actor) = Self::active_matching(request.actor) else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "missing or invalid actor",
                current_actor().as_ref(),
                request.actor,
            );
            return DenyAll.authorize(request);
        };
        let allowed = match &request.operation {
            Operation::ReadDefinitions => {
                actor.has_any(&STANDARD_ROLES) || self.snapshot().grants_domain_role(&actor)
            }
            Operation::WriteDefinitions
            | Operation::SyncSource(_)
            | Operation::ManageConnection(_)
            | Operation::RevokeConnectionGrant(_) => actor.has_any(&["admin", "owner"]),
            Operation::ProvisionCell => actor.has_any(&["owner"]),
            Operation::CallAction(action_id) => self
                .authorize_action(
                    &actor,
                    action_id,
                    &EvalStage::PreStorage {
                        scope: request.scope,
                    },
                )
                .is_ok(),
            Operation::StartRun(_) => actor.has_any(&["member", "admin", "owner"]),
            Operation::Decide { roles, .. } => {
                actor.has_any(&STANDARD_ROLES) && actor.has_any_owned(roles)
            }
        };
        if allowed {
            Ok(())
        } else {
            #[cfg(feature = "scenario-harness")]
            if !matches!(request.operation, Operation::CallAction(_)) {
                super::explore_trace::record_denied(
                    "actor lacks required role for operation",
                    Some(&actor),
                    None,
                );
            }
            DenyAll.authorize(request)
        }
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let Some(actor) = Self::active_matching(Some(&request.access.principal().subject_id))
        else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "missing or invalid actor",
                current_actor().as_ref(),
                Some(&request.access.principal().subject_id),
            );
            return Err(read_denied());
        };
        #[cfg(feature = "scenario-harness")]
        if request.access.context().contains_key(DENIED_QUESTION_ROW) {
            return Err(read_denied());
        }
        let resource = request.access.resource();
        if request.access.scope() != Some(&resource.scope)
            || resource.scope.org != self.scope.org_id
            || resource.scope.environment.as_deref() != Some(self.scope.environment_id.as_str())
            || resource.scope.tenant.is_some()
            || resource.scope.workspace.is_some()
            || resource.scope.business_unit.is_some()
        {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "request scope does not match cell scope",
                Some(&actor),
                None,
            );
            return Err(read_denied());
        }
        #[cfg(feature = "scenario-harness")]
        let bootstrap = is_pack_question_bootstrap(&actor)
            && matches!(
                request.capability,
                ReadCapability::Population | ReadCapability::Values
            );
        #[cfg(not(feature = "scenario-harness"))]
        let bootstrap = false;
        let declared = if bootstrap {
            true
        } else {
            self.snapshot().authorize_read(
                &actor,
                &resource.object_type,
                &EvalStage::ReadCollection {
                    scope: &self.scope,
                    target_type: &resource.object_type,
                    defer_relations: true,
                },
            )?
        };
        let allowed = match request.capability {
            ReadCapability::Population | ReadCapability::Values if declared => true,
            ReadCapability::Population => actor.has_any(&STANDARD_ROLES),
            ReadCapability::Values => actor.has_any(&["member", "admin", "owner"]),
            ReadCapability::Sources => actor.has_any(&["admin", "owner"]),
        };
        #[cfg(feature = "scenario-harness")]
        if allowed && !declared {
            use super::explore_trace::{AuthzTrace, record};
            if let Some(role) = actor.roles.iter().find(|role| match request.capability {
                ReadCapability::Population => STANDARD_ROLES.contains(&role.as_str()),
                ReadCapability::Values => matches!(role.as_str(), "member" | "admin" | "owner"),
                ReadCapability::Sources => matches!(role.as_str(), "admin" | "owner"),
            }) {
                record(|| AuthzTrace::UngovernedRoleFallback { role: role.clone() });
            }
        }
        if allowed {
            Ok(())
        } else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "actor lacks required role for read",
                Some(&actor),
                None,
            );
            Err(read_denied())
        }
    }

    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let Some(actor) = Self::active_matching(Some(request.actor)) else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "missing or invalid actor",
                current_actor().as_ref(),
                Some(request.actor),
            );
            return Err(ActionDenial::Forbidden {
                reason: codes::AUTHZ_DENIED.to_owned(),
            });
        };
        let stage = EvalStage::Kernel {
            cell_scope: &self.scope,
            request_scope: request.scope,
            target_type: request.target.object_type.as_str(),
            target_values: request.target_values,
        };
        self.authorize_action(&actor, &request.action.action_id, &stage)
            .map_err(|reason| ActionDenial::Forbidden { reason })
    }

    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let Some(actor) = Self::active_matching(Some(request.actor)) else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "missing or invalid actor",
                current_actor().as_ref(),
                Some(request.actor),
            );
            return Err(ActionDenial::Invisible);
        };
        match kernel_scope_matches_cell(&self.scope, request.scope) {
            Ok(()) => {}
            #[cfg(feature = "scenario-harness")]
            Err(reason) => {
                super::explore_trace::record_denied(reason, Some(&actor), None);
                return Err(ActionDenial::Invisible);
            }
            #[cfg(not(feature = "scenario-harness"))]
            Err(_) => return Err(ActionDenial::Invisible),
        }
        let snapshot = self.snapshot();
        if request.action.slice_read_policy == norn_ir::SliceReadPolicy::ActionGoverned {
            let ok = snapshot.action_declares_slice_type(
                request.action,
                request.declared_type,
                Some(&request.target.object_type),
            ) && snapshot
                .authorize_action(
                    &actor,
                    &request.action.action_id,
                    &EvalStage::PreStorage { scope: &self.scope },
                )
                .is_ok();
            return if ok {
                Ok(())
            } else {
                Err(ActionDenial::Invisible)
            };
        }
        let declared = snapshot
            .authorize_slice_read(
                &actor,
                request.target.object_type.as_str(),
                &EvalStage::Read {
                    scope: &self.scope,
                    target_type: request.target.object_type.as_str(),
                    target_values: request.target_values,
                    relations: None,
                },
            )
            .map_err(|_denied| ActionDenial::Invisible)?;
        if declared {
            return Ok(());
        }
        if actor.has_any(&["member", "admin", "owner"]) {
            Ok(())
        } else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "actor lacks required role for slice read",
                Some(&actor),
                None,
            );
            Err(ActionDenial::Invisible)
        }
    }

    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        let Some(actor) = Self::active_matching(Some(request.actor)) else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "missing or invalid actor",
                current_actor().as_ref(),
                Some(request.actor),
            );
            return Err(ActionDenial::Invisible);
        };
        match kernel_scope_matches_cell(&self.scope, request.scope) {
            Ok(()) => {}
            #[cfg(feature = "scenario-harness")]
            Err(reason) => {
                super::explore_trace::record_denied(reason, Some(&actor), None);
                return Err(ActionDenial::Invisible);
            }
            #[cfg(not(feature = "scenario-harness"))]
            Err(_) => return Err(ActionDenial::Invisible),
        }
        let snapshot = self.snapshot();
        if request.action.slice_read_policy == norn_ir::SliceReadPolicy::ActionGoverned {
            let ok = snapshot.action_declares_slice_type(request.action, request.object_type, None)
                && snapshot
                    .authorize_action(
                        &actor,
                        &request.action.action_id,
                        &EvalStage::PreStorage { scope: &self.scope },
                    )
                    .is_ok();
            return if ok {
                Ok(())
            } else {
                Err(ActionDenial::Invisible)
            };
        }
        if request.is_multi_row()
            && !snapshot.authorize_full_slice_read(
                &actor,
                request.object_type.as_str(),
                &self.scope,
            )
        {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "actor lacks unconditional full-slice read permission",
                Some(&actor),
                None,
            );
            return Err(ActionDenial::Invisible);
        }
        let declared = snapshot
            .authorize_slice_read(
                &actor,
                request.object_type.as_str(),
                &EvalStage::ReadCollection {
                    scope: &self.scope,
                    target_type: request.object_type.as_str(),
                    defer_relations: false,
                },
            )
            .map_err(|_denied| ActionDenial::Invisible)?;
        if declared {
            return Ok(());
        }
        if actor.has_any(&["member", "admin", "owner"]) {
            Ok(())
        } else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "actor lacks required role for slice read",
                Some(&actor),
                None,
            );
            Err(ActionDenial::Invisible)
        }
    }

    fn authority_version(&self) -> Option<u64> {
        Some(
            self.snapshot()
                .identity()
                .map_or(0, |(version, _)| *version),
        )
    }

    fn authority_identity(&self) -> Option<(u64, String)> {
        Some(self.snapshot().identity().cloned().unwrap_or_default())
    }

    fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        if actor == crate::timers::TIMER_PRINCIPAL {
            return None;
        }
        let active = Self::active_matching(Some(actor))?;
        Some(norn_cell::flow_run::RunStarter {
            subject: active.user_id.clone(),
            actor_kind: "user".to_owned(),
            roles: active.roles,
            role_table: LOCAL_ROLE_TABLE.to_owned(),
            accountable_person: Some(active.user_id),
        })
    }

    fn reveal(&self, actor: &str, marking_id: &str) -> bool {
        Self::active_matching(Some(actor)).is_some_and(|active| {
            self.snapshot()
                .authorize_reveal(&active, marking_id, &self.scope)
        })
    }

    fn declassify(&self, actor: &str, marking_id: &str) -> bool {
        Self::active_matching(Some(actor)).is_some_and(|active| {
            self.snapshot()
                .authorize_declassify(&active, marking_id, &self.scope)
        })
    }

    fn disclose_refusal_detail(&self, request: &RefusalDetailRequest<'_>) -> bool {
        Self::active_matching(Some(request.actor))
            .is_some_and(|actor| actor.has_any(&["admin", "owner"]))
    }
}

const fn read_capability_name(capability: ReadCapability) -> &'static str {
    match capability {
        ReadCapability::Population => "norn.read.population",
        ReadCapability::Values => "norn.read.values",
        ReadCapability::Sources => "norn.read.sources",
    }
}

pub(super) fn build_read_access(
    scope: &CellScope,
    actor: &str,
    capability: ReadCapability,
    object_type: &str,
    row: Option<&ObjectRecord>,
) -> norn_kernel::authz::AccessRequest {
    let (ty, id) = row.map_or((object_type, object_type), |record| {
        (record.object_type.as_str(), record.id.as_str())
    });
    read_resource(scope, actor, capability, ty, id, BTreeMap::new())
}
fn read_resource(
    scope: &CellScope,
    actor: &str,
    capability: ReadCapability,
    ty: &str,
    id: &str,
    context: BTreeMap<String, norn_kernel::authz::AttrValue>,
) -> norn_kernel::authz::AccessRequest {
    let key = ScopeKey {
        org: scope.org_id.clone(),
        environment: Some(scope.environment_id.clone()),
        tenant: None,
        workspace: None,
        business_unit: None,
    };
    norn_kernel::authz::AccessRequest::new(
        &VerifiedPrincipal::new(actor, ActorKind::User, None, Vec::new(), BTreeMap::new()),
        Some(key.clone()),
        read_capability_name(capability),
        "norn.read",
        ResourceInput {
            object_type: ty.into(),
            id: id.into(),
            scope: key,
            attributes: BTreeMap::new(),
        },
        context,
        Binding::Unbound(UnboundProfile::HostedRead),
    )
}

pub(super) struct LocalObjectAccess<'a> {
    pub(super) snapshot: Arc<PolicySnapshot>,
    pub(super) host: &'a crate::host::DevHost<NativeEngine>,
    pub(super) version: (u64, Option<(u64, u64)>),
}

impl ObjectAccess for LocalObjectAccess<'_> {
    fn read_version(&self) -> Option<(u64, Option<(u64, u64)>)> {
        Some(self.version)
    }

    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let Some(active) = LocalPolicy::active_matching(Some(actor)) else {
            #[cfg(feature = "scenario-harness")]
            super::explore_trace::record_denied(
                "missing or invalid actor",
                current_actor().as_ref(),
                Some(actor),
            );
            return Err(read_denied());
        };
        let mut relations = BTreeSet::new();
        {
            let cell = self.host.cell()?;
            let reader = cell.owner().read();
            if crate::object_routes::version_of(&reader)? != self.version {
                return Err(crate::object_routes::snapshot_moved());
            }
            if let (Some(row), Some(represents)) = (row, active.represents.as_ref()) {
                for role in self.snapshot.relation_roles(object_type) {
                    let key = norn_kernel::LinkKey::new(
                        norn_kernel::FactKey::new(&row.object_type, &row.id),
                        &role,
                        norn_kernel::FactKey::new(represents.object_type.as_str(), &represents.key),
                    );
                    if norn_kernel::CellHost::load_link(&*cell, &key)
                        .is_ok_and(|link| link.exists())
                    {
                        relations.insert(role);
                    }
                }
            }
            if crate::object_routes::version_of(&reader)? != self.version {
                return Err(crate::object_routes::snapshot_moved());
            }
        }
        let values = row.map(|record| &record.values);
        let stage = row.map_or(
            EvalStage::ReadCollection {
                scope,
                target_type: object_type,
                defer_relations: true,
            },
            |_| EvalStage::Read {
                scope,
                target_type: object_type,
                target_values: values,
                relations: Some(&relations),
            },
        );
        self.snapshot.authorize_read(&active, object_type, &stage)?;
        Ok(build_read_access(
            scope,
            actor,
            capability,
            object_type,
            row,
        ))
    }
}

pub(super) struct LocalDisclosure {
    pub(super) handle_key: [u8; 32],
}

impl LocalDisclosure {
    pub(super) fn for_scope(scope: &CellScope) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"norn-local-handle-key/1\0");
        hasher.update(scope.org_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(scope.environment_id.as_bytes());
        let digest = hasher.finalize();
        let mut handle_key = [0_u8; 32];
        handle_key.copy_from_slice(&digest);
        Self { handle_key }
    }
}

impl QuestionRuntime<NativeEngine> for LocalDisclosure {
    fn plan(
        &self,
        _question: &str,
    ) -> Result<norn_checker::metric::compute::QuestionPlan, Refusal> {
        Err(read_denied())
    }

    fn snapshot(
        &self,
        _store: &HostStore<NativeEngine>,
        _plan: &norn_checker::metric::compute::QuestionPlan,
        _actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        Err(read_denied())
    }

    fn access(
        &self,
        _scope: &CellScope,
        _actor: &str,
        _question: &str,
        _capability: ReadCapability,
        _row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Err(read_denied())
    }

    fn min_disclosed_bucket(&self) -> usize {
        DEFAULT_MIN_DISCLOSED_BUCKET
    }

    fn handle_key(&self) -> &[u8] {
        &self.handle_key
    }

    fn collection_access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Ok(build_read_access(
            scope,
            actor,
            capability,
            object_type,
            None,
        ))
    }
}

/// A negative verdict from the frozen row policy. The evaluator treats a denied
/// read as an invisible row and reserves mapping errors for invalid identities.
#[cfg(feature = "scenario-harness")]
const DENIED_QUESTION_ROW: &str = "norn.question.row_denied";

/// Frozen policy used to check every source row of a scenario question.
#[cfg(feature = "scenario-harness")]
pub(super) struct ScenarioReadPolicy(pub(super) Arc<PolicySnapshot>);

#[cfg(feature = "scenario-harness")]
impl crate::question_routes::revision::RevisionAccess for ScenarioReadPolicy {
    /// Authorize a collection or row. Relation conditions require a committed witness.
    fn request(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        resource: crate::question_routes::revision::ReadResource<'_>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let ty = resource.object_type;
        let values = resource.values;
        let active = LocalPolicy::active_matching(Some(actor)).ok_or_else(read_denied)?;
        let stage = values.map_or(
            EvalStage::ReadCollection {
                scope,
                target_type: ty,
                defer_relations: false,
            },
            |record| EvalStage::Read {
                scope,
                target_type: ty,
                target_values: Some(record),
                relations: None,
            },
        );
        let verdict = if values.is_none() && is_pack_question_bootstrap(&active) {
            Ok(true)
        } else {
            self.0.authorize_read(&active, ty, &stage)
        };
        let mut context = BTreeMap::new();
        if values.is_some() && verdict.is_err() {
            context.insert(
                DENIED_QUESTION_ROW.to_owned(),
                norn_kernel::authz::AttrValue::Bool(true),
            );
        } else {
            verdict?;
        }
        Ok(read_resource(
            scope,
            actor,
            capability,
            ty,
            resource.id,
            context,
        ))
    }
    fn collection(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        self.request(
            scope,
            actor,
            capability,
            crate::question_routes::revision::ReadResource {
                object_type,
                id: object_type,
                values: None,
            },
        )
    }
}

pub(super) fn eval_resource_principal_attr(
    prop: &str,
    op: norn_ir::access::ResourceCompareOp,
    attr: &str,
    actor: &LocalActor,
    stage: &EvalStage<'_>,
) -> Result<(), &'static str> {
    use norn_ir::access::{AccessLiteral, ResourceCompareOp};
    use norn_kernel::authz::AttrValue;
    let id_val;
    let value = if attr == "id" {
        id_val = AttrValue::String(actor.user_id.clone());
        &id_val
    } else if let Some(explicit) = actor.attributes.get(attr) {
        explicit
    } else if attr == "subject_id" {
        id_val = AttrValue::String(actor.user_id.clone());
        &id_val
    } else {
        return Err("principalAttribute is missing on actor");
    };
    let target_values = match stage {
        EvalStage::PreStorage { .. } | EvalStage::ReadCollection { .. } => {
            return match (op, value) {
                (ResourceCompareOp::In, AttrValue::Set(items))
                    if items.iter().all(|i| matches!(i, AttrValue::String(_))) =>
                {
                    Ok(())
                }
                (
                    ResourceCompareOp::Eq | ResourceCompareOp::Ne,
                    AttrValue::Bool(_) | AttrValue::Long(_) | AttrValue::String(_),
                )
                | (
                    ResourceCompareOp::Lt
                    | ResourceCompareOp::Le
                    | ResourceCompareOp::Gt
                    | ResourceCompareOp::Ge,
                    AttrValue::Long(_),
                ) => Ok(()),
                _ => Err("principalAttribute type does not match resource operator"),
            };
        }
        EvalStage::Kernel { target_values, .. } | EvalStage::Read { target_values, .. } => {
            target_values.ok_or("resource predicate requires target values")?
        }
    };
    let actual = target_values
        .get(prop)
        .ok_or("resource property missing on target")?;
    match (op, value) {
        (ResourceCompareOp::In, AttrValue::Set(set)) => actual
            .as_str()
            .ok_or("`in` resource predicate requires a string property")
            .and_then(|s| {
                set.iter()
                    .any(|item| matches!(item, AttrValue::String(v) if v == s))
                    .then_some(())
                    .ok_or("resource predicate not satisfied")
            }),
        (_, AttrValue::Bool(v)) => {
            super::access_eval::eval_resource_literal(actual, op, &AccessLiteral::Bool(*v))
        }
        (_, AttrValue::Long(v)) => {
            super::access_eval::eval_resource_literal(actual, op, &AccessLiteral::Long(*v))
        }
        (_, AttrValue::String(v)) => {
            super::access_eval::eval_resource_literal(actual, op, &AccessLiteral::String(v.clone()))
        }
        _ => Err("principalAttribute type does not match resource operator"),
    }
}
