use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Op, ScaledOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;
use tsrs_ast::{Node, get_source_file_of_node, is_node_descendant_of};
use tsrs_core::P;

use super::{Core, Env, ListBinding, Lowered, ill_typed, unbounded};
use crate::compiler::types::CompileError;
use crate::compiler::v2::core_ty;
use crate::compiler::v2::lambda::{Step, step};
use crate::compiler::v2::syntax::Scope;
use crate::compiler::v2::types::rounding;

const MAX_WIDENINGS: usize = 4;

impl<'a> Core<'a> {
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
        let (id, ty) = self.retype(value, hint, node)?;
        crate::compiler::v2::dx_action::fit(&ty, Some(hint.clone()), node)?;
        Ok(id)
    }

    pub(super) fn list_binding(&self, reference: P<Node>) -> Result<Option<Lowered>, CompileError> {
        let owner = self
            .folds
            .last()
            .map(|binding| binding.owner)
            .or_else(|| self.env.lexical.lambda().map(|lambda| lambda.node));
        if let Some(owner) = owner
            && get_source_file_of_node(reference) != get_source_file_of_node(owner)
        {
            return Err(CompileError::new(
                "NORN-V2-IMPORT",
                "a callback cannot resolve a name inside an imported expression in the caller's scope",
                reference,
            ));
        }
        let name = reference.text();
        Ok(self
            .folds
            .iter()
            .rev()
            .find(|binding| binding.name == name && is_node_descendant_of(reference, binding.owner))
            .map(|binding| binding.value.clone()))
    }

    pub(super) fn read_setting(
        &mut self,
        argument: P<Node>,
        call: P<Node>,
    ) -> Result<Lowered, CompileError> {
        let invalid = || {
            CompileError::new(
                "NORN-V2-SETTING",
                "E.readSetting in an action needs a module-level Norn.setting binding",
                argument,
            )
        };
        let super::LexicalScope::Decision(decide) = &self.env.lexical else {
            return Err(invalid());
        };
        let node = Scope::unwrap(argument);
        if node.kind() != tsrs_ast::Kind::Identifier
            || self.list_binding(node)?.is_some()
            || (decide.contains(node) && decide.binds(node.text()))
        {
            return Err(invalid());
        }
        let setting = self
            .scope
            .symbol(node)
            .and_then(|name| self.env.settings.get(name))
            .filter(|value| value.value.is_some())
            .ok_or_else(invalid)?;
        self.bind(
            setting.ty.clone(),
            Op::ReadSetting {
                key: setting.key.clone(),
                as_of: None,
            },
            call,
        )
    }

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

    pub(super) fn list_step<const N: usize>(
        &mut self,
        step: &Step<N>,
        args: [Lowered; N],
        depth: usize,
        lower: impl FnOnce(&mut Self, P<Node>, usize) -> Result<Lowered, CompileError>,
    ) -> Result<(Block, CoreType), CompileError> {
        let env = self.env;
        for name in step
            .params
            .into_iter()
            .chain(step.locals.iter().map(|(name, _)| *name))
        {
            if env
                .lexical
                .lambda()
                .is_some_and(|lambda| lambda.binds(name))
                || env.aliases.contains_key(name)
                || self.scope.imports_name(name)
                || self.folds.iter().any(|binding| binding.name == name)
            {
                return Err(fold_error(
                    step.node,
                    format!("list binding {name:?} shadows a name in scope"),
                ));
            }
        }
        let count = self.folds.len();
        self.folds.extend(
            step.params
                .into_iter()
                .zip(args)
                .map(|(name, value)| ListBinding {
                    name,
                    owner: step.node,
                    value,
                    initializer: Vec::new(),
                }),
        );
        let outer = std::mem::take(&mut self.lets);
        let lowered = step
            .locals
            .iter()
            .try_for_each(|&(name, init)| {
                if self.scope.has_binding(name) {
                    return Err(fold_error(
                        init,
                        format!("list binding {name:?} shadows a module declaration"),
                    ));
                }
                let (local, ty) = self.block(init, depth)?;
                self.folds.push(ListBinding {
                    name,
                    owner: step.node,
                    value: (local.result, ty),
                    initializer: local.lets,
                });
                Ok(())
            })
            .and_then(|()| lower(self, step.result, depth));
        let mut lets: Vec<_> = self
            .folds
            .drain(count..)
            .flat_map(|binding| binding.initializer)
            .collect();
        lets.extend(std::mem::replace(&mut self.lets, outer));
        let (result, ty) = lowered?;
        Ok((Block { lets, result }, ty))
    }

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
        let step = step(step_node)?;
        let mut acc_ty = core_ty::widen(&init_ty).unwrap_or(init_ty);
        for _ in 0..MAX_WIDENINGS {
            let tables = self.tables.clone();
            let acc = self.fresh(at)?;
            let item = self.fresh(at)?;
            let (body, ty) = self.list_step(
                &step,
                [(acc, acc_ty.clone()), (item, (*elem).clone())],
                depth,
                Self::lower,
            )?;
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

    pub(super) fn fresh(&mut self, at: P<Node>) -> Result<ValueId, CompileError> {
        let id = ValueId::from_raw(self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| unbounded(at, "the program exceeds the value id space"))?;
        Ok(id)
    }

    pub(super) fn list_concat(
        &mut self,
        lhs: P<Node>,
        rhs: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let lhs = self.lower(lhs, depth)?;
        let rhs = self.lower(rhs, depth)?;
        let (lhs_id, lhs_ty) = self.retype(lhs, &rhs.1, at)?;
        let (rhs_id, rhs_ty) = self.retype(rhs, &lhs_ty, at)?;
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
