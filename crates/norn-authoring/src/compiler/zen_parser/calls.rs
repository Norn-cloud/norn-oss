//! Builtin call lowering, operand alignment, literal retyping, and type joins
//! split out of [`super`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Block, Let, Literal, Op, SECONDS_BETWEEN_SCALE, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, Rounding};
use serde_json::Value;

use super::super::expr::{BinaryOp, CallFn, ClosureFn, CompareOp, Expr, ExprError, Scope};
use super::super::expr_render::{
    CoreLowerer, Lowered, parse_decimal_literal, untyped_none, widest_decimal,
};

const MAX_TAKE_COUNT: u32 = 16_384;
const DAYS_BETWEEN_MIN: i64 = -3_652_058;
const DAYS_BETWEEN_MAX: i64 = 3_652_058;

impl CoreLowerer {
    pub(in crate::compiler) fn lower_call(
        &mut self,
        func: CallFn,
        args: &[Expr],
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        match (func, args) {
            (CallFn::Sum, [arg]) => {
                if let Expr::Closure {
                    func: ClosureFn::Map,
                    list,
                    binder,
                    body,
                } = arg
                {
                    return self.lower_sum_fold(list, Some((*binder, body)), scope, depth);
                }
                self.lower_sum_fold(arg, None, scope, depth)
            }
            (CallFn::Len, [arg]) => {
                if let Expr::Closure {
                    func: ClosureFn::Filter,
                    list,
                    binder,
                    body,
                } = arg
                {
                    return self.lower_count_fold(list, *binder, body, scope, depth);
                }
                let (val_id, val_ty) = self.lower(arg, scope, depth)?;
                let max = match val_ty {
                    CoreType::Text { max_bytes } => max_bytes,
                    CoreType::List { max_len, .. } => max_len,
                    _ => {
                        return Err(ExprError::new(
                            "NORN-FLOW-TYPE",
                            "len requires text or a bounded list",
                        ));
                    }
                };
                self.bind(
                    CoreType::Int(IntRange {
                        lo: 0,
                        hi: i64::from(max),
                    }),
                    Op::Un {
                        fun: UnOp::Len,
                        arg: val_id,
                    },
                )
            }
            (CallFn::Date, [arg]) => {
                if let Expr::Literal(Value::String(text)) = arg {
                    return self.bind(
                        CoreType::Date,
                        Op::Const {
                            value: Literal::Date(text.clone()),
                        },
                    );
                }
                let (id, ty) = self.lower(arg, scope, depth)?;
                if ty == CoreType::Date {
                    Ok((id, ty))
                } else {
                    Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        "runtime date parsing from text is not supported in typed CoreProgram",
                    ))
                }
            }
            (CallFn::Timestamp, [arg]) => {
                let (id, ty) = self.lower(arg, scope, depth)?;
                if ty == CoreType::Instant {
                    Ok((id, ty))
                } else {
                    Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        "runtime timestamp parsing from text is not supported in typed CoreProgram",
                    ))
                }
            }
            (CallFn::DateBefore | CallFn::TimestampBefore, [a, b]) => {
                self.lower_compare(CompareOp::Lt, a, b, scope, depth)
            }
            (CallFn::TimestampAtOrBefore, [a, b]) => {
                self.lower_compare(CompareOp::Le, a, b, scope, depth)
            }
            (CallFn::Trim, [arg]) => {
                let (arg_id, max_bytes) = self.lower_text(arg, scope, depth, "trim")?;
                self.bind(
                    CoreType::Text { max_bytes },
                    Op::Un {
                        fun: UnOp::Trim,
                        arg: arg_id,
                    },
                )
            }
            (CallFn::StartsWith, [text, prefix]) => {
                let (text_id, _) = self.lower_text(text, scope, depth, "startsWith")?;
                let (prefix_id, _) = self.lower_text(prefix, scope, depth, "startsWith")?;
                self.bind(
                    CoreType::Bool,
                    Op::StartsWith {
                        text: text_id,
                        prefix: prefix_id,
                    },
                )
            }
            (CallFn::Take, [text, count_expr]) => {
                let (text_id, max_bytes) = self.lower_text(text, scope, depth, "take")?;
                let count = parse_static_take_count(count_expr)?;
                let out_max_bytes = max_bytes.min(count.saturating_mul(4));
                self.bind(
                    CoreType::Text {
                        max_bytes: out_max_bytes,
                    },
                    Op::Take {
                        text: text_id,
                        count,
                    },
                )
            }
            (CallFn::DaysBetween, [from, to]) => {
                let from_id = self.lower_date(from, scope, depth, "daysBetween")?;
                let to_id = self.lower_date(to, scope, depth, "daysBetween")?;
                self.bind(
                    CoreType::Int(IntRange {
                        lo: DAYS_BETWEEN_MIN,
                        hi: DAYS_BETWEEN_MAX,
                    }),
                    Op::DaysBetween {
                        from: from_id,
                        to: to_id,
                    },
                )
            }
            (CallFn::AddDays, [date, days]) => {
                let date_id = self.lower_date(date, scope, depth, "addDays")?;
                let (days_id, days_ty) = self.lower(days, scope, depth)?;
                if !matches!(days_ty, CoreType::Int(_)) {
                    return Err(ExprError::new(
                        "NORN-FLOW-TYPE",
                        "addDays requires an integer day count",
                    ));
                }
                self.bind(
                    CoreType::Date,
                    Op::AddDays {
                        date: date_id,
                        days: days_id,
                    },
                )
            }
            (CallFn::AddSeconds, [instant, seconds]) => {
                let instant_id = self.lower_instant(instant, scope, depth, "addSeconds")?;
                let (seconds_id, seconds_ty) = self.lower(seconds, scope, depth)?;
                if !matches!(seconds_ty, CoreType::Int(_)) {
                    return Err(ExprError::new(
                        "NORN-FLOW-TYPE",
                        "addSeconds requires an integer second count",
                    ));
                }
                self.bind(
                    CoreType::Instant,
                    Op::AddSeconds {
                        instant: instant_id,
                        seconds: seconds_id,
                    },
                )
            }
            (CallFn::SecondsBetween, [from, to]) => {
                let from = self.lower_instant(from, scope, depth, "secondsBetween")?;
                let to = self.lower_instant(to, scope, depth, "secondsBetween")?;
                self.bind_seconds_between(from, to)
            }
            (
                CallFn::IntervalGapSeconds | CallFn::IntervalIntersectionSeconds,
                [a_start, a_end, b_start, b_end],
            ) => {
                let name = if func == CallFn::IntervalGapSeconds {
                    "intervalGapSeconds"
                } else {
                    "intervalIntersectionSeconds"
                };
                let a_start = self.lower_instant(a_start, scope, depth, name)?;
                let a_end = self.lower_instant(a_end, scope, depth, name)?;
                let b_start = self.lower_instant(b_start, scope, depth, name)?;
                let b_end = self.lower_instant(b_end, scope, depth, name)?;
                let (overlaps, _) = self.bind(
                    CoreType::Bool,
                    Op::IntervalsOverlap {
                        a_start,
                        a_end,
                        b_start,
                        b_end,
                    },
                )?;
                let (span_from, span_to) = if func == CallFn::IntervalGapSeconds {
                    let a_first = self.bind_instant_compare(BinOp::Le, a_end, b_start)?;
                    let gap_from = self.select_instant(a_first, a_end, b_end)?;
                    let gap_to = self.select_instant(a_first, b_start, a_start)?;
                    (
                        self.select_instant(overlaps, a_start, gap_from)?,
                        self.select_instant(overlaps, a_start, gap_to)?,
                    )
                } else {
                    let b_starts_later = self.bind_instant_compare(BinOp::Lt, a_start, b_start)?;
                    let later_start = self.select_instant(b_starts_later, b_start, a_start)?;
                    let a_ends_first = self.bind_instant_compare(BinOp::Lt, a_end, b_end)?;
                    let earlier_end = self.select_instant(a_ends_first, a_end, b_end)?;
                    (
                        self.select_instant(overlaps, later_start, a_start)?,
                        self.select_instant(overlaps, earlier_end, a_start)?,
                    )
                };
                self.bind_seconds_between(span_from, span_to)
            }
            (CallFn::ResolveLocalTimestamp, [local, zone, policy]) => {
                let (local_id, _) =
                    self.lower_text(local, scope, depth, "resolveLocalTimestamp")?;
                let (zone_id, _) = self.lower_text(zone, scope, depth, "resolveLocalTimestamp")?;
                let policy_id = self.lower_dst_policy(policy, scope, depth)?;
                self.bind(
                    CoreType::Instant,
                    Op::ResolveLocalTimestamp {
                        local: local_id,
                        zone: zone_id,
                        policy: policy_id,
                    },
                )
            }
            (CallFn::IntervalsOverlap, [a_start, a_end, b_start, b_end]) => {
                let a_start = self.lower_instant(a_start, scope, depth, "intervalsOverlap")?;
                let a_end = self.lower_instant(a_end, scope, depth, "intervalsOverlap")?;
                let b_start = self.lower_instant(b_start, scope, depth, "intervalsOverlap")?;
                let b_end = self.lower_instant(b_end, scope, depth, "intervalsOverlap")?;
                self.bind(
                    CoreType::Bool,
                    Op::IntervalsOverlap {
                        a_start,
                        a_end,
                        b_start,
                        b_end,
                    },
                )
            }
            (CallFn::Round, [value, scale_expr, mode_expr]) => {
                self.lower_round(value, scale_expr, mode_expr, scope, depth)
            }
            (CallFn::Concat, [a, b]) => self.lower_list_concat(a, b, scope, depth),
            (
                CallFn::EndsWith | CallFn::Contains | CallFn::Lower | CallFn::Upper | CallFn::Floor,
                _,
            ) => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                format!(
                    "{} has no typed CoreProgram operation yet and cannot be lowered",
                    func.wire_str()
                ),
            )),
            _ => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                format!("unexpected arity for {}", func.wire_str()),
            )),
        }
    }

    fn lower_list_concat(
        &mut self,
        left: &Expr,
        right: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (lhs_id, lhs_ty) = self.lower(left, scope, depth)?;
        let (rhs_id, rhs_ty) = self.lower(right, scope, depth)?;
        let (
            CoreType::List {
                elem: lhs_elem,
                max_len: lhs_max,
            },
            CoreType::List {
                elem: rhs_elem,
                max_len: rhs_max,
            },
        ) = (lhs_ty, rhs_ty)
        else {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "concat requires two list operands",
            ));
        };
        let elem = match (lhs_elem.as_ref(), rhs_elem.as_ref()) {
            (CoreType::JsonExt, other) if lhs_max == 0 => {
                if let Some(binding) = self.lets.iter_mut().find(|b| b.id == lhs_id) {
                    binding.ty = CoreType::List {
                        elem: Box::new(other.clone()),
                        max_len: 0,
                    };
                }
                other.clone()
            }
            (other, CoreType::JsonExt) if rhs_max == 0 => {
                if let Some(binding) = self.lets.iter_mut().find(|b| b.id == rhs_id) {
                    binding.ty = CoreType::List {
                        elem: Box::new(other.clone()),
                        max_len: 0,
                    };
                }
                other.clone()
            }
            (a, b) => join_core_types(a, b).ok_or_else(|| {
                ExprError::new(
                    "NORN-FLOW-TYPE",
                    "concat list operands must have compatible element types",
                )
            })?,
        };
        let hard = norn_ir::ValueLimits::DEFAULT.hard_collection_max_items;
        let max_len = lhs_max
            .checked_add(rhs_max)
            .filter(|len| *len <= hard)
            .ok_or_else(|| {
                ExprError::new(
                    "NORN-FLOW-UNBOUNDED",
                    "concat list length exceeds collection item limit",
                )
            })?;
        self.bind(
            CoreType::List {
                elem: Box::new(elem),
                max_len,
            },
            Op::ListConcat {
                lhs: lhs_id,
                rhs: rhs_id,
            },
        )
    }

    fn lower_dst_policy(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<ValueId, ExprError> {
        if let Expr::Literal(Value::String(policy)) = expr {
            if !is_valid_dst_policy(policy) {
                return Err(ExprError::new(
                    "NORN-FLOW-LITERAL",
                    format!(
                        "resolveLocalTimestamp DST policy must be \"reject\", \"earlier\", or \"later\", not {policy:?}"
                    ),
                ));
            }
            let (id, _) = self.lower_text(expr, scope, depth, "resolveLocalTimestamp")?;
            return Ok(id);
        }
        let (id, ty) = self.lower(expr, scope, depth)?;
        match ty {
            CoreType::Enum { values }
                if !values.is_empty() && values.iter().all(|value| is_valid_dst_policy(value)) =>
            {
                Ok(id)
            }
            CoreType::Enum { .. } => Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "resolveLocalTimestamp DST policy enum may contain only \"reject\", \"earlier\", or \"later\"",
            )),
            CoreType::Text { .. } => Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "resolveLocalTimestamp DST policy must be a core.time.dst_policy enum or valid string literal (\"reject\", \"earlier\", or \"later\")",
            )),
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "resolveLocalTimestamp requires a DST policy enum or valid string literal operand",
            )),
        }
    }

    fn lower_round(
        &mut self,
        value: &Expr,
        scale_expr: &Expr,
        mode_expr: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let scale = match scale_expr {
            Expr::Literal(Value::Number(n)) => n
                .as_u64()
                .and_then(|v| u8::try_from(v).ok())
                .filter(|s| *s <= 18)
                .ok_or_else(|| {
                    ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        "round scale must be an integer 0..=18",
                    )
                })?,
            _ => {
                return Err(ExprError::new(
                    "NORN-FLOW-EXPRESSION",
                    "round scale must be a literal integer",
                ));
            }
        };
        let rounding = match mode_expr {
            Expr::Literal(Value::String(s)) => match s.as_str() {
                "refuse" => Rounding::Refuse,
                "toward_zero" => Rounding::TowardZero,
                "half_even" => Rounding::HalfEven,
                "half_away_from_zero" => Rounding::HalfAwayFromZero,
                "floor" => Rounding::Floor,
                _ => {
                    return Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        format!("unknown rounding mode {s:?}"),
                    ));
                }
            },
            _ => {
                return Err(ExprError::new(
                    "NORN-FLOW-EXPRESSION",
                    "round mode must be a string literal",
                ));
            }
        };
        let (num_id, den_id, out_ty) = match value {
            Expr::Binary {
                op: BinaryOp::Div,
                left,
                right,
            } => {
                let (lhs_id, lhs_ty) = self.lower(left, scope, depth)?;
                let (rhs_id, _) = self.lower(right, scope, depth)?;
                let out_ty = rounded_type(&lhs_ty, scale, rounding);
                (lhs_id, rhs_id, out_ty)
            }
            _ => {
                let (val_id, val_ty) = self.lower(value, scope, depth)?;
                let one = DecimalLiteral("1".to_owned());
                let (den_id, _) = self.bind(
                    CoreType::Decimal(Box::new(DecimalTy {
                        scale: 0,
                        lo: one.clone(),
                        hi: one.clone(),
                        rounding: None,
                    })),
                    Op::Const {
                        value: Literal::Decimal(one),
                    },
                )?;
                let out_ty = rounded_type(&val_ty, scale, rounding);
                (val_id, den_id, out_ty)
            }
        };
        self.bind(
            out_ty,
            Op::Div {
                num: num_id,
                den: den_id,
                rounding,
                scale,
            },
        )
    }

    fn lower_text(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        depth: usize,
        op_name: &str,
    ) -> Result<(ValueId, u32), ExprError> {
        let (id, ty) = self.lower(expr, scope, depth)?;
        match ty {
            CoreType::Text { max_bytes } => Ok((id, max_bytes)),
            _ => Err(ExprError::new(
                "NORN-FLOW-TYPE",
                format!("{op_name} requires a text operand"),
            )),
        }
    }

    fn lower_date(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        depth: usize,
        op_name: &str,
    ) -> Result<ValueId, ExprError> {
        if let Expr::Literal(Value::String(text)) = expr {
            return Ok(self
                .bind(
                    CoreType::Date,
                    Op::Const {
                        value: Literal::Date(text.clone()),
                    },
                )?
                .0);
        }
        let (id, ty) = self.lower(expr, scope, depth)?;
        if ty == CoreType::Date {
            Ok(id)
        } else {
            Err(ExprError::new(
                "NORN-FLOW-TYPE",
                format!("{op_name} requires a date operand"),
            ))
        }
    }

    fn lower_instant(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        depth: usize,
        op_name: &str,
    ) -> Result<ValueId, ExprError> {
        let (id, ty) = self.lower(expr, scope, depth)?;
        if ty == CoreType::Instant {
            Ok(id)
        } else {
            Err(ExprError::new(
                "NORN-FLOW-TYPE",
                format!("{op_name} requires an instant operand"),
            ))
        }
    }

    fn bind_seconds_between(&mut self, from: ValueId, to: ValueId) -> Result<Lowered, ExprError> {
        self.bind(
            CoreType::Decimal(Box::new(widest_decimal(SECONDS_BETWEEN_SCALE))),
            Op::SecondsBetween { from, to },
        )
    }

    fn bind_instant_compare(
        &mut self,
        fun: BinOp,
        lhs: ValueId,
        rhs: ValueId,
    ) -> Result<ValueId, ExprError> {
        Ok(self.bind(CoreType::Bool, Op::Bin { fun, lhs, rhs })?.0)
    }

    fn select_instant(
        &mut self,
        cond: ValueId,
        then: ValueId,
        otherwise: ValueId,
    ) -> Result<ValueId, ExprError> {
        let pick = |result| Block {
            lets: Vec::new(),
            result,
        };
        Ok(self
            .bind(
                CoreType::Instant,
                Op::If {
                    cond,
                    then: pick(then),
                    otherwise: pick(otherwise),
                },
            )?
            .0)
    }

    pub(super) fn align_operands(
        &mut self,
        lhs: Lowered,
        rhs: Lowered,
    ) -> Result<(Lowered, Lowered), ExprError> {
        if lhs.1 == rhs.1 {
            return Ok((lhs, rhs));
        }
        if let Some(retyped) = retype_in(&mut self.lets, rhs.0, &lhs.1)? {
            return Ok((lhs, (rhs.0, retyped)));
        }
        if let Some(retyped) = retype_in(&mut self.lets, lhs.0, &rhs.1)? {
            return Ok(((lhs.0, retyped), rhs));
        }
        Ok((lhs, rhs))
    }
}

