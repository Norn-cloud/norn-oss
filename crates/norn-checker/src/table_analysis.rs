//! Exhaustive decision-table analysis over finite closed input schemas.
//!
//! Reuses the admitted schema parser and ZEN evaluator. This is an analysis of
//! an already validated table, not an alternative JDM validator or evaluator.
//! Unbounded domains, unsupported execution modes and exhausted budgets return
//! an explicit unknown result. `first` prioritizes overlap and `collect`
//! selects every matching row; `unique` forbids it, and its admission
//! (TABLE-UNIQUE-1) is this analysis finding none.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::Value;
use norn_expr::schema::Schema;
use norn_ir::jdm::{JdmDecisionTableContent, JdmExecutionMode, JdmHitPolicy};
use norn_ir::v2::core::CoreProgram;
use serde_json::Value as Json;

/// Maximum finite input combinations explored by one table analysis.
pub const MAX_CONTEXTS: usize = 256;
/// Maximum row/cell evaluations, including column selectors.
pub const MAX_EVALUATIONS: usize = 8_192;
/// Maximum aggregate encoded bytes in an enumerated domain.
pub const MAX_DOMAIN_BYTES: usize = 65_536;
use crate::finite::{EXPRESSION_FUEL, domain, expression, path_lookup};

/// Why an exhaustive verdict could not be established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unknown {
    /// The schema has an unbounded leaf or array.
    UnboundedDomain,
    /// Enumeration or expression-work limits would be exceeded.
    Limit,
    /// Table loop execution requires a different input model.
    LoopExecution,
    /// Array-collect output changes selection even under the first policy.
    ArrayOutput,
    /// The engine shares its mutable unary-test subject between cells.
    SharedSubject,
    /// Opaque temporal values cannot cross the Norn value projection losslessly.
    TemporalIntermediate,
    /// Re-entering the evaluator would normalize an intermediate string or key.
    NonCanonicalIntermediate,
    /// An expression did not compile, evaluate, or produce a boolean.
    Expression(String),
}

/// A concrete input matching more than one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlap {
    /// Complete schema-valid input, including optional-member absence.
    pub input: Json,
    /// Matching row ids in declaration order.
    pub matching_rows: Vec<String>,
    /// Rows actually selected under the table's hit policy.
    pub selected_rows: Vec<String>,
}

/// Exhaustive results for one admitted table, relative to its input schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    /// Number of schema-valid inputs checked.
    pub inputs_checked: usize,
    /// First uncovered input, in deterministic enumeration order.
    pub uncovered: Option<Json>,
    /// Number of uncovered input combinations.
    pub uncovered_count: usize,
    /// Rows that can never be selected (including first-policy shadowing).
    pub unreachable_rows: Vec<String>,
    /// Overlap witnesses; legal under both admitted hit policies.
    pub overlaps: Vec<Overlap>,
}

fn expr_value_to_json(value: &Value) -> Result<Json, Unknown> {
    match value {
        Value::Null => Ok(Json::Null),
        Value::Bool(flag) => Ok(Json::Bool(*flag)),
        Value::String(text) => Ok(Json::String(text.clone())),
        Value::Number(num) => serde_json::from_str::<Json>(num.as_str())
            .map_err(|error| Unknown::Expression(error.to_string())),
        Value::Array(items) => items
            .iter()
            .map(expr_value_to_json)
            .collect::<Result<Vec<_>, _>>()
            .map(Json::Array),
        Value::Object(entries) => entries
            .iter()
            .map(|(k, v)| Ok((k.clone(), expr_value_to_json(v)?)))
            .collect::<Result<serde_json::Map<_, _>, _>>()
            .map(Json::Object),
    }
}

fn matches(
    table: &JdmDecisionTableContent,
    cells: &BTreeMap<String, CoreProgram>,
    context: &Value,
) -> Result<bool, Unknown> {
    let context_json = expr_value_to_json(context)?;
    for column in &table.inputs {
        let Some(cell) = cells.get(&column.id) else {
            continue;
        };
        let matched = if let Some(field) = column
            .field
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let subject = path_lookup(field, context)?;
            let subject_json = expr_value_to_json(&subject)?;
            let admitted = crate::core_expr::admit_unary_cell_program(cell, EXPRESSION_FUEL)
                .map_err(|error| Unknown::Expression(error.to_string()))?;
            let (flag, _) = crate::core_expr::eval_unary_cell_with_json(
                &admitted,
                &subject_json,
                &context_json,
            )
            .map_err(Unknown::Expression)?;
            flag
        } else {
            match expression(cell, context)? {
                Value::Bool(value) => value,
                Value::Null
                | Value::Number(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_) => {
                    return Err(Unknown::Expression("input cell is not boolean".to_owned()));
                }
            }
        };
        if !matched {
            return Ok(false);
        }
    }
    Ok(true)
}

