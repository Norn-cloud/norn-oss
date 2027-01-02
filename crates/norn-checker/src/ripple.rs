use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::graph::{Budget, Error as GraphError, Limit, upstream_explanations};
use norn_ir::access::{AccessCondition, PolicyRoot, SeparationOfDutiesDecl};
use norn_ir::entity_v2::property::PropertyType;
use norn_ir::v2::core::{CoreProgram, Op, RulePayloadV3};
use norn_ir::v2::goal::GoalIr;
use norn_ir::v2::view::{ViewIrV2, ViewValue};
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, ArtifactPayload, EntityRoot,
    Invariant, JsonValue, LabelCatalogRoot, LabelTarget, ResourceStatus, SettingRoot, SliceKey,
};
use serde_json::{Map, Value, json};

use crate::v2_ext::EXTENSION_KEY;
use crate::v2_ext::law_flow::canonical_declassify_rule;

pub const RIPPLE_FORMAT: &str = "norn-checker/ripple@1";

pub const DEFAULT_RIPPLE_BUDGET: Budget = Budget {
    max_nodes: 16_384,
    max_edges: 131_072,
    max_steps: 1_048_576,
};

const MAX_PACK_INSTANCE_DEPTH: usize = 16;
const MAX_PROPERTY_TYPE_REF_DEPTH: usize = 16;
const MAX_JSON_WALK_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RippleStatus {
    Exact,
    Unknown,
}

impl RippleStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Unknown => "unknown",
        }
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RippleEntry {
    pub artifact_id: String,
    pub kind: String,
    pub triggered_by: Vec<String>,
    pub via: Vec<String>,
    pub impact_kind: ImpactKind,
}

impl RippleEntry {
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

    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "resource": self.resource,
            "limit": self.limit,
            "detail": self.detail,
        })
    }
}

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

    fn unknown_reason(roots: Vec<String>, reason: String) -> Self {
        Self {
            status: RippleStatus::Unknown,
            roots,
            ripples: Vec::new(),
            budget_exceeded: None,
            reason: Some(reason),
        }
    }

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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Symbol {
    Artifact(String),
    Type(String),
    PropertyType(String),
    Marking(String),
    Action(String),
    Policy(String),
    View(String),
    Law(String),
    Rule(String),
    Setting(String),
    Connector(String),
    Goal(String),
    Widget(String),
    SourceSchema(String),
    Concept(String),
}

#[derive(Default)]
struct ArtifactSymbols {
    defines: BTreeSet<Symbol>,
    references: BTreeSet<Symbol>,
    inherits_types: BTreeSet<String>,
    lifecycle_subject_types: BTreeSet<String>,
}

enum ArtifactDigests {
    Exact(Vec<String>),
    Unreadable,
}

enum GraphBuildError {
    BudgetExceeded(BudgetRefusal),
    UnreadableLifecycle(String),
}

#[must_use]
pub fn diff_changed_artifact_ids(
    before: &[ArtifactEnvelope],
    after: &[ArtifactEnvelope],
) -> Vec<String> {
    let before_map = collect_artifact_digests(before);
    let after_map = collect_artifact_digests(after);
    let mut all_ids: BTreeSet<&str> = BTreeSet::new();
    all_ids.extend(before_map.keys().map(String::as_str));
    all_ids.extend(after_map.keys().map(String::as_str));

    let mut changed = Vec::new();
    for id in all_ids {
        let same = matches!(
            (before_map.get(id), after_map.get(id)),
            (Some(ArtifactDigests::Exact(lhs)), Some(ArtifactDigests::Exact(rhs))) if lhs == rhs
        );
        if !same {
            changed.push(id.to_owned());
        }
    }
    changed
}

fn find_duplicate_artifact_id(artifacts: &[ArtifactEnvelope]) -> Option<String> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut duplicates: BTreeSet<&str> = BTreeSet::new();
    for artifact in artifacts {
        if !seen.insert(artifact.artifact_id.as_str()) {
            duplicates.insert(artifact.artifact_id.as_str());
        }
    }
    duplicates.into_iter().next().map(str::to_owned)
}

fn artifact_has_non_finite(artifact: &ArtifactEnvelope) -> bool {
    let mut stack: Vec<&JsonValue> = artifact.payload.as_object_map().values().collect();
    while let Some(value) = stack.pop() {
        match value {
            JsonValue::Number(num) if !num.is_finite() => return true,
            JsonValue::Array(items) => stack.extend(items.iter()),
            JsonValue::Object(map) => stack.extend(map.values()),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
        }
    }
    false
}

fn sorted_artifacts(artifacts: &[ArtifactEnvelope]) -> Vec<&ArtifactEnvelope> {
    let mut ordered: Vec<&ArtifactEnvelope> = artifacts.iter().collect();
    ordered.sort_by(|lhs, rhs| lhs.artifact_id.as_str().cmp(rhs.artifact_id.as_str()));
    ordered
}

fn validate_and_digest_unique_set(
    artifacts: &[ArtifactEnvelope],
    side: &str,
) -> Result<BTreeMap<String, String>, String> {
    if let Some(dup) = find_duplicate_artifact_id(artifacts) {
        return Err(format!("duplicate artifactId in {side} set: {dup}"));
    }
    let mut out = BTreeMap::new();
    for artifact in sorted_artifacts(artifacts) {
        if artifact_has_non_finite(artifact) {
            return Err(format!(
                "unreadable canonical digest for {side} artifact: {}",
                artifact.artifact_id
            ));
        }
        let hash = crate::obligations::exact_artifact_digest(artifact).map_err(|_err| {
            format!(
                "unreadable canonical digest for {side} artifact: {}",
                artifact.artifact_id
            )
        })?;
        out.insert(artifact.artifact_id.clone(), hash);
    }
    Ok(out)
}

fn try_diff_changed_artifact_ids(
    before: &[ArtifactEnvelope],
    after: &[ArtifactEnvelope],
) -> Result<Vec<String>, String> {
    let before_map = validate_and_digest_unique_set(before, "before")?;
    let after_map = validate_and_digest_unique_set(after, "after")?;
    let mut all_ids: BTreeSet<&str> = BTreeSet::new();
    all_ids.extend(before_map.keys().map(String::as_str));
    all_ids.extend(after_map.keys().map(String::as_str));

    let mut changed = Vec::new();
    for id in all_ids {
        if before_map.get(id) != after_map.get(id) {
            changed.push(id.to_owned());
        }
    }
    Ok(changed)
}

fn collect_artifact_digests(artifacts: &[ArtifactEnvelope]) -> BTreeMap<String, ArtifactDigests> {
    let mut out: BTreeMap<String, ArtifactDigests> = BTreeMap::new();
    for artifact in artifacts {
        let digest = if artifact_has_non_finite(artifact) {
            None
        } else {
            crate::obligations::exact_artifact_digest(artifact).ok()
        };
        match out.get_mut(&artifact.artifact_id) {
            Some(ArtifactDigests::Exact(list)) => match digest {
                Some(hash) => list.push(hash),
                None => {
                    out.insert(artifact.artifact_id.clone(), ArtifactDigests::Unreadable);
                }
            },
            Some(ArtifactDigests::Unreadable) => {}
            None => {
                let entry = match digest {
                    Some(hash) => ArtifactDigests::Exact(vec![hash]),
                    None => ArtifactDigests::Unreadable,
                };
                out.insert(artifact.artifact_id.clone(), entry);
            }
        }
    }
    for entry in out.values_mut() {
        if let ArtifactDigests::Exact(list) = entry {
            list.sort();
        }
    }
    out
}

#[must_use]
pub fn compute_pack_ripple(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
) -> RippleReport {
    compute_pack_ripple_with_budget(before_artifacts, after_artifacts, DEFAULT_RIPPLE_BUDGET)
}

#[must_use]
pub fn compute_pack_ripple_with_budget(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    budget: Budget,
) -> RippleReport {
    let changed = match try_diff_changed_artifact_ids(before_artifacts, after_artifacts) {
        Ok(ids) => ids,
        Err(reason) => return RippleReport::unknown_reason(Vec::new(), reason),
    };
    compute_ripple_effects_validated(before_artifacts, after_artifacts, &changed, budget)
}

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

struct RippleGraph<'a> {
    kinds: BTreeMap<String, ArtifactKind>,
    nodes: Vec<&'a str>,
    edges: Vec<(&'a str, &'a str)>,
    broken_dependents: BTreeSet<String>,
    lifecycle_changed_roots: BTreeSet<String>,
    lifecycle_affected_types: BTreeSet<String>,
    after_lifecycle_subjects: BTreeMap<String, BTreeSet<String>>,
    after_defined_types: BTreeMap<String, BTreeSet<String>>,
    after_explicit_deps: BTreeMap<String, BTreeSet<String>>,
}

#[must_use]
pub fn compute_ripple_effects_with_budget(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    changed_artifact_ids: &[String],
    budget: Budget,
) -> RippleReport {
    let root_list = collect_root_list(before_artifacts, after_artifacts, changed_artifact_ids).0;
    if let Err(reason) = validate_and_digest_unique_set(before_artifacts, "before") {
        return RippleReport::unknown_reason(root_list, reason);
    }
    if let Err(reason) = validate_and_digest_unique_set(after_artifacts, "after") {
        return RippleReport::unknown_reason(root_list, reason);
    }
    compute_ripple_effects_validated(
        before_artifacts,
        after_artifacts,
        changed_artifact_ids,
        budget,
    )
}

fn collect_root_list(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    changed_artifact_ids: &[String],
) -> (Vec<String>, BTreeSet<String>, BTreeSet<String>) {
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
    (root_list, removed, roots)
}

fn compute_ripple_effects_validated(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    changed_artifact_ids: &[String],
    budget: Budget,
) -> RippleReport {
    let (root_list, removed, roots) =
        collect_root_list(before_artifacts, after_artifacts, changed_artifact_ids);
    if root_list.is_empty() {
        return RippleReport {
            status: RippleStatus::Exact,
            roots: Vec::new(),
            ripples: Vec::new(),
            budget_exceeded: None,
            reason: None,
        };
    }

    let graph =
        match build_ripple_graph(before_artifacts, after_artifacts, &removed, &roots, budget) {
            Ok(graph) => graph,
            Err(GraphBuildError::BudgetExceeded(refusal)) => {
                return RippleReport::unknown_budget(root_list, refusal);
            }
            Err(GraphBuildError::UnreadableLifecycle(reason)) => {
                return RippleReport::unknown_reason(root_list, reason);
            }
        };
    let root_refs: Vec<&str> = root_list.iter().map(String::as_str).collect();

    let explained = match upstream_explanations(&graph.nodes, &graph.edges, &root_refs, budget) {
        Ok(result) => result,
        Err(GraphError::BudgetExceeded(exceeded)) => {
            return RippleReport::unknown_budget(
                root_list,
                BudgetRefusal::from_limit(exceeded.resource, exceeded.limit),
            );
        }
        Err(_) => {
            return RippleReport::unknown_reason(
                root_list,
                "ripple graph query refused".to_owned(),
            );
        }
    };

    let ripples = classify_explained(explained, &roots, &graph);
    RippleReport {
        status: RippleStatus::Exact,
        roots: root_list,
        ripples,
        budget_exceeded: None,
        reason: None,
    }
}

#[derive(Default)]
struct GraphBuilder<'a> {
    kinds: BTreeMap<String, ArtifactKind>,
    node_set: BTreeSet<&'a str>,
    edge_set: BTreeSet<(&'a str, &'a str)>,
    steps: usize,
    broken_dependents: BTreeSet<String>,
    after_lifecycle_subjects: BTreeMap<String, BTreeSet<String>>,
    after_defined_types: BTreeMap<String, BTreeSet<String>>,
    after_explicit_deps: BTreeMap<String, BTreeSet<String>>,
}

impl<'a> GraphBuilder<'a> {
    fn charge_step(&mut self, budget: Budget) -> Result<(), BudgetRefusal> {
        let Some(next) = self.steps.checked_add(1) else {
            return Err(BudgetRefusal::from_limit(Limit::Steps, budget.max_steps));
        };
        if next > budget.max_steps {
            return Err(BudgetRefusal::from_limit(Limit::Steps, budget.max_steps));
        }
        self.steps = next;
        Ok(())
    }

    fn insert_node(&mut self, node: &'a str, budget: Budget) -> Result<(), BudgetRefusal> {
        if !self.node_set.contains(node) && self.node_set.len() >= budget.max_nodes {
            return Err(BudgetRefusal::from_limit(Limit::Nodes, budget.max_nodes));
        }
        self.node_set.insert(node);
        Ok(())
    }