fn rounded_type(src: &CoreType, scale: u8, rounding: Rounding) -> CoreType {
    let mut dec = widest_decimal(scale);
    dec.rounding = Some(rounding);
    match src {
        CoreType::Quantity(qty) => CoreType::Quantity(Box::new(QuantityTy {
            amount: dec,
            unit: qty.unit.clone(),
        })),
        _ => CoreType::Decimal(Box::new(dec)),
    }
}

fn is_valid_dst_policy(policy: &str) -> bool {
    matches!(policy, "reject" | "earlier" | "later")
}

fn parse_static_take_count(expr: &Expr) -> Result<u32, ExprError> {
    let Expr::Literal(Value::Number(num)) = expr else {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            "take count must be a static non-negative integer literal",
        ));
    };
    let Some(raw) = num.as_u64() else {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            "take count must be a static non-negative integer literal",
        ));
    };
    let count = u32::try_from(raw)
        .ok()
        .filter(|c| *c <= MAX_TAKE_COUNT)
        .ok_or_else(|| {
            ExprError::new(
                "NORN-FLOW-UNBOUNDED",
                format!("take count must be between 0 and {MAX_TAKE_COUNT}"),
            )
        })?;
    Ok(count)
}

fn decimal_zero_text(scale: u8) -> String {
    if scale == 0 {
        "0".to_owned()
    } else {
        format!("0.{}", "0".repeat(usize::from(scale)))
    }
}

