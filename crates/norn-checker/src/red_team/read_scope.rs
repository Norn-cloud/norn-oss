#![doc = " Direct `norn.read` vs. write access-policy scope comparison (`RED-TEAM-1`)."]
#![doc = ""]
#![doc = " Compares only structural scope dimensions and principal/resource scope"]
#![doc = " predicates across direct `norn.read` rules and write access rules for the"]
#![doc = " same resource type and role. Internal `norn.read.slice` rules, action"]
#![doc = " business/input/slice preconditions, and literal resource state guards are"]
#![doc = " excluded."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{
    AccessCondition, AccessRule, EntitlementMatchKind, READ_ACTION, ResourceOperand, RoleCondition,
    SLICE_READ_ACTION, ScopeDimension,
};
use serde_json::{Value, json};

use super::ExtractedSet;

#[doc = " A direct `norn.read` grant that omits structural scope dimensions or"]
#[doc = " principal/resource scope predicates shared by every matching write grant."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReadScopeBroaderThanWriteFinding {
    pub object_type: String,
    pub role: String,
    pub read_policy_id: String,
    pub read_rule_id: String,
    pub write_rule_ids: Vec<String>,
    #[doc = " Omitted scope dimensions and principal/resource scope conjuncts."]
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
    for policy in &set.policies {
        for rule in &policy.rules {
            if rule.actions.iter().any(|action| action == READ_ACTION) {
                reads.push((policy.policy_id.as_str(), rule));
            }
            if rule.actions.iter().any(|action| !is_read(action)) {
                writes_by_type
                    .entry(rule.resource_type.as_str())
                    .or_default()
                    .push(rule);
            }
        }
    }

    let mut findings = Vec::new();
    for (policy_id, read) in reads {
        let entity = read.resource_type.as_str();
        let Some(type_writes) = writes_by_type.get(entity) else {
            continue;
        };
        if type_writes.is_empty() {
            continue;
        }
        let roles = read_rule_roles(read);
        for role in roles {
            let role_writes: Vec<_> = if role == "*" {
                type_writes.clone()
            } else {
                type_writes
                    .iter()
                    .copied()
                    .filter(|rule| could_grant_to_role(rule, &role))
                    .collect()
            };
            let missing_constraints = shared_missing_constraints(read, &role_writes);
            if !missing_constraints.is_empty() {
                let write_ids: BTreeSet<_> = role_writes
                    .iter()
                    .map(|rule| rule.rule_id.as_str())
                    .collect();
                findings.push(ReadScopeBroaderThanWriteFinding {
                    object_type: entity.to_owned(),
                    role,
                    read_policy_id: policy_id.to_owned(),
                    read_rule_id: read.rule_id.clone(),
                    write_rule_ids: write_ids.into_iter().map(str::to_owned).collect(),
                    missing_constraints,
                });
            }
        }
    }
    findings.sort_unstable();
    findings.dedup();
    findings
}

fn is_read(action: &str) -> bool {
    matches!(action, READ_ACTION | SLICE_READ_ACTION)
}

fn read_rule_roles(read: &AccessRule) -> Vec<String> {
    let Some(first_roles) = role_conditions(read).next() else {
        return vec!["*".to_owned()];
    };
    first_roles
        .any_of
        .iter()
        .filter(|role| role_conditions(read).all(|condition| condition.any_of.contains(*role)))
        .cloned()
        .collect()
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

#[doc = " Returns `true` only for principal/resource scope predicates (relations,"]
#[doc = " principal-attribute resource filters, and owner/linked-record entitlements)."]
#[doc = " Literal resource state checks, role selectors, context checks, and markings"]
#[doc = " are excluded so business guards on writes do not cause false positives."]
const fn is_scope_predicate(condition: &AccessCondition) -> bool {
    match condition {
        AccessCondition::Rel(_)
        | AccessCondition::Entitlement(
            EntitlementMatchKind::OwnerOnly | EntitlementMatchKind::LinkedRecord,
        ) => true,
        AccessCondition::Resource(resource) => {
            matches!(resource.value, ResourceOperand::PrincipalAttribute(_))
        }
        AccessCondition::Role(_)
        | AccessCondition::Context(_)
        | AccessCondition::Marking(_)
        | AccessCondition::Entitlement(EntitlementMatchKind::None) => false,
    }
}

fn read_covers_scope_predicate(read: &AccessRule, condition: &AccessCondition) -> bool {
    match condition {
        AccessCondition::Rel(_) | AccessCondition::Entitlement(_) => {
            read.all_of.contains(condition)
        }
        AccessCondition::Resource(resource) => read.all_of.iter().any(|read_condition| {
            matches!(
                read_condition,
                AccessCondition::Resource(other)
                    if other.name == resource.name
                        && matches!(other.value, ResourceOperand::PrincipalAttribute(_))
            )
        }),
        AccessCondition::Role(_) | AccessCondition::Context(_) | AccessCondition::Marking(_) => {
            true
        }
    }
}

fn shared_missing_constraints(read: &AccessRule, writes: &[&AccessRule]) -> Vec<String> {
    let Some(first) = writes.first() else {
        return Vec::new();
    };
    if !writes.iter().all(|write| {
        read.scope
            .dimensions
            .iter()
            .all(|dimension| write.scope.dimensions.contains(dimension))
            && read.all_of.iter().all(|condition| {
                !is_scope_predicate(condition) || read_covers_scope_predicate(write, condition)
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
        is_scope_predicate(condition)
            && !read_covers_scope_predicate(read, condition)
            && writes.iter().all(|write| write.all_of.contains(condition))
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
