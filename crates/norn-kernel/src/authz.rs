//! Authorization inside the kernel.
//!
//! The kernel repeats authorization on every call; a gateway pre-check is a
//! convenience, never the trust boundary (2026-09-25
//! §16). A shell adapts the [`Pdp`] to action calls with
//! [`PdpActionAuthorizer`], supplying a trusted request mapper and visibility
//! decision. The PDP is `norn-authz`'s Cedar PDP under the AND rule (capability
//! ∧ Biscuit slot ∧ `AccessIR` Cedar); every error denies.

#[cfg(feature = "pdp")]
pub use crate::authz_action::PdpActionAuthorizer;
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

/// A denied authorization.
#[cfg(feature = "pdp")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("authorization denied: {}", .reason.code())]
pub struct AuthzDenied {
    /// The first failing conjunct.
    pub reason: DenyReason,
}

/// Authorize one request; `Ok` only when every conjunct of the AND rule holds.
///
/// # Errors
///
/// [`AuthzDenied`] with the first failing conjunct.
#[cfg(feature = "pdp")]
pub fn authorize(pdp: &Pdp, request: &AccessRequest) -> Result<(), AuthzDenied> {
    match pdp.decide(request) {
        PdpDecision::Allow => Ok(()),
        PdpDecision::Deny(reason) => Err(AuthzDenied { reason }),
    }
}
