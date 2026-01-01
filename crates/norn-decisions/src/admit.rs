//! Loading an admitted `RuleIR` v2 decision and its sub-decision closure into
//! the engine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_expr::Value;
use norn_ir::jdm::{
    JdmDecisionTableContent, JdmEdge, JdmExecutionMode, JdmExpressionContent, JdmGraph,
    JdmHitPolicy, JdmNode, JdmSchemaContent, JdmSubDecisionContent, JdmSwitchContent,
};
use norn_ir::{RULE_IR_V2_VERSION, ResourceLimitProfile, RuleContractV2, RuleRoot, RuntimeObject};
use zen_engine::Decision;
use zen_engine::loader::MemoryLoader;
use zen_engine::model::{
    DecisionEdge, DecisionNode, DecisionNodeContent, DecisionNodeKind, DecisionTableContent,
    DecisionTableHitPolicy, DecisionTableInputField, DecisionTableOutputField, Expression,
    ExpressionNodeContent, GraphContent, InputNodeContent, OutputNodeContent, SwitchNodeContent,
    SwitchStatement, SwitchStatementHitPolicy, TransformAttributes, TransformExecutionMode,
};

use crate::schema::Schema;
use crate::{AdmissionError, DecisionError, TypedEvent, ValidatedSlice};

/// The `Norn-cloud/zen` tag the vendored engine (`vendor/zen`) was imported
/// from: part of every decision's engine identity. Equal to `fork.tag` in
/// `crates/norn-skeleton-guard/zen-pin.json` (tested).
pub const ENGINE_TAG: &str = "norn-v2.0.1-12";

/// The deepest sub-decision nesting the Norn profile admits (a graph that
/// calls a sub-decision that calls another is depth 2). Mirrors
/// `norn_checker::jdm_profile::MAX_SUB_DECISION_DEPTH`, which owns the bound.
pub const MAX_SUB_DECISION_DEPTH: usize = 3;

/// The most distinct sub-decision graphs a closure may hold (the root
/// excluded). Mirrors `norn_checker::jdm_profile::MAX_SUB_DECISION_CLOSURE`.
pub const MAX_SUB_DECISION_CLOSURE: usize = 16;

/// The engine's sub-decision depth limit: the root runs at iteration 0, so
/// the deepest admitted sub-decision runs at [`MAX_SUB_DECISION_DEPTH`].
pub(crate) const ENGINE_MAX_DEPTH: u8 = 4;

/// The admission context a decision is bound to. Both are opaque identities
/// computed by admission (`norn-checker`), carried so a decision result can
/// be attributed to exactly the profile and environment it ran under.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DecisionBinding {
    /// The expression/JDM profile identity (`norn_expr::check::CHECKER_PROFILE`,
    /// for example `norn-zen/6`).
    pub profile_id: String,
    /// Content hash of the type environment the decision was admitted in.
    pub environment_hash: String,
}

/// A `RuleIR` v2 `decide` graph with its exact sub-decision closure, loaded
/// into the engine and ready to evaluate.
///
/// Built by [`AdmittedDecision::admit`] from rules `norn-checker` has
/// admitted. The evaluator re-checks what it relies on (fail closed): the
/// graph is `RuleIR` v2 under the Norn profile (no `functionNode` or
/// `customNode`, no imports, no node-level schemas), the root implements the
/// `decide` contract and every other graph `sub_decision`, the closure is
/// exactly the reachable sub-decisions within the profile bounds, and the
/// schemas are the closed dialect. Sub-decisions resolve through an
/// in-memory, immediately-ready loader; no custom-node adapter or HTTP
/// handler is installed.
#[derive(Clone, Debug)]
pub struct AdmittedDecision {
    assignment_fuel: Vec<norn_expr::graph::BoundAssignment>,
    rule_id: String,
    binding: DecisionBinding,
    pub(crate) tzdb_sha256: String,
    decision: Decision,
    slice_schema: Arc<Schema>,
    event_schema: Arc<Schema>,
    principal: Option<crate::principal::PrincipalContract>,
    output_schema: Schema,
    defaults: BTreeMap<String, Value>,
}

