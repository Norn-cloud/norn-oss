//! Shared typed-Core admission cache, metered evaluator, and static read /
//! provenance analysis for `action_commit` runtime paths.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use norn_core::{Abs, AdmittedCore, CoreEnv, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_expr::TurnFuel;
use norn_ir::calendar::civil_from_days;
use norn_ir::v2::core::{Block, CoreProgram, Let, Op, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionRoot, Decimal, JsonValue, ResourceLimitProfile, RuntimeValue};

use crate::TypeCatalog;
use crate::cell_host::JsonObject;

const MAX_ADMITTED: usize = 256;
const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;
const NANOS_PER_DAY: i128 = SECS_PER_DAY * NANOS_PER_SEC;

/// Allowed alias scope for one action-layer Core program evaluation.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum CoreScope {
    Command,
    Precondition {
        has_slice: bool,
        has_aggregates: bool,
    },
    DerivePreSlice {
        has_actor: bool,
        has_clock: bool,
    },
    DerivePostSlice {
        has_slice: bool,
        has_aggregates: bool,
    },
    OwnedRow,
}

impl CoreScope {
    fn aliases(self) -> BTreeMap<String, ReadSource> {
        let mut aliases = BTreeMap::new();
        match self {
            Self::Command => {
                aliases.insert("self".to_owned(), ReadSource::Input);
                aliases.insert("input".to_owned(), ReadSource::Input);
            }
            Self::Precondition {
                has_slice,
                has_aggregates,
            } => {
                aliases.insert("self".to_owned(), ReadSource::Snapshot);
                aliases.insert("input".to_owned(), ReadSource::Input);
                if has_slice {
                    aliases.insert("slice".to_owned(), ReadSource::Snapshot);
                }
                if has_aggregates {
                    aliases.insert("aggregates".to_owned(), ReadSource::Snapshot);
                }
            }
            Self::DerivePreSlice {
                has_actor,
                has_clock,
            } => {
                aliases.insert("self".to_owned(), ReadSource::Input);
                aliases.insert("input".to_owned(), ReadSource::Input);
                if has_actor {
                    aliases.insert("actor".to_owned(), ReadSource::Input);
                }
                if has_clock {
                    aliases.insert("clock".to_owned(), ReadSource::Input);
                }
            }
            Self::DerivePostSlice {
                has_slice,
                has_aggregates,
            } => {
                aliases.insert("self".to_owned(), ReadSource::Snapshot);
                aliases.insert("input".to_owned(), ReadSource::Input);
                aliases.insert("actor".to_owned(), ReadSource::Input);
                aliases.insert("clock".to_owned(), ReadSource::Input);
                if has_slice {
                    aliases.insert("slice".to_owned(), ReadSource::Snapshot);
                }
                if has_aggregates {
                    aliases.insert("aggregates".to_owned(), ReadSource::Snapshot);
                }
            }
            Self::OwnedRow => {
                aliases.insert("self".to_owned(), ReadSource::Snapshot);
                aliases.insert("input".to_owned(), ReadSource::Input);
            }
        }
        aliases
    }
}

#[derive(Debug)]
struct AdmittedEntry {
    key: (CoreScope, String),
    result: Result<Arc<AdmittedCore>, String>,
}

/// Shared admitted-Core cache attached to a catalog's `DefinitionWork`.
/// Keys are `(CoreScope, canonical digest)` so cached admissions are content-addressed.
#[derive(Debug, Default)]
pub(crate) struct ActionWork(Mutex<Vec<AdmittedEntry>>);

impl ActionWork {
    fn admit(
        &self,
        program: &CoreProgram,
        scope: CoreScope,
        budget: u64,
    ) -> Result<Arc<AdmittedCore>, String> {
        let default_budget = ResourceLimitProfile::norn_limits_v1().turn.fuel_units;
        if budget > default_budget {
            return admit_uncached(program, scope, budget);
        }
        let key = (scope, core_program_identity(program));
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(position) = entries.iter().position(|entry| entry.key == key) {
            let entry = entries.remove(position);
            let result = entry.result.clone();
            entries.insert(0, entry);
            return result;
        }
        drop(entries);
        let result = admit_uncached(program, scope, default_budget);
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(position) = entries.iter().position(|entry| entry.key == key) {
            let entry = entries.remove(position);
            let cached = entry.result.clone();
            entries.insert(0, entry);
            return cached;
        }
        entries.truncate(MAX_ADMITTED.saturating_sub(1));
        entries.insert(
            0,
            AdmittedEntry {
                key,
                result: result.clone(),
            },
        );
        result
    }
}

