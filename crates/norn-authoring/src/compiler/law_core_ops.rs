//! Collection, conditional, fold, and call lowering helpers split out of [`super::law_core`].

use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, IntRange};
use serde_json::Value;

use super::expr::{BinaryOp, BinderId, CallFn, ClosureFn, CompareOp, Expr, ExprError, LogicalOp};
use super::law_core::{LawLowerer, Lowered};
use super::law_core_ty::{
    expect_bool, join_blocks, join_core_types, retype_in, sum_accumulator_shape,
};

/// Maximum static Unicode scalar prefix length accepted by `Op::Take`.
const MAX_TAKE_COUNT: u32 = 16_384;

/// Exact signed day-difference bounds across `0001-01-01..=9999-12-31`.
const DAYS_BETWEEN_MIN: i64 = -3_652_058;
const DAYS_BETWEEN_MAX: i64 = 3_652_058;

impl LawLowerer<'_> {
    pub(super) fn lower_logical(
        &mut self,
        op: LogicalOp,
        left: &Expr,
        right: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (lhs, lty) = self.lower(left, depth)?;
        expect_bool(&lty)?;
        let (then, otherwise) = match op {
            LogicalOp::And => {
                let (rhs_block, rty) = self.lower_block(right, depth)?;
                expect_bool(&rty)?;
                let false_block = self.const_bool_block(false)?;
                (rhs_block, false_block)
            }
            LogicalOp::Or => {
                let true_block = self.const_bool_block(true)?;
                let (rhs_block, rty) = self.lower_block(right, depth)?;
                expect_bool(&rty)?;
                (true_block, rhs_block)
            }
        };
        self.bind(
            CoreType::Bool,
            Op::If {
                cond: lhs,
                then,
                otherwise,
            },
        )
    }

    fn const_bool_block(&mut self, value: bool) -> Result<Block, ExprError> {
        let outer = std::mem::take(&mut self.lets);
        let bound = self.bind(
            CoreType::Bool,
            Op::Const {
                value: Literal::Bool(value),
            },
        );
        let lets = std::mem::replace(&mut self.lets, outer);
        let (result, _) = bound?;
        Ok(Block { lets, result })
    }
    pub(super) fn lower_in(
        &mut self,
        left: &Expr,
        right: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let needle = self.lower(left, depth)?;
        if let Expr::List(items) = right {
            if items.is_empty() {
                return self.bind(
                    CoreType::Bool,
                    Op::Const {
                        value: Literal::Bool(false),
                    },
                );
            }
            let mut acc: Option<ValueId> = None;
            for item in items {
                let candidate = self.lower(item, depth)?;
                let (lhs, rhs) = self.align_operands(needle.clone(), candidate)?;
                let (eq, _) = self.bind(
                    CoreType::Bool,
                    Op::Bin {
                        fun: BinOp::Eq,
                        lhs: lhs.0,
                        rhs: rhs.0,
                    },
                )?;
                acc = Some(match acc {
                    None => eq,
                    Some(prev) => {
                        self.bind(
                            CoreType::Bool,
                            Op::Bin {
                                fun: BinOp::Or,
                                lhs: prev,
                                rhs: eq,
                            },
                        )?
                        .0
                    }
                });
            }
            return Ok((
                acc.ok_or_else(|| ExprError::new("NORN-FLOW-EXPRESSION", "empty membership"))?,
                CoreType::Bool,
            ));
        }
        let (list_id, list_ty) = self.lower(right, depth)?;
        let CoreType::List { elem, .. } = list_ty else {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "membership (`in`) requires a list on the right-hand side",
            ));
        };
        retype_in(&mut self.lets, needle.0, &elem)?;
        let (init, _) = self.bind(
            CoreType::Bool,
            Op::Const {
                value: Literal::Bool(false),
            },
        )?;
        let acc = self.fresh()?;
        let elem_id = self.fresh()?;
        let outer = std::mem::take(&mut self.lets);
        let step_result = (|| -> Result<ValueId, ExprError> {
            let (eq, _) = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun: BinOp::Eq,
                    lhs: elem_id,
                    rhs: needle.0,
                },
            )?;
            let (or_id, _) = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun: BinOp::Or,
                    lhs: acc,
                    rhs: eq,
                },
            )?;
            Ok(or_id)
        })();
        let step_lets = std::mem::replace(&mut self.lets, outer);
        let step = Block {
            lets: step_lets,
            result: step_result?,
        };
        self.bind(
            CoreType::Bool,
            Op::Fold {
                list: list_id,
                init,
                acc,
                elem: elem_id,
                step,
            },
        )
    }

    pub(super) fn lower_conditional(
        &mut self,
        condition: &Expr,
        yes: &Expr,
        no: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (cond, cond_ty) = self.lower(condition, depth)?;
        expect_bool(&cond_ty)?;
        let (mut then_block, then_ty) = self.lower_block(yes, depth)?;
        let (mut else_block, else_ty) = self.lower_block(no, depth)?;
        let ty = join_blocks((&mut then_block, then_ty), (&mut else_block, else_ty)).ok_or_else(
            || {
                ExprError::new(
                    "NORN-FLOW-TYPE",
                    "conditional branches must have compatible CoreTypes",
                )
            },
        )?;
        self.bind(
            ty,
            Op::If {
                cond,
                then: then_block,
                otherwise: else_block,
            },
        )
    }

    pub(super) fn lower_coalesce(
        &mut self,
        value: &Expr,
        fallback: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (opt_id, opt_ty) = self.lower(value, depth)?;
        let CoreType::Option { inner } = opt_ty else {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "nullish coalescing requires an optional left operand",
            ));
        };
        let inner = *inner;
        let (cond, _) = self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::IsSome,
                arg: opt_id,
            },
        )?;
        let outer = std::mem::take(&mut self.lets);
        let unwrap_res = self.bind(inner.clone(), Op::Unwrap { value: opt_id });
        let then_lets = std::mem::replace(&mut self.lets, outer);
        let (unwrapped, _) = unwrap_res?;
        let then = Block {
            lets: then_lets,
            result: unwrapped,
        };
        let (mut otherwise, mut else_ty) = self.lower_block(fallback, depth)?;
        if let Some(retyped) = retype_in(&mut otherwise.lets, otherwise.result, &inner)? {
            else_ty = retyped;
        }
        let ty = join_core_types(&inner, &else_ty).ok_or_else(|| {
            ExprError::new(
                "NORN-FLOW-TYPE",
                "nullish coalescing fallback must match the optional inner CoreType",
            )
        })?;
        self.bind(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
        )
    }

    pub(super) fn lower_record(
        &mut self,
        entries: &[(String, Expr)],
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let mut fields = BTreeMap::new();
        let mut members = BTreeMap::new();
        for (key, value) in entries {
            let (id, ty) = self.lower(value, depth)?;
            fields.insert(key.clone(), id);
            members.insert(key.clone(), ty);
        }
        self.bind(CoreType::Record { members }, Op::Record { fields })
    }

    pub(super) fn lower_list(
        &mut self,
        items: &[Expr],
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        if items.is_empty() {
            return Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "empty list literal has no inferred CoreProgram element type",
            ));
        }
        let mut ids = Vec::with_capacity(items.len());
        let mut elem_ty: Option<CoreType> = None;
        for item in items {
            let (id, ty) = self.lower(item, depth)?;
            let next_ty = match elem_ty {
                None => ty,
                Some(prev) => {
                    if let Some(joined) = join_core_types(&prev, &ty) {
                        joined
                    } else if let Some(retyped) = retype_in(&mut self.lets, id, &prev)? {
                        join_core_types(&prev, &retyped).ok_or_else(|| {
                            ExprError::new(
                                "NORN-FLOW-TYPE",
                                "list elements must share a single CoreType",
                            )
                        })?
                    } else {
                        return Err(ExprError::new(
                            "NORN-FLOW-TYPE",
                            "list elements must share a single CoreType",
                        ));
                    }
                }
            };
            elem_ty = Some(next_ty);
            ids.push(id);
        }
        let elem =
            elem_ty.ok_or_else(|| ExprError::new("NORN-FLOW-EXPRESSION", "empty list literal"))?;
        let max_len = u32::try_from(ids.len()).map_err(|_err| {
            ExprError::new("NORN-FLOW-UNBOUNDED", "list literal exceeds item bound")
        })?;
        self.bind(
            CoreType::List {
                elem: Box::new(elem),
                max_len,
            },
            Op::List { items: ids },
        )
    }

    pub(super) fn lower_closure(
        &mut self,
        func: ClosureFn,
        list: &Expr,
        binder: BinderId,
        body: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        match func {
            ClosureFn::All | ClosureFn::Some => {
                let (list_id, list_ty) = self.lower(list, depth)?;
                let CoreType::List { elem, .. } = list_ty else {
                    return Err(ExprError::new(
                        "NORN-FLOW-TYPE",
                        "closure requires a bounded list",
                    ));
                };
                let is_all = func == ClosureFn::All;
                let (init, _) = self.bind(
                    CoreType::Bool,
                    Op::Const {
                        value: Literal::Bool(is_all),
                    },
                )?;
                let acc = self.fresh()?;
                let elem_id = self.fresh()?;
                let outer = std::mem::take(&mut self.lets);
                self.binders.push((binder, elem_id, *elem));
                let step_res = (|| -> Result<ValueId, ExprError> {
                    let (pred_id, pred_ty) = self.lower(body, depth)?;
                    expect_bool(&pred_ty)?;
                    let fun = if is_all { BinOp::And } else { BinOp::Or };
                    let (combined, _) = self.bind(
                        CoreType::Bool,
                        Op::Bin {
                            fun,
                            lhs: acc,
                            rhs: pred_id,
                        },
                    )?;
                    Ok(combined)
                })();
                self.binders.pop();
                let step_lets = std::mem::replace(&mut self.lets, outer);
                let step = Block {
                    lets: step_lets,
                    result: step_res?,
                };
                self.bind(
                    CoreType::Bool,
                    Op::Fold {
                        list: list_id,
                        init,
                        acc,
                        elem: elem_id,
                        step,
                    },
                )
            }
            ClosureFn::Count => self.lower_count_fold(list, binder, body, depth),
            ClosureFn::Map | ClosureFn::Filter => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                format!(
                    "unfused {} closure has no direct CoreProgram list builder; use sum(map(...)) or len(filter(...))",
                    func.wire_str()
                ),
            )),
        }
    }

    pub(super) fn lower_count_fold(
        &mut self,
        list: &Expr,
        binder: BinderId,
        body: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let list = self.lower(list, depth)?;
        if let Some(tally) = self.try_tally_count(&list, binder, body, depth)? {
            return Ok(tally);
        }
        let (list_id, list_ty) = list;
        let CoreType::List { elem, .. } = list_ty else {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "count/filter requires a bounded list",
            ));
        };
        let (init, _) = self.bind(
            CoreType::Int(IntRange { lo: 0, hi: 0 }),
            Op::Const {
                value: Literal::Int(0),
            },
        )?;
        let acc_ty = CoreType::Int(IntRange {
            lo: 0,
            hi: i64::MAX,
        });
        let acc = self.fresh()?;
        let elem_id = self.fresh()?;
        let outer = std::mem::take(&mut self.lets);
        self.binders.push((binder, elem_id, *elem));
        let step_res = (|| -> Result<ValueId, ExprError> {
            let (cond, cond_ty) = self.lower(body, depth)?;
            expect_bool(&cond_ty)?;
            let step_outer = std::mem::take(&mut self.lets);
            let inc_res = (|| -> Result<ValueId, ExprError> {
                let (one, _) = self.bind(
                    CoreType::Int(IntRange { lo: 1, hi: 1 }),
                    Op::Const {
                        value: Literal::Int(1),
                    },
                )?;
                let (sum, _) = self.bind(
                    acc_ty.clone(),
                    Op::Bin {
                        fun: BinOp::Add,
                        lhs: acc,
                        rhs: one,
                    },
                )?;
                Ok(sum)
            })();
            let then_lets = std::mem::replace(&mut self.lets, step_outer);
            let then = Block {
                lets: then_lets,
                result: inc_res?,
            };
            let otherwise = Block {
                lets: Vec::new(),
                result: acc,
            };
            let (if_id, _) = self.bind(
                acc_ty.clone(),
                Op::If {
                    cond,
                    then,
                    otherwise,
                },
            )?;
            Ok(if_id)
        })();
        self.binders.pop();
        let step_lets = std::mem::replace(&mut self.lets, outer);
        let step = Block {
            lets: step_lets,
            result: step_res?,
        };
        self.bind(
            acc_ty,
            Op::Fold {
                list: list_id,
                init,
                acc,
                elem: elem_id,
                step,
            },
        )
    }

    fn lower_sum(&mut self, arg: &Expr, depth: usize) -> Result<Lowered, ExprError> {
        if let Expr::Closure {
            func: ClosureFn::Map,
            list,
            binder,
            body,
        } = arg
        {
            return self.lower_sum_fold(list, Some((*binder, body)), depth);
        }
        self.lower_sum_fold(arg, None, depth)
    }

    fn lower_sum_fold(
        &mut self,
        list: &Expr,
        mapped: Option<(BinderId, &Expr)>,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let list = self.lower(list, depth)?;
        self.fold_sum(list, mapped, depth)
    }

    pub(super) fn fold_sum(
        &mut self,
        (list_id, list_ty): Lowered,
        mapped: Option<(BinderId, &Expr)>,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let CoreType::List { elem, .. } = list_ty else {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "sum requires a bounded list",
            ));
        };
        let acc = self.fresh()?;
        let elem_id = self.fresh()?;
        let outer = std::mem::take(&mut self.lets);
        let mapped_res = if let Some((binder, body)) = mapped {
            self.binders.push((binder, elem_id, *elem));
            let res = self.lower(body, depth);
            self.binders.pop();
            res
        } else {
            Ok((elem_id, *elem))
        };
        let mut step_lets = std::mem::replace(&mut self.lets, outer);
        let (val_id, val_ty) = mapped_res?;

        let (init_ty, init_lit, acc_ty) = sum_accumulator_shape(&val_ty).ok_or_else(|| {
            ExprError::new(
                "NORN-FLOW-TYPE",
                "sum requires integer, exact decimal, or quantity elements",
            )
        })?;
        let (init, _) = self.bind(init_ty, Op::Const { value: init_lit })?;

        let add_id = self.fresh()?;
        step_lets.push(Let {
            id: add_id,
            ty: acc_ty.clone(),
            op: Op::Bin {
                fun: BinOp::Add,
                lhs: acc,
                rhs: val_id,
            },
        });
        let step = Block {
            lets: step_lets,
            result: add_id,
        };
        self.bind(
            acc_ty,
            Op::Fold {
                list: list_id,
                init,
                acc,
                elem: elem_id,
                step,
            },
        )
    }

    pub(super) fn lower_call(
        &mut self,
        func: CallFn,
        args: &[Expr],
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        match (func, args) {
            (CallFn::Sum, [arg]) => self.lower_sum(arg, depth),
            (CallFn::Len, [arg]) => {
                if let Expr::Closure {
                    func: ClosureFn::Filter,
                    list,
                    binder,
                    body,
                } = arg
                {
                    return self.lower_count_fold(list, *binder, body, depth);
                }
                let (val_id, val_ty) = self.lower(arg, depth)?;
                let max = match val_ty {
                    CoreType::Text { max_bytes } => max_bytes,
                    CoreType::List { max_len, .. } => max_len,
                    CoreType::Bool
                    | CoreType::Int(_)
                    | CoreType::Decimal(_)
                    | CoreType::Quantity(_)
                    | CoreType::Currency
                    | CoreType::Enum { .. }
                    | CoreType::Instant
                    | CoreType::Date
                    | CoreType::Duration
                    | CoreType::Option { .. }
                    | CoreType::Record { .. }
                    | CoreType::JsonExt => {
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
                let (id, ty) = self.lower(arg, depth)?;
                if ty == CoreType::Date {
                    Ok((id, ty))
                } else {
                    Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        "runtime date parsing from text is not supported in typed CoreProgram laws; declare the property with Norn.date()",
                    ))
                }
            }
            (CallFn::Timestamp, [arg]) => {
                let (id, ty) = self.lower(arg, depth)?;
                if ty == CoreType::Instant {
                    Ok((id, ty))
                } else {
                    Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        "runtime timestamp parsing from text is not supported in typed CoreProgram laws; declare the property with Norn.timestamp()",
                    ))
                }
            }
            (CallFn::DateBefore | CallFn::TimestampBefore, [a, b]) => {
                self.lower_compare(CompareOp::Lt, a, b, depth)
            }
            (CallFn::TimestampAtOrBefore, [a, b]) => self.lower_compare(CompareOp::Le, a, b, depth),
            (CallFn::Trim, [arg]) => self.lower_trim(arg, depth),
            (CallFn::StartsWith, [text, prefix]) => self.lower_starts_with(text, prefix, depth),
            (CallFn::Take, [text, count_expr]) => self.lower_take(text, count_expr, depth),
            (CallFn::DaysBetween, [from, to]) => self.lower_days_between(from, to, depth),
            (CallFn::AddDays, [date, days]) => self.lower_add_days(date, days, depth),
            (CallFn::AddSeconds, [instant, seconds]) => {
                self.lower_add_seconds(instant, seconds, depth)
            }
            (CallFn::ResolveLocalTimestamp, [local, zone, policy]) => {
                self.lower_resolve_local_timestamp(local, zone, policy, depth)
            }
            (CallFn::IntervalsOverlap, [a_start, a_end, b_start, b_end]) => {
                let a_start = self.lower_instant(a_start, depth, "intervalsOverlap")?;
                let a_end = self.lower_instant(a_end, depth, "intervalsOverlap")?;
                let b_start = self.lower_instant(b_start, depth, "intervalsOverlap")?;
                let b_end = self.lower_instant(b_end, depth, "intervalsOverlap")?;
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
            (CallFn::Concat, [a, b]) => self.lower_binary(BinaryOp::Add, a, b, depth),
            (CallFn::TryMul, [a, b]) => self.lower_try_mul(a, b, depth),
            (CallFn::NearestQuotients, [a, b]) => self.lower_nearest_quotients(a, b, depth),
            (
                CallFn::SecondsBetween
                | CallFn::EndsWith
                | CallFn::Contains
                | CallFn::Lower
                | CallFn::Upper
                | CallFn::Round
                | CallFn::Floor
                | CallFn::IntervalGapSeconds
                | CallFn::IntervalIntersectionSeconds,
                _,
            ) => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                format!(
                    "{} has no typed CoreProgram operation yet and cannot be lowered in a law predicate",
                    func.wire_str()
                ),
            )),
            (
                CallFn::Sum
                | CallFn::Len
                | CallFn::Date
                | CallFn::Timestamp
                | CallFn::DateBefore
                | CallFn::TimestampBefore
                | CallFn::TimestampAtOrBefore
                | CallFn::Trim
                | CallFn::StartsWith
                | CallFn::Take
                | CallFn::DaysBetween
                | CallFn::AddDays
                | CallFn::AddSeconds
                | CallFn::ResolveLocalTimestamp
                | CallFn::IntervalsOverlap
                | CallFn::Concat
                | CallFn::TryMul
                | CallFn::NearestQuotients,
                _,
            ) => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                format!("unexpected arity for {}", func.wire_str()),
            )),
        }
    }

    fn lower_trim(&mut self, arg: &Expr, depth: usize) -> Result<Lowered, ExprError> {
        let (arg_id, max_bytes) = self.lower_text(arg, depth, "trim")?;
        self.bind(
            CoreType::Text { max_bytes },
            Op::Un {
                fun: UnOp::Trim,
                arg: arg_id,
            },
        )
    }

    fn lower_starts_with(
        &mut self,
        text: &Expr,
        prefix: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (text_id, _) = self.lower_text(text, depth, "startsWith")?;
        let (prefix_id, _) = self.lower_text(prefix, depth, "startsWith")?;
        self.bind(
            CoreType::Bool,
            Op::StartsWith {
                text: text_id,
                prefix: prefix_id,
            },
        )
    }

    fn lower_take(
        &mut self,
        text: &Expr,
        count_expr: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (text_id, max_bytes) = self.lower_text(text, depth, "take")?;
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

    fn lower_days_between(
        &mut self,
        from: &Expr,
        to: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let from_id = self.lower_date(from, depth, "daysBetween")?;
        let to_id = self.lower_date(to, depth, "daysBetween")?;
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

    fn lower_add_days(
        &mut self,
        date: &Expr,
        days: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let date_id = self.lower_date(date, depth, "addDays")?;
        let days_id = self.lower_int(days, depth, "addDays")?;
        self.bind(
            CoreType::Date,
            Op::AddDays {
                date: date_id,
                days: days_id,
            },
        )
    }

    fn lower_add_seconds(
        &mut self,
        instant: &Expr,
        seconds: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let instant_id = self.lower_instant(instant, depth, "addSeconds")?;
        let seconds_id = self.lower_int(seconds, depth, "addSeconds")?;
        self.bind(
            CoreType::Instant,
            Op::AddSeconds {
                instant: instant_id,
                seconds: seconds_id,
            },
        )
    }

    fn lower_resolve_local_timestamp(
        &mut self,
        local: &Expr,
        zone: &Expr,
        policy: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (local_id, _) = self.lower_text(local, depth, "resolveLocalTimestamp")?;
        let (zone_id, _) = self.lower_text(zone, depth, "resolveLocalTimestamp")?;
        let policy_id = self.lower_dst_policy(policy, depth)?;
        self.bind(
            CoreType::Instant,
            Op::ResolveLocalTimestamp {
                local: local_id,
                zone: zone_id,
                policy: policy_id,
            },
        )
    }

    fn lower_text(
        &mut self,
        expr: &Expr,
        depth: usize,
        op_name: &str,
    ) -> Result<(ValueId, u32), ExprError> {
        let (id, ty) = self.lower(expr, depth)?;
        let CoreType::Text { max_bytes } = ty else {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                format!("{op_name} requires a text operand"),
            ));
        };
        Ok((id, max_bytes))
    }

    fn lower_dst_policy(&mut self, expr: &Expr, depth: usize) -> Result<ValueId, ExprError> {
        if let Expr::Literal(Value::String(policy)) = expr {
            if !is_valid_dst_policy(policy) {
                return Err(ExprError::new(
                    "NORN-FLOW-LITERAL",
                    format!(
                        "resolveLocalTimestamp DST policy must be \"reject\", \"earlier\", or \"later\", not {policy:?}"
                    ),
                ));
            }
            let (id, _) = self.lower_text(expr, depth, "resolveLocalTimestamp")?;
            return Ok(id);
        }
        let (id, ty) = self.lower(expr, depth)?;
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

    fn lower_date(
        &mut self,
        expr: &Expr,
        depth: usize,
        op_name: &str,
    ) -> Result<ValueId, ExprError> {
        let (id, ty) = self.lower(expr, depth)?;
        if ty != CoreType::Date {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                format!("{op_name} requires a Date operand"),
            ));
        }
        Ok(id)
    }

    fn lower_instant(
        &mut self,
        expr: &Expr,
        depth: usize,
        op_name: &str,
    ) -> Result<ValueId, ExprError> {
        let (id, ty) = self.lower(expr, depth)?;
        if ty != CoreType::Instant {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                format!("{op_name} requires a timestamp (Instant) operand"),
            ));
        }
        Ok(id)
    }

    fn lower_int(
        &mut self,
        expr: &Expr,
        depth: usize,
        op_name: &str,
    ) -> Result<ValueId, ExprError> {
        let (id, ty) = self.lower(expr, depth)?;
        if !matches!(ty, CoreType::Int(_)) {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                format!("{op_name} requires an integer operand"),
            ));
        }
        Ok(id)
    }

    pub(super) fn align_operands(
        &mut self,
        lhs: Lowered,
        rhs: Lowered,
    ) -> Result<(Lowered, Lowered), ExprError> {
        if let Some(retyped) = retype_in(&mut self.lets, rhs.0, &lhs.1)? {
            return Ok((lhs, (rhs.0, retyped)));
        }
        if let Some(retyped) = retype_in(&mut self.lets, lhs.0, &rhs.1)? {
            return Ok(((lhs.0, retyped), rhs));
        }
        Ok((lhs, rhs))
    }
}

fn is_valid_dst_policy(policy: &str) -> bool {
    matches!(policy, "reject" | "earlier" | "later")
}

fn parse_static_take_count(expr: &Expr) -> Result<u32, ExprError> {
    let Expr::Literal(Value::Number(num)) = expr else {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            format!("take requires a static integer literal count in 0..={MAX_TAKE_COUNT}"),
        ));
    };
    let Some(raw) = num.as_i64() else {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            format!("take requires a static integer literal count in 0..={MAX_TAKE_COUNT}"),
        ));
    };
    let Ok(count) = u32::try_from(raw) else {
        return Err(ExprError::new(
            "NORN-FLOW-UNBOUNDED",
            format!("take count must be between 0 and {MAX_TAKE_COUNT} Unicode scalar values"),
        ));
    };
    if count > MAX_TAKE_COUNT {
        return Err(ExprError::new(
            "NORN-FLOW-UNBOUNDED",
            format!("take count {count} exceeds static cap {MAX_TAKE_COUNT}"),
        ));
    }
    Ok(count)
}
