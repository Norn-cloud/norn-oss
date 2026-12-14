//! VIEW-ENGINE-1: the bounded row-expression subset another engine can lower.
//!
//! Projects a typed [`CoreProgram`] onto [`RowExpr`]: literals, direct
//! `root.<column>` reads, `+ - *`, comparisons, `and`/`or`/`not`, null-coalesce
//! (`IsSome` + `If`/`Unwrap`), and `If` conditionals. Anything outside this
//! subset (division, text concatenation, link hops, parameters, folds, match
//! tables, settings, temporal/text operations, record/list constructors)
//! projects to `None`, so downstream relational engines refuse rather than guess.

use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, ScaledOp, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::row::{RowArithmetic, RowComparison, RowExpr};
use norn_ir::v2::ty::CoreType;

/// Maximum projected [`RowExpr`] tree nodes expanded from one ANF DAG so shared
/// bindings cannot blow up tree size exponentially.
const MAX_ROW_NODES: usize = 4096;

#[derive(Clone)]
enum Binding {
    Expr(RowExpr),
    /// `UnOp::IsSome(source)` preserving the tested value id and its projection.
    IsSome {
        source: ValueId,
        expr: RowExpr,
    },
}

/// Project a typed [`CoreProgram`] onto [`RowExpr`] with direct row reads
/// rooted at `root`; returns `None` when it uses anything outside the subset
/// or exceeds the expansion budget.
#[must_use]
pub fn row_expression(program: &CoreProgram, root: &str) -> Option<RowExpr> {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return None;
    }
    let mut env = BTreeMap::new();
    let mut budget = MAX_ROW_NODES;
    project_block(&program.body, root, &mut env, &mut budget)
}

fn spend(budget: &mut usize, cost: usize) -> Option<()> {
    *budget = budget.checked_sub(cost)?;
    Some(())
}

fn node_count(expr: &RowExpr) -> usize {
    match expr {
        RowExpr::Null
        | RowExpr::Bool(_)
        | RowExpr::Number(_)
        | RowExpr::Text(_)
        | RowExpr::Column(_) => 1,
        RowExpr::Not(inner) | RowExpr::Negate(inner) => 1_usize.saturating_add(node_count(inner)),
        RowExpr::Arithmetic(_, lhs, rhs)
        | RowExpr::Compare(_, lhs, rhs)
        | RowExpr::And(lhs, rhs)
        | RowExpr::Or(lhs, rhs)
        | RowExpr::Coalesce(lhs, rhs) => 1_usize
            .saturating_add(node_count(lhs))
            .saturating_add(node_count(rhs)),
        RowExpr::Conditional(cond, on_true, on_false) => 1_usize
            .saturating_add(node_count(cond))
            .saturating_add(node_count(on_true))
            .saturating_add(node_count(on_false)),
    }
}

fn expr_of(env: &BTreeMap<ValueId, Binding>, id: ValueId, budget: &mut usize) -> Option<RowExpr> {
    match env.get(&id)? {
        Binding::Expr(expr) => {
            spend(budget, node_count(expr))?;
            Some(expr.clone())
        }
        Binding::IsSome { expr, .. } => null_test(expr, RowComparison::NotEqual, budget),
    }
}

fn null_test(expr: &RowExpr, cmp: RowComparison, budget: &mut usize) -> Option<RowExpr> {
    spend(budget, node_count(expr).saturating_add(2))?;
    Some(RowExpr::Compare(
        cmp,
        Box::new(expr.clone()),
        Box::new(RowExpr::Null),
    ))
}

