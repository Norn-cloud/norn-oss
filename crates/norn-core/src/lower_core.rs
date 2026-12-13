//! Lower structured row operations to typed Core with explicit read provenance.

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, MAX_TAKE_SCALARS, Op, ReadPath, UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, PropertyId, Rounding, UnitRef};

use norn_ir::v2::row::{RowArithmetic, RowComparison, RowExpr};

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

/// A core builtin with its explicit mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreCall {
    /// `divRound(num, den)`: exact division quantized to `scale` digits.
    DivRound { scale: u8, rounding: Rounding },
    /// `dateAddMonths(date, months)`.
    DateAddMonths { mode: DateOverflowMode },
    /// `intervals_overlap(a_start, a_end, b_start, b_end)`.
    IntervalsOverlap,
    /// `trim(text)`.
    Trim,
    /// `startsWith(text, prefix)`.
    StartsWith,
    /// `take(text, count)` with static Unicode scalar cap `count <= 16_384`.
    Take { count: u32 },
    /// `days_between(from, to)`.
    DaysBetween,
    /// `add_days(date, days)`.
    AddDays,
    /// `add_seconds(instant, seconds)`.
    AddSeconds,
    /// `resolve_local_timestamp(local, zone, policy)`.
    ResolveLocalTimestamp,
    /// `declassify(value)` under the named approved rule.
    Declassify { rule: String },
}

/// A row expression, or a builtin call over lowered arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreExpr {
    Row(RowExpr),
    Call(CoreCall, Vec<CoreExpr>),
}

/// Lower `expr` with `root.<column>` reads of `alias`, typed by `columns`.
///
/// # Errors
///
/// [`Unsupported`] for a construct or type combination outside the fragment.
pub fn lower_core(
    expr: &RowExpr,
    alias: &str,
    columns: &BTreeMap<String, CoreType>,
) -> Result<LoweredCore, Unsupported> {
    lower_with(alias, columns, |lower| lower.lower(expr))
}

/// Lower a [`CoreExpr`]: [`lower_core`] plus the explicit builtins.
///
/// # Errors
///
/// [`Unsupported`] for a construct, arity or type combination outside the
/// fragment.
pub fn lower_core_expr(
    expr: &CoreExpr,
    alias: &str,
    columns: &BTreeMap<String, CoreType>,
) -> Result<LoweredCore, Unsupported> {
    lower_with(alias, columns, |lower| lower.core(expr))
}