fn admit_uncached(
    program: &CoreProgram,
    scope: CoreScope,
    budget: u64,
) -> Result<Arc<AdmittedCore>, String> {
    let env = CoreEnv {
        aliases: scope.aliases(),
        budget,
    };
    admit_core(program.clone(), &env)
        .map(Arc::new)
        .map_err(|error| format!("core admission failed: {error}"))
}

/// Root objects bound during one action-layer Core evaluation.
pub(crate) struct CoreRoots<'a> {
    pub(crate) self_root: &'a JsonObject,
    pub(crate) aliases: BTreeMap<&'static str, &'a JsonObject>,
}

/// Build the `self` context object for action preconditions and derivations,
/// preserving non-reserved flat input fields without ever allowing caller
/// fields to shadow `input`, `slice`, `aggregates`, `actor`, `clock`, or
/// `approved`.
#[must_use]
pub(super) fn build_action_self_root(
    input: &JsonObject,
    slice: Option<&JsonObject>,
    aggregates: Option<&JsonObject>,
    actor: Option<&JsonObject>,
    clock: Option<&JsonObject>,
) -> JsonObject {
    let mut self_root: JsonObject = input
        .iter()
        .filter(|(name, _)| {
            !matches!(
                name.as_str(),
                "input" | "slice" | "aggregates" | "actor" | "clock" | "approved"
            )
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    self_root.insert("input".to_owned(), RuntimeValue::Object(input.clone()));
    if let Some(slice) = slice {
        self_root.insert("slice".to_owned(), RuntimeValue::Object(slice.clone()));
    }
    if let Some(aggregates) = aggregates {
        self_root.insert(
            "aggregates".to_owned(),
            RuntimeValue::Object(aggregates.clone()),
        );
    }
    if let Some(actor) = actor {
        self_root.insert("actor".to_owned(), RuntimeValue::Object(actor.clone()));
    }
    if let Some(clock) = clock {
        self_root.insert("clock".to_owned(), RuntimeValue::Object(clock.clone()));
    }
    self_root
}

/// Why one metered action-layer Core evaluation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoreEvalError {
    BudgetExceeded,
    Failed(String),
}

/// Canonical identity of a typed Core program in receipts, diagnostics, and
/// replay agreement.
#[must_use]
pub(crate) fn core_program_identity(program: &CoreProgram) -> String {
    norn_ir::canonical::domain_hash_hex(b"norn.core-program.v1\0", program).map_or_else(
        |_error| "core:unhashable".to_owned(),
        |hex| format!("core:{hex}"),
    )
}

/// Admit (using the catalog cache when available), project typed inputs, and
/// run `program` under `remaining_fuel`.
pub(crate) fn evaluate_core_program(
    catalog: Option<&TypeCatalog<'_>>,
    program: &CoreProgram,
    scope: CoreScope,
    roots: &CoreRoots<'_>,
    require_bool: bool,
    remaining_fuel: &mut TurnFuel,
) -> Result<Value, CoreEvalError> {
    if !program.params.is_empty() {
        return Err(CoreEvalError::Failed(
            "action core program cannot have parameters".to_owned(),
        ));
    }
    let admit_budget = remaining_fuel
        .limit()
        .max(ResourceLimitProfile::norn_limits_v1().turn.fuel_units);
    let core = match catalog {
        Some(catalog) => catalog.action_work().admit(program, scope, admit_budget),
        None => admit_uncached(program, scope, admit_budget),
    }
    .map_err(CoreEvalError::Failed)?;
    if !core.settings().is_empty() {
        return Err(CoreEvalError::Failed(
            "action core program cannot read settings".to_owned(),
        ));
    }
    if !core.footprints().prefetch.whole_aliases.is_empty() {
        return Err(CoreEvalError::Failed(
            "action core program reads an undeclared alias".to_owned(),
        ));
    }
    if require_bool && core.range() != &Abs::Bool {
        return Err(CoreEvalError::Failed(
            "the expression did not evaluate to a boolean".to_owned(),
        ));
    }
    if core.report().cost_bound > remaining_fuel.remaining() {
        return Err(CoreEvalError::BudgetExceeded);
    }
    let reads = build_core_reads(&core, roots, remaining_fuel)?;
    let inputs = ValidatedInputs::new(&core, Vec::new(), reads).map_err(|error| {
        CoreEvalError::Failed(format!("core inputs failed validation: {error}"))
    })?;
    if core.report().cost_bound > remaining_fuel.remaining() {
        return Err(CoreEvalError::BudgetExceeded);
    }
    match eval(&core, &inputs) {
        Ok(report) => {
            remaining_fuel.burn(report.fuel_used);
            match report.exit {
                EvalExit::Value(value) => Ok(value),
                EvalExit::OutOfFuel => Err(CoreEvalError::BudgetExceeded),
                EvalExit::Trap(trap) => Err(CoreEvalError::Failed(format!(
                    "core evaluation trapped at {:?}: {:?}",
                    trap.at, trap.kind
                ))),
            }
        }
        Err(error) => {
            remaining_fuel.burn(core.report().cost_bound);
            Err(CoreEvalError::Failed(format!(
                "core evaluation failed: {error}"
            )))
        }
    }
}

fn resolve_raw<'a>(
    roots: &CoreRoots<'a>,
    path: &ReadPath,
) -> Result<Option<&'a RuntimeValue>, String> {
    let start = if path.alias == "self" {
        roots.self_root
    } else if let Some(object) = roots.aliases.get(path.alias.as_str()).copied() {
        object
    } else {
        return Err(format!("core read {path:?} targets unsupported alias"));
    };
    let mut current = start;
    for hop in &path.hops {
        match current.get(hop.as_str()) {
            Some(RuntimeValue::Object(next)) => current = next,
            None | Some(RuntimeValue::Null) => return Ok(None),
            Some(
                RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::String(_)
                | RuntimeValue::Array(_),
            ) => {
                return Err(format!(
                    "core read {path:?} traverses non-object hop `{}`",
                    hop.as_str()
                ));
            }
        }
    }
    Ok(current.get(path.property.as_str()))
}

