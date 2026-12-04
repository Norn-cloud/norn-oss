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

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactPayload, EntityRoot, LawIR,
    LawResponse, ObjectTypeDef, PolicyRoot, UpsertWriteMode, WidgetRoot,
};
use serde_json::Value as JsonValue;

use super::index::{StructuralGraph, StructuralIndex};
use super::normalizer::{CanonicalNormalizer, NormalizedExpr};
use super::probe::{BoundaryProbe, ThresholdCliff};
use super::prover::{RelationProof, RelationProver, SemanticRelation};
use super::{IrSurface, TraceUnit};

mod ordered_fold;
use ordered_fold::FoldFingerprints;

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
    let mut folds = FoldFingerprints::new(artifacts);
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
                adapt_decision(env, &json_val, index, predicates, &mut folds);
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
        index.insert(IrSurface::Trace, &trace.id, &graph);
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
            index.insert(IrSurface::Entity, &unit_id, &graph);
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
            index.insert(IrSurface::Entity, iface.interface.name.as_str(), &graph);
        }
        EntityRoot::V1(v1) => {
            let mut graph = StructuralGraph::default();
            let root_node = graph.add_node("entity:v1");
            for field in v1.fields.values() {
                let shape = serde_json::to_string(field).unwrap_or_default();
                let f_node = graph.add_node(format!("field:{shape}"));
                graph.add_edge(root_node, f_node, "has_field");
            }
            index.insert(IrSurface::Entity, &v1.object_kind, &graph);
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
    index.insert(IrSurface::Law, &law.id, &g);
}

fn attach_child(g: &mut StructuralGraph, parent: usize, label: String, edge: &str) -> usize {
    let idx = g.add_node(label);
    g.add_edge(parent, idx, edge);
    idx
}

fn attach_io_schemas(g: &mut StructuralGraph, root: usize, json_val: &JsonValue) {
    attach_schema_shape(g, root, "in_prop", "has_input", json_val.get("inputSchema"));
    attach_schema_shape(
        g,
        root,
        "out_prop",
        "has_output",
        json_val.get("outputSchema"),
    );
}

fn json_str<'a>(val: &'a JsonValue, key: &str, default: &'a str) -> &'a str {
    val.get(key).and_then(JsonValue::as_str).unwrap_or(default)
}

fn json_arr<'a>(val: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    val.get(key)
        .and_then(JsonValue::as_array)
        .map_or(&[], Vec::as_slice)
}

fn json_arr_len(val: &JsonValue, key: &str) -> usize {
    json_arr(val, key).len()
}

/// Attach alpha-independent property shape nodes for a JSON Schema object.
fn attach_schema_shape(
    g: &mut StructuralGraph,
    parent: usize,
    prefix: &str,
    edge: &str,
    schema: Option<&JsonValue>,
) {
    let Some(schema) = schema else { return };
    let Some(props) = schema.get("properties").and_then(JsonValue::as_object) else {
        return;
    };
    let required: BTreeSet<&str> = json_arr(schema, "required")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    for (name, prop) in props {
        let label = format!(
            "{prefix}:type={}:norn={}:scale={}:fmt={}:enum={}:const={}:req={}",
            json_str(prop, "type", "any"),
            json_str(prop, "nornType", ""),
            prop.get("scale").and_then(JsonValue::as_u64).unwrap_or(0),
            json_str(prop, "format", ""),
            json_arr_len(prop, "enum"),
            prop.get("const").is_some(),
            required.contains(name.as_str()),
        );
        attach_child(g, parent, label, edge);
    }
}

