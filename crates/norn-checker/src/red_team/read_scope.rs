use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{
    AccessCondition, AccessRule, EntitlementMatchKind, READ_ACTION, ResourceOperand, RoleCondition,
    SLICE_READ_ACTION, ScopeDimension,
};
use norn_ir::{ActionRoot, SliceKey};
use serde_json::{Value, json};

use super::reads::action_written_types;
use super::{ExtractedSet, is_principal_identity_attr};

/// A read grant that omits restrictions shared by the role's write grants or
/// enforced by write action preconditions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReadScopeBroaderThanWriteFinding {
    pub object_type: String,
    pub role: String,
    pub read_policy_id: String,
    pub read_rule_id: String,
    pub write_rule_ids: Vec<String>,
    /// Omitted scope dimensions, relation/resource conjuncts, and write action preconditions.
    pub missing_constraints: Vec<String>,
}

impl ReadScopeBroaderThanWriteFinding {
    pub(super) fn to_json_value(&self) -> Value {
        json!({
            "objectType": self.object_type,
            "role": self.role,
            "readPolicyId": self.read_policy_id,
            "readRuleId": self.read_rule_id,
            "writeRuleIds": self.write_rule_ids,
            "missingConstraints": self.missing_constraints,
        })
    }
}

pub(super) fn collect_read_scope_broader_than_write(
    set: &ExtractedSet,
) -> Vec<ReadScopeBroaderThanWriteFinding> {
    let mut reads = Vec::new();
    let mut writes_by_type = BTreeMap::<&str, Vec<&AccessRule>>::new();
    let mut write_rules_by_action = BTreeMap::<&str, Vec<&AccessRule>>::new();
    for policy in &set.policies {
        for rule in &policy.rules {
            if rule.actions.iter().any(|action| is_read(action)) {
                reads.push((policy.policy_id.as_str(), rule));
            }
            if rule.actions.iter().any(|action| !is_read(action)) {
                writes_by_type
                    .entry(rule.resource_type.as_str())
                    .or_default()
                    .push(rule);
                for action in &rule.actions {
                    if !is_read(action) {
                        write_rules_by_action
                            .entry(action.as_str())
                            .or_default()
                            .push(rule);
                    }
                }
            }
        }
    }
    let actions_by_id: BTreeMap<&str, &ActionRoot> = set
        .actions
        .iter()
        .map(|action| (action.action_id.as_str(), action))
        .collect();
    let mut actions_by_type = BTreeMap::<&str, Vec<&ActionRoot>>::new();
    for action in &set.actions {
        for written in action_written_types(action) {
            actions_by_type.entry(written).or_default().push(action);
        }
    }

    let mut findings = Vec::new();
    for (policy_id, read) in reads {
        let entity = read.resource_type.as_str();
        let type_writes = writes_by_type.get(entity).map_or(&[][..], Vec::as_slice);
        let type_actions = actions_by_type.get(entity).map_or(&[][..], Vec::as_slice);
        if type_writes.is_empty() && type_actions.is_empty() {
            continue;
        }
        let read_scope = read_row_scope(read);
        let roles = read_rule_roles(read, !type_actions.is_empty());
        for role in roles {
            let role_writes: Vec<_> = if role == "*" {
                Vec::new()
            } else {
                type_writes
                    .iter()
                    .copied()
                    .filter(|rule| could_grant_to_role(rule, &role))
                    .collect()
            };
            let mut missing = BTreeSet::new();
            let mut write_ids = BTreeSet::new();
            let policy_missing = shared_missing_constraints(read, &role_writes);
            if !policy_missing.is_empty() {
                missing.extend(policy_missing);
                write_ids.extend(role_writes.iter().map(|rule| rule.rule_id.clone()));
            }
            if !has_unrestricted_write_policy(&role_writes, &actions_by_id) {
                collect_missing_precondition_scopes(
                    &read_scope,
                    &role,
                    type_actions,
                    &write_rules_by_action,
                    &mut write_ids,
                    &mut missing,
                );
            }
            if !missing.is_empty() {
                findings.push(ReadScopeBroaderThanWriteFinding {
                    object_type: entity.to_owned(),
                    role,
                    read_policy_id: policy_id.to_owned(),
                    read_rule_id: read.rule_id.clone(),
                    write_rule_ids: write_ids.into_iter().collect(),
                    missing_constraints: missing.into_iter().collect(),
                });
            }
        }
    }
    findings.sort_unstable();
    findings.dedup();
    findings
}

