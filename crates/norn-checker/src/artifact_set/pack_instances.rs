//! Compact pack-binding review and protected-closure helpers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::{ArtifactEnvelope, ArtifactPayload, BusinessPackRoot};
use serde_json::Value;

use crate::Diagnostic;

#[derive(Debug, Clone, Default)]
pub struct BindingReview {
    pub findings: Vec<Diagnostic>,
    pub obligations: Vec<Value>,
}

pub(super) const fn check_pack_instances(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    Vec::new()
}

#[must_use]
pub fn review_pack_bindings(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
) -> BindingReview {
    BindingReview::default()
}

pub(super) fn sealed_ids(
    artifacts: &[&ArtifactEnvelope],
    roots: &BTreeSet<String>,
) -> BTreeSet<String> {
    let by_id: BTreeMap<&str, &ArtifactEnvelope> = artifacts
        .iter()
        .map(|a| (a.artifact_id.as_str(), *a))
        .collect();
    let mut visited = BTreeSet::new();
    let mut queue: VecDeque<String> = roots
        .iter()
        .filter(|id| by_id.contains_key(id.as_str()))
        .cloned()
        .collect();
    while let Some(id) = queue.pop_front() {
        if !visited.insert(id.clone()) {
            continue;
        }
        let Some(artifact) = by_id.get(id.as_str()) else {
            continue;
        };
        for dep in &artifact.dependencies {
            if by_id.contains_key(dep.artifact_id.as_str()) && !visited.contains(&dep.artifact_id) {
                queue.push_back(dep.artifact_id.clone());
            }
        }
        if let ArtifactPayload::BusinessPack(pack) = &artifact.payload
            && let Ok(BusinessPackRoot::Composition(comp)) = pack.to_json_value().decode()
        {
            for member in comp.artifacts {
                if by_id.contains_key(member.artifact_id.as_str())
                    && !visited.contains(&member.artifact_id)
                {
                    queue.push_back(member.artifact_id);
                }
            }
        }
    }
    visited
}
