pub mod config;
pub mod directory;
pub mod scim;
pub mod scim_auth;
pub mod scim_service;

pub use config::{
    BootstrapGroupWire, BootstrapUserWire, BreakGlassConfigWire, ConfiguredScimEndpoint,
    GroupRoleMappingWire, IdentityConfigError, JwksSourceWire, LoadedSovereignIdentity,
    MAX_IDENTITY_CONFIG_BYTES, MIN_HMAC_KEY_BYTES, ProviderConfigWire, RoleAuthorityWire,
    ScimConfigWire, ScimKeyWire, ServiceGrantWire, SovereignIdentityConfig,
    parse_sovereign_identity_config, parse_sovereign_identity_config_and_zeroize,
};

pub use directory::{
    AccountStatus, BreakGlassAuditEntry, DirectoryGroup, DirectoryRoleMapping, DirectoryUser,
    IdentityDirectory, MappedGroupRole, ResolvedDirectoryPrincipal, SourceAccessQuery,
    canonical_principal_id,
};
pub use scim::{
    MAX_SCIM_PAGE_COUNT, SCIM_ERROR_SCHEMA, SCIM_GROUP_SCHEMA, SCIM_LIST_SCHEMA, SCIM_PATCH_SCHEMA,
    SCIM_USER_SCHEMA, ScimEmail, ScimErrorResponse, ScimFilter, ScimGroup, ScimGroupMember,
    ScimListQuery, ScimListResponse, ScimMeta, ScimName, ScimPatchOp, ScimPatchOpKind,
    ScimPatchOperation, ScimUser,
};
pub use scim_auth::{
    BreakGlassRecoveryPolicy, BreakGlassRecoveryWitness, MAX_SCIM_TOKEN_BYTES,
    MIN_SCIM_TOKEN_BYTES, SCIM_SYNC_SCOPE, ScimBearerGate, ScimSyncWitness,
};
pub use scim_service::{RevocableDirectoryAuthorizer, dispatch_scim, dispatch_scim_unconfigured};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
