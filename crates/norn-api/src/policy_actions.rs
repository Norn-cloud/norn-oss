//! Compiled declared `AccessIR` action policies for [`super::PolicyEngine`].

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::Model;
use norn_ir::access::{AccessIr, PolicyRoot};
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, InterfaceDef, ObjectTypeDef};
use norn_kernel::ActionAuthzRequest;
use norn_kernel::authz::cedar_projection::{
    CedarAttribute, CedarPrincipalAttribute, project_cedar_schema_with_catalog,
    project_cedar_schema_with_catalog_and_principal_attributes, project_host_access_schema,
};
use norn_kernel::authz::{
    self, AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, Pdp,
    ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
};

use crate::declared_reads::{ReadCaller, row_attributes};

struct CompiledActionPolicy {
    base: Pdp,
    principal_attributes: BTreeMap<String, CedarPrincipalAttribute>,
    attributes: BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    action_ids: BTreeSet<String>,
}

/// Compiled `AccessIR` action rules indexed by policy artifact id and action id.
#[derive(Default)]
pub(super) struct DeclaredActions {
    by_artifact: BTreeMap<String, CompiledActionPolicy>,
    by_action: BTreeMap<String, String>,
}

impl DeclaredActions {
    /// Compile all declared `AccessIR` action rules from `artifacts` against `model`.
    ///
    /// Policies that fail to compile are omitted so evaluation fails closed for
    /// actions governed by them.
    pub(super) fn compile_model(model: &Model, artifacts: &[ArtifactEnvelope]) -> Self {
        let types: Vec<ObjectTypeDef> = model.object_types().cloned().collect();
        let interfaces: Vec<InterfaceDef> = model.interfaces().cloned().collect();
        let property_types = model.property_types();
        let mut actions = Vec::new();
        let mut by_action = BTreeMap::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Action {
                continue;
            }
            if let Ok(action) = artifact.payload.to_json_value().decode::<ActionRoot>() {
                if let Some(access) = &action.access {
                    by_action.insert(action.action_id.clone(), access.artifact_id.clone());
                }
                actions.push(action);
            }
        }
        let action_set: BTreeSet<String> = actions.iter().map(|a| a.action_id.clone()).collect();
        if action_set.is_empty() {
            return Self {
                by_artifact: BTreeMap::new(),
                by_action,
            };
        }
        let interface_names: BTreeSet<&str> = interfaces.iter().map(|i| i.name.as_str()).collect();
        let mut by_artifact = BTreeMap::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Policy {
                continue;
            }
            let Ok(PolicyRoot::Access(access)) =
                artifact.payload.to_json_value().decode::<PolicyRoot>()
            else {
                continue;
            };
            if let Some(compiled) = compile_policy_artifact(
                model,
                (&types, &interfaces, property_types, &actions),
                (&interface_names, &action_set),
                access,
            ) {
                by_artifact.insert(artifact.artifact_id.clone(), compiled);
            }
        }
        Self {
            by_artifact,
            by_action,
        }
    }

    /// Whether `action_id` has a compiled action policy declaring rules for it.
    pub(super) fn has_policy_for(&self, action_id: &str) -> bool {
        let Some(policy_id) = self.by_action.get(action_id) else {
            return false;
        };
        self.by_artifact
            .get(policy_id)
            .is_some_and(|compiled| compiled.action_ids.contains(action_id))
    }

    /// Evaluate the action's declared `AccessIR` policy for `caller` and `request`.
    pub(super) fn permits(
        &self,
        caller: &ReadCaller<'_>,
        request: &ActionAuthzRequest<'_>,
    ) -> bool {
        let Some(access_ref) = &request.action.access else {
            return false;
        };
        let Some(compiled) = self.by_artifact.get(&access_ref.artifact_id) else {
            return false;
        };
        let Some(scope) = scope_key_from_map(request.scope) else {
            return false;
        };
        let actor_kind = match caller.actor_kind {
            "user" => ActorKind::User,
            "service" => ActorKind::Service,
            _ => return false,
        };
        let grant = CapabilityGrant {
            subject_id: caller.subject_id.to_owned(),
            actor_kind,
            agent_session_id: None,
            scope: Some(scope.clone()),
            capabilities: vec![request.action.action_id.clone()],
            binding: None,
        };
        let Ok(pdp) = Pdp::new(compiled.base.policy_set().clone(), &[grant]) else {
            return false;
        };
        let principal_attrs = caller.projected_attributes(&compiled.principal_attributes);
        let principal = VerifiedPrincipal::new(
            caller.subject_id,
            actor_kind,
            None,
            caller.roles.to_vec(),
            principal_attrs,
        );
        let object_type = request.target.object_type.as_str();
        let resource_attrs = request.target_values.map_or_else(BTreeMap::new, |values| {
            let raw = row_attributes(values);
            project_scalar_attributes(&compiled.attributes, object_type, &raw)
        });
        let access_request = AccessRequest::new(
            &principal,
            Some(scope.clone()),
            request.action.action_id.as_str(),
            request.action.action_id.as_str(),
            ResourceInput {
                object_type: object_type.to_owned(),
                id: request.target.key.clone(),
                scope,
                attributes: resource_attrs,
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedAction),
        );
        authz::authorize(&pdp, &access_request).is_ok()
    }
}

