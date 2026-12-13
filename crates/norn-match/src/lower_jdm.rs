//! Lowers JDM decision tables with literal unary-test cells to v2
//! [`MatchTable`]s, so `norn-match` can prove coverage, reachability and
//! `unique` disjointness and compile a decision DAG.
//!
//! One input column becomes one match column of the caller-supplied
//! [`CoreType`]; one row becomes one unguarded arm in row order. A cell is
//! empty (`_`), `null` (an `option` column), `true`/`false`, a number,
//! a comparison (`<`, `<=`, `>`, `>=`, `==` a number), an interval
//! (`[a..b]`, `(a..b)`, `[a..b)`, `(a..b]`), or a comma-separated list of
//! quoted strings (`enum` and `text` columns). Open numeric bounds become the
//! nearest unit at the column scale. Anything else and an input without a
//! field path are refused with a [`LowerError`]. A `collect` table lowers to
//! a `collect` match table.
//!
//! An arm yields the row ordinal, one literal, or a closed record of literals
//! for multiple distinct flat output fields. Nested paths and array-collect
//! destinations do not describe flat records. Slots are unique across arms;
//! callers embedding the table in a larger program must renumber the ids.

use std::collections::{BTreeMap, BTreeSet};

use crate::decimal::{Round, format_units, to_units, to_units_exact};
use norn_ir::jdm::{
    JdmDecisionTableContent, JdmGraph, JdmHitPolicy, JdmNode, JdmTableOutput, JdmTableRow,
};
use norn_ir::v2::core::{Block, Let, Literal, Op};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{DecimalLiteral, ZenExpression};
use std::fmt;

/// A lowered decision table: the match table and each arm's row `_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredTable {
    /// The match table; arm `i` is row `i`.
    pub table: MatchTable,
    /// Row `_id`s by arm position.
    pub rows: Vec<String>,
}

/// Why a cell has no pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellReason {
    /// The cell is not one of the literal unary tests this lowering reads.
    NotLiteral,
    /// The test does not fit the column type.
    ColumnType,
    /// A bound is malformed, or a point is not a value at the column scale.
    Unrepresentable,
}

/// Why a decision table has no match-table form.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LowerError {
    /// A blank, reserved or repeated input id.
    InvalidInput {
        /// Column identifier.
        id: String,
    },
    /// A cell outside the declared columns would otherwise be silently dropped.
    UnknownColumn {
        /// Row identifier.
        row: String,
        /// Undeclared key.
        column: String,
    },
    /// A record needs distinct, nonempty ids and flat scalar fields.
    InvalidOutput {
        /// Column identifier.
        id: String,
        /// Declared destination.
        field: String,
    },
    /// One column type per input is required.
    ColumnCount {
        /// Table inputs.
        inputs: usize,
        /// Column types given.
        columns: usize,
    },
    /// The selector is missing or is not a direct field path.
    ExpressionColumn {
        /// The input id.
        input: String,
    },
    /// No column type is given for the input's field path.
    MissingColumnType {
        /// The input id.
        input: String,
    },
    /// The cell has no pattern.
    UnsupportedCell {
        /// The row `_id`.
        row: String,
        /// The input id.
        input: String,
        /// The cell source.
        cell: String,
        /// Why it has no pattern.
        reason: CellReason,
    },
    /// The row count exceeds the arm id space.
    TooManyRows,
}

impl fmt::Display for CellReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotLiteral => "not a literal unary test",
            Self::ColumnType => "does not fit the column type",
            Self::Unrepresentable => "not a value of the column",
        })
    }
}

impl std::error::Error for CellReason {}

impl fmt::Display for LowerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput { id } => write!(f, "invalid or repeated input id `{id}`"),
            Self::UnknownColumn { row, column } => {
                write!(f, "row `{row}` names undeclared column `{column}`")
            }
            Self::InvalidOutput { id, field } => write!(
                f,
                "output `{id}` at `{field}` needs a unique id and flat scalar field"
            ),
            Self::ColumnCount { inputs, columns } => {
                write!(f, "{inputs} inputs but {columns} column types")
            }
            Self::ExpressionColumn { input } => write!(f, "input `{input}` has no field path"),
            Self::MissingColumnType { input } => {
                write!(f, "input `{input}` field has no column type")
            }
            Self::UnsupportedCell {
                row,
                input,
                cell,
                reason,
            } => write!(f, "row `{row}` column `{input}`: cell `{cell}` {reason}"),
            Self::TooManyRows => f.write_str("too many rows"),
        }
    }
}

