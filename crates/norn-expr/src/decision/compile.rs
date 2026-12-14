//! Compiling an admitted `RuleIR` v2 [`JdmGraph`] into executable typed Core
//! graph nodes, enforcing closed read scopes, strict dotted field paths, and
//! ordered-fold non-nesting contracts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_ir::jdm::{
    JdmDecisionTableContent, JdmEdge, JdmExecutionMode, JdmExpressionContent, JdmGraph,
    JdmHitPolicy, JdmNode, JdmSchemaContent, JdmSwitchContent,
};
use norn_ir::rule::DECIDE_PRINCIPAL_MEMBER;
use norn_ir::{RULE_IR_V2_VERSION, RuleContractV2, RuleRoot};

use super::admit::{AssignmentFuel, MAX_SUB_DECISION_CLOSURE, MAX_SUB_DECISION_DEPTH};
use super::contract::invalid_schema;
use super::core_eval::{FieldPath, ProgramScope, admit_core_program};
use super::engine::{
    Assignment, CompiledProgram, Decision, Edge, ExecutionMode, Graph, Loader, Node, NodeKind,
    Statement, Table, TableInput, TableOutput, TableRow, Transform,
};
use super::error::AdmissionError;

/// The JDM graph of a `RuleIR` v2 rule that implements `contract`.
pub(crate) fn decision_graph(
    rule: &RuleRoot,
    contract: RuleContractV2,
) -> Result<&JdmGraph, AdmissionError> {
    let graph = rule
        .graph
        .as_ref()
        .filter(|_| rule.rule_version == RULE_IR_V2_VERSION && rule.decision.is_none())
        .ok_or_else(|| AdmissionError::NotDecisionGraph {
            rule_id: rule.rule_id.clone(),
            rule_version: rule.rule_version.clone(),
        })?;
    if rule.contract != Some(contract) {
        return Err(AdmissionError::WrongContract {
            rule_id: rule.rule_id.clone(),
            expected: match contract {
                RuleContractV2::Decide => "decide",
                RuleContractV2::SubDecision => "sub_decision",
            },
        });
    }
    Ok(graph)
}

fn sub_decision_keys(graph: &JdmGraph) -> impl Iterator<Item = &str> {
    graph.nodes.iter().filter_map(|node| match node {
        JdmNode::DecisionNode { content, .. } => Some(content.key.as_str()),
        JdmNode::InputNode { .. }
        | JdmNode::OutputNode { .. }
        | JdmNode::ExpressionNode { .. }
        | JdmNode::DecisionTableNode { .. }
        | JdmNode::SwitchNode { .. }
        | JdmNode::FunctionNode { .. }
        | JdmNode::CustomNode { .. } => None,
    })
}

/// Derives the closed read-alias scope for one graph from its declared
/// `inputSchema` members, node outputs, sub-decision output schemas (when a
/// sub-decision omits `outputPath`), and principal input declarations.
pub(crate) fn insert_root(allowed: &mut BTreeSet<String>, path: &str) {
    let trimmed = path.trim();
    let trimmed = trimmed.strip_suffix("[]").unwrap_or(trimmed).trim();
    if let Some(first) = trimmed.split('.').next()
        && !first.is_empty()
    {
        allowed.insert(first.to_owned());
    }
}

