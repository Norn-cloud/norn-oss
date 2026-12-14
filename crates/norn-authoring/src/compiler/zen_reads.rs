//! Typed [`CoreProgram`] structural bounds, `actor` read analysis, and wire
//! JDM/non-law validation.
//!
//! Replaces legacy ZEN lexing/parsing with direct inspection of typed
//! [`CoreProgram`] ASTs. `tools/norn-ts/src/zen-reads.ts` mirrors
//! [`may_read_actor`] for TypeScript codegen.

use std::collections::BTreeMap;

use norn_ir::v2::core::{Block, CoreProgram, Literal, Op, ReadPath};
use norn_ir::v2::ty::CoreType;
use serde_json::Value;
use tsrs_ast::Node;
use tsrs_core::P;

use super::types::CompileError;

const MAX_CORE_LETS: usize = 4_096;
const MAX_CORE_DEPTH: usize = 128;
const MAX_STRING_BYTES: usize = 4_096;
const MAX_LIST_ITEMS: usize = 1_024;

/// Enforces structural bounds on a typed [`CoreProgram`]: bounded let count,
/// nesting depth, string literal byte length, and list literal item count.
#[must_use]
pub fn lexical_bounds(program: &CoreProgram) -> bool {
    let mut let_count: usize = 0;
    if !check_block_bounds(&program.body, 0, &mut let_count) {
        return false;
    }
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard
                && !check_block_bounds(guard, 1, &mut let_count)
            {
                return false;
            }
            if !check_block_bounds(&arm.body, 1, &mut let_count) {
                return false;
            }
        }
    }
    true
}