impl AdmittedDecision {
    /// [`Self::admit_with_defaults`] against an explicit versioned
    /// [`TzdbBundle`](norn_expr::temporal::TzdbBundle) (`#1440`).
    ///
    /// # Errors
    ///
    /// As [`Self::admit_with_defaults`].
    pub fn admit_with_defaults_in(
        root: &RuleRoot,
        sub_decisions: &BTreeMap<String, RuleRoot>,
        binding: DecisionBinding,
        exact_defaults: Option<&RuntimeObject>,
        tzdb: &norn_expr::temporal::TzdbBundle,
    ) -> Result<Self, AdmissionError> {
        let root_graph = decision_graph(root, RuleContractV2::Decide)?;
        let loader = MemoryLoader::default();
        let mut loaded_keys = BTreeSet::new();
        let mut contracts = crate::step::StepContracts::default();
        contracts.bind_expressions_in(root, tzdb)?;
        // Deepest depth each key has been expanded at: a key is re-expanded
        // only on a deeper path (which may exceed the bound), so the walk is
        // at most MAX_SUB_DECISION_DEPTH expansions per key.
        let mut expanded: BTreeMap<&str, usize> = BTreeMap::new();
        let mut checked = BTreeMap::new();
        let mut stack = vec![(root.rule_id.as_str(), root_graph, 0_usize)];
        while let Some((rule_id, graph, depth)) = stack.pop() {
            for node in &graph.nodes {
                let JdmNode::DecisionNode { content, .. } = node else {
                    continue;
                };
                let key = content.key.as_str();
                let child_depth = depth.saturating_add(1);
                let sub = sub_decisions.get(key).ok_or_else(|| {
                    AdmissionError::UnresolvedSubDecision {
                        rule_id: rule_id.to_owned(),
                        key: key.to_owned(),
                    }
                })?;
                let sub_graph = decision_graph(sub, RuleContractV2::SubDecision)?;
                if let Some(fold) = &content.ordered_fold {
                    refuse_nested_folds(key, sub, sub_decisions, 0, &mut checked)?;
                    contracts.insert_fold(key, sub, fold)?;
                }
                if expanded.get(key).is_some_and(|seen| *seen >= child_depth) {
                    continue;
                }
                expanded.insert(key, child_depth);
                if child_depth > MAX_SUB_DECISION_DEPTH {
                    return Err(AdmissionError::SubDecisionBound {
                        depth: child_depth,
                        size: loaded_keys.len(),
                    });
                }
                if loaded_keys.insert(key) {
                    contracts.insert_helper(key, sub)?;
                    if loaded_keys.len() > MAX_SUB_DECISION_CLOSURE {
                        return Err(AdmissionError::SubDecisionBound {
                            depth: child_depth,
                            size: loaded_keys.len(),
                        });
                    }
                    contracts.bind_expressions_in(sub, tzdb)?;
                    loader.add(key, graph_content(&sub.rule_id, sub_graph)?);
                }
                stack.push((sub.rule_id.as_str(), sub_graph, child_depth));
            }
        }
        if let Some(unused) = sub_decisions
            .keys()
            .find(|key| !loaded_keys.contains(key.as_str()))
        {
            return Err(AdmissionError::UnusedSubDecision {
                key: unused.clone(),
            });
        }

        if !sub_decisions.is_empty() && !contracts.expressions.is_empty() {
            return Err(invalid_schema(
                &root.rule_id,
                "nornType",
                "exact schema profiles currently require a direct graph without sub-decision closures",
            ));
        }
        let content = graph_content(&root.rule_id, root_graph)?;
        let loader = Arc::new(loader);
        let assignment_fuel = std::mem::take(&mut contracts.assignment_fuel);
        let policies = fold_policies(root, sub_decisions, &loader, contracts)?;
        let (slice_schema, event_schema, principal_schema) = decide_input(root)?;
        let principal = crate::principal::PrincipalContract::admit(root, principal_schema)?;
        let output_schema = decide_output(root)?;
        let defaults = defaults(root, &output_schema, exact_defaults)?;
        Ok(Self {
            assignment_fuel,
            rule_id: root.rule_id.clone(),
            binding,
            tzdb_sha256: tzdb.sha256().to_owned(),
            decision: Decision::from(Arc::new(content))
                .with_loader(loader)
                .with_contracts(policies),
            slice_schema: Arc::new(slice_schema),
            event_schema: Arc::new(event_schema),
            principal,
            output_schema,
            defaults,
        })
    }

