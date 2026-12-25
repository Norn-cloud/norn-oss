use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, RuntimeObject};
use norn_kernel::authz::{
    AccessRequest, AttrValue, Binding, ResourceInput, ScopeKey, UnboundProfile,
};

use crate::authz::ReadCapability;

use super::{
    DeclaredReads, READ_ACTION, ROW_MARKER, ReadCaller, collection_attributes,
    read_capability_name, row_attributes,
};

#[derive(Debug, Clone)]
pub struct ConcreteReadQuery<'a> {
    pub principal: &'a str,
    pub roles: &'a [String],
    pub object_type: &'a str,
    pub resource_id: Option<&'a str>,
    pub resource_values: Option<&'a RuntimeObject>,
    pub scope: Option<&'a BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyGovernance {
    Governed { row_independent: bool },
    Ungoverned,
}

impl PolicyGovernance {
    #[must_use]
    pub const fn is_governed(self) -> bool {
        matches!(self, Self::Governed { .. })
    }

    #[must_use]
    pub const fn is_row_independent(self) -> bool {
        match self {
            Self::Governed { row_independent } => row_independent,
            Self::Ungoverned => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadVerdict {
    Allowed,
    Denied,
}

impl ReadVerdict {
    #[must_use]
    pub const fn from_allowed(allowed: bool) -> Self {
        if allowed { Self::Allowed } else { Self::Denied }
    }

    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcreteReadDecision {
    pub governance: PolicyGovernance,
    pub direct_read: ReadVerdict,
    pub slice_read: ReadVerdict,
    pub unconditional: ReadVerdict,
    pub stage: &'static str,
}

impl DeclaredReads {
    #[must_use]
    pub fn evaluate_query(&self, query: &ConcreteReadQuery<'_>) -> ConcreteReadDecision {
        let empty_attrs = BTreeMap::new();
        let caller = ReadCaller {
            subject_id: query.principal,
            roles: query.roles,
            actor_kind: "user",
            attributes: &empty_attrs,
            verified: false,
        };
        let scope_key = ScopeKey {
            org: query
                .scope
                .and_then(|s| s.get("org").or_else(|| s.get("orgId")))
                .cloned()
                .unwrap_or_default(),
            tenant: query
                .scope
                .and_then(|s| s.get("tenant").or_else(|| s.get("tenantId")))
                .cloned(),
            workspace: query
                .scope
                .and_then(|s| s.get("workspace").or_else(|| s.get("workspaceId")))
                .cloned(),
            environment: query
                .scope
                .and_then(|s| s.get("environment").or_else(|| s.get("environmentId")))
                .cloned(),
            business_unit: query
                .scope
                .and_then(|s| s.get("businessUnit").or_else(|| s.get("businessUnitId")))
                .cloned(),
        };
        let (stage, resource_id, attrs) = match (query.resource_values, query.resource_id) {
            (Some(values), id) => (
                "row",
                id.unwrap_or(query.object_type).to_owned(),
                row_attributes(values),
            ),
            (None, Some(id)) => (
                "row",
                id.to_owned(),
                BTreeMap::from([(ROW_MARKER.to_owned(), AttrValue::Bool(true))]),
            ),
            (None, None) => (
                "collection",
                query.object_type.to_owned(),
                collection_attributes(),
            ),
        };
        let scope_opt = (!scope_key.org.is_empty()).then(|| scope_key.clone());
        let governance = if self.governs(query.object_type) {
            PolicyGovernance::Governed {
                row_independent: self.is_row_independent(query.object_type),
            }
        } else {
            PolicyGovernance::Ungoverned
        };
        let Some(principal) = caller.principal(&BTreeMap::new()) else {
            return ConcreteReadDecision {
                governance,
                direct_read: ReadVerdict::Denied,
                slice_read: ReadVerdict::Denied,
                unconditional: ReadVerdict::Denied,
                stage,
            };
        };
        let access = AccessRequest::new(
            &principal,
            scope_opt,
            read_capability_name(ReadCapability::Values),
            READ_ACTION,
            ResourceInput {
                object_type: query.object_type.to_owned(),
                id: resource_id,
                scope: scope_key,
                attributes: attrs,
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        );
        ConcreteReadDecision {
            governance,
            direct_read: ReadVerdict::from_allowed(self.permits_request(&caller, &access)),
            slice_read: ReadVerdict::from_allowed(self.permits_slice_request(&caller, &access)),
            unconditional: ReadVerdict::from_allowed(self.unconditional(&caller, &access)),
            stage,
        }
    }
}

pub fn compile_and_lineage(
    artifacts: &[ArtifactEnvelope],
) -> Result<(DeclaredReads, BTreeMap<String, Vec<String>>), String> {
    let model = crate::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
    let served = crate::kernel_set::prepare_action_model_for(&model, artifacts)
        .map_err(|refusal| refusal.explanation)?;
    let reads = DeclaredReads::compile_model(&served, artifacts)?;
    let type_names: Vec<String> = served
        .object_types()
        .map(|ty| ty.name.as_str().to_owned())
        .collect();
    let interface_names: Vec<String> = served
        .interfaces()
        .map(|iface| iface.name.as_str().to_owned())
        .collect();
    let mut lineage = BTreeMap::new();
    for name in &type_names {
        let mut chain = vec![name.clone()];
        for candidate in type_names.iter().chain(&interface_names) {
            if candidate != name && served.is_a(name, candidate) {
                chain.push(candidate.clone());
            }
        }
        lineage.insert(name.clone(), chain);
    }
    Ok((reads, lineage))
}
