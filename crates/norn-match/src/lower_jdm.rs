#![doc = " Lowers JDM decision tables with typed literal [`CoreProgram`] cells to v2"]
#![doc = " [`MatchTable`]s, so `norn-match` can prove coverage, reachability and"]
#![doc = " `unique` disjointness and compile a decision DAG."]
#![doc = ""]
#![doc = " One input column becomes one match column of the caller-supplied"]
#![doc = " [`CoreType`]; one row becomes one unguarded arm in row order. An absent"]
#![doc = " input cell is a wildcard (`_`). Present input cells are typed"]
#![doc = " [`CoreProgram`]s over `Param(0)` named `\"$\"`: `null` checks on `option`"]
#![doc = " columns, boolean equality/negation, numeric comparisons and bounded"]
#![doc = " intervals, or equality/disjunction over text/enum literals. Open numeric"]
#![doc = " bounds become the nearest unit at the column scale. Malformed present cells"]
#![doc = " and inputs without a strict field path are refused with a [`LowerError`]."]
#![doc = " A `collect` table lowers to a `collect` match table."]
#![doc = ""]
#![doc = " An arm yields the row ordinal, one literal, or a closed record of literals"]
#![doc = " for multiple distinct flat output fields. Nested paths and array-collect"]
#![doc = " destinations do not describe flat records. Slots are unique across arms;"]
#![doc = " callers embedding the table in a larger program must renumber the ids."]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::decimal::{Round, format_units, to_units, to_units_exact};
use norn_ir::jdm::{
    JdmDecisionTableContent, JdmGraph, JdmHitPolicy, JdmNode, JdmTableOutput, JdmTableRow,
};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};

#[doc = " A lowered decision table: the match table and each arm's row `_id`."]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredTable {
    #[doc = " The match table; arm `i` is row `i`."]
    pub table: MatchTable,
    #[doc = " Row `_id`s by arm position."]
    pub rows: Vec<String>,
}

#[doc = " Why a cell has no pattern."]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellReason {
    #[doc = " The cell is not one of the literal unary tests this lowering reads."]
    NotLiteral,
    #[doc = " The test does not fit the column type."]
    ColumnType,
    #[doc = " A bound is malformed, or a point is not a value at the column scale."]
    Unrepresentable,
}

