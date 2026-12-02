//! Generic entitlement templates expanded into admitted type/action rules.

use std::collections::BTreeSet;

use norn_ir::access::{AccessIr, AccessRule};
use norn_projections::CedarSchemaProjection;

use super::validate_generic_rule;
use crate::diag::AuthzError;
use crate::request::EntitlementCatalog;

/// Expand generic entitlement templates into the same admitted type/action
/// rules used by the Cedar compiler. Unsupported entitlement witnesses remain
/// the host's responsibility; absence of a witness must deny, never fall back.
///
/// # Errors
/// Invalid templates or duplicate rule identities refuse the entire expansion.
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

pub(super) fn generic_expansions<'a>(
    rule: &'a norn_ir::access::GenericAccessRule,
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
