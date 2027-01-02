#[cfg(feature = "cedar")]
pub mod access_analysis;
#[cfg(feature = "cedar")]
mod admit;
#[cfg(feature = "cedar")]
mod base;
#[cfg(feature = "cedar")]
mod by_resource;
mod diag;
#[cfg(feature = "cedar")]
mod entitlement;
#[cfg(feature = "cedar")]
mod grants;
#[cfg(feature = "cedar")]
mod lower;
#[cfg(feature = "cedar")]
mod narrow;
#[cfg(feature = "cedar")]
mod pdp;
#[cfg(feature = "cedar")]
mod permission_core;
#[cfg(feature = "cedar")]
mod principal_inputs;
mod request;
#[cfg(feature = "cedar")]
mod scope_core;
mod source_acl;

pub use norn_ir::access;

#[cfg(feature = "cedar")]
#[doc(hidden)]
pub mod cedar_projection {
    pub use norn_projections::{
        CedarAttribute, CedarPrincipalAttribute, CedarSchemaProjection,
        project_cedar_schema_with_catalog,
        project_cedar_schema_with_catalog_and_principal_attributes, project_host_access_schema,
    };
}

#[cfg(feature = "cedar")]
pub use admit::ValidatedPolicySet;
#[cfg(feature = "cedar")]
pub use base::{AuthzSchema, NORN_BASE_SCHEMA};
pub use diag::{AuthzCode, AuthzDiagnostic, AuthzError};
#[cfg(feature = "cedar")]
pub use entitlement::{
    EntitlementDenialReason, EntitlementEvaluation, EntitlementMatch, EntitlementRowEvaluation,
    EntitlementRowOutcome, EntitlementValidationError, validate_entitlement,
};
#[cfg(feature = "cedar")]
pub use grants::CAPABILITY_SCHEMA;
#[cfg(feature = "cedar")]
pub use lower::{
    ACTION_TYPE, ACTOR_TYPE, DECLASSIFY_ACTION_ID, MARKING_RESOURCE_TYPE, REVEAL_ACTION_ID,
    ROLE_TYPE, SCOPE_ATTRIBUTE, compile, compile_all, compile_all_projected,
    compile_all_projected_with_entitlements, expand_generic_access_rules,
    infer_principal_attributes,
};
#[cfg(feature = "cedar")]
pub use pdp::{
    ConjunctOutcome, DenyReason, DeterminingPolicy, Pdp, PdpDecision, PdpExplanation,
    RequestEntities,
};
#[cfg(feature = "cedar")]
pub use principal_inputs::{
    HOLDS_ROLE_ACTION, HOLDS_ROLE_POLICY_ID, HoldsRoleKey, HoldsRolePdp, HoldsRolePolicy,
    PRINCIPAL_ROLE_RESOURCE, PrincipalContext, PrincipalInputUnavailable, admit_principal_catalog,
    holds_role_keys, principal_attribute_catalog, resolve_principal_inputs, scope_dimensions,
};
pub use request::{
    AccessRequest, ActorKind, AttrValue, Binding, CapabilityGrant, CommitBinding, Delegation,
    EntitlementCatalog, EntitlementInput, EntityRef, PrincipalInput, ResourceInput, ScopeKey,
    UnboundProfile, VerifiedPrincipal,
};
pub use source_acl::{
    EffectiveAccess, NornAuthz, SourceAclAccess, SourceAclDecision, SourceAclDenyReason,
    SourceAclDirectory, effective_access,
};

#[cfg(feature = "cedar")]
#[cfg(test)]
mod principal_inputs_tests;
#[cfg(feature = "cedar")]
#[cfg(test)]
mod projected_tests;
#[cfg(feature = "cedar")]
#[cfg(test)]
mod tests;

#[cfg(test)]
fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