#[doc = " Why a decision table has no match-table form."]
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LowerError {
    #[doc = " A blank, reserved or repeated input id."]
    InvalidInput {
        #[doc = " Column identifier."]
        id: String,
    },
    #[doc = " A cell outside the declared columns would otherwise be silently dropped."]
    UnknownColumn {
        #[doc = " Row identifier."]
        row: String,
        #[doc = " Undeclared key."]
        column: String,
    },
    #[doc = " A record needs distinct, nonempty ids and flat scalar fields."]
    InvalidOutput {
        #[doc = " Column identifier."]
        id: String,
        #[doc = " Declared destination."]
        field: String,
    },
    #[doc = " One column type per input is required."]
    ColumnCount {
        #[doc = " Table inputs."]
        inputs: usize,
        #[doc = " Column types given."]
        columns: usize,
    },
    #[doc = " The selector is missing or is not a direct field path."]
    ExpressionColumn {
        #[doc = " The input id."]
        input: String,
    },
    #[doc = " No column type is given for the input's field path."]
    MissingColumnType {
        #[doc = " The input id."]
        input: String,
    },
    #[doc = " The cell has no pattern."]
    UnsupportedCell {
        #[doc = " The row `_id`."]
        row: String,
        #[doc = " The input id."]
        input: String,
        #[doc = " The cell summary."]
        cell: String,
        #[doc = " Why it has no pattern."]
        reason: CellReason,
    },
    #[doc = " The row count exceeds the arm id space."]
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

#[doc = " Lower `content` with one column type per input, in input order."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`LowerError`] for a column count mismatch, ambiguous outputs, or a cell"]
#[doc = " outside the typed literal pattern grammar."]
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
            let pat = match row.cells.get(&input.id) {
                None => Pat::Wild,
                Some(program) => {
                    lower_cell(program, ty).map_err(|reason| LowerError::UnsupportedCell {
                        row: row.id.clone(),
                        input: input.id.clone(),
                        cell: summarize_program(program),
                        reason,
                    })?
                }
            };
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

#[doc = " Lower every decision table node of `graph`, typing each input by its"]
#[doc = " field path in `types`. Results are keyed by node id in graph order."]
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

fn summarize_program(program: &CoreProgram) -> String {
    format!("{program:?}")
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

#[doc = " Allocate one slot per literal and a final record slot for multi-output rows."]
fn row_body(row: &JdmTableRow, outputs: &[JdmTableOutput], slot: u32) -> Result<Block, LowerError> {
    let literal = |output: &JdmTableOutput, id| {
        let Some(program) = row.cells.get(&output.id) else {
            return Err(LowerError::UnsupportedCell {
                row: row.id.clone(),
                input: output.id.clone(),
                cell: String::new(),
                reason: CellReason::NotLiteral,
            });
        };
        let (ty, value) = output_literal(program).ok_or_else(|| LowerError::UnsupportedCell {
            row: row.id.clone(),
            input: output.id.clone(),
            cell: summarize_program(program),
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

#[doc = " Check the source coefficient before rounding an endpoint onto a column"]
#[doc = " grid. Otherwise an out-of-range literal can become a plausible bound."]
fn literal_scale(text: &str) -> Option<u8> {
    if !norn_ir::Decimal::is_wire_decimal(text) {
        return None;
    }
    let digits = text.split_once('.').map_or(0, |(_, frac)| frac.len());
    let scale = u8::try_from(digits).ok()?;
    DecimalTy::fits_exact(to_units(text, scale, Round::Floor)?, scale).then_some(scale)
}

#[doc = " The exact type and value of a literal output cell [`CoreProgram`]."]
fn output_literal(program: &CoreProgram) -> Option<(CoreType, Literal)> {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return None;
    }
    let [only] = program.body.lets.as_slice() else {
        return None;
    };
    if only.id != program.body.result {
        return None;
    }
    let Op::Const { value } = &only.op else {
        return None;
    };
    match value {
        Literal::Bool(flag) => Some((CoreType::Bool, Literal::Bool(*flag))),
        Literal::Text(text) => {
            let max_bytes = u32::try_from(text.len()).ok()?;
            Some((CoreType::Text { max_bytes }, Literal::Text(text.clone())))
        }
        Literal::Enum(variant) => Some((
            CoreType::Enum {
                values: BTreeSet::from([variant.clone()]),
            },
            Literal::Enum(variant.clone()),
        )),
        Literal::Int(int) => Some((
            CoreType::Int(IntRange { lo: *int, hi: *int }),
            Literal::Int(*int),
        )),
        Literal::Decimal(literal) => {
            let scale = literal_scale(literal.as_str())?;
            if scale == 0
                && let Ok(int) = literal.as_str().parse::<i64>()
            {
                return Some((
                    CoreType::Int(IntRange { lo: int, hi: int }),
                    Literal::Int(int),
                ));
            }
            if scale > 0 {
                let ty = DecimalTy {
                    scale,
                    lo: literal.clone(),
                    hi: literal.clone(),
                    rounding: None,
                };
                return Some((
                    CoreType::Decimal(Box::new(ty)),
                    Literal::Decimal(literal.clone()),
                ));
            }
            None
        }
        Literal::Date(_) | Literal::None => None,
    }
}

#[doc = " Only dotted names have a stable field identity in the column type map."]
#[doc = " Expressions, shared subjects and callback references require evaluation."]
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

fn column_supported(ty: &CoreType) -> bool {
    match ty {
        CoreType::Option { inner } => column_supported(inner),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Enum { .. }
        | CoreType::Text { .. } => true,
        CoreType::Currency
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

fn param_matches_column(param: &CoreType, column: &CoreType) -> bool {
    match (param, column) {
        (CoreType::Option { inner: p }, CoreType::Option { inner: c }) => {
            param_matches_column(p, c)
        }
        (CoreType::Bool, CoreType::Bool)
        | (CoreType::Int(_), CoreType::Int(_))
        | (CoreType::Enum { .. }, CoreType::Enum { .. })
        | (CoreType::Text { .. }, CoreType::Text { .. }) => true,
        (CoreType::Decimal(p), CoreType::Decimal(c)) => p.scale == c.scale,
        (CoreType::Quantity(p), CoreType::Quantity(c)) => {
            p.amount.scale == c.amount.scale && p.unit == c.unit
        }
        (
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt,
            _,
        ) => false,
    }
}

#[doc = " Structural SSA view of a pure unary-test [`Block`]."]
#[derive(Clone)]
struct Scope<'a> {
    bindings: BTreeMap<ValueId, &'a Let>,
}

impl<'a> Scope<'a> {
    fn extend(&self, block: &'a Block) -> Result<Self, CellReason> {
        let mut bindings = self.bindings.clone();
        for binding in &block.lets {
            if !allowed_op(&binding.op) {
                return Err(CellReason::NotLiteral);
            }
            if bindings.insert(binding.id, binding).is_some() {
                return Err(CellReason::NotLiteral);
            }
        }
        if !bindings.contains_key(&block.result) {
            return Err(CellReason::NotLiteral);
        }
        Ok(Self { bindings })
    }

    fn get(&self, id: ValueId) -> Result<&'a Let, CellReason> {
        self.bindings
            .get(&id)
            .copied()
            .ok_or(CellReason::NotLiteral)
    }

    fn is_subject(&self, id: ValueId, unwrap_option: bool) -> bool {
        let Ok(binding) = self.get(id) else {
            return false;
        };
        if unwrap_option {
            matches!(&binding.op, Op::Unwrap { value } if self.is_param_zero(*value))
        } else {
            self.is_param_zero(id)
        }
    }

    fn is_param_zero(&self, id: ValueId) -> bool {
        matches!(
            self.get(id).map(|binding| &binding.op),
            Ok(Op::Param { param }) if *param == ParamId::from_raw(0)
        )
    }

    fn is_some_subject(&self, id: ValueId) -> bool {
        matches!(
            self.get(id).map(|binding| &binding.op),
            Ok(Op::Un { fun: UnOp::IsSome, arg }) if self.is_param_zero(*arg)
        )
    }

    fn const_bool(&self, block: &'a Block) -> Option<bool> {
        let scope = self.extend(block).ok()?;
        if let Op::Const {
            value: Literal::Bool(flag),
        } = scope.get(block.result).ok()?.op
        {
            Some(flag)
        } else {
            None
        }
    }
}

fn allowed_op(op: &Op) -> bool {
    matches!(
        op,
        Op::Const { .. }
            | Op::Param { .. }
            | Op::Un {
                fun: UnOp::Not | UnOp::IsSome,
                ..
            }
            | Op::Bin {
                fun: BinOp::Eq
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or,
                ..
            }
            | Op::If { .. }
            | Op::Unwrap { .. }
    )
}

fn lower_cell(program: &CoreProgram, ty: &CoreType) -> Result<Pat, CellReason> {
    if !column_supported(ty) {
        return Err(CellReason::ColumnType);
    }
    if !program.tables.is_empty() || program.params.len() != 1 {
        return Err(CellReason::NotLiteral);
    }
    let Some(param) = program.params.get(ParamId::from_raw(0)) else {
        return Err(CellReason::NotLiteral);
    };
    if param.name != "$" {
        return Err(CellReason::NotLiteral);
    }
    if !param_matches_column(&param.ty, ty) {
        return Err(CellReason::ColumnType);
    }
    let root = Scope {
        bindings: BTreeMap::new(),
    };
    let scope = root.extend(&program.body)?;
    lower_expr(&scope, program.body.result, ty, false)
}

fn lower_expr(
    scope: &Scope<'_>,
    id: ValueId,
    ty: &CoreType,
    unwrap_option: bool,
) -> Result<Pat, CellReason> {
    match ty {
        CoreType::Option { inner } => {
            if unwrap_option {
                return Err(CellReason::ColumnType);
            }
            lower_option(scope, id, inner)
        }
        CoreType::Bool => lower_bool(scope, id, unwrap_option),
        CoreType::Int(range) => {
            let (lo, hi) = lower_numeric(
                scope,
                id,
                0,
                (i128::from(range.lo), i128::from(range.hi)),
                unwrap_option,
            )?;
            let narrow =
                |units: i128| i64::try_from(units).map_err(|_wide| CellReason::Unrepresentable);
            Ok(Pat::IntRange(IntRange {
                lo: narrow(lo)?,
                hi: narrow(hi)?,
            }))
        }
        CoreType::Decimal(decimal) => decimal_cell(scope, id, decimal, unwrap_option),
        CoreType::Quantity(quantity) => decimal_cell(scope, id, &quantity.amount, unwrap_option),
        CoreType::Enum { .. } => {
            let mut values = BTreeSet::new();
            collect_strings(scope, id, unwrap_option, &mut values)?;
            Ok(Pat::EnumIn { values })
        }
        CoreType::Text { .. } => {
            let mut values = BTreeSet::new();
            collect_strings(scope, id, unwrap_option, &mut values)?;
            Ok(Pat::TextIn { values })
        }
        CoreType::Currency
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err(CellReason::ColumnType),
    }
}

fn lower_option(scope: &Scope<'_>, id: ValueId, inner: &CoreType) -> Result<Pat, CellReason> {
    let op = &scope.get(id)?.op;
    if let Op::Un {
        fun: UnOp::Not,
        arg,
    } = op
        && scope.is_some_subject(*arg)
    {
        return Ok(Pat::None);
    }
    if let Op::Bin {
        fun: BinOp::Eq,
        lhs,
        rhs,
    } = op
        && ((scope.is_param_zero(*lhs)
            && matches!(
                scope.get(*rhs)?.op,
                Op::Const {
                    value: Literal::None
                }
            ))
            || (scope.is_param_zero(*rhs)
                && matches!(
                    scope.get(*lhs)?.op,
                    Op::Const {
                        value: Literal::None
                    }
                )))
    {
        return Ok(Pat::None);
    }
    if let Op::If {
        cond,
        then,
        otherwise,
    } = op
        && scope.is_some_subject(*cond)
        && scope.const_bool(otherwise) == Some(false)
    {
        let then_scope = scope.extend(then)?;
        let pat = lower_expr(&then_scope, then.result, inner, true)?;
        return Ok(Pat::Some {
            inner: Box::new(pat),
        });
    }
    if let Op::Bin {
        fun: BinOp::And,
        lhs,
        rhs,
    } = op
    {
        if scope.is_some_subject(*lhs) {
            let pat = lower_expr(scope, *rhs, inner, true)?;
            return Ok(Pat::Some {
                inner: Box::new(pat),
            });
        }
        if scope.is_some_subject(*rhs) {
            let pat = lower_expr(scope, *lhs, inner, true)?;
            return Ok(Pat::Some {
                inner: Box::new(pat),
            });
        }
    }
    Err(CellReason::NotLiteral)
}

fn lower_bool(scope: &Scope<'_>, id: ValueId, unwrap_option: bool) -> Result<Pat, CellReason> {
    if scope.is_subject(id, unwrap_option) {
        return Ok(Pat::Bool { value: true });
    }
    let op = &scope.get(id)?.op;
    if let Op::Un {
        fun: UnOp::Not,
        arg,
    } = op
        && scope.is_subject(*arg, unwrap_option)
    {
        return Ok(Pat::Bool { value: false });
    }
    if let Op::Bin {
        fun: BinOp::Eq,
        lhs,
        rhs,
    } = op
    {
        if scope.is_subject(*lhs, unwrap_option)
            && let Op::Const {
                value: Literal::Bool(value),
            } = &scope.get(*rhs)?.op
        {
            return Ok(Pat::Bool { value: *value });
        }
        if scope.is_subject(*rhs, unwrap_option)
            && let Op::Const {
                value: Literal::Bool(value),
            } = &scope.get(*lhs)?.op
        {
            return Ok(Pat::Bool { value: *value });
        }
    }
    Err(CellReason::NotLiteral)
}

fn decimal_cell(
    scope: &Scope<'_>,
    id: ValueId,
    ty: &DecimalTy,
    unwrap_option: bool,
) -> Result<Pat, CellReason> {
    let column = to_units(ty.lo.as_str(), ty.scale, Round::Ceil)
        .zip(to_units(ty.hi.as_str(), ty.scale, Round::Floor))
        .ok_or(CellReason::Unrepresentable)?;
    let (lo, hi) = lower_numeric(scope, id, ty.scale, column, unwrap_option)?;
    Ok(Pat::DecInterval {
        scale: ty.scale,
        lo: format_units(lo, ty.scale),
        hi: format_units(hi, ty.scale),
    })
}

fn numeric_literal(scope: &Scope<'_>, id: ValueId) -> Option<String> {
    let Op::Const { value } = &scope.get(id).ok()?.op else {
        return None;
    };
    match value {
        Literal::Int(int) => Some(int.to_string()),
        Literal::Decimal(dec) => Some(dec.as_str().to_owned()),
        Literal::Bool(_)
        | Literal::Text(_)
        | Literal::Enum(_)
        | Literal::Date(_)
        | Literal::None => None,
    }
}

fn flip_cmp(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Eq => Some(BinOp::Eq),
        BinOp::Lt => Some(BinOp::Gt),
        BinOp::Le => Some(BinOp::Ge),
        BinOp::Gt => Some(BinOp::Lt),
        BinOp::Ge => Some(BinOp::Le),
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::Ne
        | BinOp::And
        | BinOp::Or => None,
    }
}

fn lower_numeric(
    scope: &Scope<'_>,
    id: ValueId,
    scale: u8,
    column: (i128, i128),
    unwrap_option: bool,
) -> Result<(i128, i128), CellReason> {
    let units = |text: &str, round| {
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
    let op = &scope.get(id)?.op;
    if let Op::Bin {
        fun: BinOp::And,
        lhs,
        rhs,
    } = op
    {
        let (l_lo, l_hi) = lower_numeric(scope, *lhs, scale, column, unwrap_option)?;
        let (r_lo, r_hi) = lower_numeric(scope, *rhs, scale, column, unwrap_option)?;
        return Ok((l_lo.max(r_lo), l_hi.min(r_hi)));
    }
    if let Op::If {
        cond,
        then,
        otherwise,
    } = op
        && scope.const_bool(otherwise) == Some(false)
    {
        let (l_lo, l_hi) = lower_numeric(scope, *cond, scale, column, unwrap_option)?;
        let then_scope = scope.extend(then)?;
        let (r_lo, r_hi) = lower_numeric(&then_scope, then.result, scale, column, unwrap_option)?;
        return Ok((l_lo.max(r_lo), l_hi.min(r_hi)));
    }
    let Op::Bin { fun, lhs, rhs } = op else {
        return Err(CellReason::NotLiteral);
    };
    let (cmp, text) = if scope.is_subject(*lhs, unwrap_option) {
        (
            *fun,
            numeric_literal(scope, *rhs).ok_or(CellReason::NotLiteral)?,
        )
    } else if scope.is_subject(*rhs, unwrap_option) {
        let flipped = flip_cmp(*fun).ok_or(CellReason::NotLiteral)?;
        (
            flipped,
            numeric_literal(scope, *lhs).ok_or(CellReason::NotLiteral)?,
        )
    } else {
        return Err(CellReason::NotLiteral);
    };
    match cmp {
        BinOp::Ge => Ok((units(&text, Round::Ceil)?, column.1)),
        BinOp::Le => Ok((column.0, units(&text, Round::Floor)?)),
        BinOp::Gt => Ok((above(&text)?, column.1)),
        BinOp::Lt => Ok((column.0, below(&text)?)),
        BinOp::Eq => {
            literal_scale(&text).ok_or(CellReason::Unrepresentable)?;
            let exact = to_units_exact(&text, scale).ok_or(CellReason::Unrepresentable)?;
            Ok((exact, exact))
        }
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Min
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Max
        | BinOp::Ne
        | BinOp::And
        | BinOp::Or => Err(CellReason::NotLiteral),
    }
}

fn string_literal(scope: &Scope<'_>, id: ValueId) -> Option<String> {
    let Op::Const { value } = &scope.get(id).ok()?.op else {
        return None;
    };
    match value {
        Literal::Text(text) | Literal::Enum(text) => Some(text.clone()),
        Literal::Bool(_)
        | Literal::Int(_)
        | Literal::Decimal(_)
        | Literal::Date(_)
        | Literal::None => None,
    }
}

fn collect_strings(
    scope: &Scope<'_>,
    id: ValueId,
    unwrap_option: bool,
    out: &mut BTreeSet<String>,
) -> Result<(), CellReason> {
    let op = &scope.get(id)?.op;
    if let Op::Bin {
        fun: BinOp::Or,
        lhs,
        rhs,
    } = op
    {
        collect_strings(scope, *lhs, unwrap_option, out)?;
        return collect_strings(scope, *rhs, unwrap_option, out);
    }
    if let Op::If {
        cond,
        then,
        otherwise,
    } = op
        && scope.const_bool(then) == Some(true)
    {
        collect_strings(scope, *cond, unwrap_option, out)?;
        let else_scope = scope.extend(otherwise)?;
        return collect_strings(&else_scope, otherwise.result, unwrap_option, out);
    }
    if let Op::Bin {
        fun: BinOp::Eq,
        lhs,
        rhs,
    } = op
    {
        let text = if scope.is_subject(*lhs, unwrap_option) {
            string_literal(scope, *rhs)
        } else if scope.is_subject(*rhs, unwrap_option) {
            string_literal(scope, *lhs)
        } else {
            None
        }
        .ok_or(CellReason::NotLiteral)?;
        out.insert(text);
        return Ok(());
    }
    Err(CellReason::NotLiteral)
}
