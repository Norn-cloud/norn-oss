use std::cmp::Ordering;

use norn_ir::v2::core::{BinOp, TrapKind, TrapSite, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};

use crate::compiled::{
    CompiledBlock, CompiledLet, CompiledOp, CompiledProgram, CompiledType, ConformCheck,
};
use crate::eval::{
    ContractError, ElideMode, EvalExit, EvalReport, ExecutedMask, ExecutedReads, ValidatedInputs,
};
use crate::value::Value;

const MAX_REGS: usize = 32;
const REG_MASK: u8 = 31;
const FLAG_ELIDABLE: u8 = 0x80;
const NONE_IDX: u32 = u32::MAX;

const FOP_LOAD_BOOL: u8 = 0;
const FOP_LOAD_IMM: u8 = 1;
const FOP_LOAD_CONST: u8 = 2;
const FOP_PARAM_BOOL: u8 = 3;
const FOP_PARAM_I64: u8 = 4;
const FOP_PARAM_I64_CHECKED: u8 = 5;
const FOP_READ_BOOL: u8 = 6;
const FOP_READ_I64: u8 = 7;
const FOP_MOV_BOOL: u8 = 8;
const FOP_MOV_I64: u8 = 9;
const FOP_CONFORM_I64: u8 = 10;
const FOP_NOT_BOOL: u8 = 11;
const FOP_AND_BOOL: u8 = 12;
const FOP_OR_BOOL: u8 = 13;
const FOP_CMP_BOOL: u8 = 14;
const FOP_NEG_I64: u8 = 15;
const FOP_ABS_I64: u8 = 16;
const FOP_ADD_REG: u8 = 17;
const FOP_SUB_REG: u8 = 18;
const FOP_MUL_REG: u8 = 19;
const FOP_MIN_REG: u8 = 20;
const FOP_MAX_REG: u8 = 21;
const FOP_CMP_REG: u8 = 22;
const FOP_ADD_IMM: u8 = 23;
const FOP_SUB_IMM: u8 = 24;
const FOP_RSUB_IMM: u8 = 25;
const FOP_MUL_IMM: u8 = 26;
const FOP_MIN_IMM: u8 = 27;
const FOP_MAX_IMM: u8 = 28;
const FOP_CMP_IMM: u8 = 29;

const CMP_EQ: u8 = 0;
const CMP_NE: u8 = 1;
const CMP_LT: u8 = 2;
const CMP_LE: u8 = 3;
const CMP_GT: u8 = 4;
const CMP_GE: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FastInstr {
    pub(crate) op: u8,
    pub(crate) dst: u8,
    pub(crate) a: u8,
    pub(crate) b: u8,
    pub(crate) imm: i32,
}