impl std::error::Error for LowerError {}

/// Lower `content` with one column type per input, in input order.
///
/// # Errors
///
/// [`LowerError`] for a column count mismatch, ambiguous outputs, or a cell
/// outside the literal grammar.
pub fn lower_decision_table(
    content: &JdmDecisionTableContent,
    columns: &[CoreType],
) -> Result<LoweredTable, LowerError> {
    let hit_policy = match content.hit_policy {
        JdmHitPolicy::First => HitPolicyV3::First,
        JdmHitPolicy::Unique => HitPolicyV3::Unique,
        JdmHitPolicy::Collect => HitPolicyV3::Collect,
    };
    let mut ids = BTreeSet::new();
    for input in &content.inputs {
        if JdmDecisionTableContent::reserved_column(&input.id) || !ids.insert(input.id.as_str()) {
            return Err(LowerError::InvalidInput {
                id: input.id.clone(),
            });
        }
    }
    let mut fields = BTreeSet::new();
    for output in &content.outputs {
        let field = output.field.trim();
        if JdmDecisionTableContent::reserved_column(&output.id)
            || !ids.insert(output.id.as_str())
            || (content.outputs.len() > 1 && (!field_segment(field) || !fields.insert(field)))
        {
            return Err(LowerError::InvalidOutput {
                id: output.id.clone(),
                field: output.field.clone(),
            });
        }
    }
    if content.inputs.len() != columns.len() {
        return Err(LowerError::ColumnCount {
            inputs: content.inputs.len(),
            columns: columns.len(),
        });
    }
    for input in &content.inputs {
        let _ = input_field(&input.id, input.field.as_deref())?;
    }
    for row in &content.rules {
        validate_keys(row, &ids)?;
    }
    let mut arms = IdxVec::new();
    let mut rows = Vec::with_capacity(content.rules.len());
    for (at, row) in content.rules.iter().enumerate() {
        let mut pats = Vec::with_capacity(columns.len());
        for (input, ty) in content.inputs.iter().zip(columns) {
            let cell = row.cells.get(&input.id).map_or("", ZenExpression::as_str);
            let pat =
                lower_cell(cell.trim(), ty).map_err(|reason| LowerError::UnsupportedCell {
                    row: row.id.clone(),
                    input: input.id.clone(),
                    cell: cell.to_owned(),
                    reason,
                })?;
            pats.push(pat);
        }
        let slot = u32::try_from(at).map_err(|_overflow| LowerError::TooManyRows)?;
        let body = row_body(row, &content.outputs, slot)?;
        arms.push(Arm {
            pats,
            guard: None,
            body,
        })
        .map_err(|_overflow| LowerError::TooManyRows)?;
        rows.push(row.id.clone());
    }
    Ok(LoweredTable {
        table: MatchTable {
            hit_policy,
            columns: columns.to_vec(),
            arms,
        },
        rows,
    })
}

/// Lower every decision table node of `graph`, typing each input by its
/// field path in `types`. Results are keyed by node id in graph order.
#[must_use]
pub fn lower_graph(
    graph: &JdmGraph,
    types: &BTreeMap<String, CoreType>,
) -> Vec<(String, Result<LoweredTable, LowerError>)> {
    graph
        .nodes
        .iter()
        .filter_map(|node| {
            let JdmNode::DecisionTableNode { id, content, .. } = node else {
                return None;
            };
            let columns = content
                .inputs
                .iter()
                .map(|input| {
                    let field = input_field(&input.id, input.field.as_deref())?;
                    types
                        .get(field)
                        .cloned()
                        .ok_or_else(|| LowerError::MissingColumnType {
                            input: input.id.clone(),
                        })
                })
                .collect::<Result<Vec<CoreType>, LowerError>>();
            Some((
                id.clone(),
                columns.and_then(|columns| lower_decision_table(content, &columns)),
            ))
        })
        .collect()
}

fn validate_keys(row: &JdmTableRow, ids: &BTreeSet<&str>) -> Result<(), LowerError> {
    if let Some(column) = row.cells.keys().find(|key| !ids.contains(key.as_str())) {
        return Err(LowerError::UnknownColumn {
            row: row.id.clone(),
            column: column.clone(),
        });
    }
    Ok(())
}

