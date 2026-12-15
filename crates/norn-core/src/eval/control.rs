//! Match-table dispatch (scalar fast-path, `norn-match` decision DAG, and
//! linear fallback) and fold execution for [`super::Machine`].

use norn_ir::v2::core::TrapKind;
use norn_ir::v2::idx::{Idx, ValueId};
use norn_match::{CompiledMatch, EvalStep, MatchColumn, MatchCursor, step_match};

use crate::abs::{Fault, check_text_limits, conform};
use crate::compiled::{CompiledBlock, CompiledLet, CompiledTable, CompiledType, ScalarDispatch};
use crate::num;
use crate::value::Value;

use super::{FrameSlot, Machine, Stop, fault};

/// Conform `value` against `ty` without cloning and immediately compute its
/// `norn-match` column atom.
fn conform_and_atomize(
    value: &Value,
    ty: &CompiledType,
    col: MatchColumn<'_>,
) -> Result<u32, Fault> {
    match ty {
        CompiledType::Bool => {
            let Value::Bool(flag) = value else {
                return Err(Fault::Shape);
            };
            col.atom_of_bool(*flag).ok_or(Fault::Shape)
        }
        CompiledType::Int { lo, hi } => {
            let Value::Int(n) = value else {
                return Err(Fault::Shape);
            };
            if !(*lo..=*hi).contains(n) {
                return Err(TrapKind::OutOfRange.into());
            }
            col.atom_of_int(*n).ok_or(Fault::Shape)
        }
        CompiledType::Dec {
            scale,
            lo,
            hi,
            rounding,
        } => {
            let number = value.num().ok_or(Fault::Shape)?;
            let m = if number.s == *scale {
                number.m
            } else {
                num::rescale(number.m, number.s, *scale, *rounding)?
            };
            if !(*lo..=*hi).contains(&m) {
                return Err(TrapKind::OutOfRange.into());
            }
            if crate::Dec::new(m, *scale).is_none() {
                return Err(TrapKind::Overflow.into());
            }
            col.atom_of_dec(m, *scale).ok_or(Fault::Shape)
        }
        CompiledType::Enum(values) => {
            let Value::Text(text) = value else {
                return Err(Fault::Shape);
            };
            if !values.contains(text) {
                return Err(TrapKind::OutOfRange.into());
            }
            col.atom_of_enum(text).ok_or(Fault::Shape)
        }
        CompiledType::Text { byte_cap } => {
            let Value::Text(text) = value else {
                return Err(Fault::Shape);
            };
            if !check_text_limits(text, *byte_cap) {
                return Err(TrapKind::TextTooLong.into());
            }
            col.atom_of_text(text).ok_or(Fault::Shape)
        }
        CompiledType::Option(inner_ty) => match value {
            Value::None => col.atom_of_absent().ok_or(Fault::Shape),
            Value::Some(inner) => {
                let inner_col = col.opt_inner().ok_or(Fault::Shape)?;
                let inner_atom = conform_and_atomize(inner, inner_ty, inner_col)?;
                inner_atom.checked_add(1).ok_or(Fault::Shape)
            }
            other @ (Value::Bool(_)
            | Value::Int(_)
            | Value::Dec(_)
            | Value::Text(_)
            | Value::Date(_)
            | Value::Instant(_)
            | Value::Duration(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Json(_)) => {
                let inner_col = col.opt_inner().ok_or(Fault::Shape)?;
                let inner_atom = conform_and_atomize(other, inner_ty, inner_col)?;
                inner_atom.checked_add(1).ok_or(Fault::Shape)
            }
        },
        CompiledType::Currency
        | CompiledType::Instant
        | CompiledType::Date
        | CompiledType::Duration
        | CompiledType::List { .. }
        | CompiledType::Record(_)
        | CompiledType::JsonExt => Err(Fault::Shape),
    }
}

pub(crate) fn atomize_scrutinees_for_dag<'d>(
    scrutinees: &[&Value],
    columns: &[CompiledType],
    dag: &'d CompiledMatch,
    at: ValueId,
) -> Result<MatchCursor<'d>, Stop> {
    let mut first_fault: Option<Fault> = None;
    let cursor = MatchCursor::from_atoms(dag, |col_idx, col_dom| {
        if first_fault.is_some() {
            return None;
        }
        let Some(val) = scrutinees.get(col_idx) else {
            first_fault = Some(Fault::Shape);
            return None;
        };
        let Some(col_ty) = columns.get(col_idx) else {
            first_fault = Some(Fault::Shape);
            return None;
        };
        match conform_and_atomize(val, col_ty, col_dom) {
            Ok(atom) => Some(atom),
            Err(err) => {
                first_fault = Some(err);
                None
            }
        }
    });
    if let Some(err) = first_fault {
        return Err(fault(at, err));
    }
    cursor.map_err(|_err| Stop::Internal("match dag cursor"))
}