const _: () = assert!(std::mem::size_of::<FastInstr>() == 8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrapMeta {
    pub(crate) at: ValueId,
    pub(crate) cum_fuel: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FastScalarPlan {
    pub(crate) instrs: Vec<FastInstr>,
    pub(crate) trap_meta: Vec<TrapMeta>,
    pub(crate) consts_i64: Vec<i64>,
    pub(crate) ranges: Vec<(i64, i64)>,
    pub(crate) static_fuel: u64,
    pub(crate) result_is_bool: bool,
    pub(crate) result_reg: u8,
    pub(crate) num_i64: u8,
    pub(crate) num_bool: u8,
}

#[derive(Clone, Copy)]
enum SlotVal {
    Bool(u8),
    IntReg(u8),
    Imm32(i32),
}

struct Lowerer<'a> {
    compiled: &'a CompiledProgram,
    instrs: Vec<FastInstr>,
    trap_meta: Vec<TrapMeta>,
    consts_i64: Vec<i64>,
    ranges: Vec<(i64, i64)>,
    slot_vals: Vec<Option<SlotVal>>,
    last_use: Vec<usize>,
    next_bool: u8,
    next_i64: u8,
    max_bool: u8,
    max_i64: u8,
    free_bool_mask: u32,
    free_i64_mask: u32,
    cum_fuel: u64,
}

pub(crate) fn compile_fast_scalar(compiled: &CompiledProgram) -> Option<FastScalarPlan> {
    if !compiled.tables.is_empty() || compiled.read_paths.len() > 64 {
        return None;
    }
    let est = compiled.body.lets.len().saturating_add(4);
    let mut lower = Lowerer {
        compiled,
        instrs: Vec::with_capacity(est),
        trap_meta: Vec::with_capacity(est),
        consts_i64: Vec::new(),
        ranges: Vec::new(),
        slot_vals: vec![None; compiled.num_slots],
        last_use: vec![0; compiled.num_slots],
        next_bool: 0,
        next_i64: 0,
        max_bool: 0,
        max_i64: 0,
        free_bool_mask: 0,
        free_i64_mask: 0,
        cum_fuel: 0,
    };
    let res = lower.lower_block(&compiled.body)?;
    let (result_is_bool, result_reg) = match res {
        SlotVal::Bool(r) => (true, r),
        SlotVal::IntReg(r) => (false, r),
        SlotVal::Imm32(imm) => {
            let r = lower.alloc_i64()?;
            lower.push_instr(
                FastInstr {
                    op: FOP_LOAD_IMM,
                    dst: r,
                    a: 0,
                    b: 0,
                    imm,
                },
                ValueId::from_raw(0),
            )?;
            (false, r)
        }
    };
    Some(FastScalarPlan {
        instrs: lower.instrs,
        trap_meta: lower.trap_meta,
        consts_i64: lower.consts_i64,
        ranges: lower.ranges,
        static_fuel: lower.cum_fuel,
        result_is_bool,
        result_reg,
        num_i64: lower.max_i64,
        num_bool: lower.max_bool,
    })
}

fn record_op_uses(op: &CompiledOp, idx: usize, last_use: &mut [usize]) {
    let mut mark = |slot: usize| {
        if let Some(entry) = last_use.get_mut(slot)
            && *entry < idx
        {
            *entry = idx;
        }
    };
    match op {
        CompiledOp::Un { arg, .. } | CompiledOp::CopySlot { value: arg } => mark(*arg),
        CompiledOp::Bin { lhs, rhs, .. } => {
            mark(*lhs);
            mark(*rhs);
        }
        CompiledOp::Const(_)
        | CompiledOp::Param(_)
        | CompiledOp::Read { .. }
        | CompiledOp::Exists { .. }
        | CompiledOp::If { .. }
        | CompiledOp::Div { .. }
        | CompiledOp::ScaledBinary { .. }
        | CompiledOp::StartsWith { .. }
        | CompiledOp::Take { .. }
        | CompiledOp::DateAddMonths { .. }
        | CompiledOp::IntervalsOverlap { .. }
        | CompiledOp::DaysBetween { .. }
        | CompiledOp::SecondsBetween { .. }
        | CompiledOp::AddDays { .. }
        | CompiledOp::AddSeconds { .. }
        | CompiledOp::ResolveLocalTimestamp { .. }
        | CompiledOp::Record { .. }
        | CompiledOp::List { .. }
        | CompiledOp::ListConcat { .. }
        | CompiledOp::Tokens { .. }
        | CompiledOp::ListQuery { .. }
        | CompiledOp::AgreeBy { .. }
        | CompiledOp::Tally { .. }
        | CompiledOp::Field { .. }
        | CompiledOp::Match { .. }
        | CompiledOp::Fold { .. }
        | CompiledOp::Unwrap { .. }
        | CompiledOp::ReadSetting { .. } => {}
    }
}

impl Lowerer<'_> {
    fn alloc_bool(&mut self) -> Option<u8> {
        if self.free_bool_mask != 0 {
            let bit = self.free_bool_mask.trailing_zeros();
            self.free_bool_mask &= self.free_bool_mask.wrapping_sub(1);
            return u8::try_from(bit).ok();
        }
        if usize::from(self.next_bool) >= MAX_REGS {
            return None;
        }
        let reg = self.next_bool;
        self.next_bool = reg.checked_add(1)?;
        if self.next_bool > self.max_bool {
            self.max_bool = self.next_bool;
        }
        Some(reg)
    }

    fn alloc_i64(&mut self) -> Option<u8> {
        if self.free_i64_mask != 0 {
            let bit = self.free_i64_mask.trailing_zeros();
            self.free_i64_mask &= self.free_i64_mask.wrapping_sub(1);
            return u8::try_from(bit).ok();
        }
        if usize::from(self.next_i64) >= MAX_REGS {
            return None;
        }
        let reg = self.next_i64;
        self.next_i64 = reg.checked_add(1)?;
        if self.next_i64 > self.max_i64 {
            self.max_i64 = self.next_i64;
        }
        Some(reg)
    }

    fn try_steal_i64(&mut self, slot: usize, reg: u8, idx: usize) -> Option<u8> {
        if self.last_use.get(slot).copied() == Some(idx) {
            if let Some(cell) = self.slot_vals.get_mut(slot) {
                *cell = None;
            }
            return Some(reg);
        }
        None
    }

    fn free_slot(&mut self, slot: usize) {
        match self.slot_vals.get(slot).copied().flatten() {
            Some(SlotVal::Bool(r)) => {
                if let Some(bit) = 1_u32.checked_shl(u32::from(r)) {
                    self.free_bool_mask |= bit;
                }
            }
            Some(SlotVal::IntReg(r)) => {
                if let Some(bit) = 1_u32.checked_shl(u32::from(r)) {
                    self.free_i64_mask |= bit;
                }
            }
            Some(SlotVal::Imm32(_)) | None => {}
        }
    }

    fn free_i64(&mut self, reg: u8) {
        if let Some(bit) = 1_u32.checked_shl(u32::from(reg)) {
            self.free_i64_mask |= bit;
        }
    }

    fn push_instr(&mut self, instr: FastInstr, id: ValueId) -> Option<usize> {
        let idx = self.instrs.len();
        let _ = i32::try_from(idx.checked_add(1)?).ok()?;
        self.instrs.push(instr);
        self.trap_meta.push(TrapMeta {
            at: id,
            cum_fuel: self.cum_fuel,
        });
        Some(idx)
    }

    fn intern_const_i64(&mut self, val: i64) -> Option<i32> {
        if self.consts_i64.len() <= 32
            && let Some(pos) = self.consts_i64.iter().position(|&v| v == val)
        {
            return i32::try_from(pos).ok();
        }
        let idx = i32::try_from(self.consts_i64.len()).ok()?;
        self.consts_i64.push(val);
        Some(idx)
    }

    fn intern_range(&mut self, lo: i64, hi: i64) -> Option<u8> {
        if let Some(pos) = self.ranges.iter().position(|&r| r == (lo, hi)) {
            return u8::try_from(pos).ok();
        }
        let idx = u8::try_from(self.ranges.len()).ok()?;
        self.ranges.push((lo, hi));
        Some(idx)
    }

    fn slot_val(&self, slot: usize) -> Option<SlotVal> {
        self.slot_vals.get(slot).copied().flatten()
    }

    fn set_slot(&mut self, slot: usize, val: SlotVal) -> Option<()> {
        *self.slot_vals.get_mut(slot)? = Some(val);
        Some(())
    }

    fn build_death_lists(&mut self, block: &CompiledBlock) -> (Vec<u32>, Vec<u32>) {
        for (idx, binding) in block.lets.iter().enumerate() {
            if let Some(entry) = self.last_use.get_mut(binding.slot) {
                *entry = idx;
            }
        }
        if let Some(entry) = self.last_use.get_mut(block.result) {
            *entry = usize::MAX;
        }
        for (idx, binding) in block.lets.iter().enumerate() {
            record_op_uses(&binding.op, idx, &mut self.last_use);
        }
        let len = block.lets.len();
        let mut head = vec![NONE_IDX; len];
        let mut next = vec![NONE_IDX; len];
        for (def_idx, binding) in block.lets.iter().enumerate() {
            if let Some(&death) = self.last_use.get(binding.slot)
                && death < len
                && let Ok(def_u32) = u32::try_from(def_idx)
                && let (Some(h), Some(n)) = (head.get_mut(death), next.get_mut(def_idx))
            {
                *n = *h;
                *h = def_u32;
            }
        }
        (head, next)
    }

    fn lower_block(&mut self, block: &CompiledBlock) -> Option<SlotVal> {
        let (head, next) = self.build_death_lists(block);
        for (idx, binding) in block.lets.iter().enumerate() {
            self.cum_fuel = self.cum_fuel.saturating_add(binding.fuel_cost);
            self.lower_let(binding, idx)?;
            let mut cursor = head.get(idx).copied().unwrap_or(NONE_IDX);
            while cursor != NONE_IDX {
                let def_idx = usize::try_from(cursor).ok()?;
                if let Some(dead_binding) = block.lets.get(def_idx) {
                    self.free_slot(dead_binding.slot);
                }
                cursor = next.get(def_idx).copied().unwrap_or(NONE_IDX);
            }
        }
        self.slot_val(block.result)
    }

    fn materialize_i64(&mut self, val: SlotVal, id: ValueId) -> Option<(u8, bool)> {
        match val {
            SlotVal::IntReg(r) => Some((r, false)),
            SlotVal::Imm32(imm) => {
                let tmp = self.alloc_i64()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_LOAD_IMM,
                        dst: tmp,
                        a: 0,
                        b: 0,
                        imm,
                    },
                    id,
                )?;
                Some((tmp, true))
            }
            SlotVal::Bool(_) => None,
        }
    }

    fn lower_let(&mut self, binding: &CompiledLet, idx: usize) -> Option<()> {
        match &binding.op {
            CompiledOp::Const(c_idx) => self.lower_const(binding, *c_idx),
            CompiledOp::Param(p_idx) => self.lower_param(binding, *p_idx),
            CompiledOp::Read { read_id, optional } => self.lower_read(binding, *read_id, *optional),
            CompiledOp::CopySlot { value } => self.lower_copy(binding, *value),
            CompiledOp::Un { fun, arg } => self.lower_un(binding, *fun, *arg, idx),
            CompiledOp::Bin { fun, lhs, rhs } => self.lower_bin(binding, *fun, (*lhs, *rhs), idx),
            CompiledOp::Exists { .. }
            | CompiledOp::If { .. }
            | CompiledOp::Div { .. }
            | CompiledOp::ScaledBinary { .. }
            | CompiledOp::StartsWith { .. }
            | CompiledOp::Take { .. }
            | CompiledOp::DateAddMonths { .. }
            | CompiledOp::IntervalsOverlap { .. }
            | CompiledOp::DaysBetween { .. }
            | CompiledOp::SecondsBetween { .. }
            | CompiledOp::AddDays { .. }
            | CompiledOp::AddSeconds { .. }
            | CompiledOp::ResolveLocalTimestamp { .. }
            | CompiledOp::Record { .. }
            | CompiledOp::List { .. }
            | CompiledOp::ListConcat { .. }
            | CompiledOp::Tokens { .. }
            | CompiledOp::ListQuery { .. }
            | CompiledOp::AgreeBy { .. }
            | CompiledOp::Tally { .. }
            | CompiledOp::Field { .. }
            | CompiledOp::Match { .. }
            | CompiledOp::Fold { .. }
            | CompiledOp::Unwrap { .. }
            | CompiledOp::ReadSetting { .. } => None,
        }
    }

    fn lower_const(&mut self, binding: &CompiledLet, const_idx: u32) -> Option<()> {
        let val = self.compiled.consts.get(usize::try_from(const_idx).ok()?)?;
        let skip = binding.conform == ConformCheck::Skip;
        match (&binding.ty, val) {
            (CompiledType::Bool, Value::Bool(flag)) => {
                let dst = self.alloc_bool()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_LOAD_BOOL,
                        dst,
                        a: u8::from(*flag),
                        b: 0,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::Bool(dst))
            }
            (CompiledType::Int { lo, hi }, Value::Int(n)) => {
                if skip && let Ok(imm) = i32::try_from(*n) {
                    return self.set_slot(binding.slot, SlotVal::Imm32(imm));
                }
                let dst = self.alloc_i64()?;
                if let Ok(imm) = i32::try_from(*n) {
                    self.push_instr(
                        FastInstr {
                            op: FOP_LOAD_IMM,
                            dst,
                            a: 0,
                            b: 0,
                            imm,
                        },
                        binding.id,
                    )?;
                } else {
                    let c_idx = self.intern_const_i64(*n)?;
                    self.push_instr(
                        FastInstr {
                            op: FOP_LOAD_CONST,
                            dst,
                            a: 0,
                            b: 0,
                            imm: c_idx,
                        },
                        binding.id,
                    )?;
                }
                if !skip {
                    let r_idx = self.intern_range(*lo, *hi)?;
                    let dst_flags = dst
                        | if binding.proven_elidable {
                            FLAG_ELIDABLE
                        } else {
                            0
                        };
                    self.push_instr(
                        FastInstr {
                            op: FOP_CONFORM_I64,
                            dst: dst_flags,
                            a: dst,
                            b: r_idx,
                            imm: 0,
                        },
                        binding.id,
                    )?;
                }
                self.set_slot(binding.slot, SlotVal::IntReg(dst))
            }
            _ => None,
        }
    }

    fn lower_param(&mut self, binding: &CompiledLet, param_idx: usize) -> Option<()> {
        let p_u8 = u8::try_from(param_idx).ok()?;
        let skip = binding.conform == ConformCheck::Skip;
        match &binding.ty {
            CompiledType::Bool if skip => {
                let dst = self.alloc_bool()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_PARAM_BOOL,
                        dst,
                        a: p_u8,
                        b: 0,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::Bool(dst))
            }
            CompiledType::Int { lo, hi } => {
                let dst = self.alloc_i64()?;
                if skip {
                    self.push_instr(
                        FastInstr {
                            op: FOP_PARAM_I64,
                            dst,
                            a: p_u8,
                            b: 0,
                            imm: 0,
                        },
                        binding.id,
                    )?;
                } else {
                    let r_idx = self.intern_range(*lo, *hi)?;
                    let dst_flags = dst
                        | if binding.proven_elidable {
                            FLAG_ELIDABLE
                        } else {
                            0
                        };
                    self.push_instr(
                        FastInstr {
                            op: FOP_PARAM_I64_CHECKED,
                            dst: dst_flags,
                            a: p_u8,
                            b: r_idx,
                            imm: 0,
                        },
                        binding.id,
                    )?;
                }
                self.set_slot(binding.slot, SlotVal::IntReg(dst))
            }
            CompiledType::Bool
            | CompiledType::Dec { .. }
            | CompiledType::Currency
            | CompiledType::Text { .. }
            | CompiledType::Enum(_)
            | CompiledType::Instant
            | CompiledType::Date
            | CompiledType::Duration
            | CompiledType::Option(_)
            | CompiledType::List { .. }
            | CompiledType::Record(_)
            | CompiledType::JsonExt => None,
        }
    }

    fn lower_read(&mut self, binding: &CompiledLet, read_id: usize, optional: bool) -> Option<()> {
        if optional {
            return None;
        }
        let r_u8 = u8::try_from(read_id).ok()?;
        match &binding.ty {
            CompiledType::Bool => {
                let dst = self.alloc_bool()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_READ_BOOL,
                        dst,
                        a: r_u8,
                        b: 0,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::Bool(dst))
            }
            CompiledType::Int { .. } => {
                let dst = self.alloc_i64()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_READ_I64,
                        dst,
                        a: r_u8,
                        b: 0,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::IntReg(dst))
            }
            CompiledType::Dec { .. }
            | CompiledType::Currency
            | CompiledType::Text { .. }
            | CompiledType::Enum(_)
            | CompiledType::Instant
            | CompiledType::Date
            | CompiledType::Duration
            | CompiledType::Option(_)
            | CompiledType::List { .. }
            | CompiledType::Record(_)
            | CompiledType::JsonExt => None,
        }
    }

    fn lower_copy(&mut self, binding: &CompiledLet, src_slot: usize) -> Option<()> {
        let src = self.slot_val(src_slot)?;
        let elide_bit = if binding.proven_elidable {
            FLAG_ELIDABLE
        } else {
            0
        };
        match (&binding.ty, src) {
            (CompiledType::Bool, SlotVal::Bool(r)) => {
                let dst = self.alloc_bool()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_MOV_BOOL,
                        dst,
                        a: r,
                        b: 0,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::Bool(dst))
            }
            (CompiledType::Int { lo, hi }, SlotVal::IntReg(r)) => {
                let dst = self.alloc_i64()?;
                let r_idx = self.intern_range(*lo, *hi)?;
                self.push_instr(
                    FastInstr {
                        op: FOP_CONFORM_I64,
                        dst: dst | elide_bit,
                        a: r,
                        b: r_idx,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::IntReg(dst))
            }
            (CompiledType::Int { lo, hi }, SlotVal::Imm32(imm)) => {
                let dst = self.alloc_i64()?;
                let r_idx = self.intern_range(*lo, *hi)?;
                self.push_instr(
                    FastInstr {
                        op: FOP_LOAD_IMM,
                        dst,
                        a: 0,
                        b: 0,
                        imm,
                    },
                    binding.id,
                )?;
                self.push_instr(
                    FastInstr {
                        op: FOP_CONFORM_I64,
                        dst: dst | elide_bit,
                        a: dst,
                        b: r_idx,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::IntReg(dst))
            }
            _ => None,
        }
    }

    fn lower_un(
        &mut self,
        binding: &CompiledLet,
        fun: UnOp,
        arg_slot: usize,
        idx: usize,
    ) -> Option<()> {
        let src = self.slot_val(arg_slot)?;
        match (fun, src, &binding.ty) {
            (UnOp::Not, SlotVal::Bool(r), CompiledType::Bool) => {
                let dst = self.alloc_bool()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_NOT_BOOL,
                        dst,
                        a: r,
                        b: 0,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::Bool(dst))
            }
            (
                UnOp::Neg | UnOp::Abs,
                SlotVal::IntReg(_) | SlotVal::Imm32(_),
                CompiledType::Int { lo, hi },
            ) => {
                let (src_reg, temp) = self.materialize_i64(src, binding.id)?;
                let dst = if temp {
                    src_reg
                } else if let Some(reused) = self.try_steal_i64(arg_slot, src_reg, idx) {
                    reused
                } else {
                    self.alloc_i64()?
                };
                let r_idx = self.intern_range(*lo, *hi)?;
                let dst_flags = dst
                    | if binding.proven_elidable {
                        FLAG_ELIDABLE
                    } else {
                        0
                    };
                self.push_instr(
                    FastInstr {
                        op: if fun == UnOp::Neg {
                            FOP_NEG_I64
                        } else {
                            FOP_ABS_I64
                        },
                        dst: dst_flags,
                        a: src_reg,
                        b: r_idx,
                        imm: 0,
                    },
                    binding.id,
                )?;
                self.set_slot(binding.slot, SlotVal::IntReg(dst))
            }
            _ => None,
        }
    }

    fn lower_bin(
        &mut self,
        binding: &CompiledLet,
        fun: BinOp,
        (lhs_slot, rhs_slot): (usize, usize),
        idx: usize,
    ) -> Option<()> {
        let lhs = self.slot_val(lhs_slot)?;
        let rhs = self.slot_val(rhs_slot)?;
        if let (SlotVal::Bool(a), SlotVal::Bool(b), CompiledType::Bool) = (lhs, rhs, &binding.ty) {
            return self.lower_bool_bin(binding, fun, a, b);
        }
        if matches!(lhs, SlotVal::IntReg(_) | SlotVal::Imm32(_))
            && matches!(rhs, SlotVal::IntReg(_) | SlotVal::Imm32(_))
        {
            if let Some(cmp) = cmp_flag(fun)
                && matches!(binding.ty, CompiledType::Bool)
            {
                return self.lower_int_cmp(binding, cmp, lhs, rhs);
            }
            if let CompiledType::Int { lo, hi } = &binding.ty {
                return self.lower_int_arith(
                    binding,
                    fun,
                    (lhs_slot, lhs),
                    (rhs_slot, rhs),
                    (*lo, *hi),
                    idx,
                );
            }
        }
        None
    }

    fn lower_bool_bin(&mut self, binding: &CompiledLet, fun: BinOp, a: u8, b: u8) -> Option<()> {
        let (op, imm) = match fun {
            BinOp::And => (FOP_AND_BOOL, 0),
            BinOp::Or => (FOP_OR_BOOL, 0),
            BinOp::Eq => (FOP_CMP_BOOL, i32::from(CMP_EQ)),
            BinOp::Ne => (FOP_CMP_BOOL, i32::from(CMP_NE)),
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::TryMul
            | BinOp::NearestQuotients
            | BinOp::Min
            | BinOp::Max
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge => return None,
        };
        let dst = self.alloc_bool()?;
        self.push_instr(FastInstr { op, dst, a, b, imm }, binding.id)?;
        self.set_slot(binding.slot, SlotVal::Bool(dst))
    }

    fn lower_int_cmp(
        &mut self,
        binding: &CompiledLet,
        cmp: u8,
        lhs: SlotVal,
        rhs: SlotVal,
    ) -> Option<()> {
        let dst = self.alloc_bool()?;
        match (lhs, rhs) {
            (SlotVal::IntReg(a), SlotVal::IntReg(b)) => {
                self.push_instr(
                    FastInstr {
                        op: FOP_CMP_REG,
                        dst,
                        a,
                        b,
                        imm: i32::from(cmp),
                    },
                    binding.id,
                )?;
            }
            (SlotVal::IntReg(a), SlotVal::Imm32(imm)) => {
                self.push_instr(
                    FastInstr {
                        op: FOP_CMP_IMM,
                        dst,
                        a,
                        b: cmp,
                        imm,
                    },
                    binding.id,
                )?;
            }
            (SlotVal::Imm32(imm), SlotVal::IntReg(a)) => {
                self.push_instr(
                    FastInstr {
                        op: FOP_CMP_IMM,
                        dst,
                        a,
                        b: flip_cmp(cmp),
                        imm,
                    },
                    binding.id,
                )?;
            }
            (SlotVal::Imm32(a_imm), SlotVal::Imm32(b_imm)) => {
                let (a, temp) = self.materialize_i64(SlotVal::Imm32(a_imm), binding.id)?;
                self.push_instr(
                    FastInstr {
                        op: FOP_CMP_IMM,
                        dst,
                        a,
                        b: cmp,
                        imm: b_imm,
                    },
                    binding.id,
                )?;
                if temp {
                    self.free_i64(a);
                }
            }
            _ => return None,
        }
        self.set_slot(binding.slot, SlotVal::Bool(dst))
    }

    fn lower_int_arith(
        &mut self,
        binding: &CompiledLet,
        fun: BinOp,
        (lhs_slot, lhs): (usize, SlotVal),
        (rhs_slot, rhs): (usize, SlotVal),
        (lo, hi): (i64, i64),
        idx: usize,
    ) -> Option<()> {
        let (reg_op, imm_op, rev_imm_op) = match fun {
            BinOp::Add => (FOP_ADD_REG, FOP_ADD_IMM, FOP_ADD_IMM),
            BinOp::Sub => (FOP_SUB_REG, FOP_SUB_IMM, FOP_RSUB_IMM),
            BinOp::Mul => (FOP_MUL_REG, FOP_MUL_IMM, FOP_MUL_IMM),
            BinOp::Min => (FOP_MIN_REG, FOP_MIN_IMM, FOP_MIN_IMM),
            BinOp::Max => (FOP_MAX_REG, FOP_MAX_IMM, FOP_MAX_IMM),
            BinOp::TryMul
            | BinOp::NearestQuotients
            | BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => return None,
        };
        let r_idx = self.intern_range(lo, hi)?;
        let elide_bit = if binding.proven_elidable {
            FLAG_ELIDABLE
        } else {
            0
        };
        let dst = match (lhs, rhs) {
            (SlotVal::IntReg(a), SlotVal::IntReg(b)) => {
                let dst = self
                    .try_steal_i64(lhs_slot, a, idx)
                    .or_else(|| self.try_steal_i64(rhs_slot, b, idx))
                    .or_else(|| self.alloc_i64())?;
                self.push_instr(
                    FastInstr {
                        op: reg_op,
                        dst: dst | elide_bit,
                        a,
                        b,
                        imm: i32::from(r_idx),
                    },
                    binding.id,
                )?;
                dst
            }
            (SlotVal::IntReg(a), SlotVal::Imm32(imm)) => {
                let dst = self
                    .try_steal_i64(lhs_slot, a, idx)
                    .or_else(|| self.alloc_i64())?;
                self.push_instr(
                    FastInstr {
                        op: imm_op,
                        dst: dst | elide_bit,
                        a,
                        b: r_idx,
                        imm,
                    },
                    binding.id,
                )?;
                dst
            }
            (SlotVal::Imm32(imm), SlotVal::IntReg(a)) => {
                let dst = self
                    .try_steal_i64(rhs_slot, a, idx)
                    .or_else(|| self.alloc_i64())?;
                self.push_instr(
                    FastInstr {
                        op: rev_imm_op,
                        dst: dst | elide_bit,
                        a,
                        b: r_idx,
                        imm,
                    },
                    binding.id,
                )?;
                dst
            }
            (SlotVal::Imm32(a_imm), SlotVal::Imm32(b_imm)) => {
                let dst = self.alloc_i64()?;
                self.push_instr(
                    FastInstr {
                        op: FOP_LOAD_IMM,
                        dst,
                        a: 0,
                        b: 0,
                        imm: a_imm,
                    },
                    binding.id,
                )?;
                self.push_instr(
                    FastInstr {
                        op: imm_op,
                        dst: dst | elide_bit,
                        a: dst,
                        b: r_idx,
                        imm: b_imm,
                    },
                    binding.id,
                )?;
                dst
            }
            _ => return None,
        };
        self.set_slot(binding.slot, SlotVal::IntReg(dst))
    }
}

