use std::sync::Arc;

use norn_ir::v2::core::{CoreProgram, Footprint, Literal, Op, ReadPath};
use norn_ir::v2::idx::Idx;
use norn_ir::v2::ty::CoreType;

use crate::eval::{CompleteReads, EvalExit, EvalReport, ExecutedReads, ValidatedInputs};
use crate::value::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operand {
    Literal(i64),
    Read(u16),
    Param(u16),
}

impl Operand {
    #[inline]
    fn load(self, inputs: &ValidatedInputs) -> Option<i64> {
        let value = match self {
            Self::Literal(value) => return Some(value),
            Self::Read(index) => inputs.dense_reads.get(usize::from(index))?.as_ref()?,
            Self::Param(index) => inputs.params.get(usize::from(index))?,
        };
        let Value::Int(number) = value else {
            return None;
        };
        Some(*number)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Predicate {
    left: Operand,
    right: Operand,
    relation: u8,
    fuel: u64,
    reads: Arc<Footprint>,
}

impl Predicate {
    pub(crate) fn lower(
        program: &CoreProgram,
        paths: &[ReadPath],
        complete: Option<&CompleteReads>,
    ) -> Option<Self> {
        let full = complete?;
        let (last, bindings) = program.body.lets.split_last()?;
        if !program.tables.is_empty()
            || last.id != program.body.result
            || last.ty != CoreType::Bool
            || program.body.lets.len() > usize::from(u16::MAX)
        {
            return None;
        }
        let Op::Bin { fun, lhs, rhs } = &last.op else {
            return None;
        };
        let relation = crate::vm::cmp_flag_of(*fun)?;
        let mut left = None;
        let mut right = None;
        let mut observed = 0_u64;
        for binding in bindings {
            let CoreType::Int(range) = &binding.ty else {
                return None;
            };
            let operand = if let Op::Const {
                value: Literal::Int(value),
            } = &binding.op
            {
                if !(range.lo..=range.hi).contains(value) {
                    return None;
                }
                Operand::Literal(*value)
            } else if let Op::Read { path } = &binding.op {
                let index = u16::try_from(paths.binary_search(path).ok()?).ok()?;
                observed = crate::observation_core::observe(observed, u32::from(index));
                Operand::Read(index)
            } else if let Op::Param { param } = &binding.op {
                if program.params.get(*param)?.ty != binding.ty {
                    return None;
                }
                Operand::Param(u16::try_from(param.raw()).ok()?)
            } else {
                return None;
            };
            if binding.id == *lhs {
                left = Some(operand);
            }
            if binding.id == *rhs {
                right = Some(operand);
            }
        }
        Some(Self {
            left: left?,
            right: right?,
            relation,
            fuel: u64::try_from(bindings.len())
                .ok()?
                .checked_mul(2)?
                .checked_add(4)?,
            reads: full.for_reads(observed)?,
        })
    }

    #[inline]
    pub(crate) fn evaluate(&self, inputs: &ValidatedInputs, budget: u64) -> Option<EvalReport> {
        if self.fuel > budget {
            return None;
        }
        let order = self.left.load(inputs)?.cmp(&self.right.load(inputs)?);
        Some(EvalReport {
            exit: EvalExit::Value(Value::Bool(crate::vm::eval_cmp_ord(self.relation, order))),
            executed_reads: ExecutedReads::shared(&self.reads),
            fuel_used: self.fuel,
        })
    }
}
