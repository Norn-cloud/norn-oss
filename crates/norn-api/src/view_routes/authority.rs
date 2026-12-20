use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{
    AccessCondition, AccessIr, AccessRule, DECLASSIFY_ACTION, MARKING_RESOURCE_TYPE, READ_ACTION,
    REVEAL_ACTION, ScopeDimension,
};
use norn_ir::v2::view::ViewIrV2;
use serde_json::Value;

use crate::authz::{Authorizer, read_denied};
use crate::refusal::Refusal;
use crate::scope::CellScope;

struct Policy {
    scope: norn_ir::ScopeRef,
    rules: Vec<AccessRule>,
}

impl Policy {
    fn applies_in(&self, cell: &CellScope) -> bool {
        norn_checker::scope_conflict(&cell.as_scope_ref(), &self.scope).is_none()
    }
}

pub(super) struct Policies(BTreeMap<String, Option<Policy>>);

#[derive(Default)]
pub(super) struct Selected {
    pub(super) reveal: BTreeSet<String>,
    pub(super) declassify: BTreeSet<String>,
}

fn matches_roles(rule: &AccessRule, roles: &[String], marking: bool) -> bool {
    let dimensions = &rule.scope.dimensions;
    dimensions.contains(&ScopeDimension::Org)
        && dimensions
            .iter()
            .all(|d| matches!(d, ScopeDimension::Org | ScopeDimension::Environment))
        && rule
            .all_of
            .iter()
            .any(|c| matches!(c, AccessCondition::Role(_)))
        && rule.all_of.iter().all(|c| match c {
            AccessCondition::Role(grant) => grant.any_of.iter().any(|role| roles.contains(role)),
            AccessCondition::Marking(_) => marking,
            AccessCondition::Resource(_)
            | AccessCondition::Rel(_)
            | AccessCondition::Context(_)
            | AccessCondition::Entitlement(_) => false,
        })
}

fn contains(rule: &AccessRule, action: &str) -> bool {
    rule.actions.iter().any(|id| id == action)
}

impl Selected {
    fn from_rules(rules: &[AccessRule], roles: &[String], source: &str) -> Result<Self, Refusal> {
        if !rules.iter().any(|r| {
            r.resource_type.as_str() == source
                && contains(r, READ_ACTION)
                && matches_roles(r, roles, false)
        }) {
            return Err(read_denied());
        }
        let mut selected = Self::default();
        for rule in rules.iter().filter(|r| {
            r.resource_type.as_str() == MARKING_RESOURCE_TYPE && matches_roles(r, roles, true)
        }) {
            let mut filters = rule.all_of.iter().filter_map(|condition| match condition {
                AccessCondition::Marking(grant) => Some(&grant.any_of),
                _ => None,
            });
            let Some(first) = filters.next() else {
                continue;
            };
            let mut ids = first
                .iter()
                .map(norn_ir::MarkingId::as_str)
                .collect::<BTreeSet<_>>();
            for rest in filters {
                let allowed = rest
                    .iter()
                    .map(norn_ir::MarkingId::as_str)
                    .collect::<BTreeSet<_>>();
                ids.retain(|id| allowed.contains(id));
            }
            if contains(rule, REVEAL_ACTION) {
                selected
                    .reveal
                    .extend(ids.iter().copied().map(str::to_owned));
            }
            if contains(rule, DECLASSIFY_ACTION) {
                selected
                    .declassify
                    .extend(ids.into_iter().map(str::to_owned));
            }
        }
        Ok(selected)
    }
}

impl Policies {
    pub(super) fn from_envelopes(envelopes: &[Value], views: &BTreeMap<String, ViewIrV2>) -> Self {
        let needed: BTreeSet<&str> = views
            .values()
            .filter_map(|view| view.access.as_deref())
            .collect();
        let mut selected = BTreeMap::new();
        for envelope in envelopes {
            let Some(id) = envelope
                .pointer("/payload/policyId")
                .and_then(Value::as_str)
            else {
                continue;
            };
            if !BTreeSet::contains(&needed, id) {
                continue;
            }
            let entry = Self::decode(envelope, id);
            selected
                .entry(id.to_owned())
                .and_modify(|stored| *stored = None)
                .or_insert(entry);
        }
        Self(selected)
    }

    fn decode(envelope: &Value, id: &str) -> Option<Policy> {
        if envelope.get("kind")?.as_str()? != "policy"
            || envelope.get("artifactId")?.as_str()? != format!("{id}.policy")
        {
            return None;
        }
        let scope = envelope.get("scope")?;
        if !scope.as_object()?.keys().all(|key| {
            matches!(
                key.as_str(),
                "orgId" | "environmentId" | "workspaceId" | "tenantId" | "businessUnitId"
            )
        }) {
            return None;
        }
        let scope = serde_json::from_value(scope.clone()).ok()?;
        let policy = serde_json::from_value::<AccessIr>(envelope.get("payload")?.clone()).ok()?;
        Some(Policy {
            scope,
            rules: policy.rules,
        })
    }

