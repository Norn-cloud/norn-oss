//! Literal typing and operand checks of the core lowering.
//!
//! A bare string literal is an enum constant until it meets text: compared
//! with a text or currency value, stored in a text property, or joined with a
//! text branch, it is re-typed to [`Literal::Text`]. `null` is
//! [`Literal::None`] at the option type it is compared with, stored as or
//! joined with. `E.orElse(option, fallback)` (and `option ?? fallback`) lowers
//! to `isSome(option) ? unwrap(option) : fallback`, which the core checker
//! narrows so the unwrap never traps. Comparisons, `&&`, `||`, `!` and
//! `E.isSome` check their operand types here, as the core checker would.

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use tsrs_ast::Node;
use tsrs_core::P;

use super::{Core, Env, Lowered, ill_typed};
use crate::compiler::types::CompileError;
use crate::compiler::v2::core_ty;
use crate::compiler::v2::syntax::Scope;

/// The type of a `null` no context has typed yet.
pub(super) fn untyped_none() -> CoreType {
    CoreType::Option {
        inner: Box::new(CoreType::JsonExt),
    }
}

impl<'a> Core<'a> {
    /// Lowers `node` to a program whose result is stored as `expected`.
    pub(in crate::compiler::v2) fn program_expect(
        scope: &'a Scope,
        env: &'a Env<'a>,
        node: P<Node>,
        expected: Option<&CoreType>,
    ) -> Result<(CoreProgram, CoreType), CompileError> {
        Self::program_with(scope, env, node, |core| {
            let lowered = core.lower(node, 0)?;
            Ok(match expected {
                Some(hint) => core.retype(lowered, hint),
                None => lowered,
            })
        })
    }

    /// Re-types the literal (or conditional of literals) bound to `id` as `hint`.
    pub(super) fn retype(&mut self, (id, ty): Lowered, hint: &CoreType) -> Lowered {
        (id, retype_in(&mut self.lets, id, hint).unwrap_or(ty))
    }

    /// Both operands of `fun`, literals re-typed against each other, checked.
    pub(super) fn operands(
        &mut self,
        fun: BinOp,
        lhs: Lowered,
        rhs: Lowered,
        at: P<Node>,
    ) -> Result<(Lowered, Lowered), CompileError> {
        let ordered = matches!(fun, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
        match fun {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let lhs = self.retype(lhs, &rhs.1);
                let rhs = self.retype(rhs, &lhs.1);
                if !comparable(&lhs.1, &rhs.1, ordered) {
                    return Err(ill_typed(at, "a comparison"));
                }
                if let (CoreType::Enum { values }, CoreType::Enum { values: other }) =
                    (&lhs.1, &rhs.1)
                    && values.is_disjoint(other)
                {
                    return Err(CompileError::new(
                        "NORN-V2-TYPE",
                        format!(
                            "{values:?} and {other:?} share no value, so this comparison never holds; check the literal against the declared enum"
                        ),
                        at,
                    ));
                }
                Ok((lhs, rhs))
            }
            BinOp::And | BinOp::Or => {
                boolean(&lhs.1, at)?;
                boolean(&rhs.1, at)?;
                Ok((lhs, rhs))
            }
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::TryMul
            | BinOp::NearestQuotients
            | BinOp::Min
            | BinOp::Max => Ok((lhs, rhs)),
        }
    }

    /// `E.orElse(option, fallback)` or `option ?? fallback`.
    pub(super) fn or_else(
        &mut self,
        value: P<Node>,
        fallback: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let (option, option_ty) = self.lower(value, depth)?;
        let CoreType::Option { inner } = option_ty else {
            return Err(CompileError::new(
                "NORN-V2-TYPE",
                "E.orElse takes a T.option value and the fallback for its absence",
                at,
            ));
        };
        let inner = *inner;
        let (cond, _) = self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::IsSome,
                arg: option,
            },
            at,
        )?;
        let outer = std::mem::take(&mut self.lets);
        let unwrapped = self.bind(inner.clone(), Op::Unwrap { value: option }, at);
        let then_lets = std::mem::replace(&mut self.lets, outer);
        let (some, _) = unwrapped?;
        let then = Block {
            lets: then_lets,
            result: some,
        };
        let (mut otherwise, mut else_ty) = self.block(fallback, depth)?;
        if let Some(ty) = retype_in(&mut otherwise.lets, otherwise.result, &inner) {
            else_ty = ty;
        }
        let ty = core_ty::join(&inner, &else_ty).ok_or_else(|| ill_typed(at, "E.orElse"))?;
        self.bind(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
            at,
        )
    }
}

/// The type both branches fit; a literal branch takes the other branch's type first.
pub(super) fn join_branches(
    (then, then_ty): (&mut Block, CoreType),
    (otherwise, else_ty): (&mut Block, CoreType),
) -> Option<CoreType> {
    if let Some(joined) = core_ty::join(&then_ty, &else_ty) {
        return Some(joined);
    }
    let then_ty = retype_in(&mut then.lets, then.result, &optional(&else_ty)).unwrap_or(then_ty);
    let else_ty =
        retype_in(&mut otherwise.lets, otherwise.result, &optional(&then_ty)).unwrap_or(else_ty);
    core_ty::join(&then_ty, &else_ty)
}