    /// Fuel evidence for exact-schema assignments checked at live admission.
    /// Empty means this profile supplied no assignment certificates; it is not
    /// evidence that the decision is free. Graph and contract costs are residual.
    #[must_use]
    pub fn assignment_fuel(&self) -> &[norn_expr::graph::BoundAssignment] {
        &self.assignment_fuel
    }

    /// The root rule's id.
    #[must_use]
    pub fn rule_id(&self) -> &str {
        &self.rule_id
    }

    /// The admission context this decision is bound to.
    #[must_use]
    pub const fn binding(&self) -> &DecisionBinding {
        &self.binding
    }

    /// The engine tag ([`ENGINE_TAG`]).
    #[must_use]
    pub const fn engine_tag(&self) -> &'static str {
        ENGINE_TAG
    }

    /// Validates `slice` against the decide input schema's `slice` record.
    ///
    /// # Errors
    ///
    /// [`DecisionError::InputSchema`] when it does not conform.
    pub fn validate_slice(&self, slice: Value) -> Result<ValidatedSlice, DecisionError> {
        check_input(&self.slice_schema, "slice", &slice)?;
        Ok(ValidatedSlice {
            rule_id: self.rule_id.clone(),
            schema: Arc::clone(&self.slice_schema),
            value: slice,
        })
    }

    /// Validates `event` against the decide input schema's `event` record.
    ///
    /// # Errors
    ///
    /// [`DecisionError::InputSchema`] when it does not conform.
    pub fn type_event(&self, event: Value) -> Result<TypedEvent, DecisionError> {
        check_input(&self.event_schema, "event", &event)?;
        Ok(TypedEvent {
            rule_id: self.rule_id.clone(),
            schema: Arc::clone(&self.event_schema),
            value: event,
            principal: None,
        })
    }

    /// PRINCIPAL-INPUT-1: the declared principal inputs and their record.
    pub(crate) const fn principal_contract(&self) -> Option<&crate::principal::PrincipalContract> {
        self.principal.as_ref()
    }

    /// Whether `event` was validated for this decision's event schema.
    pub(crate) fn accepts_event(&self, event: &TypedEvent) -> bool {
        event.rule_id == self.rule_id
            && (Arc::ptr_eq(&event.schema, &self.event_schema) || event.schema == self.event_schema)
    }

    /// Whether `slice` and `event` were validated for this decision: the same
    /// rule and identical input schemas (an input validated under another
    /// version of the rule is not accepted).
    pub(crate) fn accepts(&self, slice: &ValidatedSlice, event: &TypedEvent) -> bool {
        let principal_matches = match (&event.principal, &self.principal) {
            (None, _) => true,
            (Some((bound, _)), Some(contract)) => {
                Arc::ptr_eq(bound, contract.schema()) || bound == contract.schema()
            }
            (Some(_), None) => false,
        };
        slice.rule_id == self.rule_id
            && (Arc::ptr_eq(&slice.schema, &self.slice_schema) || slice.schema == self.slice_schema)
            && self.accepts_event(event)
            && principal_matches
    }

    pub(crate) const fn decision(&self) -> &Decision {
        &self.decision
    }

    pub(crate) const fn output_schema(&self) -> &Schema {
        &self.output_schema
    }

    pub(crate) const fn defaults(&self) -> &BTreeMap<String, Value> {
        &self.defaults
    }
}

fn check_input(schema: &Schema, member: &'static str, value: &Value) -> Result<(), DecisionError> {
    schema
        .check(value, member)
        .map_err(|violation| DecisionError::InputSchema {
            member,
            path: violation.path,
            reason: violation.reason,
        })
}

