use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};

use norn_api::authz::ReadCapability;
use norn_ir::{
    ActionRoot, IrVersion01, ObjectTypeDef, ObjectTypeName,
    access::{AccessIr, AccessRule, AccessScope, DISCLOSE_REFUSAL_DETAIL_ACTION, ScopeDimension},
};
use norn_kernel::ActionDenial;
use norn_kernel::authz::{
    self, AccessRequest, ActorKind, AuthzSchema, Binding, CapabilityGrant, Pdp, ResourceInput,
    ScopeKey, UnboundProfile, VerifiedPrincipal,
};

use super::{Caller, READ_ACTION, READ_POLICY_ID, capability_name};
use crate::actions::ActionPolicy;
use crate::seed::SeedError;

/// The compiled read rules with no grant, one per object type of the cell's
/// model. They are recompiled when an install changes the model
/// ([`norn_api::authz::Authorizer::model_changed`]), so a type added after the
/// cell opened (a flow's Run type) is decided like every other; until then it
/// is denied.
pub(crate) struct ReadRules {
    rules: RwLock<Pdp>,
    granted: Mutex<GrantedPdps>,
    decisions: Mutex<BaseDecisions>,
}

/// One grant: its subject, actor kind, and capability names.
type GrantKey = (String, &'static str, Vec<&'static str>);

/// The kept PDPs by grant; at most [`GRANTED_PDPS`] are kept at once.
type GrantedPdps = std::collections::HashMap<GrantKey, Arc<Pdp>>;

/// One canonical base read decision key: grant + asked capability + object type.
type DecisionKey = (GrantKey, &'static str, String);

/// Kept base read decisions; cleared whenever rules recompile.
type BaseDecisions = std::collections::HashMap<DecisionKey, bool>;

const GRANTED_PDPS: usize = 256;
const GRANTED_DECISIONS: usize = 1024;

impl ReadRules {
    pub(super) fn compile<'a>(
        object_types: impl IntoIterator<Item = &'a ObjectTypeDef>,
    ) -> Result<Pdp, SeedError> {
        let types: Vec<ObjectTypeDef> = object_types.into_iter().cloned().collect();
        let projection = norn_projections::project_cedar_schema(&types, &[], &[]);
        let host = norn_projections::project_host_access_schema(&types);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .map_err(|e| SeedError(format!("read schema: {e}")))?;
        let policy = AccessIr {
            access_version: IrVersion01::V0_1,
            policy_id: READ_POLICY_ID.into(),
            rules: types
                .iter()
                .map(|object_type| AccessRule {
                    rule_id: format!("read_{}", object_type.name.as_str()),
                    actions: vec![READ_ACTION.into()],
                    resource_type: object_type.name.clone(),
                    scope: AccessScope {
                        dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment],
                    },
                    all_of: vec![],
                })
                .collect(),
            generic_rules: vec![],
            principal_catalog: vec![],
            extensions: None,
        };
        let compiled =
            authz::compile(&schema, &policy).map_err(|e| SeedError(format!("read policy: {e}")))?;
        Pdp::new(compiled, &[]).map_err(|e| SeedError(format!("read policy: {e}")))
    }

    pub(super) fn recompile<'a>(
        &self,
        object_types: impl IntoIterator<Item = &'a ObjectTypeDef>,
    ) -> Result<(), SeedError> {
        let compiled = Self::compile(object_types)?;
        let mut rules = self
            .rules
            .write()
            .map_err(|_poisoned| SeedError("read rules: poisoned".to_owned()))?;
        *rules = compiled;
        self.granted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.decisions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(())
    }

    pub(super) fn new(rules: Pdp) -> Self {
        Self {
            rules: RwLock::new(rules),
            granted: Mutex::default(),
            decisions: Mutex::default(),
        }
    }

    pub(crate) fn decide_canonical(
        &self,
        key: &ScopeKey,
        subject: &str,
        actor_kind: (&'static str, ActorKind),
        capabilities: &[ReadCapability],
        asked: ReadCapability,
        object_type: &str,
    ) -> bool {
        let cap_names: Vec<&'static str> =
            capabilities.iter().copied().map(capability_name).collect();
        let asked_name = capability_name(asked);
        let decision_key: DecisionKey = (
            (subject.to_owned(), actor_kind.0, cap_names),
            asked_name,
            object_type.to_owned(),
        );
        if let Some(&allowed) = self
            .decisions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&decision_key)
        {
            return allowed;
        }
        let allowed = self
            .granted(key, subject, actor_kind, capabilities)
            .is_some_and(|pdp| {
                let req = crate::actions::collection_access_key_for(
                    key,
                    subject,
                    actor_kind.1,
                    asked,
                    object_type,
                );
                authz::authorize(&pdp, &req).is_ok()
            });
        let mut decisions = self
            .decisions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if decisions.len() >= GRANTED_DECISIONS {
            decisions.clear();
        }
        decisions.insert(decision_key, allowed);
        allowed
    }

    pub(crate) fn granted(
        &self,
        key: &ScopeKey,
        subject: &str,
        (actor_kind_tag, actor_kind): (&'static str, ActorKind),
        capabilities: &[ReadCapability],
    ) -> Option<Arc<Pdp>> {
        let rules = self.rules.read().ok()?;
        let grant: GrantKey = (
            subject.to_owned(),
            actor_kind_tag,
            capabilities.iter().copied().map(capability_name).collect(),
        );
        let mut granted = self
            .granted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pdp) = granted.get(&grant) {
            return Some(Arc::clone(pdp));
        }
        let pdp = Arc::new(
            Pdp::new(
                rules.policy_set().clone(),
                &[CapabilityGrant {
                    subject_id: grant.0.clone(),
                    actor_kind,
                    agent_session_id: None,
                    scope: Some(key.clone()),
                    capabilities: grant.2.iter().map(|&name| name.to_owned()).collect(),
                    binding: None,
                }],
            )
            .ok()?,
        );
        if granted.len() >= GRANTED_PDPS {
            granted.clear();
        }
        granted.insert(grant, Arc::clone(&pdp));
        Some(pdp)
    }

    pub(crate) fn authorize_non_canonical(
        &self,
        key: &ScopeKey,
        caller: &Caller,
        actor_kind: ActorKind,
        capabilities: &[ReadCapability],
        access: &AccessRequest,
    ) -> bool {
        let Some(pdp) = self.granted(
            key,
            &caller.subject_id,
            (caller.actor_kind, actor_kind),
            capabilities,
        ) else {
            return false;
        };
        let resource = access.resource();
        let stripped = ResourceInput {
            object_type: resource.object_type.clone(),
            id: resource.id.clone(),
            scope: resource.scope.clone(),
            attributes: BTreeMap::new(),
        };
        let p = access.principal();
        let who = VerifiedPrincipal::new(
            p.subject_id.clone(),
            actor_kind,
            p.agent_session_id.clone(),
            p.roles.clone(),
            p.attributes.clone(),
        );
        let profile = access
            .unbound_profile()
            .unwrap_or(UnboundProfile::HostedRead);
        let binding = access.binding().map_or(Binding::Unbound(profile), |b| {
            Binding::Bound(Box::new(b.clone()))
        });
        let req = AccessRequest::new(
            &who,
            access.scope().cloned(),
            access.capability(),
            access.action_id(),
            stripped,
            access.context().clone(),
            binding,
        )
        .with_delegation(access.delegation().clone());
        authz::authorize(&pdp, &req).is_ok()
    }
}

