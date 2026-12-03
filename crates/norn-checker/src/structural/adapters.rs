//! Thin structural adapters for all 9 Norn IR surfaces (`#46`, `#30`, `#38`):
//!
//! 1. `Entity` / Schemas (`STRUCT-FP-1`, `#30`)
//! 2. `Law` (`LawIR`)
//! 3. `Decision` / `Flow` (`RuleIR v2` / JDM decision tables & lowered flows)
//! 4. `Action` (`ActionRoot`)
//! 5. `Access` (`PolicyRoot` / `AccessIr`)
//! 6. `Mapping` (`MappingPayload`)
//! 7. `QuestionMetric` (`DerivedPayload` — questions & metrics)
//! 8. `Ui` (`WidgetRoot` — `#38`)
//! 9. `Trace` (`TraceUnit` — execution/commit traces)

use std::collections::BTreeMap;

use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactPayload, EntityRoot, LawIR, LawResponse, ObjectTypeDef,
    PolicyRoot, WidgetRoot,
};
use serde_json::Value as JsonValue;

use super::index::{StructuralGraph, StructuralIndex};
use super::normalizer::{CanonicalNormalizer, NormalizedExpr};
use super::probe::{BoundaryProbe, ThresholdCliff};
use super::prover::{RelationProof, RelationProver, SemanticRelation};
use super::{IrSurface, TraceUnit};

/// Named predicate extracted from an IR unit for pairwise semantic relation proving.
#[derive(Debug, Clone)]
pub(crate) struct ExtractedPredicate {
    pub(crate) surface: IrSurface,
    /// Scope bucket (e.g. law subject type, decision table id, action id) within
    /// which pairwise relation checks are meaningful.
    pub(crate) bucket: String,
    pub(crate) unit_id: String,
    pub(crate) normalized: NormalizedExpr,
}

/// Pairwise semantic relation finding between two predicates in the same bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationFinding {
    /// IR surface where both predicates live.
    pub surface: IrSurface,
    /// Shared scope bucket (subject type, table id, or resource/action pair).
    pub bucket: String,
    /// First unit id.
    pub left_id: String,
    /// Second unit id.
    pub right_id: String,
    /// Proof result (`Equivalent`, `Subsumes`, `SubsumedBy`, `Contradictory`, etc.).
    pub proof: RelationProof,
}

/// Threshold-cliff finding on an IR unit (`BoundaryProbe` smurfing/structuring check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdCliffFinding {
    /// IR surface carrying the threshold guard.
    pub surface: IrSurface,
    /// Unit identifier.
    pub unit_id: String,
    /// Original guard expression text.
    pub expression: String,
    /// Concrete threshold-flip witness (`T - 1` vs `T`).
    pub cliff: ThresholdCliff,
}