/// A condition or logical operand: a boolean.
pub(super) fn boolean(ty: &CoreType, at: P<Node>) -> Result<(), CompileError> {
    if matches!(ty, CoreType::Bool | CoreType::JsonExt) {
        Ok(())
    } else {
        Err(CompileError::new(
            "NORN-V2-TYPE",
            "a condition, &&, || or ! operand is a boolean",
            at,
        ))
    }
}

/// The operand of `!` is a boolean, `E.isSome` an option, and `E.trim` text.
pub(super) fn unary_operand(fun: UnOp, ty: &CoreType, at: P<Node>) -> Result<(), CompileError> {
    match fun {
        UnOp::Not => boolean(ty, at),
        UnOp::IsSome if !matches!(ty, CoreType::Option { .. } | CoreType::JsonExt) => Err(
            CompileError::new("NORN-V2-TYPE", "E.isSome tests a T.option value", at),
        ),
        UnOp::Trim if !matches!(ty, CoreType::Text { .. } | CoreType::JsonExt) => Err(
            CompileError::new("NORN-V2-TYPE", "E.trim takes a text value", at),
        ),
        UnOp::IsSome | UnOp::Neg | UnOp::Abs | UnOp::Len | UnOp::Trim => Ok(()),
    }
}

fn optional(ty: &CoreType) -> CoreType {
    match ty {
        CoreType::Option { .. } => ty.clone(),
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
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => CoreType::Option {
            inner: Box::new(ty.clone()),
        },
    }
}

/// Whether the core checker can compare values of `a` and `b`.
fn comparable(a: &CoreType, b: &CoreType, ordered: bool) -> bool {
    if matches!(a, CoreType::JsonExt) || matches!(b, CoreType::JsonExt) {
        return true;
    }
    if let (Some((_, left)), Some((_, right))) = (core_ty::numeric(a), core_ty::numeric(b)) {
        return left == right;
    }
    match (a, b) {
        (CoreType::Date, CoreType::Date)
        | (CoreType::Instant, CoreType::Instant)
        | (CoreType::Duration, CoreType::Duration)
        | (CoreType::Text { .. }, CoreType::Text { .. }) => true,
        (CoreType::Bool, CoreType::Bool)
        | (CoreType::Currency, CoreType::Currency)
        | (CoreType::Enum { .. }, CoreType::Enum { .. }) => !ordered,
        _ => !ordered && core_ty::join(a, b).is_some(),
    }
}

/// Re-types the binding `id` of `lets` as `hint` when it is a bare literal or a
/// conditional of them; the new type, or `None` when nothing changed.
fn retype_in(lets: &mut [Let], id: ValueId, hint: &CoreType) -> Option<CoreType> {
    let binding = lets.iter_mut().find(|binding| binding.id == id)?;
    let ty = match &mut binding.op {
        Op::Const { value } => literal_as(value, hint)?,
        Op::If {
            then, otherwise, ..
        } => {
            let then_ty = branch_as(then, hint);
            let else_ty = branch_as(otherwise, hint);
            if then_ty.1 || else_ty.1 {
                core_ty::join(&then_ty.0?, &else_ty.0?)?
            } else {
                return None;
            }
        }
        Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::Tally { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => return None,
    };
    binding.ty = ty.clone();
    Some(ty)
}

/// The type of `block`'s result after re-typing it as `hint`, and whether it changed.
fn branch_as(block: &mut Block, hint: &CoreType) -> (Option<CoreType>, bool) {
    if let Some(ty) = retype_in(&mut block.lets, block.result, hint) {
        return (Some(ty), true);
    }
    let ty = block
        .lets
        .iter()
        .find(|binding| binding.id == block.result)
        .map(|binding| binding.ty.clone());
    (ty, false)
}

fn literal_as(value: &mut Literal, hint: &CoreType) -> Option<CoreType> {
    let target = core_ty::unwrap_option(hint);
    match value {
        Literal::Enum(text) if matches!(target, CoreType::Text { .. } | CoreType::Currency) => {
            let text = std::mem::take(text);
            let ty = if *target == CoreType::Currency {
                CoreType::Currency
            } else {
                CoreType::Text {
                    max_bytes: u32::try_from(text.len()).ok()?,
                }
            };
            *value = Literal::Text(text);
            Some(ty)
        }
        Literal::None
            if matches!(hint, CoreType::Option { .. }) && *target != CoreType::JsonExt =>
        {
            Some(hint.clone())
        }
        Literal::Bool(_)
        | Literal::Int(_)
        | Literal::Decimal(_)
        | Literal::Text(_)
        | Literal::Enum(_)
        | Literal::Date(_)
        | Literal::None => None,
    }
}
