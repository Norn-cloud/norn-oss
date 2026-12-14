//! Exact `Op::Tally` lowering for law sum comparisons and filtered counts.

use norn_ir::v2::core::{BinOp, Op, TallyFilter, TallyMeasure};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::row::RowComparison;
use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::Value;

use super::expr::{BinderId, CallFn, ClosureFn, CompareOp, Expr, ExprError};
use super::law_core::{LawLowerer, Lowered};
use super::law_core_ty::{join_core_types, numeric_info, retype_in, sum_accumulator_shape};

/// An item filter `#.field cmp rhs` whose `rhs` is a literal, so hoisting it out
/// of the per-item scope cannot trap or change which items are admitted.
#[derive(Clone, Copy)]
struct FilterShape<'e> {
    field: &'e str,
    cmp: CompareOp,
    rhs: &'e Expr,
}

/// `sum(list)`, `sum(map(list, #.field))`, or
/// `sum(map(list, filter ? #.field : 0))` in exact-total form, keeping the
/// written map body for the fold fallback.
struct SumShape<'e> {
    list: &'e Expr,
    mapped: Option<(BinderId, &'e Expr)>,
    filter: Option<FilterShape<'e>>,
    field: Option<&'e str>,
}

/// Lowering state before tally-only leaf bindings (exact zero, filter literal).
type Mark = (usize, u32);