/// Index all 9 Norn IR surfaces into `index`, collecting normalized predicates
/// and any decode errors (fail-closed, never silently dropped).
pub(crate) fn index_artifacts(
    artifacts: &[ArtifactEnvelope],
    traces: &[TraceUnit],
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    for env in artifacts {
        let Ok(json_val) = serde_json::to_value(env.payload.to_json_value()) else {
            decode_errors.push(format!("{}: failed to serialize payload", env.artifact_id));
            continue;
        };
        match &env.payload {
            ArtifactPayload::Entity(_) => {
                adapt_entity(env, &json_val, index, predicates, decode_errors);
            }
            ArtifactPayload::Law(_) => {
                adapt_law(env, &json_val, index, predicates, decode_errors);
            }
            ArtifactPayload::Rule(_) => {
                adapt_decision(env, &json_val, index, predicates);
            }
            ArtifactPayload::Action(_) => {
                adapt_action(env, &json_val, index, predicates, decode_errors);
            }
            ArtifactPayload::Policy(_) => {
                adapt_access(env, &json_val, index, predicates, decode_errors);
            }
            ArtifactPayload::Mapping(_) => {
                adapt_mapping(env, &json_val, index, predicates);
            }
            ArtifactPayload::Derived(_) => {
                adapt_question_metric(env, &json_val, index, predicates);
            }
            ArtifactPayload::Widget(_) => {
                adapt_ui(env, &json_val, index, decode_errors);
            }
            ArtifactPayload::Relation(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Labels(_)
            | ArtifactPayload::Model(_) => {}
        }
    }
    for trace in traces {
        let graph = trace_to_graph(trace);
        index.insert(IrSurface::Trace, trace.id.clone(), &graph);
    }
}

/// Run [`RelationProver`] within each `(surface, bucket)` group and collect all
/// non-trivial structural findings (`Equivalent`, `Subsumes`, `SubsumedBy`, `Contradictory`).
pub(crate) fn prove_bucket_relations(predicates: &[ExtractedPredicate]) -> Vec<RelationFinding> {
    let mut grouped: BTreeMap<(IrSurface, String), Vec<&ExtractedPredicate>> = BTreeMap::new();
    for pred in predicates {
        grouped
            .entry((pred.surface, pred.bucket.clone()))
            .or_default()
            .push(pred);
    }
    let mut findings = Vec::new();
    for ((surface, bucket), mut group) in grouped {
        group.sort_by(|a, b| a.unit_id.cmp(&b.unit_id));
        if group.len() < 2 || group.len() > 64 {
            continue;
        }
        for (i, left) in group.iter().enumerate() {
            for right in group.iter().skip(i.saturating_add(1)) {
                let proof = RelationProver::prove_aligned(&left.normalized, &right.normalized);
                if matches!(
                    proof.relation,
                    SemanticRelation::Equivalent
                        | SemanticRelation::Subsumes
                        | SemanticRelation::SubsumedBy
                        | SemanticRelation::Contradictory
                ) {
                    findings.push(RelationFinding {
                        surface,
                        bucket: bucket.clone(),
                        left_id: left.unit_id.clone(),
                        right_id: right.unit_id.clone(),
                        proof,
                    });
                }
            }
        }
    }
    findings
}

/// Run [`BoundaryProbe::detect_threshold_cliffs`] across all extracted predicates.
pub(crate) fn find_threshold_cliffs(
    predicates: &[ExtractedPredicate],
) -> Vec<ThresholdCliffFinding> {
    let mut out = Vec::new();
    for pred in predicates {
        for cliff in BoundaryProbe::detect_threshold_cliffs(&pred.normalized) {
            out.push(ThresholdCliffFinding {
                surface: pred.surface,
                unit_id: pred.unit_id.clone(),
                expression: pred.normalized.source.clone(),
                cliff,
            });
        }
    }
    out
}

/// Surface 1: Entity / Schema (`STRUCT-FP-1`, `#30`).
fn adapt_entity(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(root) = serde_json::from_value::<EntityRoot>(json_val.clone()) else {
        decode_errors.push(format!("{}: failed to decode EntityRoot", env.artifact_id));
        return;
    };
    match root {
        EntityRoot::V2(v2) => {
            let graph = object_type_to_graph(&v2.object_type);
            let unit_id = v2.object_type.name.as_str().to_owned();
            index.insert(IrSurface::Entity, unit_id.clone(), &graph);
            for inv in &v2.object_type.invariants {
                let norm = CanonicalNormalizer::normalize(inv.expression.as_str());
                predicates.push(ExtractedPredicate {
                    surface: IrSurface::Entity,
                    bucket: unit_id.clone(),
                    unit_id: format!("{unit_id}#inv:{}", inv.id.as_str()),
                    normalized: norm,
                });
            }
        }
        EntityRoot::V2Interface(iface) => {
            let mut graph = StructuralGraph::default();
            let root_node = graph.add_node("interface:v2");
            for prop in &iface.interface.properties {
                let ptype = serde_json::to_string(&prop.property_type).unwrap_or_default();
                let cons = serde_json::to_string(&prop.constraints).unwrap_or_default();
                let p_node = graph.add_node(format!(
                    "prop:type={ptype}:marks={}:cons={cons}",
                    prop.markings.len(),
                ));
                graph.add_edge(root_node, p_node, "has_property");
            }
            index.insert(
                IrSurface::Entity,
                iface.interface.name.as_str().to_owned(),
                &graph,
            );
        }
        EntityRoot::V1(v1) => {
            let mut graph = StructuralGraph::default();
            let root_node = graph.add_node("entity:v1");
            for field in v1.fields.values() {
                let shape = serde_json::to_string(field).unwrap_or_default();
                let f_node = graph.add_node(format!("field:{shape}"));
                graph.add_edge(root_node, f_node, "has_field");
            }
            index.insert(IrSurface::Entity, v1.object_kind, &graph);
        }
        EntityRoot::V2Extension(_) | EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => {
        }
    }
}

/// Build an alpha-independent WL graph for an `ObjectTypeDef` (`STRUCT-FP-1`).
/// Property names, key names, and state names are intentionally omitted so two
/// structurally isomorphic entities across different domains yield identical hashes.
fn object_type_to_graph(def: &ObjectTypeDef) -> StructuralGraph {
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "entity:v2:imm={}:has_parent={}:iface_count={}",
        def.immutable,
        def.extends.is_some(),
        def.implements.len()
    ));
    for prop in &def.properties {
        let ptype = serde_json::to_string(&prop.property_type).unwrap_or_default();
        let c_tag = serde_json::to_string(&prop.constraints).unwrap_or_default();
        let p_node = g.add_node(format!(
            "prop:type={ptype}:prot={}:imm={}:orig={:?}:c={c_tag}",
            prop.protected, prop.immutable_after_create, prop.origin
        ));
        g.add_edge(root, p_node, "has_property");
    }
    for key in &def.identity {
        let k_node = g.add_node(format!("key:arity={}", key.properties.len()));
        g.add_edge(root, k_node, "has_key");
    }
    for lc in &def.lifecycles {
        let lc_node = g.add_node(format!(
            "lifecycle:init={}:term={}:imm={}:tr={}",
            lc.initial.len(),
            lc.terminal.len(),
            lc.immutable.len(),
            lc.transitions.len()
        ));
        g.add_edge(root, lc_node, "has_lifecycle");
        let mut state_nodes: BTreeMap<&str, usize> = BTreeMap::new();
        for tr in &lc.transitions {
            let to_idx = *state_nodes.entry(tr.to.as_str()).or_insert_with(|| {
                let is_term = lc.terminal.iter().any(|s| s == &tr.to);
                let is_imm = lc.immutable.iter().any(|s| s == &tr.to);
                let idx = g.add_node(format!("state:term={is_term}:imm={is_imm}"));
                g.add_edge(lc_node, idx, "has_state");
                idx
            });
            for from in &tr.from {
                let from_idx = *state_nodes.entry(from.as_str()).or_insert_with(|| {
                    let is_init = lc.initial.iter().any(|s| s == from);
                    let idx = g.add_node(format!("state:init={is_init}"));
                    g.add_edge(lc_node, idx, "has_state");
                    idx
                });
                g.add_edge(from_idx, to_idx, "transition");
            }
        }
    }
    for link in &def.links {
        let l_node = g.add_node(format!("link:card={:?}", link.cardinality));
        g.add_edge(root, l_node, "has_link");
    }
    for inv in &def.invariants {
        let norm = CanonicalNormalizer::normalize(inv.expression.as_str());
        let i_node = g.add_node(format!("inv:{}", norm.digest));
        g.add_edge(root, i_node, "has_invariant");
    }
    g
}

