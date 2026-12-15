use norn_ir::v2::core::{CoreProgram, Literal, Op};
use norn_ir::{ArtifactEnvelope, JdmNode, RuleContractV2, RuleRoot};

use super::ClassificationLabel;
use super::analysis::{Dependencies, Labels, Markings, slice_field_labels, slice_labels};
use crate::Diagnostic;
use crate::entity_instance::EffectiveCatalog;

fn is_wildcard_cell(program: &CoreProgram) -> bool {
    program.params.is_empty()
        && program.tables.is_empty()
        && matches!(
            program.body.lets.as_slice(),
            [only] if only.id == program.body.result
                && matches!(only.op, Op::Const { value: Literal::Bool(true) })
        )
}

pub(super) fn check(
    artifact: &ArtifactEnvelope,
    rule: &RuleRoot,
    catalog: &EffectiveCatalog,
    markings: &Markings,
) -> Vec<Diagnostic> {
    let Some(graph) = &rule.graph else {
        return Vec::new();
    };
    if rule.contract != Some(RuleContractV2::Decide) || rule.slice.is_empty() {
        return Vec::new();
    }
    let mut flow = Dependencies::default();
    for edge in &graph.edges {
        flow.edge(&edge.source_id, &edge.target_id);
    }
    let labels = |expr: &CoreProgram| slice_labels(expr, &rule.slice, catalog);
    for (index, node) in graph.nodes.iter().enumerate() {
        let pointer = format!("/payload/graph/nodes/{index}");
        match node {
            JdmNode::SwitchNode { content, .. } => {
                for s in &content.statements {
                    flow.seed(node.id(), labels(&s.condition));
                }
            }
            JdmNode::ExpressionNode { content, .. } => {
                for a in &content.expressions {
                    flow.seed(node.id(), labels(&a.value));
                }
            }
            JdmNode::DecisionTableNode { content, .. } => {
                let mut prev = Labels::new();
                for (ri, row) in content.rules.iter().enumerate() {
                    let row_ptr = format!("{pointer}/content/rules/{ri}");
                    for input in &content.inputs {
                        let Some(cond) = row.cells.get(&input.id).filter(|c| !is_wildcard_cell(c))
                        else {
                            continue;
                        };
                        if let Some(field) = &input.field {
                            prev.extend(slice_field_labels(field.as_str(), &rule.slice, catalog));
                        }
                        prev.extend(labels(cond));
                    }
                    flow.seed(&row_ptr, prev.clone());
                    flow.edge(node.id(), &row_ptr);
                    for output in &content.outputs {
                        if let Some(val) = row.cells.get(&output.id) {
                            flow.seed(&row_ptr, labels(val));
                        }
                    }
                    flow.edge(&row_ptr, node.id());
                }
            }
            JdmNode::OutputNode { .. } => {
                flow.edge(node.id(), &pointer);
                flow.sink(
                    pointer,
                    ClassificationLabel::default(),
                    "Flow output, including facts, commands and timers",
                );
            }
            JdmNode::InputNode { .. }
            | JdmNode::DecisionNode { .. }
            | JdmNode::FunctionNode { .. }
            | JdmNode::CustomNode { .. } => {}
        }
    }
    flow.findings(artifact, markings)
}
