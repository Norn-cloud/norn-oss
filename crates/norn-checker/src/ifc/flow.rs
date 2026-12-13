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
            [only]
                if only.id == program.body.result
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
    let labels = |expression: &CoreProgram| slice_labels(expression, &rule.slice, catalog);
    for (index, node) in graph.nodes.iter().enumerate() {
        let pointer = format!("/payload/graph/nodes/{index}");
        match node {
            JdmNode::SwitchNode { content, .. } => {
                for statement in &content.statements {
                    flow.seed(node.id(), labels(&statement.condition));
                }
            }
            JdmNode::ExpressionNode { content, .. } => {
                for assignment in &content.expressions {
                    flow.seed(node.id(), labels(&assignment.value));
                }
            }
            JdmNode::DecisionTableNode { content, .. } => {
                let mut previous_conditions = Labels::new();
                for (row_index, row) in content.rules.iter().enumerate() {
                    let row_pointer = format!("{pointer}/content/rules/{row_index}");
                    for input in &content.inputs {
                        let Some(condition) = row.cells.get(&input.id) else {
                            continue;
                        };
                        if is_wildcard_cell(condition) {
                            continue;
                        }
                        if let Some(field) = &input.field {
                            previous_conditions.extend(slice_field_labels(
                                field.as_str(),
                                &rule.slice,
                                catalog,
                            ));
                        }
                        previous_conditions.extend(labels(condition));
                    }
                    flow.seed(&row_pointer, previous_conditions.clone());
                    flow.edge(node.id(), &row_pointer);
                    for output in &content.outputs {
                        if let Some(value) = row.cells.get(&output.id) {
                            flow.seed(&row_pointer, labels(value));
                        }
                    }
                    flow.edge(&row_pointer, node.id());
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