fn read_rule_roles(read: &AccessRule, include_wildcard: bool) -> Vec<String> {
    let Some(first_roles) = role_conditions(read).next() else {
        return if include_wildcard {
            vec!["*".to_owned()]
        } else {
            Vec::new()
        };
    };
    first_roles
        .any_of
        .iter()
        .filter(|role| role_conditions(read).all(|condition| condition.any_of.contains(*role)))
        .cloned()
        .collect()
}

fn has_unrestricted_write_policy(
    role_writes: &[&AccessRule],
    actions_by_id: &BTreeMap<&str, &ActionRoot>,
) -> bool {
    role_writes.iter().any(|rule| {
        !rule_has_row_or_narrow_scope(rule)
            && rule
                .actions
                .iter()
                .filter(|a| !is_read(a))
                .any(|action_id| {
                    actions_by_id
                        .get(action_id.as_str())
                        .is_none_or(|action| scoping_preconditions(action).is_empty())
                })
    })
}

fn rule_has_row_or_narrow_scope(rule: &AccessRule) -> bool {
    rule.scope.dimensions.iter().any(|dim| {
        matches!(
            dim,
            ScopeDimension::Tenant | ScopeDimension::Workspace | ScopeDimension::BusinessUnit
        )
    }) || rule.all_of.iter().any(|cond| {
        matches!(
            cond,
            AccessCondition::Rel(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Entitlement(
                    EntitlementMatchKind::OwnerOnly | EntitlementMatchKind::LinkedRecord
                )
        )
    })
}

fn collect_missing_precondition_scopes(
    read_scope: &ReadRowScope,
    role: &str,
    type_actions: &[&ActionRoot],
    write_rules_by_action: &BTreeMap<&str, Vec<&AccessRule>>,
    write_ids: &mut BTreeSet<String>,
    missing: &mut BTreeSet<String>,
) {
    for &action in type_actions {
        if role != "*"
            && let Some(rules) = write_rules_by_action.get(action.action_id.as_str())
            && !rules.iter().any(|rule| could_grant_to_role(rule, role))
        {
            continue;
        }
        for pre in scoping_preconditions(action) {
            if !read_covers_precondition(read_scope, &pre) {
                write_ids.insert(action.action_id.clone());
                missing.insert(format!(
                    "precondition:{}:{}",
                    action.action_id, pre.expression
                ));
            }
        }
    }
}

struct ReadRowScope {
    has_principal_row_bound: bool,
    entitlement_bound: bool,
    domains: BTreeSet<&'static str>,
}

fn read_row_scope(rule: &AccessRule) -> ReadRowScope {
    let mut has_principal_row_bound = false;
    let mut entitlement_bound = false;
    let mut domains = BTreeSet::new();
    for dim in &rule.scope.dimensions {
        match dim {
            ScopeDimension::Tenant => {
                domains.insert("tenant");
            }
            ScopeDimension::Workspace => {
                domains.insert("workspace");
            }
            ScopeDimension::BusinessUnit => {
                domains.insert("business_unit");
            }
            ScopeDimension::Org | ScopeDimension::Environment => {}
        }
    }
    for cond in &rule.all_of {
        match cond {
            AccessCondition::Rel(rel) => {
                has_principal_row_bound = true;
                domains.extend(scope_domains_in(rel.role.as_str()));
            }
            AccessCondition::Resource(res) => {
                if let ResourceOperand::PrincipalAttribute(pa) = &res.value {
                    has_principal_row_bound = true;
                    domains.extend(scope_domains_in(&res.name));
                    domains.extend(scope_domains_in(&pa.principal_attribute));
                }
            }
            AccessCondition::Entitlement(
                EntitlementMatchKind::OwnerOnly | EntitlementMatchKind::LinkedRecord,
            ) => {
                has_principal_row_bound = true;
                entitlement_bound = true;
            }
            AccessCondition::Role(_)
            | AccessCondition::Context(_)
            | AccessCondition::Marking(_)
            | AccessCondition::Entitlement(EntitlementMatchKind::None) => {}
        }
    }
    ReadRowScope {
        has_principal_row_bound,
        entitlement_bound,
        domains,
    }
}

struct ScopedPrecondition<'a> {
    expression: &'a str,
    domains: BTreeSet<&'static str>,
}

