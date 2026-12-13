//! The pure, fuel-metered evaluator over an admitted program and validated
//! inputs. It charges each binding the same constant the analyzer bounded,
//! so the observed fuel never exceeds the static bound.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::Rounding;
use norn_ir::v2::core::{
    Block, ElisionCertificate, Footprint, Let, Op, ReadPath, ScaledOp, TrapKind, TrapSite,
};
use norn_ir::v2::idx::{Idx, TableId, ValueId};
use norn_ir::v2::matching::HitPolicyV3;
use norn_ir::v2::ty::CoreType;

use crate::abs::{Abs, Fault, conform};
use crate::check::AdmittedCore;
use crate::settings::Settings;
use crate::tzdb::{PinnedTzdb, TimeZoneResolver};
use crate::value::Value;
use crate::{ops, pat, tally, temporal, tokens, value};

/// Inputs that do not satisfy the admitted program's contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    ParamCount {
        expected: usize,
        actual: usize,
    },
    /// The parameter at this position is outside its declared type.
    ParamValue(usize),
    /// A non-optional read path with no snapshot value.
    MissingRead(ReadPath),
    /// A snapshot value outside the type its read declares.
    ReadValue(ReadPath),
    /// A snapshot path the program never reads.
    UnexpectedRead(ReadPath),
    /// The inputs were validated for another admitted program.
    ProgramMismatch,
    /// A version of this setting holds a value outside its read's type.
    SettingValue(String),
    /// Two versions of this setting are active on one date, or one is
    /// active on none.
    SettingOverlap(String),
    /// An elision certificate not sealed for the admitted program, or one
    /// naming a site admission did not prove; nothing is evaluated.
    ElisionCertificate,
    /// An invariant admission established did not hold.
    Internal(&'static str),
}

impl fmt::Display for ContractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ContractError {}

/// Parameters and a read snapshot checked against one admitted program, and
/// bound to that program's digest: [`eval`] refuses them for any other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedInputs {
    core_digest: [u8; 32],
    params: Vec<Value>,
    reads: BTreeMap<ReadPath, Value>,
    settings: Option<Settings>,
}

impl ValidatedInputs {
    /// Check `params` (in parameter order) and the `reads` snapshot against
    /// `core`. A snapshot holds each present property's value; a path a
    /// program only tests with `Exists` may hold any value.
    ///
    /// # Errors
    ///
    /// The first [`ContractError`].
    pub fn new(
        core: &AdmittedCore,
        params: Vec<Value>,
        reads: BTreeMap<ReadPath, Value>,
    ) -> Result<Self, ContractError> {
        if params.len() != core.params().len() {
            return Err(ContractError::ParamCount {
                expected: core.params().len(),
                actual: params.len(),
            });
        }
        if let Some(index) = params
            .iter()
            .zip(core.params())
            .position(|(value, abs)| !abs.contains(value))
        {
            return Err(ContractError::ParamValue(index));
        }
        for (path, value) in &reads {
            check_read(core, path, value)?;
        }
        for (path, ty) in core.read_types() {
            if !reads.contains_key(path) && !matches!(ty, CoreType::Option { .. }) {
                return Err(ContractError::MissingRead(path.clone()));
            }
        }
        Ok(Self {
            core_digest: *core.digest(),
            params,
            reads,
            settings: None,
        })
    }

    /// Bind the reviewed settings `core` reads, keeping only its keys. Every
    /// version must hold a value of its read's type, and no two versions of
    /// one key may be active on the same date.
    ///
    /// # Errors
    ///
    /// [`ContractError::ProgramMismatch`] for inputs of another program, or
    /// the first [`ContractError::SettingValue`] or
    /// [`ContractError::SettingOverlap`].
    pub fn with_settings(
        mut self,
        core: &AdmittedCore,
        mut settings: Settings,
    ) -> Result<Self, ContractError> {
        if self.core_digest != *core.digest() {
            return Err(ContractError::ProgramMismatch);
        }
        settings
            .versions
            .retain(|key, _| core.settings().contains_key(key));
        if let Some(key) = settings.ambiguous() {
            return Err(ContractError::SettingOverlap(key.to_owned()));
        }
        let outside = settings.versions.iter().find(|(key, versions)| {
            let abs = core
                .settings()
                .get(*key)
                .and_then(|ty| Abs::of(present_type(ty)).ok());
            abs.is_none_or(|abs| versions.iter().any(|version| !abs.contains(&version.value)))
        });
        if let Some((key, _)) = outside {
            return Err(ContractError::SettingValue(key.clone()));
        }
        self.settings = Some(settings);
        Ok(self)
    }
}

