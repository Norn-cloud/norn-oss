//! VAL-EXACT-1 / VAL-RATE: bind the bounded expression graph to its declared schemas.
use crate::{EnvOptions, Expression, Type, ZenTypeEnv, check::FuelAdmissionError, schema::Schema};
use norn_ir::{
    JsonValue, RuleRoot,
    jdm::{JdmDecisionTableContent, JdmExecutionMode, JdmExpressionContent, JdmHitPolicy, JdmNode},
};
use std::collections::{BTreeMap, BTreeSet};

/// One immutable assignment passed to the existing shared expression VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundAssignment {
    /// Node identity from the admitted graph.
    pub node: String,
    /// Assignment key from the admitted graph.
    pub key: String,
    /// Original source, checked when selecting this binding.
    pub source: String,
    /// Source with declared Decimal result sites lowered to shared rescale.
    pub runtime_source: String,
    /// Select the single exact arithmetic profile for this assignment.
    pub exact: bool,
    /// Informational unit inference evidence.
    pub notes: Vec<crate::Diagnostic>,
    /// Admission-derived assignment fuel evidence; graph overhead remains residual.
    pub fuel: crate::check::FuelCertificate,
}

/// Derive typed assignments only when a schema declares exact numeric sites.
/// The bounded profile is one expression node between input and output; other
/// graph forms retain their existing profile when no exact schema is declared.
///
/// # Errors
/// Refuses unsupported exact graphs, erased numeric types and dimension mismatches.
pub fn bind(root: &RuleRoot) -> Result<Vec<BoundAssignment>, String> {
    bind_in(root, crate::temporal::TzdbBundle::default_bundle())
}

/// [`bind`] against an explicit versioned
/// [`TzdbBundle`](crate::temporal::TzdbBundle).
///
/// # Errors
/// Refuses unsupported exact graphs, erased numeric types and dimension mismatches.
pub fn bind_in(
    root: &RuleRoot,
    tzdb: &crate::temporal::TzdbBundle,
) -> Result<Vec<BoundAssignment>, String> {
    bind_located(root, tzdb).map_err(|error| error.message)
}

/// The refusal to bind a graph, with the exact assignment for a cost finding.
#[derive(Debug)]
pub struct BindError {
    /// Human-readable refusal preserved by the legacy binding entry point.
    pub message: String,
    /// A located cost finding when expression admission exceeded its budget.
    pub cost: Option<AssignmentCostFinding>,
}

/// A cost finding on one expression node assignment in the graph arrays.
#[derive(Debug)]
pub struct AssignmentCostFinding {
    /// Zero-based index of the expression node.
    pub node: usize,
    /// Zero-based index of the assignment in the node.
    pub assignment: usize,
    /// Authored ZEN expression.
    pub source: String,
    /// Finding whose byte range addresses `source`.
    pub diagnostic: crate::Diagnostic,
}

impl From<String> for BindError {
    fn from(message: String) -> Self {
        Self {
            message,
            cost: None,
        }
    }
}

impl From<&str> for BindError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// Like [`bind_in`], preserving the expression cost finding for diagnostic hosts.
///
/// # Errors
/// Refuses unsupported exact graphs and invalid or over-budget assignments.
pub fn bind_located(
    root: &RuleRoot,
    tzdb: &crate::temporal::TzdbBundle,
) -> Result<Vec<BoundAssignment>, BindError> {
    if !crate::schema::contains_exact_annotation(&JsonValue::Object(root.input_schema.clone()))
        && !crate::schema::contains_exact_annotation(&JsonValue::Object(root.output_schema.clone()))
    {
        return Ok(Vec::new());
    }
    let input = Schema::parse(&JsonValue::Object(root.input_schema.clone()), "input")
        .map_err(|e| e.reason)?;
    let output = Schema::parse(&JsonValue::Object(root.output_schema.clone()), "output")
        .map_err(|e| e.reason)?;
    let graph = root.graph.as_ref().ok_or("exact schemas require a graph")?;
    let (node, id, content) = exact_graph_node(graph)?;
    let mut records = BTreeMap::new();
    let input_type = input.expression_type("exact.input", &mut records);
    let output_type = output.expression_type("exact.output", &mut records);
    let Type::Record(input_name) = input_type else {
        return Err("exact input must be a record".into());
    };
    let fields = records
        .get(&input_name)
        .ok_or("missing input record")?
        .clone();
    let mut env =
        ZenTypeEnv::input_only_with_records(records, fields.clone(), EnvOptions::default())
            .map_err(|e| e.to_string())?;
    for (name, ty) in fields {
        env = env.bind_operand(&name, ty).map_err(|e| e.to_string())?;
    }
    let Type::Record(output_name) = output_type else {
        return Err("exact output must be a record".into());
    };
    crate::check::validate_exact_environment(&env, "exact.")?;
    let outputs = env.record(&output_name).ok_or("missing output record")?;
    match content {
        ExactGraphNode::Expression(content) => {
            bind_expression_node(node, id, content, &env, outputs, tzdb)
        }
        ExactGraphNode::DecisionTable(content) => {
            bind_decision_table_node(id, content, &env, outputs, tzdb)
        }
    }
}

