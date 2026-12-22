use std::collections::BTreeMap;

use crate::access::{
    AccessCondition, AccessIr, AccessRule, READ_ACTION, ResourceCompareOp, ResourceOperand,
    SLICE_READ_ACTION,
};

pub const SUBJECT_OPERAND: &str = "norn.subject";

const V2_SURFACE: &str = "norn.v2/";

fn principal_match(condition: &AccessCondition) -> Option<(&str, ResourceCompareOp)> {
    match condition {
        AccessCondition::Resource(resource) => match &resource.value {
            ResourceOperand::PrincipalAttribute(operand) => {
                Some((&operand.principal_attribute, resource.op))
            }
            ResourceOperand::Literal(_) => None,
        },
        AccessCondition::Role(_)
        | AccessCondition::Rel(_)
        | AccessCondition::Context(_)
        | AccessCondition::Marking(_)
        | AccessCondition::Entitlement(_) => None,
    }
}

fn is_read(action: &str) -> bool {
    matches!(action, READ_ACTION | SLICE_READ_ACTION)
}

impl AccessRule {
    fn scope_matches(&self) -> impl Iterator<Item = (&str, ResourceCompareOp)> {
        self.all_of
            .iter()
            .filter_map(principal_match)
            .filter(|(_, op)| *op != ResourceCompareOp::Ne)
    }

    #[must_use]
    pub fn scopes_rows(&self) -> bool {
        self.scope_matches().next().is_some()
            || (self.actions.iter().any(|action| is_read(action))
                && self
                    .all_of
                    .iter()
                    .any(|condition| matches!(condition, AccessCondition::Resource(_))))
    }

    fn admits_every_row(&self) -> bool {
        self.all_of.iter().all(|condition| match condition {
            AccessCondition::Resource(_) => {
                principal_match(condition).is_some_and(|(_, op)| op == ResourceCompareOp::Ne)
            }
            AccessCondition::Role(_)
            | AccessCondition::Context(_)
            | AccessCondition::Marking(_) => true,
            AccessCondition::Rel(_) | AccessCondition::Entitlement(_) => false,
        })
    }

    fn admits_role(&self, role: &str) -> bool {
        self.all_of.iter().all(|condition| match condition {
            AccessCondition::Role(named) => named.any_of.iter().any(|held| held == role),
            AccessCondition::Resource(_)
            | AccessCondition::Rel(_)
            | AccessCondition::Context(_)
            | AccessCondition::Marking(_)
            | AccessCondition::Entitlement(_) => true,
        })
    }

    fn roles(&self) -> impl Iterator<Item = &str> {
        self.all_of
            .iter()
            .filter_map(|condition| match condition {
                AccessCondition::Role(named) => Some(named.any_of.iter().map(String::as_str)),
                AccessCondition::Resource(_)
                | AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Marking(_)
                | AccessCondition::Entitlement(_) => None,
            })
            .flatten()
            .filter(move |role| self.admits_role(role))
    }

    fn admits_action(&self, action: &str) -> bool {
        self.actions
            .iter()
            .any(|named| named == action || (is_read(action) && is_read(named)))
    }
}

impl AccessIr {
    pub fn scoped_rules(&self) -> impl Iterator<Item = &AccessRule> {
        let authored = self
            .extensions
            .as_ref()
            .is_some_and(|slots| slots.keys().any(|slot| slot.starts_with(V2_SURFACE)));
        self.rules
            .iter()
            .filter(move |rule| authored && rule.scopes_rows())
    }
}

#[must_use]
pub fn scope_conflict(policies: &[AccessIr]) -> Option<String> {
    let mut matched: BTreeMap<&str, (bool, &str)> = BTreeMap::new();
    for policy in policies {
        for (name, op) in policy.scoped_rules().flat_map(AccessRule::scope_matches) {
            let set = op == ResourceCompareOp::In;
            let (first, owner) = *matched
                .entry(name)
                .or_insert((set, policy.policy_id.as_str()));
            if first != set {
                return Some(format!(
                    "principal attribute {name:?} is matched as a single value and as a set, in {owner} and {}",
                    policy.policy_id
                ));
            }
        }
    }
    for (at, policy) in policies.iter().enumerate() {
        for rule in policy.scoped_rules() {
            for action in &rule.actions {
                for (from, other) in policies.iter().enumerate() {
                    if from != at && !is_read(action) {
                        continue;
                    }
                    for wide in &other.rules {
                        if wide.resource_type != rule.resource_type
                            || !wide.admits_action(action)
                            || !wide.admits_every_row()
                        {
                            continue;
                        }
                        if let Some(role) = rule.roles().find(|role| wide.admits_role(role)) {
                            return Some(format!(
                                "rule {} of {} scopes {action} on {} for role {role:?}, and rule {} of {} permits it on every record",
                                rule.rule_id,
                                policy.policy_id,
                                rule.resource_type.as_str(),
                                wide.rule_id,
                                other.policy_id
                            ));
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::scope_conflict;
    use crate::access::AccessIr;
    use serde_json::{Value, json};

    fn policy(id: &str, authored: bool, action: &str, conditions: &[Value]) -> AccessIr {
        let mut all_of = vec![json!({"role": {"anyOf": ["manager"]}})];
        all_of.extend_from_slice(conditions);
        let mut wire = json!({"accessVersion": "0.1", "policyId": id, "rules": [{
            "ruleId": "rule", "actions": [action], "resourceType": "floor.Expense",
            "scope": {"dimensions": ["org"]}, "allOf": all_of
        }]});
        if authored {
            wire["extensions"] = json!({"norn.v2/1.0.0": {}});
        }
        serde_json::from_value(wire).unwrap()
    }

    #[test]
    fn only_a_scoped_rule_of_the_typed_surface_can_conflict() {
        let compare = |op: &str, value: Value| json!({"resource": {"name": "company", "op": op, "value": value}});
        let own = compare("eq", json!({"principalAttribute": "company"}));
        let set = compare("in", json!({"principalAttribute": "company"}));
        let maker = compare("ne", json!({"principalAttribute": "subject_id"}));
        let fixed = compare("eq", json!("north"));
        for (scoped, authored, action, wide, conflicts) in [
            (&own, true, "norn.read", None, true),
            (&own, true, "norn.read", Some(&maker), true),
            (&own, true, "norn.read", Some(&fixed), false),
            (&fixed, true, "norn.read", None, true),
            (&own, false, "norn.read", None, false),
            (&own, true, "floor.approve", None, false),
        ] {
            let wide: Vec<Value> = wide.into_iter().cloned().collect();
            let policies = [
                policy("floor.desk", authored, action, std::slice::from_ref(scoped)),
                policy("floor.wide", false, action, &wide),
            ];
            assert_eq!(
                scope_conflict(&policies).is_some(),
                conflicts,
                "{policies:?}"
            );
        }
        let mixed = [
            policy("floor.desk", true, "norn.read", &[own]),
            policy("depot.yard", true, "norn.read", &[set]),
        ];
        assert!(scope_conflict(&mixed).is_some_and(|reason| reason.contains("as a set")));
    }
}
