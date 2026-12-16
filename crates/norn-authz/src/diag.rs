use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum AuthzCode {
    SchemaParse,
    SchemaInvalid,
    SchemaScopeType,
    PolicyParse,
    PolicyInvalid,
    PolicyLint,
    AccessIdEmpty,
    AccessRuleDuplicate,
    AccessGenericRuleInvalid,
    AccessActionsEmpty,
    AccessScopeOrgRequired,
    AccessRolesEmpty,
    AccessNameInvalid,
    AccessContextReserved,
    AccessProjectionRequired,
    AccessDecimalComparison,
    AccessPrincipalReserved,
    AccessPrincipalConflict,
    AccessPrincipalProjectionRequired,
    AccessPrincipalOperator,
    AccessResourceOperator,
    AccessRelUnsupported,
    AccessMarkingsEmpty,
    AccessMarkingIdInvalid,
    AccessMarkingResource,
    AccessMarkingAction,
    GrantInvalid,
}

impl AuthzCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SchemaParse => "authz.schema.parse",
            Self::SchemaInvalid => "authz.schema.invalid",
            Self::SchemaScopeType => "authz.schema.scope_type",
            Self::PolicyParse => "authz.policy.parse",
            Self::PolicyInvalid => "authz.policy.invalid",
            Self::PolicyLint => "authz.policy.lint",
            Self::AccessIdEmpty => "authz.access.id_empty",
            Self::AccessRuleDuplicate => "authz.access.rule_duplicate",
            Self::AccessGenericRuleInvalid => "authz.access.generic_rule_invalid",
            Self::AccessActionsEmpty => "authz.access.actions_empty",
            Self::AccessScopeOrgRequired => "authz.access.scope_org_required",
            Self::AccessRolesEmpty => "authz.access.roles_empty",
            Self::AccessNameInvalid => "authz.access.name_invalid",
            Self::AccessContextReserved => "authz.access.context_reserved",
            Self::AccessProjectionRequired => "authz.access.projection_required",
            Self::AccessDecimalComparison => "authz.access.decimal_comparison",
            Self::AccessPrincipalReserved => "authz.access.principal_reserved",
            Self::AccessPrincipalConflict => "authz.access.principal_attribute_conflict",
            Self::AccessPrincipalProjectionRequired => "authz.access.principal_projection_required",
            Self::AccessPrincipalOperator => "authz.access.principal_operator_invalid",
            Self::AccessResourceOperator => "authz.access.resource_operator_invalid",
            Self::AccessRelUnsupported => "authz.access.rel_unsupported",
            Self::AccessMarkingsEmpty => "authz.access.markings_empty",
            Self::AccessMarkingIdInvalid => "authz.access.marking_id_invalid",
            Self::AccessMarkingResource => "authz.access.marking_resource_invalid",
            Self::AccessMarkingAction => "authz.access.marking_action_invalid",
            Self::GrantInvalid => "authz.grant.invalid",
        }
    }
}

impl fmt::Display for AuthzCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthzDiagnostic {
    pub code: AuthzCode,
    pub message: String,
    pub policy_id: Option<String>,
}

#[cfg(feature = "cedar")]
impl AuthzDiagnostic {
    pub(crate) fn new(code: AuthzCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            policy_id: None,
        }
    }

    pub(crate) fn for_policy(mut self, policy_id: impl Into<String>) -> Self {
        self.policy_id = Some(policy_id.into());
        self
    }
}

impl fmt::Display for AuthzDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.policy_id {
            Some(policy_id) => write!(f, "{} [{policy_id}]: {}", self.code, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthzError {
    diagnostics: Vec<AuthzDiagnostic>,
}

impl AuthzError {
    #[cfg(feature = "cedar")]
    pub(crate) fn new(diagnostics: Vec<AuthzDiagnostic>) -> Self {
        Self { diagnostics }
    }

    #[cfg(feature = "cedar")]
    pub(crate) fn one(code: AuthzCode, message: impl Into<String>) -> Self {
        Self::new(vec![AuthzDiagnostic::new(code, message)])
    }

    #[must_use]
    pub fn diagnostics(&self) -> &[AuthzDiagnostic] {
        &self.diagnostics
    }

    #[must_use]
    pub fn has(&self, code: AuthzCode) -> bool {
        self.diagnostics.iter().any(|d| d.code == code)
    }
}

impl fmt::Display for AuthzError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for diagnostic in &self.diagnostics {
            if !first {
                f.write_str("; ")?;
            }
            first = false;
            write!(f, "{diagnostic}")?;
        }
        Ok(())
    }
}

impl std::error::Error for AuthzError {}