enum ExactGraphNode<'a> {
    Expression(&'a JdmExpressionContent),
    DecisionTable(&'a JdmDecisionTableContent),
}

fn bind_expression_node(
    node: usize,
    id: &str,
    content: &JdmExpressionContent,
    env: &ZenTypeEnv,
    outputs: &crate::env::RecordType,
    tzdb: &crate::temporal::TzdbBundle,
) -> Result<Vec<BoundAssignment>, BindError> {
    let limits = norn_ir::ResourceLimitProfile::norn_limits_v1();
    let mut result = Vec::new();
    for (assignment, expression) in content.expressions.iter().enumerate() {
        let expected = &outputs
            .fields
            .get(&expression.key)
            .ok_or("exact assignment must name a declared output field")?
            .ty;
        let compiled = Expression::compile(expression.value.as_str()).map_err(|e| e.to_string())?;
        let (checked, fuel) =
            crate::check::certify_expression_located(&compiled, env, expected, &limits, tzdb)
                .map_err(|error| {
                    let message = format!(
                        "node {id} assignment {}: {}",
                        expression.key,
                        error.message()
                    );
                    let cost = match error {
                        FuelAdmissionError::Expression(findings) => findings
                            .into_iter()
                            .find(|diagnostic| {
                                diagnostic.code == crate::check::codes::COST_EXCEEDS_BUDGET
                            })
                            .map(|diagnostic| AssignmentCostFinding {
                                node,
                                assignment,
                                source: compiled.source().to_owned(),
                                diagnostic,
                            }),
                        FuelAdmissionError::Certificate(_) => None,
                    };
                    BindError { message, cost }
                })?;
        result.push(BoundAssignment {
            fuel,
            node: id.to_owned(),
            key: expression.key.clone(),
            source: expression.value.as_str().to_owned(),
            runtime_source: checked.runtime_source().to_owned(),
            notes: checked.notes().to_vec(),
            exact: checked.uses_exact_arithmetic(),
        });
    }
    Ok(result)
}

fn bind_decision_table_node(
    id: &str,
    content: &JdmDecisionTableContent,
    env: &ZenTypeEnv,
    outputs: &crate::env::RecordType,
    tzdb: &crate::temporal::TzdbBundle,
) -> Result<Vec<BoundAssignment>, BindError> {
    if content
        .inputs
        .iter()
        .any(|input| input.field.as_deref().is_some_and(|f| !f.trim().is_empty()))
    {
        return Err("exact decision table input columns must be expression columns".into());
    }
    let mut expected_outputs = Vec::with_capacity(content.outputs.len());
    for output in &content.outputs {
        let expected = &outputs
            .fields
            .get(&output.field)
            .ok_or("exact table output must name a declared output field")?
            .ty;
        expected_outputs.push((output.id.as_str(), expected));
    }
    let limits = norn_ir::ResourceLimitProfile::norn_limits_v1();
    let mut seen_rows = BTreeSet::new();
    let mut result = Vec::new();
    for row in &content.rules {
        let row_id = row.id.trim();
        if row_id.is_empty() || !seen_rows.insert(row_id) {
            return Err("exact decision table rows require unique non-empty _id values".into());
        }
        for input in &content.inputs {
            if let Some(cell) = row.cells.get(&input.id) {
                let source = cell.as_str().trim();
                if !source.is_empty() {
                    result.push(certify_table_cell(
                        id,
                        row_id,
                        &input.id,
                        source,
                        env,
                        &Type::Bool,
                        &limits,
                        tzdb,
                    )?);
                }
            }
        }
        for &(col_id, expected) in &expected_outputs {
            if let Some(cell) = row.cells.get(col_id) {
                let source = cell.as_str().trim();
                if !source.is_empty() {
                    result.push(certify_table_cell(
                        id, row_id, col_id, source, env, expected, &limits, tzdb,
                    )?);
                }
            }
        }
    }
    Ok(result)
}

#[allow(
    clippy::too_many_arguments,
    reason = "cell certification binds graph coordinates, environment, and admission limits"
)]
fn certify_table_cell(
    node_id: &str,
    row_id: &str,
    col_id: &str,
    source: &str,
    env: &ZenTypeEnv,
    expected: &Type,
    limits: &norn_ir::ResourceLimitProfile,
    tzdb: &crate::temporal::TzdbBundle,
) -> Result<BoundAssignment, BindError> {
    let compiled = Expression::compile(source).map_err(|e| e.to_string())?;
    let (checked, fuel) = crate::check::certify_expression_located(
        &compiled, env, expected, limits, tzdb,
    )
    .map_err(|error| BindError {
        message: format!(
            "node {node_id} row {row_id} column {col_id}: {}",
            error.message()
        ),
        cost: None,
    })?;
    Ok(BoundAssignment {
        fuel,
        node: node_id.to_owned(),
        key: format!("{row_id}:{col_id}"),
        source: source.to_owned(),
        runtime_source: checked.runtime_source().to_owned(),
        notes: checked.notes().to_vec(),
        exact: checked.uses_exact_arithmetic(),
    })
}

