//! Node handlers: transform attributes, expression assignments, decision
//! tables, and sub-decisions over typed [`norn_core::AdmittedCore`] programs.

use std::collections::BTreeMap;
use std::error::Error as StdError;
use std::sync::Arc;

use crate::Value;

use super::super::core_eval::{
    EvalContext, TABLE_ROW_COST, TRANSFORM_ITEM_COST, dot_insert, eval_core_program, merge_values,
};
use super::super::evaluate::MatchedRow;
use super::{
    Assignment, CompiledProgram, DecisionGraph, ExecutionMode, Extensions, Node, StrictErrorSite,
    StrictEvaluationError, Table, TableInput, TableOutput, TableRow, Transform,
};

/// What a node handler runs with.
pub(super) struct Ctx<'a> {
    pub(super) node: &'a Node,
    pub(super) nodes: Value,
    pub(super) extensions: &'a Extensions,
    pub(super) iteration: u8,
    pub(super) max_depth: u8,
}

/// A node failure, attributed to the node.
pub(super) struct NodeError {
    pub(super) node_id: Arc<str>,
    pub(super) source: Box<dyn StdError>,
}

type NodeResult = Result<Value, NodeError>;

impl Ctx<'_> {
    fn error(&self, error: impl Into<Box<dyn StdError>>) -> NodeError {
        NodeError {
            node_id: Arc::clone(&self.node.id),
            source: error.into(),
        }
    }

    fn record(&self, index: usize, rule: &TableRow) {
        if let Some(rows) = &self.extensions.rows {
            rows.borrow_mut().push(MatchedRow {
                node_id: self.node.id.to_string(),
                node_name: self.node.name.to_string(),
                index: u64::try_from(index).unwrap_or(u64::MAX),
                row_id: Some(rule.id.to_string()),
            });
        }
    }
}

/// Runs `handle` on the node's selected input (`inputField` strict path), once
/// or per item (`loop`, `has_more` before every item but the last), then places
/// the result at `outputPath` and merges it over the input (`passThrough`).
pub(super) fn run_transform(
    ctx: &Ctx<'_>,
    input: &Value,
    transform: &Transform,
    handle: &mut dyn FnMut(Value, bool) -> NodeResult,
) -> NodeResult {
    let selected = match &transform.input_field {
        None => input.clone(),
        Some(path) => {
            ctx.extensions
                .meter
                .charge(path.charge_units())
                .map_err(|error| ctx.error(error))?;
            path.resolve(input, &ctx.nodes)
                .cloned()
                .unwrap_or(Value::Null)
        }
    };
    let mut output = if transform.execution == ExecutionMode::Looped {
        let Value::Array(items) = &selected else {
            return Err(ctx.error("Expected an array"));
        };
        let units = u64::try_from(items.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(TRANSFORM_ITEM_COST);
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
                output = merge_values(item.clone(), &output);
            }
            outputs.push(output);
        }
        Value::Array(outputs)
    } else {
        handle(selected, false)?
    };
    if let Some(path) = &transform.output_path {
        let mut placed = Value::Object(BTreeMap::new());
        dot_insert(&mut placed, path, output);
        output = placed;
    }
    if transform.pass_through {
        output = merge_values(input.clone(), &output);
    }
    Ok(output)
}

/// Assignments in order; each later one sees the earlier ones as `$`.
pub(super) fn expression(ctx: &Ctx<'_>, input: &Value, assignments: &[Assignment]) -> NodeResult {
    let mut result = Value::Object(BTreeMap::new());
    for assignment in assignments {
        if assignment.key.is_empty() {
            continue;
        }
        let eval_ctx = EvalContext {
            input,
            dollar: Some(&result),
            unary_subject: None,
            nodes: &ctx.nodes,
        };
        let value = eval_core_program(
            &assignment.program.core,
            &eval_ctx,
            &ctx.extensions.meter,
            &ctx.extensions.tzdb,
        )
        .map_err(|error| ctx.error(error))?;
        dot_insert(&mut result, &assignment.key, value);
    }
    Ok(result)
}

