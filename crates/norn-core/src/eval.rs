mod control;
mod inputs;
mod lists;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_ir::Rounding;
use norn_ir::v2::core::{ElisionCertificate, Footprint, ReadPath, ScaledOp, TrapKind, TrapSite};
use norn_ir::v2::idx::ValueId;

use crate::abs::{Fault, conform, core_item_bytes_within};
use crate::check::{AdmittedCore, BoundElision, BoundElisionKind};
use crate::compiled::{
    CompiledBlock, CompiledLet, CompiledOp, CompiledProgram, CompiledTallyMeasure, CompiledType,
};
use crate::tzdb::{LazyDefaultTzdb, TimeZoneResolver};
use crate::value::Value;
use crate::{ops, tally, temporal, tokens, value};

pub(crate) use control::atomize_scrutinees_for_dag;
pub use inputs::{ContractError, ValidatedInputs};

const INLINE_SLOTS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalExit {
    Value(Value),
    Trap(TrapSite),
    OutOfFuel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalReport {
    pub exit: EvalExit,
    pub executed_reads: ExecutedReads,
    pub fuel_used: u64,
}

#[derive(Debug, Default)]
pub struct EvalScratch {
    pub(crate) slots: Vec<FrameSlot>,
    pub(crate) vm_i64: Vec<i64>,
    pub(crate) vm_bool: Vec<bool>,
    pub(crate) vm_dec: Vec<crate::Dec>,
}

impl EvalScratch {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            vm_i64: Vec::new(),
            vm_bool: Vec::new(),
            vm_dec: Vec::new(),
        }
    }

    pub(crate) fn clear_slots(&mut self, used: usize) {
        for slot in self.slots.iter_mut().take(used) {
            *slot = FrameSlot::Empty;
        }
    }
}

static EMPTY_FOOTPRINT: Footprint = Footprint {
    reads: BTreeSet::new(),
    exists: BTreeSet::new(),
};

#[derive(Debug, Clone)]
pub struct ExecutedReads(ReadStorage);

#[derive(Debug, Clone)]
enum ReadStorage {
    Empty,
    Shared(Arc<Footprint>),
    Owned(Box<Footprint>),
}

impl ExecutedReads {
    #[inline]
    pub(crate) const fn empty() -> Self {
        Self(ReadStorage::Empty)
    }

    #[inline]
    pub(crate) fn shared(paths: &Arc<Footprint>) -> Self {
        Self(ReadStorage::Shared(Arc::clone(paths)))
    }
}

impl From<Footprint> for ExecutedReads {
    fn from(paths: Footprint) -> Self {
        if paths.reads.is_empty() && paths.exists.is_empty() {
            Self(ReadStorage::Empty)
        } else {
            Self(ReadStorage::Owned(Box::new(paths)))
        }
    }
}

impl From<ExecutedReads> for Footprint {
    fn from(paths: ExecutedReads) -> Self {
        match paths.0 {
            ReadStorage::Empty => Self::default(),
            ReadStorage::Owned(value) => *value,
            ReadStorage::Shared(value) => Arc::unwrap_or_clone(value),
        }
    }
}

impl AsRef<Footprint> for ExecutedReads {
    fn as_ref(&self) -> &Footprint {
        self
    }
}

impl PartialEq<ExecutedReads> for Footprint {
    fn eq(&self, other: &ExecutedReads) -> bool {
        other == self
    }
}

impl std::ops::Deref for ExecutedReads {
    type Target = Footprint;

    #[inline]
    fn deref(&self) -> &Footprint {
        match &self.0 {
            ReadStorage::Empty => &EMPTY_FOOTPRINT,
            ReadStorage::Shared(paths) => paths,
            ReadStorage::Owned(paths) => paths,
        }
    }
}

impl PartialEq for ExecutedReads {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (ReadStorage::Empty, ReadStorage::Empty) => true,
            (ReadStorage::Shared(a), ReadStorage::Shared(b)) if Arc::ptr_eq(a, b) => true,
            _ => **self == **other,
        }
    }
}

impl Eq for ExecutedReads {}