fn exact_graph_node(
    graph: &norn_ir::jdm::JdmGraph,
) -> Result<(usize, &str, ExactGraphNode<'_>), BindError> {
    if graph.nodes.len() != 3 || graph.edges.len() != 2 {
        return Err(
            "exact schema profile requires one expression or decision table node between input and output"
                .into(),
        );
    }
    let mut entry = None;
    let mut exit = None;
    let mut target = None;
    for (node_index, node) in graph.nodes.iter().enumerate() {
        match node {
            JdmNode::InputNode { id, .. } => entry = Some(id.as_str()),
            JdmNode::OutputNode { id, .. } => exit = Some(id.as_str()),
            JdmNode::ExpressionNode { id, content, .. }
                if content.input_field.is_none()
                    && content.output_path.is_none()
                    && !content.pass_through.unwrap_or(false)
                    && !matches!(content.execution_mode, Some(JdmExecutionMode::Loop)) =>
            {
                target = Some((node_index, id.as_str(), ExactGraphNode::Expression(content)));
            }
            JdmNode::DecisionTableNode { id, content, .. }
                if matches!(
                    content.hit_policy,
                    JdmHitPolicy::First | JdmHitPolicy::Collect
                ) && content.input_field.is_none()
                    && content.output_path.is_none()
                    && !content.pass_through.unwrap_or(false)
                    && !matches!(content.execution_mode, Some(JdmExecutionMode::Loop)) =>
            {
                target = Some((
                    node_index,
                    id.as_str(),
                    ExactGraphNode::DecisionTable(content),
                ));
            }
            JdmNode::ExpressionNode { .. }
            | JdmNode::DecisionTableNode { .. }
            | JdmNode::SwitchNode { .. }
            | JdmNode::DecisionNode { .. }
            | JdmNode::FunctionNode { .. }
            | JdmNode::CustomNode { .. } => {
                return Err("unsupported node or transform in exact schema graph".into());
            }
        }
    }
    let (node, id, content) = target.ok_or("missing exact graph node")?;
    let (entry, exit) = (entry.ok_or("missing input")?, exit.ok_or("missing output")?);
    if !graph
        .edges
        .iter()
        .any(|e| e.source_id == entry && e.target_id == id && e.source_handle.is_none())
        || !graph
            .edges
            .iter()
            .any(|e| e.source_id == id && e.target_id == exit && e.source_handle.is_none())
    {
        return Err("exact graph edges do not connect input/node/output".into());
    }
    Ok((node, id, content))
}
