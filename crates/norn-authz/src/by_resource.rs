use std::collections::{HashMap, HashSet};
use std::iter;

use cedar_policy::{
    ActionConstraint, EntityTypeName, EntityUid, Policy, PolicyId, PolicySet, PolicySetError,
    ResourceConstraint, Schema,
};

const MAX_EXPANDED_ACTIONS: usize = 64;

#[derive(Debug)]
struct ByAction {
    of_action: HashMap<EntityUid, PolicySet>,
    of_any: PolicySet,
    unmatched: PolicySet,
}

impl ByAction {
    fn new(
        policies: impl IntoIterator<Item = Policy>,
        descendants: Option<&HashMap<EntityUid, Vec<EntityUid>>>,
    ) -> Result<Self, Box<PolicySetError>> {
        let mut specific: HashMap<EntityUid, Vec<Policy>> = HashMap::new();
        let mut wildcard = Vec::new();
        let mut dead = Vec::new();
        for policy in policies {
            match policy.action_constraint() {
                ActionConstraint::Any => wildcard.push(policy),
                ActionConstraint::Eq(uid) => specific.entry(uid).or_default().push(policy),
                ActionConstraint::In(uids) => {
                    if uids.is_empty() {
                        dead.push(policy);
                    } else if let Some(targets) =
                        descendants.and_then(|map| expand_action_targets(uids, map))
                    {
                        for target in targets {
                            specific.entry(target).or_default().push(policy.clone());
                        }
                    } else {
                        wildcard.push(policy);
                    }
                }
            }
        }
        let of_action = specific
            .into_iter()
            .map(|(action, own)| {
                PolicySet::from_policies(wildcard.iter().cloned().chain(own))
                    .map(|set| (action, set))
                    .map_err(Box::new)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            of_action,
            of_any: PolicySet::from_policies(wildcard).map_err(Box::new)?,
            unmatched: PolicySet::from_policies(dead).map_err(Box::new)?,
        })
    }

    #[cfg(test)]
    fn undivided(policies: &PolicySet) -> Self {
        Self {
            of_action: HashMap::new(),
            of_any: policies.clone(),
            unmatched: PolicySet::new(),
        }
    }

    fn applicable(&self, action: &EntityUid) -> &PolicySet {
        self.of_action.get(action).unwrap_or(&self.of_any)
    }

    fn policy(&self, id: &PolicyId) -> Option<&Policy> {
        iter::once(&self.of_any)
            .chain(iter::once(&self.unmatched))
            .chain(self.of_action.values())
            .find_map(|set| set.policy(id))
    }
}

fn expand_action_targets(
    uids: Vec<EntityUid>,
    descendants: &HashMap<EntityUid, Vec<EntityUid>>,
) -> Option<HashSet<EntityUid>> {
    let mut targets = HashSet::with_capacity(uids.len());
    for uid in uids {
        if let Some(children) = descendants.get(&uid) {
            for child in children {
                targets.insert(child.clone());
                if targets.len() > MAX_EXPANDED_ACTIONS {
                    return None;
                }
            }
        }
        targets.insert(uid);
        if targets.len() > MAX_EXPANDED_ACTIONS {
            return None;
        }
    }
    Some(targets)
}

fn action_descendants(schema: Option<&Schema>) -> Option<HashMap<EntityUid, Vec<EntityUid>>> {
    let schema = schema?;
    if schema.external_actions().next().is_some() {
        return None;
    }
    if schema.action_groups().next().is_none() {
        return Some(HashMap::new());
    }
    let action_entities = schema.action_entities().ok()?;
    let mut descendants: HashMap<EntityUid, Vec<EntityUid>> = HashMap::new();
    for entity in action_entities.iter() {
        let child = entity.uid();
        if let Some(ancestors) = action_entities.ancestors(&child) {
            for ancestor in ancestors {
                descendants
                    .entry(ancestor.clone())
                    .or_default()
                    .push(child.clone());
            }
        }
    }
    Some(descendants)
}

#[derive(Debug)]
pub(crate) struct ByResource {
    of_type: HashMap<EntityTypeName, ByAction>,
    of_any: ByAction,
}

impl ByResource {
    pub(crate) fn new(
        policies: &PolicySet,
        schema: Option<&Schema>,
    ) -> Result<Self, Box<PolicySetError>> {
        let descendants = action_descendants(schema);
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
                ByAction::new(untyped.iter().cloned().chain(own), descendants.as_ref())
                    .map(|bucket| (only, bucket))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            of_type,
            of_any: ByAction::new(untyped, descendants.as_ref())?,
        })
    }

    #[cfg(test)]
    pub(crate) fn undivided(policies: &PolicySet) -> Self {
        Self {
            of_type: HashMap::new(),
            of_any: ByAction::undivided(policies),
        }
    }

    pub(crate) fn applicable(&self, resource: &EntityTypeName, action: &EntityUid) -> &PolicySet {
        self.of_type
            .get(resource)
            .unwrap_or(&self.of_any)
            .applicable(action)
    }

    pub(crate) fn policy(&self, id: &PolicyId) -> Option<&Policy> {
        iter::once(&self.of_any)
            .chain(self.of_type.values())
            .find_map(|bucket| bucket.policy(id))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "every drawn policy is well formed")]
