use std::sync::Arc;

use norn_ir::v2::core::{BinOp, CoreProgram, Footprint, Literal, Op, ReadPath};
use norn_ir::v2::idx::Idx;
use norn_ir::v2::ty::CoreType;

use crate::eval::{CompleteReads, EvalExit, EvalReport, ExecutedReads, ValidatedInputs};
use crate::value::Value;

use crate::predicate_core::{self, Binding, Code, Operand, Relation};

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
    code: Code,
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
        let relation = match fun {
            BinOp::Eq => Relation::Equal,
            BinOp::Ne => Relation::Different,
            BinOp::Lt => Relation::Less,
            BinOp::Le => Relation::AtMost,
            BinOp::Gt => Relation::Greater,
            BinOp::Ge => Relation::AtLeast,
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Min
            | BinOp::Max
            | BinOp::TryMul
            | BinOp::NearestQuotients
            | BinOp::And
            | BinOp::Or => return None,
        };
        let mut sources = Vec::with_capacity(bindings.len());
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
                Operand::Read(index)
            } else if let Op::Param { param } = &binding.op {
                if program.params.get(*param)?.ty != binding.ty {
                    return None;
                }
                Operand::Param(u16::try_from(param.raw()).ok()?)
            } else {
                return None;
            };
            sources.push(Binding {
                name: binding.id.raw(),
                source: operand,
            });
        }
        let code = predicate_core::lower(&sources, lhs.raw(), rhs.raw(), relation)?;
        Some(Self {
            code,
            reads: full.for_reads(code.observed)?,
        })
    }

    #[inline]
    pub(crate) fn evaluate(&self, inputs: &ValidatedInputs, budget: u64) -> Option<EvalReport> {
        let answer = predicate_core::compare(
            self.code,
            self.code.left.load(inputs)?,
            self.code.right.load(inputs)?,
            budget,
        )?;
        Some(EvalReport {
            exit: EvalExit::Value(Value::Bool(answer)),
            executed_reads: ExecutedReads::shared(&self.reads),
            fuel_used: self.code.fuel,
        })
    }
}
