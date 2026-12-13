//! Bounded folds, record member projection and ledger-transfer programs of
//! the core lowering.
//!
//! `E.fold(list, init, (acc, elem) => step)` lowers to [`Op::Fold`]: the
//! accumulator takes the widest type of its kind that both `init` and the step
//! result fit, re-lowering the step once per widening, and `elem.member`
//! projects a record element with [`Op::Field`]. A fold has no ZEN form, so
//! its rule carries only the structured program.

use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, CoreProgram, Op};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;
use tsrs_ast::Node;
use tsrs_core::P;

use super::{Core, Env, Lowered, ill_typed, unbounded};
use crate::compiler::types::CompileError;
use crate::compiler::v2::core_ty;
use crate::compiler::v2::lambda::step;
use crate::compiler::v2::syntax::Scope;

const MAX_WIDENINGS: usize = 4;

impl<'a> Core<'a> {
    /// Lower in source order. The record's canonical key order must not
    /// rearrange the evaluation of its members.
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

    /// The value and type of the innermost fold parameter named `name`.
    pub(super) fn fold_param(&self, name: &str) -> Option<Lowered> {
        self.folds
            .iter()
            .rev()
            .find(|(param, _, _)| *param == name)
            .map(|(_, id, ty)| (*id, ty.clone()))
    }

    /// `value.a.b`: one [`Op::Field`] per member of a record value.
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

    /// `E.fold(list, init, (acc, elem) => step)`.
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

    /// `<alias>.<property> <fun> amount`: one side of a ledger transfer.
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
