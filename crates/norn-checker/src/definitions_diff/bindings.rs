//! Detect changes to previously selected composition providers.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{BusinessPackRoot, PackInstance, PackInstanceRef};
use serde_json::Value;

use super::{Narrowing, push_narrowing};

fn composition(payload: &Value) -> Option<Vec<PackInstance>> {
    match serde_json::from_value::<BusinessPackRoot>(payload.clone()).ok()? {
        BusinessPackRoot::Composition(root) => Some(root.instances.unwrap_or_default()),
        BusinessPackRoot::Ontology(_)
        | BusinessPackRoot::Link(_)
        | BusinessPackRoot::QuantityLedger(_) => None,
    }
}

fn by_identity(instances: Vec<PackInstance>) -> BTreeMap<String, PackInstance> {
    instances
        .into_iter()
        .map(|instance| (instance.instance_id.clone(), instance))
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

/// Report changes to explicit imports on composition instances retained by identity.
pub(super) fn diff(
    artifact_id: &str,
    previous_payload: &Value,
    candidate_payload: &Value,
    out: &mut Vec<Narrowing>,
) {
    let (Some(previous), Some(candidate)) = (
        composition(previous_payload).map(by_identity),
        composition(candidate_payload).map(by_identity),
    ) else {
        return;
    };

    for (instance_id, old_instance) in &previous {
        let Some(new_instance) = candidate.get(instance_id) else {
            continue;
        };
        let aliases = old_instance
            .imports
            .keys()
            .chain(new_instance.imports.keys())
            .collect::<BTreeSet<_>>();
        for alias in aliases {
            let old = old_instance.imports.get(alias);
            let new = new_instance.imports.get(alias);
            if old == new {
                continue;
            }
            let before = endpoint(old);
            let after = endpoint(new);
            push_narrowing(
                out,
                "composition_binding_changed",
                artifact_id,
                None,
                Some(alias.as_str()),
                vec![
                    instance_id.clone(),
                    alias.clone(),
                    before.clone(),
                    after.clone(),
                ],
                format!(
                    "accepted provider binding {instance_id}.{alias} changed from {before} to {after}; reconcile the selected capability and its effect contract"
                ),
            );
        }
    }
}
