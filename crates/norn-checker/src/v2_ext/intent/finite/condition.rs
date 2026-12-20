use std::collections::BTreeMap;

use norn_core::{Abs, AdmittedCore, Totality, admit_core};
use norn_ir::v2::{
    core::{BinOp, Block, CoreProgram, Let, Op, Param, UnOp},
    idx::{Idx, IdxVec, ParamId, ValueId},
    ty::CoreType,
};

use super::{Program, Result, Shape, projection::Projection};
use crate::v2_ext::env;

const MAX_BINDINGS: u32 = 192;
const MAX_DEPTH: usize = 64;
#[derive(Clone)]
struct Slot {
    id: ValueId,
    range: Abs,
}

impl Slot {
    fn substitute(&self, ty: &CoreType) -> Result<ValueId> {
        if !exact_type(ty) || !crate::ifc::v2::admission::within(&self.range, &Abs::of(ty)?) {
            return Err("incompatible writer substitution".into());
        }
        Ok(self.id)
    }
}

type Slots = BTreeMap<String, Slot>;
type Scope = BTreeMap<ValueId, ValueId>;

pub(super) fn exact_type(ty: &CoreType) -> bool {
    matches!(
        ty,
        CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Date
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Currency
    ) || ty
        .decimal_parts()
        .is_some_and(|(dec, _)| dec.rounding.is_none())
}

struct Bindings<'a> {
    rule: &'a Program,
    program: &'a CoreProgram,
    row: &'a Slots,
    input: &'a Slots,
}

#[derive(Default)]
struct Formula {
    params: IdxVec<ParamId, Param>,
    allocated: u32,
    terms: Vec<Let>,
}

impl Formula {
    fn alloc(&mut self) -> Result<ValueId> {
        if self.allocated >= MAX_BINDINGS {
            return Err("writer condition exceeds the binding limit".into());
        }
        let id = ValueId::from_raw(self.allocated);
        self.allocated = self.allocated.saturating_add(1);
        Ok(id)
    }

    fn bind(&mut self, ty: CoreType, op: Op) -> Result<ValueId> {
        let id = self.alloc()?;
        self.terms.push(Let { id, ty, op });
        Ok(id)
    }

    fn variables(&mut self, fields: &Shape) -> Result<Slots> {
        let mut slots = Slots::new();
        for (key, ty) in fields {
            let param = self
                .params
                .push(Param {
                    name: format!("v{}", self.params.len()),
                    ty: ty.clone(),
                })
                .map_err(|why| why.to_string())?;
            let slot = self.bind(ty.clone(), Op::Param { param })?;
            slots.insert(
                key.clone(),
                Slot {
                    id: slot,
                    range: Abs::of(ty)?,
                },
            );
        }
        Ok(slots)
    }

    fn lower_block(
        &mut self,
        block: &Block,
        bindings: &Bindings<'_>,
        outer: &Scope,
        depth: usize,
    ) -> Result<Block> {
        if depth > MAX_DEPTH {
            return Err("writer condition exceeds the nesting limit".into());
        }
        let mut mapped = outer.clone();
        let mut lets = Vec::new();
        for term in &block.lets {
            let id = if let Op::Read { path } = &term.op {
                if !path.hops.is_empty() {
                    return Err("writer condition needs direct field reads".into());
                }
                let slot = if let Some(input) = bindings.rule.peer_input(path) {
                    bindings.input.get(input).ok_or("missing peer field")?
                } else {
                    bindings
                        .row
                        .get(path.property.as_str())
                        .ok_or("row read before initialization")?
                };
                slot.substitute(&term.ty)?
            } else if let Op::Param { param } = &term.op {
                let key = bindings
                    .program
                    .params
                    .get(*param)
                    .ok_or("unknown parameter")?;
                let slot = bindings.input.get(&key.name).ok_or("missing proof input")?;
                slot.substitute(&term.ty)?
            } else {
                if !exact_type(&term.ty) {
                    return Err("unsupported binding type in writer condition".into());
                }
                let op = self.lower_op(&term.op, bindings, &mapped, depth)?;
                let id = self.alloc()?;
                lets.push(Let {
                    id,
                    ty: term.ty.clone(),
                    op,
                });
                id
            };
            if mapped.insert(term.id, id).is_some() {
                return Err("duplicate proof binding".into());
            }
        }
        let result = mapped
            .get(&block.result)
            .copied()
            .ok_or("missing proof result")?;
        Ok(Block { lets, result })
    }

