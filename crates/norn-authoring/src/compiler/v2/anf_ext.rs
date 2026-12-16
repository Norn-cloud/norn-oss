#![doc = " Bounded folds, record member projection and ledger-transfer programs of"]
#![doc = " the core lowering."]
#![doc = ""]
#![doc = " `E.fold(list, init, (acc, elem) => step)` lowers to [`Op::Fold`]: the"]
#![doc = " accumulator takes the widest type of its kind that both `init` and the step"]
#![doc = " result fit, re-lowering the step once per widening, and `elem.member`"]
#![doc = " projects a record element with [`Op::Field`]. A fold has no ZEN form, so"]
#![doc = " its rule carries only the structured program."]

use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, CoreProgram, Op, ScaledOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;
use tsrs_ast::Node;
use tsrs_core::P;

use super::{Core, Env, Lowered, ill_typed, unbounded};
use crate::compiler::types::CompileError;
use crate::compiler::v2::core_ty;
use crate::compiler::v2::lambda::step;
use crate::compiler::v2::syntax::Scope;
use crate::compiler::v2::types::rounding;

const MAX_WIDENINGS: usize = 4;

impl<'a> Core<'a> {
    #[doc = " Lower in source order. The record's canonical key order must not"]
    #[doc = " rearrange the evaluation of its members."]
    pub(super) fn construct(
        &mut self,
        name: &str,
        spec: P<Node>,
        values: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let ty = crate::compiler::v2::types::core_type(self.scope, spec)?;
        let op = match (name, &ty) {
            ("record", CoreType::Record { members }) => {
                let mut fields = BTreeMap::new();
                for (key, node, prop) in self.scope.entries(values)? {
                    let hint = members
                        .get(key)
                        .ok_or_else(|| ill_typed(prop, "unknown record field"))?;
                    let id = self.construct_operand(node, hint, depth)?;
                    fields.insert(key.to_owned(), id);
                }
                if fields.len() != members.len() {
                    return Err(CompileError::new(
                        "NORN-V2-TYPE",
                        "E.record requires every declared member",
                        values,
                    ));
                }
                Op::Record { fields }
            }
            ("list", CoreType::List { elem, max_len }) => {
                let nodes = self.scope.list(values)?;
                let cap =
                    norn_ir::ValueLimits::DEFAULT.effective_collection_max_items(Some(*max_len));
                if !u32::try_from(nodes.len()).is_ok_and(|len| len <= cap) {
                    return Err(unbounded(
                        values,
                        "E.list exceeds its declared or hard item limit",
                    ));
                }
                let mut items = Vec::with_capacity(nodes.len());
                for node in nodes {
                    items.push(self.construct_operand(node, elem, depth)?);
                }
                Op::List { items }
            }
            _ => return Err(ill_typed(spec, name)),
        };
        self.bind(ty, op, at)
    }

    fn construct_operand(
        &mut self,
        node: P<Node>,
        hint: &CoreType,
        depth: usize,
    ) -> Result<ValueId, CompileError> {
        let value = self.lower(node, depth)?;
        let (id, ty) = self.retype(value, hint);
        crate::compiler::v2::dx_action::fit(&ty, Some(hint.clone()), node)?;
        Ok(id)
    }

    #[doc = " The value and type of the innermost fold parameter named `name`."]
    pub(super) fn fold_param(&self, name: &str) -> Option<Lowered> {
        self.folds
            .iter()
            .rev()
            .find(|(param, _, _)| *param == name)
            .map(|(_, id, ty)| (*id, ty.clone()))
    }

