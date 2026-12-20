use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use tsrs_ast::Node;
use tsrs_core::P;

use super::{Core, Env, Lowered, constant, ill_typed};
use crate::compiler::types::CompileError;
use crate::compiler::v2::core_ty;
use crate::compiler::v2::syntax::Scope;

pub(super) fn untyped_none() -> CoreType {
    CoreType::Option {
        inner: Box::new(CoreType::JsonExt),
    }
}

impl<'a> Core<'a> {
    pub(in crate::compiler::v2) fn program_expect(
        scope: &'a Scope,
        env: &'a Env<'a>,
        node: P<Node>,
        expected: Option<&CoreType>,
    ) -> Result<(CoreProgram, CoreType), CompileError> {
        Self::program_with(scope, env, node, |core| {
            let lowered = core.lower(node, 0)?;
            match expected {
                Some(hint) => core.retype(lowered, hint, node),
                None => Ok(lowered),
            }
        })
    }

    fn captured_literal(&self, id: ValueId) -> Option<&Literal> {
        let local = self.folds.iter().find(|binding| binding.value.0 == id)?;
        let binding = local
            .initializer
            .iter()
            .rev()
            .find(|binding| binding.id == id)?;
        let Op::Const { value } = &binding.op else {
            return None;
        };
        Some(value)
    }

    pub(super) fn literal_value(&self, id: ValueId) -> Option<&Literal> {
        if let Some(binding) = self.lets.iter().rev().find(|binding| binding.id == id)
            && let Op::Const { value } = &binding.op
        {
            return Some(value);
        }
        self.captured_literal(id)
    }

