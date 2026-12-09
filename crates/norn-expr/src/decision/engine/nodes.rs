//! Node handlers: transform attributes, expression assignments, decision
//! tables, and sub-decisions.

use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::sync::Arc;

use zen_expression::meter::{Meter, cost};
use zen_expression::{Isolate, Variable};

use super::super::evaluate::MatchedRow;
use super::{
    Assignment, DecisionGraph, ExecutionMode, ExpressionContract, Extensions, Node,
    StrictErrorSite, StrictEvaluationError, Table, TableInput, TableOutput, Transform,
};

/// What a node handler runs with.
pub(super) struct Ctx<'a> {
    pub(super) node: &'a Node,
    pub(super) nodes: Variable,
    pub(super) extensions: &'a Extensions,
    pub(super) iteration: u8,
    pub(super) max_depth: u8,
}

/// A node failure, attributed to the node.
pub(super) struct NodeError {
    pub(super) node_id: Arc<str>,
    pub(super) source: Box<dyn StdError>,
}

type NodeResult = Result<Variable, NodeError>;
type Row = BTreeMap<Arc<str>, Arc<str>>;

impl Ctx<'_> {
    fn error(&self, error: impl Into<Box<dyn StdError>>) -> NodeError {
        NodeError {
            node_id: Arc::clone(&self.node.id),
            source: error.into(),
        }
    }

    fn isolate(&self, input: &Variable) -> Isolate {
        self.extensions.isolate(input, &self.nodes)
    }

    /// The shared meter, in the exact arithmetic profile when `binding` asks.
    fn meter(&self, binding: Option<&ExpressionContract>) -> Meter {
        if binding.is_some_and(|binding| binding.exact) {
            self.extensions.meter.with_exact_arithmetic(None)
        } else {
            self.extensions.meter.clone()
        }
    }

    fn binding(&self, key: &str, source: &str) -> Option<ExpressionContract> {
        self.extensions
            .contracts
            .expression(&self.node.id, key, source)
    }

    fn record(&self, index: usize, rule: &Row) {
        if let Some(rows) = &self.extensions.rows {
            rows.borrow_mut().push(MatchedRow {
                node_id: self.node.id.to_string(),
                node_name: self.node.name.to_string(),
                index: u64::try_from(index).unwrap_or(u64::MAX),
                row_id: Some(row_id(rule).to_owned()),
            });
        }
    }
}

fn row_id(rule: &Row) -> &str {
    rule.get("_id").map_or("", AsRef::as_ref)
}

/// Runs `handle` on the node's selected input (`inputField`), once or per
/// item (`loop`, `has_more` before every item but the last), then places
/// the result at `outputPath` and merges it over the input (`passThrough`).
pub(super) fn run_transform(
    ctx: &Ctx<'_>,
    input: &Variable,
    transform: &Transform,
    handle: &mut dyn FnMut(Variable, bool) -> NodeResult,
) -> NodeResult {
    let selected = match &transform.input_field {
        None => input.clone(),
        Some(field) => ctx
            .isolate(input)
            .run_standard(field)
            .map_err(|error| ctx.error(format!("Failed to evaluate expression: {error}")))?,
    };
    let mut output = if transform.execution == ExecutionMode::Looped {
        let items = selected
            .as_array()
            .ok_or_else(|| ctx.error("Expected an array"))?;
        let items = items.borrow();
        let units = u64::try_from(items.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(cost::TRANSFORM_ITEM);
        ctx.extensions
            .meter
            .charge(units)
            .map_err(|error| ctx.error(error))?;
        let mut outputs = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let has_more = index.saturating_add(1) < items.len();
            let mut output = handle(item.clone(), has_more)?;
            if let Some(exhausted) = ctx.extensions.meter.exhausted() {
                return Err(ctx.error(exhausted));
            }
            if transform.pass_through {
                output = item.clone().merge_clone(&output);
            }
            outputs.push(output);
        }
        Variable::from_array(outputs)
    } else {
        handle(selected, false)?
    };
    if let Some(path) = &transform.output_path {
        let placed = Variable::empty_object();
        placed.dot_insert(path, output);
        output = placed;
    }
    if transform.pass_through {
        output = input.clone().merge_clone(&output);
    }
    Ok(output)
}