impl<'a> Machine<'a> {
    pub(super) fn matching(
        &mut self,
        at: ValueId,
        table_index: usize,
        scrutinees: &[usize],
    ) -> Result<FrameSlot, Stop> {
        let table = self
            .compiled
            .tables
            .get(table_index)
            .ok_or(Stop::Internal("table"))?;
        if let (Some(dispatch), [scrutinee]) = (&table.fast_dispatch, scrutinees) {
            return self.matching_scalar(at, table, dispatch, *scrutinee);
        }
        if let Some(dag) = &table.dag {
            return self.matching_dag(at, table, dag, scrutinees);
        }
        let mut values = Vec::with_capacity(scrutinees.len());
        for (&slot, column) in scrutinees.iter().zip(&table.columns) {
            let raw = self.get_slot_cloned(slot)?;
            values.push(conform(raw, column).map_err(|error| fault(at, error))?);
        }
        let mut hits = Vec::new();
        for arm in &table.arms {
            self.charge(table.width)?;
            if !arm.pats.iter().zip(&values).all(|(p, v)| p.matches(v)) {
                continue;
            }
            if let Some(guard) = &arm.guard {
                let guard_val = self.block(guard)?;
                if self.slot_as_ref(&guard_val) != Some(&Value::Bool(true)) {
                    continue;
                }
            }
            let value = self.block(&arm.body)?;
            if !table.collect {
                return Ok(value);
            }
            let owned = self
                .slot_into_value(value)
                .ok_or(Stop::Internal("unbound value"))?;
            hits.push(owned);
        }
        if table.collect {
            Ok(FrameSlot::Owned(Value::List(hits)))
        } else {
            Err(fault(at, Fault::Trap(TrapKind::OutOfRange)))
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "handles both Collect and First/Unique DAG stepping with exact fuel accounting"
    )]
    fn matching_dag(
        &mut self,
        at: ValueId,
        table: &'a CompiledTable,
        dag: &'a CompiledMatch,
        scrutinees: &[usize],
    ) -> Result<FrameSlot, Stop> {
        // Ensure all scrutinee slots are materialized as `Value` (no-op for scalars/text/options).
        for &slot in scrutinees {
            self.materialize_slot(slot)?;
        }

        if table.collect {
            let mut first_fault: Option<Fault> = None;
            let candidates = dag.collect_candidates_from_atoms(|col_idx, col_dom| {
                if first_fault.is_some() {
                    return None;
                }
                let Some(&slot) = scrutinees.get(col_idx) else {
                    first_fault = Some(Fault::Shape);
                    return None;
                };
                let Some(col_ty) = table.columns.get(col_idx) else {
                    first_fault = Some(Fault::Shape);
                    return None;
                };
                let Ok(val) = self.get_slot(slot) else {
                    first_fault = Some(Fault::Shape);
                    return None;
                };
                match conform_and_atomize(val, col_ty, col_dom) {
                    Ok(atom) => Some(atom),
                    Err(err) => {
                        first_fault = Some(err);
                        None
                    }
                }
            });
            if let Some(err) = first_fault {
                return Err(fault(at, err));
            }
            let candidates = candidates.map_err(|_err| Stop::Internal("match dag collect"))?;
            let mut charged_arms = 0_usize;
            let mut hits = Vec::with_capacity(candidates.len());
            for &(arm_id, has_guard) in candidates {
                let arm_idx = usize::try_from(arm_id.raw()).unwrap_or(usize::MAX);
                let target_charged = arm_idx.saturating_add(1);
                let delta =
                    u64::try_from(target_charged.saturating_sub(charged_arms)).unwrap_or(u64::MAX);
                self.charge_steps(delta, table.width)?;
                charged_arms = target_charged;
                let arm = table.arms.get(arm_idx).ok_or(Stop::Internal("arm"))?;
                if has_guard && let Some(guard) = &arm.guard {
                    let guard_val = self.block(guard)?;
                    if self.slot_as_ref(&guard_val) != Some(&Value::Bool(true)) {
                        continue;
                    }
                }
                let value = self.block(&arm.body)?;
                let owned = self
                    .slot_into_value(value)
                    .ok_or(Stop::Internal("unbound value"))?;
                hits.push(owned);
            }
            let trailing =
                u64::try_from(table.arms.len().saturating_sub(charged_arms)).unwrap_or(u64::MAX);
            self.charge_steps(trailing, table.width)?;
            return Ok(FrameSlot::Owned(Value::List(hits)));
        }

        let mut first_fault: Option<Fault> = None;
        let cursor = MatchCursor::from_atoms(dag, |col_idx, col_dom| {
            if first_fault.is_some() {
                return None;
            }
            let Some(&slot) = scrutinees.get(col_idx) else {
                first_fault = Some(Fault::Shape);
                return None;
            };
            let Some(col_ty) = table.columns.get(col_idx) else {
                first_fault = Some(Fault::Shape);
                return None;
            };
            let Ok(val) = self.get_slot(slot) else {
                first_fault = Some(Fault::Shape);
                return None;
            };
            match conform_and_atomize(val, col_ty, col_dom) {
                Ok(atom) => Some(atom),
                Err(err) => {
                    first_fault = Some(err);
                    None
                }
            }
        });
        if let Some(err) = first_fault {
            return Err(fault(at, err));
        }
        let mut cursor = cursor.map_err(|_err| Stop::Internal("match dag cursor"))?;
        let mut charged_arms = 0_usize;
        let mut answer = None;
        loop {
            match step_match(&mut cursor, answer)
                .map_err(|_err| Stop::Internal("match dag step"))?
            {
                EvalStep::Guard(arm_id) => {
                    let arm_idx = usize::try_from(arm_id.raw()).unwrap_or(usize::MAX);
                    let target_charged = arm_idx.saturating_add(1);
                    let delta = u64::try_from(target_charged.saturating_sub(charged_arms))
                        .unwrap_or(u64::MAX);
                    self.charge_steps(delta, table.width)?;
                    charged_arms = target_charged;
                    let arm = table.arms.get(arm_idx).ok_or(Stop::Internal("arm"))?;
                    let guard = arm.guard.as_ref().ok_or(Stop::Internal("missing guard"))?;
                    let guard_val = self.block(guard)?;
                    answer = Some(self.slot_as_ref(&guard_val) == Some(&Value::Bool(true)));
                }
                EvalStep::Selected(arm_id) => {
                    let arm_idx = usize::try_from(arm_id.raw()).unwrap_or(usize::MAX);
                    let target_charged = arm_idx.saturating_add(1);
                    let delta = u64::try_from(target_charged.saturating_sub(charged_arms))
                        .unwrap_or(u64::MAX);
                    self.charge_steps(delta, table.width)?;
                    let arm = table.arms.get(arm_idx).ok_or(Stop::Internal("arm"))?;
                    return self.block(&arm.body);
                }
                EvalStep::NoMatch => {
                    let trailing = u64::try_from(table.arms.len().saturating_sub(charged_arms))
                        .unwrap_or(u64::MAX);
                    self.charge_steps(trailing, table.width)?;
                    return Err(fault(at, Fault::Trap(TrapKind::OutOfRange)));
                }
            }
        }
    }

