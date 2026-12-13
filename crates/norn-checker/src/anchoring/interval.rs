//! Check 3: temporal interval bindings and Allen interval builtins require
//! `core.TimeInterval` (or `time.WorkingWindow` / `time.MaterializedWindow`)
//! ancestry.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::jdm::JdmNode;
use norn_ir::{
    ActionRoot, ArtifactEnvelope, LawIR, LawModality, LawResponse, RuleRoot, RuleTrigger,
    SliceDeclaration,
};

use super::{AnchoringFinding, TypeIndex, codes, payload_json};

const TIME_INTERVAL_ANCESTORS: &[&str] = &[
    "core.TimeInterval",
    "time.WorkingWindow",
    "time.MaterializedWindow",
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

    let interval_programs: Vec<&norn_ir::v2::core::CoreProgram> = collect_action_programs(action)
        .into_iter()
        .filter(|program| crate::core_expr::program_uses_interval_op(program))
        .collect();
    if interval_programs.is_empty() {
        return;
    }
    let candidates =
        resolve_interval_targets_from_programs(&interval_programs, &action.slice, write_targets);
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

fn collect_action_programs(action: &ActionRoot) -> Vec<&norn_ir::v2::core::CoreProgram> {
    let mut programs: Vec<&norn_ir::v2::core::CoreProgram> = action.preconditions.iter().collect();
    programs.extend(action.derive.iter().map(|s| &s.expression));
    for cmd in &action.commands {
        programs.extend(cmd.name.as_ref());
        programs.extend(cmd.fields.values());
        programs.extend(cmd.expected_modified.as_ref());
        for merge in &cmd.child_merges {
            programs.push(&merge.ownership_value);
            programs.push(&merge.rows);
        }
    }
    programs
}

fn program_uses_interval_capability(program: &norn_ir::v2::core::CoreProgram) -> bool {
    let mut uses_interval = false;
    crate::core_expr::each_op(program, &mut |op| {
        if matches!(op, norn_ir::v2::core::Op::IntervalsOverlap { .. }) {
            uses_interval = true;
        }
    });
    uses_interval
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
    let until_program = match &law.modality {
        LawModality::Until { predicate } => Some(predicate),
        LawModality::Always {} | LawModality::Never {} | LawModality::Eventually {} => None,
    };
    let response_program = match &law.response {
        LawResponse::Predicate { expression } => Some(expression),
        LawResponse::TranslationPreserves { .. }
        | LawResponse::Invariant { .. }
        | LawResponse::Action { .. }
        | LawResponse::Transition { .. } => None,
    };
    let core_uses_interval = law
        .condition
        .iter()
        .chain(until_program)
        .chain(response_program)
        .chain(law.exceptions.iter().map(|e| &e.condition))
        .any(program_uses_interval_capability);
    if core_uses_interval && !index.object_satisfies_any(&law.subject, TIME_INTERVAL_ANCESTORS) {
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
    let interval_programs: Vec<&norn_ir::v2::core::CoreProgram> = collect_rule_programs(&rule)
        .into_iter()
        .filter(|program| crate::core_expr::program_uses_interval_op(program))
        .collect();
    if interval_programs.is_empty() {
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
        resolve_interval_targets_from_programs(&interval_programs, &rule.slice, &trigger_targets);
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

fn collect_rule_programs(rule: &RuleRoot) -> Vec<&norn_ir::v2::core::CoreProgram> {
    let mut programs = Vec::new();
    if let Some(graph) = &rule.graph {
        for node in &graph.nodes {
            match node {
                JdmNode::ExpressionNode { content, .. } => {
                    programs.extend(content.expressions.iter().map(|e| &e.value));
                }
                JdmNode::SwitchNode { content, .. } => {
                    programs.extend(content.statements.iter().map(|s| &s.condition));
                }
                JdmNode::DecisionTableNode { content, .. } => {
                    for row in &content.rules {
                        programs.extend(row.cells.values());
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
    programs
}

fn resolve_interval_targets_from_programs(
    interval_programs: &[&norn_ir::v2::core::CoreProgram],
    slices: &[SliceDeclaration],
    fallback_targets: &BTreeSet<String>,
) -> BTreeSet<String> {
    let slice_map: BTreeMap<&str, &str> = slices
        .iter()
        .map(|s| (s.name.as_str(), s.object_type.as_str()))
        .collect();
    let mut referenced = BTreeSet::new();
    for program in interval_programs {
        for slice_name in crate::core_expr::program_referenced_slice_names(program) {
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