    fn insert_edge(
        &mut self,
        from: &'a str,
        to: &'a str,
        budget: Budget,
    ) -> Result<(), BudgetRefusal> {
        self.insert_node(from, budget)?;
        self.insert_node(to, budget)?;
        if from != to {
            let edge = (from, to);
            if !self.edge_set.contains(&edge) && self.edge_set.len() >= budget.max_edges {
                return Err(BudgetRefusal::from_limit(Limit::Edges, budget.max_edges));
            }
            self.edge_set.insert(edge);
        }
        Ok(())
    }

    fn record_artifact(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        symbols: &ArtifactSymbols,
        defs: &BTreeMap<Symbol, BTreeSet<&'a str>>,
        is_after: bool,
        budget: Budget,
    ) -> Result<(), BudgetRefusal> {
        let art_id = artifact.artifact_id.as_str();
        self.kinds
            .insert(artifact.artifact_id.clone(), artifact.kind());
        self.insert_node(art_id, budget)?;

        if is_after {
            if !symbols.lifecycle_subject_types.is_empty() {
                self.after_lifecycle_subjects
                    .entry(artifact.artifact_id.clone())
                    .or_default()
                    .extend(symbols.lifecycle_subject_types.iter().cloned());
            }
            let defined_types = defined_type_names(symbols);
            if !defined_types.is_empty() {
                self.after_defined_types
                    .entry(artifact.artifact_id.clone())
                    .or_default()
                    .extend(defined_types);
            }
        }

        for dep in &artifact.dependencies {
            self.charge_step(budget)?;
            let dep_id = dep.artifact_id.as_str();
            self.insert_edge(art_id, dep_id, budget)?;
            if is_after && dep_id != art_id {
                self.after_explicit_deps
                    .entry(artifact.artifact_id.clone())
                    .or_default()
                    .insert(dep_id.to_owned());
            }
        }
        for reference in &symbols.references {
            if let Some(providers) = defs.get(reference) {
                for &provider_id in providers {
                    self.charge_step(budget)?;
                    self.insert_edge(art_id, provider_id, budget)?;
                }
            }
        }
        Ok(())
    }
}

fn build_ripple_graph<'a>(
    before_artifacts: &'a [ArtifactEnvelope],
    after_artifacts: &'a [ArtifactEnvelope],
    removed: &BTreeSet<String>,
    roots: &BTreeSet<String>,
    budget: Budget,
) -> Result<RippleGraph<'a>, GraphBuildError> {
    if before_artifacts.len() > budget.max_nodes || after_artifacts.len() > budget.max_nodes {
        return Err(GraphBuildError::BudgetExceeded(BudgetRefusal::from_limit(
            Limit::Nodes,
            budget.max_nodes,
        )));
    }
    let before_extracted: Vec<(&'a ArtifactEnvelope, ArtifactSymbols)> =
        sorted_artifacts(before_artifacts)
            .into_iter()
            .map(|artifact| (artifact, extract_artifact_symbols(artifact)))
            .collect();
    let after_extracted: Vec<(&'a ArtifactEnvelope, ArtifactSymbols)> =
        sorted_artifacts(after_artifacts)
            .into_iter()
            .map(|artifact| (artifact, extract_artifact_symbols(artifact)))
            .collect();

    let before_defs = index_definitions(&before_extracted);
    let after_defs = index_definitions(&after_extracted);
    let mut all_defs = before_defs.clone();
    for (symbol, providers) in &after_defs {
        all_defs
            .entry(symbol.clone())
            .or_default()
            .extend(providers.iter().copied());
    }

    let mut builder = GraphBuilder::default();
    for (artifact, symbols) in &before_extracted {
        builder
            .record_artifact(artifact, symbols, &before_defs, false, budget)
            .map_err(GraphBuildError::BudgetExceeded)?;
    }
    for (artifact, symbols) in &after_extracted {
        builder
            .record_artifact(artifact, symbols, &all_defs, true, budget)
            .map_err(GraphBuildError::BudgetExceeded)?;
        if artifact_has_broken_dependency(artifact, symbols, removed, &before_defs, &after_defs) {
            builder
                .broken_dependents
                .insert(artifact.artifact_id.clone());
        }
    }

    let lifecycle_delta = detect_lifecycle_changes(
        before_artifacts,
        after_artifacts,
        &before_extracted,
        &after_extracted,
        roots,
    )
    .map_err(GraphBuildError::UnreadableLifecycle)?;
    let lifecycle_affected_types =
        expand_lifecycle_affected_types(&after_extracted, &lifecycle_delta.direct_changed_types);

    Ok(RippleGraph {
        kinds: builder.kinds,
        nodes: builder.node_set.into_iter().collect(),
        edges: builder.edge_set.into_iter().collect(),
        broken_dependents: builder.broken_dependents,
        lifecycle_changed_roots: lifecycle_delta.changed_roots,
        lifecycle_affected_types,
        after_lifecycle_subjects: builder.after_lifecycle_subjects,
        after_defined_types: builder.after_defined_types,
        after_explicit_deps: builder.after_explicit_deps,
    })
}

fn index_definitions<'a>(
    extracted: &[(&'a ArtifactEnvelope, ArtifactSymbols)],
) -> BTreeMap<Symbol, BTreeSet<&'a str>> {
    let mut defs: BTreeMap<Symbol, BTreeSet<&'a str>> = BTreeMap::new();
    for (artifact, symbols) in extracted {
        let id = artifact.artifact_id.as_str();
        for symbol in &symbols.defines {
            defs.entry(symbol.clone()).or_default().insert(id);
        }
    }
    defs
}

fn artifact_has_broken_dependency(
    artifact: &ArtifactEnvelope,
    symbols: &ArtifactSymbols,
    removed: &BTreeSet<String>,
    before_defs: &BTreeMap<Symbol, BTreeSet<&str>>,
    after_defs: &BTreeMap<Symbol, BTreeSet<&str>>,
) -> bool {
    if artifact
        .dependencies
        .iter()
        .any(|dep| removed.contains(&dep.artifact_id))
    {
        return true;
    }
    symbols.references.iter().any(|reference| {
        !after_defs.contains_key(reference)
            && before_defs
                .get(reference)
                .is_some_and(|providers| !providers.is_empty())
    })
}

fn classify_explained(
    explained: norn_datalog::graph::UpstreamExplanations,
    roots: &BTreeSet<String>,
    graph: &RippleGraph<'_>,
) -> Vec<RippleEntry> {
    let mut ripples = Vec::with_capacity(explained.reached.len());
    for ((node, triggered_by), via) in explained
        .reached
        .into_iter()
        .zip(explained.triggered_by)
        .zip(explained.best_via)
    {
        let artifact_kind = graph.kinds.get(&node);
        let kind = artifact_kind
            .and_then(|k| serde_json::to_value(k).ok())
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned());
        let impact_kind = classify_impact(&node, artifact_kind, &triggered_by, roots, graph);
        ripples.push(RippleEntry {
            artifact_id: node,
            kind,
            triggered_by,
            via,
            impact_kind,
        });
    }
    ripples
}

fn classify_impact(
    node: &str,
    artifact_kind: Option<&ArtifactKind>,
    triggered_by: &[String],
    roots: &BTreeSet<String>,
    graph: &RippleGraph<'_>,
) -> ImpactKind {
    if graph.broken_dependents.contains(node) {
        return ImpactKind::RemovedDependencyBroken;
    }
    if roots.contains(node) {
        return ImpactKind::DirectChange;
    }
    if is_lifecycle_affected(node, artifact_kind, triggered_by, graph) {
        return ImpactKind::LifecycleAffected;
    }
    match artifact_kind {
        Some(
            ArtifactKind::Action
            | ArtifactKind::Rule
            | ArtifactKind::Connector
            | ArtifactKind::Mapping,
        ) => ImpactKind::WriterAffected,
        Some(ArtifactKind::Law) => ImpactKind::LawAffected,
        Some(ArtifactKind::Policy | ArtifactKind::Membership) => ImpactKind::PolicyAffected,
        Some(
            ArtifactKind::Derived
            | ArtifactKind::Widget
            | ArtifactKind::Labels
            | ArtifactKind::Model,
        ) => ImpactKind::ProjectionOrUiAffected,
        Some(
            ArtifactKind::Entity
            | ArtifactKind::Relation
            | ArtifactKind::Customization
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::SourceSchema
            | ArtifactKind::DefinedConcept,
        )
        | None => ImpactKind::SpecializationAffected,
    }
}