fn build_core_reads(
    core: &AdmittedCore,
    roots: &CoreRoots<'_>,
    remaining_fuel: &mut TurnFuel,
) -> Result<BTreeMap<ReadPath, Value>, CoreEvalError> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let raw = resolve_raw(roots, path).map_err(CoreEvalError::Failed)?;
        let projected = match raw {
            Some(value) => project_core_value(ty, value, remaining_fuel)?,
            None if matches!(ty, CoreType::Option { .. }) => continue,
            None => None,
        };
        let Some(value) = projected else {
            return Err(CoreEvalError::Failed(format!(
                "core read {path:?} has no compatible stored value"
            )));
        };
        if let Some(value) = value.into_snapshot_read() {
            reads.insert(path.clone(), value);
        }
    }
    for source_fp in core.footprints().prefetch.by_source.values() {
        for path in &source_fp.exists {
            if core.read_types().contains_key(path) {
                continue;
            }
            let present = match resolve_raw(roots, path) {
                Ok(Some(value)) => !value.is_null(),
                Ok(None) => false,
                Err(reason) => return Err(CoreEvalError::Failed(reason)),
            };
            if present {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                reads.insert(path.clone(), Value::Bool(true));
            }
        }
    }
    Ok(reads)
}

fn project_core_value(
    ty: &CoreType,
    raw: &RuntimeValue,
    remaining_fuel: &mut TurnFuel,
) -> Result<Option<Value>, CoreEvalError> {
    match (ty, raw) {
        (CoreType::Option { .. }, RuntimeValue::Null) => {
            remaining_fuel
                .charge(1)
                .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            Ok(Some(Value::None))
        }
        (CoreType::Option { inner }, present) => {
            Ok(project_core_value(inner, present, remaining_fuel)?
                .map(|v| Value::Some(Box::new(v))))
        }
        (CoreType::List { elem, max_len }, RuntimeValue::Array(items)) => {
            let Ok(limit) = usize::try_from(*max_len) else {
                return Ok(None);
            };
            if items.len() > limit {
                return Ok(None);
            }
            remaining_fuel
                .charge(1)
                .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            let count = u64::try_from(items.len()).unwrap_or(u64::MAX);
            if count > remaining_fuel.remaining() {
                return Err(CoreEvalError::BudgetExceeded);
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(val) = project_core_value(elem, item, remaining_fuel)? else {
                    return Ok(None);
                };
                out.push(val);
            }
            Ok(Some(Value::List(out)))
        }
        (CoreType::Record { members }, RuntimeValue::Object(map)) => {
            remaining_fuel
                .charge(1)
                .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            let mut out = BTreeMap::new();
            for (name, field_ty) in members {
                remaining_fuel
                    .charge(u64::try_from(name.len()).unwrap_or(u64::MAX).max(1))
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                let value = match map.get(name) {
                    Some(field_raw) => {
                        let Some(val) = project_core_value(field_ty, field_raw, remaining_fuel)?
                        else {
                            return Ok(None);
                        };
                        val
                    }
                    None if matches!(field_ty, CoreType::Option { .. }) => {
                        remaining_fuel
                            .charge(1)
                            .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                        Value::None
                    }
                    None => return Ok(None),
                };
                out.insert(name.clone(), value);
            }
            Ok(Some(Value::Record(out)))
        }
        (CoreType::JsonExt, value) => {
            charge_persisted_copy(value, remaining_fuel)?;
            let Ok(encoded) = norn_ir::canonical::canonical_json_of(value) else {
                return Ok(None);
            };
            Ok(Some(Value::Json(encoded)))
        }
        (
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
            | CoreType::Record { .. },
            value,
        ) => {
            charge_persisted_copy(value, remaining_fuel)?;
            Ok(norn_core::persisted::core(ty, value))
        }
    }
}