pub(super) fn sum_accumulator_shape(elem: &CoreType) -> Option<(CoreType, Literal, CoreType)> {
    match elem {
        CoreType::Int(_) => Some((
            CoreType::Int(IntRange { lo: 0, hi: 0 }),
            Literal::Int(0),
            CoreType::Int(IntRange {
                lo: i64::MIN,
                hi: i64::MAX,
            }),
        )),
        CoreType::Decimal(dec) => {
            let zero = DecimalLiteral(decimal_zero_text(dec.scale));
            let init_ty = CoreType::Decimal(Box::new(DecimalTy {
                scale: dec.scale,
                lo: zero.clone(),
                hi: zero.clone(),
                rounding: None,
            }));
            let acc_ty = CoreType::Decimal(Box::new(widest_decimal(dec.scale)));
            Some((init_ty, Literal::Decimal(zero), acc_ty))
        }
        CoreType::Quantity(qty) => {
            let zero = DecimalLiteral(decimal_zero_text(qty.amount.scale));
            let init_ty = CoreType::Quantity(Box::new(QuantityTy {
                amount: DecimalTy {
                    scale: qty.amount.scale,
                    lo: zero.clone(),
                    hi: zero.clone(),
                    rounding: None,
                },
                unit: qty.unit.clone(),
            }));
            let acc_ty = CoreType::Quantity(Box::new(QuantityTy {
                amount: widest_decimal(qty.amount.scale),
                unit: qty.unit.clone(),
            }));
            Some((init_ty, Literal::Decimal(zero), acc_ty))
        }
        _ => None,
    }
}

