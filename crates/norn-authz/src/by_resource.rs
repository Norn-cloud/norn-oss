use std::collections::HashMap;
use std::iter;

use cedar_policy::{
    EntityTypeName, Policy, PolicyId, PolicySet, PolicySetError, ResourceConstraint,
};

#[derive(Debug)]
pub(crate) struct ByResource {
    of_type: HashMap<EntityTypeName, PolicySet>,
    of_any: PolicySet,
}

impl ByResource {
    pub(crate) fn new(policies: &PolicySet) -> Result<Self, Box<PolicySetError>> {
        let mut typed: HashMap<EntityTypeName, Vec<Policy>> = HashMap::new();
        let mut untyped = Vec::new();
        for policy in policies.policies() {
            if let ResourceConstraint::Is(only) = policy.resource_constraint() {
                typed.entry(only).or_default().push(policy.clone());
            } else {
                untyped.push(policy.clone());
            }
        }
        let of_type = typed
            .into_iter()
            .map(|(only, own)| {
                PolicySet::from_policies(untyped.iter().cloned().chain(own))
                    .map(|set| (only, set))
                    .map_err(Box::new)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            of_type,
            of_any: PolicySet::from_policies(untyped).map_err(Box::new)?,
        })
    }

    #[cfg(test)]
    pub(crate) fn undivided(policies: &PolicySet) -> Self {
        Self {
            of_type: HashMap::new(),
            of_any: policies.clone(),
        }
    }

    pub(crate) fn applicable(&self, resource: &EntityTypeName) -> &PolicySet {
        self.of_type.get(resource).unwrap_or(&self.of_any)
    }

    pub(crate) fn policy(&self, id: &PolicyId) -> Option<&Policy> {
        let mut sets = iter::once(&self.of_any).chain(self.of_type.values());
        sets.find_map(|set| set.policy(id))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "every drawn policy is well formed")]
mod tests {
    use super::ByResource;
    use cedar_policy::{
        Authorizer, Context, Decision, Effect, Entities, EntityUid, PolicyId, PolicySet, Request,
        ResourceConstraint,
    };
    use norn_testkit::hegel::{Hegel, TestCase, generators as gs};
    use norn_testkit::{effective_cases, hegel_settings};
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    use std::str::FromStr;

    const TYPES: [&str; 4] = ["A", "B", "N::A", "Other"];
    const PEOPLE: [&str; 3] = ["ann", "ben", "cat"];
    const ACTIONS: [&str; 2] = ["read", "write"];