const fn cmp_flag(fun: BinOp) -> Option<u8> {
    match fun {
        BinOp::Eq => Some(CMP_EQ),
        BinOp::Ne => Some(CMP_NE),
        BinOp::Lt => Some(CMP_LT),
        BinOp::Le => Some(CMP_LE),
        BinOp::Gt => Some(CMP_GT),
        BinOp::Ge => Some(CMP_GE),
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Min
        | BinOp::Max
        | BinOp::And
        | BinOp::Or => None,
    }
}

const fn flip_cmp(flag: u8) -> u8 {
    match flag {
        CMP_LT => CMP_GT,
        CMP_LE => CMP_GE,
        CMP_GT => CMP_LT,
        CMP_GE => CMP_LE,
        other => other,
    }
}

#[inline]
const fn eval_cmp(flag: u8, ord: Ordering) -> bool {
    match flag {
        CMP_EQ => matches!(ord, Ordering::Equal),
        CMP_NE => !matches!(ord, Ordering::Equal),
        CMP_LT => matches!(ord, Ordering::Less),
        CMP_LE => !matches!(ord, Ordering::Greater),
        CMP_GT => matches!(ord, Ordering::Greater),
        CMP_GE => !matches!(ord, Ordering::Less),
        _ => false,
    }
}

#[inline]
fn get_i64(regs: &[i64; MAX_REGS], idx: u8) -> i64 {
    regs.get(usize::from(idx & REG_MASK)).copied().unwrap_or(0)
}