    fn lower_op(
        &mut self,
        op: &Op,
        bindings: &Bindings<'_>,
        mapped: &Scope,
        depth: usize,
    ) -> Result<Op> {
        let resolve = |key: &ValueId| mapped.get(key).copied().ok_or("unbound proof operand");
        if let Op::Bin { fun, lhs, rhs } = op {
            Ok(Op::Bin {
                fun: *fun,
                lhs: resolve(lhs)?,
                rhs: resolve(rhs)?,
            })
        } else if let Op::Un { fun, arg } = op {
            Ok(Op::Un {
                fun: *fun,
                arg: resolve(arg)?,
            })
        } else if matches!(op, Op::Const { .. }) {
            Ok(op.clone())
        } else if let Op::If {
            cond,
            then,
            otherwise,
        } = op
        {
            let next = depth
                .checked_add(1)
                .ok_or("writer condition exceeds the nesting limit")?;
            let cond = resolve(cond)?;
            let then = self.lower_block(then, bindings, mapped, next)?;
            let otherwise = self.lower_block(otherwise, bindings, mapped, next)?;
            Ok(Op::If {
                cond,
                then,
                otherwise,
            })
        } else {
            Err("unsupported operation in writer condition".into())
        }
    }

    fn append(&mut self, rule: &Program, row: &Slots, input: &Slots) -> Result<ValueId> {
        let program = rule.total_program()?;
        let bindings = Bindings {
            rule,
            program,
            row,
            input,
        };
        let block = self.lower_block(&program.body, &bindings, &Scope::new(), 0)?;
        self.terms.extend(block.lets);
        Ok(block.result)
    }

    fn not(&mut self, arg: ValueId) -> Result<ValueId> {
        self.bind(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::Not,
                arg,
            },
        )
    }

    fn imply(mut self, hypotheses: Vec<ValueId>, mut result: ValueId) -> Result<AdmittedCore> {
        for hypothesis in hypotheses {
            let lhs = self.not(hypothesis)?;
            result = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun: BinOp::Or,
                    lhs,
                    rhs: result,
                },
            )?;
        }
        let program = CoreProgram {
            params: self.params,
            tables: IdxVec::new(),
            body: Block {
                lets: self.terms,
                result,
            },
        };
        let core = admit_core(program, &env(&[])).map_err(|why| why.to_string())?;
        if core.totality() != Totality::Total {
            return Err("writer condition may trap".into());
        }
        Ok(core)
    }
}

pub(super) fn condition<'a>(
    shape: &Shape,
    laws: impl Iterator<Item = &'a Program>,
    target: &Program,
    action: &Projection<'_>,
) -> Result<AdmittedCore> {
    let mut formula = Formula::default();
    let mut hypotheses = Vec::new();
    let empty = Slots::new();
    let before = if action.creates {
        Slots::new()
    } else {
        let row = formula.variables(shape)?;
        for law in laws {
            hypotheses.push(formula.append(law, &row, &empty)?);
        }
        row
    };
    let input = formula.variables(&action.inputs)?;
    for &(_, refusal) in &action.refusals {
        let guard = formula.append(refusal, &before, &input)?;
        hypotheses.push(formula.not(guard)?);
    }
    let mut after = before.clone();
    for (&field, &rule) in &action.writes {
        let value = formula.append(rule, &before, &input)?;
        after.insert(
            field.to_owned(),
            Slot {
                id: value,
                range: rule.range().clone(),
            },
        );
    }
    if after.keys().ne(shape.keys()) {
        return Err("constructor leaves a field uninitialized".into());
    }
    let result = formula.append(target, &after, &empty)?;
    formula.imply(hypotheses, result)
}
