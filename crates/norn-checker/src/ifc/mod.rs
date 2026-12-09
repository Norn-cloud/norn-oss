//! Classification lattice and static information-flow analysis.

mod action;
mod analysis;
mod declassify;
mod flow;
mod label;
pub mod totality;
pub mod v2;

pub use declassify::{DECLASSIFICATION_SLOT, DeclassificationContract, DeclassificationRule};
pub use label::{ClassificationLabel, ClassificationLevel};

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::{AccessCondition, AccessIr, AccessRule, PolicyRoot};
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload};

use crate::Diagnostic;
use crate::entity_instance::EffectiveObjectType;
use crate::entity_scopes::ScopedViews;

/// Static index of `norn.reveal` and `AccessIr` action-grant rules across the
/// active artifact set, used to determine whether every role permitted to
/// invoke an action holds `norn.reveal` for every marking read by its `PC`.
pub(super) struct ClearanceIndex {
    unconditional_reveals: BTreeSet<String>,
    role_reveals: BTreeMap<String, BTreeSet<String>>,
    access_policies: BTreeMap<String, AccessIr>,
}

impl ClearanceIndex {
    fn build(base: &[ArtifactEnvelope], candidates: &[ArtifactEnvelope]) -> Self {
        let candidate_ids: BTreeSet<&str> = candidates
            .iter()
            .map(|artifact| artifact.artifact_id.as_str())
            .collect();
        let is_candidate = |id: &str| candidate_ids.contains(id);
        let effective: Vec<ArtifactEnvelope> = base
            .iter()
            .filter(|artifact| !is_candidate(artifact.artifact_id.as_str()))
            .chain(candidates.iter())
            .filter(|artifact| artifact.kind() == ArtifactKind::Policy)
            .cloned()
            .collect();
        let mut index = Self {
            unconditional_reveals: BTreeSet::new(),
            role_reveals: BTreeMap::new(),
            access_policies: BTreeMap::new(),
        };
        for artifact in &effective {
            if let Ok(PolicyRoot::Access(access)) = artifact.payload.to_json_value().decode() {
                index
                    .access_policies
                    .insert(artifact.artifact_id.clone(), access);
            }
            if let Ok(rules) = norn_ir::access::decode_policy_reveal_rules(artifact) {
                for rule in rules {
                    index.record_reveal_rule(&rule);
                }
            }
        }
        index
    }

    fn record_reveal_rule(&mut self, rule: &AccessRule) {
        let mut role_clauses: Vec<BTreeSet<String>> = Vec::new();
        let mut marking_clauses: Vec<BTreeSet<String>> = Vec::new();
        for condition in &rule.all_of {
            match condition {
                AccessCondition::Role(role_cond) => {
                    role_clauses.push(role_cond.any_of.iter().cloned().collect());
                }
                AccessCondition::Marking(marking) => {
                    marking_clauses.push(
                        marking
                            .any_of
                            .iter()
                            .map(|id| id.as_str().to_owned())
                            .collect(),
                    );
                }
                AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Entitlement(_) => return,
            }
        }
        let Some(revealed) = intersect_clauses(marking_clauses) else {
            return;
        };
        if revealed.is_empty() {
            return;
        }
        if role_clauses.is_empty() {
            self.unconditional_reveals.extend(revealed);
            return;
        }
        if let Some(roles) = intersect_clauses(role_clauses) {
            for role in roles {
                self.role_reveals
                    .entry(role)
                    .or_default()
                    .extend(revealed.iter().cloned());
            }
        }
    }

    pub(super) fn action_policy(&self, artifact_id: &str) -> Option<&AccessIr> {
        self.access_policies.get(artifact_id)
    }

    pub(super) fn unconditional_reveals(&self, marking_id: &str) -> bool {
        self.unconditional_reveals.contains(marking_id)
    }

    pub(super) fn role_reveals(&self, role: &str, marking_id: &str) -> bool {
        self.unconditional_reveals.contains(marking_id)
            || self
                .role_reveals
                .get(role)
                .is_some_and(|markings| markings.contains(marking_id))
    }
}

pub(super) fn intersect_clauses(clauses: Vec<BTreeSet<String>>) -> Option<BTreeSet<String>> {
    let mut iter = clauses.into_iter();
    let mut acc = iter.next()?;
    for next in iter {
        acc = acc.intersection(&next).cloned().collect();
    }
    Some(acc)
}

pub(crate) fn check(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let markings = crate::markings::marking_catalog(base.iter().chain(candidates));
    if markings.is_empty() {
        return Vec::new();
    }
    let clearance = ClearanceIndex::build(base, candidates);
    let laws: Vec<String> = base
        .iter()
        .chain(candidates)
        .filter(|artifact| artifact.kind() == ArtifactKind::Law)
        .filter_map(|artifact| serde_json::to_string(&artifact.payload.to_json_value()).ok())
        .collect();
    let mut findings = Vec::new();
    for artifact in candidates {
        let view = views.known(artifact);
        if let ArtifactPayload::Action(payload) = &artifact.payload {
            findings.extend(check_action(
                artifact,
                payload,
                (view.catalog(), &laws),
                &markings,
                &clearance,
            ));
        } else if let ArtifactPayload::Rule(payload) = &artifact.payload {
            findings.extend(check_rule(artifact, payload, view.catalog(), &markings));
        } else if matches!(&artifact.payload, ArtifactPayload::Entity(_))
            && let Some(Ok(object)) = view.catalog().object_type(&artifact.artifact_id)
        {
            findings.extend(lifecycle_checks(artifact, object, &markings));
        }
    }
    findings.sort_by(|left, right| {
        (&left.artifact_id, &left.span, &left.message).cmp(&(
            &right.artifact_id,
            &right.span,
            &right.message,
        ))
    });
    findings
}

fn check_action(
    artifact: &ArtifactEnvelope,
    payload: &norn_ir::ActionPayload,
    types: (&crate::entity_instance::EffectiveCatalog, &[String]),
    markings: &analysis::Markings,
    clearance: &ClearanceIndex,
) -> Vec<Diagnostic> {
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_or_else(
            |_| Vec::new(),
            |root| action::check(artifact, &root, types, markings, clearance),
        )
}

fn check_rule(
    artifact: &ArtifactEnvelope,
    payload: &norn_ir::RulePayload,
    catalog: &crate::entity_instance::EffectiveCatalog,
    markings: &analysis::Markings,
) -> Vec<Diagnostic> {
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_or_else(
            |_| Vec::new(),
            |root| flow::check(artifact, &root, catalog, markings),
        )
}

fn lifecycle_checks(
    artifact: &ArtifactEnvelope,
    object: &EffectiveObjectType,
    markings: &analysis::Markings,
) -> Vec<Diagnostic> {
    let mut flow = analysis::Dependencies::default();
    for (machine_index, machine) in object.lifecycles.iter().enumerate() {
        let label = analysis::lattice(
            markings,
            analysis::property_labels(object, Some(machine.lifecycle.property.as_str())),
        )
        .unwrap_or_default();
        for (index, transition) in machine.lifecycle.transitions.iter().enumerate() {
            let pointer = format!(
                "/payload/objectType/lifecycles/{machine_index}/transitions/{index}/guards"
            );
            flow.seed(
                &pointer,
                analysis::guards_labels(&transition.guards, object),
            );
            flow.sink(pointer, label.clone(), "Lifecycle guard");
        }
    }
    flow.findings(artifact, markings)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    reason = "typed fixture construction and assertions"
)]
mod tests;