pub(super) fn retype_in(
    lets: &mut [Let],
    id: ValueId,
    hint: &CoreType,
) -> Result<Option<CoreType>, ExprError> {
    let Some(binding) = lets.iter_mut().find(|l| l.id == id) else {
        return Ok(None);
    };
    let Op::Const { value } = &mut binding.op else {
        return Ok(None);
    };
    match (value, hint) {
        (Literal::None, CoreType::Option { .. }) => {
            binding.ty = hint.clone();
            Ok(Some(hint.clone()))
        }
        (Literal::Text(s), CoreType::Enum { values }) if values.contains(s.as_str()) => {
            let enum_val = s.clone();
            let mut single = BTreeSet::new();
            single.insert(enum_val.clone());
            binding.op = Op::Const {
                value: Literal::Enum(enum_val),
            };
            binding.ty = CoreType::Enum { values: single };
            Ok(Some(binding.ty.clone()))
        }
        (Literal::Text(s), CoreType::Date) => {
            let date_val = s.clone();
            binding.op = Op::Const {
                value: Literal::Date(date_val),
            };
            binding.ty = CoreType::Date;
            Ok(Some(CoreType::Date))
        }
        (Literal::Int(n), CoreType::Decimal(dec)) => {
            let formatted = if dec.scale == 0 {
                n.to_string()
            } else {
                format!("{n}.{}", "0".repeat(usize::from(dec.scale)))
            };
            let lit = DecimalLiteral(formatted);
            binding.op = Op::Const {
                value: Literal::Decimal(lit.clone()),
            };
            binding.ty = CoreType::Decimal(Box::new(DecimalTy {
                scale: dec.scale,
                lo: lit.clone(),
                hi: lit,
                rounding: None,
            }));
            Ok(Some(binding.ty.clone()))
        }
        (Literal::Int(n), CoreType::Quantity(qty)) => {
            let formatted = if qty.amount.scale == 0 {
                n.to_string()
            } else {
                format!("{n}.{}", "0".repeat(usize::from(qty.amount.scale)))
            };
            let lit = DecimalLiteral(formatted);
            binding.op = Op::Const {
                value: Literal::Decimal(lit.clone()),
            };
            binding.ty = CoreType::Quantity(Box::new(QuantityTy {
                amount: DecimalTy {
                    scale: qty.amount.scale,
                    lo: lit.clone(),
                    hi: lit,
                    rounding: None,
                },
                unit: qty.unit.clone(),
            }));
            Ok(Some(binding.ty.clone()))
        }
        (Literal::Decimal(raw), CoreType::Decimal(target)) => {
            let rescaled = rescale_decimal_literal(&raw.0, target.scale)?;
            binding.op = Op::Const {
                value: Literal::Decimal(rescaled.clone()),
            };
            binding.ty = CoreType::Decimal(Box::new(DecimalTy {
                scale: target.scale,
                lo: rescaled.clone(),
                hi: rescaled,
                rounding: None,
            }));
            Ok(Some(binding.ty.clone()))
        }
        (Literal::Decimal(raw), CoreType::Quantity(qty)) => {
            let rescaled = rescale_decimal_literal(&raw.0, qty.amount.scale)?;
            binding.op = Op::Const {
                value: Literal::Decimal(rescaled.clone()),
            };
            binding.ty = CoreType::Quantity(Box::new(QuantityTy {
                amount: DecimalTy {
                    scale: qty.amount.scale,
                    lo: rescaled.clone(),
                    hi: rescaled,
                    rounding: None,
                },
                unit: qty.unit.clone(),
            }));
            Ok(Some(binding.ty.clone()))
        }
        _ => Ok(None),
    }
}