fn lower_with(
    alias: &str,
    columns: &BTreeMap<String, CoreType>,
    root: impl FnOnce(&mut Lower<'_>) -> Result<Lowered, Unsupported>,
) -> Result<LoweredCore, Unsupported> {
    let mut lower = Lower {
        columns,
        alias,
        next: 0,
        lets: Vec::new(),
    };
    let (result, output) = root(&mut lower)?;
    Ok(LoweredCore {
        program: CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: lower.lets,
                result,
            },
        },
        output,
    })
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
    if op == RowArithmetic::Add
        && let (CoreType::Text { max_bytes: left }, CoreType::Text { max_bytes: right }) = (a, b)
    {
        return Ok(CoreType::Text {
            max_bytes: left.saturating_add(*right),
        });
    }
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
    alias: &'c str,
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
            RowExpr::Number(number) => self.number(&number.canonical()),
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
                let Some(ty) = self.columns.get(name) else {
                    return Err(unsupported("column", format!("unknown column `{name}`")));
                };
                let op = Op::Read {
                    path: ReadPath {
                        alias: self.alias.to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(name.clone()),
                    },
                };
                self.bind(ty.clone(), op)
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

    fn core(&mut self, expr: &CoreExpr) -> Result<Lowered, Unsupported> {
        let (call, args) = match expr {
            CoreExpr::Row(row) => return self.lower(row),
            CoreExpr::Call(call, args) => (call, args),
        };
        let mut lowered = Vec::with_capacity(args.len());
        for arg in args {
            lowered.push(self.core(arg)?);
        }
        match (call, lowered.as_slice()) {
            (CoreCall::DivRound { scale, rounding }, [(num, a), (den, b)]) => {
                let bad = || unsupported("operand-types", format!("divRound of {a:?} and {b:?}"));
                let ((_, ua), (_, ub)) = (numeric(a).ok_or_else(bad)?, numeric(b).ok_or_else(bad)?);
                let (unit, None) = (ua, ub) else {
                    return Err(bad());
                };
                let (num, den, rounding, scale) = (*num, *den, *rounding, *scale);
                let op = Op::Div {
                    num,
                    den,
                    rounding,
                    scale,
                };
                self.bind(wide(scale, unit)?, op)
            }
            (
                CoreCall::DateAddMonths { mode },
                [(date, CoreType::Date), (months, CoreType::Int(_))],
            ) => {
                let (date, months, mode) = (*date, *months, *mode);
                self.bind(CoreType::Date, Op::DateAddMonths { date, months, mode })
            }
            (
                CoreCall::IntervalsOverlap,
                [
                    (a_start, CoreType::Instant),
                    (a_end, CoreType::Instant),
                    (b_start, CoreType::Instant),
                    (b_end, CoreType::Instant),
                ],
            ) => self.bind(
                CoreType::Bool,
                Op::IntervalsOverlap {
                    a_start: *a_start,
                    a_end: *a_end,
                    b_start: *b_start,
                    b_end: *b_end,
                },
            ),
            (
                CoreCall::Trim
                | CoreCall::StartsWith
                | CoreCall::Take { .. }
                | CoreCall::DaysBetween
                | CoreCall::AddDays
                | CoreCall::AddSeconds
                | CoreCall::ResolveLocalTimestamp,
                args,
            ) => self.core_text_or_temporal(call, args),
            (CoreCall::Declassify { rule }, [(value, ty)]) => {
                let (value, rule) = (*value, rule.clone());
                self.bind(ty.clone(), Op::Declassify { value, rule })
            }
            (
                CoreCall::DivRound { .. }
                | CoreCall::DateAddMonths { .. }
                | CoreCall::IntervalsOverlap
                | CoreCall::Declassify { .. },
                _,
            ) => Err(unsupported(
                "call-arity",
                format!("{call:?} of {} arguments", lowered.len()),
            )),
        }
    }

    fn core_text_or_temporal(
        &mut self,
        call: &CoreCall,
        args: &[Lowered],
    ) -> Result<Lowered, Unsupported> {
        match (call, args) {
            (CoreCall::Trim | CoreCall::StartsWith | CoreCall::Take { .. }, _) => {
                self.core_text(call, args)
            }
            (
                CoreCall::DaysBetween
                | CoreCall::AddDays
                | CoreCall::AddSeconds
                | CoreCall::ResolveLocalTimestamp,
                _,
            ) => self.core_temporal(call, args),
            (
                CoreCall::DivRound { .. }
                | CoreCall::DateAddMonths { .. }
                | CoreCall::IntervalsOverlap
                | CoreCall::Declassify { .. },
                _,
            ) => Err(unsupported(
                "call-arity",
                format!("{call:?} of {} arguments", args.len()),
            )),
        }
    }

    fn core_text(&mut self, call: &CoreCall, args: &[Lowered]) -> Result<Lowered, Unsupported> {
        match (call, args) {
            (CoreCall::Trim, [(arg, ty @ CoreType::Text { .. })]) => self.bind(
                ty.clone(),
                Op::Un {
                    fun: UnOp::Trim,
                    arg: *arg,
                },
            ),
            (
                CoreCall::StartsWith,
                [
                    (text, CoreType::Text { .. }),
                    (prefix, CoreType::Text { .. }),
                ],
            ) => self.bind(
                CoreType::Bool,
                Op::StartsWith {
                    text: *text,
                    prefix: *prefix,
                },
            ),
            (CoreCall::Take { count }, [(text, CoreType::Text { max_bytes })]) => {
                if *count > MAX_TAKE_SCALARS {
                    return Err(unsupported(
                        "take-bound",
                        format!("take count {count} exceeds {MAX_TAKE_SCALARS}"),
                    ));
                }
                let max_bytes = (*max_bytes).min((*count).saturating_mul(4));
                self.bind(
                    CoreType::Text { max_bytes },
                    Op::Take {
                        text: *text,
                        count: *count,
                    },
                )
            }
            (
                CoreCall::DivRound { .. }
                | CoreCall::DateAddMonths { .. }
                | CoreCall::IntervalsOverlap
                | CoreCall::Trim
                | CoreCall::StartsWith
                | CoreCall::Take { .. }
                | CoreCall::DaysBetween
                | CoreCall::AddDays
                | CoreCall::AddSeconds
                | CoreCall::ResolveLocalTimestamp
                | CoreCall::Declassify { .. },
                _,
            ) => Err(unsupported(
                "call-arity",
                format!("{call:?} of {} arguments", args.len()),
            )),
        }
    }

    fn core_temporal(&mut self, call: &CoreCall, args: &[Lowered]) -> Result<Lowered, Unsupported> {
        match (call, args) {
            (CoreCall::DaysBetween, [(from, CoreType::Date), (to, CoreType::Date)]) => self.bind(
                WIDE_INT,
                Op::DaysBetween {
                    from: *from,
                    to: *to,
                },
            ),
            (CoreCall::AddDays, [(date, CoreType::Date), (days, CoreType::Int(_))]) => self.bind(
                CoreType::Date,
                Op::AddDays {
                    date: *date,
                    days: *days,
                },
            ),
            (CoreCall::AddSeconds, [(instant, CoreType::Instant), (seconds, CoreType::Int(_))]) => {
                self.bind(
                    CoreType::Instant,
                    Op::AddSeconds {
                        instant: *instant,
                        seconds: *seconds,
                    },
                )
            }
            (
                CoreCall::ResolveLocalTimestamp,
                [
                    (local, CoreType::Text { .. }),
                    (zone, CoreType::Text { .. }),
                    (policy, CoreType::Enum { values }),
                ],
            ) if crate::ops::is_dst_policy_enum(values) => self.bind(
                CoreType::Instant,
                Op::ResolveLocalTimestamp {
                    local: *local,
                    zone: *zone,
                    policy: *policy,
                },
            ),
            (
                CoreCall::ResolveLocalTimestamp,
                [
                    (local, CoreType::Text { .. }),
                    (zone, CoreType::Text { .. }),
                    (policy, CoreType::Text { .. }),
                ],
            ) if self.is_valid_dst_policy_text_const(*policy) => self.bind(
                CoreType::Instant,
                Op::ResolveLocalTimestamp {
                    local: *local,
                    zone: *zone,
                    policy: *policy,
                },
            ),
            (
                CoreCall::DivRound { .. }
                | CoreCall::DateAddMonths { .. }
                | CoreCall::IntervalsOverlap
                | CoreCall::Trim
                | CoreCall::StartsWith
                | CoreCall::Take { .. }
                | CoreCall::DaysBetween
                | CoreCall::AddDays
                | CoreCall::AddSeconds
                | CoreCall::ResolveLocalTimestamp
                | CoreCall::Declassify { .. },
                _,
            ) => Err(unsupported(
                "call-arity",
                format!("{call:?} of {} arguments", args.len()),
            )),
        }
    }

    fn is_valid_dst_policy_text_const(&self, id: ValueId) -> bool {
        self.lets.iter().any(|binding| {
            binding.id == id
                && matches!(
                    &binding.op,
                    Op::Const {
                        value: Literal::Text(text),
                    } if crate::ops::is_dst_policy(text)
                )
        })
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
