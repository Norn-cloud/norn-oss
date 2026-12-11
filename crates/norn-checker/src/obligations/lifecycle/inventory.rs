//! Observations about direct, frozen-row transitions. These never discharge a
//! challenge. In particular a law can hold vacuously or an action can patch fields.
use super::{
    BUDGET, Context, LifecycleCheck, MAX_DOMAIN, MAX_ROWS, Reached, WORK, Work, check_one,
};
use crate::EffectiveCatalog;
use crate::grades::Grade;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Inventory {
    origin: String,
    revision: String,
    /// None means exploration did not finish, distinct from zero observed edges.
    transitions: BTreeMap<String, Option<Counts>>,
    laws: BTreeMap<String, Law>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Counts {
    accepted: usize,
    refused: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Law {
    member: String,
    revision: String,
    refusals: Option<usize>,
}

impl Reached<'_> {
    pub(super) fn attempt(&self, row: usize, id: &str) -> Value {
        let mut witness = self.run(row);
        let mut path = witness
            .get("run")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        path.push(id);
        let rendered = format!("{}.{} — {}", self.name, self.property, path.join(" → "));
        if let Some(fields) = witness.as_object_mut() {
            fields.insert("attempt".into(), json!(id));
            fields.insert("trace".into(), json!(rendered));
        }
        witness
    }

    pub(super) fn inventory(&self) -> Inventory {
        let mut inventory = Inventory::default();
        for (id, law) in &self.graph.inputs.laws {
            inventory.laws.insert(
                id.clone(),
                Law {
                    member: law.id.clone(),
                    revision: String::new(),
                    refusals: Some(0),
                },
            );
        }
        for transition in &self.graph.inputs.machine.lifecycle.transitions {
            inventory
                .transitions
                .insert(transition.id.as_str().to_owned(), Some(Counts::default()));
        }
        for edge in &self.graph.edges {
            if self.rows.contains_key(&edge.from)
                && let Some(Some(counts)) = inventory.transitions.get_mut(&edge.transition)
            {
                counts.accepted = counts.accepted.saturating_add(1);
            }
        }
        for edge in &self.graph.blocked {
            if self.rows.contains_key(&edge.from)
                && let Some(Some(counts)) = inventory.transitions.get_mut(&edge.transition)
            {
                counts.refused = counts.refused.saturating_add(1);
                for id in &edge.laws {
                    if let Some(law) = inventory.laws.get_mut(id) {
                        law.refusals = law.refusals.map(|n| n.saturating_add(1));
                    }
                }
            }
        }
        inventory
    }
}

impl LifecycleCheck {
    pub(super) fn inventory_json(&self) -> Value {
        let inventory = &self.inventory;
        let subject = (&self.object_type, &self.property);
        let transitions = inventory
            .transitions
            .iter()
            .map(|(id, counts)| {
                let result = match counts {
                    Some(c) if c.accepted > 0 => "witnessed",
                    Some(_) if self.grade == Grade::Proved => "unreachable",
                    _ => "unknown",
                };
                json!({
                    "id": ["lifecycle_transition_non_vacuity", subject, id],
                    "transition": id, "result": result,
                    "accepted": counts.as_ref().map(|c| c.accepted),
                    "refused": counts.as_ref().map(|c| c.refused),
                })
            })
            .collect::<Vec<_>>();
        let laws = inventory
            .laws
            .iter()
            .map(|(artifact, law)| {
                json!({
                    "id": ["lifecycle_postcondition", subject, artifact, law.member],
                    "artifactId": artifact, "revision": law.revision, "member": law.member,
                    "refused": law.refusals,
                })
            })
            .collect::<Vec<_>>();
        json!({
            "artifactId": inventory.origin, "revision": inventory.revision,
            "method": if self.fragment.is_some() { "exhaustive-finite" } else if self.rows > 0 { "sampled" } else { "unknown" },
            "scope": "one object, frozen fields, direct transitions only",
            "limits": {"exploration": BUDGET.to_json(), "maxRows": MAX_ROWS,
                       "maxDomain": MAX_DOMAIN, "defaultSharedWork": WORK},
            "transitions": transitions, "laws": laws,
        })
    }
}

#[must_use]
pub fn check_lifecycles_within(
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
    work: &mut Work,
) -> Vec<LifecycleCheck> {
    let catalog = EffectiveCatalog::from_artifacts_with_registry(pool, registry);
    let revisions: BTreeMap<_, _> = pool
        .iter()
        .map(|a| (a.artifact_id.as_str(), a.version.as_str()))
        .collect();
    let objects: BTreeMap<_, _> = catalog
        .by_artifact
        .iter()
        .filter_map(|(id, result)| {
            result
                .as_ref()
                .ok()
                .map(|object| (object.name.0.as_str(), (id, object)))
        })
        .filter(|(_, (_, object))| !object.lifecycles.is_empty())
        .collect();
    let bindings = super::super::law_bindings(pool);
    let mut by_subject = BTreeMap::<_, Vec<_>>::new();
    for (artifact, law) in bindings.iter().flatten() {
        by_subject
            .entry(law.subject.as_str())
            .or_default()
            .push((*artifact, law));
    }
    let mut checks = Vec::new();
    for (name, (id, object)) in objects {
        let applicable = object
            .lineage
            .iter()
            .map(|ty| ty.as_str())
            .chain(object.interfaces.iter().map(|ty| ty.as_str()))
            .filter_map(|subject| by_subject.get(subject))
            .flatten();
        for machine in &object.lifecycles {
            let property = machine.lifecycle.property.as_str();
            let mut check = if object.lifecycles.len() != 1 {
                LifecycleCheck::unknown(
                    name,
                    property,
                    "more than one lifecycle on the type is outside the derived profile".into(),
                )
            } else if let Ok(laws) = &bindings {
                check_one(
                    &Context {
                        pool,
                        registry,
                        catalog: &catalog,
                        object,
                        property,
                        laws,
                    },
                    work,
                )
            } else {
                LifecycleCheck::unknown(name, property, "a law payload does not decode".into())
            };
            let inventory = &mut check.inventory;
            inventory.origin.clone_from(id);
            inventory.revision = revisions
                .get(id.as_str())
                .copied()
                .unwrap_or_default()
                .into();
            for transition in &machine.lifecycle.transitions {
                inventory
                    .transitions
                    .entry(transition.id.as_str().to_owned())
                    .or_default();
            }
            for (artifact, law) in applicable.clone() {
                let entry = inventory
                    .laws
                    .entry(artifact.artifact_id.clone())
                    .or_insert_with(|| Law {
                        member: law.id.clone(),
                        revision: String::new(),
                        refusals: None,
                    });
                entry.revision.clone_from(&artifact.version);
            }
            checks.push(check);
        }
    }
    checks
}
