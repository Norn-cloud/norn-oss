//! Check 3: temporal interval bindings and Allen interval builtins require
//! `core.TimeInterval` (or `time.WorkingWindow` / `time.MaterializedWindow`)
//! ancestry.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::jdm::JdmNode;
use norn_ir::{
    ActionRoot, ArtifactEnvelope, LawIR, LawModality, LawResponse, ObjectTypeDef, RuleRoot,
    RuleTrigger, SliceDeclaration,
};

use super::{AnchoringFinding, TypeIndex, codes, payload_json};

const TIME_INTERVAL_ANCESTORS: &[&str] = &[
    "core.TimeInterval",
    "time.WorkingWindow",
    "time.MaterializedWindow",
];

const ALLEN_INTERVAL_BUILTINS: &[&str] = &[
    "intervals_overlap",
    "interval_gap_seconds",
    "interval_intersection_seconds",
];

const FIX_INTERVAL: &str = "Have the interval-bound object type transitively implement core.TimeInterval (or extend time.WorkingWindow or time.MaterializedWindow) so temporal ordering law C6 (start < end) is enforced.";

fn push_interval(
    out: &mut Vec<AnchoringFinding>,
    artifact_id: &str,
    source: &str,
    target: &str,
    pointer: impl Into<String>,
) {
    out.push(AnchoringFinding::new(
        codes::INTERVAL_REQUIRES_TIME_INTERVAL,
        "temporal_interval",
        artifact_id,
        target,
        pointer,
        format!(
            "temporal interval capability in `{source}` targets object type `{target}` without `core.TimeInterval` ancestry"
        ),
        FIX_INTERVAL,
    ));
}

pub(super) fn check_entity_interval_invariants(
    artifact: &ArtifactEnvelope,
    def: &ObjectTypeDef,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let name = def.name.as_str();
    if index.object_satisfies_any(name, TIME_INTERVAL_ANCESTORS) {
        return;
    }
    for (idx, inv) in def.invariants.iter().enumerate() {
        if uses_allen_interval_builtin(inv.expression.as_str()) {
            push_interval(
                out,
                &artifact.artifact_id,
                inv.id.as_str(),
                name,
                format!("/payload/objectType/invariants/{idx}"),
            );
        }
    }
}

pub(super) fn check_action_interval(
    artifact: &ArtifactEnvelope,
    action: &ActionRoot,
    write_targets: &BTreeSet<String>,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let mut interval_flagged = BTreeSet::new();
    if action.interval.is_some() {
        for target in write_targets {
            if !index.object_satisfies_any(target, TIME_INTERVAL_ANCESTORS) {
                interval_flagged.insert(target.clone());
                push_interval(
                    out,
                    &artifact.artifact_id,
                    &action.action_id,
                    target,
                    "/payload/interval",
                );
            }
        }
    }

    let interval_exprs: Vec<&str> = collect_action_expressions(action)
        .into_iter()
        .filter(|expr| uses_allen_interval_builtin(expr))
        .collect();
    if interval_exprs.is_empty() {
        return;
    }
    let candidates =
        resolve_interval_targets_from_exprs(&interval_exprs, &action.slice, write_targets);
    if candidates
        .iter()
        .any(|target| index.object_satisfies_any(target, TIME_INTERVAL_ANCESTORS))
    {
        return;
    }
    for target in candidates {
        if !interval_flagged.contains(&target) {
            push_interval(
                out,
                &artifact.artifact_id,
                &action.action_id,
                &target,
                "/payload/preconditions",
            );
        }
    }
}

fn collect_action_expressions(action: &ActionRoot) -> Vec<&str> {
    let mut exprs: Vec<&str> = action
        .preconditions
        .iter()
        .map(norn_ir::ZenExpression::as_str)
        .collect();
    exprs.extend(action.derive.iter().map(|s| s.expression.as_str()));
    for cmd in &action.commands {
        exprs.extend(cmd.name.as_ref().map(norn_ir::ZenExpression::as_str));
        exprs.extend(cmd.fields.values().map(norn_ir::ZenExpression::as_str));
        exprs.extend(
            cmd.expected_modified
                .as_ref()
                .map(norn_ir::ZenExpression::as_str),
        );
    }
    exprs
}

pub(super) fn check_law_artifact(
    artifact: &ArtifactEnvelope,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let Some(law) = payload_json(artifact).and_then(|v| serde_json::from_value::<LawIR>(v).ok())
    else {
        return;
    };
    let mut exprs = Vec::new();
    exprs.extend(law.condition.as_ref().map(norn_ir::ZenExpression::as_str));
    match &law.modality {
        LawModality::Until { predicate } => exprs.push(predicate.as_str()),
        LawModality::Always {} | LawModality::Never {} | LawModality::Eventually {} => {}
    }
    match &law.response {
        LawResponse::Predicate { expression } => exprs.push(expression.as_str()),
        LawResponse::TranslationPreserves { assignments, .. } => {
            exprs.extend(assignments.values().map(norn_ir::ZenExpression::as_str));
        }
        LawResponse::Invariant { .. }
        | LawResponse::Action { .. }
        | LawResponse::Transition { .. } => {}
    }
    exprs.extend(law.exceptions.iter().map(|e| e.condition.as_str()));
    if exprs.into_iter().any(uses_allen_interval_builtin)
        && !index.object_satisfies_any(&law.subject, TIME_INTERVAL_ANCESTORS)
    {
        push_interval(
            out,
            &artifact.artifact_id,
            &law.id,
            &law.subject,
            "/payload/subject",
        );
    }
}