fn check_block_bounds(block: &Block, depth: usize, let_count: &mut usize) -> bool {
    if depth > MAX_CORE_DEPTH {
        return false;
    }
    for binding in &block.lets {
        *let_count = let_count.saturating_add(1);
        if *let_count > MAX_CORE_LETS {
            return false;
        }
        match &binding.op {
            Op::Const {
                value: Literal::Text(s) | Literal::Enum(s) | Literal::Date(s),
            } if s.len() > MAX_STRING_BYTES => return false,
            Op::List { items } if items.len() > MAX_LIST_ITEMS => return false,
            Op::If {
                then, otherwise, ..
            } => {
                if !check_block_bounds(then, depth.saturating_add(1), let_count)
                    || !check_block_bounds(otherwise, depth.saturating_add(1), let_count)
                {
                    return false;
                }
            }
            Op::Fold { step, .. } => {
                if !check_block_bounds(step, depth.saturating_add(1), let_count) {
                    return false;
                }
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::Tally { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
    true
}

/// Returns `true` when `program` reads or checks presence on the verified
/// `actor` principal, either via `alias == "actor"` or via the trusted action
/// stamp path `ReadPath { alias: "self", hops: [], property: "actor" }`.
#[must_use]
pub fn may_read_actor(program: &CoreProgram) -> bool {
    if block_reads_actor(&program.body) {
        return true;
    }
    program.tables.iter().any(|table| {
        table.arms.iter().any(|arm| {
            arm.guard.as_ref().is_some_and(block_reads_actor) || block_reads_actor(&arm.body)
        })
    })
}

fn path_is_actor(path: &ReadPath) -> bool {
    path.alias == "actor"
        || (path.alias == "self" && path.hops.is_empty() && path.property.0 == "actor")
}

fn block_reads_actor(block: &Block) -> bool {
    block.lets.iter().any(|binding| match &binding.op {
        Op::Read { path } | Op::Exists { path } => path_is_actor(path),
        Op::If {
            then, otherwise, ..
        } => block_reads_actor(then) || block_reads_actor(otherwise),
        Op::Fold { step, .. } => block_reads_actor(step),
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::Tally { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::Match { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => false,
    })
}

/// Validates a wire JSON value as a parameter-free typed [`CoreProgram`].
///
/// # Errors
///
/// Returns [`CompileError`] if the wire JSON is not a valid [`CoreProgram`],
/// exceeds structural bounds, has unexpected parameters, or fails boolean
/// return typing when `require_boolean` is set.
pub(crate) fn validate_core_program_value(
    value: &Value,
    node: P<Node>,
    require_boolean: bool,
) -> Result<CoreProgram, CompileError> {
    if value.is_string() {
        return Err(CompileError::new(
            "NORN-AUTHORING-UNSAFE-ZEN",
            "raw ZEN string expressions are removed; provide a typed CoreProgram",
            node,
        ));
    }
    let program: CoreProgram = serde_json::from_value(value.clone()).map_err(|error| {
        CompileError::new(
            "NORN-FLOW-LITERAL",
            format!("expected a typed CoreProgram: {error}"),
            node,
        )
    })?;
    if !program.params.is_empty() {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "expected a parameter-free typed CoreProgram",
            node,
        ));
    }
    if !lexical_bounds(&program) {
        return Err(CompileError::new(
            "NORN-FLOW-UNBOUNDED",
            "CoreProgram exceeds structural authoring bounds",
            node,
        ));
    }
    if require_boolean {
        let result_ty = program
            .body
            .lets
            .iter()
            .find(|binding| binding.id == program.body.result)
            .map(|binding| &binding.ty);
        if result_ty != Some(&CoreType::Bool) {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "expected a boolean-returning CoreProgram",
                node,
            ));
        }
    }
    Ok(program)
}

/// Validates a wire JDM graph so every table cell, expression value, switch
/// condition, and orderedFold initial value is an unboxed typed [`CoreProgram`]
/// (with wildcard input cells represented as absent keys and unary input cells
/// taking a single `"$"` parameter at index 0).
///
/// # Errors
///
/// Returns [`CompileError`] if any cell or expression is raw ZEN text or malformed.
pub(crate) fn validate_jdm_graph_core(graph: &Value, node: P<Node>) -> Result<(), CompileError> {
    let Some(obj) = graph.as_object() else {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a decision graph is a JDM object { nodes, edges }",
            node,
        ));
    };
    let Some(nodes) = obj.get("nodes").and_then(Value::as_array) else {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a decision graph requires a nodes array",
            node,
        ));
    };
    for graph_node in nodes {
        let Some(node_obj) = graph_node.as_object() else {
            continue;
        };
        let Some(kind) = node_obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(content) = node_obj.get("content").and_then(Value::as_object) else {
            continue;
        };
        match kind {
            "decisionTableNode" => validate_jdm_table(content, node)?,
            "expressionNode" => validate_jdm_expression_node(content, node)?,
            "switchNode" => validate_jdm_switch_node(content, node)?,
            "decisionNode" => validate_jdm_decision_node(content, node)?,
            _ => {}
        }
    }
    Ok(())
}

