use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::claims::{ActionContractV2, BindingMode};
use crate::{ObjectTypeName, PropertyId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewMapping {
    pub subject_type: ObjectTypeName,
    pub graph_property: PropertyId,
    pub keys: BTreeMap<String, KeySource>,
    pub inputs: BTreeMap<String, PropertyId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub confirmations: BTreeMap<PropertyId, Confirmation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum KeySource {
    Subject,
    Predicate(PropertyId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Confirmation {
    pub binding: String,
    pub digest_property: PropertyId,
}

impl ReviewMapping {
    pub fn validate_effects(action: &serde_json::Value) -> Result<(), String> {
        for name in [
            "confidentialOutcome",
            "linkWrites",
            "transfers",
            "commands",
            "timers",
            "acceptReceipt",
            "ownedRows",
        ] {
            if action.get(name).is_some() {
                return Err(format!("review does not support {name}"));
            }
        }
        Ok(())
    }

    pub fn validate<'a>(
        &self,
        contract: &ActionContractV2,
        inputs: impl Iterator<Item = &'a String>,
        text_property: impl Fn(&ObjectTypeName, &PropertyId) -> bool,
    ) -> Result<(), String> {
        if !text_property(&self.subject_type, &self.graph_property) {
            return Err("the evidence graph must name a declared text property".into());
        }
        if contract.bindings.iter().any(|b| b.mode != BindingMode::Pin) {
            return Err("review requires pinned bindings".into());
        }
        let existing: BTreeMap<_, _> = contract
            .bindings
            .iter()
            .map(|b| (&b.name, &b.object_type))
            .collect();
        if existing.is_empty() || existing.values().any(|ty| **ty == self.subject_type) {
            return Err(
                "review requires an existing binding independent of the evidence type".into(),
            );
        }
        let names: BTreeSet<_> = contract.bindings.iter().map(|b| &b.name).collect();
        if names.len() != contract.bindings.len()
            || !names.into_iter().eq(self.keys.keys())
            || inputs
                .collect::<BTreeSet<_>>()
                .into_iter()
                .ne(self.inputs.keys())
        {
            return Err("map each action binding and input exactly once".into());
        }
        for (predicate, confirmation) in &self.confirmations {
            let Some(ty) = existing.get(&confirmation.binding) else {
                return Err("confirmation must reference an existing bound object".into());
            };
            if predicate.as_str().trim().is_empty()
                || !text_property(ty, &confirmation.digest_property)
            {
                return Err("confirmation requires a predicate and a text digest property".into());
            }
        }
        if self.inputs.values().any(|id| id.as_str().trim().is_empty())
            || self
                .keys
                .values()
                .any(|key| matches!(key, KeySource::Predicate(id) if id.as_str().trim().is_empty()))
        {
            return Err("review predicates cannot be blank".into());
        }
        Ok(())
    }
}
