//! Typed [`CoreProgram`] operation lowering, literal retyping, numeric/branch
//! type joins, and constant/ledger/flow [`CoreProgram`] builders.
//!
//! Split out of [`super::expr_render`] to keep every module under 800 LOC.
//! No ZEN lexer or parser remains in this module.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, ScaledOp, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{DecimalLiteral, PropertyId, Rounding};
use serde_json::Value;

use self::calls::{
    arith_result_type, join_blocks, join_core_types, retype_in, sum_accumulator_shape,
};
use super::expr::{BinaryOp, BinderId, ClosureFn, CompareOp, Expr, ExprError, LogicalOp, Scope};
use super::expr_render::{
    CoreLowerer, Lowered, branch_scope, default_text_max_bytes, widest_decimal,
};

pub(super) fn expect_bool(ty: &CoreType) -> Result<(), ExprError> {
    if *ty == CoreType::Bool {
        Ok(())
    } else {
        Err(ExprError::new(
            "NORN-FLOW-TYPE",
            "expected a boolean operand in CoreProgram",
        ))
    }
}

impl CoreLowerer {
    pub(super) fn lower_logical(
        &mut self,
        op: LogicalOp,
        left: &Expr,
        right: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (lhs, lty) = self.lower(left, scope, depth)?;
        expect_bool(&lty)?;
        let narrowed = branch_scope(left, op == LogicalOp::And, scope);
        let rhs_scope = narrowed.as_ref().unwrap_or(scope);
        let (then, otherwise) = match op {
            LogicalOp::And => {
                let (rhs_block, rty) = self.lower_block(right, rhs_scope, depth)?;
                expect_bool(&rty)?;
                let false_block = self.const_bool_block(false)?;
                (rhs_block, false_block)
            }
            LogicalOp::Or => {
                let true_block = self.const_bool_block(true)?;
                let (rhs_block, rty) = self.lower_block(right, rhs_scope, depth)?;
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

    pub(super) fn lower_compare(
        &mut self,
        op: CompareOp,
        left: &Expr,
        right: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        if matches!(op, CompareOp::Eq | CompareOp::Ne) {
            let null_target = if matches!(right, Expr::Literal(Value::Null)) {
                Some(left)
            } else if matches!(left, Expr::Literal(Value::Null)) {
                Some(right)
            } else {
                None
            };
            if let Some(target) = null_target {
                let (val_id, val_ty) = self.lower(target, scope, depth)?;
                if matches!(val_ty, CoreType::Option { .. }) {
                    let (is_some, _) = self.bind(
                        CoreType::Bool,
                        Op::Un {
                            fun: UnOp::IsSome,
                            arg: val_id,
                        },
                    )?;
                    return if op == CompareOp::Ne {
                        Ok((is_some, CoreType::Bool))
                    } else {
                        self.bind(
                            CoreType::Bool,
                            Op::Un {
                                fun: UnOp::Not,
                                arg: is_some,
                            },
                        )
                    };
                }
            }
        }
        let lhs = self.lower(left, scope, depth)?;
        let rhs = self.lower(right, scope, depth)?;
        let (lhs, rhs) = self.align_operands(lhs, rhs)?;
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

    fn try_lower_text_concat(
        &mut self,
        lhs: &Lowered,
        rhs: &Lowered,
    ) -> Result<Option<Lowered>, ExprError> {
        let Some((lhs_bytes, lhs_opt)) = text_or_opt_text_bytes(&lhs.1) else {
            return Ok(None);
        };
        let Some((rhs_bytes, rhs_opt)) = text_or_opt_text_bytes(&rhs.1) else {
            return Ok(None);
        };
        let lhs_id = if lhs_opt {
            self.bind(
                CoreType::Text {
                    max_bytes: lhs_bytes,
                },
                Op::Unwrap { value: lhs.0 },
            )?
            .0
        } else {
            lhs.0
        };
        let rhs_id = if rhs_opt {
            self.bind(
                CoreType::Text {
                    max_bytes: rhs_bytes,
                },
                Op::Unwrap { value: rhs.0 },
            )?
            .0
        } else {
            rhs.0
        };
        self.bind(
            CoreType::Text {
                max_bytes: lhs_bytes.saturating_add(rhs_bytes),
            },
            Op::Bin {
                fun: BinOp::Add,
                lhs: lhs_id,
                rhs: rhs_id,
            },
        )
        .map(Some)
    }

    pub(super) fn lower_binary(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        match op {
            BinaryOp::In => self.lower_in(left, right, scope, depth),
            BinaryOp::Div => {
                let Some(profile) = self.scaled else {
                    return Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        "division in typed CoreProgram requires explicit scale and rounding (Norn.round)",
                    ));
                };
                let (lhs_id, lhs_ty) = self.lower(left, scope, depth)?;
                let (rhs_id, rhs_ty) = self.lower(right, scope, depth)?;
                let (lhs, rhs) = self.align_operands((lhs_id, lhs_ty), (rhs_id, rhs_ty))?;
                if !is_numeric_core_ty(&lhs.1) || !is_numeric_core_ty(&rhs.1) {
                    return Err(ExprError::new(
                        "NORN-FLOW-TYPE",
                        "scaled division requires numeric operands",
                    ));
                }
                let out_ty = CoreType::Decimal(Box::new(widest_decimal(profile.scale)));
                self.bind(
                    out_ty,
                    Op::ScaledBinary {
                        fun: ScaledOp::Divide,
                        lhs: lhs.0,
                        rhs: rhs.0,
                        scale: profile.scale,
                        rounding: profile.rounding,
                    },
                )
            }
            BinaryOp::Rem => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "remainder (%) is not supported in typed CoreProgram",
            )),
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let (lhs_id, lhs_ty) = self.lower(left, scope, depth)?;
                let (rhs_id, rhs_ty) = self.lower(right, scope, depth)?;
                let preserve_int_scale = op == BinaryOp::Mul
                    && matches!(
                        (&lhs_ty, &rhs_ty),
                        (
                            CoreType::Decimal(_) | CoreType::Quantity(_),
                            CoreType::Int(_)
                        ) | (
                            CoreType::Int(_),
                            CoreType::Decimal(_) | CoreType::Quantity(_)
                        )
                    );
                let (lhs, rhs) = if preserve_int_scale {
                    ((lhs_id, lhs_ty), (rhs_id, rhs_ty))
                } else {
                    self.align_operands((lhs_id, lhs_ty), (rhs_id, rhs_ty))?
                };
                if op == BinaryOp::Add
                    && let Some(concat) = self.try_lower_text_concat(&lhs, &rhs)?
                {
                    return Ok(concat);
                }
                if let Some(profile) = self.scaled
                    && !matches!((&lhs.1, &rhs.1), (CoreType::Int(_), CoreType::Int(_)))
                    && is_numeric_core_ty(&lhs.1)
                    && is_numeric_core_ty(&rhs.1)
                {
                    let fun = match op {
                        BinaryOp::Add => ScaledOp::Add,
                        BinaryOp::Sub => ScaledOp::Subtract,
                        BinaryOp::Mul => ScaledOp::Multiply,
                        BinaryOp::Div | BinaryOp::Rem | BinaryOp::In => {
                            return Err(ExprError::new(
                                "NORN-FLOW-EXPRESSION",
                                "unsupported scaled binary operator",
                            ));
                        }
                    };
                    let out_ty = CoreType::Decimal(Box::new(widest_decimal(profile.scale)));
                    return self.bind(
                        out_ty,
                        Op::ScaledBinary {
                            fun,
                            lhs: lhs.0,
                            rhs: rhs.0,
                            scale: profile.scale,
                            rounding: profile.rounding,
                        },
                    );
                }
                let fun = match op {
                    BinaryOp::Add => BinOp::Add,
                    BinaryOp::Sub => BinOp::Sub,
                    BinaryOp::Mul => BinOp::Mul,
                    BinaryOp::Div | BinaryOp::Rem | BinaryOp::In => {
                        return Err(ExprError::new(
                            "NORN-FLOW-EXPRESSION",
                            "unsupported binary operator in typed CoreProgram",
                        ));
                    }
                };
                let result_ty = arith_result_type(fun, &lhs.1, &rhs.1).ok_or_else(|| {
                    ExprError::new(
                        "NORN-FLOW-TYPE",
                        "arithmetic operands must share compatible exact numeric types",
                    )
                })?;
                self.bind(
                    result_ty,
                    Op::Bin {
                        fun,
                        lhs: lhs.0,
                        rhs: rhs.0,
                    },
                )
            }
        }
    }

    fn lower_in(
        &mut self,
        left: &Expr,
        right: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let needle = self.lower(left, scope, depth)?;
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
                let candidate = self.lower(item, scope, depth)?;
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
        let (list_expr, mapped) = match right {
            Expr::Closure {
                func: ClosureFn::Map,
                list,
                binder,
                body,
            } => (list.as_ref(), Some((*binder, body.as_ref()))),
            other => (other, None),
        };
        let (list_id, list_ty) = self.lower(list_expr, scope, depth)?;
        let CoreType::List { elem, .. } = list_ty else {
            return Err(ExprError::new(
                "NORN-FLOW-TYPE",
                "membership (`in`) requires a list",
            ));
        };
        let (init, _) = self.bind(
            CoreType::Bool,
            Op::Const {
                value: Literal::Bool(false),
            },
        )?;
        let acc = self.fresh()?;
        let elem_id = self.fresh()?;
        let outer = std::mem::take(&mut self.lets);
        let step_res = (|| -> Result<ValueId, ExprError> {
            let candidate = if let Some((binder, body)) = mapped {
                self.binders.push((binder, elem_id, *elem));
                let res = self.lower(body, scope, depth);
                self.binders.pop();
                res?
            } else {
                (elem_id, *elem)
            };
            let (lhs, rhs) = self.align_operands(needle, candidate)?;
            let (eq, _) = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun: BinOp::Eq,
                    lhs: lhs.0,
                    rhs: rhs.0,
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

    pub(super) fn lower_conditional(
        &mut self,
        condition: &Expr,
        yes: &Expr,
        no: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (cond, cond_ty) = self.lower(condition, scope, depth)?;
        expect_bool(&cond_ty)?;
        let yes_narrow = branch_scope(condition, true, scope);
        let no_narrow = branch_scope(condition, false, scope);
        let (mut then_block, yes_ty) =
            self.lower_block(yes, yes_narrow.as_ref().unwrap_or(scope), depth)?;
        let (mut else_block, no_ty) =
            self.lower_block(no, no_narrow.as_ref().unwrap_or(scope), depth)?;
        let ty = join_blocks(&mut then_block, &yes_ty, &mut else_block, &no_ty)?;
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
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (val_id, val_ty) = self.lower(value, scope, depth)?;
        let CoreType::Option { inner } = val_ty else {
            return Ok((val_id, val_ty));
        };
        let (is_some, _) = self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::IsSome,
                arg: val_id,
            },
        )?;
        let outer = std::mem::take(&mut self.lets);
        let unwrap_res = self.bind(inner.as_ref().clone(), Op::Unwrap { value: val_id });
        let then_lets = std::mem::replace(&mut self.lets, outer);
        let (unwrap_id, unwrap_ty) = unwrap_res?;
        let mut then_block = Block {
            lets: then_lets,
            result: unwrap_id,
        };
        let (mut else_block, fb_ty) = self.lower_block(fallback, scope, depth)?;
        let joined = join_blocks(&mut then_block, &unwrap_ty, &mut else_block, &fb_ty)?;
        self.bind(
            joined,
            Op::If {
                cond: is_some,
                then: then_block,
                otherwise: else_block,
            },
        )
    }

    pub(super) fn lower_record(
        &mut self,
        entries: &[(String, Expr)],
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let mut fields = BTreeMap::new();
        let mut members = BTreeMap::new();
        for (key, value) in entries {
            let (id, ty) = self.lower(value, scope, depth)?;
            fields.insert(key.clone(), id);
            members.insert(key.clone(), ty);
        }
        self.bind(CoreType::Record { members }, Op::Record { fields })
    }

    pub(super) fn lower_list(
        &mut self,
        items: &[Expr],
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        if items.is_empty() {
            return self.bind(
                CoreType::List {
                    elem: Box::new(CoreType::JsonExt),
                    max_len: 0,
                },
                Op::List { items: Vec::new() },
            );
        }
        let mut ids = Vec::with_capacity(items.len());
        let mut elem_ty: Option<CoreType> = None;
        for item in items {
            let (id, ty) = self.lower(item, scope, depth)?;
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
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        match func {
            ClosureFn::All | ClosureFn::Some => {
                let (list_id, list_ty) = self.lower(list, scope, depth)?;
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
                    let (pred_id, pred_ty) = self.lower(body, scope, depth)?;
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
            ClosureFn::Count => self.lower_count_fold(list, binder, body, scope, depth),
            ClosureFn::Map | ClosureFn::Filter => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                format!(
                    "unfused {} closure has no direct CoreProgram list builder; use sum(map(...)) or len(filter(...))",
                    func.wire_str()
                ),
            )),
        }
    }

    fn lower_count_fold(
        &mut self,
        list: &Expr,
        binder: BinderId,
        body: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (list_id, list_ty) = self.lower(list, scope, depth)?;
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
            let (cond, cond_ty) = self.lower(body, scope, depth)?;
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

    fn lower_sum_fold(
        &mut self,
        list: &Expr,
        mapped: Option<(BinderId, &Expr)>,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let (list_id, list_ty) = self.lower(list, scope, depth)?;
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
            let res = self.lower(body, scope, depth);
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
}

fn is_numeric_core_ty(ty: &CoreType) -> bool {
    matches!(
        ty,
        CoreType::Int(_) | CoreType::Decimal(_) | CoreType::Quantity(_)
    )
}

/// Builds a parameter-free constant text [`CoreProgram`].
#[must_use]
pub(crate) fn core_const_text(text: &str) -> CoreProgram {
    let max_bytes = u32::try_from(text.len()).unwrap_or_else(|_| default_text_max_bytes());
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Text { max_bytes },
                op: Op::Const {
                    value: Literal::Text(text.to_owned()),
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

/// Builds a parameter-free constant enum [`CoreProgram`].
#[must_use]
pub(crate) fn core_const_enum(value: &str, allowed: &[&str]) -> CoreProgram {
    let values: BTreeSet<String> = allowed.iter().map(|s| (*s).to_owned()).collect();
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Enum { values },
                op: Op::Const {
                    value: Literal::Enum(value.to_owned()),
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

/// Builds a parameter-free constant integer [`CoreProgram`].
#[must_use]
pub(crate) fn core_const_int(value: i64) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Int(IntRange {
                    lo: value,
                    hi: value,
                }),
                op: Op::Const {
                    value: Literal::Int(value),
                },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

/// Builds a parameter-free empty list [`CoreProgram`] with element type `elem`.
#[must_use]
pub(crate) fn core_empty_list(elem: CoreType) -> CoreProgram {
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::List {
                    elem: Box::new(elem),
                    max_len: 0,
                },
                op: Op::List { items: Vec::new() },
            }],
            result: ValueId::from_raw(0),
        },
    }
}

/// Lowers an exact decimal input field `input.<field>` at `scale` to an exact
/// scale-0 unscaled decimal [`CoreProgram`], trapping with `RoundingRequired`
/// if fractional digits exceed `scale`.
#[must_use]
pub(crate) fn decimal_to_unscaled_core(field: &str, scale: usize) -> CoreProgram {
    let scale_u8 = u8::try_from(scale).unwrap_or(18).min(18);
    let mut in_dec = widest_decimal(scale_u8);
    in_dec.rounding = Some(Rounding::Refuse);
    let read_let = Let {
        id: ValueId::from_raw(0),
        ty: CoreType::Decimal(Box::new(in_dec)),
        op: Op::Read {
            path: ReadPath {
                alias: "input".to_owned(),
                hops: Vec::new(),
                property: PropertyId(field.to_owned()),
            },
        },
    };
    let unit_step = if scale_u8 == 0 {
        DecimalLiteral("1".to_owned())
    } else {
        DecimalLiteral(format!(
            "0.{}1",
            "0".repeat(usize::from(scale_u8.saturating_sub(1)))
        ))
    };
    let den_let = Let {
        id: ValueId::from_raw(1),
        ty: CoreType::Decimal(Box::new(DecimalTy {
            scale: scale_u8,
            lo: unit_step.clone(),
            hi: unit_step.clone(),
            rounding: None,
        })),
        op: Op::Const {
            value: Literal::Decimal(unit_step),
        },
    };
    let mut out_dec = widest_decimal(0);
    out_dec.rounding = Some(Rounding::Refuse);
    let div_let = Let {
        id: ValueId::from_raw(2),
        ty: CoreType::Decimal(Box::new(out_dec)),
        op: Op::Div {
            num: ValueId::from_raw(0),
            den: ValueId::from_raw(1),
            rounding: Rounding::Refuse,
            scale: 0,
        },
    };
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![read_let, den_let, div_let],
            result: ValueId::from_raw(2),
        },
    }
}

fn text_or_opt_text_bytes(ty: &CoreType) -> Option<(u32, bool)> {
    if let CoreType::Text { max_bytes } = ty {
        Some((*max_bytes, false))
    } else if let CoreType::Option { inner } = ty
        && let CoreType::Text { max_bytes } = inner.as_ref()
    {
        Some((*max_bytes, true))
    } else {
        None
    }
}

mod calls;
mod temporal;
