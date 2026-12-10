use std::sync::{Arc, Mutex, RwLock};

use norn_api::authz::ReadCapability;
use norn_ir::{
    IrVersion01, ObjectTypeDef,
    access::{AccessIr, AccessRule, AccessScope, ScopeDimension},
};
use norn_kernel::authz::{self, ActorKind, AuthzSchema, CapabilityGrant, Pdp, ScopeKey};

use super::{READ_ACTION, READ_POLICY_ID, capability_name};
use crate::seed::SeedError;

/// The compiled read rules with no grant, one per object type of the cell's
/// model. They are recompiled when an install changes the model
/// ([`norn_api::authz::Authorizer::model_changed`]), so a type added after the
/// cell opened (a flow's Run type) is decided like every other; until then it
/// is denied.
pub(crate) struct ReadRules {
    rules: RwLock<Pdp>,
    granted: Mutex<GrantedPdps>,
}

/// One grant: its subject, actor kind, and capability names.
type GrantKey = (String, &'static str, Vec<&'static str>);

/// The kept PDPs by grant; at most [`GRANTED_PDPS`] are kept at once.
type GrantedPdps = std::collections::HashMap<GrantKey, Arc<Pdp>>;

const GRANTED_PDPS: usize = 256;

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
        Ok(())
    }

    pub(super) fn new(rules: Pdp) -> Self {
        Self {
            rules: RwLock::new(rules),
            granted: Mutex::default(),
        }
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
}
