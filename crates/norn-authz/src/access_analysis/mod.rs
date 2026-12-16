use std::collections::BTreeSet;

use norn_ir::access::{
    AccessCondition, AccessIr, AccessRule, EntitlementMatchKind, READ_ACTION, SLICE_READ_ACTION,
    ScopeDimension,
};
use norn_ir::v2::label::RowIndependence;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestStage {
    Direct,
    Slice,
    ReferenceSlice,
}

#[derive(Debug, Clone, Copy)]
pub struct PolicyPin<'a> {
    pub pin: &'a str,
    pub policies: &'a [AccessIr],
}

#[derive(Debug, Clone, Copy)]
pub struct AnalysisQuery<'a> {
    pub capability: &'a str,
    pub stage: RequestStage,
    pub policy_pin: &'a str,
    pub lineage: &'a BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyWitness {
    pub policy_id: String,
    pub rule_id: String,
    pub condition: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessAnalysis {
    pub independence: RowIndependence,
    pub witness: Option<PolicyWitness>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleClass {
    Dead,
    Independent,
    Dependent(usize),
    Unknown(usize),
}

const fn severity(class: RuleClass) -> u8 {
    match class {
        RuleClass::Independent => 0,
        RuleClass::Unknown(_) => 1,
        RuleClass::Dependent(_) => 2,
        RuleClass::Dead => 3,
    }
}

fn classify(stage: RequestStage, conditions: &[AccessCondition]) -> RuleClass {
    let mut class = RuleClass::Independent;
    for (index, condition) in conditions.iter().enumerate() {
        let next = match condition {
            AccessCondition::Marking(marking) => {
                if marking.any_of.is_empty() {
                    RuleClass::Dead
                } else {
                    RuleClass::Dependent(index)
                }
            }
            AccessCondition::Role(role) => {
                if role.any_of.is_empty() {
                    RuleClass::Dead
                } else {
                    RuleClass::Independent
                }
            }
            AccessCondition::Context(_) => RuleClass::Independent,
            AccessCondition::Rel(_)
            | AccessCondition::Resource(_)
            | AccessCondition::Entitlement(
                EntitlementMatchKind::OwnerOnly | EntitlementMatchKind::LinkedRecord,
            ) => RuleClass::Dependent(index),
            AccessCondition::Entitlement(EntitlementMatchKind::None) => RuleClass::Unknown(index),
        };
        if severity(next) > severity(class) {
            class = next;
        }
    }
    if stage == RequestStage::ReferenceSlice
        && matches!(class, RuleClass::Independent | RuleClass::Dead)
        && let Some(index) = conditions
            .iter()
            .position(|c| !matches!(c, AccessCondition::Role(_)))
    {
        return RuleClass::Unknown(index);
    }
    class
}

struct Governing<'a> {
    policy_id: &'a str,
    rule_id: &'a str,
    resource_type: Option<&'a str>,
    dimensions: &'a [ScopeDimension],
    conditions: &'a [AccessCondition],
    generic: bool,
}

impl Governing<'_> {
    fn witness(&self, condition: Option<usize>) -> PolicyWitness {
        PolicyWitness {
            policy_id: self.policy_id.to_owned(),
            rule_id: self.rule_id.to_owned(),
            condition,
        }
    }
}

fn governs(rule: &AccessRule, actions: &[&str], lineage: &BTreeSet<String>) -> bool {
    lineage.contains(rule.resource_type.as_str())
        && rule
            .actions
            .iter()
            .any(|action| actions.contains(&action.as_str()))
}