fn rescale_decimal_literal(text: &str, target_scale: u8) -> Result<DecimalLiteral, ExprError> {
    let (scale, lit) = parse_decimal_literal(text)?;
    if scale == target_scale {
        return Ok(lit);
    }
    if scale < target_scale {
        let pad = "0".repeat(usize::from(target_scale.saturating_sub(scale)));
        let formatted = if scale == 0 {
            format!("{}.{pad}", lit.0)
        } else {
            format!("{}{pad}", lit.0)
        };
        return Ok(DecimalLiteral(formatted));
    }
    Err(ExprError::new(
        "NORN-FLOW-TYPE",
        format!("decimal literal {text:?} exceeds target scale {target_scale}"),
    ))
}

pub(super) fn arith_result_type(fun: BinOp, lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    match (lhs, rhs) {
        (CoreType::Int(_), CoreType::Int(_)) => Some(CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        })),
        (CoreType::Decimal(a), CoreType::Decimal(b)) => {
            let scale = match fun {
                BinOp::Mul => a.scale.saturating_add(b.scale).min(28),
                _ => a.scale.max(b.scale),
            };
            Some(CoreType::Decimal(Box::new(widest_decimal(scale))))
        }
        (CoreType::Quantity(a), CoreType::Quantity(b)) if a.unit == b.unit => {
            let scale = a.amount.scale.max(b.amount.scale);
            Some(CoreType::Quantity(Box::new(QuantityTy {
                amount: widest_decimal(scale),
                unit: a.unit.clone(),
            })))
        }
        (CoreType::Quantity(q), CoreType::Decimal(d))
        | (CoreType::Decimal(d), CoreType::Quantity(q))
            if fun == BinOp::Mul =>
        {
            let scale = q.amount.scale.saturating_add(d.scale).min(28);
            Some(CoreType::Quantity(Box::new(QuantityTy {
                amount: widest_decimal(scale),
                unit: q.unit.clone(),
            })))
        }
        _ => None,
    }
}

