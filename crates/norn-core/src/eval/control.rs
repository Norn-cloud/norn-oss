//! Match-table dispatch and fold execution for [`super::Machine`].

use norn_ir::v2::core::TrapKind;
use norn_ir::v2::idx::ValueId;

use crate::abs::{Fault, check_text_limits, conform};
use crate::compiled::{CompiledBlock, CompiledLet, CompiledTable, CompiledType, ScalarDispatch};
use crate::num;
use crate::value::Value;

use super::{Machine, Slot, Stop, fault};

impl<'a> Machine<'a> {
    pub(super) fn matching(
        &mut self,
        at: ValueId,
        table_index: usize,
        scrutinees: &[usize],
    ) -> Result<Slot<'a>, Stop> {
        let table = self
            .compiled
            .tables
            .get(table_index)
            .ok_or(Stop::Internal("table"))?;
        if let (Some(dispatch), [scrutinee]) = (&table.fast_dispatch, scrutinees) {
            return self.matching_scalar(at, table, dispatch, *scrutinee);
        }
        let values = scrutinees
            .iter()
            .zip(&table.columns)
            .map(|(&slot, column)| {
                let raw = self.get_slot(slot)?.clone();
                conform(raw, column).map_err(|error| fault(at, error))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut hits = Vec::new();
        for arm in &table.arms {
            self.charge(table.width)?;
            if !arm.pats.iter().zip(&values).all(|(p, v)| p.matches(v)) {
                continue;
            }
            if let Some(guard) = &arm.guard {
                let guard_val = self.block(guard)?;
                if guard_val.as_ref() != Some(&Value::Bool(true)) {
                    continue;
                }
            }
            let value = self.block(&arm.body)?;
            if !table.collect {
                return Ok(value);
            }
            let owned = value.into_value().ok_or(Stop::Internal("unbound value"))?;
            hits.push(owned);
        }
        if table.collect {
            Ok(Slot::Owned(Value::List(hits)))
        } else {
            Err(fault(at, Fault::Trap(TrapKind::OutOfRange)))
        }
    }

    fn matching_scalar(
        &mut self,
        at: ValueId,
        table: &'a CompiledTable,
        dispatch: &ScalarDispatch,
        scrutinee: usize,
    ) -> Result<Slot<'a>, Stop> {
        let matched = match dispatch {
            ScalarDispatch::Bool(arms) => {
                let Value::Bool(flag) = self.get_slot(scrutinee)? else {
                    return Err(Stop::Internal("value shape"));
                };
                arms.get(usize::from(*flag)).copied().flatten()
            }
            ScalarDispatch::Int { lo, hi, ends, arms } => {
                let Value::Int(n) = self.get_slot(scrutinee)? else {
                    return Err(Stop::Internal("value shape"));
                };
                if !(*lo..=*hi).contains(n) {
                    return Err(fault(at, Fault::Trap(TrapKind::OutOfRange)));
                }
                let idx = ends.partition_point(|end| *end < *n);
                arms.get(idx).copied().flatten()
            }
            ScalarDispatch::Dec {
                scale,
                lo,
                hi,
                rounding,
                ends,
                arms,
            } => {
                let number = self
                    .get_slot(scrutinee)?
                    .num()
                    .ok_or(Stop::Internal("value shape"))?;
                let m = if number.s == *scale {
                    number.m
                } else {
                    num::rescale(number.m, number.s, *scale, *rounding)
                        .map_err(|kind| fault(at, Fault::Trap(kind)))?
                };
                if !(*lo..=*hi).contains(&m) {
                    return Err(fault(at, Fault::Trap(TrapKind::OutOfRange)));
                }
                if crate::Dec::new(m, *scale).is_none() {
                    return Err(fault(at, Fault::Trap(TrapKind::Overflow)));
                }
                let idx = ends.partition_point(|end| *end < m);
                arms.get(idx).copied().flatten()
            }
            ScalarDispatch::Text { lits, wild } => {
                let Value::Text(text) = self.get_slot(scrutinee)? else {
                    return Err(Stop::Internal("value shape"));
                };
                match table.columns.first() {
                    Some(CompiledType::Enum(values)) => {
                        if !values.contains(text) {
                            return Err(fault(at, Fault::Trap(TrapKind::OutOfRange)));
                        }
                    }
                    Some(CompiledType::Text { byte_cap }) => {
                        if !check_text_limits(text, *byte_cap) {
                            return Err(fault(at, Fault::Trap(TrapKind::TextTooLong)));
                        }
                    }
                    _ => return Err(Stop::Internal("value shape")),
                }
                match lits.binary_search_by(|(key, _)| key.as_str().cmp(text.as_str())) {
                    Ok(idx) => lits.get(idx).and_then(|(_, arm)| *arm),
                    Err(_) => *wild,
                }
            }
        };
        let arm_count = u64::try_from(table.arms.len()).unwrap_or(u64::MAX);
        let steps = matched.map_or(arm_count, |idx| {
            u64::try_from(idx).unwrap_or(u64::MAX).saturating_add(1)
        });
        self.charge_steps(steps, table.width)?;
        let Some(arm_idx) = matched else {
            return Err(fault(at, Fault::Trap(TrapKind::OutOfRange)));
        };
        let arm = table.arms.get(arm_idx).ok_or(Stop::Internal("arm"))?;
        self.block(&arm.body)
    }

