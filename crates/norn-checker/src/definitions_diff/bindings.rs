//! Detect changes to previously selected composition providers.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{BusinessPackRoot, PackInstance, PackInstanceRef};
use serde_json::Value;

use super::{Narrowing, push_narrowing};
use crate::entity_scopes::{ScopeKey, scope_key};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding<'a> {
    Unbound,
    Unique(&'a PackInstanceRef),
    Duplicate,
}

struct Consumer<'a> {
    instance: Option<&'a PackInstance>,
    imports: BTreeMap<String, Binding<'a>>,
}

impl<'a> Consumer<'a> {
    fn binding(&self, alias: &str) -> Binding<'a> {
        if self.instance.is_none() {
            Binding::Duplicate
        } else {
            self.imports.get(alias).copied().unwrap_or(Binding::Unbound)
        }
    }
}

fn composition(payload: &Value) -> Option<Vec<PackInstance>> {
    match serde_json::from_value::<BusinessPackRoot>(payload.clone()).ok()? {
        BusinessPackRoot::Composition(root) => Some(root.instances.unwrap_or_default()),
        BusinessPackRoot::Ontology(_)
        | BusinessPackRoot::Link(_)
        | BusinessPackRoot::QuantityLedger(_) => None,
    }
}

fn canonical_imports(instance: &PackInstance) -> BTreeMap<String, Binding<'_>> {
    let mut imports = BTreeMap::new();
    for (alias, target) in &instance.imports {
        imports
            .entry(norn_canonical::nfc(alias))
            .and_modify(|entry| *entry = Binding::Duplicate)
            .or_insert(Binding::Unique(target));
    }
    imports
}

fn consumers(instances: &[PackInstance]) -> BTreeMap<(ScopeKey, &str), Consumer<'_>> {
    let mut indexed = BTreeMap::new();
    for instance in instances {
        let key = (scope_key(&instance.scope), instance.instance_id.as_str());
        match indexed.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(Consumer {
                    instance: Some(instance),
                    imports: canonical_imports(instance),
                });
            }
            Entry::Occupied(mut slot) => {
                let consumer = slot.get_mut();
                consumer.instance = None;
                for binding in consumer.imports.values_mut() {
                    *binding = Binding::Duplicate;
                }
                for alias in instance.imports.keys() {
                    consumer
                        .imports
                        .insert(norn_canonical::nfc(alias), Binding::Duplicate);
                }
            }
        }
    }
    indexed
}

fn endpoint(reference: &PackInstanceRef) -> String {
    format!(
        "{}@{}:{}#{}",
        reference.instance_id,
        reference.pack.artifact_id,
        reference.pack.version,
        reference.pack.sha256
    )
}

fn binding_endpoint(binding: Binding<'_>) -> String {
    match binding {
        Binding::Unbound => "<unbound>".to_owned(),
        Binding::Unique(reference) => endpoint(reference),
        Binding::Duplicate => "<duplicate>".to_owned(),
    }
}

/// Match by the same scope, instance identity and NFC import aliases as
/// admission. A new consumer has no prior decision to revise. Removing a
/// consumer retires all its imports, and duplicate instances or colliding
/// aliases fail closed.
pub(super) fn diff(
    artifact_id: &str,
    previous_payload: &Value,
    candidate_payload: &Value,
    out: &mut Vec<Narrowing>,
) {
    let previous_instances = composition(previous_payload).unwrap_or_default();
    let candidate_instances = composition(candidate_payload).unwrap_or_default();
    let candidate = consumers(&candidate_instances);
    for (key, previous) in consumers(&previous_instances) {
        let next = candidate.get(&key);
        let releases = previous
            .instance
            .zip(next.and_then(|item| item.instance))
            .filter(|(before, after)| after.pack != before.pack);
        let changed = releases.is_some();
        let (scope, instance_id) = key;
        let mut aliases: BTreeSet<&str> = previous.imports.keys().map(String::as_str).collect();
        if let Some(current) = next {
            aliases.extend(current.imports.keys().map(String::as_str));
        }
        for alias in aliases {
            let old = previous.binding(alias);
            let new = next.map_or(Binding::Unbound, |current| current.binding(alias));
            if matches!(
                (old, new),
                (Binding::Unique(before), Binding::Unique(after)) if before == after
            ) && !changed
            {
                continue;
            }
            let before = binding_endpoint(old);
            let after = binding_endpoint(new);
            let mut ids = vec![
                instance_id.to_owned(),
                alias.to_owned(),
                before.clone(),
                after.clone(),
            ];
            if let Some((before_consumer, after_consumer)) = releases {
                ids.push(endpoint(&before_consumer.reference()));
                ids.push(endpoint(&after_consumer.reference()));
            }
            push_narrowing(
                out,
                "composition_binding_changed",
                artifact_id,
                None,
                Some(alias),
                ids,
                format!(
                    "accepted composition (consumer release changed: {changed}) for {instance_id}.{alias} in scope {scope:?} changed from {before} to {after}; reconcile the selected capability and its effect contract"
                ),
            );
        }
    }
}