fn validate_jdm_table(
    content: &serde_json::Map<String, Value>,
    node: P<Node>,
) -> Result<(), CompileError> {
    if let Some(input_field) = content.get("inputField")
        && !input_field.is_string()
    {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "decisionTableNode inputField must be a path string",
            node,
        ));
    }
    let mut columns: BTreeMap<String, JdmColumnKind> = BTreeMap::new();
    if let Some(inputs) = content.get("inputs").and_then(Value::as_array) {
        for col in inputs {
            if let Some(col_obj) = col.as_object()
                && let Some(id) = col_obj.get("id").and_then(Value::as_str)
            {
                let has_field = col_obj
                    .get("field")
                    .and_then(Value::as_str)
                    .is_some_and(|f| !f.trim().is_empty());
                let kind = if has_field {
                    JdmColumnKind::UnaryInput
                } else {
                    JdmColumnKind::ExprInput
                };
                columns.insert(id.to_owned(), kind);
            }
        }
    }
    if let Some(out_cols) = content.get("outputs").and_then(Value::as_array) {
        for col in out_cols {
            if let Some(id) = col
                .as_object()
                .and_then(|o| o.get("id"))
                .and_then(Value::as_str)
            {
                columns.insert(id.to_owned(), JdmColumnKind::Output);
            }
        }
    }
    let Some(rules) = content.get("rules").and_then(Value::as_array) else {
        return Ok(());
    };
    for row in rules {
        let Some(row_obj) = row.as_object() else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "decision table row must be an object",
                node,
            ));
        };
        for (key, cell) in row_obj {
            if key == "_id" || key == "_description" {
                continue;
            }
            match columns.get(key) {
                Some(JdmColumnKind::UnaryInput) => validate_unary_jdm_cell(cell, node)?,
                Some(JdmColumnKind::ExprInput) => {
                    let _ = validate_core_program_value(cell, node, true)?;
                }
                Some(JdmColumnKind::Output) | None => {
                    let _ = validate_core_program_value(cell, node, false)?;
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum JdmColumnKind {
    UnaryInput,
    ExprInput,
    Output,
}

fn validate_unary_jdm_cell(cell: &Value, node: P<Node>) -> Result<(), CompileError> {
    if cell.is_string() {
        return Err(CompileError::new(
            "NORN-AUTHORING-UNSAFE-ZEN",
            "raw ZEN string cells are removed; omit wildcard cells or supply a typed CoreProgram",
            node,
        ));
    }
    let program: CoreProgram = serde_json::from_value(cell.clone()).map_err(|error| {
        CompileError::new(
            "NORN-FLOW-LITERAL",
            format!("malformed unary table cell CoreProgram: {error}"),
            node,
        )
    })?;
    if !lexical_bounds(&program) {
        return Err(CompileError::new(
            "NORN-FLOW-UNBOUNDED",
            "unary table cell CoreProgram exceeds structural bounds",
            node,
        ));
    }
    let params: Vec<_> = program.params.iter().collect();
    if params.len() != 1 || params.first().map(|p| p.name.as_str()) != Some("$") {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a unary table input cell must declare exactly one parameter named \"$\" at index 0",
            node,
        ));
    }
    let result_ty = program
        .body
        .lets
        .iter()
        .find(|binding| binding.id == program.body.result)
        .map(|binding| &binding.ty);
    if result_ty != Some(&CoreType::Bool) {
        return Err(CompileError::new(
            "NORN-FLOW-EXPRESSION",
            "a unary table input cell must return boolean",
            node,
        ));
    }
    Ok(())
}

fn validate_jdm_expression_node(
    content: &serde_json::Map<String, Value>,
    node: P<Node>,
) -> Result<(), CompileError> {
    if let Some(input_field) = content.get("inputField")
        && !input_field.is_string()
    {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "expressionNode inputField must be a path string",
            node,
        ));
    }
    if let Some(exprs) = content.get("expressions").and_then(Value::as_array) {
        for entry in exprs {
            if let Some(val) = entry.get("value") {
                let _ = validate_core_program_value(val, node, false)?;
            }
        }
    }
    Ok(())
}

fn validate_jdm_switch_node(
    content: &serde_json::Map<String, Value>,
    node: P<Node>,
) -> Result<(), CompileError> {
    if let Some(stmts) = content.get("statements").and_then(Value::as_array) {
        for stmt in stmts {
            if let Some(cond) = stmt.get("condition") {
                let _ = validate_core_program_value(cond, node, true)?;
            }
        }
    }
    Ok(())
}

fn validate_jdm_decision_node(
    content: &serde_json::Map<String, Value>,
    node: P<Node>,
) -> Result<(), CompileError> {
    if let Some(input_field) = content.get("inputField")
        && !input_field.is_string()
    {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "decisionNode inputField must be a path string",
            node,
        ));
    }
    if let Some(fold) = content.get("orderedFold").and_then(Value::as_object)
        && let Some(initial) = fold.get("initial")
    {
        let _ = validate_core_program_value(initial, node, false)?;
    }
    Ok(())
}

/// Validates a map of `key -> CoreProgram` entries (used by actions/mappings/views).
#[allow(dead_code, reason = "Used by wire map validation callers")]
pub(crate) fn validate_core_program_map(
    map: &BTreeMap<String, Value>,
    node: P<Node>,
    require_boolean: bool,
) -> Result<(), CompileError> {
    for value in map.values() {
        let _ = validate_core_program_value(value, node, require_boolean)?;
    }
    Ok(())
}