impl LawLowerer<'_> {
    /// Lowers `sum(..) op outer` or `outer op sum(..)` when either side has a
    /// tally sum shape, as an exact [`Op::Tally`] when the types admit it and
    /// as the ordinary fold comparison otherwise. Returns `None` without
    /// binding anything when neither side has a tally sum shape. A fold
    /// fallback binds the list, the sum, and the outer side in written order,
    /// and lowering errors propagate. When the sum is written first, the item
    /// filter literal is probed before the outer side is lowered, and an outer
    /// side lowered for a tally that is then refused keeps its ids and is
    /// moved after the fold, so it is lowered once and bound after the sum.
    pub(super) fn lower_sum_compare(
        &mut self,
        op: CompareOp,
        left: &Expr,
        right: &Expr,
        depth: usize,
    ) -> Result<Option<Lowered>, ExprError> {
        let (shape, outer, sum_first) = if let Some(shape) = sum_call_shape(left) {
            (shape, right, true)
        } else if let Some(shape) = sum_call_shape(right) {
            (shape, left, false)
        } else {
            return Ok(None);
        };
        let sum_depth = depth.saturating_add(1);
        let outer_zero = is_zero_literal(outer);
        let mut outer_lowered = if sum_first || outer_zero {
            None
        } else {
            Some(self.lower(outer, depth)?)
        };
        let list = self.lower(shape.list, sum_depth)?;
        let mut deferred = Vec::new();
        if let Some((elem, _)) = list_shape(&list.1)
            && tally_term_type(elem, shape.field).is_some()
            && (outer_lowered.is_some()
                || outer_zero
                || self.tally_filter_lowers(elem, shape.filter, depth)?)
        {
            let mark = self.mark();
            if outer_lowered.is_none() && !outer_zero {
                outer_lowered = Some(self.lower(outer, depth)?);
            }
            let probed = self.mark();
            let cmp = if sum_first { op } else { flip_compare(op) };
            let tally =
                self.tally_sum_compare(&shape, (list.0, elem), outer_lowered.as_ref(), cmp, depth)?;
            if tally.is_some() {
                return Ok(tally);
            }
            self.rollback(probed);
            deferred = self.lets.split_off(mark.0);
        }
        let sum = self.fold_sum(list, shape.mapped, sum_depth)?;
        self.lets.append(&mut deferred);
        let outer = match outer_lowered {
            Some(lowered) => lowered,
            None => self.lower(outer, depth)?,
        };
        let (lhs, rhs) = if sum_first {
            (sum, outer)
        } else {
            (outer, sum)
        };
        self.bind_compare(op, lhs, rhs).map(Some)
    }

    pub(super) fn bind_compare(
        &mut self,
        op: CompareOp,
        lhs: Lowered,
        rhs: Lowered,
    ) -> Result<Lowered, ExprError> {
        let (lhs, rhs) = self.align_operands(lhs, rhs)?;
        if let Some((value, inner, other)) = super::zen_parser::optional_equality(op, &lhs, &rhs) {
            let _ = retype_in(&mut self.lets, other, inner)?;
            let cond = self
                .bind(
                    CoreType::Bool,
                    Op::Un {
                        fun: norn_ir::v2::core::UnOp::IsSome,
                        arg: value,
                    },
                )?
                .0;
            let branch =
                super::zen_parser::present_comparison(op, cond, value, inner, other, || {
                    self.fresh()
                })?;
            return self.bind(CoreType::Bool, branch);
        }
        let fun = match op {
            CompareOp::Eq => BinOp::Eq,
            CompareOp::Ne => BinOp::Ne,
            CompareOp::Lt => BinOp::Lt,
            CompareOp::Le => BinOp::Le,
            CompareOp::Gt => BinOp::Gt,
            CompareOp::Ge => BinOp::Ge,
        };
        self.bind(
            CoreType::Bool,
            Op::Bin {
                fun,
                lhs: lhs.0,
                rhs: rhs.0,
            },
        )
    }

    fn tally_sum_compare(
        &mut self,
        shape: &SumShape<'_>,
        (list, elem): (ValueId, &CoreType),
        outer: Option<&Lowered>,
        cmp: CompareOp,
        depth: usize,
    ) -> Result<Option<Lowered>, ExprError> {
        let Some(term) = tally_term_type(elem, shape.field) else {
            return Ok(None);
        };
        let (rhs, rhs_ty) = match outer {
            Some(lowered) => lowered.clone(),
            None => self.bind_exact_zero(&term)?,
        };
        if !same_numeric_unit(&term, &rhs_ty) {
            return Ok(None);
        }
        let filter = match shape.filter {
            Some(filter) => match self.lower_tally_filter(elem, filter, depth)? {
                Some(lowered) => Some(lowered),
                None => return Ok(None),
            },
            None => None,
        };
        self.bind(
            CoreType::Bool,
            Op::Tally {
                list,
                filter,
                measure: TallyMeasure::SumCompare {
                    field: shape.field.map(str::to_owned),
                    cmp: row_comparison(cmp),
                    rhs,
                },
            },
        )
        .map(Some)
    }

    /// Lowers a filtered count over the already lowered `list` to an exact
    /// [`TallyMeasure::Count`] when `body` is one record field against a
    /// literal. Returns `None`, with no bindings left behind, so the caller
    /// folds over the same `list`; lowering errors propagate.
    pub(super) fn try_tally_count(
        &mut self,
        (list, list_ty): &Lowered,
        binder: BinderId,
        body: &Expr,
        depth: usize,
    ) -> Result<Option<Lowered>, ExprError> {
        let (Some(filter), Some((elem, max_len))) =
            (filter_shape(binder, body), list_shape(list_ty))
        else {
            return Ok(None);
        };
        let mark = self.mark();
        let Some(filter) = self.lower_tally_filter(elem, filter, depth)? else {
            self.rollback(mark);
            return Ok(None);
        };
        self.bind(
            CoreType::Int(IntRange {
                lo: 0,
                hi: i64::from(max_len),
            }),
            Op::Tally {
                list: *list,
                filter: Some(filter),
                measure: TallyMeasure::Count {},
            },
        )
        .map(Some)
    }

    fn tally_filter_lowers(
        &mut self,
        elem: &CoreType,
        filter: Option<FilterShape<'_>>,
        depth: usize,
    ) -> Result<bool, ExprError> {
        let Some(filter) = filter else {
            return Ok(true);
        };
        let mark = self.mark();
        let lowers = self.lower_tally_filter(elem, filter, depth)?.is_some();
        self.rollback(mark);
        Ok(lowers)
    }

    const fn mark(&self) -> Mark {
        (self.lets.len(), self.next)
    }

    /// Drops the lets bound since `mark`: tally-only leaf constants.
    /// Collection reads are bound before any mark, binders are popped on
    /// return, and `retype_in` only rewrites the constants an operand binds
    /// itself, so nothing kept refers to the dropped ids.
    fn rollback(&mut self, (len, next): Mark) {
        self.lets.truncate(len);
        self.next = next;
    }

    fn lower_tally_filter(
        &mut self,
        elem: &CoreType,
        filter: FilterShape<'_>,
        depth: usize,
    ) -> Result<Option<TallyFilter>, ExprError> {
        let CoreType::Record { members } = elem else {
            return Ok(None);
        };
        let Some(field_ty) = members.get(filter.field) else {
            return Ok(None);
        };
        if !filter_admits(field_ty, filter.cmp) {
            return Ok(None);
        }
        let numeric = numeric_info(field_ty).is_some();
        let (rhs, rhs_ty) = if numeric && is_zero_literal(filter.rhs) {
            self.bind_exact_zero(field_ty)?
        } else {
            let (id, ty) = self.lower(filter.rhs, depth)?;
            let ty = retype_in(&mut self.lets, id, field_ty)?.unwrap_or(ty);
            (id, ty)
        };
        let compatible = if numeric {
            same_numeric_unit(field_ty, &rhs_ty)
        } else {
            !matches!(rhs_ty, CoreType::Option { .. })
                && join_core_types(field_ty, &rhs_ty).is_some()
        };
        Ok(compatible.then(|| TallyFilter {
            field: filter.field.to_owned(),
            cmp: row_comparison(filter.cmp),
            rhs,
        }))
    }

    /// Binds the exact zero of numeric `ty`, keeping its scale and unit.
    fn bind_exact_zero(&mut self, ty: &CoreType) -> Result<Lowered, ExprError> {
        let (zero_ty, value, _) = sum_accumulator_shape(ty).ok_or_else(|| {
            ExprError::new(
                "NORN-FLOW-TYPE",
                "exact zero requires an integer, decimal, or quantity type",
            )
        })?;
        self.bind(zero_ty, Op::Const { value })
    }
}