/// Allocate one slot per literal and a final record slot for multi-output rows.
fn row_body(row: &JdmTableRow, outputs: &[JdmTableOutput], slot: u32) -> Result<Block, LowerError> {
    let literal = |output: &JdmTableOutput, id| {
        let cell = row.cells.get(&output.id).map_or("", ZenExpression::as_str);
        let (ty, value) =
            output_literal(cell.trim()).ok_or_else(|| LowerError::UnsupportedCell {
                row: row.id.clone(),
                input: output.id.clone(),
                cell: cell.to_owned(),
                reason: CellReason::NotLiteral,
            })?;
        Ok::<_, LowerError>(Let {
            id,
            ty,
            op: Op::Const { value },
        })
    };
    let mut lets = Vec::new();
    let id = ValueId::from_raw(slot);
    let result = match outputs {
        [] => {
            let ordinal = i64::from(slot);
            Let {
                id,
                ty: CoreType::Int(IntRange {
                    lo: ordinal,
                    hi: ordinal,
                }),
                op: Op::Const {
                    value: Literal::Int(ordinal),
                },
            }
        }
        [only] => literal(only, id)?,
        many => {
            let width = u32::try_from(many.len())
                .ok()
                .and_then(|n| n.checked_add(1))
                .ok_or(LowerError::TooManyRows)?;
            let mut next = slot.checked_mul(width).ok_or(LowerError::TooManyRows)?;
            let mut members = BTreeMap::new();
            let mut fields = BTreeMap::new();
            for output in many {
                let binding = literal(output, ValueId::from_raw(next))?;
                next = next.checked_add(1).ok_or(LowerError::TooManyRows)?;
                let name = output.field.trim();
                members.insert(name.to_owned(), binding.ty.clone());
                fields.insert(name.to_owned(), binding.id);
                lets.push(binding);
            }
            Let {
                id: ValueId::from_raw(next),
                ty: CoreType::Record { members },
                op: Op::Record { fields },
            }
        }
    };
    let result_id = result.id;
    lets.push(result);
    Ok(Block {
        lets,
        result: result_id,
    })
}

/// Check the source coefficient before rounding an endpoint onto a column
/// grid. Otherwise an out-of-range literal can become a plausible bound.
fn literal_scale(text: &str) -> Option<u8> {
    if !norn_ir::Decimal::is_wire_decimal(text) {
        return None;
    }
    let digits = text.split_once('.').map_or(0, |(_, frac)| frac.len());
    let scale = u8::try_from(digits).ok()?;
    DecimalTy::fits_exact(to_units(text, scale, Round::Floor)?, scale).then_some(scale)
}

/// The exact type and value of a literal output cell.
fn output_literal(cell: &str) -> Option<(CoreType, Literal)> {
    if cell == "true" || cell == "false" {
        return Some((CoreType::Bool, Literal::Bool(cell == "true")));
    }
    if let Some((text, "")) = quoted(cell) {
        let max_bytes = u32::try_from(text.len()).ok()?;
        return Some((CoreType::Text { max_bytes }, Literal::Text(text.to_owned())));
    }
    let scale = literal_scale(cell)?;
    if let Ok(int) = cell.parse::<i64>() {
        let range = IntRange { lo: int, hi: int };
        return Some((CoreType::Int(range), Literal::Int(int)));
    }
    if scale > 0 {
        let literal = DecimalLiteral(cell.to_owned());
        let ty = DecimalTy {
            scale,
            lo: literal.clone(),
            hi: literal.clone(),
            rounding: None,
        };
        return Some((CoreType::Decimal(Box::new(ty)), Literal::Decimal(literal)));
    }
    None
}

/// Only dotted names have a stable field identity in the column type map.
/// Expressions, shared subjects and callback references require evaluation.
fn field_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    !matches!(
        segment,
        "and" | "or" | "in" | "not" | "true" | "false" | "null"
    ) && bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn input_field<'a>(id: &str, field: Option<&'a str>) -> Result<&'a str, LowerError> {
    field
        .map(str::trim)
        .filter(|field| field.split('.').all(field_segment))
        .ok_or_else(|| LowerError::ExpressionColumn {
            input: id.to_owned(),
        })
}

