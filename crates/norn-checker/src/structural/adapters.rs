//! Thin structural adapters for all 9 Norn IR surfaces (`#46`, `#30`, `#38`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, EntityRoot, Invariant, LawIR, LawResponse, PolicyRoot,
    WidgetRoot,
};
use serde_json::Value as JsonValue;

use super::entity;
use super::index::{StructuralGraph, StructuralIndex};
use super::normalizer::{CanonicalNormalizer, NormalizedExpr};
use super::probe::{BoundaryProbe, ThresholdCliff};
use super::prover::{RelationProof, RelationProver, SemanticRelation};
use super::{IrSurface, TraceUnit};

mod action;
mod ordered_fold;
use action::adapt_action;
use ordered_fold::FoldFingerprints;

#[derive(Debug, Clone)]
pub(crate) struct ExtractedPredicate {
    pub(crate) surface: IrSurface,
    pub(crate) bucket: String,
    pub(crate) unit_id: String,
    pub(crate) normalized: NormalizedExpr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationFinding {
    pub surface: IrSurface,
    pub bucket: String,
    pub left_id: String,
    pub right_id: String,
    pub proof: RelationProof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdCliffFinding {
    pub surface: IrSurface,
    pub unit_id: String,
    pub expression: String,
    pub cliff: ThresholdCliff,
}

fn push_pred(
    out: &mut Vec<ExtractedPredicate>,
    surface: IrSurface,
    bucket: impl Into<String>,
    unit_id: String,
    normalized: NormalizedExpr,
) {
    out.push(ExtractedPredicate {
        surface,
        bucket: bucket.into(),
        unit_id,
        normalized,
    });
}

fn payload_to_json(env: &ArtifactEnvelope) -> Result<JsonValue, serde_json::Error> {
    serde_json::to_value(env.payload.to_json_value())
}

pub(crate) fn index_artifacts(
    artifacts: &[ArtifactEnvelope],
    traces: &[TraceUnit],
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let mut folds = FoldFingerprints::new(artifacts);
    for env in artifacts {
        if matches!(env.payload, ArtifactPayload::Entity(_)) {
            adapt_entity(env, index, predicates, decode_errors);
        } else if matches!(env.payload, ArtifactPayload::Law(_)) {
            adapt_law(env, index, predicates, decode_errors);
        } else if matches!(env.payload, ArtifactPayload::Policy(_)) {
            adapt_access(env, index, predicates, decode_errors);
        } else if matches!(env.payload, ArtifactPayload::Widget(_)) {
            adapt_ui(env, index, decode_errors);
        } else if matches!(
            env.payload,
            ArtifactPayload::Rule(_)
                | ArtifactPayload::Action(_)
                | ArtifactPayload::Mapping(_)
                | ArtifactPayload::Derived(_)
        ) {
            let Ok(val) = payload_to_json(env) else {
                decode_errors.push(format!("{}: failed to serialize payload", env.artifact_id));
                continue;
            };
            if matches!(env.payload, ArtifactPayload::Rule(_)) {
                adapt_decision(env, &val, index, predicates, &mut folds);
            } else if matches!(env.payload, ArtifactPayload::Action(_)) {
                adapt_action(env, &val, index, predicates, decode_errors);
            } else if matches!(env.payload, ArtifactPayload::Mapping(_)) {
                adapt_mapping(env, &val, index, predicates);
            } else {
                adapt_question_metric(env, &val, index, predicates);
            }
        }
    }
    for trace in traces {
        let mut g = StructuralGraph::default();
        let mut prev = g.add_node(format!("trace:steps={}", trace.steps.len()));
        for step in &trace.steps {
            prev = g.child(prev, "next", format!("step:{}:{}", step.kind, step.outcome));
        }
        index.insert(IrSurface::Trace, &trace.id, &g);
    }
}

fn sort_bucket(group: &mut [&ExtractedPredicate]) {
    group.sort_by(|a, b| a.unit_id.cmp(&b.unit_id));
}

pub(crate) fn prove_bucket_relations(predicates: &[ExtractedPredicate]) -> Vec<RelationFinding> {
    let mut grouped: BTreeMap<(IrSurface, &str), Vec<&ExtractedPredicate>> = BTreeMap::new();
    for p in predicates {
        grouped
            .entry((p.surface, p.bucket.as_str()))
            .or_default()
            .push(p);
    }
    let mut findings = Vec::new();
    for ((surface, bucket), mut group) in grouped {
        sort_bucket(&mut group);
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
                        bucket: bucket.to_owned(),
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

pub(crate) fn find_threshold_cliffs(
    predicates: &[ExtractedPredicate],
) -> Vec<ThresholdCliffFinding> {
    predicates
        .iter()
        .flat_map(|p| {
            BoundaryProbe::detect_threshold_cliffs(&p.normalized)
                .into_iter()
                .map(|cliff| ThresholdCliffFinding {
                    surface: p.surface,
                    unit_id: p.unit_id.clone(),
                    expression: p.normalized.source.clone(),
                    cliff,
                })
        })
        .collect()
}

fn push_invariants(id: &str, invariants: &[Invariant], out: &mut Vec<ExtractedPredicate>) {
    for inv in invariants {
        push_pred(
            out,
            IrSurface::Entity,
            id,
            format!("{id}#inv:{}", inv.id.as_str()),
            CanonicalNormalizer::program(&inv.rule.program),
        );
    }
}

fn adapt_entity(
    env: &ArtifactEnvelope,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(root) = env.payload.to_json_value().decode::<EntityRoot>() else {
        decode_errors.push(format!("{}: failed to decode EntityRoot", env.artifact_id));
        return;
    };
    match root {
        EntityRoot::V2(v2) => {
            let id = v2.object_type.name.as_str().to_owned();
            push_invariants(&id, &v2.object_type.invariants, predicates);
            index.insert_entity(
                &id,
                entity::object_shape(v2.object_type, v2.mutation_authority.as_ref()),
            );
        }
        EntityRoot::V2Interface(iface) => {
            let name = iface.interface.name.as_str().to_owned();
            push_invariants(&name, &iface.interface.invariants, predicates);
            index.insert_entity(&name, entity::interface_shape(iface.interface));
        }
        EntityRoot::V1(v1) => {
            let mut g = StructuralGraph::default();
            let root = g.add_node("entity:v1");
            for field in v1.fields.values() {
                g.child(
                    root,
                    "has_field",
                    format!("field:{}", serde_json::to_string(field).unwrap_or_default()),
                );
            }
            index.insert(IrSurface::Entity, &v1.object_kind, &g);
        }
        EntityRoot::V2Extension(_) | EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => {
        }
    }
}

fn adapt_law(
    env: &ArtifactEnvelope,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(law) = env.payload.to_json_value().decode::<LawIR>() else {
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
        g.child(
            root,
            "condition",
            format!("cond:{}", CanonicalNormalizer::program(cond).digest),
        );
    }
    if let LawResponse::Predicate { expression } = &law.response {
        let norm = match &law.condition {
            Some(cond) => CanonicalNormalizer::implies(cond, expression),
            None => CanonicalNormalizer::program(expression),
        };
        g.child(root, "response", format!("pred:{}", norm.digest));
        push_pred(
            predicates,
            IrSurface::Law,
            law.subject,
            law.id.clone(),
            norm,
        );
    } else {
        g.child(root, "response", format!("resp:{:?}", law.response));
    }
    index.insert(IrSurface::Law, &law.id, &g);
}

fn json_opt_str<'a>(val: &'a JsonValue, key: &str) -> Option<&'a str> {
    val.get(key).and_then(JsonValue::as_str)
}

fn json_str<'a>(val: &'a JsonValue, key: &str, default: &'a str) -> &'a str {
    json_opt_str(val, key).unwrap_or(default)
}

fn json_arr<'a>(val: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    val.get(key)
        .and_then(JsonValue::as_array)
        .map_or(&[], Vec::as_slice)
}

fn attach_schema(
    g: &mut StructuralGraph,
    parent: usize,
    edge: &str,
    schema: Option<&JsonValue>,
    fmt: impl Fn(&str, &JsonValue, bool) -> String,
) {
    let Some(props) = schema
        .and_then(|s| s.get("properties"))
        .and_then(JsonValue::as_object)
    else {
        return;
    };
    let req: BTreeSet<&str> = schema
        .map_or(&[][..], |s| json_arr(s, "required"))
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    for (name, prop) in props {
        g.child(
            parent,
            edge,
            fmt(name, prop, super::has_in(&req, name.as_str())),
        );
    }
}

fn adapt_decision(
    env: &ArtifactEnvelope,
    val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    folds: &mut FoldFingerprints<'_>,
) {
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "decision:{}:trig={}:slice={}:scmd={}:prin={}:def={}",
        json_str(val, "contract", "jdm"),
        json_arr(val, "triggers").len(),
        json_arr(val, "slice").len(),
        json_arr(val, "sourceCommands").len(),
        json_arr(val, "principalInputs").len(),
        val.get("defaults").is_some_and(|v| !v.is_null()),
    ));
    let fmt = |prefix: &'static str| {
        move |_: &str, p: &JsonValue, req: bool| {
            format!(
                "{prefix}:type={}:norn={}:scale={}:fmt={}:enum={}:const={}:req={req}",
                json_str(p, "type", "any"),
                json_str(p, "nornType", ""),
                p.get("scale").and_then(JsonValue::as_u64).unwrap_or(0),
                json_str(p, "format", ""),
                json_arr(p, "enum").len(),
                p.get("const").is_some(),
            )
        }
    };
    attach_schema(
        &mut g,
        root,
        "has_input",
        val.get("inputSchema"),
        fmt("in_prop"),
    );
    attach_schema(
        &mut g,
        root,
        "has_output",
        val.get("outputSchema"),
        fmt("out_prop"),
    );

    let nodes = val
        .pointer("/graph/nodes")
        .or_else(|| val.get("nodes"))
        .and_then(JsonValue::as_array);
    let edges = val
        .pointer("/graph/edges")
        .or_else(|| val.get("edges"))
        .and_then(JsonValue::as_array);
    if let Some(nodes) = nodes {
        attach_decision_graph(env, nodes, edges, &mut g, root, predicates, folds);
    } else if let Some(v1) = val.get("decision") {
        g.child(
            root,
            "has_v1",
            format!(
                "decision_v1:{}",
                CanonicalNormalizer::normalize(&v1.to_string()).digest
            ),
        );
    }
    index.insert(IrSurface::Decision, &env.artifact_id, &g);
}

