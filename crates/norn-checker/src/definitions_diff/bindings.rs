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

#[cfg(test)]
#[test]
fn nfc_aliases_preserve_changes_and_fail_closed_on_duplicates() {
    use serde_json::json;

    const COMPOSED: &str = "r\u{00e9}serve";
    const DECOMPOSED: &str = "re\u{0301}serve";
    const CONSUMER_COMPOSED: &str = "o:\u{00e9}";
    const CONSUMER_DECOMPOSED: &str = "o:e\u{0301}";

    let provider = |id: &str, sha: &str| {
        json!({
            "instanceId": id,
            "pack": {"artifactId": "l", "version": "1", "sha256": sha},
        })
    };
    let (first, second) = (provider("p1", "1"), provider("p2", "2"));
    let consumer = |id: &str, sha: &str, imports: &[(&str, &Value)]| {
        let imports: BTreeMap<&str, &Value> = imports.iter().copied().collect();
        json!({
            "instanceId": id,
            "scope": {},
            "pack": {"artifactId": "o", "version": "1", "sha256": sha},
            "imports": imports,
            "instances": [],
        })
    };
    let pack = |instances: Vec<Value>| {
        json!({
            "packId": "p",
            "packVersion": "1",
            "artifacts": [],
            "instances": instances,
        })
    };
    let single = |sha: &str, imports: &[(&str, &Value)]| {
        pack(vec![consumer(CONSUMER_COMPOSED, sha, imports)])
    };

    let composed = single("a", &[(COMPOSED, &first)]);
    let decomposed = single("a", &[(DECOMPOSED, &first)]);
    let rebound = single("a", &[(DECOMPOSED, &second)]);
    let upgraded = single("b", &[(DECOMPOSED, &first)]);
    let dup_same = single("a", &[(COMPOSED, &first), (DECOMPOSED, &first)]);
    let unbound = single("a", &[]);
    let dup_mixed = single("a", &[(COMPOSED, &first), (DECOMPOSED, &second)]);
    let dup_consumer = pack(vec![
        consumer(CONSUMER_DECOMPOSED, "a", &[(COMPOSED, &second)]),
        consumer(CONSUMER_COMPOSED, "a", &[(COMPOSED, &first)]),
    ]);

    let cases: [(&Value, &Value, &[&str]); 8] = [
        (&composed, &decomposed, &[]),
        (&decomposed, &composed, &[]),
        (&composed, &rebound, &["p1@l:1#1", "p2@l:1#2"]),
        (
            &composed,
            &upgraded,
            &[
                "p1@l:1#1",
                "p1@l:1#1",
                "o:\u{00e9}@o:1#a",
                "o:\u{00e9}@o:1#b",
            ],
        ),
        (&composed, &dup_same, &["p1@l:1#1", "<duplicate>"]),
        (&unbound, &dup_mixed, &["<unbound>", "<duplicate>"]),
        (&dup_mixed, &dup_mixed, &["<duplicate>", "<duplicate>"]),
        (&composed, &dup_consumer, &["p1@l:1#1", "<duplicate>"]),
    ];

    let mut out = Vec::new();
    for (previous, candidate, tail) in cases {
        diff("p", previous, candidate, &mut out);
        let got: Vec<_> = out
            .iter()
            .map(|n| {
                let ids: Vec<&str> = n.ids.iter().map(String::as_str).collect();
                (
                    n.kind.as_str(),
                    n.artifact_id.as_str(),
                    n.property.as_deref(),
                    ids,
                )
            })
            .collect();
        let expected = (!tail.is_empty()).then(|| {
            let mut ids = vec![CONSUMER_COMPOSED, COMPOSED];
            ids.extend_from_slice(tail);
            ("composition_binding_changed", "p", Some(COMPOSED), ids)
        });
        assert_eq!(got, expected.into_iter().collect::<Vec<_>>());
        out.clear();
    }
}