mod tests {
    use super::{ByResource, MAX_EXPANDED_ACTIONS};
    use cedar_policy::{
        ActionConstraint, Authorizer, Context, Decision, Effect, Entities, EntityUid, PolicyId,
        PolicySet, Request, ResourceConstraint, Schema,
    };
    use norn_testkit::hegel::{Hegel, TestCase, generators as gs};
    use norn_testkit::{effective_cases, hegel_settings};
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    use std::str::FromStr;

    const TYPES: [&str; 4] = ["M::A", "B", "N::A", "Other"];
    const PEOPLE: [&str; 3] = ["ann", "ben", "cat"];
    const ACTIONS: [&str; 4] = ["read", "write", "delete", "audit"];
    const ACTION_TARGETS: [&str; 6] = ["read", "write", "delete", "audit", "WriteGroup", "All"];

    const HIERARCHY_SCHEMA: &str = r#"
entity Team;
entity Person in [Team];
entity Other = { open?: Bool };
entity B in [Other] = { open?: Bool };
namespace M {
  entity A in [Other] = { open?: Bool };
}
namespace N {
  entity A in [Other] = { open?: Bool };
}
action "All";
action "WriteGroup" in [Action::"All"];
action "read" in [Action::"All"] appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
action "write" in [Action::"WriteGroup"] appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
action "delete" in [Action::"WriteGroup"] appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
action "audit" appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
"#;

