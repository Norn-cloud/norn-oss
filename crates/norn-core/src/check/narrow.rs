use norn_ir::v2::core::{BinOp, Block, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;

use super::{Analyzer, Env};
use crate::abs::Abs;
use crate::ops::{self, Narrow};
use crate::value::Date;

impl<'p> Analyzer<'p> {
    fn block_const_bool(&self, block: &Block, expected: bool) -> bool {
        block.lets.iter().all(|binding| binding.id == block.result)
            && matches!(
                self.defs.get(block.result).copied(),
                Some(Op::Const {
                    value: Literal::Bool(flag),
                }) if *flag == expected
            )
    }

    pub(super) fn read_path_of(&self, id: ValueId) -> Option<&'p ReadPath> {
        let Some(Op::Read { path }) = self.defs.get(id).copied() else {
            return None;
        };
        Some(path)
    }

    fn resolved_abs<'a>(&'a self, id: ValueId, env: &'a Env) -> Option<&'a Abs> {
        if let Some(abs) = env.values.get(id) {
            return Some(abs);
        }
        if let Some(path) = self.read_path_of(id)
            && let Some(narrowed) = env.reads.get(path)
        {
            return Some(narrowed);
        }
        self.abs.get(id)
    }

    fn narrow_side(&self, fun: BinOp, x: ValueId, c: ValueId, env: &mut Env) -> bool {
        let (Some(xa), Some(ca)) = (self.resolved_abs(x, env), self.resolved_abs(c, env)) else {
            return true;
        };
        match ops::narrow(xa, fun, ca) {
            Narrow::Keep => true,
            Narrow::Dead => false,
            Narrow::To(abs) => self.apply_narrow(x, abs, env),
        }
    }

    fn apply_narrow(&self, x: ValueId, abs: Abs, env: &mut Env) -> bool {
        if let Abs::Date { lo, hi } = &abs {
            let (lo, hi) = (*lo, *hi);
            if let Some(current) = env.values.get(x) {
                match merge_date(current, lo, hi) {
                    DateMerge::Dead => return false,
                    DateMerge::Narrowed(next) => env.set_value(x, next),
                    DateMerge::Unchanged => {}
                }
            }
            if let Some(path) = self.read_path_of(x) {
                match env.reads.get(path) {
                    Some(current) => match merge_date(current, lo, hi) {
                        DateMerge::Dead => return false,
                        DateMerge::Narrowed(next) => env.set_read(path.clone(), next),
                        DateMerge::Unchanged => {}
                    },
                    None => env.set_read(path.clone(), Abs::Date { lo, hi }),
                }
                for &(id, read_path) in &self.read_bindings {
                    if id != x
                        && read_path == path
                        && let Some(current) = env.values.get(id)
                    {
                        match merge_date(current, lo, hi) {
                            DateMerge::Dead => return false,
                            DateMerge::Narrowed(next) => env.set_value(id, next),
                            DateMerge::Unchanged => {}
                        }
                    }
                }
            }
            return true;
        }
        if let Some(path) = self.read_path_of(x) {
            env.set_read(path.clone(), abs.clone());
            for &(id, read_path) in &self.read_bindings {
                if read_path == path && env.values.get(id).is_some() {
                    env.set_value(id, abs.clone());
                }
            }
        } else if env.values.get(x).is_some() {
            env.set_value(x, abs);
        }
        true
    }

    pub(super) fn narrow(&self, cond: ValueId, truth: bool, env: &mut Env, depth: u8) -> bool {
        let Some(op) = self.defs.get(cond).copied() else {
            return true;
        };
        if depth > 8 {
            return true;
        }
        let next = depth.saturating_add(1);
        match op {
            Op::Un {
                fun: UnOp::Not,
                arg,
            } => self.narrow(*arg, !truth, env, next),
            Op::Un {
                fun: UnOp::IsSome,
                arg,
            } => {
                let Some(Abs::Opt { may_none, inner }) = self.resolved_abs(*arg, env) else {
                    return true;
                };
                if !truth {
                    return *may_none;
                }
                let present = Abs::Opt {
                    may_none: false,
                    inner: inner.clone(),
                };
                self.apply_narrow(*arg, present, env)
            }
            Op::Bin {
                fun: BinOp::And,
                lhs,
                rhs,
            } if truth => self.narrow(*lhs, true, env, next) && self.narrow(*rhs, true, env, next),
            Op::Bin {
                fun: BinOp::Or,
                lhs,
                rhs,
            } if !truth => {
                self.narrow(*lhs, false, env, next) && self.narrow(*rhs, false, env, next)
            }
            Op::Bin { fun, lhs, rhs } => {
                let fun = if truth { *fun } else { ops::negate(*fun) };
                self.narrow_side(fun, *lhs, *rhs, env)
                    && self.narrow_side(ops::flip(fun), *rhs, *lhs, env)
            }
            Op::If {
                cond,
                then,
                otherwise,
            } if truth && self.block_const_bool(otherwise, false) => {
                self.narrow(*cond, true, env, next) && self.narrow(then.result, true, env, next)
            }
            Op::If {
                cond,
                then,
                otherwise,
            } if !truth && self.block_const_bool(then, true) => {
                self.narrow(*cond, false, env, next)
                    && self.narrow(otherwise.result, false, env, next)
            }
            Op::If { .. }
            | Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Div { .. }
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
            | Op::ListConcat { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::ScaledBinary { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => true,
        }
    }
}

enum DateMerge {
    Dead,
    Unchanged,
    Narrowed(Abs),
}

fn merge_date(current: &Abs, next_lo: Date, next_hi: Date) -> DateMerge {
    let Abs::Date { lo, hi } = current else {
        return DateMerge::Unchanged;
    };
    let merged_lo = (*lo).max(next_lo);
    let merged_hi = (*hi).min(next_hi);
    if merged_lo > merged_hi {
        return DateMerge::Dead;
    }
    DateMerge::Narrowed(Abs::Date {
        lo: merged_lo,
        hi: merged_hi,
    })
}