impl PartialEq<Footprint> for ExecutedReads {
    fn eq(&self, other: &Footprint) -> bool {
        **self == *other
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompleteReads {
    reads: u64,
    exists: u64,
    paths: Arc<Footprint>,
}

impl CompleteReads {
    pub(crate) fn for_reads(&self, reads: u64) -> Option<Arc<Footprint>> {
        crate::observation_core::can_share(reads, 0, &[], &[], self.reads, self.exists)
            .then(|| Arc::clone(&self.paths))
    }

    pub(crate) fn new(paths: &[ReadPath], all: Footprint) -> Option<Self> {
        if paths.is_empty() || paths.len() > 64 {
            return None;
        }
        let mut reads = 0_u64;
        let mut exists = 0_u64;
        for (index, path) in paths.iter().enumerate() {
            let bit = 1_u64.checked_shl(u32::try_from(index).ok()?)?;
            if all.reads.contains(path) {
                reads |= bit;
            }
            if all.exists.contains(path) {
                exists |= bit;
            }
        }
        Some(Self {
            reads,
            exists,
            paths: Arc::new(all),
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct ExecutedMask {
    reads_lo: u64,
    exists_lo: u64,
    reads_hi: Vec<u64>,
    exists_hi: Vec<u64>,
}

impl ExecutedMask {
    #[inline]
    pub(crate) fn mark_read(&mut self, read_id: usize) {
        if let Some(bit) = u32::try_from(read_id).ok().filter(|&b| b < 64) {
            self.reads_lo = crate::observation_core::observe(self.reads_lo, bit);
        } else {
            mark_hi(&mut self.reads_hi, read_id.saturating_sub(64));
        }
    }

    #[inline]
    pub(crate) fn mark_exists(&mut self, read_id: usize) {
        if let Some(bit) = u32::try_from(read_id).ok().filter(|&b| b < 64) {
            self.exists_lo = crate::observation_core::observe(self.exists_lo, bit);
        } else {
            mark_hi(&mut self.exists_hi, read_id.saturating_sub(64));
        }
    }

    pub(crate) fn from_words(reads_lo: u64, exists_lo: u64) -> Self {
        Self {
            reads_lo,
            exists_lo,
            ..Self::default()
        }
    }

    pub(crate) fn into_footprint(self, compiled: &CompiledProgram) -> ExecutedReads {
        if let Some(full) = &compiled.complete
            && crate::observation_core::can_share(
                self.reads_lo,
                self.exists_lo,
                &self.reads_hi,
                &self.exists_hi,
                full.reads,
                full.exists,
            )
        {
            return ExecutedReads::shared(&full.paths);
        }
        let read_paths = &compiled.read_paths;
        if self.reads_lo == 0
            && self.exists_lo == 0
            && self.reads_hi.is_empty()
            && self.exists_hi.is_empty()
        {
            return ExecutedReads::empty();
        }
        let mut out = Footprint::default();
        collect_mask_paths(self.reads_lo, &self.reads_hi, read_paths, &mut out.reads);
        collect_mask_paths(self.exists_lo, &self.exists_hi, read_paths, &mut out.exists);
        out.into()
    }
}

fn mark_hi(words: &mut Vec<u64>, offset: usize) {
    let word = offset.checked_div(64).unwrap_or(0);
    let bit = u32::try_from(offset.checked_rem(64).unwrap_or(0)).unwrap_or(0);
    if words.len() <= word {
        words.resize(word.saturating_add(1), 0);
    }
    if let Some(slot) = words.get_mut(word) {
        *slot = crate::observation_core::observe(*slot, bit);
    }
}

fn collect_mask_paths(lo: u64, hi: &[u64], read_paths: &[ReadPath], dest: &mut BTreeSet<ReadPath>) {
    let mut mask = lo;
    while mask != 0 {
        let bit = usize::try_from(mask.trailing_zeros()).unwrap_or(usize::MAX);
        if let Some(path) = read_paths.get(bit) {
            dest.insert(path.clone());
        }
        mask &= mask.wrapping_sub(1);
    }
    for (word_idx, &word) in hi.iter().enumerate() {
        let mut mask = word;
        let base = word_idx.saturating_add(1).saturating_mul(64);
        while mask != 0 {
            let bit = base.saturating_add(usize::try_from(mask.trailing_zeros()).unwrap_or(0));
            if let Some(path) = read_paths.get(bit) {
                dest.insert(path.clone());
            }
            mask &= mask.wrapping_sub(1);
        }
    }
}

#[inline]
pub fn eval(core: &AdmittedCore, inputs: &ValidatedInputs) -> Result<EvalReport, ContractError> {
    run(
        core,
        inputs,
        ElideMode::None,
        core.budget(),
        &LazyDefaultTzdb,
        None,
    )
}

pub fn eval_with_scratch(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    scratch: &mut EvalScratch,
) -> Result<EvalReport, ContractError> {
    run(
        core,
        inputs,
        ElideMode::None,
        core.budget(),
        &LazyDefaultTzdb,
        Some(scratch),
    )
}

pub fn eval_with_budget(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    limit: u64,
) -> Result<EvalReport, ContractError> {
    eval_with_budget_in(core, inputs, limit, &LazyDefaultTzdb)
}

pub fn eval_with_budget_in(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    limit: u64,
    tzdb: &dyn TimeZoneResolver,
) -> Result<EvalReport, ContractError> {
    run(
        core,
        inputs,
        ElideMode::None,
        core.budget().min(limit),
        tzdb,
        None,
    )
}

pub fn eval_elided(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    certificate: &ElisionCertificate,
) -> Result<EvalReport, ContractError> {
    if !core.certifies(certificate) {
        return Err(ContractError::ElisionCertificate);
    }
    let mode = if certificate.proven_elidable.is_empty() {
        ElideMode::None
    } else if certificate.proven_elidable.len() == core.proven_elidable().len() {
        ElideMode::AllProven
    } else {
        ElideMode::Subset(&certificate.proven_elidable)
    };
    run(core, inputs, mode, core.budget(), &LazyDefaultTzdb, None)
}

pub fn eval_bound(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elision: &BoundElision,
) -> Result<EvalReport, ContractError> {
    eval_bound_inner(core, inputs, elision, core.budget(), &LazyDefaultTzdb, None)
}

pub fn eval_bound_with_scratch(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elision: &BoundElision,
    scratch: &mut EvalScratch,
) -> Result<EvalReport, ContractError> {
    eval_bound_inner(
        core,
        inputs,
        elision,
        core.budget(),
        &LazyDefaultTzdb,
        Some(scratch),
    )
}

pub(crate) fn eval_bound_inner(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elision: &BoundElision,
    budget: u64,
    tzdb: &dyn TimeZoneResolver,
    scratch: Option<&mut EvalScratch>,
) -> Result<EvalReport, ContractError> {
    if elision.core_digest() != core.digest() {
        return Err(ContractError::ElisionCertificate);
    }
    let mode = match elision.kind() {
        BoundElisionKind::None => ElideMode::None,
        BoundElisionKind::AllProven => ElideMode::AllProven,
        BoundElisionKind::Subset(set) => ElideMode::Subset(set),
    };
    run(core, inputs, mode, budget, tzdb, scratch)
}

#[doc(hidden)]
pub fn eval_reference(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    limit: u64,
) -> Result<EvalReport, ContractError> {
    run_tree(
        core,
        inputs,
        ElideMode::None,
        core.budget().min(limit),
        &LazyDefaultTzdb,
        None,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum ElideMode<'a> {
    None,
    AllProven,
    Subset(&'a BTreeSet<ValueId>),
}

impl ElideMode<'_> {
    #[inline]
    pub(crate) fn is_elided_id(self, id: ValueId, proven_elidable: bool) -> bool {
        match self {
            Self::None => false,
            Self::AllProven => proven_elidable,
            Self::Subset(set) => proven_elidable && set.contains(&id),
        }
    }

    #[inline]
    fn is_elided(self, binding: &CompiledLet) -> bool {
        self.is_elided_id(binding.id, binding.proven_elidable)
    }
}

#[derive(Debug, Default)]
pub(crate) enum FrameSlot {
    #[default]
    Empty,
    Const(u32),
    Param(u32),
    Read(u32),
    FoldBorrow(u16),
    Owned(Value),
    OwnedList {
        value: Value,
        payload_bytes: u64,
    },
    TupleRecord {
        schema: u16,
        values: Vec<Value>,
    },
}

#[inline]
pub(crate) fn run(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
    budget: u64,
    tzdb: &dyn TimeZoneResolver,
    scratch: Option<&mut EvalScratch>,
) -> Result<EvalReport, ContractError> {
    if inputs.core_digest != *core.digest() {
        return Err(ContractError::ProgramMismatch);
    }
    let compiled = core.compiled();
    if let Some(predicate) = &compiled.predicate
        && let Some(report) = predicate.evaluate(inputs, budget)
    {
        return Ok(report);
    }
    if let Some(plan) = &compiled.fast_scalar
        && core.report().cost_bound < u64::MAX
        && budget >= core.report().cost_bound
        && let Some(report) =
            crate::fast_scalar::run_fast_scalar(compiled, plan, inputs, elide_mode)
    {
        return report;
    }
    run_checked(core, compiled, inputs, elide_mode, budget, tzdb, scratch)
}

#[cold]
#[inline(never)]
fn run_checked(
    core: &AdmittedCore,
    compiled: &CompiledProgram,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
    budget: u64,
    tzdb: &dyn TimeZoneResolver,
    scratch: Option<&mut EvalScratch>,
) -> Result<EvalReport, ContractError> {
    if let Some(flat) = &compiled.flat_vm {
        return crate::vm::run_flat(core, compiled, flat, inputs, elide_mode, budget, scratch);
    }
    run_tree(core, inputs, elide_mode, budget, tzdb, scratch)
}

fn run_tree(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
    budget: u64,
    tzdb: &dyn TimeZoneResolver,
    scratch: Option<&mut EvalScratch>,
) -> Result<EvalReport, ContractError> {
    if inputs.core_digest != *core.digest() {
        return Err(ContractError::ProgramMismatch);
    }
    let compiled = core.compiled();
    let num_slots = compiled.num_slots;
    if let Some(scratch) = scratch {
        if scratch.slots.len() < num_slots {
            scratch.slots.resize_with(num_slots, || FrameSlot::Empty);
        }
        let report = run_on_slice(
            compiled,
            inputs,
            elide_mode,
            budget,
            tzdb,
            scratch.slots.get_mut(..num_slots).unwrap_or(&mut []),
        );
        scratch.clear_slots(num_slots);
        return report;
    }
    if num_slots <= INLINE_SLOTS {
        let mut inline: [FrameSlot; INLINE_SLOTS] = std::array::from_fn(|_| FrameSlot::Empty);
        let slice = inline.get_mut(..num_slots).unwrap_or(&mut []);
        return run_on_slice(compiled, inputs, elide_mode, budget, tzdb, slice);
    }
    let mut heap = Vec::with_capacity(num_slots);
    heap.resize_with(num_slots, || FrameSlot::Empty);
    run_on_slice(compiled, inputs, elide_mode, budget, tzdb, &mut heap)
}

fn run_on_slice(
    compiled: &CompiledProgram,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
    budget: u64,
    tzdb: &dyn TimeZoneResolver,
    slots: &mut [FrameSlot],
) -> Result<EvalReport, ContractError> {
    let mut machine = Machine {
        compiled,
        inputs,
        elide_mode,
        tzdb,
        slots,
        fold_borrows: Vec::new(),
        indexes: BTreeMap::new(),
        fuel: crate::fuel::TurnFuel::new(budget),
        executed: ExecutedMask::default(),
    };
    let (exit, fuel_used) = match machine.block(&compiled.body) {
        Ok(slot) => {
            let value = machine
                .slot_into_value(slot)
                .ok_or(ContractError::Internal("unbound value"))?;
            (EvalExit::Value(value), machine.fuel.spent())
        }
        Err(Stop::Trap(site)) => (EvalExit::Trap(site), machine.fuel.spent()),
        Err(Stop::Fuel(used)) => (EvalExit::OutOfFuel, used),
        Err(Stop::Internal(why)) => return Err(ContractError::Internal(why)),
    };
    Ok(EvalReport {
        exit,
        executed_reads: machine.executed.into_footprint(compiled),
        fuel_used,
    })
}

pub(crate) enum Stop {
    Trap(TrapSite),
    Fuel(u64),
    Internal(&'static str),
}

pub(crate) const fn fault(at: ValueId, fault: Fault) -> Stop {
    match fault {
        Fault::Trap(kind) => Stop::Trap(TrapSite { at, kind }),
        Fault::Shape => Stop::Internal("value shape"),
    }
}

fn list_canonical_budget(count: u32, max_bytes: u64) -> Option<u64> {
    max_bytes
        .checked_sub(2)
        .and_then(|left| left.checked_sub(u64::from(count.saturating_sub(1))))
}

fn consume_list_item_bytes(remaining: Option<u64>, item: &Value) -> Option<u64> {
    remaining.and_then(|left| core_item_bytes_within(item, left))
}

pub(crate) fn materialize_tuple_record(
    compiled: &CompiledProgram,
    schema: u16,
    values: Vec<Value>,
) -> Option<Value> {
    let names = compiled.record_schemas.get(usize::from(schema))?;
    if names.len() != values.len() {
        return None;
    }
    let mut map = BTreeMap::new();
    for (name, val) in names.iter().zip(values) {
        map.insert(name.clone(), val);
    }
    Some(Value::Record(map))
}

pub(crate) fn scaled_operand(value: &Value) -> Result<crate::Dec, Stop> {
    match value {
        Value::Dec(dec) => Ok(*dec),
        Value::Int(number) => {
            crate::Dec::new(i128::from(*number), 0).ok_or(Stop::Internal("scaled binary operand"))
        }
        Value::Bool(_)
        | Value::Text(_)
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::None
        | Value::Some(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => Err(Stop::Internal("scaled binary operand")),
    }
}

pub(crate) const fn scaled_refusal(at: ValueId, refusal: crate::scaled::ScaledRefusal) -> Stop {
    use crate::scaled::{QuotientRefusal, ScaledRefusal};
    match refusal {
        ScaledRefusal::OutsideDeclaredScale | ScaledRefusal::Quotient(QuotientRefusal::Inexact) => {
            Stop::Trap(TrapSite {
                at,
                kind: TrapKind::RoundingRequired,
            })
        }
        ScaledRefusal::Quotient(QuotientRefusal::ZeroDivisor) => Stop::Trap(TrapSite {
            at,
            kind: TrapKind::DivByZero,
        }),
        ScaledRefusal::Quotient(QuotientRefusal::Overflow)
        | ScaledRefusal::DecimalRange
        | ScaledRefusal::ScaledCoefficientOverflow
        | ScaledRefusal::ProductOverflow
        | ScaledRefusal::DividendOverflow
        | ScaledRefusal::DivisorOverflow
        | ScaledRefusal::DivisionScaleOverflow
        | ScaledRefusal::ExactScaleOverflow
        | ScaledRefusal::ExactScaleExceeded
        | ScaledRefusal::ExactCoefficientOverflow => Stop::Trap(TrapSite {
            at,
            kind: TrapKind::Overflow,
        }),
        ScaledRefusal::RoundingUndeclared
        | ScaledRefusal::InvalidSiteScale
        | ScaledRefusal::NeedsRoundingSite
        | ScaledRefusal::UnsupportedExactOperation
        | ScaledRefusal::UnsupportedScaledOperation => Stop::Internal("scaled binary refusal"),
    }
}

struct Machine<'a> {
    compiled: &'a CompiledProgram,
    inputs: &'a ValidatedInputs,
    elide_mode: ElideMode<'a>,
    tzdb: &'a dyn TimeZoneResolver,
    slots: &'a mut [FrameSlot],
    fold_borrows: Vec<&'a Value>,
    indexes: BTreeMap<ValueId, lists::Index<'a>>,
    fuel: crate::fuel::TurnFuel,
    executed: ExecutedMask,
}

impl<'a> Machine<'a> {
    #[inline]
    fn charge(&mut self, units: u64) -> Result<(), Stop> {
        self.fuel
            .charge(units)
            .map_err(|exhausted| Stop::Fuel(exhausted.used))
    }

    #[inline]
    fn charge_steps(&mut self, steps: u64, width: u64) -> Result<(), Stop> {
        if steps == 0 {
            return Ok(());
        }
        let remaining = self.fuel.remaining();
        if let Some(total) = steps.checked_mul(width)
            && total <= remaining
        {
            return self.charge(total);
        }
        let steps_to_exceed = remaining.checked_div(width).unwrap_or(0).saturating_add(1);
        let actual = steps_to_exceed.min(steps);
        let Some(units) = actual.checked_mul(width) else {
            self.charge(1)?;
            self.charge(u64::MAX)?;
            return Err(Stop::Fuel(u64::MAX));
        };
        self.charge(units)
    }

    #[inline]
    fn slot_as_ref<'s>(&'s self, slot: &'s FrameSlot) -> Option<&'s Value> {
        match slot {
            FrameSlot::Empty | FrameSlot::TupleRecord { .. } => None,
            FrameSlot::Const(idx) => self.compiled.consts.get(usize::try_from(*idx).ok()?),
            FrameSlot::Param(idx) => self.inputs.params.get(usize::try_from(*idx).ok()?),
            FrameSlot::Read(idx) => self
                .inputs
                .dense_reads
                .get(usize::try_from(*idx).ok()?)
                .and_then(Option::as_ref),
            FrameSlot::FoldBorrow(idx) => self.fold_borrows.get(usize::from(*idx)).copied(),
            FrameSlot::Owned(value) | FrameSlot::OwnedList { value, .. } => Some(value),
        }
    }

    #[inline]
    fn borrowed_slot_ref(&self, slot: usize) -> Option<&'a Value> {
        match self.slots.get(slot)? {
            FrameSlot::Const(idx) => self.compiled.consts.get(usize::try_from(*idx).ok()?),
            FrameSlot::Param(idx) => self.inputs.params.get(usize::try_from(*idx).ok()?),
            FrameSlot::Read(idx) => self
                .inputs
                .dense_reads
                .get(usize::try_from(*idx).ok()?)
                .and_then(Option::as_ref),
            FrameSlot::FoldBorrow(idx) => self.fold_borrows.get(usize::from(*idx)).copied(),
            FrameSlot::Empty
            | FrameSlot::Owned(_)
            | FrameSlot::OwnedList { .. }
            | FrameSlot::TupleRecord { .. } => None,
        }
    }

    #[inline]
    fn slot_into_value(&self, slot: FrameSlot) -> Option<Value> {
        match slot {
            FrameSlot::Empty => None,
            FrameSlot::Const(idx) => self
                .compiled
                .consts
                .get(usize::try_from(idx).ok()?)
                .cloned(),
            FrameSlot::Param(idx) => self.inputs.params.get(usize::try_from(idx).ok()?).cloned(),
            FrameSlot::Read(idx) => self
                .inputs
                .dense_reads
                .get(usize::try_from(idx).ok()?)
                .and_then(Option::as_ref)
                .cloned(),
            FrameSlot::FoldBorrow(idx) => self.fold_borrows.get(usize::from(idx)).copied().cloned(),
            FrameSlot::Owned(value) | FrameSlot::OwnedList { value, .. } => Some(value),
            FrameSlot::TupleRecord { schema, values } => {
                materialize_tuple_record(self.compiled, schema, values)
            }
        }
    }

    #[inline]
    fn materialize_slot(&mut self, slot: usize) -> Result<(), Stop> {
        if matches!(self.slots.get(slot), Some(FrameSlot::TupleRecord { .. })) {
            let taken = self.take_slot(slot);
            if let FrameSlot::TupleRecord { schema, values } = taken {
                let record = materialize_tuple_record(self.compiled, schema, values)
                    .ok_or(Stop::Internal("record schema"))?;
                self.set_slot(slot, FrameSlot::Owned(record))?;
            }
        }
        Ok(())
    }

    #[inline]
    fn get_slot(&self, slot: usize) -> Result<&Value, Stop> {
        let cell = self
            .slots
            .get(slot)
            .ok_or(Stop::Internal("unbound value"))?;
        self.slot_as_ref(cell)
            .ok_or(Stop::Internal("unbound value"))
    }

    #[inline]
    fn get_slot_cloned(&mut self, slot: usize) -> Result<Value, Stop> {
        self.materialize_slot(slot)?;
        self.get_slot(slot).cloned()
    }

    #[inline]
    fn take_slot(&mut self, slot: usize) -> FrameSlot {
        self.slots.get_mut(slot).map_or(FrameSlot::Empty, |cell| {
            std::mem::replace(cell, FrameSlot::Empty)
        })
    }

    #[inline]
    fn set_slot(&mut self, slot: usize, value: FrameSlot) -> Result<(), Stop> {
        let cell = self
            .slots
            .get_mut(slot)
            .ok_or(Stop::Internal("unbound value"))?;
        *cell = value;
        Ok(())
    }

    fn take_block_result(&mut self, block: &CompiledBlock) -> Result<FrameSlot, Stop> {
        let cell = self
            .slots
            .get_mut(block.result)
            .ok_or(Stop::Internal("unbound value"))?;
        match cell {
            FrameSlot::Empty => Err(Stop::Internal("unbound value")),
            FrameSlot::Const(idx) => Ok(FrameSlot::Const(*idx)),
            FrameSlot::Param(idx) => Ok(FrameSlot::Param(*idx)),
            FrameSlot::Read(idx) => Ok(FrameSlot::Read(*idx)),
            FrameSlot::FoldBorrow(idx) => Ok(FrameSlot::FoldBorrow(*idx)),
            FrameSlot::Owned(_) | FrameSlot::OwnedList { .. } | FrameSlot::TupleRecord { .. }
                if block.result_is_local =>
            {
                Ok(std::mem::replace(cell, FrameSlot::Empty))
            }
            FrameSlot::Owned(value) | FrameSlot::OwnedList { value, .. } => {
                Ok(FrameSlot::Owned(value.clone()))
            }
            FrameSlot::TupleRecord { schema, values } => Ok(FrameSlot::TupleRecord {
                schema: *schema,
                values: values.clone(),
            }),
        }
    }

    fn block(&mut self, block: &'a CompiledBlock) -> Result<FrameSlot, Stop> {
        for binding in &block.lets {
            self.charge(binding.fuel_cost)?;
            let raw = self.op(binding)?;
            let elided = self.elide_mode.is_elided(binding);
            let slot_val = if binding.conform == crate::compiled::ConformCheck::Skip
                || (elided && matches!(self.slot_as_ref(&raw), Some(Value::Int(_))))
            {
                raw
            } else {
                let owned = self
                    .slot_into_value(raw)
                    .ok_or(Stop::Internal("unbound value"))?;
                let conformed =
                    conform(owned, &binding.ty).map_err(|error| fault(binding.id, error))?;
                FrameSlot::Owned(conformed)
            };
            self.set_slot(binding.slot, slot_val)?;
        }
        self.take_block_result(block)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "exhaustive single-level dispatch over all CompiledOp variants"
    )]
    fn op(&mut self, binding: &'a CompiledLet) -> Result<FrameSlot, Stop> {
        let at = binding.id;
        match &binding.op {
            CompiledOp::Const(idx) => Ok(FrameSlot::Const(*idx)),
            CompiledOp::Param(index) => {
                if *index >= self.inputs.params.len() {
                    return Err(Stop::Internal("param"));
                }
                let idx = u32::try_from(*index).map_err(|_err| Stop::Internal("param"))?;
                Ok(FrameSlot::Param(idx))
            }
            CompiledOp::Read { read_id, optional } => {
                self.executed.mark_read(*read_id);
                let found = self
                    .inputs
                    .dense_reads
                    .get(*read_id)
                    .and_then(Option::as_ref);
                match (found, *optional) {
                    (Some(value), true) => {
                        Ok(FrameSlot::Owned(Value::Some(Box::new(value.clone()))))
                    }
                    (Some(_), false) => {
                        let idx =
                            u32::try_from(*read_id).map_err(|_err| Stop::Internal("read id"))?;
                        Ok(FrameSlot::Read(idx))
                    }
                    (None, true) => Ok(FrameSlot::Owned(Value::None)),
                    (None, false) => Err(Stop::Internal("missing read")),
                }
            }
            CompiledOp::Exists { read_id } => {
                self.executed.mark_exists(*read_id);
                let present = self
                    .inputs
                    .dense_reads
                    .get(*read_id)
                    .is_some_and(Option::is_some);
                Ok(FrameSlot::Owned(Value::Bool(present)))
            }
            CompiledOp::Un { .. }
            | CompiledOp::Bin { .. }
            | CompiledOp::Div { .. }
            | CompiledOp::ScaledBinary { .. }
            | CompiledOp::StartsWith { .. }
            | CompiledOp::Take { .. } => self.scalar_op(binding).map(FrameSlot::Owned),
            CompiledOp::DateAddMonths { .. }
            | CompiledOp::IntervalsOverlap { .. }
            | CompiledOp::DaysBetween { .. }
            | CompiledOp::SecondsBetween { .. }
            | CompiledOp::AddDays { .. }
            | CompiledOp::AddSeconds { .. }
            | CompiledOp::ResolveLocalTimestamp { .. } => {
                self.temporal_op(binding).map(FrameSlot::Owned)
            }
            CompiledOp::Record { .. }
            | CompiledOp::List { .. }
            | CompiledOp::ListConcat { .. }
            | CompiledOp::Tokens { .. }
            | CompiledOp::Tally { .. }
            | CompiledOp::Field { .. } => self.aggregate_op(binding),
            CompiledOp::If {
                cond,
                then,
                otherwise,
            } => {
                let taken = *self.get_slot(*cond)? == Value::Bool(true);
                self.block(if taken { then } else { otherwise })
            }
            CompiledOp::Match { table, scrutinees } => self.matching(at, *table, scrutinees),
            CompiledOp::ListQuery {
                list,
                query,
                operand,
                per_item,
            } => self
                .list_query(at, *list, query, *operand, *per_item)
                .map(FrameSlot::Owned),
            CompiledOp::AgreeBy {
                list,
                fields,
                elem,
                step,
                per_item,
            } => self
                .agree_by(*list, fields, *elem, step, *per_item)
                .map(FrameSlot::Owned),
            CompiledOp::Fold {
                list,
                init,
                acc,
                elem,
                step,
                per_item,
                step_reads_list,
                step_result_same_ty,
            } => self.fold(
                binding,
                (*list, *init),
                (*acc, *elem),
                step,
                *per_item,
                (*step_reads_list, *step_result_same_ty),
            ),
            CompiledOp::Unwrap { value } => self.unwrap_value(at, *value).map(FrameSlot::Owned),
            CompiledOp::CopySlot { value } => match self.slots.get(*value) {
                Some(FrameSlot::Const(idx)) => Ok(FrameSlot::Const(*idx)),
                Some(FrameSlot::Param(idx)) => Ok(FrameSlot::Param(*idx)),
                Some(FrameSlot::Read(idx)) => Ok(FrameSlot::Read(*idx)),
                Some(FrameSlot::FoldBorrow(idx)) => Ok(FrameSlot::FoldBorrow(*idx)),
                Some(FrameSlot::Owned(v) | FrameSlot::OwnedList { value: v, .. }) => {
                    Ok(FrameSlot::Owned(v.clone()))
                }
                Some(FrameSlot::TupleRecord { schema, values }) => Ok(FrameSlot::TupleRecord {
                    schema: *schema,
                    values: values.clone(),
                }),
                Some(FrameSlot::Empty) | None => Err(Stop::Internal("unbound value")),
            },
            CompiledOp::ReadSetting {
                key,
                as_of,
                optional,
            } => self
                .setting(binding.id, key, *as_of, *optional)
                .map(FrameSlot::Owned),
        }
    }

    fn scalar_op(&mut self, binding: &CompiledLet) -> Result<Value, Stop> {
        let lift = |error: Fault| fault(binding.id, error);
        match &binding.op {
            CompiledOp::Un { fun, arg } => {
                self.materialize_slot(*arg)?;
                ops::unary_value(*fun, self.get_slot(*arg)?).map_err(lift)
            }
            CompiledOp::Bin { fun, lhs, rhs } => {
                self.materialize_slot(*lhs)?;
                self.materialize_slot(*rhs)?;
                ops::binary_value(
                    *fun,
                    self.get_slot(*lhs)?,
                    self.get_slot(*rhs)?,
                    &binding.ty,
                )
                .map_err(lift)
            }
            CompiledOp::Div {
                num,
                den,
                rounding,
                scale,
            } => ops::divide_value(
                (self.get_slot(*num)?, self.get_slot(*den)?),
                (*scale, *rounding),
                &binding.ty,
            )
            .map_err(lift),
            CompiledOp::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => self.scaled_binary(binding.id, *fun, (*lhs, *rhs), (*scale, *rounding)),
            CompiledOp::StartsWith { text, prefix } => {
                ops::eval_starts_with((self.get_slot(*text)?, self.get_slot(*prefix)?))
                    .map_err(lift)
            }
            CompiledOp::Take { text, count } => {
                ops::eval_take(self.get_slot(*text)?, *count).map_err(lift)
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
            | CompiledOp::Record { .. }
            | CompiledOp::List { .. }
            | CompiledOp::ListConcat { .. }
            | CompiledOp::Tokens { .. }
            | CompiledOp::Tally { .. }
            | CompiledOp::ListQuery { .. }
            | CompiledOp::Field { .. }
            | CompiledOp::If { .. }
            | CompiledOp::Match { .. }
            | CompiledOp::Fold { .. }
            | CompiledOp::AgreeBy { .. }
            | CompiledOp::Unwrap { .. }
            | CompiledOp::CopySlot { .. }
            | CompiledOp::ReadSetting { .. } => Err(Stop::Internal("scalar op")),
        }
    }

    fn temporal_op(&self, binding: &CompiledLet) -> Result<Value, Stop> {
        let lift = |error: Fault| fault(binding.id, error);
        match &binding.op {
            CompiledOp::DateAddMonths { date, months, mode } => {
                let (Value::Date(date), Value::Int(months)) =
                    (self.get_slot(*date)?, self.get_slot(*months)?)
                else {
                    return Err(Stop::Internal("date operands"));
                };
                value::add_months(*date, *months, *mode)
                    .map(Value::Date)
                    .map_err(|kind| lift(Fault::Trap(kind)))
            }
            CompiledOp::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => ops::eval_intervals_overlap((
                self.get_slot(*a_start)?,
                self.get_slot(*a_end)?,
                self.get_slot(*b_start)?,
                self.get_slot(*b_end)?,
            ))
            .map_err(lift),
            CompiledOp::DaysBetween { from, to } => {
                ops::eval_days_between((self.get_slot(*from)?, self.get_slot(*to)?)).map_err(lift)
            }
            CompiledOp::SecondsBetween { from, to } => {
                ops::eval_seconds_between((self.get_slot(*from)?, self.get_slot(*to)?))
                    .map_err(lift)
            }
            CompiledOp::AddDays { date, days } => {
                ops::eval_add_days((self.get_slot(*date)?, self.get_slot(*days)?)).map_err(lift)
            }
            CompiledOp::AddSeconds { instant, seconds } => {
                ops::eval_add_seconds((self.get_slot(*instant)?, self.get_slot(*seconds)?))
                    .map_err(lift)
            }
            CompiledOp::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => temporal::eval_resolve_local_timestamp(
                (
                    self.get_slot(*local)?,
                    self.get_slot(*zone)?,
                    self.get_slot(*policy)?,
                ),
                self.tzdb,
            )
            .map_err(lift),
            CompiledOp::Const(_)
            | CompiledOp::Param(_)
            | CompiledOp::Read { .. }
            | CompiledOp::Exists { .. }
            | CompiledOp::Un { .. }
            | CompiledOp::Bin { .. }
            | CompiledOp::Div { .. }
            | CompiledOp::ScaledBinary { .. }
            | CompiledOp::StartsWith { .. }
            | CompiledOp::Take { .. }
            | CompiledOp::Tokens { .. }
            | CompiledOp::If { .. }
            | CompiledOp::Match { .. }
            | CompiledOp::Fold { .. }
            | CompiledOp::AgreeBy { .. }
            | CompiledOp::Unwrap { .. }
            | CompiledOp::Record { .. }
            | CompiledOp::List { .. }
            | CompiledOp::ListConcat { .. }
            | CompiledOp::Tally { .. }
            | CompiledOp::ListQuery { .. }
            | CompiledOp::Field { .. }
            | CompiledOp::CopySlot { .. }
            | CompiledOp::ReadSetting { .. } => Err(Stop::Internal("temporal op")),
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "exhaustive dispatch over all aggregate CompiledOp variants"
    )]
    fn aggregate_op(&mut self, binding: &CompiledLet) -> Result<FrameSlot, Stop> {
        let lift = |error: Fault| fault(binding.id, error);
        match &binding.op {
            CompiledOp::Tokens {
                text,
                max_count,
                max_bytes,
                item_cap,
                byte_cap,
            } => tokens::evaluate(
                self.get_slot(*text)?,
                (*max_count, *max_bytes),
                (*item_cap, *byte_cap),
            )
            .map(FrameSlot::Owned)
            .map_err(lift),
            CompiledOp::Record {
                schema_id,
                field_slots,
            } => {
                let mut values = Vec::with_capacity(field_slots.len());
                if let CompiledType::Record(members) = &binding.ty
                    && members.len() == field_slots.len()
                {
                    for (&slot, field_ty) in field_slots.iter().zip(members.values()) {
                        let raw = self.get_slot_cloned(slot)?;
                        let conformed =
                            conform(raw, field_ty).map_err(|error| fault(binding.id, error))?;
                        values.push(conformed);
                    }
                    return Ok(FrameSlot::TupleRecord {
                        schema: *schema_id,
                        values,
                    });
                }
                for &slot in field_slots {
                    values.push(self.get_slot_cloned(slot)?);
                }
                Ok(FrameSlot::TupleRecord {
                    schema: *schema_id,
                    values,
                })
            }
            CompiledOp::List { items } => self.list(binding, items),
            CompiledOp::ListConcat {
                lhs,
                rhs,
                lhs_last_use,
                lhs_same_elem,
            } => self.list_concat(binding, (*lhs, *rhs), (*lhs_last_use, *lhs_same_elem)),
            CompiledOp::Tally {
                list,
                filter,
                measure,
            } => {
                self.materialize_slot(*list)?;
                if let Some(f) = filter {
                    self.materialize_slot(f.rhs)?;
                }
                if let CompiledTallyMeasure::SumCompare { rhs, .. } = measure {
                    self.materialize_slot(*rhs)?;
                }
                let filter = match filter {
                    Some(f) => Some((f, self.get_slot(f.rhs)?)),
                    None => None,
                };
                let rhs = match measure {
                    CompiledTallyMeasure::Count => None,
                    CompiledTallyMeasure::SumCompare { rhs, .. } => Some(self.get_slot(*rhs)?),
                };
                tally::evaluate(self.get_slot(*list)?, filter, (measure, rhs))
                    .map(FrameSlot::Owned)
                    .map_err(lift)
            }
            CompiledOp::Field {
                record,
                field,
                field_idx,
            } => {
                if let Some(FrameSlot::TupleRecord { values, .. }) = self.slots.get(*record)
                    && let Some(idx) = *field_idx
                    && let Some(val) = values.get(idx)
                {
                    return Ok(FrameSlot::Owned(val.clone()));
                }
                self.materialize_slot(*record)?;
                let Value::Record(fields) = self.get_slot(*record)? else {
                    return Err(Stop::Internal("field"));
                };
                fields
                    .get(field)
                    .cloned()
                    .map(FrameSlot::Owned)
                    .ok_or(Stop::Internal("field"))
            }
            CompiledOp::Const(_)
            | CompiledOp::Param(_)
            | CompiledOp::Read { .. }
            | CompiledOp::Exists { .. }
            | CompiledOp::Un { .. }
            | CompiledOp::Bin { .. }
            | CompiledOp::Div { .. }
            | CompiledOp::ScaledBinary { .. }
            | CompiledOp::DateAddMonths { .. }
            | CompiledOp::IntervalsOverlap { .. }
            | CompiledOp::StartsWith { .. }
            | CompiledOp::Take { .. }
            | CompiledOp::DaysBetween { .. }
            | CompiledOp::SecondsBetween { .. }
            | CompiledOp::AddDays { .. }
            | CompiledOp::AddSeconds { .. }
            | CompiledOp::ResolveLocalTimestamp { .. }
            | CompiledOp::If { .. }
            | CompiledOp::Match { .. }
            | CompiledOp::Fold { .. }
            | CompiledOp::AgreeBy { .. }
            | CompiledOp::ListQuery { .. }
            | CompiledOp::Unwrap { .. }
            | CompiledOp::CopySlot { .. }
            | CompiledOp::ReadSetting { .. } => Err(Stop::Internal("aggregate op")),
        }
    }

    fn list(&mut self, binding: &CompiledLet, items: &[usize]) -> Result<FrameSlot, Stop> {
        let CompiledType::List { elem, item_cap } = &binding.ty else {
            return Err(Stop::Internal("list type"));
        };
        let limits = norn_ir::ValueLimits::DEFAULT;
        let too_long = || fault(binding.id, TrapKind::ListTooLong.into());
        let Ok(count) = u32::try_from(items.len()) else {
            return Err(too_long());
        };
        if count > *item_cap {
            return Err(too_long());
        }
        let initial_budget =
            list_canonical_budget(count, limits.hard_collection_max_canonical_bytes);
        let mut remaining = initial_budget;
        let mut out = Vec::with_capacity(items.len());
        let mut checked = BTreeSet::new();
        for &slot in items {
            if remaining.is_none() && !checked.insert(slot) {
                continue;
            }
            let raw = self.get_slot_cloned(slot)?;
            let item = conform(raw, elem).map_err(|error| fault(binding.id, error))?;
            remaining = consume_list_item_bytes(remaining, &item);
            if remaining.is_some() {
                out.push(item);
            }
        }
        let final_rem = remaining.ok_or_else(too_long)?;
        let payload_bytes = initial_budget.unwrap_or(0).saturating_sub(final_rem);
        Ok(FrameSlot::OwnedList {
            value: Value::List(out),
            payload_bytes,
        })
    }

    #[allow(
        clippy::too_many_lines,
        reason = "in-place O(1) append fast path plus general fallback preserving exact trap and byte-limit precedence"
    )]
    fn list_concat(
        &mut self,
        binding: &CompiledLet,
        (lhs, rhs): (usize, usize),
        (lhs_last_use, lhs_same_elem): (bool, bool),
    ) -> Result<FrameSlot, Stop> {
        let CompiledType::List { elem, item_cap } = &binding.ty else {
            return Err(Stop::Internal("list concat type"));
        };
        let limits = norn_ir::ValueLimits::DEFAULT;
        let too_long = || fault(binding.id, TrapKind::ListTooLong.into());

        if lhs_last_use
            && lhs_same_elem
            && lhs != rhs
            && matches!(
                self.slots.get(lhs),
                Some(FrameSlot::OwnedList {
                    value: Value::List(_),
                    ..
                })
            )
        {
            let right_len = match self.get_slot(rhs)? {
                Value::List(right) => right.len(),
                Value::Bool(_)
                | Value::Int(_)
                | Value::Dec(_)
                | Value::Text(_)
                | Value::Date(_)
                | Value::Instant(_)
                | Value::Duration(_)
                | Value::None
                | Value::Some(_)
                | Value::Record(_)
                | Value::Json(_) => return Err(Stop::Internal("list concat operands")),
            };
            let FrameSlot::OwnedList {
                value: Value::List(mut out),
                payload_bytes: left_bytes,
            } = self.take_slot(lhs)
            else {
                return Err(Stop::Internal("list concat operands"));
            };
            let total_len = out.len().checked_add(right_len).ok_or_else(too_long)?;
            let Ok(count) = u32::try_from(total_len) else {
                return Err(too_long());
            };
            if count > *item_cap {
                return Err(too_long());
            }
            let initial_budget =
                list_canonical_budget(count, limits.hard_collection_max_canonical_bytes);
            let mut remaining = initial_budget.and_then(|budget| budget.checked_sub(left_bytes));
            if remaining.is_some() {
                out.reserve(right_len);
            } else {
                out.clear();
            }
            let Value::List(right) = self.get_slot(rhs)? else {
                return Err(Stop::Internal("list concat operands"));
            };
            for raw in right {
                let item = conform(raw.clone(), elem).map_err(|error| fault(binding.id, error))?;
                remaining = consume_list_item_bytes(remaining, &item);
                if remaining.is_some() {
                    out.push(item);
                } else {
                    out.clear();
                }
            }
            let final_rem = remaining.ok_or_else(too_long)?;
            let payload_bytes = initial_budget.unwrap_or(0).saturating_sub(final_rem);
            return Ok(FrameSlot::OwnedList {
                value: Value::List(out),
                payload_bytes,
            });
        }

        let (Value::List(left), Value::List(right)) = (self.get_slot(lhs)?, self.get_slot(rhs)?)
        else {
            return Err(Stop::Internal("list concat operands"));
        };
        let total_len = left.len().checked_add(right.len()).ok_or_else(too_long)?;
        let Ok(count) = u32::try_from(total_len) else {
            return Err(too_long());
        };
        if count > *item_cap {
            return Err(too_long());
        }
        let initial_budget =
            list_canonical_budget(count, limits.hard_collection_max_canonical_bytes);
        let mut remaining = initial_budget;
        let mut out = Vec::with_capacity(total_len);
        for raw in left.iter().chain(right) {
            let item = conform(raw.clone(), elem).map_err(|error| fault(binding.id, error))?;
            remaining = consume_list_item_bytes(remaining, &item);
            if remaining.is_some() {
                out.push(item);
            } else {
                out.clear();
            }
        }
        let final_rem = remaining.ok_or_else(too_long)?;
        let payload_bytes = initial_budget.unwrap_or(0).saturating_sub(final_rem);
        Ok(FrameSlot::OwnedList {
            value: Value::List(out),
            payload_bytes,
        })
    }

    fn scaled_binary(
        &self,
        at: ValueId,
        fun: ScaledOp,
        (lhs, rhs): (usize, usize),
        (scale, rounding): (u8, Rounding),
    ) -> Result<Value, Stop> {
        if scale > crate::scaled::MAX_SCALED_SCALE {
            return Err(Stop::Internal("scaled binary scale"));
        }
        let left = scaled_operand(self.get_slot(lhs)?)?;
        let right = scaled_operand(self.get_slot(rhs)?)?;
        let result = crate::scaled::binary(fun, left, right, scale, rounding)
            .map_err(|refusal| scaled_refusal(at, refusal))?;
        Ok(Value::Dec(result))
    }

    fn unwrap_value(&mut self, at: ValueId, value: usize) -> Result<Value, Stop> {
        self.materialize_slot(value)?;
        match self.get_slot(value)? {
            Value::Some(inner) => Ok((**inner).clone()),
            Value::None => Err(fault(at, Fault::Trap(TrapKind::UnwrapNone))),
            Value::Bool(_)
            | Value::Int(_)
            | Value::Dec(_)
            | Value::Text(_)
            | Value::Date(_)
            | Value::Instant(_)
            | Value::Duration(_)
            | Value::List(_)
            | Value::Record(_)
            | Value::Json(_) => Err(Stop::Internal("unwrap")),
        }
    }

    fn setting(
        &self,
        at: ValueId,
        key: &str,
        as_of: Option<usize>,
        optional: bool,
    ) -> Result<Value, Stop> {
        let on = match as_of {
            Some(slot) => {
                let Value::Date(date) = self.get_slot(slot)? else {
                    return Err(Stop::Internal("setting date"));
                };
                Some(*date)
            }
            None => None,
        };
        let found = self
            .inputs
            .settings
            .as_ref()
            .and_then(|settings| settings.active(key, on))
            .cloned();
        match (found, optional) {
            (Some(value), true) => Ok(Value::Some(Box::new(value))),
            (Some(value), false) => Ok(value),
            (None, true) => Ok(Value::None),
            (None, false) => Err(fault(at, Fault::Trap(TrapKind::SettingMissing))),
        }
    }
}