fn charge_persisted_copy(
    value: &RuntimeValue,
    remaining_fuel: &mut TurnFuel,
) -> Result<(), CoreEvalError> {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            RuntimeValue::String(text) => {
                remaining_fuel
                    .charge(u64::try_from(text.len()).unwrap_or(u64::MAX).max(1))
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            }
            RuntimeValue::Array(items) => {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(items.len())).unwrap_or(u64::MAX);
                if minimum > remaining_fuel.remaining() {
                    return Err(CoreEvalError::BudgetExceeded);
                }
                pending.extend(items.iter());
            }
            RuntimeValue::Object(fields) => {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(fields.len())).unwrap_or(u64::MAX);
                if minimum > remaining_fuel.remaining() {
                    return Err(CoreEvalError::BudgetExceeded);
                }
                for (name, value) in fields.iter().rev() {
                    remaining_fuel
                        .charge(u64::try_from(name.len()).unwrap_or(u64::MAX).max(1))
                        .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                    pending.push(value);
                }
            }
            RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::Number(_) => {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            }
        }
    }
    Ok(())
}

/// Convert an evaluated [`Value`] back to an exact [`RuntimeValue`] for action
/// derivations, commands, and owned-row derivations.
pub(super) fn core_value_to_runtime(value: &Value) -> Result<RuntimeValue, String> {
    Ok(match value {
        Value::Bool(flag) => RuntimeValue::Bool(*flag),
        Value::Int(number) => RuntimeValue::from(*number),
        Value::Dec(number) => {
            RuntimeValue::Number(Decimal::parse(&number.to_string()).map_err(|e| e.to_string())?)
        }
        Value::Text(text) => RuntimeValue::String(text.clone()),
        Value::Date(date) => RuntimeValue::String(date.to_string()),
        Value::Instant(nanos) => RuntimeValue::String(
            format_instant_nanos_precise(*nanos)
                .ok_or_else(|| "instant value is outside RFC 3339 wire range".to_owned())?,
        ),
        Value::Duration(nanos) => {
            RuntimeValue::String(super::v2_values::format_duration_nanos(*nanos))
        }
        Value::None => RuntimeValue::Null,
        Value::Some(inner) => core_value_to_runtime(inner)?,
        Value::List(items) => RuntimeValue::Array(
            items
                .iter()
                .map(core_value_to_runtime)
                .collect::<Result<_, _>>()?,
        ),
        Value::Record(fields) => RuntimeValue::Object(
            fields
                .iter()
                .map(|(name, item)| core_value_to_runtime(item).map(|v| (name.clone(), v)))
                .collect::<Result<_, _>>()?,
        ),
        Value::Json(text) => RuntimeValue::from_json_text(text).map_err(|e| e.to_string())?,
    })
}

