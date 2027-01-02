use norn_ir::Rounding;
use norn_ir::v2::core::{BinOp, ScaledOp, TrapKind, TrapSite, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_match::{EvalStep, step_match};

use crate::abs::{Fault, check_text_limits, conform};
use crate::check::AdmittedCore;
use crate::compiled::{
    CompiledBlock, CompiledLet, CompiledOp, CompiledProgram, CompiledType, ConformCheck,
    ScalarDispatch,
};
use crate::eval::{
    ContractError, ElideMode, EvalExit, EvalReport, EvalScratch, ExecutedMask, FrameSlot, Stop,
    ValidatedInputs, atomize_scrutinees_for_dag, materialize_tuple_record, scaled_refusal,
};
use crate::num::{self, Arith, Num};
use crate::ops;
use crate::value::{Dec, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Instr {
    pub(crate) op: u8,
    pub(crate) flags: u8,
    pub(crate) dst: u16,
    pub(crate) a: u16,
    pub(crate) b: u16,
}

const _: () = assert!(std::mem::size_of::<Instr>() == 8);

pub(crate) const OP_BLOCK_FUEL: u8 = 0;
pub(crate) const OP_HALT: u8 = 1;
pub(crate) const OP_JUMP: u8 = 2;
pub(crate) const OP_JUMP_IF_FALSE: u8 = 3;

pub(crate) const OP_CONST_BOOL: u8 = 4;
pub(crate) const OP_CONST_I64: u8 = 5;
pub(crate) const OP_CONST_DEC: u8 = 6;
pub(crate) const OP_CONST_VAL: u8 = 7;

pub(crate) const OP_PARAM: u8 = 8;
pub(crate) const OP_READ: u8 = 9;
pub(crate) const OP_EXISTS: u8 = 10;

pub(crate) const OP_MOV_BOOL: u8 = 11;
pub(crate) const OP_MOV_I64: u8 = 12;
pub(crate) const OP_MOV_DEC: u8 = 13;
pub(crate) const OP_MOV_VAL: u8 = 14;
pub(crate) const OP_I64_TO_DEC: u8 = 15;

pub(crate) const OP_CONFORM_I64: u8 = 16;
pub(crate) const OP_CONFORM_DEC: u8 = 17;
pub(crate) const OP_CONFORM_I64_TO_DEC: u8 = 18;
pub(crate) const OP_CONFORM_VAL: u8 = 19;

pub(crate) const OP_NOT_BOOL: u8 = 20;
pub(crate) const OP_AND_BOOL: u8 = 21;
pub(crate) const OP_OR_BOOL: u8 = 22;
pub(crate) const OP_CMP_BOOL: u8 = 23;

pub(crate) const OP_NEG_I64: u8 = 24;
pub(crate) const OP_ABS_I64: u8 = 25;
pub(crate) const OP_ADD_I64: u8 = 26;
pub(crate) const OP_SUB_I64: u8 = 27;
pub(crate) const OP_MUL_I64: u8 = 28;
pub(crate) const OP_MIN_I64: u8 = 29;
pub(crate) const OP_MAX_I64: u8 = 30;
pub(crate) const OP_CMP_I64: u8 = 31;

pub(crate) const OP_NEG_DEC: u8 = 32;
pub(crate) const OP_ABS_DEC: u8 = 33;
pub(crate) const OP_ADD_DEC: u8 = 34;
pub(crate) const OP_SUB_DEC: u8 = 35;
pub(crate) const OP_MUL_DEC: u8 = 36;
pub(crate) const OP_MIN_DEC: u8 = 37;
pub(crate) const OP_MAX_DEC: u8 = 38;
pub(crate) const OP_CMP_DEC: u8 = 39;

pub(crate) const OP_DIV_DEC: u8 = 40;
pub(crate) const OP_SCALED_BIN: u8 = 41;

pub(crate) const OP_UN_VAL: u8 = 42;
pub(crate) const OP_BIN_VAL: u8 = 43;
pub(crate) const OP_STARTS_WITH: u8 = 44;
pub(crate) const OP_TAKE: u8 = 45;
pub(crate) const OP_UNWRAP: u8 = 46;
pub(crate) const OP_RECORD_MAKE: u8 = 47;
pub(crate) const OP_RECORD_GET: u8 = 48;
pub(crate) const OP_MATCH_SCALAR: u8 = 49;
pub(crate) const OP_MATCH_DAG: u8 = 50;

pub(crate) const CMP_EQ: u8 = 0;
pub(crate) const CMP_NE: u8 = 1;
pub(crate) const CMP_LT: u8 = 2;
pub(crate) const CMP_LE: u8 = 3;
pub(crate) const CMP_GT: u8 = 4;
pub(crate) const CMP_GE: u8 = 5;

pub(crate) const FLAG_PROVEN_ELIDABLE: u8 = 1;
pub(crate) const FLAG_OPTIONAL: u8 = 2;
pub(crate) const FLAG_SKIP_CONFORM: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegBank {
    Bool,
    Int,
    Dec,
    Val,
}

impl RegBank {
    #[inline]
    pub(crate) const fn of(ty: &CompiledType) -> Self {
        match ty {
            CompiledType::Bool => Self::Bool,
            CompiledType::Int { .. } => Self::Int,
            CompiledType::Dec { .. } => Self::Dec,
            CompiledType::Currency
            | CompiledType::Text { .. }
            | CompiledType::Enum(_)
            | CompiledType::Instant
            | CompiledType::Date
            | CompiledType::Duration
            | CompiledType::Option(_)
            | CompiledType::List { .. }
            | CompiledType::Record(_)
            | CompiledType::JsonExt => Self::Val,
        }
    }

    #[inline]
    pub(crate) const fn tag(self) -> u8 {
        match self {
            Self::Bool => 0,
            Self::Int => 1,
            Self::Dec => 2,
            Self::Val => 3,
        }
    }

    #[inline]
    pub(crate) const fn from_tag(tag: u8) -> Self {
        match tag {
            0 => Self::Bool,
            1 => Self::Int,
            2 => Self::Dec,
            _ => Self::Val,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InstrMeta {
    pub(crate) id: ValueId,
    pub(crate) fuel_cost: u64,
    pub(crate) block_cum_fuel: u64,
    pub(crate) aux: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordPlan {
    pub(crate) schema_id: u16,
    pub(crate) fields: Vec<(RegBank, u16, Option<u16>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldPlan {
    pub(crate) field: String,
    pub(crate) field_idx: Option<usize>,
    pub(crate) dst_bank: RegBank,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatchPlan {
    pub(crate) table_idx: usize,
    pub(crate) scrutinees: Vec<(RegBank, u16)>,
    pub(crate) arm_pcs: Vec<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecSpec {
    pub(crate) scale: u8,
    pub(crate) lo: i128,
    pub(crate) hi: i128,
    pub(crate) rounding: Rounding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DivSpec {
    pub(crate) scale: u8,
    pub(crate) rounding: Rounding,
    pub(crate) dec_spec_idx: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScaledSpec {
    pub(crate) fun: ScaledOp,
    pub(crate) scale: u8,
    pub(crate) rounding: Rounding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlatProgram {
    pub(crate) instrs: Vec<Instr>,
    pub(crate) meta: Vec<InstrMeta>,
    pub(crate) block_fuels: Vec<u64>,
    pub(crate) consts_i64: Vec<i64>,
    pub(crate) consts_dec: Vec<Dec>,
    pub(crate) ranges_i64: Vec<(i64, i64)>,
    pub(crate) dec_specs: Vec<DecSpec>,
    pub(crate) div_specs: Vec<DivSpec>,
    pub(crate) scaled_specs: Vec<ScaledSpec>,
    pub(crate) types: Vec<CompiledType>,
    pub(crate) un_ops: Vec<UnOp>,
    pub(crate) bin_ops: Vec<(BinOp, u16)>,
    pub(crate) record_plans: Vec<RecordPlan>,
    pub(crate) field_plans: Vec<FieldPlan>,
    pub(crate) match_plans: Vec<MatchPlan>,
    pub(crate) num_bool: usize,
    pub(crate) num_i64: usize,
    pub(crate) num_dec: usize,
    pub(crate) num_val: usize,
    pub(crate) result_bank: RegBank,
    pub(crate) result_reg: u16,
    pub(crate) columnar_eligible: bool,
}

const NONE_DEATH: u32 = u32::MAX;

#[derive(Clone)]
struct RegState {
    next_bool: usize,
    next_i64: usize,
    next_dec: usize,
    next_val: usize,
    free_bool: Vec<u16>,
    free_i64: Vec<u16>,
    free_dec: Vec<u16>,
    free_val: Vec<u16>,
}

fn record_flat_op_uses(
    op: &CompiledOp,
    tables: &[crate::compiled::CompiledTable],
    epoch: u32,
    idx: usize,
    last_use: &mut [(u32, usize)],
) {
    let mut mark = |slot: usize| {
        if let Some(entry) = last_use.get_mut(slot)
            && entry.0 == epoch
            && entry.1 < idx
        {
            entry.1 = idx;
        }
    };
    match op {
        CompiledOp::Un { arg, .. }
        | CompiledOp::Take { text: arg, .. }
        | CompiledOp::Field { record: arg, .. }
        | CompiledOp::Unwrap { value: arg }
        | CompiledOp::CopySlot { value: arg } => mark(*arg),
        CompiledOp::Bin { lhs, rhs, .. }
        | CompiledOp::Div {
            num: lhs, den: rhs, ..
        }
        | CompiledOp::ScaledBinary { lhs, rhs, .. }
        | CompiledOp::StartsWith {
            text: lhs,
            prefix: rhs,
        } => {
            mark(*lhs);
            mark(*rhs);
        }
        CompiledOp::Record { field_slots, .. } => {
            for &slot in field_slots {
                mark(slot);
            }
        }
        CompiledOp::If {
            cond,
            then,
            otherwise,
        } => {
            mark(*cond);
            record_flat_block_uses(then, tables, epoch, idx, last_use);
            record_flat_block_uses(otherwise, tables, epoch, idx, last_use);
        }
        CompiledOp::Match { table, scrutinees } => {
            for &slot in scrutinees {
                mark(slot);
            }
            if let Some(compiled_table) = tables.get(*table) {
                for arm in &compiled_table.arms {
                    record_flat_block_uses(&arm.body, tables, epoch, idx, last_use);
                }
            }
        }
        CompiledOp::Const(_)
        | CompiledOp::Param(_)
        | CompiledOp::Read { .. }
        | CompiledOp::Exists { .. }
        | CompiledOp::DateAddMonths { .. }
        | CompiledOp::IntervalsOverlap { .. }
        | CompiledOp::DaysBetween { .. }
        | CompiledOp::SecondsBetween { .. }
        | CompiledOp::AddDays { .. }
        | CompiledOp::AddSeconds { .. }
        | CompiledOp::ResolveLocalTimestamp { .. }
        | CompiledOp::List { .. }
        | CompiledOp::ListConcat { .. }
        | CompiledOp::Tokens { .. }
        | CompiledOp::ListQuery { .. }
        | CompiledOp::AgreeBy { .. }
        | CompiledOp::Tally { .. }
        | CompiledOp::Fold { .. }
        | CompiledOp::ReadSetting { .. } => {}
    }
}

fn record_flat_block_uses(
    block: &CompiledBlock,
    tables: &[crate::compiled::CompiledTable],
    epoch: u32,
    idx: usize,
    last_use: &mut [(u32, usize)],
) {
    for binding in &block.lets {
        record_flat_op_uses(&binding.op, tables, epoch, idx, last_use);
    }
    if let Some(entry) = last_use.get_mut(block.result)
        && entry.0 == epoch
        && entry.1 < idx
    {
        entry.1 = idx;
    }
}

pub(crate) fn compile_flat(compiled: &CompiledProgram) -> Option<FlatProgram> {
    let est = compiled.body.lets.len().saturating_add(4);
    let mut lower = Lowerer {
        compiled,
        instrs: Vec::with_capacity(est),
        meta: Vec::with_capacity(est),
        block_fuels: Vec::new(),
        consts_i64: Vec::new(),
        consts_dec: Vec::new(),
        ranges_i64: Vec::new(),
        dec_specs: Vec::new(),
        div_specs: Vec::new(),
        scaled_specs: Vec::new(),
        types: Vec::new(),
        un_ops: Vec::new(),
        bin_ops: Vec::new(),
        record_plans: Vec::new(),
        field_plans: Vec::new(),
        match_plans: Vec::new(),
        slot_regs: vec![None; compiled.num_slots],
        last_use: vec![(0, 0); compiled.num_slots],
        use_gen: 0,
        next_bool: 0,
        next_i64: 0,
        next_dec: 0,
        next_val: 0,
        free_bool: Vec::new(),
        free_i64: Vec::new(),
        free_dec: Vec::new(),
        free_val: Vec::new(),
        max_bool: 0,
        max_i64: 0,
        max_dec: 0,
        max_val: 0,
        cur_bf_idx: None,
        cur_bf_sum: 0,
        columnar_ok: true,
    };

    lower.begin_basic_block()?;
    let (res_bank, res_reg) = lower.lower_block(&compiled.body)?;
    lower.end_basic_block();
    lower.emit(
        Instr {
            op: OP_HALT,
            flags: res_bank.tag(),
            dst: res_reg,
            a: 0,
            b: 0,
        },
        ValueId::from_raw(0),
        0,
        0,
    )?;

    let columnar_eligible = lower.columnar_ok
        && lower.max_val == 0
        && lower.max_bool <= 64
        && lower.max_i64 <= 64
        && lower.max_dec <= 64
        && compiled.read_paths.len() <= 64;

    Some(FlatProgram {
        instrs: lower.instrs,
        meta: lower.meta,
        block_fuels: lower.block_fuels,
        consts_i64: lower.consts_i64,
        consts_dec: lower.consts_dec,
        ranges_i64: lower.ranges_i64,
        dec_specs: lower.dec_specs,
        div_specs: lower.div_specs,
        scaled_specs: lower.scaled_specs,
        types: lower.types,
        un_ops: lower.un_ops,
        bin_ops: lower.bin_ops,
        record_plans: lower.record_plans,
        field_plans: lower.field_plans,
        match_plans: lower.match_plans,
        num_bool: lower.max_bool,
        num_i64: lower.max_i64,
        num_dec: lower.max_dec,
        num_val: lower.max_val,
        result_bank: res_bank,
        result_reg: res_reg,
        columnar_eligible,
    })
}

struct Lowerer<'a> {
    compiled: &'a CompiledProgram,
    instrs: Vec<Instr>,
    meta: Vec<InstrMeta>,
    block_fuels: Vec<u64>,
    consts_i64: Vec<i64>,
    consts_dec: Vec<Dec>,
    ranges_i64: Vec<(i64, i64)>,
    dec_specs: Vec<DecSpec>,
    div_specs: Vec<DivSpec>,
    scaled_specs: Vec<ScaledSpec>,
    types: Vec<CompiledType>,
    un_ops: Vec<UnOp>,
    bin_ops: Vec<(BinOp, u16)>,
    record_plans: Vec<RecordPlan>,
    field_plans: Vec<FieldPlan>,
    match_plans: Vec<MatchPlan>,
    slot_regs: Vec<Option<(RegBank, u16)>>,
    last_use: Vec<(u32, usize)>,
    use_gen: u32,
    next_bool: usize,
    next_i64: usize,
    next_dec: usize,
    next_val: usize,
    free_bool: Vec<u16>,
    free_i64: Vec<u16>,
    free_dec: Vec<u16>,
    free_val: Vec<u16>,
    max_bool: usize,
    max_i64: usize,
    max_dec: usize,
    max_val: usize,
    cur_bf_idx: Option<usize>,
    cur_bf_sum: u64,
    columnar_ok: bool,
}

impl Lowerer<'_> {
    fn alloc_reg(&mut self, bank: RegBank) -> Option<u16> {
        let (free, next, max) = match bank {
            RegBank::Bool => (&mut self.free_bool, &mut self.next_bool, &mut self.max_bool),
            RegBank::Int => (&mut self.free_i64, &mut self.next_i64, &mut self.max_i64),
            RegBank::Dec => (&mut self.free_dec, &mut self.next_dec, &mut self.max_dec),
            RegBank::Val => (&mut self.free_val, &mut self.next_val, &mut self.max_val),
        };
        if let Some(reg) = free.pop() {
            return Some(reg);
        }
        let reg = u16::try_from(*next).ok()?;
        *next = next.checked_add(1)?;
        if *next > *max {
            *max = *next;
        }
        Some(reg)
    }

    fn free_slot(&mut self, slot: usize) {
        if let Some((bank, reg)) = self.slot_regs.get(slot).copied().flatten() {
            match bank {
                RegBank::Bool => self.free_bool.push(reg),
                RegBank::Int => self.free_i64.push(reg),
                RegBank::Dec => self.free_dec.push(reg),
                RegBank::Val => self.free_val.push(reg),
            }
        }
    }

    fn save_regs(&self) -> RegState {
        RegState {
            next_bool: self.next_bool,
            next_i64: self.next_i64,
            next_dec: self.next_dec,
            next_val: self.next_val,
            free_bool: self.free_bool.clone(),
            free_i64: self.free_i64.clone(),
            free_dec: self.free_dec.clone(),
            free_val: self.free_val.clone(),
        }
    }

    fn restore_regs(&mut self, saved: &RegState) {
        self.next_bool = saved.next_bool;
        self.next_i64 = saved.next_i64;
        self.next_dec = saved.next_dec;
        self.next_val = saved.next_val;
        self.free_bool.clone_from(&saved.free_bool);
        self.free_i64.clone_from(&saved.free_i64);
        self.free_dec.clone_from(&saved.free_dec);
        self.free_val.clone_from(&saved.free_val);
    }

    fn pc(&self) -> Option<u16> {
        u16::try_from(self.instrs.len()).ok()
    }

    fn begin_basic_block(&mut self) -> Option<()> {
        let bf_idx = self.block_fuels.len();
        let bf_u16 = u16::try_from(bf_idx).ok()?;
        self.block_fuels.push(0);
        self.cur_bf_idx = Some(bf_idx);
        self.cur_bf_sum = 0;
        self.instrs.push(Instr {
            op: OP_BLOCK_FUEL,
            flags: 0,
            dst: 0,
            a: bf_u16,
            b: 0,
        });
        self.meta.push(InstrMeta {
            id: ValueId::from_raw(0),
            fuel_cost: 0,
            block_cum_fuel: 0,
            aux: 0,
        });
        Some(())
    }

    fn end_basic_block(&mut self) {
        if let Some(bf_idx) = self.cur_bf_idx.take()
            && let Some(slot) = self.block_fuels.get_mut(bf_idx)
        {
            *slot = self.cur_bf_sum;
        }
        self.cur_bf_sum = 0;
    }

    fn emit(&mut self, instr: Instr, id: ValueId, fuel_cost: u64, aux: u32) -> Option<usize> {
        if self.instrs.len() >= usize::from(u16::MAX) {
            return None;
        }
        self.cur_bf_sum = self.cur_bf_sum.saturating_add(fuel_cost);
        let idx = self.instrs.len();
        self.instrs.push(instr);
        self.meta.push(InstrMeta {
            id,
            fuel_cost,
            block_cum_fuel: self.cur_bf_sum,
            aux,
        });
        Some(idx)
    }

    fn intern_i64(&mut self, val: i64) -> Option<u16> {
        if self.consts_i64.len() <= 32
            && let Some(pos) = self.consts_i64.iter().position(|&v| v == val)
        {
            return u16::try_from(pos).ok();
        }
        let idx = u16::try_from(self.consts_i64.len()).ok()?;
        self.consts_i64.push(val);
        Some(idx)
    }

    fn intern_dec(&mut self, val: Dec) -> Option<u16> {
        if self.consts_dec.len() <= 32
            && let Some(pos) = self.consts_dec.iter().position(|&v| v == val)
        {
            return u16::try_from(pos).ok();
        }
        let idx = u16::try_from(self.consts_dec.len()).ok()?;
        self.consts_dec.push(val);
        Some(idx)
    }

    fn intern_range_i64(&mut self, lo: i64, hi: i64) -> Option<u16> {
        if self.ranges_i64.len() <= 32
            && let Some(pos) = self.ranges_i64.iter().position(|&r| r == (lo, hi))
        {
            return u16::try_from(pos).ok();
        }
        let idx = u16::try_from(self.ranges_i64.len()).ok()?;
        self.ranges_i64.push((lo, hi));
        Some(idx)
    }

    fn intern_dec_spec(&mut self, spec: DecSpec) -> Option<u16> {
        if self.dec_specs.len() <= 32
            && let Some(pos) = self.dec_specs.iter().position(|&s| s == spec)
        {
            return u16::try_from(pos).ok();
        }
        let idx = u16::try_from(self.dec_specs.len()).ok()?;
        self.dec_specs.push(spec);
        Some(idx)
    }

    fn intern_type(&mut self, ty: &CompiledType) -> Option<u16> {
        let idx = u16::try_from(self.types.len()).ok()?;
        self.types.push(ty.clone());
        Some(idx)
    }

    fn slot_reg(&self, slot: usize) -> Option<(RegBank, u16)> {
        self.slot_regs.get(slot).copied().flatten()
    }

    fn set_slot_reg(&mut self, slot: usize, reg: (RegBank, u16)) -> Option<()> {
        *self.slot_regs.get_mut(slot)? = Some(reg);
        Some(())
    }

    fn build_death_lists(&mut self, block: &CompiledBlock) -> (Vec<u32>, Vec<u32>) {
        self.use_gen = self.use_gen.wrapping_add(1);
        if self.use_gen == 0 {
            self.last_use.fill((0, 0));
            self.use_gen = 1;
        }
        let epoch = self.use_gen;
        for (idx, binding) in block.lets.iter().enumerate() {
            if let Some(entry) = self.last_use.get_mut(binding.slot) {
                *entry = (epoch, idx);
            }
        }
        if let Some(entry) = self.last_use.get_mut(block.result)
            && entry.0 == epoch
        {
            entry.1 = usize::MAX;
        }
        for (idx, binding) in block.lets.iter().enumerate() {
            record_flat_op_uses(
                &binding.op,
                &self.compiled.tables,
                epoch,
                idx,
                &mut self.last_use,
            );
        }
        let len = block.lets.len();
        let mut head = vec![NONE_DEATH; len];
        let mut next = vec![NONE_DEATH; len];
        for (def_idx, binding) in block.lets.iter().enumerate() {
            if let Some(&(g, death)) = self.last_use.get(binding.slot)
                && g == epoch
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

    fn lower_block(&mut self, block: &CompiledBlock) -> Option<(RegBank, u16)> {
        let (head, next) = self.build_death_lists(block);
        for (idx, binding) in block.lets.iter().enumerate() {
            self.lower_let(binding)?;
            let mut cursor = head.get(idx).copied().unwrap_or(NONE_DEATH);
            while cursor != NONE_DEATH {
                let def_idx = usize::try_from(cursor).ok()?;
                if let Some(dead_binding) = block.lets.get(def_idx) {
                    self.free_slot(dead_binding.slot);
                }
                cursor = next.get(def_idx).copied().unwrap_or(NONE_DEATH);
            }
        }
        self.slot_reg(block.result)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "handles typed register-bank conformance lowering across all bank pairs"
    )]
    fn emit_conform_into(
        &mut self,
        src: (RegBank, u16),
        dst: (RegBank, u16),
        ty: &CompiledType,
        id: ValueId,
        proven_elidable: bool,
        skip_conform: bool,
    ) -> Option<()> {
        let elide_flag = if proven_elidable {
            FLAG_PROVEN_ELIDABLE
        } else {
            0
        };
        if skip_conform && src.0 == dst.0 {
            if src.1 != dst.1 {
                let mov = match dst.0 {
                    RegBank::Bool => OP_MOV_BOOL,
                    RegBank::Int => OP_MOV_I64,
                    RegBank::Dec => OP_MOV_DEC,
                    RegBank::Val => OP_MOV_VAL,
                };
                self.emit(
                    Instr {
                        op: mov,
                        flags: 0,
                        dst: dst.1,
                        a: src.1,
                        b: 0,
                    },
                    id,
                    0,
                    0,
                )?;
            }
            return Some(());
        }
        match (src.0, dst.0, ty) {
            (RegBank::Bool, RegBank::Bool, CompiledType::Bool) => {
                if src.1 != dst.1 {
                    self.emit(
                        Instr {
                            op: OP_MOV_BOOL,
                            flags: 0,
                            dst: dst.1,
                            a: src.1,
                            b: 0,
                        },
                        id,
                        0,
                        0,
                    )?;
                }
            }
            (RegBank::Int, RegBank::Int, CompiledType::Int { lo, hi }) => {
                let r_idx = self.intern_range_i64(*lo, *hi)?;
                self.emit(
                    Instr {
                        op: OP_CONFORM_I64,
                        flags: elide_flag,
                        dst: dst.1,
                        a: src.1,
                        b: r_idx,
                    },
                    id,
                    0,
                    0,
                )?;
            }
            (
                RegBank::Dec,
                RegBank::Dec,
                CompiledType::Dec {
                    scale,
                    lo,
                    hi,
                    rounding,
                },
            ) => {
                let d_idx = self.intern_dec_spec(DecSpec {
                    scale: *scale,
                    lo: *lo,
                    hi: *hi,
                    rounding: *rounding,
                })?;
                self.emit(
                    Instr {
                        op: OP_CONFORM_DEC,
                        flags: 0,
                        dst: dst.1,
                        a: src.1,
                        b: d_idx,
                    },
                    id,
                    0,
                    0,
                )?;
            }
            (
                RegBank::Int,
                RegBank::Dec,
                CompiledType::Dec {
                    scale,
                    lo,
                    hi,
                    rounding,
                },
            ) => {
                let d_idx = self.intern_dec_spec(DecSpec {
                    scale: *scale,
                    lo: *lo,
                    hi: *hi,
                    rounding: *rounding,
                })?;
                self.emit(
                    Instr {
                        op: OP_CONFORM_I64_TO_DEC,
                        flags: 0,
                        dst: dst.1,
                        a: src.1,
                        b: d_idx,
                    },
                    id,
                    0,
                    0,
                )?;
            }
            _ => {
                self.columnar_ok = false;
                let t_idx = self.intern_type(ty)?;
                self.emit(
                    Instr {
                        op: OP_CONFORM_VAL,
                        flags: (src.0.tag() << 4) | (dst.0.tag() << 2) | elide_flag,
                        dst: dst.1,
                        a: src.1,
                        b: t_idx,
                    },
                    id,
                    0,
                    0,
                )?;
            }
        }
        Some(())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "exhaustive lowering of all flat-VM-supported CompiledOp variants"
    )]
    fn lower_let(&mut self, binding: &CompiledLet) -> Option<()> {
        let dst_bank = RegBank::of(&binding.ty);
        let skip = binding.conform == ConformCheck::Skip;
        let elide_flag = if binding.proven_elidable {
            FLAG_PROVEN_ELIDABLE
        } else {
            0
        };
        let skip_flag = if skip { FLAG_SKIP_CONFORM } else { 0 };
        let id = binding.id;
        let cost = binding.fuel_cost;

        match &binding.op {
            CompiledOp::Const(const_idx) => {
                let val = self
                    .compiled
                    .consts
                    .get(usize::try_from(*const_idx).ok()?)?;
                let dst = self.alloc_reg(dst_bank)?;
                if skip {
                    match (dst_bank, val) {
                        (RegBank::Bool, Value::Bool(flag)) => {
                            self.emit(
                                Instr {
                                    op: OP_CONST_BOOL,
                                    flags: 0,
                                    dst,
                                    a: u16::from(*flag),
                                    b: 0,
                                },
                                id,
                                cost,
                                0,
                            )?;
                        }
                        (RegBank::Int, Value::Int(n)) => {
                            let c_idx = self.intern_i64(*n)?;
                            self.emit(
                                Instr {
                                    op: OP_CONST_I64,
                                    flags: 0,
                                    dst,
                                    a: c_idx,
                                    b: 0,
                                },
                                id,
                                cost,
                                0,
                            )?;
                        }
                        (RegBank::Dec, Value::Dec(d)) => {
                            let c_idx = self.intern_dec(*d)?;
                            self.emit(
                                Instr {
                                    op: OP_CONST_DEC,
                                    flags: 0,
                                    dst,
                                    a: c_idx,
                                    b: 0,
                                },
                                id,
                                cost,
                                0,
                            )?;
                        }
                        (RegBank::Val, _) => {
                            self.columnar_ok = false;
                            let c_u16 = u16::try_from(*const_idx).ok()?;
                            self.emit(
                                Instr {
                                    op: OP_CONST_VAL,
                                    flags: FLAG_SKIP_CONFORM,
                                    dst,
                                    a: c_u16,
                                    b: 0,
                                },
                                id,
                                cost,
                                0,
                            )?;
                        }
                        _ => return None,
                    }
                } else {
                    self.columnar_ok = false;
                    let c_u16 = u16::try_from(*const_idx).ok()?;
                    let tmp = self.alloc_reg(RegBank::Val)?;
                    self.emit(
                        Instr {
                            op: OP_CONST_VAL,
                            flags: FLAG_SKIP_CONFORM,
                            dst: tmp,
                            a: c_u16,
                            b: 0,
                        },
                        id,
                        cost,
                        0,
                    )?;
                    self.emit_conform_into(
                        (RegBank::Val, tmp),
                        (dst_bank, dst),
                        &binding.ty,
                        id,
                        binding.proven_elidable,
                        false,
                    )?;
                }
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::Param(param_idx) => {
                let p_u16 = u16::try_from(*param_idx).ok()?;
                let dst = self.alloc_reg(dst_bank)?;
                if !skip {
                    self.columnar_ok = false;
                }
                let t_idx = if skip {
                    0
                } else {
                    self.intern_type(&binding.ty)?
                };
                self.emit(
                    Instr {
                        op: OP_PARAM,
                        flags: (dst_bank.tag() << 4) | skip_flag | elide_flag,
                        dst,
                        a: p_u16,
                        b: t_idx,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::Read { read_id, optional } => {
                let r_u16 = u16::try_from(*read_id).ok()?;
                let dst = self.alloc_reg(dst_bank)?;
                if *optional {
                    self.columnar_ok = false;
                }
                let opt_flag = if *optional { FLAG_OPTIONAL } else { 0 };
                self.emit(
                    Instr {
                        op: OP_READ,
                        flags: (dst_bank.tag() << 4) | opt_flag,
                        dst,
                        a: r_u16,
                        b: 0,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::Exists { read_id } => {
                let r_u16 = u16::try_from(*read_id).ok()?;
                let dst = self.alloc_reg(dst_bank)?;
                if !skip || dst_bank != RegBank::Bool {
                    self.columnar_ok = false;
                    let tmp = self.alloc_reg(RegBank::Bool)?;
                    self.emit(
                        Instr {
                            op: OP_EXISTS,
                            flags: 0,
                            dst: tmp,
                            a: r_u16,
                            b: 0,
                        },
                        id,
                        cost,
                        0,
                    )?;
                    self.emit_conform_into(
                        (RegBank::Bool, tmp),
                        (dst_bank, dst),
                        &binding.ty,
                        id,
                        binding.proven_elidable,
                        false,
                    )?;
                } else {
                    self.emit(
                        Instr {
                            op: OP_EXISTS,
                            flags: 0,
                            dst,
                            a: r_u16,
                            b: 0,
                        },
                        id,
                        cost,
                        0,
                    )?;
                }
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::CopySlot { value } => {
                let src = self.slot_reg(*value)?;
                let dst = self.alloc_reg(dst_bank)?;
                if cost > 0 {
                    let mov = match src.0 {
                        RegBank::Bool => OP_MOV_BOOL,
                        RegBank::Int => OP_MOV_I64,
                        RegBank::Dec => OP_MOV_DEC,
                        RegBank::Val => OP_MOV_VAL,
                    };
                    self.emit(
                        Instr {
                            op: mov,
                            flags: 0,
                            dst: src.1,
                            a: src.1,
                            b: 0,
                        },
                        id,
                        cost,
                        0,
                    )?;
                }
                self.emit_conform_into(
                    src,
                    (dst_bank, dst),
                    &binding.ty,
                    id,
                    binding.proven_elidable,
                    skip,
                )?;
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::Un { fun, arg } => {
                let src = self.slot_reg(*arg)?;
                let dst = self.alloc_reg(dst_bank)?;
                match (*fun, src.0, dst_bank, &binding.ty) {
                    (UnOp::Not, RegBank::Bool, RegBank::Bool, CompiledType::Bool) => {
                        self.emit(
                            Instr {
                                op: OP_NOT_BOOL,
                                flags: 0,
                                dst,
                                a: src.1,
                                b: 0,
                            },
                            id,
                            cost,
                            0,
                        )?;
                    }
                    (
                        UnOp::Neg | UnOp::Abs,
                        RegBank::Int,
                        RegBank::Int,
                        CompiledType::Int { lo, hi },
                    ) => {
                        let r_idx = self.intern_range_i64(*lo, *hi)?;
                        self.emit(
                            Instr {
                                op: if *fun == UnOp::Neg {
                                    OP_NEG_I64
                                } else {
                                    OP_ABS_I64
                                },
                                flags: elide_flag,
                                dst,
                                a: src.1,
                                b: r_idx,
                            },
                            id,
                            cost,
                            0,
                        )?;
                    }
                    (
                        UnOp::Neg | UnOp::Abs,
                        RegBank::Dec,
                        RegBank::Dec,
                        CompiledType::Dec {
                            scale,
                            lo,
                            hi,
                            rounding,
                        },
                    ) => {
                        let d_idx = self.intern_dec_spec(DecSpec {
                            scale: *scale,
                            lo: *lo,
                            hi: *hi,
                            rounding: *rounding,
                        })?;
                        self.emit(
                            Instr {
                                op: if *fun == UnOp::Neg {
                                    OP_NEG_DEC
                                } else {
                                    OP_ABS_DEC
                                },
                                flags: 0,
                                dst,
                                a: src.1,
                                b: d_idx,
                            },
                            id,
                            cost,
                            0,
                        )?;
                    }
                    _ => {
                        self.columnar_ok = false;
                        let u_idx = u16::try_from(self.un_ops.len()).ok()?;
                        self.un_ops.push(*fun);
                        let t_idx = self.intern_type(&binding.ty)?;
                        self.emit(
                            Instr {
                                op: OP_UN_VAL,
                                flags: (src.0.tag() << 4) | (dst_bank.tag() << 2) | elide_flag,
                                dst,
                                a: src.1,
                                b: u_idx,
                            },
                            id,
                            cost,
                            u32::from(t_idx),
                        )?;
                    }
                }
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::Bin { fun, lhs, rhs } => {
                if matches!(fun, BinOp::TryMul | BinOp::NearestQuotients) {
                    return None;
                }
                self.lower_bin(binding, *fun, *lhs, *rhs)?;
            }
            CompiledOp::Div {
                num,
                den,
                rounding,
                scale,
            } => {
                let lhs = self.slot_reg(*num)?;
                let rhs = self.slot_reg(*den)?;
                let CompiledType::Dec {
                    scale: out_scale,
                    lo,
                    hi,
                    rounding: out_rounding,
                } = &binding.ty
                else {
                    return None;
                };
                let dec_lhs = self.ensure_dec_reg(lhs, id)?;
                let dec_rhs = self.ensure_dec_reg(rhs, id)?;
                let dec_spec_idx = self.intern_dec_spec(DecSpec {
                    scale: *out_scale,
                    lo: *lo,
                    hi: *hi,
                    rounding: *out_rounding,
                })?;
                let div_idx = u16::try_from(self.div_specs.len()).ok()?;
                self.div_specs.push(DivSpec {
                    scale: *scale,
                    rounding: *rounding,
                    dec_spec_idx,
                });
                let dst = self.alloc_reg(RegBank::Dec)?;
                self.emit(
                    Instr {
                        op: OP_DIV_DEC,
                        flags: 0,
                        dst,
                        a: dec_lhs,
                        b: dec_rhs,
                    },
                    id,
                    cost,
                    u32::from(div_idx),
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Dec, dst))?;
            }
            CompiledOp::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => {
                self.columnar_ok = false;
                let left = self.slot_reg(*lhs)?;
                let right = self.slot_reg(*rhs)?;
                let CompiledType::Dec {
                    scale: out_scale,
                    lo,
                    hi,
                    rounding: out_rounding,
                } = &binding.ty
                else {
                    return None;
                };
                let dec_lhs = self.ensure_dec_reg(left, id)?;
                let dec_rhs = self.ensure_dec_reg(right, id)?;
                let dec_spec_idx = self.intern_dec_spec(DecSpec {
                    scale: *out_scale,
                    lo: *lo,
                    hi: *hi,
                    rounding: *out_rounding,
                })?;
                let spec_idx = u16::try_from(self.scaled_specs.len()).ok()?;
                self.scaled_specs.push(ScaledSpec {
                    fun: *fun,
                    scale: *scale,
                    rounding: *rounding,
                });
                let dst = self.alloc_reg(RegBank::Dec)?;
                self.emit(
                    Instr {
                        op: OP_SCALED_BIN,
                        flags: 0,
                        dst,
                        a: dec_lhs,
                        b: dec_rhs,
                    },
                    id,
                    cost,
                    (u32::from(spec_idx) << 16) | u32::from(dec_spec_idx),
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Dec, dst))?;
            }
            CompiledOp::StartsWith { text, prefix } => {
                self.columnar_ok = false;
                let t = self.slot_reg(*text)?;
                let p = self.slot_reg(*prefix)?;
                if t.0 != RegBank::Val || p.0 != RegBank::Val || dst_bank != RegBank::Bool {
                    return None;
                }
                let dst = self.alloc_reg(RegBank::Bool)?;
                self.emit(
                    Instr {
                        op: OP_STARTS_WITH,
                        flags: 0,
                        dst,
                        a: t.1,
                        b: p.1,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Bool, dst))?;
            }
            CompiledOp::Take { text, count } => {
                self.columnar_ok = false;
                let t = self.slot_reg(*text)?;
                if t.0 != RegBank::Val || dst_bank != RegBank::Val {
                    return None;
                }
                let t_idx = self.intern_type(&binding.ty)?;
                let dst = self.alloc_reg(RegBank::Val)?;
                self.emit(
                    Instr {
                        op: OP_TAKE,
                        flags: 0,
                        dst,
                        a: t.1,
                        b: t_idx,
                    },
                    id,
                    cost,
                    *count,
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Val, dst))?;
            }
            CompiledOp::Unwrap { value } => {
                self.columnar_ok = false;
                let src = self.slot_reg(*value)?;
                if src.0 != RegBank::Val {
                    return None;
                }
                let t_idx = self.intern_type(&binding.ty)?;
                let dst = self.alloc_reg(dst_bank)?;
                self.emit(
                    Instr {
                        op: OP_UNWRAP,
                        flags: (dst_bank.tag() << 4) | elide_flag,
                        dst,
                        a: src.1,
                        b: t_idx,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::Record {
                schema_id,
                field_slots,
            } => {
                self.columnar_ok = false;
                if dst_bank != RegBank::Val {
                    return None;
                }
                let mut fields = Vec::with_capacity(field_slots.len());
                if let CompiledType::Record(members) = &binding.ty
                    && members.len() == field_slots.len()
                {
                    for (&slot, member_ty) in field_slots.iter().zip(members.values()) {
                        let (bank, reg) = self.slot_reg(slot)?;
                        let ty_idx = self.intern_type(member_ty)?;
                        fields.push((bank, reg, Some(ty_idx)));
                    }
                } else {
                    return None;
                }
                let plan_idx = u16::try_from(self.record_plans.len()).ok()?;
                self.record_plans.push(RecordPlan {
                    schema_id: *schema_id,
                    fields,
                });
                let dst = self.alloc_reg(RegBank::Val)?;
                self.emit(
                    Instr {
                        op: OP_RECORD_MAKE,
                        flags: 0,
                        dst,
                        a: plan_idx,
                        b: 0,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Val, dst))?;
            }
            CompiledOp::Field {
                record,
                field,
                field_idx,
            } => {
                self.columnar_ok = false;
                let rec = self.slot_reg(*record)?;
                if rec.0 != RegBank::Val {
                    return None;
                }
                let plan_idx = u16::try_from(self.field_plans.len()).ok()?;
                self.field_plans.push(FieldPlan {
                    field: field.clone(),
                    field_idx: *field_idx,
                    dst_bank,
                });
                let t_idx = self.intern_type(&binding.ty)?;
                let dst = self.alloc_reg(dst_bank)?;
                self.emit(
                    Instr {
                        op: OP_RECORD_GET,
                        flags: elide_flag,
                        dst,
                        a: rec.1,
                        b: plan_idx,
                    },
                    id,
                    cost,
                    u32::from(t_idx),
                )?;
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::If {
                cond,
                then,
                otherwise,
            } => {
                let cond_reg = self.slot_reg(*cond)?;
                if cond_reg.0 != RegBank::Bool {
                    return None;
                }
                let dst = self.alloc_reg(dst_bank)?;
                let jif_idx = self.emit(
                    Instr {
                        op: OP_JUMP_IF_FALSE,
                        flags: 0,
                        dst: 0,
                        a: cond_reg.1,
                        b: 0,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.end_basic_block();

                let saved = self.save_regs();
                self.begin_basic_block()?;
                let then_res = self.lower_block(then)?;
                self.emit_conform_into(
                    then_res,
                    (dst_bank, dst),
                    &binding.ty,
                    id,
                    binding.proven_elidable,
                    skip,
                )?;
                let jmp_idx = self.emit(
                    Instr {
                        op: OP_JUMP,
                        flags: 0,
                        dst: 0,
                        a: 0,
                        b: 0,
                    },
                    id,
                    0,
                    0,
                )?;
                self.end_basic_block();

                let else_pc = self.pc()?;
                if let Some(instr) = self.instrs.get_mut(jif_idx) {
                    instr.b = else_pc;
                }
                self.restore_regs(&saved);
                self.begin_basic_block()?;
                let else_res = self.lower_block(otherwise)?;
                self.emit_conform_into(
                    else_res,
                    (dst_bank, dst),
                    &binding.ty,
                    id,
                    binding.proven_elidable,
                    skip,
                )?;
                self.end_basic_block();

                let merge_pc = self.pc()?;
                if let Some(instr) = self.instrs.get_mut(jmp_idx) {
                    instr.b = merge_pc;
                }
                self.restore_regs(&saved);
                self.begin_basic_block()?;
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::Match { table, scrutinees } => {
                self.columnar_ok = false;
                let compiled_table = self.compiled.tables.get(*table)?;
                if compiled_table.collect
                    || compiled_table.arms.iter().any(|arm| arm.guard.is_some())
                {
                    return None;
                }
                let op = if compiled_table.fast_dispatch.is_some() && scrutinees.len() == 1 {
                    OP_MATCH_SCALAR
                } else if compiled_table.dag.is_some() {
                    OP_MATCH_DAG
                } else {
                    return None;
                };
                let mut scrut_regs = Vec::with_capacity(scrutinees.len());
                for &slot in scrutinees {
                    scrut_regs.push(self.slot_reg(slot)?);
                }
                let plan_idx = u16::try_from(self.match_plans.len()).ok()?;
                self.match_plans.push(MatchPlan {
                    table_idx: *table,
                    scrutinees: scrut_regs,
                    arm_pcs: Vec::with_capacity(compiled_table.arms.len()),
                });
                let dst = self.alloc_reg(dst_bank)?;
                self.emit(
                    Instr {
                        op,
                        flags: 0,
                        dst: 0,
                        a: plan_idx,
                        b: 0,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.end_basic_block();

                let saved = self.save_regs();
                let mut arm_pcs = Vec::with_capacity(compiled_table.arms.len());
                let mut end_jumps = Vec::with_capacity(compiled_table.arms.len());
                for arm in &compiled_table.arms {
                    self.restore_regs(&saved);
                    arm_pcs.push(self.pc()?);
                    self.begin_basic_block()?;
                    let arm_res = self.lower_block(&arm.body)?;
                    self.emit_conform_into(
                        arm_res,
                        (dst_bank, dst),
                        &binding.ty,
                        id,
                        binding.proven_elidable,
                        skip,
                    )?;
                    let jmp_idx = self.emit(
                        Instr {
                            op: OP_JUMP,
                            flags: 0,
                            dst: 0,
                            a: 0,
                            b: 0,
                        },
                        id,
                        0,
                        0,
                    )?;
                    end_jumps.push(jmp_idx);
                    self.end_basic_block();
                }
                let merge_pc = self.pc()?;
                if let Some(plan) = self.match_plans.get_mut(usize::from(plan_idx)) {
                    plan.arm_pcs = arm_pcs;
                }
                for jmp_idx in end_jumps {
                    if let Some(instr) = self.instrs.get_mut(jmp_idx) {
                        instr.b = merge_pc;
                    }
                }
                self.restore_regs(&saved);
                self.begin_basic_block()?;
                self.set_slot_reg(binding.slot, (dst_bank, dst))?;
            }
            CompiledOp::DateAddMonths { .. }
            | CompiledOp::IntervalsOverlap { .. }
            | CompiledOp::DaysBetween { .. }
            | CompiledOp::SecondsBetween { .. }
            | CompiledOp::AddDays { .. }
            | CompiledOp::AddSeconds { .. }
            | CompiledOp::ResolveLocalTimestamp { .. }
            | CompiledOp::List { .. }
            | CompiledOp::ListConcat { .. }
            | CompiledOp::Tokens { .. }
            | CompiledOp::Tally { .. }
            | CompiledOp::ListQuery { .. }
            | CompiledOp::Fold { .. }
            | CompiledOp::AgreeBy { .. }
            | CompiledOp::ReadSetting { .. } => return None,
        }
        Some(())
    }

    fn ensure_dec_reg(&mut self, src: (RegBank, u16), id: ValueId) -> Option<u16> {
        match src.0 {
            RegBank::Dec => Some(src.1),
            RegBank::Int => {
                let dst = self.alloc_reg(RegBank::Dec)?;
                self.emit(
                    Instr {
                        op: OP_I64_TO_DEC,
                        flags: 0,
                        dst,
                        a: src.1,
                        b: 0,
                    },
                    id,
                    0,
                    0,
                )?;
                Some(dst)
            }
            RegBank::Bool | RegBank::Val => None,
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "typed lowering of Bool, Int, Dec, mixed Int/Dec, and generic binary ops"
    )]
    fn lower_bin(
        &mut self,
        binding: &CompiledLet,
        fun: BinOp,
        lhs_slot: usize,
        rhs_slot: usize,
    ) -> Option<()> {
        let lhs = self.slot_reg(lhs_slot)?;
        let rhs = self.slot_reg(rhs_slot)?;
        let dst_bank = RegBank::of(&binding.ty);
        let elide_flag = if binding.proven_elidable {
            FLAG_PROVEN_ELIDABLE
        } else {
            0
        };
        let id = binding.id;
        let cost = binding.fuel_cost;

        if lhs.0 == RegBank::Bool && rhs.0 == RegBank::Bool && dst_bank == RegBank::Bool {
            let dst = self.alloc_reg(RegBank::Bool)?;
            let (op, flags) = match fun {
                BinOp::And => (OP_AND_BOOL, 0),
                BinOp::Or => (OP_OR_BOOL, 0),
                BinOp::Eq => (OP_CMP_BOOL, CMP_EQ),
                BinOp::Ne => (OP_CMP_BOOL, CMP_NE),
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
            self.emit(
                Instr {
                    op,
                    flags,
                    dst,
                    a: lhs.1,
                    b: rhs.1,
                },
                id,
                cost,
                0,
            )?;
            self.set_slot_reg(binding.slot, (RegBank::Bool, dst))?;
            return Some(());
        }

        if lhs.0 == RegBank::Int && rhs.0 == RegBank::Int {
            if let Some(cmp_flag) = cmp_flag_of(fun)
                && dst_bank == RegBank::Bool
            {
                let dst = self.alloc_reg(RegBank::Bool)?;
                self.emit(
                    Instr {
                        op: OP_CMP_I64,
                        flags: cmp_flag,
                        dst,
                        a: lhs.1,
                        b: rhs.1,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Bool, dst))?;
                return Some(());
            }
            if let Some(op) = int_arith_op(fun) {
                match &binding.ty {
                    CompiledType::Int { lo, hi } => {
                        let r_idx = self.intern_range_i64(*lo, *hi)?;
                        let dst = self.alloc_reg(RegBank::Int)?;
                        self.emit(
                            Instr {
                                op,
                                flags: elide_flag,
                                dst,
                                a: lhs.1,
                                b: rhs.1,
                            },
                            id,
                            cost,
                            u32::from(r_idx),
                        )?;
                        self.set_slot_reg(binding.slot, (RegBank::Int, dst))?;
                        return Some(());
                    }
                    CompiledType::Dec {
                        scale,
                        lo,
                        hi,
                        rounding,
                    } => {
                        let full_range = self.intern_range_i64(i64::MIN, i64::MAX)?;
                        let tmp = self.alloc_reg(RegBank::Int)?;
                        self.emit(
                            Instr {
                                op,
                                flags: 0,
                                dst: tmp,
                                a: lhs.1,
                                b: rhs.1,
                            },
                            id,
                            cost,
                            u32::from(full_range),
                        )?;
                        let d_idx = self.intern_dec_spec(DecSpec {
                            scale: *scale,
                            lo: *lo,
                            hi: *hi,
                            rounding: *rounding,
                        })?;
                        let dst = self.alloc_reg(RegBank::Dec)?;
                        self.emit(
                            Instr {
                                op: OP_CONFORM_I64_TO_DEC,
                                flags: 0,
                                dst,
                                a: tmp,
                                b: d_idx,
                            },
                            id,
                            0,
                            0,
                        )?;
                        self.set_slot_reg(binding.slot, (RegBank::Dec, dst))?;
                        return Some(());
                    }
                    CompiledType::Bool
                    | CompiledType::Currency
                    | CompiledType::Text { .. }
                    | CompiledType::Enum(_)
                    | CompiledType::Instant
                    | CompiledType::Date
                    | CompiledType::Duration
                    | CompiledType::Option(_)
                    | CompiledType::List { .. }
                    | CompiledType::Record(_)
                    | CompiledType::JsonExt => {}
                }
            }
        }

        if matches!(lhs.0, RegBank::Dec | RegBank::Int)
            && matches!(rhs.0, RegBank::Dec | RegBank::Int)
            && (lhs.0 == RegBank::Dec || rhs.0 == RegBank::Dec)
        {
            if let Some(cmp_flag) = cmp_flag_of(fun)
                && dst_bank == RegBank::Bool
            {
                let dec_lhs = self.ensure_dec_reg(lhs, id)?;
                let dec_rhs = self.ensure_dec_reg(rhs, id)?;
                let dst = self.alloc_reg(RegBank::Bool)?;
                self.emit(
                    Instr {
                        op: OP_CMP_DEC,
                        flags: cmp_flag,
                        dst,
                        a: dec_lhs,
                        b: dec_rhs,
                    },
                    id,
                    cost,
                    0,
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Bool, dst))?;
                return Some(());
            }
            if let Some(op) = dec_arith_op(fun)
                && let CompiledType::Dec {
                    scale,
                    lo,
                    hi,
                    rounding,
                } = &binding.ty
            {
                let dec_lhs = self.ensure_dec_reg(lhs, id)?;
                let dec_rhs = self.ensure_dec_reg(rhs, id)?;
                let d_idx = self.intern_dec_spec(DecSpec {
                    scale: *scale,
                    lo: *lo,
                    hi: *hi,
                    rounding: *rounding,
                })?;
                let dst = self.alloc_reg(RegBank::Dec)?;
                self.emit(
                    Instr {
                        op,
                        flags: 0,
                        dst,
                        a: dec_lhs,
                        b: dec_rhs,
                    },
                    id,
                    cost,
                    u32::from(d_idx),
                )?;
                self.set_slot_reg(binding.slot, (RegBank::Dec, dst))?;
                return Some(());
            }
        }

        self.columnar_ok = false;
        let t_idx = self.intern_type(&binding.ty)?;
        let b_idx = u16::try_from(self.bin_ops.len()).ok()?;
        self.bin_ops.push((fun, t_idx));
        let dst = self.alloc_reg(dst_bank)?;
        let aux = (u32::from(b_idx) << 16)
            | (u32::from(lhs.0.tag()) << 8)
            | (u32::from(rhs.0.tag()) << 4)
            | u32::from(dst_bank.tag());
        self.emit(
            Instr {
                op: OP_BIN_VAL,
                flags: elide_flag,
                dst,
                a: lhs.1,
                b: rhs.1,
            },
            id,
            cost,
            aux,
        )?;
        self.set_slot_reg(binding.slot, (dst_bank, dst))?;
        Some(())
    }
}

const fn cmp_flag_of(fun: BinOp) -> Option<u8> {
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
        | BinOp::Min
        | BinOp::Max
        | BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::And
        | BinOp::Or => None,
    }
}

const fn int_arith_op(fun: BinOp) -> Option<u8> {
    match fun {
        BinOp::Add => Some(OP_ADD_I64),
        BinOp::Sub => Some(OP_SUB_I64),
        BinOp::Mul => Some(OP_MUL_I64),
        BinOp::Min => Some(OP_MIN_I64),
        BinOp::Max => Some(OP_MAX_I64),
        BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge
        | BinOp::And
        | BinOp::Or => None,
    }
}

const fn dec_arith_op(fun: BinOp) -> Option<u8> {
    match fun {
        BinOp::Add => Some(OP_ADD_DEC),
        BinOp::Sub => Some(OP_SUB_DEC),
        BinOp::Mul => Some(OP_MUL_DEC),
        BinOp::Min => Some(OP_MIN_DEC),
        BinOp::Max => Some(OP_MAX_DEC),
        BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge
        | BinOp::And
        | BinOp::Or => None,
    }
}

#[inline]
pub(crate) fn eval_cmp_ord(flag: u8, ord: std::cmp::Ordering) -> bool {
    match flag {
        CMP_EQ => ord == std::cmp::Ordering::Equal,
        CMP_NE => ord != std::cmp::Ordering::Equal,
        CMP_LT => ord == std::cmp::Ordering::Less,
        CMP_LE => ord != std::cmp::Ordering::Greater,
        CMP_GT => ord == std::cmp::Ordering::Greater,
        CMP_GE => ord != std::cmp::Ordering::Less,
        _ => false,
    }
}

#[inline]
pub(crate) fn conform_dec_value(num_val: Num, spec: DecSpec) -> Result<Dec, Fault> {
    let m = if num_val.s == spec.scale {
        num_val.m
    } else {
        num::rescale(num_val.m, num_val.s, spec.scale, spec.rounding)?
    };
    if !(spec.lo..=spec.hi).contains(&m) {
        return Err(TrapKind::OutOfRange.into());
    }
    Dec::new(m, spec.scale).ok_or(Fault::Trap(TrapKind::Overflow))
}

const INLINE_BOOLS: usize = 32;
const INLINE_I64S: usize = 32;
const INLINE_DECS: usize = 16;
const INLINE_VALS: usize = 16;

pub(crate) fn run_flat(
    core: &AdmittedCore,
    compiled: &CompiledProgram,
    flat: &FlatProgram,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
    budget: u64,
    scratch: Option<&mut EvalScratch>,
) -> Result<EvalReport, ContractError> {
    let fast_fuel = core.report().cost_bound < u64::MAX && budget >= core.report().cost_bound;
    if let Some(scratch) = scratch {
        if scratch.vm_bool.len() < flat.num_bool {
            scratch.vm_bool.resize(flat.num_bool, false);
        }
        if scratch.vm_i64.len() < flat.num_i64 {
            scratch.vm_i64.resize(flat.num_i64, 0);
        }
        if scratch.vm_dec.len() < flat.num_dec {
            let zero = Dec::new(0, 0).ok_or(ContractError::Internal("dec zero"))?;
            scratch.vm_dec.resize(flat.num_dec, zero);
        }
        if scratch.slots.len() < flat.num_val {
            scratch.slots.resize_with(flat.num_val, || FrameSlot::Empty);
        }
        let report = run_flat_regs(
            compiled,
            flat,
            inputs,
            elide_mode,
            budget,
            fast_fuel,
            scratch.vm_bool.get_mut(..flat.num_bool).unwrap_or(&mut []),
            scratch.vm_i64.get_mut(..flat.num_i64).unwrap_or(&mut []),
            scratch.vm_dec.get_mut(..flat.num_dec).unwrap_or(&mut []),
            scratch.slots.get_mut(..flat.num_val).unwrap_or(&mut []),
        );
        scratch.clear_slots(flat.num_val);
        return report;
    }

    if flat.num_val == 0
        && flat.num_dec == 0
        && flat.num_bool <= INLINE_BOOLS
        && flat.num_i64 <= INLINE_I64S
    {
        let mut bools = [false; INLINE_BOOLS];
        let mut ints = [0_i64; INLINE_I64S];
        return run_flat_regs(
            compiled,
            flat,
            inputs,
            elide_mode,
            budget,
            fast_fuel,
            bools.get_mut(..flat.num_bool).unwrap_or(&mut []),
            ints.get_mut(..flat.num_i64).unwrap_or(&mut []),
            &mut [],
            &mut [],
        );
    }

    if flat.num_bool <= INLINE_BOOLS
        && flat.num_i64 <= INLINE_I64S
        && flat.num_dec <= INLINE_DECS
        && flat.num_val <= INLINE_VALS
    {
        let mut r_bool = [false; INLINE_BOOLS];
        let mut r_i64 = [0_i64; INLINE_I64S];
        let zero = Dec::new(0, 0).ok_or(ContractError::Internal("dec zero"))?;
        let mut r_dec = [zero; INLINE_DECS];
        let mut r_val: [FrameSlot; INLINE_VALS] = std::array::from_fn(|_| FrameSlot::Empty);
        return run_flat_regs(
            compiled,
            flat,
            inputs,
            elide_mode,
            budget,
            fast_fuel,
            r_bool.get_mut(..flat.num_bool).unwrap_or(&mut []),
            r_i64.get_mut(..flat.num_i64).unwrap_or(&mut []),
            r_dec.get_mut(..flat.num_dec).unwrap_or(&mut []),
            r_val.get_mut(..flat.num_val).unwrap_or(&mut []),
        );
    }

    let mut r_bool = vec![false; flat.num_bool];
    let mut r_i64 = vec![0_i64; flat.num_i64];
    let zero = Dec::new(0, 0).ok_or(ContractError::Internal("dec zero"))?;
    let mut r_dec = vec![zero; flat.num_dec];
    let mut r_val = Vec::with_capacity(flat.num_val);
    r_val.resize_with(flat.num_val, || FrameSlot::Empty);
    run_flat_regs(
        compiled,
        flat,
        inputs,
        elide_mode,
        budget,
        fast_fuel,
        &mut r_bool,
        &mut r_i64,
        &mut r_dec,
        &mut r_val,
    )
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "flat register VM dispatch loop keeps all register banks in local registers"
)]
fn run_flat_regs(
    compiled: &CompiledProgram,
    flat: &FlatProgram,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
    budget: u64,
    fast_fuel: bool,
    r_bool: &mut [bool],
    r_i64: &mut [i64],
    r_dec: &mut [Dec],
    r_val: &mut [FrameSlot],
) -> Result<EvalReport, ContractError> {
    let mut pc: usize = 0;
    let mut fuel = crate::fuel::TurnFuel::new(budget);
    let mut block_start_fuel: u64 = 0;
    let mut executed = ExecutedMask::default();

    let trap_fuel = |pc: usize, block_start: u64, cur_fuel: u64| -> u64 {
        if fast_fuel {
            let cum = flat.meta.get(pc).map_or(0, |m| m.block_cum_fuel);
            block_start.saturating_add(cum)
        } else {
            cur_fuel
        }
    };

    let trap_report = |pc: usize,
                       block_start: u64,
                       cur_fuel: u64,
                       kind: TrapKind,
                       executed: ExecutedMask|
     -> Result<EvalReport, ContractError> {
        let at = flat
            .meta
            .get(pc)
            .map_or_else(|| ValueId::from_raw(0), |m| m.id);
        Ok(EvalReport {
            exit: EvalExit::Trap(TrapSite { at, kind }),
            executed_reads: executed.into_footprint(compiled),
            fuel_used: trap_fuel(pc, block_start, cur_fuel),
        })
    };

    let finish_stop = |pc: usize,
                       block_start: u64,
                       cur_fuel: u64,
                       stop: Stop,
                       executed: ExecutedMask|
     -> Result<EvalReport, ContractError> {
        match stop {
            Stop::Trap(site) => Ok(EvalReport {
                exit: EvalExit::Trap(site),
                executed_reads: executed.into_footprint(compiled),
                fuel_used: trap_fuel(pc, block_start, cur_fuel),
            }),
            Stop::Fuel(used) => Ok(EvalReport {
                exit: EvalExit::OutOfFuel,
                executed_reads: executed.into_footprint(compiled),
                fuel_used: used,
            }),
            Stop::Internal(why) => Err(ContractError::Internal(why)),
        }
    };

    let read_val_slot = |slot: &FrameSlot| -> Option<Value> {
        match slot {
            FrameSlot::Empty | FrameSlot::FoldBorrow(_) => None,
            FrameSlot::Const(idx) => compiled.consts.get(usize::try_from(*idx).ok()?).cloned(),
            FrameSlot::Param(idx) => inputs.params.get(usize::try_from(*idx).ok()?).cloned(),
            FrameSlot::Read(idx) => inputs
                .dense_reads
                .get(usize::try_from(*idx).ok()?)
                .and_then(Option::as_ref)
                .cloned(),
            FrameSlot::Owned(v) | FrameSlot::OwnedList { value: v, .. } => Some(v.clone()),
            FrameSlot::TupleRecord { schema, values } => {
                materialize_tuple_record(compiled, *schema, values.clone())
            }
        }
    };

    let read_any_val = |bank: RegBank,
                        reg: u16,
                        r_bool: &[bool],
                        r_i64: &[i64],
                        r_dec: &[Dec],
                        r_val: &[FrameSlot]|
     -> Option<Value> {
        let idx = usize::from(reg);
        match bank {
            RegBank::Bool => r_bool.get(idx).copied().map(Value::Bool),
            RegBank::Int => r_i64.get(idx).copied().map(Value::Int),
            RegBank::Dec => r_dec.get(idx).copied().map(Value::Dec),
            RegBank::Val => r_val.get(idx).and_then(read_val_slot),
        }
    };

    let write_any_val = |bank: RegBank,
                         reg: u16,
                         value: Value,
                         r_bool: &mut [bool],
                         r_i64: &mut [i64],
                         r_dec: &mut [Dec],
                         r_val: &mut [FrameSlot]|
     -> Result<(), ContractError> {
        let idx = usize::from(reg);
        match (bank, value) {
            (RegBank::Bool, Value::Bool(b)) => {
                *r_bool
                    .get_mut(idx)
                    .ok_or(ContractError::Internal("bool reg"))? = b;
            }
            (RegBank::Int, Value::Int(n)) => {
                *r_i64
                    .get_mut(idx)
                    .ok_or(ContractError::Internal("i64 reg"))? = n;
            }
            (RegBank::Dec, Value::Dec(d)) => {
                *r_dec
                    .get_mut(idx)
                    .ok_or(ContractError::Internal("dec reg"))? = d;
            }
            (RegBank::Val, v) => {
                *r_val
                    .get_mut(idx)
                    .ok_or(ContractError::Internal("val reg"))? = FrameSlot::Owned(v);
            }
            _ => return Err(ContractError::Internal("value shape")),
        }
        Ok(())
    };

    loop {
        let instr = *flat
            .instrs
            .get(pc)
            .ok_or(ContractError::Internal("vm pc out of bounds"))?;
        if !fast_fuel {
            let cost = flat.meta.get(pc).map_or(0, |m| m.fuel_cost);
            if cost > 0
                && let Err(exhausted) = fuel.charge(cost)
            {
                return Ok(EvalReport {
                    exit: EvalExit::OutOfFuel,
                    executed_reads: executed.into_footprint(compiled),
                    fuel_used: exhausted.used,
                });
            }
        }

        match instr.op {
            OP_BLOCK_FUEL => {
                if fast_fuel {
                    block_start_fuel = fuel.spent();
                    let bf = flat
                        .block_fuels
                        .get(usize::from(instr.a))
                        .copied()
                        .unwrap_or(0);
                    fuel.burn(bf);
                }
            }
            OP_HALT => {
                let bank = RegBank::from_tag(instr.flags);
                let val = read_any_val(bank, instr.dst, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                return Ok(EvalReport {
                    exit: EvalExit::Value(val),
                    executed_reads: executed.into_footprint(compiled),
                    fuel_used: fuel.spent(),
                });
            }
            OP_JUMP => {
                pc = usize::from(instr.b);
                continue;
            }
            OP_JUMP_IF_FALSE => {
                let cond = *r_bool
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("bool reg"))?;
                if !cond {
                    pc = usize::from(instr.b);
                    continue;
                }
            }
            OP_CONST_BOOL => {
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = instr.a != 0;
            }
            OP_CONST_I64 => {
                let val = *flat
                    .consts_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("const i64"))?;
                *r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))? = val;
            }
            OP_CONST_DEC => {
                let val = *flat
                    .consts_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("const dec"))?;
                *r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))? = val;
            }
            OP_CONST_VAL => {
                *r_val
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("val reg"))? =
                    FrameSlot::Const(u32::from(instr.a));
            }
            OP_PARAM => {
                let bank = RegBank::from_tag(instr.flags >> 4);
                let skip = (instr.flags & FLAG_SKIP_CONFORM) != 0;
                let param = inputs
                    .params
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("param"))?;
                if skip {
                    match (bank, param) {
                        (RegBank::Bool, Value::Bool(b)) => {
                            *r_bool
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("bool reg"))? = *b;
                        }
                        (RegBank::Int, Value::Int(n)) => {
                            *r_i64
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("i64 reg"))? = *n;
                        }
                        (RegBank::Dec, Value::Dec(d)) => {
                            *r_dec
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("dec reg"))? = *d;
                        }
                        (RegBank::Val, _) => {
                            *r_val
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("val reg"))? =
                                FrameSlot::Param(u32::from(instr.a));
                        }
                        _ => return Err(ContractError::Internal("value shape")),
                    }
                } else {
                    let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                    let elided =
                        elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                    if elided && let (RegBank::Int, Value::Int(n)) = (bank, param) {
                        *r_i64
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("i64 reg"))? = *n;
                    } else {
                        let ty = flat
                            .types
                            .get(usize::from(instr.b))
                            .ok_or(ContractError::Internal("type"))?;
                        match conform(param.clone(), ty) {
                            Ok(conformed) => {
                                write_any_val(
                                    bank, instr.dst, conformed, r_bool, r_i64, r_dec, r_val,
                                )?;
                            }
                            Err(Fault::Trap(kind)) => {
                                return trap_report(
                                    pc,
                                    block_start_fuel,
                                    fuel.spent(),
                                    kind,
                                    executed,
                                );
                            }
                            Err(Fault::Shape) => {
                                return Err(ContractError::Internal("value shape"));
                            }
                        }
                    }
                }
            }
            OP_READ => {
                let read_id = usize::from(instr.a);
                executed.mark_read(read_id);
                let bank = RegBank::from_tag(instr.flags >> 4);
                let optional = (instr.flags & FLAG_OPTIONAL) != 0;
                let found = inputs.dense_reads.get(read_id).and_then(Option::as_ref);
                match (found, optional) {
                    (Some(val), true) => {
                        *r_val
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("val reg"))? =
                            FrameSlot::Owned(Value::Some(Box::new(val.clone())));
                    }
                    (None, true) => {
                        *r_val
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("val reg"))? =
                            FrameSlot::Owned(Value::None);
                    }
                    (Some(val), false) => match (bank, val) {
                        (RegBank::Bool, Value::Bool(b)) => {
                            *r_bool
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("bool reg"))? = *b;
                        }
                        (RegBank::Int, Value::Int(n)) => {
                            *r_i64
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("i64 reg"))? = *n;
                        }
                        (RegBank::Dec, Value::Dec(d)) => {
                            *r_dec
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("dec reg"))? = *d;
                        }
                        (RegBank::Val, _) => {
                            *r_val
                                .get_mut(usize::from(instr.dst))
                                .ok_or(ContractError::Internal("val reg"))? =
                                FrameSlot::Read(u32::from(instr.a));
                        }
                        _ => return Err(ContractError::Internal("value shape")),
                    },
                    (None, false) => return Err(ContractError::Internal("missing read")),
                }
            }
            OP_EXISTS => {
                let read_id = usize::from(instr.a);
                executed.mark_exists(read_id);
                let present = inputs.dense_reads.get(read_id).is_some_and(Option::is_some);
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = present;
            }
            OP_MOV_BOOL => {
                let v = *r_bool
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = v;
            }
            OP_MOV_I64 => {
                let v = *r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                *r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))? = v;
            }
            OP_MOV_DEC => {
                let v = *r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                *r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))? = v;
            }
            OP_MOV_VAL => {
                if instr.dst != instr.a {
                    let copied = match r_val
                        .get(usize::from(instr.a))
                        .ok_or(ContractError::Internal("val reg"))?
                    {
                        FrameSlot::Const(idx) => FrameSlot::Const(*idx),
                        FrameSlot::Param(idx) => FrameSlot::Param(*idx),
                        FrameSlot::Read(idx) => FrameSlot::Read(*idx),
                        FrameSlot::Owned(v) | FrameSlot::OwnedList { value: v, .. } => {
                            FrameSlot::Owned(v.clone())
                        }
                        FrameSlot::TupleRecord { schema, values } => FrameSlot::TupleRecord {
                            schema: *schema,
                            values: values.clone(),
                        },
                        FrameSlot::Empty | FrameSlot::FoldBorrow(_) => {
                            return Err(ContractError::Internal("unbound value"));
                        }
                    };
                    *r_val
                        .get_mut(usize::from(instr.dst))
                        .ok_or(ContractError::Internal("val reg"))? = copied;
                }
            }
            OP_I64_TO_DEC => {
                let n = *r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let d = Dec::new(i128::from(n), 0).ok_or(ContractError::Internal("dec"))?;
                *r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))? = d;
            }
            OP_CONFORM_I64 => {
                let v = *r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if !elided {
                    let &(lo, hi) = flat
                        .ranges_i64
                        .get(usize::from(instr.b))
                        .ok_or(ContractError::Internal("range"))?;
                    if !(lo..=hi).contains(&v) {
                        return trap_report(
                            pc,
                            block_start_fuel,
                            fuel.spent(),
                            TrapKind::OutOfRange,
                            executed,
                        );
                    }
                }
                *r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))? = v;
            }
            OP_CONFORM_DEC => {
                let d = *r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let spec = *flat
                    .dec_specs
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec spec"))?;
                match conform_dec_value(d.num(), spec) {
                    Ok(out) => {
                        *r_dec
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("dec reg"))? = out;
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                }
            }
            OP_CONFORM_I64_TO_DEC => {
                let n = *r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let spec = *flat
                    .dec_specs
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec spec"))?;
                match conform_dec_value(
                    Num {
                        m: i128::from(n),
                        s: 0,
                    },
                    spec,
                ) {
                    Ok(out) => {
                        *r_dec
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("dec reg"))? = out;
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                }
            }
            OP_CONFORM_VAL => {
                let src_bank = RegBank::from_tag(instr.flags >> 4);
                let dst_bank = RegBank::from_tag((instr.flags >> 2) & 0x3);
                let raw = read_any_val(src_bank, instr.a, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if elided && matches!(raw, Value::Int(_)) && dst_bank == RegBank::Int {
                    write_any_val(dst_bank, instr.dst, raw, r_bool, r_i64, r_dec, r_val)?;
                } else {
                    let ty = flat
                        .types
                        .get(usize::from(instr.b))
                        .ok_or(ContractError::Internal("type"))?;
                    match conform(raw, ty) {
                        Ok(out) => {
                            write_any_val(dst_bank, instr.dst, out, r_bool, r_i64, r_dec, r_val)?;
                        }
                        Err(Fault::Trap(kind)) => {
                            return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                        }
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                }
            }
            OP_NOT_BOOL => {
                let v = *r_bool
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = !v;
            }
            OP_AND_BOOL => {
                let a = *r_bool
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("bool reg"))?;
                let b = *r_bool
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = a && b;
            }
            OP_OR_BOOL => {
                let a = *r_bool
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("bool reg"))?;
                let b = *r_bool
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = a || b;
            }
            OP_CMP_BOOL => {
                let a = *r_bool
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("bool reg"))?;
                let b = *r_bool
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = if instr.flags == CMP_EQ {
                    a == b
                } else {
                    a != b
                };
            }
            OP_NEG_I64 | OP_ABS_I64 => {
                let a = *r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let out = if instr.op == OP_NEG_I64 {
                    a.checked_neg()
                } else {
                    a.checked_abs()
                };
                let Some(val) = out else {
                    return trap_report(
                        pc,
                        block_start_fuel,
                        fuel.spent(),
                        TrapKind::Overflow,
                        executed,
                    );
                };
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if !elided {
                    let &(lo, hi) = flat
                        .ranges_i64
                        .get(usize::from(instr.b))
                        .ok_or(ContractError::Internal("range"))?;
                    if !(lo..=hi).contains(&val) {
                        return trap_report(
                            pc,
                            block_start_fuel,
                            fuel.spent(),
                            TrapKind::OutOfRange,
                            executed,
                        );
                    }
                }
                *r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))? = val;
            }
            OP_ADD_I64 | OP_SUB_I64 | OP_MUL_I64 | OP_MIN_I64 | OP_MAX_I64 => {
                let a = *r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let b = *r_i64
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let out = match instr.op {
                    OP_ADD_I64 => a.checked_add(b),
                    OP_SUB_I64 => a.checked_sub(b),
                    OP_MUL_I64 => a.checked_mul(b),
                    OP_MIN_I64 => Some(a.min(b)),
                    _ => Some(a.max(b)),
                };
                let Some(val) = out else {
                    return trap_report(
                        pc,
                        block_start_fuel,
                        fuel.spent(),
                        TrapKind::Overflow,
                        executed,
                    );
                };
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if !elided {
                    let r_idx = usize::try_from(meta.aux).unwrap_or(usize::MAX);
                    let &(lo, hi) = flat
                        .ranges_i64
                        .get(r_idx)
                        .ok_or(ContractError::Internal("range"))?;
                    if !(lo..=hi).contains(&val) {
                        return trap_report(
                            pc,
                            block_start_fuel,
                            fuel.spent(),
                            TrapKind::OutOfRange,
                            executed,
                        );
                    }
                }
                *r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))? = val;
            }
            OP_CMP_I64 => {
                let a = *r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let b = *r_i64
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? =
                    eval_cmp_ord(instr.flags, a.cmp(&b));
            }
            OP_NEG_DEC | OP_ABS_DEC => {
                let d = *r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let m = if instr.op == OP_NEG_DEC {
                    0_i128.saturating_sub(d.mantissa())
                } else {
                    d.mantissa().saturating_abs()
                };
                let spec = *flat
                    .dec_specs
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec spec"))?;
                match conform_dec_value(Num { m, s: d.scale() }, spec) {
                    Ok(out) => {
                        *r_dec
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("dec reg"))? = out;
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                }
            }
            OP_ADD_DEC | OP_SUB_DEC | OP_MUL_DEC | OP_MIN_DEC | OP_MAX_DEC => {
                let a = *r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let b = *r_dec
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let op = match instr.op {
                    OP_ADD_DEC => Arith::Add,
                    OP_SUB_DEC => Arith::Sub,
                    OP_MUL_DEC => Arith::Mul,
                    OP_MIN_DEC => Arith::Min,
                    _ => Arith::Max,
                };
                let raw = match num::arith(op, a.num(), b.num()) {
                    Ok(n) => n,
                    Err(kind) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                };
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let d_idx = usize::try_from(meta.aux).unwrap_or(usize::MAX);
                let spec = *flat
                    .dec_specs
                    .get(d_idx)
                    .ok_or(ContractError::Internal("dec spec"))?;
                match conform_dec_value(raw, spec) {
                    Ok(out) => {
                        *r_dec
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("dec reg"))? = out;
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                }
            }
            OP_CMP_DEC => {
                let a = *r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let b = *r_dec
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let ord =
                    num::compare(a.num(), b.num()).ok_or(ContractError::Internal("dec compare"))?;
                *r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))? = eval_cmp_ord(instr.flags, ord);
            }
            OP_DIV_DEC => {
                let a = *r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let b = *r_dec
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let div_spec = *flat
                    .div_specs
                    .get(usize::try_from(meta.aux).unwrap_or(usize::MAX))
                    .ok_or(ContractError::Internal("div spec"))?;
                let dec_spec = *flat
                    .dec_specs
                    .get(usize::from(div_spec.dec_spec_idx))
                    .ok_or(ContractError::Internal("dec spec"))?;
                let q = match num::div(a.num(), b.num(), div_spec.scale, div_spec.rounding) {
                    Ok(m) => m,
                    Err(kind) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                };
                match conform_dec_value(
                    Num {
                        m: q,
                        s: div_spec.scale,
                    },
                    dec_spec,
                ) {
                    Ok(out) => {
                        *r_dec
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("dec reg"))? = out;
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                }
            }
            OP_SCALED_BIN => {
                let a = *r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let b = *r_dec
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let spec_idx = usize::try_from(meta.aux >> 16).unwrap_or(usize::MAX);
                let dec_idx = usize::try_from(meta.aux & 0xFFFF).unwrap_or(usize::MAX);
                let spec = *flat
                    .scaled_specs
                    .get(spec_idx)
                    .ok_or(ContractError::Internal("scaled spec"))?;
                let dec_spec = *flat
                    .dec_specs
                    .get(dec_idx)
                    .ok_or(ContractError::Internal("dec spec"))?;
                if spec.scale > crate::scaled::MAX_SCALED_SCALE {
                    return Err(ContractError::Internal("scaled binary scale"));
                }
                let raw = match crate::scaled::binary(spec.fun, a, b, spec.scale, spec.rounding) {
                    Ok(d) => d,
                    Err(refusal) => {
                        return finish_stop(
                            pc,
                            block_start_fuel,
                            fuel.spent(),
                            scaled_refusal(meta.id, refusal),
                            executed,
                        );
                    }
                };
                match conform_dec_value(raw.num(), dec_spec) {
                    Ok(out) => {
                        *r_dec
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("dec reg"))? = out;
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                }
            }
            OP_UN_VAL => {
                let src_bank = RegBank::from_tag(instr.flags >> 4);
                let dst_bank = RegBank::from_tag((instr.flags >> 2) & 0x3);
                let fun = *flat
                    .un_ops
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("un op"))?;
                let arg = read_any_val(src_bank, instr.a, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                let raw = match ops::unary_value(fun, &arg) {
                    Ok(v) => v,
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                };
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if elided && matches!(raw, Value::Int(_)) && dst_bank == RegBank::Int {
                    write_any_val(dst_bank, instr.dst, raw, r_bool, r_i64, r_dec, r_val)?;
                } else {
                    let ty = flat
                        .types
                        .get(usize::try_from(meta.aux).unwrap_or(usize::MAX))
                        .ok_or(ContractError::Internal("type"))?;
                    match conform(raw, ty) {
                        Ok(out) => {
                            write_any_val(dst_bank, instr.dst, out, r_bool, r_i64, r_dec, r_val)?;
                        }
                        Err(Fault::Trap(kind)) => {
                            return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                        }
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                }
            }
            OP_BIN_VAL => {
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let b_idx = usize::try_from(meta.aux >> 16).unwrap_or(usize::MAX);
                let lhs_bank = RegBank::from_tag(u8::try_from((meta.aux >> 8) & 0xF).unwrap_or(3));
                let rhs_bank = RegBank::from_tag(u8::try_from((meta.aux >> 4) & 0xF).unwrap_or(3));
                let dst_bank = RegBank::from_tag(u8::try_from(meta.aux & 0xF).unwrap_or(3));
                let &(fun, t_idx) = flat
                    .bin_ops
                    .get(b_idx)
                    .ok_or(ContractError::Internal("bin op"))?;
                let ty = flat
                    .types
                    .get(usize::from(t_idx))
                    .ok_or(ContractError::Internal("type"))?;
                let lhs = read_any_val(lhs_bank, instr.a, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                let rhs = read_any_val(rhs_bank, instr.b, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                let raw = match ops::binary_value(fun, &lhs, &rhs, ty) {
                    Ok(v) => v,
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                };
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if elided && matches!(raw, Value::Int(_)) && dst_bank == RegBank::Int {
                    write_any_val(dst_bank, instr.dst, raw, r_bool, r_i64, r_dec, r_val)?;
                } else {
                    match conform(raw, ty) {
                        Ok(out) => {
                            write_any_val(dst_bank, instr.dst, out, r_bool, r_i64, r_dec, r_val)?;
                        }
                        Err(Fault::Trap(kind)) => {
                            return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                        }
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                }
            }
            OP_STARTS_WITH => {
                let text = read_any_val(RegBank::Val, instr.a, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                let prefix = read_any_val(RegBank::Val, instr.b, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                match ops::eval_starts_with((&text, &prefix)) {
                    Ok(Value::Bool(b)) => {
                        *r_bool
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("bool reg"))? = b;
                    }
                    Ok(_) | Err(Fault::Shape) => {
                        return Err(ContractError::Internal("value shape"));
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                }
            }
            OP_TAKE => {
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let text = read_any_val(RegBank::Val, instr.a, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                let ty = flat
                    .types
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("type"))?;
                let raw = match ops::eval_take(&text, meta.aux) {
                    Ok(v) => v,
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                };
                match conform(raw, ty) {
                    Ok(out) => {
                        *r_val
                            .get_mut(usize::from(instr.dst))
                            .ok_or(ContractError::Internal("val reg"))? = FrameSlot::Owned(out);
                    }
                    Err(Fault::Trap(kind)) => {
                        return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                    }
                    Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                }
            }
            OP_UNWRAP => {
                let dst_bank = RegBank::from_tag(instr.flags >> 4);
                let val = read_any_val(RegBank::Val, instr.a, r_bool, r_i64, r_dec, r_val)
                    .ok_or(ContractError::Internal("unbound value"))?;
                let inner = match val {
                    Value::Some(inner) => *inner,
                    Value::None => {
                        return trap_report(
                            pc,
                            block_start_fuel,
                            fuel.spent(),
                            TrapKind::UnwrapNone,
                            executed,
                        );
                    }
                    Value::Bool(_)
                    | Value::Int(_)
                    | Value::Dec(_)
                    | Value::Text(_)
                    | Value::Date(_)
                    | Value::Instant(_)
                    | Value::Duration(_)
                    | Value::List(_)
                    | Value::Record(_)
                    | Value::Json(_) => return Err(ContractError::Internal("unwrap")),
                };
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if elided && matches!(inner, Value::Int(_)) && dst_bank == RegBank::Int {
                    write_any_val(dst_bank, instr.dst, inner, r_bool, r_i64, r_dec, r_val)?;
                } else {
                    let ty = flat
                        .types
                        .get(usize::from(instr.b))
                        .ok_or(ContractError::Internal("type"))?;
                    match conform(inner, ty) {
                        Ok(out) => {
                            write_any_val(dst_bank, instr.dst, out, r_bool, r_i64, r_dec, r_val)?;
                        }
                        Err(Fault::Trap(kind)) => {
                            return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                        }
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                }
            }
            OP_RECORD_MAKE => {
                let plan = flat
                    .record_plans
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("record plan"))?;
                let mut values = Vec::with_capacity(plan.fields.len());
                for &(bank, reg, ty_idx) in &plan.fields {
                    let raw = read_any_val(bank, reg, r_bool, r_i64, r_dec, r_val)
                        .ok_or(ContractError::Internal("unbound value"))?;
                    let val = if let Some(ti) = ty_idx {
                        let ty = flat
                            .types
                            .get(usize::from(ti))
                            .ok_or(ContractError::Internal("type"))?;
                        match conform(raw, ty) {
                            Ok(out) => out,
                            Err(Fault::Trap(kind)) => {
                                return trap_report(
                                    pc,
                                    block_start_fuel,
                                    fuel.spent(),
                                    kind,
                                    executed,
                                );
                            }
                            Err(Fault::Shape) => {
                                return Err(ContractError::Internal("value shape"));
                            }
                        }
                    } else {
                        raw
                    };
                    values.push(val);
                }
                *r_val
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("val reg"))? = FrameSlot::TupleRecord {
                    schema: plan.schema_id,
                    values,
                };
            }
            OP_RECORD_GET => {
                let plan = flat
                    .field_plans
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("field plan"))?;
                let field_val = match r_val
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("val reg"))?
                {
                    FrameSlot::TupleRecord { values, .. } => plan
                        .field_idx
                        .and_then(|idx| values.get(idx))
                        .cloned()
                        .ok_or(ContractError::Internal("field"))?,
                    slot @ (FrameSlot::Empty
                    | FrameSlot::Const(_)
                    | FrameSlot::Param(_)
                    | FrameSlot::Read(_)
                    | FrameSlot::FoldBorrow(_)
                    | FrameSlot::Owned(_)
                    | FrameSlot::OwnedList { .. }) => {
                        let rec = read_val_slot(slot).ok_or(ContractError::Internal("field"))?;
                        let Value::Record(map) = rec else {
                            return Err(ContractError::Internal("field"));
                        };
                        map.get(&plan.field)
                            .cloned()
                            .ok_or(ContractError::Internal("field"))?
                    }
                };
                let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                if elided && matches!(field_val, Value::Int(_)) && plan.dst_bank == RegBank::Int {
                    write_any_val(
                        plan.dst_bank,
                        instr.dst,
                        field_val,
                        r_bool,
                        r_i64,
                        r_dec,
                        r_val,
                    )?;
                } else {
                    let ty = flat
                        .types
                        .get(usize::try_from(meta.aux).unwrap_or(usize::MAX))
                        .ok_or(ContractError::Internal("type"))?;
                    match conform(field_val, ty) {
                        Ok(out) => {
                            write_any_val(
                                plan.dst_bank,
                                instr.dst,
                                out,
                                r_bool,
                                r_i64,
                                r_dec,
                                r_val,
                            )?;
                        }
                        Err(Fault::Trap(kind)) => {
                            return trap_report(pc, block_start_fuel, fuel.spent(), kind, executed);
                        }
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                }
            }
            OP_MATCH_SCALAR => {
                let plan = flat
                    .match_plans
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("match plan"))?;
                let table = compiled
                    .tables
                    .get(plan.table_idx)
                    .ok_or(ContractError::Internal("table"))?;
                let dispatch = table
                    .fast_dispatch
                    .as_ref()
                    .ok_or(ContractError::Internal("scalar dispatch"))?;
                let &(s_bank, s_reg) = plan
                    .scrutinees
                    .first()
                    .ok_or(ContractError::Internal("scrutinee"))?;
                let matched = match dispatch {
                    ScalarDispatch::Bool(arms) => {
                        if s_bank != RegBank::Bool {
                            return Err(ContractError::Internal("value shape"));
                        }
                        let cond_val = *r_bool
                            .get(usize::from(s_reg))
                            .ok_or(ContractError::Internal("bool reg"))?;
                        arms.get(usize::from(cond_val)).copied().flatten()
                    }
                    ScalarDispatch::Int { lo, hi, ends, arms } => {
                        if s_bank != RegBank::Int {
                            return Err(ContractError::Internal("value shape"));
                        }
                        let n = *r_i64
                            .get(usize::from(s_reg))
                            .ok_or(ContractError::Internal("i64 reg"))?;
                        if !(*lo..=*hi).contains(&n) {
                            return trap_report(
                                pc,
                                block_start_fuel,
                                fuel.spent(),
                                TrapKind::OutOfRange,
                                executed,
                            );
                        }
                        let idx = ends.partition_point(|end| *end < n);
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
                        let number = match s_bank {
                            RegBank::Dec => r_dec
                                .get(usize::from(s_reg))
                                .ok_or(ContractError::Internal("dec reg"))?
                                .num(),
                            RegBank::Int => Num {
                                m: i128::from(
                                    *r_i64
                                        .get(usize::from(s_reg))
                                        .ok_or(ContractError::Internal("i64 reg"))?,
                                ),
                                s: 0,
                            },
                            RegBank::Bool | RegBank::Val => {
                                return Err(ContractError::Internal("value shape"));
                            }
                        };
                        let m = if number.s == *scale {
                            number.m
                        } else {
                            match num::rescale(number.m, number.s, *scale, *rounding) {
                                Ok(m) => m,
                                Err(kind) => {
                                    return trap_report(
                                        pc,
                                        block_start_fuel,
                                        fuel.spent(),
                                        kind,
                                        executed,
                                    );
                                }
                            }
                        };
                        if !(*lo..=*hi).contains(&m) {
                            return trap_report(
                                pc,
                                block_start_fuel,
                                fuel.spent(),
                                TrapKind::OutOfRange,
                                executed,
                            );
                        }
                        if Dec::new(m, *scale).is_none() {
                            return trap_report(
                                pc,
                                block_start_fuel,
                                fuel.spent(),
                                TrapKind::Overflow,
                                executed,
                            );
                        }
                        let idx = ends.partition_point(|end| *end < m);
                        arms.get(idx).copied().flatten()
                    }
                    ScalarDispatch::Text { lits, wild } => {
                        let val = read_any_val(s_bank, s_reg, r_bool, r_i64, r_dec, r_val)
                            .ok_or(ContractError::Internal("unbound value"))?;
                        let Value::Text(text) = val else {
                            return Err(ContractError::Internal("value shape"));
                        };
                        match table.columns.first() {
                            Some(CompiledType::Enum(values)) => {
                                if !values.contains(&text) {
                                    return trap_report(
                                        pc,
                                        block_start_fuel,
                                        fuel.spent(),
                                        TrapKind::OutOfRange,
                                        executed,
                                    );
                                }
                            }
                            Some(CompiledType::Text { byte_cap }) => {
                                if !check_text_limits(&text, *byte_cap) {
                                    return trap_report(
                                        pc,
                                        block_start_fuel,
                                        fuel.spent(),
                                        TrapKind::TextTooLong,
                                        executed,
                                    );
                                }
                            }
                            _ => return Err(ContractError::Internal("value shape")),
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
                if let Err(fuel_used) = charge_match_steps(&mut fuel, fast_fuel, steps, table.width)
                {
                    return Ok(EvalReport {
                        exit: EvalExit::OutOfFuel,
                        executed_reads: executed.into_footprint(compiled),
                        fuel_used,
                    });
                }
                let Some(arm_idx) = matched else {
                    let at = flat
                        .meta
                        .get(pc)
                        .map_or_else(|| ValueId::from_raw(0), |m| m.id);
                    return Ok(EvalReport {
                        exit: EvalExit::Trap(TrapSite {
                            at,
                            kind: TrapKind::OutOfRange,
                        }),
                        executed_reads: executed.into_footprint(compiled),
                        fuel_used: fuel.spent(),
                    });
                };
                pc = usize::from(
                    *plan
                        .arm_pcs
                        .get(arm_idx)
                        .ok_or(ContractError::Internal("arm pc"))?,
                );
                continue;
            }
            OP_MATCH_DAG => {
                let plan = flat
                    .match_plans
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("match plan"))?;
                let table = compiled
                    .tables
                    .get(plan.table_idx)
                    .ok_or(ContractError::Internal("table"))?;
                let dag = table
                    .dag
                    .as_ref()
                    .ok_or(ContractError::Internal("match dag"))?;
                let at = flat
                    .meta
                    .get(pc)
                    .map_or_else(|| ValueId::from_raw(0), |m| m.id);
                let mut owned_scruts = Vec::with_capacity(plan.scrutinees.len());
                for &(bank, reg) in &plan.scrutinees {
                    let val = read_any_val(bank, reg, r_bool, r_i64, r_dec, r_val)
                        .ok_or(ContractError::Internal("unbound value"))?;
                    owned_scruts.push(val);
                }
                let refs: Vec<&Value> = owned_scruts.iter().collect();
                let mut cursor = match atomize_scrutinees_for_dag(&refs, &table.columns, dag, at) {
                    Ok(c) => c,
                    Err(stop) => {
                        return finish_stop(pc, block_start_fuel, fuel.spent(), stop, executed);
                    }
                };
                let step = step_match(&mut cursor, None)
                    .map_err(|_err| ContractError::Internal("match dag step"))?;
                let matched = match step {
                    EvalStep::Selected(arm_id) => {
                        Some(usize::try_from(arm_id.raw()).unwrap_or(usize::MAX))
                    }
                    EvalStep::NoMatch => None,
                    EvalStep::Guard(_) => return Err(ContractError::Internal("unexpected guard")),
                };
                let arm_count = u64::try_from(table.arms.len()).unwrap_or(u64::MAX);
                let steps = matched.map_or(arm_count, |idx| {
                    u64::try_from(idx).unwrap_or(u64::MAX).saturating_add(1)
                });
                if let Err(fuel_used) = charge_match_steps(&mut fuel, fast_fuel, steps, table.width)
                {
                    return Ok(EvalReport {
                        exit: EvalExit::OutOfFuel,
                        executed_reads: executed.into_footprint(compiled),
                        fuel_used,
                    });
                }
                let Some(arm_idx) = matched else {
                    return Ok(EvalReport {
                        exit: EvalExit::Trap(TrapSite {
                            at,
                            kind: TrapKind::OutOfRange,
                        }),
                        executed_reads: executed.into_footprint(compiled),
                        fuel_used: fuel.spent(),
                    });
                };
                pc = usize::from(
                    *plan
                        .arm_pcs
                        .get(arm_idx)
                        .ok_or(ContractError::Internal("arm pc"))?,
                );
                continue;
            }
            _ => return Err(ContractError::Internal("unknown vm opcode")),
        }

        pc = pc.saturating_add(1);
    }
}

#[inline]
fn charge_match_steps(
    fuel: &mut crate::fuel::TurnFuel,
    fast_fuel: bool,
    steps: u64,
    width: u64,
) -> Result<(), u64> {
    if steps == 0 {
        return Ok(());
    }
    if fast_fuel {
        fuel.burn(steps.saturating_mul(width));
        return Ok(());
    }
    let remaining = fuel.remaining();
    if let Some(total) = steps.checked_mul(width)
        && total <= remaining
    {
        return fuel.charge(total).map_err(|exhausted| exhausted.used);
    }
    let steps_to_exceed = remaining.checked_div(width).unwrap_or(0).saturating_add(1);
    let actual = steps_to_exceed.min(steps);
    let Some(units) = actual.checked_mul(width) else {
        fuel.charge(1).map_err(|exhausted| exhausted.used)?;
        fuel.charge(u64::MAX).map_err(|exhausted| exhausted.used)?;
        return Err(u64::MAX);
    };
    fuel.charge(units).map_err(|exhausted| exhausted.used)
}