/// The JDM graph of a `RuleIR` v2 rule that implements `contract`.
fn decision_graph(rule: &RuleRoot, contract: RuleContractV2) -> Result<&JdmGraph, AdmissionError> {
    let graph = rule
        .graph
        .as_ref()
        .filter(|_| rule.rule_version == RULE_IR_V2_VERSION)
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

/// The engine form of an admitted graph. A typed, exhaustive mapping (rather
/// than a JSON round trip) so an IR change is a compile error here, and so no
/// number or schema passes through serde.
fn graph_content(rule_id: &str, graph: &JdmGraph) -> Result<GraphContent, AdmissionError> {
    if !graph.imports.is_empty() {
        return Err(AdmissionError::Import {
            rule_id: rule_id.to_owned(),
        });
    }
    let mut node_ids = BTreeSet::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if !node_ids.insert(node.id()) {
            return Err(invalid_schema(
                rule_id,
                &format!("graph.nodes[{index}].id"),
                "duplicate node id",
            ));
        }
    }
    validate_graph_expressions(rule_id, graph)?;
    let mut content = GraphContent {
        nodes: graph
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| decision_node(rule_id, index, node).map(Arc::new))
            .collect::<Result<_, _>>()?,
        edges: graph
            .edges
            .iter()
            .map(decision_edge)
            .map(Arc::new)
            .collect(),
        ..GraphContent::default()
    };
    content.compile();
    Ok(content)
}

fn validate_graph_expressions(rule_id: &str, graph: &JdmGraph) -> Result<(), AdmissionError> {
    let limits = ResourceLimitProfile::norn_limits_v1();
    for (index, node) in graph.nodes.iter().enumerate() {
        let base = format!("graph.nodes[{index}].content");
        match node {
            JdmNode::ExpressionNode { content, .. } => {
                validate_optional_source(
                    rule_id,
                    &format!("{base}.inputField"),
                    content.input_field.as_deref(),
                    false,
                    &limits,
                )?;
                for (expression_index, expression) in content.expressions.iter().enumerate() {
                    validate_source(
                        rule_id,
                        &format!("{base}.expressions[{expression_index}].value"),
                        expression.value.as_str(),
                        false,
                        &limits,
                    )?;
                }
            }
            JdmNode::DecisionTableNode { content, .. } => {
                validate_table_node(rule_id, &base, content, &limits)?;
            }
            JdmNode::SwitchNode { content, .. } => {
                for (statement_index, statement) in content.statements.iter().enumerate() {
                    if statement.condition.as_str().is_empty() {
                        continue;
                    }
                    validate_source(
                        rule_id,
                        &format!("{base}.statements[{statement_index}].condition"),
                        statement.condition.as_str(),
                        false,
                        &limits,
                    )?;
                }
            }
            JdmNode::DecisionNode { content, .. } => {
                validate_call_sources(rule_id, content, &base, &limits)?;
            }
            JdmNode::InputNode { .. }
            | JdmNode::OutputNode { .. }
            | JdmNode::FunctionNode { .. }
            | JdmNode::CustomNode { .. } => {}
        }
    }
    Ok(())
}

fn is_reserved_table_column(id: &str) -> bool {
    matches!(id, "_id" | "_description")
}

