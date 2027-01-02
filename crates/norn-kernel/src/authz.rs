pub use norn_authz::{
    AccessRequest, ActorKind, AttrValue, Binding, CapabilityGrant, CommitBinding, Delegation,
    EntitlementInput, EntityRef, PrincipalInput, ResourceInput, ScopeKey, UnboundProfile,
    VerifiedPrincipal,
};
#[cfg(feature = "pdp")]
pub use norn_authz::{
    AuthzError, AuthzSchema, DenyReason, DeterminingPolicy, Pdp, PdpDecision, PdpExplanation,
    RequestEntities, compile, compile_all_projected, infer_principal_attributes,
};
pub use norn_authz::{
    EffectiveAccess, NornAuthz, SourceAclAccess, SourceAclDecision, SourceAclDenyReason,
    SourceAclDirectory, effective_access,
};
#[cfg(feature = "pdp")]
pub use norn_authz::{
    HOLDS_ROLE_ACTION, HoldsRoleKey, HoldsRolePdp, HoldsRolePolicy, PrincipalContext,
    PrincipalInputUnavailable, admit_principal_catalog, holds_role_keys,
    principal_attribute_catalog, resolve_principal_inputs, scope_dimensions,
};
#[cfg(feature = "pdp")]
pub use norn_authz::{access_analysis, cedar_projection, expand_generic_access_rules};

#[cfg(feature = "pdp")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("authorization denied: {}", .reason.code())]
pub struct AuthzDenied {
    pub reason: DenyReason,
}

#[cfg(feature = "pdp")]
pub fn authorize(pdp: &Pdp, request: &AccessRequest) -> Result<(), AuthzDenied> {
    match pdp.decide(request) {
        PdpDecision::Allow => Ok(()),
        PdpDecision::Deny(reason) => Err(AuthzDenied { reason }),
    }
}
