//! Lower the checked row-expression subset ([`RowExpr`]) to a v2 typed
//! A-normal-form [`CoreProgram`](norn_ir::v2::core::CoreProgram).
//!
//! Columns become parameters (in column-name order) typed by the caller's
//! column map. Arithmetic results take the widest refinement of their kind
//! (`i64`, or a 96-bit decimal at the result scale), so range, overflow and
//! totality are decided by the core checker, never assumed here. `??`
//! lowers to `IsSome`/`Unwrap` under an `If`, and `x == null` to `IsSome`.
//! Every other construct returns an explicit
//! [`Unsupported`](crate::lower_core::Unsupported).

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, UnitRef};

use crate::row_tree::{RowArithmetic, RowComparison, RowExpr};

/// A construct outside the lowerable fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    /// The construct, as a stable slug.
    pub construct: &'static str,
    pub detail: String,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "unsupported {}: {}", self.construct, self.detail)
    }
}

impl std::error::Error for Unsupported {}

fn unsupported(construct: &'static str, detail: impl Into<String>) -> Unsupported {
    Unsupported {
        construct,
        detail: detail.into(),
    }
}

/// A lowered program and the declared type of its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredCore {
    pub program: CoreProgram,
    pub output: CoreType,
}

/// Lower `expr` with `root.<column>` reads typed by `columns`.
///
/// # Errors
///
/// [`Unsupported`] for a construct or type combination outside the fragment.
pub fn lower_core(
    expr: &RowExpr,
    columns: &BTreeMap<String, CoreType>,
) -> Result<LoweredCore, Unsupported> {
    let mut lower = Lower {
        columns,
        params: IdxVec::new(),
        param_of: BTreeMap::new(),
        next: 0,
        lets: Vec::new(),
    };
    for (name, ty) in columns {
        let id = lower
            .params
            .push(norn_ir::v2::core::Param {
                name: name.clone(),
                ty: ty.clone(),
            })
            .map_err(|error| unsupported("size", error.to_string()))?;
        lower.param_of.insert(name.clone(), id);
    }
    let (result, output) = lower.lower(expr)?;
    Ok(LoweredCore {
        program: CoreProgram {
            params: lower.params,
            tables: IdxVec::new(),
            body: Block {
                lets: lower.lets,
                result,
            },
        },
        output,
    })
}

/// Parse `source`, project it onto [`RowExpr`] rooted at `root`, and lower it.
///
/// # Errors
///
/// [`Unsupported`] for malformed source, a construct outside the row subset,
/// or one outside the lowerable fragment.
pub fn lower_core_source(
    source: &str,
    root: &str,
    columns: &BTreeMap<String, CoreType>,
) -> Result<LoweredCore, Unsupported> {
    match crate::row_expression(source, root) {
        Ok(Some(expr)) => lower_core(&expr, columns),
        Ok(None) => Err(unsupported(
            "construct",
            "outside the row-expression subset",
        )),
        Err(error) => Err(unsupported("syntax", error.to_string())),
    }
}

const MAX_MANTISSA_DIGITS: &str = "79228162514264337593543950335";

fn widest(scale: u8) -> Result<DecimalTy, Unsupported> {
    let split = MAX_MANTISSA_DIGITS
        .len()
        .checked_sub(usize::from(scale))
        .filter(|_| scale <= 28)
        .ok_or_else(|| unsupported("scale", format!("scale {scale} exceeds 28")))?;
    let (whole, frac) = MAX_MANTISSA_DIGITS.split_at(split);
    let hi = if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    };
    Ok(DecimalTy {
        scale,
        lo: DecimalLiteral(format!("-{hi}")),
        hi: DecimalLiteral(hi),
        rounding: None,
    })
}

const WIDE_INT: CoreType = CoreType::Int(IntRange {
    lo: i64::MIN,
    hi: i64::MAX,
});