pub(super) fn join_core_types(a: &CoreType, b: &CoreType) -> Option<CoreType> {
    if a == b {
        return Some(a.clone());
    }
    match (a, b) {
        (CoreType::Int(r1), CoreType::Int(r2)) => Some(CoreType::Int(IntRange {
            lo: r1.lo.min(r2.lo),
            hi: r1.hi.max(r2.hi),
        })),
        (CoreType::Text { max_bytes: m1 }, CoreType::Text { max_bytes: m2 }) => {
            Some(CoreType::Text {
                max_bytes: (*m1).max(*m2),
            })
        }
        (CoreType::Enum { values: v1 }, CoreType::Enum { values: v2 }) => {
            let mut merged = v1.clone();
            merged.extend(v2.iter().cloned());
            Some(CoreType::Enum { values: merged })
        }
        (CoreType::Enum { values }, CoreType::Text { max_bytes })
        | (CoreType::Text { max_bytes }, CoreType::Enum { values }) => {
            let max_enum = values
                .iter()
                .map(String::len)
                .max()
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            Some(CoreType::Text {
                max_bytes: (*max_bytes).max(max_enum),
            })
        }
        (CoreType::Decimal(d1), CoreType::Decimal(d2)) if d1.scale == d2.scale => {
            Some(CoreType::Decimal(Box::new(widest_decimal(d1.scale))))
        }
        (CoreType::Quantity(q1), CoreType::Quantity(q2))
            if q1.unit == q2.unit && q1.amount.scale == q2.amount.scale =>
        {
            Some(CoreType::Quantity(Box::new(QuantityTy {
                amount: widest_decimal(q1.amount.scale),
                unit: q1.unit.clone(),
            })))
        }
        (CoreType::Option { inner: i1 }, CoreType::Option { inner: i2 }) => {
            let inner = join_core_types(i1, i2)?;
            Some(CoreType::Option {
                inner: Box::new(inner),
            })
        }
        (CoreType::Option { inner }, other) | (other, CoreType::Option { inner }) => {
            let joined = join_core_types(inner, other)?;
            Some(CoreType::Option {
                inner: Box::new(joined),
            })
        }
        (
            CoreType::List {
                elem: e1,
                max_len: l1,
            },
            CoreType::List {
                elem: e2,
                max_len: l2,
            },
        ) => {
            let elem = join_core_types(e1, e2)?;
            Some(CoreType::List {
                elem: Box::new(elem),
                max_len: (*l1).max(*l2),
            })
        }
        (CoreType::Record { members: m1 }, CoreType::Record { members: m2 })
            if m1.len() == m2.len() && m1.keys().eq(m2.keys()) =>
        {
            let mut members = BTreeMap::new();
            for (k, v1) in m1 {
                let v2 = m2.get(k)?;
                members.insert(k.clone(), join_core_types(v1, v2)?);
            }
            Some(CoreType::Record { members })
        }
        _ => None,
    }
}