/// Surface 2: Law (`LawIR`).
fn adapt_law(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(law) = serde_json::from_value::<LawIR>(json_val.clone()) else {
        decode_errors.push(format!("{}: failed to decode LawIR", env.artifact_id));
        return;
    };
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "law:mod={:?}:exc={}",
        law.modality,
        law.exceptions.len()
    ));
    if let Some(cond) = &law.condition {
        let norm = CanonicalNormalizer::normalize(cond.as_str());
        let c_node = g.add_node(format!("cond:{}", norm.digest));
        g.add_edge(root, c_node, "condition");
    }
    if let LawResponse::Predicate { expression } = &law.response {
        let combined = match &law.condition {
            Some(cond) => format!("(!({})) || ({})", cond.as_str(), expression.as_str()),
            None => expression.as_str().to_owned(),
        };
        let norm = CanonicalNormalizer::normalize(&combined);
        let r_node = g.add_node(format!("pred:{}", norm.digest));
        g.add_edge(root, r_node, "response");
        predicates.push(ExtractedPredicate {
            surface: IrSurface::Law,
            bucket: law.subject.clone(),
            unit_id: law.id.clone(),
            normalized: norm,
        });
    } else {
        let r_node = g.add_node(format!("resp:{:?}", law.response));
        g.add_edge(root, r_node, "response");
    }
    index.insert(IrSurface::Law, law.id, &g);
}