fn supported_mode(table: &JdmDecisionTableContent) -> Result<(), Unknown> {
    if table.execution_mode == Some(JdmExecutionMode::Loop) {
        return Err(Unknown::LoopExecution);
    }
    if table
        .outputs
        .iter()
        .any(|output| output.field.trim().ends_with("[]"))
    {
        return Err(Unknown::ArrayOutput);
    }
    let shared_subject = table
        .input_field
        .as_deref()
        .is_some_and(|s| s.contains('$'))
        || table
            .inputs
            .iter()
            .any(|column| column.field.as_deref().is_some_and(|s| s.contains('$')));
    if shared_subject {
        return Err(Unknown::SharedSubject);
    }
    Ok(())
}

/// Analyze an admitted table exhaustively over `input_schema`.
///
/// `input_schema` describes the context arriving at this table, not necessarily
/// the graph's root input. Outputs are not evaluated: overlap is resolved by
/// the hit policy, so differing output values are not a policy conflict.
///
/// # Errors
/// Returns [`Unknown`] rather than a partial or sampled proof when any domain,
/// mode, evaluation or resource bound prevents exhaustive analysis.
pub fn analyze_table(
    table: &JdmDecisionTableContent,
    input_schema: &Schema,
) -> Result<Analysis, Unknown> {
    supported_mode(table)?;
    let inputs = domain(input_schema)?;
    let work = inputs
        .values
        .len()
        .checked_mul(table.rules.len().max(1))
        .and_then(|n| n.checked_mul(table.inputs.len().max(1)))
        .and_then(|n| n.checked_mul(3))
        .ok_or(Unknown::Limit)?;
    if work > MAX_EVALUATIONS {
        return Err(Unknown::Limit);
    }
    let row_bytes = table
        .rules
        .iter()
        .fold(0_usize, |total, row| total.saturating_add(row.id.len()));
    let output_bound = inputs.bytes.saturating_mul(2).saturating_add(
        inputs
            .values
            .len()
            .saturating_mul(row_bytes)
            .saturating_mul(2),
    );
    if output_bound > MAX_DOMAIN_BYTES {
        return Err(Unknown::Limit);
    }
    let mut selected = BTreeSet::new();
    let mut result = Analysis {
        inputs_checked: inputs.values.len(),
        uncovered: None,
        uncovered_count: 0,
        unreachable_rows: Vec::new(),
        overlaps: Vec::new(),
    };
    for input in inputs.values {
        let runtime: norn_ir::RuntimeValue = serde_json::from_value(input.clone())
            .map_err(|error| Unknown::Expression(error.to_string()))?;
        let mut context =
            Value::try_from(&runtime).map_err(|error| Unknown::Expression(error.to_string()))?;
        if let Some(field) = table
            .input_field
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            context = path_lookup(field, &context)?;
        }
        let mut matching = Vec::new();
        for (index, row) in table.rules.iter().enumerate() {
            if matches(table, &row.cells, &context)? {
                matching.push((index, row.id.clone()));
            }
        }
        let count = match table.hit_policy {
            JdmHitPolicy::First => usize::from(!matching.is_empty()),
            JdmHitPolicy::Collect | JdmHitPolicy::Unique => matching.len(),
        };
        for (index, _) in matching.iter().take(count) {
            selected.insert(*index);
        }
        if matching.is_empty() {
            result.uncovered_count = result.uncovered_count.saturating_add(1);
            if result.uncovered.is_none() {
                result.uncovered = Some(input);
            }
        } else if matching.len() > 1 {
            result.overlaps.push(Overlap {
                input,
                selected_rows: matching
                    .iter()
                    .take(count)
                    .map(|(_, id)| id.clone())
                    .collect(),
                matching_rows: matching.into_iter().map(|(_, id)| id).collect(),
            });
        }
    }
    result.unreachable_rows = table
        .rules
        .iter()
        .enumerate()
        .filter(|(index, _)| !selected.contains(index))
        .map(|(_, row)| row.id.clone())
        .collect();
    Ok(result)
}
