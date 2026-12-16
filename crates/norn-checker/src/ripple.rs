#![doc = " Compact deterministic transitive ripple-effect computation via `norn-datalog`."]

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::graph::{Budget, Error as GraphError, Limit, upstream_explanations};
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::{Map, Value, json};

#[doc = " Format tag of [`RippleReport::to_json_value`]."]
pub const RIPPLE_FORMAT: &str = "norn-checker/ripple@1";

#[doc = " Default graph resource ceiling for ripple-effect computation."]
pub const DEFAULT_RIPPLE_BUDGET: Budget = Budget {
    max_nodes: 16_384,
    max_edges: 131_072,
    max_steps: 1_048_576,
};

#[doc = " Completeness status of a [`RippleReport`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RippleStatus {
    #[doc = " Exact transitive closure completed within the graph budget."]
    Exact,
    #[doc = " Graph budget was exhausted or projection failed."]
    Unknown,
}

impl RippleStatus {
    #[doc = " Stable wire string for this status."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Unknown => "unknown",
        }
    }
}

#[doc = " Classification of how a root change ripples into an impacted artifact."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImpactKind {
    DirectChange,
    SpecializationAffected,
    WriterAffected,
    LawAffected,
    LifecycleAffected,
    PolicyAffected,
    ProjectionOrUiAffected,
    RemovedDependencyBroken,
}

impl ImpactKind {
    #[doc = " Stable snake-case wire string for this impact kind."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectChange => "direct_change",
            Self::SpecializationAffected => "specialization_affected",
            Self::WriterAffected => "writer_affected",
            Self::LawAffected => "law_affected",
            Self::LifecycleAffected => "lifecycle_affected",
            Self::PolicyAffected => "policy_affected",
            Self::ProjectionOrUiAffected => "projection_or_ui_affected",
            Self::RemovedDependencyBroken => "removed_dependency_broken",
        }
    }
}

#[doc = " One artifact impacted directly or transitively by a planned definition change."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RippleEntry {
    pub artifact_id: String,
    pub kind: String,
    pub triggered_by: Vec<String>,
    pub via: Vec<String>,
    pub impact_kind: ImpactKind,
}

impl RippleEntry {
    #[doc = " Canonical `camelCase` JSON representation."]
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "artifactId": self.artifact_id,
            "kind": self.kind,
            "triggeredBy": self.triggered_by,
            "via": self.via,
            "impactKind": self.impact_kind.as_str(),
        })
    }
}

#[doc = " Explicit budget refusal metadata when [`RippleReport::status`] is [`RippleStatus::Unknown`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetRefusal {
    pub resource: String,
    pub limit: usize,
    pub detail: String,
}

impl BudgetRefusal {
    fn from_limit(limit_kind: Limit, limit: usize) -> Self {
        let resource = match limit_kind {
            Limit::Nodes => "nodes",
            Limit::Edges => "edges",
            Limit::Steps => "steps",
        };
        Self {
            resource: resource.to_owned(),
            limit,
            detail: format!("ripple graph {resource} budget ({limit}) exceeded"),
        }
    }

    #[doc = " Canonical `camelCase` JSON representation."]
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "resource": self.resource,
            "limit": self.limit,
            "detail": self.detail,
        })
    }
}

#[doc = " Deterministic transitive ripple-effect report for a definition change."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RippleReport {
    pub status: RippleStatus,
    pub roots: Vec<String>,
    pub ripples: Vec<RippleEntry>,
    pub budget_exceeded: Option<BudgetRefusal>,
    pub reason: Option<String>,
}

impl RippleReport {
    fn unknown_budget(roots: Vec<String>, refusal: BudgetRefusal) -> Self {
        let reason = refusal.detail.clone();
        Self {
            status: RippleStatus::Unknown,
            roots,
            ripples: Vec::new(),
            budget_exceeded: Some(refusal),
            reason: Some(reason),
        }
    }

    #[doc = " Canonical `camelCase` JSON representation."]
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("format".to_owned(), json!(RIPPLE_FORMAT));
        map.insert("status".to_owned(), json!(self.status.as_str()));
        map.insert("roots".to_owned(), json!(self.roots));
        map.insert(
            "ripples".to_owned(),
            Value::Array(
                self.ripples
                    .iter()
                    .map(RippleEntry::to_json_value)
                    .collect(),
            ),
        );
        if let Some(refusal) = &self.budget_exceeded {
            map.insert("budgetExceeded".to_owned(), refusal.to_json_value());
        }
        if let Some(reason) = &self.reason {
            map.insert("reason".to_owned(), json!(reason));
        }
        Value::Object(map)
    }
}