fn graph_scope(
    rule: &RuleRoot,
    graph: &JdmGraph,
    sub_decisions: &BTreeMap<String, RuleRoot>,
    is_root: bool,
) -> ProgramScope {
    let mut allowed = BTreeSet::from([
        "$".to_owned(),
        "$nodes".to_owned(),
        "input".to_owned(),
        "self".to_owned(),
    ]);
    if let Some(properties) = rule
        .input_schema
        .get("properties")
        .and_then(norn_ir::JsonValue::as_object)
    {
        for key in properties.keys() {
            allowed.insert(key.clone());
        }
    }
    for node in &graph.nodes {
        match node {
            JdmNode::ExpressionNode { content, .. } => {
                if let Some(path) = content.output_path.as_deref()
                    && !path.trim().is_empty()
                {
                    insert_root(&mut allowed, path);
                } else {
                    for expr in &content.expressions {
                        insert_root(&mut allowed, &expr.key);
                    }
                }
            }
            JdmNode::DecisionTableNode { content, .. } => {
                if let Some(path) = content.output_path.as_deref()
                    && !path.trim().is_empty()
                {
                    insert_root(&mut allowed, path);
                } else {
                    for output in &content.outputs {
                        insert_root(&mut allowed, &output.field);
                    }
                }
            }
            JdmNode::DecisionNode { content, .. } => {
                if let Some(path) = content.output_path.as_deref()
                    && !path.trim().is_empty()
                {
                    insert_root(&mut allowed, path);
                } else if let Some(sub) = sub_decisions.get(&content.key)
                    && let Some(properties) = sub
                        .output_schema
                        .get("properties")
                        .and_then(norn_ir::JsonValue::as_object)
                {
                    for key in properties.keys() {
                        allowed.insert(key.clone());
                    }
                }
            }
            JdmNode::InputNode { .. }
            | JdmNode::OutputNode { .. }
            | JdmNode::SwitchNode { .. }
            | JdmNode::FunctionNode { .. }
            | JdmNode::CustomNode { .. } => {}
        }
    }
    let mut forbidden = BTreeSet::new();
    if is_root && rule.principal_inputs.is_empty() {
        allowed.remove(DECIDE_PRINCIPAL_MEMBER);
        forbidden.insert(DECIDE_PRINCIPAL_MEMBER.to_owned());
    }
    ProgramScope {
        allowed_aliases: allowed,
        forbidden_aliases: forbidden,
    }
}

/// Adjusts `base` scope for a transforming node that selects a sub-value via
/// `inputField` (and optionally iterates its array elements under `loop`).
/// Forbidden aliases (such as undeclared `principal`) always remain enforced.
fn transform_scope(
    rule: &RuleRoot,
    base: &ProgramScope,
    input_field: Option<&FieldPath>,
    execution: ExecutionMode,
) -> ProgramScope {
    let Some(path) = input_field else {
        return base.clone();
    };
    let mut current = norn_ir::JsonValue::Object(rule.input_schema.clone());
    let mut resolved = true;
    for segment in path.as_str().split('.') {
        let next = current
            .as_object()
            .and_then(|object| object.get("properties"))
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|properties| properties.get(segment))
            .cloned();
        if let Some(schema) = next {
            current = schema;
        } else {
            resolved = false;
            break;
        }
    }
    if resolved && execution == ExecutionMode::Looped {
        if let Some(items) = current
            .as_object()
            .and_then(|object| object.get("items"))
            .cloned()
        {
            current = items;
        } else {
            resolved = false;
        }
    }
    let mut allowed = BTreeSet::new();
    if resolved {
        allowed.extend(
            ["$", "$nodes", "input", "self"]
                .into_iter()
                .map(str::to_owned),
        );
        if let Some(properties) = current
            .as_object()
            .and_then(|object| object.get("properties"))
            .and_then(norn_ir::JsonValue::as_object)
        {
            for key in properties.keys() {
                if !BTreeSet::contains(&base.forbidden_aliases, key.as_str()) {
                    allowed.insert(key.clone());
                }
            }
        }
    }
    ProgramScope {
        allowed_aliases: allowed,
        forbidden_aliases: base.forbidden_aliases.clone(),
    }
}

/// Admits every typed Core program and strict field path in `graph` and
/// constructs the engine's executable [`Graph`].
pub(crate) fn graph_content(
    rule: &RuleRoot,
    graph: &JdmGraph,
    sub_decisions: &BTreeMap<String, RuleRoot>,
    is_root: bool,
    tzdb_sha256: &str,
    assignment_fuel: &mut Vec<AssignmentFuel>,
) -> Result<Graph, AdmissionError> {
    let rule_id = rule.rule_id.as_str();
    if !graph.imports.is_empty() {
        return Err(AdmissionError::Import {
            rule_id: rule_id.to_owned(),
        });
    }
    let mut node_ids = BTreeMap::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if node_ids.insert(node.id(), (index, node)).is_some() {
            return Err(invalid_schema(
                rule_id,
                &format!("graph.nodes[{index}].id"),
                "duplicate node id",
            ));
        }
    }
    if is_root {
        check_direct_table(rule_id, graph, &node_ids)?;
    }
    let scope = graph_scope(rule, graph, sub_decisions, is_root);
    let nodes = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| decision_node(rule, index, node, &scope, tzdb_sha256, assignment_fuel))
        .collect::<Result<_, _>>()?;
    Ok(Graph::new(
        nodes,
        graph.edges.iter().map(decision_edge).collect(),
    ))
}