fn read_covers_precondition(read_scope: &ReadRowScope, pre: &ScopedPrecondition<'_>) -> bool {
    if !pre.domains.is_empty() {
        return pre
            .domains
            .iter()
            .all(|domain| read_scope.domains.contains(domain));
    }
    if read_scope.entitlement_bound {
        return true;
    }
    read_scope.has_principal_row_bound
}

fn scoping_preconditions(action: &ActionRoot) -> Vec<ScopedPrecondition<'_>> {
    if action.preconditions.is_empty() {
        return Vec::new();
    }
    let actor_stamped = action.actor_stamped_fields();
    let mut auth_slices = BTreeMap::<&str, BTreeSet<&'static str>>::new();
    for slice in &action.slice {
        let mut filter_domains = BTreeSet::new();
        let filters_actor = if let SliceKey::Predicate { filter, .. } = &slice.key {
            for prop in filter.keys() {
                filter_domains.extend(scope_domains_in(prop.as_str()));
            }
            filter
                .values()
                .any(|field| actor_stamped.contains(field) || has_principal_keyword(field))
        } else {
            false
        };
        if has_auth_keyword(&slice.name)
            || has_auth_keyword(slice.object_type.as_str())
            || filters_actor
        {
            filter_domains.extend(scope_domains_in(&slice.name));
            filter_domains.extend(scope_domains_in(slice.object_type.as_str()));
            auth_slices.insert(slice.name.as_str(), filter_domains);
        }
    }
    let mut auth_aggregates = BTreeMap::<&str, BTreeSet<&'static str>>::new();
    for agg in &action.aggregates {
        let filters_actor = agg
            .filter
            .values()
            .any(|field| actor_stamped.contains(field) || has_principal_keyword(field));
        if has_auth_keyword(&agg.name)
            || has_auth_keyword(agg.object_type.as_str())
            || filters_actor
        {
            let mut filter_domains = BTreeSet::new();
            for prop in agg.filter.keys() {
                filter_domains.extend(scope_domains_in(prop.as_str()));
            }
            filter_domains.extend(scope_domains_in(&agg.name));
            filter_domains.extend(scope_domains_in(agg.object_type.as_str()));
            auth_aggregates.insert(agg.name.as_str(), filter_domains);
        }
    }

    let mut out = Vec::new();
    for precondition in &action.preconditions {
        let src = precondition.as_str().trim();
        if let Some(scoped) =
            classify_precondition(src, &actor_stamped, &auth_slices, &auth_aggregates)
        {
            out.push(scoped);
        }
    }
    out
}

fn classify_precondition<'a>(
    src: &'a str,
    actor_stamped: &BTreeSet<String>,
    auth_slices: &BTreeMap<&str, BTreeSet<&'static str>>,
    auth_aggregates: &BTreeMap<&str, BTreeSet<&'static str>>,
) -> Option<ScopedPrecondition<'a>> {
    let actor_paths = norn_expr::expression_read_paths_with_closures(src, "actor").ok()?;
    let caller_paths = norn_expr::expression_read_paths_with_closures(src, "caller").ok()?;
    let principal_paths = norn_expr::expression_read_paths_with_closures(src, "principal").ok()?;
    let input_paths = norn_expr::expression_read_paths_with_closures(src, "input").ok()?;
    let slice_paths = norn_expr::expression_read_paths_with_closures(src, "slice").ok()?;
    let slice_elems = norn_expr::expression_element_paths(src, "slice").ok()?;
    let agg_paths = norn_expr::expression_read_paths_with_closures(src, "aggregates").ok()?;

    let uses_direct_principal =
        !actor_paths.is_empty() || !caller_paths.is_empty() || !principal_paths.is_empty();
    let uses_stamped_actor = input_paths.iter().any(|path| {
        path.first()
            .is_some_and(|field| actor_stamped.contains(field))
    }) || actor_stamped.iter().any(|field| {
        norn_expr::expression_reads(src, field)
            .is_ok_and(|reads| reads.whole_root || !reads.fields.is_empty())
    });
    let touched_slices: BTreeSet<&str> = slice_paths
        .iter()
        .filter_map(|path| path.first().map(String::as_str))
        .collect();
    let uses_auth_slice = touched_slices
        .iter()
        .any(|name| auth_slices.contains_key(name) || has_auth_keyword(name));
    let uses_auth_agg = agg_paths
        .iter()
        .filter_map(|path| path.first().map(String::as_str))
        .any(|name| auth_aggregates.contains_key(name) || has_auth_keyword(name));
    let cross_slice_scope = has_cross_slice_scope(&slice_paths, &slice_elems, &input_paths);

    if !(uses_direct_principal
        || uses_stamped_actor
        || uses_auth_slice
        || uses_auth_agg
        || cross_slice_scope)
    {
        return None;
    }

    let mut domains = BTreeSet::new();
    for path in actor_paths
        .iter()
        .chain(&caller_paths)
        .chain(&principal_paths)
        .chain(&slice_paths)
        .chain(&input_paths)
    {
        for seg in path {
            domains.extend(scope_domains_in(seg));
        }
    }
    for elem_paths in slice_elems.values() {
        for elem in elem_paths {
            for seg in elem {
                domains.extend(scope_domains_in(seg));
            }
        }
    }
    for slice_name in touched_slices {
        if let Some(extra) = auth_slices.get(slice_name) {
            domains.extend(extra.iter().copied());
        }
    }
    for path in &agg_paths {
        if let Some(name) = path.first().map(String::as_str)
            && let Some(extra) = auth_aggregates.get(name)
        {
            domains.extend(extra.iter().copied());
        }
    }
    Some(ScopedPrecondition {
        expression: src,
        domains,
    })
}