fn numeric(ty: &CoreType) -> Option<(u8, Option<&UnitRef>)> {
    match ty {
        CoreType::Int(_) => Some((0, None)),
        CoreType::Decimal(dec) => Some((dec.scale, None)),
        CoreType::Quantity(quantity) => Some((quantity.amount.scale, Some(&quantity.unit))),
        CoreType::Bool
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn wide(scale: u8, unit: Option<&UnitRef>) -> Result<CoreType, Unsupported> {
    let amount = widest(scale)?;
    Ok(match unit {
        Some(unit) => CoreType::Quantity(Box::new(QuantityTy {
            amount,
            unit: unit.clone(),
        })),
        None => CoreType::Decimal(Box::new(amount)),
    })
}

fn arith_ty(op: RowArithmetic, a: &CoreType, b: &CoreType) -> Result<CoreType, Unsupported> {
    let bad = || unsupported("operand-types", format!("{op:?} of {a:?} and {b:?}"));
    if matches!((a, b), (CoreType::Int(_), CoreType::Int(_))) {
        return Ok(WIDE_INT);
    }
    let ((sa, ua), (sb, ub)) = (numeric(a).ok_or_else(bad)?, numeric(b).ok_or_else(bad)?);
    match op {
        RowArithmetic::Multiply => {
            let unit = match (ua, ub) {
                (Some(_), Some(_)) => return Err(bad()),
                (unit, None) | (None, unit) => unit,
            };
            wide(sa.checked_add(sb).ok_or_else(bad)?, unit)
        }
        RowArithmetic::Add | RowArithmetic::Subtract if ua == ub => wide(sa.max(sb), ua),
        RowArithmetic::Add | RowArithmetic::Subtract => Err(bad()),
    }
}

fn join_ty(a: &CoreType, b: &CoreType) -> Result<CoreType, Unsupported> {
    let bad = || unsupported("branch-types", format!("{a:?} and {b:?}"));
    if a == b {
        return Ok(a.clone());
    }
    match (a, b) {
        (CoreType::Int(_), CoreType::Int(_)) => Ok(WIDE_INT),
        (CoreType::Text { max_bytes }, CoreType::Text { max_bytes: other }) => Ok(CoreType::Text {
            max_bytes: *max_bytes.max(other),
        }),
        (CoreType::Option { inner }, other) | (other, CoreType::Option { inner }) => {
            let inner = if let CoreType::Option { inner: nested } = other {
                join_ty(inner, nested)?
            } else {
                join_ty(inner, other)?
            };
            Ok(CoreType::Option {
                inner: Box::new(inner),
            })
        }
        _ => {
            let ((sa, ua), (sb, ub)) = (numeric(a).ok_or_else(bad)?, numeric(b).ok_or_else(bad)?);
            if ua != ub {
                return Err(bad());
            }
            wide(sa.max(sb), ua)
        }
    }
}

struct Lower<'c> {
    columns: &'c BTreeMap<String, CoreType>,
    params: IdxVec<ParamId, norn_ir::v2::core::Param>,
    param_of: BTreeMap<String, ParamId>,
    next: u32,
    lets: Vec<Let>,
}

type Lowered = (ValueId, CoreType);

impl Lower<'_> {
    fn bind(&mut self, ty: CoreType, op: Op) -> Result<Lowered, Unsupported> {
        let id = ValueId::from_raw(self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| unsupported("size", "value ids exhausted"))?;
        self.lets.push(Let {
            id,
            ty: ty.clone(),
            op,
        });
        Ok((id, ty))
    }

    fn block(
        &mut self,
        lower: impl FnOnce(&mut Self) -> Result<Lowered, Unsupported>,
    ) -> Result<(Block, CoreType), Unsupported> {
        let outer = std::mem::take(&mut self.lets);
        let lowered = lower(self);
        let lets = std::mem::replace(&mut self.lets, outer);
        let (result, ty) = lowered?;
        Ok((Block { lets, result }, ty))
    }

    fn none(&mut self, ty: CoreType) -> Result<Lowered, Unsupported> {
        let option_ty = if matches!(ty, CoreType::Option { .. }) {
            ty
        } else {
            CoreType::Option {
                inner: Box::new(ty),
            }
        };
        self.bind(
            option_ty,
            Op::Const {
                value: Literal::None,
            },
        )
    }

    fn is_some(&mut self, expr: &RowExpr, present: bool) -> Result<Lowered, Unsupported> {
        let (value, ty) = self.lower(expr)?;
        if !matches!(ty, CoreType::Option { .. }) {
            return Err(unsupported("null-compare", format!("{ty:?} is never null")));
        }
        let (test, _) = self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::IsSome,
                arg: value,
            },
        )?;
        if present {
            return Ok((test, CoreType::Bool));
        }
        self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::Not,
                arg: test,
            },
        )
    }

    fn lower(&mut self, expr: &RowExpr) -> Result<Lowered, Unsupported> {
        match expr {
            RowExpr::Null => Err(unsupported(
                "null",
                "null outside `??`, `== null` or a branch",
            )),
            RowExpr::Bool(flag) => self.bind(
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(*flag),
                },
            ),
            RowExpr::Number(number) => self.number(number.as_str()),
            RowExpr::Text(text) => {
                let max_bytes = u32::try_from(text.len())
                    .map_err(|_error| unsupported("text", "literal too long"))?;
                self.bind(
                    CoreType::Text { max_bytes },
                    Op::Const {
                        value: Literal::Text(text.clone()),
                    },
                )
            }
            RowExpr::Column(name) => {
                let (Some(param), Some(ty)) = (self.param_of.get(name), self.columns.get(name))
                else {
                    return Err(unsupported("column", format!("unknown column `{name}`")));
                };
                let param = *param;
                self.bind(ty.clone(), Op::Param { param })
            }
            RowExpr::Not(inner) => {
                let (arg, ty) = self.lower(inner)?;
                if ty != CoreType::Bool {
                    return Err(unsupported("operand-types", format!("not of {ty:?}")));
                }
                self.bind(
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::Not,
                        arg,
                    },
                )
            }
            RowExpr::Negate(inner) => {
                let (arg, ty) = self.lower(inner)?;
                let ty = arith_ty(RowArithmetic::Subtract, &ty, &ty)?;
                self.bind(
                    ty,
                    Op::Un {
                        fun: UnOp::Neg,
                        arg,
                    },
                )
            }
            RowExpr::Arithmetic(op, lhs, rhs) => {
                let ((lhs, a), (rhs, b)) = (self.lower(lhs)?, self.lower(rhs)?);
                let fun = match op {
                    RowArithmetic::Add => BinOp::Add,
                    RowArithmetic::Subtract => BinOp::Sub,
                    RowArithmetic::Multiply => BinOp::Mul,
                };
                self.bind(arith_ty(*op, &a, &b)?, Op::Bin { fun, lhs, rhs })
            }
            RowExpr::Compare(op, lhs, rhs) => self.compare(*op, lhs, rhs),
            RowExpr::And(lhs, rhs) | RowExpr::Or(lhs, rhs) => {
                let ((lhs, a), (rhs, b)) = (self.lower(lhs)?, self.lower(rhs)?);
                if a != CoreType::Bool || b != CoreType::Bool {
                    return Err(unsupported("operand-types", "logic over non-bool"));
                }
                let fun = if matches!(expr, RowExpr::And(..)) {
                    BinOp::And
                } else {
                    BinOp::Or
                };
                self.bind(CoreType::Bool, Op::Bin { fun, lhs, rhs })
            }
            RowExpr::Coalesce(lhs, rhs) => self.coalesce(lhs, rhs),
            RowExpr::Conditional(cond, then, otherwise) => self.conditional(cond, then, otherwise),
        }
    }

    fn number(&mut self, text: &str) -> Result<Lowered, Unsupported> {
        let bad = || unsupported("number", format!("`{text}`"));
        if let Some((_, frac)) = text.split_once('.') {
            let scale = u8::try_from(frac.len()).map_err(|_error| bad())?;
            if scale > 28 {
                return Err(bad());
            }
            let literal = DecimalLiteral(text.to_owned());
            let ty = CoreType::Decimal(Box::new(DecimalTy {
                scale,
                lo: literal.clone(),
                hi: literal.clone(),
                rounding: None,
            }));
            return self.bind(
                ty,
                Op::Const {
                    value: Literal::Decimal(literal),
                },
            );
        }
        let n: i64 = text.parse().map_err(|_error| bad())?;
        self.bind(
            CoreType::Int(IntRange { lo: n, hi: n }),
            Op::Const {
                value: Literal::Int(n),
            },
        )
    }

    fn compare(
        &mut self,
        op: RowComparison,
        lhs: &RowExpr,
        rhs: &RowExpr,
    ) -> Result<Lowered, Unsupported> {
        let present = match op {
            RowComparison::Equal => false,
            RowComparison::NotEqual => true,
            RowComparison::Less
            | RowComparison::LessOrEqual
            | RowComparison::Greater
            | RowComparison::GreaterOrEqual => {
                if matches!(lhs, RowExpr::Null) || matches!(rhs, RowExpr::Null) {
                    return Err(unsupported("null-compare", "ordering against null"));
                }
                true
            }
        };
        match (lhs, rhs) {
            (RowExpr::Null, RowExpr::Null) => Err(unsupported("null-compare", "null against null")),
            (RowExpr::Null, other) | (other, RowExpr::Null) => self.is_some(other, present),
            _ => {
                let ((lhs, _), (rhs, _)) = (self.lower(lhs)?, self.lower(rhs)?);
                let fun = match op {
                    RowComparison::Equal => BinOp::Eq,
                    RowComparison::NotEqual => BinOp::Ne,
                    RowComparison::Less => BinOp::Lt,
                    RowComparison::LessOrEqual => BinOp::Le,
                    RowComparison::Greater => BinOp::Gt,
                    RowComparison::GreaterOrEqual => BinOp::Ge,
                };
                self.bind(CoreType::Bool, Op::Bin { fun, lhs, rhs })
            }
        }
    }

    fn coalesce(&mut self, lhs: &RowExpr, rhs: &RowExpr) -> Result<Lowered, Unsupported> {
        let (value, ty) = self.lower(lhs)?;
        let CoreType::Option { inner } = ty else {
            return Ok((value, ty));
        };
        let (cond, _) = self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::IsSome,
                arg: value,
            },
        )?;
        let inner = *inner;
        let (then, then_ty) =
            self.block(|lower| lower.bind(inner.clone(), Op::Unwrap { value }))?;
        let (otherwise, else_ty) = self.block(|lower| {
            if matches!(rhs, RowExpr::Null) {
                lower.none(inner.clone())
            } else {
                lower.lower(rhs)
            }
        })?;
        let ty = join_ty(&then_ty, &else_ty)?;
        self.bind(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
        )
    }

    fn conditional(
        &mut self,
        cond: &RowExpr,
        then: &RowExpr,
        otherwise: &RowExpr,
    ) -> Result<Lowered, Unsupported> {
        let (cond, ty) = self.lower(cond)?;
        if ty != CoreType::Bool {
            return Err(unsupported("operand-types", format!("condition of {ty:?}")));
        }
        let (then, otherwise, ty) = match (then, otherwise) {
            (RowExpr::Null, RowExpr::Null) => {
                return Err(unsupported("null", "both branches null"));
            }
            (RowExpr::Null, value) => {
                let (otherwise, ty) = self.block(|lower| lower.lower(value))?;
                let (then, ty) = self.block(|lower| lower.none(ty))?;
                (then, otherwise, ty)
            }
            (value, RowExpr::Null) => {
                let (then, ty) = self.block(|lower| lower.lower(value))?;
                let (otherwise, ty) = self.block(|lower| lower.none(ty))?;
                (then, otherwise, ty)
            }
            (then, otherwise) => {
                let (then, a) = self.block(|lower| lower.lower(then))?;
                let (otherwise, b) = self.block(|lower| lower.lower(otherwise))?;
                (then, otherwise, join_ty(&a, &b)?)
            }
        };
        self.bind(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
        )
    }
}
