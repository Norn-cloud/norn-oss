#![doc = " Generic entitlement templates expanded into admitted type/action rules."]

use std::collections::BTreeSet;

use norn_ir::access::{
    AccessCondition, AccessIr, AccessRule, EntitlementMatchKind, GenericAccessRule, ScopeDimension,
};
use norn_projections::CedarSchemaProjection;

use super::lower_rule;
use crate::admit::CompiledPolicy;
use crate::diag::{AuthzCode, AuthzDiagnostic, AuthzError};
use crate::request::EntitlementCatalog;

pub(super) const fn entitlement_kind_spec(
    kind: EntitlementMatchKind,
) -> (&'static str, &'static str) {
    match kind {
        EntitlementMatchKind::None => ("none", "entitlement.none"),
        EntitlementMatchKind::OwnerOnly => ("ownerOnly", "entitlement.owner_only"),
        EntitlementMatchKind::LinkedRecord => ("linkedRecord", "entitlement.linked_record"),
    }
}

#[doc = " Expand generic entitlement templates into the same admitted type/action"]
#[doc = " rules used by the Cedar compiler. Unsupported entitlement witnesses remain"]
#[doc = " the host's responsibility; absence of a witness must deny, never fall back."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Invalid templates or duplicate rule identities refuse the entire expansion."]
pub fn expand_generic_access_rules(
    access: &AccessIr,
    projection: &CedarSchemaProjection,
) -> Result<Vec<AccessRule>, AuthzError> {
    let catalog = EntitlementCatalog::from_projection(projection);
    let mut seen: BTreeSet<&str> = access
        .rules
        .iter()
        .map(|rule| rule.rule_id.as_str())
        .collect();
    let mut expanded = Vec::new();
    for rule in &access.generic_rules {
        let catalog = validate_generic_rule(rule, Some(projection), Some(&catalog), &mut seen)
            .map_err(|(code, message)| AuthzError::one(code, message))?;
        expanded.extend(generic_expansions(rule, catalog));
    }
    Ok(expanded)
}

pub(super) fn lower_generic_rules<'a>(
    access: &'a AccessIr,
    projection: Option<&CedarSchemaProjection>,
    catalog: Option<&EntitlementCatalog>,
    seen: &mut BTreeSet<&'a str>,
    compiled: &mut Vec<CompiledPolicy>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) {
    for rule in &access.generic_rules {
        let id = format!("{}/{}", access.policy_id, rule.rule_id);
        let catalog = match validate_generic_rule(rule, projection, catalog, seen) {
            Ok(catalog) => catalog,
            Err((code, message)) => {
                diagnostics.push(AuthzDiagnostic::new(code, message).for_policy(id.as_str()));
                continue;
            }
        };
        for lowered in generic_expansions(rule, catalog) {
            let cedar_id = format!("{}/{}", access.policy_id, lowered.rule_id);
            let mut rule_diagnostics = Vec::new();
            let result = lower_rule(&lowered, projection, &mut rule_diagnostics);
            CompiledPolicy::record(
                cedar_id,
                &access.policy_id,
                &rule.rule_id,
                &lowered.actions,
                result,
                true,
                rule_diagnostics,
                compiled,
                diagnostics,
            );
        }
    }
}

fn validate_generic_rule<'a, 'c>(
    rule: &'a GenericAccessRule,
    projection: Option<&CedarSchemaProjection>,
    catalog: Option<&'c EntitlementCatalog>,
    seen: &mut BTreeSet<&'a str>,
) -> Result<&'c EntitlementCatalog, (AuthzCode, String)> {
    if !seen.insert(rule.rule_id.as_str()) {
        return Err((
            AuthzCode::AccessRuleDuplicate,
            format!("rule id '{}' is declared twice", rule.rule_id),
        ));
    }
    let Some(catalog) = catalog else {
        return Err((
            AuthzCode::AccessProjectionRequired,
            "generic entitlement rules require an admitted type/action catalog".to_owned(),
        ));
    };
    let [AccessCondition::Entitlement(kind)] = rule.all_of.as_slice() else {
        return Err((
            AuthzCode::AccessGenericRuleInvalid,
            "generic entitlement rules require exactly one closed entitlement condition".to_owned(),
        ));
    };
    let (condition_kind, expected_id) = entitlement_kind_spec(*kind);
    if rule.rule_id != expected_id {
        return Err((
            AuthzCode::AccessGenericRuleInvalid,
            format!(
                "generic entitlement rule id must be '{expected_id}' for kind '{condition_kind}'"
            ),
        ));
    }
    if projection.is_none() {
        return Err((
            AuthzCode::AccessProjectionRequired,
            "generic entitlement rules require Cedar projection metadata".to_owned(),
        ));
    }
    if !rule.scope.dimensions.contains(&ScopeDimension::Org) {
        return Err((
            AuthzCode::AccessScopeOrgRequired,
            "the scope conjunct must list `org`".to_owned(),
        ));
    }
    Ok(catalog)
}

fn generic_expansions<'a>(
    rule: &'a GenericAccessRule,
    catalog: &'a EntitlementCatalog,
) -> impl Iterator<Item = AccessRule> + 'a {
    catalog
        .resource_actions
        .iter()
        .filter(|(_, actions)| !actions.is_empty())
        .map(|(resource_type, action_ids)| AccessRule {
            rule_id: format!("{}@{}", rule.rule_id, resource_type.as_str()),
            actions: action_ids.clone(),
            resource_type: resource_type.clone(),
            scope: rule.scope.clone(),
            all_of: rule.all_of.clone(),
        })
}