/// Assignments in order; each later one sees the earlier ones as `$`.
pub(super) fn expression(
    ctx: &Ctx<'_>,
    input: &Variable,
    assignments: &[Assignment],
) -> NodeResult {
    let result = Variable::empty_object();
    let mut isolate = ctx.isolate(input);
    for assignment in assignments {
        if assignment.key.is_empty() || assignment.value.is_empty() {
            continue;
        }
        let binding = ctx.binding(&assignment.key, &assignment.value);
        isolate.set_meter(Some(ctx.meter(binding.as_ref())));
        let source = binding.as_ref().map_or_else(
            || assignment.value.as_ref(),
            |binding| binding.source.as_str(),
        );
        let value = isolate.run_standard(source).map_err(|error| {
            ctx.error(format!(
                r#"Failed to evaluate expression: "{}": {error}"#,
                assignment.value
            ))
        })?;
        isolate.insert_dollar(&assignment.key, value.clone());
        result.dot_insert(&assignment.key, value);
    }
    Ok(result)
}

/// A decision table under its hit policy: the first matching row's outputs,
/// every matching row's outputs (`collect`), or the first row's scalar
/// outputs with every matching row's `path[]` outputs collected.
pub(super) fn table(ctx: &Ctx<'_>, input: &Variable, table: &Table) -> NodeResult {
    let mut isolate = ctx.isolate(input);
    let isolate = &mut isolate;
    if table.collect {
        let mut outputs = Vec::new();
        for (index, rule) in table.rules.iter().enumerate() {
            if let Some(output) =
                evaluate_row(ctx, table, rule, isolate).map_err(|e| ctx.error(e))?
            {
                ctx.record(index, rule);
                outputs.push(output);
            }
        }
        return Ok(Variable::from_array(outputs));
    }
    if table.outputs.iter().any(|output| output.collect) {
        return first_hit_collect(ctx, table, isolate);
    }
    for (index, rule) in table.rules.iter().enumerate() {
        if let Some(output) = evaluate_row(ctx, table, rule, isolate).map_err(|e| ctx.error(e))? {
            ctx.record(index, rule);
            return Ok(output);
        }
    }
    Ok(Variable::Null)
}

fn first_hit_collect(ctx: &Ctx<'_>, table: &Table, isolate: &mut Isolate) -> NodeResult {
    let mut scalars: Option<Variable> = None;
    let mut collected: Vec<Vec<Variable>> = vec![Vec::new(); table.outputs.len()];
    let mut matched = false;
    for (index, rule) in table.rules.iter().enumerate() {
        if !row_matches(ctx, table, rule, isolate).map_err(|e| ctx.error(e))? {
            continue;
        }
        let (row_scalars, row_collects) =
            row_cells(ctx, table, rule, isolate, scalars.is_none()).map_err(|e| ctx.error(e))?;
        matched = true;
        if row_scalars.is_some() {
            scalars = row_scalars;
        }
        for (column, value) in row_collects {
            if let Some(values) = collected.get_mut(column) {
                values.push(value);
            }
        }
        ctx.record(index, rule);
    }
    if !matched {
        return Ok(Variable::Null);
    }
    let output = scalars.unwrap_or_else(Variable::empty_object);
    for (column, values) in table.outputs.iter().zip(collected) {
        if column.collect && !column.path.is_empty() {
            output.dot_insert(&column.path, Variable::from_array(values));
        }
    }
    Ok(output)
}

/// One input cell. `Err` aborts the table: a cell that fails to evaluate or
/// does not produce a boolean is never a non-match.
fn evaluate_cell(
    ctx: &Ctx<'_>,
    rule: &Row,
    input: &TableInput,
    cell: &str,
    isolate: &mut Isolate,
) -> Result<bool, StrictEvaluationError> {
    let error = |expression: &str, message: String| {
        StrictEvaluationError::new(
            StrictErrorSite::DecisionTableInput,
            &input.id,
            expression,
            message,
        )
    };
    match &input.field {
        None => {
            let binding = ctx.binding(&format!("{}:{}", row_id(rule), input.id), cell);
            isolate.set_meter(Some(ctx.meter(binding.as_ref())));
            let source = binding
                .as_ref()
                .map_or(cell, |binding| binding.source.as_str());
            let result = isolate
                .run_standard(source)
                .map_err(|err| error(cell, err.to_string()))?;
            result.as_bool().ok_or_else(|| {
                error(
                    cell,
                    format!("expected a boolean, got {}", result.type_name()),
                )
            })
        }
        Some(field) => {
            isolate.set_meter(Some(ctx.extensions.meter.clone()));
            isolate
                .set_reference(field)
                .map_err(|err| error(field, err.to_string()))?;
            isolate
                .run_unary(cell)
                .map_err(|err| error(cell, err.to_string()))
        }
    }
}

