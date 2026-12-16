#![doc = " Reduce total short-circuit predicates and exact pair sums to affine operations."]
#![doc = " The caller admits both the source and the reduced program under its finite bounds."]

use super::{BinOp, BoundedBounds, CoreProgram, CoreType, Let, Literal, Op, ValueId, demand};
use norn_ir::v2::{core::TallyMeasure, row::RowComparison};
use std::collections::BTreeSet;

#[derive(Default)]
struct Facts {
    nonnegative: BTreeSet<ValueId>,
    zero: BTreeSet<ValueId>,
    proven: BTreeSet<ValueId>,
}

impl Facts {
    fn record(&mut self, binding: &Let, bounds: &BoundedBounds<'_>) {
        if let Op::Read { path } = &binding.op
            && bounds
                .intervals
                .get(path.property.as_str())
                .is_some_and(|(lo, _)| *lo >= 0)
        {
            self.nonnegative.insert(binding.id);
        }
        if let Op::Const {
            value: Literal::Decimal(value),
        } = &binding.op
            && value.as_str() == "0"
        {
            self.zero.insert(binding.id);
        }
        if let Op::Bin { fun, lhs, rhs } = &binding.op
            && ((*fun == BinOp::Ge && self.nonnegative.contains(lhs) && self.zero.contains(rhs))
                || (*fun == BinOp::And && self.proven.contains(lhs) && self.proven.contains(rhs)))
        {
            self.proven.insert(binding.id);
        }
    }
}

fn pair_sum(lets: &mut [Let], list: ValueId, rhs: ValueId) -> Result<Op, String> {
    let pair = lets.last_mut().ok_or("missing sum operands")?;
    let (CoreType::List { elem, .. }, Op::List { items }) = (&pair.ty, &pair.op) else {
        return Err("unsupported aggregate source".into());
    };
    let [a, b] = items.as_slice() else {
        return Err("expected two exact terms".into());
    };
    demand(pair.id == list, "expected adjacent sum operands")?;
    pair.op = Op::Bin {
        fun: BinOp::Add,
        lhs: *a,
        rhs: *b,
    };
    pair.ty = elem.as_ref().clone();
    Ok(Op::Bin {
        fun: BinOp::Eq,
        lhs: rhs,
        rhs: list,
    })
}

pub(super) fn reduce(
    program: &CoreProgram,
    bounds: &BoundedBounds<'_>,
) -> Result<CoreProgram, String> {
    let mut result = program.clone();
    let mut facts = Facts::default();
    let flat = &mut result.body.lets;
    for mut binding in std::mem::take(flat) {
        if let Op::If {
            cond,
            then,
            otherwise,
        } = &mut binding.op
        {
            if matches!(otherwise.lets.as_slice(), [Let { id, op: Op::Const { value: Literal::Bool(false) }, .. }] if *id == otherwise.result)
            {
                for step in then.lets.drain(..) {
                    facts.record(&step, bounds);
                    flat.push(step);
                }
                binding.op = Op::Bin {
                    fun: BinOp::And,
                    lhs: *cond,
                    rhs: then.result,
                };
            } else {
                demand(
                    BTreeSet::contains(&facts.proven, cond),
                    "branch undecided within finite bounds",
                )?;
                let last = then.lets.pop().ok_or("missing selected result")?;
                demand(
                    last.id == then.result && last.ty == binding.ty,
                    "inexact selected result",
                )?;
                flat.append(&mut then.lets);
                binding.op = last.op;
            }
        } else if let Op::Tally {
            list,
            filter: None,
            measure:
                TallyMeasure::SumCompare {
                    field: None,
                    cmp: RowComparison::Equal,
                    rhs,
                },
        } = &binding.op
        {
            binding.op = pair_sum(flat, *list, *rhs)?;
        }
        facts.record(&binding, bounds);
        flat.push(binding);
    }
    Ok(result)
}