    const FLAT_SCHEMA: &str = r#"
entity Team;
entity Person in [Team];
entity Other = { open?: Bool };
entity B in [Other] = { open?: Bool };
namespace M {
  entity A in [Other] = { open?: Bool };
}
namespace N {
  entity A in [Other] = { open?: Bool };
}
action "All";
action "WriteGroup";
action "read" appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
action "write" appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
action "delete" appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
action "audit" appliesTo {
  principal: [Person],
  resource: [M::A, B, N::A, Other],
  context: { late: Bool }
};
"#;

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
        let action = match pick(
            tc,
            &[
                "any", "eq", "in_one", "in_two", "in_group", "in_all", "in_empty",
            ],
        ) {
            "eq" => format!("action == Action::\"{}\"", pick(tc, &ACTION_TARGETS)),
            "in_one" => format!("action in [Action::\"{}\"]", pick(tc, &ACTIONS)),
            "in_two" => format!(
                "action in [Action::\"{}\", Action::\"{}\"]",
                pick(tc, &ACTIONS),
                pick(tc, &ACTION_TARGETS),
            ),
            "in_group" => "action in [Action::\"WriteGroup\"]".to_owned(),
            "in_all" => "action in [Action::\"All\"]".to_owned(),
            "in_empty" => "action in []".to_owned(),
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
                "resource is M::A",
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
                "unless { resource is M::A }",
                "unless { principal.missing == 1 }",
                "unless { context.late }",
            ],
        );
        format!("@id(\"{at}\") {effect} ({who}, {action}, {resource}) when {{ {when} }} {unless};")
    }

    fn uid(ty: &str, id: &str) -> EntityUid {
        EntityUid::from_str(&format!("{ty}::\"{id}\"")).unwrap()
    }

    fn entities_json(tc: &TestCase) -> serde_json::Value {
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
        json!(all)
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
        resource_type: &cedar_policy::EntityTypeName,
        action: &EntityUid,
        (_, reasons, errors): &(Decision, BTreeSet<PolicyId>, BTreeSet<String>),
    ) -> BTreeSet<&'static str> {
        let mut met = BTreeSet::new();
        for rule in all.policies() {
            if reasons.contains(rule.id())
                && matches!(rule.action_constraint(), ActionConstraint::In(uids) if !uids.contains(action))
            {
                met.insert("group action determines decision");
            }
            if rule.effect() != Effect::Forbid {
                continue;
            }
            let resource_constraint = rule.resource_constraint();
            let typed = matches!(resource_constraint, ResourceConstraint::Is(_));
            if let ResourceConstraint::Is(ref only) = resource_constraint
                && applicable.policy(rule.id()).is_none()
            {
                if only == resource_type {
                    met.insert("another action is forbidden");
                } else {
                    met.insert("another type is forbidden");
                }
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

    fn assert_policies_present(all: &PolicySet, splits: &[&ByResource]) {
        for rule in all.policies() {
            for split in splits {
                assert_eq!(
                    split.policy(rule.id()).map(ToString::to_string),
                    Some(rule.to_string())
                );
            }
        }
    }

    #[test]
    fn the_applicable_rules_answer_like_all_rules() {
        let hierarchy_schema = Schema::from_str(HIERARCHY_SCHEMA).unwrap();
        let flat_schema = Schema::from_str(FLAT_SCHEMA).unwrap();
        let mut cases = BTreeMap::from(
            [
                "another type is forbidden",
                "another action is forbidden",
                "the asked type is forbidden",
                "any type is forbidden",
                "group action determines decision",
                "a rule ends in an error",
            ]
            .map(|kind| (kind, 0_u64)),
        );
        Hegel::new(|tc: TestCase| {
            let mut seen = BTreeSet::new();
            let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(9));
            let texts: Vec<String> = (0..count).map(|at| policy(&tc, at)).collect();
            let all = PolicySet::from_str(&texts.join("\n")).unwrap();
            let split_hierarchy = ByResource::new(&all, Some(&hierarchy_schema)).unwrap();
            let split_flat = ByResource::new(&all, Some(&flat_schema)).unwrap();
            let split_schemaless = ByResource::new(&all, None).unwrap();
            assert_policies_present(&all, &[&split_hierarchy, &split_flat, &split_schemaless]);
            let raw_entities = entities_json(&tc);
            let hierarchy_entities =
                Entities::from_json_value(raw_entities.clone(), Some(&hierarchy_schema)).unwrap();
            let flat_entities =
                Entities::from_json_value(raw_entities, Some(&flat_schema)).unwrap();
            let late = tc.draw(gs::booleans());
            for ty in TYPES {
                for person in PEOPLE {
                    for action in ACTIONS {
                        let resource = uid(ty, "1");
                        let action_uid = uid("Action", action);
                        let context = Context::from_json_value(json!({"late":late}), None).unwrap();
                        let request = Request::new(
                            uid("Person", person),
                            action_uid.clone(),
                            resource.clone(),
                            context.clone(),
                            Some(&hierarchy_schema),
                        )
                        .unwrap();
                        let applicable =
                            split_hierarchy.applicable(resource.type_name(), &action_uid);
                        let expected = answer(&request, &all, &hierarchy_entities);
                        assert_eq!(answer(&request, applicable, &hierarchy_entities), expected);
                        assert_eq!(
                            answer(
                                &request,
                                split_schemaless.applicable(resource.type_name(), &action_uid),
                                &hierarchy_entities,
                            ),
                            expected
                        );
                        seen.extend(met(
                            &all,
                            applicable,
                            resource.type_name(),
                            &action_uid,
                            &expected,
                        ));
                        let flat_request = Request::new(
                            uid("Person", person),
                            action_uid.clone(),
                            resource.clone(),
                            context,
                            Some(&flat_schema),
                        )
                        .unwrap();
                        let expected_flat = answer(&flat_request, &all, &flat_entities);
                        assert_eq!(
                            answer(
                                &flat_request,
                                split_flat.applicable(resource.type_name(), &action_uid),
                                &flat_entities,
                            ),
                            expected_flat
                        );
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

    #[test]
    fn wide_action_groups_fall_back_soundly_beyond_fanout_cap() {
        use std::fmt::Write;

        let count = MAX_EXPANDED_ACTIONS.saturating_add(6);
        let mut schema_src = String::from(
            "entity Person;\nentity Doc;\naction \"Wide\";\naction \"Outside\" appliesTo { principal: [Person], resource: [Doc] };\n",
        );
        for idx in 0..count {
            writeln!(
                schema_src,
                "action \"a{idx}\" in [Action::\"Wide\"] appliesTo {{ principal: [Person], resource: [Doc] }};"
            )
            .unwrap();
        }
        let schema = Schema::from_str(&schema_src).unwrap();
        let all = PolicySet::from_str(
            "@id(\"wide\") permit (principal, action in [Action::\"Wide\"], resource is Doc);\n\
             @id(\"forbid_odd\") forbid (principal, action == Action::\"a1\", resource is Doc);\n\
             @id(\"outside\") permit (principal, action == Action::\"Outside\", resource is Doc);",
        )
        .unwrap();
        let split = ByResource::new(&all, Some(&schema)).unwrap();
        for rule in all.policies() {
            assert!(split.policy(rule.id()).is_some());
        }
        let entities = Entities::from_json_value(
            json!([
                {"uid":{"type":"Person","id":"p1"},"attrs":{},"parents":[]},
                {"uid":{"type":"Doc","id":"d1"},"attrs":{},"parents":[]}
            ]),
            Some(&schema),
        )
        .unwrap();
        let domain: Vec<String> = (0..count)
            .map(|idx| format!("a{idx}"))
            .chain(std::iter::once("Outside".to_owned()))
            .collect();
        crate::check_property(domain, |name| {
            let resource = uid("Doc", "d1");
            let action = uid("Action", &name);
            let request = Request::new(
                uid("Person", "p1"),
                action.clone(),
                resource.clone(),
                Context::empty(),
                Some(&schema),
            )
            .unwrap();
            let expected = answer(&request, &all, &entities);
            let actual = answer(
                &request,
                split.applicable(resource.type_name(), &action),
                &entities,
            );
            assert_eq!(actual, expected, "{name}");
        });
    }
}
