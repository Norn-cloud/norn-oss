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

pub(super) struct ClearanceIndex {
    unconditional_reveals: BTreeSet<String>,
    role_reveals: BTreeMap<String, BTreeSet<String>>,
    access_policies: BTreeMap<String, AccessIr>,
}

impl ClearanceIndex {
    fn build(base: &[ArtifactEnvelope], candidates: &[ArtifactEnvelope]) -> Self {
        let cand_ids: BTreeSet<&str> = candidates.iter().map(|a| a.artifact_id.as_str()).collect();
        let mut index = Self {
            unconditional_reveals: BTreeSet::new(),
            role_reveals: BTreeMap::new(),
            access_policies: BTreeMap::new(),
        };
        let policies = base
            .iter()
            .filter(|a| !BTreeSet::contains(&cand_ids, a.artifact_id.as_str()))
            .chain(candidates)
            .filter(|a| a.kind() == ArtifactKind::Policy);
        for artifact in policies {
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
        let (mut role_clauses, mut marking_clauses) = (Vec::new(), Vec::new());
        for cond in &rule.all_of {
            match cond {
                AccessCondition::Role(r) => role_clauses.push(r.any_of.iter().cloned().collect()),
                AccessCondition::Marking(m) => {
                    marking_clauses
                        .push(m.any_of.iter().map(|id| id.as_str().to_owned()).collect());
                }
                AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Entitlement(_) => return,
            }
        }
        let Some(revealed) = intersect_clauses(marking_clauses).filter(|s| !s.is_empty()) else {
            return;
        };
        if role_clauses.is_empty() {
            self.unconditional_reveals.extend(revealed);
        } else if let Some(roles) = intersect_clauses(role_clauses) {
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
                .is_some_and(|m| m.contains(marking_id))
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

fn decode_action(payload: &norn_ir::ActionPayload) -> Option<norn_ir::ActionRoot> {
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

fn decode_rule(payload: &norn_ir::RulePayload) -> Option<norn_ir::RuleRoot> {
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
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
        .filter(|a| a.kind() == ArtifactKind::Law)
        .filter_map(|a| serde_json::to_string(&a.payload.to_json_value()).ok())
        .collect();
    let mut findings = Vec::new();
    for artifact in candidates {
        let view = views.known(artifact);
        if let ArtifactPayload::Action(p) = &artifact.payload {
            if let Some(root) = decode_action(p) {
                findings.extend(action::check(
                    artifact,
                    &root,
                    (view.catalog(), &laws),
                    &markings,
                    &clearance,
                ));
            }
        } else if let ArtifactPayload::Rule(p) = &artifact.payload {
            if let Some(root) = decode_rule(p) {
                findings.extend(flow::check(artifact, &root, view.catalog(), &markings));
            }
        } else if matches!(&artifact.payload, ArtifactPayload::Entity(_))
            && let Some(Ok(object)) = view.catalog().object_type(&artifact.artifact_id)
        {
            findings.extend(lifecycle_checks(artifact, object, &markings));
        }
    }
    findings.sort_by(|l, r| {
        (&l.artifact_id, &l.span, &l.message).cmp(&(&r.artifact_id, &r.span, &r.message))
    });
    findings
}

fn lifecycle_checks(
    artifact: &ArtifactEnvelope,
    object: &EffectiveObjectType,
    markings: &analysis::Markings,
) -> Vec<Diagnostic> {
    let mut flow = analysis::Dependencies::default();
    for (mi, machine) in object.lifecycles.iter().enumerate() {
        let label = analysis::lattice(
            markings,
            analysis::property_labels(object, Some(machine.lifecycle.property.as_str())),
        )
        .unwrap_or_default();
        for (ti, transition) in machine.lifecycle.transitions.iter().enumerate() {
            let pointer = format!("/payload/objectType/lifecycles/{mi}/transitions/{ti}/guards");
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
