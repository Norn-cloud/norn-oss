//! The pure, fuel-metered evaluator over an admitted program and validated
//! inputs. It charges each binding the same constant the analyzer bounded,
//! so the observed fuel never exceeds the static bound.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::v2::core::{
    Block, ElisionCertificate, Footprint, Let, Op, ReadPath, TrapKind, TrapSite,
};
use norn_ir::v2::idx::{Idx, TableId, ValueId};
use norn_ir::v2::matching::HitPolicyV3;
use norn_ir::v2::ty::CoreType;

use crate::abs::{Abs, Fault, conform};
use crate::check::AdmittedCore;
use crate::settings::Settings;
use crate::value::Value;
use crate::{ops, pat, value};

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
    /// The fuel spent passed the program's budget.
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
    run(core, inputs, &BTreeSet::new())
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
    run(core, inputs, &certificate.proven_elidable)
}

fn run(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    elided: &BTreeSet<ValueId>,
) -> Result<EvalReport, ContractError> {
    if inputs.core_digest != *core.digest() {
        return Err(ContractError::ProgramMismatch);
    }
    let mut machine = Machine {
        core,
        inputs,
        elided,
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

struct Machine<'a> {
    core: &'a AdmittedCore,
    inputs: &'a ValidatedInputs,
    elided: &'a BTreeSet<ValueId>,
    values: BTreeMap<ValueId, Value>,
    fuel: u64,
    executed: Footprint,
}

impl<'a> Machine<'a> {
    fn charge(&mut self, units: u64) -> Result<(), Stop> {
        self.fuel = self.fuel.saturating_add(units);
        if self.fuel > self.core.budget() {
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
            let value = if matches!(&binding.op, Op::List { .. })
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
            Op::Record { fields } => {
                let mut out = BTreeMap::new();
                for (name, id) in fields {
                    out.insert(name.clone(), self.get(*id)?.clone());
                }
                Ok(Value::Record(out))
            }
            Op::List { items } => self.list(binding, items),
            Op::Field { record, field } => {
                let Value::Record(fields) = self.get(*record)? else {
                    return Err(Stop::Internal("field"));
                };
                fields.get(field).cloned().ok_or(Stop::Internal("field"))
            }
            Op::Declassify { value, .. } | Op::Endorse { value, .. } => self.get(*value).cloned(),
            Op::ReadSetting { key, as_of } => self.setting(binding, key, *as_of),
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
        let mut remaining = limits
            .hard_collection_max_canonical_bytes
            .checked_sub(2)
            .and_then(|left| left.checked_sub(u64::from(count.saturating_sub(1))));
        let mut out = Vec::with_capacity(items.len());
        let mut checked = BTreeSet::new();
        for id in items {
            if remaining.is_none() && !checked.insert(*id) {
                continue;
            }
            let item =
                conform(self.get(*id)?.clone(), elem).map_err(|error| fault(binding.id, error))?;
            remaining = remaining.and_then(|left| {
                let single = crate::abs::core_list_bytes(std::slice::from_ref(&item))?;
                left.checked_sub(single.checked_sub(2)?)
            });
            if remaining.is_some() {
                out.push(item);
            }
        }
        remaining.ok_or_else(too_long)?;
        Ok(Value::List(out))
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
