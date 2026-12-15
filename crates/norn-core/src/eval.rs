//! The pure, fuel-metered evaluator over an admitted program and validated
//! inputs. It charges each binding the same constant the analyzer bounded,
//! so the observed fuel never exceeds the static bound.

mod control;
mod inputs;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Rounding;
use norn_ir::v2::core::{ElisionCertificate, Footprint, ScaledOp, TrapKind, TrapSite};
use norn_ir::v2::idx::ValueId;

use crate::abs::{Fault, conform, core_item_bytes_within};
use crate::check::AdmittedCore;
use crate::compiled::{
    CompiledBlock, CompiledLet, CompiledOp, CompiledProgram, CompiledTallyMeasure, CompiledType,
};
use crate::tzdb::{PinnedTzdb, TimeZoneResolver};
use crate::value::Value;
use crate::{ops, tally, temporal, tokens, value};

pub use inputs::{ContractError, ValidatedInputs};

/// How an evaluation ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalExit {
    Value(Value),
    Trap(TrapSite),
    /// The fuel spent passed the evaluation's budget.
    OutOfFuel,
}

/// One evaluation: its exit, the paths it read, and the fuel it spent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalReport {
    pub exit: EvalExit,
    pub executed_reads: Footprint,
    pub fuel_used: u64,
}

/// Evaluate `core` on `inputs`.
///
/// # Errors
///
/// [`ContractError::ProgramMismatch`] when `inputs` were validated for
/// another program, or [`ContractError::Internal`] when an admission
/// invariant fails.
pub fn eval(core: &AdmittedCore, inputs: &ValidatedInputs) -> Result<EvalReport, ContractError> {
    run(
        core,
        inputs,
        ElideMode::None,
        core.budget(),
        PinnedTzdb::v2025b(),
    )
}

/// Evaluate `core` on `inputs` under an effective fuel budget of
/// `core.budget().min(limit)` and the default pinned `2025b` timezone database.
///
/// Every fuel charge (including fold iterations and match arms) is checked
/// against that cap; exceeding it stops immediately with
/// [`EvalExit::OutOfFuel`], preserving [`EvalReport::fuel_used`] (including the
/// attempted charge) and performing no further reads or evaluation.
///
/// # Errors
///
/// [`ContractError::ProgramMismatch`] when `inputs` were validated for
/// another program, or [`ContractError::Internal`] when an admission
/// invariant fails.
pub fn eval_with_budget(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    limit: u64,
) -> Result<EvalReport, ContractError> {
    eval_with_budget_in(core, inputs, limit, PinnedTzdb::v2025b())
}

/// Evaluate `core` on `inputs` under an effective fuel budget of
/// `core.budget().min(limit)`, resolving every `ResolveLocalTimestamp`
/// operation (including nested branches, match arms, guards, and folds)
/// strictly against `tzdb` with no fallback to [`PinnedTzdb::v2025b`].
///
/// Callers that pin a specific timezone bundle digest verify
/// [`TimeZoneResolver::sha256`] separately.
///
/// # Errors
///
/// [`ContractError::ProgramMismatch`] when `inputs` were validated for
/// another program, or [`ContractError::Internal`] when an admission
/// invariant fails.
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
    )
}

/// Evaluate `core` on `inputs`, skipping the declared-range check of each
/// site `certificate` proves elidable. Every other check stays enforced, and
/// the report equals [`eval`]'s on every input.
///
/// # Errors
///
/// [`ContractError::ElisionCertificate`] unless [`AdmittedCore::certifies`]
/// the certificate, else as [`eval`].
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
    run(core, inputs, mode, core.budget(), PinnedTzdb::v2025b())
}

#[derive(Clone, Copy)]
enum ElideMode<'a> {
    None,
    AllProven,
    Subset(&'a BTreeSet<ValueId>),
}

impl ElideMode<'_> {
    #[inline]
    fn is_elided(self, binding: &CompiledLet) -> bool {
        match self {
            Self::None => false,
            Self::AllProven => binding.proven_elidable,
            Self::Subset(set) => binding.proven_elidable && set.contains(&binding.id),
        }
    }
}

enum Slot<'a> {
    Empty,
    Borrowed(&'a Value),
    Owned(Value),
}