fn is_lifecycle_affected(
    node: &str,
    artifact_kind: Option<&ArtifactKind>,
    triggered_by: &[String],
    graph: &RippleGraph<'_>,
) -> bool {
    if !triggered_by
        .iter()
        .any(|root| graph.lifecycle_changed_roots.contains(root))
    {
        return false;
    }
    let matches_kind = matches!(
        artifact_kind,
        Some(
            ArtifactKind::Action | ArtifactKind::Law | ArtifactKind::Derived | ArtifactKind::Entity
        )
    );
    if !matches_kind {
        return false;
    }
    let references_lifecycle_type =
        graph
            .after_lifecycle_subjects
            .get(node)
            .is_some_and(|subjects| {
                subjects
                    .iter()
                    .any(|ty| graph.lifecycle_affected_types.contains(ty))
            });
    if references_lifecycle_type {
        return true;
    }
    let defines_lifecycle_type = artifact_kind == Some(&ArtifactKind::Entity)
        && graph.after_defined_types.get(node).is_some_and(|types| {
            types
                .iter()
                .any(|ty| graph.lifecycle_affected_types.contains(ty))
        });
    if defines_lifecycle_type {
        return true;
    }
    matches!(
        artifact_kind,
        Some(ArtifactKind::Action | ArtifactKind::Law | ArtifactKind::Derived)
    ) && graph.after_explicit_deps.get(node).is_some_and(|deps| {
        deps.iter()
            .any(|dep| graph.lifecycle_changed_roots.contains(dep))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LifecycleKey {
    Type(String),
    Artifact(String),
}

struct LifecycleBucket {
    digests: Vec<Vec<u8>>,
    prop_type_refs: BTreeSet<String>,
}

struct LifecycleEntry {
    digest: Vec<u8>,
    prop_type_refs: BTreeSet<String>,
}

struct LifecycleDelta {
    direct_changed_types: BTreeSet<String>,
    changed_roots: BTreeSet<String>,
}

fn detect_lifecycle_changes(
    before_artifacts: &[ArtifactEnvelope],
    after_artifacts: &[ArtifactEnvelope],
    before_extracted: &[(&ArtifactEnvelope, ArtifactSymbols)],
    after_extracted: &[(&ArtifactEnvelope, ArtifactSymbols)],
    roots: &BTreeSet<String>,
) -> Result<LifecycleDelta, String> {
    let before_enums = build_enum_property_types(before_artifacts);
    let after_enums = build_enum_property_types(after_artifacts);
    let before_lc = collect_lifecycle_entries(before_artifacts, &before_enums)?;
    let after_lc = collect_lifecycle_entries(after_artifacts, &after_enums)?;

    let mut root_type_providers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut root_prop_providers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (artifact, symbols) in before_extracted.iter().chain(after_extracted) {
        if !roots.contains(&artifact.artifact_id) {
            continue;
        }
        for sym in &symbols.defines {
            match sym {
                Symbol::Type(name) => {
                    root_type_providers
                        .entry(name.clone())
                        .or_default()
                        .insert(artifact.artifact_id.clone());
                }
                Symbol::PropertyType(name) => {
                    root_prop_providers
                        .entry(name.clone())
                        .or_default()
                        .insert(artifact.artifact_id.clone());
                }
                Symbol::Artifact(_)
                | Symbol::Marking(_)
                | Symbol::Action(_)
                | Symbol::Policy(_)
                | Symbol::View(_)
                | Symbol::Law(_)
                | Symbol::Rule(_)
                | Symbol::Setting(_)
                | Symbol::Connector(_)
                | Symbol::Goal(_)
                | Symbol::Widget(_)
                | Symbol::SourceSchema(_)
                | Symbol::Concept(_) => {}
            }
        }
    }

    let mut keys: BTreeSet<&LifecycleKey> = BTreeSet::new();
    keys.extend(before_lc.keys());
    keys.extend(after_lc.keys());

    let mut direct_changed_types = BTreeSet::new();
    let mut changed_roots = BTreeSet::new();
    for key in keys {
        let before_digests = before_lc.get(key).map(|entry| entry.digests.as_slice());
        let after_digests = after_lc.get(key).map(|entry| entry.digests.as_slice());
        if before_digests == after_digests {
            continue;
        }
        match key {
            LifecycleKey::Type(ty) => {
                let mut matching_roots = BTreeSet::new();
                if let Some(providers) = root_type_providers.get(ty) {
                    matching_roots.extend(providers.iter().cloned());
                }
                for entry in before_lc.get(key).into_iter().chain(after_lc.get(key)) {
                    for prop_ref in &entry.prop_type_refs {
                        if let Some(providers) = root_prop_providers.get(prop_ref) {
                            matching_roots.extend(providers.iter().cloned());
                        }
                    }
                }
                if !matching_roots.is_empty() {
                    direct_changed_types.insert(ty.clone());
                    changed_roots.extend(matching_roots);
                }
            }
            LifecycleKey::Artifact(id) => {
                if roots.contains(id) {
                    changed_roots.insert(id.clone());
                }
            }
        }
    }

    Ok(LifecycleDelta {
        direct_changed_types,
        changed_roots,
    })
}

struct ResolvedEnumPropertyType {
    states: Vec<String>,
    chain: BTreeSet<String>,
}

fn build_enum_property_types(
    artifacts: &[ArtifactEnvelope],
) -> BTreeMap<String, ResolvedEnumPropertyType> {
    let mut direct: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();

    for artifact in sorted_artifacts(artifacts) {
        let ArtifactPayload::Entity(payload) = &artifact.payload else {
            continue;
        };
        if let Ok(EntityRoot::V2PropertyTypes(catalog)) =
            crate::ir_json::decode_entity_root_serde(&payload.0)
        {
            for pt in &catalog.property_types {
                match &pt.property_type {
                    PropertyType::Enum { values } => {
                        let states: BTreeSet<String> =
                            values.iter().map(|entry| entry.value.clone()).collect();
                        direct.insert(pt.name.0.clone(), states.into_iter().collect());
                    }
                    PropertyType::Ref { name, .. } => {
                        aliases.insert(pt.name.0.clone(), name.0.clone());
                    }
                    PropertyType::Text { .. }
                    | PropertyType::Integer { .. }
                    | PropertyType::Decimal { .. }
                    | PropertyType::DecimalBinding { .. }
                    | PropertyType::Boolean {}
                    | PropertyType::Timestamp { .. }
                    | PropertyType::Date {}
                    | PropertyType::Duration {}
                    | PropertyType::Record { .. }
                    | PropertyType::JsonExt { .. } => {}
                }
            }
            continue;
        }
        for pt in obj_array(payload.0.get("propertyTypes")) {
            let Some(name) = str_field(pt, "name") else {
                continue;
            };
            if let Some(ty) = pt.get("type").and_then(JsonValue::as_object) {
                if let Some(values) = json_enum_values(ty) {
                    direct.insert(name.to_owned(), values);
                } else if str_field(ty, "kind") == Some("ref")
                    && let Some(target) = str_field(ty, "name")
                {
                    aliases.insert(name.to_owned(), target.to_owned());
                }
            }
        }
    }

    let mut resolved: BTreeMap<String, ResolvedEnumPropertyType> = direct
        .iter()
        .map(|(name, states)| {
            (
                name.clone(),
                ResolvedEnumPropertyType {
                    states: states.clone(),
                    chain: BTreeSet::from([name.clone()]),
                },
            )
        })
        .collect();
    for start in aliases.keys() {
        let mut cursor = start.as_str();
        let mut visited: BTreeSet<String> = BTreeSet::new();
        for _ in 0..MAX_PROPERTY_TYPE_REF_DEPTH {
            if !visited.insert(cursor.to_owned()) {
                break;
            }
            if let Some(states) = direct.get(cursor) {
                resolved.insert(
                    start.clone(),
                    ResolvedEnumPropertyType {
                        states: states.clone(),
                        chain: visited,
                    },
                );
                break;
            }
            let Some(next) = aliases.get(cursor) else {
                break;
            };
            cursor = next.as_str();
        }
    }
    resolved
}

fn collect_lifecycle_entries(
    artifacts: &[ArtifactEnvelope],
    enum_prop_types: &BTreeMap<String, ResolvedEnumPropertyType>,
) -> Result<BTreeMap<LifecycleKey, LifecycleBucket>, String> {
    let mut out: BTreeMap<LifecycleKey, LifecycleBucket> = BTreeMap::new();
    for artifact in sorted_artifacts(artifacts) {
        if let Some((key, entry)) = extract_lifecycle_entry(artifact, enum_prop_types)? {
            let bucket = out.entry(key).or_insert_with(|| LifecycleBucket {
                digests: Vec::new(),
                prop_type_refs: BTreeSet::new(),
            });
            bucket.digests.push(entry.digest);
            bucket.prop_type_refs.extend(entry.prop_type_refs);
        }
    }
    for bucket in out.values_mut() {
        bucket.digests.sort();
    }
    Ok(out)
}

fn non_empty_lifecycle_value(value: Option<&JsonValue>) -> Option<&JsonValue> {
    value.filter(|val| {
        !matches!(val, JsonValue::Null) && !val.as_array().is_some_and(<[JsonValue]>::is_empty)
    })
}

fn strip_lifecycle_descriptions(value: &mut Value, depth: usize) {
    if depth >= MAX_JSON_WALK_DEPTH {
        return;
    }
    match value {
        Value::Object(obj) => {
            obj.remove("description");
            if let Some(Value::Array(transitions)) = obj.get_mut("transitions") {
                for transition in transitions {
                    if let Value::Object(t_obj) = transition {
                        t_obj.remove("description");
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_lifecycle_descriptions(item, depth.saturating_add(1));
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn convert_clean_lifecycle_json(
    value: Option<&JsonValue>,
    artifact_id: &str,
) -> Result<Option<Value>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let mut serde_val = crate::ir_json::value_to_serde_finite(raw)
        .ok_or_else(|| format!("unreadable lifecycle snapshot for artifact: {artifact_id}"))?;
    strip_lifecycle_descriptions(&mut serde_val, 0);
    Ok(Some(serde_val))
}

struct ExtractedLifecycleParts {
    key: LifecycleKey,
    clean_lifecycles: Option<Value>,
    enum_states: BTreeMap<String, Vec<String>>,
    prop_type_refs: BTreeSet<String>,
}

struct LifecycleExtractCtx<'a> {
    artifact_id: &'a str,
    has_ext: bool,
    ext_obj: Option<&'a BTreeMap<String, JsonValue>>,
    enum_prop_types: &'a BTreeMap<String, ResolvedEnumPropertyType>,
}

fn extract_lifecycle_entry(
    artifact: &ArtifactEnvelope,
    enum_prop_types: &BTreeMap<String, ResolvedEnumPropertyType>,
) -> Result<Option<(LifecycleKey, LifecycleEntry)>, String> {
    let ArtifactPayload::Entity(payload) = &artifact.payload else {
        return Ok(None);
    };
    let ext_obj = payload
        .0
        .get("extensions")
        .and_then(JsonValue::as_object)
        .and_then(|ext| ext.get(EXTENSION_KEY))
        .and_then(JsonValue::as_object)
        .and_then(|v2| v2.get("object"))
        .and_then(JsonValue::as_object);
    let ext_lifecycle = non_empty_lifecycle_value(ext_obj.and_then(|obj| obj.get("lifecycle")));
    let ext_lifecycles = non_empty_lifecycle_value(ext_obj.and_then(|obj| obj.get("lifecycles")));
    let ctx = LifecycleExtractCtx {
        artifact_id: &artifact.artifact_id,
        has_ext: ext_lifecycle.is_some() || ext_lifecycles.is_some(),
        ext_obj,
        enum_prop_types,
    };

    let mut lc_props: BTreeSet<String> = BTreeSet::new();
    collect_ext_lifecycle_props(ext_lifecycle, ext_lifecycles, &mut lc_props);

    let parts = match crate::ir_json::decode_entity_root_serde(&payload.0) {
        Ok(EntityRoot::V2(v2)) => extract_typed_lifecycle_parts(
            LifecycleKey::Type(v2.object_type.name.0),
            &v2.object_type.lifecycles,
            v2.object_type
                .properties
                .iter()
                .map(|prop| (prop.id.as_str(), &prop.property_type)),
            &mut lc_props,
            &ctx,
        )?,
        Ok(EntityRoot::V2Interface(iface)) => extract_typed_lifecycle_parts(
            LifecycleKey::Type(iface.interface.name.0),
            &iface.interface.lifecycles,
            iface
                .interface
                .properties
                .iter()
                .map(|prop| (prop.id.as_str(), &prop.property_type)),
            &mut lc_props,
            &ctx,
        )?,
        Ok(
            EntityRoot::V2Extension(_) | EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_),
        ) => None,
        Err(_) => extract_fallback_lifecycle_parts(&payload.0, &mut lc_props, &ctx)?,
    };

    let Some(parts) = parts else {
        return Ok(None);
    };
    let clean_ext_lifecycle = convert_clean_lifecycle_json(ext_lifecycle, ctx.artifact_id)?;
    let clean_ext_lifecycles = convert_clean_lifecycle_json(ext_lifecycles, ctx.artifact_id)?;
    let doc = json!({
        "lifecycles": parts.clean_lifecycles,
        "enumStates": parts.enum_states,
        "extLifecycle": clean_ext_lifecycle,
        "extLifecycles": clean_ext_lifecycles,
    });
    let digest = norn_canonical::canonical_json_exact_of(&doc).map_err(|err| {
        format!(
            "unreadable lifecycle snapshot for artifact {}: {err}",
            ctx.artifact_id
        )
    })?;
    Ok(Some((
        parts.key,
        LifecycleEntry {
            digest,
            prop_type_refs: parts.prop_type_refs,
        },
    )))
}

fn extract_typed_lifecycle_parts<'a>(
    key: LifecycleKey,
    lifecycles: &[norn_ir::Lifecycle],
    properties: impl Iterator<Item = (&'a str, &'a PropertyType)>,
    lc_props: &mut BTreeSet<String>,
    ctx: &LifecycleExtractCtx<'_>,
) -> Result<Option<ExtractedLifecycleParts>, String> {
    if lifecycles.is_empty() && !ctx.has_ext {
        return Ok(None);
    }
    for lc in lifecycles {
        lc_props.insert(lc.property.0.clone());
    }
    let clean_lifecycles = if lifecycles.is_empty() {
        None
    } else {
        let mut val = serde_json::to_value(lifecycles).map_err(|err| {
            format!(
                "unreadable lifecycle snapshot for artifact {}: {err}",
                ctx.artifact_id
            )
        })?;
        strip_lifecycle_descriptions(&mut val, 0);
        Some(val)
    };
    let (mut enum_states, mut prop_type_refs) =
        typed_lifecycle_enum_states(lc_props, properties, ctx.enum_prop_types);
    merge_ext_lifecycle_enum_states(
        lc_props,
        ctx.ext_obj,
        ctx.enum_prop_types,
        &mut enum_states,
        &mut prop_type_refs,
    );
    Ok(Some(ExtractedLifecycleParts {
        key,
        clean_lifecycles,
        enum_states,
        prop_type_refs,
    }))
}

fn extract_fallback_lifecycle_parts(
    map: &BTreeMap<String, JsonValue>,
    lc_props: &mut BTreeSet<String>,
    ctx: &LifecycleExtractCtx<'_>,
) -> Result<Option<ExtractedLifecycleParts>, String> {
    let raw_container = map
        .get("objectType")
        .or_else(|| map.get("interface"))
        .and_then(JsonValue::as_object);
    let raw_lifecycles =
        non_empty_lifecycle_value(raw_container.and_then(|obj| obj.get("lifecycles")));
    if raw_lifecycles.is_none() && !ctx.has_ext {
        return Ok(None);
    }
    for lc in obj_array(raw_lifecycles) {
        if let Some(prop) = str_field(lc, "property") {
            lc_props.insert(prop.to_owned());
        }
    }
    let clean_lifecycles = convert_clean_lifecycle_json(raw_lifecycles, ctx.artifact_id)?;
    let mut enum_states = BTreeMap::new();
    let mut prop_type_refs = BTreeSet::new();
    if let Some(container) = raw_container {
        merge_json_property_array_enums(
            lc_props,
            container.get("properties"),
            ctx.enum_prop_types,
            &mut enum_states,
            &mut prop_type_refs,
        );
    }
    merge_ext_lifecycle_enum_states(
        lc_props,
        ctx.ext_obj,
        ctx.enum_prop_types,
        &mut enum_states,
        &mut prop_type_refs,
    );
    let type_name = raw_container
        .and_then(|obj| str_field(obj, "name"))
        .or_else(|| ctx.ext_obj.and_then(|obj| str_field(obj, "name")));
    let key = type_name.map_or_else(
        || LifecycleKey::Artifact(ctx.artifact_id.to_owned()),
        |name| LifecycleKey::Type(name.to_owned()),
    );
    Ok(Some(ExtractedLifecycleParts {
        key,
        clean_lifecycles,
        enum_states,
        prop_type_refs,
    }))
}

fn collect_ext_lifecycle_props(
    ext_lifecycle: Option<&JsonValue>,
    ext_lifecycles: Option<&JsonValue>,
    lc_props: &mut BTreeSet<String>,
) {
    if let Some(obj) = ext_lifecycle.and_then(JsonValue::as_object) {
        let prop = str_field(obj, "property").unwrap_or("status");
        lc_props.insert(prop.to_owned());
    }
    for lc in obj_array(ext_lifecycles) {
        let prop = str_field(lc, "property").unwrap_or("status");
        lc_props.insert(prop.to_owned());
    }
}

fn typed_lifecycle_enum_states<'a>(
    lc_props: &BTreeSet<String>,
    properties: impl Iterator<Item = (&'a str, &'a PropertyType)>,
    enum_prop_types: &BTreeMap<String, ResolvedEnumPropertyType>,
) -> (BTreeMap<String, Vec<String>>, BTreeSet<String>) {
    let mut states = BTreeMap::new();
    let mut refs = BTreeSet::new();
    for (id, prop_type) in properties {
        if !lc_props.contains(id) {
            continue;
        }
        match prop_type {
            PropertyType::Enum { values } => {
                let sorted: BTreeSet<String> =
                    values.iter().map(|entry| entry.value.clone()).collect();
                states.insert(id.to_owned(), sorted.into_iter().collect());
            }
            PropertyType::Ref { name, .. } => {
                refs.insert(name.0.clone());
                if let Some(resolved) = enum_prop_types.get(&name.0) {
                    states.insert(id.to_owned(), resolved.states.clone());
                    refs.extend(resolved.chain.iter().cloned());
                }
            }
            PropertyType::Text { .. }
            | PropertyType::Integer { .. }
            | PropertyType::Decimal { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Boolean {}
            | PropertyType::Timestamp { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {}
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. } => {}
        }
    }
    (states, refs)
}

fn merge_json_property_array_enums(
    lc_props: &BTreeSet<String>,
    properties: Option<&JsonValue>,
    enum_prop_types: &BTreeMap<String, ResolvedEnumPropertyType>,
    states: &mut BTreeMap<String, Vec<String>>,
    refs: &mut BTreeSet<String>,
) {
    for prop in obj_array(properties) {
        let Some(id) = str_field(prop, "id") else {
            continue;
        };
        if !lc_props.contains(id) {
            continue;
        }
        if let Some(ty) = prop.get("type").and_then(JsonValue::as_object) {
            record_json_enum_or_ref(id, ty, enum_prop_types, states, refs);
        }
    }
}

fn merge_ext_lifecycle_enum_states(
    lc_props: &BTreeSet<String>,
    ext_obj: Option<&BTreeMap<String, JsonValue>>,
    enum_prop_types: &BTreeMap<String, ResolvedEnumPropertyType>,
    states: &mut BTreeMap<String, Vec<String>>,
    refs: &mut BTreeSet<String>,
) {
    let Some(props) = ext_obj
        .and_then(|obj| obj.get("properties"))
        .and_then(JsonValue::as_object)
    else {
        return;
    };
    for (id, prop_val) in props {
        if !lc_props.contains(id) || states.contains_key(id) {
            continue;
        }
        if let Some(ty) = prop_val
            .as_object()
            .and_then(|prop| prop.get("type"))
            .and_then(JsonValue::as_object)
        {
            record_json_enum_or_ref(id, ty, enum_prop_types, states, refs);
        }
    }
}

fn record_json_enum_or_ref(
    id: &str,
    ty: &BTreeMap<String, JsonValue>,
    enum_prop_types: &BTreeMap<String, ResolvedEnumPropertyType>,
    states: &mut BTreeMap<String, Vec<String>>,
    refs: &mut BTreeSet<String>,
) {
    if let Some(values) = json_enum_values(ty) {
        states.insert(id.to_owned(), values);
    } else if str_field(ty, "kind") == Some("ref")
        && let Some(target) = str_field(ty, "name")
    {
        refs.insert(target.to_owned());
        if let Some(resolved) = enum_prop_types.get(target) {
            states.insert(id.to_owned(), resolved.states.clone());
            refs.extend(resolved.chain.iter().cloned());
        }
    }
}

fn json_enum_values(ty: &BTreeMap<String, JsonValue>) -> Option<Vec<String>> {
    if str_field(ty, "kind") != Some("enum") {
        return None;
    }
    let items = ty.get("values").and_then(JsonValue::as_array)?;
    let mut states = BTreeSet::new();
    for item in items {
        if let Some(s) = item.as_str() {
            if !s.is_empty() {
                states.insert(s.to_owned());
            }
        } else if let Some(s) = item.as_object().and_then(|obj| str_field(obj, "value")) {
            states.insert(s.to_owned());
        }
    }
    Some(states.into_iter().collect())
}

fn defined_type_names(symbols: &ArtifactSymbols) -> Vec<String> {
    symbols
        .defines
        .iter()
        .filter_map(|sym| match sym {
            Symbol::Type(name) => Some(name.clone()),
            Symbol::Artifact(_)
            | Symbol::PropertyType(_)
            | Symbol::Marking(_)
            | Symbol::Action(_)
            | Symbol::Policy(_)
            | Symbol::View(_)
            | Symbol::Law(_)
            | Symbol::Rule(_)
            | Symbol::Setting(_)
            | Symbol::Connector(_)
            | Symbol::Goal(_)
            | Symbol::Widget(_)
            | Symbol::SourceSchema(_)
            | Symbol::Concept(_) => None,
        })
        .collect()
}

fn expand_lifecycle_affected_types(
    after_extracted: &[(&ArtifactEnvelope, ArtifactSymbols)],
    direct_changed_types: &BTreeSet<String>,
) -> BTreeSet<String> {
    if direct_changed_types.is_empty() {
        return BTreeSet::new();
    }
    let mut subtypes_by_parent: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, symbols) in after_extracted {
        let defined_types = defined_type_names(symbols);
        for parent in &symbols.inherits_types {
            subtypes_by_parent
                .entry(parent.clone())
                .or_default()
                .extend(defined_types.iter().cloned());
        }
    }

    let mut affected = direct_changed_types.clone();
    let mut queue: Vec<String> = affected.iter().cloned().collect();
    while let Some(ty) = queue.pop() {
        if let Some(children) = subtypes_by_parent.get(&ty) {
            for child in children {
                if affected.insert(child.clone()) {
                    queue.push(child.clone());
                }
            }
        }
    }
    affected
}

fn extract_artifact_symbols(artifact: &ArtifactEnvelope) -> ArtifactSymbols {
    let mut out = ArtifactSymbols::default();
    if !artifact.artifact_id.is_empty() {
        out.defines
            .insert(Symbol::Artifact(artifact.artifact_id.clone()));
    }
    let map = artifact.payload.as_object_map();
    match &artifact.payload {
        ArtifactPayload::Entity(_) => extract_entity_symbols(map, &mut out),
        ArtifactPayload::Action(_) => extract_action_symbols(map, &mut out),
        ArtifactPayload::Policy(_) => extract_policy_symbols(map, &mut out),
        ArtifactPayload::Law(_) => extract_law_symbols(map, &mut out),
        ArtifactPayload::Derived(_) => extract_derived_symbols(map, &mut out),
        ArtifactPayload::Rule(_) => extract_rule_artifact_symbols(map, &mut out),
        ArtifactPayload::BusinessPack(_) => extract_business_pack_symbols(map, &mut out),
        ArtifactPayload::Membership(_) => extract_membership_symbols(map, &mut out),
        ArtifactPayload::Labels(_) => extract_labels_symbols(map, &mut out),
        ArtifactPayload::Setting(_) => extract_setting_symbols(map, &mut out),
        ArtifactPayload::Connector(_) => extract_connector_symbols(artifact, map, &mut out),
        ArtifactPayload::Mapping(_) => extract_mapping_symbols(map, &mut out),
        ArtifactPayload::Relation(_) => extract_relation_symbols(map, &mut out),
        ArtifactPayload::Widget(_) => extract_widget_symbols(map, &mut out),
        ArtifactPayload::Model(_) => extract_model_symbols(map, &mut out),
        ArtifactPayload::SourceSchema(_) => extract_source_schema_symbols(artifact, map, &mut out),
        ArtifactPayload::DefinedConcept(_) => extract_concept_symbols(map, &mut out),
        ArtifactPayload::Customization(_) => extract_customization_symbols(map, &mut out),
    }
    extract_v2_extension_symbols(&artifact.kind(), map, &mut out);
    out
}

fn extract_entity_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Ok(root) = crate::ir_json::decode_entity_root_serde(map) {
        match root {
            EntityRoot::V2(v2) => extract_object_type_symbols(&v2.object_type, out),
            EntityRoot::V2Interface(iface) => extract_interface_symbols(&iface.interface, out),
            EntityRoot::V2Extension(ext) => {
                extract_object_type_extension_symbols(&ext.object_type_extension, out);
            }
            EntityRoot::V2PropertyTypes(catalog) => {
                for pt in &catalog.property_types {
                    out.defines.insert(Symbol::PropertyType(pt.name.0.clone()));
                    collect_property_type_refs(&pt.property_type, out);
                    for marking in &pt.markings {
                        out.references.insert(Symbol::Marking(marking.0.clone()));
                    }
                }
            }
            EntityRoot::V2Markings(catalog) => {
                for marking in &catalog.markings {
                    out.defines.insert(Symbol::Marking(marking.id.0.clone()));
                }
            }
        }
        return;
    }
    extract_entity_fallback_symbols(map, out);
}

fn extract_object_type_symbols(def: &norn_ir::ObjectTypeDef, out: &mut ArtifactSymbols) {
    out.defines.insert(Symbol::Type(def.name.0.clone()));
    if let ResourceStatus::Deprecated {
        replaced_by: Some(replacement),
        ..
    } = &def.status
    {
        out.references.insert(Symbol::Type(replacement.0.clone()));
    }
    if let Some(parent) = &def.extends {
        out.references.insert(Symbol::Type(parent.0.clone()));
        out.inherits_types.insert(parent.0.clone());
        out.lifecycle_subject_types.insert(parent.0.clone());
    }
    for iface in &def.implements {
        out.references.insert(Symbol::Type(iface.0.clone()));
        out.inherits_types.insert(iface.0.clone());
        out.lifecycle_subject_types.insert(iface.0.clone());
    }
    if let Some(concept) = &def.concept_id {
        out.references.insert(Symbol::Concept(concept.0.clone()));
    }
    for marking in &def.markings {
        out.references.insert(Symbol::Marking(marking.0.clone()));
    }
    for waiver in &def.distinct_from {
        out.references.insert(Symbol::Type(waiver.target.0.clone()));
    }
    for prop in &def.properties {
        collect_property_refs(prop, out);
    }
    for link in &def.links {
        out.references.insert(Symbol::Type(link.target.0.clone()));
        for prop in &link.properties {
            collect_property_refs(prop, out);
        }
    }
    for owned in &def.owned_collections {
        out.references
            .insert(Symbol::Type(owned.child_type.0.clone()));
    }
    for key in &def.identity {
        if let Some(policy) = key
            .rule
            .as_ref()
            .and_then(|rule| rule.match_policy.as_ref())
        {
            out.references.insert(Symbol::Policy(policy.0.clone()));
        }
    }
    for inv in &def.invariants {
        out.defines.insert(Symbol::Law(inv.id.0.clone()));
        out.defines.insert(Symbol::Law(Invariant::law_id(
            def.name.as_str(),
            inv.id.as_str(),
        )));
        extract_rule_v3_refs(&inv.rule, out, false);
    }
    for lc in &def.lifecycles {
        for transition in &lc.transitions {
            for guard in &transition.guards {
                extract_core_program_refs(guard, out);
            }
        }
    }
}

fn extract_interface_symbols(def: &norn_ir::InterfaceDef, out: &mut ArtifactSymbols) {
    out.defines.insert(Symbol::Type(def.name.0.clone()));
    if let ResourceStatus::Deprecated {
        replaced_by: Some(replacement),
        ..
    } = &def.status
    {
        out.references.insert(Symbol::Type(replacement.0.clone()));
    }
    for parent in &def.extends {
        out.references.insert(Symbol::Type(parent.0.clone()));
        out.inherits_types.insert(parent.0.clone());
        out.lifecycle_subject_types.insert(parent.0.clone());
    }
    for other in &def.disjoint_with {
        out.references.insert(Symbol::Type(other.0.clone()));
    }
    for marking in &def.markings {
        out.references.insert(Symbol::Marking(marking.0.clone()));
    }
    for prop in &def.properties {
        collect_property_type_refs(&prop.property_type, out);
        for marking in &prop.markings {
            out.references.insert(Symbol::Marking(marking.0.clone()));
        }
    }
    for link in &def.links {
        out.references.insert(Symbol::Type(link.target.0.clone()));
    }
    for inv in &def.invariants {
        out.defines.insert(Symbol::Law(inv.id.0.clone()));
        out.defines.insert(Symbol::Law(Invariant::law_id(
            def.name.as_str(),
            inv.id.as_str(),
        )));
        extract_rule_v3_refs(&inv.rule, out, false);
    }
    for lc in &def.lifecycles {
        for transition in &lc.transitions {
            for guard in &transition.guards {
                extract_core_program_refs(guard, out);
            }
        }
    }
}

fn extract_object_type_extension_symbols(
    ext: &norn_ir::ObjectTypeExtension,
    out: &mut ArtifactSymbols,
) {
    out.references.insert(Symbol::Type(ext.target.0.clone()));
    for prop in &ext.properties {
        collect_property_refs(prop, out);
    }
    for link in &ext.links {
        out.references.insert(Symbol::Type(link.target.0.clone()));
        for prop in &link.properties {
            collect_property_refs(prop, out);
        }
    }
}

fn extract_entity_fallback_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(obj) = map.get("objectType").and_then(JsonValue::as_object) {
        extract_json_object_type_fallback(obj, out);
    }
    if let Some(iface) = map.get("interface").and_then(JsonValue::as_object) {
        extract_json_interface_fallback(iface, out);
    }
    if let Some(ext) = map
        .get("objectTypeExtension")
        .and_then(JsonValue::as_object)
    {
        if let Some(target) = str_field(ext, "target") {
            out.references.insert(Symbol::Type(target.to_owned()));
        }
        for link in obj_array(ext.get("links")) {
            if let Some(target) = str_field(link, "target") {
                out.references.insert(Symbol::Type(target.to_owned()));
            }
            for prop in obj_array(link.get("properties")) {
                extract_json_property_refs(prop, out);
            }
        }
        for prop in obj_array(ext.get("properties")) {
            extract_json_property_refs(prop, out);
        }
    }
    for pt in obj_array(map.get("propertyTypes")) {
        if let Some(name) = str_field(pt, "name") {
            out.defines.insert(Symbol::PropertyType(name.to_owned()));
        }
        extract_json_property_refs(pt, out);
    }
    for marking in obj_array(map.get("markings")) {
        if let Some(id) = str_field(marking, "id") {
            out.defines.insert(Symbol::Marking(id.to_owned()));
        }
    }
}

fn extract_json_object_type_fallback(obj: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    let type_name = str_field(obj, "name");
    if let Some(name) = type_name {
        out.defines.insert(Symbol::Type(name.to_owned()));
    }
    extract_json_status_replacement(obj, out);
    if let Some(parent) = str_field(obj, "extends") {
        out.references.insert(Symbol::Type(parent.to_owned()));
        out.inherits_types.insert(parent.to_owned());
        out.lifecycle_subject_types.insert(parent.to_owned());
    }
    for iface in str_array(obj.get("implements")) {
        out.references.insert(Symbol::Type(iface.to_owned()));
        out.inherits_types.insert(iface.to_owned());
        out.lifecycle_subject_types.insert(iface.to_owned());
    }
    if let Some(concept) = str_field(obj, "conceptId") {
        out.references.insert(Symbol::Concept(concept.to_owned()));
    }
    for marking in str_array(obj.get("markings")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
    for waiver in obj_array(obj.get("distinctFrom")) {
        if let Some(target) = str_field(waiver, "target") {
            out.references.insert(Symbol::Type(target.to_owned()));
        }
    }
    for prop in obj_array(obj.get("properties")) {
        extract_json_property_refs(prop, out);
    }
    for link in obj_array(obj.get("links")) {
        if let Some(target) = str_field(link, "target") {
            out.references.insert(Symbol::Type(target.to_owned()));
        }
        for prop in obj_array(link.get("properties")) {
            extract_json_property_refs(prop, out);
        }
    }
    for owned in obj_array(obj.get("ownedCollections")) {
        if let Some(child) = str_field(owned, "childType") {
            out.references.insert(Symbol::Type(child.to_owned()));
        }
    }
    for key in obj_array(obj.get("identity")) {
        if let Some(policy) = key
            .get("rule")
            .and_then(JsonValue::as_object)
            .and_then(|rule| str_field(rule, "matchPolicy"))
        {
            out.references.insert(Symbol::Policy(policy.to_owned()));
        }
    }
    extract_json_invariants_and_lifecycle_guards(type_name, obj, out);
}

fn extract_json_interface_fallback(iface: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    let type_name = str_field(iface, "name");
    if let Some(name) = type_name {
        out.defines.insert(Symbol::Type(name.to_owned()));
    }
    extract_json_status_replacement(iface, out);
    for parent in str_array(iface.get("extends")) {
        out.references.insert(Symbol::Type(parent.to_owned()));
        out.inherits_types.insert(parent.to_owned());
        out.lifecycle_subject_types.insert(parent.to_owned());
    }
    for other in str_array(iface.get("disjointWith")) {
        out.references.insert(Symbol::Type(other.to_owned()));
    }
    for marking in str_array(iface.get("markings")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
    for prop in obj_array(iface.get("properties")) {
        extract_json_property_refs(prop, out);
    }
    for link in obj_array(iface.get("links")) {
        if let Some(target) = str_field(link, "target") {
            out.references.insert(Symbol::Type(target.to_owned()));
        }
    }
    extract_json_invariants_and_lifecycle_guards(type_name, iface, out);
}

fn extract_json_status_replacement(
    container: &BTreeMap<String, JsonValue>,
    out: &mut ArtifactSymbols,
) {
    if let Some(status) = container.get("status").and_then(JsonValue::as_object)
        && let Some(replaced_by) = str_field(status, "replacedBy")
    {
        out.references.insert(Symbol::Type(replaced_by.to_owned()));
    }
}

fn extract_json_invariants_and_lifecycle_guards(
    type_name: Option<&str>,
    container: &BTreeMap<String, JsonValue>,
    out: &mut ArtifactSymbols,
) {
    for inv in obj_array(container.get("invariants")) {
        if let Some(id) = str_field(inv, "id") {
            out.defines.insert(Symbol::Law(id.to_owned()));
            if let Some(name) = type_name {
                out.defines.insert(Symbol::Law(Invariant::law_id(name, id)));
            }
        }
        if let Some(rule) = inv.get("rule") {
            extract_json_rule_v3_refs(rule, out, false);
        }
    }
    for lc in obj_array(container.get("lifecycles")) {
        for transition in obj_array(lc.get("transitions")) {
            for guard in array_items(transition.get("guards")) {
                extract_json_core_program_refs(guard, out);
            }
        }
    }
}

fn extract_json_property_refs(prop: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for marking in str_array(prop.get("markings")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
    if let Some(ty) = prop.get("type").and_then(JsonValue::as_object) {
        extract_json_property_type_refs(ty, out, 0);
    }
    if let Some(computed) = prop.get("computed") {
        extract_json_core_program_refs(computed, out);
    }
}

fn extract_json_property_type_refs(
    ty: &BTreeMap<String, JsonValue>,
    out: &mut ArtifactSymbols,
    depth: usize,
) {
    if depth >= MAX_JSON_WALK_DEPTH {
        return;
    }
    if str_field(ty, "kind") == Some("ref")
        && let Some(name) = str_field(ty, "name")
    {
        out.references.insert(Symbol::PropertyType(name.to_owned()));
    }
    for member in obj_array(ty.get("members")) {
        if let Some(member_ty) = member.get("type").and_then(JsonValue::as_object) {
            extract_json_property_type_refs(member_ty, out, depth.saturating_add(1));
        }
    }
}

fn collect_property_refs(prop: &norn_ir::Property, out: &mut ArtifactSymbols) {
    collect_property_type_refs(&prop.property_type, out);
    for marking in &prop.markings {
        out.references.insert(Symbol::Marking(marking.0.clone()));
    }
    if let Some(computed) = &prop.computed {
        extract_core_program_refs(computed, out);
    }
}

fn collect_property_type_refs(prop_type: &PropertyType, out: &mut ArtifactSymbols) {
    match prop_type {
        PropertyType::Ref { name, .. } => {
            out.references.insert(Symbol::PropertyType(name.0.clone()));
        }
        PropertyType::Record { members } => {
            for member in members {
                collect_property_type_refs(&member.property_type, out);
            }
        }
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Enum { .. }
        | PropertyType::JsonExt { .. } => {}
    }
}

fn extract_action_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Ok(root) = crate::ir_json::decode_action_root_ir(map) {
        extract_typed_action_symbols(&root, out);
        return;
    }
    extract_action_fallback_symbols(map, out);
}

fn extract_action_fallback_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(id) = str_field(map, "actionId") {
        out.defines.insert(Symbol::Action(id.to_owned()));
    }
    for write in obj_array(map.get("writes")) {
        if let Some(kind) = str_field(write, "entityKind") {
            out.references.insert(Symbol::Type(kind.to_owned()));
            out.lifecycle_subject_types.insert(kind.to_owned());
        }
    }
    extract_slice_array_refs(map.get("slice"), out, true);
    for agg in obj_array(map.get("aggregates")) {
        if let Some(ty) = str_field(agg, "objectType") {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
    }
    for link in obj_array(map.get("createLinks")) {
        if let Some(ty) = str_field(link, "targetType") {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
        if let Some(ty) = link
            .get("source")
            .and_then(JsonValue::as_object)
            .and_then(|src| str_field(src, "objectType"))
        {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
    }
    if let Some(id) = map
        .get("synchronousRule")
        .and_then(JsonValue::as_object)
        .and_then(|rule| str_field(rule, "artifactId"))
    {
        out.references.insert(Symbol::Artifact(id.to_owned()));
    }
    if let Some(id) = map
        .get("compensation")
        .and_then(JsonValue::as_object)
        .and_then(|comp| str_field(comp, "actionId"))
    {
        out.references.insert(Symbol::Action(id.to_owned()));
    }
    if let Some(access) = map.get("access") {
        if let Some(id) = access.as_str() {
            out.references.insert(Symbol::Policy(id.to_owned()));
        } else if let Some(obj) = access.as_object()
            && let Some(id) = str_field(obj, "artifactId")
        {
            out.references.insert(Symbol::Artifact(id.to_owned()));
        }
    }
    extract_action_fallback_programs(map, out);
}

fn extract_action_fallback_programs(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(eff) = map.get("effectProgram").and_then(JsonValue::as_object) {
        if let Some(kind) = str_field(eff, "objectKind") {
            out.references.insert(Symbol::Type(kind.to_owned()));
            out.lifecycle_subject_types.insert(kind.to_owned());
        }
        if let Some(id) = str_field(eff, "entityArtifactId") {
            out.references.insert(Symbol::Artifact(id.to_owned()));
        }
        for col in obj_array(eff.get("collections")) {
            for pre in array_items(col.get("preconditions")) {
                extract_json_core_program_refs(pre, out);
            }
            if let Some(derives) = col.get("derive").and_then(JsonValue::as_object) {
                for expr in derives.values() {
                    extract_json_core_program_refs(expr, out);
                }
            }
        }
    }
    for command in obj_array(map.get("commands")) {
        if let Some(connector) = str_field(command, "connector") {
            out.references
                .insert(Symbol::Connector(connector.to_owned()));
        }
        extract_json_command_programs(command, out);
    }
    for pre in array_items(map.get("preconditions")) {
        extract_json_core_program_refs(pre, out);
    }
    for derive in obj_array(map.get("derive")) {
        if let Some(expr) = derive.get("expression") {
            extract_json_core_program_refs(expr, out);
        }
    }
}

fn extract_typed_action_symbols(root: &ActionRoot, out: &mut ArtifactSymbols) {
    if !root.action_id.is_empty() {
        out.defines.insert(Symbol::Action(root.action_id.clone()));
    }
    for write in &root.writes {
        out.references
            .insert(Symbol::Type(write.entity_kind.clone()));
        out.lifecycle_subject_types
            .insert(write.entity_kind.clone());
    }
    for slice in &root.slice {
        extract_slice_decl_refs(slice, out, true);
    }
    for agg in &root.aggregates {
        out.references
            .insert(Symbol::Type(agg.object_type.0.clone()));
        out.lifecycle_subject_types
            .insert(agg.object_type.0.clone());
    }
    if let Some(effect) = &root.effect_program {
        let target = effect.target();
        out.references
            .insert(Symbol::Type(target.object_kind.to_owned()));
        out.lifecycle_subject_types
            .insert(target.object_kind.to_owned());
        out.references
            .insert(Symbol::Artifact(target.entity_artifact_id.to_owned()));
        if let ActionEffectProgram::MutateParentWithRows { collections, .. } = effect {
            for collection in collections {
                for pre in &collection.preconditions {
                    extract_core_program_refs(pre, out);
                }
                for derive in collection.derive.values() {
                    extract_core_program_refs(derive, out);
                }
            }
        }
    }
    for link in &root.create_links {
        out.references
            .insert(Symbol::Type(link.target_type.clone()));
        out.lifecycle_subject_types.insert(link.target_type.clone());
        if let Some(source) = &link.source {
            out.references
                .insert(Symbol::Type(source.object_type.clone()));
            out.lifecycle_subject_types
                .insert(source.object_type.clone());
        }
    }
    if let Some(rule) = &root.synchronous_rule {
        out.references
            .insert(Symbol::Artifact(rule.artifact_id.clone()));
    }
    if let Some(comp) = &root.compensation {
        out.references
            .insert(Symbol::Action(comp.action_id.clone()));
    }
    if let Some(access) = &root.access {
        out.references
            .insert(Symbol::Artifact(access.artifact_id.clone()));
    }
    for command in &root.commands {
        out.references
            .insert(Symbol::Connector(command.connector.clone()));
        if let Some(name) = &command.name {
            extract_core_program_refs(name, out);
        }
        for field in command.fields.values() {
            extract_core_program_refs(field, out);
        }
        if let Some(expected_modified) = &command.expected_modified {
            extract_core_program_refs(expected_modified, out);
        }
        for merge in &command.child_merges {
            extract_core_program_refs(&merge.ownership_value, out);
            extract_core_program_refs(&merge.rows, out);
        }
    }
    for pre in &root.preconditions {
        extract_core_program_refs(pre, out);
    }
    for derive in &root.derive {
        extract_core_program_refs(&derive.expression, out);
    }
}

fn extract_policy_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Ok(root) = crate::ir_json::decode_policy_root_ir(map) {
        match root {
            PolicyRoot::Access(access) => {
                if !access.policy_id.is_empty() {
                    out.defines.insert(Symbol::Policy(access.policy_id.clone()));
                }
                for rule in &access.rules {
                    record_policy_resource(&rule.resource_type.0, out);
                    for action in &rule.actions {
                        record_policy_action(action, out);
                    }
                    extract_access_conditions(&rule.all_of, out);
                }
                for generic in &access.generic_rules {
                    extract_access_conditions(&generic.all_of, out);
                }
                for sod in &access.separation_of_duties {
                    extract_sod_refs(sod, out);
                }
            }
            PolicyRoot::Obligations(obligations) => {
                if !obligations.policy_id.is_empty() {
                    out.defines
                        .insert(Symbol::Policy(obligations.policy_id.clone()));
                }
                for obligation in &obligations.obligations {
                    record_policy_applies_to(&obligation.applies_to, out);
                }
                if let Some(applies_to) = &obligations.approval.applies_to {
                    record_policy_applies_to(applies_to, out);
                }
            }
            PolicyRoot::Approval(approval) => {
                if !approval.policy_id.is_empty() {
                    out.defines
                        .insert(Symbol::Policy(approval.policy_id.clone()));
                }
                record_policy_applies_to(&approval.applies_to, out);
            }
        }
        return;
    }
    extract_policy_fallback_symbols(map, out);
}

fn extract_policy_fallback_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(id) = str_field(map, "policyId") {
        out.defines.insert(Symbol::Policy(id.to_owned()));
    }
    if let Some(applies_to) = str_field(map, "appliesTo") {
        record_policy_applies_to(applies_to, out);
    }
    for obligation in obj_array(map.get("obligations")) {
        if let Some(applies_to) = str_field(obligation, "appliesTo") {
            record_policy_applies_to(applies_to, out);
        }
    }
    for rule in obj_array(map.get("rules")) {
        if let Some(res) = str_field(rule, "resourceType") {
            record_policy_resource(res, out);
        }
        for action in str_array(rule.get("actions")) {
            record_policy_action(action, out);
        }
        extract_json_access_conditions(rule.get("allOf"), out);
    }
    for generic in obj_array(map.get("genericRules")) {
        extract_json_access_conditions(generic.get("allOf"), out);
    }
    for sod in obj_array(map.get("separationOfDuties")) {
        if let Some(action) = str_field(sod, "action") {
            record_policy_action(action, out);
        }
        if let Some(res) = str_field(sod, "resourceType") {
            record_policy_resource(res, out);
        }
        for approval_action in str_array(sod.get("approvalActions")) {
            record_policy_action(approval_action, out);
        }
        if let Some(approval_res) = str_field(sod, "approvalResourceType") {
            record_policy_resource(approval_res, out);
        }
    }
}

fn extract_json_access_conditions(value: Option<&JsonValue>, out: &mut ArtifactSymbols) {
    for cond in obj_array(value) {
        if let Some(marking) = cond.get("marking").and_then(JsonValue::as_object) {
            for m in str_array(marking.get("anyOf")) {
                out.references.insert(Symbol::Marking(m.to_owned()));
            }
        }
    }
}

fn record_policy_applies_to(target: &str, out: &mut ArtifactSymbols) {
    if target.is_empty() || target == "*" {
        return;
    }
    record_policy_action(target, out);
    record_policy_resource(target, out);
    out.references.insert(Symbol::Artifact(target.to_owned()));
}

fn record_policy_resource(resource_type: &str, out: &mut ArtifactSymbols) {
    if !resource_type.is_empty()
        && resource_type != norn_ir::access::MARKING_RESOURCE_TYPE
        && resource_type != norn_ir::access::AUDIT_RESOURCE
        && resource_type != norn_ir::access::REFUSAL_DETAIL_RESOURCE
    {
        out.references
            .insert(Symbol::Type(resource_type.to_owned()));
    }
}

fn record_policy_action(action: &str, out: &mut ArtifactSymbols) {
    if !action.is_empty() && action != "*" && !action.starts_with("norn.") {
        out.references.insert(Symbol::Action(action.to_owned()));
    }
}

fn extract_access_conditions(conditions: &[AccessCondition], out: &mut ArtifactSymbols) {
    for cond in conditions {
        match cond {
            AccessCondition::Marking(marking) => {
                for id in &marking.any_of {
                    out.references.insert(Symbol::Marking(id.0.clone()));
                }
            }
            AccessCondition::Role(_)
            | AccessCondition::Rel(_)
            | AccessCondition::Context(_)
            | AccessCondition::Resource(_)
            | AccessCondition::Entitlement(_) => {}
        }
    }
}

fn extract_sod_refs(sod: &SeparationOfDutiesDecl, out: &mut ArtifactSymbols) {
    match sod {
        SeparationOfDutiesDecl::IndependentActor {
            action,
            resource_type,
            ..
        }
        | SeparationOfDutiesDecl::EmergencyStop {
            action,
            resource_type,
            ..
        } => {
            record_policy_action(action, out);
            record_policy_resource(&resource_type.0, out);
        }
        SeparationOfDutiesDecl::PriorApproval {
            action,
            resource_type,
            approval_actions,
            approval_resource_type,
            ..
        } => {
            record_policy_action(action, out);
            record_policy_resource(&resource_type.0, out);
            for approval in approval_actions {
                record_policy_action(approval, out);
            }
            if let Some(approval_type) = approval_resource_type {
                record_policy_resource(&approval_type.0, out);
            }
        }
    }
}

fn extract_law_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for key in ["id", "lawId", "ruleId"] {
        if let Some(id) = str_field(map, key) {
            out.defines.insert(Symbol::Law(id.to_owned()));
        }
    }
    for key in ["subject", "objectType"] {
        if let Some(ty) = str_field(map, key) {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
    }
    if let Some(scope) = map.get("scope").and_then(JsonValue::as_object) {
        for ty in str_array(scope.get("objectTypes")) {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
        if let Some(root) = scope.get("root").and_then(JsonValue::as_object)
            && let Some(id) = str_field(root, "id")
        {
            if str_field(root, "kind") == Some("action") {
                out.references.insert(Symbol::Action(id.to_owned()));
            } else {
                out.references.insert(Symbol::Type(id.to_owned()));
                out.lifecycle_subject_types.insert(id.to_owned());
            }
        }
    }
    for marking in str_array(map.get("markings")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
    extract_slice_array_refs(map.get("slice"), out, true);
    if let Some(program) = map.get("program") {
        extract_json_core_program_refs(program, out);
    }
    if let Some(expr) = map
        .get("response")
        .and_then(JsonValue::as_object)
        .and_then(|resp| resp.get("expression"))
    {
        extract_json_core_program_refs(expr, out);
    }
}

fn extract_derived_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(value) = crate::ir_json::object_to_serde_finite(map)
        && let Ok(view) = serde_json::from_value::<ViewIrV2>(value)
    {
        extract_view_v2_symbols(&view, out);
        return;
    }
    for key in ["viewId", "derivedId", "id"] {
        if let Some(id) = str_field(map, key) {
            out.defines.insert(Symbol::View(id.to_owned()));
        }
    }
    for key in ["from", "objectType", "sourceObjectType", "entityKind"] {
        if let Some(ty) = str_field(map, key) {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
    }
    for key in ["sourceTypes", "objectTypes"] {
        for ty in str_array(map.get(key)) {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
    }
    for join in obj_array(map.get("joins")) {
        if let Some(target) = str_field(join, "target") {
            out.references.insert(Symbol::Type(target.to_owned()));
            out.lifecycle_subject_types.insert(target.to_owned());
        }
    }
    if let Some(access) = str_field(map, "access") {
        out.references.insert(Symbol::Policy(access.to_owned()));
    }
    for marking in str_array(map.get("markings")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
    if let Some(filter) = map.get("filter") {
        extract_json_rule_v3_refs(filter, out, true);
    }
    for col in obj_array(map.get("select")) {
        if let Some(rule) = col
            .get("value")
            .and_then(JsonValue::as_object)
            .and_then(|val| val.get("rule"))
        {
            extract_json_rule_v3_refs(rule, out, true);
        }
    }
}

fn extract_view_v2_symbols(view: &ViewIrV2, out: &mut ArtifactSymbols) {
    if !view.view_id.is_empty() {
        out.defines.insert(Symbol::View(view.view_id.clone()));
    }
    out.references.insert(Symbol::Type(view.from.0.clone()));
    out.lifecycle_subject_types.insert(view.from.0.clone());
    for join in &view.joins {
        out.references.insert(Symbol::Type(join.target.0.clone()));
        out.lifecycle_subject_types.insert(join.target.0.clone());
    }
    if let Some(access) = &view.access {
        out.references.insert(Symbol::Policy(access.clone()));
    }
    if let Some(filter) = &view.filter {
        extract_rule_v3_refs(filter, out, true);
    }
    for col in &view.select {
        if let ViewValue::Computed { rule } = &col.value {
            extract_rule_v3_refs(rule, out, true);
        }
    }
}

fn extract_rule_artifact_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(id) = str_field(map, "ruleId") {
        out.defines.insert(Symbol::Rule(id.to_owned()));
    }
    extract_slice_array_refs(map.get("slice"), out, false);
    if let Some(program) = map.get("program") {
        extract_json_core_program_refs(program, out);
    }
}

fn extract_business_pack_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for member in obj_array(map.get("artifacts")) {
        if let Some(id) = str_field(member, "artifactId") {
            out.references.insert(Symbol::Artifact(id.to_owned()));
        }
    }
    for instance in obj_array(map.get("instances")) {
        extract_pack_instance_refs(instance, out, 0);
    }
}

fn extract_pack_instance_refs(
    instance: &BTreeMap<String, JsonValue>,
    out: &mut ArtifactSymbols,
    depth: usize,
) {
    if depth >= MAX_PACK_INSTANCE_DEPTH {
        return;
    }
    if let Some(pack) = instance.get("pack").and_then(JsonValue::as_object)
        && let Some(id) = str_field(pack, "artifactId")
    {
        out.references.insert(Symbol::Artifact(id.to_owned()));
    }
    if let Some(imports) = instance.get("imports").and_then(JsonValue::as_object) {
        for imported in imports.values().filter_map(JsonValue::as_object) {
            extract_pack_instance_refs(imported, out, depth.saturating_add(1));
        }
    }
    for nested in obj_array(instance.get("instances")) {
        extract_pack_instance_refs(nested, out, depth.saturating_add(1));
    }
}

fn extract_membership_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Ok(root) = crate::ir_json::decode_membership_root_ir(map) {
        out.references.insert(Symbol::Type(root.object_type.0));
        return;
    }
    if let Some(ty) = str_field(map, "objectType") {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
}

fn extract_labels_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    let Some(value) = crate::ir_json::object_to_serde_finite(map) else {
        return;
    };
    let Ok(root) = serde_json::from_value::<LabelCatalogRoot>(value) else {
        return;
    };
    for entry in &root.entries {
        match &entry.target {
            LabelTarget::ObjectType { object_type }
            | LabelTarget::Property { object_type, .. }
            | LabelTarget::EnumValue { object_type, .. } => {
                out.references.insert(Symbol::Type(object_type.clone()));
            }
            LabelTarget::Action { action_id } => {
                out.references.insert(Symbol::Action(action_id.clone()));
            }
            LabelTarget::Rule { rule_id } => {
                out.references.insert(Symbol::Rule(rule_id.clone()));
            }
            LabelTarget::Law { law_id } => {
                out.references.insert(Symbol::Law(law_id.clone()));
            }
            LabelTarget::Page { widget_id, .. } => {
                out.references.insert(Symbol::Widget(widget_id.clone()));
            }
            LabelTarget::UiString { .. } | LabelTarget::Refusal { .. } => {}
        }
    }
}

fn extract_setting_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Ok(root) = crate::ir_json::decode_setting_root_ir(map) {
        extract_typed_setting_symbols(&root, out);
        return;
    }
    if let Some(key) = str_field(map, "settingKey") {
        out.defines.insert(Symbol::Setting(key.to_owned()));
    }
    if let Some(sup) = map.get("supersedes").and_then(JsonValue::as_object)
        && let Some(id) = str_field(sup, "artifactId")
    {
        out.references.insert(Symbol::Artifact(id.to_owned()));
    }
}

fn extract_typed_setting_symbols(root: &SettingRoot, out: &mut ArtifactSymbols) {
    if !root.setting_key.is_empty() {
        out.defines
            .insert(Symbol::Setting(root.setting_key.clone()));
    }
    if let Some(sup) = &root.supersedes {
        out.references
            .insert(Symbol::Artifact(sup.artifact_id.clone()));
    }
}

fn extract_connector_symbols(
    artifact: &ArtifactEnvelope,
    map: &BTreeMap<String, JsonValue>,
    out: &mut ArtifactSymbols,
) {
    if !artifact.artifact_id.is_empty() {
        out.defines
            .insert(Symbol::Connector(artifact.artifact_id.clone()));
    }
    if !artifact.name.is_empty() {
        out.defines.insert(Symbol::Connector(artifact.name.clone()));
    }
    if let Some(id) = str_field(map, "connectorId") {
        out.defines.insert(Symbol::Connector(id.to_owned()));
    }
    for mapping in obj_array(map.get("mappings")) {
        for key in ["targetObjectKind", "targetType", "objectType", "entityKind"] {
            if let Some(target) = str_field(mapping, key) {
                out.references.insert(Symbol::Type(target.to_owned()));
            }
        }
    }
}

fn extract_mapping_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for key in ["targetObjectKind", "targetType", "objectType", "entityKind"] {
        if let Some(ty) = str_field(map, key) {
            out.references.insert(Symbol::Type(ty.to_owned()));
        }
    }
    if let Some(target) = map.get("target").and_then(JsonValue::as_object)
        && let Some(ty) = str_field(target, "objectType")
    {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
    for key in ["sourceSchema", "sourceSchemaId"] {
        if let Some(id) = str_field(map, key) {
            out.references.insert(Symbol::SourceSchema(id.to_owned()));
            out.references.insert(Symbol::Artifact(id.to_owned()));
        }
    }
    for marking in str_array(map.get("markings")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
}

fn extract_relation_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for key in ["from", "to", "sourceType", "targetType"] {
        if let Some(ty) = str_field(map, key) {
            out.references.insert(Symbol::Type(ty.to_owned()));
        }
    }
}

fn extract_widget_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for key in ["widgetId", "id"] {
        if let Some(id) = str_field(map, key) {
            out.defines.insert(Symbol::Widget(id.to_owned()));
        }
    }
    if let Some(ty) = str_field(map, "objectType") {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
    for ty in str_array(map.get("objectTypes")) {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
    for action in str_array(map.get("actions")) {
        out.references.insert(Symbol::Action(action.to_owned()));
    }
    for view in str_array(map.get("views")) {
        out.references.insert(Symbol::View(view.to_owned()));
    }
    for key in ["access", "policy"] {
        if let Some(policy) = str_field(map, key) {
            out.references.insert(Symbol::Policy(policy.to_owned()));
        }
    }
}

fn extract_model_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(ty) = str_field(map, "objectType") {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
    for ty in str_array(map.get("objectTypes")) {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
    for view in str_array(map.get("views")) {
        out.references.insert(Symbol::View(view.to_owned()));
    }
    for goal in str_array(map.get("goals")) {
        out.references.insert(Symbol::Goal(goal.to_owned()));
    }
    for action in str_array(map.get("actions")) {
        out.references.insert(Symbol::Action(action.to_owned()));
    }
}

fn extract_source_schema_symbols(
    artifact: &ArtifactEnvelope,
    map: &BTreeMap<String, JsonValue>,
    out: &mut ArtifactSymbols,
) {
    if !artifact.name.is_empty() {
        out.defines
            .insert(Symbol::SourceSchema(artifact.name.clone()));
    }
    for key in ["schemaId", "id"] {
        if let Some(id) = str_field(map, key) {
            out.defines.insert(Symbol::SourceSchema(id.to_owned()));
        }
    }
}

fn extract_concept_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for key in ["conceptId", "id", "name"] {
        if let Some(id) = str_field(map, key) {
            out.defines.insert(Symbol::Concept(id.to_owned()));
        }
    }
    for key in ["extends", "parent"] {
        if let Some(parent) = str_field(map, key) {
            out.references.insert(Symbol::Concept(parent.to_owned()));
        }
    }
    for ty in str_array(map.get("objectTypes")) {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
}

fn extract_customization_symbols(map: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for key in ["target", "targetArtifactId"] {
        if let Some(id) = str_field(map, key) {
            out.references.insert(Symbol::Artifact(id.to_owned()));
        }
    }
    if let Some(ty) = str_field(map, "objectType") {
        out.references.insert(Symbol::Type(ty.to_owned()));
    }
}

fn extract_v2_extension_symbols(
    kind: &ArtifactKind,
    map: &BTreeMap<String, JsonValue>,
    out: &mut ArtifactSymbols,
) {
    let Some(ext) = map
        .get("extensions")
        .and_then(JsonValue::as_object)
        .and_then(|exts| exts.get(EXTENSION_KEY))
        .and_then(JsonValue::as_object)
    else {
        return;
    };
    if let Some(object) = ext.get("object").and_then(JsonValue::as_object) {
        extract_v2_ext_object(object, out);
    }
    extract_v2_ext_derived_aggregates(ext.get("derivedAggregates"), out);
    extract_v2_ext_reversal(ext.get("reversal"), out);
    if let Some(action) = ext.get("action").and_then(JsonValue::as_object) {
        extract_v2_ext_action(action, out);
    }
    if let Some(access) = ext.get("access").and_then(JsonValue::as_object) {
        extract_v2_ext_access(access, out);
    }
    for view_val in array_items(ext.get("views")) {
        extract_v2_ext_view(view_val, out);
    }
    for law_val in array_items(ext.get("laws")) {
        if let Some(obj) = law_val.as_object()
            && let Some(id) = str_field(obj, "ruleId")
        {
            out.defines.insert(Symbol::Law(id.to_owned()));
        }
        extract_json_rule_v3_refs(law_val, out, true);
    }
    for ledger in obj_array(ext.get("ledgers")) {
        if let Some(ty) = str_field(ledger, "objectType") {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
        if let Some(law) = ledger.get("law") {
            if let Some(obj) = law.as_object()
                && let Some(id) = str_field(obj, "ruleId")
            {
                out.defines.insert(Symbol::Law(id.to_owned()));
            }
            extract_json_rule_v3_refs(law, out, true);
        }
    }
    for goal_val in array_items(ext.get("goals")) {
        extract_v2_ext_goal(goal_val, out);
    }
    for setting in str_array(ext.get("settings")) {
        out.references.insert(Symbol::Setting(setting.to_owned()));
    }
    if *kind == ArtifactKind::Policy
        && let Some(domain) = ext.get("domain").and_then(JsonValue::as_object)
        && let Some(policy_id) = str_field(domain, "access")
    {
        out.references.insert(Symbol::Policy(policy_id.to_owned()));
    }
}

fn extract_v2_ext_derived_aggregates(value: Option<&JsonValue>, out: &mut ArtifactSymbols) {
    for agg in obj_array(value) {
        for key in ["parent", "from"] {
            if let Some(ty) = str_field(agg, key) {
                out.references.insert(Symbol::Type(ty.to_owned()));
            }
        }
        if let Some(negate_when) = agg
            .get("op")
            .and_then(JsonValue::as_object)
            .and_then(|op| op.get("negateWhen"))
        {
            extract_json_program_or_rule_refs(negate_when, out);
        }
        if let Some(filter) = agg.get("filter") {
            extract_json_program_or_rule_refs(filter, out);
        }
    }
}

fn extract_json_program_or_rule_refs(value: &JsonValue, out: &mut ArtifactSymbols) {
    extract_json_core_program_refs(value, out);
    extract_json_rule_v3_refs(value, out, false);
}

fn extract_v2_ext_reversal(value: Option<&JsonValue>, out: &mut ArtifactSymbols) {
    let Some(rev) = value.and_then(JsonValue::as_object) else {
        return;
    };
    if let Some(event) = str_field(rev, "event") {
        out.references.insert(Symbol::Type(event.to_owned()));
    }
    if let Some(chain) = rev.get("chain").and_then(JsonValue::as_object)
        && let Some(parent) = str_field(chain, "parent")
    {
        out.references.insert(Symbol::Type(parent.to_owned()));
    }
}

fn extract_v2_ext_object(object: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(name) = str_field(object, "name") {
        out.defines.insert(Symbol::Type(name.to_owned()));
    }
    if let Some(parent) = str_field(object, "extends") {
        out.references.insert(Symbol::Type(parent.to_owned()));
        out.inherits_types.insert(parent.to_owned());
        out.lifecycle_subject_types.insert(parent.to_owned());
    }
    for iface in str_array(object.get("implements")) {
        out.references.insert(Symbol::Type(iface.to_owned()));
        out.inherits_types.insert(iface.to_owned());
        out.lifecycle_subject_types.insert(iface.to_owned());
    }
    for marking in str_array(object.get("markings")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
    if let Some(links) = object.get("links").and_then(JsonValue::as_object) {
        for link in links.values().filter_map(JsonValue::as_object) {
            if let Some(target) = str_field(link, "target") {
                out.references.insert(Symbol::Type(target.to_owned()));
            }
        }
    }
    if let Some(props) = object.get("properties").and_then(JsonValue::as_object) {
        for prop in props.values().filter_map(JsonValue::as_object) {
            extract_json_property_refs(prop, out);
        }
    }
    extract_v2_ext_derived_aggregates(object.get("derivedAggregates"), out);
    extract_v2_ext_reversal(object.get("reversal"), out);
}

fn extract_v2_ext_action(action: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    let mut binding_types: BTreeMap<&str, &str> = BTreeMap::new();
    if let Some(contract) = action.get("contract").and_then(JsonValue::as_object) {
        if let Some(id) = str_field(contract, "actionId") {
            out.defines.insert(Symbol::Action(id.to_owned()));
        }
        for binding in obj_array(contract.get("bindings")) {
            if let Some(ty) = str_field(binding, "objectType") {
                out.references.insert(Symbol::Type(ty.to_owned()));
                out.lifecycle_subject_types.insert(ty.to_owned());
                if let Some(name) = str_field(binding, "name") {
                    binding_types.insert(name, ty);
                }
            }
        }
    }
    if let Some(policy) = str_field(action, "access") {
        out.references.insert(Symbol::Policy(policy.to_owned()));
    }
    if let Some(review) = action.get("review").and_then(JsonValue::as_object)
        && let Some(subject_type) = str_field(review, "subjectType")
    {
        out.references.insert(Symbol::Type(subject_type.to_owned()));
        out.lifecycle_subject_types.insert(subject_type.to_owned());
    }
    if let Some(reverses) = action.get("reverses").and_then(JsonValue::as_object) {
        for key in ["target", "produced"] {
            if let Some(val) = str_field(reverses, key) {
                let resolved = binding_types.get(val).copied().unwrap_or(val);
                out.references.insert(Symbol::Type(resolved.to_owned()));
                out.lifecycle_subject_types.insert(resolved.to_owned());
            }
        }
    }
    extract_slice_array_refs(action.get("slice"), out, true);
    extract_v2_ext_action_effects(action, out);
}

fn extract_v2_ext_action_effects(action: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    for write in obj_array(action.get("writes")) {
        if let Some(ty) = str_field(write, "objectType") {
            out.references.insert(Symbol::Type(ty.to_owned()));
            out.lifecycle_subject_types.insert(ty.to_owned());
        }
        if let Some(rule) = write.get("rule") {
            extract_json_rule_v3_refs(rule, out, true);
        }
    }
    for link_write in obj_array(action.get("linkWrites")) {
        for key in ["objectType", "targetType"] {
            if let Some(ty) = str_field(link_write, key) {
                out.references.insert(Symbol::Type(ty.to_owned()));
                out.lifecycle_subject_types.insert(ty.to_owned());
            }
        }
        for key in ["rule", "targetId", "when"] {
            if let Some(rule) = link_write.get(key) {
                extract_json_rule_v3_refs(rule, out, true);
            }
        }
    }
    for rows in obj_array(action.get("ownedRows")) {
        for key in ["childType", "objectType"] {
            if let Some(ty) = str_field(rows, key) {
                out.references.insert(Symbol::Type(ty.to_owned()));
                out.lifecycle_subject_types.insert(ty.to_owned());
            }
        }
        for val in rows.values() {
            extract_nested_json_rules(val, out, true, 0);
        }
    }
    for pre in obj_array(action.get("preconditions")) {
        if let Some(rule) = pre.get("rule") {
            extract_json_rule_v3_refs(rule, out, true);
        }
        if let Some(payload) = pre.get("payload").and_then(JsonValue::as_object) {
            for rule in payload.values() {
                extract_json_rule_v3_refs(rule, out, true);
            }
        }
    }
    for transfer in obj_array(action.get("transfers")) {
        if let Some(amount) = transfer.get("amount") {
            extract_json_rule_v3_refs(amount, out, true);
        }
    }
    for marking in str_array(action.get("confidentialOutcome")) {
        out.references.insert(Symbol::Marking(marking.to_owned()));
    }
    for timer in obj_array(action.get("timers")) {
        if let Some(target_action) = str_field(timer, "action") {
            out.references
                .insert(Symbol::Action(target_action.to_owned()));
        }
    }
    for command in obj_array(action.get("commands")) {
        if let Some(connector) = str_field(command, "connector") {
            out.references
                .insert(Symbol::Connector(connector.to_owned()));
        }
        if let Some(fb) = command
            .get("functionBinding")
            .and_then(JsonValue::as_object)
            && let Some(recv) = str_field(fb, "receivingAction")
        {
            out.references.insert(Symbol::Action(recv.to_owned()));
        }
        extract_json_command_programs(command, out);
    }
}

fn extract_v2_ext_access(access: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(id) = str_field(access, "policyId") {
        out.defines.insert(Symbol::Policy(id.to_owned()));
    }
    for key in ["reveal", "declassify"] {
        if let Some(by_role) = access.get(key).and_then(JsonValue::as_object) {
            for markings in by_role.values() {
                for marking in str_array(Some(markings)) {
                    out.references.insert(Symbol::Marking(marking.to_owned()));
                }
            }
        }
    }
    if let Some(grants) = access.get("grants").and_then(JsonValue::as_object) {
        for actions in grants.values() {
            for action in str_array(Some(actions)) {
                record_policy_action(action, out);
            }
        }
    }
}

fn extract_v2_ext_view(view_val: &JsonValue, out: &mut ArtifactSymbols) {
    if let Some(value) = crate::ir_json::value_to_serde_finite(view_val)
        && let Ok(view) = serde_json::from_value::<ViewIrV2>(value)
    {
        extract_view_v2_symbols(&view, out);
        return;
    }
    if let Some(obj) = view_val.as_object() {
        extract_derived_symbols(obj, out);
    }
}

fn extract_v2_ext_goal(goal_val: &JsonValue, out: &mut ArtifactSymbols) {
    if let Some(value) = crate::ir_json::value_to_serde_finite(goal_val)
        && let Ok(goal) = serde_json::from_value::<GoalIr>(value)
    {
        if !goal.goal_id.is_empty() {
            out.defines.insert(Symbol::Goal(goal.goal_id.clone()));
        }
        if !goal.access.is_empty() {
            out.references.insert(Symbol::Policy(goal.access.clone()));
        }
        for constraint in &goal.constraints {
            out.references.insert(Symbol::Type(constraint.on.0.clone()));
            out.references.insert(Symbol::Law(constraint.law.clone()));
        }
        for objective in &goal.objectives {
            out.references.insert(Symbol::View(objective.view.clone()));
        }
        return;
    }
    if let Some(obj) = goal_val.as_object() {
        if let Some(id) = str_field(obj, "goalId") {
            out.defines.insert(Symbol::Goal(id.to_owned()));
        }
        if let Some(access) = str_field(obj, "access") {
            out.references.insert(Symbol::Policy(access.to_owned()));
        }
        for constraint in obj_array(obj.get("constraints")) {
            if let Some(ty) = str_field(constraint, "on") {
                out.references.insert(Symbol::Type(ty.to_owned()));
            }
            if let Some(law) = str_field(constraint, "law") {
                out.references.insert(Symbol::Law(law.to_owned()));
            }
        }
        for objective in obj_array(obj.get("objectives")) {
            if let Some(view) = str_field(objective, "view") {
                out.references.insert(Symbol::View(view.to_owned()));
            }
        }
    }
}

fn extract_slice_decl_refs(
    slice: &norn_ir::SliceDeclaration,
    out: &mut ArtifactSymbols,
    track_lifecycle: bool,
) {
    out.references
        .insert(Symbol::Type(slice.object_type.0.clone()));
    if track_lifecycle {
        out.lifecycle_subject_types
            .insert(slice.object_type.0.clone());
    }
    if let SliceKey::Parameter { setting_key, .. } = &slice.key
        && !setting_key.is_empty()
    {
        out.references.insert(Symbol::Setting(setting_key.clone()));
    }
}

fn extract_slice_array_refs(
    value: Option<&JsonValue>,
    out: &mut ArtifactSymbols,
    track_lifecycle: bool,
) {
    for entry in obj_array(value) {
        if let Some(ty) = str_field(entry, "objectType") {
            out.references.insert(Symbol::Type(ty.to_owned()));
            if track_lifecycle {
                out.lifecycle_subject_types.insert(ty.to_owned());
            }
        }
        if let Some(param) = entry
            .get("key")
            .and_then(JsonValue::as_object)
            .and_then(|key| key.get("parameter"))
            .and_then(JsonValue::as_object)
            && let Some(setting_key) = str_field(param, "settingKey")
        {
            out.references
                .insert(Symbol::Setting(setting_key.to_owned()));
        }
    }
}

fn extract_rule_v3_refs(rule: &RulePayloadV3, out: &mut ArtifactSymbols, track_lifecycle: bool) {
    for slice in &rule.slice {
        extract_slice_decl_refs(slice, out, track_lifecycle);
    }
    extract_core_program_refs(&rule.program, out);
}

fn extract_json_rule_v3_refs(value: &JsonValue, out: &mut ArtifactSymbols, track_lifecycle: bool) {
    if let Some(serde_val) = crate::ir_json::value_to_serde_finite(value)
        && let Ok(rule) = RulePayloadV3::decode(serde_val)
    {
        extract_rule_v3_refs(&rule, out, track_lifecycle);
        return;
    }
    if let Some(obj) = value.as_object() {
        extract_slice_array_refs(obj.get("slice"), out, track_lifecycle);
        if let Some(program) = obj.get("program") {
            extract_json_core_program_refs(program, out);
        }
    }
}

fn extract_json_command_programs(command: &BTreeMap<String, JsonValue>, out: &mut ArtifactSymbols) {
    if let Some(name) = command.get("name") {
        extract_json_core_program_refs(name, out);
    }
    if let Some(fields) = command.get("fields").and_then(JsonValue::as_object) {
        for field in fields.values() {
            extract_json_core_program_refs(field, out);
        }
    }
    if let Some(expected_modified) = command.get("expectedModified") {
        extract_json_core_program_refs(expected_modified, out);
    }
    for merge in obj_array(command.get("childMerges")) {
        if let Some(owner) = merge.get("ownershipValue") {
            extract_json_core_program_refs(owner, out);
        }
        if let Some(rows) = merge.get("rows") {
            extract_json_core_program_refs(rows, out);
        }
    }
}

fn extract_nested_json_rules(
    value: &JsonValue,
    out: &mut ArtifactSymbols,
    track_lifecycle: bool,
    depth: usize,
) {
    if depth >= MAX_JSON_WALK_DEPTH {
        return;
    }
    match value {
        JsonValue::Object(obj) => {
            if obj.contains_key("program") && obj.contains_key("ruleId") {
                extract_json_rule_v3_refs(value, out, track_lifecycle);
                return;
            }
            for child in obj.values() {
                extract_nested_json_rules(child, out, track_lifecycle, depth.saturating_add(1));
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                extract_nested_json_rules(item, out, track_lifecycle, depth.saturating_add(1));
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
    }
}

fn extract_json_core_program_refs(value: &JsonValue, out: &mut ArtifactSymbols) {
    if let Some(serde_val) = crate::ir_json::value_to_serde_finite(value)
        && let Ok(program) = serde_json::from_value::<CoreProgram>(serde_val)
    {
        extract_core_program_refs(&program, out);
    }
}

fn extract_core_program_refs(program: &CoreProgram, out: &mut ArtifactSymbols) {
    program.each_op(&mut |op| match op {
        Op::Declassify { rule, .. } => {
            if let Some((marking, _)) = canonical_declassify_rule(rule) {
                out.references.insert(Symbol::Marking(marking.to_owned()));
            }
        }
        Op::ReadSetting { key, .. } => {
            if !key.is_empty() {
                out.references.insert(Symbol::Setting(key.clone()));
            }
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::ListQuery { .. }
        | Op::AgreeBy { .. }
        | Op::Tally { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Endorse { .. } => {}
    });
}

fn str_field<'a>(map: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(JsonValue::as_str)
        .filter(|value| !value.is_empty())
}

fn array_items(value: Option<&JsonValue>) -> &[JsonValue] {
    value.and_then(JsonValue::as_array).unwrap_or(&[])
}

fn str_array(value: Option<&JsonValue>) -> impl Iterator<Item = &str> {
    array_items(value)
        .iter()
        .filter_map(JsonValue::as_str)
        .filter(|item| !item.is_empty())
}

fn obj_array(value: Option<&JsonValue>) -> impl Iterator<Item = &BTreeMap<String, JsonValue>> {
    array_items(value).iter().filter_map(JsonValue::as_object)
}