/// Surface 3: Decision / Flow (`RuleIR v2` / JDM decision tables).
fn adapt_decision(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    let mut g = StructuralGraph::default();
    let root = g.add_node("decision:jdm");
    let Some(nodes) = json_val.get("nodes").and_then(JsonValue::as_array) else {
        index.insert(IrSurface::Decision, env.artifact_id.clone(), &g);
        return;
    };
    for node in nodes {
        let kind = node
            .get("type")
            .and_then(JsonValue::as_str)
            .unwrap_or("node");
        let n_idx = g.add_node(format!("jdm:{kind}"));
        g.add_edge(root, n_idx, "has_node");
        if kind != "decisionTableNode" {
            continue;
        }
        let table_id = node
            .get("id")
            .and_then(JsonValue::as_str)
            .unwrap_or("table");
        let Some(content) = node.get("content").and_then(JsonValue::as_object) else {
            continue;
        };
        let input_fields: Vec<(String, String)> = content
            .get("inputs")
            .and_then(JsonValue::as_array)
            .into_iter()
            .flatten()
            .filter_map(|inp| {
                let id = inp.get("id")?.as_str()?;
                let field = inp.get("field").and_then(JsonValue::as_str).unwrap_or(id);
                Some((id.to_owned(), field.to_owned()))
            })
            .collect();
        let Some(rules) = content.get("rules").and_then(JsonValue::as_array) else {
            continue;
        };
        for (row_idx, row) in rules.iter().enumerate() {
            let Some(row_obj) = row.as_object() else {
                continue;
            };
            let mut terms = Vec::new();
            for (col_id, field) in &input_fields {
                if let Some(cell) = row_obj.get(col_id).and_then(JsonValue::as_str) {
                    let trimmed = cell.trim();
                    if !trimmed.is_empty() {
                        terms.push(unary_cell_to_expr(field, trimmed));
                    }
                }
            }
            let expr_str = if terms.is_empty() {
                "true".to_owned()
            } else {
                terms.join(" && ")
            };
            let norm = CanonicalNormalizer::normalize(&expr_str);
            let r_node = g.add_node(format!("row:{}", norm.digest));
            g.add_edge(n_idx, r_node, "has_row");
            predicates.push(ExtractedPredicate {
                surface: IrSurface::Decision,
                bucket: format!("{}#{table_id}", env.artifact_id),
                unit_id: format!("{}#{table_id}#row:{row_idx}", env.artifact_id),
                normalized: norm,
            });
        }
    }
    index.insert(IrSurface::Decision, env.artifact_id.clone(), &g);
}

fn unary_cell_to_expr(field: &str, cell: &str) -> String {
    if cell.starts_with("<=")
        || cell.starts_with(">=")
        || cell.starts_with("==")
        || cell.starts_with("!=")
        || cell.starts_with('<')
        || cell.starts_with('>')
    {
        format!("{field} {cell}")
    } else if cell.contains(field) {
        format!("({cell})")
    } else {
        format!("{field} == {cell}")
    }
}

/// Surface 4: Action (`ActionRoot`).
fn adapt_action(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(action) = serde_json::from_value::<ActionRoot>(json_val.clone()) else {
        decode_errors.push(format!("{}: failed to decode ActionRoot", env.artifact_id));
        return;
    };
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "action:idem={}:ledg={}:sod={}:writes={}",
        action.idempotent,
        action.ledgered,
        !action.independent_of.is_empty(),
        action.writes.len()
    ));
    for (idx, pre) in action.preconditions.iter().enumerate() {
        let norm = CanonicalNormalizer::normalize(pre.as_str());
        let p_node = g.add_node(format!("pre:{}", norm.digest));
        g.add_edge(root, p_node, "precondition");
        predicates.push(ExtractedPredicate {
            surface: IrSurface::Action,
            bucket: action.action_id.clone(),
            unit_id: format!("{}#pre:{idx}", action.action_id),
            normalized: norm,
        });
    }
    for derive in &action.derive {
        let norm = CanonicalNormalizer::normalize(derive.expression.as_str());
        let d_node = g.add_node(format!("derive:{}", norm.digest));
        g.add_edge(root, d_node, "derives");
    }
    index.insert(IrSurface::Action, action.action_id, &g);
}

/// Surface 5: Access Policy (`PolicyRoot` / `AccessIr`).
fn adapt_access(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(policy_root) = serde_json::from_value::<PolicyRoot>(json_val.clone()) else {
        decode_errors.push(format!("{}: failed to decode PolicyRoot", env.artifact_id));
        return;
    };
    let PolicyRoot::Access(policy) = policy_root else {
        let mut g = StructuralGraph::default();
        g.add_node("policy:non_access");
        index.insert(IrSurface::Access, env.artifact_id.clone(), &g);
        return;
    };
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!("policy:rules={}", policy.rules.len()));
    for rule in &policy.rules {
        let cond_expr = if rule.all_of.is_empty() {
            "true".to_owned()
        } else {
            let parts: Vec<String> = rule
                .all_of
                .iter()
                .map(|c| serde_json::to_string(c).unwrap_or_default())
                .collect();
            parts.join(" && ")
        };
        let norm = CanonicalNormalizer::normalize(&cond_expr);
        let r_node = g.add_node(format!(
            "rule:actions={}:cond={}",
            rule.actions.len(),
            norm.digest
        ));
        g.add_edge(root, r_node, "has_rule");
        for action in &rule.actions {
            predicates.push(ExtractedPredicate {
                surface: IrSurface::Access,
                bucket: format!("{}:{action}", rule.resource_type.as_str()),
                unit_id: format!("{}#{}", policy.policy_id, rule.rule_id),
                normalized: norm.clone(),
            });
        }
    }
    index.insert(IrSurface::Access, policy.policy_id, &g);
}