/// A table wired directly between the decide input and output receives a
/// record. Looping over it or forwarding slice/event violates the contract.
fn check_direct_table(
    rule_id: &str,
    graph: &JdmGraph,
    nodes: &BTreeMap<&str, (usize, &JdmNode)>,
) -> Result<(), AdmissionError> {
    let mut direct = BTreeMap::new();
    for edge in &graph.edges {
        if matches!(
            nodes.get(edge.source_id.as_str()),
            Some((_, JdmNode::InputNode { .. }))
        ) && let Some((index, JdmNode::DecisionTableNode { content, .. })) =
            nodes.get(edge.target_id.as_str())
        {
            direct.insert(edge.target_id.as_str(), (index, content));
        }
    }
    for edge in &graph.edges {
        if let Some((index, content)) = direct.get(edge.source_id.as_str())
            && matches!(
                nodes.get(edge.target_id.as_str()),
                Some((_, JdmNode::OutputNode { .. }))
            )
            && (content.pass_through == Some(true)
                || content.input_field.is_none()
                    && content.execution_mode == Some(JdmExecutionMode::Loop))
        {
            return Err(invalid_schema(
                rule_id,
                &format!("graph.nodes[{index}].content"),
                "a direct decide table cannot forward input fields or loop over the input record",
            ));
        }
    }
    Ok(())
}

fn decision_edge(edge: &JdmEdge) -> Edge {
    Edge {
        source: Arc::from(edge.source_id.as_str()),
        target: Arc::from(edge.target_id.as_str()),
        handle: edge.source_handle.as_deref().map(Arc::from),
    }
}

fn decision_node(
    rule: &RuleRoot,
    index: usize,
    node: &JdmNode,
    scope: &ProgramScope,
    tzdb_sha256: &str,
    assignment_fuel: &mut Vec<AssignmentFuel>,
) -> Result<Node, AdmissionError> {
    let rule_id = rule.rule_id.as_str();
    let base = format!("graph.nodes[{index}].content");
    let kind = match node {
        JdmNode::InputNode { content, .. } => {
            no_node_schema(rule_id, node.id(), content.as_ref())?;
            NodeKind::Input
        }
        JdmNode::OutputNode { content, .. } => {
            no_node_schema(rule_id, node.id(), content.as_ref())?;
            NodeKind::Output
        }
        JdmNode::ExpressionNode { content, .. } => expression_content(
            rule,
            node.id(),
            &base,
            content,
            scope,
            tzdb_sha256,
            assignment_fuel,
        )?,
        JdmNode::DecisionTableNode { content, .. } => NodeKind::Table(Box::new(table_content(
            rule,
            node.id(),
            &base,
            content,
            scope,
            tzdb_sha256,
            assignment_fuel,
        )?)),
        JdmNode::SwitchNode { content, .. } => switch_content(
            rule_id,
            node.id(),
            index,
            &base,
            content,
            scope,
            tzdb_sha256,
            assignment_fuel,
        )?,
        JdmNode::DecisionNode { content, .. } => {
            if content.key.starts_with('\0')
                || content.execution_mode == Some(JdmExecutionMode::Loop)
                    && content.ordered_fold.is_some()
            {
                return Err(invalid_schema(
                    rule_id,
                    "decisionNode",
                    "reserved key or fold loop mode",
                ));
            }
            let mut transform = transform_attributes(
                rule_id,
                &base,
                content.input_field.as_ref(),
                content.output_path.as_ref(),
                content.execution_mode,
                content.pass_through,
            )?;
            if let Some(fold) = &content.ordered_fold {
                let admitted = admit_core_program(
                    rule_id,
                    &format!("{base}.orderedFold.initial"),
                    &fold.initial,
                    scope,
                    tzdb_sha256,
                    false,
                )?;
                assignment_fuel.push(AssignmentFuel {
                    node: node.id().to_owned(),
                    key: "orderedFold.initial".to_owned(),
                    program_digest: admitted.digest_hex,
                    fuel: admitted.fuel,
                });
            }
            let key = if content.ordered_fold.is_some() {
                transform.input_field = None;
                Arc::from(super::fold::fold_key(rule_id, node.id()))
            } else {
                Arc::from(content.key.as_str())
            };
            NodeKind::Decision { key, transform }
        }
        JdmNode::FunctionNode { .. } | JdmNode::CustomNode { .. } => {
            return Err(AdmissionError::NodeNotAdmitted {
                rule_id: rule_id.to_owned(),
                node_id: node.id().to_owned(),
                node_type: node.node_type().as_str(),
            });
        }
    };
    Ok(Node {
        id: Arc::from(node.id()),
        name: Arc::from(node.name()),
        kind,
    })
}