fn attach_decision_graph(
    env: &ArtifactEnvelope,
    nodes: &[JsonValue],
    edges: Option<&Vec<JsonValue>>,
    g: &mut StructuralGraph,
    root: usize,
    predicates: &mut Vec<ExtractedPredicate>,
    folds: &mut FoldFingerprints<'_>,
) {
    let (mut node_idx, mut branches) = (BTreeMap::new(), BTreeMap::new());
    for node in nodes {
        let kind = json_str(node, "type", "node");
        let idx = match kind {
            "decisionTableNode" => attach_table(env, node, g, root, predicates),
            "expressionNode" => {
                let n = g.child(root, "has_node", "jdm:expressionNode");
                for item in node
                    .get("content")
                    .map_or(&[][..], |c| json_arr(c, "expressions"))
                {
                    if let Some(v) = json_opt_str(item, "value") {
                        g.child(
                            n,
                            "has_expr",
                            format!("expr:{}", CanonicalNormalizer::normalize(v).digest),
                        );
                    }
                }
                n
            }
            "decisionNode" => g.child(root, "has_node", folds.node_label(env, node)),
            "switchNode" => attach_switch(env, node, g, root, predicates, &mut branches),
            _ => g.child(root, "has_node", format!("jdm:{kind}")),
        };
        if let Some(id) = json_opt_str(node, "id") {
            node_idx.insert(id, idx);
        }
    }
    for e in edges.into_iter().flatten() {
        if let (Some(src), Some(dst)) = (json_opt_str(e, "sourceId"), json_opt_str(e, "targetId"))
            && let Some(&d) = node_idx.get(dst)
            && let Some(s) = json_opt_str(e, "sourceHandle")
                .and_then(|h| branches.get(&(src, h)).copied())
                .or_else(|| node_idx.get(src).copied())
        {
            g.add_edge(s, d, "jdm_edge");
        }
    }
}