pub(super) fn join_blocks(
    then_block: &mut Block,
    yes_ty: &CoreType,
    else_block: &mut Block,
    no_ty: &CoreType,
) -> Result<CoreType, ExprError> {
    if let Some(joined) = join_core_types(yes_ty, no_ty) {
        return Ok(joined);
    }
    if let Some(retyped) = retype_in(&mut else_block.lets, else_block.result, yes_ty)?
        && let Some(joined) = join_core_types(yes_ty, &retyped)
    {
        return Ok(joined);
    }
    if let Some(retyped) = retype_in(&mut then_block.lets, then_block.result, no_ty)?
        && let Some(joined) = join_core_types(&retyped, no_ty)
    {
        return Ok(joined);
    }
    if *yes_ty == untyped_none() {
        let opt = CoreType::Option {
            inner: Box::new(no_ty.clone()),
        };
        let _ = retype_in(&mut then_block.lets, then_block.result, &opt)?;
        return Ok(opt);
    }
    if *no_ty == untyped_none() {
        let opt = CoreType::Option {
            inner: Box::new(yes_ty.clone()),
        };
        let _ = retype_in(&mut else_block.lets, else_block.result, &opt)?;
        return Ok(opt);
    }
    Err(ExprError::new(
        "NORN-FLOW-TYPE",
        "conditional branches must produce compatible CoreTypes",
    ))
}
