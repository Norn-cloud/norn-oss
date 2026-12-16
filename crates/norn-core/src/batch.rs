#![doc = " Columnar 64-lane batch evaluator (`eval_batch` / `eval_batch_bound`) over"]
#![doc = " the compact flat typed register bytecode VM, with automatic fallback to"]
#![doc = " single-scratch sequential evaluation for complex or tight-budget programs."]
#![doc = ""]
#![doc = " Ring 0: `#![forbid(unsafe_code)]`, `wasm32`-clean, deterministic, no"]
#![doc = " `HashMap`/`HashSet`. Produces bit-exact identical [`EvalReport`]s in input"]
#![doc = " order to calling [`crate::eval`] / [`crate::eval_bound`] per row."]

use norn_ir::v2::core::{Footprint, ReadPath, TrapKind, TrapSite};

use crate::abs::Fault;
use crate::check::{AdmittedCore, BoundElision, BoundElisionKind};
use crate::compiled::CompiledProgram;
use crate::eval::{
    ContractError, ElideMode, EvalExit, EvalReport, EvalScratch, ValidatedInputs, run,
};
use crate::num::{self, Arith, Num};
use crate::tzdb::LazyDefaultTzdb;
use crate::value::{Dec, Value};
use crate::vm::{
    CMP_EQ, FLAG_PROVEN_ELIDABLE, FlatProgram, OP_ABS_DEC, OP_ABS_I64, OP_ADD_DEC, OP_ADD_I64,
    OP_AND_BOOL, OP_BLOCK_FUEL, OP_CMP_BOOL, OP_CMP_DEC, OP_CMP_I64, OP_CONFORM_DEC,
    OP_CONFORM_I64, OP_CONFORM_I64_TO_DEC, OP_CONST_BOOL, OP_CONST_DEC, OP_CONST_I64, OP_DIV_DEC,
    OP_EXISTS, OP_HALT, OP_I64_TO_DEC, OP_JUMP, OP_JUMP_IF_FALSE, OP_MAX_DEC, OP_MAX_I64,
    OP_MIN_DEC, OP_MIN_I64, OP_MOV_BOOL, OP_MOV_DEC, OP_MOV_I64, OP_MUL_DEC, OP_MUL_I64,
    OP_NEG_DEC, OP_NEG_I64, OP_NOT_BOOL, OP_OR_BOOL, OP_PARAM, OP_READ, OP_SUB_DEC, OP_SUB_I64,
    RegBank, conform_dec_value, eval_cmp_ord,
};

#[doc = " Chunk width (64 rows fit in one `u64` active-lane bitmask and in L1 cache)."]
const CHUNK: usize = 64;

#[doc = " Minimum batch length before switching from single-row scratch reuse to the"]
#[doc = " 64-lane columnar transpose engine."]
const COLUMNAR_MIN_ROWS: usize = 4;

#[doc = " Evaluate `core` over a slice of validated input rows, using the 64-lane `SoA`"]
#[doc = " columnar batch engine when `core` is columnar-eligible and `budget >="]
#[doc = " cost_bound`, or reusing a single [`EvalScratch`] across all rows otherwise."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`ContractError::ProgramMismatch`] if any row was validated for a different"]
#[doc = " program, or [`ContractError::Internal`] on an admission invariant failure."]
pub fn eval_batch(
    core: &AdmittedCore,
    inputs: &[ValidatedInputs],
) -> Result<Vec<EvalReport>, ContractError> {
    eval_batch_inner(core, inputs, ElideMode::None)
}

#[doc = " Evaluate `core` over a slice of validated input rows using a pre-verified"]
#[doc = " [`BoundElision`] capability handle (0 SHA-256 hashing per call)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`ContractError::ElisionCertificate`] if `elision` does not match `core`,"]
#[doc = " else as [`eval_batch`]."]
pub fn eval_batch_bound(
    core: &AdmittedCore,
    inputs: &[ValidatedInputs],
    elision: &BoundElision,
) -> Result<Vec<EvalReport>, ContractError> {
    if elision.core_digest() != core.digest() {
        return Err(ContractError::ElisionCertificate);
    }
    let mode = match elision.kind() {
        BoundElisionKind::None => ElideMode::None,
        BoundElisionKind::AllProven => ElideMode::AllProven,
        BoundElisionKind::Subset(set) => ElideMode::Subset(set),
    };
    eval_batch_inner(core, inputs, mode)
}