fn lower_cell(cell: &str, ty: &CoreType) -> Result<Pat, CellReason> {
    if cell.is_empty() {
        return Ok(Pat::Wild);
    }
    match ty {
        CoreType::Option { .. } if cell == "null" => Ok(Pat::None),
        CoreType::Option { inner } => Ok(Pat::Some {
            inner: Box::new(lower_cell(cell, inner)?),
        }),
        CoreType::Bool => match cell {
            "true" => Ok(Pat::Bool { value: true }),
            "false" => Ok(Pat::Bool { value: false }),
            _ => Err(CellReason::NotLiteral),
        },
        CoreType::Int(range) => {
            let (lo, hi) = numeric(cell, 0, (i128::from(range.lo), i128::from(range.hi)))?;
            let narrow =
                |units: i128| i64::try_from(units).map_err(|_wide| CellReason::Unrepresentable);
            Ok(Pat::IntRange(IntRange {
                lo: narrow(lo)?,
                hi: narrow(hi)?,
            }))
        }
        CoreType::Decimal(decimal) => decimal_cell(cell, decimal),
        CoreType::Quantity(quantity) => decimal_cell(cell, &quantity.amount),
        CoreType::Enum { .. } => strings(cell).map(|values| Pat::EnumIn { values }),
        CoreType::Text { .. } => strings(cell).map(|values| Pat::TextIn { values }),
        CoreType::Currency
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err(CellReason::ColumnType),
    }
}

fn decimal_cell(cell: &str, ty: &DecimalTy) -> Result<Pat, CellReason> {
    let column = to_units(ty.lo.as_str(), ty.scale, Round::Ceil)
        .zip(to_units(ty.hi.as_str(), ty.scale, Round::Floor))
        .ok_or(CellReason::Unrepresentable)?;
    let (lo, hi) = numeric(cell, ty.scale, column)?;
    Ok(Pat::DecInterval {
        scale: ty.scale,
        lo: format_units(lo, ty.scale),
        hi: format_units(hi, ty.scale),
    })
}

/// The inclusive unit bounds of a numeric cell at `scale`, with the column's
/// own bounds for an open side.
fn numeric(cell: &str, scale: u8, column: (i128, i128)) -> Result<(i128, i128), CellReason> {
    let units = |text: &str, round| {
        let text = text.trim();
        literal_scale(text).ok_or(CellReason::Unrepresentable)?;
        to_units(text, scale, round).ok_or(CellReason::Unrepresentable)
    };
    let above = |text: &str| {
        units(text, Round::Floor)?
            .checked_add(1)
            .ok_or(CellReason::Unrepresentable)
    };
    let below = |text: &str| {
        units(text, Round::Ceil)?
            .checked_sub(1)
            .ok_or(CellReason::Unrepresentable)
    };
    if let Some(inner) = cell.strip_prefix(['[', '(']) {
        let inner = inner
            .strip_suffix([']', ')'])
            .ok_or(CellReason::NotLiteral)?;
        let (from, to) = inner.split_once("..").ok_or(CellReason::NotLiteral)?;
        let lo = if cell.starts_with('[') {
            units(from, Round::Ceil)?
        } else {
            above(from)?
        };
        let hi = if cell.ends_with(']') {
            units(to, Round::Floor)?
        } else {
            below(to)?
        };
        return Ok((lo, hi));
    }
    if let Some(rest) = cell.strip_prefix(">=") {
        return Ok((units(rest, Round::Ceil)?, column.1));
    }
    if let Some(rest) = cell.strip_prefix("<=") {
        return Ok((column.0, units(rest, Round::Floor)?));
    }
    if let Some(rest) = cell.strip_prefix('>') {
        return Ok((above(rest)?, column.1));
    }
    if let Some(rest) = cell.strip_prefix('<') {
        return Ok((column.0, below(rest)?));
    }
    let point = cell.strip_prefix("==").unwrap_or(cell).trim();
    literal_scale(point).ok_or(CellReason::Unrepresentable)?;
    let exact = to_units_exact(point, scale).ok_or(CellReason::Unrepresentable)?;
    Ok((exact, exact))
}

/// Read exactly one quoted literal, leaving any list separator to the caller.
fn quoted(cell: &str) -> Option<(&str, &str)> {
    let quote = cell.chars().next().filter(|&c| matches!(c, '"' | '\''))?;
    let (text, rest) = cell.strip_prefix(quote)?.split_once(quote)?;
    (!text.contains('\\')).then_some((text, rest.trim_start()))
}

/// Input sets may repeat a member. An output never passes through this set.
fn strings(mut cell: &str) -> Result<BTreeSet<String>, CellReason> {
    let mut out = BTreeSet::new();
    loop {
        let (text, rest) = quoted(cell).ok_or(CellReason::NotLiteral)?;
        out.insert(text.to_owned());
        if rest.is_empty() {
            return Ok(out);
        }
        cell = rest
            .strip_prefix(',')
            .ok_or(CellReason::NotLiteral)?
            .trim_start();
    }
}
