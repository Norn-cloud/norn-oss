//! Access-policy red-team analyses (`RED-TEAM-1`):
//! scope confinement, missing read/write policies, and read-vs-write scope parity.

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::Facts;
use norn_ir::access::{
    AccessCondition, AccessRule, EntitlementMatchKind, MARKING_RESOURCE_TYPE, READ_ACTION,
    ResourceCompareOp, ResourceOperand, RoleCondition, SLICE_READ_ACTION, ScopeDimension,
};
use norn_ir::{ActionEffectProgram, ActionRoot};
use serde_json::json;

use super::{
    MissingReadPolicyFinding, RedTeamIndex, ScopeConfinementFinding, as_str, collect_rule_roles,
    collect_tuples, eval_program, is_principal_identity_attr, program_spec, push_strs,
};

finding_struct!(
    /// A mutation of a governed or stateful entity with no declared access coverage.
    pub struct MissingWritePolicyFinding {
        action_id: String => "actionId",
        object_type: String => "objectType",
        reasons: Vec<String> => "reasons",
    }
);
finding_struct!(
    /// A direct `norn.read` grant that omits structural scope dimensions or
    /// principal/resource scope predicates shared by every matching write grant.
    pub struct ReadScopeBroaderThanWriteFinding {
        object_type: String => "objectType",
        role: String => "role",
        read_policy_id: String => "readPolicyId",
        read_rule_id: String => "readRuleId",
        write_rule_ids: Vec<String> => "writeRuleIds",
        missing_constraints: Vec<String> => "missingConstraints",
    }
);

pub(super) struct AccessReports {
    pub(super) missing_read: Vec<MissingReadPolicyFinding>,
    pub(super) missing_write: Vec<MissingWritePolicyFinding>,
    pub(super) read_broader: Vec<ReadScopeBroaderThanWriteFinding>,
}

fn is_system_type(name: &str) -> bool {
    name.starts_with("norn.") || name.starts_with("source.")
}

fn is_read_action(action: &str) -> bool {
    matches!(action, READ_ACTION | SLICE_READ_ACTION)
}

fn rule_has_direct_read(grant: &AccessRule) -> bool {
    grant.actions.iter().any(|a| a == READ_ACTION)
}

fn rule_has_any_read(grant: &AccessRule) -> bool {
    grant.actions.iter().any(|a| is_read_action(a))
}

fn rule_has_non_read(grant: &AccessRule) -> bool {
    grant.actions.iter().any(|a| !is_read_action(a))
}

fn action_written_types(action: &ActionRoot) -> BTreeSet<&str> {
    action
        .writes
        .iter()
        .map(|w| w.entity_kind.as_str())
        .chain(action.effect_program.iter().map(|e| e.target().object_kind))
        .collect()
}

fn rule_scope_pairs(grant: &AccessRule) -> Vec<(&str, &str)> {
    grant
        .all_of
        .iter()
        .filter_map(|c| {
            if let AccessCondition::Resource(r) = c
                && matches!(r.op, ResourceCompareOp::In)
                && let ResourceOperand::PrincipalAttribute(pa) = &r.value
            {
                Some((pa.principal_attribute.as_str(), r.name.as_str()))
            } else {
                None
            }
        })
        .collect()
}

fn rule_has_self_scope(grant: &AccessRule) -> bool {
    grant.all_of.iter().any(|c| {
        matches!(
            c,
            AccessCondition::Resource(r)
                if matches!(r.op, ResourceCompareOp::Eq)
                    && matches!(
                        &r.value,
                        ResourceOperand::PrincipalAttribute(pa)
                            if is_principal_identity_attr(&pa.principal_attribute)
                                || matches!(
                                    pa.principal_attribute.to_ascii_lowercase().as_str(),
                                    "employee_id" | "employeeid" | "person_id" | "personid" | "member_id" | "memberid"
                                )
                    )
        )
    })
}