/// Format signed Unix-epoch nanoseconds as canonical RFC 3339 UTC with
/// 0, 3, 6, or 9 fractional digits (matching `norn_expr::temporal::format_utc_millis`).
fn format_instant_nanos_precise(nanos: i128) -> Option<String> {
    let days = i64::try_from(nanos.div_euclid(NANOS_PER_DAY)).ok()?;
    let rem_day = nanos.rem_euclid(NANOS_PER_DAY);
    let secs = rem_day.div_euclid(NANOS_PER_SEC);
    let sub_nanos = rem_day.rem_euclid(NANOS_PER_SEC);
    let (year, month, day) = civil_from_days(days)?;
    if !(0..=9999).contains(&year) {
        return None;
    }
    let hour = secs.div_euclid(3600);
    let minute = secs.rem_euclid(3600).div_euclid(60);
    let second = secs.rem_euclid(60);
    if sub_nanos == 0 {
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
        ))
    } else if sub_nanos.rem_euclid(1_000_000) == 0 {
        let millis = sub_nanos.div_euclid(1_000_000);
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
        ))
    } else if sub_nanos.rem_euclid(1_000) == 0 {
        let micros = sub_nanos.div_euclid(1_000);
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{micros:06}Z"
        ))
    } else {
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{sub_nanos:09}Z"
        ))
    }
}

/// Static reads of one logical root (`input`, `slice`, `aggregates`, `actor`,
/// `clock`, or a flat field) extracted from a [`CoreProgram`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CoreRootReads {
    pub(crate) whole_root: bool,
    pub(crate) paths: BTreeSet<Vec<String>>,
}

fn visit_core_lets(program: &CoreProgram, visit: &mut impl FnMut(&Let)) {
    fn visit_block(block: &Block, visit: &mut impl FnMut(&Let)) {
        for binding in &block.lets {
            visit(binding);
            match &binding.op {
                Op::If {
                    then, otherwise, ..
                } => {
                    visit_block(then, visit);
                    visit_block(otherwise, visit);
                }
                Op::Fold { step, .. } => visit_block(step, visit),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
                | Op::DateAddMonths { .. }
                | Op::IntervalsOverlap { .. }
                | Op::StartsWith { .. }
                | Op::Take { .. }
                | Op::DaysBetween { .. }
                | Op::AddDays { .. }
                | Op::AddSeconds { .. }
                | Op::ResolveLocalTimestamp { .. }
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }

    visit_block(&program.body, visit);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit_block(guard, visit);
            }
            visit_block(&arm.body, visit);
        }
    }
}

fn expand_type_paths(prefix: &[String], ty: &CoreType, out: &mut CoreRootReads) {
    match ty {
        CoreType::Option { inner } => expand_type_paths(prefix, inner, out),
        CoreType::Record { members } if !members.is_empty() => {
            for (name, member_ty) in members {
                let mut next = prefix.to_vec();
                next.push(name.clone());
                expand_type_paths(&next, member_ty, out);
            }
        }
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
        | CoreType::JsonExt => {
            if prefix.is_empty() {
                out.whole_root = true;
            } else {
                out.paths.insert(prefix.to_vec());
            }
        }
    }
}

