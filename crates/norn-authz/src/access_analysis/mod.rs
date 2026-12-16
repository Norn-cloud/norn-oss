#![doc = " Row-independence analysis of normalized [`AccessIr`] for one"]
#![doc = " `(capability, request stage, policy pin)`."]
#![doc = ""]
#![doc = " A decision is row-independent when, for every principal, request scope and"]
#![doc = " context, the PDP returns the same answer for every row of one concrete"]
#![doc = " type in that scope. Delegation, capability-grant, scope and context denies"]
#![doc = " read no row, so only the `AccessIR` conjunct can make a decision depend on"]
#![doc = " one. That conjunct permits when some governing rule holds: a rule names the"]
#![doc = " requested action and a type in the row's lineage (its concrete type, every"]
#![doc = " supertype and every interface, so rules inherited from a supertype or an"]
#![doc = " interface govern too)."]
#![doc = ""]
#![doc = " A governing rule reads the row through `rel`, `resource` and owner or"]
#![doc = " linked-record entitlement conditions. Such a rule is harmless when"]
#![doc = " row-independent rules subsume it: one of its role conditions names only"]
#![doc = " roles each of which a row-independent governing rule already permits,"]
#![doc = " under a scope conjunct over a subset of its dimensions and conditions it"]
#![doc = " implies. Otherwise the rule is the witness of a [`RowIndependence::Dependent`]"]
#![doc = " decision. `cedar-policy` stays the production PDP; this analysis never"]
#![doc = " decides a request."]
#![doc = ""]
#![doc = " The analysis answers [`RowIndependence::Unknown`] rather than guess when the"]
#![doc = " pinned policy set is not the one the query names, when an entitlement"]
#![doc = " condition matches on entitlement data the policy does not carry, or when a"]
#![doc = " row-reading generic rule's applicability depends on the admitted catalog."]

use std::collections::BTreeSet;

use norn_ir::access::{
    AccessCondition, AccessIr, AccessRule, EntitlementMatchKind, READ_ACTION, SLICE_READ_ACTION,
    ScopeDimension,
};
use norn_ir::v2::label::RowIndependence;

#[doc = " Which read authority a request is decided under."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestStage {
    #[doc = " A direct object or collection read: only rules naming the capability."]
    Direct,
    #[doc = " An action slice or aggregate read: a `norn.read` request also honors"]
    #[doc = " `norn.read.slice` rules."]
    Slice,
    #[doc = " Local reference lineage requires role-only grants. Each alternative"]
    #[doc = " of one role clause must be covered without combining role clauses."]
    ReferenceSlice,
}

#[doc = " The policy set one analysis is pinned to."]
#[derive(Debug, Clone, Copy)]
pub struct PolicyPin<'a> {
    #[doc = " Identity of the pinned, admitted policy set."]
    pub pin: &'a str,
    pub policies: &'a [AccessIr],
}

#[doc = " What one analysis is asked about."]
#[derive(Debug, Clone, Copy)]
pub struct AnalysisQuery<'a> {
    #[doc = " The `ActionIR` id the request is decided for."]
    pub capability: &'a str,
    pub stage: RequestStage,
    #[doc = " The policy pin the caller's lineage was computed under."]
    pub policy_pin: &'a str,
    #[doc = " The row's concrete type and its full supertype and interface lineage."]
    pub lineage: &'a BTreeSet<String>,
}

#[doc = " The governing rule, and its condition, a decision depends on."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyWitness {
    pub policy_id: String,
    pub rule_id: String,
    #[doc = " The condition index in `allOf`; `None` when the rule as a whole is to blame."]
    pub condition: Option<usize>,
}

#[doc = " The analysis result and the rule behind a non-proven answer."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessAnalysis {
    pub independence: RowIndependence,
    pub witness: Option<PolicyWitness>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleClass {
    #[doc = " Never permits: admission rejects it on a row type."]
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

#[doc = " The most severe class of `conditions`; the first condition wins a tie."]
#[doc = " A reference read cannot rely on context or discard a mixed rule"]
#[doc = " merely because one of its predicates is statically dead."]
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

#[doc = " Whether `grant`, a row-independent rule, permits whenever `role` and every"]
#[doc = " other condition of `rule` hold."]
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

#[doc = " Whether the pinned policies decide `query` independently of row values."]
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