fn attach_table(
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
    let n_idx = g.child(
        root,
        "has_node",
        format!("jdm:decisionTableNode:hit={hit}:pt={pt}"),
    );
    let Some(content) = content.filter(|c| c.is_object()) else {
        return n_idx;
    };
    let tid = json_str(node, "id", "table");
    let inputs: Vec<_> = json_arr(content, "inputs")
        .iter()
        .filter_map(|i| {
            Some((
                json_opt_str(i, "id")?,
                json_opt_str(i, "field")
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ))
        })
        .collect();
    let outputs: Vec<_> = json_arr(content, "outputs")
        .iter()
        .filter_map(|o| {
            Some((
                json_opt_str(o, "id")?,
                g.child(n_idx, "has_out_col", "table_out_col"),
            ))
        })
        .collect();
    for (row_idx, row) in json_arr(content, "rules").iter().enumerate() {
        let Some(obj) = row.as_object() else { continue };
        let terms: Vec<_> = inputs
            .iter()
            .filter_map(|&(col, field)| {
                let t = obj.get(col)?.as_str()?.trim();
                (!t.is_empty())
                    .then(|| field.map_or_else(|| format!("({t})"), |f| unary_cell(f, t)))
            })
            .collect();
        let expr = if terms.is_empty() {
            "true".to_owned()
        } else {
            terms.join(" && ")
        };
        let norm = CanonicalNormalizer::normalize(&expr);
        let r_node = g.child(n_idx, "has_row", format!("row:{}", norm.digest));
        for &(out_id, col_node) in &outputs {
            if let Some(val) = obj.get(out_id) {
                let text = val
                    .as_str()
                    .map(str::trim)
                    .map_or_else(|| val.to_string(), str::to_owned);
                if !text.is_empty() {
                    let o_node = g.child(
                        r_node,
                        "row_output",
                        format!("row_out:{}", CanonicalNormalizer::normalize(&text).digest),
                    );
                    g.add_edge(o_node, col_node, "binds_col");
                }
            }
        }
        push_pred(
            predicates,
            IrSurface::Decision,
            format!("{}#{tid}", env.artifact_id),
            format!("{}#{tid}#row:{row_idx}", env.artifact_id),
            norm,
        );
    }
    n_idx
}