/// A decision table under its hit policy: the first matching row's outputs,
/// every matching row's outputs (`collect`), or the first row's scalar
/// outputs with every matching row's `path[]` outputs collected.
pub(super) fn table(ctx: &Ctx<'_>, input: &Value, table: &Table) -> NodeResult {
    if table.collect {
        let mut outputs = Vec::new();
        for (index, rule) in table.rules.iter().enumerate() {
            if let Some(output) = evaluate_row(ctx, input, table, rule).map_err(|e| ctx.error(e))? {
                ctx.record(index, rule);
                outputs.push(output);
            }
        }
        return Ok(Value::Array(outputs));
    }
    if table.outputs.iter().any(|output| output.collect) {
        return first_hit_collect(ctx, input, table);
    }
    for (index, rule) in table.rules.iter().enumerate() {
        if let Some(output) = evaluate_row(ctx, input, table, rule).map_err(|e| ctx.error(e))? {
            ctx.record(index, rule);
            return Ok(output);
        }
    }
    Ok(Value::Null)
}

fn first_hit_collect(ctx: &Ctx<'_>, input: &Value, table: &Table) -> NodeResult {
    let mut scalars: Option<Value> = None;
    let mut collected: Vec<Vec<Value>> = vec![Vec::new(); table.outputs.len()];
    let mut matched = false;
    for (index, rule) in table.rules.iter().enumerate() {
        if !row_matches(ctx, input, table, rule).map_err(|e| ctx.error(e))? {
            continue;
        }
        let (row_scalars, row_collects) =
            row_cells(ctx, input, table, rule, scalars.is_none()).map_err(|e| ctx.error(e))?;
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
        return Ok(Value::Null);
    }
    let mut output = scalars.unwrap_or_else(|| Value::Object(BTreeMap::new()));
    for (column, values) in table.outputs.iter().zip(collected) {
        if column.collect && !column.path.is_empty() {
            dot_insert(&mut output, &column.path, Value::Array(values));
        }
    }
    Ok(output)
}

/// One input cell. `Err` aborts the table: a cell that fails to evaluate or
/// does not produce a boolean is never a non-match.
fn evaluate_cell(
    ctx: &Ctx<'_>,
    input: &Value,
    column: &TableInput,
    cell: &CompiledProgram,
) -> Result<bool, StrictEvaluationError> {
    let error = |expression: &str, message: String| {
        StrictEvaluationError::new(
            StrictErrorSite::DecisionTableInput,
            &column.id,
            expression,
            message,
        )
    };
    let result = match &column.field {
        None => {
            let eval_ctx = EvalContext {
                input,
                dollar: None,
                unary_subject: None,
                nodes: &ctx.nodes,
            };
            eval_core_program(
                &cell.core,
                &eval_ctx,
                &ctx.extensions.meter,
                &ctx.extensions.tzdb,
            )
            .map_err(|err| error(&cell.digest, err.to_string()))?
        }
        Some(path) => {
            ctx.extensions
                .meter
                .charge(path.charge_units())
                .map_err(|err| error(path.as_str(), err.to_string()))?;
            let subject = path
                .resolve(input, &ctx.nodes)
                .cloned()
                .unwrap_or(Value::Null);
            let eval_ctx = EvalContext {
                input,
                dollar: None,
                unary_subject: Some(&subject),
                nodes: &ctx.nodes,
            };
            eval_core_program(
                &cell.core,
                &eval_ctx,
                &ctx.extensions.meter,
                &ctx.extensions.tzdb,
            )
            .map_err(|err| error(&cell.digest, err.to_string()))?
        }
    };
    match result {
        Value::Bool(flag) => Ok(flag),
        other => Err(error(
            &cell.digest,
            format!("expected a boolean, got {}", value_type_name(&other)),
        )),
    }
}

const fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Whether every present input cell of `rule` holds (absent input cell =
/// wildcard). One unit per row considered; on exhaustion the row does not
/// match and the graph reports the exhausted meter.
fn row_matches(
    ctx: &Ctx<'_>,
    input: &Value,
    table: &Table,
    rule: &TableRow,
) -> Result<bool, StrictEvaluationError> {
    if ctx.extensions.meter.charge(TABLE_ROW_COST).is_err() {
        return Ok(false);
    }
    for column in &table.inputs {
        let Some(cell) = rule.cells.get(&column.id) else {
            continue;
        };
        if !evaluate_cell(ctx, input, column, cell)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// One output cell of a matching row. A failure aborts the table.
fn evaluate_output(
    ctx: &Ctx<'_>,
    input: &Value,
    output: &TableOutput,
    cell: &CompiledProgram,
) -> Result<Value, StrictEvaluationError> {
    let eval_ctx = EvalContext {
        input,
        dollar: None,
        unary_subject: None,
        nodes: &ctx.nodes,
    };
    eval_core_program(
        &cell.core,
        &eval_ctx,
        &ctx.extensions.meter,
        &ctx.extensions.tzdb,
    )
    .map_err(|err| {
        StrictEvaluationError::new(
            StrictErrorSite::DecisionTableOutput,
            &output.id,
            &cell.digest,
            err.to_string(),
        )
    })
}

/// The present output cells of `rule`, by column.
fn output_cells<'a>(
    table: &'a Table,
    rule: &'a TableRow,
) -> impl Iterator<Item = (usize, &'a TableOutput, &'a CompiledProgram)> {
    table
        .outputs
        .iter()
        .enumerate()
        .filter(|(_, output)| !output.path.is_empty())
        .filter_map(|(column, output)| {
            rule.cells
                .get(&output.id)
                .map(|cell| (column, output, cell))
        })
}

type RowCells = (Option<Value>, Vec<(usize, Value)>);

fn row_cells(
    ctx: &Ctx<'_>,
    input: &Value,
    table: &Table,
    rule: &TableRow,
    include_scalars: bool,
) -> Result<RowCells, StrictEvaluationError> {
    let mut scalars = include_scalars.then(|| Value::Object(BTreeMap::new()));
    let mut collects = Vec::new();
    for (column, output, cell) in output_cells(table, rule) {
        if !output.collect && !include_scalars {
            continue;
        }
        let value = evaluate_output(ctx, input, output, cell)?;
        if output.collect {
            collects.push((column, value));
        } else if let Some(scalars) = scalars.as_mut() {
            dot_insert(scalars, &output.path, value);
        }
    }
    Ok((scalars, collects))
}

fn evaluate_row(
    ctx: &Ctx<'_>,
    input: &Value,
    table: &Table,
    rule: &TableRow,
) -> Result<Option<Value>, StrictEvaluationError> {
    if !row_matches(ctx, input, table, rule)? {
        return Ok(None);
    }
    let mut outputs = Value::Object(BTreeMap::new());
    for (_, output, cell) in output_cells(table, rule) {
        let value = evaluate_output(ctx, input, output, cell)?;
        dot_insert(&mut outputs, &output.path, value);
    }
    Ok(Some(outputs))
}

/// A sub-decision call: an ordered fold the host derives, or the loaded
/// graph run one level deeper, with the host contract checked (and the
/// checked value carried) at both boundaries. `graph` keeps the loaded graph
/// across the iterations of a looped call.
pub(super) fn sub_decision(
    ctx: &Ctx<'_>,
    input: Value,
    key: &str,
    graph: &mut Option<DecisionGraph>,
) -> NodeResult {
    let extensions = ctx.extensions;
    let contracts = &extensions.contracts;
    if let Some(result) =
        contracts.derive(key, &input, &ctx.nodes, &extensions.meter, &extensions.tzdb)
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
        let loaded = DecisionGraph::try_new(
            content,
            extensions.clone(),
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