/// Surface 3: Decision / Flow (`RuleIR v2` / JDM decision tables).
fn adapt_decision(
    env: &ArtifactEnvelope,
    json_val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    folds: &mut FoldFingerprints<'_>,
) {
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "decision:{}:trig={}:slice={}:scmd={}:prin={}:def={}",
        json_str(json_val, "contract", "jdm"),
        json_arr_len(json_val, "triggers"),
        json_arr_len(json_val, "slice"),
        json_arr_len(json_val, "sourceCommands"),
        json_arr_len(json_val, "principalInputs"),
        json_val.get("defaults").is_some_and(|v| !v.is_null()),
    ));
    attach_io_schemas(&mut g, root, json_val);

    let nodes = json_val
        .pointer("/graph/nodes")
        .and_then(JsonValue::as_array)
        .or_else(|| json_val.get("nodes").and_then(JsonValue::as_array));
    let edges = json_val
        .pointer("/graph/edges")
        .and_then(JsonValue::as_array)
        .or_else(|| json_val.get("edges").and_then(JsonValue::as_array));

    if let Some(nodes) = nodes {
        let mut node_indices: BTreeMap<&str, usize> = BTreeMap::new();
        let mut switch_branches: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for node in nodes {
            let kind = json_str(node, "type", "node");
            let n_idx = match kind {
                "decisionTableNode" => {
                    attach_decision_table_node(env, node, &mut g, root, predicates)
                }
                "expressionNode" => attach_expression_node(node, &mut g, root),
                "decisionNode" => {
                    attach_child(&mut g, root, folds.node_label(env, node), "has_node")
                }
                "switchNode" => {
                    attach_switch_node(env, node, &mut g, root, predicates, &mut switch_branches)
                }
                _ => attach_child(&mut g, root, format!("jdm:{kind}"), "has_node"),
            };
            if let Some(id) = node.get("id").and_then(JsonValue::as_str) {
                node_indices.insert(id, n_idx);
            }
        }
        for edge in edges.into_iter().flatten() {
            if let (Some(src), Some(dst)) = (
                edge.get("sourceId").and_then(JsonValue::as_str),
                edge.get("targetId").and_then(JsonValue::as_str),
            ) && let Some(&d_idx) = node_indices.get(dst)
            {
                let s_idx = edge
                    .get("sourceHandle")
                    .and_then(JsonValue::as_str)
                    .and_then(|h| switch_branches.get(&(src, h)).copied())
                    .or_else(|| node_indices.get(src).copied());
                if let Some(s_idx) = s_idx {
                    g.add_edge(s_idx, d_idx, "jdm_edge");
                }
            }
        }
    } else if let Some(v1) = json_val.get("decision") {
        let digest = CanonicalNormalizer::normalize(&v1.to_string()).digest;
        attach_child(&mut g, root, format!("decision_v1:{digest}"), "has_v1");
    }
    index.insert(IrSurface::Decision, &env.artifact_id, &g);
}

fn attach_decision_table_node(
    env: &ArtifactEnvelope,
    node: &JsonValue,
    g: &mut StructuralGraph,
    root: usize,
    predicates: &mut Vec<ExtractedPredicate>,
) -> usize {
    let content = node.get("content");
    let hit = content.map_or("first", |c| json_str(c, "hitPolicy", "first"));
    let pt = content
        .and_then(|c| c.get("passThrough"))
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    let label = format!("jdm:decisionTableNode:hit={hit}:pt={pt}");
    let n_idx = attach_child(g, root, label, "has_node");
    let Some(content) = content.filter(|c| c.is_object()) else {
        return n_idx;
    };
    let table_id = json_str(node, "id", "table");
    let inputs: Vec<(&str, Option<&str>)> = json_arr(content, "inputs")
        .iter()
        .filter_map(|i| {
            let id = i.get("id")?.as_str()?;
            let f = i
                .get("field")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            Some((id, f))
        })
        .collect();
    let outputs: Vec<(&str, usize)> = json_arr(content, "outputs")
        .iter()
        .filter_map(|o| {
            let id = o.get("id")?.as_str()?;
            Some((
                id,
                attach_child(g, n_idx, "table_out_col".to_owned(), "has_out_col"),
            ))
        })
        .collect();
    for (row_idx, row) in json_arr(content, "rules").iter().enumerate() {
        let Some(row_obj) = row.as_object() else {
            continue;
        };
        let terms: Vec<String> = inputs
            .iter()
            .filter_map(|&(col, field)| {
                let t = row_obj.get(col)?.as_str()?.trim();
                (!t.is_empty())
                    .then(|| field.map_or_else(|| format!("({t})"), |f| unary_cell_to_expr(f, t)))
            })
            .collect();
        let expr_str = if terms.is_empty() {
            "true".to_owned()
        } else {
            terms.join(" && ")
        };
        let norm = CanonicalNormalizer::normalize(&expr_str);
        let r_node = attach_child(g, n_idx, format!("row:{}", norm.digest), "has_row");
        for &(out_id, col_node) in &outputs {
            if let Some(val) = row_obj.get(out_id) {
                let text = val
                    .as_str()
                    .map(str::trim)
                    .map_or_else(|| val.to_string(), str::to_owned);
                if !text.is_empty() {
                    let d = CanonicalNormalizer::normalize(&text).digest;
                    let o_node = attach_child(g, r_node, format!("row_out:{d}"), "row_output");
                    g.add_edge(o_node, col_node, "binds_col");
                }
            }
        }
        predicates.push(ExtractedPredicate {
            surface: IrSurface::Decision,
            bucket: format!("{}#{table_id}", env.artifact_id),
            unit_id: format!("{}#{table_id}#row:{row_idx}", env.artifact_id),
            normalized: norm,
        });
    }
    n_idx
}