#[inline]
fn set_i64(regs: &mut [i64; MAX_REGS], idx: u8, val: i64) {
    if let Some(slot) = regs.get_mut(usize::from(idx & REG_MASK)) {
        *slot = val;
    }
}

#[inline]
fn get_bool(bits: u32, idx: u8) -> bool {
    ((bits >> u32::from(idx & REG_MASK)) & 1) != 0
}

#[inline]
fn set_bool(bits: &mut u32, idx: u8, val: bool) {
    let mask = 1_u32 << u32::from(idx & REG_MASK);
    if val {
        *bits |= mask;
    } else {
        *bits &= !mask;
    }
}

struct ExecState {
    ints: [i64; MAX_REGS],
    bools: u32,
    reads: u64,
}

#[derive(Clone, Copy)]
struct CachedRanges {
    r0: (i64, i64),
    r1: (i64, i64),
    len: usize,
}

impl CachedRanges {
    #[inline]
    fn from_plan(plan: &FastScalarPlan) -> Self {
        let r0 = plan.ranges.first().copied().unwrap_or((i64::MIN, i64::MAX));
        let r1 = plan.ranges.get(1).copied().unwrap_or((i64::MIN, i64::MAX));
        Self {
            r0,
            r1,
            len: plan.ranges.len(),
        }
    }