fn present_type(ty: &CoreType) -> &CoreType {
    match ty {
        CoreType::Option { inner } => inner,
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => ty,
    }
}

/// A snapshot value must have its read's type, or belong to a path the
/// program only tests for presence.
fn check_read(core: &AdmittedCore, path: &ReadPath, value: &Value) -> Result<(), ContractError> {
    let Some(ty) = core.read_types().get(path) else {
        let probe = Footprint {
            reads: BTreeSet::new(),
            exists: BTreeSet::from([path.clone()]),
        };
        return if core.footprints().prefetch.covers(&probe) {
            Ok(())
        } else {
            Err(ContractError::UnexpectedRead(path.clone()))
        };
    };
    let abs = Abs::of(present_type(ty)).map_err(|_error| ContractError::Internal("read type"))?;
    if abs.contains(value) {
        Ok(())
    } else {
        Err(ContractError::ReadValue(path.clone()))
    }
}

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
        &BTreeSet::new(),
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
        &BTreeSet::new(),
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
    run(
        core,
        inputs,
        &certificate.proven_elidable,
        core.budget(),
        PinnedTzdb::v2025b(),
    )
}

fn run(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elided: &BTreeSet<ValueId>,
    budget: u64,
    tzdb: &dyn TimeZoneResolver,
) -> Result<EvalReport, ContractError> {
    if inputs.core_digest != *core.digest() {
        return Err(ContractError::ProgramMismatch);
    }
    let mut machine = Machine {
        core,
        inputs,
        elided,
        budget,
        tzdb,
        values: BTreeMap::new(),
        fuel: 0,
        executed: Footprint::default(),
    };
    let exit = match machine.block(&core.program().body) {
        Ok(value) => EvalExit::Value(value),
        Err(Stop::Trap(site)) => EvalExit::Trap(site),
        Err(Stop::Fuel) => EvalExit::OutOfFuel,
        Err(Stop::Internal(why)) => return Err(ContractError::Internal(why)),
    };
    Ok(EvalReport {
        exit,
        executed_reads: machine.executed,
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
    remaining.and_then(|left| {
        let single = crate::abs::core_list_bytes(std::slice::from_ref(item))?;
        left.checked_sub(single.checked_sub(2)?)
    })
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
    core: &'a AdmittedCore,
    inputs: &'a ValidatedInputs,
    elided: &'a BTreeSet<ValueId>,
    budget: u64,
    tzdb: &'a dyn TimeZoneResolver,
    values: BTreeMap<ValueId, Value>,
    fuel: u64,
    executed: Footprint,
}

impl<'a> Machine<'a> {
    fn charge(&mut self, units: u64) -> Result<(), Stop> {
        self.fuel = self.fuel.saturating_add(units);
        if self.fuel > self.budget {
            Err(Stop::Fuel)
        } else {
            Ok(())
        }
    }

    fn get(&self, id: ValueId) -> Result<&Value, Stop> {
        self.values.get(&id).ok_or(Stop::Internal("unbound value"))
    }

    fn block(&mut self, block: &'a Block) -> Result<Value, Stop> {
        for binding in &block.lets {
            self.charge(self.core.cost_of(binding.id))?;
            let raw = self.op(binding)?;
            let elided = BTreeSet::contains(self.elided, &binding.id);
            let value = if matches!(&binding.op, Op::List { .. } | Op::ListConcat { .. })
                || (elided && matches!(raw, Value::Int(_)))
            {
                raw
            } else {
                conform(raw, &binding.ty).map_err(|error| fault(binding.id, error))?
            };
            self.values.insert(binding.id, value);
        }
        self.get(block.result).cloned()
    }

    fn op(&mut self, binding: &'a Let) -> Result<Value, Stop> {
        let at = binding.id;
        let lift = |error: Fault| fault(at, error);
        match &binding.op {
            Op::Const { value } => ops::literal_value(value).ok_or(Stop::Internal("literal")),
            Op::Param { param } => usize::try_from(param.raw())
                .ok()
                .and_then(|index| self.inputs.params.get(index))
                .cloned()
                .ok_or(Stop::Internal("param")),
            Op::Read { path } => {
                self.executed.reads.insert(path.clone());
                let optional = matches!(binding.ty, CoreType::Option { .. });
                match (self.inputs.reads.get(path), optional) {
                    (Some(value), true) => Ok(Value::Some(Box::new(value.clone()))),
                    (Some(value), false) => Ok(value.clone()),
                    (None, true) => Ok(Value::None),
                    (None, false) => Err(Stop::Internal("missing read")),
                }
            }
            Op::Exists { path } => {
                self.executed.exists.insert(path.clone());
                Ok(Value::Bool(self.inputs.reads.contains_key(path)))
            }
            Op::Un { fun, arg } => ops::unary_value(*fun, self.get(*arg)?).map_err(lift),
            Op::Bin { fun, lhs, rhs } => {
                ops::binary_value(*fun, self.get(*lhs)?, self.get(*rhs)?, &binding.ty).map_err(lift)
            }
            Op::Div {
                num,
                den,
                rounding,
                scale,
            } => ops::divide_value(
                (self.get(*num)?, self.get(*den)?),
                (*scale, *rounding),
                &binding.ty,
            )
            .map_err(lift),
            Op::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => self.scaled_binary(at, *fun, (*lhs, *rhs), (*scale, *rounding)),
            Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. } => self.temporal(binding),
            Op::StartsWith { text, prefix } => {
                ops::eval_starts_with((self.get(*text)?, self.get(*prefix)?)).map_err(lift)
            }
            Op::Take { text, count } => ops::eval_take(self.get(*text)?, *count).map_err(lift),
            Op::Tokens {
                text,
                max_count,
                max_bytes,
            } => tokens::evaluate(self.get(*text)?, (*max_count, *max_bytes), &binding.ty)
                .map_err(lift),
            Op::If {
                cond,
                then,
                otherwise,
            } => {
                let taken = *self.get(*cond)? == Value::Bool(true);
                self.block(if taken { then } else { otherwise })
            }
            Op::Match { table, scrutinees } => self.matching(at, *table, scrutinees),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.fold(binding, (*list, *init), (*acc, *elem), step),
            Op::Unwrap { value } => self.unwrap_value(at, *value),
            Op::Record { .. } => self.structure(binding),
            Op::List { items } => self.list(binding, items),
            Op::ListConcat { lhs, rhs } => self.list_concat(binding, *lhs, *rhs),
            Op::Tally { .. } | Op::Field { .. } => self.structure(binding),
            Op::Declassify { value, .. } | Op::Endorse { value, .. } => self.get(*value).cloned(),
            Op::ReadSetting { key, as_of } => self.setting(binding, key, *as_of),
        }
    }

    fn temporal(&self, binding: &Let) -> Result<Value, Stop> {
        let at = binding.id;
        let lift = |error: Fault| fault(at, error);
        match &binding.op {
            Op::DateAddMonths { date, months, mode } => {
                let (Value::Date(date), Value::Int(months)) =
                    (self.get(*date)?, self.get(*months)?)
                else {
                    return Err(Stop::Internal("date operands"));
                };
                value::add_months(*date, *months, *mode)
                    .map(Value::Date)
                    .map_err(|kind| lift(Fault::Trap(kind)))
            }
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => ops::eval_intervals_overlap((
                self.get(*a_start)?,
                self.get(*a_end)?,
                self.get(*b_start)?,
                self.get(*b_end)?,
            ))
            .map_err(lift),
            Op::DaysBetween { from, to } => {
                ops::eval_days_between((self.get(*from)?, self.get(*to)?)).map_err(lift)
            }
            Op::SecondsBetween { from, to } => {
                ops::eval_seconds_between((self.get(*from)?, self.get(*to)?)).map_err(lift)
            }
            Op::AddDays { date, days } => {
                ops::eval_add_days((self.get(*date)?, self.get(*days)?)).map_err(lift)
            }
            Op::AddSeconds { instant, seconds } => {
                ops::eval_add_seconds((self.get(*instant)?, self.get(*seconds)?)).map_err(lift)
            }
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => temporal::eval_resolve_local_timestamp(
                (self.get(*local)?, self.get(*zone)?, self.get(*policy)?),
                self.tzdb,
            )
            .map_err(lift),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tally { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => Err(Stop::Internal("temporal op")),
        }
    }

    fn structure(&self, binding: &Let) -> Result<Value, Stop> {
        let at = binding.id;
        let lift = |error: Fault| fault(at, error);
        match &binding.op {
            Op::Record { fields } => {
                let mut out = BTreeMap::new();
                for (name, id) in fields {
                    out.insert(name.clone(), self.get(*id)?.clone());
                }
                Ok(Value::Record(out))
            }
            Op::Tally {
                list,
                filter,
                measure,
            } => {
                let filter = match filter {
                    Some(filter) => Some((filter, self.get(filter.rhs)?)),
                    None => None,
                };
                let rhs = tally::measure_rhs(measure)
                    .map(|id| self.get(id))
                    .transpose()?;
                tally::evaluate(self.get(*list)?, filter, (measure, rhs)).map_err(lift)
            }
            Op::Field { record, field } => {
                let Value::Record(fields) = self.get(*record)? else {
                    return Err(Stop::Internal("field"));
                };
                fields.get(field).cloned().ok_or(Stop::Internal("field"))
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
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
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => Err(Stop::Internal("structural op")),
        }
    }

    /// Conform elements before retaining them. Charge brackets and separators
    /// once, then each canonical payload. Even after overflow, later element
    /// traps must win over the aggregate size trap, as in ordinary conformance.
    fn list(&self, binding: &Let, items: &[ValueId]) -> Result<Value, Stop> {
        let CoreType::List { elem, max_len } = &binding.ty else {
            return Err(Stop::Internal("list type"));
        };
        let limits = norn_ir::ValueLimits::DEFAULT;
        let too_long = || fault(binding.id, TrapKind::ListTooLong.into());
        let Ok(count) = u32::try_from(items.len()) else {
            return Err(too_long());
        };
        if count > limits.effective_collection_max_items(Some(*max_len)) {
            return Err(too_long());
        }
        let mut remaining =
            list_canonical_budget(count, limits.hard_collection_max_canonical_bytes);
        let mut out = Vec::with_capacity(items.len());
        let mut checked = BTreeSet::new();
        for id in items {
            if remaining.is_none() && !checked.insert(*id) {
                continue;
            }
            let item =
                conform(self.get(*id)?.clone(), elem).map_err(|error| fault(binding.id, error))?;
            remaining = consume_list_item_bytes(remaining, &item);
            if remaining.is_some() {
                out.push(item);
            }
        }
        remaining.ok_or_else(too_long)?;
        Ok(Value::List(out))
    }

    fn list_concat(&self, binding: &Let, lhs: ValueId, rhs: ValueId) -> Result<Value, Stop> {
        let CoreType::List { elem, max_len } = &binding.ty else {
            return Err(Stop::Internal("list concat type"));
        };
        let (Value::List(left), Value::List(right)) = (self.get(lhs)?, self.get(rhs)?) else {
            return Err(Stop::Internal("list concat operands"));
        };
        let limits = norn_ir::ValueLimits::DEFAULT;
        let too_long = || fault(binding.id, TrapKind::ListTooLong.into());
        let total_len = left.len().checked_add(right.len()).ok_or_else(too_long)?;
        let Ok(count) = u32::try_from(total_len) else {
            return Err(too_long());
        };
        if count > limits.effective_collection_max_items(Some(*max_len)) {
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
        (lhs, rhs): (ValueId, ValueId),
        (scale, rounding): (u8, Rounding),
    ) -> Result<Value, Stop> {
        if scale > crate::scaled::MAX_SCALED_SCALE {
            return Err(Stop::Internal("scaled binary scale"));
        }
        let left = scaled_operand(self.get(lhs)?)?;
        let right = scaled_operand(self.get(rhs)?)?;
        let result = crate::scaled::binary(fun, left, right, scale, rounding)
            .map_err(|refusal| scaled_refusal(at, refusal))?;
        Ok(Value::Dec(result))
    }

    fn unwrap_value(&self, at: ValueId, value: ValueId) -> Result<Value, Stop> {
        match self.get(value)? {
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

    fn setting(&self, binding: &Let, key: &str, as_of: Option<ValueId>) -> Result<Value, Stop> {
        let on = match as_of {
            Some(id) => {
                let Value::Date(date) = self.get(id)? else {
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
        match (found, matches!(binding.ty, CoreType::Option { .. })) {
            (Some(value), true) => Ok(Value::Some(Box::new(value))),
            (Some(value), false) => Ok(value),
            (None, true) => Ok(Value::None),
            (None, false) => Err(fault(binding.id, Fault::Trap(TrapKind::SettingMissing))),
        }
    }

    fn matching(
        &mut self,
        at: ValueId,
        table_id: TableId,
        scrutinees: &[ValueId],
    ) -> Result<Value, Stop> {
        let core = self.core;
        let table = core
            .program()
            .tables
            .get(table_id)
            .ok_or(Stop::Internal("table"))?;
        let values = scrutinees
            .iter()
            .zip(&table.columns)
            .map(|(id, column)| {
                let raw = self.get(*id)?.clone();
                conform(raw, column).map_err(|error| fault(at, error))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let width = u64::try_from(table.columns.len())
            .unwrap_or(u64::MAX)
            .max(1);
        let collect = table.hit_policy == HitPolicyV3::Collect;
        let mut hits = Vec::new();
        for arm in table.arms.iter() {
            self.charge(width)?;
            if !arm
                .pats
                .iter()
                .zip(&values)
                .all(|(p, v)| pat::matches(p, v))
            {
                continue;
            }
            if let Some(guard) = &arm.guard
                && self.block(guard)? != Value::Bool(true)
            {
                continue;
            }
            let value = self.block(&arm.body)?;
            if !collect {
                return Ok(value);
            }
            hits.push(value);
        }
        if collect {
            Ok(Value::List(hits))
        } else {
            Err(fault(at, Fault::Trap(TrapKind::OutOfRange)))
        }
    }

    fn fold(
        &mut self,
        binding: &'a Let,
        (list, init): (ValueId, ValueId),
        (acc, elem): (ValueId, ValueId),
        step: &'a Block,
    ) -> Result<Value, Stop> {
        let Value::List(items) = self.get(list)?.clone() else {
            return Err(Stop::Internal("fold list"));
        };
        let per_item = Abs::of(&binding.ty)
            .map_err(|_error| Stop::Internal("fold type"))?
            .weight()
            .saturating_add(1);
        let trap = |error: Fault| fault(binding.id, error);
        let mut state = conform(self.get(init)?.clone(), &binding.ty).map_err(trap)?;
        for item in items {
            self.charge(per_item)?;
            self.values.insert(acc, state);
            self.values.insert(elem, item);
            let next = self.block(step)?;
            state = conform(next, &binding.ty).map_err(trap)?;
        }
        Ok(state)
    }
}