fn eval_batch_inner(
    core: &AdmittedCore,
    inputs: &[ValidatedInputs],
    elide_mode: ElideMode<'_>,
) -> Result<Vec<EvalReport>, ContractError> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let digest = core.digest();
    for row in inputs {
        if row.core_digest != *digest {
            return Err(ContractError::ProgramMismatch);
        }
    }
    let compiled = core.compiled();
    if inputs.len() >= COLUMNAR_MIN_ROWS
        && core.budget() >= core.report().cost_bound
        && let Some(flat) = &compiled.flat_vm
        && flat.columnar_eligible
    {
        return run_columnar_batch(compiled, flat, inputs, elide_mode);
    }
    let mut scratch = EvalScratch::new();
    let mut out = Vec::with_capacity(inputs.len());
    for row in inputs {
        out.push(run(
            core,
            row,
            elide_mode,
            core.budget(),
            &LazyDefaultTzdb,
            Some(&mut scratch),
        )?);
    }
    Ok(out)
}

#[inline]
fn lane_mask(lane: usize) -> u64 {
    u32::try_from(lane)
        .ok()
        .filter(|&b| b < 64)
        .and_then(|b| 1_u64.checked_shl(b))
        .unwrap_or(0)
}

#[inline]
fn full_lane_mask(count: usize) -> u64 {
    if count >= 64 {
        u64::MAX
    } else if count == 0 {
        0
    } else {
        lane_mask(count).wrapping_sub(1)
    }
}

fn mask_to_footprint(reads: u64, exists: u64, read_paths: &[ReadPath]) -> Footprint {
    if reads == 0 && exists == 0 {
        return Footprint::default();
    }
    let mut fp = Footprint::default();
    let mut r = reads;
    while r != 0 {
        let bit = usize::try_from(r.trailing_zeros()).unwrap_or(usize::MAX);
        if let Some(path) = read_paths.get(bit) {
            fp.reads.insert(path.clone());
        }
        r &= r.wrapping_sub(1);
    }
    let mut e = exists;
    while e != 0 {
        let bit = usize::try_from(e.trailing_zeros()).unwrap_or(usize::MAX);
        if let Some(path) = read_paths.get(bit) {
            fp.exists.insert(path.clone());
        }
        e &= e.wrapping_sub(1);
    }
    fp
}

struct ColumnarState {
    r_bool: Vec<u64>,
    r_i64: Vec<[i64; CHUNK]>,
    r_dec: Vec<[Dec; CHUNK]>,
    if_stack: Vec<(u64, u64, usize)>,
}

impl ColumnarState {
    fn new(flat: &FlatProgram) -> Result<Self, ContractError> {
        let zero = Dec::new(0, 0).ok_or(ContractError::Internal("dec zero"))?;
        Ok(Self {
            r_bool: vec![0_u64; flat.num_bool],
            r_i64: vec![[0_i64; CHUNK]; flat.num_i64],
            r_dec: vec![[zero; CHUNK]; flat.num_dec],
            if_stack: Vec::with_capacity(8),
        })
    }
}

fn run_columnar_batch(
    compiled: &CompiledProgram,
    flat: &FlatProgram,
    inputs: &[ValidatedInputs],
    elide_mode: ElideMode<'_>,
) -> Result<Vec<EvalReport>, ContractError> {
    let mut state = ColumnarState::new(flat)?;
    let mut out = Vec::with_capacity(inputs.len());
    for chunk in inputs.chunks(CHUNK) {
        run_columnar_chunk(compiled, flat, chunk, elide_mode, &mut state, &mut out)?;
    }
    Ok(out)
}

