mod optional;

use optional::Operand;
use std::collections::BTreeMap;

use norn_core::{Abs, AdmittedCore, Totality, admit_core};
use norn_ir::v2::{
    core::{BinOp, Block, CoreProgram, Let, Literal, Op, Param, UnOp},
    idx::{Idx, IdxVec, ParamId, ValueId},
    ty::CoreType,
};

use super::{Program, Result, Shape, projection::Projection};
use crate::v2_ext::env;

const MAX_BINDINGS: u32 = 192;
const MAX_DEPTH: usize = 64;
#[derive(Clone)]
struct Slot {
    value: Operand,
    range: Abs,
}

impl Slot {
    fn substitute(&self, ty: &CoreType) -> Result<Operand> {
        if !exact_type(ty.non_optional())
            || !crate::ifc::v2::admission::within(&self.range, &Abs::of(ty)?)
        {
            return Err("incompatible writer substitution".into());
        }
        Ok(self.value)
    }
}

type Slots = BTreeMap<String, Slot>;
type Scope<'a> = BTreeMap<ValueId, (Operand, &'a CoreType)>;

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
    bounds: Vec<ValueId>,
    assignments: Vec<ValueId>,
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

    fn bind_local(&mut self, local: &mut Vec<Let>, ty: CoreType, op: Op) -> Result<ValueId> {
        let id = self.alloc()?;
        local.push(Let { id, ty, op });
        Ok(id)
    }

    fn parameter(&mut self, ty: &CoreType) -> Result<Op> {
        let param = self
            .params
            .push(Param {
                name: format!("v{}", self.params.len()),
                ty: ty.clone(),
            })
            .map_err(|why| why.to_string())?;
        Ok(Op::Param { param })
    }

    fn input(&mut self, ty: &CoreType) -> Result<ValueId> {
        let op = self.parameter(ty)?;
        self.bind(ty.clone(), op)
    }

    fn variables(&mut self, fields: &Shape) -> Result<Slots> {
        let mut slots = Slots::new();
        for (key, ty) in fields {
            let value = if let CoreType::Option { inner } = ty {
                if !exact_type(inner) {
                    return Err("unsupported optional writer field".into());
                }
                Operand::Optional {
                    present: self.input(&CoreType::Bool)?,
                    payload: self.input(inner)?,
                }
            } else {
                Operand::Scalar(self.input(ty)?)
            };
            slots.insert(
                key.clone(),
                Slot {
                    value,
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
        outer: &Scope<'_>,
        depth: usize,
    ) -> Result<(Vec<Let>, Operand)> {
        if depth > MAX_DEPTH {
            return Err("writer condition exceeds the nesting limit".into());
        }
        let mut mapped = outer.clone();
        let mut lets = Vec::new();
        for term in &block.lets {
            let value = if let Op::Read { path } = &term.op {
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
            } else if let Some(value) = self.option_op(term, &mapped, &mut lets)? {
                value
            } else {
                if !exact_type(&term.ty) {
                    return Err("unsupported binding type in writer condition".into());
                }
                let op = self.lower_op(&term.op, bindings, &mapped, depth)?;
                Operand::Scalar(self.bind_local(&mut lets, term.ty.clone(), op)?)
            };
            if mapped.insert(term.id, (value, &term.ty)).is_some() {
                return Err("duplicate proof binding".into());
            }
        }
        let result = mapped
            .get(&block.result)
            .map(|(operand, _)| *operand)
            .ok_or("missing proof result")?;
        Ok((lets, result))
    }

    fn lower_op(
        &mut self,
        op: &Op,
        bindings: &Bindings<'_>,
        mapped: &Scope<'_>,
        depth: usize,
    ) -> Result<Op> {
        let resolve = |key: &ValueId| -> Result<ValueId> {
            let (operand, _) = mapped.get(key).ok_or("unbound proof operand")?;
            operand.scalar()
        };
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
            let mut arm = |source: &Block| -> Result<Block> {
                let (lets, result) = self.lower_block(source, bindings, mapped, next)?;
                Ok(Block {
                    lets,
                    result: result.scalar()?,
                })
            };
            let then = arm(then)?;
            let otherwise = arm(otherwise)?;
            Ok(Op::If {
                cond,
                then,
                otherwise,
            })
        } else {
            Err("unsupported operation in writer condition".into())
        }
    }

    fn append(&mut self, rule: &Program, row: &Slots, input: &Slots) -> Result<Operand> {
        let program = rule.total_program()?;
        let bindings = Bindings {
            rule,
            program,
            row,
            input,
        };
        let (lets, result) = self.lower_block(&program.body, &bindings, &Scope::new(), 0)?;
        self.terms.extend(lets);
        Ok(result)
    }

    fn check_assignment(&mut self, value: ValueId, target: &CoreType) -> Result<()> {
        let (lo, hi) = if let CoreType::Int(bounds) = target {
            (Literal::Int(bounds.lo), Literal::Int(bounds.hi))
        } else if let Some((bounds, _)) = target.decimal_parts()
            && bounds.rounding.is_none()
            && bounds.scale <= 18
        {
            (
                Literal::Decimal(bounds.lo.clone()),
                Literal::Decimal(bounds.hi.clone()),
            )
        } else {
            return Err("unsupported write range".into());
        };
        for (fun, bound) in [(BinOp::Ge, lo), (BinOp::Le, hi)] {
            let rhs = self.bind(target.clone(), Op::Const { value: bound })?;
            let test = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun,
                    lhs: value,
                    rhs,
                },
            )?;
            self.bounds.push(test);
        }
        Ok(())
    }

    fn assignment(&mut self, rule: &Program, value: Operand, target: &CoreType) -> Result<Slot> {
        let mut range = rule.range().clone();
        if let (CoreType::Option { inner }, Operand::Scalar(payload)) = (target, value) {
            let declared = Abs::of(inner)?;
            let payload = if crate::ifc::v2::admission::within(&range, &declared) {
                payload
            } else {
                self.check_assignment(payload, inner)?;
                let stored = self.input(inner)?;
                let equality = self.bind(
                    CoreType::Bool,
                    Op::Bin {
                        fun: BinOp::Eq,
                        lhs: stored,
                        rhs: payload,
                    },
                )?;
                self.assignments.push(equality);
                range = declared;
                stored
            };
            let present = self.bind(
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(true),
                },
            )?;
            return Ok(Slot {
                value: Operand::Optional { present, payload },
                range: Abs::Opt {
                    may_none: false,
                    inner: Box::new(range),
                },
            });
        }
        let declared = Abs::of(target)?;
        if !crate::ifc::v2::admission::within(&range, &declared) {
            self.check_assignment(value.scalar()?, target)?;
            range = declared;
        }
        Ok(Slot { value, range })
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

    fn assuming(&mut self, hypotheses: Vec<ValueId>, mut result: ValueId) -> Result<ValueId> {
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
        Ok(result)
    }

    fn imply(mut self, hypotheses: Vec<ValueId>, mut result: ValueId) -> Result<AdmittedCore> {
        let assignments = std::mem::take(&mut self.assignments);
        result = self.assuming(assignments, result)?;
        for lhs in std::mem::take(&mut self.bounds) {
            result = self.bind(
                CoreType::Bool,
                Op::Bin {
                    fun: BinOp::And,
                    lhs,
                    rhs: result,
                },
            )?;
        }
        result = self.assuming(hypotheses, result)?;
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
    build(shape, laws, target, action)
}

pub(super) fn proposal_condition(
    shape: &Shape,
    target: &Program,
    action: &Projection<'_>,
) -> Result<AdmittedCore> {
    build(shape, std::iter::once(target), target, action)
}

fn build<'a>(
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
            hypotheses.push(formula.append(law, &row, &empty)?.scalar()?);
        }
        row
    };
    let input = formula.variables(&action.inputs)?;
    for &(_, refusal) in &action.refusals {
        let guard = formula.append(refusal, &before, &input)?.scalar()?;
        hypotheses.push(formula.not(guard)?);
    }
    let mut after = before.clone();
    for (&field, &rule) in &action.writes {
        let value = formula.append(rule, &before, &input)?;
        let declared = shape
            .get(field)
            .ok_or("write target is outside the projected row")?;
        let slot = formula.assignment(rule, value, declared)?;
        after.insert(field.to_owned(), slot);
    }
    if after.keys().ne(shape.keys()) {
        return Err("constructor leaves a field uninitialized".into());
    }
    let result = formula.append(target, &after, &empty)?.scalar()?;
    formula.imply(hypotheses, result)
}