#[doc = " Compute exact transitive ripple effects under [`DEFAULT_RIPPLE_BUDGET`]."]
#[must_use]
pub fn compute_ripple_effects(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    changed_artifact_ids: &[String],
) -> RippleReport {
    compute_ripple_effects_with_budget(
        before_artifacts,
        after_artifacts,
        changed_artifact_ids,
        DEFAULT_RIPPLE_BUDGET,
    )
}

#[doc = " Compute exact transitive ripple effects under an explicit metered [`Budget`]."]
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "graph build, metered reachability, and impact classification run in one pass"
)]
pub fn compute_ripple_effects_with_budget(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    changed_artifact_ids: &[String],
    budget: Budget,
) -> RippleReport {
    let mut kinds: BTreeMap<String, ArtifactKind> = BTreeMap::new();
    let before_ids: BTreeSet<&str> = before_artifacts
        .iter()
        .map(|a| a.artifact_id.as_str())
        .collect();
    let after_ids: BTreeSet<&str> = after_artifacts
        .iter()
        .map(|a| a.artifact_id.as_str())
        .collect();
    let removed: BTreeSet<String> = before_ids
        .difference(&after_ids)
        .map(|id| (*id).to_owned())
        .collect();

    let mut roots: BTreeSet<String> = changed_artifact_ids.iter().cloned().collect();
    roots.extend(removed.iter().cloned());
    let root_list: Vec<String> = roots.iter().cloned().collect();
    if root_list.is_empty() {
        return RippleReport {
            status: RippleStatus::Exact,
            roots: Vec::new(),
            ripples: Vec::new(),
            budget_exceeded: None,
            reason: None,
        };
    }

    let mut node_set: BTreeSet<&str> = BTreeSet::new();
    let mut edge_set: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut has_removed_dep: BTreeSet<&str> = BTreeSet::new();
    for artifact in before_artifacts.iter().chain(after_artifacts) {
        let art_id = artifact.artifact_id.as_str();
        kinds.insert(artifact.artifact_id.clone(), artifact.kind());
        node_set.insert(art_id);
        for dep in &artifact.dependencies {
            let dep_id = dep.artifact_id.as_str();
            node_set.insert(dep_id);
            edge_set.insert((art_id, dep_id));
            if removed.contains(dep_id) {
                has_removed_dep.insert(art_id);
            }
        }
    }
    let nodes: Vec<&str> = node_set.into_iter().collect();
    let edges: Vec<(&str, &str)> = edge_set.into_iter().collect();
    let root_refs: Vec<&str> = root_list.iter().map(String::as_str).collect();

    let explained = match upstream_explanations(&nodes, &edges, &root_refs, budget) {
        Ok(result) => result,
        Err(GraphError::BudgetExceeded(exceeded)) => {
            return RippleReport::unknown_budget(
                root_list,
                BudgetRefusal::from_limit(exceeded.resource, exceeded.limit),
            );
        }
        Err(_) => {
            return RippleReport {
                status: RippleStatus::Unknown,
                roots: root_list,
                ripples: Vec::new(),
                budget_exceeded: None,
                reason: Some("ripple graph query refused".to_owned()),
            };
        }
    };

    let mut ripples = Vec::with_capacity(explained.reached.len());
    for ((node, triggered_by), via) in explained
        .reached
        .into_iter()
        .zip(explained.triggered_by)
        .zip(explained.best_via)
    {
        let kind = kinds
            .get(&node)
            .and_then(|k| serde_json::to_value(k).ok())
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned());
        let impact_kind = if roots.contains(&node) {
            ImpactKind::DirectChange
        } else if has_removed_dep.contains(node.as_str()) {
            ImpactKind::RemovedDependencyBroken
        } else {
            match kinds.get(&node) {
                Some(
                    ArtifactKind::Action
                    | ArtifactKind::Rule
                    | ArtifactKind::Connector
                    | ArtifactKind::Mapping,
                ) => ImpactKind::WriterAffected,
                Some(ArtifactKind::Law) => ImpactKind::LawAffected,
                Some(ArtifactKind::Policy) => ImpactKind::PolicyAffected,
                Some(
                    ArtifactKind::Derived
                    | ArtifactKind::Widget
                    | ArtifactKind::Labels
                    | ArtifactKind::Model,
                ) => ImpactKind::ProjectionOrUiAffected,
                _ => ImpactKind::SpecializationAffected,
            }
        };
        ripples.push(RippleEntry {
            artifact_id: node,
            kind,
            triggered_by,
            via,
            impact_kind,
        });
    }

    RippleReport {
        status: RippleStatus::Exact,
        roots: root_list,
        ripples,
        budget_exceeded: None,
        reason: None,
    }
}