#[allow(
    clippy::too_many_lines,
    reason = "columnar 64-lane bytecode dispatch keeps all lane slices hot in registers"
)]
fn run_columnar_chunk(
    compiled: &CompiledProgram,
    flat: &FlatProgram,
    chunk: &[ValidatedInputs],
    elide_mode: ElideMode<'_>,
    state: &mut ColumnarState,
    out: &mut Vec<EvalReport>,
) -> Result<(), ContractError> {
    let chunk_len = chunk.len();
    let full = full_lane_mask(chunk_len);
    let mut active: u64 = full;
    let mut trapped: u64 = 0;
    let mut trap_sites: [Option<TrapSite>; CHUNK] = [None; CHUNK];
    let mut fuels = [0_u64; CHUNK];
    let mut block_starts = [0_u64; CHUNK];
    let mut read_masks = [0_u64; CHUNK];
    let mut exists_masks = [0_u64; CHUNK];
    state.if_stack.clear();

    let mut pc: usize = 0;

    loop {
        while let Some(&(saved_active, else_mask, merge_pc)) = state.if_stack.last() {
            if merge_pc == pc && else_mask == 0 {
                state.if_stack.pop();
                active = saved_active & !trapped;
            } else {
                break;
            }
        }

        let instr = *flat
            .instrs
            .get(pc)
            .ok_or(ContractError::Internal("vm pc out of bounds"))?;
        let meta = flat.meta.get(pc).ok_or(ContractError::Internal("meta"))?;

        macro_rules! record_trap {
            ($lane:expr, $kind:expr) => {{
                let bit = lane_mask($lane);
                trapped |= bit;
                active &= !bit;
                if let Some(slot) = trap_sites.get_mut($lane) {
                    *slot = Some(TrapSite {
                        at: meta.id,
                        kind: $kind,
                    });
                }
                if let (Some(f), Some(&bs)) = (fuels.get_mut($lane), block_starts.get($lane)) {
                    *f = bs.saturating_add(meta.block_cum_fuel);
                }
            }};
        }

        match instr.op {
            OP_BLOCK_FUEL => {
                let bf = flat
                    .block_fuels
                    .get(usize::from(instr.a))
                    .copied()
                    .unwrap_or(0);
                if active == full {
                    for (f, bs) in fuels
                        .iter_mut()
                        .zip(block_starts.iter_mut())
                        .take(chunk_len)
                    {
                        *bs = *f;
                        *f = f.saturating_add(bf);
                    }
                } else {
                    let mut m = active;
                    while m != 0 {
                        let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                        if let (Some(f), Some(bs)) =
                            (fuels.get_mut(lane), block_starts.get_mut(lane))
                        {
                            *bs = *f;
                            *f = f.saturating_add(bf);
                        }
                        m &= m.wrapping_sub(1);
                    }
                }
            }
            OP_HALT => {
                let res_idx = usize::from(instr.dst);
                for lane in 0..chunk_len {
                    let bit = lane_mask(lane);
                    let exit = if (trapped & bit) != 0 {
                        let site = trap_sites
                            .get(lane)
                            .and_then(|s| *s)
                            .ok_or(ContractError::Internal("missing trap"))?;
                        EvalExit::Trap(site)
                    } else {
                        let val = match flat.result_bank {
                            RegBank::Bool => {
                                let bits = state.r_bool.get(res_idx).copied().unwrap_or(0);
                                Value::Bool((bits & bit) != 0)
                            }
                            RegBank::Int => {
                                let v = state
                                    .r_i64
                                    .get(res_idx)
                                    .and_then(|col| col.get(lane))
                                    .copied()
                                    .ok_or(ContractError::Internal("i64 reg"))?;
                                Value::Int(v)
                            }
                            RegBank::Dec => {
                                let v = state
                                    .r_dec
                                    .get(res_idx)
                                    .and_then(|col| col.get(lane))
                                    .copied()
                                    .ok_or(ContractError::Internal("dec reg"))?;
                                Value::Dec(v)
                            }
                            RegBank::Val => return Err(ContractError::Internal("columnar val")),
                        };
                        EvalExit::Value(val)
                    };
                    let r_mask = read_masks.get(lane).copied().unwrap_or(0);
                    let e_mask = exists_masks.get(lane).copied().unwrap_or(0);
                    let fuel_used = fuels.get(lane).copied().unwrap_or(0);
                    out.push(EvalReport {
                        exit,
                        executed_reads: mask_to_footprint(r_mask, e_mask, &compiled.read_paths),
                        fuel_used,
                    });
                }
                return Ok(());
            }
            OP_JUMP_IF_FALSE => {
                let else_pc = usize::from(instr.b);
                let merge_pc = else_pc
                    .checked_sub(1)
                    .and_then(|j| flat.instrs.get(j))
                    .map(|j| usize::from(j.b))
                    .ok_or(ContractError::Internal("if jump"))?;
                let cond_bits = state.r_bool.get(usize::from(instr.a)).copied().unwrap_or(0);
                let then_mask = active & cond_bits;
                let else_mask = active & !cond_bits;
                if then_mask == 0 && else_mask == 0 {
                    pc = merge_pc;
                    continue;
                }
                if then_mask == 0 {
                    state.if_stack.push((active, 0, merge_pc));
                    active = else_mask;
                    pc = else_pc;
                    continue;
                }
                state.if_stack.push((active, else_mask, merge_pc));
                active = then_mask;
            }
            OP_JUMP => {
                let merge_pc = usize::from(instr.b);
                let (saved_active, else_mask, _) = state
                    .if_stack
                    .pop()
                    .ok_or(ContractError::Internal("if stack"))?;
                if else_mask == 0 {
                    active = saved_active & !trapped;
                    pc = merge_pc;
                    continue;
                }
                state.if_stack.push((saved_active, 0, merge_pc));
                active = else_mask & !trapped;
            }
            OP_CONST_BOOL => {
                let slot = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                if instr.a != 0 {
                    *slot |= active;
                } else {
                    *slot &= !active;
                }
            }
            OP_CONST_I64 => {
                let val = *flat
                    .consts_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("const i64"))?;
                let dst = state
                    .r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                if active == full {
                    for slot in dst.iter_mut().take(chunk_len) {
                        *slot = val;
                    }
                } else {
                    let mut m = active;
                    while m != 0 {
                        let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                        if let Some(slot) = dst.get_mut(lane) {
                            *slot = val;
                        }
                        m &= m.wrapping_sub(1);
                    }
                }
            }
            OP_CONST_DEC => {
                let val = *flat
                    .consts_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("const dec"))?;
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                if active == full {
                    for slot in dst.iter_mut().take(chunk_len) {
                        *slot = val;
                    }
                } else {
                    let mut m = active;
                    while m != 0 {
                        let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                        if let Some(slot) = dst.get_mut(lane) {
                            *slot = val;
                        }
                        m &= m.wrapping_sub(1);
                    }
                }
            }
            OP_PARAM => {
                let bank = RegBank::from_tag(instr.flags >> 4);
                let param_idx = usize::from(instr.a);
                let dst_idx = usize::from(instr.dst);
                match bank {
                    RegBank::Bool => {
                        let slot = state
                            .r_bool
                            .get_mut(dst_idx)
                            .ok_or(ContractError::Internal("bool reg"))?;
                        let mut m = active;
                        while m != 0 {
                            let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                            let Some(Value::Bool(b)) =
                                chunk.get(lane).and_then(|r| r.params.get(param_idx))
                            else {
                                return Err(ContractError::Internal("param"));
                            };
                            let bit = lane_mask(lane);
                            if *b {
                                *slot |= bit;
                            } else {
                                *slot &= !bit;
                            }
                            m &= m.wrapping_sub(1);
                        }
                    }
                    RegBank::Int => {
                        let dst = state
                            .r_i64
                            .get_mut(dst_idx)
                            .ok_or(ContractError::Internal("i64 reg"))?;
                        let mut m = active;
                        while m != 0 {
                            let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                            let Some(Value::Int(v)) =
                                chunk.get(lane).and_then(|r| r.params.get(param_idx))
                            else {
                                return Err(ContractError::Internal("param"));
                            };
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = *v;
                            }
                            m &= m.wrapping_sub(1);
                        }
                    }
                    RegBank::Dec => {
                        let dst = state
                            .r_dec
                            .get_mut(dst_idx)
                            .ok_or(ContractError::Internal("dec reg"))?;
                        let mut m = active;
                        while m != 0 {
                            let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                            let Some(Value::Dec(d)) =
                                chunk.get(lane).and_then(|r| r.params.get(param_idx))
                            else {
                                return Err(ContractError::Internal("param"));
                            };
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = *d;
                            }
                            m &= m.wrapping_sub(1);
                        }
                    }
                    RegBank::Val => return Err(ContractError::Internal("columnar val")),
                }
            }
            OP_READ => {
                let bank = RegBank::from_tag(instr.flags >> 4);
                let read_id = usize::from(instr.a);
                let read_bit = lane_mask(read_id);
                let dst_idx = usize::from(instr.dst);
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    if let Some(rm) = read_masks.get_mut(lane) {
                        *rm |= read_bit;
                    }
                    let found = chunk
                        .get(lane)
                        .and_then(|r| r.dense_reads.get(read_id))
                        .and_then(Option::as_ref)
                        .ok_or(ContractError::Internal("missing read"))?;
                    match (bank, found) {
                        (RegBank::Bool, Value::Bool(b)) => {
                            let slot = state
                                .r_bool
                                .get_mut(dst_idx)
                                .ok_or(ContractError::Internal("bool reg"))?;
                            let bit = lane_mask(lane);
                            if *b {
                                *slot |= bit;
                            } else {
                                *slot &= !bit;
                            }
                        }
                        (RegBank::Int, Value::Int(v)) => {
                            if let Some(slot) = state
                                .r_i64
                                .get_mut(dst_idx)
                                .and_then(|col| col.get_mut(lane))
                            {
                                *slot = *v;
                            }
                        }
                        (RegBank::Dec, Value::Dec(d)) => {
                            if let Some(slot) = state
                                .r_dec
                                .get_mut(dst_idx)
                                .and_then(|col| col.get_mut(lane))
                            {
                                *slot = *d;
                            }
                        }
                        _ => return Err(ContractError::Internal("value shape")),
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_EXISTS => {
                let read_id = usize::from(instr.a);
                let exists_bit = lane_mask(read_id);
                let slot = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    if let Some(em) = exists_masks.get_mut(lane) {
                        *em |= exists_bit;
                    }
                    let present = chunk
                        .get(lane)
                        .and_then(|r| r.dense_reads.get(read_id))
                        .is_some_and(Option::is_some);
                    let bit = lane_mask(lane);
                    if present {
                        *slot |= bit;
                    } else {
                        *slot &= !bit;
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_MOV_BOOL => {
                let src = state.r_bool.get(usize::from(instr.a)).copied().unwrap_or(0);
                let dst = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *dst = (*dst & !active) | (src & active);
            }
            OP_MOV_I64 => {
                let src = *state
                    .r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let dst = state
                    .r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    if let (Some(d), Some(&s)) = (dst.get_mut(lane), src.get(lane)) {
                        *d = s;
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_MOV_DEC => {
                let src = *state
                    .r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    if let (Some(d), Some(&s)) = (dst.get_mut(lane), src.get(lane)) {
                        *d = s;
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_I64_TO_DEC => {
                let src = *state
                    .r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    if let (Some(d), Some(&s)) = (dst.get_mut(lane), src.get(lane)) {
                        *d = Dec::new(i128::from(s), 0).ok_or(ContractError::Internal("dec"))?;
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_NOT_BOOL => {
                let src = state.r_bool.get(usize::from(instr.a)).copied().unwrap_or(0);
                let dst = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *dst = (*dst & !active) | ((!src) & active);
            }
            OP_AND_BOOL => {
                let a = state.r_bool.get(usize::from(instr.a)).copied().unwrap_or(0);
                let b = state.r_bool.get(usize::from(instr.b)).copied().unwrap_or(0);
                let dst = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *dst = (*dst & !active) | ((a & b) & active);
            }
            OP_OR_BOOL => {
                let a = state.r_bool.get(usize::from(instr.a)).copied().unwrap_or(0);
                let b = state.r_bool.get(usize::from(instr.b)).copied().unwrap_or(0);
                let dst = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *dst = (*dst & !active) | ((a | b) & active);
            }
            OP_CMP_BOOL => {
                let a = state.r_bool.get(usize::from(instr.a)).copied().unwrap_or(0);
                let b = state.r_bool.get(usize::from(instr.b)).copied().unwrap_or(0);
                let res = if instr.flags == CMP_EQ {
                    !(a ^ b)
                } else {
                    a ^ b
                };
                let dst = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *dst = (*dst & !active) | (res & active);
            }
            OP_CONFORM_I64 => {
                let src = *state
                    .r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                let &(lo, hi) = flat
                    .ranges_i64
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("range"))?;
                let dst = state
                    .r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let v = src.get(lane).copied().unwrap_or(0);
                    if !elided && !(lo..=hi).contains(&v) {
                        record_trap!(lane, TrapKind::OutOfRange);
                    } else if let Some(slot) = dst.get_mut(lane) {
                        *slot = v;
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_CONFORM_DEC => {
                let src = *state
                    .r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let spec = *flat
                    .dec_specs
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec spec"))?;
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let d = *src.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    match conform_dec_value(d.num(), spec) {
                        Ok(out) => {
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = out;
                            }
                        }
                        Err(Fault::Trap(kind)) => record_trap!(lane, kind),
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_CONFORM_I64_TO_DEC => {
                let src = *state
                    .r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let spec = *flat
                    .dec_specs
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec spec"))?;
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let v = src.get(lane).copied().unwrap_or(0);
                    match conform_dec_value(
                        Num {
                            m: i128::from(v),
                            s: 0,
                        },
                        spec,
                    ) {
                        Ok(out) => {
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = out;
                            }
                        }
                        Err(Fault::Trap(kind)) => record_trap!(lane, kind),
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_NEG_I64 | OP_ABS_I64 => {
                let src = *state
                    .r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                let &(lo, hi) = flat
                    .ranges_i64
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("range"))?;
                let dst = state
                    .r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let a = src.get(lane).copied().unwrap_or(0);
                    let res = if instr.op == OP_NEG_I64 {
                        a.checked_neg()
                    } else {
                        a.checked_abs()
                    };
                    match res {
                        None => record_trap!(lane, TrapKind::Overflow),
                        Some(v) if !elided && !(lo..=hi).contains(&v) => {
                            record_trap!(lane, TrapKind::OutOfRange);
                        }
                        Some(v) => {
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = v;
                            }
                        }
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_ADD_I64 | OP_SUB_I64 | OP_MUL_I64 | OP_MIN_I64 | OP_MAX_I64 => {
                let lhs = *state
                    .r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let rhs = *state
                    .r_i64
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let elided =
                    elide_mode.is_elided_id(meta.id, (instr.flags & FLAG_PROVEN_ELIDABLE) != 0);
                let &(lo, hi) = flat
                    .ranges_i64
                    .get(usize::try_from(meta.aux).unwrap_or(usize::MAX))
                    .ok_or(ContractError::Internal("range"))?;
                let dst = state
                    .r_i64
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                if active == full {
                    for lane in 0..chunk_len {
                        let a = lhs.get(lane).copied().unwrap_or(0);
                        let b = rhs.get(lane).copied().unwrap_or(0);
                        let res = match instr.op {
                            OP_ADD_I64 => a.checked_add(b),
                            OP_SUB_I64 => a.checked_sub(b),
                            OP_MUL_I64 => a.checked_mul(b),
                            OP_MIN_I64 => Some(a.min(b)),
                            _ => Some(a.max(b)),
                        };
                        match res {
                            None => record_trap!(lane, TrapKind::Overflow),
                            Some(v) if !elided && !(lo..=hi).contains(&v) => {
                                record_trap!(lane, TrapKind::OutOfRange);
                            }
                            Some(v) => {
                                if let Some(slot) = dst.get_mut(lane) {
                                    *slot = v;
                                }
                            }
                        }
                    }
                } else {
                    let mut m = active;
                    while m != 0 {
                        let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                        let a = lhs.get(lane).copied().unwrap_or(0);
                        let b = rhs.get(lane).copied().unwrap_or(0);
                        let res = match instr.op {
                            OP_ADD_I64 => a.checked_add(b),
                            OP_SUB_I64 => a.checked_sub(b),
                            OP_MUL_I64 => a.checked_mul(b),
                            OP_MIN_I64 => Some(a.min(b)),
                            _ => Some(a.max(b)),
                        };
                        match res {
                            None => record_trap!(lane, TrapKind::Overflow),
                            Some(v) if !elided && !(lo..=hi).contains(&v) => {
                                record_trap!(lane, TrapKind::OutOfRange);
                            }
                            Some(v) => {
                                if let Some(slot) = dst.get_mut(lane) {
                                    *slot = v;
                                }
                            }
                        }
                        m &= m.wrapping_sub(1);
                    }
                }
            }
            OP_CMP_I64 => {
                let lhs = *state
                    .r_i64
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let rhs = *state
                    .r_i64
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("i64 reg"))?;
                let mut bits = 0_u64;
                if active == full {
                    for lane in 0..chunk_len {
                        let a = lhs.get(lane).copied().unwrap_or(0);
                        let b = rhs.get(lane).copied().unwrap_or(0);
                        if eval_cmp_ord(instr.flags, a.cmp(&b)) {
                            bits |= lane_mask(lane);
                        }
                    }
                } else {
                    let mut m = active;
                    while m != 0 {
                        let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                        let a = lhs.get(lane).copied().unwrap_or(0);
                        let b = rhs.get(lane).copied().unwrap_or(0);
                        if eval_cmp_ord(instr.flags, a.cmp(&b)) {
                            bits |= lane_mask(lane);
                        }
                        m &= m.wrapping_sub(1);
                    }
                }
                let dst = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *dst = (*dst & !active) | (bits & active);
            }
            OP_NEG_DEC | OP_ABS_DEC => {
                let src = *state
                    .r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let spec = *flat
                    .dec_specs
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec spec"))?;
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let d = *src.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    let mant = if instr.op == OP_NEG_DEC {
                        0_i128.saturating_sub(d.mantissa())
                    } else {
                        d.mantissa().saturating_abs()
                    };
                    match conform_dec_value(
                        Num {
                            m: mant,
                            s: d.scale(),
                        },
                        spec,
                    ) {
                        Ok(out) => {
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = out;
                            }
                        }
                        Err(Fault::Trap(kind)) => record_trap!(lane, kind),
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_ADD_DEC | OP_SUB_DEC | OP_MUL_DEC | OP_MIN_DEC | OP_MAX_DEC => {
                let lhs = *state
                    .r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let rhs = *state
                    .r_dec
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let spec = *flat
                    .dec_specs
                    .get(usize::try_from(meta.aux).unwrap_or(usize::MAX))
                    .ok_or(ContractError::Internal("dec spec"))?;
                let op = match instr.op {
                    OP_ADD_DEC => Arith::Add,
                    OP_SUB_DEC => Arith::Sub,
                    OP_MUL_DEC => Arith::Mul,
                    OP_MIN_DEC => Arith::Min,
                    _ => Arith::Max,
                };
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let a = *lhs.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    let b = *rhs.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    match num::arith(op, a.num(), b.num())
                        .map_err(Fault::from)
                        .and_then(|raw| conform_dec_value(raw, spec))
                    {
                        Ok(out) => {
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = out;
                            }
                        }
                        Err(Fault::Trap(kind)) => record_trap!(lane, kind),
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            OP_CMP_DEC => {
                let lhs = *state
                    .r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let rhs = *state
                    .r_dec
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut bits = 0_u64;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let a = *lhs.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    let b = *rhs.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    let ord = num::compare(a.num(), b.num())
                        .ok_or(ContractError::Internal("dec compare"))?;
                    if eval_cmp_ord(instr.flags, ord) {
                        bits |= lane_mask(lane);
                    }
                    m &= m.wrapping_sub(1);
                }
                let dst = state
                    .r_bool
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("bool reg"))?;
                *dst = (*dst & !active) | (bits & active);
            }
            OP_DIV_DEC => {
                let lhs = *state
                    .r_dec
                    .get(usize::from(instr.a))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let rhs = *state
                    .r_dec
                    .get(usize::from(instr.b))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let div_spec = *flat
                    .div_specs
                    .get(usize::try_from(meta.aux).unwrap_or(usize::MAX))
                    .ok_or(ContractError::Internal("div spec"))?;
                let dec_spec = *flat
                    .dec_specs
                    .get(usize::from(div_spec.dec_spec_idx))
                    .ok_or(ContractError::Internal("dec spec"))?;
                let dst = state
                    .r_dec
                    .get_mut(usize::from(instr.dst))
                    .ok_or(ContractError::Internal("dec reg"))?;
                let mut m = active;
                while m != 0 {
                    let lane = usize::try_from(m.trailing_zeros()).unwrap_or(0);
                    let a = *lhs.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    let b = *rhs.get(lane).ok_or(ContractError::Internal("dec reg"))?;
                    match num::div(a.num(), b.num(), div_spec.scale, div_spec.rounding)
                        .map_err(Fault::from)
                        .and_then(|q| {
                            conform_dec_value(
                                Num {
                                    m: q,
                                    s: div_spec.scale,
                                },
                                dec_spec,
                            )
                        }) {
                        Ok(out) => {
                            if let Some(slot) = dst.get_mut(lane) {
                                *slot = out;
                            }
                        }
                        Err(Fault::Trap(kind)) => record_trap!(lane, kind),
                        Err(Fault::Shape) => return Err(ContractError::Internal("value shape")),
                    }
                    m &= m.wrapping_sub(1);
                }
            }
            _ => return Err(ContractError::Internal("non-columnar vm opcode")),
        }

        pc = pc.saturating_add(1);
    }
}