    fn pick<'a>(tc: &TestCase, from: &[&'a str]) -> &'a str {
        let last = from.len().saturating_sub(1);
        let at = gs::integers::<usize>().min_value(0).max_value(last);
        from.get(tc.draw(at)).copied().unwrap()
    }

    fn policy(tc: &TestCase, at: usize) -> String {
        let effect = pick(tc, &["permit", "forbid"]);
        let (ty, group) = (pick(tc, &TYPES), pick(tc, &TYPES));
        let who = match pick(tc, &["any", "one", "group"]) {
            "one" => format!("principal == Person::\"{}\"", pick(tc, &PEOPLE)),
            "group" => "principal in Team::\"staff\"".to_owned(),
            _ => "principal".to_owned(),
        };
        let action = match pick(tc, &["any", "one"]) {
            "one" => format!("action == Action::\"{}\"", pick(tc, &ACTIONS)),
            _ => "action".to_owned(),
        };
        let resource = match pick(tc, &["is", "is", "any", "eq", "in", "is in"]) {
            "is" => format!("resource is {ty}"),
            "eq" => format!("resource == {ty}::\"1\""),
            "in" => format!("resource in {group}::\"1\""),
            "is in" => format!("resource is {ty} in {group}::\"1\""),
            _ => "resource".to_owned(),
        };
        let when = pick(
            tc,
            &[
                "true",
                "false",
                "resource.open",
                "principal.missing == 1",
                "resource is A",
                "!(resource is B)",
                "context.late",
            ],
        );
        let unless = pick(
            tc,
            &[
                "",
                "",
                "unless { false }",
                "unless { resource.open }",
                "unless { resource is A }",
                "unless { principal.missing == 1 }",
                "unless { context.late }",
            ],
        );
        format!("@id(\"{at}\") {effect} ({who}, {action}, {resource}) when {{ {when} }} {unless};")
    }

    fn uid(ty: &str, id: &str) -> EntityUid {
        EntityUid::from_str(&format!("{ty}::\"{id}\"")).unwrap()
    }

    fn entities(tc: &TestCase) -> Entities {
        let mut all = vec![json!({"uid":{"type":"Team","id":"staff"},"attrs":{},"parents":[]})];
        for person in PEOPLE {
            let staff = tc.draw(gs::booleans());
            let parents = staff.then(|| json!({"type":"Team","id":"staff"}));
            all.push(json!({"uid":{"type":"Person","id":person},"attrs":{},
                "parents":parents.into_iter().collect::<Vec<_>>()}));
        }
        for ty in TYPES {
            let attrs = if tc.draw(gs::booleans()) {
                json!({"open":tc.draw(gs::booleans())})
            } else {
                json!({})
            };
            let inside = tc.draw(gs::booleans()) && ty != "Other";
            let parents = inside.then(|| json!({"type":"Other","id":"1"}));
            all.push(json!({"uid":{"type":ty,"id":"1"},"attrs":attrs,
                "parents":parents.into_iter().collect::<Vec<_>>()}));
        }
        Entities::from_json_value(json!(all), None).unwrap()
    }

    fn answer(
        request: &Request,
        policies: &PolicySet,
        entities: &Entities,
    ) -> (Decision, BTreeSet<PolicyId>, BTreeSet<String>) {
        let response = Authorizer::new().is_authorized(request, policies, entities);
        (
            response.decision(),
            response.diagnostics().reason().cloned().collect(),
            response
                .diagnostics()
                .errors()
                .map(ToString::to_string)
                .collect(),
        )
    }

    fn met(
        all: &PolicySet,
        applicable: &PolicySet,
        (_, reasons, errors): &(Decision, BTreeSet<PolicyId>, BTreeSet<String>),
    ) -> BTreeSet<&'static str> {
        let mut met = BTreeSet::new();
        for rule in all
            .policies()
            .filter(|rule| rule.effect() == Effect::Forbid)
        {
            let typed = matches!(rule.resource_constraint(), ResourceConstraint::Is(_));
            if typed && applicable.policy(rule.id()).is_none() {
                met.insert("another type is forbidden");
            }
            if reasons.contains(rule.id()) {
                met.insert(if typed {
                    "the asked type is forbidden"
                } else {
                    "any type is forbidden"
                });
            }
        }
        if !errors.is_empty() {
            met.insert("a rule ends in an error");
        }
        met
    }

    #[test]
    fn the_applicable_rules_answer_like_all_rules() {
        let mut cases = BTreeMap::from(
            [
                "another type is forbidden",
                "the asked type is forbidden",
                "any type is forbidden",
                "a rule ends in an error",
            ]
            .map(|kind| (kind, 0_u64)),
        );
        Hegel::new(|tc: TestCase| {
            let mut seen = BTreeSet::new();
            let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(9));
            let texts: Vec<String> = (0..count).map(|at| policy(&tc, at)).collect();
            let all = PolicySet::from_str(&texts.join("\n")).unwrap();
            let split = ByResource::new(&all).unwrap();
            let entities = entities(&tc);
            let late = tc.draw(gs::booleans());
            for ty in TYPES {
                for person in PEOPLE {
                    for action in ACTIONS {
                        let context = Context::from_json_value(json!({"late":late}), None).unwrap();
                        let resource = uid(ty, "1");
                        let applicable = split.applicable(resource.type_name());
                        let request = Request::new(
                            uid("Person", person),
                            uid("Action", action),
                            resource.clone(),
                            context,
                            None,
                        )
                        .unwrap();
                        let expected = answer(&request, &all, &entities);
                        assert_eq!(answer(&request, applicable, &entities), expected);
                        seen.extend(met(&all, applicable, &expected));
                    }
                }
            }
            for (kind, met) in &mut cases {
                *met = met.saturating_add(u64::from(seen.contains(kind)));
            }
        })
        .settings(hegel_settings(256))
        .run();
        let least = effective_cases(256) / 8;
        assert!(cases.values().all(|met| *met >= least), "{cases:?}");
    }
}