    pub(super) fn fold(
        &mut self,
        binding: &'a CompiledLet,
        (list, init): (usize, usize),
        (acc, elem): (usize, usize),
        step: &'a CompiledBlock,
        per_item: u64,
        step_reads_list: bool,
    ) -> Result<Slot<'a>, Stop> {
        let trap = |error: Fault| fault(binding.id, error);
        let init_val = self.get_slot(init)?.clone();
        let mut state = conform(init_val, &binding.ty).map_err(trap)?;

        if let Some(Slot::Borrowed(raw_list)) = self.slots.get(list) {
            let Value::List(items) = *raw_list else {
                return Err(Stop::Internal("fold list"));
            };
            for item in items {
                self.charge(per_item)?;
                self.set_slot(acc, Slot::Owned(state))?;
                self.set_slot(elem, Slot::Borrowed(item))?;
                let next = self
                    .block(step)?
                    .into_value()
                    .ok_or(Stop::Internal("unbound value"))?;
                state = conform(next, &binding.ty).map_err(trap)?;
            }
            return Ok(Slot::Owned(state));
        }

        if !step_reads_list {
            let taken = self
                .slots
                .get_mut(list)
                .map(|slot| std::mem::replace(slot, Slot::Empty));
            let Some(Slot::Owned(Value::List(items))) = taken else {
                return Err(Stop::Internal("fold list"));
            };
            for item in &items {
                self.charge(per_item)?;
                self.set_slot(acc, Slot::Owned(state))?;
                self.set_slot(elem, Slot::Owned(item.clone()))?;
                let next = self
                    .block(step)?
                    .into_value()
                    .ok_or(Stop::Internal("unbound value"))?;
                state = conform(next, &binding.ty).map_err(trap)?;
            }
            self.set_slot(list, Slot::Owned(Value::List(items)))?;
            return Ok(Slot::Owned(state));
        }

        let Value::List(items) = self.get_slot(list)?.clone() else {
            return Err(Stop::Internal("fold list"));
        };
        for item in items {
            self.charge(per_item)?;
            self.set_slot(acc, Slot::Owned(state))?;
            self.set_slot(elem, Slot::Owned(item))?;
            let next = self
                .block(step)?
                .into_value()
                .ok_or(Stop::Internal("unbound value"))?;
            state = conform(next, &binding.ty).map_err(trap)?;
        }
        Ok(Slot::Owned(state))
    }
}
