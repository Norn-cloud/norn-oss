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

pub(super) struct Policies(BTreeMap<String, Option<(CellScope, Vec<AccessRule>)>>);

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
            for condition in &rule.all_of {
                let AccessCondition::Marking(markings) = condition else {
                    continue;
                };
                for id in &markings.any_of {
                    if !rule.all_of.iter().all(|c|!matches!(c,AccessCondition::Marking(filter) if !filter.any_of.contains(id))){
                        continue;
                    }
                    if contains(rule, REVEAL_ACTION) {
                        selected.reveal.insert(id.as_str().to_owned());
                    }
                    if contains(rule, DECLASSIFY_ACTION) {
                        selected.declassify.insert(id.as_str().to_owned());
                    }
                }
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

    fn decode(envelope: &Value, id: &str) -> Option<(CellScope, Vec<AccessRule>)> {
        if envelope.get("kind")?.as_str()? != "policy"
            || envelope.get("artifactId")?.as_str()? != format!("{id}.policy")
        {
            return None;
        }
        let scope = serde_json::from_value(envelope.get("scope")?.clone()).ok()?;
        let policy = serde_json::from_value::<AccessIr>(envelope.get("payload")?.clone()).ok()?;
        Some((scope, policy.rules))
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
        let (bound, rules) = self
            .0
            .get(id)
            .and_then(Option::as_ref)
            .ok_or_else(read_denied)?;
        let caller = authorizer
            .verified_principal(actor)
            .ok_or_else(read_denied)?;
        if scope != bound || actor != caller.subject {
            return Err(read_denied());
        }
        Selected::from_rules(rules, &caller.roles, &view.from.0).map(Some)
    }
}