    #[inline]
    fn check<const ELIDE: bool>(
        self,
        plan: &FastScalarPlan,
        dst: u8,
        idx: usize,
        val: i64,
    ) -> Result<(), StepErr> {
        if ELIDE && (dst & FLAG_ELIDABLE) != 0 {
            return Ok(());
        }
        let (lo, hi) = if idx == 0 && self.len > 0 {
            self.r0
        } else if idx == 1 && self.len > 1 {
            self.r1
        } else {
            let Some(&pair) = plan.ranges.get(idx) else {
                return Err(StepErr::Internal("range"));
            };
            pair
        };
        if val < lo || val > hi {
            return Err(StepErr::Trap(TrapKind::OutOfRange));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum StepErr {
    Trap(TrapKind),
    Internal(&'static str),
}

#[inline]
fn step_scalar<const ELIDE: bool>(
    plan: &FastScalarPlan,
    ranges: CachedRanges,
    inputs: &ValidatedInputs,
    state: &mut ExecState,
    instr: FastInstr,
) -> Result<(), StepErr> {
    match instr.op {
        FOP_ADD_IMM => {
            let val = get_i64(&state.ints, instr.a)
                .checked_add(i64::from(instr.imm))
                .ok_or(StepErr::Trap(TrapKind::Overflow))?;
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_SUB_IMM => {
            let val = get_i64(&state.ints, instr.a)
                .checked_sub(i64::from(instr.imm))
                .ok_or(StepErr::Trap(TrapKind::Overflow))?;
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_RSUB_IMM => {
            let val = i64::from(instr.imm)
                .checked_sub(get_i64(&state.ints, instr.a))
                .ok_or(StepErr::Trap(TrapKind::Overflow))?;
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_MUL_IMM => {
            let val = get_i64(&state.ints, instr.a)
                .checked_mul(i64::from(instr.imm))
                .ok_or(StepErr::Trap(TrapKind::Overflow))?;
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_MIN_IMM => {
            let val = get_i64(&state.ints, instr.a).min(i64::from(instr.imm));
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_MAX_IMM => {
            let val = get_i64(&state.ints, instr.a).max(i64::from(instr.imm));
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_CMP_IMM => {
            let ord = get_i64(&state.ints, instr.a).cmp(&i64::from(instr.imm));
            set_bool(&mut state.bools, instr.dst, eval_cmp(instr.b, ord));
        }
        FOP_ADD_REG | FOP_SUB_REG | FOP_MUL_REG | FOP_MIN_REG | FOP_MAX_REG => {
            let a = get_i64(&state.ints, instr.a);
            let b = get_i64(&state.ints, instr.b);
            let val = match instr.op {
                FOP_ADD_REG => a.checked_add(b).ok_or(StepErr::Trap(TrapKind::Overflow))?,
                FOP_SUB_REG => a.checked_sub(b).ok_or(StepErr::Trap(TrapKind::Overflow))?,
                FOP_MUL_REG => a.checked_mul(b).ok_or(StepErr::Trap(TrapKind::Overflow))?,
                FOP_MIN_REG => a.min(b),
                _ => a.max(b),
            };
            let range_idx = usize::try_from(instr.imm)
                .ok()
                .ok_or(StepErr::Internal("range"))?;
            ranges.check::<ELIDE>(plan, instr.dst, range_idx, val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_CMP_REG => {
            let ord = get_i64(&state.ints, instr.a).cmp(&get_i64(&state.ints, instr.b));
            let flag = u8::try_from(instr.imm).unwrap_or(0);
            set_bool(&mut state.bools, instr.dst, eval_cmp(flag, ord));
        }
        _ => return step_misc::<ELIDE>(plan, ranges, inputs, state, instr),
    }
    Ok(())
}

#[inline]
fn step_misc<const ELIDE: bool>(
    plan: &FastScalarPlan,
    ranges: CachedRanges,
    inputs: &ValidatedInputs,
    state: &mut ExecState,
    instr: FastInstr,
) -> Result<(), StepErr> {
    match instr.op {
        FOP_LOAD_BOOL => set_bool(&mut state.bools, instr.dst, instr.a != 0),
        FOP_LOAD_IMM => set_i64(&mut state.ints, instr.dst, i64::from(instr.imm)),
        FOP_LOAD_CONST => {
            let idx = usize::try_from(instr.imm)
                .ok()
                .ok_or(StepErr::Internal("const i64"))?;
            let val = *plan
                .consts_i64
                .get(idx)
                .ok_or(StepErr::Internal("const i64"))?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_PARAM_BOOL => {
            let Some(Value::Bool(b)) = inputs.params.get(usize::from(instr.a)) else {
                return Err(StepErr::Internal("param"));
            };
            set_bool(&mut state.bools, instr.dst, *b);
        }
        FOP_PARAM_I64 | FOP_PARAM_I64_CHECKED => {
            let Some(Value::Int(n)) = inputs.params.get(usize::from(instr.a)) else {
                return Err(StepErr::Internal("param"));
            };
            if instr.op == FOP_PARAM_I64_CHECKED {
                ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), *n)?;
            }
            set_i64(&mut state.ints, instr.dst, *n);
        }
        FOP_READ_BOOL => {
            state.reads = crate::observation_core::observe(state.reads, u32::from(instr.a));
            let Some(Value::Bool(b)) = inputs
                .dense_reads
                .get(usize::from(instr.a))
                .and_then(Option::as_ref)
            else {
                return Err(StepErr::Internal("missing read"));
            };
            set_bool(&mut state.bools, instr.dst, *b);
        }
        FOP_READ_I64 => {
            state.reads = crate::observation_core::observe(state.reads, u32::from(instr.a));
            let Some(Value::Int(n)) = inputs
                .dense_reads
                .get(usize::from(instr.a))
                .and_then(Option::as_ref)
            else {
                return Err(StepErr::Internal("missing read"));
            };
            set_i64(&mut state.ints, instr.dst, *n);
        }
        _ => return step_unary_bool::<ELIDE>(plan, ranges, state, instr),
    }
    Ok(())
}

#[inline]
fn step_unary_bool<const ELIDE: bool>(
    plan: &FastScalarPlan,
    ranges: CachedRanges,
    state: &mut ExecState,
    instr: FastInstr,
) -> Result<(), StepErr> {
    match instr.op {
        FOP_MOV_BOOL => {
            let val = get_bool(state.bools, instr.a);
            set_bool(&mut state.bools, instr.dst, val);
        }
        FOP_MOV_I64 => {
            let val = get_i64(&state.ints, instr.a);
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_CONFORM_I64 => {
            let val = get_i64(&state.ints, instr.a);
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        FOP_NOT_BOOL => {
            let val = !get_bool(state.bools, instr.a);
            set_bool(&mut state.bools, instr.dst, val);
        }
        FOP_AND_BOOL => {
            let val = get_bool(state.bools, instr.a) && get_bool(state.bools, instr.b);
            set_bool(&mut state.bools, instr.dst, val);
        }
        FOP_OR_BOOL => {
            let val = get_bool(state.bools, instr.a) || get_bool(state.bools, instr.b);
            set_bool(&mut state.bools, instr.dst, val);
        }
        FOP_CMP_BOOL => {
            let eq = get_bool(state.bools, instr.a) == get_bool(state.bools, instr.b);
            let val = if instr.imm == i32::from(CMP_EQ) {
                eq
            } else {
                !eq
            };
            set_bool(&mut state.bools, instr.dst, val);
        }
        FOP_NEG_I64 | FOP_ABS_I64 => {
            let a = get_i64(&state.ints, instr.a);
            let val = if instr.op == FOP_NEG_I64 {
                a.checked_neg()
            } else {
                a.checked_abs()
            }
            .ok_or(StepErr::Trap(TrapKind::Overflow))?;
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            set_i64(&mut state.ints, instr.dst, val);
        }
        _ => return Err(StepErr::Internal("unknown fast opcode")),
    }
    Ok(())
}

#[inline]
fn finish_reads(compiled: &CompiledProgram, reads: u64) -> ExecutedReads {
    if reads == 0 {
        return ExecutedReads::empty();
    }
    ExecutedMask::from_words(reads, 0).into_footprint(compiled)
}

#[cold]
#[inline(never)]
fn finish_err(
    compiled: &CompiledProgram,
    plan: &FastScalarPlan,
    pc: usize,
    err: StepErr,
    reads: u64,
) -> Result<EvalReport, ContractError> {
    match err {
        StepErr::Trap(kind) => {
            let meta = plan.trap_meta.get(pc).copied().unwrap_or_else(|| TrapMeta {
                at: ValueId::from_raw(0),
                cum_fuel: 0,
            });
            Ok(EvalReport {
                exit: EvalExit::Trap(TrapSite { at: meta.at, kind }),
                executed_reads: finish_reads(compiled, reads),
                fuel_used: meta.cum_fuel,
            })
        }
        StepErr::Internal(why) => Err(ContractError::Internal(why)),
    }
}

#[inline]
fn step_acc_misc<const ELIDE: bool>(
    plan: &FastScalarPlan,
    ranges: CachedRanges,
    inputs: &ValidatedInputs,
    acc: &mut i64,
    reads: &mut u64,
    instr: FastInstr,
) -> Result<(), StepErr> {
    match instr.op {
        FOP_LOAD_IMM => *acc = i64::from(instr.imm),
        FOP_LOAD_CONST => {
            let idx = usize::try_from(instr.imm)
                .ok()
                .ok_or(StepErr::Internal("const i64"))?;
            *acc = *plan
                .consts_i64
                .get(idx)
                .ok_or(StepErr::Internal("const i64"))?;
        }
        FOP_PARAM_I64 | FOP_PARAM_I64_CHECKED => {
            let Some(Value::Int(n)) = inputs.params.get(usize::from(instr.a)) else {
                return Err(StepErr::Internal("param"));
            };
            if instr.op == FOP_PARAM_I64_CHECKED {
                ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), *n)?;
            }
            *acc = *n;
        }
        FOP_READ_I64 => {
            *reads = crate::observation_core::observe(*reads, u32::from(instr.a));
            let Some(Value::Int(n)) = inputs
                .dense_reads
                .get(usize::from(instr.a))
                .and_then(Option::as_ref)
            else {
                return Err(StepErr::Internal("missing read"));
            };
            *acc = *n;
        }
        FOP_MOV_I64 => {}
        FOP_CONFORM_I64 => {
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), *acc)?;
        }
        FOP_RSUB_IMM => {
            let val = i64::from(instr.imm)
                .checked_sub(*acc)
                .ok_or(StepErr::Trap(TrapKind::Overflow))?;
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            *acc = val;
        }
        FOP_MUL_IMM | FOP_MIN_IMM | FOP_MAX_IMM => {
            let rhs = i64::from(instr.imm);
            let val = match instr.op {
                FOP_MUL_IMM => acc
                    .checked_mul(rhs)
                    .ok_or(StepErr::Trap(TrapKind::Overflow))?,
                FOP_MIN_IMM => (*acc).min(rhs),
                _ => (*acc).max(rhs),
            };
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            *acc = val;
        }
        FOP_ADD_REG | FOP_SUB_REG | FOP_MUL_REG | FOP_MIN_REG | FOP_MAX_REG => {
            let val = match instr.op {
                FOP_ADD_REG => acc
                    .checked_add(*acc)
                    .ok_or(StepErr::Trap(TrapKind::Overflow))?,
                FOP_SUB_REG => acc
                    .checked_sub(*acc)
                    .ok_or(StepErr::Trap(TrapKind::Overflow))?,
                FOP_MUL_REG => acc
                    .checked_mul(*acc)
                    .ok_or(StepErr::Trap(TrapKind::Overflow))?,
                _ => *acc,
            };
            let range_idx = usize::try_from(instr.imm)
                .ok()
                .ok_or(StepErr::Internal("range"))?;
            ranges.check::<ELIDE>(plan, instr.dst, range_idx, val)?;
            *acc = val;
        }
        FOP_NEG_I64 | FOP_ABS_I64 => {
            let val = if instr.op == FOP_NEG_I64 {
                acc.checked_neg()
            } else {
                acc.checked_abs()
            }
            .ok_or(StepErr::Trap(TrapKind::Overflow))?;
            ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val)?;
            *acc = val;
        }
        _ => return Err(StepErr::Internal("unknown fast opcode")),
    }
    Ok(())
}

fn exec_straight_acc<const ELIDE: bool>(
    compiled: &CompiledProgram,
    plan: &FastScalarPlan,
    inputs: &ValidatedInputs,
) -> Result<EvalReport, ContractError> {
    let ranges = CachedRanges::from_plan(plan);
    let mut acc: i64 = 0;
    let mut reads: u64 = 0;
    for (pc, &instr) in plan.instrs.iter().enumerate() {
        let step = match instr.op {
            FOP_ADD_IMM => match acc.checked_add(i64::from(instr.imm)) {
                Some(val) => {
                    match ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val) {
                        Ok(()) => {
                            acc = val;
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                }
                None => Err(StepErr::Trap(TrapKind::Overflow)),
            },
            FOP_SUB_IMM => match acc.checked_sub(i64::from(instr.imm)) {
                Some(val) => {
                    match ranges.check::<ELIDE>(plan, instr.dst, usize::from(instr.b), val) {
                        Ok(()) => {
                            acc = val;
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                }
                None => Err(StepErr::Trap(TrapKind::Overflow)),
            },
            _ => step_acc_misc::<ELIDE>(plan, ranges, inputs, &mut acc, &mut reads, instr),
        };
        if let Err(err) = step {
            return finish_err(compiled, plan, pc, err, reads);
        }
    }
    Ok(EvalReport {
        exit: EvalExit::Value(Value::Int(acc)),
        executed_reads: finish_reads(compiled, reads),
        fuel_used: plan.static_fuel,
    })
}

fn exec_straight<const ELIDE: bool>(
    compiled: &CompiledProgram,
    plan: &FastScalarPlan,
    inputs: &ValidatedInputs,
) -> Result<EvalReport, ContractError> {
    if plan.num_i64 <= 1 && plan.num_bool == 0 && !plan.result_is_bool {
        return exec_straight_acc::<ELIDE>(compiled, plan, inputs);
    }
    let ranges = CachedRanges::from_plan(plan);
    let mut state = ExecState {
        ints: [0_i64; MAX_REGS],
        bools: 0,
        reads: 0,
    };
    for (pc, &instr) in plan.instrs.iter().enumerate() {
        if let Err(err) = step_scalar::<ELIDE>(plan, ranges, inputs, &mut state, instr) {
            return finish_err(compiled, plan, pc, err, state.reads);
        }
    }
    let val = if plan.result_is_bool {
        Value::Bool(get_bool(state.bools, plan.result_reg))
    } else {
        Value::Int(get_i64(&state.ints, plan.result_reg))
    };
    Ok(EvalReport {
        exit: EvalExit::Value(val),
        executed_reads: finish_reads(compiled, state.reads),
        fuel_used: plan.static_fuel,
    })
}

#[inline]
pub(crate) fn run_fast_scalar(
    compiled: &CompiledProgram,
    plan: &FastScalarPlan,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
) -> Option<Result<EvalReport, ContractError>> {
    match elide_mode {
        ElideMode::None => Some(exec_straight::<false>(compiled, plan, inputs)),
        ElideMode::AllProven => Some(exec_straight::<true>(compiled, plan, inputs)),
        ElideMode::Subset(_) => None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;

    use norn_canonical::HashProfile;
    use norn_ir::PropertyId;
    use norn_ir::v2::core::{
        BinOp, Block, CoreProgram, Let, Literal, Op, Param, ReadPath, ReadSource, UnOp,
    };
    use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
    use norn_ir::v2::ty::{CoreType, IntRange};
    use norn_testkit::hegel::generators as gs;
    use norn_testkit::hegel::{Hegel, Settings};

    use crate::{
        CoreEnv, EvalExit, EvalScratch, ValidatedInputs, Value, admit_core, eval, eval_batch,
        eval_batch_bound, eval_bound, eval_bound_with_scratch, eval_elided, eval_reference,
        eval_with_budget, eval_with_scratch,
    };

    const EDGE_INTS: [i64; 12] = [
        0,
        1,
        -1,
        2,
        -7,
        42,
        2_147_483_647,
        -2_147_483_648,
        9_007_199_254_740_991,
        -9_007_199_254_740_991,
        9_007_199_254_740_992,
        i64::MAX,
    ];

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut s = self.0;
            s = (s ^ (s >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            s = (s ^ (s >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            s ^ (s >> 31)
        }

        fn pick(&mut self, bound: usize) -> usize {
            let b = u64::try_from(bound).unwrap_or(1).max(1);
            usize::try_from(self.next().checked_rem(b).unwrap_or(0)).unwrap_or(0)
        }

        fn int_range(&mut self) -> IntRange {
            match self.pick(5) {
                0 => IntRange { lo: -10, hi: 10 },
                1 => IntRange { lo: 0, hi: 3 },
                2 => IntRange {
                    lo: -1000,
                    hi: 1000,
                },
                3 => IntRange {
                    lo: -9_007_199_254_740_992,
                    hi: 9_007_199_254_740_992,
                },
                _ => IntRange {
                    lo: i64::MIN,
                    hi: i64::MAX,
                },
            }
        }

        fn sample_in(&mut self, range: IntRange) -> i64 {
            let cand = EDGE_INTS
                .get(self.pick(EDGE_INTS.len()))
                .copied()
                .unwrap_or(0);
            if cand >= range.lo && cand <= range.hi {
                return cand;
            }
            let span = range.hi.saturating_sub(range.lo);
            if span <= 0 {
                return range.lo;
            }
            let step = i64::try_from(self.next().checked_rem(17).unwrap_or(0)).unwrap_or(0);
            range.lo.saturating_add(step.min(span))
        }
    }

    fn path_of(name: &str) -> ReadPath {
        ReadPath {
            alias: "row".to_owned(),
            hops: Vec::new(),
            property: PropertyId(name.to_owned()),
        }
    }

    fn build_acc_chain(rng: &mut Rng) -> (CoreProgram, Vec<(ReadPath, IntRange)>) {
        let mut lets = Vec::new();
        let mut reads = Vec::new();
        let mut next_id = 0_u32;
        let mut fresh = || {
            let id = ValueId::from_raw(next_id);
            next_id = next_id.saturating_add(1);
            id
        };
        let init_id = fresh();
        let init_r = rng.int_range();
        let init_op = if rng.pick(2) == 0 {
            let p = path_of("x");
            reads.push((p.clone(), init_r));
            Op::Read { path: p }
        } else {
            Op::Const {
                value: Literal::Int(rng.sample_in(init_r)),
            }
        };
        lets.push(Let {
            id: init_id,
            ty: CoreType::Int(init_r),
            op: init_op,
        });
        let mut cur = init_id;
        let ops = [BinOp::Add, BinOp::Sub, BinOp::Mul, BinOp::Min, BinOp::Max];
        for _ in 0..rng.pick(12).saturating_add(2) {
            let imm = i64::from(
                [-3_i32, -1, 0, 1, 2, 5]
                    .get(rng.pick(6))
                    .copied()
                    .unwrap_or(1),
            );
            let c_id = fresh();
            lets.push(Let {
                id: c_id,
                ty: CoreType::Int(IntRange { lo: imm, hi: imm }),
                op: Op::Const {
                    value: Literal::Int(imm),
                },
            });
            let fun = ops.get(rng.pick(ops.len())).copied().unwrap_or(BinOp::Add);
            let res_id = fresh();
            let (lhs, rhs) = if rng.pick(4) == 0 {
                (c_id, cur)
            } else {
                (cur, c_id)
            };
            lets.push(Let {
                id: res_id,
                ty: CoreType::Int(rng.int_range()),
                op: Op::Bin { fun, lhs, rhs },
            });
            cur = res_id;
        }
        let prog = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block { lets, result: cur },
        };
        (prog, reads)
    }

    struct ScalarBuilder {
        next_id: u32,
        params: IdxVec<norn_ir::v2::idx::ParamId, Param>,
        int_reads: BTreeMap<ReadPath, IntRange>,
        exists_paths: Vec<ReadPath>,
    }

    impl ScalarBuilder {
        fn new() -> Self {
            Self {
                next_id: 0,
                params: IdxVec::new(),
                int_reads: BTreeMap::new(),
                exists_paths: Vec::new(),
            }
        }

        fn fresh(&mut self) -> ValueId {
            let id = ValueId::from_raw(self.next_id);
            self.next_id = self.next_id.saturating_add(1);
            id
        }

        fn build_block(
            &mut self,
            rng: &mut Rng,
            ints_in: &[ValueId],
            bools_in: &[ValueId],
            depth: u8,
            want_bool: bool,
        ) -> Block {
            let mut ints = ints_in.to_vec();
            let mut bools = bools_in.to_vec();
            let mut lets = Vec::new();
            let steps = rng.pick(7).saturating_add(2);
            for step in 0..steps {
                let make_bool = if step.saturating_add(1) == steps {
                    want_bool
                } else {
                    rng.pick(3) == 0
                };
                if make_bool {
                    let b = self.gen_bool_let(rng, &ints, &bools, depth);
                    bools.push(b.id);
                    lets.push(b);
                } else {
                    let i = self.gen_int_let(rng, &ints, &bools, depth);
                    ints.push(i.id);
                    lets.push(i);
                }
            }
            let result = if want_bool {
                bools
                    .last()
                    .copied()
                    .unwrap_or_else(|| ValueId::from_raw(0))
            } else {
                ints.last().copied().unwrap_or_else(|| ValueId::from_raw(0))
            };
            Block { lets, result }
        }

        fn gen_int_let(
            &mut self,
            rng: &mut Rng,
            ints: &[ValueId],
            bools: &[ValueId],
            depth: u8,
        ) -> Let {
            let id = self.fresh();
            let range = rng.int_range();
            let op = match rng.pick(if depth > 0 && !bools.is_empty() { 7 } else { 6 }) {
                0 => Op::Const {
                    value: Literal::Int(
                        EDGE_INTS
                            .get(rng.pick(EDGE_INTS.len()))
                            .copied()
                            .unwrap_or(0),
                    ),
                },
                1 => {
                    let p = path_of(if rng.pick(2) == 0 { "a" } else { "b" });
                    let r = *self.int_reads.entry(p.clone()).or_insert(range);
                    return Let {
                        id,
                        ty: CoreType::Int(r),
                        op: Op::Read { path: p },
                    };
                }
                2 if !ints.is_empty() => {
                    let arg = ints.get(rng.pick(ints.len())).copied().unwrap_or(id);
                    let fun = if rng.pick(2) == 0 {
                        UnOp::Neg
                    } else {
                        UnOp::Abs
                    };
                    Op::Un { fun, arg }
                }
                3 if !ints.is_empty() => {
                    let value = ints.get(rng.pick(ints.len())).copied().unwrap_or(id);
                    if rng.pick(2) == 0 {
                        Op::Declassify {
                            value,
                            rule: "boundary/test".to_owned(),
                        }
                    } else {
                        Op::Endorse {
                            value,
                            rule: "boundary/test".to_owned(),
                        }
                    }
                }
                4 if depth > 0 && !bools.is_empty() => {
                    let cond = bools.get(rng.pick(bools.len())).copied().unwrap_or(id);
                    let then = self.build_block(rng, ints, bools, depth.saturating_sub(1), false);
                    let otherwise =
                        self.build_block(rng, ints, bools, depth.saturating_sub(1), false);
                    Op::If {
                        cond,
                        then,
                        otherwise,
                    }
                }
                _ if !ints.is_empty() => {
                    let ops = [BinOp::Add, BinOp::Sub, BinOp::Mul, BinOp::Min, BinOp::Max];
                    let fun = ops.get(rng.pick(ops.len())).copied().unwrap_or(BinOp::Add);
                    let lhs = ints.get(rng.pick(ints.len())).copied().unwrap_or(id);
                    let rhs = ints.get(rng.pick(ints.len())).copied().unwrap_or(id);
                    Op::Bin { fun, lhs, rhs }
                }
                _ => Op::Const {
                    value: Literal::Int(1),
                },
            };
            Let {
                id,
                ty: CoreType::Int(range),
                op,
            }
        }

        fn gen_bool_let(
            &mut self,
            rng: &mut Rng,
            ints: &[ValueId],
            bools: &[ValueId],
            depth: u8,
        ) -> Let {
            let id = self.fresh();
            let op = match rng.pick(if depth > 0 && !bools.is_empty() { 6 } else { 5 }) {
                0 => Op::Const {
                    value: Literal::Bool(rng.pick(2) == 0),
                },
                1 if depth > 0 => {
                    let p = path_of("flag_exists");
                    if !self.exists_paths.contains(&p) {
                        self.exists_paths.push(p.clone());
                    }
                    Op::Exists { path: p }
                }
                2 if !bools.is_empty() => {
                    let arg = bools.get(rng.pick(bools.len())).copied().unwrap_or(id);
                    Op::Un {
                        fun: UnOp::Not,
                        arg,
                    }
                }
                3 if !ints.is_empty() => {
                    let cmps = [
                        BinOp::Eq,
                        BinOp::Ne,
                        BinOp::Lt,
                        BinOp::Le,
                        BinOp::Gt,
                        BinOp::Ge,
                    ];
                    let fun = cmps.get(rng.pick(cmps.len())).copied().unwrap_or(BinOp::Lt);
                    let lhs = ints.get(rng.pick(ints.len())).copied().unwrap_or(id);
                    let rhs = ints.get(rng.pick(ints.len())).copied().unwrap_or(id);
                    Op::Bin { fun, lhs, rhs }
                }
                4 if depth > 0 && !bools.is_empty() => {
                    let cond = bools.get(rng.pick(bools.len())).copied().unwrap_or(id);
                    let then = self.build_block(rng, ints, bools, depth.saturating_sub(1), true);
                    let otherwise =
                        self.build_block(rng, ints, bools, depth.saturating_sub(1), true);
                    Op::If {
                        cond,
                        then,
                        otherwise,
                    }
                }
                _ if !bools.is_empty() => {
                    let ops = [BinOp::And, BinOp::Or, BinOp::Eq, BinOp::Ne];
                    let fun = ops.get(rng.pick(ops.len())).copied().unwrap_or(BinOp::And);
                    let lhs = bools.get(rng.pick(bools.len())).copied().unwrap_or(id);
                    let rhs = bools.get(rng.pick(bools.len())).copied().unwrap_or(id);
                    Op::Bin { fun, lhs, rhs }
                }
                _ => Op::Const {
                    value: Literal::Bool(true),
                },
            };
            Let {
                id,
                ty: CoreType::Bool,
                op,
            }
        }
    }

    fn check_all_eval_paths(
        prog: CoreProgram,
        params: Vec<Value>,
        reads: BTreeMap<ReadPath, Value>,
        budget: u64,
        expect_fast: bool,
    ) {
        let Ok(expected_digest) = norn_canonical::digest_of(HashProfile::Norn1, &prog) else {
            unreachable!("canonical digest")
        };
        let env = CoreEnv {
            aliases: BTreeMap::from([("row".to_owned(), ReadSource::Snapshot)]),
            budget,
        };
        let Ok(core) = admit_core(prog, &env) else {
            unreachable!("admit valid scalar program")
        };
        assert_eq!(core.digest(), &expected_digest);
        if expect_fast {
            assert!(core.compiled().fast_scalar.is_some());
        }
        let Ok(inputs) = ValidatedInputs::new(&core, params, reads) else {
            unreachable!("validate scalar inputs")
        };
        let Ok(report) = eval(&core, &inputs) else {
            unreachable!("eval")
        };
        let Ok(reference) = eval_reference(&core, &inputs, u64::MAX) else {
            unreachable!("eval_reference")
        };
        assert_eq!(report, reference);
        let mut scratch = EvalScratch::new();
        assert_eq!(
            eval_with_scratch(&core, &inputs, &mut scratch),
            Ok(report.clone())
        );
        let cert = core.elision_certificate();
        assert_eq!(eval_elided(&core, &inputs, &cert), Ok(report.clone()));
        let Ok(bound) = core.bind_elision(&cert) else {
            unreachable!("bind_elision")
        };
        assert_eq!(eval_bound(&core, &inputs, &bound), Ok(report.clone()));
        assert_eq!(
            eval_bound_with_scratch(&core, &inputs, &bound, &mut scratch),
            Ok(report.clone())
        );
        let batch = vec![
            inputs.clone(),
            inputs.clone(),
            inputs.clone(),
            inputs.clone(),
        ];
        let expected_batch = vec![report.clone(); 4];
        assert_eq!(eval_batch(&core, &batch), Ok(expected_batch.clone()));
        assert_eq!(eval_batch_bound(&core, &batch, &bound), Ok(expected_batch));
        let cap = if report.exit == EvalExit::OutOfFuel {
            core.budget()
        } else {
            report.fuel_used
        };
        assert_eq!(eval_with_budget(&core, &inputs, cap), Ok(report));
        let Ok(tight) = eval_with_budget(&core, &inputs, cap.saturating_sub(1)) else {
            unreachable!("tight budget")
        };
        let Ok(tight_ref) = eval_reference(&core, &inputs, cap.saturating_sub(1)) else {
            unreachable!("tight reference")
        };
        assert_eq!(tight, tight_ref);
    }

    fn run_scalar_case(seed: u64) {
        let mut rng = Rng(seed);
        let mode = rng.pick(3);
        let budget = match rng.pick(3) {
            0 => 12,
            1 => 200,
            _ => 1_000_000,
        };
        if mode == 0 {
            let (prog, read_specs) = build_acc_chain(&mut rng);
            let mut reads = BTreeMap::new();
            for (path, range) in read_specs {
                reads.insert(path, Value::Int(rng.sample_in(range)));
            }
            check_all_eval_paths(prog, Vec::new(), reads, budget, true);
            return;
        }
        let mut b = ScalarBuilder::new();
        let p0_range = rng.int_range();
        let Ok(p0) = b.params.push(Param {
            name: "p0".to_owned(),
            ty: CoreType::Int(p0_range),
        }) else {
            unreachable!("param p0")
        };
        let Ok(p1) = b.params.push(Param {
            name: "p1".to_owned(),
            ty: CoreType::Bool,
        }) else {
            unreachable!("param p1")
        };
        let mut prefix = Vec::new();
        let p0_id = b.fresh();
        let narrowed = if rng.pick(3) == 0 {
            rng.int_range()
        } else {
            p0_range
        };
        prefix.push(Let {
            id: p0_id,
            ty: CoreType::Int(narrowed),
            op: Op::Param { param: p0 },
        });
        let p1_id = b.fresh();
        prefix.push(Let {
            id: p1_id,
            ty: CoreType::Bool,
            op: Op::Param { param: p1 },
        });
        let depth = if mode == 2 { 2 } else { 0 };
        let want_bool = rng.pick(2) == 0;
        let body = b.build_block(&mut rng, &[p0_id], &[p1_id], depth, want_bool);
        prefix.extend(body.lets);
        let prog = CoreProgram {
            params: b.params,
            tables: IdxVec::new(),
            body: Block {
                lets: prefix,
                result: body.result,
            },
        };
        let params = vec![
            Value::Int(rng.sample_in(p0_range)),
            Value::Bool(rng.pick(2) == 0),
        ];
        let mut reads = BTreeMap::new();
        for (path, range) in b.int_reads {
            reads.insert(path, Value::Int(rng.sample_in(range)));
        }
        for path in b.exists_paths {
            if rng.pick(2) == 0 {
                reads.entry(path).or_insert(Value::Bool(true));
            }
        }
        check_all_eval_paths(prog, params, reads, budget, mode == 1);
    }

    #[test]
    fn fast_scalar_matches_reference_and_canonical_digest() {
        Hegel::new(|tc| {
            run_scalar_case(tc.draw(gs::integers::<u64>()));
        })
        .settings(
            Settings::new()
                .test_cases(400)
                .derandomize(true)
                .database(None),
        )
        .run();
    }
}