pub(super) fn run_scope_confinement(
    index: &RedTeamIndex<'_>,
    eval_errors: &mut Vec<String>,
) -> Vec<ScopeConfinementFinding> {
    let mut facts = Facts::new();
    let (mut scoped_props, mut seen_types, mut seen_role) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for policy in &index.set.policies {
        for (rule_idx, rule) in policy.rules.iter().enumerate() {
            let ty = rule.resource_type.as_str();
            if ty == MARKING_RESOURCE_TYPE {
                continue;
            }
            seen_types.insert(ty);
            let rkey = format!("{}#{}#{}", policy.policy_id, rule.rule_id, rule_idx);
            let roles = collect_rule_roles(rule);
            let pairs = rule_scope_pairs(rule);
            scoped_props.extend(pairs.iter().map(|&(_, prop)| prop));
            if !roles.is_empty() && !rule.actions.is_empty() {
                if rule_has_self_scope(rule) {
                    push_strs(&mut facts, "self_scoped_grant", &[&rkey]);
                }
                for &(attr, prop) in &pairs {
                    push_strs(&mut facts, "grant_checks_attr", &[&rkey, attr, prop]);
                }
            }
            for &role in &roles {
                for &(attr, prop) in &pairs {
                    if seen_role.insert((role, attr, prop)) {
                        push_strs(&mut facts, "role_scoped", &[role, attr, prop]);
                    }
                }
                for aid in &rule.actions {
                    push_strs(
                        &mut facts,
                        "role_grants",
                        &[&rkey, &rule.rule_id, role, aid, ty],
                    );
                }
            }
        }
    }
    for ty in seen_types {
        let info = index.types.get(ty);
        for &prop in &scoped_props {
            if info.is_none_or(|t| t.prop_by_id.contains_key(prop)) {
                push_strs(&mut facts, "type_applicable_prop", &[ty, prop]);
            }
        }
    }
    let program = program_spec(
        "role_scoped/3 role_grants/5 grant_checks_attr/3 self_scoped_grant/1 type_applicable_prop/2",
        "unscoped_grant/5",
        "scope_confinement: ?unscoped_grant(RuleLabel,R,A,T,Attr) :- role_scoped(R,Attr,Prop), role_grants(RuleKey,RuleLabel,R,A,T), type_applicable_prop(T,Prop), !grant_checks_attr(RuleKey,Attr,Prop), !self_scoped_grant(RuleKey)",
    );
    let Some(eval) = eval_program("scope_confinement", &program, &facts, eval_errors) else {
        return Vec::new();
    };
    collect_tuples(&eval, "unscoped_grant", |t| match t {
        [rid, r, a, ty, attr] => Some(ScopeConfinementFinding {
            rule_id: as_str(rid).to_owned(),
            role: as_str(r).to_owned(),
            action_id: as_str(a).to_owned(),
            resource_type: as_str(ty).to_owned(),
            missing_attribute: as_str(attr).to_owned(),
        }),
        _ => None,
    })
}

pub(super) fn collect_access_reports(index: &RedTeamIndex<'_>) -> AccessReports {
    let mut has_generic_read = false;
    let (mut read_covered, mut governed_types) = (BTreeSet::new(), BTreeSet::new());
    let (mut write_rules, mut governed_writers) = (
        BTreeMap::<&str, BTreeSet<String>>::new(),
        BTreeMap::<&str, BTreeSet<String>>::new(),
    );
    let mut rule_subjects_by_action = BTreeMap::<&str, BTreeSet<&str>>::new();
    let (mut direct_reads, mut writes_by_type) =
        (Vec::new(), BTreeMap::<&str, Vec<&AccessRule>>::new());

    for policy in &index.set.policies {
        has_generic_read |= !policy.generic_rules.is_empty();
        for rule in &policy.rules {
            let subj = rule.resource_type.as_str();
            governed_types.insert(subj);
            for a in &rule.actions {
                rule_subjects_by_action
                    .entry(a.as_str())
                    .or_default()
                    .insert(subj);
            }
            if rule_has_direct_read(rule) {
                direct_reads.push((policy.policy_id.as_str(), rule));
            }
            let has_non_read = rule_has_non_read(rule);
            if has_non_read {
                writes_by_type.entry(subj).or_default().push(rule);
            }
            if subj == MARKING_RESOURCE_TYPE || is_system_type(subj) {
                continue;
            }
            if rule_has_any_read(rule) {
                read_covered.insert(subj);
            }
            if has_non_read {
                write_rules.entry(subj).or_default().insert(format!(
                    "write_policy:{}#{}",
                    policy.policy_id, rule.rule_id
                ));
            }
        }
    }
    for action in &index.set.actions {
        if action.access.is_some() {
            for target in action_written_types(action) {
                governed_types.insert(target);
                if !is_system_type(target) {
                    governed_writers
                        .entry(target)
                        .or_default()
                        .insert(format!("governed_action:{}", action.action_id));
                }
            }
        }
    }

    let missing_read = collect_missing_reads(
        index,
        has_generic_read,
        &read_covered,
        &write_rules,
        &governed_writers,
    );
    let missing_write = collect_missing_writes(index, &governed_types, &rule_subjects_by_action);
    let read_broader = collect_read_broader(&direct_reads, &writes_by_type);
    AccessReports {
        missing_read,
        missing_write,
        read_broader,
    }
}

