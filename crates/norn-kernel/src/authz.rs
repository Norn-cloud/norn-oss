#![doc = " Authorization inside the kernel."]
#![doc = ""]
#![doc = " The kernel repeats authorization on every call; a gateway pre-check is a"]
#![doc = " convenience, never the trust boundary (2026-09-25 §16). The PDP is"]
#![doc = " `norn-authz`'s Cedar PDP under the AND rule (capability ∧ Biscuit slot ∧"]
#![doc = " `AccessIR` Cedar); every error denies."]

pub use norn_authz::{
    AccessRequest, ActorKind, AttrValue, Binding, CapabilityGrant, CommitBinding, Delegation,
    EntityRef, PrincipalInput, ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
};
#[cfg(feature = "pdp")]
pub use norn_authz::{
    AuthzSchema, DenyReason, DeterminingPolicy, Pdp, PdpDecision, PdpExplanation, compile,
    compile_all_projected, infer_principal_attributes,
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

#[doc = " A denied authorization."]
#[cfg(feature = "pdp")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("authorization denied: {}", .reason.code())]
pub struct AuthzDenied {
    #[doc = " The first failing conjunct."]
    pub reason: DenyReason,
}

#[doc = " Authorize one request; `Ok` only when every conjunct of the AND rule holds."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`AuthzDenied`] with the first failing conjunct."]
#[cfg(feature = "pdp")]
pub fn authorize(pdp: &Pdp, request: &AccessRequest) -> Result<(), AuthzDenied> {
    match pdp.decide(request) {
        PdpDecision::Allow => Ok(()),
        PdpDecision::Deny(reason) => Err(AuthzDenied { reason }),
    }
}