fn attach_switch<'a>(
    env: &ArtifactEnvelope,
    node: &'a JsonValue,
    g: &mut StructuralGraph,
    root: usize,
    predicates: &mut Vec<ExtractedPredicate>,
    branches: &mut BTreeMap<(&'a str, &'a str), usize>,
) -> usize {
    let (n_idx, sid) = (
        g.child(root, "has_node", "jdm:switchNode"),
        json_str(node, "id", "switch"),
    );
    for (idx, stmt) in node
        .get("content")
        .map_or(&[][..], |c| json_arr(c, "statements"))
        .iter()
        .enumerate()
    {
        let cond = json_str(stmt, "condition", "").trim();
        let b_node = if cond.is_empty() {
            g.child(n_idx, "has_branch", "switch_cond:default")
        } else {
            let norm = CanonicalNormalizer::normalize(cond);
            let b = g.child(n_idx, "has_branch", format!("switch_cond:{}", norm.digest));
            push_pred(
                predicates,
                IrSurface::Decision,
                format!("{}#{sid}", env.artifact_id),
                format!("{}#{sid}#branch:{idx}", env.artifact_id),
                norm,
            );
            b
        };
        if let (Some(nid), Some(st_id)) = (json_opt_str(node, "id"), json_opt_str(stmt, "id")) {
            branches.insert((nid, st_id), b_node);
        }
    }
    n_idx
}

fn unary_cell(field: &str, cell: &str) -> String {
    if ["<=", ">=", "==", "!=", "<", ">"]
        .iter()
        .any(|op| cell.starts_with(op))
    {
        format!("{field} {cell}")
    } else if cell.contains(field) {
        format!("({cell})")
    } else {
        format!("{field} == {cell}")
    }
}

