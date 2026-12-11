//! Concrete read-decision query helpers over [`super::DeclaredReads`].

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

/// Input for evaluating one concrete read decision via [`DeclaredReads`].
#[derive(Debug, Clone)]
pub struct ConcreteReadQuery<'a> {
    /// Subject id of the principal.
    pub principal: &'a str,
    /// Roles held by the principal.
    pub roles: &'a [String],
    /// Concrete object type to evaluate.
    pub object_type: &'a str,
    /// Optional resource id (`None` evaluates the collection gate).
    pub resource_id: Option<&'a str>,
    /// Optional row values (`Some` evaluates the row stage with [`row_attributes`]).
    pub resource_values: Option<&'a RuntimeObject>,
    /// Optional scope dimensions (`org`/`orgId`, `environment`/`environmentId`, etc.).
    pub scope: Option<&'a BTreeMap<String, String>>,
}

/// Whether declared read policies govern a type and whether they depend on row values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyGovernance {
    /// Governed by declared `norn.read` / `norn.read.slice` rules.
    Governed {
        /// Whether reads of this type are independent of row values.
        row_independent: bool,
    },
    /// No declared read policy governs this type.
    Ungoverned,
}

impl PolicyGovernance {
    /// Whether declared read policies govern this type.
    #[must_use]
    pub const fn is_governed(self) -> bool {
        matches!(self, Self::Governed { .. })
    }

    /// Whether reads of this type are independent of stored row values.
    #[must_use]
    pub const fn is_row_independent(self) -> bool {
        match self {
            Self::Governed { row_independent } => row_independent,
            Self::Ungoverned => true,
        }
    }
}

/// Binary verdict of one read-policy gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadVerdict {
    /// Permitted by the compiled read policy.
    Allowed,
    /// Denied by the compiled read policy.
    Denied,
}

impl ReadVerdict {
    /// Convert a boolean permit result into a [`ReadVerdict`].
    #[must_use]
    pub const fn from_allowed(allowed: bool) -> Self {
        if allowed { Self::Allowed } else { Self::Denied }
    }

    /// Whether the verdict permits the read.
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// Runtime read decision produced by the shared [`DeclaredReads`] evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcreteReadDecision {
    /// Governance status of the queried object type.
    pub governance: PolicyGovernance,
    /// Direct read decision (`DeclaredReads::permits_request`).
    pub direct_read: ReadVerdict,
    /// Action slice read decision (`DeclaredReads::permits_slice_request`).
    pub slice_read: ReadVerdict,
    /// Unconditional whole-type read decision (`DeclaredReads::unconditional`).
    pub unconditional: ReadVerdict,
    /// Evaluation stage (`"row"` or `"collection"`).
    pub stage: &'static str,
}

impl DeclaredReads {
    /// Evaluate a concrete principal + resource query through the exact
    /// runtime read-decision path ([`Self::permits_request`],
    /// [`Self::permits_slice_request`], and [`Self::unconditional`]).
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

/// Compile [`DeclaredReads`] and extract each object type's resolved lineage
/// (`self`, supertypes, implemented interfaces) from `artifacts`.
///
/// # Errors
/// Returns why the served model or declared read rules could not compile.
pub fn compile_and_lineage(
    artifacts: &[ArtifactEnvelope],
) -> Result<(DeclaredReads, BTreeMap<String, Vec<String>>), String> {
    let model = crate::kernel_set::kernel_model(artifacts).map_err(|error| format!("{error:?}"))?;
    let served = crate::action_admission::prepare_action_model_for(&model, artifacts)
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