fn relative_root_prefix(path: &ReadPath, root: &str) -> Option<Vec<String>> {
    if path.alias == root {
        let mut segs: Vec<String> = path
            .hops
            .iter()
            .map(|hop| hop.as_str().to_owned())
            .collect();
        segs.push(path.property.as_str().to_owned());
        return Some(segs);
    }
    if path.alias == "self" {
        let mut full: Vec<String> = path
            .hops
            .iter()
            .map(|hop| hop.as_str().to_owned())
            .collect();
        full.push(path.property.as_str().to_owned());
        if let Some((first, rest)) = full.split_first()
            && first == root
        {
            return Some(rest.to_vec());
        }
    }
    None
}

/// Extract all paths read under `root` from `program`, returning `Err(())` for
/// parameterized programs so callers fail closed.
pub(crate) fn core_root_reads(program: &CoreProgram, root: &str) -> Result<CoreRootReads, ()> {
    if !program.params.is_empty() {
        return Err(());
    }
    let mut out = CoreRootReads::default();
    visit_core_lets(program, &mut |binding| match &binding.op {
        Op::Read { path } => {
            if let Some(prefix) = relative_root_prefix(path, root) {
                expand_type_paths(&prefix, &binding.ty, &mut out);
            }
        }
        Op::Exists { path } => {
            if let Some(prefix) = relative_root_prefix(path, root) {
                if prefix.is_empty() {
                    out.whole_root = true;
                } else {
                    out.paths.insert(prefix);
                }
            }
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::DaysBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => {}
    });
    Ok(out)
}

/// Whether `program` reads `root` anywhere (failing closed on parameterized
/// programs).
#[must_use]
pub(crate) fn core_reads_root(program: &CoreProgram, root: &str) -> bool {
    core_root_reads(program, root).map_or(true, |reads| reads.whole_root || !reads.paths.is_empty())
}

/// Whether `program` contains any `Op::ReadSetting` anywhere.
#[must_use]
pub(crate) fn program_has_read_setting(program: &CoreProgram) -> bool {
    let mut found = false;
    visit_core_lets(program, &mut |binding| {
        if matches!(binding.op, Op::ReadSetting { .. }) {
            found = true;
        }
    });
    found
}

/// ACTION-CLOCK-1: whether `program` reads `clock` or any effective-dated
/// setting (failing closed on parameterized programs).
#[must_use]
pub(crate) fn core_reads_clock(program: &CoreProgram) -> bool {
    core_reads_root(program, "clock") || program_has_read_setting(program)
}

/// Non-reserved top-level field names read directly under `alias == "self"`.
pub(crate) fn core_flat_self_roots(program: &CoreProgram) -> Result<BTreeSet<String>, ()> {
    if !program.params.is_empty() {
        return Err(());
    }
    let mut names = BTreeSet::new();
    for path in program.read_paths() {
        if path.alias != "self" {
            continue;
        }
        let first = path
            .hops
            .first()
            .map_or_else(|| path.property.as_str(), norn_ir::LinkId::as_str);
        if !matches!(first, "input" | "slice" | "aggregates" | "actor" | "clock") {
            names.insert(first.to_owned());
        }
    }
    Ok(names)
}

/// Whether every read in `program` targets only `input` (or flat non-reserved
/// input fields under `self`), with no `slice`, `aggregates`, `actor`, `clock`,
/// settings, or parameters.
#[must_use]
pub(crate) fn core_reads_only_input(program: &CoreProgram) -> bool {
    if !program.params.is_empty() || program_has_read_setting(program) {
        return false;
    }
    program
        .read_paths()
        .into_iter()
        .all(|path| match path.alias.as_str() {
            "input" => true,
            "self" => {
                let first = path
                    .hops
                    .first()
                    .map_or_else(|| path.property.as_str(), norn_ir::LinkId::as_str);
                !matches!(first, "slice" | "aggregates" | "actor" | "clock")
            }
            _ => false,
        })
}

/// Extract owned-row `self` property names read by `program`. Returns
/// `Ok(None)` for an opaque whole-`self` read and `Err(())` for an unsupported
/// alias or parameterized program so callers fail closed.
pub(crate) fn core_owned_row_self_properties(
    program: &CoreProgram,
) -> Result<Option<BTreeSet<String>>, ()> {
    if !program.params.is_empty() || program_has_read_setting(program) {
        return Err(());
    }
    let mut properties = BTreeSet::new();
    let mut opaque = false;
    let mut bad_alias = false;
    visit_core_lets(program, &mut |binding| {
        let (path, is_read) = match &binding.op {
            Op::Read { path } => (path, true),
            Op::Exists { path } => (path, false),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::DaysBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return,
        };
        if path.alias == "input" {
            return;
        }
        if path.alias != "self" {
            bad_alias = true;
            return;
        }
        let mut full: Vec<String> = path
            .hops
            .iter()
            .map(|hop| hop.as_str().to_owned())
            .collect();
        full.push(path.property.as_str().to_owned());
        let Some((first, rest)) = full.split_first() else {
            opaque = true;
            return;
        };
        if first == "input" {
            return;
        }
        if first == "self" {
            if let Some(prop) = rest.first() {
                properties.insert(prop.clone());
            } else if is_read {
                let mut nested = CoreRootReads::default();
                expand_type_paths(&[], &binding.ty, &mut nested);
                if nested.whole_root {
                    opaque = true;
                } else {
                    for segs in nested.paths {
                        if let Some(prop) = segs.first() {
                            properties.insert(prop.clone());
                        } else {
                            opaque = true;
                        }
                    }
                }
            } else {
                opaque = true;
            }
        } else {
            properties.insert(first.clone());
        }
    });
    if bad_alias {
        return Err(());
    }
    if opaque {
        return Ok(None);
    }
    Ok(Some(properties))
}

/// ACTION-SLICE-DERIVE-1: index of the first derivation step on `action` that
/// reads `slice` or `aggregates` (failing closed on parameterized programs).
#[must_use]
pub(crate) fn first_slice_derivation_index(action: &ActionRoot) -> Option<usize> {
    let has_slice = !action.slice.is_empty();
    let has_aggregates = !action.aggregates.is_empty();
    if !has_slice && !has_aggregates {
        return None;
    }
    action.derive.iter().position(|step| {
        (has_slice && core_reads_root(&step.expression, "slice"))
            || (has_aggregates && core_reads_root(&step.expression, "aggregates"))
    })
}

/// ORIGIN-DATAFLOW-1: input fields derived solely from server roots (`actor`,
/// `clock`, `slice`, `aggregates`, literals) with `inputRequired: false`.
#[must_use]
pub(crate) fn trusted_server_derived_fields(action: &ActionRoot) -> BTreeSet<String> {
    let all_input_fields: BTreeSet<&str> = action
        .input_schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .map_or_default(|props| props.keys().map(String::as_str).collect());
    let has_slice = !action.slice.is_empty();
    let has_aggregates = !action.aggregates.is_empty();
    let mut trusted = BTreeSet::new();
    for step in &action.derive {
        if action
            .derive
            .iter()
            .any(|other| other.field == step.field && other.input_required)
        {
            trusted.remove(&step.field);
            continue;
        }
        let expr = &step.expression;
        let input_clean = core_root_reads(expr, "input").is_ok_and(|reads| {
            !reads.whole_root
                && reads
                    .paths
                    .iter()
                    .all(|path| path.first().is_some_and(|field| trusted.contains(field)))
        });
        let flat_clean = input_clean
            && all_input_fields.iter().all(|field| {
                if trusted.contains(*field)
                    || matches!(*field, "input" | "actor" | "clock")
                    || (*field == "slice" && has_slice)
                    || (*field == "aggregates" && has_aggregates)
                {
                    return true;
                }
                core_root_reads(expr, field)
                    .is_ok_and(|reads| !reads.whole_root && reads.paths.is_empty())
            });
        if flat_clean {
            trusted.insert(step.field.clone());
        } else {
            trusted.remove(&step.field);
        }
    }
    trusted
}