fn attach_expression_node(node: &JsonValue, g: &mut StructuralGraph, root: usize) -> usize {
    let n_idx = attach_child(g, root, "jdm:expressionNode".to_owned(), "has_node");
    let exprs: &[JsonValue] = node
        .get("content")
        .map_or(&[], |c| json_arr(c, "expressions"));
    for item in exprs {
        if let Some(val) = item.get("value").and_then(JsonValue::as_str) {
            let d = CanonicalNormalizer::normalize(val).digest;
            attach_child(g, n_idx, format!("expr:{d}"), "has_expr");
        }
    }
    n_idx
}

fn attach_switch_node<'a>(
    env: &ArtifactEnvelope,
    node: &'a JsonValue,
    g: &mut StructuralGraph,
    root: usize,
    predicates: &mut Vec<ExtractedPredicate>,
    switch_branches: &mut BTreeMap<(&'a str, &'a str), usize>,
) -> usize {
    let n_idx = attach_child(g, root, "jdm:switchNode".to_owned(), "has_node");
    let switch_id = json_str(node, "id", "switch");
    let stmts: &[JsonValue] = node
        .get("content")
        .map_or(&[], |c| json_arr(c, "statements"));
    for (idx, stmt) in stmts.iter().enumerate() {
        let cond = json_str(stmt, "condition", "").trim();
        let b_node = if cond.is_empty() {
            attach_child(g, n_idx, "switch_cond:default".to_owned(), "has_branch")
        } else {
            let norm = CanonicalNormalizer::normalize(cond);
            let b = attach_child(
                g,
                n_idx,
                format!("switch_cond:{}", norm.digest),
                "has_branch",
            );
            predicates.push(ExtractedPredicate {
                surface: IrSurface::Decision,
                bucket: format!("{}#{switch_id}", env.artifact_id),
                unit_id: format!("{}#{switch_id}#branch:{idx}", env.artifact_id),
                normalized: norm,
            });
            b
        };
        if let (Some(nid), Some(sid)) = (
            node.get("id").and_then(JsonValue::as_str),
            stmt.get("id").and_then(JsonValue::as_str),
        ) {
            switch_branches.insert((nid, sid), b_node);
        }
    }
    n_idx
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
        "action:idem={}:ledg={}:sod={}:writes={}:slice={}:agg={}:cmd={}:links={}:scope={}:sync={}:qty={}:comp={}:acc={}:int={}",
        action.idempotent,
        action.ledgered,
        action.independent_of.len(),
        action.writes.len(),
        action.slice.len(),
        action.aggregates.len(),
        action.commands.len(),
        action.create_links.len(),
        action.scope_required.len(),
        action.synchronous_rule.is_some(),
        action.quantity_effect.is_some(),
        action.compensation.is_some(),
        action.access.is_some(),
        action.interval.is_some(),
    ));
    attach_io_schemas(&mut g, root, json_val);
    attach_action_effect(&mut g, root, &action, predicates);
    for write in &action.writes {
        attach_child(
            &mut g,
            root,
            format!("write:change={:?}", write.change),
            "writes",
        );
    }
    for link in &action.create_links {
        attach_child(
            &mut g,
            root,
            format!("link:has_src={}", link.source.is_some()),
            "creates_link",
        );
    }
    for agg in &action.aggregates {
        attach_child(
            &mut g,
            root,
            format!(
                "agg:filters={}:win={}",
                agg.filter.len(),
                agg.window.is_some()
            ),
            "aggregates",
        );
    }
    for cmd in &action.commands {
        attach_child(
            &mut g,
            root,
            format!(
                "cmd:op={:?}:fields={}:merges={}",
                cmd.operation,
                cmd.fields.len(),
                cmd.child_merges.len()
            ),
            "commands",
        );
    }
    for (idx, pre) in action.preconditions.iter().enumerate() {
        let norm = CanonicalNormalizer::normalize(pre.as_str());
        attach_child(&mut g, root, format!("pre:{}", norm.digest), "precondition");
        predicates.push(ExtractedPredicate {
            surface: IrSurface::Action,
            bucket: action.action_id.clone(),
            unit_id: format!("{}#pre:{idx}", action.action_id),
            normalized: norm,
        });
    }
    for derive in &action.derive {
        let norm = CanonicalNormalizer::normalize(derive.expression.as_str());
        attach_child(
            &mut g,
            root,
            format!("derive:req={}:{}", derive.input_required, norm.digest),
            "derives",
        );
    }
    index.insert(IrSurface::Action, &action.action_id, &g);
}