impl Slot<'_> {
    #[inline]
    const fn as_ref(&self) -> Option<&Value> {
        match self {
            Self::Empty => None,
            Self::Borrowed(value) => Some(value),
            Self::Owned(value) => Some(value),
        }
    }

    #[inline]
    fn into_value(self) -> Option<Value> {
        match self {
            Self::Empty => None,
            Self::Borrowed(value) => Some(value.clone()),
            Self::Owned(value) => Some(value),
        }
    }
}

fn run(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elide_mode: ElideMode<'_>,
    budget: u64,
    tzdb: &dyn TimeZoneResolver,
) -> Result<EvalReport, ContractError> {
    if inputs.core_digest != *core.digest() {
        return Err(ContractError::ProgramMismatch);
    }
    let compiled = core.compiled();
    let mut slots = Vec::with_capacity(compiled.num_slots);
    slots.resize_with(compiled.num_slots, || Slot::Empty);
    let mut machine = Machine {
        compiled,
        inputs,
        elide_mode,
        budget,
        tzdb,
        slots,
        fuel: 0,
        executed: None,
    };
    let exit = match machine.block(&compiled.body) {
        Ok(slot) => {
            let value = slot
                .into_value()
                .ok_or(ContractError::Internal("unbound value"))?;
            EvalExit::Value(value)
        }
        Err(Stop::Trap(site)) => EvalExit::Trap(site),
        Err(Stop::Fuel) => EvalExit::OutOfFuel,
        Err(Stop::Internal(why)) => return Err(ContractError::Internal(why)),
    };
    Ok(EvalReport {
        exit,
        executed_reads: machine.executed.unwrap_or_default(),
        fuel_used: machine.fuel,
    })
}