fn project_unary(
    fun: UnOp,
    arg: ValueId,
    env: &BTreeMap<ValueId, Binding>,
    budget: &mut usize,
) -> Option<Binding> {
    Some(match fun {
        UnOp::Not => Binding::Expr(match env.get(&arg)? {
            Binding::IsSome { expr, .. } => null_test(expr, RowComparison::Equal, budget)?,
            Binding::Expr(_) => RowExpr::Not(Box::new(expr_of(env, arg, budget)?)),
        }),
        UnOp::Neg => Binding::Expr(RowExpr::Negate(Box::new(expr_of(env, arg, budget)?))),
        UnOp::IsSome => Binding::IsSome {
            source: arg,
            expr: expr_of(env, arg, budget)?,
        },
        UnOp::Abs | UnOp::Len | UnOp::Trim => return None,
    })
}

fn project_block(
    block: &Block,
    root: &str,
    env: &mut BTreeMap<ValueId, Binding>,
    budget: &mut usize,
) -> Option<RowExpr> {
    let mut scales = BTreeMap::<ValueId, u8>::new();
    for binding in &block.lets {
        spend(budget, 1)?;
        if let CoreType::Decimal(decimal) = &binding.ty {
            scales.insert(binding.id, decimal.scale);
        } else if matches!(binding.ty, CoreType::Int(_)) {
            scales.insert(binding.id, 0);
        }
        let projected = match &binding.op {
            Op::Const { value } => Binding::Expr(project_literal(value)?),
            Op::Read { path } => {
                if path.alias != root || !path.hops.is_empty() {
                    return None;
                }
                Binding::Expr(RowExpr::Column(path.property.0.clone()))
            }
            Op::Un { fun, arg } => project_unary(*fun, *arg, env, budget)?,
            Op::ScaledBinary {
                fun: ScaledOp::Multiply,
                lhs,
                rhs,
                scale,
                ..
            } if scales.get(lhs)?.checked_add(*scales.get(rhs)?)? == *scale
                && scales.get(&binding.id) == Some(scale) =>
            {
                Binding::Expr(RowExpr::Arithmetic(
                    RowArithmetic::Multiply,
                    Box::new(expr_of(env, *lhs, budget)?),
                    Box::new(expr_of(env, *rhs, budget)?),
                ))
            }
            Op::Bin { fun, lhs, rhs } => {
                let left = Box::new(expr_of(env, *lhs, budget)?);
                let right = Box::new(expr_of(env, *rhs, budget)?);
                Binding::Expr(project_binary(*fun, &binding.ty, left, right)?)
            }
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                if let Some(Binding::IsSome { source, expr }) = env.get(cond)
                    && is_direct_unwrap(then, *source)
                {
                    let base = expr.clone();
                    spend(budget, node_count(&base))?;
                    let mut else_env = env.clone();
                    let fallback = project_block(otherwise, root, &mut else_env, budget)?;
                    Binding::Expr(RowExpr::Coalesce(Box::new(base), Box::new(fallback)))
                } else {
                    let cond_expr = Box::new(expr_of(env, *cond, budget)?);
                    let mut then_env = env.clone();
                    let then_expr = Box::new(project_block(then, root, &mut then_env, budget)?);
                    let mut else_env = env.clone();
                    let else_expr =
                        Box::new(project_block(otherwise, root, &mut else_env, budget)?);
                    Binding::Expr(RowExpr::Conditional(cond_expr, then_expr, else_expr))
                }
            }
            Op::Param { .. }
            | Op::Exists { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return None,
        };
        env.insert(binding.id, projected);
    }
    match env.get(&block.result)? {
        Binding::Expr(expr) => Some(expr.clone()),
        Binding::IsSome { expr, .. } => null_test(expr, RowComparison::NotEqual, budget),
    }
}

fn is_direct_unwrap(block: &Block, source: ValueId) -> bool {
    matches!(
        block.lets.as_slice(),
        [only] if only.id == block.result && matches!(only.op, Op::Unwrap { value } if value == source)
    )
}

fn project_literal(value: &Literal) -> Option<RowExpr> {
    Some(match value {
        Literal::None => RowExpr::Null,
        Literal::Bool(flag) => RowExpr::Bool(*flag),
        Literal::Int(number) => {
            RowExpr::Number(norn_ir::Decimal::parse_wire(&number.to_string()).ok()?)
        }
        Literal::Decimal(number) => RowExpr::Number(norn_ir::Decimal::parse_wire(&number.0).ok()?),
        Literal::Text(text) | Literal::Enum(text) | Literal::Date(text) => {
            RowExpr::Text(text.clone())
        }
    })
}