/// Whether every non-blank input cell of `rule` holds. One unit per row
/// considered; on exhaustion the row does not match and the graph reports
/// the exhausted meter.
fn row_matches(
    ctx: &Ctx<'_>,
    table: &Table,
    rule: &Row,
    isolate: &mut Isolate,
) -> Result<bool, StrictEvaluationError> {
    if ctx.extensions.meter.charge(cost::TABLE_ROW).is_err() {
        return Ok(false);
    }
    for input in &table.inputs {
        let Some(cell) = rule.get(&input.id).filter(|cell| !cell.is_empty()) else {
            continue;
        };
        if !evaluate_cell(ctx, rule, input, cell, isolate)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// One output cell of a matching row. A failure aborts the table.
fn evaluate_output(
    ctx: &Ctx<'_>,
    rule: &Row,
    output: &TableOutput,
    cell: &str,
    isolate: &mut Isolate,
) -> Result<Variable, StrictEvaluationError> {
    let binding = ctx.binding(&format!("{}:{}", row_id(rule), output.id), cell);
    isolate.set_meter(Some(ctx.meter(binding.as_ref())));
    let source = binding
        .as_ref()
        .map_or(cell, |binding| binding.source.as_str());
    isolate
        .run_standard(source)
        .map(|value| value.deep_clone())
        .map_err(|err| {
            StrictEvaluationError::new(
                StrictErrorSite::DecisionTableOutput,
                &output.id,
                cell,
                err.to_string(),
            )
        })
}

/// The non-blank output cells of `rule`, by column.
fn output_cells<'a>(
    table: &'a Table,
    rule: &'a Row,
) -> impl Iterator<Item = (usize, &'a TableOutput, &'a str)> {
    table
        .outputs
        .iter()
        .enumerate()
        .filter(|(_, output)| !output.path.is_empty())
        .filter_map(|(column, output)| {
            rule.get(&output.id)
                .filter(|cell| !cell.is_empty())
                .map(|cell| (column, output, cell.as_ref()))
        })
}

type RowCells = (Option<Variable>, Vec<(usize, Variable)>);

fn row_cells(
    ctx: &Ctx<'_>,
    table: &Table,
    rule: &Row,
    isolate: &mut Isolate,
    include_scalars: bool,
) -> Result<RowCells, StrictEvaluationError> {
    let scalars = include_scalars.then(Variable::empty_object);
    let mut collects = Vec::new();
    for (column, output, cell) in output_cells(table, rule) {
        if !output.collect && !include_scalars {
            continue;
        }
        let value = evaluate_output(ctx, rule, output, cell, isolate)?;
        if output.collect {
            collects.push((column, value));
        } else if let Some(scalars) = &scalars {
            scalars.dot_insert(&output.path, value);
        }
    }
    Ok((scalars, collects))
}

fn evaluate_row(
    ctx: &Ctx<'_>,
    table: &Table,
    rule: &Row,
    isolate: &mut Isolate,
) -> Result<Option<Variable>, StrictEvaluationError> {
    if !row_matches(ctx, table, rule, isolate)? {
        return Ok(None);
    }
    let outputs = Variable::empty_object();
    for (_, output, cell) in output_cells(table, rule) {
        let value = evaluate_output(ctx, rule, output, cell, isolate)?;
        outputs.dot_insert(&output.path, value);
    }
    Ok(Some(outputs))
}

/// A sub-decision call: an ordered fold the host derives, or the loaded
/// graph run one level deeper, with the host contract checked (and the
/// checked value carried) at both boundaries. `graph` keeps the loaded graph
/// across the iterations of a looped call.
pub(super) fn sub_decision(
    ctx: &Ctx<'_>,
    input: Variable,
    key: &str,
    graph: &mut Option<DecisionGraph>,
) -> NodeResult {
    let extensions = ctx.extensions;
    let contracts = &extensions.contracts;
    if let Some(result) = contracts.derive(key, &input, &extensions.meter, extensions.tzdb.as_ref())
    {
        return result.map_err(|error| ctx.error(error));
    }
    let shaped = contracts
        .cross(key, &input, true, &extensions.meter)
        .map_err(|error| ctx.error(error))?;
    let shaped_input = shaped.is_some();
    let input = shaped.unwrap_or(input);
    if graph.is_none() {
        let content = extensions
            .loader
            .get(key)
            .ok_or_else(|| ctx.error(format!("Loader did not find item with key {key}")))?;
        let mut child = extensions.clone();
        child.cache = Arc::clone(&content.cache);
        let loaded = DecisionGraph::try_new(
            content,
            child,
            ctx.iteration.saturating_add(1),
            ctx.max_depth,
        )
        .map_err(|error| ctx.error(error))?;
        *graph = Some(loaded);
    }
    let Some(sub) = graph.as_mut() else {
        return Err(ctx.error("Failed to initialize decision graph"));
    };
    sub.parent_nodes = (!shaped_input).then(|| ctx.nodes.clone());
    let result = sub.evaluate(&input).map_err(|error| ctx.error(*error))?;
    Ok(contracts
        .cross(key, &result, false, &extensions.meter)
        .map_err(|error| ctx.error(error))?
        .unwrap_or(result))
}