const DISCLOSURE_PDPS: usize = 256;

/// Bounded per-caller refusal disclosure PDP cache.
pub(crate) struct DisclosurePdps {
    base: Pdp,
    cached: Mutex<HashMap<(String, &'static str), Arc<Pdp>>>,
}

impl DisclosurePdps {
    pub(crate) fn new(base: Pdp) -> Self {
        Self {
            base,
            cached: Mutex::default(),
        }
    }

    pub(crate) fn for_caller(
        &self,
        scope: &ScopeKey,
        subject: &str,
        actor_kind_tag: &'static str,
        actor_kind: ActorKind,
    ) -> Option<Arc<Pdp>> {
        let key = (subject.to_owned(), actor_kind_tag);
        let mut cache = self
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pdp) = cache.get(&key) {
            return Some(Arc::clone(pdp));
        }
        let pdp = Arc::new(
            Pdp::new(
                self.base.policy_set().clone(),
                &[CapabilityGrant {
                    subject_id: key.0.clone(),
                    actor_kind,
                    agent_session_id: None,
                    scope: Some(scope.clone()),
                    capabilities: vec![DISCLOSE_REFUSAL_DETAIL_ACTION.to_owned()],
                    binding: None,
                }],
            )
            .ok()?,
        );
        if cache.len() >= DISCLOSURE_PDPS {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&pdp));
        Some(pdp)
    }
}

pub(crate) fn permits_action_governed_slice(
    policy: &ActionPolicy,
    caller: &Caller,
    action: &ActionRoot,
    declared_type: &ObjectTypeName,
    concrete_type: Option<&ObjectTypeName>,
) -> bool {
    let Some(object_kind) = action
        .effect_program
        .as_ref()
        .map(|effect| effect.target().object_kind)
    else {
        return false;
    };
    policy.action_declares_slice_type(action, declared_type, concrete_type)
        && policy.permits_pre_storage(caller, &action.action_id, object_kind)
}

pub(crate) fn invisible_if(allowed: bool) -> Result<(), ActionDenial> {
    if allowed {
        Ok(())
    } else {
        Err(ActionDenial::Invisible)
    }
}
