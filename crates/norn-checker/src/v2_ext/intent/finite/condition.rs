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
type Slots = BTreeMap<String, ValueId>;

#[derive(Default)]
struct Formula {
    params: IdxVec<ParamId, Param>,
    terms: Vec<Let>,
}

impl Formula {
    fn bind(&mut self, ty: CoreType, op: Op) -> Result<ValueId> {
        let slot = u32::try_from(self.terms.len()).map_err(|why| why.to_string())?;
        if slot >= MAX_BINDINGS {
            return Err("writer condition exceeds the binding limit".into());
        }
        let id = ValueId::from_raw(slot);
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
            slots.insert(key.clone(), slot);
        }
        Ok(slots)
    }

    fn substitute(&self, id: ValueId, ty: &CoreType) -> Result<ValueId> {
        let slot = usize::try_from(id.raw()).map_err(|why| why.to_string())?;
        let source = self.terms.get(slot).ok_or("unknown condition variable")?;
        let exact = matches!(
            ty,
            CoreType::Bool
                | CoreType::Int(_)
                | CoreType::Date
                | CoreType::Text { .. }
                | CoreType::Enum { .. }
        ) || ty
            .decimal_parts()
            .is_some_and(|(dec, _)| dec.rounding.is_none());
        if !exact || !crate::ifc::v2::admission::within(&Abs::of(&source.ty)?, &Abs::of(ty)?) {
            return Err("incompatible writer substitution".into());
        }
        Ok(id)
    }

    fn append(&mut self, rule: &Program, row: &Slots, input: &Slots) -> Result<ValueId> {
        let program = rule.total_program()?;
        let mut mapped = BTreeMap::<ValueId, ValueId>::new();
        for term in &program.body.lets {
            let resolve = |key: &ValueId| mapped.get(key).copied().ok_or("unbound proof operand");
            let id = if let Op::Read { path } = &term.op {
                let slot = row
                    .get(path.property.as_str())
                    .ok_or("row read before initialization")?;
                self.substitute(*slot, &term.ty)?
            } else if let Op::Param { param } = &term.op {
                let key = program.params.get(*param).ok_or("unknown parameter")?;
                let slot = input.get(&key.name).ok_or("missing proof input")?;
                self.substitute(*slot, &term.ty)?
            } else {
                let op = if let Op::Bin { fun, lhs, rhs } = &term.op {
                    Op::Bin {
                        fun: *fun,
                        lhs: resolve(lhs)?,
                        rhs: resolve(rhs)?,
                    }
                } else if let Op::Un { fun, arg } = &term.op {
                    Op::Un {
                        fun: *fun,
                        arg: resolve(arg)?,
                    }
                } else if matches!(term.op, Op::Const { .. }) {
                    term.op.clone()
                } else {
                    return Err("writer condition needs a straight-line expression".into());
                };
                self.bind(term.ty.clone(), op)?
            };
            mapped.insert(term.id, id);
        }
        mapped
            .get(&program.body.result)
            .copied()
            .ok_or_else(|| "missing proof result".into())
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
    for &refusal in &action.refusals {
        let guard = formula.append(refusal, &before, &input)?;
        hypotheses.push(formula.not(guard)?);
    }
    let mut after = before.clone();
    for (&field, &rule) in &action.writes {
        let value = formula.append(rule, &before, &input)?;
        after.insert(field.to_owned(), value);
    }
    if after.keys().ne(shape.keys()) {
        return Err("constructor leaves a field uninitialized".into());
    }
    let result = formula.append(target, &after, &empty)?;
    formula.imply(hypotheses, result)
}
