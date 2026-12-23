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
    pub fn names_subject(&self) -> bool {
        self.all_of
            .iter()
            .filter_map(principal_match)
            .any(|(name, _)| name == SUBJECT_OPERAND)
    }

    fn reads(&self) -> bool {
        self.actions.iter().any(|action| is_read(action))
    }

    #[must_use]
    pub fn scopes_rows(&self) -> bool {
        self.all_of.iter().any(|condition| {
            condition.reads_row()
                && (self.reads()
                    || principal_match(condition).is_none_or(|(_, op)| op != ResourceCompareOp::Ne))
        })
    }

    #[must_use]
    pub fn stays_within(&self, read: &Self) -> bool {
        read.scope_matches().next().is_some()
            && read
                .all_of
                .iter()
                .filter(|condition| condition.reads_row())
                .all(|condition| self.all_of.contains(condition))
    }

    fn confines(&self, authored: bool) -> bool {
        self.scope_matches().next().is_some()
            || (authored
                && self.reads()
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

    pub fn roles(&self) -> impl Iterator<Item = &str> {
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

    fn shared_role(&self, wide: &Self) -> Option<String> {
        let names_role = self
            .all_of
            .iter()
            .any(|condition| matches!(condition, AccessCondition::Role(_)));
        if names_role {
            return self
                .roles()
                .find(|role| wide.admits_role(role))
                .map(|role| format!("role {role:?}"));
        }
        Some("every role".to_owned())
    }

    fn admits_action(&self, action: &str) -> bool {
        self.actions
            .iter()
            .any(|named| named == action || (is_read(action) && is_read(named)))
    }
}

impl AccessIr {
    pub fn scoped_rules(&self) -> impl Iterator<Item = &AccessRule> {
        self.rules.iter().filter(|rule| rule.scopes_rows())
    }

    fn confining_rules(&self) -> impl Iterator<Item = &AccessRule> {
        let authored = self
            .extensions
            .as_ref()
            .is_some_and(|slots| slots.keys().any(|slot| slot.starts_with(V2_SURFACE)));
        self.rules
            .iter()
            .filter(move |rule| rule.confines(authored))
    }
}

#[must_use]
pub fn scope_conflicts(policies: &[AccessIr]) -> Vec<String> {
    let mut found = Vec::new();
    let mut matched: BTreeMap<&str, (bool, &str)> = BTreeMap::new();
    for policy in policies {
        for (name, op) in policy.confining_rules().flat_map(AccessRule::scope_matches) {
            let set = op == ResourceCompareOp::In;
            let (first, owner) = *matched
                .entry(name)
                .or_insert((set, policy.policy_id.as_str()));
            if first != set {
                found.push(format!(
                    "principal attribute {name:?} is matched as a single value and as a set, in {owner} and {}",
                    policy.policy_id
                ));
            }
        }
    }
    let templated = policies
        .iter()
        .find(|policy| !policy.generic_rules.is_empty());
    for (at, policy) in policies.iter().enumerate() {
        for rule in policy.confining_rules() {
            if let Some(other) = templated {
                found.push(format!(
                    "rule {} of {} scopes {}, and {} holds generic rules that no scope narrows",
                    rule.rule_id,
                    policy.policy_id,
                    rule.resource_type.as_str(),
                    other.policy_id
                ));
            }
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
                        if let Some(role) = rule.shared_role(wide) {
                            found.push(format!(
                                "rule {} of {} scopes {action} on {} for {role}, and rule {} of {} permits it on every record",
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
    found
}

#[cfg(test)]
mod tests {
    use super::scope_conflicts;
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
    fn a_wide_rule_beside_a_caller_match_conflicts_on_every_surface() {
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
            (&own, false, "norn.read", None, true),
            (&fixed, false, "norn.read", None, false),
            (&own, true, "floor.approve", None, false),
        ] {
            let wide: Vec<Value> = wide.into_iter().cloned().collect();
            let policies = [
                policy("floor.desk", authored, action, std::slice::from_ref(scoped)),
                policy("floor.wide", false, action, &wide),
            ];
            assert_eq!(
                scope_conflicts(&policies).len(),
                usize::from(conflicts),
                "{policies:?}"
            );
        }
        let mut open = policy("floor.desk", false, "norn.read", std::slice::from_ref(&own));
        open.rules[0].all_of.remove(0);
        let wide = policy("floor.wide", false, "norn.read", &[]);
        let names = |policies: &[AccessIr], part: &str| {
            let found = scope_conflicts(policies);
            matches!(&found[..], [only] if only.contains(part))
        };
        assert!(names(&[open, wide], "every role"));
        let mut templated = policy("floor.wide", false, "norn.read", std::slice::from_ref(&own));
        templated.generic_rules = serde_json::from_value(json!([{
            "ruleId": "any", "target": {"kind": "allAdmittedObjectTypes"},
            "actions": {"kind": "allAdmittedActions"}, "scope": {"dimensions": ["org"]},
            "allOf": [{"entitlement": {"kind": "none"}}]
        }]))
        .unwrap();
        assert!(names(&[templated], "generic"));
        let mixed = [
            policy("floor.desk", true, "norn.read", std::slice::from_ref(&own)),
            policy("depot.yard", true, "norn.read", &[set]),
        ];
        assert!(names(&mixed, "as a set"));
        let [desk, yard] = mixed;
        let all = scope_conflicts(&[
            desk,
            yard,
            policy("floor.wide", false, "norn.read", &[]),
            policy("floor.open", false, "norn.read", &[]),
        ]);
        assert_eq!(all.len(), 5, "{all:?}");
    }

    #[test]
    fn a_rule_scopes_rows_by_its_conditions_alone() {
        let compare = |op: &str, value: Value| json!({"resource": {"name": "company", "op": op, "value": value}});
        let own = |op: &str| compare(op, json!({"principalAttribute": "company"}));
        let rel = json!({"rel": {"from": "resource", "role": "owner"}});
        let conditions = [
            (vec![], false, false),
            (vec![own("eq")], true, true),
            (vec![own("in")], true, true),
            (vec![own("ne")], true, false),
            (vec![compare("eq", json!("north"))], true, true),
            (vec![compare("ne", json!("north"))], true, true),
            (vec![rel], true, true),
            (vec![own("ne"), compare("eq", json!("north"))], true, true),
        ];
        for (conditions, reads, acts) in &conditions {
            for authored in [false, true] {
                for (action, scopes) in [
                    ("norn.read", *reads),
                    ("norn.read.slice", *reads),
                    ("floor.approve", *acts),
                ] {
                    let policy = policy("floor.desk", authored, action, conditions);
                    let found = policy.scoped_rules().next().is_some();
                    assert_eq!(found, scopes, "{authored} {policy:?}");
                }
            }
        }
    }
}