pub(super) fn check_rule_artifact(
    artifact: &ArtifactEnvelope,
    index: &TypeIndex,
    out: &mut Vec<AnchoringFinding>,
) {
    let Some(rule) =
        payload_json(artifact).and_then(|v| serde_json::from_value::<RuleRoot>(v).ok())
    else {
        return;
    };
    let interval_exprs: Vec<&str> = collect_rule_expressions(&rule)
        .into_iter()
        .filter(|expr| uses_allen_interval_builtin(expr))
        .collect();
    if interval_exprs.is_empty() {
        return;
    }
    let mut trigger_targets = BTreeSet::new();
    for trigger in &rule.triggers {
        match trigger {
            RuleTrigger::Transitioned { object_type, .. }
            | RuleTrigger::Created { object_type, .. }
            | RuleTrigger::Deleted { object_type, .. }
            | RuleTrigger::Modified { object_type, .. } => {
                trigger_targets.insert(object_type.as_str().to_owned());
            }
            RuleTrigger::Observed { .. } => {}
        }
    }
    let candidates =
        resolve_interval_targets_from_exprs(&interval_exprs, &rule.slice, &trigger_targets);
    if candidates
        .iter()
        .any(|target| index.object_satisfies_any(target, TIME_INTERVAL_ANCESTORS))
    {
        return;
    }
    for target in candidates {
        push_interval(
            out,
            &artifact.artifact_id,
            &rule.rule_id,
            &target,
            "/payload/graph",
        );
    }
}

fn collect_rule_expressions(rule: &RuleRoot) -> Vec<&str> {
    let mut exprs = Vec::new();
    if let Some(graph) = &rule.graph {
        for node in &graph.nodes {
            match node {
                JdmNode::ExpressionNode { content, .. } => {
                    exprs.extend(content.expressions.iter().map(|e| e.value.as_str()));
                }
                JdmNode::SwitchNode { content, .. } => {
                    exprs.extend(content.statements.iter().map(|s| s.condition.as_str()));
                }
                JdmNode::DecisionTableNode { content, .. } => {
                    for row in &content.rules {
                        exprs.extend(row.cells.values().map(norn_ir::ZenExpression::as_str));
                    }
                }
                JdmNode::InputNode { .. }
                | JdmNode::OutputNode { .. }
                | JdmNode::DecisionNode { .. }
                | JdmNode::FunctionNode { .. }
                | JdmNode::CustomNode { .. } => {}
            }
        }
    }
    exprs
}

fn resolve_interval_targets_from_exprs(
    interval_exprs: &[&str],
    slices: &[SliceDeclaration],
    fallback_targets: &BTreeSet<String>,
) -> BTreeSet<String> {
    let slice_map: BTreeMap<&str, &str> = slices
        .iter()
        .map(|s| (s.name.as_str(), s.object_type.as_str()))
        .collect();
    let mut referenced = BTreeSet::new();
    for expr in interval_exprs {
        for slice_name in referenced_slice_names(expr) {
            if let Some(obj_type) = slice_map.get(slice_name.as_str()) {
                referenced.insert((*obj_type).to_owned());
            }
        }
    }
    if !referenced.is_empty() {
        return referenced;
    }
    let mut all = fallback_targets.clone();
    all.extend(slices.iter().map(|s| s.object_type.as_str().to_owned()));
    all
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn visit_expr_identifiers(expr: &str, mut visit: impl FnMut(&str, usize, &[u8]) -> bool) {
    let bytes = expr.as_bytes();
    let mut i = 0_usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    while let Some(&byte) = bytes.get(i) {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quote = None;
            }
            i = i.saturating_add(1);
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
            i = i.saturating_add(1);
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let mut token = Vec::new();
            while let Some(&b) = bytes.get(i) {
                if is_ident_byte(b) {
                    token.push(b);
                    i = i.saturating_add(1);
                } else {
                    break;
                }
            }
            if let Ok(ident) = std::str::from_utf8(&token)
                && visit(ident, i, bytes)
            {
                return;
            }
            continue;
        }
        i = i.saturating_add(1);
    }
}

pub(super) fn uses_allen_interval_builtin(expr: &str) -> bool {
    let mut found = false;
    visit_expr_identifiers(expr, |ident, after, bytes| {
        if !ALLEN_INTERVAL_BUILTINS.contains(&ident) {
            return false;
        }
        let mut look = after;
        while bytes.get(look).is_some_and(u8::is_ascii_whitespace) {
            look = look.saturating_add(1);
        }
        if bytes.get(look) == Some(&b'(') {
            found = true;
            return true;
        }
        false
    });
    found
}

fn referenced_slice_names(expr: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    visit_expr_identifiers(expr, |ident, after, bytes| {
        if ident == "slice" && bytes.get(after) == Some(&b'.') {
            let mut look = after.saturating_add(1);
            let mut member = Vec::new();
            while let Some(&b) = bytes.get(look) {
                if is_ident_byte(b) {
                    member.push(b);
                    look = look.saturating_add(1);
                } else {
                    break;
                }
            }
            if let Ok(name) = String::from_utf8(member)
                && !name.is_empty()
            {
                out.insert(name);
            }
        }
        false
    });
    out
}