fn adapt_access(
    env: &ArtifactEnvelope,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
    decode_errors: &mut Vec<String>,
) {
    let Ok(policy_root) = env.payload.to_json_value().decode::<PolicyRoot>() else {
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
        let cond = if rule.all_of.is_empty() {
            "true".to_owned()
        } else {
            rule.all_of
                .iter()
                .map(|c| serde_json::to_string(c).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(" && ")
        };
        let norm = CanonicalNormalizer::normalize(&cond);
        g.child(
            root,
            "has_rule",
            format!("rule:actions={}:cond={}", rule.actions.len(), norm.digest),
        );
        for act in &rule.actions {
            push_pred(
                predicates,
                IrSurface::Access,
                format!("{}:{act}", rule.resource_type.as_str()),
                format!("{}#{}", policy.policy_id, rule.rule_id),
                norm.clone(),
            );
        }
    }
    index.insert(IrSurface::Access, &policy.policy_id, &g);
}

fn adapt_mapping(
    env: &ArtifactEnvelope,
    val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    let mut g = StructuralGraph::default();
    let (root, bucket) = (
        g.add_node("mapping"),
        json_str(val, "target", &env.artifact_id),
    );
    if let Some(fields) = val.get("fields").and_then(JsonValue::as_object) {
        for (idx, (_, spec)) in fields.iter().enumerate() {
            let expr = json_opt_str(spec, "expression")
                .or_else(|| spec.as_str())
                .unwrap_or("");
            if expr.is_empty() {
                g.child(root, "maps", "map_field:direct");
            } else {
                let norm = CanonicalNormalizer::normalize(expr);
                g.child(root, "maps", format!("map_field:{}", norm.digest));
                push_pred(
                    predicates,
                    IrSurface::Mapping,
                    bucket,
                    format!("{}#field:{idx}", env.artifact_id),
                    norm,
                );
            }
        }
    }
    index.insert(IrSurface::Mapping, &env.artifact_id, &g);
}

fn adapt_question_metric(
    env: &ArtifactEnvelope,
    val: &JsonValue,
    index: &mut StructuralIndex,
    predicates: &mut Vec<ExtractedPredicate>,
) {
    let mut g = StructuralGraph::default();
    let kind = json_str(val, "kind", "derived");
    let root = g.add_node(format!("derived:{kind}"));
    for key in ["expression", "formula", "filter", "where"] {
        if let Some(expr) = json_opt_str(val, key) {
            let norm = CanonicalNormalizer::normalize(expr);
            g.child(root, key, format!("{key}:{}", norm.digest));
            push_pred(
                predicates,
                IrSurface::QuestionMetric,
                kind,
                format!("{}#{key}", env.artifact_id),
                norm,
            );
        }
    }
    index.insert(IrSurface::QuestionMetric, &env.artifact_id, &g);
}

fn adapt_ui(env: &ArtifactEnvelope, index: &mut StructuralIndex, decode_errors: &mut Vec<String>) {
    let Ok(w) = env.payload.to_json_value().decode::<WidgetRoot>() else {
        decode_errors.push(format!("{}: failed to decode WidgetRoot", env.artifact_id));
        return;
    };
    let mut g = StructuralGraph::default();
    let root = g.add_node(format!(
        "widget:states={}:deps={}:actions={}:perms={}",
        w.view_states.len(),
        w.data_dependencies.len(),
        w.action_bindings.len(),
        w.permissions.len()
    ));
    if let Some(ux) = &w.ux {
        let ux_n = g.child(
            root,
            "has_ux",
            format!(
                "ux:pages={}:bindings={}:actions={}:fields={}:forms={}",
                ux.pages.len(),
                ux.data_bindings.len(),
                ux.action_bindings.len(),
                ux.fields.len(),
                ux.forms.len()
            ),
        );
        for b in &ux.data_bindings {
            g.child(
                ux_n,
                "has_binding",
                format!(
                    "binding:query={}",
                    serde_json::to_string(&b.query).unwrap_or_default()
                ),
            );
        }
        for f in &ux.forms {
            g.child(
                ux_n,
                "has_form",
                format!(
                    "form:mode={:?}:inputs={}:sev={:?}:str={:?}",
                    f.mode,
                    f.input_names.len(),
                    f.submit.confirmation.severity,
                    f.submit.confirmation.strength
                ),
            );
        }
    }
    index.insert(IrSurface::Ui, &w.widget_id, &g);
}
