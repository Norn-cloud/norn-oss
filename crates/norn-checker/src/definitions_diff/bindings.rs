//! Detect changes to previously selected composition providers.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{BusinessPackRoot, PackInstance, PackInstanceRef};
use serde_json::Value;

use super::{Narrowing, push_narrowing};
use crate::entity_scopes::{ScopeKey, scope_key};

fn composition(payload: &Value) -> Option<Vec<PackInstance>> {
    match serde_json::from_value::<BusinessPackRoot>(payload.clone()).ok()? {
        BusinessPackRoot::Composition(root) => Some(root.instances.unwrap_or_default()),
        BusinessPackRoot::Ontology(_)
        | BusinessPackRoot::Link(_)
        | BusinessPackRoot::QuantityLedger(_) => None,
    }
}

fn imports(payload: &Value) -> BTreeMap<(ScopeKey, String), PackInstance> {
    composition(payload)
        .unwrap_or_default()
        .into_iter()
        .map(|instance| {
            (
                (scope_key(&instance.scope), instance.instance_id.clone()),
                instance,
            )
        })
        .collect()
}

fn endpoint(reference: Option<&PackInstanceRef>) -> String {
    reference.map_or_else(
        || "<unbound>".to_owned(),
        |reference| {
            format!(
                "{}@{}:{}#{}",
                reference.instance_id,
                reference.pack.artifact_id,
                reference.pack.version,
                reference.pack.sha256
            )
        },
    )
}

/// Match by the same scope and identity as admission. A new consumer has
/// no prior decision to revise. Removing a consumer retires all its imports.
pub(super) fn diff(
    artifact_id: &str,
    previous_payload: &Value,
    candidate_payload: &Value,
    out: &mut Vec<Narrowing>,
) {
    let candidate = imports(candidate_payload);
    let empty = BTreeMap::new();
    for (key, previous) in imports(previous_payload) {
        let next = candidate.get(&key);
        let changed = next.is_some_and(|instance| instance.pack != previous.pack);
        let current = next.map_or(&empty, |instance| &instance.imports);
        let (scope, instance_id) = key;
        let mut aliases: BTreeSet<_> = previous.imports.keys().collect();
        aliases.extend(current.keys());
        for alias in aliases {
            let old = previous.imports.get(alias);
            let new = current.get(alias);
            if old == new && !changed {
                continue;
            }
            let before = endpoint(old);
            let after = endpoint(new);
            let mut ids = vec![
                instance_id.clone(),
                alias.clone(),
                before.clone(),
                after.clone(),
            ];
            if changed {
                ids.push(endpoint(Some(&previous.reference())));
                ids.push(endpoint(next.map(PackInstance::reference).as_ref()));
            }
            push_narrowing(
                out,
                "composition_binding_changed",
                artifact_id,
                None,
                Some(alias.as_str()),
                ids,
                format!(
                    "accepted composition (consumer release changed: {changed}) for {instance_id}.{alias} in scope {scope:?} changed from {before} to {after}; reconcile the selected capability and its effect contract"
                ),
            );
        }
    }
}