fn collect_missing_reads(
    index: &RedTeamIndex<'_>,
    has_generic_read: bool,
    read_covered: &BTreeSet<&str>,
    write_rules: &BTreeMap<&str, BTreeSet<String>>,
    governed_writers: &BTreeMap<&str, BTreeSet<String>>,
) -> Vec<MissingReadPolicyFinding> {
    let mut out = Vec::new();
    for (&type_name, info) in &index.types {
        if is_system_type(type_name) || has_generic_read || !info.subjects.is_disjoint(read_covered)
        {
            continue;
        }
        let mut reasons = BTreeSet::new();
        for &subj in &info.subjects {
            if let Some(rules) = write_rules.get(subj) {
                reasons.extend(rules.iter().cloned());
            }
            if let Some(actions) = governed_writers.get(subj) {
                reasons.extend(actions.iter().cloned());
            }
        }
        for prop in info.prop_by_id.values() {
            if prop.protected {
                reasons.insert(format!("protected_property:{}", prop.id.as_str()));
            }
            if !prop.markings.is_empty() {
                reasons.insert(format!("marked_property:{}", prop.id.as_str()));
            }
        }
        if !reasons.is_empty() {
            out.push(MissingReadPolicyFinding {
                object_type: type_name.to_owned(),
                reasons: reasons.into_iter().collect(),
            });
        }
    }
    out.sort();
    out
}

fn collect_missing_writes(
    index: &RedTeamIndex<'_>,
    governed_types: &BTreeSet<&str>,
    rule_subjects_by_action: &BTreeMap<&str, BTreeSet<&str>>,
) -> Vec<MissingWritePolicyFinding> {
    let mut out = Vec::new();
    for action in &index.set.actions {
        if action.access.is_some() {
            continue;
        }
        let primary = action
            .effect_program
            .as_ref()
            .map(|e| e.target().object_kind);
        let covered = rule_subjects_by_action.get(action.action_id.as_str());
        if let (Some(target), Some(cov)) = (primary, covered)
            && (BTreeSet::contains(cov, target)
                || index
                    .types
                    .get(target)
                    .is_some_and(|i| !i.subjects.is_disjoint(cov)))
        {
            continue;
        }
        for ot in action_written_types(action) {
            let Some(info) = index.types.get(ot) else {
                continue;
            };
            if primary.is_none() && covered.is_some_and(|cov| !info.subjects.is_disjoint(cov)) {
                continue;
            }
            let mut reasons = BTreeSet::new();
            if !info.subjects.is_disjoint(governed_types) {
                reasons.insert("governed_entity".to_owned());
            }
            if !info.protected_props.is_empty() {
                reasons.insert("protected_entity".to_owned());
            }
            if info.has_markings() {
                reasons.insert("marked_entity".to_owned());
            }
            for &prop in &info.all_lifecycle_props {
                let is_mut = matches!(
                    &action.effect_program,
                    Some(ActionEffectProgram::FireTransition { object_kind, lifecycle, .. })
                        if object_kind.as_str() == ot && lifecycle.as_str() == prop
                );
                let tag = if is_mut {
                    "lifecycle_mutation"
                } else {
                    "lifecycle_entity"
                };
                reasons.insert(format!("{tag}:{prop}"));
            }
            if !reasons.is_empty() {
                out.push(MissingWritePolicyFinding {
                    action_id: action.action_id.clone(),
                    object_type: ot.to_owned(),
                    reasons: reasons.into_iter().collect(),
                });
            }
        }
    }
    out.sort_unstable();
    out
}

fn role_conditions(grant: &AccessRule) -> impl Iterator<Item = &RoleCondition> {
    grant.all_of.iter().filter_map(|c| match c {
        AccessCondition::Role(role) => Some(role),
        AccessCondition::Resource(_)
        | AccessCondition::Rel(_)
        | AccessCondition::Context(_)
        | AccessCondition::Marking(_)
        | AccessCondition::Entitlement(_) => None,
    })
}

fn could_grant_to_role(grant: &AccessRule, target: &str) -> bool {
    role_conditions(grant).all(|c| c.any_of.iter().any(|id| id == target))
}