fn record_slice_segments<'a>(
    slice_name: &'a str,
    segs: &[String],
    slice_domain_owners: &mut BTreeMap<&'static str, BTreeSet<&'a str>>,
    slice_reads_principal_field: &mut bool,
    principal_slice_reads_domain: &mut bool,
) {
    for seg in segs {
        if has_principal_keyword(seg) {
            *slice_reads_principal_field = true;
        }
        for domain in scope_domains_in(seg) {
            slice_domain_owners
                .entry(domain)
                .or_default()
                .insert(slice_name);
            if has_principal_keyword(slice_name) {
                *principal_slice_reads_domain = true;
            }
        }
    }
}

fn has_cross_slice_scope(
    slice_paths: &BTreeSet<Vec<String>>,
    slice_elems: &BTreeMap<Vec<String>, BTreeSet<Vec<String>>>,
    input_paths: &BTreeSet<Vec<String>>,
) -> bool {
    let mut slice_domain_owners = BTreeMap::<&'static str, BTreeSet<&str>>::new();
    let mut slice_reads_principal_field = false;
    let mut principal_slice_reads_domain = false;
    for path in slice_paths {
        if let Some((slice_name, rest)) = path.split_first() {
            record_slice_segments(
                slice_name.as_str(),
                rest,
                &mut slice_domain_owners,
                &mut slice_reads_principal_field,
                &mut principal_slice_reads_domain,
            );
        }
    }
    for (collection, elem_paths) in slice_elems {
        if let Some(slice_name) = collection.first().map(String::as_str) {
            for elem in elem_paths {
                record_slice_segments(
                    slice_name,
                    elem,
                    &mut slice_domain_owners,
                    &mut slice_reads_principal_field,
                    &mut principal_slice_reads_domain,
                );
            }
        }
    }
    let input_reads_principal = input_paths
        .iter()
        .any(|path| path.iter().any(|seg| has_principal_keyword(seg)));
    slice_domain_owners.values().any(|owners| owners.len() >= 2)
        || principal_slice_reads_domain
        || (slice_reads_principal_field && input_reads_principal)
}

fn split_tokens(ident: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in ident.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        current.push(ch.to_ascii_lowercase());
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn scope_domains_in(ident: &str) -> BTreeSet<&'static str> {
    let tokens = split_tokens(ident);
    let mut domains = BTreeSet::new();
    let mut has_business_unit = false;
    for pair in tokens.windows(2) {
        if let [first, second] = pair
            && first == "business"
            && matches!(second.as_str(), "unit" | "units")
        {
            domains.insert("business_unit");
            has_business_unit = true;
        }
    }
    for token in &tokens {
        let domain = match token.as_str() {
            "branch" | "branches" => Some("branch"),
            "site" | "sites" => Some("site"),
            "tenant" | "tenants" => Some("tenant"),
            "workspace" | "workspaces" => Some("workspace"),
            "businessunit" | "bu" => Some("business_unit"),
            "warehouse" | "warehouses" => Some("warehouse"),
            "store" | "stores" => Some("store"),
            "facility" | "facilities" => Some("facility"),
            "location" | "locations" => Some("location"),
            "region" | "regions" => Some("region"),
            "department" | "departments" | "dept" => Some("department"),
            "office" | "offices" => Some("office"),
            "depot" | "depots" => Some("depot"),
            "outlet" | "outlets" => Some("outlet"),
            "clinic" | "clinics" => Some("clinic"),
            "campus" | "campuses" => Some("campus"),
            "unit" | "units" if !has_business_unit => Some("unit"),
            _ => None,
        };
        if let Some(domain) = domain {
            domains.insert(domain);
        }
    }
    domains
}