fn list_shape(ty: &CoreType) -> Option<(&CoreType, u32)> {
    match ty {
        CoreType::List { elem, max_len } => Some((elem, *max_len)),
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
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn sum_call_shape(expr: &Expr) -> Option<SumShape<'_>> {
    let Expr::Call {
        func: CallFn::Sum,
        args,
    } = expr
    else {
        return None;
    };
    let [arg] = args.as_slice() else {
        return None;
    };
    match arg {
        Expr::Closure {
            func: ClosureFn::Map,
            list,
            binder,
            body,
        } => mapped_sum_shape(list, *binder, body),
        Expr::Closure { .. } => None,
        Expr::Literal(_)
        | Expr::Input { .. }
        | Expr::Bound { .. }
        | Expr::Not(_)
        | Expr::Logical { .. }
        | Expr::Compare { .. }
        | Expr::Binary { .. }
        | Expr::Conditional { .. }
        | Expr::Coalesce { .. }
        | Expr::Record(_)
        | Expr::List(_)
        | Expr::Call { .. } => Some(SumShape {
            list: arg,
            mapped: None,
            filter: None,
            field: None,
        }),
    }
}

fn mapped_sum_shape<'e>(list: &'e Expr, binder: BinderId, body: &'e Expr) -> Option<SumShape<'e>> {
    let mapped = Some((binder, body));
    if let Expr::Bound {
        binder: bound,
        path,
    } = body
        && *bound == binder
    {
        let field = match path.as_slice() {
            [] => None,
            [field] => Some(field.as_str()),
            _ => return None,
        };
        return Some(SumShape {
            list,
            mapped,
            filter: None,
            field,
        });
    }
    let Expr::Conditional { condition, yes, no } = body else {
        return None;
    };
    let (term, negate) = if is_zero_literal(no) {
        (&**yes, false)
    } else if is_zero_literal(yes) {
        (&**no, true)
    } else {
        return None;
    };
    let field = bound_field(binder, term)?;
    let mut filter = filter_shape(binder, condition)?;
    if negate {
        filter.cmp = negate_compare(filter.cmp);
    }
    Some(SumShape {
        list,
        mapped,
        filter: Some(filter),
        field: Some(field),
    })
}

fn filter_shape(binder: BinderId, expr: &Expr) -> Option<FilterShape<'_>> {
    let Expr::Compare { op, left, right } = expr else {
        return None;
    };
    if let Some(field) = bound_field(binder, left)
        && is_hoistable_literal(right)
    {
        return Some(FilterShape {
            field,
            cmp: *op,
            rhs: right,
        });
    }
    let field = bound_field(binder, right)?;
    is_hoistable_literal(left).then_some(FilterShape {
        field,
        cmp: flip_compare(*op),
        rhs: left,
    })
}