    #[doc = " `value.a.b`: one [`Op::Field`] per member of a record value."]
    pub(super) fn fields(
        &mut self,
        (mut id, mut ty): Lowered,
        segments: &[&'static str],
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        for segment in segments {
            let CoreType::Record { members } = &ty else {
                return Err(fold_error(
                    at,
                    format!("{segment:?} is not a member of a record value"),
                ));
            };
            let Some(member) = members.get(*segment).cloned() else {
                return Err(fold_error(
                    at,
                    format!("the record has no member {segment:?}"),
                ));
            };
            let field = (*segment).to_owned();
            (id, ty) = self.bind(member, Op::Field { record: id, field }, at)?;
        }
        Ok((id, ty))
    }

    #[doc = " `E.fold(list, init, (acc, elem) => step)`."]
    pub(super) fn fold(
        &mut self,
        list: P<Node>,
        init: P<Node>,
        step_node: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let (list, list_ty) = self.lower(list, depth)?;
        let CoreType::List { elem, .. } = list_ty else {
            return Err(fold_error(
                at,
                "E.fold folds a bounded list: a T.list(...) input or property",
            ));
        };
        let (init, init_ty) = self.lower(init, depth)?;
        let step = step(self.scope, step_node)?;
        let env = self.env;
        for name in step.params {
            if Some(name) == env.ctx
                || env.members.contains_key(name)
                || env.aliases.contains_key(name)
                || env.locals.contains_key(name)
                || self.fold_param(name).is_some()
            {
                return Err(fold_error(
                    step.node,
                    format!("fold parameter {name:?} shadows a name in scope"),
                ));
            }
        }
        let mut acc_ty = core_ty::widen(&init_ty).unwrap_or(init_ty);
        for _ in 0..MAX_WIDENINGS {
            let tables = self.tables.clone();
            let acc = self.fresh(at)?;
            let item = self.fresh(at)?;
            let [acc_name, elem_name] = step.params;
            self.folds.push((acc_name, acc, acc_ty.clone()));
            self.folds.push((elem_name, item, (*elem).clone()));
            let lowered = self.block(step.result, depth);
            self.folds.truncate(self.folds.len().saturating_sub(2));
            let (body, ty) = lowered?;
            let joined = core_ty::join(&acc_ty, &ty).ok_or_else(|| ill_typed(at, "E.fold"))?;
            if joined == acc_ty {
                let op = Op::Fold {
                    list,
                    init,
                    acc,
                    elem: item,
                    step: body,
                };
                return self.bind(acc_ty, op, at);
            }
            acc_ty = joined;
            self.tables = tables;
        }
        Err(fold_error(at, "the fold accumulator type does not settle"))
    }

    fn fresh(&mut self, at: P<Node>) -> Result<ValueId, CompileError> {
        let id = ValueId::from_raw(self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| unbounded(at, "the program exceeds the value id space"))?;
        Ok(id)
    }

    #[doc = " `E.listConcat(lhs, rhs)` lowered to [`Op::ListConcat`]."]
    pub(super) fn list_concat(
        &mut self,
        lhs: P<Node>,
        rhs: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let lhs = self.lower(lhs, depth)?;
        let rhs = self.lower(rhs, depth)?;
        let (lhs_id, lhs_ty) = self.retype(lhs, &rhs.1);
        let (rhs_id, rhs_ty) = self.retype(rhs, &lhs_ty);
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
            return Err(ill_typed(at, "E.listConcat"));
        };
        let elem =
            core_ty::join(&lhs_elem, &rhs_elem).ok_or_else(|| ill_typed(at, "E.listConcat"))?;
        let hard = norn_ir::ValueLimits::DEFAULT.hard_collection_max_items;
        let max_len = lhs_max
            .checked_add(rhs_max)
            .filter(|len| *len <= hard)
            .ok_or_else(|| unbounded(at, "E.listConcat exceeds the hard collection item limit"))?;
        self.bind(
            CoreType::List {
                elem: Box::new(elem),
                max_len,
            },
            Op::ListConcat {
                lhs: lhs_id,
                rhs: rhs_id,
            },
            at,
        )
    }

    #[doc = " `E.scaledBinary(fun, lhs, rhs, { scale, rounding })` lowered to [`Op::ScaledBinary`]."]
    pub(super) fn scaled_binary(
        &mut self,
        fun_node: P<Node>,
        lhs: P<Node>,
        rhs: P<Node>,
        spec: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let fun = match self.scope.string(fun_node)? {
            "add" => ScaledOp::Add,
            "subtract" => ScaledOp::Subtract,
            "multiply" => ScaledOp::Multiply,
            "divide" => ScaledOp::Divide,
            other => {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    format!(
                        "unknown scaledBinary op {other:?}; use add, subtract, multiply or divide"
                    ),
                    fun_node,
                ));
            }
        };
        let record = self
            .scope
            .record(spec, &["scale", "rounding"], &["scale", "rounding"])?;
        let scale: u8 = self.scope.unsigned(record.require("scale")?)?;
        let rounding = rounding(self.scope, record.require("rounding")?)?;
        let (lhs_id, lhs_ty) = self.lower(lhs, depth)?;
        let (rhs_id, rhs_ty) = self.lower(rhs, depth)?;
        let ty = match (core_ty::numeric(&lhs_ty), core_ty::numeric(&rhs_ty)) {
            (Some((_, None)), Some((_, None))) => core_ty::wide(scale, None),
            (Some((_, lu)), Some((_, ru)))
                if lu == ru && matches!(fun, ScaledOp::Add | ScaledOp::Subtract) =>
            {
                core_ty::wide(scale, lu)
            }
            (Some((_, unit)), Some((_, None)))
                if matches!(fun, ScaledOp::Multiply | ScaledOp::Divide) =>
            {
                core_ty::wide(scale, unit)
            }
            (Some((_, None)), Some((_, unit))) if matches!(fun, ScaledOp::Multiply) => {
                core_ty::wide(scale, unit)
            }
            (Some(_), Some(_)) if matches!(fun, ScaledOp::Divide) => core_ty::wide(scale, None),
            _ => None,
        };
        let ty = ty.ok_or_else(|| ill_typed(at, "E.scaledBinary"))?;
        self.bind(
            ty,
            Op::ScaledBinary {
                fun,
                lhs: lhs_id,
                rhs: rhs_id,
                scale,
                rounding,
            },
            at,
        )
    }

    #[doc = " `<alias>.<property> <fun> amount`: one side of a ledger transfer."]
    pub(in crate::compiler::v2) fn transfer(
        scope: &'a Scope,
        env: &'a Env<'a>,
        (alias, property): (&str, &str),
        fun: BinOp,
        amount: P<Node>,
    ) -> Result<(CoreProgram, CoreType), CompileError> {
        Self::program_with(scope, env, amount, |core| {
            let balance = core.read(alias, &[property], amount, false)?;
            let value = core.lower(amount, 0)?;
            core.combine(fun, balance, value, amount)
        })
    }
}

fn fold_error(at: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-FOLD", message, at)
}