fn no_node_schema(
    rule_id: &str,
    node_id: &str,
    content: Option<&JdmSchemaContent>,
) -> Result<(), AdmissionError> {
    match content.and_then(|content| content.schema.as_deref()) {
        Some(schema) if !schema.trim().is_empty() => Err(AdmissionError::NodeSchema {
            rule_id: rule_id.to_owned(),
            node_id: node_id.to_owned(),
        }),
        _ => Ok(()),
    }
}

fn non_blank(text: Option<&String>) -> Option<Arc<str>> {
    text.map(String::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(Arc::from)
}

fn optional_field_path(
    rule_id: &str,
    location: &str,
    text: Option<&String>,
) -> Result<Option<FieldPath>, AdmissionError> {
    match text.map(String::as_str).filter(|s| !s.trim().is_empty()) {
        None => Ok(None),
        Some(path) => FieldPath::parse(rule_id, location, path).map(Some),
    }
}

fn transform_attributes(
    rule_id: &str,
    base: &str,
    input_field: Option<&String>,
    output_path: Option<&String>,
    execution_mode: Option<JdmExecutionMode>,
    pass_through: Option<bool>,
) -> Result<Transform, AdmissionError> {
    Ok(Transform {
        input_field: optional_field_path(rule_id, &format!("{base}.inputField"), input_field)?,
        output_path: non_blank(output_path),
        execution: if execution_mode == Some(JdmExecutionMode::Loop) {
            ExecutionMode::Looped
        } else {
            ExecutionMode::Single
        },
        pass_through: pass_through.unwrap_or(false),
    })
}

fn expression_content(
    rule: &RuleRoot,
    node_id: &str,
    base: &str,
    content: &JdmExpressionContent,
    scope: &ProgramScope,
    tzdb_sha256: &str,
    assignment_fuel: &mut Vec<AssignmentFuel>,
) -> Result<NodeKind, AdmissionError> {
    let rule_id = rule.rule_id.as_str();
    let transform = transform_attributes(
        rule_id,
        base,
        content.input_field.as_ref(),
        content.output_path.as_ref(),
        content.execution_mode,
        content.pass_through,
    )?;
    let node_scope = transform_scope(
        rule,
        scope,
        transform.input_field.as_ref(),
        transform.execution,
    );
    let mut assignments = Vec::with_capacity(content.expressions.len());
    for (expression_index, expression) in content.expressions.iter().enumerate() {
        let admitted = admit_core_program(
            rule_id,
            &format!("{base}.expressions[{expression_index}].value"),
            &expression.value,
            &node_scope,
            tzdb_sha256,
            false,
        )?;
        let digest = Arc::from(format!("core:sha256:{}", admitted.digest_hex));
        assignment_fuel.push(AssignmentFuel {
            node: node_id.to_owned(),
            key: expression.key.clone(),
            program_digest: admitted.digest_hex,
            fuel: admitted.fuel,
        });
        assignments.push(Assignment {
            key: Arc::from(expression.key.as_str()),
            program: CompiledProgram {
                core: admitted.core,
                digest,
            },
        });
    }
    Ok(NodeKind::Expression {
        assignments,
        transform,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "decision table admission binds rule/node location, content, scope, tzdb, and fuel output"
)]
fn table_content(
    rule: &RuleRoot,
    node_id: &str,
    base: &str,
    content: &JdmDecisionTableContent,
    scope: &ProgramScope,
    tzdb_sha256: &str,
    assignment_fuel: &mut Vec<AssignmentFuel>,
) -> Result<Table, AdmissionError> {
    let rule_id = rule.rule_id.as_str();
    let transform = transform_attributes(
        rule_id,
        base,
        content.input_field.as_ref(),
        content.output_path.as_ref(),
        content.execution_mode,
        content.pass_through,
    )?;
    let node_scope = transform_scope(
        rule,
        scope,
        transform.input_field.as_ref(),
        transform.execution,
    );
    let mut unary_columns = BTreeMap::new();
    let mut inputs = Vec::with_capacity(content.inputs.len());
    for (column_index, column) in content.inputs.iter().enumerate() {
        let id_path = format!("{base}.inputs[{column_index}].id");
        if JdmDecisionTableContent::reserved_column(&column.id) {
            return Err(invalid_schema(
                rule_id,
                &id_path,
                "reserved table column id",
            ));
        }
        let field = optional_field_path(
            rule_id,
            &format!("{base}.inputs[{column_index}].field"),
            column.field.as_ref(),
        )?;
        let is_unary = field.is_some();
        if unary_columns.insert(column.id.as_str(), is_unary).is_some() {
            return Err(invalid_schema(
                rule_id,
                &id_path,
                "duplicate table column id",
            ));
        }
        inputs.push(TableInput {
            id: Arc::from(column.id.as_str()),
            field,
        });
    }
    let mut outputs = Vec::with_capacity(content.outputs.len());
    for (output_index, output) in content.outputs.iter().enumerate() {
        let id_path = format!("{base}.outputs[{output_index}].id");
        if JdmDecisionTableContent::reserved_column(&output.id) {
            return Err(invalid_schema(
                rule_id,
                &id_path,
                "reserved table column id",
            ));
        }
        if unary_columns.insert(output.id.as_str(), false).is_some() {
            return Err(invalid_schema(
                rule_id,
                &id_path,
                "duplicate table column id",
            ));
        }
        outputs.push(TableOutput::new(&output.id, &output.field));
    }
    let rules = table_rows(
        rule_id,
        node_id,
        base,
        &content.rules,
        &unary_columns,
        &node_scope,
        tzdb_sha256,
        assignment_fuel,
    )?;
    Ok(Table {
        rules,
        inputs,
        outputs,
        collect: content.hit_policy == JdmHitPolicy::Collect,
        transform,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "Row compilation threads rule metadata, column kinds, scope, tzdb pin, and fuel sink"
)]
fn table_rows(
    rule_id: &str,
    node_id: &str,
    base: &str,
    rows: &[norn_ir::jdm::JdmTableRow],
    unary_columns: &BTreeMap<&str, bool>,
    node_scope: &ProgramScope,
    tzdb_sha256: &str,
    assignment_fuel: &mut Vec<AssignmentFuel>,
) -> Result<Vec<TableRow>, AdmissionError> {
    let mut seen_row_ids = BTreeSet::new();
    let mut rules = Vec::with_capacity(rows.len());
    for (row_index, row) in rows.iter().enumerate() {
        let row_id = row.id.trim();
        if row_id.is_empty() || !seen_row_ids.insert(row_id) {
            return Err(invalid_schema(
                rule_id,
                &format!("{base}.rules[{row_index}]._id"),
                "decision table rows require unique non-empty _id values",
            ));
        }
        let mut cells = BTreeMap::new();
        for (column, cell) in &row.cells {
            let cell_path = format!("{base}.rules[{row_index}].{column}");
            let Some(&is_unary) = unary_columns.get(column.as_str()) else {
                return Err(invalid_schema(
                    rule_id,
                    &cell_path,
                    "undeclared table column",
                ));
            };
            let admitted =
                admit_core_program(rule_id, &cell_path, cell, node_scope, tzdb_sha256, is_unary)?;
            let digest = Arc::from(format!("core:sha256:{}", admitted.digest_hex));
            assignment_fuel.push(AssignmentFuel {
                node: node_id.to_owned(),
                key: format!("{row_id}:{column}"),
                program_digest: admitted.digest_hex,
                fuel: admitted.fuel,
            });
            cells.insert(
                Arc::from(column.as_str()),
                CompiledProgram {
                    core: admitted.core,
                    digest,
                },
            );
        }
        rules.push(TableRow {
            id: Arc::from(row_id),
            cells,
        });
    }
    Ok(rules)
}

#[allow(
    clippy::too_many_arguments,
    reason = "switch admission binds rule/node location, content, scope, tzdb, and fuel output"
)]
fn switch_content(
    rule_id: &str,
    node_id: &str,
    index: usize,
    base: &str,
    content: &JdmSwitchContent,
    scope: &ProgramScope,
    tzdb_sha256: &str,
    assignment_fuel: &mut Vec<AssignmentFuel>,
) -> Result<NodeKind, AdmissionError> {
    let collect = match content.hit_policy {
        Some(JdmHitPolicy::Collect) => true,
        Some(JdmHitPolicy::First) | None => false,
        Some(JdmHitPolicy::Unique) => {
            return Err(invalid_schema(
                rule_id,
                &format!("graph.nodes[{index}].content.hitPolicy"),
                "switch nodes do not admit unique hit policy",
            ));
        }
    };
    let mut statements = Vec::with_capacity(content.statements.len());
    for (statement_index, statement) in content.statements.iter().enumerate() {
        let admitted = admit_core_program(
            rule_id,
            &format!("{base}.statements[{statement_index}].condition"),
            &statement.condition,
            scope,
            tzdb_sha256,
            false,
        )?;
        let digest = Arc::from(format!("core:sha256:{}", admitted.digest_hex));
        assignment_fuel.push(AssignmentFuel {
            node: node_id.to_owned(),
            key: statement.id.clone(),
            program_digest: admitted.digest_hex,
            fuel: admitted.fuel,
        });
        statements.push(Statement {
            id: Arc::from(statement.id.as_str()),
            is_default: statement.is_default.unwrap_or(false),
            condition: CompiledProgram {
                core: admitted.core,
                digest,
            },
        });
    }
    Ok(NodeKind::Switch {
        collect,
        statements,
    })
}

pub(crate) fn refuse_nested_folds(
    key: &str,
    rule: &RuleRoot,
    closure: &BTreeMap<String, RuleRoot>,
    depth: usize,
    checked: &mut BTreeMap<String, usize>,
) -> Result<(), AdmissionError> {
    if depth > MAX_SUB_DECISION_DEPTH {
        return Err(AdmissionError::SubDecisionBound {
            depth,
            size: closure.len(),
        });
    }
    if checked.get(key).is_some_and(|seen| *seen >= depth) {
        return Ok(());
    }
    checked.insert(key.to_owned(), depth);
    if checked.len() > MAX_SUB_DECISION_CLOSURE {
        return Err(AdmissionError::SubDecisionBound {
            depth,
            size: checked.len(),
        });
    }
    let graph = decision_graph(rule, RuleContractV2::SubDecision)?;
    if !crate::schema::fold_step_graph_supported(graph) {
        return Err(invalid_schema(
            &rule.rule_id,
            "orderedFold",
            "unsupported nested step graph",
        ));
    }
    for key in sub_decision_keys(graph) {
        if let Some(child) = closure.get(key) {
            refuse_nested_folds(key, child, closure, depth.saturating_add(1), checked)?;
        }
    }
    Ok(())
}

pub(crate) fn fold_policies(
    root: &RuleRoot,
    sub_decisions: &BTreeMap<String, RuleRoot>,
    loader: &Arc<Loader>,
    contracts: super::step::StepContracts,
    tzdb_sha256: &str,
) -> Result<Arc<super::step::StepContracts>, AdmissionError> {
    let contracts = Arc::new(contracts);
    let mut folds = BTreeMap::new();
    for (owner_index, owner) in std::iter::once(root)
        .chain(sub_decisions.values())
        .enumerate()
    {
        let is_root = owner_index == 0;
        let Some(graph) = &owner.graph else {
            continue;
        };
        let owner_scope = graph_scope(owner, graph, sub_decisions, is_root);
        for (node_index, node) in graph.nodes.iter().enumerate() {
            if let JdmNode::DecisionNode { content, .. } = node
                && let Some(fold) = &content.ordered_fold
            {
                let plan = compile_fold_node(
                    owner,
                    node_index,
                    content,
                    fold,
                    &owner_scope,
                    sub_decisions,
                    loader,
                    &contracts,
                    tzdb_sha256,
                )?;
                if folds
                    .insert(super::fold::fold_key(&owner.rule_id, node.id()), plan)
                    .is_some()
                {
                    return Err(invalid_schema(
                        &owner.rule_id,
                        "orderedFold",
                        "ambiguous fold owner/node identity",
                    ));
                }
            }
        }
    }
    Ok(Arc::new(super::step::StepContracts {
        schemas: contracts.schemas.clone(),
        folds,
    }))
}

#[allow(
    clippy::too_many_arguments,
    reason = "Fold node compilation validates schema contracts, helper graph, and scaled profile together"
)]
fn compile_fold_node(
    owner: &RuleRoot,
    node_index: usize,
    content: &norn_ir::jdm::JdmSubDecisionContent,
    fold: &norn_ir::jdm::OrderedFold,
    owner_scope: &ProgramScope,
    sub_decisions: &BTreeMap<String, RuleRoot>,
    loader: &Arc<Loader>,
    contracts: &Arc<super::step::StepContracts>,
    tzdb_sha256: &str,
) -> Result<super::fold::FoldPlan, AdmissionError> {
    let helper = sub_decisions
        .get(&content.key)
        .ok_or_else(|| invalid_schema(&owner.rule_id, "key", "missing helper"))?;
    let helper_graph = decision_graph(helper, RuleContractV2::SubDecision)?;
    let (step_input, state_schema) = contracts
        .schemas
        .get(&content.key)
        .ok_or_else(|| invalid_schema(&owner.rule_id, "orderedFold", "missing step contract"))?;
    let item_schema = step_input
        .properties()
        .and_then(|fields| fields.get("item"))
        .ok_or_else(|| invalid_schema(&owner.rule_id, "orderedFold", "missing item contract"))?;
    let selector_text = content
        .input_field
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            invalid_schema(
                &owner.rule_id,
                "inputField",
                "fold requires a collection selector",
            )
        })?;
    let selector = FieldPath::parse(
        &owner.rule_id,
        &format!("graph.nodes[{node_index}].content.inputField"),
        selector_text,
    )?;
    let initial = admit_core_program(
        &owner.rule_id,
        &format!("graph.nodes[{node_index}].content.orderedFold.initial"),
        &fold.initial,
        owner_scope,
        tzdb_sha256,
        false,
    )?;
    let helper_compiled = if let Some(cached) = loader.get(&content.key) {
        Arc::clone(cached)
    } else {
        Arc::new(graph_content(
            helper,
            helper_graph,
            sub_decisions,
            false,
            tzdb_sha256,
            &mut Vec::new(),
        )?)
    };
    let plan = super::fold::FoldPlan {
        item_schema: item_schema.clone(),
        state_schema: state_schema.clone(),
        declaration: fold.clone(),
        initial: initial.core,
        key: content.key.clone(),
        selector,
        helper: Decision::new(helper_compiled, Arc::clone(loader), Arc::clone(contracts)),
    };
    super::step::validate_fold(&plan.declaration)
        .map_err(|error| invalid_schema(&owner.rule_id, "orderedFold", error.to_string()))?;
    let fold_scale = u8::try_from(fold.arithmetic.scale)
        .map_err(|_error| invalid_schema(&owner.rule_id, "orderedFold", "scale must be 0..=18"))?;
    super::fold::check_scaled_program(
        &owner.rule_id,
        &format!("graph.nodes[{node_index}].content.orderedFold.initial"),
        &fold.initial,
        fold_scale,
        fold.arithmetic.rounding,
    )?;
    let mut scaled_visited = BTreeSet::new();
    super::fold::enforce_fold_scaled_profile(
        &content.key,
        helper,
        sub_decisions,
        fold_scale,
        fold.arithmetic.rounding,
        &mut scaled_visited,
    )?;
    Ok(plan)
}