fn bound_field(binder: BinderId, expr: &Expr) -> Option<&str> {
    let Expr::Bound {
        binder: bound,
        path,
    } = expr
    else {
        return None;
    };
    match path.as_slice() {
        [field] if *bound == binder => Some(field.as_str()),
        _ => None,
    }
}

fn is_hoistable_literal(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Literal(Value::Bool(_) | Value::Number(_) | Value::String(_))
    )
}

/// A numeric literal whose decimal text is zero (`0`, `-0`, `0.00`); any
/// exponent or other spelling stays on the ordinary path.
fn is_zero_literal(expr: &Expr) -> bool {
    let Expr::Literal(Value::Number(num)) = expr else {
        return false;
    };
    let text = num.to_string();
    let digits = text.strip_prefix('-').unwrap_or(&text);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    !int.is_empty() && int.bytes().all(|b| b == b'0') && frac.bytes().all(|b| b == b'0')
}

fn tally_term_type(elem: &CoreType, field: Option<&str>) -> Option<CoreType> {
    let term = match field {
        Some(field) => {
            let CoreType::Record { members } = elem else {
                return None;
            };
            members.get(field)?
        }
        None => elem,
    };
    numeric_info(term).map(|_| term.clone())
}

fn same_numeric_unit(lhs: &CoreType, rhs: &CoreType) -> bool {
    let (Some((_, lu)), Some((_, ru))) = (numeric_info(lhs), numeric_info(rhs)) else {
        return false;
    };
    lu == ru
}

fn filter_admits(ty: &CoreType, cmp: CompareOp) -> bool {
    match ty {
        CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Date
        | CoreType::Instant
        | CoreType::Duration => true,
        CoreType::Bool | CoreType::Currency | CoreType::Text { .. } | CoreType::Enum { .. } => {
            matches!(cmp, CompareOp::Eq | CompareOp::Ne)
        }
        CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

const fn flip_compare(op: CompareOp) -> CompareOp {
    match op {
        CompareOp::Eq => CompareOp::Eq,
        CompareOp::Ne => CompareOp::Ne,
        CompareOp::Lt => CompareOp::Gt,
        CompareOp::Le => CompareOp::Ge,
        CompareOp::Gt => CompareOp::Lt,
        CompareOp::Ge => CompareOp::Le,
    }
}

const fn negate_compare(op: CompareOp) -> CompareOp {
    match op {
        CompareOp::Eq => CompareOp::Ne,
        CompareOp::Ne => CompareOp::Eq,
        CompareOp::Lt => CompareOp::Ge,
        CompareOp::Le => CompareOp::Gt,
        CompareOp::Gt => CompareOp::Le,
        CompareOp::Ge => CompareOp::Lt,
    }
}

const fn row_comparison(op: CompareOp) -> RowComparison {
    match op {
        CompareOp::Eq => RowComparison::Equal,
        CompareOp::Ne => RowComparison::NotEqual,
        CompareOp::Lt => RowComparison::Less,
        CompareOp::Le => RowComparison::LessOrEqual,
        CompareOp::Gt => RowComparison::Greater,
        CompareOp::Ge => RowComparison::GreaterOrEqual,
    }
}