fn governing<'a>(policies: &'a [AccessIr], query: &AnalysisQuery<'_>) -> Vec<Governing<'a>> {
    let mut actions = vec![query.capability];
    if matches!(
        query.stage,
        RequestStage::Slice | RequestStage::ReferenceSlice
    ) && query.capability == READ_ACTION
    {
        actions.push(SLICE_READ_ACTION);
    }
    let mut rules = Vec::new();
    for policy in policies {
        let explicit = policy
            .rules
            .iter()
            .filter(|rule| governs(rule, &actions, query.lineage))
            .map(|rule| Governing {
                policy_id: &policy.policy_id,
                rule_id: &rule.rule_id,
                resource_type: Some(rule.resource_type.as_str()),
                dimensions: &rule.scope.dimensions,
                conditions: &rule.all_of,
                generic: false,
            });
        let generic = policy.generic_rules.iter().map(|rule| Governing {
            policy_id: &policy.policy_id,
            rule_id: &rule.rule_id,
            resource_type: None,
            dimensions: &rule.scope.dimensions,
            conditions: &rule.all_of,
            generic: true,
        });
        rules.extend(explicit.chain(generic));
    }
    rules
}

fn grant_covers(
    stage: RequestStage,
    grant: &Governing<'_>,
    rule: &Governing<'_>,
    caller_role: &str,
) -> bool {
    let implied_role = |granted: &[String]| {
        granted.iter().any(|name| name == caller_role)
            || stage != RequestStage::ReferenceSlice
                && rule.conditions.iter().any(|condition| {
                    matches!(condition, AccessCondition::Role(other)
                    if !other.any_of.is_empty()
                        && other.any_of.iter().all(|name| granted.contains(name)))
                })
    };
    grant.resource_type.is_some()
        && grant.resource_type == rule.resource_type
        && grant
            .dimensions
            .iter()
            .all(|dimension| rule.dimensions.contains(dimension))
        && grant.conditions.iter().all(|condition| match condition {
            AccessCondition::Role(granted) => implied_role(&granted.any_of),
            AccessCondition::Context(_) => rule.conditions.contains(condition),
            AccessCondition::Rel(_)
            | AccessCondition::Resource(_)
            | AccessCondition::Marking(_)
            | AccessCondition::Entitlement(_) => false,
        })
}

fn subsumed(stage: RequestStage, rule: &Governing<'_>, grants: &[&Governing<'_>]) -> bool {
    rule.conditions.iter().any(|condition| {
        let AccessCondition::Role(roles) = condition else {
            return false;
        };
        !roles.any_of.is_empty()
            && roles.any_of.iter().all(|role| {
                grants
                    .iter()
                    .any(|grant| grant_covers(stage, grant, rule, role))
            })
    })
}

#[must_use]
pub fn analyze(pinned: &PolicyPin<'_>, query: &AnalysisQuery<'_>) -> AccessAnalysis {
    let unknown = |witness| AccessAnalysis {
        independence: RowIndependence::Unknown,
        witness,
    };
    if pinned.pin != query.policy_pin || query.lineage.is_empty() {
        return unknown(None);
    }
    let rules = governing(pinned.policies, query);
    let classes: Vec<RuleClass> = rules
        .iter()
        .map(|rule| classify(query.stage, rule.conditions))
        .collect();
    let grants: Vec<&Governing<'_>> = rules
        .iter()
        .zip(&classes)
        .filter(|(rule, class)| !rule.generic && **class == RuleClass::Independent)
        .map(|(rule, _)| rule)
        .collect();
    let mut first_unknown = None;
    for (rule, class) in rules.iter().zip(&classes) {
        let (RuleClass::Dependent(index) | RuleClass::Unknown(index)) = *class else {
            continue;
        };
        if subsumed(query.stage, rule, &grants) {
            continue;
        }
        let witness = rule.witness(Some(index));
        if matches!(class, RuleClass::Dependent(_)) && !rule.generic {
            return AccessAnalysis {
                independence: RowIndependence::Dependent,
                witness: Some(witness),
            };
        }
        first_unknown = first_unknown.or(Some(witness));
    }
    match first_unknown {
        Some(witness) => unknown(Some(witness)),
        None => AccessAnalysis {
            independence: RowIndependence::Proven,
            witness: None,
        },
    }
}

#[cfg(test)]
mod tests;