    pub(super) fn select(
        &self,
        view: &ViewIrV2,
        scope: &CellScope,
        authorizer: &dyn Authorizer,
        actor: &str,
    ) -> Result<Option<Selected>, Refusal> {
        let Some(id) = &view.access else {
            return Ok(None);
        };
        let bound = self
            .0
            .get(id)
            .and_then(Option::as_ref)
            .ok_or_else(read_denied)?;
        let caller = authorizer
            .verified_principal(actor)
            .ok_or_else(read_denied)?;
        if !bound.applies_in(scope) || actor != caller.subject {
            return Err(read_denied());
        }
        Selected::from_rules(&bound.rules, &caller.roles, &view.from.0).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::{AccessRule, Policies, Selected};
    use serde_json::json;

    #[test]
    fn installed_scope_must_cover_the_current_cell() {
        let cell = crate::scope::demo_scope();
        let allows = |scope: serde_json::Value| {
            let envelope = json!({
                "kind":"policy","artifactId":"ledger.read.policy","scope":scope,
                "payload":{"accessVersion":"0.1","policyId":"ledger.read","rules":[]}
            });
            Policies::decode(&envelope, "ledger.read")
                .is_some_and(|policy| policy.applies_in(&cell))
        };
        for scope in [
            json!({}),
            json!({"orgId":"org_demo"}),
            json!({"orgId":"org_demo","environmentId":"dev","tenantId":null}),
        ] {
            assert!(allows(scope));
        }
        for scope in [
            json!({"orgId":"other"}),
            json!({"environmentId":"other"}),
            json!({"workspaceId":"test"}),
            json!({"tenantId":"private"}),
            json!({"businessUnitId":"region"}),
            json!({"unknownDimension":"field"}),
        ] {
            assert!(!allows(scope));
        }
    }

    #[test]
    fn only_a_scoped_read_of_the_views_own_source_matches() -> Result<(), serde_json::Error> {
        let read = json!({
            "ruleId":"read_Entry","resourceType":"ledger.Entry","actions":["norn.read"],
            "scope":{"dimensions":["org","environment"]},
            "allOf":[{"role":{"anyOf":["clerk","manager"]}},{"role":{"anyOf":["reviewer"]}}]
        });
        let rules: Vec<AccessRule> = serde_json::from_value(json!([read]))?;
        let roles = ["clerk".to_owned(), "reviewer".to_owned()];
        assert!(Selected::from_rules(&rules, &roles, "ledger.Entry").is_ok());
        assert!(Selected::from_rules(&rules, &roles, "ledger.Account").is_err());
        assert!(Selected::from_rules(&rules, &["clerk".to_owned()], "ledger.Entry").is_err());
        for (field, value) in [
            ("actions", json!(["ledger.post", "norn.read.slice"])),
            ("scope", json!({"dimensions":["org","workspace"]})),
            ("allOf", json!([])),
            (
                "allOf",
                json!([{"role":{"anyOf":["clerk"]}},{"marking":{"anyOf":["ledger.private"]}}]),
            ),
        ] {
            let mut other = read.clone();
            other[field] = value;
            let rule = serde_json::from_value(other)?;
            assert!(Selected::from_rules(&[rule], &roles, "ledger.Entry").is_err());
        }
        Ok(())
    }

    #[test]
    fn multiple_marking_conditions_are_intersected_by_purpose() -> Result<(), serde_json::Error> {
        let rules: Vec<AccessRule> = serde_json::from_value(json!([
            {"ruleId":"read","resourceType":"ledger.Entry","actions":["norn.read"],
            "scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["clerk"]}}]},
            {"ruleId":"clear","resourceType":"norn.Marking","actions":["norn.reveal"],
            "scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["clerk"]}},
            {"marking":{"anyOf":["ledger.totals","ledger.items"]}},{"marking":{"anyOf":["ledger.items","ledger.names"]}}]},
            {"ruleId":"publish","resourceType":"norn.Marking","actions":["norn.declassify"],
            "scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["clerk"]}},{"marking":{"anyOf":["ledger.totals"]}}]},
        ]))?;
        let selected = Selected::from_rules(&rules, &["clerk".to_owned()], "ledger.Entry");
        assert!(
            selected.is_ok_and(|s| s.reveal == ["ledger.items".to_owned()].into()
                && s.declassify == ["ledger.totals".to_owned()].into())
        );
        Ok(())
    }
}