    fn matching_scalar(
        &mut self,
        at: ValueId,
        table: &'a CompiledTable,
        dispatch: &ScalarDispatch,
        scrutinee: usize,
    ) -> Result<FrameSlot, Stop> {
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

    #[allow(
        clippy::too_many_lines,
        reason = "three fold execution paths (borrowed, unaliased owned, cloned) preserve exact fuel and list ownership"
    )]
    pub(super) fn fold(
        &mut self,
        binding: &'a CompiledLet,
        (list, init): (usize, usize),
        (acc, elem): (usize, usize),
        step: &'a CompiledBlock,
        per_item: u64,
        (step_reads_list, step_result_same_ty): (bool, bool),
    ) -> Result<FrameSlot, Stop> {
        let trap = |error: Fault| fault(binding.id, error);
        let init_val = self.get_slot_cloned(init)?;
        let conformed_init = conform(init_val, &binding.ty).map_err(trap)?;
        let mut state = match conformed_init {
            Value::List(items) if items.is_empty() => FrameSlot::OwnedList {
                value: Value::List(items),
                payload_bytes: 0,
            },
            other @ (Value::Bool(_)
            | Value::Int(_)
            | Value::Dec(_)
            | Value::Text(_)
            | Value::Date(_)
            | Value::Instant(_)
            | Value::Duration(_)
            | Value::None
            | Value::Some(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Json(_)) => FrameSlot::Owned(other),
        };

        // Fast path 1: list is a borrowed Param/Const/Read/FoldBorrow (`&'a Value`).
        if let Some(borrowed_list) = self.borrowed_slot_ref(list) {
            let Value::List(items) = borrowed_list else {
                return Err(Stop::Internal("fold list"));
            };
            let borrow_idx = u16::try_from(self.fold_borrows.len()).ok();
            if let Some(bidx) = borrow_idx {
                self.fold_borrows.push(borrowed_list);
                for item in items {
                    if let Err(err) = self.charge(per_item) {
                        self.fold_borrows.pop();
                        return Err(err);
                    }
                    if let Some(slot) = self.fold_borrows.get_mut(usize::from(bidx)) {
                        *slot = item;
                    }
                    self.set_slot(acc, state)?;
                    self.set_slot(elem, FrameSlot::FoldBorrow(bidx))?;
                    let next = match self.block(step) {
                        Ok(val) => val,
                        Err(err) => {
                            self.fold_borrows.pop();
                            return Err(err);
                        }
                    };
                    state = if step_result_same_ty {
                        next
                    } else {
                        let owned = self
                            .slot_into_value(next)
                            .ok_or(Stop::Internal("unbound value"))?;
                        FrameSlot::Owned(conform(owned, &binding.ty).map_err(trap)?)
                    };
                }
                self.fold_borrows.pop();
                return Ok(state);
            }
        }

        // Fast path 2: owned list that `step` never re-reads.
        if !step_reads_list {
            let taken = self.take_slot(list);
            let (items, orig_payload) = match taken {
                FrameSlot::Owned(Value::List(items)) => (items, None),
                FrameSlot::OwnedList {
                    value: Value::List(items),
                    payload_bytes,
                } => (items, Some(payload_bytes)),
                FrameSlot::Empty
                | FrameSlot::Const(_)
                | FrameSlot::Param(_)
                | FrameSlot::Read(_)
                | FrameSlot::FoldBorrow(_)
                | FrameSlot::Owned(_)
                | FrameSlot::OwnedList { .. }
                | FrameSlot::TupleRecord { .. } => return Err(Stop::Internal("fold list")),
            };
            for item in &items {
                self.charge(per_item)?;
                self.set_slot(acc, state)?;
                self.set_slot(elem, FrameSlot::Owned(item.clone()))?;
                let next = self.block(step)?;
                state = if step_result_same_ty {
                    next
                } else {
                    let owned = self
                        .slot_into_value(next)
                        .ok_or(Stop::Internal("unbound value"))?;
                    FrameSlot::Owned(conform(owned, &binding.ty).map_err(trap)?)
                };
            }
            let restored = match orig_payload {
                Some(payload_bytes) => FrameSlot::OwnedList {
                    value: Value::List(items),
                    payload_bytes,
                },
                None => FrameSlot::Owned(Value::List(items)),
            };
            self.set_slot(list, restored)?;
            return Ok(state);
        }

        // General path: clone owned list so `step` can still read `list`.
        let Value::List(items) = self.get_slot_cloned(list)? else {
            return Err(Stop::Internal("fold list"));
        };
        for item in items {
            self.charge(per_item)?;
            self.set_slot(acc, state)?;
            self.set_slot(elem, FrameSlot::Owned(item))?;
            let next = self.block(step)?;
            state = if step_result_same_ty {
                next
            } else {
                let owned = self
                    .slot_into_value(next)
                    .ok_or(Stop::Internal("unbound value"))?;
                FrameSlot::Owned(conform(owned, &binding.ty).map_err(trap)?)
            };
        }
        Ok(state)
    }
}