fn validate_table_node(
    rule_id: &str,
    base: &str,
    content: &JdmDecisionTableContent,
    limits: &ResourceLimitProfile,
) -> Result<(), AdmissionError> {
    validate_optional_source(
        rule_id,
        &format!("{base}.inputField"),
        content.input_field.as_deref(),
        false,
        limits,
    )?;
    let mut unary_columns = BTreeMap::new();
    for (column_index, column) in content.inputs.iter().enumerate() {
        let id_path = format!("{base}.inputs[{column_index}].id");
        if is_reserved_table_column(&column.id) {
            return Err(invalid_schema(
                rule_id,
                &id_path,
                "reserved table column id",
            ));
        }
        validate_optional_source(
            rule_id,
            &format!("{base}.inputs[{column_index}].field"),
            column.field.as_deref(),
            false,
            limits,
        )?;
        let is_unary = column
            .field
            .as_deref()
            .is_some_and(|field| !field.trim().is_empty());
        if unary_columns.insert(column.id.as_str(), is_unary).is_some() {
            return Err(invalid_schema(
                rule_id,
                &id_path,
                "duplicate table column id",
            ));
        }
    }
    for (output_index, output) in content.outputs.iter().enumerate() {
        let id_path = format!("{base}.outputs[{output_index}].id");
        if is_reserved_table_column(&output.id) {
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
    }
    for (row_index, row) in content.rules.iter().enumerate() {
        for (column, cell) in &row.cells {
            let cell_path = format!("{base}.rules[{row_index}].{column}");
            if is_reserved_table_column(column.as_str()) {
                return Err(invalid_schema(
                    rule_id,
                    &cell_path,
                    "reserved table cell key",
                ));
            }
            if cell.as_str().trim().is_empty() {
                continue;
            }
            let Some(is_unary) = unary_columns.get(column.as_str()) else {
                continue;
            };
            validate_source(rule_id, &cell_path, cell.as_str(), *is_unary, limits)?;
        }
    }
    Ok(())
}

fn validate_optional_source(
    rule_id: &str,
    path: &str,
    source: Option<&str>,
    unary: bool,
    limits: &ResourceLimitProfile,
) -> Result<(), AdmissionError> {
    if let Some(source) = source.filter(|source| !source.trim().is_empty()) {
        validate_source(rule_id, path, source, unary, limits)?;
    }
    Ok(())
}

fn validate_source(
    rule_id: &str,
    path: &str,
    source: &str,
    unary: bool,
    limits: &ResourceLimitProfile,
) -> Result<(), AdmissionError> {
    let result = if unary {
        norn_expr::validate_unary_evaluation_source(source, limits)
    } else {
        norn_expr::validate_evaluation_source(source, limits)
    };
    result.map_err(|diagnostics| {
        let diagnostic = diagnostics.first();
        AdmissionError::InvalidExpression {
            rule_id: rule_id.to_owned(),
            path: path.to_owned(),
            code: diagnostic
                .map_or_else(|| "expr.syntax.invalid".to_owned(), |d| d.code.to_owned()),
            message: diagnostic.map_or_else(
                || "expression source is not admitted".to_owned(),
                |d| d.message.clone(),
            ),
        }
    })
}

fn decision_edge(edge: &JdmEdge) -> DecisionEdge {
    DecisionEdge {
        id: Arc::from(edge.id.as_str()),
        source_id: Arc::from(edge.source_id.as_str()),
        target_id: Arc::from(edge.target_id.as_str()),
        source_handle: edge.source_handle.as_deref().map(Arc::from),
    }
}

fn decision_node(
    rule_id: &str,
    index: usize,
    node: &JdmNode,
) -> Result<DecisionNode, AdmissionError> {
    let kind = match node {
        JdmNode::InputNode { content, .. } => {
            no_node_schema(rule_id, node.id(), content.as_ref())?;
            DecisionNodeKind::InputNode {
                content: InputNodeContent::default(),
            }
        }
        JdmNode::OutputNode { content, .. } => {
            no_node_schema(rule_id, node.id(), content.as_ref())?;
            DecisionNodeKind::OutputNode {
                content: OutputNodeContent::default(),
            }
        }
        JdmNode::ExpressionNode { content, .. } => DecisionNodeKind::ExpressionNode {
            content: expression_content(content),
        },
        JdmNode::DecisionTableNode { content, .. } => DecisionNodeKind::DecisionTableNode {
            content: table_content(content),
        },
        JdmNode::SwitchNode { content, .. } => DecisionNodeKind::SwitchNode {
            content: switch_content(rule_id, index, content)?,
        },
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
            let mut mapped = sub_decision_content(content);
            if content.ordered_fold.is_some() {
                mapped.key = Arc::from(crate::fold::fold_key(rule_id, node.id()));
                mapped.transform_attributes.input_field = None;
            }
            DecisionNodeKind::DecisionNode { content: mapped }
        }
        JdmNode::FunctionNode { .. } | JdmNode::CustomNode { .. } => {
            return Err(AdmissionError::NodeNotAdmitted {
                rule_id: rule_id.to_owned(),
                node_id: node.id().to_owned(),
                node_type: node.node_type().as_str(),
            });
        }
    };
    Ok(DecisionNode {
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

/// `zen-engine` reads an empty or blank `inputField`/`outputPath` (and table
/// `field`/`type`) as absent.
fn non_blank(text: Option<&String>) -> Option<Arc<str>> {
    text.map(String::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(Arc::from)
}

fn transform_attributes(
    input_field: Option<&String>,
    output_path: Option<&String>,
    execution_mode: Option<JdmExecutionMode>,
    pass_through: Option<bool>,
) -> TransformAttributes {
    TransformAttributes {
        input_field: non_blank(input_field),
        output_path: non_blank(output_path),
        execution_mode: match execution_mode {
            Some(JdmExecutionMode::Loop) => TransformExecutionMode::Loop,
            Some(JdmExecutionMode::Single) | None => TransformExecutionMode::Single,
        },
        pass_through: pass_through.unwrap_or(false),
    }
}

fn expression_content(content: &JdmExpressionContent) -> ExpressionNodeContent {
    ExpressionNodeContent {
        expressions: Arc::new(
            content
                .expressions
                .iter()
                .map(|expression| Expression {
                    id: Arc::from(expression.id.as_str()),
                    key: Arc::from(expression.key.as_str()),
                    value: Arc::from(expression.value.as_str()),
                })
                .collect(),
        ),
        transform_attributes: transform_attributes(
            content.input_field.as_ref(),
            content.output_path.as_ref(),
            content.execution_mode,
            content.pass_through,
        ),
    }
}

fn table_content(content: &JdmDecisionTableContent) -> DecisionTableContent {
    DecisionTableContent {
        // As zen's own decoder does: every row member, values trimmed.
        rules: Arc::new(
            content
                .rules
                .iter()
                .map(|row| {
                    let mut cells: Vec<(Arc<str>, Arc<str>)> =
                        vec![(Arc::from("_id"), Arc::from(row.id.trim()))];
                    if let Some(description) = &row.description {
                        cells.push((Arc::from("_description"), Arc::from(description.trim())));
                    }
                    cells.extend(row.cells.iter().map(|(column, cell)| {
                        (Arc::from(column.as_str()), Arc::from(cell.as_str().trim()))
                    }));
                    cells.into_iter().collect()
                })
                .collect(),
        ),
        inputs: Arc::new(
            content
                .inputs
                .iter()
                .map(|input| DecisionTableInputField {
                    id: Arc::from(input.id.as_str()),
                    name: Arc::from(input.name.as_deref().unwrap_or_default()),
                    field: non_blank(input.field.as_ref()),
                })
                .collect(),
        ),
        outputs: Arc::new(
            content
                .outputs
                .iter()
                .map(|output| DecisionTableOutputField {
                    id: Arc::from(output.id.as_str()),
                    name: Arc::from(output.name.as_deref().unwrap_or_default()),
                    field: Arc::from(output.field.as_str()),
                    column_type: non_blank(output.column_type.as_ref()),
                })
                .collect(),
        ),
        hit_policy: match content.hit_policy {
            // TABLE-UNIQUE-1: admission proved at most one row matches, so first selects it.
            JdmHitPolicy::First | JdmHitPolicy::Unique => DecisionTableHitPolicy::First,
            JdmHitPolicy::Collect => DecisionTableHitPolicy::Collect,
        },
        transform_attributes: transform_attributes(
            content.input_field.as_ref(),
            content.output_path.as_ref(),
            content.execution_mode,
            content.pass_through,
        ),
    }
}

fn switch_content(
    rule_id: &str,
    index: usize,
    content: &JdmSwitchContent,
) -> Result<SwitchNodeContent, AdmissionError> {
    let hit_policy = match content.hit_policy {
        Some(JdmHitPolicy::Collect) => SwitchStatementHitPolicy::Collect,
        Some(JdmHitPolicy::First) | None => SwitchStatementHitPolicy::First,
        Some(JdmHitPolicy::Unique) => {
            return Err(invalid_schema(
                rule_id,
                &format!("graph.nodes[{index}].content.hitPolicy"),
                "switch nodes do not admit unique hit policy",
            ));
        }
    };
    Ok(SwitchNodeContent {
        hit_policy,
        statements: Arc::new(
            content
                .statements
                .iter()
                .map(|statement| SwitchStatement {
                    id: Arc::from(statement.id.as_str()),
                    condition: Arc::from(statement.condition.as_str()),
                })
                .collect(),
        ),
    })
}

fn sub_decision_content(content: &JdmSubDecisionContent) -> DecisionNodeContent {
    DecisionNodeContent {
        key: Arc::from(content.key.as_str()),
        transform_attributes: transform_attributes(
            content.input_field.as_ref(),
            content.output_path.as_ref(),
            content.execution_mode,
            content.pass_through,
        ),
    }
}

use crate::contract::{decide_input, decide_output, defaults, invalid_schema};

fn refuse_nested_folds(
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
    if !norn_expr::schema::fold_step_graph_supported(graph) {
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

fn fold_policies(
    root: &RuleRoot,
    sub_decisions: &BTreeMap<String, RuleRoot>,
    loader: &Arc<MemoryLoader>,
    contracts: crate::step::StepContracts,
) -> Result<Arc<crate::step::StepContracts>, AdmissionError> {
    let contracts = Arc::new(contracts);
    let mut folds = BTreeMap::new();
    for owner in std::iter::once(root).chain(sub_decisions.values()) {
        let Some(graph) = &owner.graph else {
            continue;
        };
        for node in &graph.nodes {
            if let JdmNode::DecisionNode { content, .. } = node
                && let Some(fold) = &content.ordered_fold
            {
                let helper = sub_decisions
                    .get(&content.key)
                    .ok_or_else(|| invalid_schema(&owner.rule_id, "key", "missing helper"))?;
                let helper_graph = decision_graph(helper, RuleContractV2::SubDecision)?;
                let (step_input, state_schema) =
                    contracts.schemas.get(&content.key).ok_or_else(|| {
                        invalid_schema(&owner.rule_id, "orderedFold", "missing step contract")
                    })?;
                let item_schema = step_input
                    .properties()
                    .and_then(|fields| fields.get("item"))
                    .ok_or_else(|| {
                        invalid_schema(&owner.rule_id, "orderedFold", "missing item contract")
                    })?;
                let plan = crate::fold::FoldPlan {
                    item_schema: item_schema.clone(),
                    state_schema: state_schema.clone(),
                    declaration: fold.clone(),
                    key: content.key.clone(),
                    selector: content
                        .input_field
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| {
                            invalid_schema(
                                &owner.rule_id,
                                "inputField",
                                "fold requires a collection selector",
                            )
                        })?,
                    helper: Decision::from(Arc::new(graph_content(&helper.rule_id, helper_graph)?))
                        .with_loader(Arc::<MemoryLoader>::clone(loader))
                        .with_contracts(Arc::<crate::step::StepContracts>::clone(&contracts)),
                };
                crate::step::validate_fold(&plan.declaration).map_err(|error| {
                    invalid_schema(&owner.rule_id, "orderedFold", error.to_string())
                })?;
                if folds
                    .insert(crate::fold::fold_key(&owner.rule_id, node.id()), plan)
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
    Ok(Arc::new(crate::step::StepContracts {
        assignment_fuel: Vec::new(),
        schemas: contracts.schemas.clone(),
        expressions: contracts.expressions.clone(),
        folds,
    }))
}

fn validate_call_sources(
    rule_id: &str,
    content: &JdmSubDecisionContent,
    base: &str,
    limits: &ResourceLimitProfile,
) -> Result<(), AdmissionError> {
    validate_optional_source(
        rule_id,
        &format!("{base}.inputField"),
        content.input_field.as_deref(),
        false,
        limits,
    )?;
    if let Some(fold) = &content.ordered_fold {
        validate_source(
            rule_id,
            &format!("{base}.orderedFold.initial"),
            fold.initial.as_str(),
            false,
            limits,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_ir::jdm::{
        JdmDecisionTableContent, JdmGraph, JdmHitPolicy, JdmNode, JdmSwitchContent, JdmTableInput,
        JdmTableOutput, JdmTableRow,
    };
    use norn_ir::{Decimal, JsonValue, ResourceLimitProfile, RuntimeValue, ZenExpression};

    use crate::AdmissionError;

    #[test]
    fn admission_refuses_rand_reserved_columns_duplicates_and_unique_switch() {
        let limits = ResourceLimitProfile::norn_limits_v1();
        for (source, unary) in [("rand(1)", false), ("rand(1)", true), ("< rand(1)", true)] {
            let result = super::validate_source("t.rule", "cell", source, unary, &limits);
            assert!(
                matches!(result, Err(AdmissionError::InvalidExpression { .. })),
                "{source} (unary {unary}): {result:?}"
            );
        }

        let empty_table = JdmDecisionTableContent {
            hit_policy: JdmHitPolicy::First,
            inputs: Vec::new(),
            outputs: Vec::new(),
            rules: Vec::new(),
            input_field: None,
            output_path: None,
            execution_mode: None,
            pass_through: None,
        };
        let invalid_tables = [
            JdmDecisionTableContent {
                inputs: vec![JdmTableInput {
                    id: "_description".to_owned(),
                    name: None,
                    field: None,
                    column_type: None,
                }],
                rules: vec![JdmTableRow {
                    id: "r1".to_owned(),
                    description: Some("rand(1)".to_owned()),
                    cells: BTreeMap::new(),
                }],
                ..empty_table.clone()
            },
            JdmDecisionTableContent {
                inputs: vec![JdmTableInput {
                    id: "col".to_owned(),
                    name: None,
                    field: Some("slice.x".to_owned()),
                    column_type: None,
                }],
                outputs: vec![JdmTableOutput {
                    id: "col".to_owned(),
                    name: None,
                    field: "out".to_owned(),
                    column_type: None,
                }],
                ..empty_table.clone()
            },
            JdmDecisionTableContent {
                rules: vec![JdmTableRow {
                    id: "r1".to_owned(),
                    description: None,
                    cells: BTreeMap::from([("_id".to_owned(), ZenExpression("1".to_owned()))]),
                }],
                ..empty_table
            },
        ];
        for table in &invalid_tables {
            assert!(matches!(
                super::validate_table_node("t.rule", "graph.nodes[0].content", table, &limits),
                Err(AdmissionError::InvalidSchema { .. })
            ));
        }

        let duplicate_nodes = JdmGraph {
            content_type: None,
            imports: Vec::new(),
            settings: None,
            nodes: vec![
                JdmNode::InputNode {
                    id: "dup".to_owned(),
                    name: "in".to_owned(),
                    position: None,
                    content: None,
                },
                JdmNode::OutputNode {
                    id: "dup".to_owned(),
                    name: "out".to_owned(),
                    position: None,
                    content: None,
                },
            ],
            edges: Vec::new(),
        };
        assert!(matches!(
            super::graph_content("t.rule", &duplicate_nodes),
            Err(AdmissionError::InvalidSchema { .. })
        ));

        let switch = JdmSwitchContent {
            hit_policy: Some(JdmHitPolicy::Unique),
            statements: Vec::new(),
        };
        assert!(matches!(
            super::switch_content("t.rule", 0, &switch),
            Err(AdmissionError::InvalidSchema { .. })
        ));
        assert!(crate::contract::same_up_to_f64(
            &JsonValue::Number(-0.0),
            &RuntimeValue::Number(Decimal::ZERO),
        ));
    }
}