enum Stop {
    Trap(TrapSite),
    Fuel,
    Internal(&'static str),
}

const fn fault(at: ValueId, fault: Fault) -> Stop {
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

fn scaled_operand(value: &Value) -> Result<crate::Dec, Stop> {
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

const fn scaled_refusal(at: ValueId, refusal: crate::scaled::ScaledRefusal) -> Stop {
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
    budget: u64,
    tzdb: &'a dyn TimeZoneResolver,
    slots: Vec<Slot<'a>>,
    fuel: u64,
    executed: Option<Footprint>,
}

impl<'a> Machine<'a> {
    #[inline]
    fn charge(&mut self, units: u64) -> Result<(), Stop> {
        self.fuel = self.fuel.saturating_add(units);
        if self.fuel > self.budget {
            Err(Stop::Fuel)
        } else {
            Ok(())
        }
    }

    #[inline]
    fn charge_steps(&mut self, steps: u64, width: u64) -> Result<(), Stop> {
        if steps == 0 {
            return Ok(());
        }
        let total = steps.saturating_mul(width);
        let next = self.fuel.saturating_add(total);
        if next <= self.budget {
            self.fuel = next;
            return Ok(());
        }
        let remaining = self.budget.saturating_sub(self.fuel);
        let steps_to_exceed = remaining.checked_div(width).unwrap_or(0).saturating_add(1);
        let actual = steps_to_exceed.min(steps);
        self.fuel = self.fuel.saturating_add(actual.saturating_mul(width));
        Err(Stop::Fuel)
    }

    #[inline]
    fn get_slot(&self, slot: usize) -> Result<&Value, Stop> {
        self.slots
            .get(slot)
            .and_then(Slot::as_ref)
            .ok_or(Stop::Internal("unbound value"))
    }

    #[inline]
    fn set_slot(&mut self, slot: usize, value: Slot<'a>) -> Result<(), Stop> {
        let cell = self
            .slots
            .get_mut(slot)
            .ok_or(Stop::Internal("unbound value"))?;
        *cell = value;
        Ok(())
    }

    fn take_block_result(&mut self, block: &CompiledBlock) -> Result<Slot<'a>, Stop> {
        let cell = self
            .slots
            .get_mut(block.result)
            .ok_or(Stop::Internal("unbound value"))?;
        match cell {
            Slot::Empty => Err(Stop::Internal("unbound value")),
            Slot::Borrowed(value) => Ok(Slot::Borrowed(value)),
            Slot::Owned(_) if block.result_is_local => Ok(std::mem::replace(cell, Slot::Empty)),
            Slot::Owned(value) => Ok(Slot::Owned(value.clone())),
        }
    }

    fn block(&mut self, block: &'a CompiledBlock) -> Result<Slot<'a>, Stop> {
        for binding in &block.lets {
            self.charge(binding.fuel_cost)?;
            let raw = self.op(binding)?;
            let elided = self.elide_mode.is_elided(binding);
            let slot_val = if binding.conform == crate::compiled::ConformCheck::Skip
                || (elided && matches!(raw.as_ref(), Some(Value::Int(_))))
            {
                raw
            } else {
                let owned = raw.into_value().ok_or(Stop::Internal("unbound value"))?;
                let conformed =
                    conform(owned, &binding.ty).map_err(|error| fault(binding.id, error))?;
                Slot::Owned(conformed)
            };
            self.set_slot(binding.slot, slot_val)?;
        }
        self.take_block_result(block)
    }

    fn op(&mut self, binding: &'a CompiledLet) -> Result<Slot<'a>, Stop> {
        let at = binding.id;
        match &binding.op {
            CompiledOp::Const(value) => Ok(Slot::Borrowed(value)),
            CompiledOp::Param(index) => self
                .inputs
                .params
                .get(*index)
                .map(Slot::Borrowed)
                .ok_or(Stop::Internal("param")),
            CompiledOp::Read { path, optional } => {
                self.executed
                    .get_or_insert_with(Footprint::default)
                    .reads
                    .insert(path.clone());
                match (self.inputs.reads.get(path), *optional) {
                    (Some(value), true) => Ok(Slot::Owned(Value::Some(Box::new(value.clone())))),
                    (Some(value), false) => Ok(Slot::Borrowed(value)),
                    (None, true) => Ok(Slot::Owned(Value::None)),
                    (None, false) => Err(Stop::Internal("missing read")),
                }
            }
            CompiledOp::Exists { path } => {
                self.executed
                    .get_or_insert_with(Footprint::default)
                    .exists
                    .insert(path.clone());
                Ok(Slot::Owned(Value::Bool(
                    self.inputs.reads.contains_key(path),
                )))
            }
            CompiledOp::Un { .. }
            | CompiledOp::Bin { .. }
            | CompiledOp::Div { .. }
            | CompiledOp::ScaledBinary { .. }
            | CompiledOp::StartsWith { .. }
            | CompiledOp::Take { .. } => self.scalar_op(binding).map(Slot::Owned),
            CompiledOp::DateAddMonths { .. }
            | CompiledOp::IntervalsOverlap { .. }
            | CompiledOp::DaysBetween { .. }
            | CompiledOp::SecondsBetween { .. }
            | CompiledOp::AddDays { .. }
            | CompiledOp::AddSeconds { .. }
            | CompiledOp::ResolveLocalTimestamp { .. } => {
                self.temporal_op(binding).map(Slot::Owned)
            }
            CompiledOp::Record { .. }
            | CompiledOp::List { .. }
            | CompiledOp::ListConcat { .. }
            | CompiledOp::Tokens { .. }
            | CompiledOp::Tally { .. }
            | CompiledOp::Field { .. } => self.aggregate_op(binding).map(Slot::Owned),
            CompiledOp::If {
                cond,
                then,
                otherwise,
            } => {
                let taken = *self.get_slot(*cond)? == Value::Bool(true);
                self.block(if taken { then } else { otherwise })
            }
            CompiledOp::Match { table, scrutinees } => self.matching(at, *table, scrutinees),
            CompiledOp::Fold {
                list,
                init,
                acc,
                elem,
                step,
                per_item,
                step_reads_list,
            } => self.fold(
                binding,
                (*list, *init),
                (*acc, *elem),
                step,
                *per_item,
                *step_reads_list,
            ),
            CompiledOp::Unwrap { value } => self.unwrap_value(at, *value).map(Slot::Owned),
            CompiledOp::CopySlot { value } => match self.slots.get(*value) {
                Some(Slot::Borrowed(v)) => Ok(Slot::Borrowed(v)),
                Some(Slot::Owned(v)) => Ok(Slot::Owned(v.clone())),
                Some(Slot::Empty) | None => Err(Stop::Internal("unbound value")),
            },
            CompiledOp::ReadSetting {
                key,
                as_of,
                optional,
            } => self
                .setting(binding.id, key, *as_of, *optional)
                .map(Slot::Owned),
        }
    }

    fn scalar_op(&self, binding: &CompiledLet) -> Result<Value, Stop> {
        let lift = |error: Fault| fault(binding.id, error);
        match &binding.op {
            CompiledOp::Un { fun, arg } => {
                ops::unary_value(*fun, self.get_slot(*arg)?).map_err(lift)
            }
            CompiledOp::Bin { fun, lhs, rhs } => ops::binary_value(
                *fun,
                self.get_slot(*lhs)?,
                self.get_slot(*rhs)?,
                &binding.ty,
            )
            .map_err(lift),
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
            | CompiledOp::Field { .. }
            | CompiledOp::If { .. }
            | CompiledOp::Match { .. }
            | CompiledOp::Fold { .. }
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
            | CompiledOp::Unwrap { .. }
            | CompiledOp::Record { .. }
            | CompiledOp::List { .. }
            | CompiledOp::ListConcat { .. }
            | CompiledOp::Tally { .. }
            | CompiledOp::Field { .. }
            | CompiledOp::CopySlot { .. }
            | CompiledOp::ReadSetting { .. } => Err(Stop::Internal("temporal op")),
        }
    }

    fn aggregate_op(&self, binding: &CompiledLet) -> Result<Value, Stop> {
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
            .map_err(lift),
            CompiledOp::Record { fields } => {
                let mut out = BTreeMap::new();
                for (name, slot) in fields {
                    out.insert(name.clone(), self.get_slot(*slot)?.clone());
                }
                Ok(Value::Record(out))
            }
            CompiledOp::List { items } => self.list(binding, items),
            CompiledOp::ListConcat { lhs, rhs } => self.list_concat(binding, *lhs, *rhs),
            CompiledOp::Tally {
                list,
                filter,
                measure,
            } => {
                let filter = match filter {
                    Some(f) => Some((f, self.get_slot(f.rhs)?)),
                    None => None,
                };
                let rhs = match measure {
                    CompiledTallyMeasure::Count => None,
                    CompiledTallyMeasure::SumCompare { rhs, .. } => Some(self.get_slot(*rhs)?),
                };
                tally::evaluate(self.get_slot(*list)?, filter, (measure, rhs)).map_err(lift)
            }
            CompiledOp::Field { record, field } => {
                let Value::Record(fields) = self.get_slot(*record)? else {
                    return Err(Stop::Internal("field"));
                };
                fields.get(field).cloned().ok_or(Stop::Internal("field"))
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
            | CompiledOp::Unwrap { .. }
            | CompiledOp::CopySlot { .. }
            | CompiledOp::ReadSetting { .. } => Err(Stop::Internal("aggregate op")),
        }
    }

    /// Conform elements before retaining them. Charge brackets and separators
    /// once, then each canonical payload. Even after overflow, later element
    /// traps must win over the aggregate size trap, as in ordinary conformance.
    fn list(&self, binding: &CompiledLet, items: &[usize]) -> Result<Value, Stop> {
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
        let mut remaining =
            list_canonical_budget(count, limits.hard_collection_max_canonical_bytes);
        let mut out = Vec::with_capacity(items.len());
        let mut checked = BTreeSet::new();
        for &slot in items {
            if remaining.is_none() && !checked.insert(slot) {
                continue;
            }
            let item = conform(self.get_slot(slot)?.clone(), elem)
                .map_err(|error| fault(binding.id, error))?;
            remaining = consume_list_item_bytes(remaining, &item);
            if remaining.is_some() {
                out.push(item);
            }
        }
        remaining.ok_or_else(too_long)?;
        Ok(Value::List(out))
    }

    fn list_concat(&self, binding: &CompiledLet, lhs: usize, rhs: usize) -> Result<Value, Stop> {
        let CompiledType::List { elem, item_cap } = &binding.ty else {
            return Err(Stop::Internal("list concat type"));
        };
        let (Value::List(left), Value::List(right)) = (self.get_slot(lhs)?, self.get_slot(rhs)?)
        else {
            return Err(Stop::Internal("list concat operands"));
        };
        let limits = norn_ir::ValueLimits::DEFAULT;
        let too_long = || fault(binding.id, TrapKind::ListTooLong.into());
        let total_len = left.len().checked_add(right.len()).ok_or_else(too_long)?;
        let Ok(count) = u32::try_from(total_len) else {
            return Err(too_long());
        };
        if count > *item_cap {
            return Err(too_long());
        }
        let mut remaining =
            list_canonical_budget(count, limits.hard_collection_max_canonical_bytes);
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
        remaining.ok_or_else(too_long)?;
        Ok(Value::List(out))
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

    fn unwrap_value(&self, at: ValueId, value: usize) -> Result<Value, Stop> {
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