fn attach_action_effect(
    g: &mut StructuralGraph,
    root: usize,
    action: &ActionRoot,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    let label = match &action.effect_program {
        None => "effect:none".to_owned(),
        Some(ActionEffectProgram::UpsertInputObject { write_mode, .. }) => {
            let mode = match write_mode {
                UpsertWriteMode::Upsert => "upsert",
                UpsertWriteMode::CreateOnly => "create_only",
                UpsertWriteMode::DraftOnly { .. } => "draft_only",
                UpsertWriteMode::UpdateOnly => "update_only",
            };
            format!("effect:upsert:mode={mode}")
        }
        Some(ActionEffectProgram::FireTransition {
            accept_receipt,
            set_fields,
            ..
        }) => format!(
            "effect:fire_transition:receipt={}:set_fields={}",
            accept_receipt
                .as_ref()
                .map_or(0, |r| r.result_bindings.len().saturating_add(1)),
            set_fields.len()
        ),
        Some(ActionEffectProgram::MutateParentWithRows {
            parent_delete_field,
            collections,
            ..
        }) => {
            let e_node = attach_child(
                g,
                root,
                format!(
                    "effect:mutate_parent_with_rows:del={}:cols={}",
                    parent_delete_field.is_some(),
                    collections.len()
                ),
                "effect",
            );
            for (c_idx, col) in collections.iter().enumerate() {
                let col_node = attach_child(
                    g,
                    e_node,
                    format!(
                        "col:pre={}:der={}",
                        col.preconditions.len(),
                        col.derive.len()
                    ),
                    "has_collection",
                );
                for (p_idx, pre) in col.preconditions.iter().enumerate() {
                    let norm = CanonicalNormalizer::normalize(pre.as_str());
                    attach_child(
                        g,
                        col_node,
                        format!("col_pre:{}", norm.digest),
                        "precondition",
                    );
                    predicates.push(ExtractedPredicate {
                        surface: IrSurface::Action,
                        bucket: format!("{}#col:{c_idx}", action.action_id),
                        unit_id: format!("{}#col:{c_idx}#pre:{p_idx}", action.action_id),
                        normalized: norm,
                    });
                }
                for expr in col.derive.values() {
                    let norm = CanonicalNormalizer::normalize(expr.as_str());
                    attach_child(g, col_node, format!("col_der:{}", norm.digest), "derives");
                }
            }
            return;
        }
    };
    attach_child(g, root, label, "effect");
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
        index.insert(IrSurface::Access, &env.artifact_id, &g);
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
    index.insert(IrSurface::Access, &policy.policy_id, &g);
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
    index.insert(IrSurface::Mapping, &env.artifact_id, &g);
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
    index.insert(IrSurface::QuestionMetric, &env.artifact_id, &g);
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
    index.insert(IrSurface::Ui, &widget.widget_id, &g);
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