    pub(super) fn retype(
        &mut self,
        (id, ty): Lowered,
        hint: &CoreType,
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        if let Some(mut value) = self.captured_literal(id).cloned()
            && let Some(specific) = literal_as(&mut value, hint)
        {
            return self.bind(specific, constant(value), at);
        }
        Ok((id, retype_in(&mut self.lets, id, hint).unwrap_or(ty)))
    }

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
                let lhs = self.retype(lhs, &rhs.1, at)?;
                let rhs = self.retype(rhs, &lhs.1, at)?;
                if !comparable(&self.lets, &lhs, &rhs, ordered) {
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
                if matches!(lhs.1, CoreType::Text { .. })
                    || matches!(rhs.1, CoreType::Text { .. }) =>
            {
                let text = CoreType::Text {
                    max_bytes: u32::MAX,
                };
                Ok((self.retype(lhs, &text, at)?, self.retype(rhs, &text, at)?))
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

pub(super) fn join_branches(
    (then, then_ty): (&mut Block, CoreType),
    (otherwise, else_ty): (&mut Block, CoreType),
) -> Option<CoreType> {
    if is_untyped_empty_list(&else_ty)
        && matches!(&then_ty, CoreType::List { elem, .. } if !matches!(elem.as_ref(), CoreType::JsonExt))
        && retype_empty_list_in_block(otherwise, otherwise.result, &then_ty)
    {
        return Some(then_ty);
    }
    if is_untyped_empty_list(&then_ty)
        && matches!(&else_ty, CoreType::List { elem, .. } if !matches!(elem.as_ref(), CoreType::JsonExt))
        && retype_empty_list_in_block(then, then.result, &else_ty)
    {
        return Some(else_ty);
    }
    if let Some(joined) = core_ty::join(&then_ty, &else_ty) {
        return Some(joined);
    }
    let then_ty = retype_in(&mut then.lets, then.result, &optional(&else_ty)).unwrap_or(then_ty);
    let else_ty =
        retype_in(&mut otherwise.lets, otherwise.result, &optional(&then_ty)).unwrap_or(else_ty);
    core_ty::join(&then_ty, &else_ty)
}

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

fn comparable(lets: &[Let], lhs: &Lowered, rhs: &Lowered, ordered: bool) -> bool {
    if let ((id, CoreType::Text { max_bytes }), (_, CoreType::Enum { values }))
    | ((_, CoreType::Enum { values }), (id, CoreType::Text { max_bytes })) = (lhs, rhs)
    {
        if ordered {
            return false;
        }
        if let Some(Let {
            op: Op::Const {
                value: Literal::Text(text),
            },
            ..
        }) = lets.iter().rev().find(|binding| binding.id == *id)
        {
            return values.contains(text);
        }
        return values
            .iter()
            .any(|text| u32::try_from(text.len()).is_ok_and(|len| len <= *max_bytes));
    }
    let (a, b) = (&lhs.1, &rhs.1);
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

fn is_untyped_empty_list(ty: &CoreType) -> bool {
    matches!(
        ty,
        CoreType::List { elem, max_len: 0 } if matches!(elem.as_ref(), CoreType::JsonExt)
    )
}

fn can_retype_empty_list_in_lets(lets: &[Let], id: ValueId) -> bool {
    let Some(binding) = lets.iter().find(|binding| binding.id == id) else {
        return false;
    };
    if !is_untyped_empty_list(&binding.ty) {
        return false;
    }
    match &binding.op {
        Op::List { items } if items.is_empty() => true,
        Op::If {
            then, otherwise, ..
        } => {
            can_retype_empty_list_in_lets(&then.lets, then.result)
                && can_retype_empty_list_in_lets(&otherwise.lets, otherwise.result)
        }
        Op::Const { .. }
        | Op::Param { .. }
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
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::Tally { .. }
        | Op::ListQuery { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => false,
    }
}

fn apply_retype_empty_list_in_lets(lets: &mut [Let], id: ValueId, elem: &CoreType) {
    let Some(binding) = lets.iter_mut().find(|binding| binding.id == id) else {
        return;
    };
    let typed = CoreType::List {
        elem: Box::new(elem.clone()),
        max_len: 0,
    };
    match &mut binding.op {
        Op::List { items } if items.is_empty() => {
            binding.ty = typed;
        }
        Op::If {
            then, otherwise, ..
        } => {
            let then_id = then.result;
            let else_id = otherwise.result;
            apply_retype_empty_list_in_lets(&mut then.lets, then_id, elem);
            apply_retype_empty_list_in_lets(&mut otherwise.lets, else_id, elem);
            binding.ty = typed;
        }
        Op::Const { .. }
        | Op::Param { .. }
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
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::Tally { .. }
        | Op::ListQuery { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => {}
    }
}

fn retype_empty_list_in_lets(lets: &mut [Let], id: ValueId, hint: &CoreType) -> Option<CoreType> {
    let CoreType::List { elem, .. } = core_ty::unwrap_option(hint) else {
        return None;
    };
    if matches!(elem.as_ref(), CoreType::JsonExt) || !can_retype_empty_list_in_lets(lets, id) {
        return None;
    }
    apply_retype_empty_list_in_lets(lets, id, elem);
    Some(CoreType::List {
        elem: elem.clone(),
        max_len: 0,
    })
}

fn retype_empty_list_in_block(block: &mut Block, id: ValueId, hint: &CoreType) -> bool {
    retype_empty_list_in_lets(&mut block.lets, id, hint).is_some()
}

fn retype_in(lets: &mut [Let], id: ValueId, hint: &CoreType) -> Option<CoreType> {
    if let Some(retyped) = retype_empty_list_in_lets(lets, id, hint) {
        return Some(retyped);
    }
    let binding = lets.iter_mut().find(|binding| binding.id == id)?;
    if is_untyped_empty_list(&binding.ty) {
        return None;
    }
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
        | Op::ListQuery { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_ir::v2::core::{Block, Let, Literal, Op};
    use norn_ir::v2::idx::{Idx, ValueId};
    use norn_ir::v2::ty::CoreType;

    use super::{join_branches, retype_empty_list_in_block, retype_in};

    #[test]
    fn join_branches_preserves_typed_record_list_over_empty_list() {
        let rec_ty = CoreType::Record {
            members: BTreeMap::from([("op".to_owned(), CoreType::Text { max_bytes: 3 })]),
        };
        let yes_ty = CoreType::List {
            elem: Box::new(rec_ty.clone()),
            max_len: 1,
        };
        let no_ty = CoreType::List {
            elem: Box::new(CoreType::JsonExt),
            max_len: 0,
        };
        let mut then_block = Block {
            lets: Vec::new(),
            result: ValueId::from_raw(0),
        };
        let mut else_block = Block {
            lets: vec![Let {
                id: ValueId::from_raw(1),
                ty: no_ty.clone(),
                op: Op::List { items: Vec::new() },
            }],
            result: ValueId::from_raw(1),
        };
        let joined = join_branches((&mut then_block, yes_ty.clone()), (&mut else_block, no_ty))
            .expect("empty list joins cleanly with typed record list");
        assert_eq!(joined, yes_ty);
        assert_eq!(
            else_block.lets.first().map(|binding| &binding.ty),
            Some(&CoreType::List {
                elem: Box::new(rec_ty),
                max_len: 0,
            })
        );
    }

    #[test]
    fn retype_empty_list_in_block_refines_declared_record_list() {
        let empty_record = CoreType::Record {
            members: BTreeMap::new(),
        };
        let hint = CoreType::List {
            elem: Box::new(empty_record.clone()),
            max_len: 1000,
        };
        let mut block = Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::List {
                    elem: Box::new(CoreType::JsonExt),
                    max_len: 0,
                },
                op: Op::List { items: Vec::new() },
            }],
            result: ValueId::from_raw(0),
        };
        assert!(retype_empty_list_in_block(
            &mut block,
            ValueId::from_raw(0),
            &hint
        ));
        assert_eq!(
            block.lets.first().map(|binding| &binding.ty),
            Some(&CoreType::List {
                elem: Box::new(empty_record),
                max_len: 0,
            })
        );
    }

    #[test]
    fn retype_empty_list_in_block_does_not_partially_mutate_if() {
        let empty_record = CoreType::Record {
            members: BTreeMap::new(),
        };
        let hint = CoreType::List {
            elem: Box::new(empty_record),
            max_len: 1000,
        };
        let untyped_empty = CoreType::List {
            elem: Box::new(CoreType::JsonExt),
            max_len: 0,
        };
        let mut block = Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Bool,
                    op: Op::Const {
                        value: Literal::Bool(true),
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: untyped_empty.clone(),
                    op: Op::List { items: Vec::new() },
                },
                Let {
                    id: ValueId::from_raw(3),
                    ty: untyped_empty.clone(),
                    op: Op::If {
                        cond: ValueId::from_raw(0),
                        then: Block {
                            lets: vec![Let {
                                id: ValueId::from_raw(2),
                                ty: untyped_empty,
                                op: Op::List { items: Vec::new() },
                            }],
                            result: ValueId::from_raw(2),
                        },
                        otherwise: Block {
                            lets: Vec::new(),
                            result: ValueId::from_raw(1),
                        },
                    },
                },
            ],
            result: ValueId::from_raw(3),
        };
        let original = block.clone();
        assert!(!retype_empty_list_in_block(
            &mut block,
            ValueId::from_raw(3),
            &hint
        ));
        assert_eq!(block, original);
        assert_eq!(
            retype_in(&mut block.lets, ValueId::from_raw(3), &hint),
            None
        );
        assert_eq!(block, original);
    }

    #[test]
    fn retype_empty_list_in_block_retypes_both_local_if_branches() {
        let empty_record = CoreType::Record {
            members: BTreeMap::new(),
        };
        let hint = CoreType::List {
            elem: Box::new(empty_record.clone()),
            max_len: 1000,
        };
        let untyped_empty = CoreType::List {
            elem: Box::new(CoreType::JsonExt),
            max_len: 0,
        };
        let mut both_local = Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Bool,
                    op: Op::Const {
                        value: Literal::Bool(true),
                    },
                },
                Let {
                    id: ValueId::from_raw(3),
                    ty: untyped_empty.clone(),
                    op: Op::If {
                        cond: ValueId::from_raw(0),
                        then: Block {
                            lets: vec![Let {
                                id: ValueId::from_raw(1),
                                ty: untyped_empty.clone(),
                                op: Op::List { items: Vec::new() },
                            }],
                            result: ValueId::from_raw(1),
                        },
                        otherwise: Block {
                            lets: vec![Let {
                                id: ValueId::from_raw(2),
                                ty: untyped_empty,
                                op: Op::List { items: Vec::new() },
                            }],
                            result: ValueId::from_raw(2),
                        },
                    },
                },
            ],
            result: ValueId::from_raw(3),
        };
        assert!(retype_empty_list_in_block(
            &mut both_local,
            ValueId::from_raw(3),
            &hint
        ));
        let expected_ty = CoreType::List {
            elem: Box::new(empty_record),
            max_len: 0,
        };
        let Some(if_binding) = both_local.lets.last() else {
            panic!("expected if binding");
        };
        assert_eq!(if_binding.ty, expected_ty);
        let Op::If {
            then, otherwise, ..
        } = &if_binding.op
        else {
            panic!("expected Op::If");
        };
        assert_eq!(
            then.lets.first().map(|binding| &binding.ty),
            Some(&expected_ty)
        );
        assert_eq!(
            otherwise.lets.first().map(|binding| &binding.ty),
            Some(&expected_ty)
        );
    }
}