fn has_auth_keyword(ident: &str) -> bool {
    split_tokens(ident).iter().any(|token| {
        matches!(
            token.as_str(),
            "grant"
                | "grants"
                | "membership"
                | "memberships"
                | "permission"
                | "permissions"
                | "entitlement"
                | "entitlements"
                | "delegation"
                | "delegations"
                | "auth"
                | "authz"
                | "access"
                | "scope"
        )
    })
}

fn has_principal_keyword(ident: &str) -> bool {
    is_principal_identity_attr(ident)
        || split_tokens(ident).iter().any(|token| {
            matches!(
                token.as_str(),
                "caller"
                    | "actor"
                    | "principal"
                    | "owner"
                    | "manager"
                    | "supervisor"
                    | "assignee"
                    | "approver"
                    | "creator"
                    | "user"
                    | "subject"
                    | "employee"
                    | "staff"
                    | "member"
            )
        })
}

fn is_read(action: &str) -> bool {
    matches!(action, READ_ACTION | SLICE_READ_ACTION)
}

fn role_conditions(rule: &AccessRule) -> impl Iterator<Item = &RoleCondition> {
    rule.all_of.iter().filter_map(|condition| {
        if let AccessCondition::Role(role) = condition {
            Some(role)
        } else {
            None
        }
    })
}

fn could_grant_to_role(rule: &AccessRule, target_role: &str) -> bool {
    role_conditions(rule).all(|condition| condition.any_of.iter().any(|id| id == target_role))
}

fn shared_missing_constraints(read: &AccessRule, writes: &[&AccessRule]) -> Vec<String> {
    let Some(first) = writes.first() else {
        return Vec::new();
    };
    // Conjunct inclusion establishes the direction of the comparison. A write
    // that lacks a read restriction makes the rules incomparable here.
    if !writes.iter().all(|write| {
        read.scope
            .dimensions
            .iter()
            .all(|dimension| write.scope.dimensions.contains(dimension))
            && read.all_of.iter().all(|condition| {
                matches!(condition, AccessCondition::Role(_)) || write.all_of.contains(condition)
            })
    }) {
        return Vec::new();
    }

    let dimensions = first.scope.dimensions.iter().copied().filter(|dimension| {
        *dimension != ScopeDimension::Org
            && !read.scope.dimensions.contains(dimension)
            && writes
                .iter()
                .all(|write| write.scope.dimensions.contains(dimension))
    });
    let predicates = first.all_of.iter().filter(|condition| {
        let absent = match condition {
            AccessCondition::Rel(_) => !read.all_of.contains(condition),
            AccessCondition::Resource(resource) => !read.all_of.iter().any(|read_condition| {
                matches!(read_condition, AccessCondition::Resource(other) if other.name == resource.name)
            }),
            AccessCondition::Role(_)
            | AccessCondition::Context(_)
            | AccessCondition::Marking(_)
            | AccessCondition::Entitlement(_) => false,
        };
        absent && writes.iter().all(|write| write.all_of.contains(condition))
    });
    let constraints: BTreeSet<_> = dimensions
        .map(scope_constraint)
        .chain(predicates.map(|condition| format!("allOf:{}", json!(condition))))
        .collect();
    constraints.into_iter().collect()
}

fn scope_constraint(dimension: ScopeDimension) -> String {
    let name = match dimension {
        ScopeDimension::Org => "org",
        ScopeDimension::Tenant => "tenant",
        ScopeDimension::Workspace => "workspace",
        ScopeDimension::Environment => "environment",
        ScopeDimension::BusinessUnit => "businessUnit",
    };
    format!("scope:{name}")
}