/// Surface 6: Mapping (`MappingPayload`).
fn adapt_mapping(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    let mut g = StructuralGraph::default();
    let root = g.add_node("mapping");
    let bucket = json_val
        .get("target")
        .and_then(JsonValue::as_str)
        .unwrap_or(&env.artifact_id)
        .to_owned();
    if let Some(fields) = json_val.get("fields").and_then(JsonValue::as_object) {
        for (idx, (_name, spec)) in fields.iter().enumerate() {
            let expr = spec
                .get("expression")
                .and_then(JsonValue::as_str)
                .or_else(|| spec.as_str())
                .unwrap_or("");
            if expr.is_empty() {
                let f_node = g.add_node("map_field:direct");
                g.add_edge(root, f_node, "maps");
            } else {
                let norm = CanonicalNormalizer::normalize(expr);
                let f_node = g.add_node(format!("map_field:{}", norm.digest));
                g.add_edge(root, f_node, "maps");
                predicates.push(ExtractedPredicate {
                    surface: IrSurface::Mapping,
                    bucket: bucket.clone(),
                    unit_id: format!("{}#field:{idx}", env.artifact_id),
                    normalized: norm,
                });
            }
        }
    }
    index.insert(IrSurface::Mapping, env.artifact_id.clone(), &g);
}

/// Surface 7: Question / Metric (`DerivedPayload`).
fn adapt_question_metric(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    let mut g = StructuralGraph::default();
    let kind = json_val
        .get("kind")
        .and_then(JsonValue::as_str)
        .unwrap_or("derived");
    let root = g.add_node(format!("derived:{kind}"));
    for expr_key in ["expression", "formula", "filter", "where"] {
        if let Some(expr) = json_val.get(expr_key).and_then(JsonValue::as_str) {
            let norm = CanonicalNormalizer::normalize(expr);
            let e_node = g.add_node(format!("{expr_key}:{}", norm.digest));
            g.add_edge(root, e_node, expr_key);
            predicates.push(ExtractedPredicate {
                surface: IrSurface::QuestionMetric,
                bucket: kind.to_owned(),
                unit_id: format!("{}#{expr_key}", env.artifact_id),
                normalized: norm,
            });
        }
    }
    index.insert(IrSurface::QuestionMetric, env.artifact_id.clone(), &g);
}

/// Surface 8: UI (`WidgetRoot`, `#38`).
fn adapt_ui(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    decode_errors: &mut Vec<String>,
) {
    let Ok(widget) = serde_json::from_value::<WidgetRoot>(json_val.clone()) else {
        decode_errors.push(format!("{}: failed to decode WidgetRoot", env.artifact_id));
        return;
    };
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "widget:states={}:deps={}:actions={}:perms={}",
        widget.view_states.len(),
        widget.data_dependencies.len(),
        widget.action_bindings.len(),
        widget.permissions.len()
    ));
    if let Some(ux) = &widget.ux {
        let ux_node = g.add_node(format!(
            "ux:pages={}:bindings={}:actions={}:fields={}:forms={}",
            ux.pages.len(),
            ux.data_bindings.len(),
            ux.action_bindings.len(),
            ux.fields.len(),
            ux.forms.len()
        ));
        g.add_edge(root, ux_node, "has_ux");
        for binding in &ux.data_bindings {
            let b_node = g.add_node(format!(
                "binding:query={}",
                serde_json::to_string(&binding.query).unwrap_or_default()
            ));
            g.add_edge(ux_node, b_node, "has_binding");
        }
        for form in &ux.forms {
            let f_node = g.add_node(format!(
                "form:mode={:?}:inputs={}:sev={:?}:str={:?}",
                form.mode,
                form.input_names.len(),
                form.submit.confirmation.severity,
                form.submit.confirmation.strength
            ));
            g.add_edge(ux_node, f_node, "has_form");
        }
    }
    index.insert(IrSurface::Ui, widget.widget_id, &g);
}

/// Surface 9: Trace (`TraceUnit`).
fn trace_to_graph(trace: &TraceUnit) -> StructuralGraph {
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!("trace:steps={}", trace.steps.len()));
    let mut prev = root;
    for step in &trace.steps {
        let s_node = g.add_node(format!("step:{}:{}", step.kind, step.outcome));
        g.add_edge(prev, s_node, "next");
        prev = s_node;
    }
    g
}