const fn is_scope_predicate(c: &AccessCondition) -> bool {
    matches!(
        c,
        AccessCondition::Rel(_)
            | AccessCondition::Entitlement(
                EntitlementMatchKind::OwnerOnly | EntitlementMatchKind::LinkedRecord
            )
    ) || matches!(c, AccessCondition::Resource(r) if matches!(r.value, ResourceOperand::PrincipalAttribute(_)))
}

fn read_covers_predicate(read: &AccessRule, cond: &AccessCondition) -> bool {
    match cond {
        AccessCondition::Rel(_) | AccessCondition::Entitlement(_) => read.all_of.contains(cond),
        AccessCondition::Resource(res) => read.all_of.iter().any(|rc| {
            matches!(
                rc,
                AccessCondition::Resource(o)
                    if o.name == res.name && matches!(o.value, ResourceOperand::PrincipalAttribute(_))
            )
        }),
        AccessCondition::Role(_) | AccessCondition::Context(_) | AccessCondition::Marking(_) => true,
    }
}

fn shared_missing_constraints(read: &AccessRule, writes: &[&AccessRule]) -> Vec<String> {
    let Some(first) = writes.first() else {
        return Vec::new();
    };
    let read_subset = writes.iter().all(|w| {
        read.scope
            .dimensions
            .iter()
            .all(|d| w.scope.dimensions.contains(d))
            && read
                .all_of
                .iter()
                .all(|c| !is_scope_predicate(c) || read_covers_predicate(w, c))
    });
    if !read_subset {
        return Vec::new();
    }
    let read_dims: BTreeSet<ScopeDimension> = read.scope.dimensions.iter().copied().collect();
    let mut constraints = BTreeSet::new();
    for &dim in &first.scope.dimensions {
        if dim != ScopeDimension::Org
            && !BTreeSet::contains(&read_dims, &dim)
            && writes_have_dim(writes, dim)
        {
            let name = match dim {
                ScopeDimension::Org => "scope:org",
                ScopeDimension::Tenant => "scope:tenant",
                ScopeDimension::Workspace => "scope:workspace",
                ScopeDimension::Environment => "scope:environment",
                ScopeDimension::BusinessUnit => "scope:businessUnit",
            };
            constraints.insert(name.to_owned());
        }
    }
    for cond in &first.all_of {
        if is_scope_predicate(cond)
            && !read_covers_predicate(read, cond)
            && writes_have_cond(writes, cond)
        {
            constraints.insert(format!("allOf:{}", json!(cond)));
        }
    }
    constraints.into_iter().collect()
}

fn writes_have_dim(writes: &[&AccessRule], dim: ScopeDimension) -> bool {
    writes.iter().all(|w| w.scope.dimensions.contains(&dim))
}

fn writes_have_cond(writes: &[&AccessRule], cond: &AccessCondition) -> bool {
    writes.iter().all(|w| w.all_of.contains(cond))
}

fn collect_read_broader(
    direct_reads: &[(&str, &AccessRule)],
    writes_by_type: &BTreeMap<&str, Vec<&AccessRule>>,
) -> Vec<ReadScopeBroaderThanWriteFinding> {
    let mut out = Vec::new();
    for &(policy_id, read) in direct_reads {
        let entity = read.resource_type.as_str();
        let Some(type_writes) = writes_by_type.get(entity).filter(|w| !w.is_empty()) else {
            continue;
        };
        let roles: Vec<&str> = match role_conditions(read).next() {
            None => vec!["*"],
            Some(first) => first
                .any_of
                .iter()
                .map(String::as_str)
                .filter(|r| could_grant_to_role(read, r))
                .collect(),
        };
        for role in roles {
            let role_writes: Vec<_> = if role == "*" {
                type_writes.clone()
            } else {
                type_writes
                    .iter()
                    .copied()
                    .filter(|r| could_grant_to_role(r, role))
                    .collect()
            };
            let missing = shared_missing_constraints(read, &role_writes);
            if !missing.is_empty() {
                let ids: BTreeSet<_> = role_writes.iter().map(|r| r.rule_id.as_str()).collect();
                out.push(ReadScopeBroaderThanWriteFinding {
                    object_type: entity.to_owned(),
                    role: role.to_owned(),
                    read_policy_id: policy_id.to_owned(),
                    read_rule_id: read.rule_id.clone(),
                    write_rule_ids: ids.into_iter().map(str::to_owned).collect(),
                    missing_constraints: missing,
                });
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}