fn project_binary(
    fun: BinOp,
    result_ty: &CoreType,
    left: Box<RowExpr>,
    right: Box<RowExpr>,
) -> Option<RowExpr> {
    Some(match fun {
        BinOp::Add => {
            if matches!(result_ty, CoreType::Text { .. }) {
                return None;
            }
            RowExpr::Arithmetic(RowArithmetic::Add, left, right)
        }
        BinOp::Sub => RowExpr::Arithmetic(RowArithmetic::Subtract, left, right),
        BinOp::Mul => RowExpr::Arithmetic(RowArithmetic::Multiply, left, right),
        BinOp::Eq => RowExpr::Compare(RowComparison::Equal, left, right),
        BinOp::Ne => RowExpr::Compare(RowComparison::NotEqual, left, right),
        BinOp::Lt => RowExpr::Compare(RowComparison::Less, left, right),
        BinOp::Le => RowExpr::Compare(RowComparison::LessOrEqual, left, right),
        BinOp::Gt => RowExpr::Compare(RowComparison::Greater, left, right),
        BinOp::Ge => RowExpr::Compare(RowComparison::GreaterOrEqual, left, right),
        BinOp::And => RowExpr::And(left, right),
        BinOp::Or => RowExpr::Or(left, right),
        BinOp::TryMul | BinOp::NearestQuotients | BinOp::Min | BinOp::Max => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::row_expression;
    use crate::fixtures::{bind, id, program, read};
    use norn_ir::v2::core::{BinOp, Block, Literal, Op, UnOp};
    use norn_ir::v2::row::{RowArithmetic, RowComparison, RowExpr};
    use norn_ir::v2::ty::{CoreType, IntRange};

    #[test]
    fn projects_arithmetic_comparison_and_coalesce() {
        let int_ty = CoreType::Int(IntRange { lo: 0, hi: 100 });
        let opt_int = CoreType::Option {
            inner: Box::new(int_ty.clone()),
        };
        let qty = bind(0, opt_int, read("row", None, "qty"));
        let present = Op::Un {
            fun: UnOp::IsSome,
            arg: id(0),
        };
        let test = bind(1, CoreType::Bool, present);
        let int = |n, op| bind(n, int_ty.clone(), op);
        let constant = |v| Op::Const {
            value: Literal::Int(v),
        };
        let branch = |n, op| Block {
            lets: vec![int(n, op)],
            result: id(n),
        };
        let then = branch(3, Op::Unwrap { value: id(0) });
        let otherwise = branch(4, constant(1));
        let chosen = int(
            2,
            Op::If {
                cond: id(1),
                then,
                otherwise,
            },
        );
        let two = int(5, constant(2));
        let binary = |fun, lhs| Op::Bin {
            fun,
            lhs: id(lhs),
            rhs: id(5),
        };
        let product = int(6, binary(BinOp::Mul, 2));
        let gt = bind(7, CoreType::Bool, binary(BinOp::Gt, 6));
        let program = program(vec![qty, test, chosen, two, product, gt], 7);
        crate::check_property([("row", true), ("other", false)], |(root, expect_match)| {
            let projected = row_expression(&program, root);
            if expect_match {
                assert!(matches!(
                    projected,
                    Some(RowExpr::Compare(
                        RowComparison::Greater,
                        lhs,
                        _
                    )) if matches!(
                        lhs.as_ref(),
                        RowExpr::Arithmetic(RowArithmetic::Multiply, inner, _)
                            if matches!(inner.as_ref(), RowExpr::Coalesce(_, _))
                    )
                ));
            } else {
                assert!(projected.is_none());
            }
        });
    }
}
