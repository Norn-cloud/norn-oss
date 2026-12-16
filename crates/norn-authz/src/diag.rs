#![doc = " Stable, typed admission diagnostics."]
#![doc = ""]
#![doc = " Every rejection carries an [`AuthzCode`] whose string form is part of the"]
#![doc = " T2 contract: callers branch on the code, never on the message. The error"]
#![doc = " types are hand-written because `thiserror` is not on this crate's"]
#![doc = " dependency allowlist (boundary registry); they are plain data plus `Display`."]

use std::fmt;

#[doc = " Stable machine-readable code of an authorization admission finding."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum AuthzCode {
    #[doc = " A schema fragment failed to parse."]
    SchemaParse,
    #[doc = " The fragments parsed but do not compose into one schema, or a fragment"]
    #[doc = " produced a warning (fail closed)."]
    SchemaInvalid,
    #[doc = " A principal, resource, or action-context `scope` is not typed"]
    #[doc = " `Norn::Scope` in the composed schema, so the structural scope"]
    #[doc = " conjunct would not compare scopes."]
    SchemaScopeType,
    #[doc = " A compiled policy failed to parse. This is a compiler defect; the"]
    #[doc = " policy is still rejected."]
    PolicyParse,
    #[doc = " A policy failed schema validation (strict mode)."]
    PolicyInvalid,
    #[doc = " A policy passed type checking but the validator flagged it (for"]
    #[doc = " example an impossible policy or a confusable string); rejected."]
    PolicyLint,
    #[doc = " A policy or rule id is empty."]
    AccessIdEmpty,
    #[doc = " Two rules of one policy share a rule id."]
    AccessRuleDuplicate,
    #[doc = " A generic entitlement template does not use the fixed closed grammar."]
    AccessGenericRuleInvalid,
    #[doc = " A rule permits no action."]
    AccessActionsEmpty,
    #[doc = " The structural scope conjunct does not list `org`."]
    AccessScopeOrgRequired,
    #[doc = " A role condition names no role."]
    AccessRolesEmpty,
    #[doc = " A type, link role, or context name does not fit its grammar."]
    AccessNameInvalid,
    #[doc = " A context condition names the reserved `scope` context value."]
    AccessContextReserved,
    #[doc = " A resource condition was compiled without the projection metadata"]
    #[doc = " needed to type-check it and reject unsupported values."]
    AccessProjectionRequired,
    #[doc = " An `AccessIR` comparison refers to a decimal property, whose string"]
    #[doc = " projection does not preserve numeric comparison semantics."]
    AccessDecimalComparison,
    #[doc = " A trusted principal attribute uses a reserved actor member name."]
    AccessPrincipalReserved,
    #[doc = " An attribute is inferred with conflicting types or cardinalities."]
    AccessPrincipalConflict,
    #[doc = " The Cedar projection omits or disagrees with inferred principal fields."]
    AccessPrincipalProjectionRequired,
    #[doc = " A principal attribute comparison uses an unsupported operator."]
    AccessPrincipalOperator,
    #[doc = " `in` is used with a literal resource comparison."]
    AccessResourceOperator,
    #[doc = " A projected `rel` cannot be represented by the supported record"]
    #[doc = " binding semantics."]
    AccessRelUnsupported,
    #[doc = " A marking condition names no markings."]
    AccessMarkingsEmpty,
    #[doc = " A marking condition names an empty, wildcard, or non-canonical marking id."]
    AccessMarkingIdInvalid,
    #[doc = " A marking condition is attached to a resource other than `norn.Marking`."]
    AccessMarkingResource,
    #[doc = " A marking condition is attached to a non-marking system action."]
    AccessMarkingAction,
    #[doc = " A capability grant is malformed (empty or wildcard identity, scope,"]
    #[doc = " or capability)."]
    GrantInvalid,
}

impl AuthzCode {
    #[doc = " The stable code string."]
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

#[doc = " One admission finding."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthzDiagnostic {
    #[doc = " Stable code."]
    pub code: AuthzCode,
    #[doc = " Human-readable detail; not part of the contract."]
    pub message: String,
    #[doc = " The compiled Cedar policy id (`<policyId>/<ruleId>`) the finding"]
    #[doc = " belongs to, when it belongs to one."]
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

#[doc = " A rejected schema, policy, or `AccessIR` document: one or more findings,"]
#[doc = " in a deterministic order (input order)."]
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

    #[doc = " Every finding."]
    #[must_use]
    pub fn diagnostics(&self) -> &[AuthzDiagnostic] {
        &self.diagnostics
    }

    #[doc = " Whether any finding has `code`."]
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