pub(super) fn scope_key_from_map(scope: &BTreeMap<String, String>) -> Option<ScopeKey> {
    let org = scope
        .get("orgId")
        .or_else(|| scope.get("org"))
        .filter(|value| !value.trim().is_empty())?
        .clone();
    Some(ScopeKey {
        org,
        environment: scope
            .get("environmentId")
            .or_else(|| scope.get("environment"))
            .cloned(),
        tenant: scope
            .get("tenantId")
            .or_else(|| scope.get("tenant"))
            .cloned(),
        workspace: scope
            .get("workspaceId")
            .or_else(|| scope.get("workspace"))
            .cloned(),
        business_unit: scope
            .get("businessUnitId")
            .or_else(|| scope.get("businessUnit"))
            .cloned(),
    })
}

fn compile_policy_artifact(
    model: &Model,
    (types, interfaces, property_types, actions): (
        &[ObjectTypeDef],
        &[InterfaceDef],
        &[norn_ir::PropertyTypeDef],
        &[ActionRoot],
    ),
    (interface_names, action_set): (&BTreeSet<&str>, &BTreeSet<String>),
    mut access: AccessIr,
) -> Option<CompiledActionPolicy> {
    let plain = project_cedar_schema_with_catalog(types, interfaces, property_types, actions);
    let mut action_ids = BTreeSet::new();
    let expanded_generic = authz::expand_generic_access_rules(&access, &plain).ok()?;
    let mut generic_matches_action = false;
    for rule in &expanded_generic {
        for act_id in &rule.actions {
            if action_set.contains(act_id) {
                generic_matches_action = true;
                action_ids.insert(act_id.clone());
            }
        }
    }
    if !generic_matches_action {
        access.generic_rules.clear();
    }
    access.rules.retain_mut(|rule| {
        let known_target = model.has_type(rule.resource_type.as_str())
            || BTreeSet::contains(interface_names, rule.resource_type.as_str());
        if !known_target {
            return false;
        }
        rule.actions.retain(|act_id| action_set.contains(act_id));
        for act_id in &rule.actions {
            action_ids.insert(act_id.clone());
        }
        !rule.actions.is_empty()
    });
    if access.rules.is_empty() && access.generic_rules.is_empty() {
        return None;
    }
    let principal =
        authz::infer_principal_attributes(std::slice::from_ref(&access), &plain).ok()?;
    let projection = project_cedar_schema_with_catalog_and_principal_attributes(
        types,
        interfaces,
        property_types,
        actions,
        &principal,
    );
    let host = project_host_access_schema(types);
    let schema =
        AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host]).ok()?;
    let compiled =
        authz::compile_all_projected(&schema, std::slice::from_ref(&access), &projection).ok()?;
    let base = Pdp::new(compiled, &[]).ok()?;
    let attributes = projection
        .attributes
        .into_iter()
        .map(|(object_type, attrs)| {
            let scalar = attrs
                .into_iter()
                .filter(|(_, kind)| {
                    matches!(
                        kind,
                        CedarAttribute::Bool | CedarAttribute::Long | CedarAttribute::String
                    )
                })
                .collect();
            (object_type, scalar)
        })
        .collect();
    Some(CompiledActionPolicy {
        base,
        principal_attributes: principal,
        attributes,
        action_ids,
    })
}

fn project_scalar_attributes(
    attributes: &BTreeMap<String, BTreeMap<String, CedarAttribute>>,
    object_type: &str,
    values: &BTreeMap<String, AttrValue>,
) -> BTreeMap<String, AttrValue> {
    let Some(projected) = attributes.get(object_type) else {
        return BTreeMap::new();
    };
    values
        .iter()
        .filter(|(name, value)| {
            matches!(
                (projected.get(name.as_str()), value),
                (Some(CedarAttribute::String), AttrValue::String(_))
                    | (Some(CedarAttribute::Bool), AttrValue::Bool(_))
                    | (Some(CedarAttribute::Long), AttrValue::Long(_))
            )
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}
