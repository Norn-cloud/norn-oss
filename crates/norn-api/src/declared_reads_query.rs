#![doc = " Concrete read-decision query helpers over [`super::DeclaredReads`]."]

use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, RuntimeObject};
use norn_kernel::authz::{
    AccessRequest, ActorKind, AttrValue, Binding, ResourceInput, ScopeKey, UnboundProfile,
    VerifiedPrincipal,
};

use crate::authz::ReadCapability;

use super::{
    DeclaredReads, READ_ACTION, ROW_MARKER, ReadCaller, collection_attributes,
    read_capability_name, row_attributes,
};

#[doc = " Input for evaluating one concrete read decision via [`DeclaredReads`]."]
#[derive(Debug, Clone)]
pub struct ConcreteReadQuery<'a> {
    #[doc = " Subject id of the principal."]
    pub principal: &'a str,
    #[doc = " Roles held by the principal."]
    pub roles: &'a [String],
    #[doc = " Concrete object type to evaluate."]
    pub object_type: &'a str,
    #[doc = " Optional resource id (`None` evaluates the collection gate)."]
    pub resource_id: Option<&'a str>,
    #[doc = " Optional row values (`Some` evaluates the row stage with [`row_attributes`])."]
    pub resource_values: Option<&'a RuntimeObject>,
    #[doc = " Optional scope dimensions (`org`/`orgId`, `environment`/`environmentId`, etc.)."]
    pub scope: Option<&'a BTreeMap<String, String>>,
}

#[doc = " Whether declared read policies govern a type and whether they depend on row values."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyGovernance {
    #[doc = " Governed by declared `norn.read` / `norn.read.slice` rules."]
    Governed {
        #[doc = " Whether reads of this type are independent of row values."]
        row_independent: bool,
    },
    #[doc = " No declared read policy governs this type."]
    Ungoverned,
}

impl PolicyGovernance {
    #[doc = " Whether declared read policies govern this type."]
    #[must_use]
    pub const fn is_governed(self) -> bool {
        matches!(self, Self::Governed { .. })
    }

    #[doc = " Whether reads of this type are independent of stored row values."]
    #[must_use]
    pub const fn is_row_independent(self) -> bool {
        match self {
            Self::Governed { row_independent } => row_independent,
            Self::Ungoverned => true,
        }
    }
}

#[doc = " Binary verdict of one read-policy gate."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadVerdict {
    #[doc = " Permitted by the compiled read policy."]
    Allowed,
    #[doc = " Denied by the compiled read policy."]
    Denied,
}

impl ReadVerdict {
    #[doc = " Convert a boolean permit result into a [`ReadVerdict`]."]
    #[must_use]
    pub const fn from_allowed(allowed: bool) -> Self {
        if allowed { Self::Allowed } else { Self::Denied }
    }

    #[doc = " Whether the verdict permits the read."]
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

#[doc = " Runtime read decision produced by the shared [`DeclaredReads`] evaluator."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcreteReadDecision {
    #[doc = " Governance status of the queried object type."]
    pub governance: PolicyGovernance,
    #[doc = " Direct read decision (`DeclaredReads::permits_request`)."]
    pub direct_read: ReadVerdict,
    #[doc = " Action slice read decision (`DeclaredReads::permits_slice_request`)."]
    pub slice_read: ReadVerdict,
    #[doc = " Unconditional whole-type read decision (`DeclaredReads::unconditional`)."]
    pub unconditional: ReadVerdict,
    #[doc = " Evaluation stage (`\"row\"` or `\"collection\"`)."]
    pub stage: &'static str,
}

impl DeclaredReads {
    #[doc = " Evaluate a concrete principal + resource query through the exact"]
    #[doc = " runtime read-decision path ([`Self::permits_request`],"]
    #[doc = " [`Self::permits_slice_request`], and [`Self::unconditional`])."]
    #[must_use]
    pub fn evaluate_query(&self, query: &ConcreteReadQuery<'_>) -> ConcreteReadDecision {
        let empty_attrs = BTreeMap::new();
        let caller = ReadCaller {
            subject_id: query.principal,
            roles: query.roles,
            actor_kind: "user",
            attributes: &empty_attrs,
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
        let access = AccessRequest::new(
            &VerifiedPrincipal::new(
                query.principal.to_owned(),
                ActorKind::User,
                None,
                query.roles.to_vec(),
                BTreeMap::new(),
            ),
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
        let governance = if self.governs(query.object_type) {
            PolicyGovernance::Governed {
                row_independent: self.is_row_independent(query.object_type),
            }
        } else {
            PolicyGovernance::Ungoverned
        };
        ConcreteReadDecision {
            governance,
            direct_read: ReadVerdict::from_allowed(self.permits_request(&caller, &access)),
            slice_read: ReadVerdict::from_allowed(self.permits_slice_request(&caller, &access)),
            unconditional: ReadVerdict::from_allowed(self.unconditional(&caller, &access)),
            stage,
        }
    }
}

#[doc = " Compile [`DeclaredReads`] and extract each object type's resolved lineage"]
#[doc = " (`self`, supertypes, implemented interfaces) from `artifacts`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns why the served model or declared read rules could not compile."]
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
